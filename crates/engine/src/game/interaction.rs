//! Hidden engine-authority interaction projection and submission boundary.
//!
//! Production adapters consume this projection while the existing action UI
//! remains the exposed authority until its separately reviewed cutover.

use crate::game::object_reads::Reader;
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ai_support::{
    validated_candidate_actions_for_semantic_owner, ActionMetadata, CandidateAction,
    FilterPipeline, TacticalClass,
};
use crate::analysis::decision_template::{
    declaration_conforms, recorded_answer, AnnouncementSubject, DecisionGroupKey, DecisionKind,
    DecisionTemplate, IterationCount, PinnedDecision, Ranking, ReplayMode, TargetPin,
    TargetSchedule,
};
use crate::analysis::resource::PeriodObjects;
use crate::game::ability_utils::DistributionCoverage;
use crate::types::ability::{
    AggregateFunction, ChoiceType, ChooseFromZoneConstraint, Comparator, CounterCostSelection,
    DoorLockOp, EffectKind, LibraryPosition, ObjectProperty, ObjectSelectionCardinality,
    SearchSelectionConstraint, TapCreaturesAggregateStat, TapCreaturesSelectionMode, TargetRef,
};
use crate::types::action_rejection::{ActionRejection, ActionRejectionCode};
use crate::types::actions::{
    AlternativeCastDecision, CastChoice, GameAction, GameActionKind, MulliganChoice,
    OutsideGameSelection, PrecastCopyShortcutResponse, ResolutionOptionalPaymentChoice,
    UnlessCostBranch,
};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::game_state::{
    ActionResult, AutoMayChoice, CastPaymentMode, CastingVariant, CombatDamageAssignmentMode,
    ConvokeMode, CounterCostChoice, CounterMoveChoice, CounterRemovalBudget,
    CounterRemovalResponse, GameState, ManaChoice, ManaChoiceContext, ManaChoicePrompt,
    MayTriggerAutoChoiceScope, OutsideGameChoiceSource, PayCostKind, PendingCast, PileSide,
    PtDirection, ShardChoice, ShardOptions, TargetEffectDetail, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::interaction::{
    ActiveInteractionSlot, AggregateComparator, AmountAssignment, ConfirmSemantics,
    InteractionActionCode, InteractionActionId, InteractionAggregateFunction,
    InteractionAttachmentFan, InteractionAttachmentFanChild, InteractionAttachmentView,
    InteractionAttachmentViewCard, InteractionAvailability, InteractionChoice, InteractionChoiceId,
    InteractionChoiceStatus, InteractionDamageAssignmentMode, InteractionGroupConstraint,
    InteractionId, InteractionIntentCode, InteractionLibraryTopSet,
    InteractionManaAbilityActivationScope, InteractionManaColor, InteractionManaComparator,
    InteractionManaRestriction, InteractionManaSpecialAction, InteractionManaSpellCostCriterion,
    InteractionManaSpellProperty, InteractionManaZoneSpendPolarity, InteractionObjectProperty,
    InteractionOpportunity, InteractionOpportunityResponse, InteractionOutcomeCode,
    InteractionPresentationSurface, InteractionPreview, InteractionPreviewRequest,
    InteractionPreviewStatus, InteractionProgress, InteractionReasonCode,
    InteractionRelationConstraint, InteractionRelationSourceConstraint, InteractionResponse,
    InteractionResponseSpec, InteractionRoleCode, InteractionSessionId,
    InteractionShortcutCountSpec, InteractionShortcutDecision, InteractionShortcutObjectChange,
    InteractionShortcutObjectChangeKind, InteractionShortcutOutcome,
    InteractionShortcutOutcomeKind, InteractionShortcutPeriod, InteractionShortcutPin,
    InteractionShortcutPoint, InteractionShortcutPointKind, InteractionShortcutPreview,
    InteractionShortcutPreviewEntry, InteractionShortcutPreviewFamily, InteractionShortcutReply,
    InteractionShortcutResponseCode, InteractionSlotKind, InteractionSubmission,
    InteractionSummaryCode, InteractionWaitingForCode, InteractionWaitingForKind,
    InteractionZoneCode, SelectionConstraint, SimultaneousDecisionKind, ViewerInteraction,
    MAX_INTERACTION_LIST_LEN, MAX_SHORTCUT_PREVIEW_ELEMENTS,
};
use crate::types::mana::{
    AbilityActivationScope, ManaColor, ManaCost, ManaPipId, ManaPool, ManaRestriction, ManaType,
    SpecialAction, SpellCostCriterion, SpellProperty, ZoneSpendPolarity,
};
use crate::types::match_config::DeckCardCount;
use crate::types::player::PlayerId;
use crate::types::un_actions::UnAction;
use crate::types::zones::Zone;

use super::combat::AttackTarget;
use super::combat_damage::normal_assignment_total;
use super::derived_views::{family_of, payload_seat, UnboundedFamily};
use super::dungeon::DungeonId;
use super::engine::{
    action_rejection_for_engine_error, apply_interaction, apply_interaction_for_simulation,
    apply_interaction_with_rejection, EngineError, MAX_SHORTCUT_CYCLES,
};
use super::game_object::{AttachTarget, RoomDoor};
use super::merge::MergeSide;
use super::play_trace::AnswerOptionality;
use super::{mana_sources, turn_control, visibility};

pub const MAX_INTERACTION_STRING_LEN: usize = 256;
const MAX_INTERACTION_SESSION_ID_LEN: usize = 128;
/// CR 601.2g + CR 605.3a: the player's own mana offers.
const EXPLICIT_MANA: super::mana_abilities::ManaActivationPurpose =
    super::mana_abilities::ManaActivationPurpose::Explicit;
const MAX_INTERACTION_SERIAL_LEN: usize = 32;

fn action_rejection_for_interaction_reason(reason: InteractionReasonCode) -> ActionRejection {
    let code = match reason {
        InteractionReasonCode::AuthorityUnbound | InteractionReasonCode::InvalidAuthorityState => {
            ActionRejectionCode::InteractionUnavailable
        }
        InteractionReasonCode::NotAuthorized => ActionRejectionCode::InteractionNotAuthorized,
        InteractionReasonCode::StaleInteraction => ActionRejectionCode::StaleInteraction,
        InteractionReasonCode::UnknownChoice | InteractionReasonCode::MalformedResponse => {
            ActionRejectionCode::InvalidInteractionResponse
        }
        InteractionReasonCode::PayloadTooLarge => ActionRejectionCode::InteractionPayloadTooLarge,
        InteractionReasonCode::ConstraintUnsatisfied | InteractionReasonCode::NoLegalResponse => {
            ActionRejectionCode::InteractionConstraintUnsatisfied
        }
        InteractionReasonCode::CancelOnly => ActionRejectionCode::InteractionCancelOnly,
        InteractionReasonCode::ReducerRejected => ActionRejectionCode::InteractionReducerRejected,
        InteractionReasonCode::UnsupportedResponse => {
            ActionRejectionCode::UnsupportedInteractionResponse
        }
    };
    ActionRejection::from_code(code, vec![])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaitingClassification {
    code: InteractionWaitingForCode,
    simultaneous: Option<SimultaneousDecisionKind>,
    slot_kind: Option<InteractionSlotKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NumberResponseAction {
    SubmitBid,
    ChooseX,
    PayAmount,
    AssistPayment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CombatRelationAction {
    Attackers,
    Blockers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManaGroupAction {
    PayManaAbility,
    ChooseSingleColor,
    ChooseCombination,
    ChooseAnyCombination,
    Phyrexian,
}

/// Type-level assertion that the delegated candidate family was reviewed as a complete,
/// finite one-step enumeration. Keeping this token in the classifier forces additions to the
/// exhaustive `WaitingFor` match to make the completeness claim explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AuditedExactCandidates;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HumanResponseModel {
    Terminal,
    ExactCandidates(AuditedExactCandidates),
    Select,
    AssignAmounts,
    AmountAssignments,
    DamageAssignments,
    TriggerOrder,
    CoinKeepGroups,
    DieIgnoreSequence,
    TargetSequence,
    CategorySelection,
    CombatRelations(CombatRelationAction),
    ManaGroups(ManaGroupAction),
    ModeSequence,
    OutsideSelection,
    TextChoice,
    ShortcutReply,
    DirectChoices,
    SideboardPartition,
    LibraryTopArrangement,
    NumberRange(NumberResponseAction),
    LoopShortcut,
}

/// CR 602.2b: a crew, saddle or station prompt that lists no creature can't be
/// paid, so canceling is the only answer to it. A restored prompt gets here when
/// split second (CR 702.61a) forbids the activation, or when its source or a
/// creature it listed is phased out (CR 702.26b); see
/// `engine::withdraw_prohibited_tap_payment_offer`. The response model and the
/// selection projection both ask this, so what is published can be submitted.
fn tap_payment_prompt_has_no_payers(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::CrewVehicle { eligible_creatures, .. }
        | WaitingFor::SaddleMount { eligible_creatures, .. }
        | WaitingFor::StationTarget { eligible_creatures, .. }
            if eligible_creatures.is_empty()
    )
}

/// CR 608.2d: whether a `RevealChoice` is answered by selecting from its whole
/// card list. The AI's bounded candidates can omit legal answers to a mandatory
/// pick of two or more cards, and to a selection that is itself the reveal
/// (CR 701.20a). Any other pick stays a list of exact answers: a one-card pick
/// lists every card, and a count range can't express an optional pick of "none
/// or exactly n" for n of two or more. A pick whose order matters is not one of
/// these: see [`WaitingFor::reveal_choice_is_ordered`].
fn reveal_choice_is_card_selection(waiting_for: &WaitingFor) -> bool {
    !waiting_for.reveal_choice_is_ordered()
        && matches!(
            waiting_for,
            WaitingFor::RevealChoice { optional, cardinality, purpose, .. }
                if purpose.selection_is_the_reveal(*cardinality)
                    || (!*optional
                        && matches!(cardinality, ObjectSelectionCardinality::Exactly { count } if *count >= 2))
        )
}

/// Exhaustive authority boundary for human responses. Only variants in
/// `ExactCandidates` may consult the AI candidate generator; every family
/// whose AI producer intentionally prunes its search space is either projected
/// as a complete schema or fails closed until its complete schema exists.
fn human_response_model(waiting_for: &WaitingFor, semantic_owner: PlayerId) -> HumanResponseModel {
    match waiting_for {
        WaitingFor::GameOver { .. } => HumanResponseModel::Terminal,
        _ if tap_payment_prompt_has_no_payers(waiting_for) => {
            HumanResponseModel::ExactCandidates(AuditedExactCandidates)
        }
        WaitingFor::LibraryTopArrangement { .. } => HumanResponseModel::LibraryTopArrangement,
        WaitingFor::OrderTriggers { .. } => HumanResponseModel::TriggerOrder,
        // CR 705.1: keep one coin of each flip's set. CR 706.6: ignore exactly K of
        // the tied-lowest rolls.
        WaitingFor::CoinFlipKeepChoice { .. } => HumanResponseModel::CoinKeepGroups,
        WaitingFor::DieKeepChoice { .. } => HumanResponseModel::DieIgnoreSequence,
        WaitingFor::AuctionBid { raise: Some(_), .. } => {
            HumanResponseModel::NumberRange(NumberResponseAction::SubmitBid)
        }
        WaitingFor::ChooseXValue { .. } => {
            HumanResponseModel::NumberRange(NumberResponseAction::ChooseX)
        }
        WaitingFor::PayAmountChoice { .. } => {
            HumanResponseModel::NumberRange(NumberResponseAction::PayAmount)
        }
        WaitingFor::AssistPayment { .. } => {
            HumanResponseModel::NumberRange(NumberResponseAction::AssistPayment)
        }
        WaitingFor::PayCost {
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::AmongObjects,
                    ..
                },
            ..
        } => HumanResponseModel::AssignAmounts,
        WaitingFor::AssignCombatDamage { .. } => HumanResponseModel::DamageAssignments,
        WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. } => HumanResponseModel::AmountAssignments,
        WaitingFor::OpeningHandBottomCards { .. } => HumanResponseModel::Select,
        WaitingFor::MulliganDecision { pending, .. }
            if pending.iter().any(|entry| {
                entry.player == semantic_owner
                    && matches!(
                        entry.phase,
                        crate::types::game_state::MulliganDecisionPhase::BottomCards { .. }
                    )
            }) =>
        {
            HumanResponseModel::Select
        }
        WaitingFor::TargetSelection { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::RetargetChoice { .. } => HumanResponseModel::TargetSequence,
        // CR 608.2d: the chooser announces the order, so the answer is a sequence.
        WaitingFor::RevealChoice { .. } if waiting_for.reveal_choice_is_ordered() => {
            HumanResponseModel::TargetSequence
        }
        WaitingFor::CategoryChoice { .. } => HumanResponseModel::CategorySelection,
        WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::EffectZoneChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::DigChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::ChooseFromZoneChoice { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::DiscardChoice { .. }
        | WaitingFor::HeroEventChoice { .. } => HumanResponseModel::Select,
        // See `reveal_choice_is_card_selection`.
        WaitingFor::RevealChoice { .. } if reveal_choice_is_card_selection(waiting_for) => {
            HumanResponseModel::Select
        }
        WaitingFor::DeclareAttackers { .. } => {
            HumanResponseModel::CombatRelations(CombatRelationAction::Attackers)
        }
        WaitingFor::DeclareBlockers { .. } => {
            HumanResponseModel::CombatRelations(CombatRelationAction::Blockers)
        }
        WaitingFor::PayManaAbilityMana { .. } => {
            HumanResponseModel::ManaGroups(ManaGroupAction::PayManaAbility)
        }
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::SingleColor { .. },
            ..
        } => HumanResponseModel::ManaGroups(ManaGroupAction::ChooseSingleColor),
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::Combination { .. },
            ..
        } => HumanResponseModel::ManaGroups(ManaGroupAction::ChooseCombination),
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::AnyCombination { .. },
            ..
        } => HumanResponseModel::ManaGroups(ManaGroupAction::ChooseAnyCombination),
        WaitingFor::PhyrexianPayment { .. } => {
            HumanResponseModel::ManaGroups(ManaGroupAction::Phyrexian)
        }
        WaitingFor::ModeChoice { .. } | WaitingFor::AbilityModeChoice { .. } => {
            HumanResponseModel::ModeSequence
        }
        WaitingFor::OutsideGameChoice { .. } => HumanResponseModel::OutsideSelection,
        WaitingFor::NamedChoice { .. } | WaitingFor::SecretAgendaChoice { .. } => {
            HumanResponseModel::TextChoice
        }
        WaitingFor::RespondToShortcut { .. } => HumanResponseModel::ShortcutReply,
        // Resolve All consent has a finite, engine-authored Grant/Decline or
        // Revoke domain. It is not a CR 733 shortcut-reply protocol.
        WaitingFor::ResolveAllConsent { .. } | WaitingFor::ResolveAllReady { .. } => {
            HumanResponseModel::ExactCandidates(AuditedExactCandidates)
        }
        WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::UntapChoice { .. } => HumanResponseModel::DirectChoices,
        WaitingFor::BetweenGamesSideboard { .. } => HumanResponseModel::SideboardPartition,
        WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::ManaAbilityManaPayment { .. } => HumanResponseModel::DirectChoices,
        WaitingFor::LoopShortcut { .. } => HumanResponseModel::LoopShortcut,
        WaitingFor::Priority { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        // CR 601.2f: the candidate generator emits exactly one action per
        // distinct locked total cost the engine proved reachable, so the
        // schema it projects IS complete for this prompt — two orders that
        // lock the same cost are indistinguishable to the game.
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::CastOffer { .. }
        // CR 702.60a: Ripple's "you **may** reveal the top N" is a binary
        // reveal/decline offer answered with `GameAction::RippleChoice` — the
        // same finite two-action shape as the `CastOffer` free-cast decision
        // above it, and it selects no cards. Only `RippleBottomOrder` (the
        // "in any order" permutation) is a `Select`.
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::AlternativeCastChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::AuctionBid { raise: None, .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::CombatTaxPayment { .. } => {
            HumanResponseModel::ExactCandidates(AuditedExactCandidates)
        }
    }
}

/// Exhaustive classification of every current `WaitingFor` variant. Protocol
/// consumers see a stable semantic code plus simultaneous-slot metadata; the
/// opportunity response variant remains the response-shape authority.
fn classify_waiting_for(waiting_for: &WaitingFor) -> WaitingClassification {
    let (code, simultaneous, slot_kind) = match waiting_for {
        WaitingFor::GameOver { .. } => (InteractionWaitingForCode::Terminal, None, None),
        _ if tap_payment_prompt_has_no_payers(waiting_for) => (
            InteractionWaitingForCode::Choose,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::MulliganDecision { .. } => (
            InteractionWaitingForCode::Mulligan,
            Some(SimultaneousDecisionKind::Mulligan),
            Some(InteractionSlotKind::Mulligan),
        ),
        WaitingFor::OpeningHandBottomCards { .. } => (
            InteractionWaitingForCode::OpeningBottom,
            Some(SimultaneousDecisionKind::OpeningBottom),
            Some(InteractionSlotKind::OpeningBottom),
        ),
        WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::CombatTaxPayment { .. } => (
            InteractionWaitingForCode::Choose,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::PhyrexianPayment { .. } => (
            InteractionWaitingForCode::ManaGroups,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::CategoryChoice { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. } => (
            InteractionWaitingForCode::Relations,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::OrderTriggers { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        // CR 601.2f: a permutation submission, same response shape as
        // `OrderTriggers`.
        WaitingFor::OrderCostReductions { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::CoinFlipKeepChoice { .. } | WaitingFor::DieKeepChoice { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::ModeChoice { .. } | WaitingFor::AbilityModeChoice { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::OutsideGameChoice { .. } => (
            InteractionWaitingForCode::Select,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::NamedChoice { .. } | WaitingFor::SecretAgendaChoice { .. } => (
            InteractionWaitingForCode::Text,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::BetweenGamesSideboard { .. } => (
            InteractionWaitingForCode::DeckPartition,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::TargetSelection { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::RetargetChoice { .. } => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::RevealChoice { .. } if waiting_for.reveal_choice_is_ordered() => (
            InteractionWaitingForCode::Sequence,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::RedistributeLifeTotals { .. } => (
            InteractionWaitingForCode::Choose,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::AssignCombatDamage { .. } => (
            InteractionWaitingForCode::AssignDamage,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. } => (
            InteractionWaitingForCode::AssignAmounts,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::AuctionBid { raise: Some(_), .. } | WaitingFor::PayAmountChoice { .. } => (
            InteractionWaitingForCode::Number,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::ResolveAllConsent { .. } => (
            InteractionWaitingForCode::Shortcut,
            Some(SimultaneousDecisionKind::ResolveAllConsent),
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::ResolveAllReady { .. } => (
            InteractionWaitingForCode::Shortcut,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::PayCost {
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::AmongObjects,
                    ..
                },
            ..
        } => (
            InteractionWaitingForCode::AssignAmounts,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::EffectZoneChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::DigChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::ChooseFromZoneChoice { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::DiscardChoice {
            unless_filter: None,
            ..
        }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::HeroEventChoice { .. } => (
            InteractionWaitingForCode::Select,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::RevealChoice { .. } if reveal_choice_is_card_selection(waiting_for) => (
            InteractionWaitingForCode::Select,
            None,
            Some(InteractionSlotKind::Single),
        ),
        WaitingFor::Priority { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::DiscardChoice {
            unless_filter: Some(_),
            ..
        }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::AlternativeCastChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::AuctionBid { raise: None, .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::CopyRetarget { .. } => (
            InteractionWaitingForCode::Choose,
            None,
            Some(InteractionSlotKind::Single),
        ),
    };
    WaitingClassification {
        code,
        simultaneous,
        slot_kind,
    }
}

fn waiting_for_kind(waiting_for: &WaitingFor) -> InteractionWaitingForKind {
    let classification = classify_waiting_for(waiting_for);
    InteractionWaitingForKind {
        simultaneous: classification.simultaneous,
        terminal: classification.slot_kind.is_none(),
        code: classification.code,
    }
}

fn semantic_slots(state: &GameState) -> Vec<(PlayerId, InteractionSlotKind)> {
    let classification = classify_waiting_for(&state.waiting_for);
    let Some(slot_kind) = classification.slot_kind else {
        return Vec::new();
    };
    match &state.waiting_for {
        WaitingFor::ResolveAllConsent {
            epoch,
            representative,
        } => state
            .resolve_all_consent_run
            .as_ref()
            .filter(|run| run.epoch == *epoch)
            .map(|run| {
                run.participants
                    .iter()
                    .filter(|participant| {
                        participant.granted && participant.representative != *representative
                    })
                    .map(|participant| (participant.representative, slot_kind))
                    .chain(std::iter::once((*representative, slot_kind)))
                    .collect()
            })
            .unwrap_or_default(),
        WaitingFor::ResolveAllReady { epoch } => state
            .resolve_all_consent_run
            .as_ref()
            .filter(|run| run.epoch == *epoch)
            .map(|run| {
                run.participants
                    .iter()
                    .filter(|participant| participant.granted)
                    .map(|participant| (participant.representative, slot_kind))
                    .collect()
            })
            .unwrap_or_default(),
        // CR 805.5a: A player may cast a spell, activate an ability, or take a
        // special action when their team has priority. The priority window is
        // parked on the team's representative, but every living member needs
        // their own interaction slot so each teammate can submit.
        // CR 805.10b: the combined attack declaration is likewise
        // team-owned — derive its slots from the shared decision-owner
        // authority so the ally is not published `can_submit: false`
        // while the reducer accepts their submission.
        _ => {
            if let WaitingFor::Priority { player } = &state.waiting_for {
                if super::topology::side_takes_shared_turn(state, *player) {
                    return super::topology::team_members(state, *player)
                        .into_iter()
                        .map(|member| (member, slot_kind))
                        .collect();
                }
            }
            if matches!(&state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
                return turn_control::decision_owners(state)
                    .into_iter()
                    .map(|owner| (owner, slot_kind))
                    .collect();
            }
            state
                .waiting_for
                .acting_players()
                .into_iter()
                .map(|player| (player, slot_kind))
                .collect()
        }
    }
}

pub(crate) fn interaction_submitter_for_owner(
    state: &GameState,
    semantic_owner: PlayerId,
) -> PlayerId {
    let frozen = match &state.waiting_for {
        WaitingFor::ResolveAllConsent { epoch, .. } | WaitingFor::ResolveAllReady { epoch } => {
            turn_control::resolve_all_granted_submitter(state, *epoch, semantic_owner)
        }
        _ => None,
    };
    frozen.unwrap_or_else(|| turn_control::authorized_submitter_for_player(state, semantic_owner))
}

/// CR 605.3b + CR 724.5 + CR 805.5a: the recorded manual mana taps `submitter`
/// can undo at the live prompt — the board's undo affordance
/// (`DerivedViews::undoable_mana_taps`). A tap is booked to the seat whose
/// mana source it activated (CR 724.5a), and the reducer reads that seat's
/// record for whoever is authorized to submit for it, so the list is each
/// semantic owner's reducer-accepted undos
/// (`mana_sources::undoable_mana_taps`), published to that owner's authorized
/// submitter: a player controlling another player (Mindslaver) receives the
/// controlled player's undos, and the controlled player receives none. The
/// typed interaction derives its undo choices from the same per-owner list.
pub(crate) fn undoable_mana_taps_for_submitter(
    state: &GameState,
    submitter: PlayerId,
) -> Vec<ObjectId> {
    let mut undoable = Vec::new();
    for (owner, _) in semantic_slots(state) {
        if interaction_submitter_for_owner(state, owner) != submitter {
            continue;
        }
        for object_id in super::mana_sources::undoable_mana_taps(state, owner) {
            if !undoable.contains(&object_id) {
                undoable.push(object_id);
            }
        }
    }
    undoable
}

fn interaction_authorized_submitters(state: &GameState) -> Vec<PlayerId> {
    let mut submitters = Vec::new();
    for (owner, _) in semantic_slots(state) {
        let submitter = interaction_submitter_for_owner(state, owner);
        if !submitters.contains(&submitter) {
            submitters.push(submitter);
        }
    }
    submitters
}

fn interaction_serial_is_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_INTERACTION_SERIAL_LEN
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && value.bytes().any(|byte| byte != b'0')
}

fn interaction_session_is_valid(session: &InteractionSessionId) -> bool {
    !session.0.is_empty() && session.0.len() <= MAX_INTERACTION_SESSION_ID_LEN
}

/// Read the authorized viewer's existing Scry identity independently of the
/// bounded interaction payload. This getter never allocates or rotates a slot.
pub(crate) fn scry_prompt_id_for_viewer(
    state: &GameState,
    viewer: PlayerId,
) -> Option<InteractionId> {
    let WaitingFor::ScryChoice { player, .. } = &state.waiting_for else {
        return None;
    };
    single_prompt_id_for_viewer(state, *player, viewer)
}

pub(crate) fn single_prompt_id_for_viewer(
    state: &GameState,
    player: PlayerId,
    viewer: PlayerId,
) -> Option<InteractionId> {
    if interaction_submitter_for_owner(state, player) != viewer
        || state
            .interaction_session_id
            .as_ref()
            .is_none_or(|session| !interaction_session_is_valid(session))
        || !interaction_serial_is_valid(&state.next_interaction_serial)
    {
        return None;
    }
    state
        .active_interaction_slots
        .iter()
        .find(|slot| {
            slot.semantic_owner == player.0 && slot.slot_kind == InteractionSlotKind::Single
        })
        .map(|slot| slot.interaction_id.clone())
}

/// A local game may be unbound. A bound prompt needs exactly the current
/// slots and a usable occurrence, even when first-match lookup succeeds.
pub(super) fn valid_single_prompt_binding(state: &GameState, id: Option<&InteractionId>) -> bool {
    if state.interaction_session_id.is_none() {
        return state.active_interaction_slots.is_empty();
    }
    slots_describe_current_decision(state, &state.active_interaction_slots)
        && id.is_some_and(|id| !id.0.trim().is_empty() && id.0.len() <= MAX_INTERACTION_STRING_LEN)
}

pub(crate) fn increment_decimal(value: &str) -> Option<String> {
    if !interaction_serial_is_valid(value) {
        return None;
    }
    let mut bytes = value.as_bytes().to_vec();
    let mut carry = true;
    for byte in bytes.iter_mut().rev() {
        if !carry {
            break;
        }
        if *byte == b'9' {
            *byte = b'0';
        } else {
            *byte += 1;
            carry = false;
        }
    }
    if carry {
        if bytes.len() == MAX_INTERACTION_SERIAL_LEN {
            return None;
        }
        bytes.insert(0, b'1');
    }
    String::from_utf8(bytes).ok()
}

fn allocate_interaction_ids(
    state: &GameState,
    count: usize,
) -> Option<(Vec<InteractionId>, u64, String)> {
    if !interaction_serial_is_valid(&state.next_interaction_serial) {
        return None;
    }
    let session = state.interaction_session_id.as_ref()?;
    if !interaction_session_is_valid(session) {
        return None;
    }
    let mut generation = state.interaction_generation;
    let mut serial = state.next_interaction_serial.clone();
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let id = InteractionId(format!("{}.{}.{}", session.0, generation, serial));
        if id.0.len() > MAX_INTERACTION_STRING_LEN {
            return None;
        }
        ids.push(id);
        if let Some(next) = increment_decimal(&serial) {
            serial = next;
        } else {
            generation = generation.checked_add(1)?;
            serial = "1".to_string();
        }
    }
    Some((ids, generation, serial))
}

fn bind_all_current_slots(state: &mut GameState) -> bool {
    let semantic = semantic_slots(state);
    let Some((ids, generation, serial)) = allocate_interaction_ids(state, semantic.len()) else {
        return false;
    };
    let slots = semantic
        .into_iter()
        .zip(ids)
        .map(
            |((owner, slot_kind), interaction_id)| ActiveInteractionSlot {
                semantic_owner: owner.0,
                slot_kind,
                interaction_id,
            },
        )
        .collect();
    state.interaction_generation = generation;
    state.next_interaction_serial = serial;
    state.active_interaction_slots = slots;
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionBindError {
    pub code: InteractionReasonCode,
}

/// Bind trusted authority for a new or pre-contract deserialized state.
pub fn bind_interaction_authority(
    state: &mut GameState,
    session: InteractionSessionId,
) -> Result<(), InteractionBindError> {
    if !interaction_session_is_valid(&session) {
        state.active_interaction_slots.clear();
        return Err(InteractionBindError {
            code: InteractionReasonCode::InvalidAuthorityState,
        });
    }
    let previous_session = state.interaction_session_id.clone();
    let previous_generation = state.interaction_generation;
    let previous_serial = state.next_interaction_serial.clone();
    let previous_slots = state.active_interaction_slots.clone();
    let same_session = state.interaction_session_id.as_ref() == Some(&session);
    if same_session && !interaction_serial_is_valid(&state.next_interaction_serial) {
        state.active_interaction_slots.clear();
        return Err(InteractionBindError {
            code: InteractionReasonCode::InvalidAuthorityState,
        });
    }
    state.interaction_session_id = Some(session);
    if !same_session {
        state.interaction_generation = 0;
        state.next_interaction_serial = "1".to_string();
    }
    if !bind_all_current_slots(state) {
        state.interaction_session_id = previous_session;
        state.interaction_generation = previous_generation;
        state.next_interaction_serial = previous_serial;
        state.active_interaction_slots = previous_slots;
        return Err(InteractionBindError {
            code: InteractionReasonCode::InvalidAuthorityState,
        });
    }
    debug_assert_interaction_consistency(state);
    Ok(())
}

/// Preserve an existing binding exactly (used by preference-only actions).
pub(crate) fn preserve_interaction_slots(
    state: &mut GameState,
    previous: Vec<ActiveInteractionSlot>,
) {
    state.active_interaction_slots = previous;
    debug_assert_interaction_consistency(state);
}

/// Whether `slots` bind exactly the decisions the state is waiting on now: one slot per
/// (semantic owner, slot kind) the current wait names, and no other.
fn slots_describe_current_decision(state: &GameState, slots: &[ActiveInteractionSlot]) -> bool {
    let expected = semantic_slots(state);
    expected.len() == slots.len()
        && expected.iter().all(|(owner, kind)| {
            slots
                .iter()
                .any(|slot| slot.semantic_owner == owner.0 && slot.slot_kind == *kind)
        })
}

/// Whether an action classified `Preserve` really left the same decision open once the boundary
/// settled: the slots it would keep still describe the current wait, and a declaration prompt
/// (whose standing-preference installs are `Preserve`) is the very prompt it was. Terminal
/// reconciliation can replace the wait (a pending loss ends the game, a seat leaves and the
/// declaration moves to the next defender) without the auto-pass loop having advanced anything.
pub(crate) fn preserved_decision_stands(
    state: &GameState,
    previous_waiting: &WaitingFor,
    previous_slots: &[ActiveInteractionSlot],
) -> bool {
    // A state with no interaction session carries no slots at all (see
    // `ensure_interaction_authority`): there are no ids to keep or to rotate, so the only way to
    // tell the decision changed is the wait itself. A malformed session can mint nothing, and
    // rebinding it fails, which would roll the settled boundary back; its preferences stay put.
    match state.interaction_session_id.as_ref() {
        None => return state.waiting_for == *previous_waiting,
        Some(session) if !interaction_session_is_valid(session) => return true,
        Some(_) => {}
    }
    slots_describe_current_decision(state, previous_slots)
        && (!matches!(
            previous_waiting,
            WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. }
        ) || state.waiting_for == *previous_waiting)
}

/// Reconcile the current slots only after trusted code has explicitly bound a
/// session. Legacy and pre-contract states remain safely unbound.
pub(crate) fn ensure_interaction_authority(state: &mut GameState) {
    if state
        .interaction_session_id
        .as_ref()
        .is_none_or(|session| !interaction_session_is_valid(session))
    {
        state.active_interaction_slots.clear();
        return;
    }
    if !interaction_serial_is_valid(&state.next_interaction_serial) {
        state.active_interaction_slots.clear();
        return;
    }
    if !slots_describe_current_decision(state, &state.active_interaction_slots) {
        let bound = bind_all_current_slots(state);
        debug_assert!(bound);
        debug_assert_interaction_consistency(state);
    }
}

pub(crate) fn semantic_owner_for_actor(state: &GameState, actor: PlayerId) -> Option<PlayerId> {
    semantic_slots(state)
        .into_iter()
        .map(|(owner, _)| owner)
        .find(|owner| interaction_submitter_for_owner(state, *owner) == actor)
}

/// How an accepted action relates to the interaction (and the Priority window) that was open
/// when it was submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InteractionContinuity {
    /// A new decision: ids rebound; opens a new Priority window if it ends in one and published a
    /// decision (a private SetAutoPass that moves nothing publishes none even though it applied a
    /// preference). Pass turn armed at a declaration prompt is `Preserve` instead (see
    /// [`standing_preference_continuity`]).
    Fresh,
    /// Same Priority window, ids rotate (legal-action indices may move, CR 402.3 hand order):
    /// rebound, no new window. A declaration or coin keep prompt doesn't name hand positions, so
    /// a hand reorder there is `Preserve` (see [`same_window_continuity`]).
    SameWindow,
    /// Same window, same ids: the open interaction stands.
    Preserve,
}

/// The continuity a [`GameActionKind`] fixes on its own, or `ByPayload` when the payload decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KindContinuity {
    Fresh,
    SameWindow,
    Preserve,
    /// `UnAction` only: the payload decides, see [`un_action_continuity`].
    ByPayload,
}

/// Classify every [`GameActionKind`]. No wildcard arm: a new `GameAction` variant does not
/// compile until it is classified here.
///
/// `Preserve` = the actor-scoped preferences minus `ReorderHand` (`SameWindow`: same window,
/// ids rotate because exact-choice indices follow hand order, CR 402.3), plus the two
/// debug-permission writes. The `UnAction` payloads (`SetEnabled` is an actor-scoped
/// preference, `PerformTell` preserves, `TouchObject` outside Priority preserves) are
/// classified by [`un_action_continuity`]. `continuity_table_is_exhaustive_and_exact` checks
/// that non-`Fresh` kind entries are [`GameAction::is_submitter_scoped`] and that
/// [`GameAction::is_actor_scoped_preference`] actions have non-`Fresh` entries. Declaration
/// context can preserve `SetAutoPass` from a `Fresh` entry while keeping the normal seat check.
pub(crate) fn kind_continuity(kind: GameActionKind) -> KindContinuity {
    match kind {
        GameActionKind::CancelAutoPass
        | GameActionKind::SetPhaseStops
        | GameActionKind::SetPriorityPassingMode
        | GameActionKind::SetPriorityYield
        | GameActionKind::SetMayTriggerAutoChoice
        | GameActionKind::SetReplacementAutoChoice
        | GameActionKind::SetTriggerOrderTemplate
        | GameActionKind::SetLoopRecordingKey
        | GameActionKind::GrantDebugPermission
        | GameActionKind::RevokeDebugPermission => KindContinuity::Preserve,
        // CR 402.3: hand order is the player's to rearrange; the window is the same but
        // exact-choice indices follow hand order, so ids rotate.
        GameActionKind::ReorderHand => KindContinuity::SameWindow,
        GameActionKind::UnAction => KindContinuity::ByPayload,
        GameActionKind::PassPriority
        | GameActionKind::ChooseMeldPair
        | GameActionKind::ChooseEntryAttackTarget
        | GameActionKind::PlayLand
        | GameActionKind::CastSpell
        | GameActionKind::Foretell
        | GameActionKind::ActivateAbility
        | GameActionKind::DeclareAttackers
        | GameActionKind::DeclareBlockers
        | GameActionKind::ChooseUntap
        | GameActionKind::ChooseExert
        | GameActionKind::ChooseEnlist
        | GameActionKind::ChooseClashOpponent
        | GameActionKind::ChooseZoneOpponentChooser
        | GameActionKind::ChoosePileOpponent
        | GameActionKind::ChooseAnnouncingOpponent
        | GameActionKind::ChooseGiftRecipient
        | GameActionKind::ChooseAssistPlayer
        | GameActionKind::CommitAssistPayment
        | GameActionKind::MulliganDecision
        | GameActionKind::TapLandForMana
        | GameActionKind::ActivateManaSource
        | GameActionKind::BackToManaPayment
        | GameActionKind::UntapLandForMana
        | GameActionKind::SpendPoolMana
        | GameActionKind::UnspendPoolMana
        | GameActionKind::ArrangeLibraryTop
        | GameActionKind::SelectCards
        | GameActionKind::ChooseRemoveCounterCostDistribution
        | GameActionKind::SelectCoinFlips
        | GameActionKind::SelectDieRolls
        | GameActionKind::ChooseOutsideGameCards
        | GameActionKind::SelectTargets
        | GameActionKind::ChooseTarget
        | GameActionKind::ChooseReplacement
        | GameActionKind::ChooseReplacementAndRemember
        | GameActionKind::ChooseEntryController
        | GameActionKind::OrderTriggers
        | GameActionKind::OrderCostReductions
        | GameActionKind::CancelCast
        | GameActionKind::Equip
        | GameActionKind::CrewVehicle
        | GameActionKind::ActivateStation
        | GameActionKind::SaddleMount
        | GameActionKind::Transform
        | GameActionKind::PlayFaceDown
        | GameActionKind::TurnFaceUp
        | GameActionKind::SubmitSideboard
        | GameActionKind::ChoosePlayDraw
        | GameActionKind::ChooseStartingPlayer
        | GameActionKind::ChooseDrawStepPlayer
        | GameActionKind::ChooseOption
        | GameActionKind::SubmitBid
        | GameActionKind::SubmitVoteCandidate
        | GameActionKind::SubmitSpellbookDraft
        | GameActionKind::SubmitPilePartition
        | GameActionKind::ChoosePile
        | GameActionKind::ChooseBranch
        | GameActionKind::SubmitLifeRedistribution
        | GameActionKind::ChooseDamageSource
        | GameActionKind::SelectModes
        | GameActionKind::DecideOptionalCost
        | GameActionKind::ChooseAdventureFace
        | GameActionKind::ChooseModalFace
        | GameActionKind::ChooseAlternativeCast
        | GameActionKind::ChooseCastingVariant
        | GameActionKind::KeepAllCopyTargets
        | GameActionKind::ChoosePermanentTypeSlot
        | GameActionKind::ActivateNinjutsu
        | GameActionKind::CastSpellAsSneak
        | GameActionKind::CastSpellAsWebSlinging
        | GameActionKind::CastSpellForFree
        | GameActionKind::CastSpellAsMiracle
        | GameActionKind::CastSpellAsMadness
        | GameActionKind::DecideOptionalEffect
        | GameActionKind::ChooseResolutionOptionalPaymentBranch
        | GameActionKind::RespondToSpliceOffer
        | GameActionKind::DecideOptionalEffectAndRemember
        | GameActionKind::PayUnlessCost
        | GameActionKind::SayPhrase
        | GameActionKind::ChooseUnlessCostBranch
        | GameActionKind::ChooseActivationCostBranch
        | GameActionKind::PayCombatTax
        | GameActionKind::ChooseRingBearer
        | GameActionKind::ChoosePair
        | GameActionKind::ChooseDungeon
        | GameActionKind::ChooseDungeonRoom
        | GameActionKind::UnlockRoomDoor
        | GameActionKind::RollPlanarDie
        | GameActionKind::ChooseRoomDoor
        | GameActionKind::TapForConvoke
        | GameActionKind::HarmonizeTap
        | GameActionKind::ChooseSecretAgendaNames
        | GameActionKind::DeclareCompanion
        | GameActionKind::CompanionToHand
        | GameActionKind::DiscoverChoice
        | GameActionKind::GraveyardPaidCastChoice
        | GameActionKind::CascadeChoice
        | GameActionKind::RippleChoice
        | GameActionKind::FreeCastWindowChoice
        | GameActionKind::ChooseTopOrBottom
        | GameActionKind::ChooseMutateMergeSide
        | GameActionKind::CipherEncode
        | GameActionKind::ChooseLegend
        | GameActionKind::ChooseBattleProtector
        | GameActionKind::SetAutoPass
        | GameActionKind::AssignCombatDamage
        | GameActionKind::AssignBlockerDamage
        | GameActionKind::DistributeAmong
        | GameActionKind::ChooseCounterMoveDistribution
        | GameActionKind::ChooseCountersToRemove
        | GameActionKind::SubmitPayAmount
        | GameActionKind::RetargetSpell
        | GameActionKind::LearnDecision
        | GameActionKind::SelectCategoryPermanents
        | GameActionKind::ChooseKeptCreatures
        | GameActionKind::ChooseKeptPermanents
        | GameActionKind::ChooseX
        | GameActionKind::SubmitPhyrexianChoices
        | GameActionKind::ChooseManaColor
        | GameActionKind::PayManaAbilityMana
        | GameActionKind::CastPreparedCopy
        | GameActionKind::ChooseSpecializeColor
        | GameActionKind::CastParadigmCopy
        | GameActionKind::PassParadigmOffer
        | GameActionKind::Debug
        | GameActionKind::Concede
        | GameActionKind::DeclareShortcut
        | GameActionKind::RespondToShortcut
        | GameActionKind::DeclineShortcut
        | GameActionKind::PrecastCopyShortcut
        | GameActionKind::EndContinuousEffect
        | GameActionKind::BeginResolveAll
        | GameActionKind::RespondResolveAllConsent
        | GameActionKind::RevokeResolveAllConsent => KindContinuity::Fresh,
    }
}

/// Classify an `UnAction` payload. No wildcard arm: a new variant does not compile until it is
/// classified here.
fn un_action_continuity(state: &GameState, action: &UnAction) -> InteractionContinuity {
    match action {
        UnAction::SetEnabled { .. } | UnAction::PerformTell { .. } => {
            InteractionContinuity::Preserve
        }
        UnAction::SayGotcha { .. } => InteractionContinuity::Fresh,
        // A touch outside a priority boundary only parks its triggers; the decision
        // being made stays exactly as it was.
        UnAction::TouchObject { .. } => {
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                InteractionContinuity::Fresh
            } else {
                InteractionContinuity::Preserve
            }
        }
    }
}

/// CR 402.3: a hand reorder rotates the ids where the decision's choices index into hand order
/// (a Priority window's legal-action list, a discard choice). A declaration names objects and a
/// coin keep choice names flipped coins, not hand positions, so the decision stands exactly as
/// it was and keeps its ids: a partial answer staged against it (the declare-blockers draft, the
/// coins picked so far) survives a reorder by either seat.
fn same_window_continuity(waiting_for: &WaitingFor) -> InteractionContinuity {
    match waiting_for {
        WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::CoinFlipKeepChoice { .. } => InteractionContinuity::Preserve,
        _ => InteractionContinuity::SameWindow,
    }
}

/// CR 509.1 + CR 508.1: arming Pass turn while a declaration prompt is open installs a standing
/// preference and, unless the install moves the game on, hands back the very same prompt: the
/// declaration is still the player's to make. The decision then stands exactly as it was, so it
/// keeps its ids and a partial answer staged against it survives. Everywhere else `SetAutoPass`
/// is a new decision. This is the ingress reading only: the caller overrides it to `Fresh` when
/// the auto-pass loop advanced the game or the settled state no longer holds the same decision
/// ([`preserved_decision_stands`]).
fn standing_preference_continuity(
    waiting_for: &WaitingFor,
    action: &GameAction,
) -> InteractionContinuity {
    match (action, waiting_for) {
        (
            GameAction::SetAutoPass { .. },
            WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. },
        ) => InteractionContinuity::Preserve,
        _ => InteractionContinuity::Fresh,
    }
}

/// Classify an action's continuity through [`kind_continuity`] (exhaustive over every action
/// kind) and, for `UnAction`, [`un_action_continuity`] (exhaustive over every payload).
pub(crate) fn action_interaction_continuity(
    state: &GameState,
    action: &GameAction,
) -> InteractionContinuity {
    match kind_continuity(GameActionKind::from(action)) {
        KindContinuity::Fresh => standing_preference_continuity(&state.waiting_for, action),
        KindContinuity::SameWindow => same_window_continuity(&state.waiting_for),
        KindContinuity::Preserve => InteractionContinuity::Preserve,
        KindContinuity::ByPayload => {
            let GameAction::UnAction { action } = action else {
                // `ByPayload` is only ever returned for `GameActionKind::UnAction`.
                debug_assert!(false, "ByPayload continuity for a non-UnAction action");
                return InteractionContinuity::Fresh;
            };
            un_action_continuity(state, action)
        }
    }
}

/// Reconcile exactly once after one accepted outward action. Single decisions
/// always rotate, including A→A and A→B→A. Simultaneous pregame decisions keep
/// every non-submitting owner's slot and rotate/remove only the submitted one.
pub(crate) fn rebind_interaction_slots_after_action(
    state: &mut GameState,
    previous_waiting: &WaitingFor,
    previous_slots: Vec<ActiveInteractionSlot>,
    submitted_owner: Option<PlayerId>,
) -> Result<(), InteractionBindError> {
    let Some(session) = state.interaction_session_id.as_ref() else {
        state.active_interaction_slots.clear();
        return Ok(());
    };
    if !interaction_session_is_valid(session)
        || !interaction_serial_is_valid(&state.next_interaction_serial)
    {
        return Err(InteractionBindError {
            code: InteractionReasonCode::InvalidAuthorityState,
        });
    }
    let prior = classify_waiting_for(previous_waiting);
    let next = semantic_slots(state);
    let preserve_other_simultaneous = prior.simultaneous.is_some();
    let mut rebound = Vec::with_capacity(next.len());
    let mut needs_id = Vec::new();
    for (owner, slot_kind) in next {
        let preserved = if preserve_other_simultaneous && submitted_owner != Some(owner) {
            previous_slots
                .iter()
                .find(|slot| slot.semantic_owner == owner.0 && slot.slot_kind == slot_kind)
        } else {
            None
        };
        if let Some(slot) = preserved {
            rebound.push(slot.clone());
        } else {
            needs_id.push((rebound.len(), owner, slot_kind));
            rebound.push(ActiveInteractionSlot {
                semantic_owner: owner.0,
                slot_kind,
                interaction_id: InteractionId(String::new()),
            });
        }
    }
    let Some((ids, generation, serial)) = allocate_interaction_ids(state, needs_id.len()) else {
        return Err(InteractionBindError {
            code: InteractionReasonCode::InvalidAuthorityState,
        });
    };
    for ((index, _, _), interaction_id) in needs_id.into_iter().zip(ids) {
        rebound[index].interaction_id = interaction_id;
    }
    state.interaction_generation = generation;
    state.next_interaction_serial = serial;
    state.active_interaction_slots = rebound;
    debug_assert_interaction_consistency(state);
    Ok(())
}

pub(crate) fn debug_assert_interaction_consistency(state: &GameState) {
    #[cfg(not(debug_assertions))]
    let _ = state;

    #[cfg(debug_assertions)]
    {
        if state
            .interaction_session_id
            .as_ref()
            .is_none_or(|session| !interaction_session_is_valid(session))
        {
            debug_assert!(state.active_interaction_slots.is_empty());
            return;
        }
        if !interaction_serial_is_valid(&state.next_interaction_serial) {
            return;
        }
        let expected = semantic_slots(state);
        debug_assert_eq!(expected.len(), state.active_interaction_slots.len());
        let mut ids = HashSet::new();
        for (owner, kind) in expected {
            let matching: Vec<_> = state
                .active_interaction_slots
                .iter()
                .filter(|slot| slot.semantic_owner == owner.0 && slot.slot_kind == kind)
                .collect();
            debug_assert_eq!(matching.len(), 1);
            if let Some(slot) = matching.first() {
                debug_assert!(ids.insert(slot.interaction_id.clone()));
            }
        }
    }
}

#[derive(Debug, Clone)]
enum SelectionAction {
    SelectCards,
    PilePartition,
    Crew { vehicle_id: ObjectId },
    Station { spacecraft_id: ObjectId },
    Saddle { mount_id: ObjectId },
    Harmonize,
    RingBearer,
    KeepWithinPower,
    KeepExact,
}

#[derive(Debug, Clone)]
struct SelectionProjection {
    object_ids: Vec<ObjectId>,
    constraint: SelectionConstraint,
    confirm: ConfirmSemantics,
    intent: InteractionIntentCode,
    action: SelectionAction,
    source_id: Option<ObjectId>,
}

impl SelectionProjection {
    /// One pick is this decision's whole answer only when the decision admits
    /// exactly one. A count above one is the player's to fill — "Tap X untapped
    /// artifacts" lets the controller choose X (CR 107.3a) — and an aggregate
    /// admits any number, so neither may be finalized by a single pick.
    fn admits_single_pick(&self) -> bool {
        selection_max_count(&self.constraint) == Some(1)
    }
}

#[derive(Debug, Clone)]
struct CounterAssignmentCandidate {
    object_id: ObjectId,
    counter_type: CounterType,
    available: u32,
}

#[derive(Debug, Clone)]
struct CounterDistributionProjection {
    candidates: Vec<CounterAssignmentCandidate>,
    total: u32,
}

#[derive(Debug, Clone)]
struct TriggerOrderProjection {
    count: usize,
}

/// CR 705.1 + CR 614.1a: a Krark's Thumb keep choice, one coin of each flip's set.
/// Candidates are the coins of every set in flip order.
#[derive(Debug, Clone)]
struct CoinKeepProjection {
    /// One group per set, exactly one coin each.
    groups: Vec<InteractionGroupConstraint>,
    candidates: Vec<CoinKeepCandidate>,
}

#[derive(Debug, Clone, Copy)]
struct CoinKeepCandidate {
    set: usize,
    /// The coin's position in its set.
    index: usize,
}

/// CR 706.6: ignore exactly `pick_count` of the rolls in `selectable_indices`.
#[derive(Debug, Clone)]
struct DieIgnoreProjection {
    pick_count: usize,
    /// The indices the player may legally pick: for "ignore the lowest roll", only the
    /// rolls tied for the lowest natural. Without this the Sequence spec would not
    /// constrain submissions and a client could ignore a non-lowest roll.
    selectable_indices: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct NumberProjection {
    min: u32,
    max: u32,
    action: NumberResponseAction,
}

#[derive(Debug, Clone)]
enum AssignmentCandidateKind {
    Object(ObjectId),
    Target(TargetRef),
    CounterMove {
        destination_id: ObjectId,
        counter_type: CounterType,
    },
    CounterRemove {
        object_id: ObjectId,
        counter_type: CounterType,
    },
}

#[derive(Debug, Clone)]
struct AssignmentCandidate {
    kind: AssignmentCandidateKind,
    available: u32,
}

#[derive(Debug, Clone, Copy)]
enum AmountAssignmentAction<'a> {
    BlockerDamage,
    DistributeAmong(DistributionCoverage<'a>),
    MoveCounters,
    RemoveCounters { optionality: AnswerOptionality },
}

#[derive(Debug, Clone)]
struct AmountAssignmentProjection<'a> {
    candidates: Vec<AssignmentCandidate>,
    min_total: u32,
    max_total: u32,
    exact_total: Option<u32>,
    action: AmountAssignmentAction<'a>,
}

#[derive(Debug, Clone)]
struct DamageAssignmentProjection {
    candidates: Vec<AssignmentCandidate>,
    total: u32,
    modes: Vec<InteractionDamageAssignmentMode>,
    blocker_count: usize,
    has_trample_target: bool,
    has_controller_target: bool,
}

#[derive(Debug, Clone)]
enum TargetSequenceAction {
    ChooseTarget,
    SelectObjects,
    SelectTargets,
    Retarget,
    /// CR 115.7b: the pick names the announced target that changes to
    /// `new_target`. Candidate `i` is the target at `positions[i]` of the
    /// `target_count` announced ones.
    ReplaceOneTarget {
        new_target: TargetRef,
        positions: Vec<usize>,
        target_count: usize,
    },
}

#[derive(Debug, Clone)]
struct TargetSequenceProjection {
    candidates: Vec<TargetRef>,
    min: usize,
    max: usize,
    unique: bool,
    action: TargetSequenceAction,
    /// CR 115.7d: for a "choose new targets" retarget, the announced target of
    /// each position, in position order; position `i` then also offers a KEEP
    /// choice (`'k'`, index `i`) that leaves that target unchanged with its
    /// announced incarnation. Empty for every other projection.
    keep: Vec<TargetRef>,
    /// CR 115.1: what the announcing spell/ability will do to the chosen
    /// target, derived from the current slot's `effect_kind`. Only the two
    /// slot-carrying states (`TargetSelection`, `TriggerTargetSelection`) can
    /// answer this; every other state on this model is a "choose" without a
    /// per-slot effect attribution and stays neutral.
    intent: InteractionIntentCode,
}

impl TargetSequenceProjection {
    /// As [`SelectionProjection::admits_single_pick`]: a per-slot target
    /// announcement (`max == 1`, CR 601.2c) is one step; "choose any number"
    /// shapes such as proliferate (CR 701.34a) are not.
    fn admits_single_pick(&self) -> bool {
        self.max == 1
    }
}

#[derive(Debug, Clone)]
struct CategorySelectionCandidate {
    group: usize,
    category: CoreType,
    object_id: ObjectId,
}

#[derive(Debug, Clone)]
struct CategorySelectionProjection {
    groups: Vec<InteractionGroupConstraint>,
    candidates: Vec<CategorySelectionCandidate>,
    source_id: ObjectId,
}

#[derive(Debug, Clone, Copy)]
enum CombatRelationTarget {
    Attack(AttackTarget),
    Object(ObjectId),
}

#[derive(Debug, Clone)]
struct CombatRelationProjection {
    action: CombatRelationAction,
    sources: Vec<ObjectId>,
    targets: Vec<CombatRelationTarget>,
    legal_target_indices: Vec<Vec<usize>>,
    max: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManaGroupCandidateValue {
    Mana(ManaType),
    Phyrexian {
        choice: ShardChoice,
        color: ManaColor,
    },
}

#[derive(Debug, Clone)]
struct ManaGroupCandidate {
    group: usize,
    value: ManaGroupCandidateValue,
}

#[derive(Debug, Clone)]
struct ManaGroupProjection {
    action: ManaGroupAction,
    groups: Vec<InteractionGroupConstraint>,
    candidates: Vec<ManaGroupCandidate>,
    max_batch: u32,
    allow_cancel: bool,
    source_id: Option<ObjectId>,
}

#[derive(Debug, Clone)]
struct ModeSequenceProjection {
    indices: Vec<usize>,
    descriptions: Vec<Option<String>>,
    min: usize,
    max: usize,
    unique: bool,
    allow_cancel: bool,
    source_id: ObjectId,
}

#[derive(Debug, Clone)]
struct OutsideSelectionCandidate {
    selection: OutsideGameSelection,
    name: String,
}

#[derive(Debug, Clone)]
struct OutsideSelectionProjection {
    candidates: Vec<OutsideSelectionCandidate>,
    min: usize,
    max: usize,
    source_id: ObjectId,
    constraint: SearchSelectionConstraint,
}

#[derive(Debug, Clone)]
struct TextChoiceProjection {
    options: Vec<String>,
    allow_arbitrary: bool,
    count: u32,
    action: TextChoiceAction,
    source_name: Option<String>,
}

/// Which `GameAction` a complete text answer becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextChoiceAction {
    ChooseOption,
    ChooseSecretAgendaNames,
}

#[derive(Debug, Clone, Copy)]
struct ShortcutReplyProjection {
    min_iteration: u32,
    max_iteration: u32,
}

/// CR 733.2a: one proposer's declaration, decoded into the vocabulary the OFFER side already
/// projects, so the responder's element is minted by the offer's producers rather than by a
/// second copy of them.
///
/// `segments` is positionally aligned with `projection.points`: the two come out of ONE `unzip`
/// of one accumulator at a single site, so they are built in lockstep. The type does not
/// enforce it — this struct can be built with a mismatched pair, which is why
/// `declared_sequence_preview` length-checks the entry it reads.
/// The entry for a point that declares no partition is EMPTY; otherwise it is aligned with that
/// point's own candidates and sums to the declared count, because a piecewise schedule's starts
/// are that partition's own prefix sums. WHICH entry an element is minted from is decided by
/// `allocation_point`'s index, not by this walk's order — see `declared_sequence_preview`.
#[derive(Debug, Clone)]
struct DeclaredSequence {
    projection: LoopShortcutProjection,
    segments: Vec<Vec<u32>>,
}

#[derive(Debug, Clone, PartialEq)]
enum LoopShortcutCandidateValue {
    Target(TargetRef),
    ConvokeObject(ObjectId),
    Mode(usize),
    May(crate::analysis::decision_template::MayChoiceOption),
    Unless(crate::analysis::decision_template::UnlessPaymentOption),
    ManaColor(ManaColor),
}

#[derive(Debug, Clone)]
struct LoopShortcutPointProjection {
    slot: crate::analysis::decision_template::DecisionSlot,
    kind: InteractionShortcutPointKind,
    min: u32,
    max: u32,
    unique: bool,
    ordered: bool,
    read_only: bool,
    candidate_indices: Vec<usize>,
}

#[derive(Debug, Clone)]
struct LoopShortcutProjection {
    count: InteractionShortcutCountSpec,
    /// CR 733.2a: the certificate's measured per-period signature, carried UNMULTIPLIED.
    /// The count-keyed magnitudes are minted downstream by `loop_shortcut_preview`, which
    /// needs the offer's interaction id to speak the published candidate ids — a binding
    /// this projection's own parameter list is pinned against holding.
    per_cycle: Option<crate::analysis::resource::PeriodSignature>,
    points: Vec<LoopShortcutPointProjection>,
    candidates: Vec<LoopShortcutCandidateValue>,
    /// The offer's `ShortcutDecisionSchema::suggestion` — the declaration a `template: None`
    /// declare resolves to — which every published count and an empty-pin completion are stated
    /// from when present.
    suggestion: Option<crate::analysis::decision_template::DecisionTemplate>,
    /// The offer's `ShortcutDecisionSchema::leading_aims`.
    leading_aims: Vec<(crate::analysis::decision_template::DecisionSlot, PlayerId)>,
    /// CR 733.2a: the outcome the declarer's selected ending reaches (`loop_shortcut_outcome`);
    /// `None` on a responder's copy, whose outcome rides `ShortcutReply` instead.
    outcome: Option<InteractionShortcutOutcome>,
}

#[derive(Debug, Clone)]
struct DirectChoiceProjection {
    actions: Vec<GameAction>,
}

#[derive(Debug, Clone)]
struct SideboardCardProjection {
    name: String,
    total: u32,
    current_main: u32,
}

#[derive(Debug, Clone)]
struct SideboardProjection {
    cards: Vec<SideboardCardProjection>,
    /// CR 100.2a / CR 100.4a: inclusive bounds on the main-deck total. The pool
    /// is invariant across the partition, so the minimum deck size and the
    /// sideboard cap both reduce to limits on this one number.
    min_main_total: u32,
    max_main_total: u32,
}

fn target_sequence_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<TargetSequenceProjection>, InteractionReasonCode> {
    let projection = match waiting_for {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } => {
            let slot = target_slots.get(selection.current_slot);
            let optional = slot.is_some_and(|slot| slot.optional);
            TargetSequenceProjection {
                candidates: selection.current_legal_targets.clone(),
                min: usize::from(!optional),
                max: 1,
                unique: true,
                action: TargetSequenceAction::ChooseTarget,
                keep: Vec::new(),
                // CR 601.2c: targets are announced one slot at a time, and each
                // slot carries its own effect, so the label is per-slot rather
                // than per-spell. A chained "destroy target creature. Draw a
                // card. Target player gains 2 life" announces two slots with
                // two different intents.
                intent: slot.map_or(InteractionIntentCode::Choose, |slot| {
                    target_intent(slot.effect_kind, slot.effect_detail)
                }),
            }
        }
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => {
            let slot = target_slots.get(selection.current_slot);
            let optional = slot.is_some_and(|slot| slot.optional);
            TargetSequenceProjection {
                candidates: selection.current_legal_targets.clone(),
                min: usize::from(!optional),
                max: 1,
                unique: true,
                action: TargetSequenceAction::ChooseTarget,
                keep: Vec::new(),
                // CR 601.2c: targets are announced one slot at a time, and each
                // slot carries its own effect, so the label is per-slot rather
                // than per-spell. A chained "destroy target creature. Draw a
                // card. Target player gains 2 life" announces two slots with
                // two different intents.
                intent: slot.map_or(InteractionIntentCode::Choose, |slot| {
                    target_intent(slot.effect_kind, slot.effect_detail)
                }),
            }
        }
        WaitingFor::MultiTargetSelection {
            legal_targets,
            min_targets,
            max_targets,
            ..
        } => TargetSequenceProjection {
            candidates: legal_targets
                .iter()
                .copied()
                .map(TargetRef::Object)
                .collect(),
            min: *min_targets,
            max: *max_targets,
            unique: true,
            action: TargetSequenceAction::SelectObjects,
            keep: Vec::new(),
            intent: InteractionIntentCode::Choose,
        },
        WaitingFor::ChooseObjectsSelection {
            eligible, min, max, ..
        } => TargetSequenceProjection {
            candidates: eligible.clone(),
            min: *min as usize,
            max: max
                .map(|maximum| maximum as usize)
                .unwrap_or(eligible.len())
                .min(eligible.len()),
            unique: true,
            action: TargetSequenceAction::SelectTargets,
            keep: Vec::new(),
            intent: InteractionIntentCode::Choose,
        },
        WaitingFor::EachPlayerCopyChosenSelection {
            eligible, min, max, ..
        } => TargetSequenceProjection {
            candidates: eligible.clone(),
            min: *min as usize,
            max: *max as usize,
            unique: true,
            action: TargetSequenceAction::SelectTargets,
            keep: Vec::new(),
            intent: InteractionIntentCode::Choose,
        },
        WaitingFor::ProliferateChoice { eligible, .. }
        | WaitingFor::TimeTravelChoice { eligible, .. } => TargetSequenceProjection {
            candidates: eligible.clone(),
            min: 0,
            max: eligible.len(),
            unique: true,
            action: TargetSequenceAction::SelectTargets,
            keep: Vec::new(),
            intent: InteractionIntentCode::Choose,
        },
        // CR 608.2d: "in any order" (Agonizing Memories). The first card
        // submitted ends on top of the library.
        WaitingFor::RevealChoice {
            cards,
            cardinality: ObjectSelectionCardinality::Exactly { count },
            ..
        } if waiting_for.reveal_choice_is_ordered() => TargetSequenceProjection {
            candidates: cards.iter().copied().map(TargetRef::Object).collect(),
            min: *count as usize,
            max: *count as usize,
            unique: true,
            action: TargetSequenceAction::SelectObjects,
            keep: Vec::new(),
            intent: InteractionIntentCode::Choose,
        },
        WaitingFor::RetargetChoice {
            scope,
            current_targets,
            slot_pools,
            legal_new_targets,
            ..
        } => {
            let (candidates, count, keep, action) = match scope {
                // CR 115.7a + INVARIANT SC (phase-rs/phase#8355 round-8 review
                // finding MED-2): admission for a `Single` submission is
                // `slot_pools[0]` (`engine::apply_retarget`'s `pool_for(0)`),
                // not the flat union — offering the union here can project a
                // candidate this projection's own reducer rejects, the same
                // defect fixed for `RetargetChoiceModal.tsx`. `slot_pools`
                // empty is the deliberate outer-empty compat fallback
                // (INVARIANT SC), where the union already equals the sole
                // position's real pool.
                crate::types::game_state::RetargetScope::Single
                | crate::types::game_state::RetargetScope::OneOf => (
                    slot_pools
                        .first()
                        .cloned()
                        .unwrap_or_else(|| legal_new_targets.clone()),
                    1,
                    Vec::new(),
                    TargetSequenceAction::Retarget,
                ),
                crate::types::game_state::RetargetScope::All => (
                    legal_new_targets.clone(),
                    current_targets.len(),
                    current_targets.clone(),
                    TargetSequenceAction::Retarget,
                ),
                // CR 115.7b: the new target is known; the pick is the announced
                // target that changes to it.
                crate::types::game_state::RetargetScope::ForcedTo(new_target) => {
                    let (positions, candidates) = current_targets
                        .iter()
                        .enumerate()
                        .filter(|(position, _)| {
                            slot_pools
                                .get(*position)
                                .is_some_and(|pool| pool.contains(new_target))
                        })
                        .map(|(position, target)| (position, target.clone()))
                        .unzip();
                    (
                        candidates,
                        1,
                        Vec::new(),
                        TargetSequenceAction::ReplaceOneTarget {
                            new_target: new_target.clone(),
                            positions,
                            target_count: current_targets.len(),
                        },
                    )
                }
            };
            TargetSequenceProjection {
                candidates,
                min: count,
                max: count,
                unique: false,
                action,
                keep,
                // CR 115.7: retargeting changes an existing spell's targets. The
                // intent belongs to that spell, not to this choice, and this
                // state carries no slot to read it from.
                intent: InteractionIntentCode::Choose,
            }
        }
        _ => return Ok(None),
    };
    if projection.candidates.len() > MAX_INTERACTION_LIST_LEN
        || projection.max > MAX_INTERACTION_LIST_LEN
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(projection))
}

fn category_selection_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<CategorySelectionProjection>, InteractionReasonCode> {
    let WaitingFor::CategoryChoice {
        categories,
        eligible_per_category,
        source_id,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };
    if categories.len() != eligible_per_category.len()
        || categories.len() > MAX_INTERACTION_LIST_LEN
    {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    }
    let candidate_count = eligible_per_category
        .iter()
        .try_fold(0usize, |count, candidates| {
            count.checked_add(candidates.len())
        })
        .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    if candidate_count > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let groups = eligible_per_category
        .iter()
        .enumerate()
        .map(|(group, eligible)| InteractionGroupConstraint {
            group: group as u32,
            min: u32::from(!eligible.is_empty()),
            max: u32::from(!eligible.is_empty()),
        })
        .collect();
    let candidates = categories
        .iter()
        .copied()
        .zip(eligible_per_category)
        .enumerate()
        .flat_map(|(group, (category, eligible))| {
            eligible
                .iter()
                .copied()
                .map(move |object_id| CategorySelectionCandidate {
                    group,
                    category,
                    object_id,
                })
        })
        .collect();
    Ok(Some(CategorySelectionProjection {
        groups,
        candidates,
        source_id: *source_id,
    }))
}

fn combat_relation_projection(
    waiting_for: &WaitingFor,
    expected_action: CombatRelationAction,
) -> Result<Option<CombatRelationProjection>, InteractionReasonCode> {
    let projection = match waiting_for {
        WaitingFor::DeclareAttackers {
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } if expected_action == CombatRelationAction::Attackers => {
            if valid_attacker_ids.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let legal_targets = valid_attacker_ids
                .iter()
                .map(|attacker_id| match valid_attack_targets_by_attacker {
                    Some(by_attacker) => by_attacker
                        .get(attacker_id)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    None => valid_attack_targets.as_slice(),
                })
                .collect::<Vec<_>>();
            let edge_count = legal_targets
                .iter()
                .try_fold(0usize, |count, targets| count.checked_add(targets.len()));
            if edge_count.is_none_or(|count| count > MAX_INTERACTION_LIST_LEN) {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let mut targets = Vec::new();
            let legal_target_indices = legal_targets
                .iter()
                .map(|legal| {
                    legal
                        .iter()
                        .map(|target| {
                            if let Some(index) = targets.iter().position(|candidate| {
                                matches!(candidate, CombatRelationTarget::Attack(candidate) if candidate == target)
                            }) {
                                index
                            } else {
                                targets.push(CombatRelationTarget::Attack(*target));
                                targets.len() - 1
                            }
                        })
                        .collect()
                })
                .collect();
            if targets.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            CombatRelationProjection {
                action: CombatRelationAction::Attackers,
                sources: valid_attacker_ids.clone(),
                targets,
                legal_target_indices,
                max: valid_attacker_ids.len(),
            }
        }
        WaitingFor::DeclareBlockers {
            valid_blocker_ids,
            valid_block_targets,
            ..
        } if expected_action == CombatRelationAction::Blockers => {
            if valid_blocker_ids.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let legal_targets = valid_blocker_ids
                .iter()
                .map(|blocker_id| {
                    valid_block_targets
                        .get(blocker_id)
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>();
            let edge_count = legal_targets
                .iter()
                .try_fold(0usize, |count, targets| count.checked_add(targets.len()))
                .ok_or(InteractionReasonCode::PayloadTooLarge)?;
            if edge_count > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let mut targets = Vec::new();
            let legal_target_indices = legal_targets
                .iter()
                .map(|legal| {
                    legal
                        .iter()
                        .map(|target| {
                            if let Some(index) = targets.iter().position(|candidate| {
                                matches!(candidate, CombatRelationTarget::Object(candidate) if candidate == target)
                            }) {
                                index
                            } else {
                                targets.push(CombatRelationTarget::Object(*target));
                                targets.len() - 1
                            }
                        })
                        .collect()
                })
                .collect();
            CombatRelationProjection {
                action: CombatRelationAction::Blockers,
                sources: valid_blocker_ids.clone(),
                targets,
                legal_target_indices,
                max: edge_count,
            }
        }
        WaitingFor::DeclareAttackers { .. } | WaitingFor::DeclareBlockers { .. } => {
            return Err(InteractionReasonCode::InvalidAuthorityState);
        }
        _ => return Ok(None),
    };
    let total_choices = projection
        .sources
        .len()
        .checked_add(projection.targets.len())
        .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    if total_choices > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(projection))
}

fn mana_route_projection(
    action: ManaGroupAction,
    routes: &[Vec<ManaType>],
    source_id: Option<ObjectId>,
) -> Result<ManaGroupProjection, InteractionReasonCode> {
    let Some(width) = routes.first().map(Vec::len) else {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    };
    let element_count = routes.iter().try_fold(0usize, |count, route| {
        if route.len() != width {
            None
        } else {
            count.checked_add(route.len())
        }
    });
    if width > MAX_INTERACTION_LIST_LEN
        || element_count.is_none_or(|count| count > MAX_INTERACTION_LIST_LEN)
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let mut candidates = Vec::new();
    for group in 0..width {
        let mut values = Vec::new();
        for route in routes {
            if !values.contains(&route[group]) {
                values.push(route[group]);
            }
        }
        candidates.extend(values.into_iter().map(|value| ManaGroupCandidate {
            group,
            value: ManaGroupCandidateValue::Mana(value),
        }));
    }
    Ok(ManaGroupProjection {
        action,
        groups: (0..width)
            .map(|group| InteractionGroupConstraint {
                group: group as u32,
                min: 1,
                max: 1,
            })
            .collect(),
        candidates,
        max_batch: 1,
        allow_cancel: false,
        source_id,
    })
}

fn mana_group_projection(
    waiting_for: &WaitingFor,
    expected_action: ManaGroupAction,
    external_pending: Option<&PendingCast>,
) -> Result<Option<ManaGroupProjection>, InteractionReasonCode> {
    let projection = match waiting_for {
        WaitingFor::PayManaAbilityMana {
            options,
            pending_mana_ability,
            ..
        } if expected_action == ManaGroupAction::PayManaAbility => mana_route_projection(
            expected_action,
            options,
            Some(pending_mana_ability.source_id),
        )?,
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::SingleColor { options },
            context,
            ..
        } if expected_action == ManaGroupAction::ChooseSingleColor => {
            if options.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let (max_batch, source_id) = match context {
                ManaChoiceContext::ManaAbility(pending) => (
                    pending
                        .batch_siblings
                        .len()
                        .saturating_add(1)
                        .min(u32::MAX as usize) as u32,
                    Some(pending.source_id),
                ),
                ManaChoiceContext::ResolvingEffect(_) => (1, None),
            };
            ManaGroupProjection {
                action: expected_action,
                groups: vec![InteractionGroupConstraint {
                    group: 0,
                    min: 1,
                    max: 1,
                }],
                candidates: options
                    .iter()
                    .copied()
                    .map(|value| ManaGroupCandidate {
                        group: 0,
                        value: ManaGroupCandidateValue::Mana(value),
                    })
                    .collect(),
                max_batch,
                allow_cancel: false,
                source_id,
            }
        }
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::Combination { options },
            ..
        } if expected_action == ManaGroupAction::ChooseCombination => {
            mana_route_projection(expected_action, options, None)?
        }
        WaitingFor::ChooseManaColor {
            choice: ManaChoicePrompt::AnyCombination { count, options },
            ..
        } if expected_action == ManaGroupAction::ChooseAnyCombination => {
            let candidate_count = count
                .checked_mul(options.len())
                .ok_or(InteractionReasonCode::PayloadTooLarge)?;
            if *count > MAX_INTERACTION_LIST_LEN || candidate_count > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            ManaGroupProjection {
                action: expected_action,
                groups: (0..*count)
                    .map(|group| InteractionGroupConstraint {
                        group: group as u32,
                        min: 1,
                        max: 1,
                    })
                    .collect(),
                candidates: (0..*count)
                    .flat_map(|group| {
                        options
                            .iter()
                            .copied()
                            .map(move |value| ManaGroupCandidate {
                                group,
                                value: ManaGroupCandidateValue::Mana(value),
                            })
                    })
                    .collect(),
                max_batch: 1,
                allow_cancel: false,
                source_id: None,
            }
        }
        WaitingFor::PhyrexianPayment {
            spell_object,
            shards,
            ..
        } if expected_action == ManaGroupAction::Phyrexian => {
            if shards.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let candidates = shards
                .iter()
                .enumerate()
                .flat_map(|(group, shard)| {
                    let values = match shard.options {
                        ShardOptions::ManaOrLife => {
                            &[ShardChoice::PayMana, ShardChoice::PayLife][..]
                        }
                        ShardOptions::ManaOnly => &[ShardChoice::PayMana][..],
                        ShardOptions::LifeOnly => &[ShardChoice::PayLife][..],
                    };
                    values
                        .iter()
                        .copied()
                        .map(move |choice| ManaGroupCandidate {
                            group,
                            value: ManaGroupCandidateValue::Phyrexian {
                                choice,
                                color: shard.color,
                            },
                        })
                })
                .collect::<Vec<_>>();
            if candidates.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            ManaGroupProjection {
                action: expected_action,
                groups: (0..shards.len())
                    .map(|group| InteractionGroupConstraint {
                        group: group as u32,
                        min: 1,
                        max: 1,
                    })
                    .collect(),
                candidates,
                max_batch: 1,
                allow_cancel: waiting_for.allows_cancel_cast(external_pending),
                source_id: Some(*spell_object),
            }
        }
        WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::PhyrexianPayment { .. } => {
            return Err(InteractionReasonCode::InvalidAuthorityState);
        }
        _ => return Ok(None),
    };
    if projection.candidates.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(projection))
}

fn mode_sequence_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<ModeSequenceProjection>, InteractionReasonCode> {
    let (modal, unavailable_modes, allow_cancel, source_id) = match waiting_for {
        WaitingFor::ModeChoice {
            modal,
            unavailable_modes,
            pending_cast,
            ..
        } => (modal, unavailable_modes, true, pending_cast.object_id),
        WaitingFor::AbilityModeChoice {
            modal,
            unavailable_modes,
            is_activated,
            source_id,
            ..
        } => (modal, unavailable_modes, *is_activated, *source_id),
        _ => return Ok(None),
    };
    if modal.mode_count > MAX_INTERACTION_LIST_LEN
        || modal
            .mode_descriptions
            .iter()
            .any(|description| description.len() > MAX_INTERACTION_STRING_LEN)
        || (!modal.mode_pawprints.is_empty() && modal.mode_pawprints.len() < modal.mode_count)
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let indices = (0..modal.mode_count)
        .filter(|&index| {
            !crate::types::game_state::UnavailableMode::contains_index(unavailable_modes, index)
        })
        .collect::<Vec<_>>();
    let max = if modal.mode_pawprints.is_empty() {
        if modal.allow_repeat_modes {
            modal.max_choices
        } else {
            modal.max_choices.min(indices.len())
        }
    } else if modal.allow_repeat_modes {
        #[expect(clippy::disallowed_methods, reason = "printed pawprint weights")]
        let minimum_weight = indices
            .iter()
            .map(|index| modal.mode_pawprints[*index] as usize)
            .min()
            .ok_or(InteractionReasonCode::InvalidAuthorityState)?;
        if minimum_weight == 0 {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        modal.max_choices / minimum_weight
    } else {
        indices.len()
    };
    if max > MAX_INTERACTION_LIST_LEN || modal.min_choices > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let descriptions = indices
        .iter()
        .map(|index| modal.mode_descriptions.get(*index).cloned())
        .collect();
    Ok(Some(ModeSequenceProjection {
        indices,
        descriptions,
        min: modal.min_choices,
        max,
        unique: !modal.allow_repeat_modes,
        allow_cancel,
        source_id,
    }))
}

fn outside_selection_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<OutsideSelectionProjection>, InteractionReasonCode> {
    let WaitingFor::OutsideGameChoice {
        choices,
        count,
        up_to,
        source_id,
        constraint,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };
    let candidate_count = choices.iter().try_fold(0usize, |total, choice| {
        if choice.name.len() > MAX_INTERACTION_STRING_LEN {
            None
        } else {
            total.checked_add(match &choice.source {
                OutsideGameChoiceSource::Sideboard { .. } => choice.count as usize,
                // Cap the Limited basic-land supply (MTR 7.2) to the
                // prompt's selection count so `candidate_count` stays small.
                OutsideGameChoiceSource::LimitedBasicLand { .. } => {
                    choice.count.min(*count as u32) as usize
                }
                // CR 400.11b + CR 406.3: a single physical card each.
                OutsideGameChoiceSource::FaceUpExile { .. }
                | OutsideGameChoiceSource::BoosterPack { .. }
                | OutsideGameChoiceSource::Companion { .. } => 1,
            })
        }
    });
    if *count > MAX_INTERACTION_LIST_LEN
        || candidate_count.is_none_or(|count| count > MAX_INTERACTION_LIST_LEN)
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let candidates = choices
        .iter()
        .flat_map(|choice| {
            let selection = match &choice.source {
                OutsideGameChoiceSource::Sideboard {
                    sideboard_index, ..
                } => OutsideGameSelection::Sideboard {
                    sideboard_index: *sideboard_index,
                },
                OutsideGameChoiceSource::FaceUpExile { object_id } => {
                    OutsideGameSelection::FaceUpExile {
                        object_id: *object_id,
                    }
                }
                OutsideGameChoiceSource::BoosterPack { pack_slot, .. } => {
                    OutsideGameSelection::BoosterPack {
                        pack_slot: *pack_slot,
                    }
                }
                OutsideGameChoiceSource::Companion { .. } => OutsideGameSelection::Companion,
                OutsideGameChoiceSource::LimitedBasicLand { land_type, .. } => {
                    OutsideGameSelection::LimitedBasicLand {
                        land_type: *land_type,
                    }
                }
            };
            let copies = match &choice.source {
                OutsideGameChoiceSource::Sideboard { .. } => choice.count as usize,
                OutsideGameChoiceSource::LimitedBasicLand { .. } => {
                    choice.count.min(*count as u32) as usize
                }
                OutsideGameChoiceSource::FaceUpExile { .. }
                | OutsideGameChoiceSource::BoosterPack { .. }
                | OutsideGameChoiceSource::Companion { .. } => 1,
            };
            (0..copies).map(move |_| OutsideSelectionCandidate {
                selection: selection.clone(),
                name: choice.name.clone(),
            })
        })
        .collect();
    Ok(Some(OutsideSelectionProjection {
        candidates,
        min: if *up_to { 0 } else { *count },
        max: *count,
        source_id: *source_id,
        constraint: constraint.clone(),
    }))
}

fn text_choice_projection(
    waiting_for: &WaitingFor,
    filtered_state: &GameState,
) -> Result<Option<TextChoiceProjection>, InteractionReasonCode> {
    // CR 702.106a / CR 702.106f: an agenda may name any card, so its names are
    // typed and arrive as one answer. Publishing a finite list would limit the
    // chooser to it; the reducer validates what they submit.
    if let WaitingFor::SecretAgendaChoice {
        object_id,
        name_count,
        ..
    } = waiting_for
    {
        let source_name = filtered_state
            .objects
            .get(object_id)
            .map(|object| object.name.clone());
        if source_name
            .as_ref()
            .is_some_and(|name| name.len() > MAX_INTERACTION_STRING_LEN)
        {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        return Ok(Some(TextChoiceProjection {
            options: Vec::new(),
            allow_arbitrary: true,
            count: u32::from(*name_count),
            action: TextChoiceAction::ChooseSecretAgendaNames,
            source_name,
        }));
    }
    let WaitingFor::NamedChoice {
        choice_type,
        options,
        source,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };
    if options.len() > MAX_INTERACTION_LIST_LEN
        || options
            .iter()
            .any(|option| option.len() > MAX_INTERACTION_STRING_LEN)
        || source
            .as_ref()
            .is_some_and(|source| source.prompt.display_name.len() > MAX_INTERACTION_STRING_LEN)
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(TextChoiceProjection {
        options: options.clone(),
        // CR 201.4: free entry is the OPEN card-name prompt only. A closed
        // Oracle-listed domain (Garth One-Eye) enumerates its options, and a
        // domain that still accepted an arbitrary name would not be a domain.
        allow_arbitrary: matches!(choice_type, ChoiceType::CardName { options, .. } if options.is_empty()),
        count: 1,
        action: TextChoiceAction::ChooseOption,
        source_name: source
            .as_ref()
            .map(|source| source.prompt.display_name.clone()),
    }))
}

fn shortcut_reply_projection(waiting_for: &WaitingFor) -> Option<ShortcutReplyProjection> {
    let WaitingFor::RespondToShortcut { proposal, .. } = waiting_for else {
        return None;
    };
    // CR 733.2b: the proposal states which places it admits; this publishes that range's two
    // ends verbatim, never a second derivation of them. The engine stays the authority inside
    // that range: a place above the budget it drives is refused at the responder's seam though
    // the published range admits it; `the_published_range_and_the_reducer_agree_below_the_budget_and_part_above_it`
    // pins both sides. An empty range therefore arrives with its floor above its ceiling, which the
    // submission guard reads as admitting no place at all.
    let places = proposal.shortening_places();
    Some(ShortcutReplyProjection {
        min_iteration: *places.start(),
        max_iteration: *places.end(),
    })
}

fn payment_window_mana_actions(state: &GameState, player: PlayerId) -> Vec<GameAction> {
    let mut actions = super::mana_sources::mana_actions_for_player(state, player, EXPLICIT_MANA);
    let has_written_tap_announcement = |source: ObjectId, index: usize| {
        state
            .objects
            .get(&source)
            .and_then(|object| object.abilities.get(index))
            .and_then(|ability| ability.cost.as_ref())
            .is_some_and(super::casting_costs::activation_has_announced_tap_count)
    };
    if actions.iter().any(|action| {
        matches!(action, GameAction::ActivateAbility { source_id, ability_index, .. }
            if has_written_tap_announcement(*source_id, *ability_index))
    }) {
        actions.extend(
            super::mana_sources::mana_source_selections(state, player, EXPLICIT_MANA)
                .into_iter()
                .filter(|selection| {
                    selection.ability_index.is_some_and(|index| {
                        has_written_tap_announcement(selection.source.object_id, index)
                    })
                })
                .filter(|selection| {
                    !matches!(
                        super::mana_sources::priority_mana_route(state, selection),
                        Some(super::mana_sources::PriorityManaRoute::LandTap)
                    )
                })
                .map(|selection| GameAction::ActivateManaSource { selection }),
        );
    }
    actions
}

fn mana_payment_direct_actions(
    state: &GameState,
    player: PlayerId,
    convoke_mode: Option<ConvokeMode>,
) -> Result<Vec<GameAction>, InteractionReasonCode> {
    let has_delve = state
        .pending_cast
        .as_ref()
        .is_some_and(|pending| super::casting::pending_has_delve_payment(state, player, pending));
    let activation_upper_bound = state
        .battlefield
        .iter()
        .try_fold(0usize, |count, object_id| {
            let object = state.objects.get(object_id)?;
            count.checked_add(object.abilities.len().saturating_add(1))
        });
    if activation_upper_bound.is_none_or(|count| count > MAX_INTERACTION_LIST_LEN) {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let mut actions = payment_window_mana_actions(state, player);
    // CR 605.3b: the undos offered are the reducer-accepted ones, from the
    // single check that also publishes the board's undo affordance.
    let tapped_for_mana = super::mana_sources::undoable_mana_taps(state, player);
    let pool = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .ok_or(InteractionReasonCode::InvalidAuthorityState)?;
    let pinned = state
        .pending_cast
        .as_ref()
        .map(|pending| pending.pinned_pool_units.as_slice())
        .unwrap_or_default();
    let convoke_upper_bound = match convoke_mode {
        None => 0,
        Some(ConvokeMode::Delve) => 0,
        Some(mode) => state
            .battlefield
            .iter()
            .filter_map(|object_id| state.objects.get(object_id))
            .filter(|object| !crate::game::restrictions::object_cant_tap(state, object.id))
            .map(|object| match mode {
                ConvokeMode::Convoke
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        object,
                        player,
                        ConvokeMode::Convoke,
                    ) =>
                {
                    1usize.saturating_add(object.color.len())
                }
                ConvokeMode::Waterbend
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        object,
                        player,
                        ConvokeMode::Waterbend,
                    ) =>
                {
                    1
                }
                ConvokeMode::Improvise
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        object,
                        player,
                        ConvokeMode::Improvise,
                    ) =>
                {
                    1
                }
                ConvokeMode::Convoke | ConvokeMode::Waterbend | ConvokeMode::Improvise => 0,
                ConvokeMode::Delve => unreachable!("delve counted from all zone objects"),
            })
            .try_fold(0usize, |count, choices| count.checked_add(choices))
            .ok_or(InteractionReasonCode::PayloadTooLarge)?,
    };
    let delve_upper_bound = if has_delve {
        state
            .objects
            .values()
            .filter(|object| object.is_delve_eligible(state, player))
            .count()
    } else {
        0
    };
    let total_upper_bound = actions
        .len()
        .checked_add(tapped_for_mana.len())
        .and_then(|count| count.checked_add(pool.mana_pool.total()))
        .and_then(|count| count.checked_add(convoke_upper_bound))
        .and_then(|count| count.checked_add(delve_upper_bound))
        .and_then(|count| count.checked_add(2))
        .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    if total_upper_bound > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    actions.push(GameAction::PassPriority);
    if state
        .waiting_for
        .allows_cancel_cast(state.pending_cast.as_deref())
    {
        actions.push(GameAction::CancelCast);
    }
    let mut undo_seen = HashSet::with_capacity(tapped_for_mana.len());
    actions.extend(
        tapped_for_mana
            .iter()
            .copied()
            .filter(|object_id| undo_seen.insert(*object_id))
            .map(|object_id| GameAction::UntapLandForMana { object_id }),
    );
    actions.extend(pool_pin_actions(&pool.mana_pool, pinned));
    if has_delve {
        actions.extend(state.objects.values().filter_map(|object| {
            state
                .is_delve_selectable(player, object.id)
                .then_some(GameAction::TapForConvoke {
                    object_id: object.id,
                    mana_type: ManaType::Colorless,
                })
        }));
    }
    match convoke_mode {
        None | Some(ConvokeMode::Delve) => {}
        Some(mode) => {
            let cost_shards = state
                .pending_cast
                .as_ref()
                .and_then(|pending| match &pending.cost {
                    ManaCost::Cost { shards, .. } => Some(shards.as_slice()),
                    ManaCost::NoCost
                    | ManaCost::SelfManaCost
                    | ManaCost::SelfManaValue
                    | ManaCost::SelfManaCostReduced { .. } => None,
                });
            let waterbend_taps_remaining = match mode {
                ConvokeMode::Waterbend => super::casting::waterbend_taps_remaining(state, player),
                ConvokeMode::Convoke | ConvokeMode::Improvise | ConvokeMode::Delve => 0,
            };
            for object_id in &state.battlefield {
                let Some(object) = state.objects.get(object_id) else {
                    continue;
                };
                if crate::game::restrictions::object_cant_tap(state, *object_id) {
                    continue;
                }
                match mode {
                    ConvokeMode::Convoke
                        if crate::game::casting::tap_payment_eligible(
                            state,
                            object,
                            player,
                            ConvokeMode::Convoke,
                        ) =>
                    {
                        actions.push(GameAction::TapForConvoke {
                            object_id: *object_id,
                            mana_type: ManaType::Colorless,
                        });
                        actions.extend(object.color.iter().filter_map(|color| {
                            if cost_shards.is_some_and(|shards| {
                                !shards.iter().any(|shard| shard.contributes_to(*color))
                            }) {
                                None
                            } else {
                                Some(GameAction::TapForConvoke {
                                    object_id: *object_id,
                                    mana_type: super::mana_sources::mana_color_to_type(color),
                                })
                            }
                        }));
                    }
                    // CR 701.67a: no tap past the waterbend cost's generic count.
                    ConvokeMode::Waterbend
                        if crate::game::casting::tap_payment_eligible(
                            state,
                            object,
                            player,
                            ConvokeMode::Waterbend,
                        ) && waterbend_taps_remaining > 0 =>
                    {
                        actions.push(GameAction::TapForConvoke {
                            object_id: *object_id,
                            mana_type: ManaType::Colorless,
                        });
                    }
                    ConvokeMode::Improvise
                        if crate::game::casting::tap_payment_eligible(
                            state,
                            object,
                            player,
                            ConvokeMode::Improvise,
                        ) =>
                    {
                        actions.push(GameAction::TapForConvoke {
                            object_id: *object_id,
                            mana_type: ManaType::Colorless,
                        });
                    }
                    ConvokeMode::Convoke | ConvokeMode::Waterbend | ConvokeMode::Improvise => {}
                    ConvokeMode::Delve => unreachable!("delve handled separately"),
                }
            }
        }
    }
    Ok(actions)
}

/// CR 118.3a: one pin or unpin choice per spendable pool unit.
fn pool_pin_actions<'a>(
    pool: &'a ManaPool,
    pinned: &'a [ManaPipId],
) -> impl Iterator<Item = GameAction> + 'a {
    pool.units()
        .filter(|unit| unit.pip_id.0 != 0)
        .map(move |unit| {
            if pinned.contains(&unit.pip_id) {
                GameAction::UnspendPoolMana {
                    pip_id: unit.pip_id,
                }
            } else {
                GameAction::SpendPoolMana {
                    pip_id: unit.pip_id,
                }
            }
        })
}

fn direct_choice_projection(
    waiting_for: &WaitingFor,
    state: &GameState,
    authoritative_state: &GameState,
    semantic_owner: PlayerId,
) -> Result<Option<DirectChoiceProjection>, InteractionReasonCode> {
    let actions = match waiting_for {
        WaitingFor::ManaPayment {
            player,
            convoke_mode,
        } => {
            if *player != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            mana_payment_direct_actions(state, *player, *convoke_mode)?
        }
        WaitingFor::ManaSourceSelection {
            player, options, ..
        } => {
            if *player != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            let mut actions = options
                .iter()
                .cloned()
                .map(|selection| GameAction::ActivateManaSource { selection })
                .collect::<Vec<_>>();
            actions.push(GameAction::BackToManaPayment);
            actions
        }
        // CR 605.3a + CR 734.1: the window's moves are the mana activations and
        // withdrawing the pending activation.
        WaitingFor::ManaAbilityManaPayment {
            player,
            pending_mana_ability,
        } => {
            if *player != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            let mut actions = payment_window_mana_actions(state, *player);
            // CR 601.2g-h + CR 118.3a: a manual window adds confirming and
            // directing pool units.
            if super::casting::payment_mode_pays_mana_manually(pending_mana_ability.payment_mode) {
                let payer = state
                    .players
                    .iter()
                    .find(|candidate| candidate.id == *player)
                    .ok_or(InteractionReasonCode::InvalidAuthorityState)?;
                actions.push(GameAction::PassPriority);
                actions.extend(pool_pin_actions(
                    &payer.mana_pool,
                    &pending_mana_ability.pinned_pool_units,
                ));
            }
            if actions.len() >= MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            actions.push(GameAction::CancelCast);
            actions
        }
        WaitingFor::PrecastCopyShortcutOffer {
            epoch, route_count, ..
        } => {
            if *route_count != 1 {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            vec![
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: PrecastCopyShortcutResponse::Propose { route_id: *epoch },
                },
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: PrecastCopyShortcutResponse::Decline,
                },
            ]
        }
        WaitingFor::RespondToPrecastCopyShortcut {
            player,
            epoch,
            breakpoint_ids,
            ..
        } => {
            if breakpoint_ids.len() > MAX_INTERACTION_LIST_LEN
                || breakpoint_ids.iter().collect::<HashSet<_>>().len() != breakpoint_ids.len()
            {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            // CR 733.2b: offer a Shorten only where the reducer accepts it (the same gate, asked on
            // the authoritative state: the private route and the responder's real hand are not on
            // a viewer-filtered copy). Only the responder's own opportunity is built from this, so
            // the answer reaches no other seat.
            let admitted = super::precast_copy_shortcut::admitted_shorten_breakpoints(
                authoritative_state,
                *player,
                *epoch,
                breakpoint_ids,
            );
            std::iter::once(GameAction::PrecastCopyShortcut {
                epoch: *epoch,
                response: PrecastCopyShortcutResponse::Accept,
            })
            .chain(
                admitted
                    .into_iter()
                    .map(|breakpoint_id| GameAction::PrecastCopyShortcut {
                        epoch: *epoch,
                        response: PrecastCopyShortcutResponse::Shorten { breakpoint_id },
                    }),
            )
            .collect()
        }
        WaitingFor::CommanderZoneChoice { player, .. } => {
            if *player != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            vec![
                GameAction::DecideOptionalEffect { accept: true },
                GameAction::DecideOptionalEffect { accept: false },
            ]
        }
        WaitingFor::UntapChoice {
            player, candidates, ..
        } => {
            if *player != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            if candidates
                .len()
                .checked_mul(2)
                .is_none_or(|count| count > MAX_INTERACTION_LIST_LEN)
            {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            candidates
                .iter()
                .flat_map(|object_id| {
                    [true, false].map(|untap| GameAction::ChooseUntap {
                        object_id: *object_id,
                        untap,
                    })
                })
                .collect()
        }
        _ => return Ok(None),
    };
    Ok(Some(DirectChoiceProjection { actions }))
}

fn sideboard_projection(
    waiting_for: &WaitingFor,
    state: &GameState,
    semantic_owner: PlayerId,
) -> Result<Option<SideboardProjection>, InteractionReasonCode> {
    let WaitingFor::BetweenGamesSideboard { player, .. } = waiting_for else {
        return Ok(None);
    };
    if *player != semantic_owner {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    }
    let pool = state
        .deck_pools
        .iter()
        .find(|pool| pool.player == semantic_owner)
        .ok_or(InteractionReasonCode::InvalidAuthorityState)?;
    let mut totals = BTreeMap::<String, u32>::new();
    for entry in pool
        .registered_main
        .iter()
        .chain(pool.registered_sideboard.iter())
    {
        if entry.card.name.len() > MAX_INTERACTION_STRING_LEN {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        let total = totals.entry(entry.card.name.clone()).or_default();
        *total = total
            .checked_add(entry.count)
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    }
    if totals.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let mut current_main = BTreeMap::<&str, u32>::new();
    for entry in pool.current_main.iter() {
        let count = current_main.entry(entry.card.name.as_str()).or_default();
        *count = count
            .checked_add(entry.count)
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    }
    // The partition is over the whole registered pool, so the main-deck total
    // can range up to every card the player owns for this match.
    let pool_total = totals
        .values()
        .try_fold(0u32, |total, count| total.checked_add(*count));
    let Some(max_main_total) = pool_total else {
        return Err(InteractionReasonCode::PayloadTooLarge);
    };
    // CR 100.2a / CR 100.4a: `handle_submit_sideboard` is the authority; take
    // its bounds verbatim so this projection can never be stricter than what
    // the engine will actually accept. Because the pool is invariant, the
    // sideboard cap is equivalent to a floor on the main-deck total.
    let (min_main_deck_size, max_sideboard_size) =
        crate::game::match_flow::sideboard_submission_bounds(state, semantic_owner);
    let min_main_total = match max_sideboard_size {
        Some(max) => min_main_deck_size.max(max_main_total.saturating_sub(max)),
        None => min_main_deck_size,
    };
    let cards = totals
        .into_iter()
        .map(|(name, total)| SideboardCardProjection {
            current_main: current_main.get(name.as_str()).copied().unwrap_or(0),
            name,
            total,
        })
        .collect();
    Ok(Some(SideboardProjection {
        cards,
        min_main_total,
        max_main_total,
    }))
}

fn attack_target_ref(target: &AttackTarget) -> TargetRef {
    match target {
        AttackTarget::Player(player) => TargetRef::Player(*player),
        AttackTarget::Planeswalker(object_id) | AttackTarget::Battle(object_id) => {
            TargetRef::Object(*object_id)
        }
    }
}

fn amount_assignment_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<AmountAssignmentProjection<'_>>, InteractionReasonCode> {
    let projection = match waiting_for {
        WaitingFor::AssignBlockerDamage {
            total_damage,
            attackers,
            ..
        } => AmountAssignmentProjection {
            candidates: attackers
                .iter()
                .copied()
                .map(|object_id| AssignmentCandidate {
                    kind: AssignmentCandidateKind::Object(object_id),
                    available: *total_damage,
                })
                .collect(),
            min_total: *total_damage,
            max_total: *total_damage,
            exact_total: Some(*total_damage),
            action: AmountAssignmentAction::BlockerDamage,
        },
        WaitingFor::DistributeAmong {
            total,
            targets,
            scope,
            ..
        } => {
            let coverage = DistributionCoverage::of(scope);
            let candidates = match coverage {
                DistributionCoverage::Occurrences(rows) => rows
                    .iter()
                    .map(|row| AssignmentCandidate {
                        kind: AssignmentCandidateKind::Target(row.recipient.clone()),
                        available: row.max,
                    })
                    .collect(),
                DistributionCoverage::EveryRecipient | DistributionCoverage::AnySubset => targets
                    .iter()
                    .map(|target| AssignmentCandidate {
                        kind: AssignmentCandidateKind::Target(target.clone()),
                        available: *total,
                    })
                    .collect(),
            };
            AmountAssignmentProjection {
                candidates,
                min_total: *total,
                max_total: *total,
                exact_total: Some(*total),
                action: AmountAssignmentAction::DistributeAmong(coverage),
            }
        }
        WaitingFor::MoveCountersDistribution {
            available,
            destinations,
            ..
        } => {
            let count = available
                .len()
                .checked_mul(destinations.len())
                .ok_or(InteractionReasonCode::PayloadTooLarge)?;
            if count > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            let max_total = available
                .iter()
                .try_fold(0u32, |total, (_, count)| total.checked_add(*count))
                .ok_or(InteractionReasonCode::PayloadTooLarge)?;
            AmountAssignmentProjection {
                candidates: available
                    .iter()
                    .flat_map(|(counter_type, count)| {
                        destinations
                            .iter()
                            .map(move |destination_id| AssignmentCandidate {
                                kind: AssignmentCandidateKind::CounterMove {
                                    destination_id: *destination_id,
                                    counter_type: counter_type.clone(),
                                },
                                available: *count,
                            })
                    })
                    .collect(),
                min_total: 0,
                max_total,
                exact_total: None,
                action: AmountAssignmentAction::MoveCounters,
            }
        }
        WaitingFor::RemoveCountersChoice {
            available,
            max_total,
            min_total,
            optionality,
            ..
        } => {
            let available_total = available
                .iter()
                .flat_map(|budget| &budget.counters)
                .fold(0u32, |total, (_, count)| total.saturating_add(*count));
            AmountAssignmentProjection {
                candidates: available
                    .iter()
                    .flat_map(CounterRemovalBudget::rows)
                    .map(|row| AssignmentCandidate {
                        kind: AssignmentCandidateKind::CounterRemove {
                            object_id: row.object_id,
                            counter_type: row.counter_type.clone(),
                        },
                        available: row.count,
                    })
                    .collect(),
                // CR 608.2d: the prompt's published minimum, the same value the
                // reducer enforces.
                min_total: *min_total,
                max_total: max_total.unwrap_or(available_total),
                exact_total: None,
                action: AmountAssignmentAction::RemoveCounters {
                    optionality: *optionality,
                },
            }
        }
        _ => return Ok(None),
    };
    if projection.candidates.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(projection))
}

fn damage_assignment_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<DamageAssignmentProjection>, InteractionReasonCode> {
    let WaitingFor::AssignCombatDamage {
        total_damage,
        blockers,
        assignment_modes,
        trample,
        attack_target,
        pw_controller,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };
    let has_trample_target = trample.is_some();
    let has_controller_target = pw_controller.is_some();
    let count =
        blockers.len() + usize::from(has_trample_target) + usize::from(has_controller_target);
    if count > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    let mut candidates: Vec<_> = blockers
        .iter()
        .map(|slot| AssignmentCandidate {
            kind: AssignmentCandidateKind::Object(slot.blocker_id),
            available: *total_damage,
        })
        .collect();
    if has_trample_target {
        candidates.push(AssignmentCandidate {
            kind: AssignmentCandidateKind::Target(attack_target_ref(attack_target)),
            available: *total_damage,
        });
    }
    if let Some(controller) = pw_controller {
        candidates.push(AssignmentCandidate {
            kind: AssignmentCandidateKind::Target(TargetRef::Player(*controller)),
            available: *total_damage,
        });
    }
    let modes = assignment_modes
        .iter()
        .map(|mode| match mode {
            CombatDamageAssignmentMode::Normal => InteractionDamageAssignmentMode::Normal,
            CombatDamageAssignmentMode::AsThoughUnblocked => {
                InteractionDamageAssignmentMode::AsThoughUnblocked
            }
        })
        .collect();
    Ok(Some(DamageAssignmentProjection {
        candidates,
        total: normal_assignment_total(*total_damage, blockers, *trample),
        modes,
        blocker_count: blockers.len(),
        has_trample_target,
        has_controller_target,
    }))
}

/// CR 603.3b: the controller may choose any permutation of their simultaneous triggers.
fn trigger_order_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<TriggerOrderProjection>, InteractionReasonCode> {
    let WaitingFor::OrderTriggers { triggers, .. } = waiting_for else {
        return Ok(None);
    };
    if triggers.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(TriggerOrderProjection {
        count: triggers.len(),
    }))
}

fn coin_keep_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<CoinKeepProjection>, InteractionReasonCode> {
    let WaitingFor::CoinFlipKeepChoice { sets, .. } = waiting_for else {
        return Ok(None);
    };
    if sets.iter().map(Vec::len).sum::<usize>() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(CoinKeepProjection {
        groups: (0..sets.len())
            .map(|set| InteractionGroupConstraint {
                group: set as u32,
                min: 1,
                max: 1,
            })
            .collect(),
        candidates: sets
            .iter()
            .enumerate()
            .flat_map(|(set, coins)| {
                (0..coins.len()).map(move |index| CoinKeepCandidate { set, index })
            })
            .collect(),
    }))
}

fn die_ignore_projection(
    waiting_for: &WaitingFor,
) -> Result<Option<DieIgnoreProjection>, InteractionReasonCode> {
    // CR 706.6: ignore K of N rolls, but only from the tied-lowest set the engine
    // already narrowed — the client must not decide which roll is lowest.
    let WaitingFor::DieKeepChoice {
        results,
        ignorable_indices,
        ignore_count,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };
    if results.len() > MAX_INTERACTION_LIST_LEN
        || *ignore_count > ignorable_indices.len()
        || ignorable_indices
            .iter()
            .any(|index| *index >= results.len())
    {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(DieIgnoreProjection {
        pick_count: *ignore_count,
        selectable_indices: ignorable_indices.clone(),
    }))
}

// CR 608.2d: only a standing bid can be declined. At the maximum
// the sole exact choice is decline, with no numeric schema.
fn number_alternative(
    state: &GameState,
    id: &InteractionId,
) -> Option<(InteractionChoice, GameAction)> {
    if state.waiting_for.is_turn_face_up_announcement() {
        return Some((cancel_choice(id), GameAction::CancelCast));
    }
    if matches!(
        state.waiting_for,
        WaitingFor::AuctionBid {
            high: Some(_),
            raise: Some(_),
            ..
        }
    ) {
        let action = GameAction::SubmitBid { amount: None };
        return Some((
            InteractionChoice {
                id: interaction_choice_id(id, 'd', 0),
                surfaces: action_surfaces(&action, state),
                status: InteractionChoiceStatus::Available,
            },
            action,
        ));
    }
    None
}

fn number_projection(waiting_for: &WaitingFor) -> Option<NumberProjection> {
    match waiting_for {
        WaitingFor::AuctionBid {
            raise: Some(crate::types::ability::FreeEntry::Number { min, max }),
            ..
        } => Some(NumberProjection {
            min: *min,
            max: *max,
            action: NumberResponseAction::SubmitBid,
        }),
        WaitingFor::ChooseXValue { min, max, .. } => Some(NumberProjection {
            min: *min,
            max: *max,
            action: NumberResponseAction::ChooseX,
        }),
        WaitingFor::PayAmountChoice { min, max, .. } => Some(NumberProjection {
            min: *min,
            max: *max,
            action: NumberResponseAction::PayAmount,
        }),
        WaitingFor::AssistPayment { max_generic, .. } => Some(NumberProjection {
            min: 0,
            max: *max_generic,
            action: NumberResponseAction::AssistPayment,
        }),
        _ => None,
    }
}

/// Rename `game::derived_views::UnboundedFamily` into its projection-layer code.
///
/// A pure rename on purpose: `family_of` stays the SINGLE authority for which axis groups
/// into which family, so this function makes no grouping decision of its own and cannot
/// drift from it. Exhaustive with no wildcard — a new family must choose a code here.
///
/// Mirrors `comparator_dto` above: the engine owns the fact, and the projection layer owns
/// the name it crosses the wire under.
fn preview_family(family: UnboundedFamily) -> InteractionShortcutPreviewFamily {
    match family {
        UnboundedFamily::Mana => InteractionShortcutPreviewFamily::Mana,
        UnboundedFamily::Life => InteractionShortcutPreviewFamily::Life,
        UnboundedFamily::Damage => InteractionShortcutPreviewFamily::Damage,
        UnboundedFamily::Mill => InteractionShortcutPreviewFamily::Mill,
        UnboundedFamily::Counters => InteractionShortcutPreviewFamily::Counters,
        UnboundedFamily::Tokens => InteractionShortcutPreviewFamily::Tokens,
        UnboundedFamily::Cards => InteractionShortcutPreviewFamily::Cards,
        UnboundedFamily::Casts => InteractionShortcutPreviewFamily::Casts,
        UnboundedFamily::Combats => InteractionShortcutPreviewFamily::Combats,
        UnboundedFamily::Turns => InteractionShortcutPreviewFamily::Turns,
        UnboundedFamily::Triggers => InteractionShortcutPreviewFamily::Triggers,
    }
}

/// The single site at which a resource axis becomes a published preview key.
///
/// Both halves are `derived_views`' decisions, not this layer's: `family_of` owns the
/// grouping and `payload_seat` owns the seat. The seat in particular is NOT keyed from the
/// proposer — a drain's magnitude belongs to the player LOSING the life — and sharing the
/// authority with `attribution_player` is what keeps the offer from attributing a seat the
/// HUD badge does not.
///
/// Named because the per-cycle fold and the victim re-attribution both derive it; spelling a
/// family literally at either site is how the two authorities drift apart.
fn preview_key(
    axis: crate::analysis::resource::ResourceAxis,
) -> (InteractionShortcutPreviewFamily, Option<u8>) {
    (
        preview_family(family_of(axis)),
        payload_seat(axis).map(|player| player.0),
    )
}

/// CR 733.2a: the finished magnitude of repeating `count` cycles of a measured per-period
/// delta — "the predictable results of the sequence of choices", stated per display family
/// and per affected seat.
///
/// **This is arithmetic over the certificate's `per_cycle` signature, and nothing else.** It
/// applies no game action, resolves nothing, and touches no `GameState`: the sum of the first
/// `n` repetitions' charges (`PeriodicDelta::total_over`) is the whole computation. In
/// particular it is NOT
/// `interaction::preview_interaction`, which answers a different question (is this response
/// submittable) by cloning the state and applying to the clone. A clone-apply cannot answer
/// this one anyway — the count may be up to `MAX_SHORTCUT_CYCLES`, and the point of a CR
/// 733.2a shortcut is that the sequence is *not* played out.
///
/// The fold is over families, not axes: `ResourceVector` distinguishes mana by color and
/// counters by `(kind, bearer class)`, and summing those into one labelled magnitude per seat
/// is the aggregation the display layer is forbidden to do for itself. Losses are included
/// (signed), which is why this reads `axis_components()` rather than `unbounded_components()` —
/// the latter reports only what a cycle accrues, so a lethal drain would preview as nothing.
///
/// ponytail: magnitudes clamp to `i32`, so a per-cycle delta above ~2.1M would be reported
/// short. No such delta exists — one period's delta is a difference of two game-state
/// readings — and `i32` is exact in the JS number the binding generates, which `i64` is not.
fn shortcut_preview_entries(
    periodic: &crate::analysis::resource::PeriodicDelta,
    count: u32,
    victim: Option<&VictimSplit>,
) -> Vec<InteractionShortcutPreviewEntry> {
    use crate::analysis::resource::ResourceAxis;
    let charged_axis = victim.map(|split| ResourceAxis::Life(split.charged_seat));
    let mill_of = |axis: ResourceAxis| match axis {
        ResourceAxis::LibraryDelta(seat) => periodic
            .instructed_mills
            .as_ref()
            .and_then(|mills| mills.get(&seat))
            .map(|mill| (seat, *mill)),
        _ => None,
    };
    let mut totals: BTreeMap<(InteractionShortcutPreviewFamily, Option<u8>), i64> = BTreeMap::new();
    let mut library_losses = Vec::new();
    // CR 733.2a: each repetition moves what the signature states for it.
    for (axis, magnitude) in periodic.total_over(count).axis_components() {
        // The charged seat's life is re-added below, spread across the seats the declaration
        // allocates the count to. Folding it here as well would state it twice.
        if Some(axis) == charged_axis {
            continue;
        }
        if let Some((seat, mill)) = mill_of(axis) {
            library_losses.push((seat, mill, -magnitude));
            continue;
        }
        let total = totals.entry(preview_key(axis)).or_insert(0);
        *total = total.saturating_add(magnitude);
    }
    // CR 701.17b: a seat mills no more than its library holds; CR 121.1: the rest of its library
    // loss is drawn.
    for (seat, mill, loss) in library_losses {
        let milled = mill
            .per_repetition
            .saturating_mul(i64::from(count))
            .min(mill.library.max(0));
        let mill_key = (InteractionShortcutPreviewFamily::Mill, Some(seat.0));
        *totals.entry(mill_key).or_insert(0) -= milled;
        let drawn = (loss - mill.per_repetition.saturating_mul(i64::from(count))).max(0);
        let cards_key = (InteractionShortcutPreviewFamily::Cards, Some(seat.0));
        *totals.entry(cards_key).or_insert(0) += drawn;
    }
    // CR 119.3: the announced slot charges a LIFE magnitude, so the re-attribution moves the
    // `Life` family and nothing else. `DamageDealt`, `LibraryDelta` and `Poison` are seat-keyed
    // by `payload_seat` too, and keep the seat it gave them.
    if let Some(split) = victim {
        let mut through = 0u32;
        for (seat, cycles) in &split.cycles {
            let key = preview_key(crate::analysis::resource::ResourceAxis::Life(*seat));
            let total = totals.entry(key).or_insert(0);
            let landed = split
                .charged_through(through.saturating_add(*cycles))
                .saturating_sub(split.charged_through(through));
            through = through.saturating_add(*cycles);
            *total = total.saturating_sub(landed);
        }
    }
    totals
        .into_iter()
        .filter_map(|((family, player), amount)| {
            // Families that cancel to zero across their axes (a cycle that gains and spends
            // the same mana) state nothing and are dropped rather than shown as `0`.
            (amount != 0).then_some(InteractionShortcutPreviewEntry {
                family,
                player,
                amount: amount.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            })
        })
        .collect()
}

/// CR 733.2a: the counts one offer publishes magnitudes for — a bounded sample of the
/// picker's own window, not the whole window.
///
/// The window's three stated axes (`min`, `suggested`, `max`) are always in the sample, so
/// the count the picker opens on always has an element and both endpoints are readable. The
/// interior is thinned by a stride wide enough that the whole sample fits under
/// `MAX_SHORTCUT_PREVIEW_ELEMENTS`; the length guard, not the stride, is what enforces the cap.
///
/// `step` starts at 1 rather than 0 deliberately: at 0 the loop regenerates `min` itself, and the
/// explicit `min` seed would then be unfalsifiable.
fn shortcut_preview_counts(count: &InteractionShortcutCountSpec) -> Vec<u32> {
    match count {
        InteractionShortcutCountSpec::WithoutEnd => Vec::new(),
        InteractionShortcutCountSpec::Fixed {
            min,
            max,
            suggested,
        } => {
            let mut counts: std::collections::BTreeSet<u32> =
                [*min, *suggested, *max].into_iter().collect();
            let stride = u32::try_from(
                usize::try_from(max.saturating_sub(*min))
                    .unwrap_or(usize::MAX)
                    .div_ceil(MAX_SHORTCUT_PREVIEW_ELEMENTS)
                    .max(1),
            )
            .unwrap_or(u32::MAX);
            let mut step = 1u32;
            while counts.len() < MAX_SHORTCUT_PREVIEW_ELEMENTS {
                let Some(next) = stride
                    .checked_mul(step)
                    .and_then(|offset| min.checked_add(offset))
                    .filter(|next| next < max)
                else {
                    break;
                };
                counts.insert(next);
                step += 1;
            }
            counts.into_iter().collect()
        }
    }
}

/// CR 733.2a + CR 601.2c: the allocation the offer's SUGGESTION states at `count` — its prefix
/// over repetitions `1..=count`, segment by segment: step `k` of the suggestion's scheduled pin
/// (`scheduled_announcements`) on the domain point's slot takes `min(count, start_{k+1}) - start_k`
/// of them (none below), on the choice id of its subject among the point's `candidates`, and a
/// zero segment is dropped. `None` — the caller falls back to [`canonical_allocation`] — with no
/// suggestion, no such pin, a step whose subject has no choice id on the point, or a `Constant`
/// pin whose allocation `basis` splits.
///
/// Every count's prefix is admitted at that count: the departures that precede a landing inside
/// the prefix are produced by the repetitions before it, which the prefix and the whole schedule
/// share, so a prefix violating the aim conjunct would make the whole suggestion violate it.
fn suggested_allocation(
    domain: &ShortcutAllocationDomain<'_>,
    basis: &ShortcutPreviewBasis<'_>,
    candidates: &[LoopShortcutCandidateValue],
    suggestion: Option<&crate::analysis::decision_template::DecisionTemplate>,
    count: u32,
) -> Option<Vec<AmountAssignment>> {
    use crate::analysis::decision_template::{PinnedDecision, TargetPin, TargetSchedule};
    let pins = suggestion?
        .decisions
        .iter()
        .find_map(|decision| match decision {
            PinnedDecision::Targets { slot, targets } if *slot == domain.point.slot => {
                Some(targets)
            }
            _ => None,
        })?;
    let (schedule, (subjects, starts)) = match pins.as_slice() {
        [TargetPin::Scheduled(schedule)] => (schedule, scheduled_announcements(schedule)?),
        [TargetPin::ByIdentity(_) | TargetPin::Player(_)] | [] | [_, _, ..] => return None,
    };
    let mut allocation = Vec::with_capacity(subjects.len());
    for (k, (start, subject)) in starts.iter().zip(&subjects).enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(u32::MAX);
        let amount = count.min(end).saturating_sub(*start);
        if amount == 0 {
            continue;
        }
        let value = subject_candidate(subject)?;
        let index = (domain.point.candidate_indices.iter())
            .position(|&at| candidates.get(at) == Some(&value))?;
        allocation.push(AmountAssignment {
            choice_id: domain.ids.get(index)?.clone(),
            amount,
        });
    }
    // CR 704.5a: a split charges every repetition to a constant's one seat, which can lose before
    // the count ends, so a constant stands only where no split attributes the charge.
    let constant_split = matches!(schedule, TargetSchedule::Constant(_))
        && basis.victim_split(&allocation).is_some();
    (!constant_split).then_some(allocation)
}

/// CR 733.2a + CR 601.2c: the even split of one element's `count` over the announced choices
/// the declaration names, remainder on the EARLIEST ids so the amounts are non-increasing.
///
/// Empty ids or a zero count return before any division — the first because a `Targets` point
/// with no candidates is an admitted offer shape, the second because dividing by nothing is
/// not a split. Truncating to `count` when the candidates outnumber it is load-bearing: an
/// untruncated split mints a zero segment, and a zero segment names a cycle no seat absorbs.
fn canonical_allocation(ids: &[InteractionChoiceId], count: u32) -> Vec<AmountAssignment> {
    if ids.is_empty() || count == 0 {
        return Vec::new();
    }
    let parts = u32::try_from(ids.len()).unwrap_or(u32::MAX).min(count);
    let base = count / parts;
    let remainder = count % parts;
    ids.iter()
        .take(usize::try_from(parts).unwrap_or(usize::MAX))
        .enumerate()
        .map(|(index, choice_id)| AmountAssignment {
            choice_id: choice_id.clone(),
            amount: if u32::try_from(index).is_ok_and(|index| index < remainder) {
                base + 1
            } else {
                base
            },
        })
        .collect()
}

/// CR 119.3: the life magnitude the first repetition charges through an announced slot, what
/// each later repetition adds to it, and the single seat that magnitude currently lands on.
#[derive(Debug, Clone, Copy)]
struct VictimCharge {
    rate: i64,
    growth: i64,
    seat: PlayerId,
}

/// CR 119.3: what the period charges through THIS announced slot, or `None` when the period
/// does not say.
///
/// **A `victim_slot` magnitude is an aggregate, not a per-slot charge.** Every entry carries
/// the same number — the worst single seat's life loss over the whole period — so no victim
/// identity is recoverable from it, and no seat's rate either. The victim is identified from
/// the period's own life map instead, on the one cardinality that names it without ambiguity:
/// a `delta.life` with exactly ONE losing seat, and that seat one the declaration allocates
/// to. Outside it the answer is `None` and the fold keeps `payload_seat`'s own keys — an
/// unsplit magnitude on the right seat beats a split one on the wrong seats.
///
/// Four refusals, all fail-closed: no entry for the slot, a period whose life map names zero or
/// several losing seats, a losing seat the declaration does not announce, and a per-period loss
/// no negation can state.
///
/// A resolved charge is POSITIVE because the iterator already restricted the map to losses;
/// `checked_neg` is what refuses the one loss whose negation is not an `i64`, `i64::MIN`.
///
/// The `rate` is the identified seat's OWN per-period loss, read from the very life map that
/// seat was identified in — the published `victim_slot` magnitude is consulted as the GATE
/// saying this point's slot is one the period charges, and is otherwise discarded. That is what
/// makes the FOLD's precondition hold by construction rather than by coincidence: CR 733.2a
/// states a count's magnitudes as the period times the count, and `shortcut_preview_entries`
/// re-states the charged seat's life by dropping that axis and re-adding each allocated
/// repetition's own charge, so the substitution preserves the period's life total exactly. The reader is
/// thereby INDIFFERENT to which derivation minted the aggregate.
fn victim_charge(
    periodic: &crate::analysis::resource::PeriodicDelta,
    point: &LoopShortcutPointProjection,
    seats: &[PlayerId],
) -> Option<VictimCharge> {
    periodic
        .victim_slot
        .iter()
        .find(|(slot, _)| *slot == point.slot)?;
    let mut losing = periodic
        .delta
        .life
        .iter()
        .filter(|(_, magnitude)| **magnitude < 0);
    let (seat, loss) = losing.next()?;
    (losing.next().is_none() && seats.contains(seat)).then_some(())?;
    Some(VictimCharge {
        rate: loss.checked_neg()?,
        growth: periodic
            .growth
            .life
            .get(seat)
            .copied()
            .unwrap_or(0)
            .checked_neg()?,
        seat: *seat,
    })
}

/// CR 119.3: how one element's count spreads the charged life magnitude over the seats the
/// declaration allocates it to.
///
/// `cycles` is never empty — the one constructor filters that case away — so "a split with no
/// parts" is unrepresentable rather than a case the fold has to remember. Its runs are in
/// repetition order, because a growing charge lands differently on each.
#[derive(Debug, Clone)]
struct VictimSplit {
    rate: i64,
    growth: i64,
    charged_seat: PlayerId,
    cycles: Vec<(PlayerId, u32)>,
}

impl VictimSplit {
    /// Each allocation segment names its seat by `choice_id`, resolved against the point's
    /// published ids in published order; `ids` and `seats` are the two parallel readings of
    /// that same order. A segment naming an id the point does not publish contributes
    /// nothing rather than shifting every later segment onto the wrong seat.
    ///
    /// CR 119.3 + CR 603.3d: with a `lead` — the seat the point's trigger already on the stack
    /// latched — the first repetition resolves that trigger on that seat and the count's last
    /// announcement never resolves, so the lead seat gains one cycle and the tail segment loses
    /// one. With no lead every announcement resolves and the allocation is the split.
    fn new(
        charge: &VictimCharge,
        ids: &[InteractionChoiceId],
        seats: &[PlayerId],
        allocation: &[AmountAssignment],
        lead: Option<PlayerId>,
    ) -> Option<Self> {
        let mut cycles: Vec<(PlayerId, u32)> = allocation
            .iter()
            .filter_map(|assignment| {
                let index = ids.iter().position(|id| *id == assignment.choice_id)?;
                Some((*seats.get(index)?, assignment.amount))
            })
            .collect();
        if let Some(lead) = lead.filter(|_| !cycles.is_empty()) {
            if let Some((_, tail)) = cycles.last_mut() {
                *tail = tail.saturating_sub(1);
            }
            cycles.insert(0, (lead, 1));
        }
        Some(Self {
            rate: charge.rate,
            growth: charge.growth,
            charged_seat: charge.seat,
            cycles,
        })
        .filter(|split| !split.cycles.is_empty())
    }

    /// CR 733.2a: what the first `n` repetitions charge together, in `PeriodicDelta::total_over`'s
    /// closed form.
    fn charged_through(&self, n: u32) -> i64 {
        let n = i64::from(n);
        self.rate
            .saturating_mul(n)
            .saturating_add(self.growth.saturating_mul(n.saturating_mul(n - 1) / 2))
    }
}

/// The wire kind of a point whose answer is a list of targets, by the choice its slot names.
fn targets_point_kind(
    slot: &crate::analysis::decision_template::DecisionSlot,
) -> InteractionShortcutPointKind {
    use crate::analysis::decision_template::ChoicePoint;
    match slot.point {
        // CR 508.1b + CR 115.1: a defender is chosen, not targeted.
        ChoicePoint::AttackTarget => InteractionShortcutPointKind::Defender,
        ChoicePoint::AnnouncedTarget
        | ChoicePoint::MayGate
        | ChoicePoint::TriggerOrder
        | ChoicePoint::TapCost
        | ChoicePoint::ProliferateSet
        | ChoicePoint::ResolutionSet
        | ChoicePoint::ManaColor
        | ChoicePoint::ConvokeTaps
        | ChoicePoint::Mode
        | ChoicePoint::UnlessBreak
        | ChoicePoint::ReplacementOrder
        | ChoicePoint::CleanupDiscard => InteractionShortcutPointKind::Targets,
    }
}

/// CR 601.2c + CR 508.1b: the announced-target or defender point the allocation is stated over —
/// the FIRST one in published order.
///
/// "First" rather than "the": nothing forbids an offer publishing two `Targets` points, and
/// a per-point allocation carrier is a separate design. A candidate-less first point is NOT
/// skipped to reach a later one either — skipping would silently move the domain to a second
/// point, which is worse than publishing no allocation at all.
///
/// Takes an ITERATOR of points rather than a whole projection, so the finished
/// `projection.points` and the declared-sequence decode's still-accumulating `(point, segment)`
/// pairs both reach THIS function — a second finder for the second carrier would fork the
/// authority this one is.
fn allocation_point<'a>(
    points: impl IntoIterator<Item = &'a LoopShortcutPointProjection>,
) -> Option<(u32, &'a LoopShortcutPointProjection)> {
    let (index, point) = points.into_iter().enumerate().find(|(_, point)| {
        matches!(
            point.kind,
            InteractionShortcutPointKind::Targets | InteractionShortcutPointKind::Defender
        )
    })?;
    Some((u32::try_from(index).ok()?, point))
}

/// CR 119.3: the seats a point's candidates name, in published order, or `None` when any
/// candidate is not a player.
///
/// Exhaustive over the candidate kinds so a new one must decide for itself rather than being
/// silently admitted as a life-bearing seat.
fn allocated_seats(
    projection: &LoopShortcutProjection,
    point: &LoopShortcutPointProjection,
) -> Option<Vec<PlayerId>> {
    point
        .candidate_indices
        .iter()
        .map(|index| match projection.candidates.get(*index)? {
            LoopShortcutCandidateValue::Target(TargetRef::Player(seat)) => Some(*seat),
            LoopShortcutCandidateValue::Target(TargetRef::Object(_))
            | LoopShortcutCandidateValue::ConvokeObject(_)
            | LoopShortcutCandidateValue::Mode(_)
            | LoopShortcutCandidateValue::May(_)
            | LoopShortcutCandidateValue::Unless(_)
            | LoopShortcutCandidateValue::ManaColor(_) => None,
        })
        .collect()
}

/// CR 601.2c: the announced-target decision an allocation is stated over — its published index,
/// the point itself, its choice ids in published order, and the seats those ids name when every
/// one of them is a player.
///
/// Minted from the PROJECTION alone. Which decision an allocation partitions, and over which
/// ids, is a property of the declaration and not of the period, so a proposal carrying no
/// measured per-period signature still has a partition to state — see `declared_sequence_preview`.
///
/// The ids are minted through the same `interaction_choice_id` call `loop_shortcut_points` uses,
/// so an element's `choice_id`s and the point's `candidate_ids` are the same strings by
/// construction rather than by agreement.
struct ShortcutAllocationDomain<'a> {
    group: u32,
    point: &'a LoopShortcutPointProjection,
    ids: Vec<InteractionChoiceId>,
    seats: Option<Vec<PlayerId>>,
}

fn shortcut_allocation_domain<'a>(
    interaction_id: &InteractionId,
    projection: &'a LoopShortcutProjection,
) -> Option<ShortcutAllocationDomain<'a>> {
    let (group, point) = allocation_point(&projection.points)?;
    Some(ShortcutAllocationDomain {
        group,
        point,
        ids: point
            .candidate_indices
            .iter()
            .map(|index| interaction_choice_id(interaction_id, 'k', *index))
            .collect(),
        seats: allocated_seats(projection, point),
    })
}

/// Everything a previewed element needs that neither its count nor its allocation supplies.
///
/// The announced-choice half is `ShortcutAllocationDomain`, folded in flat: an offer publishing
/// no announced-target decision has no domain, and states its magnitudes unsplit.
struct ShortcutPreviewBasis<'a> {
    signature: &'a crate::analysis::resource::PeriodSignature,
    group: Option<u32>,
    ids: Vec<InteractionChoiceId>,
    seats: Option<Vec<PlayerId>>,
    charge: Option<VictimCharge>,
    /// The seat the domain point's trigger already on the stack latched, when it is one of the
    /// point's seats.
    lead: Option<PlayerId>,
}

/// CR 733.2a: the per-period signature and the announced-choice domain every previewed element
/// is minted over, resolved once per offer rather than once per count.
///
/// Refuses an offer carrying no measured per-period signature, and one whose period states
/// nothing on any family: a magnitude is the sum of the count's repetitions, so neither has
/// anything to sum.
fn shortcut_preview_basis<'a>(
    interaction_id: &InteractionId,
    projection: &'a LoopShortcutProjection,
) -> Option<ShortcutPreviewBasis<'a>> {
    let signature = projection.per_cycle.as_ref()?;
    if shortcut_preview_entries(&signature.period, 1, None).is_empty() {
        return None;
    }
    let (group, ids, seats, charge, lead) =
        match shortcut_allocation_domain(interaction_id, projection) {
            Some(domain) => {
                let charge = domain
                    .seats
                    .as_deref()
                    .zip(signature.every_repetition())
                    .and_then(|(seats, periodic)| victim_charge(periodic, domain.point, seats));
                let lead = projection
                    .leading_aims
                    .iter()
                    .find(|(slot, _)| *slot == domain.point.slot)
                    .map(|(_, seat)| *seat)
                    .filter(|seat| domain.seats.as_ref().is_some_and(|s| s.contains(seat)));
                (Some(domain.group), domain.ids, domain.seats, charge, lead)
            }
            None => (None, Vec::new(), None, None, None),
        };
    Some(ShortcutPreviewBasis {
        signature,
        group,
        ids,
        seats,
        charge,
        lead,
    })
}

impl ShortcutPreviewBasis<'_> {
    fn victim_split(&self, allocation: &[AmountAssignment]) -> Option<VictimSplit> {
        self.charge
            .as_ref()
            .zip(self.seats.as_deref())
            .and_then(|(charge, seats)| {
                VictimSplit::new(charge, &self.ids, seats, allocation, self.lead)
            })
    }

    /// CR 601.2c + CR 119.3: a declaration's magnitudes are this basis's only where a
    /// `VictimSplit` attributes the period's charge over the allocation.
    fn declared(&self, allocation: &[AmountAssignment]) -> Option<&Self> {
        self.victim_split(allocation).map(|_| self)
    }
}

/// CR 733.2a: one previewed element — the basis multiplied by `count`, re-attributed over the
/// allocation this element states.
///
/// CR 733.1b: the sequence is deliberately never performed, so this is `n x delta` and reaches
/// no `GameState`. The single site that mints an element, for the published list and for a
/// declared one alike, so the two cannot disagree.
///
/// A `None` basis is a declaration whose PARTITION is known and whose magnitudes are not: the
/// count and the allocation are still the proposer's own, and no magnitude is invented beside
/// them. Only the declared side passes one — an offer with no basis publishes no element at all.
/// A basis whose signature states one repetition mints the partition alone, for the same reason.
fn shortcut_preview_element(
    basis: Option<&ShortcutPreviewBasis<'_>>,
    count: u32,
    allocation: Vec<AmountAssignment>,
) -> InteractionShortcutPreview {
    let entries = basis
        .map(|basis| match basis.signature.every_repetition() {
            Some(periodic) => {
                let split = basis.victim_split(&allocation);
                shortcut_preview_entries(periodic, count, split.as_ref())
            }
            // The count's consequence is the take's replay, which nothing here performs.
            None => Vec::new(),
        })
        .unwrap_or_default();
    InteractionShortcutPreview {
        count,
        entries,
        allocation,
    }
}

/// CR 733.2a: what each sampled count actually DOES, published as one element per count.
///
/// Three things have to hold before there is anything to state, and all three are the offer's
/// own: a measured per-period signature, a finite count window, and a period that states
/// something at all (a period netting to nothing on every family publishes no element at any
/// count, because `amount` is the sum of the count's repetitions).
fn loop_shortcut_preview(
    interaction_id: &InteractionId,
    projection: &LoopShortcutProjection,
) -> Vec<InteractionShortcutPreview> {
    let counts = shortcut_preview_counts(&projection.count);
    if counts.is_empty() {
        return Vec::new();
    }
    let Some(basis) = shortcut_preview_basis(interaction_id, projection) else {
        return Vec::new();
    };
    counts
        .into_iter()
        .map(|count| {
            let allocation = shortcut_allocation_domain(interaction_id, projection)
                .and_then(|domain| {
                    suggested_allocation(
                        &domain,
                        &basis,
                        &projection.candidates,
                        projection.suggestion.as_ref(),
                        count,
                    )
                })
                .unwrap_or_else(|| canonical_allocation(&basis.ids, count));
            shortcut_preview_element(Some(&basis), count, allocation)
        })
        .collect()
}

/// CR 733.2a: the declaration a pin naming NOTHING states — the offer's own split of the
/// declared count ([`suggested_allocation`], else [`canonical_allocation`]), minted on demand at
/// any count in the published window.
///
/// The offer's `preview` list is a bounded SAMPLE of that window (`shortcut_preview_counts`),
/// while the ingress admits every count in it. At an unsampled count there is no published
/// element to restate, so the pin the client can honestly send names nothing — and CR 733.2a
/// leaves the count the proposer's to specify regardless of how many the payload published.
/// This completes that declaration with the same allocation the sampled counts already publish,
/// so the answer at an unsampled count is the offer's own answer.
///
/// It is a COMPLETION of the player's declaration, not the engine making a CR 601.2c
/// announcement for them, and every conjunct below is what keeps that true:
///
/// * An AUTHORED pin wins — the substitution fires only on a pin naming no ids and no amounts.
///   An ABSENT pin is not a nothing-naming one: the `?` on the lookup returns `None`, leaving
///   the ingress's own missing-pin refusal exactly where it is.
/// * `(min, max) == (1, 1)` on the announced point, each half buying its own outcome. `max == 1`
///   is the ingress's own gate on a sequenced partition (`sequenced_partition`), so the minted
///   pin is the shape it accepts a split on. `min == 1` is what makes the empty pin a
///   non-declaration: at `min == 0` the point is OPTIONAL and an empty pin already MEANS
///   "announce no target here", which is confirmable today, so completing it would replace one
///   stated declaration with a different one.
/// * The domain's point is the offer's ONLY announced-target point, asked by re-calling
///   `allocation_point` over the points after it rather than by a second `Targets` predicate.
///   With a second such point published, the offer's one published split is not a complete
///   answer to the declaration, and an empty pin there is a decision the player has not made.
///
/// The count resolution is the exhaustive `(decision, count_spec)` match
/// `declared_shortcut_preview` performs, `AcceptSuggested` included — that decision reaches this
/// completion exactly as a `Fixed` one does. A new `InteractionShortcutCountSpec` variant
/// build-breaks the match rather than falling through.
///
/// Consulted BEFORE legality, at the one chokepoint both the preview and the submit paths share,
/// so a request that previews `Confirmable` submits the same sequenced announcement.
fn completed_shortcut_declaration(
    interaction_id: &InteractionId,
    projection: &LoopShortcutProjection,
    response: &InteractionResponse,
) -> Option<InteractionResponse> {
    let InteractionResponse::Shortcut { decision, pins } = response else {
        return None;
    };
    let count = match (*decision, projection.count) {
        (
            InteractionShortcutDecision::AcceptSuggested,
            InteractionShortcutCountSpec::Fixed { suggested, .. },
        ) => suggested,
        (
            InteractionShortcutDecision::Fixed { iterations },
            InteractionShortcutCountSpec::Fixed { .. },
        ) => iterations,
        (InteractionShortcutDecision::Decline, _)
        | (
            InteractionShortcutDecision::AcceptSuggested
            | InteractionShortcutDecision::Fixed { .. },
            InteractionShortcutCountSpec::WithoutEnd,
        ) => {
            return None;
        }
    };
    // The offer publishes a sampled element list at all: without a basis it publishes none, and
    // there is no published split for a nothing-naming pin to defer to.
    let basis = shortcut_preview_basis(interaction_id, projection)?;
    let domain = shortcut_allocation_domain(interaction_id, projection)?;
    let sole_point = allocation_point(
        projection
            .points
            .iter()
            .skip(usize::try_from(domain.group).ok()? + 1),
    )
    .is_none();
    if domain.ids.is_empty() || (domain.point.min, domain.point.max) != (1, 1) || !sole_point {
        return None;
    }
    let pin = pins.iter().find(|pin| pin.group == domain.group)?;
    if !pin.choice_ids.is_empty() || !pin.amounts.is_empty() {
        return None;
    }
    let allocation = suggested_allocation(
        &domain,
        &basis,
        &projection.candidates,
        projection.suggestion.as_ref(),
        count,
    )
    .unwrap_or_else(|| canonical_allocation(&domain.ids, count));
    if allocation.is_empty() {
        return None;
    }
    Some(InteractionResponse::Shortcut {
        decision: *decision,
        pins: pins
            .iter()
            .map(|pin| {
                if pin.group != domain.group {
                    return pin.clone();
                }
                InteractionShortcutPin {
                    group: pin.group,
                    choice_ids: allocation
                        .iter()
                        .map(|assignment| assignment.choice_id.clone())
                        .collect(),
                    amounts: allocation.clone(),
                }
            })
            .collect(),
    })
}

/// CR 733.2a: the previewed element for the declaration this response states — its partition,
/// with magnitudes where `ShortcutPreviewBasis::declared` attributes them.
///
/// CR 733.1b: the sequence is deliberately never performed, so this is `n x delta` and reaches
/// no `GameState`.
///
/// Fail-closed: a pin NAMING a subject but carrying no `amounts` states no split, so no element
/// is minted for it rather than one being invented from the canonical order. A pin naming
/// NOTHING is `completed_shortcut_declaration`'s own case and reaches the destructure below
/// already carrying the offer's canonical split. The count is not re-validated here — an
/// out-of-window count is refused by the ingress in the same call, and the payload is attached
/// only on the confirmable arm.
fn declared_shortcut_preview(
    waiting_for: &WaitingFor,
    interaction_id: &InteractionId,
    response: &InteractionResponse,
) -> Option<InteractionShortcutPreview> {
    let projection = loop_shortcut_projection(waiting_for).ok()?;
    // The same completion the ingress consults, over an EQUAL projection minted from the state
    // both preview entry points hand to this function and to `materialize_response`. Sharing the
    // authority rather than the value is what keeps the element and the action one declaration.
    let completed = completed_shortcut_declaration(interaction_id, &projection, response);
    let InteractionResponse::Shortcut { decision, pins } = completed.as_ref().unwrap_or(response)
    else {
        return None;
    };
    let count = match (*decision, projection.count) {
        (
            InteractionShortcutDecision::AcceptSuggested,
            InteractionShortcutCountSpec::Fixed { suggested, .. },
        ) => suggested,
        (
            InteractionShortcutDecision::Fixed { iterations },
            InteractionShortcutCountSpec::Fixed { .. },
        ) => iterations,
        (InteractionShortcutDecision::Decline, _)
        | (
            InteractionShortcutDecision::AcceptSuggested
            | InteractionShortcutDecision::Fixed { .. },
            InteractionShortcutCountSpec::WithoutEnd,
        ) => return None,
    };
    let basis = shortcut_preview_basis(interaction_id, &projection)?;
    let group = basis.group?;
    let amounts = pins
        .iter()
        .find(|pin| pin.group == group)
        .map(|pin| pin.amounts.clone())?;
    if amounts.is_empty() {
        return None;
    }
    Some(shortcut_preview_element(
        basis.declared(&amounts),
        count,
        amounts,
    ))
}

/// CR 400.7: a live object's identity is incarnation-keyed and names something to surface;
/// `AllCopies` is a CARD identity naming no live object, so no candidate can be minted for it.
///
/// The ONE mapper, so the two arms that publish a `DecisionSource` cannot disagree about what a
/// card identity maps to. What a `None` COSTS is the caller's decision and is NOT the same at
/// both arms — see the publication posture on `declared_shortcut_projection`.
fn declared_object_candidate(
    source: &crate::analysis::decision_template::DecisionSource,
) -> Option<LoopShortcutCandidateValue> {
    match source {
        crate::types::game_state::YieldTarget::ThisObject { source_id, .. } => Some(
            LoopShortcutCandidateValue::Target(TargetRef::Object(*source_id)),
        ),
        crate::types::game_state::YieldTarget::AllCopies { .. } => None,
    }
}

/// CR 733.2a: the announcement sequence a scheduled pin's drive performs — one subject per step,
/// in the order the drive reaches them, beside the iteration each step starts at.
///
/// ONE rule for every schedule shape: `evaluate_schedule` resolves `Ranking::head` and never
/// advances past it, so no iteration announces a ranking's tail — reaching it mid-drive would be
/// the conditional action the rule bars, and `declaration_conforms` refuses a tail at declare
/// time, leaving a decoded save as the only way one arrives here. A constant
/// IS the one-step schedule starting at zero, so both shapes read through this one walk rather
/// than through arms that can drift apart.
///
/// `None` is a schedule this vocabulary cannot state: a cyclic one, which names no single
/// announcement order, and — a restored save being a wire ingress — a schedule with no step at
/// all, or starts that do not begin at zero or do not strictly increase, none of which is a
/// partition anybody declared. A stepless schedule announces nothing and cannot drive at all
/// (`evaluate_schedule` answers `ScheduleExhausted` for it), so an empty announcement sequence
/// would be a statement standing in for a refusal.
fn scheduled_announcements(
    schedule: &crate::analysis::decision_template::TargetSchedule,
) -> Option<(
    Vec<crate::analysis::decision_template::AnnouncementSubject>,
    Vec<u32>,
)> {
    use crate::analysis::decision_template::{Ranking, TargetSchedule};

    let steps: Vec<(u32, &Ranking)> = match schedule {
        TargetSchedule::Constant(ranking) => vec![(0, ranking)],
        TargetSchedule::Piecewise(steps) => steps
            .iter()
            .map(|(start, ranking)| (*start, ranking))
            .collect(),
        TargetSchedule::RoundRobin(_) => return None,
    };
    if steps.is_empty() {
        return None;
    }
    let mut subjects = Vec::with_capacity(steps.len());
    let mut starts = Vec::with_capacity(steps.len());
    for (start, ranking) in steps {
        match starts.last() {
            None if start != 0 => return None,
            Some(previous) if start <= *previous => return None,
            _ => {}
        }
        starts.push(start);
        subjects.push(ranking.head().clone());
    }
    Some((subjects, starts))
}

/// CR 601.2c + CR 733.1b: the segment lengths a declared count partitions into over the
/// iterations a decision's announcements start at — successive differences, the last running to
/// the count.
///
/// The one place that rule is expressed, for every pin kind. The projection cuts every step
/// the count does not reach before asking (`DecisionTemplate::cut_schedules_at`), so each segment
/// is positive; `None` is a start past the count, which is a partition nobody could have declared.
fn declared_segments(starts: &[u32], declared_count: Option<u32>) -> Option<Vec<u32>> {
    let Some(count) = declared_count else {
        return Some(Vec::new());
    };
    starts
        .iter()
        .zip(starts.iter().skip(1).copied().chain(std::iter::once(count)))
        .map(|(start, next)| next.checked_sub(*start))
        .collect()
}

/// CR 601.2c: what ONE announced-target decision states — its announcement subjects as published
/// candidate values, in the order the drive performs them, and the segment lengths the declared
/// count partitions into.
///
/// `None` is a decision this vocabulary cannot state: a multi-position slot, because one
/// announcement sequence answers one target position and a per-position carrier does not exist
/// here; a schedule naming no single announcement order; and a subject naming a CARD identity,
/// which names no live object to mint a candidate from.
fn declared_targets_statement(
    targets: &[crate::analysis::decision_template::TargetPin],
    declared_count: Option<u32>,
) -> Option<(Vec<LoopShortcutCandidateValue>, Vec<u32>)> {
    use crate::analysis::decision_template::{AnnouncementSubject, TargetPin};

    let [pin] = targets else { return None };
    let (subjects, starts) = match pin {
        // A pin naming ONE subject announces it from the first iteration on, which is the
        // one-step schedule the walk above mints for a constant.
        TargetPin::ByIdentity(source) => {
            (vec![AnnouncementSubject::Object(source.clone())], vec![0])
        }
        TargetPin::Player(seat) => (vec![AnnouncementSubject::Seat(*seat)], vec![0]),
        TargetPin::Scheduled(schedule) => scheduled_announcements(schedule)?,
    };
    let values = subjects
        .iter()
        .map(subject_candidate)
        .collect::<Option<Vec<_>>>()?;
    Some((values, declared_segments(&starts, declared_count)?))
}

/// The candidate value an announcement subject names; `None` for a card identity naming no live
/// object.
fn subject_candidate(
    subject: &crate::analysis::decision_template::AnnouncementSubject,
) -> Option<LoopShortcutCandidateValue> {
    use crate::analysis::decision_template::AnnouncementSubject;
    match subject {
        // CR 601.2c vs CR 508.1b + CR 115.1: a seat is a target or a chosen defender by the point
        // its slot answers, and this publishes neither legality question. A seat surface states who
        // was NAMED, never whether they are still a legal target or defender.
        AnnouncementSubject::Seat(seat) => {
            Some(LoopShortcutCandidateValue::Target(TargetRef::Player(*seat)))
        }
        AnnouncementSubject::Object(source) => declared_object_candidate(source),
    }
}

/// CR 616.1: the replacement effects one order names, in the order the affected player applies
/// them; `None` when a source names no live object.
fn replacement_order_statement<'a>(
    places: impl Iterator<Item = (&'a crate::analysis::decision_template::DecisionSource, u8)>,
) -> Option<Vec<LoopShortcutCandidateValue>> {
    let mut places: Vec<_> = places.collect();
    places.sort_by_key(|(_, pos)| *pos);
    places
        .into_iter()
        .map(|(source, _)| declared_object_candidate(source))
        .collect()
}

/// CR 733.2b: the declaration a responder is being asked to accept or shorten, decoded into the
/// OFFER side's own projection vocabulary so every surface below it is minted by the offer's
/// producers rather than by a second copy of them.
///
/// # The publication posture, stated once for all seven pin kinds
///
/// A decision this projection can state nothing about publishes NO POINT, and the rest of the
/// declaration publishes anyway — `Mode`, `UnlessBreak`, `ManaColor`, `ConvokeTaps`, a trigger
/// `Order`, an unmintable `MayChoice` and an unstatable `Targets` decision alike, each for its own reason.
///
/// The ONE thing a skip may not do is move the ALLOCATION'S DOMAIN. `allocation_point` names the
/// FIRST published `Targets` point, so what a skipped announced-target decision owes is not
/// whether a domain is already fixed but whether a LATER decision ends up published in the slot
/// this one would have owned — which nothing knows until the walk ends, and which is therefore
/// asked there. A skip taken while that slot was still open refuses the whole sequence only if a
/// `Targets` point did go on to fill it; a skip behind an already-published one moves nothing,
/// and neither does one on a declaration that publishes no `Targets` point at all. Every skip
/// that moves no domain costs one statement line rather than the partition, the magnitudes and
/// every unrelated decision beside it. Both halves of the question are asked of
/// `allocation_point` itself, so the skip and the domain cannot answer it differently.
///
/// The matches over `PinnedDecision` here, and over `TargetPin` and `TargetSchedule` in the
/// statement helpers above, are wildcard-free, so a future variant carrying an identity or an
/// answer gets a compile-time visit rather than a silent omission.
fn declared_shortcut_projection(waiting_for: &WaitingFor) -> Option<DeclaredSequence> {
    use crate::analysis::decision_template::{ChoicePoint, IterationCount, PinnedDecision};

    let WaitingFor::RespondToShortcut { proposal, .. } = waiting_for else {
        return None;
    };
    // The single hidden-information authority has already set this to `None` for a viewer who
    // may not see the declaration, so an identity that authority dropped is unreachable here.
    let mut template = proposal.template.clone()?;
    // CR 733.2a: a template-free declaration resolves to a suggestion cut at a larger count, and a
    // shortening lowers the count under the same template, so the steps past it are cut here.
    template.cut_schedules_at(&proposal.count);
    // The proposal's LIVE count as a degenerate one-point window — the proposer's declaration
    // until a responder shortens, and that responder's named place afterwards (CR 733.2b), which
    // is what the seats still queued are being asked about. Nothing on this path samples a count
    // — the count sampler is never called here — so reading the proposal's own count is the
    // honest value for a field the offer-side projection requires.
    let count = match proposal.count {
        IterationCount::Fixed(iterations) => InteractionShortcutCountSpec::Fixed {
            min: iterations,
            max: iterations,
            suggested: iterations,
        },
        IterationCount::WithoutEnd => InteractionShortcutCountSpec::WithoutEnd,
    };
    let declared_count = match proposal.count {
        IterationCount::Fixed(iterations) => Some(iterations),
        // CR 733.1b: an endless proposal names no count to partition, so every
        // arm below declares an ORDER and no segment.
        IterationCount::WithoutEnd => None,
    };

    let mut candidates: Vec<LoopShortcutCandidateValue> = Vec::new();
    // ONE accumulator, `unzip`ped at the single site below: a point cannot be recorded without
    // the segment entry `DeclaredSequence` aligns it with, so that alignment is a fact the
    // compiler holds rather than a pairing two parallel pushes have to remember.
    let mut published: Vec<(LoopShortcutPointProjection, Vec<u32>)> = Vec::new();
    let mut skipped_before_domain_fixed = false;
    for decision in &template.decisions {
        match decision {
            PinnedDecision::Targets { slot, targets } => {
                let Some((values, declared)) = declared_targets_statement(targets, declared_count)
                else {
                    // Whether this skip moves the domain depends on what the REST of the walk
                    // publishes, so record that it was taken with the domain slot still open and
                    // settle it below.
                    skipped_before_domain_fixed |=
                        allocation_point(published.iter().map(|(point, _)| point)).is_none();
                    continue;
                };
                let start = candidates.len();
                candidates.extend(values);
                published.push((
                    LoopShortcutPointProjection {
                        slot: slot.clone(),
                        kind: targets_point_kind(slot),
                        min: 0,
                        max: 0,
                        unique: true,
                        ordered: true,
                        read_only: true,
                        candidate_indices: (start..candidates.len()).collect(),
                    },
                    declared,
                ));
            }
            PinnedDecision::MayChoice { slot, take } => {
                // CR 603.5 (for the triggered-ability gates it governs) + CR 733.2c: an answered
                // optional decision is published as a STATEMENT, not an option set — `read_only`
                // is true, so no client picks from this list. Its two candidates are read IN
                // ORDER as the decision's SUBJECT and the way it went, and the arity is fixed by
                // this array.
                //
                // A slot source naming a CARD identity mints no subject, so this decision states
                // nothing and publishes NO POINT — the same answer `Mode`, `UnlessBreak`,
                // `ManaColor`, `ConvokeTaps` and a trigger `Order` give below, and the declaration's other
                // decisions are unaffected. `AllCopies` is not hidden information
                // (`game::visibility`'s redaction arm answers `false` for it: a card identity,
                // not a live object), so nothing here is a redaction and the all-or-nothing rule
                // that governs a REDACTED template does not reach this arm. Refusing the whole
                // sequence here would cost the responder the partition and the magnitudes to
                // save one statement line.
                let Some(subject) = declared_object_candidate(&slot.source) else {
                    continue;
                };
                let pair = [subject, LoopShortcutCandidateValue::May(*take)];
                let start = candidates.len();
                candidates.extend(pair);
                published.push((
                    LoopShortcutPointProjection {
                        slot: slot.clone(),
                        kind: InteractionShortcutPointKind::MayChoice,
                        min: 0,
                        max: 0,
                        unique: true,
                        ordered: true,
                        read_only: true,
                        candidate_indices: (start..candidates.len()).collect(),
                    },
                    Vec::new(),
                ));
            }
            // An offer carrying either of these keeps the count-only path, so no declaration
            // naming one reaches this decoder to render.
            PinnedDecision::Mode { .. } | PinnedDecision::UnlessBreak { .. } => {}
            // A latched constant rather than an answered choice: `validate_pins` states the
            // distinction — a "may" is yes/no, a mana color is a constant — so it is none of the
            // three things this projection publishes. The offer side does publish it as a
            // read-only point, so on such a board the responder sees strictly less than the
            // proposer; that cost is tracked as "Responder sees strictly less than the proposer
            // for `ManaColor` decisions".
            PinnedDecision::ManaColor { .. } => {}
            // Its own doc records that the concrete creatures are re-bound LIVE each iteration
            // and no per-iteration creature is latched, so the pin states no answer to publish.
            PinnedDecision::ConvokeTaps { .. } | PinnedDecision::CleanupDiscard { .. } => {}
            // CR 616.1 + CR 733.2b: the order a declaration names for a replacement prompt is
            // stated to every responder, chooser or not, once, at place 0.
            PinnedDecision::Order { slot, pos: 0 }
                if slot.point == ChoicePoint::ReplacementOrder =>
            {
                let places = template
                    .decisions
                    .iter()
                    .filter_map(PinnedDecision::replacement_place);
                let Some(order) = replacement_order_statement(places) else {
                    continue;
                };
                let start = candidates.len();
                candidates.extend(order);
                published.push((
                    LoopShortcutPointProjection {
                        slot: slot.clone(),
                        kind: InteractionShortcutPointKind::Order,
                        min: 0,
                        max: 0,
                        unique: true,
                        ordered: true,
                        read_only: true,
                        candidate_indices: (start..candidates.len()).collect(),
                    },
                    Vec::new(),
                ));
            }
            // CR 603.3b trigger ordering under the static replay mode is not a loop-shortcut
            // per-iteration decision, and a replacement order's later place is stated at place 0,
            // so this projection publishes nothing for either.
            PinnedDecision::Order { .. } => {}
        }
    }
    // CR 601.2c: the domain MOVED exactly when a skip was taken with the slot open and a later
    // decision then filled it — that point is now standing where the skipped decision's own
    // subjects would have been, which is worse than publishing no allocation at all.
    if skipped_before_domain_fixed
        && allocation_point(published.iter().map(|(point, _)| point)).is_some()
    {
        return None;
    }
    if published.is_empty() {
        return None;
    }
    let (points, segments) = published.into_iter().unzip();
    Some(DeclaredSequence {
        projection: LoopShortcutProjection {
            count,
            per_cycle: proposal.per_cycle.clone(),
            points,
            candidates,
            suggestion: None,
            leading_aims: proposal.leading_aims.clone(),
            outcome: None,
        },
        segments,
    })
}

/// CR 733.2a: the previewed element for the declaration a responder is being asked to accept —
/// its partition, with magnitudes where `ShortcutPreviewBasis::declared` attributes them.
///
/// CR 733.1b: the sequence is deliberately never performed, so this is `n x delta` and reaches
/// no game state.
///
/// `None` is reserved for a declaration whose PARTITION cannot be stated: no announced-target
/// decision to allocate over, or a segment list this projection cannot read back against that
/// decision's own published ids and total. Every refusal on the MAGNITUDE leg publishes the
/// partition with no entries instead — segment lengths are not magnitudes, and a responder
/// judging accept-or-shorten against half the proposal is the partial statement this projection
/// exists to rule out.
///
/// The domain's `group` travels OUT with the element, so a reader identifies which announced
/// decision the allocation partitions instead of inferring it from the element's presence or
/// from the point's position. One `Option` carries both, so the group cannot be published for
/// an element that was refused, nor withheld from one that was stated.
fn declared_sequence_preview(
    interaction_id: &InteractionId,
    declared: &DeclaredSequence,
) -> Option<(InteractionShortcutPreview, u32)> {
    // CR 601.2c: `allocation_point` is the single authority for WHICH announced-target point an
    // allocation is stated over, and the domain's `group`/`ids` are already that point's. Reading
    // the segments back by that same index is what makes the two halves of this element speak
    // about one point: a proposal may carry more than one announced-target decision, and every
    // later one publishes its declared ORDER with no allocation stated over it.
    let domain = shortcut_allocation_domain(interaction_id, &declared.projection)?;
    let index = usize::try_from(domain.group).ok()?;
    let segments = declared.segments.get(index)?;
    if segments.is_empty() || segments.len() != domain.ids.len() {
        return None;
    }

    // A restored save is a wire ingress, so the declared total fails closed rather than wrapping.
    let count = segments
        .iter()
        .try_fold(0u32, |total, segment| total.checked_add(*segment))?;
    let allocation: Vec<AmountAssignment> = domain
        .ids
        .iter()
        .zip(segments)
        .map(|(choice_id, amount)| AmountAssignment {
            choice_id: choice_id.clone(),
            amount: *amount,
        })
        .collect();

    let basis = shortcut_preview_basis(interaction_id, &declared.projection);
    let declared_basis = basis.as_ref().and_then(|basis| basis.declared(&allocation));
    Some((
        shortcut_preview_element(declared_basis, count, allocation),
        domain.group,
    ))
}

fn loop_shortcut_projection(
    waiting_for: &WaitingFor,
) -> Result<LoopShortcutProjection, InteractionReasonCode> {
    use crate::analysis::decision_template::DecisionPointKind;

    let WaitingFor::LoopShortcut {
        schema,
        certificate,
        period,
        declaration,
        ..
    } = waiting_for
    else {
        return Err(InteractionReasonCode::UnsupportedResponse);
    };
    if crate::analysis::loop_check::offer_proves_no_count(schema, certificate, period) {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    }
    if schema.points.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    if schema
        .points
        .iter()
        .map(|point| &point.slot)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        != schema.points.len()
    {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    }
    let mut source_multiplicities = BTreeMap::new();
    for point in &schema.points {
        let multiplicity = source_multiplicities
            .entry(&point.slot.source)
            .or_insert(0usize);
        *multiplicity += 1;
        if *multiplicity > u8::MAX as usize {
            return Err(InteractionReasonCode::InvalidAuthorityState);
        }
    }
    let count = match schema.iteration_count {
        crate::analysis::decision_template::IterationCount::Fixed(suggested) => {
            // CR 733.2a: the picker's ceiling is the capacity this offer published — what the
            // declare handler will accept — never the CR 704 threshold its producer measured and
            // never the raw global safety limit. A count above it would specify a sequence
            // containing an elimination, which is a conditional action. The engine owns this
            // number; the frontend renders it. An offer that measured no threshold carries a
            // capacity at `MAX_SHORTCUT_CYCLES`; one that measured a smaller threshold carries
            // less.
            //
            // CR 704.5a: `elimination_cascade` returns `0` to mean "no legal repetition exists and
            // the caller must not offer". A published offer carrying `0` is an authority
            // violation, not a number to repair — clamping it to `1` renders a one-iteration
            // offer whose single iteration eliminates a player mid-proposal. Reject it in EVERY
            // build: a `debug_assert!` disappears from release, which is precisely where the
            // clamp is what the player sees.
            //
            // THIS GUARD IS ALSO LOAD-BEARING AGAINST A PANIC, not merely against a bad
            // offer. With the lower clamp replaced by `.min(MAX_SHORTCUT_CYCLES)` below,
            // a `0` authority yields `max == 0`, and `suggested.clamp(1, max)` is then
            // `Ord::clamp(1, 0)`, whose `assert!(min <= max)` is a PLAIN assert that
            // survives release. Removing this guard turns a malformed restored dump into an
            // engine panic.
            if schema.deliverable_capacity == 0 {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            // CR 733.2a: a count past the repetition at which the offer's game-ending outcome
            // lands (`win_kind_at`) names repetitions after the game has ended — the response
            // range stops there too (`ShortcutProposal::shortening_places`) — so the picker stops
            // there. A zero `win_kind_at` bounds nothing a picker could show and is left to the
            // capacity guard.
            let max = schema.deliverable_capacity.min(MAX_SHORTCUT_CYCLES).min(
                certificate
                    .win_kind_at
                    .filter(|&at| at > 0)
                    .unwrap_or(u32::MAX),
            );
            InteractionShortcutCountSpec::Fixed {
                min: 1,
                max,
                suggested: suggested.clamp(1, max),
            }
        }
        crate::analysis::decision_template::IterationCount::WithoutEnd => {
            InteractionShortcutCountSpec::WithoutEnd
        }
    };
    // CR 733.2a: carry the measured per-period signature forward so the picker's numbers can
    // state their consequence instead of standing alone. The other authority the magnitudes
    // need — a FINITE count — is `count` above.
    let per_cycle = certificate.per_cycle.clone();
    let mut candidates = Vec::new();
    let mut points = Vec::with_capacity(schema.points.len());
    for point in &schema.points {
        let start = candidates.len();
        let (kind, min, max, unique, ordered, read_only) = match &point.kind {
            DecisionPointKind::Targets {
                legal_targets,
                min_targets,
                max_targets,
                ordered,
            } => {
                if legal_targets.len() > MAX_INTERACTION_LIST_LEN {
                    return Err(InteractionReasonCode::PayloadTooLarge);
                }
                if min_targets > max_targets
                    || *max_targets as usize > MAX_INTERACTION_LIST_LEN
                    || (*max_targets > 0 && legal_targets.is_empty())
                {
                    return Err(InteractionReasonCode::InvalidAuthorityState);
                }
                candidates.extend(
                    legal_targets
                        .iter()
                        .cloned()
                        .map(LoopShortcutCandidateValue::Target),
                );
                (
                    targets_point_kind(&point.slot),
                    *min_targets,
                    *max_targets,
                    false,
                    *ordered,
                    false,
                )
            }
            DecisionPointKind::ConvokeTaps { tappable } => {
                if tappable.len() > MAX_INTERACTION_LIST_LEN {
                    return Err(InteractionReasonCode::PayloadTooLarge);
                }
                candidates.extend(
                    tappable
                        .iter()
                        .copied()
                        .map(LoopShortcutCandidateValue::ConvokeObject),
                );
                (
                    InteractionShortcutPointKind::ConvokeTaps,
                    0,
                    0,
                    true,
                    false,
                    true,
                )
            }
            DecisionPointKind::Mode {
                available_modes,
                min_modes,
                max_modes,
                allow_repeats,
            } => {
                if available_modes.len() > MAX_INTERACTION_LIST_LEN {
                    return Err(InteractionReasonCode::PayloadTooLarge);
                }
                if min_modes > max_modes
                    || *max_modes as usize > MAX_INTERACTION_LIST_LEN
                    || (*max_modes > 0 && available_modes.is_empty())
                    || available_modes
                        .iter()
                        .any(|mode| u32::try_from(*mode).is_err())
                    || available_modes.iter().collect::<HashSet<_>>().len() != available_modes.len()
                    || (!allow_repeats && *max_modes as usize > available_modes.len())
                {
                    return Err(InteractionReasonCode::InvalidAuthorityState);
                }
                candidates.extend(
                    available_modes
                        .iter()
                        .copied()
                        .map(LoopShortcutCandidateValue::Mode),
                );
                (
                    InteractionShortcutPointKind::Mode,
                    *min_modes,
                    *max_modes,
                    !*allow_repeats,
                    true,
                    false,
                )
            }
            DecisionPointKind::MayChoice => {
                // CR 733.2a: a recorded take performs the confirmed period's own answer, so its
                // "may" is stated as fixed and neither answer is offered.
                (
                    InteractionShortcutPointKind::MayChoice,
                    0,
                    0,
                    true,
                    false,
                    true,
                )
            }
            DecisionPointKind::UnlessBreak => {
                candidates.extend([
                    LoopShortcutCandidateValue::Unless(
                        crate::analysis::decision_template::UnlessPaymentOption::Pay,
                    ),
                    LoopShortcutCandidateValue::Unless(
                        crate::analysis::decision_template::UnlessPaymentOption::Decline,
                    ),
                ]);
                (
                    InteractionShortcutPointKind::UnlessBreak,
                    1,
                    1,
                    true,
                    false,
                    false,
                )
            }
            DecisionPointKind::ManaColor { color } => {
                candidates.push(LoopShortcutCandidateValue::ManaColor(*color));
                (
                    InteractionShortcutPointKind::ManaColor,
                    0,
                    0,
                    true,
                    false,
                    true,
                )
            }
            // CR 616.1: the declared place of a replacement effect is a statement, not an option.
            DecisionPointKind::Order { pos, .. } => {
                if *pos == 0 {
                    candidates.extend(
                        replacement_order_statement(schema.points.iter().filter_map(|point| {
                            let DecisionPointKind::Order { pos, .. } = point.kind else {
                                return None;
                            };
                            Some((&point.slot.source, pos))
                        }))
                        .unwrap_or_default(),
                    );
                }
                (InteractionShortcutPointKind::Order, 0, 0, true, true, true)
            }
            // CR 514.1 + CR 401.2: stated read-only, with no candidate, since its cards are
            // chosen live.
            DecisionPointKind::CleanupDiscard => (
                InteractionShortcutPointKind::CleanupDiscard,
                0,
                0,
                true,
                false,
                true,
            ),
        };
        if candidates.len() > MAX_INTERACTION_LIST_LEN {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        points.push(LoopShortcutPointProjection {
            slot: point.slot.clone(),
            kind,
            min,
            max,
            unique,
            ordered,
            read_only,
            candidate_indices: (start..candidates.len()).collect(),
        });
    }
    let outcome = loop_shortcut_outcome(certificate, &count);
    Ok(LoopShortcutProjection {
        count,
        per_cycle,
        points,
        candidates,
        suggestion: schema.suggestion(declaration.as_ref()).cloned(),
        leading_aims: schema.leading_aims.clone(),
        outcome,
    })
}

/// CR 733.2a: one repetition's net change — a signature stating every repetition gives its
/// published count-1 element, else itself folded once; any other gives the repetition the
/// statement's objects describe, folded once; `None` when neither states one.
fn loop_shortcut_net_change(
    projection: &LoopShortcutProjection,
    objects: &PeriodObjects,
    preview: &[InteractionShortcutPreview],
) -> Option<Vec<InteractionShortcutPreviewEntry>> {
    match projection.per_cycle.as_ref()?.every_repetition() {
        Some(period) => Some(match preview.iter().find(|element| element.count == 1) {
            Some(element) => element.entries.clone(),
            None => shortcut_preview_entries(period, 1, None),
        }),
        None => (objects.delta.as_ref()).map(|delta| shortcut_preview_entries(delta, 1, None)),
    }
}

/// CR 733.2a: the statement of one repetition, its objects minted from `filtered_state`, which
/// skips any whose identity the viewer may not see; `None` when it states nothing or exceeds its
/// own budget.
fn loop_shortcut_period(
    filtered_state: &GameState,
    objects: &PeriodObjects,
    entries: Option<Vec<InteractionShortcutPreviewEntry>>,
) -> Option<InteractionShortcutPeriod> {
    use crate::analysis::resource::ObjectChange;
    let amount = |amount: i64| amount.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let changes: Vec<_> = (objects.changes.iter())
        .filter_map(|changed| {
            Some(InteractionShortcutObjectChange {
                object: object_surface(
                    filtered_state,
                    changed.object,
                    InteractionRoleCode::Changed,
                )?,
                change: match &changed.change {
                    ObjectChange::DamageMarked { amount: marked } => {
                        InteractionShortcutObjectChangeKind::DamageMarked {
                            amount: amount(*marked),
                        }
                    }
                    ObjectChange::Counters {
                        counter_type,
                        amount: moved,
                    } => InteractionShortcutObjectChangeKind::Counters {
                        counter_type: counter_type.as_str().into_owned(),
                        amount: amount(*moved),
                    },
                    ObjectChange::Remade => InteractionShortcutObjectChangeKind::Remade,
                },
            })
        })
        .collect();
    let sources: Vec<_> = (objects.sources.iter())
        .filter_map(|&id| object_surface(filtered_state, id, InteractionRoleCode::Source))
        .collect();
    (entries.is_some() || !changes.is_empty() || !sources.is_empty())
        .then_some(InteractionShortcutPeriod {
            entries,
            changes,
            sources,
        })
        .filter(|period| bound_shortcut_period(period).is_ok())
}

/// The projection-layer code for a loop's classified outcome. Exhaustive, so a new `WinKind`
/// build-breaks here rather than publishing nothing.
fn shortcut_outcome_kind(
    kind: crate::analysis::loop_check::WinKind,
) -> InteractionShortcutOutcomeKind {
    use crate::analysis::loop_check::WinKind;
    match kind {
        WinKind::LethalDamage => InteractionShortcutOutcomeKind::LethalDamage,
        WinKind::PoisonLoss => InteractionShortcutOutcomeKind::PoisonLoss,
        WinKind::Decking => InteractionShortcutOutcomeKind::Decking,
        WinKind::ImmediateWin => InteractionShortcutOutcomeKind::ImmediateWin,
        WinKind::ExtraTurns => InteractionShortcutOutcomeKind::ExtraTurns,
        WinKind::Advantage => InteractionShortcutOutcomeKind::Advantage,
    }
}

/// CR 733.2a + CR 704.5a: the outcome the ending a declarer selects reaches, stated through
/// `loop_check::outcome_at_ending` for the count spec the picker publishes.
///
/// A non-numeric ending is stated unkeyed. Over a fixed picker an outcome is monotone in the
/// count — once a take reaches it, every longer take does — so one reached at the picker's
/// smallest count is reached at all of them and is stated unkeyed too; otherwise it is keyed to
/// the proved crossing, the one count inside the picker that reaches it (the picker's maximum
/// stops at that crossing). A crossing outside the picker states nothing.
fn loop_shortcut_outcome(
    certificate: &crate::analysis::loop_check::LoopCertificate,
    count: &InteractionShortcutCountSpec,
) -> Option<InteractionShortcutOutcome> {
    use crate::analysis::decision_template::IterationCount;
    let stated = |ending: IterationCount, count: Option<u32>| {
        crate::analysis::loop_check::outcome_at_ending(
            certificate.win_kind,
            certificate.win_kind_at,
            &ending,
        )
        .map(|kind| InteractionShortcutOutcome {
            count,
            kind: shortcut_outcome_kind(kind),
        })
    };
    match *count {
        InteractionShortcutCountSpec::WithoutEnd => stated(IterationCount::WithoutEnd, None),
        InteractionShortcutCountSpec::Fixed { min, max, .. } => {
            stated(IterationCount::Fixed(min), None).or_else(|| {
                certificate
                    .win_kind_at
                    .filter(|at| (min..=max).contains(at))
                    .and_then(|at| stated(IterationCount::Fixed(at), Some(at)))
            })
        }
    }
}

/// CR 733.2a + CR 733.2b: the outcome a pending proposal reaches at its current ending point —
/// the declared count, or the place a responder named — stated through the same
/// `loop_check::outcome_at_ending` authority as the declarer's.
fn shortcut_reply_outcome(waiting_for: &WaitingFor) -> Option<InteractionShortcutOutcomeKind> {
    let WaitingFor::RespondToShortcut { proposal, .. } = waiting_for else {
        return None;
    };
    crate::analysis::loop_check::outcome_at_ending(
        proposal.win_kind,
        proposal.win_kind_at,
        &proposal.count,
    )
    .map(shortcut_outcome_kind)
}

fn comparator_dto(comparator: Comparator) -> AggregateComparator {
    match comparator {
        Comparator::GT => AggregateComparator::GreaterThan,
        Comparator::LT => AggregateComparator::LessThan,
        Comparator::GE => AggregateComparator::AtLeast,
        Comparator::LE => AggregateComparator::AtMost,
        Comparator::EQ => AggregateComparator::Equal,
        Comparator::NE => AggregateComparator::NotEqual,
    }
}

fn count_constraint(min: usize, max: usize) -> SelectionConstraint {
    SelectionConstraint::Count {
        min: min.min(u32::MAX as usize) as u32,
        max: max.min(u32::MAX as usize) as u32,
    }
}

/// CR 608.2d + CR 202.3: the client contract for a resolution-time chosen set
/// under an optional whole-set constraint. An aggregate is projected only when
/// the count cannot bind (an up-to choice whose maximum covers every offered
/// card); otherwise the engine validates.
fn chosen_set_selection_constraint(
    constraint: Option<&ChooseFromZoneConstraint>,
    up_to: bool,
    max: usize,
    offered: usize,
) -> SelectionConstraint {
    let min = if up_to { 0 } else { max };
    match constraint {
        None => count_constraint(min, max),
        Some(ChooseFromZoneConstraint::TotalManaValue { comparator, value })
            if up_to && max >= offered =>
        {
            SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::ManaValue,
                comparator: comparator_dto(*comparator),
                amount: *value,
            }
        }
        Some(ChooseFromZoneConstraint::DistinctCardTypes { .. })
        | Some(ChooseFromZoneConstraint::TotalManaValue { .. })
        | Some(ChooseFromZoneConstraint::SharesQualities { .. })
        | Some(ChooseFromZoneConstraint::MatchEachFilter { .. }) => {
            SelectionConstraint::EngineValidatedCount {
                min: min.min(u32::MAX as usize) as u32,
                max: max.min(u32::MAX as usize) as u32,
            }
        }
    }
}

/// The most objects a selection admits, or `None` when an aggregate bounds it
/// by a property total rather than by a count. The read-side counterpart of
/// [`count_constraint`]; [`selection_progress`] publishes it as
/// `InteractionProgress::maximum`, and the attachment fan gates on it.
fn selection_max_count(constraint: &SelectionConstraint) -> Option<u32> {
    match constraint {
        SelectionConstraint::Count { max, .. }
        | SelectionConstraint::EngineValidatedCount { max, .. } => Some(*max),
        SelectionConstraint::Aggregate { .. } => None,
    }
}

fn effect_zone_intent(effect_kind: EffectKind, destination: Option<Zone>) -> InteractionIntentCode {
    if effect_kind == EffectKind::Sacrifice && destination.is_none() {
        InteractionIntentCode::Sacrifice
    } else {
        match destination {
            Some(Zone::Hand) => InteractionIntentCode::Return,
            Some(Zone::Exile) => InteractionIntentCode::Exile,
            Some(Zone::Battlefield)
            | Some(Zone::Library)
            | Some(Zone::Graveyard)
            | Some(Zone::Stack)
            | Some(Zone::Command)
            | None => InteractionIntentCode::Choose,
        }
    }
}

/// CR 115.1 + CR 601.2c: Label a target announcement with what the announcing
/// spell or ability will do to the thing being chosen.
///
/// Mirrors `effect_zone_intent` above: the slot stores the game fact
/// (`EffectKind`), and this projection-layer function decides how to present
/// it. Nothing about the label is stored in `GameState`.
///
/// The catch-all is deliberate and safe. `EffectKind` has 231 variants, the
/// overwhelming majority of which never reach a CR 115.1 target slot, and the
/// fallback is the NEUTRAL `Choose` — so an unmapped or newly-added kind reads
/// as "just pick one", which is an honest partial rather than a wrong claim.
/// An exhaustive match here would be 231 arms whose default answer is the same
/// value, and would make every unrelated effect addition edit this function.
fn target_intent(effect_kind: EffectKind, detail: TargetEffectDetail) -> InteractionIntentCode {
    // The zone family's unit tag says only "a zone change"; the destination is
    // the deciding fact and is stamped on the slot. Delegate to the existing
    // zone labeller rather than reimplementing it, so `EffectZoneChoice` and a
    // zone-change target announcement can never disagree.
    if let TargetEffectDetail::Destination(destination) = detail {
        return effect_zone_intent(effect_kind, Some(destination));
    }
    match effect_kind {
        // CR 120.1: damage.
        EffectKind::DealDamage
        | EffectKind::DamageAll
        | EffectKind::DamageEachPlayer
        | EffectKind::ApplyPostReplacementDamage
        | EffectKind::ResumeDamageBatch
        | EffectKind::EachDealsDamageEqualToPower
        | EffectKind::EachSourceDealsDamage => InteractionIntentCode::Damage,
        // CR 701.8: destroy.
        EffectKind::Destroy | EffectKind::DestroyAll => InteractionIntentCode::Destroy,
        // CR 701.19: regeneration shield. Unambiguously protective.
        EffectKind::Regenerate | EffectKind::RemoveAllDamage => InteractionIntentCode::Regenerate,
        // CR 701.6: counter a spell.
        EffectKind::Counter | EffectKind::CounterAll => InteractionIntentCode::Counter,
        // CR 701.21: sacrifice.
        EffectKind::Sacrifice | EffectKind::ChooseAndSacrificeRest | EffectKind::Exploit => {
            InteractionIntentCode::Sacrifice
        }
        // CR 701.26: tap / untap.
        EffectKind::Tap | EffectKind::TapAll => InteractionIntentCode::Tap,
        EffectKind::Untap | EffectKind::UntapAll => InteractionIntentCode::Untap,
        // CR 701.17: mill.
        EffectKind::Mill => InteractionIntentCode::Mill,
        // CR 701.9: discard.
        EffectKind::DiscardCard | EffectKind::Discard => InteractionIntentCode::Discard,
        // CR 121.1: draw.
        EffectKind::Draw => InteractionIntentCode::Draw,
        // CR 119.3: life gain / loss.
        EffectKind::GainLife => InteractionIntentCode::GainLife,
        EffectKind::LoseLife => InteractionIntentCode::LoseLife,
        // CR 701.14: fight.
        EffectKind::Fight => InteractionIntentCode::Fight,
        // CR 701.3: attach (Auras and Equipment).
        EffectKind::Attach | EffectKind::AttachAll | EffectKind::ReturnAsAura => {
            InteractionIntentCode::Attach
        }
        // CR 707: copy.
        EffectKind::CopySpell
        | EffectKind::EpicCopy
        | EffectKind::CastCopyOfCard
        | EffectKind::CopyTokenOf
        | EffectKind::BecomeCopy => InteractionIntentCode::Copy,
        // CR 613.1b: control change.
        EffectKind::GainControl
        | EffectKind::GainControlAll
        | EffectKind::ControlNextTurn
        | EffectKind::GiveControl
        | EffectKind::ExchangeControl => InteractionIntentCode::GainControl,
        // CR 701.20: reveal.
        EffectKind::Reveal | EffectKind::RevealUntil => InteractionIntentCode::Reveal,
        // CR 406.1: exile. Only the kinds that name exile in the tag itself
        // qualify. Plain "exile target creature" is `EffectKind::ChangeZone`,
        // whose destination lives in the `Effect` payload and not in the unit
        // tag, so it cannot be recognized here and stays neutral below — the
        // same shape as the `Pump` sign problem. `effect_zone_intent` solves
        // this for `EffectZoneChoice` only because that state stores the
        // destination alongside the kind.
        EffectKind::ExileHaunting | EffectKind::ExileTop | EffectKind::HeistExile => {
            InteractionIntentCode::Exile
        }
        // Return to hand ("bounce"). Not a keyword action, so no CR citation:
        // it is an ordinary zone change to the owner's hand.
        EffectKind::Bounce | EffectKind::BounceAll => InteractionIntentCode::Return,
        // CR 613.4: characteristic modification. Covers both directions —
        // `EffectKind` is a unit tag, so `Pump` is the same variant for
        // "+3/+3" and "-3/-3" (`Effect::Pump` carries the sign in `PtValue`,
        // and that sign can be dynamic). `Modify` therefore names the action
        // and claims no disposition; see the adapter's mapping for the
        // consequence at the protocol boundary.
        // CR 613.4: direction is read off `Effect::Pump`'s `PtValue` payload at
        // slot construction, because `EffectKind` cannot carry it. `Modify`
        // survives for the two populations where no direction is true: a
        // dynamic magnitude (X / count-based) and a genuinely opposing
        // modification ("+2/-2").
        EffectKind::Pump | EffectKind::PumpAll => match detail {
            TargetEffectDetail::Modification {
                direction: PtDirection::Increase,
            } => InteractionIntentCode::Buff,
            TargetEffectDetail::Modification {
                direction: PtDirection::Decrease,
            } => InteractionIntentCode::Debuff,
            TargetEffectDetail::None | TargetEffectDetail::Destination(_) => {
                InteractionIntentCode::Modify
            }
        },
        EffectKind::SwitchPT
        | EffectKind::DoublePT
        | EffectKind::DoublePTAll
        | EffectKind::PutCounter
        | EffectKind::PutCounterAll
        | EffectKind::PutChosenCounter
        | EffectKind::RemoveCounter
        | EffectKind::MultiplyCounter
        | EffectKind::MoveCounters
        | EffectKind::Animate => InteractionIntentCode::Modify,
        // Everything else is either not reachable from a target slot or has no
        // effect-semantic disposition (e.g. `NoOp`, which the mutate and other
        // pipeline-resolved slots carry). Neutral by construction.
        _ => InteractionIntentCode::Choose,
    }
}

fn pay_cost_intent(kind: &PayCostKind) -> InteractionIntentCode {
    match kind {
        PayCostKind::Discard
        | PayCostKind::Reveal { shared_quality: _ }
        | PayCostKind::Behold { .. } => InteractionIntentCode::Pay,
        PayCostKind::Sacrifice => InteractionIntentCode::Sacrifice,
        PayCostKind::ReturnToHand => InteractionIntentCode::Return,
        PayCostKind::ExileFromZone { .. }
        | PayCostKind::ExileMaterials { .. }
        | PayCostKind::ExilePermanent { .. }
        | PayCostKind::ExileFromManaZone { .. }
        | PayCostKind::ExileAggregate { .. } => InteractionIntentCode::Exile,
        PayCostKind::UnattachFrom { .. }
        | PayCostKind::PutIntoLibrary { .. }
        | PayCostKind::PutCounters { .. } => InteractionIntentCode::Choose,
        PayCostKind::RemoveCounter { .. } => InteractionIntentCode::Pay,
        PayCostKind::TapCreatures { direction, .. } => match direction {
            crate::types::ability::TapStateChange::Tap => InteractionIntentCode::Tap,
            crate::types::ability::TapStateChange::Untap => InteractionIntentCode::Untap,
        },
    }
}

/// Projection for the rule-sensitive board-selection family that the legacy
/// frontend currently derives in `getBoardChoiceView`. Keeping the frontend
/// path intact during this hidden phase avoids dual production authority while
/// making the engine contract complete for the later cutover.
fn selection_projection(
    waiting_for: &WaitingFor,
    state: &GameState,
    semantic_owner: PlayerId,
) -> Result<Option<SelectionProjection>, InteractionReasonCode> {
    if tap_payment_prompt_has_no_payers(waiting_for) {
        return Ok(None);
    }
    let candidate_count = match waiting_for {
        WaitingFor::OpeningHandBottomCards { .. } | WaitingFor::MulliganDecision { .. } => state
            .players
            .get(semantic_owner.0 as usize)
            .map_or(0, |player| player.hand.len()),
        WaitingFor::EffectZoneChoice { cards, .. } => cards.len(),
        WaitingFor::KeepWithinTotalPowerChoice { eligible, .. }
        | WaitingFor::KeepExactPermanentsChoice { eligible, .. } => eligible.len(),
        WaitingFor::PayCost {
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::AmongObjects,
                    ..
                },
            ..
        } => 0,
        WaitingFor::PayCost { choices, .. } => choices.len(),
        WaitingFor::WardSacrificeChoice { permanents, .. }
        | WaitingFor::UnlessBounceChoice { permanents, .. } => permanents.len(),
        WaitingFor::CrewVehicle {
            eligible_creatures, ..
        }
        | WaitingFor::SaddleMount {
            eligible_creatures, ..
        }
        | WaitingFor::StationTarget {
            eligible_creatures, ..
        }
        | WaitingFor::HarmonizeTapChoice {
            eligible_creatures, ..
        } => eligible_creatures.len(),
        WaitingFor::BlightChoice { creatures, .. }
        | WaitingFor::UnlessBlightChoice { creatures, .. } => creatures.len(),
        WaitingFor::ChooseRingBearer { candidates, .. } => candidates.len(),
        WaitingFor::ChooseUntapSubset { group, .. } => group.len(),
        WaitingFor::ScryChoice { cards, .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { cards, .. }
        | WaitingFor::SurveilChoice { cards, .. }
        | WaitingFor::SearchChoice { cards, .. }
        | WaitingFor::SearchPartitionChoice { cards, .. }
        | WaitingFor::ChooseFromZoneChoice { cards, .. }
        | WaitingFor::ConniveDiscard { cards, .. }
        | WaitingFor::DiscardChoice { cards, .. }
        | WaitingFor::HeroEventChoice { cards, .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { cards, .. }
        | WaitingFor::DiscardToHandSize { cards, .. }
        | WaitingFor::WardDiscardChoice { cards, .. }
        | WaitingFor::CollectEvidenceChoice { cards, .. } => cards.len(),
        WaitingFor::RevealChoice { cards, .. } if reveal_choice_is_card_selection(waiting_for) => {
            cards.len()
        }
        WaitingFor::DigChoice {
            selectable_cards, ..
        } => selectable_cards.len(),
        WaitingFor::DigRestSplitChoice { cards, .. } => cards.len(),
        WaitingFor::SeparatePilesPartition { eligible, .. } => eligible.len(),
        WaitingFor::RippleBottomOrder { cards, .. }
        | WaitingFor::RevealUntilBottomOrder { cards, .. }
        | WaitingFor::DigBottomOrder { cards, .. } => cards.len(),
        _ => 0,
    };
    if candidate_count > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }

    Ok(match waiting_for {
        WaitingFor::ResolveAllConsent { .. } | WaitingFor::ResolveAllReady { .. } => None,
        // The dedicated response schema carries two ordered piles per library.
        WaitingFor::LibraryTopArrangement { .. } => None,
        WaitingFor::OpeningHandBottomCards { pending, .. } => pending
            .iter()
            .find(|entry| entry.player == semantic_owner)
            .and_then(|entry| {
                state
                    .players
                    .get(semantic_owner.0 as usize)
                    .map(|player| SelectionProjection {
                        object_ids: player.hand.iter().copied().collect(),
                        constraint: count_constraint(entry.count as usize, entry.count as usize),
                        confirm: ConfirmSemantics::Explicit,
                        intent: InteractionIntentCode::Choose,
                        action: SelectionAction::SelectCards,
                        source_id: None,
                    })
            }),
        WaitingFor::MulliganDecision { pending, .. } => pending
            .iter()
            .find(|entry| entry.player == semantic_owner)
            .and_then(|entry| match entry.phase {
                crate::types::game_state::MulliganDecisionPhase::Declare => None,
                crate::types::game_state::MulliganDecisionPhase::BottomCards { count, then } => {
                    state
                        .players
                        .get(semantic_owner.0 as usize)
                        .map(|player| SelectionProjection {
                            object_ids: player
                                .hand
                                .iter()
                                .copied()
                                .filter(|object_id| {
                                    !matches!(
                                        then,
                                        crate::types::game_state::PendingMulliganAction::UseSerumPowder {
                                            object_id: powder_id,
                                        } if *object_id == powder_id
                                    )
                                })
                                .collect(),
                            constraint: count_constraint(count as usize, count as usize),
                            confirm: ConfirmSemantics::Explicit,
                            intent: InteractionIntentCode::Choose,
                            action: SelectionAction::SelectCards,
                            source_id: None,
                        })
                }
            }),
        WaitingFor::EffectZoneChoice {
            cards,
            count,
            min_count,
            up_to,
            effect_kind,
            destination,
            source_id,
            ..
        } => {
            let minimum = if *up_to { *min_count } else { *count };
            Some(SelectionProjection {
                object_ids: cards.clone(),
                constraint: count_constraint(minimum, *count),
                confirm: if minimum == 1 && *count == 1 {
                    ConfirmSemantics::Immediate
                } else {
                    ConfirmSemantics::Explicit
                },
                intent: effect_zone_intent(*effect_kind, *destination),
                action: SelectionAction::SelectCards,
                source_id: Some(*source_id),
            })
        }
        WaitingFor::KeepWithinTotalPowerChoice {
            eligible,
            cap,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible.clone(),
            constraint: SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::Power,
                comparator: AggregateComparator::AtMost,
                amount: *cap,
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Keep,
            action: SelectionAction::KeepWithinPower,
            source_id: Some(*source_id),
        }),
        // CR 101.4 + CR 701.21a: exact (`minimum_count == None`) or up-to
        // keeper; the engine publishes both bounds.
        WaitingFor::KeepExactPermanentsChoice {
            eligible,
            required_count,
            minimum_count,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible.clone(),
            constraint: count_constraint(
                minimum_count.unwrap_or(*required_count),
                *required_count,
            ),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Keep,
            action: SelectionAction::KeepExact,
            source_id: Some(*source_id),
        }),
        WaitingFor::PayCost {
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::AmongObjects,
                    ..
                },
            ..
        } => None,
        WaitingFor::PayCost {
            kind,
            choices,
            count,
            min_count,
            ..
        } => {
            let constraint = match kind {
                PayCostKind::TapCreatures {
                    mode: TapCreaturesSelectionMode::Aggregate(aggregate),
                    ..
                } => match aggregate.stat {
                    TapCreaturesAggregateStat::TotalPower => SelectionConstraint::Aggregate {
                        function: InteractionAggregateFunction::Sum,
                        property: InteractionObjectProperty::Power,
                        comparator: comparator_dto(aggregate.comparator),
                        amount: aggregate.value,
                    },
                },
                PayCostKind::ExileAggregate {
                    function,
                    property,
                    comparator,
                    value,
                    ..
                } => SelectionConstraint::Aggregate {
                    function: aggregate_function_code(*function),
                    property: object_property_code(*property),
                    comparator: comparator_dto(*comparator),
                    amount: *value,
                },
                // CR 107.3a: both count-bounded forms project as a plain
                // `[min_count, count]` selection; the X-sentinel's freedom is
                // already encoded in the bounds the registration site published.
                PayCostKind::TapCreatures {
                    mode:
                        TapCreaturesSelectionMode::Fixed
                        | TapCreaturesSelectionMode::VariableX
                        | TapCreaturesSelectionMode::AnyNumber,
                    ..
                }
                | PayCostKind::Discard
                | PayCostKind::Reveal { shared_quality: _ }
                | PayCostKind::Sacrifice
                | PayCostKind::ReturnToHand
                | PayCostKind::ExileFromZone { .. }
                | PayCostKind::PutIntoLibrary { .. }
                | PayCostKind::PutCounters { .. }
                | PayCostKind::ExileMaterials { .. }
                | PayCostKind::ExilePermanent { .. }
                | PayCostKind::ExileFromManaZone { .. }
                | PayCostKind::UnattachFrom { .. }
                | PayCostKind::RemoveCounter { .. }
                | PayCostKind::Behold { .. } => count_constraint(*min_count, *count),
            };
            Some(SelectionProjection {
                object_ids: choices.clone(),
                constraint,
                confirm: ConfirmSemantics::Explicit,
                intent: pay_cost_intent(kind),
                action: SelectionAction::SelectCards,
                source_id: None,
            })
        }
        WaitingFor::WardSacrificeChoice {
            permanents,
            min_total_power,
            ..
        } => Some(SelectionProjection {
            object_ids: permanents.clone(),
            constraint: min_total_power.map_or_else(
                || count_constraint(1, 1),
                |amount| SelectionConstraint::Aggregate {
                    function: InteractionAggregateFunction::Sum,
                    property: InteractionObjectProperty::Power,
                    comparator: AggregateComparator::AtLeast,
                    amount,
                },
            ),
            confirm: if min_total_power.is_none() {
                ConfirmSemantics::Immediate
            } else {
                ConfirmSemantics::Explicit
            },
            intent: InteractionIntentCode::Sacrifice,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::CrewVehicle {
            vehicle_id,
            crew_power,
            eligible_creatures,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible_creatures.clone(),
            constraint: SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::Power,
                comparator: AggregateComparator::AtLeast,
                amount: *crew_power as i32,
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Crew,
            action: SelectionAction::Crew {
                vehicle_id: *vehicle_id,
            },
            source_id: Some(*vehicle_id),
        }),
        WaitingFor::SaddleMount {
            mount_id,
            saddle_power,
            eligible_creatures,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible_creatures.clone(),
            constraint: SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::Power,
                comparator: AggregateComparator::AtLeast,
                amount: *saddle_power as i32,
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Saddle,
            action: SelectionAction::Saddle {
                mount_id: *mount_id,
            },
            source_id: Some(*mount_id),
        }),
        WaitingFor::StationTarget {
            spacecraft_id,
            eligible_creatures,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible_creatures.clone(),
            constraint: count_constraint(1, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::Station,
            action: SelectionAction::Station {
                spacecraft_id: *spacecraft_id,
            },
            source_id: Some(*spacecraft_id),
        }),
        WaitingFor::BlightChoice {
            creatures,
            pending_cast,
            ..
        } => Some(SelectionProjection {
            object_ids: creatures.clone(),
            constraint: count_constraint(1, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::Blight,
            action: SelectionAction::SelectCards,
            source_id: Some(pending_cast.object_id),
        }),
        WaitingFor::UnlessBounceChoice { permanents, .. } => Some(SelectionProjection {
            object_ids: permanents.clone(),
            constraint: count_constraint(1, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::Return,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::HarmonizeTapChoice {
            eligible_creatures,
            pending_cast,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible_creatures.clone(),
            constraint: count_constraint(0, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::Tap,
            action: SelectionAction::Harmonize,
            source_id: Some(pending_cast.object_id),
        }),
        WaitingFor::ChooseRingBearer { candidates, .. } => Some(SelectionProjection {
            object_ids: candidates.clone(),
            constraint: count_constraint(1, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::RingBearer,
            action: SelectionAction::RingBearer,
            source_id: None,
        }),
        WaitingFor::ChooseUntapSubset { group, max, .. } => Some(SelectionProjection {
            object_ids: group.clone(),
            constraint: count_constraint(0, *max),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::ScryChoice { cards, .. } | WaitingFor::SurveilChoice { cards, .. } => {
            Some(SelectionProjection {
                object_ids: cards.clone(),
                constraint: count_constraint(0, cards.len()),
                confirm: ConfirmSemantics::Explicit,
                intent: InteractionIntentCode::Choose,
                action: SelectionAction::SelectCards,
                source_id: None,
            })
        }
        // CR 702.60a + CR 608.2d: the controller submits a full permutation of
        // the uncast revealed pile as its bottom-placement order.
        WaitingFor::RippleBottomOrder {
            cards, source_id, ..
        }
        | WaitingFor::RevealUntilBottomOrder {
            cards, source_id, ..
        }
        | WaitingFor::DigBottomOrder {
            cards, source_id, ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(cards.len(), cards.len()),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::ArrangePlanarDeckTopChoice {
            cards, keep_on_top, ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*keep_on_top, *keep_on_top),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Keep,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::DigChoice {
            selectable_cards,
            keep_count,
            up_to,
            source_id,
            constraint,
            ..
        } => {
            let maximum = (*keep_count).min(selectable_cards.len());
            Some(SelectionProjection {
                object_ids: selectable_cards.clone(),
                constraint: chosen_set_selection_constraint(
                    constraint.as_ref(),
                    *up_to,
                    maximum,
                    selectable_cards.len(),
                ),
                confirm: ConfirmSemantics::Explicit,
                intent: InteractionIntentCode::Keep,
                action: SelectionAction::SelectCards,
                source_id: *source_id,
            })
        }
        // CR 401.2 + CR 401.4 + CR 608.2d: the whole remainder pile is offered
        // and the player submits a full permutation of it — the leading
        // `top_count` entries take the top, the rest take the bottom, each in
        // the submitted order. Exact bounds of `cards.len()`, identical to the
        // sibling `RippleBottomOrder` arrangement projection above; the client
        // never computes a second list and never computes the split point
        // (`top_count` is engine-supplied on the prompt).
        WaitingFor::DigRestSplitChoice { cards, source_id, .. } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(cards.len(), cards.len()),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: *source_id,
        }),
        WaitingFor::SearchChoice {
            cards,
            count,
            up_to,
            allows_partial_find,
            constraint,
            ..
        } => {
            let partial = *up_to || *allows_partial_find || constraint.permits_partial_find();
            let bounds = (if partial { 0 } else { *count }, *count);
            let constraint = match constraint {
                SearchSelectionConstraint::None => count_constraint(bounds.0, bounds.1),
                SearchSelectionConstraint::TotalManaValue { comparator, value } => {
                    SelectionConstraint::Aggregate {
                        function: InteractionAggregateFunction::Sum,
                        property: InteractionObjectProperty::ManaValue,
                        comparator: comparator_dto(*comparator),
                        amount: *value,
                    }
                }
                SearchSelectionConstraint::SharesQualities { .. }
                | SearchSelectionConstraint::MatchEachFilter { .. } => {
                    SelectionConstraint::EngineValidatedCount {
                        min: bounds.0.min(u32::MAX as usize) as u32,
                        max: bounds.1.min(u32::MAX as usize) as u32,
                    }
                }
            };
            Some(SelectionProjection {
                object_ids: cards.clone(),
                constraint,
                confirm: ConfirmSemantics::Explicit,
                intent: InteractionIntentCode::Choose,
                action: SelectionAction::SelectCards,
                source_id: None,
            })
        }
        WaitingFor::SearchPartitionChoice {
            cards,
            primary_count,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*primary_count as usize, *primary_count as usize),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::RevealChoice {
            cards, cardinality, ..
        } if reveal_choice_is_card_selection(waiting_for) => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: match cardinality {
                ObjectSelectionCardinality::Exactly { count } => {
                    count_constraint(*count as usize, *count as usize)
                }
                ObjectSelectionCardinality::AnyNumber => count_constraint(0, cards.len()),
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::ChooseFromZoneChoice {
            cards,
            count,
            up_to,
            constraint,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: chosen_set_selection_constraint(
                constraint.as_ref(),
                *up_to,
                *count,
                cards.len(),
            ),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::ConniveDiscard {
            cards,
            count,
            source_id,
            ..
        }
        | WaitingFor::DiscardChoice {
            cards,
            count,
            source_id,
            up_to: false,
            unless_filter: None,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*count, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::DiscardChoice {
            cards,
            count,
            source_id,
            up_to: true,
            min_count,
            unless_filter: None,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            // An up-to discard ranges `min_count..=count`: 0 for "any number" (CR 107.1c), 1 for "one or more" (from the card text).
            constraint: count_constraint(*min_count, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        // Turtle Team-Up hero-choice: the same SelectCards projection as a
        // discard, sourced from the resolving Event. No unless-filter shape.
        WaitingFor::HeroEventChoice {
            cards,
            count,
            event_id,
            up_to: false,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*count, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*event_id),
        }),
        WaitingFor::HeroEventChoice {
            cards,
            count,
            event_id,
            up_to: true,
            min,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*min, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*event_id),
        }),
        WaitingFor::DiscardChoice {
            cards,
            count,
            source_id,
            up_to,
            unless_filter: Some(_),
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: SelectionConstraint::EngineValidatedCount {
                min: if *up_to || *count == 0 { 0 } else { 1 },
                max: (*count).max(1).min(u32::MAX as usize) as u32,
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::DrawnThisTurnTopdeckChoice {
            cards,
            count,
            min_count,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*min_count, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: Some(*source_id),
        }),
        WaitingFor::DiscardToHandSize { cards, count, .. } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(*count, *count),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::WardDiscardChoice { cards, .. } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: count_constraint(1, 1),
            confirm: ConfirmSemantics::Immediate,
            intent: InteractionIntentCode::Pay,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::CollectEvidenceChoice {
            cards,
            minimum_mana_value,
            ..
        } => Some(SelectionProjection {
            object_ids: cards.clone(),
            constraint: SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::ManaValue,
                comparator: AggregateComparator::AtLeast,
                amount: (*minimum_mana_value).min(i32::MAX as u32) as i32,
            },
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Pay,
            action: SelectionAction::SelectCards,
            source_id: None,
        }),
        WaitingFor::SeparatePilesPartition {
            eligible,
            source_id,
            ..
        } => Some(SelectionProjection {
            object_ids: eligible.iter().copied().collect(),
            constraint: count_constraint(0, eligible.len()),
            confirm: ConfirmSemantics::Explicit,
            intent: InteractionIntentCode::Choose,
            action: SelectionAction::PilePartition,
            source_id: Some(*source_id),
        }),
        WaitingFor::Priority { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::OutsideGameChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::NamedChoice { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::ModeChoice { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        // CR 601.2f: the candidate generator emits exactly one action per
        // distinct locked total cost the engine proved reachable, so the
        // schema it projects IS complete for this prompt — two orders that
        // lock the same cost are indistinguishable to the game.
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::AlternativeCastChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::AbilityModeChoice { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::AuctionBid { .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. }
        | WaitingFor::PayAmountChoice { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. }
        | WaitingFor::PhyrexianPayment { .. } => None,
    })
}

fn counter_distribution_projection(
    waiting_for: &WaitingFor,
    state: &GameState,
) -> Result<Option<CounterDistributionProjection>, InteractionReasonCode> {
    let WaitingFor::PayCost {
        kind:
            PayCostKind::RemoveCounter {
                counter_type,
                count,
                selection: CounterCostSelection::AmongObjects,
            },
        choices,
        ..
    } = waiting_for
    else {
        return Ok(None);
    };

    if choices.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }

    let budgets = super::effects::counters::counter_removal_budgets(
        state,
        choices.iter().copied(),
        counter_type,
    );
    let candidates: Vec<_> = budgets
        .iter()
        .flat_map(CounterRemovalBudget::rows)
        .take(MAX_INTERACTION_LIST_LEN + 1)
        .map(|row| CounterAssignmentCandidate {
            object_id: row.object_id,
            counter_type: row.counter_type,
            available: row.count,
        })
        .collect();
    if candidates.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(Some(CounterDistributionProjection {
        candidates,
        total: *count,
    }))
}

fn interaction_choice_id(
    interaction_id: &InteractionId,
    namespace: char,
    index: usize,
) -> InteractionChoiceId {
    InteractionChoiceId(format!("{}.{}{}", interaction_id.0, namespace, index))
}

// CR 117.4: a pass can resolve the displayed top. Bind it to that entry and
// the priority slot, which rotates on a new decision but not a preference write.
fn pass_choice_id(interaction: &InteractionId, state: &GameState) -> InteractionChoiceId {
    InteractionChoiceId(match state.stack.back() {
        Some(top) => format!("{}.pass.{}", interaction.0, top.id.0),
        None => format!("{}.pass", interaction.0),
    })
}

/// The viewer's legal priority pass, independent of the bounded choice list.
/// Called only for a viewer with a pass destination.
pub(super) fn pass_submission(
    state: &GameState,
    viewer: PlayerId,
) -> Option<InteractionSubmission> {
    let slot = state.active_interaction_slots.iter().find(|slot| {
        let owner = PlayerId(slot.semantic_owner);
        super::priority::pass_offered(state, owner)
            && interaction_submitter_for_owner(state, owner) == viewer
    })?;
    slot_for_submission(state, viewer, &slot.interaction_id).ok()?;
    Some(InteractionSubmission {
        interaction_id: slot.interaction_id.clone(),
        response: InteractionResponse::Choose {
            choice_id: pass_choice_id(&slot.interaction_id, state),
        },
    })
}

/// Dedicated opaque choice for the engine-authored Pass turn install. It is not
/// an index into the candidate list: the choice is the standing request itself.
fn pass_turn_choice_id(interaction: &InteractionId) -> InteractionChoiceId {
    InteractionChoiceId(format!("{}.pass_turn", interaction.0))
}

/// The viewer's engine-authored "Pass turn" install, if this prompt admits one.
///
/// The submission is bound to the exact semantic seat the `SetAutoPass` reducer
/// would store the request under (`engine::pass_turn_install_seat`), not to the
/// viewer's first authorized slot, so a controller of several seats targets the
/// same seat the reducer targets. It is published from unfiltered authority and
/// deliberately does not depend on the live priority-passing preference, the
/// manual pass destination, `pass_offered`, or pending-decision bindings: a
/// teammate who already passed has no manual pass left but may still arm this
/// request for its own seat, and an explicit `UnlessResponse` intent is
/// authoritative whatever mode its submitter stands on.
pub(super) fn pass_turn_submission(
    state: &GameState,
    viewer: PlayerId,
) -> Option<InteractionSubmission> {
    let owner = super::engine::pass_turn_install_seat(state, viewer)?;
    let slot = state.active_interaction_slots.iter().find(|slot| {
        slot.semantic_owner == owner.0 && interaction_submitter_for_owner(state, owner) == viewer
    })?;
    slot_for_submission(state, viewer, &slot.interaction_id).ok()?;
    Some(InteractionSubmission {
        interaction_id: slot.interaction_id.clone(),
        response: InteractionResponse::Choose {
            choice_id: pass_turn_choice_id(&slot.interaction_id),
        },
    })
}

fn exact_choice_id(
    interaction: &InteractionId,
    index: usize,
    action: &GameAction,
    state: &GameState,
) -> InteractionChoiceId {
    if matches!(action, GameAction::PassPriority) {
        pass_choice_id(interaction, state)
    } else {
        interaction_choice_id(interaction, 'c', index)
    }
}

/// Stable, opaque identity for an exact serialized action. The interaction
/// projection and per-object action payload both use this, so consumers never
/// need to correlate semantic rows by array position.
pub fn interaction_action_id(action: &GameAction) -> InteractionActionId {
    let encoded = serde_json::to_vec(action).expect("GameAction serialization must succeed");
    let digest = Sha256::digest(encoded);
    InteractionActionId(format!("a{:x}", digest))
}

/// A per-object legal action with an engine-authored identity that can be
/// joined to an [`InteractionPresentationSurface::Action`] without depending
/// on either transport's row ordering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectActionPayload {
    #[serde(flatten)]
    pub action: GameAction,
    pub interaction_action_id: InteractionActionId,
}

pub fn object_action_payloads(
    actions: &HashMap<ObjectId, Vec<GameAction>>,
) -> HashMap<ObjectId, Vec<ObjectActionPayload>> {
    actions
        .iter()
        .map(|(object_id, object_actions)| {
            (
                *object_id,
                object_actions
                    .iter()
                    .cloned()
                    .map(|action| ObjectActionPayload {
                        interaction_action_id: interaction_action_id(&action),
                        action,
                    })
                    .collect(),
            )
        })
        .collect()
}

fn zone_code(zone: Zone) -> InteractionZoneCode {
    match zone {
        Zone::Battlefield => InteractionZoneCode::Battlefield,
        Zone::Hand => InteractionZoneCode::Hand,
        Zone::Library => InteractionZoneCode::Library,
        Zone::Graveyard => InteractionZoneCode::Graveyard,
        Zone::Stack => InteractionZoneCode::Stack,
        Zone::Exile => InteractionZoneCode::Exile,
        Zone::Command => InteractionZoneCode::Command,
    }
}

#[derive(Debug, Clone, Copy)]
struct SurfaceRole {
    code: InteractionRoleCode,
    index: Option<u32>,
}

impl SurfaceRole {
    fn indexed(code: InteractionRoleCode, index: usize) -> Self {
        Self {
            code,
            index: Some(index.min(u32::MAX as usize) as u32),
        }
    }
}

impl From<InteractionRoleCode> for SurfaceRole {
    fn from(code: InteractionRoleCode) -> Self {
        Self { code, index: None }
    }
}

fn object_surface(
    state: &GameState,
    object_id: ObjectId,
    role: impl Into<SurfaceRole>,
) -> Option<InteractionPresentationSurface> {
    let object = state.objects.get(&object_id)?;
    let identity_visible = visibility::interaction_object_identity_is_visible(state, object_id);
    // CR 708.5 + CR 708.6: preserve the public battlefield reference so the
    // chooser can distinguish face-down permanents while their faces stay hidden.
    if !(identity_visible || (object.zone == Zone::Battlefield && object.face_down)) {
        return None;
    }
    let role = role.into();
    Some(InteractionPresentationSurface::Object {
        role: role.code,
        index: role.index,
        reference: object_id.0.to_string(),
        name: identity_visible.then(|| object.name.clone()),
        zone: Some(zone_code(object.zone)),
        controller: Some(object.controller.0),
        power: object.power(Reader::Outside),
        tapped: Some(object.tapped),
    })
}

fn push_object_surface(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    state: &GameState,
    object_id: ObjectId,
    role: impl Into<SurfaceRole>,
) {
    if let Some(surface) = object_surface(state, object_id, role) {
        surfaces.push(surface);
    }
}

fn push_player_surface(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    player: PlayerId,
    role: impl Into<SurfaceRole>,
) {
    let role = role.into();
    surfaces.push(InteractionPresentationSurface::Player {
        role: role.code,
        index: role.index,
        seat: player.0,
    });
}

fn push_value_surface(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    role: impl Into<SurfaceRole>,
    value: impl ToString,
) {
    let role = role.into();
    surfaces.push(InteractionPresentationSurface::Value {
        role: role.code,
        index: role.index,
        value: value.to_string(),
    });
}

fn mana_type_code(mana_type: ManaType) -> &'static str {
    match mana_type {
        ManaType::White => "W",
        ManaType::Blue => "U",
        ManaType::Black => "B",
        ManaType::Red => "R",
        ManaType::Green => "G",
        ManaType::Colorless => "C",
    }
}

fn mana_color_code(color: ManaColor) -> &'static str {
    match color {
        ManaColor::White => "white",
        ManaColor::Blue => "blue",
        ManaColor::Black => "black",
        ManaColor::Red => "red",
        ManaColor::Green => "green",
    }
}

fn mana_color_symbol(color: ManaColor) -> &'static str {
    match color {
        ManaColor::White => "W",
        ManaColor::Blue => "U",
        ManaColor::Black => "B",
        ManaColor::Red => "R",
        ManaColor::Green => "G",
    }
}

fn interaction_mana_comparator(comparator: Comparator) -> InteractionManaComparator {
    match comparator {
        Comparator::GT => InteractionManaComparator::GreaterThan,
        Comparator::LT => InteractionManaComparator::LessThan,
        Comparator::GE => InteractionManaComparator::AtLeast,
        Comparator::LE => InteractionManaComparator::AtMost,
        Comparator::EQ => InteractionManaComparator::Equal,
        Comparator::NE => InteractionManaComparator::NotEqual,
    }
}

fn interaction_mana_ability_activation_scope(
    scope: AbilityActivationScope,
) -> InteractionManaAbilityActivationScope {
    match scope {
        AbilityActivationScope::OfSpellType => InteractionManaAbilityActivationScope::OfSpellType,
        AbilityActivationScope::Any => InteractionManaAbilityActivationScope::Any,
        AbilityActivationScope::AnyNonSpellPayment => {
            InteractionManaAbilityActivationScope::AnyNonSpellPayment
        }
    }
}

fn interaction_mana_special_action(action: SpecialAction) -> InteractionManaSpecialAction {
    match action {
        SpecialAction::CompanionToHand => InteractionManaSpecialAction::CompanionToHand,
        SpecialAction::UnlockDoor => InteractionManaSpecialAction::UnlockDoor,
        SpecialAction::Plot => InteractionManaSpecialAction::Plot,
        SpecialAction::TurnFaceUp => InteractionManaSpecialAction::TurnFaceUp,
        SpecialAction::RollPlanarDie => InteractionManaSpecialAction::RollPlanarDie,
        SpecialAction::EndContinuousEffect => InteractionManaSpecialAction::EndContinuousEffect,
        SpecialAction::Foretell => InteractionManaSpecialAction::Foretell,
        SpecialAction::Suspend => InteractionManaSpecialAction::Suspend,
    }
}

fn interaction_mana_spell_cost_criterion(
    criterion: &SpellCostCriterion,
) -> InteractionManaSpellCostCriterion {
    match criterion {
        SpellCostCriterion::ManaValue { comparator, value } => {
            InteractionManaSpellCostCriterion::ManaValue {
                comparator: interaction_mana_comparator(*comparator),
                value: *value,
            }
        }
        SpellCostCriterion::HasXInCost => InteractionManaSpellCostCriterion::HasXInCost,
    }
}

/// Uses the enum's Serde representation, which is the protocol's canonical
/// keyword vocabulary, instead of its unstable debug representation.
fn interaction_keyword_kind_code(keyword: crate::types::keywords::KeywordKind) -> String {
    serde_json::to_value(keyword)
        .expect("fieldless keyword kinds serialize")
        .as_str()
        .expect("fieldless keyword kinds serialize as strings")
        .to_owned()
}

/// CR 106.6: Project the runtime spell-property leaf into the viewer DTO. One
/// arm per variant, no wildcard, so a new property must choose a wire spelling.
fn interaction_mana_spell_property(property: SpellProperty) -> InteractionManaSpellProperty {
    match property {
        SpellProperty::Commander => InteractionManaSpellProperty::Commander,
        SpellProperty::NotOwnedByCaster => InteractionManaSpellProperty::NotOwnedByCaster,
        SpellProperty::NoAbilities => InteractionManaSpellProperty::NoAbilities,
        SpellProperty::WithoutXInManaCost => InteractionManaSpellProperty::WithoutXInManaCost,
        SpellProperty::Noncreature => InteractionManaSpellProperty::Noncreature,
        SpellProperty::Kicked => InteractionManaSpellProperty::Kicked,
    }
}

fn interaction_mana_restriction(restriction: &ManaRestriction) -> InteractionManaRestriction {
    match restriction {
        ManaRestriction::OnlyForSpell => InteractionManaRestriction::OnlyForSpell,
        ManaRestriction::OnlyForSpellType(spell_type) => {
            InteractionManaRestriction::OnlyForSpellType {
                spell_type: spell_type.clone(),
            }
        }
        ManaRestriction::OnlyForCreatureType(creature_type) => {
            InteractionManaRestriction::OnlyForCreatureType {
                creature_type: creature_type.clone(),
            }
        }
        ManaRestriction::OnlyForTypeSpellsOrAbilities {
            spell_type,
            ability,
        } => InteractionManaRestriction::OnlyForTypeSpellsOrAbilities {
            spell_type: spell_type.clone(),
            ability: interaction_mana_ability_activation_scope(*ability),
        },
        ManaRestriction::OnlyForActivation => InteractionManaRestriction::OnlyForActivation,
        ManaRestriction::OnlyForTaggedActivation(tag) => {
            InteractionManaRestriction::OnlyForTaggedActivation {
                tag: tag.keyword_str().to_string(),
            }
        }
        ManaRestriction::OnlyForXCosts => InteractionManaRestriction::OnlyForXCosts,
        ManaRestriction::OnlyForSpellWithKeywordKind(keyword) => {
            InteractionManaRestriction::OnlyForSpellWithKeywordKind {
                keyword: interaction_keyword_kind_code(*keyword),
            }
        }
        ManaRestriction::OnlyForSpellWithKeywordKindFromZone(keyword, zone) => {
            InteractionManaRestriction::OnlyForSpellWithKeywordKindFromZone {
                keyword: interaction_keyword_kind_code(*keyword),
                zone: zone_code(*zone),
            }
        }
        ManaRestriction::OnlyForSpellWithManaValue { comparator, value } => {
            InteractionManaRestriction::OnlyForSpellWithManaValue {
                comparator: interaction_mana_comparator(*comparator),
                value: *value,
            }
        }
        ManaRestriction::OnlyForSpellMatchingCostCriteria {
            spell_type,
            criteria,
        } => InteractionManaRestriction::OnlyForSpellMatchingCostCriteria {
            spell_type: spell_type.clone(),
            criteria: criteria
                .iter()
                .map(interaction_mana_spell_cost_criterion)
                .collect(),
        },
        ManaRestriction::OnlyForSpellWithColorCount { comparator, count } => {
            InteractionManaRestriction::OnlyForSpellWithColorCount {
                comparator: interaction_mana_comparator(*comparator),
                count: *count,
            }
        }
        ManaRestriction::OnlyForSpellColor(color) => {
            InteractionManaRestriction::OnlyForSpellColor {
                color: mana_color_dto(*color),
            }
        }
        ManaRestriction::OnlyForSpellFromZone(zone_spend) => {
            InteractionManaRestriction::OnlyForSpellFromZone {
                zone: zone_code(zone_spend.zone),
                polarity: match zone_spend.polarity {
                    ZoneSpendPolarity::From => InteractionManaZoneSpendPolarity::From,
                    ZoneSpendPolarity::NotFrom => InteractionManaZoneSpendPolarity::NotFrom,
                },
            }
        }
        ManaRestriction::CannotCastSpellFromZone(zone) => {
            InteractionManaRestriction::CannotCastSpellFromZone {
                zone: zone_code(*zone),
            }
        }
        ManaRestriction::OnlyForFaceDownSpell => InteractionManaRestriction::OnlyForFaceDownSpell,
        ManaRestriction::OnlyForSpellProperty(property) => {
            InteractionManaRestriction::OnlyForSpellProperty {
                property: interaction_mana_spell_property(*property),
            }
        }
        ManaRestriction::OnlyForAny(restrictions) => InteractionManaRestriction::OnlyForAny {
            restrictions: restrictions
                .iter()
                .map(interaction_mana_restriction)
                .collect(),
        },
        ManaRestriction::OnlyForSpecialAction(action) => {
            InteractionManaRestriction::OnlyForSpecialAction {
                action: interaction_mana_special_action(*action),
            }
        }
        ManaRestriction::Impossible => InteractionManaRestriction::Impossible,
        ManaRestriction::ConvokePayment => InteractionManaRestriction::ConvokePayment,
    }
}

fn aggregate_function_code(function: AggregateFunction) -> InteractionAggregateFunction {
    match function {
        AggregateFunction::Max => InteractionAggregateFunction::Max,
        AggregateFunction::Min => InteractionAggregateFunction::Min,
        AggregateFunction::Sum => InteractionAggregateFunction::Sum,
    }
}

fn mana_color_dto(color: ManaColor) -> InteractionManaColor {
    match color {
        ManaColor::White => InteractionManaColor::White,
        ManaColor::Blue => InteractionManaColor::Blue,
        ManaColor::Black => InteractionManaColor::Black,
        ManaColor::Red => InteractionManaColor::Red,
        ManaColor::Green => InteractionManaColor::Green,
    }
}

fn object_property_code(property: ObjectProperty) -> InteractionObjectProperty {
    match property {
        ObjectProperty::Power => InteractionObjectProperty::Power,
        ObjectProperty::Toughness => InteractionObjectProperty::Toughness,
        ObjectProperty::ManaValue => InteractionObjectProperty::ManaValue,
        ObjectProperty::ManaSymbolCount(color) => InteractionObjectProperty::ManaSymbolCount {
            color: mana_color_dto(color),
        },
    }
}

fn cast_payment_mode_code(mode: CastPaymentMode) -> &'static str {
    match mode {
        CastPaymentMode::Auto => "auto",
        CastPaymentMode::AutoExceptSacrificialMana => "autoExceptSacrificialMana",
        CastPaymentMode::Manual => "manual",
    }
}

fn pile_side_code(side: PileSide) -> &'static str {
    match side {
        PileSide::A => "a",
        PileSide::B => "b",
    }
}

fn alternative_cast_code(choice: AlternativeCastDecision) -> &'static str {
    match choice {
        AlternativeCastDecision::Normal => "normal",
        AlternativeCastDecision::Alternative => "alternative",
    }
}

fn core_type_code(core_type: CoreType) -> &'static str {
    match core_type {
        CoreType::Artifact => "artifact",
        CoreType::Creature => "creature",
        CoreType::Enchantment => "enchantment",
        CoreType::Instant => "instant",
        CoreType::Land => "land",
        CoreType::Planeswalker => "planeswalker",
        CoreType::Sorcery => "sorcery",
        CoreType::Tribal => "tribal",
        CoreType::Battle => "battle",
        CoreType::Kindred => "kindred",
        CoreType::Dungeon => "dungeon",
        CoreType::Plane => "plane",
        CoreType::Phenomenon => "phenomenon",
        CoreType::Scheme => "scheme",
        CoreType::Conspiracy => "conspiracy",
        CoreType::Boss => "boss",
        CoreType::Event => "event",
        CoreType::Vanguard => "vanguard",
    }
}

fn auto_may_choice_code(choice: AutoMayChoice) -> &'static str {
    match choice {
        AutoMayChoice::Accept => "accept",
        AutoMayChoice::Decline => "decline",
    }
}

fn auto_may_scope_code(scope: MayTriggerAutoChoiceScope) -> &'static str {
    match scope {
        MayTriggerAutoChoiceScope::ExactInstance => "exactInstance",
        MayTriggerAutoChoiceScope::SameCard => "sameCard",
    }
}

fn dungeon_code(dungeon: DungeonId) -> &'static str {
    match dungeon {
        DungeonId::LostMineOfPhandelver => "lostMineOfPhandelver",
        DungeonId::DungeonOfTheMadMage => "dungeonOfTheMadMage",
        DungeonId::TombOfAnnihilation => "tombOfAnnihilation",
        DungeonId::Undercity => "undercity",
        DungeonId::BaldursGateWilderness => "baldursGateWilderness",
    }
}

fn room_door_code(door: RoomDoor) -> &'static str {
    match door {
        RoomDoor::Left => "left",
        RoomDoor::Right => "right",
    }
}

fn door_lock_op_code(op: DoorLockOp) -> &'static str {
    match op {
        DoorLockOp::Unlock => "unlock",
        DoorLockOp::Lock => "lock",
        DoorLockOp::LockOrUnlock => "lockOrUnlock",
    }
}

fn cast_choice_code(choice: CastChoice) -> &'static str {
    match choice {
        CastChoice::Cast => "cast",
        CastChoice::Decline => "decline",
    }
}

fn merge_side_code(side: MergeSide) -> &'static str {
    match side {
        MergeSide::Top => "top",
        MergeSide::Bottom => "bottom",
    }
}

fn combat_damage_assignment_mode_code(mode: CombatDamageAssignmentMode) -> &'static str {
    match mode {
        CombatDamageAssignmentMode::Normal => "normal",
        CombatDamageAssignmentMode::AsThoughUnblocked => "asThoughUnblocked",
    }
}

fn shard_choice_code(choice: ShardChoice) -> &'static str {
    match choice {
        ShardChoice::PayMana => "mana",
        ShardChoice::PayLife => "life",
    }
}

fn mana_cost_symbols(cost: &ManaCost) -> Vec<String> {
    match cost {
        ManaCost::NoCost => vec!["NoCost".to_string()],
        ManaCost::Cost { shards, generic } => {
            let mut symbols = Vec::with_capacity(shards.len() + usize::from(*generic > 0));
            if *generic > 0 {
                symbols.push(generic.to_string());
            }
            symbols.extend(shards.iter().map(|shard| shard.symbol().to_string()));
            symbols
        }
        ManaCost::SelfManaCost => vec!["SelfManaCost".to_string()],
        ManaCost::SelfManaValue => vec!["SelfManaValue".to_string()],
        ManaCost::SelfManaCostReduced { reduction } => {
            vec![format!("SelfManaCostReduced:{reduction}")]
        }
    }
}

fn project_casting_variant(
    variant: CastingVariant,
    state: &GameState,
    surfaces: &mut Vec<InteractionPresentationSurface>,
) {
    let variant_code = match variant {
        CastingVariant::Normal => "Normal",
        CastingVariant::Adventure => "Adventure",
        CastingVariant::Omen => "Omen",
        CastingVariant::Warp => "Warp",
        CastingVariant::Escape => "Escape",
        CastingVariant::Retrace => "Retrace",
        CastingVariant::Harmonize => "Harmonize",
        CastingVariant::Mayhem => "Mayhem",
        CastingVariant::Flashback => "Flashback",
        CastingVariant::Aftermath => "Aftermath",
        CastingVariant::Disturb => "Disturb",
        CastingVariant::GraveyardPermission { source, .. } => {
            push_object_surface(
                surfaces,
                state,
                source,
                InteractionRoleCode::PermissionSource,
            );
            "GraveyardPermission"
        }
        CastingVariant::HandPermission { source, .. } => {
            push_object_surface(
                surfaces,
                state,
                source,
                InteractionRoleCode::PermissionSource,
            );
            "HandPermission"
        }
        CastingVariant::ExilePermission { source, .. } => {
            push_object_surface(
                surfaces,
                state,
                source,
                InteractionRoleCode::PermissionSource,
            );
            "ExilePermission"
        }
        CastingVariant::Sneak {
            returned_creature,
            placement,
        } => {
            push_object_surface(
                surfaces,
                state,
                returned_creature,
                InteractionRoleCode::ReturnCreature,
            );
            if let Some(placement) = placement {
                push_player_surface(surfaces, placement.defender, InteractionRoleCode::Defender);
                push_attack_target_surface(
                    surfaces,
                    state,
                    &placement.attack_target,
                    InteractionRoleCode::AttackTarget,
                );
            }
            "Sneak"
        }
        CastingVariant::WebSlinging { returned_creature } => {
            push_object_surface(
                surfaces,
                state,
                returned_creature,
                InteractionRoleCode::ReturnCreature,
            );
            "WebSlinging"
        }
        CastingVariant::Miracle => "Miracle",
        CastingVariant::Madness => "Madness",
        CastingVariant::Evoke => "Evoke",
        CastingVariant::Emerge => "Emerge",
        CastingVariant::Dash => "Dash",
        CastingVariant::Blitz => "Blitz",
        CastingVariant::Spectacle => "Spectacle",
        CastingVariant::Suspend => "Suspend",
        CastingVariant::Plot => "Plot",
        CastingVariant::Foretell => "Foretell",
        CastingVariant::Overload => "Overload",
        CastingVariant::Bestow => "Bestow",
        CastingVariant::Awaken => "Awaken",
        CastingVariant::Cleave => "Cleave",
        CastingVariant::MoreThanMeetsTheEye => "MoreThanMeetsTheEye",
        CastingVariant::Impending => "Impending",
        CastingVariant::Prototype => "Prototype",
        CastingVariant::Mutate => "Mutate",
        CastingVariant::Freerunning => "Freerunning",
        CastingVariant::Prowl => "Prowl",
        CastingVariant::JumpStart => "JumpStart",
        CastingVariant::Fuse => "Fuse",
        CastingVariant::Surge => "Surge",
        CastingVariant::FaceDown => "FaceDown",
    };
    push_value_surface(surfaces, InteractionRoleCode::CastingVariant, variant_code);
}

fn push_target_surface(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    state: &GameState,
    target: &TargetRef,
    role: SurfaceRole,
) {
    match target {
        TargetRef::Object(object_id) => push_object_surface(surfaces, state, *object_id, role),
        TargetRef::Player(player) => push_player_surface(surfaces, *player, role),
    }
}

fn push_attack_target_surface(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    state: &GameState,
    target: &AttackTarget,
    role: impl Into<SurfaceRole>,
) {
    let role = role.into();
    match target {
        AttackTarget::Player(player) => push_player_surface(surfaces, *player, role),
        AttackTarget::Planeswalker(object_id) | AttackTarget::Battle(object_id) => {
            push_object_surface(surfaces, state, *object_id, role)
        }
    }
}

fn push_object_list(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    state: &GameState,
    object_ids: &[ObjectId],
    role: InteractionRoleCode,
) {
    for (index, object_id) in object_ids.iter().enumerate() {
        push_object_surface(
            surfaces,
            state,
            *object_id,
            SurfaceRole::indexed(role, index),
        );
    }
}

/// Label one mana action with the mana its own reducer would actually produce,
/// as `mana_sources::produced_mana_for_action` resolves it through that
/// reducer's own authority. A stale or no-longer-legal selection, and a
/// deferred color choice, have no produced-mana surface.
fn push_produced_mana_surfaces(
    surfaces: &mut Vec<InteractionPresentationSurface>,
    state: &GameState,
    action: &GameAction,
) {
    let Some(produced) = mana_sources::produced_mana_for_action(state, action) else {
        return;
    };
    for (index, unit) in produced.into_iter().enumerate() {
        surfaces.push(InteractionPresentationSurface::Mana {
            role: InteractionRoleCode::ProducedMana,
            index: Some(index as u32),
            symbols: vec![mana_type_code(unit.mana_type).to_string()],
            restrictions: unit
                .restrictions
                .iter()
                .map(interaction_mana_restriction)
                .collect(),
        });
    }
}

/// Exhaustive, viewer-filtered projection of the fields that distinguish one
/// exact action candidate from its siblings. This is intentionally action
/// aware: adding a `GameAction` variant is a compile-time obligation here.
fn project_action_payload(
    action: &GameAction,
    state: &GameState,
    surfaces: &mut Vec<InteractionPresentationSurface>,
) {
    match action {
        GameAction::PassPriority
        | GameAction::CancelCast
        | GameAction::BackToManaPayment
        | GameAction::KeepAllCopyTargets
        | GameAction::RollPlanarDie
        | GameAction::CompanionToHand
        | GameAction::CancelAutoPass
        | GameAction::PassParadigmOffer
        // The saying's payment identity and host stamps distinguish one
        // observation from another, but carry no game object surface.
        | GameAction::SayPhrase { .. } => {}
        GameAction::ChooseMeldPair { partner_id, .. } => {
            push_object_surface(surfaces, state, *partner_id, InteractionRoleCode::Partner)
        }
        GameAction::ChooseEntryAttackTarget { target } => {
            push_attack_target_surface(surfaces, state, target, InteractionRoleCode::AttackTarget)
        }
        // Each mana action is labelled through the same authority that will
        // execute it: `mana_sources::produced_mana_for_action` pairs each with
        // its own reducer's resolver (issue #6944, City of Brass).
        GameAction::TapLandForMana { payment_mode, .. } => {
            push_produced_mana_surfaces(surfaces, state, action);
            // The mode surface exists only to tell a costed land's Auto and
            // Manual siblings apart. A land tap with no mana in its cost, or one
            // paid automatically because its cost is not generic only (a filter
            // land, Arena of Glory), gets no Manual sibling, so its lone choice
            // carries no mode — the same predicate that withholds that sibling.
            if !super::casting::rules_out_manual_mana_payment(state, action) {
                push_value_surface(
                    surfaces,
                    InteractionRoleCode::PaymentMode,
                    cast_payment_mode_code(*payment_mode),
                );
            }
        }
        GameAction::ActivateManaSource { .. } => {
            push_produced_mana_surfaces(surfaces, state, action)
        }
        GameAction::PlayLand { .. }
        | GameAction::Foretell { .. }
        | GameAction::UntapLandForMana { .. }
        | GameAction::Transform { .. }
        | GameAction::PlayFaceDown { .. }
        | GameAction::CastPreparedCopy { .. }
        | GameAction::CastParadigmCopy { .. } => {}
        GameAction::CastSpell {
            targets,
            payment_mode,
            ..
        } => {
            push_object_list(surfaces, state, targets, InteractionRoleCode::Target);
            push_value_surface(
                surfaces,
                InteractionRoleCode::PaymentMode,
                cast_payment_mode_code(*payment_mode),
            );
        }
        GameAction::ActivateAbility {
            ability_index,
            payment_mode,
            ..
        } => {
            push_value_surface(surfaces, InteractionRoleCode::AbilityIndex, ability_index);
            push_value_surface(
                surfaces,
                InteractionRoleCode::PaymentMode,
                cast_payment_mode_code(*payment_mode),
            );
        }
        GameAction::DeclareAttackers { attacks, bands } => {
            for (index, (attacker, target)) in attacks.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    *attacker,
                    SurfaceRole::indexed(InteractionRoleCode::Attacker, index),
                );
                push_attack_target_surface(
                    surfaces,
                    state,
                    target,
                    SurfaceRole::indexed(InteractionRoleCode::AttackTarget, index),
                );
            }
            push_value_surface(surfaces, InteractionRoleCode::BandCount, bands.len());
        }
        GameAction::DeclareBlockers { assignments } => {
            for (index, (blocker, attacker)) in assignments.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    *blocker,
                    SurfaceRole::indexed(InteractionRoleCode::Blocker, index),
                );
                push_object_surface(
                    surfaces,
                    state,
                    *attacker,
                    SurfaceRole::indexed(InteractionRoleCode::Blocked, index),
                );
            }
        }
        GameAction::ChooseUntap { untap, .. } => {
            push_value_surface(surfaces, InteractionRoleCode::Untap, untap)
        }
        GameAction::ChooseExert { exert } => {
            push_value_surface(surfaces, InteractionRoleCode::Exert, exert)
        }
        GameAction::ChooseEnlist { target } => {
            if let Some(target) = target {
                push_object_surface(surfaces, state, *target, InteractionRoleCode::EnlistTarget);
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Enlist, "decline");
            }
        }
        GameAction::ChooseClashOpponent { opponent }
        | GameAction::ChooseZoneOpponentChooser { opponent }
        | GameAction::ChoosePileOpponent { opponent }
        | GameAction::ChooseAnnouncingOpponent { opponent }
        | GameAction::ChooseGiftRecipient { opponent }
        | GameAction::ChooseEntryController { opponent } => {
            push_player_surface(surfaces, *opponent, InteractionRoleCode::Opponent)
        }
        GameAction::ChooseAssistPlayer { player } => {
            if let Some(player) = player {
                push_player_surface(surfaces, *player, InteractionRoleCode::AssistPlayer);
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Assist, "decline");
            }
        }
        GameAction::CommitAssistPayment { generic } => {
            push_value_surface(surfaces, InteractionRoleCode::GenericMana, generic)
        }
        GameAction::MulliganDecision { choice } => match choice {
            MulliganChoice::Keep => {
                push_value_surface(surfaces, InteractionRoleCode::Mulligan, "keep")
            }
            MulliganChoice::Mulligan => {
                push_value_surface(surfaces, InteractionRoleCode::Mulligan, "mulligan")
            }
            MulliganChoice::FreeReveal => {
                push_value_surface(surfaces, InteractionRoleCode::Mulligan, "freeReveal")
            }
            MulliganChoice::UseSerumPowder { object_id } => {
                push_value_surface(surfaces, InteractionRoleCode::Mulligan, "serumPowder");
                push_object_surface(
                    surfaces,
                    state,
                    *object_id,
                    InteractionRoleCode::SerumPowder,
                );
            }
        },
        GameAction::ReorderHand { order } => {
            push_object_list(surfaces, state, order, InteractionRoleCode::HandCard)
        }
        GameAction::SpendPoolMana { .. } | GameAction::UnspendPoolMana { .. } => {}
        GameAction::ArrangeLibraryTop { arrangements } => {
            for arrangement in arrangements {
                push_object_list(
                    surfaces,
                    state,
                    &arrangement.top,
                    InteractionRoleCode::Selected,
                );
                push_object_list(
                    surfaces,
                    state,
                    &arrangement.bottom,
                    InteractionRoleCode::Selected,
                );
            }
        }
        GameAction::SelectCards { cards } => {
            push_object_list(surfaces, state, cards, InteractionRoleCode::Selected)
        }
        GameAction::ChooseRemoveCounterCostDistribution { distribution } => {
            for (index, choice) in distribution.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    choice.object_id,
                    SurfaceRole::indexed(InteractionRoleCode::CounterSource, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::CounterType, index),
                    choice.counter_type.as_str(),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::Amount, index),
                    choice.count,
                );
            }
        }
        GameAction::SelectCoinFlips { keep_indices } => {
            for (set, index) in keep_indices.iter().enumerate() {
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::CoinFlipIndex, set),
                    index,
                );
            }
        }
        // CR 706.6: the ignored roll indices. Reuses the flip-index role — the
        // surface is a bare ordinal position in the presented list, and the
        // prompt's own summary carries which rule is being answered.
        GameAction::SelectDieRolls { ignore_indices } => {
            for index in ignore_indices {
                push_value_surface(surfaces, InteractionRoleCode::CoinFlipIndex, index);
            }
        }
        GameAction::ChooseOutsideGameCards { selections } => {
            for selection in selections {
                match selection {
                    OutsideGameSelection::Sideboard { sideboard_index } => push_value_surface(
                        surfaces,
                        InteractionRoleCode::SideboardIndex,
                        sideboard_index,
                    ),
                    OutsideGameSelection::FaceUpExile { object_id } => push_object_surface(
                        surfaces,
                        state,
                        *object_id,
                        InteractionRoleCode::FaceUpExile,
                    ),
                    // CR 400.11b: the pack's card is not an in-game object, so
                    // its slot in the opened pack is the surfaced identity.
                    OutsideGameSelection::BoosterPack { pack_slot } => {
                        push_value_surface(surfaces, InteractionRoleCode::CandidateIndex, pack_slot)
                    }
                    // CR 702.139a: the revealed companion is not an in-game
                    // object and there is at most one, so it surfaces as its
                    // own role.
                    OutsideGameSelection::Companion => {
                        push_value_surface(surfaces, InteractionRoleCode::Companion, "companion")
                    }
                    OutsideGameSelection::LimitedBasicLand { land_type } => push_value_surface(
                        surfaces,
                        InteractionRoleCode::CardName,
                        land_type.as_subtype_str(),
                    ),
                }
            }
        }
        GameAction::SelectTargets { targets } => {
            for (index, target) in targets.iter().enumerate() {
                push_target_surface(
                    surfaces,
                    state,
                    target,
                    SurfaceRole::indexed(InteractionRoleCode::Target, index),
                );
            }
        }
        GameAction::ChooseTarget { target } => {
            if let Some(target) = target {
                push_target_surface(surfaces, state, target, InteractionRoleCode::Target.into());
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Target, "none");
            }
        }
        GameAction::ChooseReplacementAndRemember { choice } => match choice {
            crate::types::actions::ReplacementAutoChoice::Order { order } => {
                for index in order {
                    push_value_surface(surfaces, InteractionRoleCode::OptionIndex, index);
                }
            }
            crate::types::actions::ReplacementAutoChoice::Optional { index } => {
                push_value_surface(surfaces, InteractionRoleCode::OptionIndex, index)
            }
        },
        GameAction::ChooseReplacement { index }
        | GameAction::ChooseBranch { index }
        | GameAction::ChooseCastingVariant { index }
        | GameAction::ChooseActivationCostBranch { index } => {
            push_value_surface(surfaces, InteractionRoleCode::OptionIndex, index)
        }
        GameAction::OrderTriggers { order } => {
            for index in order {
                push_value_surface(surfaces, InteractionRoleCode::TriggerIndex, index);
            }
        }
        // CR 601.2f: indices into the prompt's snapshotted reduction list.
        // CR 601.2b: the announced nonhybrid equivalents ride the same action.
        GameAction::OrderCostReductions {
            order,
            hybrid_announcement,
        } => {
            for index in order {
                push_value_surface(surfaces, InteractionRoleCode::OptionIndex, index);
            }
            for shard in hybrid_announcement {
                push_value_surface(surfaces, InteractionRoleCode::Option, shard.symbol());
            }
        }
        GameAction::Equip { target_id, .. } => {
            push_object_surface(surfaces, state, *target_id, InteractionRoleCode::Target)
        }
        GameAction::CrewVehicle { creature_ids, .. }
        | GameAction::SaddleMount { creature_ids, .. } => push_object_list(
            surfaces,
            state,
            creature_ids,
            InteractionRoleCode::CrewMember,
        ),
        GameAction::ActivateStation { creature_id, .. } => {
            if let Some(creature_id) = creature_id {
                push_object_surface(
                    surfaces,
                    state,
                    *creature_id,
                    InteractionRoleCode::StationCrew,
                )
            }
        }
        GameAction::TurnFaceUp { x, .. } => {
            if let Some(x) = x {
                push_value_surface(surfaces, InteractionRoleCode::X, x);
            }
        }
        GameAction::SubmitSideboard { main, sideboard } => {
            for card in main {
                push_value_surface(
                    surfaces,
                    InteractionRoleCode::MainCard,
                    format!("{}:{}", card.name, card.count),
                );
            }
            for card in sideboard {
                push_value_surface(
                    surfaces,
                    InteractionRoleCode::SideboardCard,
                    format!("{}:{}", card.name, card.count),
                );
            }
        }
        GameAction::ChoosePlayDraw { play_first } => {
            push_value_surface(surfaces, InteractionRoleCode::PlayFirst, play_first)
        }
        GameAction::ChooseStartingPlayer { player } => {
            push_player_surface(surfaces, *player, InteractionRoleCode::Player)
        }
        GameAction::ChooseDrawStepPlayer { player } => {
            push_player_surface(surfaces, *player, InteractionRoleCode::Player)
        }
        GameAction::SubmitBid { amount } => match amount {
            Some(n) => push_value_surface(surfaces, InteractionRoleCode::Amount, n),
            None => push_value_surface(surfaces, InteractionRoleCode::Option, "Decline"),
        },
        GameAction::ChooseOption { choice } => {
            push_value_surface(surfaces, InteractionRoleCode::Option, choice)
        }
        GameAction::SubmitVoteCandidate { candidate_index } => push_value_surface(
            surfaces,
            InteractionRoleCode::CandidateIndex,
            candidate_index,
        ),
        GameAction::SubmitSpellbookDraft { card } => {
            push_value_surface(surfaces, InteractionRoleCode::CardName, card)
        }
        GameAction::SubmitPilePartition { pile_a } => {
            push_object_list(surfaces, state, pile_a, InteractionRoleCode::PileA)
        }
        GameAction::ChoosePile { pile } => {
            push_value_surface(surfaces, InteractionRoleCode::Pile, pile_side_code(*pile))
        }
        GameAction::SubmitLifeRedistribution { option_index } => {
            push_value_surface(surfaces, InteractionRoleCode::OptionIndex, option_index)
        }
        GameAction::ChooseDamageSource { .. } => {}
        GameAction::SelectModes { indices } => {
            for index in indices {
                push_value_surface(surfaces, InteractionRoleCode::ModeIndex, index);
            }
        }
        GameAction::DecideOptionalCost { index } => {
            push_value_surface(surfaces, InteractionRoleCode::Pay, *index)
        }
        GameAction::PayUnlessCost { pay } => {
            push_value_surface(surfaces, InteractionRoleCode::Pay, *pay)
        }
        GameAction::ChooseAdventureFace { creature } => push_value_surface(
            surfaces,
            InteractionRoleCode::Face,
            if *creature { "creature" } else { "adventure" },
        ),
        GameAction::ChooseModalFace { back_face } => push_value_surface(
            surfaces,
            InteractionRoleCode::Face,
            if *back_face { "back" } else { "front" },
        ),
        GameAction::ChooseAlternativeCast { choice } => push_value_surface(
            surfaces,
            InteractionRoleCode::CastCost,
            alternative_cast_code(*choice),
        ),
        GameAction::ChoosePermanentTypeSlot { slot } => push_value_surface(
            surfaces,
            InteractionRoleCode::PermanentType,
            core_type_code(*slot),
        ),
        GameAction::ActivateNinjutsu {
            creature_to_return, ..
        } => push_object_surface(
            surfaces,
            state,
            *creature_to_return,
            InteractionRoleCode::ReturnCreature,
        ),
        GameAction::CastSpellAsSneak {
            creature_to_return,
            payment_mode,
            ..
        }
        | GameAction::CastSpellAsWebSlinging {
            creature_to_return,
            payment_mode,
            ..
        } => {
            push_object_surface(
                surfaces,
                state,
                *creature_to_return,
                InteractionRoleCode::ReturnCreature,
            );
            push_value_surface(
                surfaces,
                InteractionRoleCode::PaymentMode,
                cast_payment_mode_code(*payment_mode),
            );
        }
        GameAction::CastSpellForFree {
            source_id,
            payment_mode,
            ..
        } => {
            push_object_surface(
                surfaces,
                state,
                *source_id,
                InteractionRoleCode::PermissionSource,
            );
            push_value_surface(
                surfaces,
                InteractionRoleCode::PaymentMode,
                cast_payment_mode_code(*payment_mode),
            );
        }
        GameAction::CastSpellAsMiracle { payment_mode, .. }
        | GameAction::CastSpellAsMadness { payment_mode, .. } => push_value_surface(
            surfaces,
            InteractionRoleCode::PaymentMode,
            cast_payment_mode_code(*payment_mode),
        ),
        GameAction::DecideOptionalEffect { accept } => {
            push_value_surface(surfaces, InteractionRoleCode::Accept, accept)
        }
        GameAction::ChooseResolutionOptionalPaymentBranch { choice } => match choice {
            ResolutionOptionalPaymentChoice::Decline => {
                push_value_surface(surfaces, InteractionRoleCode::CostBranch, "decline")
            }
            ResolutionOptionalPaymentChoice::Pay { index } => {
                push_value_surface(surfaces, InteractionRoleCode::CostBranchIndex, index)
            }
        },
        GameAction::RespondToSpliceOffer { card } => {
            if let Some(card) = card {
                push_object_surface(surfaces, state, *card, InteractionRoleCode::SpliceCard);
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Splice, "decline");
            }
        }
        GameAction::DecideOptionalEffectAndRemember { choice, scope } => push_value_surface(
            surfaces,
            InteractionRoleCode::Choice,
            format!(
                "{}:{}",
                auto_may_choice_code(*choice),
                auto_may_scope_code(*scope)
            ),
        ),
        GameAction::ChooseUnlessCostBranch { choice } => match choice {
            UnlessCostBranch::Decline => {
                push_value_surface(surfaces, InteractionRoleCode::CostBranch, "decline")
            }
            UnlessCostBranch::Pay { index } => {
                push_value_surface(surfaces, InteractionRoleCode::CostBranchIndex, index)
            }
        },
        GameAction::PayCombatTax { accept } => {
            push_value_surface(surfaces, InteractionRoleCode::Accept, accept)
        }
        GameAction::ChooseRingBearer { .. } => {}
        GameAction::ChoosePair { partner } => {
            if let Some(partner) = partner {
                push_object_surface(surfaces, state, *partner, InteractionRoleCode::Partner)
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Pair, "decline");
            }
        }
        GameAction::ChooseDungeon { dungeon } => push_value_surface(
            surfaces,
            InteractionRoleCode::Dungeon,
            dungeon_code(*dungeon),
        ),
        GameAction::ChooseDungeonRoom { room_index } => {
            push_value_surface(surfaces, InteractionRoleCode::RoomIndex, room_index)
        }
        GameAction::UnlockRoomDoor { door, .. } => {
            push_value_surface(surfaces, InteractionRoleCode::Door, room_door_code(*door))
        }
        GameAction::ChooseRoomDoor { op, door, .. } => {
            push_value_surface(
                surfaces,
                InteractionRoleCode::Operation,
                door_lock_op_code(*op),
            );
            push_value_surface(surfaces, InteractionRoleCode::Door, room_door_code(*door));
        }
        GameAction::TapForConvoke { mana_type, .. } => {
            surfaces.push(InteractionPresentationSurface::Mana {
                role: InteractionRoleCode::ConvokeMana,
                index: None,
                symbols: vec![mana_type_code(*mana_type).to_string()],
                restrictions: Vec::new(),
            });
        }
        GameAction::HarmonizeTap { creature_id } => {
            if let Some(creature_id) = creature_id {
                push_object_surface(
                    surfaces,
                    state,
                    *creature_id,
                    InteractionRoleCode::HarmonizeCreature,
                )
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Harmonize, "decline");
            }
        }
        // CR 702.106a: the names are secret, so they publish no surface.
        GameAction::ChooseSecretAgendaNames { .. } => {}
        GameAction::DeclareCompanion { choice } => match choice {
            crate::types::game_state::CompanionDeclaration::Reveal(reveal) => {
                push_value_surface(surfaces, InteractionRoleCode::Companion, &reveal.name)
            }
            crate::types::game_state::CompanionDeclaration::Decline => {
                push_value_surface(surfaces, InteractionRoleCode::Companion, "decline")
            }
        },
        GameAction::DiscoverChoice { choice }
        | GameAction::GraveyardPaidCastChoice { choice }
        | GameAction::CascadeChoice { choice }
        | GameAction::RippleChoice { choice } => push_value_surface(
            surfaces,
            InteractionRoleCode::CastChoice,
            cast_choice_code(*choice),
        ),
        GameAction::FreeCastWindowChoice { selection } => {
            if let Some(selection) = selection {
                push_object_surface(surfaces, state, *selection, InteractionRoleCode::CastCard)
            } else {
                push_value_surface(surfaces, InteractionRoleCode::CastChoice, "decline");
            }
        }
        GameAction::ChooseTopOrBottom { top } => {
            // CR 401.7: the "top" branch of "second from the top or on the
            // bottom" is an Nth-from-the-top slot; the label must say so.
            let top_label = match &state.waiting_for {
                WaitingFor::TopOrBottomChoice {
                    top_position: LibraryPosition::NthFromTop { n },
                    ..
                } => format!("position {n} from the top"),
                _ => "top".to_string(),
            };
            push_value_surface(
                surfaces,
                InteractionRoleCode::Placement,
                if *top { top_label.as_str() } else { "bottom" },
            )
        }
        GameAction::ChooseMutateMergeSide { side } => push_value_surface(
            surfaces,
            InteractionRoleCode::MergeSide,
            merge_side_code(*side),
        ),
        GameAction::CipherEncode { creature } => {
            if let Some(creature) = creature {
                push_object_surface(
                    surfaces,
                    state,
                    *creature,
                    InteractionRoleCode::EncodeCreature,
                )
            } else {
                push_value_surface(surfaces, InteractionRoleCode::Encode, "decline");
            }
        }
        GameAction::ChooseLegend { .. } => {}
        GameAction::ChooseBattleProtector { protector } => {
            push_player_surface(surfaces, *protector, InteractionRoleCode::Protector)
        }
        GameAction::SetAutoPass { .. }
        | GameAction::SetPhaseStops { .. }
        | GameAction::SetPriorityPassingMode { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::SetReplacementAutoChoice { .. }
        | GameAction::UnAction { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::SetLoopRecordingKey { .. } => {}
        GameAction::AssignCombatDamage {
            assignments,
            trample_damage,
            controller_damage,
            mode,
        } => {
            for (index, (target, amount)) in assignments.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    *target,
                    SurfaceRole::indexed(InteractionRoleCode::DamageTarget, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::DamageAmount, index),
                    amount,
                );
            }
            push_value_surface(
                surfaces,
                InteractionRoleCode::AssignmentMode,
                combat_damage_assignment_mode_code(*mode),
            );
            push_value_surface(surfaces, InteractionRoleCode::TrampleDamage, trample_damage);
            push_value_surface(
                surfaces,
                InteractionRoleCode::ControllerDamage,
                controller_damage,
            );
        }
        GameAction::AssignBlockerDamage { assignments } => {
            for (index, (target, amount)) in assignments.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    *target,
                    SurfaceRole::indexed(InteractionRoleCode::DamageTarget, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::DamageAmount, index),
                    amount,
                );
            }
        }
        GameAction::DistributeAmong { distribution } => {
            for (index, (target, amount)) in distribution.iter().enumerate() {
                push_target_surface(
                    surfaces,
                    state,
                    target,
                    SurfaceRole::indexed(InteractionRoleCode::Target, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::Amount, index),
                    amount,
                );
            }
        }
        GameAction::ChooseCounterMoveDistribution { selections } => {
            for (index, selection) in selections.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    selection.destination_id,
                    SurfaceRole::indexed(InteractionRoleCode::Destination, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::CounterType, index),
                    selection.counter_type.as_str(),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::Amount, index),
                    selection.count,
                );
            }
        }
        GameAction::ChooseCountersToRemove { response } => {
            let selections = match response {
                CounterRemovalResponse::Decline => {
                    push_value_surface(surfaces, InteractionRoleCode::Option, "decline");
                    return;
                }

                CounterRemovalResponse::Remove(rows) => rows,
            };
            for (index, selection) in selections.iter().enumerate() {
                push_object_surface(
                    surfaces,
                    state,
                    selection.object_id,
                    SurfaceRole::indexed(InteractionRoleCode::Source, index),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::CounterType, index),
                    selection.counter_type.as_str(),
                );
                push_value_surface(
                    surfaces,
                    SurfaceRole::indexed(InteractionRoleCode::Amount, index),
                    selection.count,
                );
            }
        }
        GameAction::SubmitPayAmount { amount } => {
            push_value_surface(surfaces, InteractionRoleCode::Amount, amount)
        }
        GameAction::RetargetSpell { new_targets } => {
            for (index, target) in new_targets.iter().enumerate() {
                match target {
                    Some(target) => push_target_surface(
                        surfaces,
                        state,
                        target,
                        SurfaceRole::indexed(InteractionRoleCode::Target, index),
                    ),
                    // CR 115.7d: this position keeps its announced target.
                    None => push_value_surface(
                        surfaces,
                        SurfaceRole::indexed(InteractionRoleCode::Target, index),
                        "keep",
                    ),
                }
            }
        }
        GameAction::LearnDecision { choice } => match choice {
            crate::types::actions::LearnOption::Rummage { card_id } => {
                push_object_surface(surfaces, state, *card_id, InteractionRoleCode::DiscardCard)
            }
            crate::types::actions::LearnOption::Skip => {
                push_value_surface(surfaces, InteractionRoleCode::Learn, "skip")
            }
        },
        GameAction::SelectCategoryPermanents { choices } => {
            for (index, choice) in choices.iter().enumerate() {
                if let Some(choice) = choice {
                    push_object_surface(
                        surfaces,
                        state,
                        *choice,
                        SurfaceRole::indexed(InteractionRoleCode::Category, index),
                    );
                } else {
                    push_value_surface(
                        surfaces,
                        SurfaceRole::indexed(InteractionRoleCode::Category, index),
                        "none",
                    );
                }
            }
        }
        GameAction::ChooseKeptCreatures { kept } | GameAction::ChooseKeptPermanents { kept } => {
            push_object_list(surfaces, state, kept, InteractionRoleCode::Kept)
        }
        GameAction::ChooseX { value } => {
            push_value_surface(surfaces, InteractionRoleCode::X, value)
        }
        GameAction::SubmitPhyrexianChoices { choices } => {
            for choice in choices {
                push_value_surface(
                    surfaces,
                    InteractionRoleCode::PhyrexianPayment,
                    shard_choice_code(*choice),
                );
            }
        }
        GameAction::ChooseManaColor { choice, count } => {
            let symbols = match choice {
                crate::types::game_state::ManaChoice::SingleColor(mana_type) => {
                    vec![mana_type_code(*mana_type).to_string()]
                }
                crate::types::game_state::ManaChoice::Combination(mana_types) => mana_types
                    .iter()
                    .map(|mana_type| mana_type_code(*mana_type).to_string())
                    .collect(),
            };
            surfaces.push(InteractionPresentationSurface::Mana {
                role: InteractionRoleCode::ManaChoice,
                index: None,
                symbols,
                restrictions: Vec::new(),
            });
            push_value_surface(surfaces, InteractionRoleCode::Count, count);
        }
        GameAction::PayManaAbilityMana { payment } => {
            surfaces.push(InteractionPresentationSurface::Mana {
                role: InteractionRoleCode::ManaPayment,
                index: None,
                symbols: payment
                    .iter()
                    .map(|mana_type| mana_type_code(*mana_type).to_string())
                    .collect(),
                restrictions: Vec::new(),
            });
        }
        GameAction::ChooseSpecializeColor { color } => push_value_surface(
            surfaces,
            InteractionRoleCode::Color,
            mana_color_code(*color),
        ),
        GameAction::Debug(_) => {}
        GameAction::GrantDebugPermission { player_id }
        | GameAction::RevokeDebugPermission { player_id }
        | GameAction::Concede { player_id } => {
            push_player_surface(surfaces, *player_id, InteractionRoleCode::Player)
        }
        GameAction::DeclareShortcut { .. } => {
            surfaces.push(InteractionPresentationSurface::ShortcutResponse {
                response: InteractionShortcutResponseCode::Propose,
            });
        }
        GameAction::DeclineShortcut => {
            surfaces.push(InteractionPresentationSurface::ShortcutResponse {
                response: InteractionShortcutResponseCode::Decline,
            });
        }
        GameAction::RespondToShortcut { response } => {
            let response = match response {
                crate::analysis::loop_check::ShortcutResponse::Accept => {
                    InteractionShortcutResponseCode::Accept
                }
                crate::analysis::loop_check::ShortcutResponse::Shorten { .. } => {
                    InteractionShortcutResponseCode::Shorten
                }
            };
            surfaces.push(InteractionPresentationSurface::ShortcutResponse { response });
        }
        GameAction::PrecastCopyShortcut { response, .. } => {
            let response = match response {
                PrecastCopyShortcutResponse::Propose { .. } => {
                    InteractionShortcutResponseCode::Propose
                }
                PrecastCopyShortcutResponse::Decline => InteractionShortcutResponseCode::Decline,
                PrecastCopyShortcutResponse::Accept => InteractionShortcutResponseCode::Accept,
                PrecastCopyShortcutResponse::Shorten { .. } => {
                    InteractionShortcutResponseCode::Shorten
                }
            };
            surfaces.push(InteractionPresentationSurface::ShortcutResponse { response });
        }
        GameAction::BeginResolveAll { .. } => {
            surfaces.push(InteractionPresentationSurface::ShortcutResponse {
                response: InteractionShortcutResponseCode::Propose,
            });
        }
        GameAction::RespondResolveAllConsent { decision, .. } => {
            let response = match decision {
                crate::types::actions::ResolveAllConsentDecision::Grant => {
                    InteractionShortcutResponseCode::Accept
                }
                crate::types::actions::ResolveAllConsentDecision::Decline => {
                    InteractionShortcutResponseCode::Decline
                }
            };
            surfaces.push(InteractionPresentationSurface::ShortcutResponse { response });
        }
        GameAction::RevokeResolveAllConsent { .. } => {
            surfaces.push(InteractionPresentationSurface::ShortcutResponse {
                response: InteractionShortcutResponseCode::Decline,
            });
        }
        // CR 116.2c: two live pay-to-end permissions are two distinct
        // candidates, so the group key must reach the surface list or they
        // project identically. The permanent whose resolution installed the
        // effect is the player-meaningful discriminator and is derived HERE, in
        // the engine, rather than being widened into the action payload.
        GameAction::EndContinuousEffect { group, .. } => {
            if let Some(source) = crate::game::end_continuous_effect::source_of_group(state, *group)
            {
                push_object_surface(
                    surfaces,
                    state,
                    source,
                    InteractionRoleCode::PermissionSource,
                );
            }
            push_value_surface(surfaces, InteractionRoleCode::Selected, group.0);
        }
    }
}

fn project_prompt_payload(
    action: &GameAction,
    state: &GameState,
    surfaces: &mut Vec<InteractionPresentationSurface>,
) {
    match (&state.waiting_for, action) {
        (WaitingFor::ModeChoice { modal, .. }, GameAction::SelectModes { indices })
        | (WaitingFor::AbilityModeChoice { modal, .. }, GameAction::SelectModes { indices }) => {
            for index in indices {
                if let Some(description) = modal.mode_descriptions.get(*index) {
                    push_value_surface(surfaces, InteractionRoleCode::Mode, description);
                }
                if let Some(cost) = modal.mode_costs.get(*index) {
                    surfaces.push(InteractionPresentationSurface::Mana {
                        role: InteractionRoleCode::ModeCost,
                        index: None,
                        symbols: mana_cost_symbols(cost),
                        restrictions: Vec::new(),
                    });
                }
            }
        }
        (
            WaitingFor::CastingVariantChoice { options, .. },
            GameAction::ChooseCastingVariant { index },
        ) => {
            if let Some(option) = options.get(*index) {
                project_casting_variant(option.variant, state, surfaces);
                push_value_surface(
                    surfaces,
                    InteractionRoleCode::Face,
                    match option.face {
                        crate::types::game_state::CastingVariantFace::Current => "Current",
                        crate::types::game_state::CastingVariantFace::Left => "Left",
                        crate::types::game_state::CastingVariantFace::Right => "Right",
                    },
                );
                surfaces.push(InteractionPresentationSurface::Mana {
                    role: InteractionRoleCode::CastingCost,
                    index: None,
                    symbols: mana_cost_symbols(&option.mana_cost),
                    restrictions: Vec::new(),
                });
            }
        }
        (
            WaitingFor::VoteChoice {
                option_labels,
                candidate_objects,
                candidate_players,
                ..
            },
            GameAction::SubmitVoteCandidate { candidate_index },
        ) => {
            let index = *candidate_index as usize;
            if let Some(label) = option_labels.get(index) {
                push_value_surface(surfaces, InteractionRoleCode::VoteOption, label);
            }
            if let Some(player) = candidate_players.get(index) {
                push_player_surface(surfaces, *player, InteractionRoleCode::VoteCandidate);
            }
            if let Some(object_id) = candidate_objects.get(index) {
                push_object_surface(
                    surfaces,
                    state,
                    *object_id,
                    InteractionRoleCode::VoteCandidate,
                );
            }
        }
        _ => {}
    }
}

fn action_code(action: &GameAction) -> InteractionActionCode {
    match action {
        GameAction::PassPriority => InteractionActionCode::PassPriority,
        GameAction::ChooseMeldPair { .. } => InteractionActionCode::ChooseMeldPair,
        GameAction::ChooseEntryAttackTarget { .. } => {
            InteractionActionCode::ChooseEntryAttackTarget
        }
        GameAction::PlayLand { .. } => InteractionActionCode::PlayLand,
        GameAction::CastSpell { .. } => InteractionActionCode::CastSpell,
        GameAction::Foretell { .. } => InteractionActionCode::Foretell,
        GameAction::ActivateAbility { .. } => InteractionActionCode::ActivateAbility,
        GameAction::DeclareAttackers { .. } => InteractionActionCode::DeclareAttackers,
        GameAction::DeclareBlockers { .. } => InteractionActionCode::DeclareBlockers,
        GameAction::ChooseUntap { .. } => InteractionActionCode::ChooseUntap,
        GameAction::ChooseExert { .. } => InteractionActionCode::ChooseExert,
        GameAction::ChooseEnlist { .. } => InteractionActionCode::ChooseEnlist,
        GameAction::ChooseClashOpponent { .. } => InteractionActionCode::ChooseClashOpponent,
        GameAction::ChooseZoneOpponentChooser { .. } => {
            InteractionActionCode::ChooseZoneOpponentChooser
        }
        GameAction::ChoosePileOpponent { .. } => InteractionActionCode::ChoosePileOpponent,
        GameAction::ChooseAnnouncingOpponent { .. } => {
            InteractionActionCode::ChooseAnnouncingOpponent
        }
        GameAction::ChooseGiftRecipient { .. } => InteractionActionCode::ChooseGiftRecipient,
        GameAction::ChooseAssistPlayer { .. } => InteractionActionCode::ChooseAssistPlayer,
        GameAction::CommitAssistPayment { .. } => InteractionActionCode::CommitAssistPayment,
        GameAction::MulliganDecision { .. } => InteractionActionCode::MulliganDecision,
        GameAction::ReorderHand { .. } => InteractionActionCode::ReorderHand,
        GameAction::TapLandForMana { .. } => InteractionActionCode::TapLandForMana,
        GameAction::ActivateManaSource { .. } => InteractionActionCode::ActivateManaSource,
        GameAction::BackToManaPayment => InteractionActionCode::BackToManaPayment,
        GameAction::UntapLandForMana { .. } => InteractionActionCode::UntapLandForMana,
        GameAction::SpendPoolMana { .. } => InteractionActionCode::SpendPoolMana,
        GameAction::UnspendPoolMana { .. } => InteractionActionCode::UnspendPoolMana,
        GameAction::ArrangeLibraryTop { .. } => InteractionActionCode::ArrangeLibraryTop,
        GameAction::SelectCards { .. } => InteractionActionCode::SelectCards,
        GameAction::ChooseRemoveCounterCostDistribution { .. } => {
            InteractionActionCode::ChooseRemoveCounterCostDistribution
        }
        GameAction::SelectCoinFlips { .. } => InteractionActionCode::SelectCoinFlips,
        GameAction::SelectDieRolls { .. } => InteractionActionCode::SelectDieRolls,
        GameAction::ChooseOutsideGameCards { .. } => InteractionActionCode::ChooseOutsideGameCards,
        GameAction::SelectTargets { .. } => InteractionActionCode::SelectTargets,
        GameAction::ChooseTarget { .. } => InteractionActionCode::ChooseTarget,
        GameAction::ChooseReplacement { .. } => InteractionActionCode::ChooseReplacement,
        GameAction::ChooseReplacementAndRemember { .. } => {
            InteractionActionCode::ChooseReplacementAndRemember
        }
        GameAction::SetReplacementAutoChoice { .. } => {
            InteractionActionCode::SetReplacementAutoChoice
        }
        GameAction::ChooseEntryController { .. } => InteractionActionCode::ChooseEntryController,
        GameAction::OrderTriggers { .. } => InteractionActionCode::OrderTriggers,
        GameAction::OrderCostReductions { .. } => InteractionActionCode::OrderCostReductions,
        GameAction::CancelCast => InteractionActionCode::CancelCast,
        GameAction::Equip { .. } => InteractionActionCode::Equip,
        GameAction::CrewVehicle { .. } => InteractionActionCode::CrewVehicle,
        GameAction::ActivateStation { .. } => InteractionActionCode::ActivateStation,
        GameAction::SaddleMount { .. } => InteractionActionCode::SaddleMount,
        GameAction::Transform { .. } => InteractionActionCode::Transform,
        GameAction::PlayFaceDown { .. } => InteractionActionCode::PlayFaceDown,
        GameAction::TurnFaceUp { .. } => InteractionActionCode::TurnFaceUp,
        GameAction::SubmitSideboard { .. } => InteractionActionCode::SubmitSideboard,
        GameAction::ChoosePlayDraw { .. } => InteractionActionCode::ChoosePlayDraw,
        GameAction::ChooseStartingPlayer { .. } => InteractionActionCode::ChooseStartingPlayer,
        GameAction::ChooseDrawStepPlayer { .. } => InteractionActionCode::ChooseDrawStepPlayer,
        GameAction::ChooseOption { .. } => InteractionActionCode::ChooseOption,
        GameAction::SubmitBid { .. } => InteractionActionCode::SubmitBid,
        GameAction::SubmitVoteCandidate { .. } => InteractionActionCode::SubmitVoteCandidate,
        GameAction::SubmitSpellbookDraft { .. } => InteractionActionCode::SubmitSpellbookDraft,
        GameAction::SubmitPilePartition { .. } => InteractionActionCode::SubmitPilePartition,
        GameAction::ChoosePile { .. } => InteractionActionCode::ChoosePile,
        GameAction::ChooseBranch { .. } => InteractionActionCode::ChooseBranch,
        GameAction::SubmitLifeRedistribution { .. } => {
            InteractionActionCode::SubmitLifeRedistribution
        }
        GameAction::ChooseDamageSource { .. } => InteractionActionCode::ChooseDamageSource,
        GameAction::SelectModes { .. } => InteractionActionCode::SelectModes,
        GameAction::DecideOptionalCost { .. } => InteractionActionCode::DecideOptionalCost,
        GameAction::ChooseAdventureFace { .. } => InteractionActionCode::ChooseAdventureFace,
        GameAction::ChooseModalFace { .. } => InteractionActionCode::ChooseModalFace,
        GameAction::ChooseAlternativeCast { .. } => InteractionActionCode::ChooseAlternativeCast,
        GameAction::ChooseCastingVariant { .. } => InteractionActionCode::ChooseCastingVariant,
        GameAction::KeepAllCopyTargets => InteractionActionCode::KeepAllCopyTargets,
        GameAction::ChoosePermanentTypeSlot { .. } => {
            InteractionActionCode::ChoosePermanentTypeSlot
        }
        GameAction::ActivateNinjutsu { .. } => InteractionActionCode::ActivateNinjutsu,
        GameAction::CastSpellAsSneak { .. } => InteractionActionCode::CastSpellAsSneak,
        GameAction::CastSpellAsWebSlinging { .. } => InteractionActionCode::CastSpellAsWebSlinging,
        GameAction::CastSpellForFree { .. } => InteractionActionCode::CastSpellForFree,
        GameAction::CastSpellAsMiracle { .. } => InteractionActionCode::CastSpellAsMiracle,
        GameAction::CastSpellAsMadness { .. } => InteractionActionCode::CastSpellAsMadness,
        GameAction::DecideOptionalEffect { .. } => InteractionActionCode::DecideOptionalEffect,
        GameAction::ChooseResolutionOptionalPaymentBranch { .. } => {
            InteractionActionCode::ChooseResolutionOptionalPaymentBranch
        }
        GameAction::RespondToSpliceOffer { .. } => InteractionActionCode::RespondToSpliceOffer,
        GameAction::DecideOptionalEffectAndRemember { .. } => {
            InteractionActionCode::DecideOptionalEffectAndRemember
        }
        GameAction::PayUnlessCost { .. } => InteractionActionCode::PayUnlessCost,
        GameAction::SayPhrase { .. } => InteractionActionCode::SayPhrase,
        GameAction::ChooseUnlessCostBranch { .. } => InteractionActionCode::ChooseUnlessCostBranch,
        GameAction::ChooseActivationCostBranch { .. } => {
            InteractionActionCode::ChooseActivationCostBranch
        }
        GameAction::PayCombatTax { .. } => InteractionActionCode::PayCombatTax,
        GameAction::ChooseRingBearer { .. } => InteractionActionCode::ChooseRingBearer,
        GameAction::ChoosePair { .. } => InteractionActionCode::ChoosePair,
        GameAction::ChooseDungeon { .. } => InteractionActionCode::ChooseDungeon,
        GameAction::ChooseDungeonRoom { .. } => InteractionActionCode::ChooseDungeonRoom,
        GameAction::UnlockRoomDoor { .. } => InteractionActionCode::UnlockRoomDoor,
        GameAction::RollPlanarDie => InteractionActionCode::RollPlanarDie,
        GameAction::ChooseRoomDoor { .. } => InteractionActionCode::ChooseRoomDoor,
        GameAction::TapForConvoke { .. } => InteractionActionCode::TapForConvoke,
        GameAction::HarmonizeTap { .. } => InteractionActionCode::HarmonizeTap,
        GameAction::ChooseSecretAgendaNames { .. } => {
            InteractionActionCode::ChooseSecretAgendaNames
        }
        GameAction::DeclareCompanion { .. } => InteractionActionCode::DeclareCompanion,
        GameAction::CompanionToHand => InteractionActionCode::CompanionToHand,
        GameAction::EndContinuousEffect { .. } => InteractionActionCode::EndContinuousEffect,
        GameAction::DiscoverChoice { .. } => InteractionActionCode::DiscoverChoice,
        GameAction::GraveyardPaidCastChoice { .. } => {
            InteractionActionCode::GraveyardPaidCastChoice
        }
        GameAction::CascadeChoice { .. } => InteractionActionCode::CascadeChoice,
        GameAction::RippleChoice { .. } => InteractionActionCode::RippleChoice,
        GameAction::FreeCastWindowChoice { .. } => InteractionActionCode::FreeCastWindowChoice,
        GameAction::ChooseTopOrBottom { .. } => InteractionActionCode::ChooseTopOrBottom,
        GameAction::ChooseMutateMergeSide { .. } => InteractionActionCode::ChooseMutateMergeSide,
        GameAction::CipherEncode { .. } => InteractionActionCode::CipherEncode,
        GameAction::ChooseLegend { .. } => InteractionActionCode::ChooseLegend,
        GameAction::ChooseBattleProtector { .. } => InteractionActionCode::ChooseBattleProtector,
        GameAction::SetAutoPass { .. } => InteractionActionCode::SetAutoPass,
        GameAction::CancelAutoPass => InteractionActionCode::CancelAutoPass,
        GameAction::SetPhaseStops { .. } => InteractionActionCode::SetPhaseStops,
        GameAction::SetPriorityPassingMode { .. } => InteractionActionCode::SetPriorityPassingMode,
        GameAction::SetPriorityYield { .. } => InteractionActionCode::SetPriorityYield,
        GameAction::SetMayTriggerAutoChoice { .. } => {
            InteractionActionCode::SetMayTriggerAutoChoice
        }
        GameAction::UnAction { .. } => InteractionActionCode::UnAction,
        GameAction::SetTriggerOrderTemplate { .. } => {
            InteractionActionCode::SetTriggerOrderTemplate
        }
        GameAction::SetLoopRecordingKey { .. } => InteractionActionCode::SetLoopRecordingKey,
        GameAction::AssignCombatDamage { .. } => InteractionActionCode::AssignCombatDamage,
        GameAction::AssignBlockerDamage { .. } => InteractionActionCode::AssignBlockerDamage,
        GameAction::DistributeAmong { .. } => InteractionActionCode::DistributeAmong,
        GameAction::ChooseCounterMoveDistribution { .. } => {
            InteractionActionCode::ChooseCounterMoveDistribution
        }
        GameAction::ChooseCountersToRemove { .. } => InteractionActionCode::ChooseCountersToRemove,
        GameAction::SubmitPayAmount { .. } => InteractionActionCode::SubmitPayAmount,
        GameAction::RetargetSpell { .. } => InteractionActionCode::RetargetSpell,
        GameAction::LearnDecision { .. } => InteractionActionCode::LearnDecision,
        GameAction::SelectCategoryPermanents { .. } => {
            InteractionActionCode::SelectCategoryPermanents
        }
        GameAction::ChooseKeptCreatures { .. } => InteractionActionCode::ChooseKeptCreatures,
        GameAction::ChooseKeptPermanents { .. } => InteractionActionCode::ChooseKeptPermanents,
        GameAction::ChooseX { .. } => InteractionActionCode::ChooseX,
        GameAction::SubmitPhyrexianChoices { .. } => InteractionActionCode::SubmitPhyrexianChoices,
        GameAction::ChooseManaColor { .. } => InteractionActionCode::ChooseManaColor,
        GameAction::PayManaAbilityMana { .. } => InteractionActionCode::PayManaAbilityMana,
        GameAction::CastPreparedCopy { .. } => InteractionActionCode::CastPreparedCopy,
        GameAction::ChooseSpecializeColor { .. } => InteractionActionCode::ChooseSpecializeColor,
        GameAction::CastParadigmCopy { .. } => InteractionActionCode::CastParadigmCopy,
        GameAction::PassParadigmOffer => InteractionActionCode::PassParadigmOffer,
        GameAction::GrantDebugPermission { .. } => InteractionActionCode::GrantDebugPermission,
        GameAction::RevokeDebugPermission { .. } => InteractionActionCode::RevokeDebugPermission,
        GameAction::Concede { .. } => InteractionActionCode::Concede,
        GameAction::DeclareShortcut { .. } => InteractionActionCode::DeclareShortcut,
        GameAction::RespondToShortcut { .. } => InteractionActionCode::RespondToShortcut,
        GameAction::DeclineShortcut => InteractionActionCode::DeclineShortcut,
        GameAction::PrecastCopyShortcut { .. } => InteractionActionCode::PrecastCopyShortcut,
        GameAction::BeginResolveAll { .. } => InteractionActionCode::DeclareShortcut,
        GameAction::RespondResolveAllConsent { .. } => InteractionActionCode::RespondToShortcut,
        GameAction::RevokeResolveAllConsent { .. } => InteractionActionCode::DeclineShortcut,
        GameAction::Debug(_) => InteractionActionCode::Debug,
    }
}

fn action_surfaces(
    action: &GameAction,
    filtered_state: &GameState,
) -> Vec<InteractionPresentationSurface> {
    let mut surfaces = vec![
        InteractionPresentationSurface::Summary {
            code: InteractionSummaryCode::Candidate,
        },
        InteractionPresentationSurface::Action {
            code: action_code(action),
            action_id: Some(interaction_action_id(action)),
        },
    ];
    if let Some(source) = action.source_object() {
        push_object_surface(
            &mut surfaces,
            filtered_state,
            source,
            InteractionRoleCode::Source,
        );
    }
    project_action_payload(action, filtered_state, &mut surfaces);
    project_prompt_payload(action, filtered_state, &mut surfaces);
    surfaces
}

fn actor_candidates(
    state: &GameState,
    semantic_owner: PlayerId,
) -> Result<Vec<CandidateAction>, InteractionReasonCode> {
    let mut candidates = validated_candidate_actions_for_semantic_owner(state, semantic_owner);
    if candidates.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    // CR 117.1d + CR 605.3a + CR 608.2g: the human projection offers the mana
    // actions the board's grouped map offers. At priority they belong to the
    // semantic owner; at a prompt that asks for a mana payment (an unless
    // payment, an optional "you may pay {cost}" offer such as Extort) they
    // belong to the prompt's payer, and `ai_support::mana_action_player` is the
    // single gate the board map and the dispatch arms share. The undos are the
    // reducer-accepted ones (`mana_sources::undoable_mana_taps`). The AI's
    // candidate list is untouched.
    let offers_mana = match &state.waiting_for {
        WaitingFor::Priority { .. } => true,
        _ => crate::ai_support::mana_action_player(state) == Some(semantic_owner),
    };
    if offers_mana {
        let mana_actions =
            super::mana_sources::mana_actions_for_player(state, semantic_owner, EXPLICIT_MANA);
        let undo_actions = super::mana_sources::undoable_mana_taps(state, semantic_owner)
            .into_iter()
            .map(|object_id| GameAction::UntapLandForMana { object_id });
        for action in mana_actions.into_iter().chain(undo_actions) {
            if candidates
                .iter()
                .any(|candidate| candidate.action == action)
            {
                continue;
            }
            if candidates.len() == MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            candidates.push(CandidateAction {
                action,
                metadata: ActionMetadata::for_actor(Some(semantic_owner), TacticalClass::Mana),
            });
        }
    }
    let manual_cast_candidates = candidates
        .iter()
        .filter_map(|candidate| {
            // CR 605.3a: no Manual sibling for a mana ability with no mana in its
            // cost, or for a land mana ability whose cost is not generic only.
            if super::casting::rules_out_manual_mana_payment(state, &candidate.action) {
                return None;
            }
            let mut manual = candidate.clone();
            let payment_mode = manual.action.payment_mode_mut()?;
            if *payment_mode == CastPaymentMode::Manual {
                return None;
            }
            *payment_mode = CastPaymentMode::Manual;
            Some(manual)
        })
        .collect::<Vec<_>>();
    let pipeline = FilterPipeline::default_pipeline();
    for candidate in manual_cast_candidates {
        // CR 601.2g: manual payment is a distinct human declaration path. Validate each
        // sibling independently through the canonical reducer-backed legality pipeline;
        // never infer its legality merely from the corresponding Auto candidate.
        if !pipeline.accepts(state, &candidate) {
            continue;
        }
        if candidates.len() == MAX_INTERACTION_LIST_LEN {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        candidates.push(candidate);
    }
    candidates.sort_by(|a, b| a.action.cmp_stable(&b.action));
    Ok(candidates)
}

fn is_escape_action(action: &GameAction) -> bool {
    matches!(action, GameAction::CancelCast)
}

fn exact_choices(
    interaction_id: &InteractionId,
    candidates: &[CandidateAction],
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| InteractionChoice {
            id: exact_choice_id(interaction_id, index, &candidate.action, filtered_state),
            surfaces: action_surfaces(&candidate.action, filtered_state),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn direct_choices(
    interaction_id: &InteractionId,
    projection: &DirectChoiceProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    projection
        .actions
        .iter()
        .enumerate()
        .map(|(index, action)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'p', index),
            surfaces: action_surfaces(action, filtered_state),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn loop_shortcut_choices(
    interaction_id: &InteractionId,
    projection: &LoopShortcutProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    projection
        .points
        .iter()
        .flat_map(|point| {
            point.candidate_indices.iter().map(move |index| {
                let mut surfaces = vec![InteractionPresentationSurface::Summary {
                    code: InteractionSummaryCode::Candidate,
                }];
                match &projection.candidates[*index] {
                    LoopShortcutCandidateValue::Target(target) => push_target_surface(
                        &mut surfaces,
                        filtered_state,
                        target,
                        InteractionRoleCode::Target.into(),
                    ),
                    LoopShortcutCandidateValue::ConvokeObject(object_id) => push_object_surface(
                        &mut surfaces,
                        filtered_state,
                        *object_id,
                        InteractionRoleCode::ConvokeMana,
                    ),
                    LoopShortcutCandidateValue::Mode(mode) => surfaces.push(
                        InteractionPresentationSurface::Value {
                            role: InteractionRoleCode::ModeIndex,
                            index: Some(
                                u32::try_from(*mode)
                                    .expect("loop shortcut projection bounded mode indices"),
                            ),
                            value: mode.to_string(),
                        },
                    ),
                    LoopShortcutCandidateValue::May(choice) => surfaces.push(
                        InteractionPresentationSurface::Value {
                            role: InteractionRoleCode::Accept,
                            index: None,
                            value: match choice {
                                crate::analysis::decision_template::MayChoiceOption::Take => "take",
                                crate::analysis::decision_template::MayChoiceOption::Decline => {
                                    "decline"
                                }
                            }
                            .to_string(),
                        },
                    ),
                    LoopShortcutCandidateValue::Unless(choice) => surfaces.push(
                        InteractionPresentationSurface::Value {
                            role: InteractionRoleCode::Pay,
                            index: None,
                            value: match choice {
                                crate::analysis::decision_template::UnlessPaymentOption::Pay => {
                                    "pay"
                                }
                                crate::analysis::decision_template::UnlessPaymentOption::Decline => {
                                    "decline"
                                }
                            }
                            .to_string(),
                        },
                    ),
                    LoopShortcutCandidateValue::ManaColor(color) => surfaces.push(
                        InteractionPresentationSurface::Mana {
                            role: InteractionRoleCode::Color,
                            index: None,
                            symbols: vec![mana_color_symbol(*color).to_string()],
                            restrictions: Vec::new(),
                        },
                    ),
                }
                InteractionChoice {
                    id: interaction_choice_id(interaction_id, 'k', *index),
                    surfaces,
                    status: InteractionChoiceStatus::Available,
                }
            })
        })
        .collect()
}

fn loop_shortcut_points(
    interaction_id: &InteractionId,
    projection: &LoopShortcutProjection,
) -> Vec<InteractionShortcutPoint> {
    projection
        .points
        .iter()
        .enumerate()
        .map(|(group, point)| InteractionShortcutPoint {
            group: group as u32,
            kind: point.kind,
            min: point.min,
            max: point.max,
            unique: point.unique,
            ordered: point.ordered,
            read_only: point.read_only,
            candidate_ids: point
                .candidate_indices
                .iter()
                .map(|index| interaction_choice_id(interaction_id, 'k', *index))
                .collect(),
        })
        .collect()
}

fn sideboard_choices(
    interaction_id: &InteractionId,
    projection: &SideboardProjection,
) -> Vec<InteractionChoice> {
    projection
        .cards
        .iter()
        .enumerate()
        .map(|(index, card)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'b', index),
            surfaces: vec![
                InteractionPresentationSurface::Summary {
                    code: InteractionSummaryCode::Candidate,
                },
                InteractionPresentationSurface::Value {
                    role: InteractionRoleCode::CardName,
                    index: Some(index as u32),
                    value: card.name.clone(),
                },
                InteractionPresentationSurface::Amount {
                    min: 0,
                    max: card.total,
                    total: Some(card.current_main),
                },
            ],
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn selection_choices(
    interaction_id: &InteractionId,
    selection: &SelectionProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    selection
        .object_ids
        .iter()
        .enumerate()
        .map(|(index, object_id)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 's', index),
            surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            })
            .chain(object_surface(
                filtered_state,
                *object_id,
                InteractionRoleCode::Candidate,
            ))
            .collect(),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn counter_assignment_choices(
    interaction_id: &InteractionId,
    projection: &CounterDistributionProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'a', index),
            surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            })
            .chain(object_surface(
                filtered_state,
                candidate.object_id,
                InteractionRoleCode::Candidate,
            ))
            .chain([
                InteractionPresentationSurface::Counter {
                    counter_type: candidate.counter_type.as_str().into_owned(),
                    available: candidate.available,
                },
                InteractionPresentationSurface::Amount {
                    min: 0,
                    max: candidate.available,
                    total: Some(projection.total),
                },
            ])
            .collect(),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn amount_assignment_choices(
    interaction_id: &InteractionId,
    candidates: &[AssignmentCandidate],
    total: Option<u32>,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            }];
            match &candidate.kind {
                AssignmentCandidateKind::Object(object_id) => push_object_surface(
                    &mut surfaces,
                    filtered_state,
                    *object_id,
                    InteractionRoleCode::DamageTarget,
                ),
                AssignmentCandidateKind::Target(target) => push_target_surface(
                    &mut surfaces,
                    filtered_state,
                    target,
                    InteractionRoleCode::DamageTarget.into(),
                ),
                AssignmentCandidateKind::CounterMove {
                    destination_id,
                    counter_type,
                } => {
                    push_object_surface(
                        &mut surfaces,
                        filtered_state,
                        *destination_id,
                        InteractionRoleCode::Destination,
                    );
                    surfaces.push(InteractionPresentationSurface::Counter {
                        counter_type: counter_type.as_str().into_owned(),
                        available: candidate.available,
                    });
                }
                AssignmentCandidateKind::CounterRemove {
                    object_id,
                    counter_type,
                } => {
                    push_object_surface(
                        &mut surfaces,
                        filtered_state,
                        *object_id,
                        InteractionRoleCode::Source,
                    );
                    surfaces.push(InteractionPresentationSurface::Counter {
                        counter_type: counter_type.as_str().into_owned(),
                        available: candidate.available,
                    });
                }
            }
            surfaces.push(InteractionPresentationSurface::Amount {
                min: 0,
                max: candidate.available,
                total,
            });
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'a', index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .collect()
}

fn trigger_order_choices(
    interaction_id: &InteractionId,
    projection: &TriggerOrderProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    let WaitingFor::OrderTriggers { triggers, .. } = &filtered_state.waiting_for else {
        unreachable!("trigger-order projection requires an OrderTriggers prompt");
    };
    debug_assert_eq!(projection.count, triggers.len());
    triggers
        .iter()
        .enumerate()
        .map(|(index, trigger)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'q', index),
            surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            })
            .chain(object_surface(
                filtered_state,
                trigger.source_id,
                SurfaceRole::indexed(InteractionRoleCode::TriggerIndex, index),
            ))
            .chain(std::iter::once(InteractionPresentationSurface::Value {
                role: InteractionRoleCode::TriggerIndex,
                index: Some(index.min(u32::MAX as usize) as u32),
                value: index.to_string(),
            }))
            .collect(),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

/// Each coin names its set (the surface's `index`) and its position in it (`value`), as
/// the submitted `SelectCoinFlips` does. The choice-id tag differs from the one CR 706.6
/// rolls use, so a stale id from one prompt cannot be replayed against the other.
fn coin_keep_choices(
    interaction_id: &InteractionId,
    projection: &CoinKeepProjection,
) -> Vec<InteractionChoice> {
    projection
        .candidates
        .iter()
        .enumerate()
        .map(|(position, coin)| {
            pick_choice(
                interaction_choice_id(interaction_id, 'f', position),
                coin.set,
                coin.index,
            )
        })
        .collect()
}

fn die_ignore_choices(
    interaction_id: &InteractionId,
    projection: &DieIgnoreProjection,
) -> Vec<InteractionChoice> {
    projection
        .selectable_indices
        .iter()
        .map(|&index| {
            pick_choice(
                interaction_choice_id(interaction_id, 'd', index),
                index,
                index,
            )
        })
        .collect()
}

fn pick_choice(id: InteractionChoiceId, index: usize, value: usize) -> InteractionChoice {
    InteractionChoice {
        id,
        surfaces: vec![
            InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            },
            InteractionPresentationSurface::Value {
                role: InteractionRoleCode::CoinFlipIndex,
                index: Some(index as u32),
                value: value.to_string(),
            },
        ],
        status: InteractionChoiceStatus::Available,
    }
}

fn target_sequence_choices(
    interaction_id: &InteractionId,
    projection: &TargetSequenceProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    // CR 115.7d: one KEEP choice per retarget position, naming the target it
    // leaves unchanged.
    let keep_choices = projection
        .keep
        .iter()
        .enumerate()
        .map(|(position, target)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Decision,
            }];
            push_value_surface(
                &mut surfaces,
                SurfaceRole::indexed(InteractionRoleCode::Target, position),
                "keep",
            );
            push_target_surface(
                &mut surfaces,
                filtered_state,
                target,
                SurfaceRole::indexed(InteractionRoleCode::Target, position),
            );
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'k', position),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .collect::<Vec<_>>();
    projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            }];
            push_target_surface(
                &mut surfaces,
                filtered_state,
                target,
                InteractionRoleCode::Candidate.into(),
            );
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 't', index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .chain(keep_choices)
        .collect()
}

fn category_selection_choices(
    interaction_id: &InteractionId,
    projection: &CategorySelectionProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'g', index),
            surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            })
            .chain(object_surface(
                filtered_state,
                candidate.object_id,
                InteractionRoleCode::Candidate,
            ))
            .chain(std::iter::once(InteractionPresentationSurface::Value {
                role: InteractionRoleCode::Category,
                index: Some(candidate.group as u32),
                value: candidate.category.to_string(),
            }))
            .collect(),
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn combat_relation_choices(
    interaction_id: &InteractionId,
    projection: &CombatRelationProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    let source_role = match projection.action {
        CombatRelationAction::Attackers => InteractionRoleCode::Attacker,
        CombatRelationAction::Blockers => InteractionRoleCode::Blocker,
    };
    let sources = projection
        .sources
        .iter()
        .enumerate()
        .map(|(index, object_id)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'r', index),
            surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            })
            .chain(object_surface(filtered_state, *object_id, source_role))
            .collect(),
            status: InteractionChoiceStatus::Available,
        });
    let targets = projection
        .targets
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            }];
            match target {
                CombatRelationTarget::Attack(target) => push_attack_target_surface(
                    &mut surfaces,
                    filtered_state,
                    target,
                    InteractionRoleCode::AttackTarget,
                ),
                CombatRelationTarget::Object(object_id) => push_object_surface(
                    &mut surfaces,
                    filtered_state,
                    *object_id,
                    InteractionRoleCode::Blocked,
                ),
            }
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'd', index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        });
    sources.chain(targets).collect()
}

fn combat_relation_constraints(
    interaction_id: &InteractionId,
    projection: &CombatRelationProjection,
) -> Vec<InteractionRelationConstraint> {
    projection
        .legal_target_indices
        .iter()
        .enumerate()
        .map(
            |(source_index, target_indices)| InteractionRelationConstraint {
                source_id: interaction_choice_id(interaction_id, 'r', source_index),
                target_ids: target_indices
                    .iter()
                    .map(|target_index| interaction_choice_id(interaction_id, 'd', *target_index))
                    .collect(),
            },
        )
        .collect()
}

fn cancel_choice(interaction_id: &InteractionId) -> InteractionChoice {
    InteractionChoice {
        id: interaction_choice_id(interaction_id, 'e', 0),
        surfaces: vec![
            InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Cancel,
            },
            InteractionPresentationSurface::Action {
                code: InteractionActionCode::CancelCast,
                action_id: Some(interaction_action_id(&GameAction::CancelCast)),
            },
        ],
        status: InteractionChoiceStatus::Available,
    }
}

fn mana_group_choices(
    interaction_id: &InteractionId,
    projection: &ManaGroupProjection,
) -> Vec<InteractionChoice> {
    let mut choices = projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            }];
            match candidate.value {
                ManaGroupCandidateValue::Mana(mana_type) => {
                    surfaces.push(InteractionPresentationSurface::Mana {
                        role: InteractionRoleCode::ManaChoice,
                        index: Some(candidate.group as u32),
                        symbols: vec![mana_type_code(mana_type).to_string()],
                        restrictions: Vec::new(),
                    });
                }
                ManaGroupCandidateValue::Phyrexian { choice, color } => {
                    surfaces.push(InteractionPresentationSurface::Mana {
                        role: InteractionRoleCode::PhyrexianPayment,
                        index: Some(candidate.group as u32),
                        symbols: vec![mana_color_code(color).to_string()],
                        restrictions: Vec::new(),
                    });
                    push_value_surface(
                        &mut surfaces,
                        SurfaceRole::indexed(
                            InteractionRoleCode::PhyrexianPayment,
                            candidate.group,
                        ),
                        shard_choice_code(choice),
                    );
                }
            }
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'm', index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .collect::<Vec<_>>();
    if projection.allow_cancel {
        choices.push(cancel_choice(interaction_id));
    }
    choices
}

fn mode_sequence_choices(
    interaction_id: &InteractionId,
    projection: &ModeSequenceProjection,
) -> Vec<InteractionChoice> {
    let mut choices = projection
        .indices
        .iter()
        .zip(&projection.descriptions)
        .enumerate()
        .map(|(candidate_index, (mode_index, description))| {
            let mut surfaces = vec![
                InteractionPresentationSurface::Summary {
                    code: InteractionSummaryCode::Candidate,
                },
                InteractionPresentationSurface::Value {
                    role: InteractionRoleCode::ModeIndex,
                    index: Some(*mode_index as u32),
                    value: mode_index.to_string(),
                },
            ];
            if let Some(description) = description {
                surfaces.push(InteractionPresentationSurface::Value {
                    role: InteractionRoleCode::Mode,
                    index: Some(*mode_index as u32),
                    value: description.clone(),
                });
            }
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'o', candidate_index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .collect::<Vec<_>>();
    if projection.allow_cancel {
        choices.push(cancel_choice(interaction_id));
    }
    choices
}

fn outside_selection_choices(
    interaction_id: &InteractionId,
    projection: &OutsideSelectionProjection,
    filtered_state: &GameState,
) -> Vec<InteractionChoice> {
    projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            let mut surfaces = vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Candidate,
            }];
            match candidate.selection {
                OutsideGameSelection::Sideboard { sideboard_index } => {
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::SideboardIndex,
                        sideboard_index,
                    );
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::CardName,
                        &candidate.name,
                    );
                }
                OutsideGameSelection::FaceUpExile { object_id } => {
                    push_object_surface(
                        &mut surfaces,
                        filtered_state,
                        object_id,
                        InteractionRoleCode::FaceUpExile,
                    );
                }
                // CR 400.11b: a pack card has no `ObjectId` until it is taken,
                // so the pack slot plus the printed name identify the candidate.
                OutsideGameSelection::BoosterPack { pack_slot } => {
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::CandidateIndex,
                        pack_slot,
                    );
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::CardName,
                        &candidate.name,
                    );
                }
                // CR 702.139a: identified by its role and printed name; a
                // player has at most one revealed companion.
                OutsideGameSelection::Companion => {
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::Companion,
                        &candidate.name,
                    );
                }
                OutsideGameSelection::LimitedBasicLand { .. } => {
                    push_value_surface(
                        &mut surfaces,
                        InteractionRoleCode::CardName,
                        &candidate.name,
                    );
                }
            }
            InteractionChoice {
                id: interaction_choice_id(interaction_id, 'w', index),
                surfaces,
                status: InteractionChoiceStatus::Available,
            }
        })
        .collect()
}

fn text_choice_suggestions(
    interaction_id: &InteractionId,
    projection: &TextChoiceProjection,
) -> Vec<InteractionChoice> {
    projection
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| InteractionChoice {
            id: interaction_choice_id(interaction_id, 'n', index),
            surfaces: vec![
                InteractionPresentationSurface::Summary {
                    code: InteractionSummaryCode::Candidate,
                },
                InteractionPresentationSurface::Value {
                    role: InteractionRoleCode::Choice,
                    index: Some(index as u32),
                    value: option.clone(),
                },
            ],
            status: InteractionChoiceStatus::Available,
        })
        .collect()
}

fn selection_power(
    waiting_for: &WaitingFor,
    selected: &[ObjectId],
    filtered_state: &GameState,
) -> i32 {
    match waiting_for {
        WaitingFor::CrewVehicle {
            eligible_creatures,
            contributions,
            ..
        }
        | WaitingFor::SaddleMount {
            eligible_creatures,
            contributions,
            ..
        } if eligible_creatures.len() == contributions.len() => {
            let contribution_by_id: HashMap<_, _> = eligible_creatures
                .iter()
                .copied()
                .zip(contributions.iter().copied())
                .collect();
            // CR 702.122a + CR 702.171a: Crew N and Saddle N are paid by tapping
            // creatures "with total power N or greater"; the selection's total is
            // the sum of each tapped creature's captured contribution.
            crate::game::arithmetic::sum_saturating_i32(
                selected
                    .iter()
                    .map(|object_id| contribution_by_id.get(object_id).copied().unwrap_or(0)),
            )
        }
        WaitingFor::KeepWithinTotalPowerChoice { .. } => {
            crate::game::arithmetic::sum_saturating_i32(
                selected
                    .iter()
                    .filter_map(|object_id| filtered_state.objects.get(object_id))
                    .filter_map(|object| object.power(Reader::Ability)),
            )
        }
        WaitingFor::WardSacrificeChoice { .. } => {
            super::sacrifice::selected_total_power(filtered_state, selected)
        }
        _ => crate::game::arithmetic::sum_saturating_i32(
            selected
                .iter()
                .filter_map(|object_id| filtered_state.objects.get(object_id))
                .filter_map(|object| object.power(Reader::Ability))
                .map(|power| power.max(0)),
        ),
    }
}

fn compare_aggregate(comparator: AggregateComparator, lhs: i32, rhs: i32) -> bool {
    match comparator {
        AggregateComparator::GreaterThan => lhs > rhs,
        AggregateComparator::LessThan => lhs < rhs,
        AggregateComparator::AtLeast => lhs >= rhs,
        AggregateComparator::AtMost => lhs <= rhs,
        AggregateComparator::Equal => lhs == rhs,
        AggregateComparator::NotEqual => lhs != rhs,
    }
}

fn selection_progress(
    selection: &SelectionProjection,
    selected: &[ObjectId],
    waiting_for: &WaitingFor,
    filtered_state: &GameState,
) -> InteractionProgress {
    let unique: HashSet<_> = selected.iter().copied().collect();
    let candidate_ids: HashSet<_> = selection.object_ids.iter().copied().collect();
    let all_candidates = selected
        .iter()
        .all(|object_id| candidate_ids.contains(object_id));
    let selected_count = selected.len().min(u32::MAX as usize) as u32;
    let (minimum, aggregate, constraint_satisfied) = match &selection.constraint {
        SelectionConstraint::Count { min, max } => {
            (*min, None, selected_count >= *min && selected_count <= *max)
        }
        SelectionConstraint::Aggregate {
            function,
            property,
            comparator,
            amount,
        } => {
            let total = if matches!(
                (function, property),
                (
                    InteractionAggregateFunction::Sum,
                    InteractionObjectProperty::Power
                )
            ) {
                selection_power(waiting_for, selected, filtered_state)
            } else {
                super::quantity::aggregate_property_over(
                    filtered_state,
                    selected,
                    match function {
                        InteractionAggregateFunction::Max => AggregateFunction::Max,
                        InteractionAggregateFunction::Min => AggregateFunction::Min,
                        InteractionAggregateFunction::Sum => AggregateFunction::Sum,
                    },
                    match property {
                        InteractionObjectProperty::Power => ObjectProperty::Power,
                        InteractionObjectProperty::Toughness => ObjectProperty::Toughness,
                        InteractionObjectProperty::ManaValue => ObjectProperty::ManaValue,
                        InteractionObjectProperty::ManaSymbolCount { color } => {
                            ObjectProperty::ManaSymbolCount(match color {
                                InteractionManaColor::White => ManaColor::White,
                                InteractionManaColor::Blue => ManaColor::Blue,
                                InteractionManaColor::Black => ManaColor::Black,
                                InteractionManaColor::Red => ManaColor::Red,
                                InteractionManaColor::Green => ManaColor::Green,
                            })
                        }
                    },
                )
            };
            let minimum = u32::from(matches!(
                waiting_for,
                WaitingFor::WardSacrificeChoice { .. }
            ));
            (
                minimum,
                Some(total),
                selected_count >= minimum && compare_aggregate(*comparator, total, *amount),
            )
        }
        SelectionConstraint::EngineValidatedCount { min, max } => {
            (*min, None, selected_count >= *min && selected_count <= *max)
        }
    };
    InteractionProgress {
        selected: selected_count,
        minimum,
        maximum: selection_max_count(&selection.constraint),
        aggregate,
        confirmable: unique.len() == selected.len() && all_candidates && constraint_satisfied,
    }
}

fn selection_action(
    selection: &SelectionProjection,
    selected: Vec<ObjectId>,
) -> Result<GameAction, InteractionReasonCode> {
    match selection.action {
        SelectionAction::SelectCards => Ok(GameAction::SelectCards { cards: selected }),
        SelectionAction::PilePartition => Ok(GameAction::SubmitPilePartition { pile_a: selected }),
        SelectionAction::Crew { vehicle_id } => Ok(GameAction::CrewVehicle {
            vehicle_id,
            creature_ids: selected,
        }),
        SelectionAction::Station { spacecraft_id } => selected
            .first()
            .copied()
            .map(|creature_id| GameAction::ActivateStation {
                spacecraft_id,
                creature_id: Some(creature_id),
            })
            .ok_or(InteractionReasonCode::ConstraintUnsatisfied),
        SelectionAction::Saddle { mount_id } => Ok(GameAction::SaddleMount {
            mount_id,
            creature_ids: selected,
        }),
        SelectionAction::Harmonize => {
            if selected.len() > 1 {
                Err(InteractionReasonCode::ConstraintUnsatisfied)
            } else {
                Ok(GameAction::HarmonizeTap {
                    creature_id: selected.first().copied(),
                })
            }
        }
        SelectionAction::RingBearer => selected
            .first()
            .copied()
            .map(|target| GameAction::ChooseRingBearer { target })
            .ok_or(InteractionReasonCode::ConstraintUnsatisfied),
        SelectionAction::KeepWithinPower => Ok(GameAction::ChooseKeptCreatures { kept: selected }),
        SelectionAction::KeepExact => Ok(GameAction::ChooseKeptPermanents { kept: selected }),
    }
}

fn selected_objects_from_ids(
    interaction_id: &InteractionId,
    selection: &SelectionProjection,
    choice_ids: &[InteractionChoiceId],
) -> Result<Vec<ObjectId>, InteractionReasonCode> {
    let candidates: HashMap<_, _> = selection
        .object_ids
        .iter()
        .enumerate()
        .map(|(index, object_id)| {
            (
                interaction_choice_id(interaction_id, 's', index),
                *object_id,
            )
        })
        .collect();
    choice_ids
        .iter()
        .map(|choice_id| {
            candidates
                .get(choice_id)
                .copied()
                .ok_or(InteractionReasonCode::UnknownChoice)
        })
        .collect()
}

fn materialize_counter_response(
    interaction_id: &InteractionId,
    projection: &CounterDistributionProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::AssignAmounts { assignments } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let candidates: HashMap<_, _> = projection
        .candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| (interaction_choice_id(interaction_id, 'a', index), candidate))
        .collect();
    let mut seen = HashSet::new();
    let mut total = 0u32;
    let mut distribution = Vec::with_capacity(assignments.len());
    for assignment in assignments {
        if assignment.amount == 0 || !seen.insert(&assignment.choice_id) {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        let candidate = candidates
            .get(&assignment.choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if assignment.amount > candidate.available {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        total = total
            .checked_add(assignment.amount)
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
        distribution.push(CounterCostChoice {
            object_id: candidate.object_id,
            counter_type: candidate.counter_type.clone(),
            count: assignment.amount,
        });
    }
    if total != projection.total {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    Ok((
        GameAction::ChooseRemoveCounterCostDistribution { distribution },
        InteractionProgress {
            selected: assignments.len().min(u32::MAX as usize) as u32,
            minimum: projection.total,
            maximum: Some(projection.total),
            // The aggregate is an `i32` progress value; a `u32` counter total
            // past `i32::MAX` saturates instead of wrapping negative.
            aggregate: Some(crate::game::arithmetic::u32_to_i32_saturating(total)),
            confirmable: true,
        },
    ))
}

fn action_advances_interaction(
    state: &GameState,
    actor: PlayerId,
    semantic_owner: PlayerId,
    interaction_id: &InteractionId,
    action: &GameAction,
) -> bool {
    if is_escape_action(action) {
        return false;
    }
    let mut projected = state.clone();
    apply_interaction_for_simulation(&mut projected, actor, semantic_owner, action.clone()).is_ok()
        && !projected
            .active_interaction_slots
            .iter()
            .any(|slot| slot.interaction_id == *interaction_id)
}

fn selection_completion_response(
    state: &GameState,
    waiting_for: &WaitingFor,
    interaction_id: &InteractionId,
    selection: &SelectionProjection,
) -> Option<InteractionResponse> {
    let selected = match &selection.constraint {
        SelectionConstraint::Count { min, .. } => {
            let required = usize::try_from(*min).ok()?;
            let mut seen = HashSet::with_capacity(required.min(selection.object_ids.len()));
            let selected: Vec<_> = selection
                .object_ids
                .iter()
                .copied()
                .filter(|object_id| seen.insert(*object_id))
                .take(required)
                .collect();
            (selected.len() == required).then_some(selected)?
        }
        SelectionConstraint::Aggregate {
            function: InteractionAggregateFunction::Sum,
            property: InteractionObjectProperty::Power,
            comparator: AggregateComparator::AtLeast,
            amount,
        } if matches!(waiting_for, WaitingFor::WardSacrificeChoice { .. }) => {
            crate::ai_support::power_threshold_witness(state, &selection.object_ids, *amount)?
        }
        SelectionConstraint::Aggregate { .. }
        | SelectionConstraint::EngineValidatedCount { .. } => return None,
    };
    let choice_ids = selected
        .iter()
        .map(|object_id| {
            selection
                .object_ids
                .iter()
                .position(|candidate| candidate == object_id)
                .map(|index| interaction_choice_id(interaction_id, 's', index))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(InteractionResponse::Select { choice_ids })
}

fn counter_assignment_completion_response(
    interaction_id: &InteractionId,
    projection: &CounterDistributionProjection,
) -> Option<InteractionResponse> {
    let mut remaining = projection.total;
    let mut assignments = Vec::new();
    for (index, candidate) in projection.candidates.iter().enumerate() {
        let amount = remaining.min(candidate.available);
        remaining -= amount;
        if amount > 0 {
            assignments.push(AmountAssignment {
                choice_id: interaction_choice_id(interaction_id, 'a', index),
                amount,
            });
        }
    }
    (remaining == 0).then_some(InteractionResponse::AssignAmounts { assignments })
}

fn schema_witness_availability(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    viewer: PlayerId,
    semantic_owner: PlayerId,
    interaction_id: &InteractionId,
    response: Option<InteractionResponse>,
) -> InteractionAvailability {
    let Some(response) = response else {
        return InteractionAvailability::InputRequired;
    };
    let authorized_owner = slot_for_submission(authoritative_state, viewer, interaction_id)
        .ok()
        .map(|slot| PlayerId(slot.semantic_owner));
    if authorized_owner != Some(semantic_owner) {
        return InteractionAvailability::InputRequired;
    }
    let Ok((action, _)) = materialize_response(
        authoritative_state,
        filtered_state,
        interaction_id,
        &response,
        crate::game::engine::ShortcutEvidence::Measured,
    ) else {
        return InteractionAvailability::InputRequired;
    };
    if action_advances_interaction(
        authoritative_state,
        viewer,
        semantic_owner,
        interaction_id,
        &action,
    ) {
        InteractionAvailability::ProgressAvailable {
            witness: InteractionSubmission {
                interaction_id: interaction_id.clone(),
                response,
            },
        }
    } else {
        InteractionAvailability::InputRequired
    }
}

fn availability_for_candidates(
    candidates: &[CandidateAction],
    only_escape: bool,
    interaction_id: &InteractionId,
    witness: Option<InteractionResponse>,
) -> InteractionAvailability {
    if only_escape {
        InteractionAvailability::EscapeOnly {
            reason: InteractionReasonCode::CancelOnly,
        }
    } else if let Some(witness) = witness {
        InteractionAvailability::ProgressAvailable {
            witness: InteractionSubmission {
                interaction_id: interaction_id.clone(),
                response: witness,
            },
        }
    } else if candidates.is_empty() {
        InteractionAvailability::Stuck {
            reason: InteractionReasonCode::NoLegalResponse,
        }
    } else {
        InteractionAvailability::Stuck {
            reason: InteractionReasonCode::ConstraintUnsatisfied,
        }
    }
}

fn payload_too_large_opportunity(
    interaction_id: &InteractionId,
) -> (InteractionOpportunity, InteractionAvailability) {
    (
        InteractionOpportunity {
            interaction_id: interaction_id.clone(),
            response: InteractionOpportunityResponse::ExactChoices {
                choices: Vec::new(),
            },
            surfaces: vec![InteractionPresentationSurface::Summary {
                code: InteractionSummaryCode::Decision,
            }],
            progress: InteractionProgress::default(),
        },
        InteractionAvailability::Unsupported {
            reason: InteractionReasonCode::PayloadTooLarge,
        },
    )
}

fn opportunity_for_slot(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    viewer: PlayerId,
    slot: &ActiveInteractionSlot,
) -> (InteractionOpportunity, InteractionAvailability) {
    let semantic_owner = PlayerId(slot.semantic_owner);
    match human_response_model(&filtered_state.waiting_for, semantic_owner) {
        HumanResponseModel::Terminal => payload_too_large_opportunity(&slot.interaction_id),
        HumanResponseModel::TriggerOrder => {
            let projection = match trigger_order_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("trigger-order model requires trigger projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let count = projection.count.min(u32::MAX as usize) as u32;
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Sequence {
                            min: count,
                            max: count,
                            unique: true,
                            include_all: true,
                            engine_validated: false,
                            escape: None,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: trigger_order_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: vec![InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: count,
                        maximum: Some(count),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::CoinKeepGroups => {
            let projection = match coin_keep_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("coin-keep model requires coin-keep projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let required = projection.groups.len() as u32;
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::GroupedSequence {
                            groups: projection.groups.clone(),
                            unique: true,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: coin_keep_choices(&slot.interaction_id, &projection),
                    },
                    surfaces: vec![InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: required,
                        maximum: Some(required),
                        aggregate: None,
                        confirmable: required == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::DieIgnoreSequence => {
            let projection = match die_ignore_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("die-ignore model requires die-ignore projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let pick_count = projection.pick_count as u32;
            let selectable_count = projection.selectable_indices.len();
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Sequence {
                            min: pick_count,
                            max: pick_count,
                            unique: true,
                            include_all: projection.pick_count == selectable_count,
                            engine_validated: false,
                            escape: None,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: die_ignore_choices(&slot.interaction_id, &projection),
                    },
                    surfaces: vec![InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: pick_count,
                        maximum: Some(pick_count),
                        aggregate: None,
                        confirmable: pick_count == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::TargetSequence => {
            let projection = match target_sequence_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("target-sequence model requires target projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let min = projection.min.min(u32::MAX as usize) as u32;
            let max = projection.max.min(u32::MAX as usize) as u32;
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Sequence {
                            min,
                            max,
                            unique: projection.unique,
                            include_all: projection.min == projection.candidates.len()
                                && projection.max == projection.candidates.len(),
                            engine_validated: false,
                            escape: None,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: target_sequence_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: vec![
                        InteractionPresentationSurface::Summary {
                            code: InteractionSummaryCode::Decision,
                        },
                        // CR 115.1: the opportunity-level label for what this
                        // announcement will do to whatever is chosen. The
                        // per-candidate identity surfaces are emitted by
                        // `target_sequence_choices`; what was missing here was
                        // the intent, so a consumer could not tell a kill spell
                        // from a pump spell.
                        InteractionPresentationSurface::Selection {
                            intent: projection.intent,
                            constraint: SelectionConstraint::Count { min, max },
                            confirm: ConfirmSemantics::Explicit,
                        },
                    ],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: min,
                        maximum: Some(max),
                        aggregate: None,
                        confirmable: min == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::CategorySelection => {
            let projection = match category_selection_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("category model requires category projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let required = projection.groups.iter().map(|group| group.min).sum();
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::GroupedSequence {
                            groups: projection.groups.clone(),
                            unique: true,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: category_selection_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    })
                    .chain(object_surface(
                        filtered_state,
                        projection.source_id,
                        InteractionRoleCode::Source,
                    ))
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: required,
                        maximum: Some(required),
                        aggregate: None,
                        confirmable: required == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::CombatRelations(expected_action) => {
            let projection =
                match combat_relation_projection(&filtered_state.waiting_for, expected_action) {
                    Ok(Some(projection)) => projection,
                    Ok(None) => unreachable!("combat model requires combat projection"),
                    Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
                };
            let maximum = projection.max.min(u32::MAX as usize) as u32;
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Relations {
                            edges: combat_relation_constraints(&slot.interaction_id, &projection),
                            min: 0,
                            max: maximum,
                            source_constraint: match projection.action {
                                CombatRelationAction::Attackers => {
                                    InteractionRelationSourceConstraint::AtMostOne
                                }
                                CombatRelationAction::Blockers => {
                                    InteractionRelationSourceConstraint::EngineValidated
                                }
                            },
                            allow_groups: projection.action == CombatRelationAction::Attackers,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: combat_relation_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: vec![InteractionPresentationSurface::Selection {
                        intent: match projection.action {
                            CombatRelationAction::Attackers => InteractionIntentCode::Attack,
                            CombatRelationAction::Blockers => InteractionIntentCode::Block,
                        },
                        constraint: SelectionConstraint::EngineValidatedCount {
                            min: 0,
                            max: maximum,
                        },
                        confirm: ConfirmSemantics::Explicit,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: 0,
                        maximum: Some(maximum),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::ManaGroups(expected_action) => {
            let projection = match mana_group_projection(
                &filtered_state.waiting_for,
                expected_action,
                filtered_state.pending_cast.as_deref(),
            ) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("mana model requires mana projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let required = projection.groups.iter().map(|group| group.min).sum();
            let escape = projection
                .allow_cancel
                .then(|| interaction_choice_id(&slot.interaction_id, 'e', 0));
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::ManaGroups {
                            groups: projection.groups.clone(),
                            max_batch: projection.max_batch,
                            escape,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: mana_group_choices(&slot.interaction_id, &projection),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    })
                    .chain(projection.source_id.and_then(|source_id| {
                        object_surface(filtered_state, source_id, InteractionRoleCode::Source)
                    }))
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: required,
                        maximum: Some(required),
                        aggregate: None,
                        confirmable: required == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::ModeSequence => {
            let projection = match mode_sequence_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("mode model requires mode projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let min = projection.min.min(u32::MAX as usize) as u32;
            let max = projection.max.min(u32::MAX as usize) as u32;
            let escape = projection
                .allow_cancel
                .then(|| interaction_choice_id(&slot.interaction_id, 'e', 0));
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Sequence {
                            min,
                            max,
                            unique: projection.unique,
                            include_all: false,
                            engine_validated: true,
                            escape,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: mode_sequence_choices(&slot.interaction_id, &projection),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    })
                    .chain(object_surface(
                        filtered_state,
                        projection.source_id,
                        InteractionRoleCode::Source,
                    ))
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: min,
                        maximum: Some(max),
                        aggregate: None,
                        confirmable: min == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::OutsideSelection => {
            let projection = match outside_selection_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("outside-game model requires outside-game projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let min = projection.min.min(u32::MAX as usize) as u32;
            let max = projection.max.min(u32::MAX as usize) as u32;
            // CR 608.2c: Constrained outside-game prompts require engine-side
            // set validation (e.g., "with different names"), so emit
            // `EngineValidatedCount` consistently on BOTH `response` and `surfaces`.
            let selection_constraint = match projection.constraint {
                SearchSelectionConstraint::None => SelectionConstraint::Count { min, max },
                SearchSelectionConstraint::SharesQualities { .. }
                | SearchSelectionConstraint::TotalManaValue { .. }
                | SearchSelectionConstraint::MatchEachFilter { .. } => {
                    SelectionConstraint::EngineValidatedCount { min, max }
                }
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Select {
                            constraint: selection_constraint.clone(),
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: outside_selection_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Selection {
                        intent: InteractionIntentCode::Choose,
                        constraint: selection_constraint,
                        confirm: ConfirmSemantics::Explicit,
                    })
                    .chain(object_surface(
                        filtered_state,
                        projection.source_id,
                        InteractionRoleCode::Source,
                    ))
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: min,
                        maximum: Some(max),
                        aggregate: None,
                        confirmable: min == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::TextChoice => {
            let projection =
                match text_choice_projection(&filtered_state.waiting_for, filtered_state) {
                    Ok(Some(projection)) => projection,
                    Ok(None) => unreachable!("text model requires text projection"),
                    Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
                };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Text {
                            allow_arbitrary: projection.allow_arbitrary,
                            count: projection.count,
                            max_len: MAX_INTERACTION_STRING_LEN as u32,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: text_choice_suggestions(&slot.interaction_id, &projection),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    })
                    .chain(projection.source_name.as_ref().map(|source_name| {
                        InteractionPresentationSurface::Value {
                            role: InteractionRoleCode::Source,
                            index: None,
                            value: source_name.clone(),
                        }
                    }))
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.count,
                        maximum: Some(projection.count),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::ShortcutReply => {
            let projection = shortcut_reply_projection(&filtered_state.waiting_for)
                .expect("shortcut-reply model requires reply projection");
            // CR 733.2b: the proposal the responder is being asked to accept or shorten, decoded
            // from the SAME already-redacted waiting-for state the shorten window is read from.
            // Decoded HERE rather than carried on `ShortcutReplyProjection`: that struct is
            // `Copy` and is also read by `materialize_response` on every INBOUND reply, which
            // wants none of this.
            let (points, candidates, declared) =
                match declared_shortcut_projection(&filtered_state.waiting_for) {
                    Some(sequence) => (
                        loop_shortcut_points(&slot.interaction_id, &sequence.projection),
                        loop_shortcut_choices(
                            &slot.interaction_id,
                            &sequence.projection,
                            filtered_state,
                        ),
                        declared_sequence_preview(&slot.interaction_id, &sequence),
                    ),
                    None => (Vec::new(), Vec::new(), None),
                };
            // CR 601.2c: the element and the group of the announced-target decision it
            // partitions leave the producer as one value, so no reader has to infer either from
            // the other's presence.
            let (declared, allocation_group) = declared.unzip();
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::ShortcutReply {
                            min_iteration: projection.min_iteration,
                            max_iteration: projection.max_iteration,
                            points,
                            declared,
                            allocation_group,
                            outcome: shortcut_reply_outcome(&filtered_state.waiting_for),
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates,
                    },
                    surfaces: vec![
                        InteractionPresentationSurface::ShortcutResponse {
                            response: InteractionShortcutResponseCode::Accept,
                        },
                        InteractionPresentationSurface::ShortcutResponse {
                            response: InteractionShortcutResponseCode::Shorten,
                        },
                        InteractionPresentationSurface::Amount {
                            min: projection.min_iteration,
                            max: projection.max_iteration,
                            total: None,
                        },
                    ],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: 1,
                        maximum: Some(1),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::DirectChoices => {
            let projection = match direct_choice_projection(
                &filtered_state.waiting_for,
                filtered_state,
                authoritative_state,
                semantic_owner,
            ) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("direct-choice model requires direct projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::ExactChoices {
                        choices: direct_choices(&slot.interaction_id, &projection, filtered_state),
                    },
                    surfaces: vec![InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: 1,
                        maximum: Some(1),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::LibraryTopArrangement => {
            let WaitingFor::LibraryTopArrangement { sets, .. } = &filtered_state.waiting_for else {
                unreachable!()
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::LibraryTopArrangement {
                            sets: sets
                                .iter()
                                .map(|set| InteractionLibraryTopSet {
                                    holder: set.holder.0,
                                    cards: set.cards.iter().map(|id| id.0).collect(),
                                })
                                .collect(),
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: Vec::new(),
                    },
                    surfaces: Vec::new(),
                    progress: InteractionProgress {
                        confirmable: true,
                        ..InteractionProgress::default()
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::SideboardPartition => {
            let projection = match sideboard_projection(
                &filtered_state.waiting_for,
                filtered_state,
                semantic_owner,
            ) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("sideboard model requires sideboard projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::DeckPartition {
                            min_main_total: projection.min_main_total,
                            max_main_total: projection.max_main_total,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: sideboard_choices(&slot.interaction_id, &projection),
                    },
                    // `total` carries an *exact* required aggregate; CR 100.5
                    // leaves the main-deck size a range, so there is none to
                    // assert and `min`/`max` carry the whole constraint. Same
                    // encoding the range-valued shortcut surface uses.
                    surfaces: vec![InteractionPresentationSurface::Amount {
                        min: projection.min_main_total,
                        max: projection.max_main_total,
                        total: None,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.min_main_total,
                        maximum: Some(projection.max_main_total),
                        aggregate: Some(0),
                        confirmable: projection.min_main_total == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::NumberRange(expected_action) => {
            let projection = number_projection(&filtered_state.waiting_for)
                .filter(|projection| projection.action == expected_action)
                .expect("number model requires a matching projection");
            let availability = schema_witness_availability(
                authoritative_state,
                filtered_state,
                viewer,
                semantic_owner,
                &slot.interaction_id,
                Some(InteractionResponse::Number {
                    value: projection.min,
                }),
            );
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Number {
                            min: projection.min,
                            max: projection.max,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: number_alternative(filtered_state, &slot.interaction_id)
                            .map(|(choice, _)| choice)
                            .into_iter()
                            .collect(),
                    },
                    surfaces: vec![
                        InteractionPresentationSurface::Summary {
                            code: InteractionSummaryCode::Decision,
                        },
                        InteractionPresentationSurface::Amount {
                            min: projection.min,
                            max: projection.max,
                            total: None,
                        },
                    ],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.min,
                        maximum: Some(projection.max),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                availability,
            )
        }
        HumanResponseModel::LoopShortcut => {
            let projection = match loop_shortcut_projection(&filtered_state.waiting_for) {
                Ok(projection) => projection,
                Err(reason) => {
                    return (
                        InteractionOpportunity {
                            interaction_id: slot.interaction_id.clone(),
                            response: InteractionOpportunityResponse::ExactChoices {
                                choices: Vec::new(),
                            },
                            surfaces: vec![InteractionPresentationSurface::Summary {
                                code: InteractionSummaryCode::Decision,
                            }],
                            progress: InteractionProgress::default(),
                        },
                        InteractionAvailability::Unsupported { reason },
                    );
                }
            };
            // CR 733.2a: the viewer's state carries no statement, so it is read from the offer.
            let WaitingFor::LoopShortcut { certificate, .. } = &authoritative_state.waiting_for
            else {
                unreachable!("loop-shortcut model matched the wrong authoritative waiting state")
            };
            let objects = &certificate.period_objects;
            let candidates =
                loop_shortcut_choices(&slot.interaction_id, &projection, filtered_state);
            let points = loop_shortcut_points(&slot.interaction_id, &projection);
            // AFTER the point projection, deliberately: the allocation speaks the very
            // choice ids that loop runs over.
            let preview = loop_shortcut_preview(&slot.interaction_id, &projection);
            let period = loop_shortcut_period(
                filtered_state,
                objects,
                loop_shortcut_net_change(&projection, objects, &preview),
            );
            let pin_minimum = projection
                .points
                .iter()
                .filter(|point| !point.read_only)
                .map(|point| point.min)
                .sum::<u32>();
            let pin_maximum = projection
                .points
                .iter()
                .filter(|point| !point.read_only)
                .map(|point| point.max)
                .sum::<u32>();
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Shortcut {
                            count: projection.count,
                            points,
                            allow_decline: true,
                            preview,
                            outcome: projection.outcome,
                            period,
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates,
                    },
                    surfaces: vec![InteractionPresentationSurface::Summary {
                        code: InteractionSummaryCode::Decision,
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: 1 + pin_minimum,
                        maximum: Some(1 + pin_maximum),
                        aggregate: None,
                        confirmable: false,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::AssignAmounts => {
            let projection = match counter_distribution_projection(
                &filtered_state.waiting_for,
                filtered_state,
            ) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("amount model requires amount projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let availability = schema_witness_availability(
                authoritative_state,
                filtered_state,
                viewer,
                semantic_owner,
                &slot.interaction_id,
                counter_assignment_completion_response(&slot.interaction_id, &projection),
            );
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::AssignAmounts {
                            min_total: projection.total,
                            max_total: projection.total,
                            exact_total: Some(projection.total),
                            decline_choice: None,
                        },
                        candidates: counter_assignment_choices(
                            &slot.interaction_id,
                            &projection,
                            filtered_state,
                        ),
                    },
                    surfaces: vec![InteractionPresentationSurface::Amount {
                        min: projection.total,
                        max: projection.total,
                        total: Some(projection.total),
                    }],
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.total,
                        maximum: Some(projection.total),
                        aggregate: Some(0),
                        confirmable: false,
                    },
                },
                availability,
            )
        }
        HumanResponseModel::AmountAssignments => {
            let projection = match amount_assignment_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("amount model requires amount projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let source = match &filtered_state.waiting_for {
                WaitingFor::AssignBlockerDamage { blocker_id, .. }
                | WaitingFor::MoveCountersDistribution {
                    source_id: blocker_id,
                    ..
                } => object_surface(filtered_state, *blocker_id, InteractionRoleCode::Source),
                WaitingFor::DistributeAmong { .. } | WaitingFor::RemoveCountersChoice { .. } => {
                    None
                }
                _ => unreachable!("amount model matched the wrong waiting state"),
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::AssignAmounts {
                            min_total: projection.min_total,
                            max_total: projection.max_total,
                            exact_total: projection.exact_total,
                            decline_choice: amount_assignment_decline_choice(
                                &slot.interaction_id,
                                projection.action,
                            ),
                        },
                        candidates: amount_assignment_choices(
                            &slot.interaction_id,
                            &projection.candidates,
                            projection.exact_total,
                            filtered_state,
                        ),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Amount {
                        min: projection.min_total,
                        max: projection.max_total,
                        total: projection.exact_total,
                    })
                    .chain(source)
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.min_total,
                        maximum: Some(projection.max_total),
                        aggregate: Some(0),
                        confirmable: projection.min_total == 0,
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::DamageAssignments => {
            let projection = match damage_assignment_projection(&filtered_state.waiting_for) {
                Ok(Some(projection)) => projection,
                Ok(None) => unreachable!("damage model requires damage projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let source = match filtered_state.waiting_for {
                WaitingFor::AssignCombatDamage { attacker_id, .. } => {
                    object_surface(filtered_state, attacker_id, InteractionRoleCode::Source)
                }
                _ => unreachable!("damage model matched the wrong waiting state"),
            };
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::AssignDamage {
                            total: projection.total,
                            modes: projection.modes.clone(),
                            confirm: ConfirmSemantics::Explicit,
                        },
                        candidates: amount_assignment_choices(
                            &slot.interaction_id,
                            &projection.candidates,
                            Some(projection.total),
                            filtered_state,
                        ),
                    },
                    surfaces: std::iter::once(InteractionPresentationSurface::Amount {
                        min: projection.total,
                        max: projection.total,
                        total: Some(projection.total),
                    })
                    .chain(source)
                    .collect(),
                    progress: InteractionProgress {
                        selected: 0,
                        minimum: projection.total,
                        maximum: Some(projection.total),
                        aggregate: Some(0),
                        confirmable: projection.total == 0
                            && projection
                                .modes
                                .contains(&InteractionDamageAssignmentMode::Normal),
                    },
                },
                InteractionAvailability::InputRequired,
            )
        }
        HumanResponseModel::Select => {
            let selection = match selection_projection(
                &filtered_state.waiting_for,
                filtered_state,
                semantic_owner,
            ) {
                Ok(Some(selection)) => selection,
                Ok(None) => unreachable!("selection model requires selection projection"),
                Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
            };
            let progress =
                selection_progress(&selection, &[], &filtered_state.waiting_for, filtered_state);
            let availability = schema_witness_availability(
                authoritative_state,
                filtered_state,
                viewer,
                semantic_owner,
                &slot.interaction_id,
                selection_completion_response(
                    filtered_state,
                    &filtered_state.waiting_for,
                    &slot.interaction_id,
                    &selection,
                ),
            );
            (
                InteractionOpportunity {
                    interaction_id: slot.interaction_id.clone(),
                    response: InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Select {
                            constraint: selection.constraint.clone(),
                            confirm: selection.confirm,
                        },
                        candidates: selection_choices(
                            &slot.interaction_id,
                            &selection,
                            filtered_state,
                        ),
                    },
                    surfaces: vec![
                        InteractionPresentationSurface::Summary {
                            code: InteractionSummaryCode::Decision,
                        },
                        InteractionPresentationSurface::Selection {
                            intent: selection.intent,
                            constraint: selection.constraint,
                            confirm: selection.confirm,
                        },
                    ]
                    .into_iter()
                    .chain(selection.source_id.and_then(|source| {
                        object_surface(filtered_state, source, InteractionRoleCode::Source)
                    }))
                    .collect(),
                    progress,
                },
                availability,
            )
        }
        HumanResponseModel::ExactCandidates(AuditedExactCandidates) => {
            let candidates =
                match actor_candidates(authoritative_state, PlayerId(slot.semantic_owner)) {
                    Ok(candidates) => candidates,
                    Err(_) => return payload_too_large_opportunity(&slot.interaction_id),
                };
            let choices = exact_choices(&slot.interaction_id, &candidates, filtered_state);
            let opportunity = InteractionOpportunity {
                interaction_id: slot.interaction_id.clone(),
                response: InteractionOpportunityResponse::ExactChoices { choices },
                surfaces: vec![InteractionPresentationSurface::Summary {
                    code: InteractionSummaryCode::Decision,
                }],
                progress: InteractionProgress::default(),
            };
            if bound_outbound_opportunity(&opportunity).is_err() {
                return payload_too_large_opportunity(&slot.interaction_id);
            }
            let progress_candidate = candidates.iter().find(|candidate| {
                action_advances_interaction(
                    authoritative_state,
                    viewer,
                    PlayerId(slot.semantic_owner),
                    &slot.interaction_id,
                    &candidate.action,
                )
            });
            let only_escape = !candidates.is_empty()
                && candidates
                    .iter()
                    .all(|candidate| is_escape_action(&candidate.action));
            let witness = progress_candidate.and_then(|candidate| {
                candidates
                    .iter()
                    .position(|item| item.action == candidate.action)
                    .map(|index| InteractionResponse::Choose {
                        choice_id: exact_choice_id(
                            &slot.interaction_id,
                            index,
                            &candidate.action,
                            authoritative_state,
                        ),
                    })
            });
            let availability = availability_for_candidates(
                &candidates,
                only_escape,
                &slot.interaction_id,
                witness,
            );
            (opportunity, availability)
        }
    }
}

/// Build an actor-scoped, viewer-safe interaction projection. Authorization and
/// capability identity are read only from `authoritative_state`; every object,
/// card, zone, and presentation surface is read only from `filtered_state`.
pub fn derive_viewer_interaction(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    viewer: PlayerId,
) -> ViewerInteraction {
    debug_assert_interaction_consistency(authoritative_state);
    // Membership follows visibility, so it is built before any authorization,
    // session or bounding gate and carried by every projection below. Overflow
    // is a value here, not a silently emptied map: the finalizer is the only
    // place allowed to decide what an unbounded projection becomes.
    let attachment_views = attachment_views_for_viewer(filtered_state);
    let authorized_submitters = interaction_authorized_submitters(authoritative_state);
    // CR 724.5: what the viewer's `CancelAutoPass` would withdraw, from the
    // authoritative state (the viewer's filtered state carries only its own entry).
    let pass_turn_cancel_seats: Vec<u8> =
        crate::game::priority::pass_turn_cancel_seats(authoritative_state, viewer)
            .into_iter()
            .map(|seat| seat.0)
            .collect();
    let can_submit = authorized_submitters.contains(&viewer);
    let kind = waiting_for_kind(&authoritative_state.waiting_for);
    if kind.terminal {
        return finalize_viewer_interaction(
            ViewerInteraction {
                waiting_for_kind: kind,
                authorized_submitters: Vec::new(),
                can_submit: false,
                auto_pass_recommended: false,
                pass_turn_response_to: None,
                pass_turn_cancel_seats: pass_turn_cancel_seats.clone(),
                interaction_ids: Vec::new(),
                opportunities: Vec::new(),
                attachment_fans: BTreeMap::new(),
                attachment_views: BTreeMap::new(),
                availability: InteractionAvailability::Terminal {
                    outcome: InteractionOutcomeCode::Terminal,
                },
            },
            attachment_views.clone(),
        );
    }
    if !can_submit {
        return finalize_viewer_interaction(
            ViewerInteraction {
                // CR 708.5: a turn-up announcement is private, so its kind is too.
                // Derived from the authoritative wait: a caller may pass it as the filtered one.
                waiting_for_kind: match &authoritative_state.waiting_for {
                    wait @ WaitingFor::PayAmountChoice { player, .. }
                        if wait.is_turn_face_up_announcement() =>
                    {
                        waiting_for_kind(&WaitingFor::Priority { player: *player })
                    }
                    _ => kind,
                },
                authorized_submitters: authorized_submitters
                    .into_iter()
                    .map(|player| player.0)
                    .collect(),
                can_submit: false,
                auto_pass_recommended: false,
                pass_turn_response_to: None,
                pass_turn_cancel_seats: pass_turn_cancel_seats.clone(),
                interaction_ids: Vec::new(),
                opportunities: Vec::new(),
                attachment_fans: BTreeMap::new(),
                attachment_views: BTreeMap::new(),
                availability: InteractionAvailability::Waiting,
            },
            attachment_views.clone(),
        );
    }
    if authoritative_state
        .interaction_session_id
        .as_ref()
        .is_none_or(|session| !interaction_session_is_valid(session))
    {
        return finalize_viewer_interaction(
            ViewerInteraction {
                waiting_for_kind: kind,
                authorized_submitters: authorized_submitters
                    .into_iter()
                    .map(|player| player.0)
                    .collect(),
                can_submit: true,
                auto_pass_recommended: false,
                pass_turn_response_to: None,
                pass_turn_cancel_seats: pass_turn_cancel_seats.clone(),
                interaction_ids: Vec::new(),
                opportunities: Vec::new(),
                attachment_fans: BTreeMap::new(),
                attachment_views: BTreeMap::new(),
                availability: InteractionAvailability::Unsupported {
                    reason: InteractionReasonCode::AuthorityUnbound,
                },
            },
            attachment_views.clone(),
        );
    }
    if !interaction_serial_is_valid(&authoritative_state.next_interaction_serial) {
        return finalize_viewer_interaction(
            ViewerInteraction {
                waiting_for_kind: kind,
                authorized_submitters: authorized_submitters
                    .into_iter()
                    .map(|player| player.0)
                    .collect(),
                can_submit: true,
                auto_pass_recommended: false,
                pass_turn_response_to: None,
                pass_turn_cancel_seats: pass_turn_cancel_seats.clone(),
                interaction_ids: Vec::new(),
                opportunities: Vec::new(),
                attachment_fans: BTreeMap::new(),
                attachment_views: BTreeMap::new(),
                availability: InteractionAvailability::Unsupported {
                    reason: InteractionReasonCode::InvalidAuthorityState,
                },
            },
            attachment_views.clone(),
        );
    }

    let slots: Vec<_> = authoritative_state
        .active_interaction_slots
        .iter()
        .filter(|slot| {
            interaction_submitter_for_owner(authoritative_state, PlayerId(slot.semantic_owner))
                == viewer
        })
        .collect();
    if slots.len() > MAX_INTERACTION_LIST_LEN {
        return finalize_viewer_interaction(
            ViewerInteraction {
                waiting_for_kind: kind,
                authorized_submitters: authorized_submitters
                    .into_iter()
                    .map(|player| player.0)
                    .collect(),
                can_submit: true,
                auto_pass_recommended: false,
                pass_turn_response_to: None,
                pass_turn_cancel_seats: pass_turn_cancel_seats.clone(),
                interaction_ids: Vec::new(),
                opportunities: Vec::new(),
                attachment_fans: BTreeMap::new(),
                attachment_views: BTreeMap::new(),
                availability: InteractionAvailability::Unsupported {
                    reason: InteractionReasonCode::PayloadTooLarge,
                },
            },
            attachment_views.clone(),
        );
    }
    // The decision's own identity travels outside the bounded opportunity list, so the
    // aggregate budget in `finalize_viewer_interaction` cannot take it away.
    let interaction_ids: Vec<InteractionId> = slots
        .iter()
        .map(|slot| slot.interaction_id.clone())
        .collect();
    let mut opportunities = Vec::with_capacity(slots.len());
    let mut attachment_fans = BTreeMap::new();
    let mut first_progress = None;
    let mut first_fallback = None;
    let default_availability = InteractionAvailability::Stuck {
        reason: InteractionReasonCode::NoLegalResponse,
    };
    for slot in slots {
        let (mut opportunity, mut slot_availability) =
            opportunity_for_slot(authoritative_state, filtered_state, viewer, slot);
        let opportunity_is_bounded = bound_outbound_opportunity(&opportunity).is_ok();
        if !opportunity_is_bounded {
            (opportunity, slot_availability) = payload_too_large_opportunity(&slot.interaction_id);
        }
        if opportunity_is_bounded
            && !matches!(
                slot_availability,
                InteractionAvailability::Unsupported { .. }
            )
        {
            attachment_fans.extend(attachment_fans_for_slot(
                authoritative_state,
                filtered_state,
                slot,
            ));
        }
        if matches!(
            slot_availability,
            InteractionAvailability::ProgressAvailable { .. }
        ) {
            if first_progress.is_none() {
                first_progress = Some(slot_availability);
            }
        } else if first_fallback.is_none() {
            first_fallback = Some(slot_availability);
        }
        opportunities.push(opportunity);
    }
    let availability = first_progress
        .or(first_fallback)
        .unwrap_or(default_availability);
    let attachment_views = attachment_views.map(|mut views| {
        bind_attachment_view_submissions(&mut views, &attachment_fans);
        views
    });
    // CR 117.3d: the recommendation and the object a reaction-aware Pass turn
    // is held for come from one evaluation of the authoritative state.
    let (auto_pass_recommended, pass_turn_response_to) =
        crate::ai_support::viewer_pass_recommendation_with_reason(
            authoritative_state,
            viewer,
            None,
        );
    finalize_viewer_interaction(
        ViewerInteraction {
            waiting_for_kind: kind,
            authorized_submitters: authorized_submitters
                .into_iter()
                .map(|player| player.0)
                .collect(),
            can_submit: true,
            auto_pass_recommended,
            pass_turn_response_to: pass_turn_response_to.map(|id| id.0),
            pass_turn_cancel_seats,
            interaction_ids,
            opportunities,
            attachment_fans,
            attachment_views: BTreeMap::new(),
            availability,
        },
        attachment_views,
    )
}

/// The single exit of [`derive_viewer_interaction`]: every projection the engine
/// hands outward — terminal, unauthorized, unbound-authority, invalid-serial,
/// oversized-slot and the derived one alike — leaves through here, so one
/// aggregate budget governs the whole payload but a shortcut's statement, which
/// `bound_shortcut_period` bounds alone. Membership is built before the
/// authorization and session gates, so an early return carries just as much of
/// it as the derived path does; charging it only on the derived path would leave
/// the other five able to serialize an unbounded attachment tree.
///
/// Failing the budget fails closed: the unbounded lists are dropped and the
/// availability states why, rather than shipping a truncated payload that reads
/// as an authoritative "nothing is attached".
///
/// `attachment_views` arrives as the projection or as the reason it could not be
/// produced within the bound, and is installed here rather than by the caller.
/// A membership map that overflowed inside its own derivation is therefore just
/// as visible to this gate as one that overflows the aggregate: both reach the
/// same fail-closed answer, and neither can leave as a plausible empty map.
fn finalize_viewer_interaction(
    mut view: ViewerInteraction,
    attachment_views: Result<BTreeMap<u64, InteractionAttachmentView>, InteractionReasonCode>,
) -> ViewerInteraction {
    let bounded = attachment_views.and_then(|views| {
        view.attachment_views = views;
        bound_outbound_view(&view)
    });
    if let Err(reason) = bounded {
        view.opportunities.clear();
        view.attachment_fans.clear();
        view.attachment_views.clear();
        view.availability = InteractionAvailability::Unsupported { reason };
    }
    view
}

/// Build attachment affordances from typed decision provenance. The host
/// back-link and child forward-link must agree; this avoids surfacing stale
/// relationship data or indirect descendants.
fn attachment_fans_for_slot(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    slot: &ActiveInteractionSlot,
) -> BTreeMap<u64, InteractionAttachmentFan> {
    let semantic_owner = PlayerId(slot.semantic_owner);
    let model = human_response_model(&filtered_state.waiting_for, semantic_owner);
    // A fan pick submits ONE choice as the decision's entire answer, so a
    // multi-pick decision publishes no fan pick; its attached candidates stay
    // on the normal interaction surface, where the player keeps choosing.
    let object_choices = match model {
        HumanResponseModel::TargetSequence => {
            target_sequence_projection(&filtered_state.waiting_for)
                .ok()
                .flatten()
                .filter(TargetSequenceProjection::admits_single_pick)
                .into_iter()
                .flat_map(|projection| {
                    projection
                        .candidates
                        .into_iter()
                        .enumerate()
                        .filter_map(|(index, target)| match target {
                            TargetRef::Object(object_id) => Some((
                                object_id,
                                interaction_choice_id(&slot.interaction_id, 't', index),
                            )),
                            TargetRef::Player(_) => None,
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        }
        HumanResponseModel::Select => {
            selection_projection(&filtered_state.waiting_for, filtered_state, semantic_owner)
                .ok()
                .flatten()
                .filter(SelectionProjection::admits_single_pick)
                .into_iter()
                .flat_map(|projection| {
                    projection
                        .object_ids
                        .into_iter()
                        .enumerate()
                        .map(|(index, object_id)| {
                            (
                                object_id,
                                interaction_choice_id(&slot.interaction_id, 's', index),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        }
        HumanResponseModel::ExactCandidates(AuditedExactCandidates) => {
            actor_candidates(authoritative_state, semantic_owner)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .filter_map(|(index, candidate)| {
                    candidate.action.source_object().map(|object_id| {
                        (
                            object_id,
                            exact_choice_id(
                                &slot.interaction_id,
                                index,
                                &candidate.action,
                                authoritative_state,
                            ),
                        )
                    })
                })
                .collect()
        }
        HumanResponseModel::Terminal
        | HumanResponseModel::AssignAmounts
        | HumanResponseModel::AmountAssignments
        | HumanResponseModel::DamageAssignments
        | HumanResponseModel::TriggerOrder
        | HumanResponseModel::CoinKeepGroups
        | HumanResponseModel::DieIgnoreSequence
        | HumanResponseModel::CategorySelection
        | HumanResponseModel::CombatRelations(_)
        | HumanResponseModel::ManaGroups(_)
        | HumanResponseModel::ModeSequence
        | HumanResponseModel::OutsideSelection
        | HumanResponseModel::TextChoice
        | HumanResponseModel::ShortcutReply
        | HumanResponseModel::DirectChoices
        | HumanResponseModel::LibraryTopArrangement
        | HumanResponseModel::SideboardPartition
        | HumanResponseModel::NumberRange(_)
        | HumanResponseModel::LoopShortcut => Vec::new(),
    };
    attachment_fans_for_object_choices(filtered_state, &slot.interaction_id, model, object_choices)
}

fn attachment_fans_for_object_choices(
    filtered_state: &GameState,
    interaction_id: &InteractionId,
    model: HumanResponseModel,
    object_choices: impl IntoIterator<Item = (ObjectId, InteractionChoiceId)>,
) -> BTreeMap<u64, InteractionAttachmentFan> {
    let mut fans: BTreeMap<
        (InteractionId, ObjectId),
        BTreeMap<ObjectId, Vec<InteractionChoiceId>>,
    > = BTreeMap::new();

    for (child_id, choice_id) in object_choices {
        let Some(child) = filtered_state.objects.get(&child_id) else {
            continue;
        };
        let Some(AttachTarget::Object(host_id)) = child.attached_to else {
            continue;
        };
        let Some(host) = filtered_state.objects.get(&host_id) else {
            continue;
        };
        if !host.attachments.contains(&child_id) {
            continue;
        }
        let choice_ids = fans
            .entry((interaction_id.clone(), host_id))
            .or_default()
            .entry(child_id)
            .or_default();
        if !choice_ids.contains(&choice_id) {
            choice_ids.push(choice_id);
        }
    }

    fans.into_iter()
        .filter_map(|((interaction_id, host_id), children)| {
            let children = children
                .into_iter()
                .filter_map(|(object_id, choice_ids)| {
                    let [choice_id] = choice_ids.as_slice() else {
                        return None;
                    };
                    attachment_fan_submission(&interaction_id, model, choice_id.clone()).map(
                        |submission| InteractionAttachmentFanChild {
                            object_id: object_id.0,
                            submission,
                        },
                    )
                })
                .collect::<Vec<_>>();
            (!children.is_empty()).then_some((
                host_id.0,
                InteractionAttachmentFan {
                    host_id: host_id.0,
                    children,
                },
            ))
        })
        .collect()
}

/// Map one published object choice to the response that answers its decision
/// in one step. Reached only for exact candidates and for decisions that admit
/// a single pick — `attachment_fans_for_slot` withholds multi-pick projections,
/// so a fan never finalizes a choice the player is still making. Response
/// families that require the UI to synthesize a payload publish nothing.
fn attachment_fan_submission(
    interaction_id: &InteractionId,
    model: HumanResponseModel,
    choice_id: InteractionChoiceId,
) -> Option<InteractionSubmission> {
    let response = match model {
        HumanResponseModel::ExactCandidates(_) => InteractionResponse::Choose { choice_id },
        HumanResponseModel::Select => InteractionResponse::Select {
            choice_ids: vec![choice_id],
        },
        HumanResponseModel::TargetSequence => InteractionResponse::Sequence {
            choice_ids: vec![choice_id],
        },
        _ => return None,
    };
    Some(InteractionSubmission {
        interaction_id: interaction_id.clone(),
        response,
    })
}

/// Publish what is attached to every object the viewer can see.
///
/// Membership is a board fact — an attached permanent is an object in play
/// (CR 301.5 / CR 303.4), not a property of the current prompt — so this reads
/// the filtered projection alone and runs on every path, including the ones
/// that carry no opportunity: an opponent's turn, an open prompt, a finished
/// game. Publishing it only where picks exist would make an Aura disappear from
/// the one surface that shows it as soon as a sibling Equipment became
/// clickable.
///
/// Both directions of every relationship must agree, the same guard
/// [`attachment_fans_for_object_choices`] applies, so authority-only or stale
/// back-links cannot reach a consumer.
///
/// Overflow is returned, never absorbed. Dropping an oversized host or emptying
/// an oversized map here would hand the caller a bounded, plausible projection
/// that states the opposite of the truth — "nothing is attached" — and the
/// budget gate downstream would have nothing left to object to. The reason code
/// travels instead, and [`finalize_viewer_interaction`] decides what the viewer
/// is told.
fn attachment_views_for_viewer(
    filtered_state: &GameState,
) -> Result<BTreeMap<u64, InteractionAttachmentView>, InteractionReasonCode> {
    let mut views = BTreeMap::new();
    // Cards materialized so far, across every host. Charged BEFORE each subtree
    // is built rather than measured after, so an over-budget projection is
    // refused while it is still small.
    //
    // Every card the derivation emits is charged again by
    // `bound_outbound_view`, alongside the map, the fans and the opportunities —
    // so this running total can only ever be a LOWER bound on what the finalizer
    // charges. That direction is what makes the early refusal safe: it can never
    // reject a projection the finalizer would have accepted, and the finalizer
    // stays the single authority on the answer the viewer is given.
    let mut charged = 0usize;
    for host_id in filtered_state.objects.keys().copied() {
        let mut cards = Vec::new();
        collect_attachment_subtree(filtered_state, host_id, charged, &mut cards)?;
        if cards.is_empty() {
            continue;
        }
        charged += cards.len();
        views.insert(
            host_id.0,
            InteractionAttachmentView {
                host_id: host_id.0,
                cards: cards
                    .into_iter()
                    .map(|object_id| InteractionAttachmentViewCard {
                        object_id: object_id.0,
                        submission: None,
                    })
                    .collect(),
            },
        );
    }
    // Implied by the card charge — no view is inserted empty, so the map can
    // never be longer than the cards already counted — but stated where the map
    // is built so its own list bound does not have to be inferred.
    if views.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    Ok(views)
}

/// Depth-first pre-order, so a nested attachment follows the card it hangs on
/// and consumers can lay the subtree out without re-deriving its shape.
///
/// Iterative, with the frontier on the heap. The walk descends one level per
/// nested attachment, and an attachment chain is only bounded by how many
/// objects the game can grow, so recursion would put a game-controlled quantity
/// on the call stack.
///
/// `already_charged` is what earlier hosts have spent, and the walk stops the
/// moment this subtree carries the running total past the aggregate. An
/// over-budget projection therefore costs one card more than the budget rather
/// than its full size: the point of deriving membership is to publish it, and a
/// projection that can no longer be published is not worth materializing.
///
/// The running total is compared by addition rather than by handing the walk a
/// remaining allowance, so the bound cannot be expressed as a subtraction that
/// underflows if the caller's accounting ever slips.
fn collect_attachment_subtree(
    filtered_state: &GameState,
    host_id: ObjectId,
    already_charged: usize,
    out: &mut Vec<ObjectId>,
) -> Result<(), InteractionReasonCode> {
    // Seeded with the host: an attachment cycle would otherwise walk forever,
    // and no host may appear as a card beneath itself.
    let mut seen = HashSet::from([host_id]);
    let mut frontier = vec![host_id];
    while let Some(current) = frontier.pop() {
        if current != host_id {
            out.push(current);
            if already_charged + out.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
        }
        let Some(object) = filtered_state.objects.get(&current) else {
            continue;
        };
        // Pushed in reverse so the frontier pops them in the order the host
        // lists them, which is what keeps the output in pre-order.
        for child_id in object.attachments.iter().rev() {
            let Some(child) = filtered_state.objects.get(child_id) else {
                continue;
            };
            if !matches!(child.attached_to, Some(AttachTarget::Object(id)) if id == current) {
                continue;
            }
            if !seen.insert(*child_id) {
                continue;
            }
            frontier.push(*child_id);
        }
    }
    Ok(())
}

/// Bind the published picks onto the membership the engine already owns.
///
/// The fans are keyed by the child's DIRECT host, so a card published beneath a
/// nested attachment must still reach the view of the outermost host it hangs
/// under. Object ids are unique, so a flat index is exact: it cannot move a
/// pick onto a different card, and every host that legitimately lists the card
/// gets the same submission.
fn bind_attachment_view_submissions(
    views: &mut BTreeMap<u64, InteractionAttachmentView>,
    fans: &BTreeMap<u64, InteractionAttachmentFan>,
) {
    if fans.is_empty() {
        return;
    }
    let submissions: HashMap<u64, &InteractionSubmission> = fans
        .values()
        .flat_map(|fan| fan.children.iter())
        .map(|child| (child.object_id, &child.submission))
        .collect();
    for view in views.values_mut() {
        for card in &mut view.cards {
            card.submission = submissions.get(&card.object_id).map(|s| (*s).clone());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionSubmitError {
    pub code: InteractionReasonCode,
}

/// Successful interaction submission. The exact materialized response and its
/// slot owner are available to trusted adapters for post-success replay recording.
#[derive(Debug, Clone)]
pub struct AppliedInteraction {
    pub action: GameAction,
    pub semantic_owner: PlayerId,
    pub result: ActionResult,
}

impl From<InteractionReasonCode> for InteractionSubmitError {
    fn from(code: InteractionReasonCode) -> Self {
        Self { code }
    }
}

fn bound_string(value: &str) -> Result<(), InteractionReasonCode> {
    if value.len() > MAX_INTERACTION_STRING_LEN {
        Err(InteractionReasonCode::PayloadTooLarge)
    } else {
        Ok(())
    }
}

#[derive(Debug, Default)]
struct OutboundBudget {
    entries: usize,
    string_bytes: usize,
}

impl OutboundBudget {
    fn list(&mut self, len: usize) -> Result<(), InteractionReasonCode> {
        if len > MAX_INTERACTION_LIST_LEN {
            return Err(InteractionReasonCode::PayloadTooLarge);
        }
        self.entries = self
            .entries
            .checked_add(len)
            .filter(|entries| *entries <= MAX_INTERACTION_LIST_LEN)
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
        Ok(())
    }

    fn string(&mut self, value: &str) -> Result<(), InteractionReasonCode> {
        bound_string(value)?;
        self.string_bytes = self
            .string_bytes
            .checked_add(value.len())
            .filter(|bytes| {
                *bytes <= MAX_INTERACTION_LIST_LEN.saturating_mul(MAX_INTERACTION_STRING_LEN)
            })
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
        Ok(())
    }
}

fn bound_outbound_surface(
    surface: &InteractionPresentationSurface,
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    match surface {
        InteractionPresentationSurface::Object {
            reference, name, ..
        } => {
            budget.string(reference)?;
            if let Some(name) = name {
                budget.string(name)?;
            }
        }
        InteractionPresentationSurface::Value { value, .. }
        | InteractionPresentationSurface::Counter {
            counter_type: value,
            ..
        } => budget.string(value)?,
        InteractionPresentationSurface::Mana {
            symbols,
            restrictions,
            ..
        } => {
            budget.list(symbols.len())?;
            for symbol in symbols {
                budget.string(symbol)?;
            }
            budget.list(restrictions.len())?;
            for restriction in restrictions {
                bound_outbound_mana_restriction(restriction, budget)?;
            }
        }
        InteractionPresentationSurface::Summary { .. }
        | InteractionPresentationSurface::Action { .. }
        | InteractionPresentationSurface::Player { .. }
        | InteractionPresentationSurface::Zone { .. }
        | InteractionPresentationSurface::Selection { .. }
        | InteractionPresentationSurface::Amount { .. }
        | InteractionPresentationSurface::ShortcutResponse { .. } => {}
    }
    Ok(())
}

fn bound_outbound_mana_restriction(
    restriction: &InteractionManaRestriction,
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    match restriction {
        InteractionManaRestriction::OnlyForSpell
        | InteractionManaRestriction::OnlyForActivation
        | InteractionManaRestriction::OnlyForXCosts
        | InteractionManaRestriction::OnlyForFaceDownSpell
        // CR 106.6: the payload is a fieldless enum, not a variable-length string.
        | InteractionManaRestriction::OnlyForSpellProperty { .. }
        | InteractionManaRestriction::Impossible
        | InteractionManaRestriction::ConvokePayment => {}
        InteractionManaRestriction::OnlyForSpellType { spell_type }
        | InteractionManaRestriction::OnlyForCreatureType {
            creature_type: spell_type,
        }
        | InteractionManaRestriction::OnlyForTaggedActivation { tag: spell_type }
        | InteractionManaRestriction::OnlyForSpellWithKeywordKind {
            keyword: spell_type,
        } => {
            budget.string(spell_type)?;
        }
        InteractionManaRestriction::OnlyForTypeSpellsOrAbilities { spell_type, .. } => {
            budget.string(spell_type)?;
        }
        InteractionManaRestriction::OnlyForSpellWithKeywordKindFromZone { keyword, .. } => {
            budget.string(keyword)?;
        }
        InteractionManaRestriction::OnlyForSpellMatchingCostCriteria {
            spell_type,
            criteria,
        } => {
            if let Some(spell_type) = spell_type {
                budget.string(spell_type)?;
            }
            budget.list(criteria.len())?;
        }
        InteractionManaRestriction::OnlyForSpellWithManaValue { .. }
        | InteractionManaRestriction::OnlyForSpellWithColorCount { .. }
        | InteractionManaRestriction::OnlyForSpellColor { .. }
        | InteractionManaRestriction::OnlyForSpellFromZone { .. }
        | InteractionManaRestriction::CannotCastSpellFromZone { .. }
        | InteractionManaRestriction::OnlyForSpecialAction { .. } => {}
        InteractionManaRestriction::OnlyForAny { restrictions } => {
            budget.list(restrictions.len())?;
            for restriction in restrictions {
                bound_outbound_mana_restriction(restriction, budget)?;
            }
        }
    }
    Ok(())
}

fn bound_outbound_choices(
    choices: &[InteractionChoice],
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    budget.list(choices.len())?;
    for choice in choices {
        budget.string(choice.id.as_str())?;
        budget.list(choice.surfaces.len())?;
        for surface in &choice.surfaces {
            bound_outbound_surface(surface, budget)?;
        }
    }
    Ok(())
}

/// A shortcut's repetition statement is display-only, so it is charged to a budget of its own and
/// can never crowd out the count and pins it accompanies.
fn bound_shortcut_period(period: &InteractionShortcutPeriod) -> Result<(), InteractionReasonCode> {
    let budget = &mut OutboundBudget::default();
    if let Some(entries) = &period.entries {
        budget.list(entries.len())?;
    }
    budget.list(period.changes.len())?;
    for changed in &period.changes {
        bound_outbound_surface(&changed.object, budget)?;
        match &changed.change {
            InteractionShortcutObjectChangeKind::Counters { counter_type, .. } => {
                budget.string(counter_type)?;
            }
            InteractionShortcutObjectChangeKind::DamageMarked { .. }
            | InteractionShortcutObjectChangeKind::Remade => {}
        }
    }
    budget.list(period.sources.len())?;
    for source in &period.sources {
        bound_outbound_surface(source, budget)?;
    }
    Ok(())
}

fn bound_outbound_spec(
    spec: &InteractionResponseSpec,
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    match spec {
        InteractionResponseSpec::AssignDamage { modes, .. } => budget.list(modes.len())?,
        InteractionResponseSpec::Sequence { escape, .. } => {
            if let Some(escape) = escape {
                budget.string(escape.as_str())?;
            }
        }
        InteractionResponseSpec::LibraryTopArrangement { sets, .. } => {
            budget.list(sets.len())?;
            for set in sets {
                budget.list(set.cards.len())?;
            }
        }
        InteractionResponseSpec::GroupedSequence { groups, .. } => budget.list(groups.len())?,
        InteractionResponseSpec::ManaGroups { groups, escape, .. } => {
            budget.list(groups.len())?;
            if let Some(escape) = escape {
                budget.string(escape.as_str())?;
            }
        }
        InteractionResponseSpec::Relations { edges, .. } => {
            budget.list(edges.len())?;
            for edge in edges {
                budget.string(edge.source_id.as_str())?;
                budget.list(edge.target_ids.len())?;
                for target_id in &edge.target_ids {
                    budget.string(target_id.as_str())?;
                }
            }
        }
        InteractionResponseSpec::Shortcut {
            points,
            preview,
            period,
            ..
        } => {
            budget.list(points.len())?;
            for point in points {
                budget.list(point.candidate_ids.len())?;
                for candidate_id in &point.candidate_ids {
                    budget.string(candidate_id.as_str())?;
                }
            }
            // The preview is a published outbound list of lists — one element per sampled
            // count, each carrying its own entries and allocation — so every level is charged
            // to the same ceiling rather than crossing uncounted.
            budget.list(preview.len())?;
            for element in preview {
                budget.list(element.entries.len())?;
                budget.list(element.allocation.len())?;
            }
            if let Some(period) = period {
                bound_shortcut_period(period)?;
            }
        }
        // CR 733.2b: the responder's copy of the declaration is the same shape of outbound list
        // of lists the offer publishes, so it is charged on the same cumulative budget rather
        // than crossing uncounted.
        InteractionResponseSpec::ShortcutReply {
            points, declared, ..
        } => {
            budget.list(points.len())?;
            for point in points {
                budget.list(point.candidate_ids.len())?;
                for candidate_id in &point.candidate_ids {
                    budget.string(candidate_id.as_str())?;
                }
            }
            if let Some(element) = declared {
                budget.list(element.entries.len())?;
                budget.list(element.allocation.len())?;
            }
        }
        InteractionResponseSpec::AssignAmounts { decline_choice, .. } => {
            if let Some(choice) = decline_choice {
                budget.string(choice.as_str())?;
            }
        }
        InteractionResponseSpec::Select { .. }
        | InteractionResponseSpec::Text { .. }
        | InteractionResponseSpec::DeckPartition { .. }
        | InteractionResponseSpec::Number { .. } => {}
    }
    Ok(())
}

fn bound_outbound_response(
    response: &InteractionResponse,
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    match response {
        InteractionResponse::LibraryTopArrangement { arrangements } => {
            budget.list(arrangements.len())?;
            for arrangement in arrangements {
                budget.list(arrangement.top.len())?;
                budget.list(arrangement.bottom.len())?;
            }
        }
        InteractionResponse::Choose { choice_id } => budget.string(choice_id.as_str())?,
        InteractionResponse::Select { choice_ids }
        | InteractionResponse::Sequence { choice_ids }
        | InteractionResponse::ManaGroups { choice_ids, .. } => {
            budget.list(choice_ids.len())?;
            for choice_id in choice_ids {
                budget.string(choice_id.as_str())?;
            }
        }
        InteractionResponse::AssignAmounts { assignments }
        | InteractionResponse::AssignDamage { assignments, .. }
        | InteractionResponse::DeckPartition { main: assignments } => {
            budget.list(assignments.len())?;
            for assignment in assignments {
                budget.string(assignment.choice_id.as_str())?;
            }
        }
        InteractionResponse::Relations { relations } => {
            budget.list(relations.len())?;
            for relation in relations {
                budget.string(relation.source_id.as_str())?;
                budget.string(relation.target_id.as_str())?;
            }
        }
        InteractionResponse::Shortcut { pins, .. } => {
            budget.list(pins.len())?;
            for pin in pins {
                budget.list(pin.choice_ids.len())?;
                for choice_id in &pin.choice_ids {
                    budget.string(choice_id.as_str())?;
                }
                // Charged on the SAME cumulative ceiling the `choice_ids` legs charge, so the
                // two walks over one struct cannot disagree about what is authoritative.
                budget.list(pin.amounts.len())?;
                for assignment in &pin.amounts {
                    budget.string(assignment.choice_id.as_str())?;
                }
            }
        }
        InteractionResponse::Text { values } => {
            budget.list(values.len())?;
            for value in values {
                budget.string(value)?;
            }
        }
        InteractionResponse::Number { .. } | InteractionResponse::ShortcutReply { .. } => {}
    }
    Ok(())
}

fn bound_outbound_opportunity(
    opportunity: &InteractionOpportunity,
) -> Result<(), InteractionReasonCode> {
    let mut budget = OutboundBudget::default();
    bound_outbound_opportunity_with_budget(opportunity, &mut budget)
}

fn bound_outbound_opportunity_with_budget(
    opportunity: &InteractionOpportunity,
    budget: &mut OutboundBudget,
) -> Result<(), InteractionReasonCode> {
    budget.string(opportunity.interaction_id.as_str())?;
    budget.list(opportunity.surfaces.len())?;
    for surface in &opportunity.surfaces {
        bound_outbound_surface(surface, budget)?;
    }
    match &opportunity.response {
        InteractionOpportunityResponse::ExactChoices { choices } => {
            bound_outbound_choices(choices, budget)?;
        }
        InteractionOpportunityResponse::Schema { spec, candidates } => {
            bound_outbound_spec(spec, budget)?;
            bound_outbound_choices(candidates, budget)?;
        }
    }
    Ok(())
}

fn bound_outbound_view(view: &ViewerInteraction) -> Result<(), InteractionReasonCode> {
    let mut budget = OutboundBudget::default();
    budget.list(view.authorized_submitters.len())?;
    budget.list(view.opportunities.len())?;
    for opportunity in &view.opportunities {
        bound_outbound_opportunity_with_budget(opportunity, &mut budget)?;
    }
    budget.list(view.attachment_fans.len())?;
    for fan in view.attachment_fans.values() {
        budget.list(fan.children.len())?;
        for child in &fan.children {
            budget.string(child.submission.interaction_id.as_str())?;
            bound_outbound_response(&child.submission.response, &mut budget)?;
        }
    }
    budget.list(view.attachment_views.len())?;
    for attachment_view in view.attachment_views.values() {
        budget.list(attachment_view.cards.len())?;
        for card in &attachment_view.cards {
            let Some(submission) = &card.submission else {
                continue;
            };
            budget.string(submission.interaction_id.as_str())?;
            bound_outbound_response(&submission.response, &mut budget)?;
        }
    }
    if let InteractionAvailability::ProgressAvailable { witness } = &view.availability {
        budget.string(witness.interaction_id.as_str())?;
        bound_outbound_response(&witness.response, &mut budget)?;
    }
    Ok(())
}

fn bound_ids(ids: &[InteractionChoiceId]) -> Result<(), InteractionReasonCode> {
    if ids.len() > MAX_INTERACTION_LIST_LEN {
        return Err(InteractionReasonCode::PayloadTooLarge);
    }
    for id in ids {
        bound_string(id.as_str())?;
    }
    Ok(())
}

fn validate_response_bounds(response: &InteractionResponse) -> Result<(), InteractionReasonCode> {
    match response {
        InteractionResponse::LibraryTopArrangement { .. } => {
            bound_outbound_response(response, &mut OutboundBudget::default())
        }
        InteractionResponse::Choose { choice_id } => bound_string(choice_id.as_str()),
        InteractionResponse::Select { choice_ids } => bound_ids(choice_ids),
        InteractionResponse::AssignAmounts { assignments }
        | InteractionResponse::AssignDamage { assignments, .. }
        | InteractionResponse::DeckPartition { main: assignments } => {
            if assignments.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            for assignment in assignments {
                bound_string(assignment.choice_id.as_str())?;
            }
            Ok(())
        }
        InteractionResponse::Sequence { choice_ids }
        | InteractionResponse::ManaGroups { choice_ids, .. } => bound_ids(choice_ids),
        InteractionResponse::Relations { relations } => {
            if relations.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            for relation in relations {
                bound_string(relation.source_id.as_str())?;
                bound_string(relation.target_id.as_str())?;
            }
            Ok(())
        }
        InteractionResponse::Text { values } => {
            if values.len() > MAX_INTERACTION_LIST_LEN {
                return Err(InteractionReasonCode::PayloadTooLarge);
            }
            values.iter().try_for_each(|value| bound_string(value))
        }
        InteractionResponse::Shortcut { pins, .. } => {
            let mut budget = OutboundBudget::default();
            budget.list(pins.len())?;
            for pin in pins {
                budget.list(pin.choice_ids.len())?;
                for choice_id in &pin.choice_ids {
                    budget.string(choice_id.as_str())?;
                }
                // A client-controlled list of client-controlled strings at a trust boundary,
                // charged to the SAME cumulative ceiling the `choice_ids` legs charge — so a
                // submission whose per-pin lists are each legal but whose sum is not is refused
                // here, where the engine is the sole authority for these bounds.
                budget.list(pin.amounts.len())?;
                for assignment in &pin.amounts {
                    budget.string(assignment.choice_id.as_str())?;
                }
            }
            Ok(())
        }
        InteractionResponse::Number { .. } | InteractionResponse::ShortcutReply { .. } => Ok(()),
    }
}

/// Wire-boundary bounds for one inbound submission, evaluated without touching
/// game state.
///
/// Transports call this at the wire so a rejection is answered before the
/// dispatcher does identity work; [`submit_interaction`] re-runs it via
/// [`resolve_interaction_response`], so no caller can skip it and no transport
/// can drift from these bounds by restating them.
pub fn bound_interaction_submission(
    submission: &InteractionSubmission,
) -> Result<(), InteractionSubmitError> {
    bound_string(submission.interaction_id.as_str())?;
    validate_response_bounds(&submission.response)?;
    Ok(())
}

fn slot_for_submission<'a>(
    state: &'a GameState,
    actor: PlayerId,
    interaction_id: &InteractionId,
) -> Result<&'a ActiveInteractionSlot, InteractionReasonCode> {
    if state
        .interaction_session_id
        .as_ref()
        .is_none_or(|session| !interaction_session_is_valid(session))
        || !interaction_serial_is_valid(&state.next_interaction_serial)
    {
        return Err(InteractionReasonCode::InvalidAuthorityState);
    }
    let slot = state
        .active_interaction_slots
        .iter()
        .find(|slot| slot.interaction_id == *interaction_id)
        .ok_or(InteractionReasonCode::StaleInteraction)?;
    let authorized = interaction_submitter_for_owner(state, PlayerId(slot.semantic_owner));
    if authorized != actor {
        return Err(InteractionReasonCode::NotAuthorized);
    }
    Ok(slot)
}

/// CR 603.3b: preserve the controller's complete submitted trigger permutation.
fn materialize_trigger_order_response(
    interaction_id: &InteractionId,
    projection: &TriggerOrderProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if choice_ids.len() != projection.count {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let mut seen = HashSet::with_capacity(choice_ids.len());
    let mut order = Vec::with_capacity(choice_ids.len());
    for choice_id in choice_ids {
        let index = (0..projection.count)
            .find(|index| interaction_choice_id(interaction_id, 'q', *index) == *choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if !seen.insert(index) {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        order.push(index);
    }
    Ok((
        GameAction::OrderTriggers { order },
        InteractionProgress {
            selected: choice_ids.len().min(u32::MAX as usize) as u32,
            minimum: projection.count.min(u32::MAX as usize) as u32,
            maximum: Some(projection.count.min(u32::MAX as usize) as u32),
            aggregate: None,
            confirmable: true,
        },
    ))
}

/// CR 705.1 + CR 614.1a: materialize a Krark's Thumb keep choice: exactly one coin of
/// each set, in any submission order.
fn materialize_coin_keep_response(
    interaction_id: &InteractionId,
    projection: &CoinKeepProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if choice_ids.len() != projection.groups.len() {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    // Indexed once: a batch may hold thousands of coins.
    let coins: HashMap<InteractionChoiceId, CoinKeepCandidate> = projection
        .candidates
        .iter()
        .enumerate()
        .map(|(position, coin)| (interaction_choice_id(interaction_id, 'f', position), *coin))
        .collect();
    let mut kept = vec![None; projection.groups.len()];
    for choice_id in choice_ids {
        let coin = coins
            .get(choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if kept[coin.set].replace(coin.index).is_some() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    let keep_indices = kept
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(InteractionReasonCode::ConstraintUnsatisfied)?;
    let progress = pick_progress(keep_indices.len());
    Ok((GameAction::SelectCoinFlips { keep_indices }, progress))
}

fn pick_progress(picks: usize) -> InteractionProgress {
    InteractionProgress {
        selected: picks as u32,
        minimum: picks as u32,
        maximum: Some(picks as u32),
        aggregate: None,
        confirmable: true,
    }
}

/// CR 706.6: materialize a die-roll ignore choice. `SelectDieRolls` names the rolls
/// IGNORED, where `SelectCoinFlips` names the coins KEPT.
///
/// Ids are matched only against `projection.selectable_indices`, so a submission naming
/// a roll that is not tied for the lowest yields `UnknownChoice` rather than being
/// silently accepted.
fn materialize_die_ignore_response(
    interaction_id: &InteractionId,
    projection: &DieIgnoreProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if choice_ids.len() != projection.pick_count {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let mut seen = HashSet::with_capacity(choice_ids.len());
    let ignore_indices = choice_ids
        .iter()
        .map(|choice_id| {
            let index = projection
                .selectable_indices
                .iter()
                .copied()
                .find(|index| interaction_choice_id(interaction_id, 'd', *index) == *choice_id)
                .ok_or(InteractionReasonCode::UnknownChoice)?;
            if !seen.insert(index) {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            Ok(index)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((
        GameAction::SelectDieRolls { ignore_indices },
        pick_progress(projection.pick_count),
    ))
}

fn materialize_target_sequence_response(
    interaction_id: &InteractionId,
    projection: &TargetSequenceProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if choice_ids.len() < projection.min || choice_ids.len() > projection.max {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let mut seen = HashSet::with_capacity(choice_ids.len());
    // CR 115.7d: a KEEP choice answers only ITS OWN position (`None`); a keep
    // id given at another position, or twice, is not a legal answer.
    let picks = choice_ids
        .iter()
        .enumerate()
        .map(|(position, choice_id)| {
            if let Some(kept) = (0..projection.keep.len())
                .find(|index| interaction_choice_id(interaction_id, 'k', *index) == *choice_id)
            {
                return if kept == position {
                    Ok(None)
                } else {
                    Err(InteractionReasonCode::ConstraintUnsatisfied)
                };
            }
            let index = (0..projection.candidates.len())
                .find(|index| interaction_choice_id(interaction_id, 't', *index) == *choice_id)
                .ok_or(InteractionReasonCode::UnknownChoice)?;
            if projection.unique && !seen.insert(index) {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            Ok(Some(projection.candidates[index].clone()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let targets: Vec<TargetRef> = picks.iter().flatten().cloned().collect();
    if !matches!(projection.action, TargetSequenceAction::Retarget) && targets.len() != picks.len()
    {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let action = match &projection.action {
        TargetSequenceAction::ChooseTarget => match targets.as_slice() {
            [] => GameAction::ChooseTarget { target: None },
            [target] => GameAction::ChooseTarget {
                target: Some(target.clone()),
            },
            _ => return Err(InteractionReasonCode::ConstraintUnsatisfied),
        },
        TargetSequenceAction::SelectObjects => GameAction::SelectCards {
            cards: targets
                .iter()
                .map(|target| match target {
                    TargetRef::Object(object_id) => Ok(*object_id),
                    _ => Err(InteractionReasonCode::MalformedResponse),
                })
                .collect::<Result<_, _>>()?,
        },
        TargetSequenceAction::SelectTargets => GameAction::SelectTargets { targets },
        TargetSequenceAction::Retarget => GameAction::RetargetSpell { new_targets: picks },
        TargetSequenceAction::ReplaceOneTarget {
            new_target,
            positions,
            target_count,
        } => {
            // Two positions can hold the same target, so the choice id and not
            // the target says which one changes.
            let position = positions
                .iter()
                .enumerate()
                .find(|(index, _)| {
                    choice_ids.first() == Some(&interaction_choice_id(interaction_id, 't', *index))
                })
                .map(|(_, position)| *position)
                .ok_or(InteractionReasonCode::UnknownChoice)?;
            GameAction::RetargetSpell {
                new_targets: crate::game::effects::change_targets::one_new_target(
                    *target_count,
                    position,
                    new_target,
                ),
            }
        }
    };
    Ok((
        action,
        InteractionProgress {
            selected: choice_ids.len().min(u32::MAX as usize) as u32,
            minimum: projection.min.min(u32::MAX as usize) as u32,
            maximum: Some(projection.max.min(u32::MAX as usize) as u32),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_category_selection_response(
    interaction_id: &InteractionId,
    projection: &CategorySelectionProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let mut seen = HashSet::with_capacity(choice_ids.len());
    let mut choices = vec![None; projection.groups.len()];
    for choice_id in choice_ids {
        let index = (0..projection.candidates.len())
            .find(|index| interaction_choice_id(interaction_id, 'g', *index) == *choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if !seen.insert(index) {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        let candidate = &projection.candidates[index];
        if choices[candidate.group]
            .replace(candidate.object_id)
            .is_some()
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    for constraint in &projection.groups {
        let selected = u32::from(choices[constraint.group as usize].is_some());
        if selected < constraint.min || selected > constraint.max {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    let selected = choice_ids.len().min(u32::MAX as usize) as u32;
    let required = projection.groups.iter().map(|group| group.min).sum();
    Ok((
        GameAction::SelectCategoryPermanents { choices },
        InteractionProgress {
            selected,
            minimum: required,
            maximum: Some(required),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_combat_relation_response(
    interaction_id: &InteractionId,
    projection: &CombatRelationProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Relations { relations } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if relations.len() > projection.max {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let source_indices = (0..projection.sources.len())
        .map(|index| (interaction_choice_id(interaction_id, 'r', index), index))
        .collect::<HashMap<_, _>>();
    let target_indices = (0..projection.targets.len())
        .map(|index| (interaction_choice_id(interaction_id, 'd', index), index))
        .collect::<HashMap<_, _>>();
    let mut seen_relations = HashSet::with_capacity(relations.len());
    let mut seen_sources = HashSet::with_capacity(relations.len());
    let mut decoded = Vec::with_capacity(relations.len());
    for relation in relations {
        let source_index = *source_indices
            .get(&relation.source_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        let target_index = *target_indices
            .get(&relation.target_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if !projection.legal_target_indices[source_index].contains(&target_index)
            || !seen_relations.insert((source_index, target_index))
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        if projection.action == CombatRelationAction::Attackers
            && !seen_sources.insert(source_index)
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        if projection.action == CombatRelationAction::Blockers && relation.group.is_some() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        decoded.push((source_index, target_index, relation.group));
    }
    let action = match projection.action {
        CombatRelationAction::Attackers => {
            let mut bands = BTreeMap::<u32, Vec<ObjectId>>::new();
            let attacks = decoded
                .iter()
                .map(|(source_index, target_index, group)| {
                    let CombatRelationTarget::Attack(target) = projection.targets[*target_index]
                    else {
                        return Err(InteractionReasonCode::MalformedResponse);
                    };
                    let attacker = projection.sources[*source_index];
                    if let Some(group) = group {
                        bands.entry(*group).or_default().push(attacker);
                    }
                    Ok((attacker, target))
                })
                .collect::<Result<_, _>>()?;
            GameAction::DeclareAttackers {
                attacks,
                bands: bands.into_values().collect(),
            }
        }
        CombatRelationAction::Blockers => GameAction::DeclareBlockers {
            assignments: decoded
                .iter()
                .map(|(source_index, target_index, _)| {
                    let CombatRelationTarget::Object(attacker) = projection.targets[*target_index]
                    else {
                        return Err(InteractionReasonCode::MalformedResponse);
                    };
                    Ok((projection.sources[*source_index], attacker))
                })
                .collect::<Result<_, _>>()?,
        },
    };
    Ok((
        action,
        InteractionProgress {
            selected: relations.len().min(u32::MAX as usize) as u32,
            minimum: 0,
            maximum: Some(projection.max.min(u32::MAX as usize) as u32),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_mana_group_response(
    interaction_id: &InteractionId,
    projection: &ManaGroupProjection,
    waiting_for: &WaitingFor,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::ManaGroups { choice_ids, count } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if *count == 0 || *count > projection.max_batch {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let escape_id = interaction_choice_id(interaction_id, 'e', 0);
    if projection.allow_cancel && choice_ids.as_slice() == [escape_id] {
        if *count != 1 {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((GameAction::CancelCast, InteractionProgress::default()));
    }
    if choice_ids.len() != projection.groups.len() {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let candidate_indices = (0..projection.candidates.len())
        .map(|index| (interaction_choice_id(interaction_id, 'm', index), index))
        .collect::<HashMap<_, _>>();
    let mut values = vec![None; projection.groups.len()];
    for choice_id in choice_ids {
        let candidate = &projection.candidates[*candidate_indices
            .get(choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?];
        if values[candidate.group].replace(candidate.value).is_some() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    let values = values
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(InteractionReasonCode::ConstraintUnsatisfied)?;
    let action = match projection.action {
        ManaGroupAction::PayManaAbility => {
            let payment = values
                .iter()
                .map(|value| match value {
                    ManaGroupCandidateValue::Mana(mana_type) => Ok(*mana_type),
                    ManaGroupCandidateValue::Phyrexian { .. } => {
                        Err(InteractionReasonCode::MalformedResponse)
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let WaitingFor::PayManaAbilityMana { options, .. } = waiting_for else {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            };
            if !options.contains(&payment) || *count != 1 {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            GameAction::PayManaAbilityMana { payment }
        }
        ManaGroupAction::ChooseSingleColor => {
            let [ManaGroupCandidateValue::Mana(mana_type)] = values.as_slice() else {
                return Err(InteractionReasonCode::MalformedResponse);
            };
            let WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } = waiting_for
            else {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            };
            if !options.contains(mana_type) {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(*mana_type),
                count: *count,
            }
        }
        ManaGroupAction::ChooseCombination | ManaGroupAction::ChooseAnyCombination => {
            let combination = values
                .iter()
                .map(|value| match value {
                    ManaGroupCandidateValue::Mana(mana_type) => Ok(*mana_type),
                    ManaGroupCandidateValue::Phyrexian { .. } => {
                        Err(InteractionReasonCode::MalformedResponse)
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            if *count != 1 {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            match waiting_for {
                WaitingFor::ChooseManaColor {
                    choice: ManaChoicePrompt::Combination { options },
                    ..
                } if projection.action == ManaGroupAction::ChooseCombination => {
                    if !options.contains(&combination) {
                        return Err(InteractionReasonCode::ConstraintUnsatisfied);
                    }
                }
                WaitingFor::ChooseManaColor {
                    choice: ManaChoicePrompt::AnyCombination { count, options },
                    ..
                } if projection.action == ManaGroupAction::ChooseAnyCombination => {
                    if combination.len() != *count
                        || combination.iter().any(|mana| !options.contains(mana))
                    {
                        return Err(InteractionReasonCode::ConstraintUnsatisfied);
                    }
                }
                _ => return Err(InteractionReasonCode::InvalidAuthorityState),
            }
            GameAction::ChooseManaColor {
                choice: ManaChoice::Combination(combination),
                count: 1,
            }
        }
        ManaGroupAction::Phyrexian => {
            if *count != 1 {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            let choices = values
                .iter()
                .map(|value| match value {
                    ManaGroupCandidateValue::Phyrexian { choice, .. } => Ok(*choice),
                    ManaGroupCandidateValue::Mana(_) => {
                        Err(InteractionReasonCode::MalformedResponse)
                    }
                })
                .collect::<Result<_, _>>()?;
            GameAction::SubmitPhyrexianChoices { choices }
        }
    };
    let selected = choice_ids.len().min(u32::MAX as usize) as u32;
    let required = projection.groups.iter().map(|group| group.min).sum();
    Ok((
        action,
        InteractionProgress {
            selected,
            minimum: required,
            maximum: Some(required),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_mode_sequence_response(
    interaction_id: &InteractionId,
    projection: &ModeSequenceProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Sequence { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let escape_id = interaction_choice_id(interaction_id, 'e', 0);
    if projection.allow_cancel && choice_ids.as_slice() == [escape_id] {
        return Ok((GameAction::CancelCast, InteractionProgress::default()));
    }
    if choice_ids.len() < projection.min || choice_ids.len() > projection.max {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let candidate_indices = (0..projection.indices.len())
        .map(|index| (interaction_choice_id(interaction_id, 'o', index), index))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::with_capacity(choice_ids.len());
    let indices = choice_ids
        .iter()
        .map(|choice_id| {
            let candidate_index = *candidate_indices
                .get(choice_id)
                .ok_or(InteractionReasonCode::UnknownChoice)?;
            if projection.unique && !seen.insert(candidate_index) {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            Ok(projection.indices[candidate_index])
        })
        .collect::<Result<_, _>>()?;
    Ok((
        GameAction::SelectModes { indices },
        InteractionProgress {
            selected: choice_ids.len().min(u32::MAX as usize) as u32,
            minimum: projection.min.min(u32::MAX as usize) as u32,
            maximum: Some(projection.max.min(u32::MAX as usize) as u32),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_outside_selection_response(
    interaction_id: &InteractionId,
    projection: &OutsideSelectionProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Select { choice_ids } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if choice_ids.len() < projection.min || choice_ids.len() > projection.max {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let candidate_indices = (0..projection.candidates.len())
        .map(|index| (interaction_choice_id(interaction_id, 'w', index), index))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::with_capacity(choice_ids.len());
    let selections = choice_ids
        .iter()
        .map(|choice_id| {
            let index = *candidate_indices
                .get(choice_id)
                .ok_or(InteractionReasonCode::UnknownChoice)?;
            if !seen.insert(index) {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            Ok(projection.candidates[index].selection.clone())
        })
        .collect::<Result<_, _>>()?;
    Ok((
        GameAction::ChooseOutsideGameCards { selections },
        InteractionProgress {
            selected: choice_ids.len().min(u32::MAX as usize) as u32,
            minimum: projection.min.min(u32::MAX as usize) as u32,
            maximum: Some(projection.max.min(u32::MAX as usize) as u32),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_text_choice_response(
    projection: &TextChoiceProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Text { values } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if values.len() != projection.count as usize
        || !projection.allow_arbitrary
            && values
                .iter()
                .any(|value| !projection.options.contains(value))
    {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let action = match (projection.action, values.as_slice()) {
        (TextChoiceAction::ChooseOption, [value]) => GameAction::ChooseOption {
            choice: value.clone(),
        },
        (TextChoiceAction::ChooseOption, _) => {
            return Err(InteractionReasonCode::ConstraintUnsatisfied)
        }
        (TextChoiceAction::ChooseSecretAgendaNames, names) => GameAction::ChooseSecretAgendaNames {
            names: names.to_vec(),
        },
    };
    Ok((
        action,
        InteractionProgress {
            selected: projection.count,
            minimum: projection.count,
            maximum: Some(projection.count),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_shortcut_reply_response(
    projection: ShortcutReplyProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::ShortcutReply { reply } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let response = match reply {
        InteractionShortcutReply::Accept => crate::analysis::loop_check::ShortcutResponse::Accept,
        InteractionShortcutReply::Shorten { at_iteration }
            if *at_iteration >= projection.min_iteration
                && *at_iteration <= projection.max_iteration =>
        {
            crate::analysis::loop_check::ShortcutResponse::Shorten {
                at_iteration: *at_iteration,
            }
        }
        InteractionShortcutReply::Shorten { .. } => {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    };
    Ok((
        GameAction::RespondToShortcut { response },
        InteractionProgress {
            selected: 1,
            minimum: 1,
            maximum: Some(1),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_direct_choice_response(
    interaction_id: &InteractionId,
    projection: &DirectChoiceProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Choose { choice_id } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let action = projection
        .actions
        .iter()
        .enumerate()
        .find(|(index, _)| interaction_choice_id(interaction_id, 'p', *index) == *choice_id)
        .map(|(_, action)| action.clone())
        .ok_or(InteractionReasonCode::UnknownChoice)?;
    Ok((
        action,
        InteractionProgress {
            selected: 1,
            minimum: 1,
            maximum: Some(1),
            aggregate: None,
            confirmable: true,
        },
    ))
}

fn materialize_sideboard_response(
    interaction_id: &InteractionId,
    projection: &SideboardProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::DeckPartition { main: assignments } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if assignments.len() > projection.cards.len() {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let candidate_indices = (0..projection.cards.len())
        .map(|index| (interaction_choice_id(interaction_id, 'b', index), index))
        .collect::<HashMap<_, _>>();
    let mut main_counts = vec![0u32; projection.cards.len()];
    let mut seen = HashSet::with_capacity(assignments.len());
    for assignment in assignments {
        let index = *candidate_indices
            .get(&assignment.choice_id)
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if !seen.insert(index) || assignment.amount > projection.cards[index].total {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        main_counts[index] = assignment.amount;
    }
    // CR 100.2a / CR 100.4a / CR 100.5: the main deck must land inside the
    // projected interval, not on an exact size — a larger main deck is legal
    // as long as the sideboard still fits under its cap.
    let Some(main_total) = main_counts
        .iter()
        .try_fold(0u32, |total, count| total.checked_add(*count))
    else {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    };
    if main_total < projection.min_main_total || main_total > projection.max_main_total {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let main = projection
        .cards
        .iter()
        .zip(&main_counts)
        .filter(|(_, count)| **count > 0)
        .map(|(card, count)| DeckCardCount {
            name: card.name.clone(),
            count: *count,
        })
        .collect();
    let sideboard = projection
        .cards
        .iter()
        .zip(&main_counts)
        .filter_map(|(card, main_count)| {
            let count = card.total - *main_count;
            (count > 0).then(|| DeckCardCount {
                name: card.name.clone(),
                count,
            })
        })
        .collect();
    Ok((
        GameAction::SubmitSideboard { main, sideboard },
        InteractionProgress {
            selected: assignments.len().min(u32::MAX as usize) as u32,
            minimum: projection.min_main_total,
            maximum: Some(projection.max_main_total),
            aggregate: i32::try_from(main_total).ok(),
            confirmable: true,
        },
    ))
}

fn materialize_number_response(
    projection: NumberProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Number { value } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if *value < projection.min || *value > projection.max {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let action = match projection.action {
        NumberResponseAction::SubmitBid => GameAction::SubmitBid {
            amount: Some(*value),
        },
        NumberResponseAction::ChooseX => GameAction::ChooseX { value: *value },
        NumberResponseAction::PayAmount => GameAction::SubmitPayAmount { amount: *value },
        NumberResponseAction::AssistPayment => GameAction::CommitAssistPayment { generic: *value },
    };
    Ok((
        action,
        InteractionProgress {
            selected: 1,
            minimum: projection.min,
            maximum: Some(projection.max),
            aggregate: i32::try_from(*value).ok(),
            confirmable: true,
        },
    ))
}

#[allow(clippy::too_many_arguments)]
fn materialize_loop_shortcut_response(
    interaction_id: &InteractionId,
    projection: &LoopShortcutProjection,
    // CR 733.2a: the proposer, the certified period and the offer's own published declaration,
    // carried as ONE value because the seat the minted template is OWNED by and the seat the aim
    // walk measures against must be the same one.
    aim: crate::analysis::decision_template::AimContext<'_>,
    // CR 733.2a: the offer's confirmed period, empty off a recorded offer.
    period: &crate::game::period_confirm::ConfirmedPeriod,
    authoritative_schema: &crate::analysis::decision_template::ShortcutDecisionSchema,
    authoritative_state: &GameState,
    response: &InteractionResponse,
    evidence: crate::game::engine::ShortcutEvidence,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::Shortcut { decision, pins } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if matches!(decision, InteractionShortcutDecision::Decline) {
        if !pins.is_empty() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((
            GameAction::DeclineShortcut,
            InteractionProgress {
                selected: 1,
                minimum: 1,
                maximum: Some(1),
                aggregate: None,
                confirmable: true,
            },
        ));
    }
    let count = match (*decision, projection.count) {
        (
            InteractionShortcutDecision::AcceptSuggested,
            InteractionShortcutCountSpec::WithoutEnd,
        ) => IterationCount::WithoutEnd,
        (
            InteractionShortcutDecision::AcceptSuggested,
            InteractionShortcutCountSpec::Fixed { suggested, .. },
        ) => IterationCount::Fixed(suggested),
        (
            InteractionShortcutDecision::Fixed { iterations },
            InteractionShortcutCountSpec::Fixed { min, max, .. },
        ) if iterations >= min && iterations <= max => IterationCount::Fixed(iterations),
        (InteractionShortcutDecision::Fixed { .. }, _) => {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        (InteractionShortcutDecision::Decline, _) => unreachable!("decline returned above"),
    };

    let mut submitted = HashMap::with_capacity(pins.len());
    for pin in pins {
        if submitted.insert(pin.group, pin).is_some() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    let mut decisions = Vec::with_capacity(projection.points.len());
    let mut selected = 1u32;
    for (group, point) in projection.points.iter().enumerate() {
        let group = group as u32;
        if point.read_only {
            if submitted.remove(&group).is_some() {
                return Err(InteractionReasonCode::ConstraintUnsatisfied);
            }
            match point.kind {
                InteractionShortcutPointKind::ConvokeTaps => {
                    decisions.push(PinnedDecision::ConvokeTaps {
                        slot: point.slot.clone(),
                    });
                }
                InteractionShortcutPointKind::CleanupDiscard => {
                    decisions.push(PinnedDecision::CleanupDiscard {
                        slot: point.slot.clone(),
                    });
                }
                InteractionShortcutPointKind::ManaColor => {
                    let [candidate_index] = point.candidate_indices.as_slice() else {
                        return Err(InteractionReasonCode::InvalidAuthorityState);
                    };
                    let LoopShortcutCandidateValue::ManaColor(color) =
                        &projection.candidates[*candidate_index]
                    else {
                        return Err(InteractionReasonCode::InvalidAuthorityState);
                    };
                    decisions.push(PinnedDecision::ManaColor {
                        slot: point.slot.clone(),
                        color: *color,
                    });
                }
                // CR 733.2a: the confirmed period's own answer is the one its take performs.
                InteractionShortcutPointKind::MayChoice | InteractionShortcutPointKind::Order => {
                    let answer = period
                        .recorded_answers()
                        .and_then(|recorded| recorded_answer(recorded, &point.slot))
                        .filter(|pin| {
                            matches!(
                                (pin, point.kind),
                                (
                                    PinnedDecision::MayChoice { .. },
                                    InteractionShortcutPointKind::MayChoice
                                ) | (
                                    PinnedDecision::Order { .. },
                                    InteractionShortcutPointKind::Order
                                )
                            )
                        })
                        .ok_or(InteractionReasonCode::InvalidAuthorityState)?;
                    decisions.push(answer.clone());
                }
                InteractionShortcutPointKind::Targets
                | InteractionShortcutPointKind::Defender
                | InteractionShortcutPointKind::Mode
                | InteractionShortcutPointKind::UnlessBreak => {
                    return Err(InteractionReasonCode::InvalidAuthorityState);
                }
            }
            continue;
        }

        let pin = submitted
            .remove(&group)
            .ok_or(InteractionReasonCode::ConstraintUnsatisfied)?;
        // CR 733.2a: a SEQUENCED pin answers ONE target position with an ordered announcement
        // sequence, so its `choice_ids` may exceed the point's `max`. Every other pin decodes
        // exactly as before.
        let sequenced = !pin.amounts.is_empty() || pin.choice_ids.len() > point.max as usize;
        // CR 733.2a: a SEQUENCED pin is ONE target position's partition of a DECLARED count, and
        // nothing else. A multi-position slot needs a per-position carrier a flat list cannot
        // express, so it is refused rather than mis-read. Binding the count here carries "this
        // can only be a `Fixed` partition" in the type instead of in a comment.
        let sequenced_partition: Option<u32> = if sequenced {
            match (&count, &point.kind) {
                (
                    IterationCount::Fixed(declared),
                    InteractionShortcutPointKind::Targets | InteractionShortcutPointKind::Defender,
                ) if point.max == 1 => Some(*declared),
                _ => return Err(InteractionReasonCode::ConstraintUnsatisfied),
            }
        } else {
            None
        };
        if pin.choice_ids.len() < point.min as usize
            || (!sequenced && pin.choice_ids.len() > point.max as usize)
            || (point.unique
                && pin.choice_ids.iter().collect::<HashSet<_>>().len() != pin.choice_ids.len())
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        // CR 733.2a: `InteractionProgress.selected` counts POSITIONS ANSWERED. A sequenced pin
        // answers its point's positions, not one per subject in the sequence; charging the
        // sequence length would publish `selected > maximum`. On a flat pin the `.min` is the
        // identity, because the guard above already bounds the length by `point.max`.
        selected = selected
            .checked_add((pin.choice_ids.len() as u32).min(point.max))
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
        let candidate_indices = pin
            .choice_ids
            .iter()
            .map(|choice_id| {
                point
                    .candidate_indices
                    .iter()
                    .copied()
                    .find(|index| interaction_choice_id(interaction_id, 'k', *index) == *choice_id)
                    .ok_or(InteractionReasonCode::UnknownChoice)
            })
            .collect::<Result<Vec<_>, _>>()?;
        match point.kind {
            InteractionShortcutPointKind::Targets | InteractionShortcutPointKind::Defender => {
                let subjects = candidate_indices
                    .iter()
                    .map(|index| {
                        shortcut_announcement_subject(
                            &projection.candidates[*index],
                            authoritative_state,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let targets = if let Some(declared) = sequenced_partition {
                    vec![decode_sequenced_targets(declared, pin, subjects)?]
                } else {
                    // CR 400.7 vs CR 601.2c: an OBJECT position keeps the identity spelling it
                    // already had, re-bound through `decision_template::resolve_source`
                    // (battlefield-only). Any other subject answers its position through the
                    // one-entry `Ranking`, where `evaluate_schedule` judges it by
                    // `targeting::player_is_legal_target` rather than by existence alone. The
                    // ranked arm BINDS rather than names its variant: `evaluate_schedule`,
                    // `game::visibility` and `types::actions` each match `AnnouncementSubject`
                    // exhaustively, so a future subject variant still build-breaks where the
                    // decision belongs — at the resolver, not at this ingress.
                    subjects
                        .into_iter()
                        .map(|subject| match subject {
                            AnnouncementSubject::Object(source) => TargetPin::ByIdentity(source),
                            ranked => {
                                TargetPin::Scheduled(TargetSchedule::Constant(Ranking::one(ranked)))
                            }
                        })
                        .collect()
                };
                decisions.push(PinnedDecision::Targets {
                    slot: point.slot.clone(),
                    targets,
                });
            }
            InteractionShortcutPointKind::Mode => {
                let indices = candidate_indices
                    .iter()
                    .map(|index| match &projection.candidates[*index] {
                        LoopShortcutCandidateValue::Mode(mode) => Ok(*mode),
                        LoopShortcutCandidateValue::Target(TargetRef::Player(_))
                        | LoopShortcutCandidateValue::Target(TargetRef::Object(_))
                        | LoopShortcutCandidateValue::ConvokeObject(_)
                        | LoopShortcutCandidateValue::May(_)
                        | LoopShortcutCandidateValue::Unless(_)
                        | LoopShortcutCandidateValue::ManaColor(_) => {
                            Err(InteractionReasonCode::InvalidAuthorityState)
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                decisions.push(PinnedDecision::Mode {
                    slot: point.slot.clone(),
                    indices,
                });
            }
            InteractionShortcutPointKind::UnlessBreak => {
                let [candidate_index] = candidate_indices.as_slice() else {
                    return Err(InteractionReasonCode::ConstraintUnsatisfied);
                };
                let LoopShortcutCandidateValue::Unless(pay) =
                    &projection.candidates[*candidate_index]
                else {
                    return Err(InteractionReasonCode::InvalidAuthorityState);
                };
                decisions.push(PinnedDecision::UnlessBreak {
                    slot: point.slot.clone(),
                    pay: *pay,
                });
            }
            InteractionShortcutPointKind::ConvokeTaps
            | InteractionShortcutPointKind::ManaColor
            | InteractionShortcutPointKind::MayChoice
            | InteractionShortcutPointKind::Order
            | InteractionShortcutPointKind::CleanupDiscard => {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
        }
    }
    if !submitted.is_empty() {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }

    let sources = projection
        .points
        .iter()
        .map(|point| point.slot.source.clone())
        .collect::<Vec<_>>();
    let template = (!projection.points.is_empty()).then(|| DecisionTemplate {
        owner: aim.proposer,
        decisions,
        replay: ReplayMode::Scheduled {
            count: count.clone(),
        },
        key: DecisionGroupKey::from_sources(&sources, DecisionKind::LoopChoice),
    });
    if let Some(template) = &template {
        // CR 733.2a: validate over the range the ACCEPTED COUNT will drive. This decoder now
        // emits `TargetSchedule::Piecewise`, whose value at an index is not its value at index
        // 0, so an index-0-only check would accept a declaration whose driven image leaves the
        // offer's published legal set at an index the count reaches. The helper's precondition
        // — a count already bounded — is discharged here by the count-spec projection, which
        // computes `max = schema.deliverable_capacity.min(MAX_SHORTCUT_CYCLES)` and admits only that
        // window.
        //
        // The `required` slot list is still not derived here: `declaration_conforms` derives it
        // from the SAME `authoritative_schema` this site already passed.
        //
        // CR 733.2a: the preview and the submit paths share this chokepoint, and it asks the
        // declare handler's own question with the caller's evidence, so a declaration the handler
        // would refuse on that evidence fails here as this entry's `ConstraintUnsatisfied` rather
        // than the handler's priority handback. Of
        // `InteractionShortcutDecision`'s three variants, `AcceptSuggested` and `Fixed` both fall
        // through the pin loop above into this call — so the suggestion-count route is validated
        // here too — while `Decline` returns before any pin is read and reaches no conjunct.
        if period.performed.is_empty()
            && !declaration_conforms(
                authoritative_schema,
                template,
                crate::game::engine::shortcut_validated_range(&count, Some(template)),
                aim.clone(),
                period.recorded_answers(),
                authoritative_state,
            )
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
    }
    // CR 733.2a + CR 608.2b: on an offer whose period carries performances, a declaration
    // conforms iff its pins conform and, performed from the offer frame, it reaches the count.
    if !period.performed.is_empty()
        && !crate::game::engine::performance_conforms(
            authoritative_state,
            authoritative_schema,
            aim,
            period,
            template.as_ref(),
            &count,
            evidence,
        )
    {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let pin_minimum = projection
        .points
        .iter()
        .filter(|point| !point.read_only)
        .map(|point| point.min)
        .sum::<u32>();
    let pin_maximum = projection
        .points
        .iter()
        .filter(|point| !point.read_only)
        .map(|point| point.max)
        .sum::<u32>();
    Ok((
        GameAction::DeclareShortcut { count, template },
        InteractionProgress {
            selected,
            minimum: 1 + pin_minimum,
            maximum: Some(1 + pin_maximum),
            aggregate: None,
            confirmable: true,
        },
    ))
}

/// CR 601.2c + CR 508.1b: the announcement subject one `Targets`- or `Defender`-point candidate
/// names.
///
/// THE ONE PLACE THIS MODULE NAMES AN ANNOUNCEMENT SUBJECT. The per-position pin and the
/// sequenced pin both speak through it, so one announcement cannot acquire two spellings
/// depending on which shape carried it. A seat always takes the `AnnouncementSubject::Seat`
/// spelling, and the slot's point selects its authority: on a `Targets` point it is an announced
/// TARGET, judged by `targeting::player_is_legal_target` (CR 702.11c hexproof / CR 702.18a shroud
/// / CR 702.16b protection); on a `Defender` point it is a defender the attacking player chose
/// (CR 115.1), judged by existence alone. It is never the choice-class `TargetPin::Player`:
/// emitting that spelling here would select the authority by WHO SUBMITTED the answer rather than
/// by WHAT IT IS.
fn shortcut_announcement_subject(
    candidate: &LoopShortcutCandidateValue,
    state: &GameState,
) -> Result<AnnouncementSubject, InteractionReasonCode> {
    match candidate {
        LoopShortcutCandidateValue::Target(TargetRef::Player(player)) => {
            Ok(AnnouncementSubject::Seat(*player))
        }
        LoopShortcutCandidateValue::Target(TargetRef::Object(object_id)) => {
            let object = state
                .objects
                .get(object_id)
                .ok_or(InteractionReasonCode::ConstraintUnsatisfied)?;
            // CR 400.7: bind the submitted target to this object's current incarnation so a
            // zone change cannot silently retarget the replay.
            Ok(AnnouncementSubject::Object(
                crate::types::game_state::YieldTarget::ThisObject {
                    source_id: *object_id,
                    incarnation: Some(object.incarnation),
                    trigger_description: None,
                },
            ))
        }
        LoopShortcutCandidateValue::ConvokeObject(_)
        | LoopShortcutCandidateValue::Mode(_)
        | LoopShortcutCandidateValue::May(_)
        | LoopShortcutCandidateValue::Unless(_)
        | LoopShortcutCandidateValue::ManaColor(_) => {
            Err(InteractionReasonCode::InvalidAuthorityState)
        }
    }
}

/// CR 733.2a + CR 601.2c: decode ONE SEQUENCED `Targets` pin — a DECLARED count's partition
/// across an ordered announcement sequence for a SINGLE target position — into the one
/// `TargetPin` it names.
///
/// ONE MODE. `declared` is the count to partition: `amounts` partitions the sequence
/// one-for-one and in order, every part at least 1, summing to `declared`. Segment starts are
/// the running prefix sums, so the pin is a `TargetSchedule::Piecewise`. Positive parts summing
/// to `declared` put every segment start inside `0..declared`, which is the range
/// `game::engine::shortcut_validated_range` validates, so this producer can never mint a
/// `ScheduleExhausted`.
///
/// `Ranking::new` validates the sequence, and it is the only thing that can:
/// `loop_shortcut_projection` hard-codes `unique: false` into every `Targets` point it mints,
/// so `point.unique` cannot refuse a duplicate for any member of this class. Here the
/// duplicate-free clause is this ingress's deliberate restriction rather than a rule
/// consequence — two disjoint `Piecewise` segments naming one seat are two announcements at two
/// iterations, and the engine accepts that shape.
/// The admitted set is compositions of the declared count into positive parts over a
/// DUPLICATE-FREE subset of the published candidates. Non-contiguous allocations are foreclosed
/// here, and an authoring surface built on this ingress inherits the foreclosure.
///
/// The result is ONE `TargetPin`, so `declaration_conforms`' `targets.len()` window needs no
/// relaxation and none is made.
fn decode_sequenced_targets(
    declared: u32,
    pin: &InteractionShortcutPin,
    subjects: Vec<AnnouncementSubject>,
) -> Result<TargetPin, InteractionReasonCode> {
    let sequence =
        Ranking::new(subjects).map_err(|_| InteractionReasonCode::ConstraintUnsatisfied)?;
    // One amount per announced subject, in the sequence's own order. This conjunct also refuses
    // the amount-free sequence: `choice_ids` longer than the point's `max` with no declared
    // lengths cannot partition a finite count.
    if pin.amounts.len() != pin.choice_ids.len() {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let mut start = 0u32;
    let mut segments = Vec::with_capacity(pin.amounts.len());
    for (assignment, (choice_id, subject)) in pin
        .amounts
        .iter()
        .zip(pin.choice_ids.iter().zip(sequence.iter()))
    {
        // A composition's parts are POSITIVE: a zero is not a part of the declared count, and
        // it would also collide two segment starts.
        if assignment.choice_id != *choice_id || assignment.amount == 0 {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        segments.push((start, Ranking::one(subject.clone())));
        start = start
            .checked_add(assignment.amount)
            .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    }
    if start != declared {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    Ok(TargetPin::Scheduled(TargetSchedule::Piecewise(segments)))
}

fn decode_amount_assignments(
    interaction_id: &InteractionId,
    candidates: &[AssignmentCandidate],
    assignments: &[AmountAssignment],
) -> Result<Vec<(usize, u32)>, InteractionReasonCode> {
    let mut seen = HashSet::with_capacity(assignments.len());
    let mut decoded = Vec::with_capacity(assignments.len());
    for assignment in assignments {
        if assignment.amount == 0 {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        let index = (0..candidates.len())
            .find(|index| {
                interaction_choice_id(interaction_id, 'a', *index) == assignment.choice_id
            })
            .ok_or(InteractionReasonCode::UnknownChoice)?;
        if !seen.insert(index) || assignment.amount > candidates[index].available {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        decoded.push((index, assignment.amount));
    }
    Ok(decoded)
}

fn decoded_total(decoded: &[(usize, u32)]) -> Result<u32, InteractionReasonCode> {
    crate::game::ability_utils::checked_division_total(decoded.iter().map(|(_, amount)| *amount))
        .ok_or(InteractionReasonCode::PayloadTooLarge)
}

fn amount_assignment_capacity(
    amounts: impl IntoIterator<Item = u32>,
    max_total: u32,
) -> Result<(u32, u32), InteractionReasonCode> {
    let total = crate::game::ability_utils::checked_division_total(amounts)
        .ok_or(InteractionReasonCode::PayloadTooLarge)?;
    let remaining = max_total
        .checked_sub(total)
        .ok_or(InteractionReasonCode::ConstraintUnsatisfied)?;
    Ok((total, remaining))
}

/// Control state for an amount editor with a shared minimum and optional shared cap.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AmountAssignmentControls {
    pub remaining: Option<u32>,
    pub confirmable: bool,
    pub exact_confirmable: bool,
    pub rows: Vec<AmountAssignmentRowControls>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AmountAssignmentRowControls {
    pub can_increment: bool,
    pub can_decrement: bool,
}

/// Project the controls against the published row limits, shared minimum and
/// shared cap. Both the opaque amount interaction and the raw removal prompt
/// carry these bounds. A draft below `min_total` stays editable but is not
/// confirmable. This stateless projection never submits or mutates a game action.
pub fn project_amount_assignment_controls(
    rows: &[(u32, u32)],
    min_total: u32,
    max_total: Option<u32>,
) -> AmountAssignmentControls {
    let assigned = amount_assignment_capacity(
        rows.iter().map(|(_, amount)| *amount),
        max_total.unwrap_or(u32::MAX),
    )
    .ok();
    let capacity = assigned.map(|(_, remaining)| remaining);
    let within_limits = capacity.is_some() && rows.iter().all(|(max, amount)| amount <= max);
    let confirmable = within_limits && assigned.is_some_and(|(total, _)| total >= min_total);
    let remaining = max_total.and(capacity);
    AmountAssignmentControls {
        remaining,
        confirmable,
        exact_confirmable: confirmable && remaining == Some(0),
        rows: rows
            .iter()
            .map(|(max, amount)| AmountAssignmentRowControls {
                can_increment: within_limits && *amount < *max && capacity.is_some_and(|n| n > 0),
                can_decrement: *amount > 0,
            })
            .collect(),
    }
}

fn amount_assignment_decline_choice(
    interaction_id: &InteractionId,
    action: AmountAssignmentAction<'_>,
) -> Option<InteractionChoiceId> {
    match action {
        AmountAssignmentAction::RemoveCounters {
            optionality: AnswerOptionality::Optional,
        } => Some(interaction_choice_id(interaction_id, 'd', 0)),
        AmountAssignmentAction::RemoveCounters {
            optionality: AnswerOptionality::Mandatory,
        }
        | AmountAssignmentAction::BlockerDamage
        | AmountAssignmentAction::DistributeAmong(_)
        | AmountAssignmentAction::MoveCounters => None,
    }
}

fn materialize_amount_assignment_response(
    interaction_id: &InteractionId,
    projection: &AmountAssignmentProjection<'_>,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    if let InteractionResponse::Choose { choice_id } = response {
        if amount_assignment_decline_choice(interaction_id, projection.action).as_ref()
            == Some(choice_id)
        {
            return Ok((
                GameAction::ChooseCountersToRemove {
                    response: CounterRemovalResponse::Decline,
                },
                InteractionProgress {
                    selected: 0,
                    minimum: 0,
                    maximum: Some(projection.max_total),
                    aggregate: Some(0),
                    confirmable: true,
                },
            ));
        }
    }
    let InteractionResponse::AssignAmounts { assignments } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    let decoded = decode_amount_assignments(interaction_id, &projection.candidates, assignments)?;
    if matches!(
        projection.action,
        AmountAssignmentAction::DistributeAmong(DistributionCoverage::EveryRecipient)
    ) && decoded.len() != projection.candidates.len()
    {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let (total, _) = amount_assignment_capacity(
        decoded.iter().map(|(_, amount)| *amount),
        projection.max_total,
    )?;
    if total < projection.min_total || projection.exact_total.is_some_and(|exact| total != exact) {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let action = match projection.action {
        AmountAssignmentAction::BlockerDamage => GameAction::AssignBlockerDamage {
            assignments: decoded
                .iter()
                .map(|(index, amount)| match projection.candidates[*index].kind {
                    AssignmentCandidateKind::Object(object_id) => Ok((object_id, *amount)),
                    _ => Err(InteractionReasonCode::MalformedResponse),
                })
                .collect::<Result<_, _>>()?,
        },
        // CR 614.9: the opaque reply names only positive shares. Restore the
        // published positions so repeated recipients remain distinguishable.
        AmountAssignmentAction::DistributeAmong(DistributionCoverage::Occurrences(rows)) => {
            let mut distribution: Vec<_> =
                rows.iter().map(|row| (row.recipient.clone(), 0)).collect();
            for &(index, amount) in &decoded {
                distribution[index].1 = amount;
            }
            GameAction::DistributeAmong { distribution }
        }
        AmountAssignmentAction::DistributeAmong(
            DistributionCoverage::EveryRecipient | DistributionCoverage::AnySubset,
        ) => GameAction::DistributeAmong {
            distribution: decoded
                .iter()
                .map(
                    |(index, amount)| match &projection.candidates[*index].kind {
                        AssignmentCandidateKind::Target(target) => Ok((target.clone(), *amount)),
                        _ => Err(InteractionReasonCode::MalformedResponse),
                    },
                )
                .collect::<Result<_, _>>()?,
        },
        AmountAssignmentAction::MoveCounters => GameAction::ChooseCounterMoveDistribution {
            selections: decoded
                .iter()
                .map(
                    |(index, amount)| match &projection.candidates[*index].kind {
                        AssignmentCandidateKind::CounterMove {
                            destination_id,
                            counter_type,
                        } => Ok(CounterMoveChoice {
                            destination_id: *destination_id,
                            counter_type: counter_type.clone(),
                            count: *amount,
                        }),
                        _ => Err(InteractionReasonCode::MalformedResponse),
                    },
                )
                .collect::<Result<_, _>>()?,
        },
        AmountAssignmentAction::RemoveCounters { .. } => GameAction::ChooseCountersToRemove {
            response: CounterRemovalResponse::Remove(
                decoded
                    .iter()
                    .map(
                        |(index, amount)| match &projection.candidates[*index].kind {
                            AssignmentCandidateKind::CounterRemove {
                                object_id,
                                counter_type,
                            } => Ok(CounterCostChoice {
                                object_id: *object_id,
                                counter_type: counter_type.clone(),
                                count: *amount,
                            }),
                            AssignmentCandidateKind::Object(_)
                            | AssignmentCandidateKind::Target(_)
                            | AssignmentCandidateKind::CounterMove { .. } => {
                                Err(InteractionReasonCode::MalformedResponse)
                            }
                        },
                    )
                    .collect::<Result<_, _>>()?,
            ),
        },
    };
    Ok((
        action,
        InteractionProgress {
            selected: decoded.len().min(u32::MAX as usize) as u32,
            minimum: projection.min_total,
            maximum: Some(projection.max_total),
            aggregate: i32::try_from(total).ok(),
            confirmable: true,
        },
    ))
}

fn materialize_damage_assignment_response(
    interaction_id: &InteractionId,
    projection: &DamageAssignmentProjection,
    response: &InteractionResponse,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let InteractionResponse::AssignDamage { mode, assignments } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    if !projection.modes.contains(mode) {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    if *mode == InteractionDamageAssignmentMode::AsThoughUnblocked {
        if !assignments.is_empty() {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((
            GameAction::AssignCombatDamage {
                mode: CombatDamageAssignmentMode::AsThoughUnblocked,
                assignments: Vec::new(),
                trample_damage: 0,
                controller_damage: 0,
            },
            InteractionProgress {
                selected: 0,
                minimum: 0,
                maximum: Some(0),
                aggregate: Some(0),
                confirmable: true,
            },
        ));
    }
    let decoded = decode_amount_assignments(interaction_id, &projection.candidates, assignments)?;
    let total = decoded_total(&decoded)?;
    if total != projection.total {
        return Err(InteractionReasonCode::ConstraintUnsatisfied);
    }
    let mut blocker_assignments = Vec::new();
    let mut trample_damage = 0;
    let mut controller_damage = 0;
    for (index, amount) in decoded {
        if index < projection.blocker_count {
            let AssignmentCandidateKind::Object(object_id) = projection.candidates[index].kind
            else {
                return Err(InteractionReasonCode::MalformedResponse);
            };
            blocker_assignments.push((object_id, amount));
        } else if projection.has_trample_target && index == projection.blocker_count {
            trample_damage = amount;
        } else if projection.has_controller_target {
            controller_damage = amount;
        } else {
            return Err(InteractionReasonCode::MalformedResponse);
        }
    }
    Ok((
        GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: blocker_assignments,
            trample_damage,
            controller_damage,
        },
        InteractionProgress {
            selected: assignments.len().min(u32::MAX as usize) as u32,
            minimum: projection.total,
            maximum: Some(projection.total),
            aggregate: i32::try_from(total).ok(),
            confirmable: true,
        },
    ))
}

fn materialize_response(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    interaction_id: &InteractionId,
    response: &InteractionResponse,
    evidence: crate::game::engine::ShortcutEvidence,
) -> Result<(GameAction, InteractionProgress), InteractionReasonCode> {
    let semantic_owner = authoritative_state
        .active_interaction_slots
        .iter()
        .find(|slot| slot.interaction_id == *interaction_id)
        .map(|slot| PlayerId(slot.semantic_owner))
        .ok_or(InteractionReasonCode::StaleInteraction)?;
    // The engine-authored Pass turn is a standing install, not a choice in the
    // live response model: its dedicated opaque choice becomes `SetAutoPass`.
    // Recognize it before response-model dispatch because the declaration
    // boundaries (`DeclareAttackers`/`DeclareBlockers`) select models that
    // return through their own handler long before the standalone pass branch.
    // Recheck the same admission predicate the producer asked, against the
    // slot's authenticated submitter.
    if matches!(
        response,
        InteractionResponse::Choose { choice_id }
            if *choice_id == pass_turn_choice_id(interaction_id)
    ) {
        let actor = interaction_submitter_for_owner(authoritative_state, semantic_owner);
        if super::engine::pass_turn_install_seat(authoritative_state, actor) != Some(semantic_owner)
        {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((
            super::engine::pass_turn_action(),
            InteractionProgress::default(),
        ));
    }
    match human_response_model(&filtered_state.waiting_for, semantic_owner) {
        HumanResponseModel::LibraryTopArrangement => {
            let InteractionResponse::LibraryTopArrangement { arrangements } = response else {
                return Err(InteractionReasonCode::UnsupportedResponse);
            };
            let WaitingFor::LibraryTopArrangement { sets, .. } = &authoritative_state.waiting_for
            else {
                return Err(InteractionReasonCode::StaleInteraction);
            };
            let arrangements: Vec<_> = arrangements
                .iter()
                .map(|entry| crate::types::actions::LibraryTopArrangement {
                    holder: PlayerId(entry.holder),
                    top: entry.top.iter().copied().map(ObjectId).collect(),
                    bottom: entry.bottom.iter().copied().map(ObjectId).collect(),
                })
                .collect();
            super::engine_resolution_choices::validate_library_top_arrangement(
                authoritative_state,
                sets,
                &arrangements,
            )
            .map_err(|_| InteractionReasonCode::ConstraintUnsatisfied)?;
            return Ok((
                GameAction::ArrangeLibraryTop { arrangements },
                InteractionProgress {
                    confirmable: true,
                    ..InteractionProgress::default()
                },
            ));
        }
        HumanResponseModel::Terminal => return Err(InteractionReasonCode::UnsupportedResponse),
        HumanResponseModel::TriggerOrder => {
            let projection = trigger_order_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_trigger_order_response(interaction_id, &projection, response);
        }
        HumanResponseModel::CoinKeepGroups => {
            let projection = coin_keep_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_coin_keep_response(interaction_id, &projection, response);
        }
        HumanResponseModel::DieIgnoreSequence => {
            let projection = die_ignore_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_die_ignore_response(interaction_id, &projection, response);
        }
        HumanResponseModel::TargetSequence => {
            let projection = target_sequence_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_target_sequence_response(interaction_id, &projection, response);
        }
        HumanResponseModel::CategorySelection => {
            let projection = category_selection_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_category_selection_response(interaction_id, &projection, response);
        }
        HumanResponseModel::CombatRelations(expected_action) => {
            let projection =
                combat_relation_projection(&filtered_state.waiting_for, expected_action)?
                    .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_combat_relation_response(interaction_id, &projection, response);
        }
        HumanResponseModel::ManaGroups(expected_action) => {
            let projection = mana_group_projection(
                &filtered_state.waiting_for,
                expected_action,
                filtered_state.pending_cast.as_deref(),
            )?
            .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_mana_group_response(
                interaction_id,
                &projection,
                &filtered_state.waiting_for,
                response,
            );
        }
        HumanResponseModel::ModeSequence => {
            let projection = mode_sequence_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_mode_sequence_response(interaction_id, &projection, response);
        }
        HumanResponseModel::OutsideSelection => {
            let projection = outside_selection_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_outside_selection_response(interaction_id, &projection, response);
        }
        HumanResponseModel::TextChoice => {
            let projection = text_choice_projection(&filtered_state.waiting_for, filtered_state)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_text_choice_response(&projection, response);
        }
        HumanResponseModel::ShortcutReply => {
            let projection = shortcut_reply_projection(&filtered_state.waiting_for)
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_shortcut_reply_response(projection, response);
        }
        HumanResponseModel::DirectChoices => {
            let projection = direct_choice_projection(
                &filtered_state.waiting_for,
                filtered_state,
                authoritative_state,
                semantic_owner,
            )?
            .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_direct_choice_response(interaction_id, &projection, response);
        }
        HumanResponseModel::SideboardPartition => {
            let projection =
                sideboard_projection(&filtered_state.waiting_for, filtered_state, semantic_owner)?
                    .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_sideboard_response(interaction_id, &projection, response);
        }
        HumanResponseModel::NumberRange(expected_action) => {
            let projection = number_projection(&filtered_state.waiting_for)
                .filter(|projection| projection.action == expected_action)
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            if let InteractionResponse::Choose { choice_id } = response {
                if let Some((_, action)) = number_alternative(filtered_state, interaction_id)
                    .filter(|(choice, _)| choice.id == *choice_id)
                {
                    return Ok((action, InteractionProgress::default()));
                }
            }
            return materialize_number_response(projection, response);
        }
        HumanResponseModel::LoopShortcut => {
            let projection = loop_shortcut_projection(&filtered_state.waiting_for)?;
            let WaitingFor::LoopShortcut {
                proposer,
                schema,
                certificate,
                declaration,
                period,
                ..
            } = &authoritative_state.waiting_for
            else {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            };
            if *proposer != semantic_owner {
                return Err(InteractionReasonCode::InvalidAuthorityState);
            }
            // CR 733.2a: a pin naming nothing over the offer's one announced-target point is
            // completed with the offer's own canonical split BEFORE legality, so the preview and
            // the submit paths — which share this chokepoint — answer one question.
            let completed = completed_shortcut_declaration(interaction_id, &projection, response);
            return materialize_loop_shortcut_response(
                interaction_id,
                &projection,
                crate::analysis::decision_template::AimContext {
                    proposer: *proposer,
                    per_cycle: certificate.per_cycle.as_ref(),
                    published: declaration.as_ref(),
                },
                period,
                schema,
                authoritative_state,
                completed.as_ref().unwrap_or(response),
                evidence,
            );
        }
        HumanResponseModel::AmountAssignments => {
            let projection = amount_assignment_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_amount_assignment_response(interaction_id, &projection, response);
        }
        HumanResponseModel::DamageAssignments => {
            let projection = damage_assignment_projection(&filtered_state.waiting_for)?
                .ok_or(InteractionReasonCode::UnsupportedResponse)?;
            return materialize_damage_assignment_response(interaction_id, &projection, response);
        }
        HumanResponseModel::ExactCandidates(AuditedExactCandidates)
        | HumanResponseModel::Select
        | HumanResponseModel::AssignAmounts => {}
    }
    if let Some(projection) =
        counter_distribution_projection(&filtered_state.waiting_for, filtered_state)?
    {
        return materialize_counter_response(interaction_id, &projection, response);
    }
    if let Some(selection) =
        selection_projection(&filtered_state.waiting_for, filtered_state, semantic_owner)?
    {
        let InteractionResponse::Select { choice_ids } = response else {
            return Err(InteractionReasonCode::MalformedResponse);
        };
        let selected = selected_objects_from_ids(interaction_id, &selection, choice_ids)?;
        let progress = selection_progress(
            &selection,
            &selected,
            &filtered_state.waiting_for,
            filtered_state,
        );
        if !progress.confirmable {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((selection_action(&selection, selected)?, progress));
    }

    let InteractionResponse::Choose { choice_id } = response else {
        return Err(InteractionReasonCode::MalformedResponse);
    };
    // The standalone pass must work even when enumerating all candidates
    // would exceed the payload budget. Slot and submitter are authenticated
    // before materialization; recheck the pending owner's legality here.
    if matches!(authoritative_state.waiting_for, WaitingFor::Priority { .. })
        && *choice_id == pass_choice_id(interaction_id, authoritative_state)
    {
        if !super::priority::pass_offered(authoritative_state, semantic_owner) {
            return Err(InteractionReasonCode::ConstraintUnsatisfied);
        }
        return Ok((GameAction::PassPriority, InteractionProgress::default()));
    }
    let candidates = actor_candidates(authoritative_state, semantic_owner)?;
    let action = candidates
        .iter()
        .enumerate()
        .find(|(index, candidate)| {
            exact_choice_id(
                interaction_id,
                *index,
                &candidate.action,
                authoritative_state,
            ) == *choice_id
        })
        .map(|(_, candidate)| candidate.action.clone())
        .ok_or(InteractionReasonCode::UnknownChoice)?;
    Ok((action, InteractionProgress::default()))
}

fn preview_outcome(
    before: &GameState,
    after: &GameState,
    interaction_id: &InteractionId,
) -> InteractionOutcomeCode {
    if after
        .active_interaction_slots
        .iter()
        .any(|slot| slot.interaction_id == *interaction_id)
    {
        InteractionOutcomeCode::Preserved
    } else if matches!(after.waiting_for, WaitingFor::GameOver { .. }) {
        InteractionOutcomeCode::Terminal
    } else if after.active_interaction_slots.is_empty() {
        InteractionOutcomeCode::Cleared
    } else if std::mem::discriminant(&before.waiting_for)
        == std::mem::discriminant(&after.waiting_for)
    {
        InteractionOutcomeCode::Replaced
    } else {
        InteractionOutcomeCode::Advanced
    }
}

/// What committing `action` would do, read off a throwaway authoritative clone. A loop-shortcut
/// answer is read from the offer's measured evidence instead, so a preview never
/// performs a repetition or takes the shortcut; it reports a take as advancing past the window,
/// since only performing the take tells a game it ends from one it returns to priority. A
/// secret ballot also reports advancing: what the last one leads to would give the others away.
fn preview_action_outcome(
    state: &GameState,
    actor: PlayerId,
    semantic_owner: PlayerId,
    action: GameAction,
    interaction_id: &InteractionId,
) -> Result<InteractionOutcomeCode, EngineError> {
    use crate::game::engine::{shortcut_step, ShortcutEvidence, ShortcutStep};
    if let Some(step) = shortcut_step(state, &action, ShortcutEvidence::Measured) {
        return step.map(|step| match (step, &state.waiting_for) {
            (ShortcutStep::Polls { .. }, WaitingFor::RespondToShortcut { .. }) => {
                InteractionOutcomeCode::Replaced
            }
            (ShortcutStep::HandsBack | ShortcutStep::Polls { .. } | ShortcutStep::Takes, _) => {
                InteractionOutcomeCode::Advanced
            }
        });
    }
    let mut projected = state.clone();
    apply_interaction_for_simulation(&mut projected, actor, semantic_owner, action)?;
    if super::effects::vote::hides_ballots(state) {
        return Ok(InteractionOutcomeCode::Advanced);
    }
    Ok(preview_outcome(state, &projected, interaction_id))
}

/// Preview a response by materializing the exact engine action and applying it
/// to a throwaway authoritative clone. No global-concede action is ever minted
/// by the interaction candidate set, so it can never serve as a progress witness.
pub fn preview_interaction(
    state: &GameState,
    actor: PlayerId,
    request: &InteractionPreviewRequest,
) -> InteractionPreview {
    let rejected = |reason, progress| InteractionPreview {
        request_id: request.request_id.clone(),
        interaction_id: request.interaction_id.clone(),
        status: InteractionPreviewStatus::Rejected { reason },
        progress,
        outcome: InteractionOutcomeCode::Rejected,
        summaries: vec![InteractionSummaryCode::ConfirmUnavailable],
        shortcut_preview: None,
    };

    if bound_string(request.request_id.as_str())
        .and_then(|_| bound_string(request.interaction_id.as_str()))
        .and_then(|_| validate_response_bounds(&request.response))
        .is_err()
    {
        return rejected(
            InteractionReasonCode::PayloadTooLarge,
            InteractionProgress::default(),
        );
    }
    let semantic_owner = match slot_for_submission(state, actor, &request.interaction_id) {
        Ok(slot) => PlayerId(slot.semantic_owner),
        Err(reason) => return rejected(reason, InteractionProgress::default()),
    };
    let filtered = visibility::filter_state_for_viewer(state, actor);
    let (action, progress) = match materialize_response(
        state,
        &filtered,
        &request.interaction_id,
        &request.response,
        crate::game::engine::ShortcutEvidence::Measured,
    ) {
        Ok(materialized) => materialized,
        Err(reason) => return rejected(reason, InteractionProgress::default()),
    };
    match preview_action_outcome(
        state,
        actor,
        semantic_owner,
        action,
        &request.interaction_id,
    ) {
        Ok(outcome) => InteractionPreview {
            request_id: request.request_id.clone(),
            interaction_id: request.interaction_id.clone(),
            status: InteractionPreviewStatus::Confirmable,
            progress: InteractionProgress {
                confirmable: true,
                ..progress
            },
            outcome,
            summaries: vec![
                InteractionSummaryCode::ConfirmAvailable,
                InteractionSummaryCode::Progress,
            ],
            shortcut_preview: declared_shortcut_preview(
                &filtered.waiting_for,
                &request.interaction_id,
                &request.response,
            ),
        },
        Err(_) => rejected(InteractionReasonCode::ReducerRejected, progress),
    }
}

/// Preview an opaque interaction while returning the same safe rejection DTO
/// used by ordinary actions. Failures before an interaction response has been
/// materialized intentionally carry no object ids; the capability itself is
/// opaque and must not reveal the rejected opportunity's contents.
pub fn preview_interaction_with_rejection(
    state: &GameState,
    actor: PlayerId,
    request: &InteractionPreviewRequest,
) -> Result<InteractionPreview, ActionRejection> {
    bound_string(request.request_id.as_str())
        .and_then(|_| bound_string(request.interaction_id.as_str()))
        .and_then(|_| validate_response_bounds(&request.response))
        .map_err(action_rejection_for_interaction_reason)?;
    let semantic_owner = slot_for_submission(state, actor, &request.interaction_id)
        .map_err(action_rejection_for_interaction_reason)?
        .semantic_owner;
    let filtered = visibility::filter_state_for_viewer(state, actor);
    let (action, progress) = materialize_response(
        state,
        &filtered,
        &request.interaction_id,
        &request.response,
        crate::game::engine::ShortcutEvidence::Measured,
    )
    .map_err(action_rejection_for_interaction_reason)?;
    let related_object_ids = action.related_object_ids();
    let outcome = preview_action_outcome(
        state,
        actor,
        PlayerId(semantic_owner),
        action,
        &request.interaction_id,
    )
    .map_err(|error| {
        visibility::filter_action_rejection_for_viewer(
            state,
            actor,
            &action_rejection_for_engine_error(&error, related_object_ids),
        )
    })?;
    Ok(InteractionPreview {
        request_id: request.request_id.clone(),
        interaction_id: request.interaction_id.clone(),
        status: InteractionPreviewStatus::Confirmable,
        progress: InteractionProgress {
            confirmable: true,
            ..progress
        },
        outcome,
        summaries: vec![
            InteractionSummaryCode::ConfirmAvailable,
            InteractionSummaryCode::Progress,
        ],
        shortcut_preview: declared_shortcut_preview(
            &filtered.waiting_for,
            &request.interaction_id,
            &request.response,
        ),
    })
}

/// Materialize the `GameAction` an interaction response denotes, **without**
/// applying it.
///
/// [`submit_interaction`] is the mutating path and delegates here for everything
/// up to the reducer, so the two cannot drift. This variant exists for consumers
/// that own their own dispatch and need the action itself — the ManaBrew adapter
/// translates a client's prompt answer into a `GameAction` and returns it to its
/// caller rather than applying it.
///
/// Such a consumer must never re-derive this mapping. `materialize_response`
/// matches exhaustively on `HumanResponseModel` with no catch-all arm, so the
/// compiler forces every new decision family through it; a reimplementation
/// living outside the engine would keep compiling while silently going stale.
///
/// Dropping the mutation does not weaken authorization. `slot_for_submission`
/// still authenticates `actor` against the slot, so this cannot be used to
/// materialize a decision that belongs to another player.
pub fn resolve_interaction_response(
    state: &GameState,
    actor: PlayerId,
    submission: &InteractionSubmission,
) -> Result<GameAction, InteractionSubmitError> {
    resolve_with_evidence(
        state,
        actor,
        submission,
        crate::game::engine::ShortcutEvidence::Performed,
    )
}

fn resolve_with_evidence(
    state: &GameState,
    actor: PlayerId,
    submission: &InteractionSubmission,
    evidence: crate::game::engine::ShortcutEvidence,
) -> Result<GameAction, InteractionSubmitError> {
    bound_interaction_submission(submission)?;
    slot_for_submission(state, actor, &submission.interaction_id)?;
    let filtered = visibility::filter_state_for_viewer(state, actor);
    let (action, _) = materialize_response(
        state,
        &filtered,
        &submission.interaction_id,
        &submission.response,
        evidence,
    )?;
    Ok(action)
}

/// CR 733.2a: a submitted shortcut declaration is performed once, before the ingress decides it,
/// and the receipt that performance leaves is what the ingress and the reducer read.
fn record_submitted_answer(
    state: &mut GameState,
    actor: PlayerId,
    submission: &InteractionSubmission,
) {
    if !matches!(submission.response, InteractionResponse::Shortcut { .. }) {
        return;
    }
    if let Ok(action) = resolve_with_evidence(
        state,
        actor,
        submission,
        crate::game::engine::ShortcutEvidence::Measured,
    ) {
        crate::game::engine::record_answer_receipt(state, &action);
    }
}

/// Hidden engine-only submission entry point. The opaque interaction and choice
/// IDs are looked up against current trusted state, authorization is rechecked,
/// projection is recomputed from a viewer-filtered clone, and the materialized
/// action enters the same actor guard/reducer/outward boundary as legacy actions.
pub fn submit_interaction(
    state: &mut GameState,
    actor: PlayerId,
    submission: InteractionSubmission,
) -> Result<AppliedInteraction, InteractionSubmitError> {
    record_submitted_answer(state, actor, &submission);
    let action = resolve_interaction_response(state, actor, &submission)?;
    // Re-read the slot rather than threading it out of `resolve_*`: keeping that
    // function's return to the action alone is what makes it usable as a public
    // seam. The lookup is a scan of `active_interaction_slots`, which holds one
    // slot per pending decision, and it has already succeeded once here.
    let semantic_owner =
        PlayerId(slot_for_submission(state, actor, &submission.interaction_id)?.semantic_owner);
    let result = apply_interaction(state, actor, semantic_owner, action.clone()).map_err(
        |_error: EngineError| InteractionSubmitError {
            code: InteractionReasonCode::ReducerRejected,
        },
    )?;
    Ok(AppliedInteraction {
        action,
        semantic_owner,
        result,
    })
}

/// Submits an opaque interaction with stable rejection metadata. The legacy
/// [`submit_interaction`] result remains unchanged for existing transports.
///
/// `submitted_at_ms` is the host's trusted ingress instant for this submission,
/// in the epoch-millisecond domain. Un-card (no CR entry): a projected spoken
/// saying carries no instant of its own (the projection never reads a clock),
/// so the host's ingress time is stamped onto the materialized action here,
/// after the opaque choice was matched against current state and before the
/// reducer judges it — the same stamp a direct `SayPhrase` receives.
pub fn submit_interaction_with_rejection(
    state: &mut GameState,
    actor: PlayerId,
    submission: InteractionSubmission,
    submitted_at_ms: u64,
) -> Result<AppliedInteraction, ActionRejection> {
    record_submitted_answer(state, actor, &submission);
    let action = resolve_interaction_response(state, actor, &submission)
        .map_err(|error| action_rejection_for_interaction_reason(error.code))?
        .stamped_by_host(submitted_at_ms);
    let semantic_owner = PlayerId(
        slot_for_submission(state, actor, &submission.interaction_id)
            .map_err(action_rejection_for_interaction_reason)?
            .semantic_owner,
    );
    let result = apply_interaction_with_rejection(state, actor, semantic_owner, action.clone())?;
    Ok(AppliedInteraction {
        action,
        semantic_owner,
        result,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::effects::dig::constrained_dig_fixture::{
        budget_dig, budget_le_4, resolve_dig, BudgetPile, P0,
    };
    use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
    use crate::types::game_state::{DistributionScope, DistributionUnit};

    #[test]
    fn typed_mana_restriction_preserves_non_spell_payment_scope() {
        for (ability, serialized_scope) in [
            (AbilityActivationScope::Any, "any"),
            (
                AbilityActivationScope::AnyNonSpellPayment,
                "anyNonSpellPayment",
            ),
        ] {
            let projected =
                interaction_mana_restriction(&ManaRestriction::OnlyForTypeSpellsOrAbilities {
                    spell_type: "Artifact".to_string(),
                    ability,
                });
            let wire = serde_json::to_value(&projected).unwrap();
            assert_eq!(
                wire,
                serde_json::json!({
                    "type": "onlyForTypeSpellsOrAbilities",
                    "data": { "spellType": "Artifact", "ability": serialized_scope }
                })
            );
            assert_eq!(
                serde_json::from_value::<InteractionManaRestriction>(wire).unwrap(),
                projected
            );
        }
    }

    /// Phase's withdrawal policy: the mana-payment direct action window offers
    /// CancelCast only while the pending root has not committed an activation
    /// cost. A cost component commits once it is paid during the activation's
    /// total-cost payment (CR 601.2h + CR 602.2b).
    #[test]
    fn mana_payment_direct_actions_offer_cancel_only_before_activation_commit() {
        let build = |committed: bool| {
            let mut state = GameState::new_two_player(1);
            state.waiting_for = WaitingFor::ManaPayment {
                player: PlayerId(0),
                convoke_mode: None,
            };
            let mut pending = PendingCast::new(
                ObjectId(1),
                crate::types::identifiers::CardId(1),
                ResolvedAbility::new(Effect::NoOp, Vec::new(), ObjectId(1), PlayerId(0)),
                crate::types::mana::ManaCost::NoCost,
            );
            pending.activation_cost_committed = committed;
            state.pending_cast = Some(Box::new(pending));
            state
        };
        for (committed, expect_cancel) in [(false, true), (true, false)] {
            let state = build(committed);
            let actions = mana_payment_direct_actions(&state, PlayerId(0), None)
                .expect("empty board mana payment projects");
            assert!(actions.contains(&GameAction::PassPriority));
            assert_eq!(actions.contains(&GameAction::CancelCast), expect_cancel);
        }
    }

    /// V5i: CR 608.2d — a resolution-time division is among ANY number of its
    /// candidates, so a response assigning the whole total to a strict subset
    /// materializes; CR 601.2d — the announce-time sibling still requires every
    /// announced target to receive a share.
    #[test]
    fn distribute_among_projection_admits_subsets_only_for_resolution_candidates() {
        let targets = vec![
            TargetRef::Object(ObjectId(31)),
            TargetRef::Object(ObjectId(32)),
        ];
        let wait = |scope: DistributionScope| WaitingFor::DistributeAmong {
            player: PlayerId(1),
            total: 3,
            targets: targets.clone(),
            unit: DistributionUnit::Damage,
            scope,
        };
        let pending = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(30),
            PlayerId(0),
        );
        let interaction_id = InteractionId("t.0.0".to_string());
        let subset = InteractionResponse::AssignAmounts {
            assignments: vec![AmountAssignment {
                choice_id: interaction_choice_id(&interaction_id, 'a', 0),
                amount: 3,
            }],
        };

        let resolution_wait = wait(DistributionScope::ResolutionCandidates {
            pending_effect: Box::new(pending),
        });
        let resolution = amount_assignment_projection(&resolution_wait)
            .expect("projection")
            .expect("DistributeAmong projects amount assignments");
        let (action, _) =
            materialize_amount_assignment_response(&interaction_id, &resolution, &subset)
                .expect("a subset is a legal resolution-time division");
        assert_eq!(
            action,
            GameAction::DistributeAmong {
                distribution: vec![(targets[0].clone(), 3)],
            }
        );

        let announced_wait = wait(DistributionScope::AnnouncedTargets);
        let announced = amount_assignment_projection(&announced_wait)
            .expect("projection")
            .expect("DistributeAmong projects amount assignments");
        assert_eq!(
            materialize_amount_assignment_response(&interaction_id, &announced, &subset)
                .map(|(action, _)| action),
            Err(InteractionReasonCode::ConstraintUnsatisfied),
            "every announced target must receive a share"
        );
    }

    /// CR 733.2a: a growing period's preview states the sum of its repetitions — P1 losing 9, then
    /// 10, 11 and 12 previews −42 over four, not four times the first repetition's −9.
    #[test]
    fn a_growing_period_previews_the_sum_of_its_repetitions() {
        use crate::analysis::resource::{PeriodicDelta, ResourceVector};
        let life = |loss: i64| ResourceVector {
            life: BTreeMap::from([(PlayerId(1), -loss)]),
            ..ResourceVector::default()
        };
        let periodic = PeriodicDelta {
            delta: life(9),
            growth: life(1),
            ..PeriodicDelta::default()
        };
        assert_eq!(
            shortcut_preview_entries(&periodic, 4, None),
            vec![InteractionShortcutPreviewEntry {
                family: InteractionShortcutPreviewFamily::Life,
                player: Some(1),
                amount: -42,
            }]
        );
    }

    /// CR 119.3 + CR 733.2a: a growing charge lands on each seat as the repetitions the
    /// declaration allocates it, in order — P1 losing 9 a repetition, growing by 1, puts 9 on the
    /// seat of the first repetition and 10, 11 and 12 on the seat of the next three; with the
    /// trigger on the stack latched on P2, P2 takes the first and the last two.
    #[test]
    fn a_growing_charged_slot_spreads_each_repetitions_own_charge() {
        use crate::analysis::decision_template::{ChoicePoint, DecisionSlot};
        use crate::analysis::resource::{PeriodicDelta, ResourceVector};
        let life = |loss: i64| ResourceVector {
            life: BTreeMap::from([(PlayerId(1), -loss)]),
            ..ResourceVector::default()
        };
        let slot = DecisionSlot::first(
            crate::types::game_state::YieldTarget::ThisObject {
                source_id: ObjectId(1),
                incarnation: None,
                trigger_description: None,
            },
            ChoicePoint::AnnouncedTarget,
        );
        let periodic = PeriodicDelta {
            delta: life(9),
            growth: life(1),
            victim_slot: vec![(slot.clone(), 9)],
            ..PeriodicDelta::default()
        };
        let point = LoopShortcutPointProjection {
            slot,
            kind: InteractionShortcutPointKind::Targets,
            min: 1,
            max: 1,
            unique: false,
            ordered: false,
            read_only: false,
            candidate_indices: vec![0, 1],
        };
        let seats = [PlayerId(1), PlayerId(2)];
        let ids = [
            InteractionChoiceId("p1".into()),
            InteractionChoiceId("p2".into()),
        ];
        let allocation = [
            AmountAssignment {
                choice_id: ids[0].clone(),
                amount: 1,
            },
            AmountAssignment {
                choice_id: ids[1].clone(),
                amount: 3,
            },
        ];
        let charge = victim_charge(&periodic, &point, &seats).expect("the slot charges P1");
        let preview = |lead: Option<PlayerId>| {
            let split = VictimSplit::new(&charge, &ids, &seats, &allocation, lead);
            shortcut_preview_entries(&periodic, 4, split.as_ref())
                .into_iter()
                .map(|entry| (entry.player, entry.amount))
                .collect::<Vec<_>>()
        };
        assert_eq!(preview(None), vec![(Some(1), -9), (Some(2), -33)]);
        assert_eq!(
            preview(Some(PlayerId(2))),
            vec![(Some(1), -10), (Some(2), -32)]
        );
    }

    /// The exact printed return clauses exercise the shared choice protocol;
    /// Spree payment/mode selection is outside this test's scope.
    #[test]
    fn total_mana_value_return_projection_preserves_bounded_cardinality() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::mana::ManaCost;
        use crate::types::phase::Phase;
        for (clause, bounded) in [
            ("Return up to two creature cards with total mana value 4 or less from your graveyard to the battlefield.", true),
            ("Return any number of artifact creature cards with total mana value 6 or less from your graveyard to the battlefield.", false),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let ids: Vec<_> = (0..3).map(|_| scenario.add_creature_to_graveyard(P0, "Memnite", 1, 1)
                .as_artifact_creature().with_mana_cost(ManaCost::zero()).id()).collect();
            let spell = scenario.add_spell_to_hand_from_oracle(P0, "Return clause harness", false, clause)
                .with_mana_cost(ManaCost::zero()).id();
            let mut runner = scenario.build();
            let outcome = runner.cast(spell).resolve();
            assert!(matches!(outcome.final_waiting_for(), WaitingFor::ChooseFromZoneChoice { cards, .. }
                if ids.iter().all(|id| cards.contains(id))));
            let projection = selection_projection(&runner.state().waiting_for, runner.state(), P0)
                .unwrap().unwrap();
            if bounded {
                assert!(matches!(projection.constraint, SelectionConstraint::EngineValidatedCount { min: 0, max: 2 }));
                assert!(runner.act(GameAction::SelectCards { cards: ids.clone() }).is_err());
                for id in &ids { assert_eq!(runner.state().objects[id].zone, Zone::Graveyard); }
                runner.act(GameAction::SelectCards { cards: ids[..2].to_vec() }).unwrap();
                assert_eq!(runner.state().objects[&ids[2]].zone, Zone::Graveyard);
            } else {
                assert!(matches!(projection.constraint, SelectionConstraint::Aggregate {
                    function: InteractionAggregateFunction::Sum,
                    property: InteractionObjectProperty::ManaValue, amount: 6, ..
                }));
                runner.act(GameAction::SelectCards { cards: ids.clone() }).unwrap();
            }
            assert_eq!(runner.state().objects[&ids[0]].zone, Zone::Battlefield);
            assert_eq!(runner.state().objects[&ids[1]].zone, Zone::Battlefield);
        }
    }

    /// CR 608.2d + CR 202.3: a budgeted dig keep projects the budget as a sum
    /// the client can show when the count cannot bind; a bounded keep (or any
    /// other whole-set constraint) is engine-validated within its count bounds,
    /// and an unbudgeted keep keeps its plain count.
    #[test]
    fn budgeted_dig_choice_projects_the_budget_when_the_count_cannot_bind() {
        let projected = |constraint, keep_count: Option<u32>| {
            let BudgetPile {
                mut state, source, ..
            } = BudgetPile::new();
            let mut effect = budget_dig(constraint);
            let Effect::Dig { keep_count: k, .. } = &mut effect else {
                unreachable!("budget_dig builds a Dig");
            };
            *k = keep_count;
            resolve_dig(&mut state, source, effect);
            let own = selection_projection(&state.waiting_for, &state, P0)
                .unwrap()
                .unwrap()
                .constraint;
            let filtered = visibility::filter_state_for_viewer(&state, P0);
            let chooser_view = selection_projection(&filtered.waiting_for, &filtered, P0)
                .unwrap()
                .unwrap()
                .constraint;
            assert_eq!(own, chooser_view, "the chooser's view keeps the budget");
            own
        };

        assert_eq!(
            projected(Some(budget_le_4()), Some(u32::MAX)),
            SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::ManaValue,
                comparator: AggregateComparator::AtMost,
                amount: 4,
            }
        );
        assert_eq!(
            projected(Some(budget_le_4()), Some(2)),
            SelectionConstraint::EngineValidatedCount { min: 0, max: 2 }
        );
        assert_eq!(
            projected(
                Some(ChooseFromZoneConstraint::DistinctCardTypes {
                    categories: vec![CoreType::Artifact, CoreType::Creature],
                }),
                Some(u32::MAX),
            ),
            SelectionConstraint::EngineValidatedCount { min: 0, max: 5 }
        );
        assert_eq!(
            projected(None, Some(u32::MAX)),
            SelectionConstraint::Count { min: 0, max: 5 }
        );
    }

    #[test]
    fn cannot_cast_from_zone_projection_is_lossless() {
        let projection =
            interaction_mana_restriction(&ManaRestriction::CannotCastSpellFromZone(Zone::Hand));
        assert_eq!(
            projection,
            InteractionManaRestriction::CannotCastSpellFromZone {
                zone: InteractionZoneCode::Hand,
            }
        );
        assert_eq!(
            serde_json::to_value(&projection).unwrap(),
            serde_json::json!({
                "type": "cannotCastSpellFromZone",
                "data": { "zone": "hand" }
            })
        );
    }

    #[test]
    fn choose_objects_projection_preserves_runtime_cardinality() {
        let waiting = WaitingFor::ChooseObjectsSelection {
            player: PlayerId(0),
            eligible: vec![
                TargetRef::Object(ObjectId(1)),
                TargetRef::Object(ObjectId(2)),
                TargetRef::Object(ObjectId(3)),
            ],
            min: 1,
            max: Some(4),
            trigger_event: None,
        };
        let projection = target_sequence_projection(&waiting)
            .expect("projection must succeed")
            .expect("choose-objects is a target sequence");
        assert_eq!((projection.min, projection.max), (1, 3));
        assert!(projection.unique);
    }

    /// MED-2 (phase-rs/phase#8355 round-8 review, second pass): CR 115.7a +
    /// INVARIANT SC — admission for a `Single` retarget submission is
    /// `slot_pools[0]` (`engine::apply_retarget`'s `pool_for(0)`), not the flat
    /// union. This projection fed the union to every consumer regardless,
    /// which could offer a candidate the reducer then rejects — measured on a
    /// prompt whose union has 3 entries but `slot_pools[0]` has 1.
    #[test]
    fn retarget_choice_single_scope_projection_uses_the_slot_pool_not_the_union() {
        let object_a = TargetRef::Object(ObjectId(1));
        let object_b = TargetRef::Object(ObjectId(2));
        let object_c = TargetRef::Object(ObjectId(3));
        let waiting = WaitingFor::RetargetChoice {
            keep_is_distinct: Vec::new(),
            player: PlayerId(0),
            stack_entry_index: 0,
            stack_entry_id: None,
            scope: crate::types::game_state::RetargetScope::Single,
            current_targets: vec![object_a.clone()],
            slots: vec![crate::types::game_state::RetargetSlotAddress {
                path: vec![],
                slot: 0,
            }],
            slot_pools: vec![vec![object_b.clone()]],
            legal_new_targets: vec![object_a, object_b.clone(), object_c],
            new_target: None,
        };
        let projection = target_sequence_projection(&waiting)
            .expect("projection must succeed")
            .expect("RetargetChoice is a target sequence");
        assert_eq!(
            projection.candidates,
            vec![object_b],
            "CR 115.7a: a Single-scope projection must offer the addressed \
             position's own pool, not the 3-entry flat union"
        );
    }

    /// Paired positive control: an outer-empty `slot_pools` (a compat payload
    /// predating the field, INVARIANT SC) falls back to the union — the fix
    /// above must not turn this row's absence into a silent "offer nothing."
    #[test]
    fn retarget_choice_single_scope_projection_falls_back_to_the_union_when_slot_pools_is_empty() {
        let object_a = TargetRef::Object(ObjectId(1));
        let object_b = TargetRef::Object(ObjectId(2));
        let waiting = WaitingFor::RetargetChoice {
            keep_is_distinct: Vec::new(),
            player: PlayerId(0),
            stack_entry_index: 0,
            stack_entry_id: None,
            scope: crate::types::game_state::RetargetScope::Single,
            current_targets: vec![object_a.clone()],
            slots: vec![],
            slot_pools: vec![],
            legal_new_targets: vec![object_a, object_b],
            new_target: None,
        };
        let projection = target_sequence_projection(&waiting)
            .expect("projection must succeed")
            .expect("RetargetChoice is a target sequence");
        assert_eq!(
            projection.candidates.len(),
            2,
            "an outer-empty slot_pools must fall back to the union"
        );
    }

    /// CR 115.7b: "change a target ... to this creature" offers the announced
    /// targets that can change, and the pick is answered by position, so two
    /// positions with the same target stay apart. The middle one can't change.
    #[test]
    fn retarget_choice_named_target_projection_answers_the_picked_position() {
        let named = TargetRef::Object(ObjectId(9));
        let shared = TargetRef::Object(ObjectId(1));
        let other = TargetRef::Object(ObjectId(2));
        let pool = vec![named.clone()];
        let waiting = WaitingFor::RetargetChoice {
            keep_is_distinct: Vec::new(),
            player: PlayerId(0),
            stack_entry_index: 0,
            stack_entry_id: None,
            scope: crate::types::game_state::RetargetScope::ForcedTo(named.clone()),
            current_targets: vec![shared.clone(), other, shared.clone()],
            slots: vec![],
            slot_pools: vec![pool.clone(), vec![], pool.clone()],
            legal_new_targets: pool,
            new_target: None,
        };
        let projection = target_sequence_projection(&waiting)
            .expect("projection must succeed")
            .expect("RetargetChoice is a target sequence");
        assert_eq!(projection.candidates, vec![shared.clone(), shared]);
        assert_eq!((projection.min, projection.max), (1, 1));
        let id = InteractionId("1".to_string());
        for (pick, new_targets) in [
            (0, vec![Some(named.clone()), None, None]),
            (1, vec![None, None, Some(named)]),
        ] {
            let response = InteractionResponse::Sequence {
                choice_ids: vec![interaction_choice_id(&id, 't', pick)],
            };
            let (action, _) = materialize_target_sequence_response(&id, &projection, &response)
                .expect("a replaceable target");
            assert_eq!(action, GameAction::RetargetSpell { new_targets });
        }
    }

    /// F4 — the preview is budgeted like every other outbound list on the shortcut spec, at
    /// all THREE of the levels it now has: the count-keyed element list, each element's
    /// entries, and each element's allocation.
    ///
    /// Each leg is sized so that exactly ONE of the three charges is what tips the budget over,
    /// which is what separates them: the element list against a budget that fits every entry,
    /// and the allocation against a budget that fits the element list and every entry.
    ///
    /// WHAT WRONG IMPLEMENTATION WOULD STILL PASS THIS ROW? One that budgets these three lists
    /// but not a future fourth added to the same spec — the row pins the fields it names, not
    /// "every field is budgeted". One that charged any of them to the STRING budget instead
    /// would fail here, because the controls prove the LIST budget is what moved.
    ///
    /// REVERT-PROBES: drop `budget.list(preview.len())` ⇒ the element-list leg gets `Ok`; drop
    /// `budget.list(element.allocation.len())` ⇒ the allocation leg gets `Ok`.
    #[test]
    fn the_shortcut_preview_lists_are_counted_against_the_outbound_budget() {
        let spec = |preview| InteractionResponseSpec::Shortcut {
            count: InteractionShortcutCountSpec::Fixed {
                min: 1,
                max: 3,
                suggested: 3,
            },
            points: Vec::new(),
            allow_decline: true,
            preview,
            outcome: None,
            confirm: ConfirmSemantics::Explicit,
            period: None,
        };
        let element = |count: u32, allocation: Vec<AmountAssignment>| InteractionShortcutPreview {
            count,
            entries: vec![
                InteractionShortcutPreviewEntry {
                    family: InteractionShortcutPreviewFamily::Life,
                    player: Some(1),
                    amount: -6,
                },
                InteractionShortcutPreviewEntry {
                    family: InteractionShortcutPreviewFamily::Mana,
                    player: None,
                    amount: 9,
                },
            ],
            allocation,
        };
        let counts = || 1..=u32::try_from(MAX_SHORTCUT_PREVIEW_ELEMENTS).unwrap();
        let plain: Vec<_> = counts().map(|count| element(count, Vec::new())).collect();
        let allocated: Vec<_> = counts()
            .map(|count| {
                element(
                    count,
                    vec![AmountAssignment {
                        choice_id: InteractionChoiceId("k0".to_string()),
                        amount: count,
                    }],
                )
            })
            .collect();
        let entry_slots: usize = plain.iter().map(|element| element.entries.len()).sum();
        let allocation_slots: usize = allocated
            .iter()
            .map(|element| element.allocation.len())
            .sum();
        assert!(
            allocation_slots > 0 && entry_slots > 0,
            "reach-guard: both staged lists must actually hold entries, or the budgets derived \
             from them below refuse for want of a list rather than for want of a charge"
        );
        let at_free_slots = |free: usize| OutboundBudget {
            entries: MAX_INTERACTION_LIST_LEN - free,
            string_bytes: 0,
        };

        // ── CONTROL FIRST: an empty preview list leaves this spec fitting in one slot, so
        //    every refusal below is a preview charge and not the spec being oversized.
        let mut budget = at_free_slots(1);
        assert!(
            bound_outbound_spec(&spec(Vec::new()), &mut budget).is_ok(),
            "control: with one slot free and no published element, this spec's own lists fit"
        );

        // ── THE ELEMENT LIST: room for every entry, none for the elements carrying them.
        let mut budget = at_free_slots(entry_slots);
        assert_eq!(
            bound_outbound_spec(&spec(plain.clone()), &mut budget),
            Err(InteractionReasonCode::PayloadTooLarge),
            "CR 733.2a: the count-keyed element list is published outbound and charged, so a \
             budget sized to its entries alone refuses it"
        );

        // ── THE ALLOCATION, against its own paired control on the same budget.
        let mut budget = at_free_slots(plain.len() + entry_slots);
        assert!(
            bound_outbound_spec(&spec(plain), &mut budget).is_ok(),
            "control: the element list and its entries fit exactly here, so the refusal below \
             is the allocation and nothing else"
        );
        let mut budget = at_free_slots(allocated.len() + entry_slots);
        assert_eq!(
            bound_outbound_spec(&spec(allocated), &mut budget),
            Err(InteractionReasonCode::PayloadTooLarge),
            "CR 601.2c: each element's allocation is a third published list and is charged \
             separately from its entries"
        );
    }

    /// CR 733.2a: the period statement is bounded on a budget of its own, entries and bytes alike,
    /// and charges nothing to the response it accompanies.
    #[test]
    fn the_shortcut_period_statement_has_its_own_budget() {
        let surface = |role| InteractionPresentationSurface::Object {
            role,
            index: None,
            reference: "7".to_string(),
            name: None,
            zone: Some(InteractionZoneCode::Battlefield),
            controller: Some(0),
            power: None,
            tapped: None,
        };
        let counters = |bytes: usize| InteractionShortcutObjectChange {
            object: surface(InteractionRoleCode::Changed),
            change: InteractionShortcutObjectChangeKind::Counters {
                counter_type: "c".repeat(bytes),
                amount: 1,
            },
        };
        // Each change is one entry and, with its one-byte reference, exactly one string's worth of
        // bytes, so a full list fills both ceilings at once.
        let full = || InteractionShortcutPeriod {
            entries: None,
            changes: vec![counters(MAX_INTERACTION_STRING_LEN - 1); MAX_INTERACTION_LIST_LEN],
            sources: Vec::new(),
        };
        let refused = Err(InteractionReasonCode::PayloadTooLarge);

        assert_eq!(bound_shortcut_period(&full()), Ok(()));
        let mut one_entry_more = full();
        one_entry_more.entries = Some(vec![InteractionShortcutPreviewEntry {
            family: InteractionShortcutPreviewFamily::Mana,
            player: None,
            amount: 1,
        }]);
        assert_eq!(bound_shortcut_period(&one_entry_more), refused);
        let mut one_byte_more = full();
        one_byte_more.changes[0] = counters(MAX_INTERACTION_STRING_LEN);
        assert_eq!(bound_shortcut_period(&one_byte_more), refused);
        let remade = || InteractionShortcutPeriod {
            entries: None,
            changes: vec![
                InteractionShortcutObjectChange {
                    object: surface(InteractionRoleCode::Changed),
                    change: InteractionShortcutObjectChangeKind::Remade,
                };
                MAX_INTERACTION_LIST_LEN
            ],
            sources: Vec::new(),
        };
        assert_eq!(bound_shortcut_period(&remade()), Ok(()));
        let mut one_source_more = remade();
        one_source_more.sources = vec![surface(InteractionRoleCode::Source)];
        assert_eq!(bound_shortcut_period(&one_source_more), refused);

        let spec = InteractionResponseSpec::Shortcut {
            count: InteractionShortcutCountSpec::WithoutEnd,
            points: Vec::new(),
            allow_decline: true,
            preview: Vec::new(),
            outcome: None,
            period: Some(InteractionShortcutPeriod {
                entries: None,
                changes: vec![counters("charge".len())],
                sources: vec![surface(InteractionRoleCode::Source)],
            }),
            confirm: ConfirmSemantics::Explicit,
        };
        let ceiling_bytes = MAX_INTERACTION_LIST_LEN * MAX_INTERACTION_STRING_LEN;
        let mut shared = OutboundBudget {
            entries: MAX_INTERACTION_LIST_LEN,
            string_bytes: ceiling_bytes,
        };
        assert_eq!(bound_outbound_spec(&spec, &mut shared), Ok(()));
        assert_eq!(
            (shared.entries, shared.string_bytes),
            (MAX_INTERACTION_LIST_LEN, ceiling_bytes)
        );
    }

    /// F5 — the offer channel and the HUD channel must SPELL each display family identically.
    ///
    /// `InteractionShortcutPreviewFamily` is `rename_all = "camelCase"`; its grouping authority
    /// `derived_views::UnboundedFamily` is `rename_all = "lowercase"`. All eleven variants are
    /// single words today, so both spell `mana`, `life`, ... and the agreement reads as design
    /// when it is coincidence. A future two-word family would cross as `extraTurns` on the
    /// offer and `extraturns` on the HUD — one grouping published in two wire vocabularies,
    /// and THIS row is what catches it. Nothing on the client does: no client code reads the
    /// preview's `family` today (the generated `InteractionShortcutPreviewFamily` in
    /// `client/src/adapter/generated/interaction/index.ts` has no consumer), and the HUD's
    /// family-keyed lookups (`UNBOUNDED_FAMILY_GLYPH` / `UNBOUNDED_FAMILY_LABEL_KEY`, both
    /// `Record<UnboundedFamily, _>` in `client/src/components/hud/HudBadges.tsx`) are keyed by
    /// the SEPARATELY declared hand-written `UnboundedFamily` union — so a future consumer that
    /// crossed the two would break as a TypeScript type error, not miss silently.
    ///
    /// `preview_family`'s exhaustive match pins the GROUPING, not the STRING — a new family
    /// build-breaks it, a renamed WIRE STRING does not. This row pins the string.
    ///
    /// It takes its family list from `unbounded-family-tags.json`, the same golden the client's
    /// `Record<ResourceAxisTag, UnboundedFamily>` is checked against, so one chain now runs
    /// engine grouping ⇒ HUD string ⇒ offer string. That also makes the list forced rather than
    /// hand-maintained: an 18th `ResourceAxis` reds `family_tag_table_matches_the_client_golden`
    /// until the golden is regenerated, and a regenerated golden carries the new family here.
    ///
    /// THIS ROW PASSES TODAY BY CONSTRUCTION, AND THAT IS THE POINT — it is written to fail on
    /// a two-word variant, which is the only way the divergence can ship.
    ///
    /// WHAT WRONG IMPLEMENTATION WOULD STILL PASS THIS ROW? One that mis-GROUPS an axis (that
    /// is `family_tag_table_matches_the_client_golden`'s question, not this one), and one that
    /// adds a family reachable from no `ResourceAxis` at all, which the golden cannot see and
    /// no client lookup can receive.
    ///
    /// REVERT-PROBE, RUN: rename the `Turns` variant of BOTH enums to `ExtraTurns` and
    /// regenerate the golden ⇒ `extraturns` vs `extraTurns` ⇒ this row FAILS.
    #[test]
    fn every_preview_family_spells_the_same_wire_string_as_its_unbounded_family() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../client/src/test/fixtures/unbounded-family-tags.json"
        );
        let golden: BTreeMap<String, UnboundedFamily> =
            serde_json::from_str(&std::fs::read_to_string(path).expect("committed family golden"))
                .expect("the family golden parses as tag -> UnboundedFamily");
        let families: std::collections::BTreeSet<UnboundedFamily> =
            golden.values().copied().collect();
        assert_eq!(
            families.len(),
            11,
            "reach-guard: every display family must be reachable from the golden, else this \
             row silently checks a subset of the wire surface"
        );

        for family in families {
            let hud = serde_json::to_string(&family).expect("UnboundedFamily serializes");
            let offer =
                serde_json::to_string(&preview_family(family)).expect("preview family serializes");
            assert_eq!(
                hud, offer,
                "the shortcut offer and the HUD badge must cross the wire under the SAME \
                 string for this display family — the client keys both into one \
                 `Record<UnboundedFamily, _>`, so a divergence is a silent lookup miss"
            );
        }
    }

    /// The derivation itself, not the projection it feeds.
    ///
    /// `attachment_views_for_viewer` is the authority that decides whether the
    /// membership can be published at all, and the public rows in
    /// `interaction_contract` cannot see the difference this change makes: the
    /// aggregate bound in `bound_outbound_view` already refused this payload, so
    /// the ANSWER was fail-closed before and after. What changes is that the
    /// refusal now happens while the projection is small.
    ///
    /// A chain of exactly `MAX_INTERACTION_LIST_LEN` links is the worst case and
    /// the only one that discriminates: it is the LONGEST chain in which no
    /// single host's subtree exceeds the per-view cap, so the per-host check
    /// never fires and a derivation that measures afterwards runs to completion.
    /// One link longer and the outermost view trips that cap on its own.
    ///
    /// REVERT-PROBE, RUN: drop the running charge in `collect_attachment_subtree`
    /// and restore the post-walk `cards.len()` check ⇒ this returns `Ok` with
    /// 49 995 000 card entries across 9 999 views (23.2 s, 7.4 GB resident on the
    /// machine this was measured on) instead of `Err`.
    #[test]
    fn the_membership_derivation_refuses_a_worst_case_chain_before_building_it() {
        use crate::game::game_object::GameObject;
        use crate::types::identifiers::CardId;

        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let mut previous: Option<ObjectId> = None;
        for index in 0..=MAX_INTERACTION_LIST_LEN {
            let id = ObjectId(index as u64 + 1);
            let mut object = GameObject::new(
                id,
                CardId(index as u64 + 1),
                owner,
                format!("Chain Link {index}"),
                Zone::Battlefield,
            );
            if let Some(host_id) = previous {
                object.attached_to = Some(AttachTarget::Object(host_id));
                state
                    .objects
                    .get_mut(&host_id)
                    .expect("the host was inserted on the previous iteration")
                    .attachments
                    .push(id);
            }
            state.objects.insert(id, object);
            state.battlefield.push_back(id);
            previous = Some(id);
        }

        // Reach guard: the fixture really is one chain of the intended length,
        // and every view in it would sit inside the per-view cap on its own —
        // without this, an over-long fixture would fail for the wrong reason.
        assert_eq!(state.objects.len(), MAX_INTERACTION_LIST_LEN + 1);
        assert!(
            state
                .objects
                .values()
                .all(|object| object.attachments.len() <= 1),
            "a chain, not a fan: no host may carry two attachments"
        );

        // Compared by discriminant, and reported by SIZE rather than by value:
        // the `Ok` this row exists to reject holds 49 995 000 entries, and a
        // failure that prints them is a failure nobody can read.
        let derived = attachment_views_for_viewer(&state);
        assert!(
            matches!(derived, Err(InteractionReasonCode::PayloadTooLarge)),
            "the derivation must refuse the payload itself rather than hand it to \
             the finalizer to reject — got {} views totalling {} cards",
            derived.as_ref().map_or(0, BTreeMap::len),
            derived.as_ref().map_or(0, |views| views
                .values()
                .map(|view| view.cards.len())
                .sum::<usize>()),
        );
    }
    /// CR 733.2a — **the picker's ceiling is the DELIVERABLE CAPACITY, never the CR 704 threshold
    /// the offer's producer measured.** The capacity is the highest count an accept may legally
    /// specify: the declare handler refuses any `Fixed(n)` above it, so a picker publishing the
    /// measurement would offer a count that handler then hands back.
    ///
    /// THREE ARMS:
    ///
    /// * ⓐ the two published answers differ BELOW the budget, so `.min(MAX_SHORTCUT_CYCLES)`
    ///   cannot mask a swap. No producer mints this pair (`build_shortcut_schema` derives the
    ///   capacity as `measured.min(budget)`, which is the measurement itself whenever it fits);
    ///   it is the loaded/persisted authority the zero-capacity guard above exists for.
    /// * ⓑ the production-reachable boundary — a threshold ABOVE the budget, whose capacity is
    ///   therefore the budget. The pair a real above-budget board carries.
    /// * ⓒ the hostile sibling — `WithoutEnd` publishes NO finite ceiling, stated on the
    ///   SUGGESTION's variant rather than on `is_bounded()`: an un-narrowed object-growth offer
    ///   measures no threshold and still publishes a finite ceiling, so the two are not the same
    ///   question.
    ///
    /// REVERT-PROBE: key ⓒ's arm on `is_bounded()` instead of on the variant ⇒ ⓒ publishes a
    /// finite ceiling and FAILS.
    /// CR 805.10b: on a shared attack declaration parked on the
    /// representative, every living teammate gets a typed interaction slot
    /// with the attack opportunity — while opponents get neither
    /// `can_submit` nor an opportunity. Pre-fix the slots fell back to the
    /// holder alone, so the ally was published `can_submit: false` even
    /// though the reducer accepts their submission.
    #[test]
    fn shared_attack_declaration_slots_cover_the_whole_team() {
        use crate::game::zones::create_object;
        use crate::types::card_type::CoreType;
        use crate::types::format::FormatConfig;
        use crate::types::game_state::{GameState, WaitingFor};
        use crate::types::identifiers::CardId;
        use crate::types::phase::Phase;
        use crate::types::player::PlayerId;
        use crate::types::zones::Zone;

        let rep = PlayerId(0);
        let ally = PlayerId(1);
        let foe = PlayerId(2);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.phase = Phase::DeclareAttackers;
        state.active_player = rep;
        let bear = create_object(
            &mut state,
            CardId(1),
            rep,
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&bear).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.summoning_sick = false;
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: rep,
            valid_attacker_ids: vec![bear],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![crate::game::combat::AttackTarget::Player(foe)],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
        bind_interaction_authority(&mut state, InteractionSessionId("team-attack".into()))
            .expect("a valid interaction authority binding");

        for (name, viewer) in [("representative", rep), ("ally", ally)] {
            let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
            let view = derive_viewer_interaction(&state, &filtered, viewer);
            assert!(
                view.can_submit,
                "teammate {name} must be able to submit the shared declaration"
            );
            assert!(
                view.opportunities.iter().any(|opportunity| matches!(
                    opportunity.response,
                    InteractionOpportunityResponse::Schema {
                        spec: InteractionResponseSpec::Relations { .. },
                        ..
                    }
                )),
                "teammate {name} must receive the attack opportunity"
            );
        }

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, foe);
        let view = derive_viewer_interaction(&state, &filtered, foe);
        assert!(
            !view.can_submit,
            "an opponent must not submit the team's declaration"
        );
        assert!(
            view.opportunities.is_empty(),
            "an opponent must receive no attack opportunity"
        );
    }

    #[test]
    fn the_picker_publishes_the_deliverable_capacity_and_never_the_measured_threshold() {
        use crate::analysis::decision_template::{RepetitionBound, ShortcutDecisionSchema};
        use crate::analysis::loop_check::{LoopCertificate, WinKind};
        use crate::analysis::resource::BoardDelta;

        let viewer = PlayerId(0);
        let offer_at = |iteration_count: IterationCount, measured: Option<u32>, capacity: u32| {
            let mut state = GameState::new_two_player(42);
            state.waiting_for = WaitingFor::LoopShortcut {
                proposer: viewer,
                predicted_winner: Some(viewer),
                certificate: LoopCertificate {
                    unbounded: Vec::new(),
                    rising: Vec::new(),
                    win_kind: Some(WinKind::LethalDamage),
                    win_kind_at: None,
                    mandatory: false,
                    residual_board_delta: BoardDelta::default(),
                    per_cycle: None,
                    period_objects: Default::default(),
                },
                schema: ShortcutDecisionSchema {
                    iteration_count,
                    repetition_bound: measured
                        .map_or(RepetitionBound::Unmeasured, |_| RepetitionBound::Measured),
                    deliverable_capacity: capacity,
                    headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
                    ..Default::default()
                },
                declaration: None,
                counted_take: Default::default(),
                period: Default::default(),
            };
            bind_interaction_authority(&mut state, InteractionSessionId("picker-ceiling".into()))
                .expect("a valid interaction authority binding");
            let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
            let view = derive_viewer_interaction(&state, &filtered, viewer);
            let [opportunity] = view.opportunities.as_slice() else {
                panic!(
                    "the proposer holds exactly one opportunity at its own offer; got {}",
                    view.opportunities.len()
                );
            };
            let InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Shortcut { count, .. },
                ..
            } = &opportunity.response
            else {
                panic!("a loop-shortcut offer publishes a shortcut schema");
            };
            *count
        };

        // ⓐ measured 40 against a capacity of 12.
        let discriminating = offer_at(IterationCount::Fixed(40), Some(40), 12);
        let InteractionShortcutCountSpec::Fixed { max, .. } = discriminating else {
            panic!("BOARD CLASS: this arm publishes a finite ceiling");
        };
        assert!(
            max < MAX_SHORTCUT_CYCLES,
            "BOARD CLASS: the ceiling this arm pins sits strictly below the budget, so the \
             picker's own `.min(..)` cannot be what produced it; got {max}"
        );
        assert_eq!(
            discriminating,
            InteractionShortcutCountSpec::Fixed {
                min: 1,
                max: 12,
                suggested: 12,
            },
            "CR 733.2a: the ceiling is the capacity (12), and an over-capacity suggestion (40) is \
             clamped down to it rather than published"
        );

        // ⓑ the production-reachable pair: a threshold above the budget, capacity at the budget.
        assert_eq!(
            offer_at(
                IterationCount::Fixed(MAX_SHORTCUT_CYCLES),
                Some(MAX_SHORTCUT_CYCLES + 2),
                MAX_SHORTCUT_CYCLES,
            ),
            InteractionShortcutCountSpec::Fixed {
                min: 1,
                max: MAX_SHORTCUT_CYCLES,
                suggested: MAX_SHORTCUT_CYCLES,
            },
            "CR 733.2a: above the budget the deliverable capacity IS the budget, and the picker \
             publishes it"
        );

        // ⓒ the hostile sibling: a measured threshold beside a `WithoutEnd` suggestion still
        //   publishes no finite ceiling, because the finite arm is chosen on the VARIANT.
        assert_eq!(
            offer_at(IterationCount::WithoutEnd, Some(12), 12),
            InteractionShortcutCountSpec::WithoutEnd,
            "CR 733.2a: `WithoutEnd` names no count, so there is no ceiling to publish"
        );
    }

    /// The selection maximum is read from the constraint itself: a counted
    /// shape publishes its declared ceiling, and an aggregate — bounded by a
    /// property total rather than a count — publishes none.
    #[test]
    fn selection_max_count_reads_every_constraint_shape() {
        assert_eq!(
            selection_max_count(&SelectionConstraint::Count { min: 0, max: 1 }),
            Some(1)
        );
        assert_eq!(
            selection_max_count(&SelectionConstraint::Count { min: 0, max: 3 }),
            Some(3)
        );
        assert_eq!(
            selection_max_count(&SelectionConstraint::EngineValidatedCount { min: 0, max: 1 }),
            Some(1)
        );
        assert_eq!(
            selection_max_count(&SelectionConstraint::EngineValidatedCount { min: 1, max: 2 }),
            Some(2)
        );
        assert_eq!(
            selection_max_count(&SelectionConstraint::Aggregate {
                function: InteractionAggregateFunction::Sum,
                property: InteractionObjectProperty::Power,
                comparator: AggregateComparator::AtLeast,
                amount: 3,
            }),
            None
        );
    }
}

#[cfg(test)]
mod counter_cost_progress_tests {
    use super::*;

    fn distribution(
        amounts: &[u32],
    ) -> (
        InteractionId,
        CounterDistributionProjection,
        InteractionResponse,
    ) {
        let interaction_id = InteractionId("t.0.0".to_string());
        let candidates = amounts
            .iter()
            .enumerate()
            .map(|(index, amount)| CounterAssignmentCandidate {
                object_id: ObjectId(40 + index as u64),
                counter_type: CounterType::Plus1Plus1,
                available: *amount,
            })
            .collect();
        let assignments = amounts
            .iter()
            .enumerate()
            .map(|(index, amount)| AmountAssignment {
                choice_id: interaction_choice_id(&interaction_id, 'a', index),
                amount: *amount,
            })
            .collect();
        let projection = CounterDistributionProjection {
            candidates,
            total: amounts.iter().sum(),
        };
        (
            interaction_id,
            projection,
            InteractionResponse::AssignAmounts { assignments },
        )
    }

    /// A remove-counter cost total above `i32::MAX` reports a saturated
    /// aggregate, never a wrapped negative one.
    #[test]
    fn counter_cost_progress_aggregate_saturates() {
        let (id, projection, response) = distribution(&[1 << 30, 1 << 30]);
        let (_, progress) = materialize_counter_response(&id, &projection, &response).unwrap();
        assert_eq!(progress.minimum, 1 << 31);
        assert_eq!(progress.aggregate, Some(i32::MAX));

        let (id, projection, response) = distribution(&[3, 1]);
        let (_, progress) = materialize_counter_response(&id, &projection, &response).unwrap();
        assert_eq!(progress.aggregate, Some(4));
    }
}

#[cfg(test)]
mod continuity_tests {
    use super::*;
    use crate::types::actions::{
        DebugAction, GameActionKind, MayTriggerAutoChoiceOp, PriorityYieldOp,
        TriggerOrderTemplateOp,
    };
    use crate::types::game_state::{AutoPassRequest, PriorityPassingMode};
    use crate::types::identifiers::{CardId, ObjectIncarnationRef};
    use crate::types::mana::{ManaPipId, ManaSourceSelection, ManaType};
    use crate::types::un_actions::{PhysicalTell, UnAction, UnTell};
    use strum::IntoEnumIterator;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Expected {
        Fresh,
        SameWindow,
        Preserve,
        /// `UnAction` classifies by payload; see `un_action_expected`.
        ByPayload,
    }

    /// No wildcard arm: adding a `GameAction` variant fails the build until it is classified here.
    fn expected(kind: GameActionKind) -> Expected {
        match kind {
            GameActionKind::CancelAutoPass
            | GameActionKind::SetPhaseStops
            | GameActionKind::SetPriorityPassingMode
            | GameActionKind::SetPriorityYield
            | GameActionKind::SetMayTriggerAutoChoice
            | GameActionKind::SetReplacementAutoChoice
            | GameActionKind::SetTriggerOrderTemplate
            | GameActionKind::SetLoopRecordingKey
            | GameActionKind::GrantDebugPermission
            | GameActionKind::RevokeDebugPermission => Expected::Preserve,
            GameActionKind::ReorderHand => Expected::SameWindow,
            GameActionKind::UnAction => Expected::ByPayload,
            GameActionKind::PassPriority
            | GameActionKind::ChooseMeldPair
            | GameActionKind::ChooseEntryAttackTarget
            | GameActionKind::PlayLand
            | GameActionKind::CastSpell
            | GameActionKind::Foretell
            | GameActionKind::ActivateAbility
            | GameActionKind::DeclareAttackers
            | GameActionKind::DeclareBlockers
            | GameActionKind::ChooseUntap
            | GameActionKind::ChooseExert
            | GameActionKind::ChooseEnlist
            | GameActionKind::ChooseClashOpponent
            | GameActionKind::ChooseZoneOpponentChooser
            | GameActionKind::ChoosePileOpponent
            | GameActionKind::ChooseAnnouncingOpponent
            | GameActionKind::ChooseGiftRecipient
            | GameActionKind::ChooseAssistPlayer
            | GameActionKind::CommitAssistPayment
            | GameActionKind::MulliganDecision
            | GameActionKind::TapLandForMana
            | GameActionKind::ActivateManaSource
            | GameActionKind::BackToManaPayment
            | GameActionKind::UntapLandForMana
            | GameActionKind::SpendPoolMana
            | GameActionKind::UnspendPoolMana
            | GameActionKind::ArrangeLibraryTop
            | GameActionKind::SelectCards
            | GameActionKind::ChooseRemoveCounterCostDistribution
            | GameActionKind::SelectCoinFlips
            | GameActionKind::SelectDieRolls
            | GameActionKind::ChooseOutsideGameCards
            | GameActionKind::SelectTargets
            | GameActionKind::ChooseTarget
            | GameActionKind::ChooseReplacement
            | GameActionKind::ChooseReplacementAndRemember
            | GameActionKind::ChooseEntryController
            | GameActionKind::OrderTriggers
            | GameActionKind::OrderCostReductions
            | GameActionKind::CancelCast
            | GameActionKind::Equip
            | GameActionKind::CrewVehicle
            | GameActionKind::ActivateStation
            | GameActionKind::SaddleMount
            | GameActionKind::Transform
            | GameActionKind::PlayFaceDown
            | GameActionKind::TurnFaceUp
            | GameActionKind::SubmitSideboard
            | GameActionKind::ChoosePlayDraw
            | GameActionKind::ChooseStartingPlayer
            | GameActionKind::ChooseDrawStepPlayer
            | GameActionKind::ChooseOption
            | GameActionKind::SubmitBid
            | GameActionKind::SubmitVoteCandidate
            | GameActionKind::SubmitSpellbookDraft
            | GameActionKind::SubmitPilePartition
            | GameActionKind::ChoosePile
            | GameActionKind::ChooseBranch
            | GameActionKind::SubmitLifeRedistribution
            | GameActionKind::ChooseDamageSource
            | GameActionKind::SelectModes
            | GameActionKind::DecideOptionalCost
            | GameActionKind::ChooseAdventureFace
            | GameActionKind::ChooseModalFace
            | GameActionKind::ChooseAlternativeCast
            | GameActionKind::ChooseCastingVariant
            | GameActionKind::KeepAllCopyTargets
            | GameActionKind::ChoosePermanentTypeSlot
            | GameActionKind::ActivateNinjutsu
            | GameActionKind::CastSpellAsSneak
            | GameActionKind::CastSpellAsWebSlinging
            | GameActionKind::CastSpellForFree
            | GameActionKind::CastSpellAsMiracle
            | GameActionKind::CastSpellAsMadness
            | GameActionKind::DecideOptionalEffect
            | GameActionKind::ChooseResolutionOptionalPaymentBranch
            | GameActionKind::RespondToSpliceOffer
            | GameActionKind::DecideOptionalEffectAndRemember
            | GameActionKind::PayUnlessCost
            | GameActionKind::SayPhrase
            | GameActionKind::ChooseUnlessCostBranch
            | GameActionKind::ChooseActivationCostBranch
            | GameActionKind::PayCombatTax
            | GameActionKind::ChooseRingBearer
            | GameActionKind::ChoosePair
            | GameActionKind::ChooseDungeon
            | GameActionKind::ChooseDungeonRoom
            | GameActionKind::UnlockRoomDoor
            | GameActionKind::RollPlanarDie
            | GameActionKind::ChooseRoomDoor
            | GameActionKind::TapForConvoke
            | GameActionKind::HarmonizeTap
            | GameActionKind::ChooseSecretAgendaNames
            | GameActionKind::DeclareCompanion
            | GameActionKind::CompanionToHand
            | GameActionKind::DiscoverChoice
            | GameActionKind::GraveyardPaidCastChoice
            | GameActionKind::CascadeChoice
            | GameActionKind::RippleChoice
            | GameActionKind::FreeCastWindowChoice
            | GameActionKind::ChooseTopOrBottom
            | GameActionKind::ChooseMutateMergeSide
            | GameActionKind::CipherEncode
            | GameActionKind::ChooseLegend
            | GameActionKind::ChooseBattleProtector
            | GameActionKind::SetAutoPass
            | GameActionKind::AssignCombatDamage
            | GameActionKind::AssignBlockerDamage
            | GameActionKind::DistributeAmong
            | GameActionKind::ChooseCounterMoveDistribution
            | GameActionKind::ChooseCountersToRemove
            | GameActionKind::SubmitPayAmount
            | GameActionKind::RetargetSpell
            | GameActionKind::LearnDecision
            | GameActionKind::SelectCategoryPermanents
            | GameActionKind::ChooseKeptCreatures
            | GameActionKind::ChooseKeptPermanents
            | GameActionKind::ChooseX
            | GameActionKind::SubmitPhyrexianChoices
            | GameActionKind::ChooseManaColor
            | GameActionKind::PayManaAbilityMana
            | GameActionKind::CastPreparedCopy
            | GameActionKind::ChooseSpecializeColor
            | GameActionKind::CastParadigmCopy
            | GameActionKind::PassParadigmOffer
            | GameActionKind::Debug
            | GameActionKind::Concede
            | GameActionKind::DeclareShortcut
            | GameActionKind::RespondToShortcut
            | GameActionKind::DeclineShortcut
            | GameActionKind::PrecastCopyShortcut
            | GameActionKind::EndContinuousEffect
            | GameActionKind::BeginResolveAll
            | GameActionKind::RespondResolveAllConsent
            | GameActionKind::RevokeResolveAllConsent => Expected::Fresh,
        }
    }

    /// No wildcard arm: adding an `UnAction` variant fails the build until it is classified.
    fn un_action_expected(action: &UnAction, at_priority: bool) -> InteractionContinuity {
        match action {
            UnAction::SetEnabled { .. } | UnAction::PerformTell { .. } => {
                InteractionContinuity::Preserve
            }
            UnAction::SayGotcha { .. } => InteractionContinuity::Fresh,
            UnAction::TouchObject { .. } => {
                if at_priority {
                    InteractionContinuity::Fresh
                } else {
                    InteractionContinuity::Preserve
                }
            }
        }
    }

    fn selection() -> ManaSourceSelection {
        ManaSourceSelection {
            source: ObjectIncarnationRef::of(ObjectId(1), 0),
            ability_index: None,
            mana_type: ManaType::Green,
            output: crate::types::mana::ManaSourceOutput::Concrete(ManaType::Green),
            atomic_combination: None,
            restrictions: Vec::new(),
            penalty: crate::types::mana::ManaSourcePenalty::None,
            taps_for_mana: Vec::new(),
        }
    }

    fn un(action: UnAction) -> GameAction {
        GameAction::UnAction { action }
    }

    /// One constructed action per non-Fresh kind, plus representative Fresh kinds.
    fn table() -> Vec<GameAction> {
        vec![
            GameAction::CancelAutoPass,
            GameAction::SetPhaseStops { stops: Vec::new() },
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
                boundary: None,
            },
            GameAction::SetPriorityYield {
                op: PriorityYieldOp::ClearAll,
            },
            GameAction::SetMayTriggerAutoChoice {
                op: MayTriggerAutoChoiceOp::ClearAll,
            },
            GameAction::SetReplacementAutoChoice { selector: None },
            GameAction::SetTriggerOrderTemplate {
                op: TriggerOrderTemplateOp::ClearAll,
            },
            GameAction::SetLoopRecordingKey {
                key: crate::types::game_state::LoopRecordingKey::Held {
                    scope: crate::types::phase::PhaseStopScope::AllTurns,
                },
            },
            GameAction::GrantDebugPermission {
                player_id: PlayerId(1),
            },
            GameAction::RevokeDebugPermission {
                player_id: PlayerId(1),
            },
            GameAction::ReorderHand { order: Vec::new() },
            GameAction::PassPriority,
            GameAction::CastSpell {
                object_id: ObjectId(1),
                card_id: CardId(1),
                targets: Vec::new(),
                payment_mode: Default::default(),
            },
            GameAction::CancelCast,
            GameAction::PlayLand {
                object_id: ObjectId(1),
                card_id: CardId(1),
            },
            GameAction::Foretell {
                object_id: ObjectId(1),
                card_id: CardId(1),
            },
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilStackEmpty,
            },
            GameAction::Concede {
                player_id: PlayerId(1),
            },
            GameAction::Debug(DebugAction::ShuffleLibrary {
                player_id: PlayerId(1),
            }),
            GameAction::TapLandForMana {
                selection: selection(),
                payment_mode: CastPaymentMode::Auto,
            },
            GameAction::ActivateManaSource {
                selection: selection(),
            },
            GameAction::UntapLandForMana {
                object_id: ObjectId(1),
            },
            GameAction::SpendPoolMana {
                pip_id: ManaPipId(1),
            },
            GameAction::UnspendPoolMana {
                pip_id: ManaPipId(1),
            },
        ]
    }

    fn un_table() -> Vec<UnAction> {
        vec![
            UnAction::SetEnabled { enabled: true },
            UnAction::PerformTell {
                tell: UnTell::Physical(PhysicalTell::Laugh),
            },
            UnAction::SayGotcha {
                source_id: ObjectId(1),
                returns: ObjectId(2),
            },
            UnAction::TouchObject {
                target: ObjectIncarnationRef::of(ObjectId(1), 0),
            },
        ]
    }

    /// CR 402.3: the Preserve / SameWindow kind sets are exactly the expected ones, in
    /// both directions, and every non-Fresh kind entry is submitter-scoped.
    #[test]
    fn continuity_table_is_exhaustive_and_exact() {
        let mut priority = GameState::new_two_player(0);
        priority.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut prompt = GameState::new_two_player(0);
        // A non-Priority wait without a declaration-context override.
        prompt.waiting_for = WaitingFor::GameOver { winner: None };
        let table = table();
        let mut kinds = 0;
        for kind in GameActionKind::iter() {
            kinds += 1;
            let want = expected(kind);
            // The production table and this independent table agree for EVERY kind, including
            // kinds no constructed action below represents.
            assert_eq!(
                kind_continuity(kind),
                match want {
                    Expected::Fresh => KindContinuity::Fresh,
                    Expected::SameWindow => KindContinuity::SameWindow,
                    Expected::Preserve => KindContinuity::Preserve,
                    Expected::ByPayload => KindContinuity::ByPayload,
                },
                "{kind:#?}"
            );
            let entries: Vec<&GameAction> = table
                .iter()
                .filter(|action| GameActionKind::from(*action) == kind)
                .collect();
            match want {
                Expected::ByPayload => {
                    assert!(
                        entries.is_empty(),
                        "UnAction is covered by the payload table"
                    );
                }
                Expected::Preserve | Expected::SameWindow => {
                    let want = if want == Expected::Preserve {
                        InteractionContinuity::Preserve
                    } else {
                        InteractionContinuity::SameWindow
                    };
                    assert_eq!(entries.len(), 1, "{kind:#?} needs exactly one table entry");
                    for state in [&priority, &prompt] {
                        assert_eq!(
                            action_interaction_continuity(state, entries[0]),
                            want,
                            "{kind:#?}"
                        );
                    }
                    // Every non-Fresh continuity implies submitter scope.
                    assert!(entries[0].is_submitter_scoped(), "{kind:#?}");
                }
                Expected::Fresh => {
                    for action in entries {
                        for state in [&priority, &prompt] {
                            assert_eq!(
                                action_interaction_continuity(state, action),
                                InteractionContinuity::Fresh,
                                "{kind:#?}"
                            );
                        }
                    }
                }
            }
            // (f) an actor-scoped preference is never Fresh.
            for action in table
                .iter()
                .filter(|action| GameActionKind::from(*action) == kind)
            {
                if action.is_actor_scoped_preference() {
                    assert_ne!(
                        action_interaction_continuity(&priority, action),
                        InteractionContinuity::Fresh,
                        "{kind:#?}"
                    );
                }
            }
        }
        // Printed so the audit table's row count can be cross-checked (`--nocapture`).
        println!("GameActionKind count: {kinds}");

        // The UnAction payload match, at Priority and at a non-Priority wait.
        for action in un_table() {
            for (state, at_priority) in [(&priority, true), (&prompt, false)] {
                let got = action_interaction_continuity(state, &un(action.clone()));
                assert_eq!(got, un_action_expected(&action, at_priority), "{action:#?}");
                if got != InteractionContinuity::Fresh {
                    assert!(un(action.clone()).is_submitter_scoped());
                }
            }
        }

        // Preserve set equality (at Priority, where TouchObject is Fresh): the actor-scoped
        // preferences minus ReorderHand, plus PerformTell and the two debug-permission writes.
        let every_action: Vec<GameAction> = table
            .iter()
            .cloned()
            .chain(un_table().into_iter().map(un))
            .collect();
        for action in &every_action {
            let extra = matches!(
                action,
                GameAction::GrantDebugPermission { .. }
                    | GameAction::RevokeDebugPermission { .. }
                    | GameAction::UnAction {
                        action: UnAction::PerformTell { .. }
                    }
            );
            let is_reorder = matches!(action, GameAction::ReorderHand { .. });
            let want_preserve = (action.is_actor_scoped_preference() && !is_reorder) || extra;
            assert_eq!(
                action_interaction_continuity(&priority, action) == InteractionContinuity::Preserve,
                want_preserve,
                "{action:#?}"
            );
        }

        // (c) arming Auto-pass can advance the game; (d) ReorderHand rotates ids in the same
        // window; (g) CancelCast's undo is an applied action that ends at Priority.
        let fresh = |action: GameAction| {
            action_interaction_continuity(&priority, &action) == InteractionContinuity::Fresh
        };
        assert!(fresh(GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty
        }));
        assert!(fresh(GameAction::CancelCast));
        assert!(fresh(GameAction::Debug(DebugAction::ShuffleLibrary {
            player_id: PlayerId(1)
        })));
        assert_eq!(
            action_interaction_continuity(&priority, &GameAction::ReorderHand { order: vec![] }),
            InteractionContinuity::SameWindow
        );
    }
}

#[cfg(test)]
mod decision_identity_tests {
    use super::*;

    /// The decision's id is outside the bounded lists: a projection whose combined size fails the
    /// aggregate budget (each list within its own limit, the sum over it) drops its opportunities
    /// and still tells the viewer which decision this is.
    #[test]
    fn failing_the_combined_budget_keeps_the_decision_ids() {
        let viewer = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        bind_interaction_authority(&mut state, InteractionSessionId("budget-ids".into()))
            .expect("a valid interaction authority binding");
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
        let view = derive_viewer_interaction(&state, &filtered, viewer);
        let slot_ids: Vec<InteractionId> = state
            .active_interaction_slots
            .iter()
            .map(|slot| slot.interaction_id.clone())
            .collect();
        assert!(!slot_ids.is_empty(), "the bound state has an open decision");
        assert_eq!(
            view.interaction_ids, slot_ids,
            "the ids are the open slots'"
        );
        assert!(
            bound_outbound_view(&view).is_ok(),
            "the projection fits the budget on its own"
        );

        // Visible attachment views that fit their own list limit but push the whole payload over.
        let attachment_views: BTreeMap<u64, InteractionAttachmentView> = (0
            ..MAX_INTERACTION_LIST_LEN as u64)
            .map(|host_id| {
                (
                    host_id,
                    InteractionAttachmentView {
                        host_id,
                        cards: Vec::new(),
                    },
                )
            })
            .collect();
        let mut combined = view.clone();
        combined.attachment_views = attachment_views.clone();
        assert_eq!(
            bound_outbound_view(&combined),
            Err(InteractionReasonCode::PayloadTooLarge),
            "the combined payload is over the aggregate budget"
        );

        let overflowed = finalize_viewer_interaction(view, Ok(attachment_views));
        assert!(overflowed.opportunities.is_empty());
        assert!(matches!(
            overflowed.availability,
            InteractionAvailability::Unsupported {
                reason: InteractionReasonCode::PayloadTooLarge
            }
        ));
        assert_eq!(
            overflowed.interaction_ids, slot_ids,
            "the decision id survives the overflow"
        );
    }
    /// A `Preserve` only stands if the settled wait is still the same decision: a declaration
    /// prompt must be the very prompt it was (a same-owner replacement with other targets is a new
    /// decision), the slots must still describe the wait once a session is bound, and a state with
    /// no bound session has no slots to compare, so an unchanged wait stands there.
    #[test]
    fn a_preserved_decision_must_be_the_same_decision_once_the_boundary_settles() {
        let declaration = |target: u64| -> WaitingFor {
            serde_json::from_value(serde_json::json!({
                "type": "DeclareBlockers",
                "data": {
                    "player": 1,
                    "valid_blocker_ids": [10],
                    "valid_block_targets": { "10": [target] }
                }
            }))
            .expect("a minimal blocker prompt deserializes")
        };
        let priority = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut state = GameState::new_two_player(7);

        state.waiting_for = declaration(20);
        assert!(
            preserved_decision_stands(&state, &declaration(20), &[]),
            "an unchanged declaration stands where no session is bound"
        );
        assert!(
            !preserved_decision_stands(&state, &declaration(21), &[]),
            "a same-owner declaration with other targets is a new decision"
        );

        state.waiting_for = priority.clone();
        assert!(
            preserved_decision_stands(&state, &priority, &[]),
            "an unbound Priority preference write has no slots to compare and stands"
        );
        assert!(
            !preserved_decision_stands(
                &state,
                &WaitingFor::Priority {
                    player: PlayerId(1)
                },
                &[]
            ),
            "an unbound priority handoff to another seat is a new decision"
        );
        state.interaction_session_id = Some(InteractionSessionId(String::new()));
        assert!(
            preserved_decision_stands(&state, &declaration(20), &[]),
            "a malformed session can mint nothing: its preferences stay put rather than rebind"
        );
        state.interaction_session_id = None;

        bind_interaction_authority(&mut state, InteractionSessionId("settled".into()))
            .expect("a valid interaction authority binding");
        let bound = state.active_interaction_slots.clone();
        assert!(!bound.is_empty());
        assert!(preserved_decision_stands(&state, &priority, &bound));
        assert!(
            !preserved_decision_stands(&state, &priority, &[]),
            "slots that no longer describe the wait do not stand"
        );
    }
}

#[cfg(test)]
mod counter_removal_projection_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, ResolvedAbility};
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    #[test]
    fn counter_removal_same_kind_on_two_objects_round_trips() {
        let mut state = GameState::new_two_player(1);
        let rows = [(40, "First creature"), (41, "Second creature")].map(|(card, name)| {
            let object_id = create_object(
                &mut state,
                CardId(card),
                PlayerId(0),
                name.into(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&object_id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 2);
            CounterCostChoice {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 2,
            }
        });
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: rows
                .iter()
                .map(|row| CounterRemovalBudget {
                    object_id: row.object_id,
                    counters: vec![(row.counter_type.clone(), row.count)],
                })
                .collect(),
            max_total: Some(3),
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                ObjectId(1),
                PlayerId(0),
            )),
        };
        let viewer = PlayerId(0);
        bind_interaction_authority(&mut state, InteractionSessionId("counter-removal".into()))
            .unwrap();
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
        let view = derive_viewer_interaction(&state, &filtered, viewer);
        let [opportunity] = view.opportunities.as_slice() else {
            panic!("expected one counter removal opportunity");
        };
        let InteractionOpportunityResponse::Schema {
            spec: InteractionResponseSpec::AssignAmounts { .. },
            candidates: choices,
        } = &opportunity.response
        else {
            panic!("expected the amount assignment schema");
        };
        assert_eq!(choices.len(), 2);
        assert_ne!(choices[0].id, choices[1].id);
        for (choice, name) in choices.iter().zip(["First creature", "Second creature"]) {
            assert!(choice.surfaces.iter().any(|surface| matches!(
                surface,
                InteractionPresentationSurface::Object {
                    role: InteractionRoleCode::Source,
                    name: Some(source),
                    ..
                } if source == name
            )));
        }
        let response = InteractionResponse::AssignAmounts {
            assignments: vec![
                AmountAssignment {
                    choice_id: choices[0].id.clone(),
                    amount: 1,
                },
                AmountAssignment {
                    choice_id: choices[1].id.clone(),
                    amount: 2,
                },
            ],
        };
        let applied = submit_interaction(
            &mut state,
            viewer,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response,
            },
        )
        .unwrap();
        let [mut left, right] = rows;
        left.count = 1;
        assert_eq!(
            applied.action,
            GameAction::ChooseCountersToRemove {
                response: CounterRemovalResponse::Remove(vec![left.clone(), right.clone()]),
            }
        );
        assert_eq!(
            state.objects[&left.object_id]
                .counters(Reader::Outside)
                .get(&left.counter_type),
            Some(&1)
        );
        assert_eq!(
            state.objects[&right.object_id]
                .counters(Reader::Outside)
                .get(&right.counter_type),
            None
        );
    }

    /// An up-to `DiscardChoice` projects its floor as the count minimum
    /// ("discard one or more" = 1, a minimum set by the card's own text);
    /// floor 0 keeps the "any number" range (CR 107.1c).
    #[test]
    fn up_to_discard_choice_projects_its_floor() {
        let mut state = GameState::new_two_player(42);
        let prompt = |min_count: usize| WaitingFor::DiscardChoice {
            player: PlayerId(0),
            count: 2,
            cards: vec![ObjectId(1), ObjectId(2)],
            source_id: ObjectId(100),
            effect_kind: crate::types::ability::EffectKind::Discard,
            up_to: true,
            min_count,
            unless_filter: None,
            discard_frame: None,
            occurrence_owner: None,
            noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
        };
        for (min_count, min) in [(1, 1), (0, 0)] {
            state.waiting_for = prompt(min_count);
            let constraint = selection_projection(&state.waiting_for, &state, PlayerId(0))
                .unwrap()
                .expect("the discard prompt projects a selection")
                .constraint;
            assert_eq!(constraint, SelectionConstraint::Count { min, max: 2 });
        }
    }

    #[test]
    fn pay_cost_intent_distinguishes_tap_and_untap_tap_creatures() {
        let tap = PayCostKind::TapCreatures {
            mode: crate::types::ability::TapCreaturesSelectionMode::Fixed,
            direction: crate::types::ability::TapStateChange::Tap,
        };
        let untap = PayCostKind::TapCreatures {
            mode: crate::types::ability::TapCreaturesSelectionMode::Fixed,
            direction: crate::types::ability::TapStateChange::Untap,
        };
        assert_eq!(pay_cost_intent(&tap), InteractionIntentCode::Tap);
        assert_eq!(pay_cost_intent(&untap), InteractionIntentCode::Untap);
    }
}
