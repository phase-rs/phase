use crate::game::object_reads::Reader;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::game::game_object::{LinkedColor, ObjectIncarnationRefExt};
use crate::types::ability::{DamageInstructionResult, EffectKind};
use crate::types::ability_visit::{
    granter_symbols, granter_symbols_mut, DefinitionNode, DefinitionNodeMut,
};
use crate::types::action_rejection::ActionRejection;
use crate::types::display_only::DisplayOnly;
use crate::types::events::{
    ConjuredCardAudience, GameEvent, LibrarySearchCardFaceView, LibrarySearchCardView,
};
use crate::types::game_state::{
    CardIdentityRules, CastOfferKind, DamageRow, DigSecondKeepPrompt, DistributionScope, GameState,
    LibraryKnowledgeStamp, PayCostKind, ReplacementChoiceKind, StackEntryKind, WaitingFor,
    ZoneChangeRecord,
};
use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
use crate::types::match_config::MatchPhase;
use crate::types::player::{Player, PlayerId};
use crate::types::zones::{ExileCostSourceZone, Zone};

use super::engine_priority::priority_recipient_after_departure;
use super::players;
use super::public_state::sync_priority_player_from_waiting_for;
use super::topology::{self, SeatAdmission};
use super::turn_control;

pub const HIDDEN_CARD_NAME: &str = "Hidden Card";

/// Resolution-only look, reveal, and damage provenance stays in the rules state.
/// The engine retains it for the active loop, while clients need only the
/// public prompt and the card identities they are otherwise allowed to see.
fn redact_parent_target_iteration_members(ability: &mut crate::types::ability::ResolvedAbility) {
    ability.context.parent_target_iteration_members = None;
    ability.context.damage_delivery_owner = None;
    ability.context.revealed_cards_by_player = None;
    match ability.context.direct_damage_result.as_mut() {
        Some(
            DamageInstructionResult::AwaitingDelivery {
                exact_recipients, ..
            }
            | DamageInstructionResult::Dealt {
                exact_recipients, ..
            },
        ) => *exact_recipients = None,
        Some(DamageInstructionResult::ContinuationPortion) | None => {}
    }
    for (_, child) in ability.child_links_mut() {
        redact_parent_target_iteration_members(child);
    }
}

///
/// Shared by both viewer boundaries: `filter_state_for_viewer` and the direct
/// client serializer (`derived_views::client_state_wire_value`), so a caller
/// that skips the viewer filter still cannot ship the provenance.
pub(crate) fn redact_waiting_for_iteration_members(waiting_for: &mut WaitingFor) {
    match waiting_for {
        WaitingFor::UnlessPayment { pending_effect, .. }
        | WaitingFor::UnlessPaymentChooseCost { pending_effect, .. } => {
            redact_parent_target_iteration_members(pending_effect);
        }
        // CR 608.2d: the paused resolution-time division effect is retained in
        // authoritative state to resume from; the prompt (`targets`, `total`,
        // `unit`) is the whole public surface, so its private look-result
        // provenance never reaches a viewer.
        WaitingFor::DistributeAmong {
            scope: DistributionScope::ResolutionCandidates { pending_effect },
            ..
        } => {
            redact_parent_target_iteration_members(pending_effect);
        }
        _ => {}
    }
}

/// Who may know what a prompt says. Every prompt has a class: a new `WaitingFor`
/// variant does not compile until it is given one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAudience {
    /// No field, list length or presence of the prompt depends on something an
    /// opponent may not know. An object id alone is not an identity (CR 400.2).
    Everyone,
    /// The prompt itself is private: a viewer without private access to the
    /// acting player receives `Priority` for that player.
    ActorOnly,
    /// Part of the payload is private. `filter_state_for_scope` redacts it in a
    /// block that names this variant.
    ByHand,
}

pub fn prompt_audience(waiting_for: &WaitingFor) -> PromptAudience {
    match waiting_for {
        // CR 702.47a: splice cards are revealed only as the spell is cast.
        WaitingFor::SpliceOffer { .. }
        // CR 402.3 + CR 712.8b: a resolution can offer this for an unrevealed hand card and then be cancelled.
        | WaitingFor::ModalFaceChoice { .. }
        // CR 702.37c + CR 708.4: the card may be about to be cast face down.
        | WaitingFor::AlternativeCastChoice { .. }
        // CR 702.37c + CR 708.4: the card may be about to be cast face down.
        | WaitingFor::CastingVariantChoice { .. }
        // CR 702.94a: a card with miracle is unknown until it is revealed.
        | WaitingFor::MiracleReveal { .. } => PromptAudience::ActorOnly,
        WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::DigChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::OutsideGameChoice { .. }
        | WaitingFor::ChooseFromZoneChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::DiscardChoice { .. }
        | WaitingFor::EffectZoneChoice { .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::NamedChoice { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::ModeChoice { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. }
        | WaitingFor::PayAmountChoice { .. } => PromptAudience::ByHand,
        WaitingFor::Priority { .. }
        | WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::HeroEventChoice { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::AbilityModeChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. }
        | WaitingFor::PhyrexianPayment { .. } => PromptAudience::Everyone,
    }
}

/// What `viewer` receives in place of a prompt whose existence is private, or
/// `None` when the viewer may know of the prompt. `viewer` is `None` for the
/// unseated audience.
pub(crate) fn concealed_prompt_for_viewer(
    state: &GameState,
    viewer: Option<PlayerId>,
) -> Option<WaitingFor> {
    match &state.waiting_for {
        // CR 708.5: even the X range and cost can identify a face-down card.
        // Until commitment, everyone but the submitter still sees ordinary priority.
        WaitingFor::PayAmountChoice { player, .. }
            if state.waiting_for.is_turn_face_up_announcement()
                && viewer
                    != Some(turn_control::authorized_submitter_for_player(
                        state, *player,
                    )) =>
        {
            Some(WaitingFor::Priority { player: *player })
        }
        wait => match prompt_audience(wait) {
            PromptAudience::ActorOnly => {
                let player = wait.acting_player()?;
                // CR 724.4: whoever may see that player's hand sees the prompt.
                let may_know = viewer.is_some_and(|viewer| {
                    viewer_has_private_access_to_player(state, viewer, player)
                });
                // CR 117.5 + CR 702.94a: a miracle offer stands where another
                // player's Priority may have been, and that is what it looks like.
                let shown = match wait {
                    WaitingFor::MiracleReveal {
                        displaced_player, ..
                    } => priority_recipient_after_departure(state, Some(*displaced_player)),
                    _ => player,
                };
                (!may_know).then_some(WaitingFor::Priority { player: shown })
            }
            PromptAudience::Everyone | PromptAudience::ByHand => None,
        },
    }
}

/// CR 400.2 + CR 603.3b: A recipient prompt is either live or parked behind
/// trigger ordering (the `OrderTriggers` resume). Its paid activation and
/// source snapshot are server authority in both places, even while that prompt
/// is hidden behind another interaction.
pub(crate) fn redact_mana_recipient_prompt_authority(state: &mut GameState) {
    let redact = |waiting_for: &mut WaitingFor| {
        if let WaitingFor::NamedChoice {
            source: Some(source),
            ..
        } = waiting_for
        {
            if source.pending_mana_ability.take().is_some() {
                source.context = None;
            }
        }
    };
    redact(&mut state.waiting_for);
    if let Some(resume) = state
        .pending_trigger_order
        .as_mut()
        .and_then(|order| order.resume_after_ordering.as_deref_mut())
    {
        redact(resume);
    }
}

/// Produce a client-safe projection without changing the authoritative state.
/// The public paid-cast prompt and permission remain intact; only the cleanup
/// capability used to validate it is removed.  Both viewer filtering and the
/// direct client serializer use this one typed boundary.
///
/// Objects and departed stack spells are written only where the redaction
/// changes them, so a state with nothing to redact shares both maps with
/// `state`.
pub(crate) fn project_paid_cast_cleanup_authority(state: &GameState) -> GameState {
    let mut projected = state.clone();
    redact_paid_cast_cleanup_authority(&mut projected.waiting_for);
    let object_redactions: Vec<_> = state
        .objects
        .iter()
        .filter_map(|(object_id, object)| {
            redacted_casting_permissions(object).map(|permissions| (*object_id, permissions))
        })
        .collect();
    for (object_id, permissions) in object_redactions {
        if let Some(object) = projected.objects.get_mut(&object_id) {
            object.casting_permissions = permissions;
        }
    }
    let departed_redactions: Vec<_> = state
        .departed_stack_spells
        .iter()
        .flat_map(|(object_id, incarnations)| {
            incarnations
                .iter()
                .filter_map(move |(incarnation, departed)| {
                    redacted_casting_permissions(&departed.object)
                        .map(|permissions| (*object_id, *incarnation, permissions))
                })
        })
        .collect();
    for (object_id, incarnation, permissions) in departed_redactions {
        if let Some(departed) = projected
            .departed_stack_spells
            .get_mut(&object_id)
            .and_then(|incarnations| incarnations.get_mut(&incarnation))
        {
            departed.object.casting_permissions = permissions;
        }
    }
    projected
}

/// A paid cast offered during resolution carries private ownership of the
/// temporary cleanup and its delayed-trigger receipts. The offer remains the
/// public prompt, but neither capability belongs in a viewer projection.
fn redact_paid_cast_cleanup_authority(waiting_for: &mut WaitingFor) {
    match waiting_for {
        WaitingFor::CastOffer { kind, .. } => match kind {
            CastOfferKind::Adventure { .. }
            | CastOfferKind::Miracle { .. }
            | CastOfferKind::Madness { .. }
            | CastOfferKind::Paradigm { .. }
            | CastOfferKind::Cascade { .. }
            | CastOfferKind::Discover { .. }
            | CastOfferKind::Ripple { .. }
            | CastOfferKind::FreeCastWindow { .. } => {}
            CastOfferKind::GraveyardPaidCast { cleanup, .. } => {
                redact_resolution_cleanup_authority(cleanup);
            }
        },
        // Keep this complete rather than using a catch-all: new pause states
        // must explicitly decide whether they carry paid-cast authority.
        WaitingFor::Priority { .. }
        | WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::DigChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::OutsideGameChoice { .. }
        | WaitingFor::ChooseFromZoneChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::DiscardChoice { .. }
        | WaitingFor::HeroEventChoice { .. }
        | WaitingFor::EffectZoneChoice { .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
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
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        // CR 601.2f: the cost-reduction order election pauses cost determination,
        // well before a resolution-owned paid cast exists, so it carries no
        // cleanup authority to redact.
        | WaitingFor::OrderCostReductions { .. }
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
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. }
        | WaitingFor::PayAmountChoice { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. }
        | WaitingFor::PhyrexianPayment { .. } => {}
    }
}

/// A resolution-cast cleanup is carried from a paid offer onto the temporary
/// casting permission while its face choice or mana payment is pending. The
/// owner and receipts remain server-only capabilities at that later stage too.
fn redact_resolution_cleanup_authority(cleanup: &mut crate::types::ability::ResolutionCastCleanup) {
    cleanup.offer_id = None;
    cleanup.delayed_trigger_receipts.clear();
    // CR 603.2h limit authority is rules-execution state like the trigger-limit ledgers
    // this module already clears; no viewer consumer reads it.
    cleanup.indicated_action = None;
}

fn redact_casting_permission_cleanup_authority(
    permissions: &mut [crate::types::ability::CastingPermission],
) {
    for permission in permissions {
        match permission {
            crate::types::ability::CastingPermission::AdventureCreature
            | crate::types::ability::CastingPermission::PlayFromExile { .. }
            | crate::types::ability::CastingPermission::ExileWithAltAbilityCost { .. }
            | crate::types::ability::CastingPermission::WarpExile { .. }
            | crate::types::ability::CastingPermission::Plotted { .. }
            | crate::types::ability::CastingPermission::Foretold { .. } => {}
            crate::types::ability::CastingPermission::ExileWithAltCost {
                resolution_cleanup,
                ..
            } => {
                if let Some(cleanup) = resolution_cleanup {
                    redact_resolution_cleanup_authority(cleanup);
                }
            }
        }
    }
}

/// `object`'s casting permissions with their cleanup authority redacted, or
/// `None` when the redaction leaves them unchanged.
fn redacted_casting_permissions(
    object: &crate::game::game_object::GameObject,
) -> Option<Vec<crate::types::ability::CastingPermission>> {
    let mut permissions = object.casting_permissions.clone();
    redact_casting_permission_cleanup_authority(&mut permissions);
    (permissions != object.casting_permissions).then_some(permissions)
}

pub(crate) fn interaction_object_identity_is_visible(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|object| object.name != HIDDEN_CARD_NAME)
}

/// Projects ephemeral rejection metadata through the same viewer filter as the
/// state snapshot. The state is filtered before identity checks so hidden card
/// names can never be reintroduced through a rejected action's object ids.
pub fn filter_action_rejection_for_viewer(
    state: &GameState,
    viewer: PlayerId,
    rejection: &ActionRejection,
) -> ActionRejection {
    if rejection.related_object_ids.is_empty() {
        return rejection.clone();
    }
    let filtered = filter_state_for_viewer(state, viewer);
    ActionRejection {
        code: rejection.code,
        disposition: rejection.disposition,
        message: rejection.message.clone(),
        related_object_ids: rejection
            .related_object_ids
            .iter()
            .copied()
            .filter(|object_id| interaction_object_identity_is_visible(&filtered, *object_id))
            .collect(),
    }
}

/// Capture the authoritative display characteristics learned at the search
/// boundary, so later zone changes/redaction never require a live object lookup.
pub(crate) fn capture_library_search_card_view(
    object: &crate::game::game_object::GameObject,
) -> LibrarySearchCardView {
    let current_face = LibrarySearchCardFaceView {
        name: object.name.clone(),
        mana_cost: object.mana_cost.clone(),
        mana_value: object.effective_mana_value(),
        colors: object.effective_colors(),
        card_type: object.card_types.clone(),
        keywords: object.keywords.clone(),
        power: object.power(Reader::Outside),
        toughness: object.toughness(Reader::Outside),
        loyalty: object.loyalty(Reader::Outside),
        printed_ref: object.printed_ref.clone(),
    };
    let front_face = LibrarySearchCardFaceView {
        name: object.base_name.clone(),
        mana_cost: object.base_mana_cost.clone(),
        mana_value: object.base_mana_cost.mana_value(),
        colors: object.base_color.clone(),
        card_type: object.base_card_types.clone(),
        keywords: object.base_keywords.clone(),
        power: object.copiable_base_power(Reader::Outside),
        toughness: object.copiable_base_toughness(Reader::Outside),
        loyalty: object.base_loyalty,
        printed_ref: object.base_printed_ref.clone(),
    };
    let back_face = object
        .back_face
        .as_ref()
        .map(|face| LibrarySearchCardFaceView {
            name: face.name.clone(),
            mana_cost: face.mana_cost.clone(),
            mana_value: face.mana_cost.mana_value(),
            colors: face.color.clone(),
            card_type: face.card_types.clone(),
            keywords: face.keywords.clone(),
            power: face.power,
            toughness: face.toughness,
            loyalty: face.loyalty,
            printed_ref: face.printed_ref.clone(),
        });
    LibrarySearchCardView {
        owner: object.owner,
        zone: object.zone,
        identity: ObjectIncarnationRef::from_object(object),
        card_id: object.card_id,
        printing: object.printing.clone(),
        current_face,
        front_face,
        back_face,
    }
}

/// Which of the three viewer-visible pin carriers is asking, so the `slot.source` leg of
/// [`pins_name_hidden_source`] runs only where it guards something. Carrier 1 co-publishes the
/// same `DecisionSlot.source` unredacted beside its own schema, as `schema.points[].slot.source`,
/// so dropping the declaration for it would hide nothing that arm hands over anyway; carriers 2
/// and 3 publish NO schema. Grounded on the SOURCE because that is the axis the leg itself reads
/// — a pin and the point it answers need not be whole-slot equal, since a declaration may pin a
/// choice the schema publishes under a different [`ChoicePoint`] on one source.
///
/// Private, and an ARGUMENT to the one predicate rather than a second predicate: splitting
/// `pins_name_hidden_source` in two would mint the second hidden-information authority this
/// module exists to avoid. Typed, never a `bool`, so both call-site values are self-documenting.
enum PinCarrier {
    /// The proposer-facing offer, beside its own schema.
    OfferWithSchema,
    /// The responder-facing copy on the proposal, and the recorded loop period — pins with no
    /// schema beside them.
    PinsOnly,
}

/// CR 733.2b: the responder's right is to name a place where they will make "a choice that's
/// different than what's been proposed", so the proposal they see must be the whole proposal or
/// none of it. A partially-redacted pin set is a LIE about what was proposed — it would show a
/// shortened sequence the proposer never suggested — so this is ALL-OR-NOTHING: one pin naming an
/// object this viewer may not see drops the entire pin vector.
///
/// THE SINGLE AUTHORITY for that decision. It is keyed on `[PinnedDecision]` rather than on
/// `DecisionTemplate` because this engine has several viewer-visible carriers of that same vector,
/// and a per-carrier copy of the predicate is exactly what let them drift before:
///
/// 1. `WaitingFor::LoopShortcut.declaration.decisions` — the proposer-facing offer.
/// 2. `WaitingFor::RespondToShortcut.proposal.template.decisions` — the responder-facing copy.
///    `game::engine::handle_declare_shortcut` moves the identical template verbatim onto
///    `ShortcutProposal.template` one state transition later, where every responder and spectator
///    reads it. `ShortcutProposal.published_declaration.decisions` rides the same proposal to the
///    same readers, carrying the declaration carrier 1 publishes.
///
/// `GameState::decision_templates` is one more carrier and deliberately does NOT route here: it
/// is redacted wholesale by the private-access retain
/// (`filtered.decision_templates.retain(|t| can_view_private_for_player(t.owner))` — CR 724.4, the
/// SAME predicate carriers 1 and 2 apply), so a template this viewer may not privately view is
/// REMOVED entirely and there is nothing left for this predicate to answer about it.
///
/// A SEAT needs no redaction, and that is an ENGINE property rather than a CR one — no rule makes
/// seat identity public. This projection hides card identities and hidden-zone contents; the seat
/// list itself is never per-viewer filtered (`filtered.players[..]` is redacted in place, never
/// removed), so a `PlayerId` names something every viewer already has. CR 115.2 is cited for the
/// narrower thing it actually says: a spell or ability may target a player when it specifies so,
/// which is what makes a seat a legal pin value at all.
///
/// STATED ABOUT THE SEAT RATHER THAN ABOUT ONE SPELLING, because a seat now has two of them:
/// `TargetPin::Player` (the CR 115.10a CHOICE class) and `AnnouncementSubject::Seat` inside a
/// `Ranking` (the CR 601.2c TARGET class). Redaction asks "does this name an identity this viewer
/// may not see", a question the CHOICE/TARGET split does not bear on at all — which is why both
/// arms below answer `false` for this ONE reason rather than two. It is also why the split cannot
/// quietly open a leak here: the `AnnouncementSubject` match is wildcard-free, so a future subject
/// kind that DOES name a hidden identity gets a compile error instead of a `false`.
///
/// `target_hidden` is passed in rather than re-derived so that the declaration's object identities
/// and the offer schema's legal targets are answered by ONE hidden-info authority; two derivations
/// could disagree about the same object.
fn pins_name_hidden_source(
    pins: &[crate::analysis::decision_template::PinnedDecision],
    target_hidden: &dyn Fn(ObjectId) -> bool,
    carrier: PinCarrier,
) -> bool {
    use crate::analysis::decision_template::{
        AnnouncementSubject, DecisionSlot, DecisionSource, PinnedDecision, Ranking, TargetPin,
        TargetSchedule,
    };
    let source_hidden = |source: &DecisionSource| match source {
        crate::types::game_state::YieldTarget::ThisObject { source_id, .. } => {
            target_hidden(*source_id)
        }
        // A card identity, not a live object: it names no zone occupant to hide.
        crate::types::game_state::YieldTarget::AllCopies { .. } => false,
    };
    // CR 733.2b: on a carrier that publishes no schema, the slot's own source is an identity the
    // viewer receives with the proposal and has no other seam to drop it. `source_hidden` above is
    // the function this predicate's doc already names for exactly this call.
    let slot_source_hidden = |slot: &DecisionSlot| {
        matches!(carrier, PinCarrier::PinsOnly) && source_hidden(&slot.source)
    };
    // A `Scheduled` step carries a whole `Ranking`, so the walk descends one level further
    // than the pin: EVERY subject in every step is inspected, not just the head the current
    // episode would resolve. The whole ranking travels with the projected declaration the
    // responder receives under CR 733.2b even though the drive resolves only the head, so a
    // hidden identity in the tail is a leak on exactly the same footing as one in the head.
    //
    // Wildcard-free over `AnnouncementSubject`: a future subject kind gets a compile-time
    // visit here. The `Seat` arm is `false` for the SEAT reason given above — seat identity is
    // public in this engine — which is stated about the seat rather than about either spelling
    // precisely so both arms can cite it once.
    let subject_hidden = |subject: &AnnouncementSubject| match subject {
        AnnouncementSubject::Object(source) => source_hidden(source),
        AnnouncementSubject::Seat(_) => false,
    };
    let ranking_hidden = |ranking: &Ranking| ranking.iter().any(&subject_hidden);
    let pin_hidden = |pin: &TargetPin| match pin {
        TargetPin::ByIdentity(source) => source_hidden(source),
        TargetPin::Player(_) => false,
        TargetPin::Scheduled(schedule) => match schedule {
            TargetSchedule::Constant(ranking) => ranking_hidden(ranking),
            TargetSchedule::RoundRobin(rankings) => rankings.iter().any(&ranking_hidden),
            TargetSchedule::Piecewise(steps) => {
                steps.iter().any(|(_, ranking)| ranking_hidden(ranking))
            }
        },
    };
    // Wildcard-free over `PinnedDecision`, so a future variant that carries an object
    // identity gets a compile-time visit here instead of leaking silently.
    //
    // `slot` IS inspected, and only on the carriers where inspecting it guards something.
    // `PinCarrier::OfferWithSchema` skips the leg: that arm co-publishes the same
    // `DecisionSlot.source` unredacted as `schema.points[].slot.source`, so dropping the
    // declaration there would hide nothing the same arm hands over anyway, and it would start
    // dropping offers from their own proposer for no gain. The SOURCE is the right ground, and
    // the only one available: this leg calls `slot_source_hidden`, which reads
    // `slot.source` and nothing else, and a pin need not be whole-slot equal to the point it
    // answers now that the slot carries a typed choice point. `PinCarrier::PinsOnly` runs it: carriers 2 and 3 publish NO
    // schema, so the slot's source reaches the viewer with no other seam to drop it. Naming the
    // decision each answer belongs to is exactly what a responder-facing render of the answered
    // decisions does, which is what turns a latent exposure into a rendered one.
    //
    // Today's producers still mint only card identities and stack/battlefield objects into a
    // `DecisionSlot.source`, so on every board this engine currently reaches the leg answers
    // `false` — it is wired so a producer that slots a hidden-zone source cannot open the leak
    // silently, not because one does today.
    //
    // ONE MEMBER OF THE SAME IDENTITY CLASS STAYS OUTSIDE THIS PREDICATE'S POPULATION: the
    // per-slot life aggregate the certificate's measured period carries, which rides both
    // shortcut beats unredacted. This predicate is keyed on the pin vector, so widening it over a
    // period would mint the second hidden-information authority this module exists to avoid, and
    // closing it must first decide what a partially-redacted aggregate means for the elimination
    // bound that reserves its length. Tracked as "`PeriodicDelta.victim_slot` publishes a
    // `DecisionSlot.source` to every viewer on both shortcut beats, with no redaction seam".
    pins.iter().any(|pin| match pin {
        PinnedDecision::Targets { slot, targets } => {
            slot_source_hidden(slot) || targets.iter().any(&pin_hidden)
        }
        // Every variant carries a slot, so every carrier's source reaches the one
        // slot-keyed test — no variant is an exception to it.
        PinnedDecision::Order { slot, .. }
        | PinnedDecision::Mode { slot, .. }
        | PinnedDecision::MayChoice { slot, .. }
        | PinnedDecision::UnlessBreak { slot, .. }
        | PinnedDecision::ConvokeTaps { slot }
        | PinnedDecision::CleanupDiscard { slot }
        | PinnedDecision::ManaColor { slot, .. } => slot_source_hidden(slot),
    })
}

/// CR 701.20e + CR 724.4: every object this viewer has been privately SHOWN — the
/// looked-at set behind a `private_look_player` peek, unioned with the exact objects
/// each active search session taught them (CR 400.7 keys that by incarnation, so a card
/// that has since moved teaches nothing).
///
/// One authority with two readers inside this module: the identity decision, and the
/// pin-carrier target redaction, which must answer "may this viewer see that object?"
/// the same way — a per-caller copy is what let two of the pin carriers drift apart.
pub fn privately_looked_at_ids(
    state: &GameState,
    viewer: PlayerId,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> HashSet<ObjectId> {
    privately_looked_at_ids_for_scope(state, Some(viewer), can_view_private_for_player)
}

fn privately_looked_at_ids_for_scope(
    state: &GameState,
    viewer: Option<PlayerId>,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> HashSet<ObjectId> {
    let mut visible: HashSet<ObjectId> = match state.private_look_player {
        Some(looker) if can_view_private_for_player(looker) => {
            state.private_look_ids.iter().copied().collect()
        }
        _ => HashSet::new(),
    };
    if let Some(look) = state
        .private_library_piles
        .as_ref()
        .and_then(|frame| frame.look.as_ref())
        .filter(|look| can_view_private_for_player(look.looker))
    {
        visible.extend(look.cards.iter().filter_map(|identity| {
            state.objects.get(&identity.object_id).and_then(|card| {
                (card.zone == Zone::Library && card.incarnation == identity.incarnation)
                    .then_some(card.id)
            })
        }));
    }
    for (_, search) in state.active_library_searches.iter() {
        if viewer.is_some_and(|viewer| search.learned_audience().contains(&viewer)) {
            for (owner, zone, identity) in search.looked_at() {
                if state
                    .objects
                    .get(&identity.object_id)
                    .is_some_and(|object| {
                        object.owner == *owner
                            && object.zone == *zone
                            && object.incarnation == identity.incarnation
                    })
                {
                    visible.insert(identity.object_id);
                }
            }
        }
    }
    visible
}

/// CR 401.2 + CR 401.4 + CR 701.20e: may `viewer` legitimately see the FACE of one card
/// sitting in a hidden pile they have been asked to ACT on?
///
/// CR 401.2 states the two library prohibitions separately ("players can't look at OR
/// change the order of cards in a library") and CR 401.4 lifts only the ordering one, so
/// being the acting authority on a pile is never itself permission to see it. The answer
/// is exactly the three look channels a dig records, and this is their single authority:
///
///  * [`is_visible_revealed_card`] carries two of them — `state.revealed_cards` (a
///    CR 701.20a public reveal-dig) and `state.viewer_knows_card_identity` (a remembered
///    CR 701.20e private look, written by `remember_card_identities`);
///  * [`privately_looked_at_ids`] carries the third — the still-open look-only window
///    (`private_look_player` / `DigSource::PriorLook`) and active search sessions.
///
/// These are the same three the `dig_visible` comment in
/// [`identity_projection_for_viewer`] enumerates as the pile's whole visibility story.
/// Exported so an out-of-crate consumer that must ACT on a hidden pile — the AI's
/// `DigRestSplitChoice` arranger, which runs on the UNFILTERED `GameState` and would
/// otherwise sort by true card value — asks this question instead of growing a fourth,
/// silently drifting copy of the check.
pub fn viewer_may_see_hidden_pile_card(
    state: &GameState,
    viewer: PlayerId,
    obj_id: ObjectId,
) -> bool {
    let can_view_private_for_player =
        |player: PlayerId| viewer_has_private_access_to_player(state, viewer, player);
    is_visible_revealed_card(state, viewer, obj_id)
        || privately_looked_at_ids(state, viewer, &can_view_private_for_player).contains(&obj_id)
}

/// Which identity projection applies to one object in one viewer's frame.
///
/// The map carries one leaf per object. Each consumer matches the leaves
/// exhaustively so a new kind of disclosure cannot bypass either projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdentityProjection {
    /// [`hide_card`]: a hidden-zone card, a supplementary-deck card, or a face-down
    /// exiled card the viewer holds no look permission for.
    Hidden,
    /// [`redact_face_down_identity_from_observer`]: a face-down permanent or spell the
    /// viewer neither controls nor may look under (CR 708.5).
    FaceDownRedacted,
    /// [`reveal_face_down_printed_identity`]: the other side of the same two-sided
    /// pair — a face-down permanent or spell the viewer may look under, whose back
    /// face's printed card is written onto the projected object. A conspiracy's
    /// private agenda choices are a SEPARATE disclosure and stay redacted unless the
    /// view is the controller's own.
    FaceDownRevealed,
    /// CR 708.5 + CR 731.2e: show the top of the pile, not its face-down component.
    FaceDownComponentRedacted,
}

/// CR 601.2a + CR 406.3b: an object `player` may cast from where it currently sits must
/// stay identifiable to them, because casting moves THAT CARD from that zone to the
/// stack. CR 406.3b states the coupling in the look -> cast direction; this is its
/// CONVERSE, so it may fire only where the admission has a SUBJECT.
///
/// Two conjuncts, and each answers a different way the inference can fail:
/// * [`casting::cast_permissions_name_their_grantee`] — where the admission rests on a
///   permission the OBJECT carries, an absent `granted_to` admits every player, which
///   as a disclosure rule would name every seat as entitled to look. Where it rests on
///   a `player`-parameterised static the object carries no permission and this is
///   vacuously true, the subject being the `player` the gate was asked about.
/// * CR 724.4: information visible to a controlled player is visible to their
///   controller. The gate is therefore asked about every player the viewer holds
///   private access to — the same closure every other exemption in this projection
///   already shares — never about the seat alone.
///
/// CR 708.5 + CR 708.2a: a face-down permanent's look permission belongs to its
/// CONTROLLER and its live characteristics are already public, so the face-down
/// battlefield/stack pair sits OUTSIDE this exemption and keeps its shipped decision.
///
/// The shipped `MayLookAtTopOfLibrary` and `player_may_look_at_facedown_exile`
/// exemptions stay exactly where they are; this generalises them, and because it only
/// ever REMOVES `Hidden` entries a refusal by either conjunct leaves shipped behaviour
/// untouched.
///
/// Conjunct order is load-bearing for cost, not for meaning: `casting_permissions` is
/// empty on almost every object and `can_view_private_for_player` is true for exactly
/// one player outside turn control, so the gate is asked once per candidate rather than
/// once per seat. One cost is named rather than discovered: `filter_state_for_viewer`
/// runs on every state update and `castable_from_current_zone` performs a
/// battlefield-static scan for the TOP card of each own library — its own
/// `library.front()` guard keeps the rest of the library off that path. If that residue
/// measures hot the remedy is to hoist the scan's per-viewer result out of the loop
/// exactly as the shipped top-of-library visible set already does — never to narrow the
/// rule.
fn exempt_from_hiding(
    state: &GameState,
    obj: &crate::game::game_object::GameObject,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> bool {
    crate::game::casting::cast_permissions_name_their_grantee(obj)
        && state.players.iter().any(|pl| {
            can_view_private_for_player(pl.id)
                // CR 401.5: The cast-grant inference must respect the same
                // stopped look window as the explicit top-of-library grant.
                && !(obj.zone == Zone::Library
                    && !foreign_library_top_visible_during_action(state, pl.id, obj.owner, obj.id)
                    && state.players.iter().any(|seat| seat.id == obj.owner)
                    && state.library_of(obj.owner).front() == Some(&obj.id))
                && crate::game::casting::castable_from_current_zone(state, obj, pl.id, None)
        })
}

/// Hides `obj_id` from a viewer unless they may cast it from where it is
/// ([`exempt_from_hiding`]).
fn hide_unless_exempt(
    state: &GameState,
    obj_id: ObjectId,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
    projections: &mut BTreeMap<ObjectId, IdentityProjection>,
) {
    let exempt = state
        .objects
        .get(&obj_id)
        .is_some_and(|obj| exempt_from_hiding(state, obj, can_view_private_for_player));
    if !exempt {
        projections.insert(obj_id, IdentityProjection::Hidden);
    }
}

/// CR 402.3: hides from `viewer` the hands of `owners`, except the cards `viewer` may know: a
/// revealed card, one they looked at (`private_look_visible` is [`privately_looked_at_ids`] for
/// `viewer`), and the hand of a player whose private information they may see (CR 724.4).
fn hide_hands_of(
    state: &GameState,
    viewer: PlayerId,
    owners: impl Iterator<Item = PlayerId>,
    private_look_visible: &HashSet<ObjectId>,
    projections: &mut BTreeMap<ObjectId, IdentityProjection>,
) {
    let can_view_private_for_player =
        |player: PlayerId| viewer_has_private_access_to_player(state, viewer, player);
    let hand_ids = owners
        .filter(|&owner| !can_view_private_for_player(owner))
        .flat_map(|owner| state.players[owner.0 as usize].hand.iter().copied());
    for obj_id in hand_ids {
        if !is_visible_revealed_card(state, viewer, obj_id)
            && !state.viewer_knows_card_identity(viewer, obj_id)
            && !private_look_visible.contains(&obj_id)
        {
            hide_unless_exempt(state, obj_id, &can_view_private_for_player, projections);
        }
    }
}

/// Product policy, not a rule: once the match is over for good, the hand an eliminated player
/// still holds stays open to everyone. Between the games of a match it is not over. In a game
/// that began with three or more players the losers have left with their cards (CR 800.4a), so
/// they hold none, and [`hide_departed_cards`] decides.
fn final_hand_stays_open(state: &GameState, player: &Player) -> bool {
    state.match_phase == MatchPhase::Completed && player.is_eliminated
}

/// CR 800.4a: who knows each hidden card of the players about to leave together. For every card
/// that is not public, the seats besides its owner that may identify it, possibly none. A card
/// of theirs without an entry is public. Leaving can still reveal one that has an entry, such as
/// a foretold card (CR 702.143f).
///
/// Read before the departure changes anything: it ends Telepathy and turn control, and moving a
/// card ends what was known about it (CR 400.7). `just_revealed` are the cards the current
/// action showed to everybody, which `revealed_cards` may no longer hold.
pub(crate) fn departing_card_audiences(
    state: &GameState,
    leaving: &HashSet<PlayerId>,
    just_revealed: &HashSet<ObjectId>,
) -> HashMap<ObjectId, Vec<PlayerId>> {
    let mut revealed = super::derived::continuously_revealed_cards(state);
    revealed.extend(state.revealed_cards.iter().chain(just_revealed).copied());
    let hidden_by_seat: Vec<(PlayerId, BTreeSet<ObjectId>)> = state
        .players
        .iter()
        .map(|seat| (seat.id, hidden_from(state, seat.id)))
        .collect();
    // CR 601.2a: an announced spell is on the stack for everybody to see. Its object keeps its old
    // zone until the cast is finished.
    let announced: HashSet<ObjectId> = state
        .stack
        .iter()
        .filter(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }))
        .map(|entry| entry.id)
        .collect();
    identity_projection_for_unseated_viewer(state)
        .into_iter()
        .filter(|(id, _)| !announced.contains(id))
        .filter_map(|(id, projection)| match projection {
            IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted => Some(id),
            // CR 731.2e: the top card of such a pile is public; only the buried one is hidden,
            // and the departure reveals it (CR 708.9).
            IdentityProjection::FaceDownRevealed
            | IdentityProjection::FaceDownComponentRedacted => None,
        })
        .filter(|&id| !revealed_to_every_seat(state, &revealed, id))
        .filter_map(|id| {
            let owner = state.objects.get(&id)?.owner;
            leaving.contains(&owner).then(|| {
                let seats: Vec<PlayerId> = hidden_by_seat
                    .iter()
                    .filter(|(seat, hidden)| *seat != owner && !hidden.contains(&id))
                    .map(|&(seat, _)| seat)
                    .collect();
                (id, seats)
            })
        })
        .collect()
}

/// Whether `viewer` knows a card that left the game hidden with its owner: their own card, or
/// one they could identify when it left. Asked about the viewer alone: CR 724.4 lets the
/// controller of a player see what that player sees of the game, and this card has left it.
fn knows_departed_card(
    state: &GameState,
    viewer: Option<PlayerId>,
    owner: PlayerId,
    id: ObjectId,
) -> bool {
    viewer.is_some_and(|viewer| viewer == owner || state.viewer_knows_card_identity(viewer, id))
}

/// CR 400.2 + CR 406.3 + CR 800.4a: hides the cards that left the game with their owner from a
/// hand, a library or face down in exile. The engine keeps them face up in exile; to whoever did
/// not know one, leaving did not show it. A card that has moved on from there is a new object
/// (CR 400.7), and its mark is void.
fn hide_departed_cards(
    state: &GameState,
    viewer: Option<PlayerId>,
    projections: &mut BTreeMap<ObjectId, IdentityProjection>,
) {
    for mark in &state.product_knowledge_state.departed_hidden_cards {
        let hidden = state.objects.get(&mark.object_id).is_some_and(|object| {
            object.zone == Zone::Exile
                && ObjectIncarnationRef::from_object(object) == *mark
                && !knows_departed_card(state, viewer, object.owner, mark.object_id)
        });
        if hidden {
            projections.insert(mark.object_id, IdentityProjection::Hidden);
        }
    }
}

/// What one viewer's copy hides: the shared identity decision, and what only a copy must hide.
/// `private_look_visible` is [`privately_looked_at_ids_for_scope`] for `viewer`.
fn viewer_copy_projection(
    state: &GameState,
    viewer: Option<PlayerId>,
    private_look_visible: &HashSet<ObjectId>,
) -> BTreeMap<ObjectId, IdentityProjection> {
    let Some(seat) = viewer else {
        let mut projections = identity_projection_for_unseated_viewer(state);
        hide_departed_cards(state, None, &mut projections);
        return projections;
    };
    let mut projections = identity_projection_for_viewer(state, seat);
    // CR 402.3 + CR 808.5 / CR 810.5: a hand is hidden from everyone but its owner and the
    // owner's side, alive or not. An id without a seat is on no side.
    let own_side = topology::team_members_admitting(state, seat, SeatAdmission::IncludingDeparted);
    let owners = state
        .players
        .iter()
        .filter(|player| !own_side.contains(&player.id))
        .filter(|player| !final_hand_stays_open(state, player))
        .map(|player| player.id);
    hide_hands_of(state, seat, owners, private_look_visible, &mut projections);
    hide_departed_cards(state, viewer, &mut projections);
    projections
}

/// CR 400.2: the identity decision the rules engine reasons with, for every object in every
/// collection this projection redacts, keyed by `ObjectId`.
///
/// Loop-shortcut detection reads it as is, through [`proposer_hidden_view`], which applies the
/// leaves that HIDE to build a detection-drive clone. A copy sent to a viewer starts from it
/// and hides more ([`viewer_copy_projection`]): the hands of every seat outside the viewer's
/// side, alive or not (except the last hand of a finished match, `final_hand_stays_open`), and
/// cards that left the game hidden with their owner. [`filter_state_for_viewer`] applies every
/// leaf of that.
///
/// Behaviour-preserving as a hoist because the collections are DISJOINT — a battlefield
/// or stack object is in no hand, library, supplementary deck or exile list — and all
/// leaves mutate only `state.objects[id]`, so no collection's predicate can read a
/// field another collection's leaf wrote. Every membership computation below reads the
/// unredacted `state`, which is what the shipped loops read too.
pub(crate) fn identity_projection_for_viewer(
    state: &GameState,
    viewer: PlayerId,
) -> BTreeMap<ObjectId, IdentityProjection> {
    let mut projections: BTreeMap<ObjectId, IdentityProjection> = BTreeMap::new();
    let can_view_private_for_player =
        |player: PlayerId| viewer_has_private_access_to_player(state, viewer, player);
    let hide = |projections: &mut BTreeMap<ObjectId, IdentityProjection>, obj_id: ObjectId| {
        hide_unless_exempt(state, obj_id, &can_view_private_for_player, projections);
    };

    let private_look_visible = privately_looked_at_ids(state, viewer, &can_view_private_for_player);

    hide_hands_of(
        state,
        viewer,
        players::opponents(state, viewer).into_iter(),
        &private_look_visible,
        &mut projections,
    );

    // CR 701.62a: the manifest dread controller's own view of the two cards it
    // looked at. Every other seat's view of them is `revealed_to_every_seat`.
    let manifest_dread_visible: HashSet<ObjectId> = match &state.waiting_for {
        WaitingFor::ManifestDreadChoice { player, cards, .. }
            if can_view_private_for_player(*player) =>
        {
            cards.iter().copied().collect()
        }
        _ => HashSet::new(),
    };

    // CR 701.20e: the looked-at pile is shown only to the looking player, and
    // the `DigChoice` prompt's `player` IS that looker — `effects::dig` parks it
    // as `ability.controller`, the same player it hands the look to.
    //
    // The follow-up `DigRestSplitChoice` deliberately has NO arm here. Its
    // `player` is the prompt's ACTING authority, which CR 401.4 makes the
    // library's OWNER for a `DigRestSplitScope::OrderOnly` prompt — a different
    // player than the looker whenever the dig read someone else's library.
    // CR 401.2 states the two prohibitions separately ("players can't look at
    // OR change the order of cards in a library") and CR 401.4 lifts only the
    // ordering one, so submitting the arrangement is not permission to see the
    // faces: that owner arranges BLIND, by position and id.
    //
    // The pile's face visibility is therefore left entirely to the look
    // permissions the dig itself recorded, all of which are already in the OR
    // chain below: `state.viewer_knows_card_identity` (written by
    // `remember_card_identities` for a private "look at" dig),
    // `private_look_visible` (the look-only / `DigSource::PriorLook` window),
    // and `state.revealed_cards` (a CR 701.20a `reveal: true` dig, which IS
    // public and must stay visible to the arranging owner).
    let dig_visible: HashSet<ObjectId> = match state.waiting_for {
        WaitingFor::DigChoice {
            player, ref cards, ..
        } => {
            if can_view_private_for_player(player) {
                cards.iter().copied().collect()
            } else {
                HashSet::new()
            }
        }
        _ => HashSet::new(),
    };

    // CR 701.22a: Scry instructs the player to look at the top N cards of
    // their library before ordering them. Those cards remain in the library,
    // so explicitly preserve their identities for the player making the choice.
    let scry_visible: HashSet<ObjectId> = match &state.waiting_for {
        WaitingFor::ScryChoice { player, cards } if can_view_private_for_player(*player) => {
            cards.iter().copied().collect()
        }
        WaitingFor::LibraryTopArrangement { chooser, sets }
            if can_view_private_for_player(*chooser) =>
        {
            sets.iter()
                .flat_map(|set| set.cards.iter().copied())
                .collect()
        }
        _ => HashSet::new(),
    };

    // CR 701.25a: "To 'surveil N' means to look at the top N cards of your
    // library, then put any number of them into your graveyard and the rest on
    // top of your library in any order." Those cards are still in the library
    // while the choice is pending, so the blanket library redaction below hides
    // them from the very player instructed to look at them — the surveil prompt
    // renders "Hidden Card". Mirrors `scry_visible` (CR 701.22a), the identical
    // look-at-the-top-N prompt.
    let surveil_visible: HashSet<ObjectId> =
        if let WaitingFor::SurveilChoice {
            player, ref cards, ..
        } = state.waiting_for
        {
            if can_view_private_for_player(player) {
                cards.iter().copied().collect()
            } else {
                HashSet::new()
            }
        } else {
            HashSet::new()
        };

    let search_visible: HashSet<ObjectId> =
        if let WaitingFor::SearchChoice {
            player, ref cards, ..
        } = state.waiting_for
        {
            if can_view_private_for_player(player) {
                cards.iter().copied().collect()
            } else {
                HashSet::new()
            }
        } else {
            HashSet::new()
        };

    let effect_zone_hand_cards: HashSet<ObjectId> = if let WaitingFor::EffectZoneChoice {
        zone: Zone::Hand,
        ref cards,
        ..
    } = state.waiting_for
    {
        cards.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let effect_zone_library_visible: HashSet<ObjectId> = if let WaitingFor::EffectZoneChoice {
        player,
        zone: Zone::Library,
        ref cards,
        ..
    } = state.waiting_for
    {
        if can_view_private_for_player(player) {
            cards.iter().copied().collect()
        } else {
            HashSet::new()
        }
    } else {
        HashSet::new()
    };
    let drawn_choice_hand_cards: HashSet<ObjectId> =
        if let WaitingFor::DrawnThisTurnTopdeckChoice { ref cards, .. } = state.waiting_for {
            cards.iter().copied().collect()
        } else {
            HashSet::new()
        };

    // Heist (Arena digital-only keyword action) and any future
    // `ChooseFromZoneChoice` that operates over a hidden zone (library,
    // opponent's hand) parks candidate object ids on the prompt. The loop
    // below hides every library object by default; the prompt player is
    // supposed to *look at* the candidates (Heist reminder: "Look at three
    // random nonland cards"), so the underlying object identities must be
    // visible to that player. Opponents and spectators keep seeing redacted
    // placeholders — `can_view_private_for_player(player)` is the same gate
    // the manifest/dig/private-look/search prompts use. The cards ARRAY is
    // also redacted for non-prompt viewers in `filter_state_for_viewer`
    // (the `ChooseFromZoneChoice` redact block); the two protections
    // compose: prompt player sees both the array and the object contents,
    // everyone else sees neither.
    let choose_from_zone_hidden_visible: HashSet<ObjectId> =
        if let WaitingFor::ChooseFromZoneChoice {
            player, ref cards, ..
        } = state.waiting_for
        {
            if can_view_private_for_player(player) {
                cards.iter().copied().collect()
            } else {
                HashSet::new()
            }
        } else {
            HashSet::new()
        };

    // CR 701.20e: A private look belongs to the grantee or the player
    // controlling their turn. Public reveals follow their separate audience.
    let look_top_visible: HashSet<ObjectId> = state
        .players
        .iter()
        .filter(|p| can_view_private_for_player(p.id))
        .flat_map(|p| {
            p.can_look_at_top_of_library
                .then_some(p.id)
                .into_iter()
                .chain(
                    super::static_abilities::top_of_library_look_owners(state, p.id)
                        .filter(move |&owner| owner != p.id),
                )
                .filter_map(move |owner| visible_library_top_for_look(state, p.id, owner))
        })
        .collect();
    let all_library_ids: Vec<ObjectId> = state
        .players
        .iter()
        .flat_map(|p| p.library.iter().copied())
        .collect();
    for obj_id in all_library_ids {
        let visible = manifest_dread_visible.contains(&obj_id)
            || dig_visible.contains(&obj_id)
            || scry_visible.contains(&obj_id)
            || surveil_visible.contains(&obj_id)
            || private_look_visible.contains(&obj_id)
            || search_visible.contains(&obj_id)
            || effect_zone_library_visible.contains(&obj_id)
            // Heist (and any ChooseFromZoneChoice over a hidden zone) — see
            // `choose_from_zone_hidden_visible` above.
            || choose_from_zone_hidden_visible.contains(&obj_id)
            // CR 701.20a: revealing shows the card to all players. For reveal-digs
            // ("reveal the top N"), dig cards are also in revealed_cards and must remain
            // public during DigChoice. For private digs ("look at"), revealed_cards won't
            // contain dig cards, so the exclusion still applies.
            || revealed_to_every_seat(state, &state.revealed_cards, obj_id)
            || state.viewer_knows_card_identity(viewer, obj_id)
            // CR 701.20a + CR 401.2: a stack-bound reveal lease deliberately
            // does NOT unhide a library object. Its identity is public, but its
            // library position is not, so the identity is published only through
            // the unindexed `DerivedViews::stack_revealed_cards`.
            // CR 701.20e: Privately visible top under a look grant.
            || look_top_visible.contains(&obj_id);
        if !visible
            && !effect_zone_hand_cards.contains(&obj_id)
            && !drawn_choice_hand_cards.contains(&obj_id)
        {
            hide(&mut projections, obj_id);
        }
    }

    // CR 718.2: A player's Attraction deck is a hidden-order supplementary
    // deck, like a library — even its owner doesn't know the order. Redact
    // every unrevealed Attraction card's identity for all viewers, mirroring
    // the library treatment above, so the serialized state can't leak the
    // contents or order of any player's Attraction deck.
    let all_attraction_ids: Vec<ObjectId> = state
        .players
        .iter()
        .flat_map(|p| p.attraction_deck.iter().copied())
        .collect();
    for obj_id in all_attraction_ids {
        if !state.revealed_cards.contains(&obj_id) {
            hide(&mut projections, obj_id);
        }
    }

    let all_contraption_ids: Vec<ObjectId> = state
        .players
        .iter()
        .flat_map(|p| p.contraption_deck.iter().copied())
        .collect();
    for obj_id in all_contraption_ids {
        if !state.revealed_cards.contains(&obj_id) {
            hide(&mut projections, obj_id);
        }
    }

    // CR 901.15 + CR 904.4: Planar and scheme decks are hidden-order
    // supplementary decks whose face-down cards live in the command zone. Redact
    // every unrevealed card identity for all viewers, matching the library and
    // Attraction deck treatment above.
    let supplementary_deck_ids: Vec<ObjectId> = state
        .planar_deck
        .iter()
        .chain(state.scheme_deck.iter())
        .chain(state.boss_deck.iter())
        .copied()
        .collect();
    for obj_id in supplementary_deck_ids {
        if !state.revealed_cards.contains(&obj_id) {
            hide(&mut projections, obj_id);
        }
    }

    // CR 406.3: A card exiled face down can't be examined by any player
    // except when an instruction allows it. Two modeled look-permission classes:
    // Foretell (the owner may look, CR 702.143e) and look links (CR 406.3 +
    // CR 702.75a — the link's live rule or its latched players may look, keyed
    // on the dedicated `ExileLinkKind::HideawayLookable` link). Every other face-down
    // exile class — including plain `TrackedBySource` exiles that grant no
    // look-permission (Bomat Courier's "(You can't look at it.)", Necropotence,
    // Asmodeus) — fails closed and redacts the card for every viewer.
    let hidden_facedown_exile_ids: Vec<ObjectId> = state
        .exile
        .iter()
        .copied()
        .filter(|obj_id| {
            state.objects.get(obj_id).is_some_and(|obj| {
                if !obj.face_down {
                    return false;
                }
                // CR 702.143e: foretold card — its owner may look.
                let foretell_ok = obj.foretold && can_view_private_for_player(obj.owner);
                // CR 406.3 + CR 702.75a: a look link's live rule or its latch of
                // every player once admitted lets them look. Keyed on the
                // dedicated `HideawayLookable` link kind so plain
                // `TrackedBySource` face-down exiles that grant no look-permission
                // (Bomat Courier, Necropotence, Asmodeus) stay redacted.
                let hideaway_lookable_by_viewer =
                    look_link_lets_view(state, *obj_id, &can_view_private_for_player);
                // CR 406.3a + CR 406.3b: a player who holds an active
                // play-from-exile grant for this face-down card may look at it —
                // the grant that lets them cast it is the same authority that
                // lets them look (single source:
                // `casting::player_may_look_at_facedown_exile`). Scoped by the
                // grant's `granted_to`, so a face-down card exiled by a different
                // source (no grant to this viewer) stays redacted, and the
                // targeted opponent (no grant) cannot see the cards either.
                let play_from_exile_lookable = state.players.iter().any(|pl| {
                    can_view_private_for_player(pl.id)
                        && crate::game::casting::player_may_look_at_facedown_exile(
                            state, obj, pl.id,
                        )
                });
                !(foretell_ok || hideaway_lookable_by_viewer || play_from_exile_lookable)
            })
        })
        .collect();
    for obj_id in hidden_facedown_exile_ids {
        hide(&mut projections, obj_id);
    }

    // CR 708.5: "At any time, you may look at a face-down permanent you control
    // (even if it's phased out). You can't look at face-down spells or
    // permanents controlled by another player." Face-down objects on the
    // battlefield (manifest / morph / disguise / cloak) and any future modeled
    // face-down stack spells keep their real identity in `back_face`. That
    // hidden identity is look-permission of the *controller* alone. Strip
    // `back_face` for every viewer who is not the controller so the underlying
    // card never leaks to opponents over the wire. The controller (turn-control
    // aware, matching the rest of this filter) retains it and gets only display
    // identity projected onto the filtered object; CR 708.2 face-down rules
    // characteristics stay intact. DFC back faces (`face_down == false`) are
    // public information and are intentionally left untouched.
    //
    // This is the one TWO-SIDED collection, so absence from the map is not a
    // decision here: dropping an entry would skip the redaction leaf entirely and
    // publish the hidden card's own name. Both sides therefore get an explicit
    // entry, and `exempt_from_hiding` deliberately does not reach either.
    project_face_down_identities(state, &mut projections, |obj_id, controller| {
        can_view_private_for_player(controller)
            || viewer_may_look_at_face_down(state, obj_id, &can_view_private_for_player)
    });
    projections
}

fn project_face_down_identities(
    state: &GameState,
    projections: &mut BTreeMap<ObjectId, IdentityProjection>,
    may_look: impl Fn(ObjectId, PlayerId) -> bool,
) {
    let game_over = matches!(state.waiting_for, WaitingFor::GameOver { .. });
    for obj_id in state
        .battlefield
        .iter()
        .copied()
        .chain(state.command_zone.iter().copied())
        .chain(
            state
                .battlefield
                .iter()
                .filter(|_| game_over)
                .flat_map(|root_id| {
                    state
                        .objects
                        .get(root_id)
                        .into_iter()
                        .flat_map(|root| root.merged_components.iter().copied())
                        .filter(move |component_id| component_id != root_id)
                }),
        )
        .chain(state.stack.iter().map(|entry| entry.id))
        .chain(state.resolving_stack_entry.iter().map(|entry| entry.id))
    {
        if let Some(projection) = face_down_identity(state, obj_id, &may_look) {
            projections.insert(obj_id, projection);
        }
    }
}

/// The face-down decision for one battlefield, command-zone or stack object. `None` leaves
/// whatever its zone says.
fn face_down_identity(
    state: &GameState,
    obj_id: ObjectId,
    may_look: impl Fn(ObjectId, PlayerId) -> bool,
) -> Option<IdentityProjection> {
    let game_over = matches!(state.waiting_for, WaitingFor::GameOver { .. });
    let source = state.objects.get(&obj_id)?;
    if !source.face_down
        && source.zone == Zone::Battlefield
        && source.component_face_down == Some(true)
    {
        return (!game_over && !may_look(obj_id, source.controller))
            .then_some(IdentityProjection::FaceDownComponentRedacted);
    }
    if !source.face_down
        || (source.back_face.is_none()
            // An older recording's look-ahead passed over a pile it had already blanked.
            && (source.component_face_down != Some(true)
                || state.card_identity_rules == CardIdentityRules::Lost))
    {
        return None;
    }
    // CR 601.2a + CR 708.5: while a cross-owner cast (e.g., from face-down exile
    // via Gonti) is announced on the stack and paused during payment before
    // `finalize_cast`, `source.controller` is still the card's owner while the
    // live `StackEntry.controller` is the caster. Resolve face-down spell
    // visibility from the stack entry's controller so the opponent owner cannot
    // read their exiled card and the caster keeps visibility of their own spell.
    let controller = state
        .stack
        .iter()
        .chain(state.resolving_stack_entry.iter())
        .find(|entry| entry.id == obj_id)
        .map_or(source.controller, |entry| entry.controller);
    // CR 708.5: the controller always sees their own face-down
    // permanents and spells. A non-controller viewer may additionally see this
    // face-down permanent if they control an active "you may look at
    // face-down [filter] any time" static (CR 708.5 exception) whose
    // affected filter matches this permanent.
    // CR 708.9: at the end of each game, all face-down permanents,
    // components of merged permanents, and spells are revealed to all players.
    Some(if game_over || may_look(obj_id, controller) {
        IdentityProjection::FaceDownRevealed
    } else {
        IdentityProjection::FaceDownRedacted
    })
}

/// Whether an effect shows this card, in a zone that hides it, to every player.
fn shown_to_everyone(state: &GameState, object_id: ObjectId) -> bool {
    // CR 701.20e + CR 701.62a: the two cards of a pending manifest dread are looked at, not
    // revealed, although `revealed_cards` holds them.
    revealed_to_every_seat(state, &state.revealed_cards, object_id)
        || stack_bound_reveal_unhides(state, object_id)
        || state.objects.get(&object_id).is_some_and(|object| {
            state.public_revealed_cards.contains(&object_id) && object.zone != Zone::Library
        })
}

/// CR 400.2 + CR 406.3 + CR 708.5: an unseated wire observer has no player ID
/// for topology or turn-control authority. Every private zone is
/// redacted, while globally revealed cards remain public. Face-down battlefield
/// identities are likewise hidden because an unseated observer controls no
/// player.
pub(crate) fn identity_projection_for_unseated_viewer(
    state: &GameState,
) -> BTreeMap<ObjectId, IdentityProjection> {
    let mut projections = BTreeMap::new();
    let mut hide_if_private = |object_id: ObjectId| {
        if !shown_to_everyone(state, object_id) {
            projections.insert(object_id, IdentityProjection::Hidden);
        }
    };

    for player in &state.players {
        for object_id in player
            .hand
            .iter()
            .chain(player.library.iter())
            .chain(player.attraction_deck.iter())
            .chain(player.contraption_deck.iter())
        {
            hide_if_private(*object_id);
        }
    }
    for object_id in state
        .planar_deck
        .iter()
        .chain(state.scheme_deck.iter())
        .chain(state.boss_deck.iter())
        .chain(state.exile.iter())
    {
        if state
            .objects
            .get(object_id)
            .is_some_and(|object| object.face_down)
        {
            hide_if_private(*object_id);
        }
    }
    project_face_down_identities(state, &mut projections, |_, _| false);
    projections
}

/// [`identity_projection_for_unseated_viewer`] for one object of a running game, without
/// building the map.
pub(crate) fn unseated_identity(state: &GameState, id: ObjectId) -> Option<IdentityProjection> {
    let object = state.objects.get(&id)?;
    let may_be_redacted = object.face_down || object.component_face_down == Some(true);
    // Membership in the lists, not `object.zone`, as in `project_face_down_identities`: a card
    // cast from face-down exile is still in exile while its id is on the stack.
    let in_face_down_pass = || {
        state.battlefield.contains(&id)
            || state.command_zone.contains(&id)
            || state
                .stack
                .iter()
                .chain(state.resolving_stack_entry.iter())
                .any(|entry| entry.id == id)
    };
    if may_be_redacted && in_face_down_pass() {
        if let Some(projection) = face_down_identity(state, id, |_, _| false) {
            return Some(projection);
        }
    }
    let in_hidden_zone = match object.zone {
        Zone::Hand | Zone::Library => true,
        Zone::Exile => object.face_down,
        Zone::Command => {
            let in_player_deck = state.players.iter().any(|player| {
                player.attraction_deck.contains(&id) || player.contraption_deck.contains(&id)
            });
            in_player_deck
                || (object.face_down
                    && (state.planar_deck.contains(&id)
                        || state.scheme_deck.contains(&id)
                        || state.boss_deck.contains(&id)))
        }
        Zone::Battlefield | Zone::Stack | Zone::Graveyard => false,
    };
    (in_hidden_zone && !shown_to_everyone(state, id)).then_some(IdentityProjection::Hidden)
}

/// CR 733.2a: the board a loop-shortcut DETECTION drive is entitled to reason about — a
/// clone of `state` with every object `proposer` may not look at blanked.
///
/// A proposal may rest only on "the current game state and the predictable results of the
/// sequence of choices", and a proposer who may not look at a card cannot predict what it
/// does. CR 400.6 puts the reading of a moving card's own abilities with its OWNER, so a
/// card milled inside the drive arrives in the graveyard still blank; CR 733.2b gives the
/// player who can see it the deviation point where that information re-enters.
///
/// The `FaceDownRevealed` arm is a deliberate NO-OP, and CR 708.2a is why: a face-down
/// permanent has no name. [`filter_state_for_viewer`] produces a wire snapshot nothing
/// re-executes, so writing the back face's name onto it is a display projection for the
/// one player entitled to it; this clone is `apply()`ed, so it may not carry one. The
/// proposer loses no information by the omission — what the reveal writes is derived from
/// `back_face`, which this clone still carries unredacted.
///
/// DETECTION ONLY. And this is
/// deliberately NOT [`filter_state_for_viewer`], which additionally clears
/// rules-execution carriers, zeroes the RNG, and RETAINS `cards_drawn_this_turn` only for the players the viewer holds private
/// access to — deleting every opponent's entry from the very journal an instructed-
/// departure certificate reads. This wrapper is structurally incapable of that strip: it
/// clones and then applies leaves through an `ObjectId`-keyed map that no `GameState`
/// journal is reachable from.
///
/// Every decision a shortcut publishes — its offer's shape, count and statement, where its take
/// stops, a Shorten's verdict — reads only what this view, or its co-viewer form
/// [`shared_hidden_view`], shows, since the live state holds cards its players cannot see
/// (CR 401.2); whether a span is a draw or a win, whether a player can stop it, and whether it is
/// offered read [`shared_hidden_view`] over every seat, which keeps a card only every seat may look
/// at, outside a hand, so a library card one player may look at is blank, and keeps every hand;
/// the engine rules nothing on a reading that shows a card it blanked (CR 104.4b, CR 401.2).
pub(crate) fn proposer_hidden_view(state: &GameState, proposer: PlayerId) -> GameState {
    proposer_hidden_view_as_of(state, state, proposer)
}

/// [`proposer_hidden_view`] of `state`, blanking what `proposer` may not look at in
/// `projection_source` — the board a detection drive started from, so a card the drive moves
/// stays blank in every frame it reaches.
pub(crate) fn proposer_hidden_view_as_of(
    projection_source: &GameState,
    state: &GameState,
    proposer: PlayerId,
) -> GameState {
    hidden_view(projection_source, state, &[proposer], KnownTo::AnyViewer).0
}

/// Which viewers must be able to look at a card for a view over several to keep it. `EveryViewer`
/// still keeps a hand card any viewer may look at (phase-rs/phase#12310).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KnownTo {
    AnyViewer,
    EveryViewer,
}

/// CR 401.2 + CR 701.20e + CR 733.2a: the view over `viewers` blanking each card `known` says they
/// may not all look at, and the ids it blanked.
pub(crate) fn shared_hidden_view(
    state: &GameState,
    viewers: &[PlayerId],
    known: KnownTo,
) -> (GameState, BTreeSet<ObjectId>) {
    hidden_view(state, state, viewers, known)
}

/// CR 400.2 + CR 406.3 + CR 708.5: the objects `viewer` may not look at in `state`.
pub(crate) fn hidden_from(state: &GameState, viewer: PlayerId) -> BTreeSet<ObjectId> {
    identity_projection_for_viewer(state, viewer)
        .into_iter()
        .filter_map(|(obj_id, projection)| match projection {
            IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted => Some(obj_id),
            // An older recording looked ahead with a view that showed a buried component.
            IdentityProjection::FaceDownComponentRedacted => {
                (state.card_identity_rules == CardIdentityRules::Kept).then_some(obj_id)
            }
            IdentityProjection::FaceDownRevealed => None,
        })
        .collect()
}

/// CR 401.2: the objects of `hidden` that `state` holds and `viewer` may look at there.
pub(crate) fn shown(
    state: &GameState,
    viewer: PlayerId,
    hidden: &BTreeSet<ObjectId>,
) -> BTreeSet<ObjectId> {
    let now = hidden_from(state, viewer);
    hidden
        .iter()
        .filter(|obj_id| state.objects.contains_key(obj_id) && !now.contains(obj_id))
        .copied()
        .collect()
}

fn hidden_view(
    projection_source: &GameState,
    state: &GameState,
    viewers: &[PlayerId],
    known: KnownTo,
) -> (GameState, BTreeSet<ObjectId>) {
    let projections: Vec<_> = viewers
        .iter()
        .map(|viewer| identity_projection_for_viewer(projection_source, *viewer))
        .collect();
    let ids: BTreeSet<ObjectId> = projections
        .iter()
        .flat_map(|map| map.keys().copied())
        .collect();
    let mut view = state.clone();
    let mut blanked = BTreeSet::new();
    let buried_cards_hidden = state.card_identity_rules == CardIdentityRules::Kept;
    for obj_id in ids {
        let hiding: Vec<&IdentityProjection> = projections
            .iter()
            .filter_map(|map| map.get(&obj_id))
            .filter(|projection| {
                matches!(
                    projection,
                    IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted
                )
            })
            .collect();
        let component_redacted = projections
            .iter()
            .filter(|map| {
                matches!(
                    map.get(&obj_id),
                    Some(IdentityProjection::FaceDownComponentRedacted)
                )
            })
            .count();
        let in_hand = projection_source
            .objects
            .get(&obj_id)
            .is_some_and(|obj| obj.zone == Zone::Hand);
        // Whether the view withholds what `seats` of the viewers may not see.
        let withheld = |seats: usize| match known {
            KnownTo::AnyViewer => seats == projections.len(),
            KnownTo::EveryViewer if in_hand => seats == projections.len(),
            KnownTo::EveryViewer => seats > 0,
        };
        if component_redacted > 0 && withheld(component_redacted) && buried_cards_hidden {
            blanked.insert(obj_id);
            if let Some(obj) = view.objects.get_mut(&obj_id) {
                if obj.component_face_down != Some(true) {
                    // An as-of frame has since revealed the component. The drive
                    // must not use the newly known card to predict that reveal.
                    hide_card(&mut view, obj_id);
                } else if obj.face_down {
                    redact_face_down_identity_from_observer(obj);
                } else {
                    redact_face_down_component(obj);
                }
            }
        }
        let (true, Some(projection)) = (withheld(hiding.len()), hiding.first()) else {
            continue;
        };
        blanked.insert(obj_id);
        match projection {
            IdentityProjection::Hidden => hide_card(&mut view, obj_id),
            IdentityProjection::FaceDownRedacted => {
                if let Some(obj) = view.objects.get_mut(&obj_id) {
                    if buried_cards_hidden
                        && !obj.face_down
                        && obj.component_face_down == Some(true)
                    {
                        redact_face_down_component(obj);
                    } else {
                        redact_face_down_identity_from_observer(obj);
                    }
                }
            }
            // CR 708.2a: the driven clone may carry no name for a face-down permanent.
            // `hiding` holds neither of these.
            IdentityProjection::FaceDownRevealed
            | IdentityProjection::FaceDownComponentRedacted => {}
        }
        if !buried_cards_hidden {
            // That view also kept the marks of a card it blanked.
            if let (Some(seen), Some(own)) =
                (view.objects.get_mut(&obj_id), state.objects.get(&obj_id))
            {
                seen.class_level = own.class_level;
                seen.case_state = own.case_state.clone();
            }
        }
    }
    (view, blanked)
}

/// Returns a filtered copy of the game state for the given viewer.
/// Hides all opponents' hand contents and all library contents except where the
/// viewer is explicitly allowed to see them.
/// CR 602.2 + CR 601.2c: the activation journal and every in-flight
/// activation's captured record are engine authority, cleared from every
/// viewer projection. A record exists only between an activation's
/// announcement and its placement (the placement authority takes it before the
/// push), so its carriers are exactly the carriers of an in-flight activation.
/// Each serialized one is cleared here, explicitly:
///
/// - the turn journal (`abilities_activated_this_turn_by_player`);
/// - `GameState::pending_cast`, and every prompt that carries a `PendingCast`
///   (`pending_cast_mut`, including a `PayCost` resume and a casting
///   `CollectEvidenceChoice`);
/// - a paused cost move (`pending_cost_move_resume`: a cast/activation root, a
///   sacrifice or mill payment, collected evidence, or a loyalty tail);
/// - a deferred life-cost payment (`pending_deferred_life_cost_resume`);
/// - every activated ability on the stack or departed from it
///   (`departed_activated_abilities`; a second line of defense);
/// - the usage-keyed entries of `ability_resolutions_this_turn`.
///
/// The two resume carriers are also dropped wholesale later in this
/// projection; clearing their records here keeps the redaction local to one
/// place. `pending_discard_for_cost` is never serialized. Mana abilities carry
/// no record at all (they are not journaled).
fn redact_activation_records(filtered: &mut GameState) {
    use crate::types::game_state::{
        AbilityResolutionKey, CollectEvidenceResume, DeferredLifeCostResume, PendingCast,
        PendingCostMoveResume,
    };
    fn clear(pending: &mut PendingCast) {
        // CR 602.2a + CR 602.5c: engine authority — never shown to a viewer.
        pending.ability.activation_record = None;
        pending.ability.announced_usage_key = None;
    }
    filtered.abilities_activated_this_turn_by_player.clear();
    // CR 602.2a + CR 602.5c: the announcement-bound journals and the
    // per-priority AI guard are engine authority — a viewer sees neither
    // tallies nor which acquisitions were announced. (Trusted save/restore
    // retains them; only the projection clears them.)
    filtered.pending_activations.clear();
    filtered.activated_abilities_this_turn.clear();
    filtered.activated_abilities_this_game.clear();
    // CR 400.2: the departed-incarnation tallies are the same engine-authority
    // journal class as the live journals (trusted save/restore retains them;
    // only the projection clears them).
    filtered.departed_activated_abilities_this_turn.clear();
    filtered.departed_activated_abilities_this_game.clear();
    // Activated entries are keyed by usage keys, engine authority like the journals above.
    filtered
        .ability_resolutions_this_turn
        .retain(|key, _| match key {
            AbilityResolutionKey::Activated(_) => false,
            AbilityResolutionKey::Indexed { .. } => true,
        });
    if let Some(pending) = filtered.pending_cast.as_deref_mut() {
        clear(pending);
    }
    if let Some(pending) = filtered.waiting_for.pending_cast_mut() {
        clear(pending);
    }
    if let Some(resume) = filtered.pending_cost_move_resume.as_mut() {
        match resume {
            PendingCostMoveResume::Cast { pending, .. }
            | PendingCostMoveResume::SacrificeForCost { pending, .. }
            | PendingCostMoveResume::CounterCostRemovalPayment { pending, .. } => {
                if let Some(pending) = pending.as_deref_mut() {
                    clear(pending);
                }
            }
            PendingCostMoveResume::ActivationMillPayment { pending, .. } => clear(pending),
            PendingCostMoveResume::CollectEvidencePayment { resume, .. } => match resume.as_mut() {
                CollectEvidenceResume::Casting { pending_cast, .. } => clear(pending_cast),
                CollectEvidenceResume::Effect { .. }
                | CollectEvidenceResume::Resolution { .. }
                | CollectEvidenceResume::ManaAbility { .. } => {}
            },
            PendingCostMoveResume::LoyaltyActivation { resolved, .. } => {
                resolved.activation_record = None;
                resolved.announced_usage_key = None;
            }
            // Resolution-time payments and non-activation roots: no activation
            // is in flight in any of these.
            PendingCostMoveResume::WardSacrificePayment { .. }
            | PendingCostMoveResume::ReplacementMayCost { .. }
            | PendingCostMoveResume::ReplacementMayCostInnerChoice { .. }
            | PendingCostMoveResume::Foretell { .. }
            | PendingCostMoveResume::UnlessBouncePayment { .. }
            | PendingCostMoveResume::ManaAbilityPayment { .. }
            | PendingCostMoveResume::CounterAdditionUnlessPayment { .. }
            | PendingCostMoveResume::ChosenDiscardUnlessPayment(_)
            | PendingCostMoveResume::RandomDiscardUnlessPayment(_)
            | PendingCostMoveResume::PlayerScopeUnlessSettlement(_)
            | PendingCostMoveResume::TurnFaceUpCostMove { .. } => {}
        }
    }
    if let Some(resume) = filtered.pending_deferred_life_cost_resume.as_mut() {
        match resume {
            DeferredLifeCostResume::Cast { pending, .. } => {
                if let Some(pending) = pending.as_deref_mut() {
                    clear(pending);
                }
            }
            DeferredLifeCostResume::PayAmount { .. }
            | DeferredLifeCostResume::ManaRoot { .. }
            | DeferredLifeCostResume::TurnFaceUp { .. } => {}
        }
    }
    for entry in filtered.stack.iter_mut().chain(
        filtered
            .departed_activated_abilities
            .iter_mut()
            .map(|(_, entry)| entry),
    ) {
        if let StackEntryKind::ActivatedAbility { ability, .. } = &mut entry.kind {
            ability.activation_record = None;
            ability.announced_usage_key = None;
        }
    }
}

pub fn filter_state_for_viewer(state: &GameState, viewer: PlayerId) -> GameState {
    filter_state_for_scope(state, Some(viewer))
}

/// How a seated viewer's projection treats hands the viewer cannot privately see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandDisclosure {
    /// CR 400.2: hands are hidden zones; only their owner (or a player with
    /// private access to them) sees the cards' faces.
    #[default]
    Rules,
    /// Debug "show hands" (the local "Show AI Hand" toggle): every hand's
    /// identities are disclosed to a viewer holding debug identity access.
    /// Falls back to [`Self::Rules`] for any other viewer, so asking for it
    /// never widens an ordinary projection.
    DebugRevealAll,
}

/// Debug identity access: the explicit per-seat grant that lets a viewer see
/// hidden-zone card identities. This is debug god-mode, not a rule — both
/// `debug_mode` and an explicit `debug_permitted` membership are required, so
/// an unrestricted (empty) permission set does not grant it. Local games grant
/// it to the local seat and sandbox games to every seat; a non-sandbox
/// multiplayer game grants it to no one.
pub(crate) fn viewer_has_debug_identity_access(state: &GameState, viewer: PlayerId) -> bool {
    state.debug_mode && state.debug_permitted.contains(&viewer)
}

/// [`filter_state_for_viewer`] with an explicit [`HandDisclosure`] choice.
pub fn filter_state_for_viewer_with_hand_disclosure(
    state: &GameState,
    viewer: PlayerId,
    disclosure: HandDisclosure,
) -> GameState {
    let mut filtered = filter_state_for_viewer(state, viewer);
    match disclosure {
        HandDisclosure::Rules => {}
        HandDisclosure::DebugRevealAll => {
            if viewer_has_debug_identity_access(state, viewer) {
                disclose_hidden_hand_identities(state, &mut filtered);
            }
        }
    }
    filtered
}

/// Restore the canonical identity of every projected hand card the viewer
/// projection hid. Only cards the canonical state also holds in a hand are
/// restored, so a staged shadow that moved a card out of hand keeps its
/// projected (redacted) form.
fn disclose_hidden_hand_identities(state: &GameState, filtered: &mut GameState) {
    let hidden_hand_ids: Vec<ObjectId> = filtered
        .players
        .iter()
        .flat_map(|player| player.hand.iter().copied())
        .filter(|id| {
            filtered
                .objects
                .get(id)
                .is_some_and(|object| !object.display_visible_to_viewer)
        })
        .collect();
    for id in hidden_hand_ids {
        let Some(canonical) = state
            .objects
            .get(&id)
            .filter(|object| object.zone == Zone::Hand)
        else {
            continue;
        };
        let mut disclosed = canonical.clone();
        disclosed.display_visible_to_viewer = true;
        disclosed.linked_color = LinkedColor::Legacy;
        disclosed.perpetual_keyword_origins_forget();
        filtered.objects.insert(id, disclosed);
    }
}

/// Keeps `GameObject::linked_color` out of a view for the objects a projection
/// holds outside `objects`: departed spells and an entering Aura's entrant. Only
/// departed records that carry it are written, so a map without one stays shared
/// with the authoritative state.
fn omit_parked_linked_colors(filtered: &mut GameState) {
    if let Some(parked) = filtered.entering_aura_authority.as_mut() {
        parked.entrant.linked_color = LinkedColor::Legacy;
    }
    let recorded: Vec<(ObjectId, u64)> = filtered
        .departed_stack_spells
        .iter()
        .flat_map(|(object_id, incarnations)| {
            incarnations
                .iter()
                .filter(|(_, departed)| departed.object.linked_color != LinkedColor::Legacy)
                .map(move |(incarnation, _)| (*object_id, *incarnation))
        })
        .collect();
    for (object_id, incarnation) in recorded {
        if let Some(departed) = filtered
            .departed_stack_spells
            .get_mut(&object_id)
            .and_then(|incarnations| incarnations.get_mut(&incarnation))
        {
            departed.object.linked_color = LinkedColor::Legacy;
        }
    }
}

/// Returns a public projection for a wire with no authenticated seat. An
/// unseated observer has no private-zone or team access, including in
/// OneVsMany/Archenemy topologies.
pub fn filter_state_for_unseated_viewer(state: &GameState) -> GameState {
    // An unseated wire is still a viewer projection: it has no private-zone or
    // team access, and it must not retain rules-execution authority merely to
    // preserve a historical wire shape. The shared scope owns every cleanup
    // and redaction seam; `None` is the fail-closed audience, not a sentinel
    // player that could accidentally gain topology or turn-control access.
    filter_state_for_scope(state, None)
}

/// CR 401.5: For a foreign-library look, only the top at the start of a
/// pending play may be seen, and only while that object is still on top.
fn visible_library_top_for_look(
    state: &GameState,
    grantee: PlayerId,
    owner: PlayerId,
) -> Option<ObjectId> {
    if !state.players.iter().any(|seat| seat.id == owner) {
        return None;
    }
    let live = *state.library_of(owner).front()?;
    foreign_library_top_visible_during_action(state, grantee, owner, live).then_some(live)
}

fn foreign_library_top_visible_during_action(
    state: &GameState,
    grantee: PlayerId,
    owner: PlayerId,
    live: ObjectId,
) -> bool {
    owner == grantee
        || state
            .foreign_library_look_snapshot
            .as_deref()
            .is_none_or(|snapshot| snapshot.tops.contains(&(owner, live)))
}

pub(super) fn begin_foreign_library_look_boundary(
    state: &mut GameState,
    player: PlayerId,
    action: &crate::types::actions::GameAction,
) {
    use crate::types::actions::GameAction;
    use crate::types::game_state::ForeignLibraryLookAction;

    let kind = match action {
        GameAction::CastSpell { .. }
        | GameAction::CastSpellForFree { .. }
        | GameAction::CastSpellAsMiracle { .. }
        | GameAction::CastSpellAsMadness { .. }
        | GameAction::CastSpellAsSneak { .. }
        | GameAction::CastSpellAsWebSlinging { .. }
        | GameAction::PlayFaceDown { .. }
        | GameAction::CastPreparedCopy { .. }
        | GameAction::CastParadigmCopy { .. } => ForeignLibraryLookAction::Cast,
        GameAction::PlayLand { .. } => ForeignLibraryLookAction::PlayLand,
        GameAction::ActivateAbility { .. }
        | GameAction::ActivateManaSource { .. }
        | GameAction::TapLandForMana { .. }
        | GameAction::ActivateNinjutsu { .. }
        | GameAction::Equip { .. }
        | GameAction::CrewVehicle { .. }
        | GameAction::ActivateStation { .. }
        | GameAction::SaddleMount { .. } => {
            let Some(source) = action.source_object() else {
                return;
            };
            ForeignLibraryLookAction::Activate(source)
        }
        // CR 116.2: paid special actions open the boundary in their cost
        // procedures. Plot and suspend enter through ActivateAbility.
        GameAction::PassPriority
        | GameAction::ChooseMeldPair { .. }
        | GameAction::ChooseEntryAttackTarget { .. }
        | GameAction::Foretell { .. }
        | GameAction::DeclareAttackers { .. }
        | GameAction::DeclareBlockers { .. }
        | GameAction::ChooseUntap { .. }
        | GameAction::ChooseExert { .. }
        | GameAction::ChooseEnlist { .. }
        | GameAction::ChooseClashOpponent { .. }
        | GameAction::ChooseZoneOpponentChooser { .. }
        | GameAction::ChoosePileOpponent { .. }
        | GameAction::ChooseAnnouncingOpponent { .. }
        | GameAction::ChooseGiftRecipient { .. }
        | GameAction::ChooseAssistPlayer { .. }
        | GameAction::CommitAssistPayment { .. }
        | GameAction::MulliganDecision { .. }
        | GameAction::ReorderHand { .. }
        | GameAction::BackToManaPayment
        | GameAction::UntapLandForMana { .. }
        | GameAction::SpendPoolMana { .. }
        | GameAction::UnspendPoolMana { .. }
        | GameAction::ArrangeLibraryTop { .. }
        | GameAction::SelectCards { .. }
        | GameAction::ChooseRemoveCounterCostDistribution { .. }
        | GameAction::SelectCoinFlips { .. }
        | GameAction::SelectDieRolls { .. }
        | GameAction::ChooseOutsideGameCards { .. }
        | GameAction::SelectTargets { .. }
        | GameAction::ChooseTarget { .. }
        | GameAction::ChooseReplacement { .. }
        | GameAction::ChooseReplacementAndRemember { .. }
        | GameAction::SetReplacementAutoChoice { .. }
        | GameAction::ChooseEntryController { .. }
        | GameAction::OrderTriggers { .. }
        | GameAction::OrderCostReductions { .. }
        | GameAction::CancelCast
        | GameAction::Transform { .. }
        | GameAction::TurnFaceUp { .. }
        | GameAction::SubmitSideboard { .. }
        | GameAction::ChoosePlayDraw { .. }
        | GameAction::ChooseStartingPlayer { .. }
        | GameAction::ChooseDrawStepPlayer { .. }
        | GameAction::ChooseOption { .. }
        | GameAction::SubmitVoteCandidate { .. }
        | GameAction::SubmitSpellbookDraft { .. }
        | GameAction::SubmitPilePartition { .. }
        | GameAction::ChoosePile { .. }
        | GameAction::ChooseBranch { .. }
        | GameAction::SubmitLifeRedistribution { .. }
        | GameAction::ChooseDamageSource { .. }
        | GameAction::SelectModes { .. }
        | GameAction::DecideOptionalCost { .. }
        | GameAction::ChooseAdventureFace { .. }
        | GameAction::ChooseModalFace { .. }
        | GameAction::ChooseAlternativeCast { .. }
        | GameAction::ChooseCastingVariant { .. }
        | GameAction::KeepAllCopyTargets
        | GameAction::ChoosePermanentTypeSlot { .. }
        | GameAction::DecideOptionalEffect { .. }
        | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
        | GameAction::RespondToSpliceOffer { .. }
        | GameAction::DecideOptionalEffectAndRemember { .. }
        | GameAction::PayUnlessCost { .. }
        // Un-card (no CR entry): a host-stamped observation of a spoken
        // unless-payment names no library, so it opens no look boundary.
        | GameAction::SayPhrase { .. }
        | GameAction::ChooseUnlessCostBranch { .. }
        | GameAction::ChooseActivationCostBranch { .. }
        | GameAction::PayCombatTax { .. }
        | GameAction::ChooseRingBearer { .. }
        | GameAction::ChoosePair { .. }
        | GameAction::ChooseDungeon { .. }
        | GameAction::ChooseDungeonRoom { .. }
        | GameAction::UnlockRoomDoor { .. }
        | GameAction::RollPlanarDie
        | GameAction::ChooseRoomDoor { .. }
        | GameAction::TapForConvoke { .. }
        | GameAction::HarmonizeTap { .. }
        | GameAction::ChooseSecretAgendaNames { .. }
        | GameAction::DeclareCompanion { .. }
        | GameAction::CompanionToHand
        | GameAction::DiscoverChoice { .. }
        | GameAction::GraveyardPaidCastChoice { .. }
        | GameAction::CascadeChoice { .. }
        | GameAction::RippleChoice { .. }
        | GameAction::FreeCastWindowChoice { .. }
        | GameAction::ChooseTopOrBottom { .. }
        | GameAction::ChooseMutateMergeSide { .. }
        | GameAction::CipherEncode { .. }
        | GameAction::ChooseLegend { .. }
        | GameAction::ChooseBattleProtector { .. }
        | GameAction::SetAutoPass { .. }
        | GameAction::CancelAutoPass
        | GameAction::SetPhaseStops { .. }
        | GameAction::SetPriorityPassingMode { .. }
        | GameAction::SetPriorityYield { .. }
        | GameAction::SetMayTriggerAutoChoice { .. }
        | GameAction::UnAction { .. }
        | GameAction::SetTriggerOrderTemplate { .. }
        | GameAction::SetLoopRecordingKey { .. }
        | GameAction::AssignCombatDamage { .. }
        | GameAction::AssignBlockerDamage { .. }
        | GameAction::DistributeAmong { .. }
        | GameAction::ChooseCounterMoveDistribution { .. }
        | GameAction::ChooseCountersToRemove { .. }
        | GameAction::SubmitPayAmount { .. }
        | GameAction::RetargetSpell { .. }
        | GameAction::LearnDecision { .. }
        | GameAction::SelectCategoryPermanents { .. }
        | GameAction::ChooseKeptCreatures { .. }
        | GameAction::ChooseKeptPermanents { .. }
        | GameAction::ChooseX { .. }
        | GameAction::SubmitPhyrexianChoices { .. }
        | GameAction::ChooseManaColor { .. }
        | GameAction::PayManaAbilityMana { .. }
        | GameAction::ChooseSpecializeColor { .. }
        | GameAction::PassParadigmOffer
        | GameAction::Debug(..)
        | GameAction::GrantDebugPermission { .. }
        | GameAction::RevokeDebugPermission { .. }
        | GameAction::Concede { .. }
        | GameAction::DeclareShortcut { .. }
        | GameAction::RespondToShortcut { .. }
        | GameAction::DeclineShortcut
        | GameAction::PrecastCopyShortcut { .. }
        | GameAction::EndContinuousEffect { .. }
        | GameAction::BeginResolveAll { .. }
        | GameAction::RespondResolveAllConsent { .. }
        | GameAction::RevokeResolveAllConsent { .. } => return,
    };
    snapshot_foreign_library_tops(state, player, kind);
}

/// CR 401.5: Capture the foreign tops before the action can change them.
/// Resolution can start a cast from an answer to a parent choice, so the
/// spell announcement can also open the snapshot.
pub(super) fn snapshot_foreign_library_tops(
    state: &mut GameState,
    player: PlayerId,
    action: crate::types::game_state::ForeignLibraryLookAction,
) {
    use crate::types::game_state::ForeignLibraryLookSnapshot;

    if state.foreign_library_look_snapshot.is_some() {
        return;
    }
    if !state.players.iter().any(|viewer| {
        super::static_abilities::top_of_library_look_owners(state, viewer.id)
            .any(|owner| owner != viewer.id)
    }) {
        return;
    }
    let tops = state
        .players
        .iter()
        .filter_map(|seat| Some((seat.id, *state.library_of(seat.id).front()?)))
        .collect();
    state.foreign_library_look_snapshot = Some(Box::new(ForeignLibraryLookSnapshot {
        player,
        action,
        tops,
    }));
}

/// CR 401.5 + CR 734.1: retire the snapshot for an announcement that
/// completed or was cancelled. Callers must identify the owning action.
pub(super) fn retire_foreign_library_look(
    state: &mut GameState,
    player: PlayerId,
    action: crate::types::game_state::ForeignLibraryLookAction,
) {
    if state
        .foreign_library_look_snapshot
        .as_deref()
        .is_some_and(|snapshot| snapshot.player == player && snapshot.action == action)
    {
        state.foreign_library_look_snapshot = None;
    }
}

pub(super) fn finish_foreign_library_look_boundary(
    state: &mut GameState,
    result: &crate::types::game_state::ActionResult,
) {
    use crate::types::game_state::ForeignLibraryLookAction;
    use crate::types::mana::SpecialAction;

    let Some(snapshot) = state.foreign_library_look_snapshot.as_deref() else {
        return;
    };
    let completed = matches!(
        result.waiting_for,
        WaitingFor::Priority { .. } | WaitingFor::GameOver { .. }
    ) || result
        .events
        .iter()
        .any(|event| match (&snapshot.action, event) {
            (ForeignLibraryLookAction::Cast, GameEvent::SpellCast { controller, .. }) => {
                *controller == snapshot.player
            }
            (ForeignLibraryLookAction::PlayLand, GameEvent::LandPlayed { player_id, .. }) => {
                *player_id == snapshot.player
            }
            (
                ForeignLibraryLookAction::Special(SpecialAction::TurnFaceUp),
                GameEvent::TurnedFaceUp { .. },
            ) => true,
            (
                ForeignLibraryLookAction::Special(SpecialAction::CompanionToHand),
                GameEvent::CompanionMovedToHand { player, .. },
            )
            | (
                ForeignLibraryLookAction::Special(SpecialAction::EndContinuousEffect),
                GameEvent::ContinuousEffectEnded { player, .. },
            )
            | (
                ForeignLibraryLookAction::Special(SpecialAction::Foretell),
                GameEvent::Foretold {
                    player_id: player, ..
                },
            )
            | (
                ForeignLibraryLookAction::Special(SpecialAction::UnlockDoor),
                GameEvent::RoomDoorUnlocked {
                    player_id: player, ..
                },
            )
            | (
                ForeignLibraryLookAction::Special(SpecialAction::RollPlanarDie),
                GameEvent::PlanarDieRolled {
                    player_id: player, ..
                },
            ) => *player == snapshot.player,
            (
                ForeignLibraryLookAction::Activate(source),
                GameEvent::BecomesPlotted {
                    player_id,
                    object_id,
                },
            ) => *player_id == snapshot.player && source == object_id,
            _ => false,
        });
    if completed {
        state.foreign_library_look_snapshot = None;
    }
}

fn filter_state_for_scope(state: &GameState, viewer: Option<PlayerId>) -> GameState {
    // CR 601.2h + CR 608.2c: only the actor entitled to answer the staged
    // prompt receives its materialized shadow. Other viewers retain the
    // canonical base, preventing an uncommitted public-zone mutation from
    // becoming observable before a later abort/commit decision.
    let mut filtered = match viewer {
        Some(viewer) => crate::game::payment_transaction::project_for_viewer(state, viewer),
        None => crate::game::payment_transaction::project_without_viewer(state),
    };
    filtered.play_trace = None;
    // Viewers receive the record as `DerivedViews::game_record`.
    filtered.game_record = Default::default();
    // No viewer receives the running count; a finished game's record holds the best of it.
    filtered.damage_tally = Default::default();
    filtered.settled_discards_this_way = None;
    filtered.spell_cast_reversal = None;
    filtered.activation_reversal = None;
    filtered.exile_window_memo = Default::default();
    // CR 707.13 + CR 400.11: an object created outside the game (Garth One-Eye's copy)
    // is staged in exile for the casting pipeline while its "you may cast" prompt is
    // pending, but outside the game is not a zone — no viewer's exile list shows it.
    // The object itself stays in `objects`, so the prompt can still cast it.
    // allow-raw-zone: viewer projection of a filtered copy; authoritative zone membership is unchanged (CR 400.11).
    filtered.exile.retain(|object_id| {
        !filtered
            .objects
            .get(object_id)
            .is_some_and(|object| object.is_outside_game())
    });
    let viewer_knows = |object_id: ObjectId| {
        viewer.is_some_and(|viewer| state.viewer_knows_card_identity(viewer, object_id))
    };
    let can_view_private_for_player = |player: PlayerId| {
        viewer.is_some_and(|viewer| viewer_has_private_access_to_player(state, viewer, player))
    };
    // CR 400.2 + CR 608.2h: an authorized submitter may receive the staged
    // shadow's zone/choice shape, but that shadow must not mint a new card
    // identity for a controller who could not identify the canonical hidden
    // object. Compare the canonical base with the already-materialized shadow
    // and redact only hidden-zone objects that crossed into a public zone;
    // already-known/revealed identities remain visible as before. This is a
    // display-only overlay, so the authoritative replay still retains the
    // real object and transcript.
    let staged_hidden_identity_ids: HashSet<ObjectId> = state
        .payment_transaction
        .as_ref()
        .map(|_| {
            state
                .objects
                .iter()
                .filter_map(|(object_id, base_object)| {
                    let projected_object = filtered.objects.get(object_id)?;
                    let crossed_hidden_boundary =
                        matches!(base_object.zone, Zone::Hand | Zone::Library)
                            && projected_object.zone != base_object.zone;
                    let identity_already_known = viewer_knows(*object_id)
                        || state.revealed_cards.contains(object_id)
                        || state.public_revealed_cards.contains(object_id)
                        || stack_bound_reveal_unhides(state, *object_id);
                    (crossed_hidden_boundary
                        && !can_view_private_for_player(base_object.owner)
                        && !identity_already_known)
                        .then_some(*object_id)
                })
                .collect()
        })
        .unwrap_or_default();
    for object_id in &staged_hidden_identity_ids {
        let (face_down, foretold) = filtered
            .objects
            .get(object_id)
            .map(|object| (object.face_down, object.foretold))
            .unwrap_or((false, false));
        hide_card(&mut filtered, *object_id);
        if let Some(object) = filtered.objects.get_mut(object_id) {
            // This is a hidden-identity overlay, not a face-down zone change:
            // retain the projected object's zone/face-down state after the
            // shared hide leaf clears every printed and derived characteristic.
            object.face_down = face_down;
            object.foretold = foretold;
        }
    }
    // This clone is a display snapshot, never rules authority: the ~20 private
    // carriers blanked below are dropped while the public `waiting_for` that
    // stands over them is preserved. Record that here so the fact survives
    // serialization — `reject_viewer_projection_as_authority` refuses it at the
    // PERSISTENCE ingress, so a projection can never be restored as a saved game.
    // It is deliberately NOT refused on the transport decode path: the multiplayer
    // protocol ships projections to viewers on purpose. Last-writer-wins:
    // re-projecting a projection for another viewer re-latches to that viewer.
    filtered.viewer_projection = viewer;
    filtered.viewer_serialization = Some(crate::types::game_state::ViewerSerialization);
    // The original Cube multiset is authoritative pack-generation input. A viewer
    // learns the opened pack through `waiting_for`, never every undealt entry.
    filtered.booster_pack_pool = None;
    // Analysis provenance is meaningful only to the clone executing a preview;
    // never carry it into a viewer projection.
    filtered.life_safety_probe = Box::default();
    // Pending activation trigger collection retains source contexts and the
    // uncommitted event journal solely for rules execution. The pending ability
    // itself remains public, but this implementation carrier is never part of a
    // viewer projection — including the activating player's projection.
    if let Some(pending) = filtered.pending_cast.as_mut() {
        pending.activation_trigger_collection = None;
        redact_parent_target_iteration_members(&mut pending.ability);
    }
    if let Some(pending) = filtered.waiting_for.pending_cast_mut() {
        pending.activation_trigger_collection = None;
        redact_parent_target_iteration_members(&mut pending.ability);
    }
    redact_activation_records(&mut filtered);
    redact_waiting_for_iteration_members(&mut filtered.waiting_for);
    filtered = project_paid_cast_cleanup_authority(&filtered);
    // Interaction capability authority is trusted persistence state. Viewer
    // projections expose only the actor-scoped opaque opportunity IDs produced
    // by `game::interaction`, never the session/serial/slot minting ledger.
    filtered.interaction_session_id = None;
    filtered.interaction_generation = 0;
    filtered.next_interaction_serial = "1".to_string();
    filtered.active_interaction_slots.clear();
    // In-process projection hygiene, not a serde redaction (the field is `serde(skip)`): the
    // viewer clone carries no window count outside `derived.priority_window_identity`, which
    // `derive_filtered_views` reads from the authoritative state.
    filtered.priority_windows_opened = 0;
    // In-process projection hygiene for the presentation receipt: the viewer clone carries no
    // receipt; `derived.own_touch` is read from the authoritative state.
    filtered.touch_receipt = None;
    // Resolve All consent's frozen authority and priority restoration snapshot
    // are server-private. The public WaitingFor state is sufficient to render
    // the current consent or ready status.
    filtered.resolve_all_consent_run = None;
    // Shared stack-resolution sessions carry an authorized entry cohort, exact
    // source/LKI provenance, target incarnation pins, and a private temporary
    // auto-pass baseline. The visible stack and WaitingFor state are sufficient
    // for display; none of this execution authority belongs in a viewer copy.
    filtered.stack_resolution_session = None;
    // Product knowledge is projection authority, never transport payload. Its
    // effect is applied below before hidden cards are redacted; viewers receive
    // identities they learned, not the audience facts or library epochs behind
    // that decision.
    filtered.product_knowledge_state.facts.clear();
    filtered.product_knowledge_state.library_epochs.clear();
    filtered
        .product_knowledge_state
        .departed_hidden_cards
        .clear();
    filtered
        .product_knowledge_state
        .action_library_knowledge_generations
        .clear();
    // The replacement-resume cursor is server authority and can retain private
    // object IDs and last-known snapshots from a cost payment.
    filtered.pending_cost_move_resume = None;
    // The EFFECT layer's twin of the cursor above, redacted for the same
    // reason: `PendingDiscardBatch` retains the object IDs of cards still in a
    // hand (a hidden zone, CR 400.2), the instruction's pre-pause event span,
    // and full `ResolvedAbility` clones of the paused clause. The projected
    // `WaitingFor::ReplacementChoice` is the complete viewer-facing interaction
    // surface, so no viewer — including the choosing player — needs the carrier
    // itself. Viewer projections are display-only clones; the authoritative
    // state the drain resumes from is never filtered.
    filtered.pending_discard_batch = None;
    // CR 400.2: the single-card sibling of the batch above retains the object
    // ID of a card still in a hand (a hidden zone), and Library of Leng can
    // send it to another hidden zone. Server-only for every viewer.
    filtered.pending_single_discard = None;
    filtered.pending_cleanup_discards = None;
    // CR 734.1: the pre-first-declaration backup is rewind history (server
    // execution authority for reversing an abandoned combined block), never
    // viewer state. The projected DeclareBlockers prompt is the complete
    // viewer-facing surface, so no viewer — seated or spectator — needs the
    // carrier itself. Viewer projections are display-only clones; the
    // authoritative state a reopen resumes from is never filtered.
    filtered.block_declaration_backup = None;
    // CR 101.4 + CR 101.4a: the picks earlier players have already made for a
    // simultaneous instruction stay unrevealed until it is delivered, so no
    // viewer — a later chooser above all — receives them. The projected
    // prompt is the complete viewer-facing surface.
    if let Some(choice) = filtered.pending_player_scope_choice.as_mut() {
        if choice.ability.optional
            && matches!(
                choice.ability.effect,
                crate::types::ability::Effect::Discard { .. }
            )
        {
            // CR 101.4b: announce who chose to discard without exposing their card.
            choice.announced_discarders = crate::types::display_only::DisplayOnly::new(Some(
                choice
                    .selections
                    .iter()
                    .map(|(chooser, _)| *chooser)
                    .collect(),
            ));
        }
        choice.selections.clear();
    }
    // CR 101.4a + CR 101.4b: a choose-all-then-act unless poll's answers are
    // public, but a card chosen to be discarded stays unrevealed until it is
    // discarded (Rottenmouth Viper's 2024-07-26 ruling: "cards chosen to be
    // discarded this way won't be revealed until they're discarded"), so a
    // seated viewer keeps only its own hidden picks and an unseated viewer
    // none.
    if let Some(poll) = filtered.pending_simultaneous_unless.as_deref_mut() {
        match &mut poll.phase {
            crate::types::game_state::SimultaneousUnlessPhase::Collecting(collection) => {
                collection
                    .hidden_discards
                    .retain(|(seat, _)| Some(*seat) == viewer);
            }
            // CR 101.4a: the discard picks not yet delivered stay unrevealed;
            // `unpaid` and `sacrifices` are public (CR 101.4b).
            crate::types::game_state::SimultaneousUnlessPhase::Delivering(delivery) => {
                delivery.discards.retain(|(seat, _)| Some(*seat) == viewer);
            }
        }
    }
    // CR 101.4a + CR 101.4b + CR 400.2: an open player-scope unless poll shows
    // every viewer the earlier seats' chosen sacrifices (later choosers know
    // them), but a chosen discard names a card still in its payer's hidden hand.
    if let Some(poll) = filtered
        .pending_player_scope_unless_punishment
        .as_deref_mut()
    {
        crate::game::scoped_unless_poll::redact_for_viewer(poll, can_view_private_for_player);
    }
    // CR 401.4 + CR 608.2c: Queued owner batches retain exact hidden-card
    // identities and origins for later private choices, and the orders owners
    // have already chosen (CR 401.4: the order isn't revealed). The public
    // current `EffectZoneChoice` is projected below; its execution-only
    // successor carrier must never be shipped to any viewer, including a
    // future owner.
    filtered.pending_mass_library_order_choice = None;
    // CR 400.2 + CR 616.1: the replacement-suspended exile iterator retains
    // the exact remaining library order and current-resolution incarnation
    // pins. The ReplacementChoice prompt is its complete public surface.
    filtered.pending_exile_from_top_until = None;
    // CR 510.2 + CR 616.1: the parked combat-damage batch is server authority.
    // Its `batch_events` can carry rider-created `ZoneChanged` records and other
    // effect events that `filter_events_for_viewer` would redact in the live
    // stream, and its `prevention_tally` names replacement sources. The projected
    // `WaitingFor::ReplacementChoice` is the complete viewer-facing interaction
    // surface, so no viewer — including the choosing player — needs the carrier
    // itself.
    filtered.pending_combat_lifelink = None;
    // CR 608.2f + CR 400.2: a paused simultaneous token clause's record is server
    // authority. Its `accumulated` span holds every event of each action taken
    // while the clause is paused — a departure's hidden-zone moves among them
    // (CR 800.4a) — which `filter_events_for_viewer` would redact in the live
    // stream. The projected prompt is the complete viewer-facing surface.
    filtered.pending_simultaneous_token_clause = None;
    // CR 510.2 + CR 616.1: the parked pre-application batch is server
    // authority for the same reason as its lifelink sibling above — its
    // `batch_events` can carry redacted effect events and its tallies name
    // replacement sources. The projected `WaitingFor::ReplacementChoice` is
    // the complete viewer-facing interaction surface.
    // CR 608.2h: a paused player-scope clause retains its frozen aggregate in
    // authoritative state so save/restore resumes the same application. The
    // value can encode hidden-zone information (for example, hand sizes), so it
    // belongs with the private discard cursor rather than any viewer payload.
    filtered.clause_minimum_snapshot = None;
    // CR 603.10d + CR 400.2: control-change observations are rules authority,
    // not a viewer payload. Their latched watcher contexts and subject
    // snapshots can describe hidden cards (a face-down card exiled with
    // Duplicity or Gustha's Scepter: its id and mana value). Every event and
    // ability carries only a key into these two tables, so dropping the tables
    // is the whole projection, whatever carrier (prompt, pending trigger,
    // stack entry, continuation) holds a key.
    filtered.control_change_observations.clear();
    filtered.control_change_captures.clear();
    // Engine working memory, empty at every action-return boundary.
    filtered.layer_control_changes.clear();
    filtered.announced_control_changes.clear();
    // Deferred life-cost owners can embed a complete PendingCast, including
    // hidden card and target context. The projected WaitingFor is the only
    // viewer-facing interaction surface.
    filtered.pending_deferred_life_cost_resume = None;
    // CR 605.4a: The triggered-mana continuation is trusted persistence
    // authority. Its pending context can carry hidden object identities,
    // last-known source snapshots, controller-only event batches, chosen
    // players, legal-mode sets, the current rules-execution node, and a
    // suspended parent/payment cursor. The projected WaitingFor is the complete
    // public interaction surface, so this is cleared for every viewer —
    // including the controller who owns the prompt — before the later
    // per-controller pending-trigger redaction.
    filtered.pending_triggered_mana_resume = None;
    // CR 117.3c: The construction priority recipient is engine scheduling
    // authority for who receives priority after the batch finishes announcing.
    // No viewer projection carries it.
    filtered.pending_trigger_construction_priority_recipient = None;
    // CR 400.2 + CR 608.2c: Resolution frames and their instruction-local
    // return results are server-authoritative continuations. They can carry
    // private object identities, trigger source contexts, and resolved ability
    // payloads; the separately projected `WaitingFor` prompt is the complete
    // viewer-facing interaction surface.
    *filtered.resolution_stack = Default::default();
    filtered.arranged_libraries_this_resolution = Default::default();
    filtered.resolving_stack_outcome = None;
    filtered.return_result_frames.clear();
    filtered.active_return_result_occurrence = None;
    filtered.next_return_result_occurrence_id = 1;
    // ChooseOneOf retains its runtime tail inside the authoritative prompt so
    // resolution can resume after the branch selection. Like every other
    // resolved continuation, that carrier can contain private object IDs and
    // last-known information; clients need only the branch presentation.
    if let WaitingFor::ChooseOneOfBranch {
        continuation,
        context,
        ..
    } = &mut filtered.waiting_for
    {
        *continuation = None;
        // CR 708.5: the source may be face down by now.
        context.copied_face = None;
    }
    // The provenance journal contains exact source identities, restrictions,
    // and cost-recipient relationships. It is server authority and must not
    // expose one player's mana history to another viewer.
    filtered.reset_resolved_rules_journal();
    // CR 400.2: the created-object ledger is rules state. It would mark which card
    // a conjure put into a hidden zone, even after that card is seen elsewhere.
    filtered.last_created_token_ids.clear();
    // Delayed-trigger allocation and firing receipts are server authority.
    // Server transport serializes this filtered state directly, so clear every
    // root carrier here as well as in the dedicated WASM client projection.
    filtered.next_delayed_trigger_token = 0;
    filtered.next_delayed_trigger_instance = 0;
    // The loop-decision tally is engine loop-detection authority no client reads.
    filtered.loop_decision_tally = Default::default();
    filtered.next_resolution_cast_offer_id = 0;
    filtered.next_damage_delivery_owner_id = 0;
    filtered.next_attach_operation_id = 0;
    filtered.pending_trigger_firing = None;
    filtered.stack_trigger_firings.clear();
    filtered.resolving_trigger_firing = None;
    filtered.resolving_stack_metadata = None;
    // CR 400.2 + CR 401.2: trigger-limit ledgers and the batched zone-change replay
    // guard are rules-execution authority keyed by stable ObjectIds (position handles
    // once hidden), and their occurrences can name a printed card. No viewer consumer
    // reads them.
    filtered.triggers_fired_this_turn.clear();
    filtered.trigger_fire_counts_this_turn.clear();
    filtered.triggers_fired_this_turn_per_opponent.clear();
    filtered.trigger_indicated_actions_this_turn.clear();
    filtered.triggers_fired_this_game.clear();
    filtered.triggered_abilities_added_mana_this_turn.clear();
    filtered.batched_zone_change_trigger_fired.clear();
    // CR 400.2 + CR 400.7: `damage_dealt_last_turn` is rules-execution authority
    // (no viewer/client consumer reads it); clearing it in viewer projections both
    // prevents cross-turn hidden-source leakage and avoids repeating the full
    // previous-turn damage ledger on every `StateUpdate` frame. Authoritative
    // saves serialize the full ledger, and `redact_hidden_identity_side_tables`
    // retains its redaction pass as defense-in-depth.
    filtered.damage_dealt_last_turn.clear();
    for trigger in &mut filtered.delayed_triggers {
        trigger.provenance = crate::types::identifiers::DelayedInstallIdentity::LegacyDelayed;
    }
    for context in filtered.deferred_triggers.projection_mut() {
        context.firing = crate::types::identifiers::TriggerFiring::UnknownLegacy;
        context.dispatch_origin = crate::game::triggers::PendingTriggerDispatchOrigin::Normal;
    }
    if let Some(order) = filtered.pending_trigger_order.as_mut() {
        for group in &mut order.groups {
            for context in &mut group.triggers {
                context.firing = crate::types::identifiers::TriggerFiring::UnknownLegacy;
                context.dispatch_origin =
                    crate::game::triggers::PendingTriggerDispatchOrigin::Normal;
            }
        }
    }
    let replacement_candidate_source_ids = match &state.waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => Some(
            candidates
                .iter()
                .map(|candidate| candidate.source_id)
                .collect::<HashSet<_>>(),
        ),
        _ => None,
    };
    let mut hidden_replacement_candidate_source_ids = HashSet::new();
    filtered.pending_begin_game_abilities.clear();
    filtered.resolving_begin_game_abilities = false;

    // Un-card actions: enabled status and Gotcha offers are private to the entitled player.
    // The gesture menu and the touchable objects are derived only while some
    // player is opted in, so they are as private as the opt-in itself: only an
    // opted-in viewer receives them. An opted-out viewer or a spectator sees the
    // same projection whatever the other seats chose.
    let viewer_opted_in = viewer.is_some_and(|viewer_id| filtered.un_actions.is_enabled(viewer_id));
    if let Some(viewer_id) = viewer {
        filtered
            .un_actions
            .enabled_players
            .retain(|p| *p == viewer_id);
        filtered
            .un_actions
            .gotcha_offers
            .retain(|o| o.player == viewer_id);
    } else {
        filtered.un_actions.enabled_players.clear();
        filtered.un_actions.gotcha_offers.clear();
    }
    if !viewer_opted_in {
        filtered.un_actions.menu.clear();
        filtered.un_actions.touchable.clear();
    }
    filtered.un_actions.pending_offers.clear();

    // Hidden-information + fairness integrity: the game's RNG is a deterministic
    // ChaCha20 stream seeded from `rng_seed`, and that seed is a serialized field
    // of `GameState`. Broadcasting it to clients (every `StateUpdate` /
    // `GameStarted` carries the filtered `GameState`) would let any player
    // reconstruct the stream and predict every future shuffle, draw, coin flip,
    // and random selection — including their own and the opponent's hidden
    // library order, defeating the library redaction below and breaking ranked
    // integrity. The authoritative engine and on-disk persistence operate on the
    // UNFILTERED state, so redacting the seed here closes the wire leak without
    // affecting server-side randomness or session restore.
    filtered.rng_seed = 0;
    // Also drop the serialized stream position (issue #5466 sibling): a leaked
    // word offset would give an attacker the keystream alignment for free. The
    // seed-0 generator stands at word 0, so reassigning it drops the position.
    filtered.rng = crate::types::game_state::GameRng::seed_from_u64(0);
    // Reserved outside-game card identities are private continuation state,
    // like the existing token and meld projections. The chooser's authorized
    // replacement summaries below carry the displayed candidate information.
    filtered.liminal_entries.clear();
    filtered.pending_liminal_entry_resume = None;

    if let Some(window) = concealed_prompt_for_viewer(state, viewer) {
        filtered.waiting_for = window;
        filtered.allows_cancel_cast = false;
        // CR 724.5: the submitter named with the shown window, not the concealed prompt's.
        sync_priority_player_from_waiting_for(&mut filtered);
    }

    let replacement_choice_authorized = matches!(
        &state.waiting_for,
        WaitingFor::ReplacementChoice { player, .. }
            if viewer.is_some_and(|viewer| {
                turn_control::authorized_submitter_for_player(state, *player) == viewer
            })
    );

    // A pending replacement is the authoritative continuation record behind a
    // ReplacementChoice. It carries real replacement sources, so only the
    // prompted player (or their turn controller) may receive it. Other viewers
    // submit no replacement action and must not receive its private source IDs.
    if !replacement_choice_authorized {
        filtered.pending_replacement = None;
    } else if let Some(pending) = &mut filtered.pending_replacement {
        pending.damage_delivery_owner = None;
        pending.damage_batch_id = Default::default();
        pending.redact_terminal_spell_report();
        pending.redact_copied_faces();
    }
    if let Some(post) = &mut filtered.pending_damage_post_loss {
        post.damage_delivery_owner = None;
        post.damage_batch_id = Default::default();
    }
    if let Some(post) = &mut filtered.pending_damage_post_counter {
        post.damage_delivery_owner = None;
        post.damage_batch_id = Default::default();
    }

    filtered.active_library_searches.retain(|_, search| {
        viewer.is_some_and(|viewer| search.learned_audience().contains(&viewer))
    });
    filtered
        .active_search_decision_controls
        .retain(|searcher, _| {
            state.waiting_for.acting_players().contains(searcher)
                && viewer.is_some_and(|viewer| {
                    turn_control::authorized_submitter_for_player(state, *searcher) == viewer
                })
        });
    if let Some(crate::types::game_state::LibrarySearchDeliveryResume::Standard {
        hidden_search_audiences,
        ..
    }) = filtered.pending_library_search_delivery.as_deref_mut()
    {
        hidden_search_audiences.clear();
    }
    filtered.completed_hidden_search_audiences.clear();
    filtered
        .product_knowledge_state
        .zone_change_library_knowledge_stamps
        .clear();
    let private_look_visible =
        privately_looked_at_ids_for_scope(state, viewer, &can_view_private_for_player);

    // CR 400.2 + CR 406.3 + CR 708.5: one identity decision per object, from
    // `viewer_copy_projection`: the shared decision the detection-drive view also reads, plus
    // what only a viewer's copy hides. It is dispatched here to the leaf it names. The `match`
    // is wildcard-free, so no leaf can be dropped or misapplied.
    //
    // A partially hidden pile shares the face-down history treatment without
    // hiding the public top card as a battlefield object.
    let identity_projection = viewer_copy_projection(state, viewer, &private_look_visible);
    let mut hidden_zone_change_ids = HashSet::new();
    let mut face_down_observed_ids = HashSet::new();
    let mut hidden_library_ids = HashSet::new();
    for (obj_id, projection) in identity_projection {
        match projection {
            IdentityProjection::Hidden => {
                hidden_zone_change_ids.insert(obj_id);
                if hides_library_occurrence(state, obj_id, projection) {
                    hidden_library_ids.insert(obj_id);
                }
                hide_card(&mut filtered, obj_id);
                record_hidden_replacement_candidate_source(
                    replacement_candidate_source_ids.as_ref(),
                    &mut hidden_replacement_candidate_source_ids,
                    obj_id,
                );
            }
            IdentityProjection::FaceDownRedacted => {
                if let Some(obj) = filtered.objects.get_mut(&obj_id) {
                    face_down_observed_ids.insert(obj_id);
                    redact_face_down_identity_from_observer(obj);
                    record_hidden_replacement_candidate_source(
                        replacement_candidate_source_ids.as_ref(),
                        &mut hidden_replacement_candidate_source_ids,
                        obj_id,
                    );
                }
            }
            IdentityProjection::FaceDownRevealed => {
                if let Some(obj) = filtered.objects.get_mut(&obj_id) {
                    reveal_face_down_printed_identity(obj);
                }
            }
            IdentityProjection::FaceDownComponentRedacted => {
                if let Some(obj) = filtered.objects.get_mut(&obj_id) {
                    face_down_observed_ids.insert(obj_id);
                    redact_face_down_component(obj);
                }
            }
        }
    }
    filtered.foreign_library_look_snapshot = None;

    // CR 702.106c + CR 702.106f: an agenda's secretly chosen names — and how
    // many names it takes — belong to its controller until the turn-face-up
    // special action publishes them (CR 702.106c). That secrecy is a property of
    // the face-down status, not of any one zone or projection leaf: this loop is
    // also the only authority for a face-down conspiracy that left the game
    // with its owner (CR 800.4a) but remains stored in exile, outside the
    // command-zone leaf above. Enforcing it once over the final object set keeps
    // every projection path — in-game, game-end, seated and unseated — on one answer.
    let redact_objects: Vec<_> = filtered
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let forget = obj.has_perpetual_keyword_origins();
            let redact_agenda = obj.face_down
                && (obj.agenda_name_count != 0 || !obj.secret_chosen_names.is_empty())
                && !can_view_private_for_player(obj.controller);
            (forget || redact_agenda).then_some((id, forget, redact_agenda))
        })
        .collect();
    for (id, forget, redact_agenda) in redact_objects {
        let obj = filtered.objects.get_mut(&id).expect("object to redact");
        // Save-only display evidence, not part of any viewer's object identity.
        if forget {
            obj.perpetual_keyword_origins_forget();
        }
        if redact_agenda {
            redact_secret_agenda_choices(obj);
        }
    }

    // CR 400.2 + CR 400.7: the turn-scoped zone-change journal snapshots a
    // card's identity independently of `objects`. A staged shadow may append a
    // hand -> public-zone record before commit, so redact that record from a
    // viewer who could not identify the canonical object. Otherwise the object
    // is hidden but its journal still leaks the same card name/LKI.
    hidden_zone_change_ids.extend(staged_hidden_identity_ids);
    // CR 601.2h + CR 106.3 + CR 400.2: a public cast object keeps the snapshot of each
    // mana source that paid for it. A source now in a zone this viewer cannot see is a
    // hidden card, so its snapshot's identity is blanked (see
    // `redact_payment_source_snapshots`). Runs on the final hidden set (staged ids included).
    let paid_object_ids: Vec<ObjectId> = filtered
        .objects
        .iter()
        .filter(|(id, obj)| {
            !hidden_zone_change_ids.contains(id)
                && !(obj.mana_spent_source_snapshots.is_empty()
                    && obj
                        .mana_spent_to_activate
                        .mana_spent_source_snapshots
                        .is_empty())
        })
        .map(|(id, _)| *id)
        .collect();
    for id in paid_object_ids {
        if let Some(obj) = filtered.objects.get_mut(&id) {
            redact_payment_source_snapshots(
                &mut obj.mana_spent_source_snapshots,
                &hidden_zone_change_ids,
            );
            // CR 602.2b: the activation-payment latch names its sources too.
            redact_payment_source_snapshots(
                &mut obj.mana_spent_to_activate.mana_spent_source_snapshots,
                &hidden_zone_change_ids,
            );
        }
    }
    // CR 400.2 + CR 402.3: stack trigger events retain independent LKI records.
    // Apply the same hidden-object decision used by the zone-change journal
    // before either the state or its derived stack context reaches a client.
    // Departed trigger records ride along: their entries keep their own trigger
    // event. (Departed activations and spells need no chain — neither kind
    // carries a trigger event, so the match below could never fire for them.)
    for entry in filtered
        .stack
        .iter_mut()
        .chain(filtered.resolving_stack_entry.iter_mut())
        .chain(
            filtered
                .departed_triggered_abilities
                .iter_mut()
                .map(|(_, entry)| entry),
        )
    {
        if let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &mut entry.kind
        {
            redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
        }
    }
    for events in filtered.stack_trigger_event_batches.values_mut() {
        for event in events {
            redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
        }
    }
    if let Some(event) = filtered.current_trigger_event.as_mut() {
        redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
    }
    for event in &mut filtered.current_trigger_events {
        redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
    }
    // CR 601.2h + CR 603.3b + CR 400.2: the same event shapes wait in the trigger
    // collection carriers. A carrier whose trigger controller is not this viewer is
    // cleared further down; the controller keeps it with only hidden-source payment
    // entries blanked and hidden linked-exile members' mana values zeroed. The entry events deferred behind an entering choice
    // (CR 614.12a) and a paused sacrifice batch's events (CR 701.21a) reach every viewer.
    for event in filtered
        .pending_trigger_event_batch
        .iter_mut()
        .chain(filtered.pending_attack_trigger_events.iter_mut())
        .chain(
            filtered
                .deferred_entry_events
                .iter_mut()
                .map(|parked| &mut parked.event),
        )
        .chain(filtered.unsettled_entry_batch_events.iter_mut())
        .chain(
            filtered
                .consumed_before_priority_trigger_events
                .iter_mut()
                .map(|occurrence| &mut occurrence.event),
        )
        .chain(
            filtered
                .pending_trigger
                .iter_mut()
                .flat_map(|pending| pending.trigger_event.iter_mut()),
        )
        .chain(
            filtered
                .pending_player_scope_sacrifice_choice
                .iter_mut()
                .flat_map(|choice| choice.completion.deferred_events.iter_mut()),
        )
        .chain(
            filtered
                .pending_simultaneous_unless
                .iter_mut()
                .flat_map(|poll| {
                    // CR 603.10: a delivery's completed events are held across a
                    // pause.
                    let held = match &mut poll.phase {
                        crate::types::game_state::SimultaneousUnlessPhase::Delivering(delivery) => {
                            Some(delivery.held_events.iter_mut())
                        }
                        crate::types::game_state::SimultaneousUnlessPhase::Collecting(_) => None,
                    };
                    poll.trigger_event
                        .iter_mut()
                        .chain(held.into_iter().flatten())
                }),
        )
    {
        event.clear_damage_batch_id();
        redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
        redact_observed_face_down_entry_event(event, &face_down_observed_ids);
        redact_spell_cast_event(event, state, viewer);
    }
    // CR 400.2 + CR 708.5: historical records can identify a face-down card by
    // its stable id even after a trip through hand. Use the object's disclosure
    // decision for both held entries and damage-time characteristics.
    let hidden_identity_ids: HashSet<ObjectId> = hidden_zone_change_ids
        .union(&face_down_observed_ids)
        .copied()
        .collect();
    // CR 708.5: mask the printed card_id carried by a face-down or hidden spell's stack entry.
    for entry in filtered
        .stack
        .iter_mut()
        .chain(filtered.resolving_stack_entry.iter_mut())
    {
        if hidden_identity_ids.contains(&entry.id) {
            if let StackEntryKind::Spell { card_id, .. } = &mut entry.kind {
                *card_id = CardId(0);
            }
        }
    }
    for event in filtered
        .deferred_entry_events
        .iter_mut()
        .map(|parked| &mut parked.event)
        .chain(filtered.unsettled_entry_batch_events.iter_mut())
    {
        redact_hidden_zone_change_event(event, &hidden_identity_ids);
    }
    for context in filtered
        .deferred_triggers
        .projection_mut()
        .iter_mut()
        .chain(
            filtered
                .pending_trigger_order
                .iter_mut()
                .flat_map(|order| order.groups.iter_mut())
                .flat_map(|group| group.triggers.iter_mut()),
        )
    {
        for event in context
            .pending
            .trigger_event
            .iter_mut()
            .chain(context.trigger_events.iter_mut())
        {
            redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
        }
        // CR 400.2 + CR 708.5: a context's cause record names each causing entrant; a
        // face-down entrant is hidden from this viewer as the object is.
        for cause in context.causes.iter_mut() {
            redact_hidden_zone_change_event(cause, &hidden_identity_ids);
        }
    }
    // CR 400.2 + CR 708.5: an observer's `AbilityTriggered` event nests the observed
    // firing's cause records, wherever that event is carried. A face-down entrant among
    // them (a manifested card) is hidden from this viewer as the object is.
    filtered.for_each_trigger_event_carrier_mut(&mut |event| {
        redact_ability_triggered_causes(event, &hidden_identity_ids)
    });
    match &mut filtered.waiting_for {
        WaitingFor::TriggerTargetSelection {
            trigger_event,
            trigger_events,
            ..
        } => {
            for event in trigger_event.iter_mut().chain(trigger_events.iter_mut()) {
                redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
            }
        }
        WaitingFor::UnlessPayment {
            trigger_event: Some(event),
            ..
        }
        | WaitingFor::UnlessPaymentChooseCost {
            trigger_event: Some(event),
            ..
        }
        | WaitingFor::ChooseObjectsSelection {
            trigger_event: Some(event),
            ..
        }
        | WaitingFor::EachPlayerCopyChosenSelection {
            trigger_event: Some(event),
            ..
        } => redact_hidden_zone_change_event(event, &hidden_zone_change_ids),
        _ => {}
    }
    // CR 611.2a + CR 601.2h + CR 406.3: an until-event effect latches its source's context,
    // payment snapshots and linked-exile members included. A read-only pass selects the
    // effects whose name or context needs redaction, so only those are taken mutably.
    let latched_effects: Vec<_> = filtered
        .transient_continuous_effects
        .iter()
        .enumerate()
        .filter_map(|(index, effect)| {
            let crate::types::game_state::TransientContinuousEffect {
                id: _,
                source_id,
                controller: _,
                timestamp: _,
                duration: _,
                affected: _,
                affected_recipient: _,
                fixed_affected_set: _,
                modifications: _,
                condition: _,
                duration_subject: _,
                duration_event_source,
                // The direction is announced publicly and carries no hidden member.
                chosen_direction: _,
                end_permission: _,
                // An id-only incarnation reference, not a payment carrier.
                granting_object: _,
                source_name: _,
                public_source_name,
                // The actor binding carries no public name or hidden member.
                bound_actor: _,
            } = effect;
            // The public name was recorded for an incarnation, but the wire
            // carries its storage id. Judge that id on the unprojected state.
            // CR 731.2e: a face-up pile can still have a face-down component at
            // that id. The top card does not reveal the component's identity.
            let redact_name = !public_source_name.is_none()
                && state.objects.get(source_id).is_some_and(|object| {
                    (object.face_down
                        && matches!(object.zone, Zone::Battlefield | Zone::Stack | Zone::Exile))
                        || (object.zone == Zone::Battlefield
                            && object.component_face_down == Some(true))
                });
            let redact_context = duration_event_source.as_deref().is_some_and(|context| {
                source_context_needs_redaction(context, &hidden_zone_change_ids)
            });
            (redact_name || redact_context).then_some((index, redact_name, redact_context))
        })
        .collect();
    for (index, redact_name, redact_context) in latched_effects {
        let effect = &mut filtered.transient_continuous_effects[index];
        if redact_name {
            *effect.public_source_name.get_mut() = None;
        }
        if redact_context {
            if let Some(context) = effect.duration_event_source.as_deref_mut() {
                redact_source_context(context, &hidden_zone_change_ids);
            }
        }
    }
    // CR 400.2 + CR 401.2 + CR 603.7: a phase-delayed ability carries the
    // battlefield departure it was created under
    // (`SpellContext::creation_lookback_event`). That record names the departed
    // object exactly like a stack `trigger_event` does, so it takes the same
    // hidden-object redaction in every carrier the projection retains:
    // installed delayed triggers, queued/ordering/deferred triggers, and stack
    // entries. (`resolution_stack` and the paused-resolution resumes are blanked
    // above; the departed tables hold spells and abilities, never delayed
    // abilities; a departed ability takes this same per-entry redaction,
    // CR 400.2: it was public on the stack.)
    // CR 601.2h + CR 113.7a: the same carriers latch their source's payment snapshots in
    // `ResolvedAbility::trigger_source`; a hidden mana source's entry is blanked there too,
    // and a hidden linked-exile member's mana value is zeroed (CR 406.3).
    let mut redact_lookback = |event: &mut GameEvent| {
        project_retained_pile_event(event, viewer);
        redact_hidden_zone_change_event(event, &hidden_zone_change_ids);
    };
    for trigger in &mut filtered.delayed_triggers {
        trigger
            .ability
            .for_each_creation_lookback_event_mut(&mut redact_lookback);
        redact_ability_payment(&mut trigger.ability, &hidden_zone_change_ids);
    }
    for entry in filtered
        .stack
        .iter_mut()
        .chain(filtered.resolving_stack_entry.iter_mut())
        .chain(
            filtered
                .departed_activated_abilities
                .iter_mut()
                .map(|(_, entry)| entry),
        )
        .chain(
            filtered
                .departed_triggered_abilities
                .iter_mut()
                .map(|(_, entry)| entry),
        )
    {
        if let Some(ability) = entry.ability_mut() {
            ability.for_each_creation_lookback_event_mut(&mut redact_lookback);
            redact_ability_payment(ability, &hidden_zone_change_ids);
        }
    }
    if let Some(pending) = filtered.pending_trigger.as_mut() {
        pending
            .ability
            .for_each_creation_lookback_event_mut(&mut redact_lookback);
        redact_ability_payment(&mut pending.ability, &hidden_zone_change_ids);
    }
    for context in filtered.deferred_triggers.projection_mut() {
        context
            .pending
            .ability
            .for_each_creation_lookback_event_mut(&mut redact_lookback);
        redact_ability_payment(&mut context.pending.ability, &hidden_zone_change_ids);
    }
    if let Some(order) = filtered.pending_trigger_order.as_mut() {
        for group in &mut order.groups {
            for context in &mut group.triggers {
                context
                    .pending
                    .ability
                    .for_each_creation_lookback_event_mut(&mut redact_lookback);
                redact_ability_payment(&mut context.pending.ability, &hidden_zone_change_ids);
            }
        }
    }
    // CR 708.5: the same abilities, when their source is a face-down permanent, keep no
    // spellbook list, which would name the card.
    for ability in filtered
        .delayed_triggers
        .iter_mut()
        .map(|trigger| &mut *trigger.ability)
        .chain(
            filtered
                .stack
                .iter_mut()
                .chain(filtered.resolving_stack_entry.iter_mut())
                .chain(
                    filtered
                        .departed_activated_abilities
                        .iter_mut()
                        .map(|(_, entry)| entry),
                )
                .chain(
                    filtered
                        .departed_triggered_abilities
                        .iter_mut()
                        .map(|(_, entry)| entry),
                )
                .filter_map(|entry| entry.ability_mut()),
        )
        .chain(
            filtered
                .pending_trigger
                .iter_mut()
                .map(|pending| &mut *pending.ability),
        )
        .chain(
            filtered
                .deferred_triggers
                .projection_mut()
                .iter_mut()
                .chain(
                    filtered
                        .pending_trigger_order
                        .iter_mut()
                        .flat_map(|order| order.groups.iter_mut())
                        .flat_map(|group| group.triggers.iter_mut()),
                )
                .map(|context| &mut *context.pending.ability),
        )
        .filter(|ability| face_down_observed_ids.contains(&ability.source_id))
    {
        crate::game::effects::spellbook::clear_ability_books(ability);
    }
    filtered.zone_changes_this_turn = filtered
        .zone_changes_this_turn
        .iter()
        .cloned()
        .map(|mut record| {
            // CR 708.5 + CR 400.2 + CR 406.3: When an object is currently face down on the stack
            // or battlefield (and hidden from this viewer), redact both its face-down transitions
            // (other than public Graveyard returns such as Yedora) and any earlier same-turn
            // returns to hand or hidden-origin transitions (such as a draw or Gonti's
            // Library -> face-down Exile before the card is cast face down) so
            // `zone_changes_this_turn` cannot retroactively reveal the face-down card's identity.
            let face_down_hidden_transition = face_down_observed_ids.contains(&record.object_id)
                && record.from_zone != Some(Zone::Graveyard)
                && (record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|ctx| ctx.face_down)
                    || record.to_zone == Zone::Hand
                    || (matches!(record.from_zone, Some(Zone::Library | Zone::Hand))
                        && matches!(record.to_zone, Zone::Library | Zone::Exile)));
            project_pile_hand_history(&mut record, viewer);
            if hidden_zone_change_ids.contains(&record.object_id) || face_down_hidden_transition {
                redact_zone_change_record(&mut record);
            } else {
                redact_public_zone_change_record(&mut record, &hidden_zone_change_ids);
            }
            record
        })
        .collect();
    // Token creation records also latch a source context. Keep their public
    // characteristics and avoid copying the untouched records.
    for index in 0..filtered.created_tokens_this_turn.len() {
        if filtered.created_tokens_this_turn[index]
            .trigger_source_context
            .as_ref()
            .is_some_and(|context| source_context_needs_redaction(context, &hidden_zone_change_ids))
        {
            if let Some(context) = filtered.created_tokens_this_turn[index]
                .trigger_source_context
                .as_mut()
            {
                redact_source_context(context, &hidden_zone_change_ids);
            }
        }
    }
    // Engine-internal trigger-collection authority with no client consumer; a face-down
    // entrant's projection carries its card_id/printed_ref, which other players may not see
    // (CR 708.5).
    filtered.battlefield_entry_observations.clear();
    // CR 400.2 + CR 401.2 + CR 603.3: a held as-enters roll's trigger contexts are
    // engine continuations that the settled release puts on the stack. They latch
    // their sources' full contexts (cast payments, LKI names), so a card now hidden
    // in a library or hand would be named through them. No client consumes them, so
    // every audience's copy drops them. The parked entry stays, its event redacted
    // above.
    for parked in filtered.deferred_entry_events.iter_mut() {
        parked.held_triggers.clear();
    }
    redact_hidden_identity_side_tables(
        &mut filtered,
        &hidden_zone_change_ids,
        &hidden_identity_ids,
    );
    // CR 708.5: a face-down spell that departed the stack (e.g., resolved onto the battlefield
    // face down) still carries its printed card_id and back_face in `departed_stack_spells`.
    // Prune only face-down incarnations of observed face-down objects without touching the map
    // when nothing matches, preserving `im::HashMap` structural sharing.
    for id in &face_down_observed_ids {
        let has_face_down_incarnation =
            filtered
                .departed_stack_spells
                .get(id)
                .is_some_and(|incarnations| {
                    incarnations
                        .values()
                        .any(|departed| departed.object.face_down)
                });
        if has_face_down_incarnation {
            let remove_outer =
                if let Some(incarnations) = filtered.departed_stack_spells.get_mut(id) {
                    incarnations.retain(|_, departed| !departed.object.face_down);
                    incarnations.is_empty()
                } else {
                    false
                };
            if remove_outer {
                filtered.departed_stack_spells.remove(id);
            }
        }
    }

    // Source-bound named choices carry complete source contexts in authoritative
    // state. The client needs only the exact public prompt projection, never its
    // LKI/links/cost facts, so strip the private context before serialization.
    if let WaitingFor::NamedChoice {
        purpose,
        prior_quality_choices,
        substituted_quality,
        decision_subject_id,
        player,
        choice_type,
        options,
        source,
        persist_player,
        free_entry,
    } = &state.waiting_for
    {
        let mut source = source.clone();
        if let Some(source) = source.as_mut() {
            source.context = None;
        }
        filtered.waiting_for = WaitingFor::NamedChoice {
            purpose: *purpose,
            prior_quality_choices: prior_quality_choices.clone(),
            substituted_quality: substituted_quality.clone(),
            // CR 608.2c + CR 608.2d: the object a per-object choice is for is public
            // (display-only); every viewer sees which permanent the prompt assigns.
            decision_subject_id: *decision_subject_id,
            player: *player,
            choice_type: choice_type.clone(),
            options: options.clone(),
            source,
            persist_player: *persist_player,
            // The free-entry contract is what the prompt PUBLISHES; it carries no
            // hidden information (it is a function of `choice_type`, which is
            // already public here), so the projection forwards it intact.
            free_entry: *free_entry,
        };
    }

    // CR 101.4 + CR 101.4b + CR 608.2d: A number a player chose but has not yet
    // REVEALED is that player's secret. Wheel of Misfortune, Menacing Ogre and
    // Life at Stake all say "secretly", and The Toymaker's Trap's committed
    // number must survive an opponent's guess unseen — CR 101.4b would otherwise
    // let a later chooser read the earlier answers.
    //
    // The redaction keys on the ATTRIBUTE KIND, not on the current `waiting_for`:
    // `ChosenAttribute::Number` is private, `RevealedNumber` is public, and
    // `Effect::RevealChosenNumbers` converts one into the other when the card's
    // reveal instruction resolves (CR 608.2c, in written order). Making privacy a
    // property of the type means no call path can open a window where a still-
    // secret value leaks, and no reveal can be forgotten — a value is visible
    // exactly when the game has published it.
    for player in filtered.players.iter_mut() {
        if !can_view_private_for_player(player.id) {
            player.chosen_attributes.retain(|attribute| {
                !matches!(attribute, crate::types::ability::ChosenAttribute::Number(_))
            });
        }
    }

    // CR 608.2d: While an `OpponentGuess` is pending, strip the secret the
    // guesser must not see so the round-trip can't be auto-won. Two redactions:
    //
    //   * `proposition_truth` — the resolved yes/no answer for a
    //     `GuessSubject::Proposition` (The Seventh Doctor: "is the face-down
    //     card's mana value greater than your artifact count"). For that card the
    //     guesser IS the viewer who receives this `WaitingFor`, so leaving the
    //     answer in would let them guess correctly every time. The engine always
    //     resolves correctness on the UNFILTERED state and the frontend never
    //     reads this field, so it is stripped for EVERY viewer.
    //
    //   * the controller's most-recently committed number for a
    //     `GuessSubject::CommittedChoice` (The Toymaker's Trap) — hidden from
    //     everyone except the controller until "then you reveal the number you
    //     chose" makes it public. Only the LAST committed number is hidden;
    //     numbers revealed on earlier upkeeps are already public and stay
    //     visible (re-hiding them would misreport which numbers were used up).
    if let WaitingFor::OpponentGuess {
        player,
        options,
        choice_type,
        source,
        ..
    } = &state.waiting_for
    {
        filtered.waiting_for = WaitingFor::OpponentGuess {
            player: *player,
            options: options.clone(),
            choice_type: choice_type.clone(),
            source: source.clone(),
            owner: None,
            proposition_truth: None,
        };
        let is_controller = viewer.is_some_and(|viewer| source.prompt.controller == viewer);
        if !is_controller {
            if let Some(obj) = filtered
                .objects
                .get_mut(&source.prompt.identity.reference.object_id)
                .filter(|object| {
                    ObjectIncarnationRef::from_object(object) == source.prompt.identity.reference
                        && object.zone == source.prompt.identity.expected_zone
                })
            {
                if let Some(pos) = obj
                    .chosen_attributes
                    .iter()
                    .rposition(|a| matches!(a, crate::types::ability::ChosenAttribute::Number(_)))
                {
                    obj.chosen_attributes.remove(pos);
                }
            }
        }
    }

    // Replacement candidates snapshot their source name before this function
    // redacts the underlying object. Keep that display payload consistent with
    // the filtered object view, while the player making the choice retains the
    // real source identity needed by the action round-trip.
    if let WaitingFor::ReplacementChoice {
        candidates,
        remember_identity,
        ..
    } = &mut filtered.waiting_for
    {
        if !replacement_choice_authorized {
            // CR 400.2: definition snapshots can disclose hidden-origin source identities.
            *remember_identity = None;
            for candidate in candidates {
                // CR 400.2 + CR 402.3: a self-replacement source (madness) can
                // itself be a selected hand card. Knowing its face does not
                // entitle an observer to learn that it was selected.
                let source_in_private_zone =
                    state
                        .objects
                        .get(&candidate.source_id)
                        .is_some_and(|object| {
                            matches!(object.zone, Zone::Hand | Zone::Library)
                                && !can_view_private_for_player(object.owner)
                        });
                let source_is_hidden = candidate.source_id != ObjectId(0)
                    && (hidden_replacement_candidate_source_ids.contains(&candidate.source_id)
                        || !filtered.objects.contains_key(&candidate.source_id)
                        || source_in_private_zone);
                if source_is_hidden {
                    candidate.source_id = ObjectId(0);
                    candidate.source_name = HIDDEN_CARD_NAME.to_string();
                    if source_in_private_zone {
                        candidate.description = HIDDEN_CARD_NAME.to_string();
                    }
                }
            }
        }
    }

    if let WaitingFor::ManifestDreadChoice {
        player,
        ref cards,
        source_id,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::ManifestDreadChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
                source_id,
            };
        }
    }

    // CR 400.2 + CR 708.5: Hidden-zone and face-down identities are shown only
    // to a viewer entitled to look. Optional prompts transport a display
    // identity, so apply the shared post-projection identity check without
    // changing the authoritative state's latched ID.
    let optional_decision_subject_id = match &filtered.waiting_for {
        WaitingFor::OptionalEffectChoice {
            decision_subject_id,
            ..
        }
        | WaitingFor::OpponentMayChoice {
            decision_subject_id,
            ..
        } => *decision_subject_id,
        _ => None,
    };
    if optional_decision_subject_id
        .is_some_and(|id| !interaction_object_identity_is_visible(&filtered, id))
    {
        match &mut filtered.waiting_for {
            WaitingFor::OptionalEffectChoice {
                decision_subject_id,
                ..
            }
            | WaitingFor::OpponentMayChoice {
                decision_subject_id,
                ..
            } => *decision_subject_id = None,
            _ => {}
        }
    }

    // CR 400.2 + CR 103.6: the prompt's display name for its ability source is
    // the same hidden-identity question, so an opponent must not learn a hand or
    // library card's name through it. Begin-game, hand-sourced offers (Leyline of
    // the Void) are the witness: `source_id` stays for provenance, but the name
    // is exactly what the projected object already hides. An absent object (a
    // token that ceased to exist) has no hidden identity to protect, so its
    // captured LKI name stays public.
    let optional_hidden_source = match &filtered.waiting_for {
        WaitingFor::OptionalEffectChoice {
            source_id,
            source_display_name,
            ..
        }
        | WaitingFor::OpponentMayChoice {
            source_id,
            source_display_name,
            ..
        } => (!source_display_name.is_none())
            .then_some(*source_id)
            .filter(|id| {
                *id != ObjectId(0)
                    && filtered.objects.contains_key(id)
                    && !interaction_object_identity_is_visible(&filtered, *id)
            }),
        _ => None,
    };
    if optional_hidden_source.is_some() {
        match &mut filtered.waiting_for {
            WaitingFor::OptionalEffectChoice {
                source_display_name,
                ..
            }
            | WaitingFor::OpponentMayChoice {
                source_display_name,
                ..
            } => *source_display_name = Default::default(),
            _ => {}
        }
    }

    // A target object is hidden from this viewer iff it sits in a private zone whose
    // owner the viewer can't privately view AND it isn't otherwise revealed/peeked.
    // Hoisted above the CR 733.2a/b blocks below because every pin carrier
    // (`LoopShortcut.declaration`, `RespondToShortcut.proposal.{template, published_declaration}`)
    // must answer "may this viewer see that object?" the same way; a per-arm copy is what let them
    // drift apart.
    let target_hidden = |id: ObjectId| -> bool {
        state.objects.get(&id).is_some_and(|obj| {
            matches!(obj.zone, Zone::Hand | Zone::Library)
                && !can_view_private_for_player(obj.owner)
                && !viewer.is_some_and(|viewer| is_visible_revealed_card(state, viewer, id))
                && !viewer_knows(id)
                && !private_look_visible.contains(&id)
        })
    };

    // CR 733.2a: redact hidden-info legal targets in a `LoopShortcut` OFFER for a viewer who is
    // NOT the schema's proposer. The schema is built for the offer's public declaration; this
    // is the SOLE seam that removes a hidden-zone (hand/library) legal target from a viewer who
    // cannot legally see it. Public option sets (`ConvokeTaps` battlefield taps,
    // `TargetRef::Player`) are retained. The per-target drop reuses the EXACT hand-redaction
    // composite (`!is_visible_revealed_card && !private_look_visible`) keyed on each TARGET
    // object's owner + private zone — never the controller's visibility.
    if let WaitingFor::LoopShortcut {
        proposer,
        predicted_winner,
        ref certificate,
        ref schema,
        ref declaration,
        counted_take,
        period: _,
    } = state.waiting_for
    {
        let (schema, declaration) = if can_view_private_for_player(proposer) {
            (schema.clone(), declaration.clone())
        } else {
            use crate::analysis::decision_template::{
                DecisionPoint, DecisionPointKind, ShortcutDecisionSchema,
            };
            use crate::types::ability::TargetRef;
            let points: Vec<DecisionPoint> = schema
                .points
                .iter()
                .map(|point| {
                    let kind = match &point.kind {
                        DecisionPointKind::Targets {
                            legal_targets,
                            min_targets,
                            max_targets,
                            ordered,
                        } => DecisionPointKind::Targets {
                            legal_targets: legal_targets
                                .iter()
                                .filter(|t| match t {
                                    TargetRef::Object(id) => !target_hidden(*id),
                                    TargetRef::Player(_) => true,
                                })
                                .cloned()
                                .collect(),
                            min_targets: *min_targets,
                            max_targets: *max_targets,
                            ordered: *ordered,
                        },
                        DecisionPointKind::ConvokeTaps { tappable } => {
                            DecisionPointKind::ConvokeTaps {
                                tappable: tappable.clone(),
                            }
                        }
                        DecisionPointKind::Mode {
                            available_modes,
                            min_modes,
                            max_modes,
                            allow_repeats,
                        } => DecisionPointKind::Mode {
                            available_modes: available_modes.clone(),
                            min_modes: *min_modes,
                            max_modes: *max_modes,
                            allow_repeats: *allow_repeats,
                        },
                        DecisionPointKind::MayChoice => DecisionPointKind::MayChoice,
                        DecisionPointKind::UnlessBreak => DecisionPointKind::UnlessBreak,
                        // CR 608.2d: a fixed mana color is public (not hidden info) — clone through.
                        DecisionPointKind::ManaColor { color } => {
                            DecisionPointKind::ManaColor { color: *color }
                        }
                        DecisionPointKind::Order { pos, positions } => DecisionPointKind::Order {
                            pos: *pos,
                            positions: *positions,
                        },
                        DecisionPointKind::CleanupDiscard => DecisionPointKind::CleanupDiscard,
                    };
                    DecisionPoint {
                        slot: point.slot.clone(),
                        kind,
                    }
                })
                .collect();
            // CR 702.51a: recompute the convoke count from the redacted points so the invariant
            // "count == sum of this schema's tappable lengths" holds after visibility filtering
            // (ConvokeTaps are public battlefield objects and are not redacted, so this equals
            // the pre-filter count today; recomputing keeps it correct if that ever changes).
            let convoke_tappable_count = points
                .iter()
                .filter_map(|p| match &p.kind {
                    DecisionPointKind::ConvokeTaps { tappable } => Some(tappable.len()),
                    _ => None,
                })
                .sum();
            // CR 733.2b, ALL-OR-NOTHING: one pin naming an object this viewer may not see drops
            // the entire declaration. The predicate itself is `pins_name_hidden_source` (this
            // file), the single authority shared with the `RespondToShortcut` projection below,
            // which receives this very template verbatim one state transition later.
            let keep_visible =
                |template: &Option<crate::analysis::decision_template::DecisionTemplate>| {
                    template.clone().filter(|template| {
                        !pins_name_hidden_source(
                            &template.decisions,
                            &target_hidden,
                            PinCarrier::OfferWithSchema,
                        )
                    })
                };
            let declaration = keep_visible(declaration);
            (
                ShortcutDecisionSchema {
                    // The suggestion is a declaration like the one above, under the same rule.
                    suggested_declaration: keep_visible(&schema.suggested_declaration),
                    // Public: a published slot and the seat a trigger already on the stack targets.
                    leading_aims: schema.leading_aims.clone(),
                    iteration_count: schema.iteration_count.clone(),
                    // CR 733.2a: BOTH published answers are derived from PUBLIC board state
                    // (life, poison, library sizes over the living players) and the engine's own
                    // budget, so the pair carries through the per-viewer projection unredacted —
                    // only hidden-info legal targets are rewritten above.
                    repetition_bound: schema.repetition_bound,
                    deliverable_capacity: schema.deliverable_capacity,
                    // Whether that capacity was measured is a fact about the engine's own
                    // derivation, public for the same reason.
                    headroom: schema.headroom,
                    points,
                    convoke_tappable_count,
                },
                declaration,
            )
        };
        // CR 733.2a: a confirmed period is the engine's own replay script, so no viewer receives it.
        filtered.waiting_for = WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            // CR 733.2a: the repetition's statement reaches a viewer only through its bounded
            // interaction field.
            certificate: crate::analysis::loop_check::LoopCertificate {
                period_objects: Default::default(),
                ..certificate.clone()
            },
            declaration,
            counted_take,
            period: Default::default(),
            schema,
        };
    }

    // CR 733.2b: the RESPONDER-facing copy of the very declaration redacted above.
    // `game::engine::handle_declare_shortcut` moves the proposer's template verbatim onto
    // `ShortcutProposal.template` and installs it here, so without this arm every identity the
    // `LoopShortcut` block drops is public to every responder and spectator one transition later.
    // Same authority, same all-or-nothing: the template is dropped whole, never trimmed.
    //
    // Guarded on the PROPOSER's private access (`proposal.proposer`), not on the responder
    // (`player`), because the offer's declaration is the proposer's hidden information and every
    // seat but theirs — the current responder, the queued ones, and spectators — receives this
    // same projection.
    //
    // The declaration the offer published rides the same proposal carrying the pin vector the
    // `LoopShortcut` block redacts, so it takes the same guard and the same predicate, each field
    // asked about its own pins.
    if let WaitingFor::RespondToShortcut { proposal, .. } = &mut filtered.waiting_for {
        if !can_view_private_for_player(proposal.proposer) {
            let names_hidden =
                |template: Option<&crate::analysis::decision_template::DecisionTemplate>| {
                    template.is_some_and(|t| {
                        pins_name_hidden_source(&t.decisions, &target_hidden, PinCarrier::PinsOnly)
                    })
                };
            if names_hidden(proposal.template.as_ref()) {
                proposal.template = None;
            }
            if names_hidden(proposal.published_declaration.as_ref()) {
                proposal.published_declaration = None;
            }
        }
    }

    // CR 733.2a: the proposal carries the offer's confirmed period, which no viewer receives.
    if let WaitingFor::RespondToShortcut { proposal, .. } = &mut filtered.waiting_for {
        proposal.period = Default::default();
    }

    if let WaitingFor::DigChoice {
        mode,
        player,
        library_owner,
        ref cards,
        keep_count,
        public_keep_count,
        up_to,
        ref selectable_cards,
        kept_destination,
        rest_destination,
        rest_remainder,
        rest_split_top_count,
        rest_order,
        source_id,
        enter_tapped,
        enters_attacking,
        ref enter_with_counters,
        ref second_keep,
        ref prior_kept,
        ref constraint,
        explore_completion,
        entry_withheld: _,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            // CR 701.20a + CR 701.20e: a pile every card of which was
            // revealed to every seat projects with eligibility lengths
            // intact (public knowledge); a private pile projects the full
            // pile with the carried public count, so the projection's shape
            // cannot encode private-pile eligibility. The `.all()` is the
            // fail-closed choice: a mixed pile projects private, and the
            // vacuous-true empty pile leaks nothing since all lengths are 0
            // either way.
            let pile_public = cards
                .iter()
                .all(|id| revealed_to_every_seat(state, &state.revealed_cards, *id));
            if pile_public {
                filtered.waiting_for = WaitingFor::DigChoice {
                    mode,
                    player,
                    library_owner,
                    cards: cards.iter().map(|_| ObjectId(0)).collect(),
                    keep_count,
                    public_keep_count,
                    up_to,
                    selectable_cards: selectable_cards.iter().map(|_| ObjectId(0)).collect(),
                    kept_destination,
                    rest_destination,
                    rest_remainder,
                    // The split SIZE is public (it is printed on the card); only
                    // the identities of the cards are private, and those are
                    // blanked above.
                    rest_split_top_count,
                    rest_order,
                    source_id,
                    enter_tapped,
                    enters_attacking,
                    // Counters carry no card identities; the count is printed.
                    enter_with_counters: enter_with_counters.clone(),
                    // Blank the second keep's card identities like the first's.
                    second_keep: second_keep.as_ref().map(|pending| {
                        Box::new(DigSecondKeepPrompt {
                            selectable_cards: pending
                                .selectable_cards
                                .iter()
                                .map(|_| ObjectId(0))
                                .collect(),
                            prior_kept: pending.prior_kept.iter().map(|_| ObjectId(0)).collect(),
                            ..(**pending).clone()
                        })
                    }),
                    prior_kept: prior_kept.iter().map(|_| ObjectId(0)).collect(),
                    // The budget is printed on the card (public); it names no card.
                    constraint: constraint.clone(),
                    // CR 701.44a: an incarnation ref and the publicly revealed
                    // branch, no characteristics; `source_id` above is copied
                    // the same way.
                    explore_completion,
                    // This projection blanks every pile id, so the withheld ids go too.
                    entry_withheld: None,
                };
            } else {
                // CR 701.20e + CR 608.2h: private pile — every other viewer
                // sees a pile of the right SIZE with no identities, and the
                // carried public keep count instead of the authoritative
                // eligibility-derived count. The pending second keep's
                // existence is printed but its contents are secret, so the
                // payload is stripped wholesale. CR 400.2 + CR 402.3: the
                // settled `prior_kept` length stays public (kept-to-hand
                // counts are countable; kept-to-public-zone contents are
                // visible) with identities blanked. A saved prompt from before
                // the carried count existed shows the public pile size: its
                // `keep_count` can encode how many hidden cards match.
                filtered.waiting_for = WaitingFor::DigChoice {
                    mode,
                    player,
                    library_owner,
                    cards: cards.iter().map(|_| ObjectId(0)).collect(),
                    keep_count: public_keep_count.unwrap_or(cards.len()),
                    public_keep_count,
                    up_to,
                    selectable_cards: cards.iter().map(|_| ObjectId(0)).collect(),
                    kept_destination,
                    rest_destination,
                    rest_remainder,
                    // The split SIZE is public (it is printed on the card); only
                    // the identities of the cards are private, and those are
                    // blanked above.
                    rest_split_top_count,
                    rest_order,
                    source_id,
                    enter_tapped,
                    enters_attacking,
                    // Counters carry no card identities; the count is printed.
                    enter_with_counters: enter_with_counters.clone(),
                    second_keep: None,
                    prior_kept: prior_kept.iter().map(|_| ObjectId(0)).collect(),
                    // The budget is printed on the card (public); it names no card.
                    constraint: constraint.clone(),
                    // CR 701.44a: an incarnation ref and the publicly revealed
                    // branch, no characteristics; `source_id` above is copied
                    // the same way.
                    explore_completion,
                    // CR 701.20e: which cards the entry check withheld is the chooser's alone.
                    entry_withheld: None,
                };
            }
        }
    }

    // CR 701.20e + CR 701.20b: the remainder being split is still face down in
    // the library and was shown only to the splitting player, so every other
    // viewer sees a pile of the right SIZE with no identities. The carried
    // `completion` is engine-internal bookkeeping (it holds the dig's deferred
    // tail, including the same private object ids) and is stripped for EVERY
    // viewer, the splitting player included — no client has any use for it.
    if let WaitingFor::DigRestSplitChoice {
        player,
        library_owner,
        ref cards,
        top_count,
        bottom_count: _,
        scope,
        source_id,
        completion: _,
    } = state.waiting_for
    {
        // `player` is the prompt's acting authority in every scope (the chooser
        // for a partition prompt, the library's owner for a CR 401.4
        // arrangement prompt), so it is the one viewer who needs the real ID
        // LIST: the response is a full permutation of it, and a redacted list
        // of `ObjectId(0)` placeholders cannot name the cards it reorders.
        //
        // Carrying the ids is NOT carrying the faces, and the two must not be
        // conflated (CR 401.2 prohibits looking and reordering separately;
        // CR 401.4 lifts only the reordering half). Whether this player may see
        // what is PRINTED on each of these cards is decided independently, by
        // the look permissions the dig recorded — see the `dig_visible` comment
        // above. An `OrderOnly` owner who never looked arranges blind: real
        // ids, `Hidden Card` faces.
        //
        let projected_cards = if can_view_private_for_player(player) {
            let mut cards = cards.clone();
            // CR 401.2 + CR 404.3: the graveyard permutation covers the
            // approved arrivals without disclosing their source library order.
            if super::zone_pipeline::offered_graveyard_arrangement(state).is_some() {
                cards.sort_by_key(|id| (state.objects.get(id).map(|card| card.name.as_str()), *id));
            }
            cards
        } else {
            cards.iter().map(|_| ObjectId(0)).collect()
        };
        // Re-derived through the constructor so `bottom_count` cannot drift
        // from the redacted `cards` list.
        filtered.waiting_for = WaitingFor::new_dig_rest_split(
            player,
            library_owner,
            projected_cards,
            top_count,
            scope,
            source_id,
            None,
        );
    }

    // CR 701.20e: the private-look ledger names exactly which library cards the
    // looker saw; a viewer without the looker's private access must not learn
    // those ids (the `DigSource::PriorLook` window stays open across the
    // `OptionalEffectChoice` and `DigBottomOrder` prompts).
    if !state
        .private_look_player
        .is_some_and(can_view_private_for_player)
    {
        filtered.private_look_ids.clear();
    }
    if let Some(frame) = &state.private_library_piles {
        // CR 401.2 + CR 701.20e: Preserve counts. A committed partition
        // carries the audience that actually observed it when it was made.
        let hide_ids = |ids: &mut im::Vector<ObjectId>| {
            *ids = ids.iter().map(|_| ObjectId(0)).collect();
        };
        match &mut filtered.waiting_for {
            WaitingFor::SeparatePilesPartition { eligible, .. }
                if frame
                    .look
                    .as_ref()
                    .is_none_or(|look| !can_view_private_for_player(look.looker)) =>
            {
                hide_ids(eligible);
            }
            WaitingFor::SeparatePilesChoice { current, .. }
                if viewer.is_none_or(|viewer| {
                    frame.partition_audience.as_ref().map_or_else(
                        || frame.look.as_ref().is_none_or(|look| look.looker != viewer),
                        |audience| !audience.contains(&viewer),
                    )
                }) =>
            {
                hide_ids(&mut current.pile_a);
                hide_ids(&mut current.pile_b);
            }
            _ => {}
        }
    }
    filtered.private_library_piles = None;
    filtered.unindexed_library_pile_reveals.clear();

    // CR 701.20e: the looked-at cards are known only to the looking player, so
    // every other viewer gets placeholder ids (same shape as `ScryChoice`).
    if let WaitingFor::DigBottomOrder {
        player,
        source_id,
        ref cards,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::DigBottomOrder {
                player,
                source_id,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
            };
        }
    }

    // CR 701.20e + CR 724.4: only the chooser's private-view audience sees the cards.
    if let WaitingFor::LibraryTopArrangement { chooser, sets } = &mut filtered.waiting_for {
        if !can_view_private_for_player(*chooser) {
            for set in sets {
                set.cards.fill(ObjectId(0));
            }
        }
    }

    if let WaitingFor::ScryChoice {
        player, ref cards, ..
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::ScryChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
            };
        }
    }

    // CR 701.25a: the surveilled cards are shown only to the surveilling
    // player. Redact the id array for every other viewer, mirroring the
    // `ScryChoice` block above — otherwise an opponent learns exactly which
    // object ids sit on top of that library.
    if let WaitingFor::SurveilChoice {
        player, ref cards, ..
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::SurveilChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
            };
        }
    }

    if let WaitingFor::LearnChoice {
        player,
        ref hand_cards,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::LearnChoice {
                player,
                hand_cards: hand_cards.iter().map(|_| ObjectId(0)).collect(),
            };
        }
    }

    // CR 701.31b + CR 311.2: planar deck cards are face down. The deck's order is put in
    // canonical form below, and the ids listed here would undo that.
    if let WaitingFor::ArrangePlanarDeckTopChoice {
        player,
        ref cards,
        keep_on_top,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::ArrangePlanarDeckTopChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
                keep_on_top,
            };
        }
    }

    // CR 701.20a + CR 400.2: a `RevealChoice` lists the matching cards of the
    // chooser's HIDDEN hand, so its membership and count are private to the
    // chooser. For any viewer without private access to that hand the payload
    // (candidate list and the pending mana-ability carrier) is cleared
    // unconditionally — never conditioned on which eligible cards happen to be
    // visible — so the projection's shape cannot encode private eligibility.
    if let WaitingFor::RevealChoice {
        player,
        cards,
        pending_mana_ability,
        ..
    } = &mut filtered.waiting_for
    {
        let candidates_hidden =
            viewer.is_none_or(|v| !viewer_has_private_access_to_player(state, v, *player));
        if candidates_hidden {
            cards.clear();
            *pending_mana_ability = None;
        }
    }

    // CR 402.3 + CR 400.2: "discard a nonland card" lists the matching cards of a hidden
    // hand, so the list's length says how many match. Never conditioned on whether the
    // discard has a filter: that difference would itself be visible.
    if let WaitingFor::DiscardChoice { player, cards, .. } = &mut filtered.waiting_for {
        if !can_view_private_for_player(*player) {
            cards.clear();
        }
    }

    // CR 402.3 + CR 400.2: only payable branches are offered, so a listed discard
    // describes the hidden hand. Never conditioned on which branches are listed.
    match &mut filtered.waiting_for {
        WaitingFor::ResolutionOptionalPaymentChoice { player, costs, .. }
            if !can_view_private_for_player(*player) =>
        {
            costs.clear();
        }
        WaitingFor::ActivationCostOneOfChoice { player, costs, .. }
            if !can_view_private_for_player(*player) =>
        {
            costs.clear();
        }
        _ => {}
    }

    // CR 402.3 + CR 400.2: other players may count the cards in a hand but not look
    // at them. The unchosen X bound of a cast in progress is computed from the
    // payer's PRIVATE hand (a reveal-for-mana source such as Metalworker contributes
    // capacity per revealable card), and the per-X payment previews are derived from
    // the same planner, so both are private to the payer. Any other viewer receives
    // the redacted form — the bound collapses to the floor and no previews — never
    // conditioned on what the hand holds, so the projection cannot encode it.
    if let WaitingFor::ChooseXValue {
        player,
        min,
        max,
        x_cost_previews,
        ..
    } = &mut filtered.waiting_for
    {
        let bound_hidden =
            viewer.is_none_or(|v| !viewer_has_private_access_to_player(state, v, *player));
        if bound_hidden {
            *max = *min;
            x_cost_previews.clear();
        }
    }

    // CR 701.38 secret ballot (Truth or Consequences): withhold the running
    // tallies and ballots from EVERY viewer until the simultaneous reveal, so
    // neither later voters nor opponents can infer earlier secret votes. The
    // acting voter still sees their own `options`/`option_labels`. After
    // `VoteResolved` fires the public tally lives in the event log, so there is
    // no residual state leak.
    //
    // NOTE (D6 limitation): this scrubs the per-viewer snapshot only. The local
    // WASM AI computes over the unfiltered thread-local state and can therefore
    // read a human's earlier secret ballot — an accepted hidden-information gap
    // (the AI already sees full hidden state for its own search). Multiplayer
    // human↔human secrecy IS enforced here.
    if let WaitingFor::VoteChoice {
        player,
        remaining_votes,
        ref options,
        ref option_labels,
        ref remaining_voters,
        ref tallies,
        ref per_choice_effect,
        controller,
        source_id,
        actor,
        tally_mode,
        ref candidate_objects,
        ref outcome_template,
        visibility,
        ref chain_root_targets,
        voter_scope,
        ref candidate_filter,
        ref withdrawn_candidates,
        ballots: _,
    } = state.waiting_for
    {
        if visibility == crate::types::ability::VoteVisibility::Secret {
            filtered.waiting_for = WaitingFor::VoteChoice {
                player,
                remaining_votes,
                options: options.clone(),
                option_labels: option_labels.clone(),
                remaining_voters: remaining_voters.clone(),
                tallies: vec![0; tallies.len()],
                ballots: crate::im::Vector::new(),
                per_choice_effect: per_choice_effect.clone(),
                controller,
                source_id,
                actor,
                tally_mode,
                candidate_objects: candidate_objects.clone(),
                outcome_template: outcome_template.clone(),
                visibility,
                chain_root_targets: chain_root_targets.clone(),
                voter_scope,
                candidate_filter: candidate_filter.clone(),
                withdrawn_candidates: withdrawn_candidates.clone(),
            };
        }
    }

    let can_view_scoped_search_private = |searcher: PlayerId| {
        state.active_library_searches.get(&searcher).map_or_else(
            || can_view_private_for_player(searcher),
            |search| viewer.is_some_and(|viewer| search.learned_audience().contains(&viewer)),
        )
    };
    if let WaitingFor::SearchChoice {
        player,
        library_owner,
        ref cards,
        count,
        reveal,
        up_to,
        allows_partial_find,
        ref constraint,
        ref split,
        ordering_hint,
    } = state.waiting_for
    {
        let scoped = state
            .pending_scoped_library_search
            .as_ref()
            .is_some_and(|pending| {
                matches!(
                    pending.phase,
                    crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
                        current_player: Some(searcher), ..
                    } if searcher == player
                )
            });
        let can_view = if scoped {
            can_view_scoped_search_private(player)
        } else {
            can_view_private_for_player(player)
        };
        if !can_view {
            filtered.waiting_for = WaitingFor::SearchChoice {
                player,
                library_owner,
                cards: if scoped {
                    Vec::new()
                } else {
                    cards.iter().map(|_| ObjectId(0)).collect()
                },
                count: if scoped { 0 } else { count },
                reveal,
                up_to,
                allows_partial_find,
                constraint: constraint.clone(),
                ordering_hint,
                split: split.clone(),
            };
        }
    }

    // Digital-only Alchemy spellbook draft (no CR entry): a draft's offer is a
    // private random sample shown only to the drafting player, so other viewers
    // see the prompt without its options.
    if let WaitingFor::SpellbookDraft {
        player,
        source_id,
        destination,
        tapped,
        ..
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::SpellbookDraft {
                player,
                source_id,
                options: Vec::new(),
                destination,
                tapped,
            };
        }
    }

    // CR 401.2 + CR 701.23b: Keep exact candidate and selection counts private
    // until the simultaneous search batch delivers. Retain progress markers
    // so the projected continuation still satisfies its wire invariants.
    if let Some(pending) = filtered.pending_scoped_library_search.as_mut() {
        if let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
            prepared_choices,
            selections,
            frozen_dispositions,
            pending_reveals,
            ..
        } = &mut pending.phase
        {
            for choice in prepared_choices {
                if !can_view_scoped_search_private(choice.player) {
                    choice.candidates.clear();
                    if let Some(offered_count) = &mut choice.offered_count {
                        *offered_count = 0;
                    }
                    if let Some(announced) = &mut choice.announced_selection {
                        announced.clear();
                    }
                }
            }
            for (selector, selected) in selections {
                if !can_view_scoped_search_private(*selector) {
                    selected.clear();
                }
            }
            pending_reveals.retain(|(selector, _)| can_view_scoped_search_private(*selector));
            frozen_dispositions.retain(|entry| can_view_scoped_search_private(entry.searcher));
        } else if let crate::types::game_state::ScopedLibrarySearchPhase::Delivering {
            placement: Some(placement),
            ..
        } = &mut pending.phase
        {
            placement
                .survivors
                .retain(|(searcher, _)| can_view_scoped_search_private(*searcher));
        }
    }
    // CR 101.4 + CR 701.20a: player-scoped hand-reveal selections remain
    // private until the APNAP carrier settles. Preserve the participant rows
    // for protocol shape, but remove each selection's hidden identities and
    // cardinality from viewers without access to that player's hand.
    if let Some(pending) = filtered.pending_player_scope_reveal.as_mut() {
        for (player, selected) in &mut pending.selections {
            if !can_view_private_for_player(*player) {
                selected.clear();
            }
        }
    }
    if let Some(batch) = filtered.pending_search_found_batch.as_mut() {
        if !can_view_private_for_player(batch.searcher) {
            for identity in batch
                .remaining
                .iter_mut()
                .chain(batch.survivors.iter_mut())
                .chain(batch.current.iter_mut())
            {
                identity.object_id = ObjectId(0);
            }
        }
    }
    // CR 400.2 + CR 724.4: A nested zone-change replacement can park the
    // currently found hidden-library card in the batch completion sidecar.
    // Apply the same searcher/private-access boundary as the owning
    // `PendingSearchFoundBatch`; filtering mutates only this viewer copy.
    if state
        .pending_search_found_batch
        .as_ref()
        .is_some_and(|batch| !can_view_private_for_player(batch.searcher))
    {
        if let Some(crate::types::game_state::PendingBatchDeliveries {
            completion:
                Some(crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery {
                    object_id,
                    ..
                }),
            ..
        }) = filtered.active_batch_delivery_mut()
        {
            *object_id = ObjectId(0);
        }
    }
    // CR 400.2 + CR 701.23a + CR 701.23i: Search delivery completions can carry an
    // undelivered hidden-zone suffix across a replacement pause. Scrub both
    // the generic batch tail and the typed search-specific continuation unless
    // this viewer may inspect every searcher's private choice.
    if let Some(pending) = filtered.active_batch_delivery_mut() {
        if let Some(
            crate::types::game_state::BatchCompletion::SearchPartitionPrimaryDelivered {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                        hidden_search_audiences,
                        ..
                    },
                ..
            }
            | crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                        hidden_search_audiences,
                        ..
                    },
            },
        ) = pending.completion.as_mut()
        {
            hidden_search_audiences.clear();
        }
        match pending.completion.as_mut() {
            Some(crate::types::game_state::BatchCompletion::SearchPartitionPrimaryDelivered {
                rest_ids,
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                        searcher,
                        hidden_search_audiences,
                        ..
                    },
                ..
            }) if !can_view_private_for_player(*searcher) => {
                hidden_search_audiences.clear();
                pending.remaining.fill(ObjectId(0));
                pending.attempted.fill(ObjectId(0));
                for request in &mut pending.requests {
                    request.object_id = ObjectId(0);
                }
                rest_ids.fill(ObjectId(0));
            }
            Some(crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                        searcher,
                        hidden_search_audiences,
                        ..
                    },
            }) if !can_view_private_for_player(*searcher) => {
                hidden_search_audiences.clear();
                pending.remaining.fill(ObjectId(0));
                pending.attempted.fill(ObjectId(0));
                for request in &mut pending.requests {
                    request.object_id = ObjectId(0);
                }
            }
            Some(crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume:
                    crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
                        search_keys,
                        grants,
                        ..
                    },
            }) if !search_keys
                .iter()
                .all(|searcher| can_view_private_for_player(*searcher)) =>
            {
                pending.remaining.fill(ObjectId(0));
                pending.attempted.fill(ObjectId(0));
                for request in &mut pending.requests {
                    request.object_id = ObjectId(0);
                }
                for (identity, _) in grants {
                    identity.object_id = ObjectId(0);
                }
            }
            _ => {}
        }
    }

    // CR 701.23a: The cultivate-class partition pick exposes the found set only
    // to the searcher; opponents see opaque ids (mirrors SearchChoice above).
    if let WaitingFor::SearchPartitionChoice {
        player,
        ref cards,
        primary_destination,
        primary_count,
        primary_enter_tapped,
        rest_destination,
        source_id,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::SearchPartitionChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
                primary_destination,
                primary_count,
                primary_enter_tapped,
                rest_destination,
                source_id,
            };
        }
    }

    if let WaitingFor::OutsideGameChoice {
        player,
        source_id,
        ref choices,
        count,
        reveal,
        up_to,
        destination,
        ref constraint,
        stage,
        selection_mode,
    } = state.waiting_for
    {
        // CR 724.4 + CR 406.3 + CR 701.20a + CR 400.11a: Information about cards
        // outside the game is visible only to that player, NOT to a turn
        // controller (Mindslaver / Emrakul). Stage 2 (`ChooseRevealedSubset`)
        // shows only cards already publicly revealed at Stage 1, so visibility
        // filtering must NOT redact them. On Stage 1 and `Direct`, a turn
        // controller with private access still sees in-game public sources
        // (`FaceUpExile`) and already-revealed `BoosterPack` entries while all
        // private outside-game pools (`Sideboard`, `LimitedBasicLand`,
        // `Companion`) stay hidden; unrelated viewers/spectators see nothing.
        if !stage.choices_are_public() && viewer != Some(player) {
            let (visible_choices, visible_count) = if viewer
                .is_some_and(|v| viewer_has_private_access_to_player(state, v, player))
            {
                let retained: Vec<_> = choices
                    .iter()
                    .filter(|entry| source_accessible_to_turn_controller(&entry.source))
                    .cloned()
                    .collect();
                let retained_total: usize = retained.iter().map(|entry| entry.count as usize).sum();
                let clamped_count = if retained.is_empty() {
                    0
                } else {
                    count.min(retained_total)
                };
                (retained, clamped_count)
            } else {
                (Vec::new(), 0)
            };
            filtered.waiting_for = WaitingFor::OutsideGameChoice {
                player,
                source_id,
                choices: visible_choices,
                count: visible_count,
                reveal,
                up_to,
                destination,
                constraint: constraint.clone(),
                stage,
                selection_mode,
            };
        }
    }

    if let WaitingFor::ChooseFromZoneChoice {
        ref prior_choices,
        player,
        ref cards,
        count,
        up_to,
        ref constraint,
        source_id,
        reciprocal_role,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::ChooseFromZoneChoice {
                prior_choices: prior_choices.clone(),
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
                count,
                up_to,
                constraint: constraint.clone(),
                source_id,
                reciprocal_role,
            };
        }
    }

    // CR 400.2 + CR 402.3: a revealed hand/library card is still in a hidden
    // zone. Publishing its membership in a staged selection leaks the choice,
    // independently of whether the viewer already knows its identity.
    // Sibling ReplacementChoice also scrubs private-zone sources above: a
    // self-replacement source can be the selected member itself.
    // Cleanup's team-order NamedChoice carries only seat ids. Held decisions,
    // staged batch members and cleanup picks live in server-only cursors cleared
    // above. Public-zone order populations still use the identity visibility gate.
    if let WaitingFor::ReplacementDecisionOrder {
        player,
        ref objects,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::ReplacementDecisionOrder {
                player,
                objects: objects
                    .iter()
                    .copied()
                    .filter(|id| {
                        !state.objects.get(id).is_some_and(|object| {
                            matches!(object.zone, Zone::Hand | Zone::Library)
                                && !can_view_private_for_player(object.owner)
                        }) && interaction_object_identity_is_visible(&filtered, *id)
                    })
                    .collect(),
            };
        }
    }

    // CR 400.2 + CR 701.4a: A pending `BeholdChoice` carries the choosing player's
    // mixed-zone candidate set (battlefield-you-control ∪ HAND). The hand leg is a
    // hidden zone — exposing the raw candidate ids to an opponent would leak which
    // of the controller's hand cards are matching (e.g. which Dragons) BEFORE they
    // choose. Redact the candidate list to opaque placeholders for viewers who
    // cannot see the controller's private zones. The post-choice reveal of the
    // single chosen card flows through the separate `CardsRevealed` pipeline.
    if let WaitingFor::BeholdChoice {
        player,
        ref choices,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::BeholdChoice {
                player,
                choices: choices.iter().map(|_| ObjectId(0)).collect(),
            };
        }
    }

    // CR 400.2: Hand is a hidden zone. `FreeCastWindow` (Invoke Calamity) is the
    // first `CastOffer` kind whose `candidates` reference cards in the
    // controller's HAND (as well as the public graveyard). Exposing the raw
    // candidate ids to an opponent would leak which of the controller's hand
    // cards are eligible instant/sorcery spells within the MV budget. Redact the
    // candidate list to opaque placeholders for viewers who cannot see the
    // controller's private zones — `remaining_casts`, `remaining_mv_budget`, and
    // the rider stay public (CR 601.2 + CR 400.2 — the stack is a public zone).
    if let WaitingFor::CastOffer {
        player,
        kind:
            CastOfferKind::FreeCastWindow {
                ref candidates,
                remaining_casts,
                remaining_mv_budget,
                ref face_policy,
                ref zones,
                ref graveyard_replacement,
                ref enters_with_modifications,
                ref member_pool,
            },
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::CastOffer {
                player,
                kind: CastOfferKind::FreeCastWindow {
                    candidates: candidates.iter().map(|_| ObjectId(0)).collect(),
                    remaining_casts,
                    remaining_mv_budget,
                    face_policy: face_policy.clone(),
                    zones: zones.clone(),
                    graveyard_replacement: graveyard_replacement.clone(),
                    // CR 608.2c: the gains-modifications rider is public (the
                    // resolving grant is public, CR 601.2 + CR 400.2) — pass it
                    // through unredacted, exactly like the destination rider.
                    enters_with_modifications: enters_with_modifications.clone(),
                    // CR 400.2: the member pool can reference the same private
                    // candidates (a hand/graveyard window would leak eligible
                    // ids through it); redact it to placeholders exactly like
                    // `candidates`. For Plargg's exile batch the ids are
                    // public-zone cards, but the redaction is uniform — the
                    // opponent-facing view never needs the pool.
                    member_pool: member_pool.iter().map(|_| ObjectId(0)).collect(),
                },
            };
        }
    }

    // CR 400.2: Library and hand are hidden zones — opponents cannot see the
    // identities of cards there. The eligible-cards list for an alternative or
    // additional exile-from-hand cost (Force of Will and the rest of the
    // pitch-spell family) would leak hand contents to opponents (e.g.
    // `cards.len()` reveals the count of blue cards in the caster's hand minus
    // one). Redact `cards` to opaque placeholders for viewers who cannot see
    // the caster's hand. `count` and `pending_cast` are public (CR 601.2 +
    // CR 400.2 — the spell on the stack is public information).
    // The graveyard variant of `ExileForCost` is intentionally NOT redacted
    // because the graveyard is a public zone (CR 400.2).
    // CR 400.2: Hand and library are hidden zones. The eligible-objects list
    // for a `PayCost` choice can leak hidden-zone contents to opponents
    // (e.g. the count of blue cards in the caster's hand). Redact the
    // `choices` for viewers who cannot see the caster's private zones; `count`
    // and `resume` stay public (CR 601.2 + CR 400.2 — the spell on the stack is
    // public information). Public-zone choices (graveyard / battlefield) and
    // public-zone exile costs are intentionally NOT redacted.
    if let WaitingFor::PayCost {
        player,
        ref kind,
        ref choices,
        count,
        min_count,
        ref resume,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            // CR 400.2: redacted `choices` for the viewer, computed per `kind`.
            let redacted: Option<Vec<ObjectId>> = match kind {
                // CR 400.2: Reveal / Discard candidate sets leak private hand contents
                // (e.g. which cards match a required color or type, and how many matching
                // cards are in hand). Drop candidate IDs and candidate set cardinality entirely
                // for viewers without private access, preserving public required count metadata.
                PayCostKind::Reveal { .. }
                | PayCostKind::Discard
                | PayCostKind::PutIntoLibrary {
                    zone: ExileCostSourceZone::Hand,
                    ..
                } => Some(vec![]),
                // CR 400.2: cards chosen from a graveyard are public.
                PayCostKind::PutIntoLibrary {
                    zone: ExileCostSourceZone::Graveyard,
                    ..
                } => None,
                // Hand-pitch exile cost (Force of Will family): hand is hidden,
                // so opaque every choice. Graveyard exile is public — no redaction.
                PayCostKind::ExileFromZone {
                    zone: ExileCostSourceZone::Hand,
                } => Some(choices.iter().map(|_| ObjectId(0)).collect()),
                // Mana-ability exile cost: hidden only for hand/library zones.
                PayCostKind::ExileFromManaZone {
                    zone: Zone::Hand | Zone::Library,
                } => Some(vec![ObjectId(0); count]),
                // Behold from hand: drop the hand-card choices entirely (only
                // battlefield permanents remain visible to opponents).
                PayCostKind::Behold { .. } => Some(
                    choices
                        .iter()
                        .filter_map(|id| {
                            state
                                .objects
                                .get(id)
                                .filter(|obj| obj.zone == Zone::Hand)
                                .is_none()
                                .then_some(*id)
                        })
                        .collect(),
                ),
                // CR 400.2: Other PayCost kinds reveal only public-zone choices
                // and need no redaction. `ExilePermanent` (battlefield exile-cost,
                // Food Chain class) draws exclusively from the battlefield, a
                // public zone, so its choices fall through here unredacted.
                _ => None,
            };
            if let Some(redacted_choices) = redacted {
                filtered.waiting_for = WaitingFor::PayCost {
                    player,
                    kind: kind.clone(),
                    choices: redacted_choices,
                    count,
                    min_count,
                    resume: resume.clone(),
                };
            }
        }
    }

    // CR 400.2: the candidate hand cards are hidden information; only the
    // choosing player (or an authorized viewer) receives them. Applies to every
    // WardDiscardChoice, ward included.
    if let WaitingFor::WardDiscardChoice {
        player,
        cards,
        trigger_event,
        ..
    } = &mut filtered.waiting_for
    {
        // Only the rules engine resumes the instruction using its original cause.
        *trigger_event = None;
        if !can_view_private_for_player(*player) {
            cards.clear();
        }
    }

    // CR 400.2: Hand and library are hidden zones. The `options` on a
    // `CostTypeChoice` (Celestial Reunion's pre-cost "choose a creature type")
    // is the set of creature types the caster can actually pay for — computed by
    // `feasible_behold_creature_types` over beholdable cards, which INCLUDE the
    // caster's hand. Serialized in full, it leaks private hand contents to
    // opponents (e.g. offering "Goblin" reveals a Goblin is beholdable from hand)
    // before the behold selection is even made. Redact `options` to empty for
    // viewers who cannot see the caster's private zones; `choice_type` and
    // `pending_cast` are public (CR 400.2 — the stack is a public zone), and the
    // acting player still receives the full list to choose from.
    if let WaitingFor::CostTypeChoice {
        player,
        ref choice_type,
        ref options,
        ref pending_cast,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) && !options.is_empty() {
            filtered.waiting_for = WaitingFor::CostTypeChoice {
                player,
                choice_type: choice_type.clone(),
                options: Vec::new(),
                pending_cast: pending_cast.clone(),
            };
        }
    }

    if let WaitingFor::EffectZoneChoice {
        player,
        ref cards,
        ref prior_choices,
        count,
        min_count,
        up_to,
        source_id,
        effect_kind,
        zone,
        destination,
        enter_tapped,
        enter_transformed,
        enters_under_player,
        enters_attacking,
        owner_library,
        track_exiled_by_source,
        face_down_in_exile,
        ref face_down_profile,
        ref with_entry_effect,
        ref enter_with_counters,
        ref conditional_enter_with_counters,
        count_param,
        ref library_position,
        library_shuffle,
        ref mass_library_order,
        is_cost_payment: _,
        enters_modified_if: _,
        ref duration,
        performed_by,
        ref privacy_zones,
        entry_withheld: _,
    } = state.waiting_for
    {
        // A private-zone choice reveals exactly which cards can be selected,
        // including a mass library-order prompt whose members still occupy the
        // battlefield. The placement parameters are public, but the offered
        // ids and their identity/origin provenance are not.
        //
        // CR 402.3: an opponent may count the cards in a hand but may not learn
        // which of them are eligible. A mixed hand/command choice (Next of Kin)
        // would leak that subset through the placeholder count: the opponent can
        // subtract the public command-zone candidates from the number of
        // offered placeholders. For a mixed private/public set, clear the list
        // entirely for non-choosers. A pure Library set keeps one placeholder per
        // eligible card (the existing count-only disclosure); a Hand-scoped set
        // is cleared even when unmixed because the eligible subset's size is
        // hand information CR 402.3 withholds; a pure public set is not
        // redacted at all.
        // CR 402.3: the prompt owns its producer-captured scope; archived
        // prompts that predate the field fall back to the exact paused
        // producer.
        let privacy_scope = privacy_zones
            .clone()
            .or_else(|| state.effect_zone_choice_privacy_scope());
        let scope_private = privacy_scope
            .as_ref()
            .is_some_and(|zones| zones.iter().any(|zone| !zone.is_public()));
        let scope_public = privacy_scope
            .as_ref()
            .is_some_and(|zones| zones.iter().any(|zone| zone.is_public()));
        let has_private_card = cards.iter().any(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| !object.zone.is_public())
        });
        let has_public_card = cards.iter().any(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| object.zone.is_public())
        });
        // The producer's exact scan scope is authoritative. Candidate-zone
        // inspection remains only as a fallback for prompts restored from
        // saves that predate the scope-carrying producer.
        // Legacy saves carry no producer-captured scope; fall back to the
        // prompt's stored zone plus candidate zones.
        let fallback_private = privacy_scope.is_none() && (!zone.is_public() || has_private_card);
        // CR 401.4: a Library arrangement prompt hides its member ids even when
        // every candidate is currently public; its bounds are public (the
        // batch size), so only the cards are redacted. Keep the base projection
        // for BOTH typed and archived forms; the archived Terminus prompt
        // carries no typed batch but must still hide the ordering ids.
        let library_arrangement = matches!(zone, Zone::Library);
        let _ = mass_library_order;
        let private_scope = scope_private || (fallback_private && !library_arrangement);
        let mixed_private_public = (scope_private && scope_public)
            || (privacy_scope.is_none()
                && fallback_private
                && (has_public_card || zone.is_public()));
        let redact_cards = private_scope || library_arrangement;
        // CR 401.4: an ordering prompt's bounds are the public batch size, so
        // they stay visible even when the producer carried a Library scope
        // (Library is a hidden zone, but the number of cards being ordered is
        // not). Hidden *eligibility* bounds for non-library prompts stay
        // redacted.
        let redact_bounds = private_scope && !library_arrangement;
        if !can_view_private_for_player(player) && redact_cards {
            filtered.waiting_for = WaitingFor::EffectZoneChoice {
                player,
                cards: if library_arrangement {
                    cards.iter().map(|_| ObjectId(0)).collect()
                } else if mixed_private_public || zone == Zone::Hand {
                    Vec::new()
                } else {
                    cards.iter().map(|_| ObjectId(0)).collect()
                },
                prior_choices: prior_choices.clone(),
                count: if redact_bounds { 0 } else { count },
                min_count: if redact_bounds { 0 } else { min_count },
                // Normalize the selection mode too: an empty mixed prompt and
                // a singleton/ordinary private prompt must not differ through
                // `up_to` in the observer envelope.
                up_to: if redact_bounds { true } else { up_to },
                source_id,
                effect_kind,
                zone,
                destination,
                enter_tapped,
                enter_transformed,
                enters_under_player,
                enters_attacking,
                owner_library,
                track_exiled_by_source,
                face_down_in_exile,
                // Face-down entry characteristics are public effect parameters,
                // not private hand info — pass them through the redaction.
                face_down_profile: face_down_profile.clone(),
                // The with-entry effect is the rider's public text, not private
                // hand info — pass it through.
                with_entry_effect: with_entry_effect.clone(),
                enter_with_counters: enter_with_counters.clone(),
                conditional_enter_with_counters: conditional_enter_with_counters.clone(),
                count_param,
                library_position: library_position.clone(),
                library_shuffle,
                mass_library_order: None,
                is_cost_payment: false,
                enters_modified_if: None,
                // The bounded-move duration is a public effect parameter, not
                // private hand info — pass it through the redaction.
                duration: duration.clone(),
                // Who performs the move is public, like the duration.
                performed_by,
                // The prompt keeps its own classification after projection;
                // only the viewer-visible members are replaced.
                privacy_zones: privacy_zones.clone(),
                // CR 402.3: withheld candidates are as private as the offered ones.
                entry_withheld: None,
            };
        }
    }
    if let WaitingFor::DrawnThisTurnTopdeckChoice {
        player,
        ref cards,
        count,
        min_count,
        life_payment,
        source_id,
    } = state.waiting_for
    {
        if !can_view_private_for_player(player) {
            filtered.waiting_for = WaitingFor::DrawnThisTurnTopdeckChoice {
                player,
                cards: cards.iter().map(|_| ObjectId(0)).collect(),
                count,
                min_count,
                life_payment,
                source_id,
            };
        }
    }

    filtered
        .auto_pass
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    filtered
        .phase_stops
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    filtered
        .priority_passing_modes
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    filtered
        .priority_passing_returns
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    // The interruption latch is private to the actor it interrupted.
    filtered
        .priority_passing_interrupted
        .retain(|pid| viewer.is_some_and(|viewer| *pid == viewer));
    filtered
        .loop_keys_held
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    // A reaction-aware Pass turn record is private to its seat and to the
    // player who installed it (a controller, while it controls the seat).
    filtered.pass_turn_shortcuts.retain(|seat, record| {
        viewer.is_some_and(|viewer| *seat == viewer || record.installer == viewer)
    });
    filtered
        .replacement_auto_choices
        .retain(|record| viewer == Some(record.key.player));
    // A replay cursor is internal to the event, not a viewer preference.
    filtered.replacement_auto_choice_tail = None;
    filtered
        .may_trigger_auto_choices
        .retain(|record| viewer.is_some_and(|viewer| record.selector.player() == viewer));
    // CR 724.4: "If information about an object in the game would be visible to the player
    // being controlled, it's visible to both that player and the player controlling them."
    // The pin vector's other carriers already answer "may this viewer see it" with this same
    // predicate (the `LoopShortcut` and `RespondToShortcut` blocks above), so carrier 4 uses
    // it too rather than a strict owner-equality that would deny a controlling player a
    // template they are entitled to. Absent turn control (and absent a latched
    // search-decision authority) this is exactly owner-equality — see
    // `turn_control::authorized_submitter_for_player` for the full arm set.
    filtered
        .decision_templates
        .retain(|t| can_view_private_for_player(t.owner));
    filtered
        .priority_yields
        .retain(|y| viewer.is_some_and(|viewer| y.player == viewer));
    filtered
        .lands_tapped_for_mana
        .retain(|pid, _| viewer.is_some_and(|viewer| *pid == viewer));
    filtered
        .cards_drawn_this_turn
        .retain(|pid, _| can_view_private_for_player(*pid));
    // CR 702.94a + CR 402.3: the queued offer and the first-draw record each name a card in hand.
    filtered
        .pending_miracle_offers
        .retain(|offer| can_view_private_for_player(offer.player));
    filtered
        .first_card_drawn_this_turn
        .retain(|pid, _| can_view_private_for_player(*pid));
    filtered
        .outside_game_cards_brought_in
        .retain(|record| viewer.is_some_and(|viewer| record.player == viewer));

    // CR 601.2 + CR 400.2 + CR 708.5: A spell being cast is on the stack and is public
    // information — caster, targets, chosen X values, and pending mana payment are all
    // visible to opponents. The old behavior of clearing `pending_cast` for non-casters
    // was both rules-incorrect and inconsistent with the inline `pending_cast` fields
    // embedded in `WaitingFor` variants (ChooseXValue, TargetSelection, etc.), which
    // were already leaking through unfiltered. Paused face-down/hidden casts still mask
    // `card_id` and `alternative_cost_keyword` in `redact_pending_cast_payment` below so
    // an opponent or spectator cannot read the hidden card identity before completion.

    // CR 100.4: a sideboard is the group of additional cards a player may use to
    // modify their deck between games of a match, so the only moment a projection must
    // carry deck-pool contents is while that player's own sideboarding prompt is live.
    // Outside it the pools are registration data no viewer reads — `sideboard_projection`
    // and the client's BetweenGamesSideboard modal are their only consumers, and both run
    // under this prompt. The gate is the owner, not `can_view_private_for_player`: CR 724.5b
    // bars a player controlling another from making choices the tournament rules call for,
    // and sideboarding between games is one of those, so a turn controller has no
    // sideboarding role to serve and the seat's registered list stays with its owner.
    let sideboarding_player = match &state.waiting_for {
        WaitingFor::BetweenGamesSideboard { player, .. }
            if viewer.is_some_and(|viewer| *player == viewer) =>
        {
            Some(*player)
        }
        _ => None,
    };
    for pool in &mut filtered.deck_pools {
        if Some(pool.player) != sideboarding_player {
            // Per-seat redaction: replace the Arc'd decks with fresh empties.
            // Cheaper than `make_mut + clear` because we discard the contents;
            // the original Arcs remain shared by the unfiltered state and any
            // other viewer's filter.
            pool.registered_main = Arc::new(Vec::new());
            pool.registered_sideboard = Arc::new(Vec::new());
            pool.current_main = Arc::new(Vec::new());
            pool.current_sideboard = Arc::new(Vec::new());
            pool.registered_companion = Arc::new(Vec::new());
            pool.current_companion = Arc::new(Vec::new());
            pool.registered_planar_deck = Arc::new(Vec::new());
            pool.registered_scheme_deck = Arc::new(Vec::new());
            pool.current_scheme_deck = Arc::new(Vec::new());
            pool.registered_attraction_deck = Arc::default();
            pool.registered_contraption_deck = Arc::default();
            // CR 103.2d: constructed players reveal the full registration. Limited players
            // reveal only their chosen sheets, which remain on the player.
            if state.format_config.format.uses_limited_construction()
                || (Some(pool.player) != viewer
                    && !state.players.iter().any(|player| {
                        player.id == pool.player && !player.sticker_sheets.is_empty()
                    }))
            {
                pool.registered_sticker_sheets = None;
            }
            // CR 400.2 + CR 100.4: the record names this seat's library and sideboard
            // cards, so it leaves with the lists it annotates.
            pool.printings = DisplayOnly::new(None);
            // CR 905.4a + CR 702.106a: Non-commander formats (such as Limited with
            // command zone for conspiracies) must not leak commander-slot entries
            // to opponents or observers. Any hidden-agenda conspiracies in the
            // commander slot must likewise be redacted.
            if !state.format_config.uses_commander {
                pool.registered_commander = Arc::new(Vec::new());
                pool.current_commander = Arc::new(Vec::new());
            } else {
                if pool
                    .registered_commander
                    .iter()
                    .any(|e| crate::game::conspiracy::card_has_hidden_agenda(&e.card))
                {
                    pool.registered_commander = Arc::new(
                        pool.registered_commander
                            .iter()
                            .filter(|e| !crate::game::conspiracy::card_has_hidden_agenda(&e.card))
                            .cloned()
                            .collect(),
                    );
                }
                if pool
                    .current_commander
                    .iter()
                    .any(|e| crate::game::conspiracy::card_has_hidden_agenda(&e.card))
                {
                    pool.current_commander = Arc::new(
                        pool.current_commander
                            .iter()
                            .filter(|e| !crate::game::conspiracy::card_has_hidden_agenda(&e.card))
                            .cloned()
                            .collect(),
                    );
                }
            }
        } else if let Some(record) = pool
            .printings
            .get()
            .as_ref()
            .filter(|record| record.has_private_positions())
        {
            let mut display_record = (**record).clone();
            display_record.clear_private_positions();
            pool.printings = DisplayOnly::new(Some(Arc::new(display_record)));
        }
        // CR 400.2: library and hand are hidden zones. The estimate is computed from the
        // seat's complete submitted deck, so it reveals that deck's strength to anyone but
        // its owner. Only the owner's projection keeps it; the declared `bracket_tier` is
        // the owner's own public statement and stays for every viewer. AI sessions and
        // saved games read the unfiltered state, so they keep the estimate.
        if Some(pool.player) != viewer {
            pool.estimated_bracket_tier = None;
        }
    }

    // CR 702.139a: A companion is outside the game and stays private until
    // its owner reveals it. The offer is therefore visible only to the owner
    // (or an authorized turn controller); the public player.companion field is
    // populated only after the reveal action succeeds.
    if let WaitingFor::CompanionReveal { player, .. } = &state.waiting_for {
        if !can_view_private_for_player(*player) {
            if let WaitingFor::CompanionReveal {
                eligible_companions,
                ..
            } = &mut filtered.waiting_for
            {
                eligible_companions.clear();
            }
        }
    }

    // CR 702.106f: You don't reveal that more than one name was secretly chosen,
    // so every other viewer sees the same one-name prompt for either agenda.
    if let WaitingFor::SecretAgendaChoice { player, .. } = &state.waiting_for {
        if !can_view_private_for_player(*player) {
            if let WaitingFor::SecretAgendaChoice { name_count, .. } = &mut filtered.waiting_for {
                *name_count = 1;
            }
        }
    }

    // CR 603.3b + CR 400.2: Per-controller ordering pass — keep the
    // placement spine visible to everyone (groups, group sizes,
    // controllers, ordered flags) but strip each group's private
    // payload from viewers who are not that group's controller.
    if let Some(order) = filtered.pending_trigger_order.as_mut() {
        for group in &mut order.groups {
            if !can_view_private_for_player(group.controller) {
                for ctx in &mut group.triggers {
                    redact_pending_trigger_context_for_observer(ctx);
                }
            }
        }
    }

    // CR 603.3b + CR 400.2: Same redaction surface applies to the singleton
    // `pending_trigger` (the currently-targeting trigger) and its sidecar
    // `pending_trigger_event_batch` (full simultaneous-event set consumed when
    // it reaches the stack). Gate on the pending trigger's own controller.
    if let Some(pending) = filtered.pending_trigger.as_mut() {
        if !can_view_private_for_player(pending.controller) {
            redact_pending_trigger_for_observer(pending);
            filtered.pending_trigger_event_batch.clear();
        }
    }

    if let WaitingFor::TriggerTargetSelection {
        trigger_controller,
        trigger_event,
        trigger_events,
        ..
    } = &mut filtered.waiting_for
    {
        if trigger_controller.is_some_and(|controller| !can_view_private_for_player(controller)) {
            *trigger_event = None;
            trigger_events.clear();
        }
    }

    // CR 113.2c + CR 603.2 + CR 603.3b: `deferred_triggers` holds the FIFO
    // queue of same-pass triggers waiting on the active `pending_trigger` to
    // resolve. Each entry is a `PendingTriggerContext` with the same private
    // payload shape — redact per controller.
    for ctx in filtered.deferred_triggers.projection_mut() {
        if !can_view_private_for_player(ctx.pending.controller) {
            redact_pending_trigger_context_for_observer(ctx);
        }
    }

    // CR 400.2 + CR 708.5: the prompts that copy the resolving trigger's event, and the paused
    // mana abilities a payment prompt carries, hold an observer's `AbilityTriggered` event too:
    // one traversal redacts every nested cause record against the face-down-aware set. It runs
    // after every `waiting_for` rebuild above (`PayCost` re-clones the authoritative resume,
    // restoring unredacted causes) and before the hidden-identity pass, whose set omits
    // face-down battlefield entrants.
    // The projected state also keeps cast causes independently of the event list.
    // Apply the same cast mask to retained events and rebuilt prompt copies.
    let no_hidden_ids = HashSet::new();
    let mut redact_retained_event = |event: &mut GameEvent| {
        event.clear_damage_batch_id();
        project_retained_pile_event(event, viewer);
        redact_retained_conjure_event(event, &can_view_private_for_player);
        redact_spell_cast_event(event, state, viewer);
        redact_observed_face_down_entry_event(event, &face_down_observed_ids);
        // Earlier passes may have preceded a prompt rebuild. Strip marks
        // without changing the retained event's existing identity policy.
        redact_hidden_zone_change_event(event, &no_hidden_ids);
    };
    filtered.for_each_trigger_event_carrier_mut(&mut redact_retained_event);
    for (_, entry) in filtered.departed_triggered_abilities.iter_mut() {
        if let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &mut entry.kind
        {
            redact_retained_event(event);
        }
    }
    filtered
        .waiting_for
        .for_each_prompt_trigger_event_mut(&mut |event| {
            redact_ability_triggered_causes(event, &hidden_identity_ids);
            redact_retained_event(event);
        });

    redact_hidden_library_identity_carriers(&mut filtered, &hidden_library_ids);

    // CR 601.2h + CR 113.7a + CR 400.2: prompt-held and root-held paused abilities latch
    // their source's payment snapshots and linked-exile members too (CR 406.3). This runs
    // after every `waiting_for` rebuild
    // above (`PayCost`, `CostTypeChoice`, ...), which re-clone the authoritative prompt and
    // would otherwise restore an unredacted ability.
    let selection_is_private = |id: ObjectId| {
        state.objects.get(&id).is_some_and(|object| {
            matches!(object.zone, Zone::Hand | Zone::Library)
                && !can_view_private_for_player(object.owner)
        })
    };
    redact_waiting_for_payment(
        &mut filtered.waiting_for,
        &hidden_zone_change_ids,
        &hidden_identity_ids,
        &face_down_observed_ids,
        &selection_is_private,
    );
    // CR 603.3b: a prompt that waits until the triggers are ordered goes to every viewer too.
    if let Some(parked) = filtered
        .pending_trigger_order
        .as_mut()
        .and_then(|order| order.resume_after_ordering.as_deref_mut())
    {
        redact_waiting_for_payment(
            parked,
            &hidden_zone_change_ids,
            &hidden_identity_ids,
            &face_down_observed_ids,
            &selection_is_private,
        );
    }
    redact_mana_recipient_prompt_authority(&mut filtered);
    redact_paused_ability_payment(
        &mut filtered,
        &hidden_zone_change_ids,
        &hidden_identity_ids,
        &selection_is_private,
    );

    // CR 401.2 + CR 401.4: a hidden ordered zone publishes no position. Masking
    // a hidden card's printed identity is not enough by itself: viewers keep
    // learning object identities while the card is revealed, and the ordered
    // `Player::library` still pairs each of those stable ids with a slot, so a
    // settled order could be recovered by joining earlier knowledge to the
    // projected order. Every zone member this audience may not identify is
    // therefore placed in a canonical (id-ascending) slot among the hidden
    // slots; a member shown at its real position (a revealed card, a look
    // permission, a reveal that is still necessary) keeps that position, so
    // the projection still tells the truth about everything it discloses.
    let hidden_ordered_ids: HashSet<ObjectId> = filtered
        .objects
        .iter()
        .filter(|(_, object)| object.name == HIDDEN_CARD_NAME)
        .map(|(object_id, _)| *object_id)
        .collect();
    let is_hidden_ordered = |object_id: ObjectId| hidden_ordered_ids.contains(&object_id);
    for player in filtered.players.iter_mut() {
        // allow-raw-zone: a viewer-projection clone reorders its own hidden-zone display slots; no gameplay zone change occurs (CR 401.2 + CR 401.4).
        canonicalize_hidden_ordered_zone(&mut player.library, is_hidden_ordered);
        // CR 103.3a + CR 701.24a: supplementary decks are shuffled into
        // unknown order. Keep their unrevealed identities separate from the
        // authoritative slot order in this viewer projection.
        canonicalize_hidden_ordered_zone(&mut player.attraction_deck, is_hidden_ordered);
        canonicalize_hidden_ordered_zone(&mut player.contraption_deck, is_hidden_ordered);
    }
    canonicalize_hidden_ordered_zone(&mut filtered.planar_deck, is_hidden_ordered);
    canonicalize_hidden_ordered_zone(&mut filtered.scheme_deck, is_hidden_ordered);
    canonicalize_hidden_ordered_zone(&mut filtered.boss_deck, is_hidden_ordered);

    // This is the single display-identity authority sent to every client. The
    // preceding projection/redaction passes decide whether an object's identity
    // remains available; UI code consumes this result rather than recreating
    // those rules from reveal/private-look bookkeeping.
    for (_, object) in filtered.objects.iter_mut() {
        object.display_visible_to_viewer = object.name != HIDDEN_CARD_NAME;
        // CR 607.2d: the record is engine bookkeeping. The chosen color itself is
        // public in `chosen_attributes`; `Legacy` is written as a missing key.
        object.linked_color = LinkedColor::Legacy;
    }
    omit_parked_linked_colors(&mut filtered);

    redact_damage_decision(state, &mut filtered, viewer);
    filtered.card_back_seats = DisplayOnly::new(project_card_back_seats(&filtered));
    filtered
}

/// CR 400.2 + CR 616.1: only the submitter needs the live operations or
/// allocation bounds. Preserve row positions for that viewer, even if an
/// earlier source or recipient has since moved to a hidden zone.
fn redact_damage_decision(state: &GameState, filtered: &mut GameState, viewer: Option<PlayerId>) {
    use crate::types::ability::TargetRef;

    if !super::effects::deal_damage::is_damage_decision(&filtered.waiting_for) {
        return;
    }
    // The floating registry can repeat private source and destination pins.
    // The viewer needs only the projected rows, never the definitions.
    filtered.pending_damage_replacements.clear();
    let authorized = viewer.is_some_and(|id| turn_control::authorized_submitter(state) == Some(id));
    let objects = &filtered.objects;
    let visible = |id: &ObjectId| {
        objects
            .get(id)
            .is_some_and(|object| object.display_visible_to_viewer)
    };
    let redact_target = |target: &mut TargetRef| {
        if let TargetRef::Object(id) = target {
            // CR 708.5 + CR 708.6: the face stays hidden, but a battlefield
            // permanent must remain distinguishable by its public reference.
            if !visible(id)
                && !objects
                    .get(id)
                    .is_some_and(|object| object.zone == Zone::Battlefield && object.face_down)
            {
                *id = ObjectId(0);
            }
        }
    };
    let redact_rows = |rows: &mut [DamageRow]| {
        for row in rows {
            row.source = row.source.filter(visible);
            row.via.retain(visible);
            redact_target(&mut row.origin);
            row.additional_origins.iter_mut().for_each(redact_target);
            redact_target(&mut row.recipient);
        }
    };
    match &mut filtered.waiting_for {
        WaitingFor::DistributeAmong {
            total,
            targets,
            scope: DistributionScope::DamageReplacement { destination, rows },
            ..
        } => {
            if authorized {
                redact_target(destination);
                targets.iter_mut().for_each(redact_target);
                redact_rows(rows);
            } else {
                *total = 0;
                targets.clear();
                *destination = TargetRef::Object(ObjectId(0));
                rows.clear();
            }
        }
        WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::DamageBatch,
            candidates,
            candidate_count,
            remember_identity,
            ..
        } => {
            *remember_identity = None;
            if !authorized {
                candidates.clear();
                *candidate_count = 0;
                return;
            }
            for candidate in candidates {
                if candidate.source_id != ObjectId(0) && !visible(&candidate.source_id) {
                    candidate.source_id = ObjectId(0);
                    candidate.source_name = HIDDEN_CARD_NAME.to_string();
                    candidate.description = HIDDEN_CARD_NAME.to_string();
                }
                if let Some(damage) = &mut candidate.damage {
                    if let Some(destination) = &mut damage.destination {
                        redact_target(destination);
                    }
                    redact_rows(&mut damage.rows);
                }
            }
        }
        _ => {}
    }
}

/// Views reference seat metadata directly so unchanged back assignments can be
/// retained independently of changing interaction and derived-view fields.
fn project_card_back_seats(state: &GameState) -> Option<BTreeMap<ObjectId, PlayerId>> {
    let sleeved: HashSet<_> = state
        .players
        .iter()
        .filter(|player| player.sleeve.get().is_some())
        .map(|player| player.id)
        .collect();
    if sleeved.is_empty() {
        return None;
    }
    let shared_library = state.shared_zone_holder(Zone::Library).is_some();
    let shared_graveyard = state.shared_zone_holder(Zone::Graveyard).is_some();
    let seats: BTreeMap<_, _> = state
        .objects
        .iter()
        .filter_map(|(id, object)| {
            if (object.zone == Zone::Library
                && (shared_library || !object.display_visible_to_viewer))
                || (object.zone == Zone::Graveyard && shared_graveyard)
            {
                return None;
            }
            sleeved
                .contains(&object.owner)
                .then_some((*id, object.owner))
        })
        .collect();
    (!seats.is_empty()).then_some(seats)
}

/// CR 401.2 + CR 401.4: Break the identity-to-position link in a hidden ordered
/// zone. Members the audience cannot identify are redistributed across the
/// hidden slots in a canonical id order, so no object identity keeps the slot
/// it actually occupies; members the audience may see stay in their true slots,
/// because a revealed card is legitimately shown at its position (CR 701.20a).
///
/// The canonical order is a deterministic function of the hidden id set, so the
/// projection stays stable across equal states and across viewers; what it can
/// never express is which hidden card sits at which library position.
fn canonicalize_hidden_ordered_zone(
    zone: &mut im::Vector<ObjectId>,
    is_hidden: impl Fn(ObjectId) -> bool,
) {
    let mut hidden: Vec<ObjectId> = zone.iter().copied().filter(|id| is_hidden(*id)).collect();
    if hidden.len() < 2 {
        // A lone hidden member has exactly one possible slot, so there is no
        // link left to break.
        return;
    }
    hidden.sort_unstable();
    let mut next_hidden = hidden.into_iter();
    *zone = zone
        .iter()
        .copied()
        .map(|object_id| {
            if is_hidden(object_id) {
                next_hidden
                    .next()
                    .expect("the hidden slot count equals the hidden member count")
            } else {
                object_id
            }
        })
        .collect();
}

/// CR 724.4 + CR 805.8: a player controlling another player sees the
/// information visible to that player; when turns are shared, controlling one
/// player controls that player's team. Reuse submitter authority so the same
/// team-turn boundary governs decisions and private information.
pub(crate) fn viewer_has_private_access_to_player(
    state: &GameState,
    viewer: PlayerId,
    player: PlayerId,
) -> bool {
    player == viewer || turn_control::authorized_submitter_for_player(state, player) == viewer
}

/// CR 724.4 + CR 406.3 + CR 701.20a: Sources visible to a turn controller
/// making decisions for the controlled player (`Direct` / `RevealForSubsetChoice`).
/// Public in-game face-up exile and already-revealed booster packs remain
/// accessible; private/sideboard outside-game pools stay hidden.
fn source_accessible_to_turn_controller(
    source: &crate::types::game_state::OutsideGameChoiceSource,
) -> bool {
    use crate::types::game_state::OutsideGameChoiceSource;
    match source {
        OutsideGameChoiceSource::FaceUpExile { .. }
        | OutsideGameChoiceSource::BoosterPack { .. } => true,
        OutsideGameChoiceSource::Sideboard { .. }
        | OutsideGameChoiceSource::LimitedBasicLand { .. }
        | OutsideGameChoiceSource::Companion { .. } => false,
    }
}

/// CR 724.4: Snapshot the seats that can see a player's private information.
pub(crate) fn private_view_audience(state: &GameState, player: PlayerId) -> Vec<PlayerId> {
    turn_control::decision_audience_for_controller(
        player,
        turn_control::authorized_submitter_for_player(state, player),
    )
}

/// Returns a viewer-safe copy of `events` for wire broadcast.
///
/// `StateUpdate` / `GameStarted` carry a parallel `events` array alongside the
/// filtered `GameState`. Unlike the state snapshot, this array was broadcast
/// verbatim to every seat and spectator — leaking hidden library information
/// through `GameEvent::CardDrawn` (specific `object_id`) and
/// `GameEvent::ZoneChanged` records emitted on library → hand or hand → library
/// moves (the `ZoneChangeRecord` embeds the full card name and type line).
/// A viewer with private access to the drawer keeps the raw `CardDrawn`; every
/// other viewer receives an identity-free `CardsDrawn { count: 1 }` projection
/// (CR 121.2 + CR 402.3 + CR 401.3 + CR 400.2) gated on the card having
/// arrived in the hand, and `ZoneChanged` records on library → hand or hand →
/// library moves stay hidden from viewers without private access. The
/// structured game log already excludes these events; this closes the same
/// hole on the raw event channel clients also consume.
type HiddenSearchAudiences = HashMap<ObjectIncarnationRef, HashSet<PlayerId>>;

#[derive(Clone, Copy)]
struct ZoneChangeLineage {
    source: ObjectIncarnationRef,
    to: Zone,
    destination_library_stamp: Option<LibraryKnowledgeStamp>,
}

/// Build the event-time hidden-search audience authority without collapsing
/// CR 400.7 incarnations to the storage-only `ObjectId`.
///
/// A search event teaches the exact library incarnation it captured. When a
/// later event in the same chronological slice starts from the destination of
/// the immediately preceding event for that object, its record-owned source
/// identity is the authoritative successor incarnation. Only that explicit
/// zone-change edge may carry the audience forward; a reused id with no such
/// edge remains unknown and is therefore fail-closed.
///
/// The returned snapshots are aligned with `events`. Keeping one snapshot per
/// event prevents a later direct search grant for the same exact incarnation
/// from retroactively authorizing an earlier event in the same action slice.
fn hidden_search_audiences(state: &GameState, events: &[GameEvent]) -> Vec<HiddenSearchAudiences> {
    let mut audiences = HiddenSearchAudiences::new();

    // Active search state is already exact-incarnation keyed. This also covers
    // a search prompt and its delivery occupying separate action results.
    for (_, search) in state.active_library_searches.iter() {
        for identity in search.looked_at().iter().map(|(_, _, identity)| identity) {
            audiences
                .entry(*identity)
                .or_default()
                .extend(search.learned_audience().iter().copied());
        }
    }
    for entry in &state.completed_hidden_search_audiences {
        audiences
            .entry(entry.identity)
            .or_default()
            .extend(entry.audience.iter().copied());
    }

    let mut prior_zone_changes: HashMap<ObjectId, ZoneChangeLineage> = HashMap::new();
    let mut snapshots = Vec::with_capacity(events.len());
    for event in events {
        match event {
            GameEvent::HiddenSearchViewed {
                cards, audience, ..
            } => {
                for card in cards {
                    audiences
                        .entry(card.identity)
                        .or_default()
                        .extend(audience.iter().copied());
                }
            }
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record,
                ..
            } => {
                if let Some(source) = record
                    .trigger_source_context()
                    .map(|context| context.identity.reference)
                {
                    if let Some(previous) = prior_zone_changes.get(object_id) {
                        let exact_successor = previous.source.object_id == source.object_id
                            && previous.source.incarnation.checked_add(1)
                                == Some(source.incarnation);
                        let adjacent = *from == Some(previous.to);
                        let crosses_library =
                            previous.to == Zone::Library && *from == Some(Zone::Library);
                        let library_boundary_matches = !crosses_library
                            || previous.destination_library_stamp.is_some()
                                && previous.destination_library_stamp
                                    == state.library_knowledge_stamp_for_zone_change(record, true);
                        if exact_successor && adjacent && library_boundary_matches {
                            let inherited = audiences.get(&previous.source).cloned();
                            if let Some(inherited) = inherited {
                                audiences.entry(source).or_default().extend(inherited);
                            }
                        }
                    }

                    prior_zone_changes.insert(
                        *object_id,
                        ZoneChangeLineage {
                            source,
                            to: *to,
                            destination_library_stamp: (*to == Zone::Library)
                                .then(|| {
                                    state.library_knowledge_stamp_for_zone_change(record, false)
                                })
                                .flatten(),
                        },
                    );
                } else {
                    // A context-free legacy/synthetic record cannot prove an
                    // incarnation edge. Do not carry hidden knowledge across it,
                    // but still append this event's snapshot below.
                    prior_zone_changes.remove(object_id);
                }
            }
            _ => {}
        }
        snapshots.push(audiences.clone());
    }

    snapshots
}

/// Who may learn of an event. Every event has a class: a new `GameEvent` variant does
/// not compile until it is given one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventAudience {
    /// Neither the event nor any field tells a player something they may not know.
    Everyone,
    /// `event_visible_to_viewer` or `filter_events_for_viewer` decides, in an arm that
    /// names the variant. One with no arm is withheld.
    ByHand,
}

fn event_audience(event: &GameEvent) -> EventAudience {
    match event {
        GameEvent::LibraryPileDisclosed(..)
        | GameEvent::HiddenSearchViewed { .. }
        | GameEvent::SpellCast { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::ZoneChanged { .. }
        | GameEvent::Explored { .. }
        | GameEvent::CardDrawn { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::Milled { .. }
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::ObjectIntensified { .. }
        | GameEvent::ObjectConjured { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::CreatureExploited { .. } => EventAudience::ByHand,
        GameEvent::GameStarted
        | GameEvent::TurnStarted { .. }
        | GameEvent::ExtraTurnCreated { .. }
        | GameEvent::PhaseChanged { .. }
        | GameEvent::PhaseChangedFor { .. }
        | GameEvent::PriorityPassed { .. }
        | GameEvent::Mutated { .. }
        | GameEvent::Augmented { .. }
        | GameEvent::Melded { .. }
        | GameEvent::XValueChosen { .. }
        | GameEvent::AbilityActivated { .. }
        | GameEvent::LifeChanged { .. }
        | GameEvent::ManaAdded { .. }
        | GameEvent::TappedForMana { .. }
        | GameEvent::ManaAbilityProduced { .. }
        | GameEvent::ManaPoolEmptied { .. }
        | GameEvent::ManaBurn { .. }
        | GameEvent::ManaRecolored { .. }
        | GameEvent::PermanentTapped { .. }
        | GameEvent::CreatureExerted { .. }
        | GameEvent::CreatureEnlisted { .. }
        | GameEvent::ArmyAmassed { .. }
        | GameEvent::Foretold { .. }
        | GameEvent::BecameForetold { .. }
        | GameEvent::PlayerLost { .. }
        | GameEvent::MulliganStarted
        | GameEvent::CardsDrawn { .. }
        | GameEvent::PermanentUntapped { .. }
        | GameEvent::PermanentPhasedOut { .. }
        | GameEvent::PermanentPhasedIn { .. }
        | GameEvent::PlayerPhasedOut { .. }
        | GameEvent::PlayerPhasedIn { .. }
        | GameEvent::StackPushed { .. }
        | GameEvent::StackResolved { .. }
        | GameEvent::Discarded { .. }
        | GameEvent::DamageCleared { .. }
        | GameEvent::GameOver { .. }
        | GameEvent::ResolutionHalted { .. }
        | GameEvent::ShortcutRepetition { .. }
        | GameEvent::DamageDealt { .. }
        | GameEvent::DamagePrevented { .. }
        | GameEvent::SpellCountered { .. }
        | GameEvent::EmblemCreated { .. }
        | GameEvent::SpellCastCancelled { .. }
        | GameEvent::CounterAdded { .. }
        | GameEvent::Evolved { .. }
        | GameEvent::UnTellPerformed { .. }
        | GameEvent::PhraseSaid { .. }
        | GameEvent::GotchaSaid { .. }
        | GameEvent::ObjectTouched { .. }
        | GameEvent::CounterRemoved { .. }
        | GameEvent::TokenCreated { .. }
        | GameEvent::CardCopyCreated { .. }
        | GameEvent::CreatureDestroyed { .. }
        | GameEvent::PermanentSacrificed { .. }
        | GameEvent::ControllerChanged { .. }
        | GameEvent::Attached { .. }
        | GameEvent::Unattached { .. }
        | GameEvent::ContinuousEffectEnded { .. }
        | GameEvent::AttackersDeclared { .. }
        | GameEvent::BlockersDeclared { .. }
        | GameEvent::AttackerBecameBlocked { .. }
        | GameEvent::AttackerBecameBlockedByFilteredBlocker { .. }
        | GameEvent::CombatTaxPaid { .. }
        | GameEvent::CombatTaxDeclined { .. }
        | GameEvent::BecomesTarget { .. }
        | GameEvent::VehicleCrewed { .. }
        | GameEvent::Stationed { .. }
        | GameEvent::Saddled { .. }
        | GameEvent::ReplacementApplied { .. }
        | GameEvent::Transformed { .. }
        | GameEvent::Flipped { .. }
        | GameEvent::Specialized { .. }
        | GameEvent::DayNightChanged { .. }
        | GameEvent::TurnedFaceUp { .. }
        | GameEvent::TurnedFaceDown { .. }
        | GameEvent::ChosenNumbersRevealed { .. }
        | GameEvent::CombatDamageDealtToPlayer { .. }
        | GameEvent::PlayerEliminated { .. }
        | GameEvent::CrimeCommitted { .. }
        | GameEvent::Cycled { .. }
        | GameEvent::PlayerPerformedAction { .. }
        | GameEvent::CardPredicateGuessMade { .. }
        | GameEvent::FaceDilemmaPlaced { .. }
        | GameEvent::CardNamed { .. }
        | GameEvent::Regenerated { .. }
        | GameEvent::CreatureSuspected { .. }
        | GameEvent::CreatureNoLongerSuspected { .. }
        | GameEvent::Detained { .. }
        | GameEvent::BecamePrepared { .. }
        | GameEvent::BecameUnprepared { .. }
        | GameEvent::CaseSolved { .. }
        | GameEvent::ClassLevelGained { .. }
        | GameEvent::MonarchChanged { .. }
        | GameEvent::CityBlessingGained { .. }
        | GameEvent::EnduringStoryGained { .. }
        | GameEvent::DieRolled { .. }
        | GameEvent::DieRollIgnored { .. }
        | GameEvent::StartingPlayerContest { .. }
        | GameEvent::CoinFlipped { .. }
        | GameEvent::RingTemptsYou { .. }
        | GameEvent::RoomEntered { .. }
        | GameEvent::RoomDoorUnlocked { .. }
        | GameEvent::BecomesPlotted { .. }
        | GameEvent::DungeonCompleted { .. }
        | GameEvent::Planeswalked { .. }
        | GameEvent::ChaosEnsued { .. }
        | GameEvent::PlanarDieRolled { .. }
        | GameEvent::SchemeSetInMotion { .. }
        | GameEvent::SchemeAbandoned { .. }
        | GameEvent::InitiativeTaken { .. }
        | GameEvent::AttractionOpened { .. }
        | GameEvent::ContraptionAssembled { .. }
        | GameEvent::StickerPlaced { .. }
        | GameEvent::AttractionsRolledToVisit { .. }
        | GameEvent::AttractionVisited { .. }
        | GameEvent::ContraptionCranked { .. }
        | GameEvent::Firebend { .. }
        | GameEvent::Airbend { .. }
        | GameEvent::Earthbend { .. }
        | GameEvent::Waterbend { .. }
        | GameEvent::CompanionRevealed { .. }
        | GameEvent::CompanionMovedToHand { .. }
        | GameEvent::NinjutsuActivated { .. }
        | GameEvent::KeywordAbilityActivated { .. }
        | GameEvent::EnergyChanged { .. }
        | GameEvent::SpeedChanged { .. }
        | GameEvent::PlayerCounterChanged { .. }
        | GameEvent::ManaExpended { .. }
        | GameEvent::PhysicalContestStarted { .. }
        | GameEvent::PhysicalContestResolved { .. }
        | GameEvent::Clash { .. }
        | GameEvent::VoteCast { .. }
        | GameEvent::VoteResolved { .. }
        | GameEvent::PowerToughnessChanged { .. }
        | GameEvent::CascadeMissed { .. }
        | GameEvent::DebugActionUsed { .. }
        | GameEvent::DebugPermissionGranted { .. }
        | GameEvent::DebugPermissionRevoked { .. } => EventAudience::Everyone,
    }
}

pub fn filter_events_for_viewer(
    events: &[GameEvent],
    state: &GameState,
    viewer: PlayerId,
) -> Vec<GameEvent> {
    let spectator = !state.players.iter().any(|player| player.id == viewer);
    let hidden_search_viewers = hidden_search_audiences(state, events);
    // CR 400.2 + CR 401.2: computed once per batch, only when the batch can
    // carry a library occurrence's identity.
    let carries_identity = events.iter().any(|event| {
        matches!(
            event,
            GameEvent::CardsRevealed { .. }
                | GameEvent::EffectResolved {
                    subject: Some(_),
                    ..
                }
                | GameEvent::Explored {
                    explorer: Some(_),
                    ..
                }
        )
    });
    let hidden_library = if carries_identity {
        hidden_library_ids(state, (!spectator).then_some(viewer))
    } else {
        HashSet::new()
    };
    // Events keep their existing identity policy; only their saved marks are
    // scrubbed here, even for the controller.
    let no_hidden_ids = HashSet::new();
    events
        .iter()
        .enumerate()
        .zip(hidden_search_viewers.iter())
        .filter(|((_, event), hidden_search_viewers)| {
            event_visible_to_viewer(event, state, viewer, hidden_search_viewers)
        })
        .filter_map(|((index, event), _)| match event {
            GameEvent::LibraryPileDisclosed(disclosure) => Some(GameEvent::LibraryPileDisclosed(
                Box::new(disclosure.for_viewer((!spectator).then_some(viewer))),
            )),
            // CR 401.2: a revealed card that now sits in a library at a hidden
            // position keeps its name (reveal order, no position) but loses the
            // object id that would locate it in the projected library order.
            // The disclosed occurrences are engine bookkeeping for the
            // knowledge finalizer; no viewer receives them.
            GameEvent::CardsRevealed {
                player,
                card_ids,
                card_names,
                occurrences: _,
            } => Some(GameEvent::CardsRevealed {
                player: *player,
                card_ids: card_ids
                    .iter()
                    .copied()
                    .filter(|id| !hidden_library.contains(id))
                    .collect(),
                card_names: card_names.clone(),
                occurrences: Vec::new(),
            }),
            GameEvent::EffectResolved { .. } | GameEvent::Explored { .. } => {
                let mut event = event.clone();
                redact_hidden_library_event(&mut event, &hidden_library);
                Some(event)
            }
            // `causes` are engine bookkeeping for the observer matcher; no viewer
            // receives them (same treatment as `CardsRevealed.occurrences`).
            GameEvent::AbilityTriggered {
                stack_entry,
                source_id,
                controller,
                origin,
                ..
            } => Some(GameEvent::AbilityTriggered {
                stack_entry: *stack_entry,
                source_id: *source_id,
                controller: *controller,
                origin: *origin,
                causes: Vec::new(),
            }),
            GameEvent::CardDrawn { .. } => {
                project_card_drawn_for_viewer(event, events, index, state, viewer)
            }
            event if matches!(event_audience(event), EventAudience::Everyone) => {
                Some(event.clone())
            }
            GameEvent::HiddenSearchViewed { .. }
            | GameEvent::SpellCast { .. }
            | GameEvent::SpellCopied { .. }
            | GameEvent::ZoneChanged { .. }
            | GameEvent::LandPlayed { .. }
            | GameEvent::Milled { .. }
            | GameEvent::SagaChapterAbilityResolved { .. }
            | GameEvent::ObjectConjured { .. }
            | GameEvent::ObjectIntensified { .. }
            | GameEvent::CreatureExploited { .. } => Some(event.clone()),
            _ => None,
        })
        .map(|mut event| {
            match &mut event {
                GameEvent::ZoneChanged { record, .. }
                | GameEvent::CreatureExploited { record, .. } => {
                    record.pile_hand_controller = None;
                }
                _ => {}
            }
            redact_face_down_zone_change_event(&mut event, state, viewer, spectator);
            redact_hidden_zone_change_event(&mut event, &no_hidden_ids);
            redact_spell_cast_event(&mut event, state, Some(viewer));
            event
        })
        .collect()
}

fn event_visible_to_viewer(
    event: &GameEvent,
    state: &GameState,
    viewer: PlayerId,
    hidden_search_viewers: &HiddenSearchAudiences,
) -> bool {
    if matches!(event_audience(event), EventAudience::Everyone) {
        return true;
    }

    let can_view_private_for_player =
        |player: PlayerId| viewer_has_private_access_to_player(state, viewer, player);
    let search_audience = |record: &ZoneChangeRecord| {
        record
            .trigger_source_context()
            .and_then(|context| hidden_search_viewers.get(&context.identity.reference))
    };

    match event {
        // CR 400.2 + CR 406.3 + CR 800.4a: a card that left the game with its owner from a hand,
        // a library or exile, where it may have been face down. An owner leaves once, so an id
        // has at most one mark, and it is read by id alone: a later move in the same action does
        // not make the card public. No mark means it is public.
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Hand | Zone::Library | Zone::Exile),
            record,
            ..
        } if record.departure.left_game() => {
            knows_departed_card(state, Some(viewer), record.owner, *object_id)
                || !state
                    .product_knowledge_state
                    .departed_hidden_cards
                    .iter()
                    .any(|mark| mark.object_id == *object_id)
        }
        GameEvent::ZoneChanged { record, .. } if record.pile_hand_controller.is_some() => record
            .pile_hand_controller
            .is_some_and(|controller| viewer == record.arrival.owner || viewer == controller),
        GameEvent::HiddenSearchViewed { audience, .. } => audience.contains(&viewer),
        // A draw passes the visibility filter for every viewer: the projection
        // step decides what each viewer receives. `project_card_drawn_for_viewer`
        // keeps the raw `CardDrawn` for private-access viewers and projects
        // everyone else to an identity-free `CardsDrawn { count: 1 }` (or drops
        // it when the card never reached the hand).
        GameEvent::CardDrawn { .. } => true,
        GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            record,
            ..
        } if *from == Some(Zone::Library) => library_zone_change_visible_to_viewer(
            state,
            viewer,
            *object_id,
            *to,
            record.arrival.owner,
            record
                .trigger_source_context
                .as_ref()
                .is_some_and(|context| context.face_down),
            record
                .trigger_source_context()
                .map(|context| context.identity.reference),
            hidden_search_viewers,
            &can_view_private_for_player,
        ),
        // CR 701.17c + CR 400.2: a milled card can be found "as long as that
        // zone is a public zone". Gate the action event with the SAME
        // predicate as the library departure beside it, so the two wire
        // channels can never disagree about one departure. CR 400.3 +
        // CR 401.1: a library holds its owner's cards, so `player_id` is the
        // owner when the object has already left `state.objects`.
        GameEvent::Milled {
            player_id,
            object_id,
            to,
        } => library_zone_change_visible_to_viewer(
            state,
            viewer,
            *object_id,
            *to,
            state
                .objects
                .get(object_id)
                .map_or(*player_id, |obj| obj.owner),
            false,
            None,
            hidden_search_viewers,
            &can_view_private_for_player,
        ),
        // CR 400.2: A mulligan moves cards from one hidden zone to another.
        // The record contains the original hand identity, so only the owner
        // or a viewer with private-zone authority may receive it.
        GameEvent::ZoneChanged {
            from: Some(Zone::Hand),
            to: Zone::Library,
            record,
            ..
        } => can_view_private_for_player(record.owner),
        // CR 702.143a: foretell exiles a hand card face down. The zone-change
        // record snapshots its real name, so it is visible only to a viewer
        // who may look at that face-down exiled card.
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Hand),
            to: Zone::Exile,
            ..
        } => state.objects.get(object_id).is_none_or(|obj| {
            !obj.face_down
                || face_down_exile_visible_to_viewer(
                    state,
                    *object_id,
                    obj,
                    &can_view_private_for_player,
                )
        }),
        // A hidden search can move its selected card out of Exile again while
        // the same resolution is still producing events.  The record is the only
        // durable marker; the live object has already cleared its exile
        // face-down designation on zone exit. CR 406.3 + CR 708.3: an Exile
        // departure reads the record's departure face, not the source context a
        // face-down battlefield entry pre-flags, so a card that left a face-up
        // exile (Shorecrasher Elemental) stays public while one leaving a
        // face-down pile (Ghastly Conscription) stays gated.
        // CR 708.5 + CR 406.3: a face-down move out of the hand reaches only
        // the viewers who may look at the card, unless the hidden-search
        // audience already decides it.
        GameEvent::ZoneChanged {
            object_id,
            from: Some(from @ (Zone::Exile | Zone::Hand)),
            to,
            record,
            ..
        } if (*from == Zone::Exile && record.departed_face_down())
            || (*from == Zone::Hand
                && record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.face_down)
                && search_audience(record).is_none()) =>
        {
            // Once a hidden-search card arrives face-up in a public zone, the
            // departure is public even when its source incarnation was learned
            // by only part of the table. Face-down Battlefield/Stack entries
            // remain audience-gated below.
            if to.is_public()
                && state
                    .objects
                    .get(object_id)
                    .is_none_or(|object| !object.face_down)
            {
                return true;
            }
            if search_audience(record).is_some_and(|audience| audience.contains(&viewer)) {
                return true;
            }
            match to {
                Zone::Hand | Zone::Library => can_view_private_for_player(record.arrival.owner),
                Zone::Battlefield | Zone::Stack => {
                    state.objects.get(object_id).is_some_and(|obj| {
                        can_view_private_for_player(obj.controller)
                            || viewer_may_look_at_face_down(
                                state,
                                *object_id,
                                &can_view_private_for_player,
                            )
                    })
                }
                Zone::Exile => state.objects.get(object_id).is_some_and(|obj| {
                    face_down_exile_visible_to_viewer(
                        state,
                        *object_id,
                        obj,
                        &can_view_private_for_player,
                    )
                }),
                _ => true,
            }
        }
        // CR 400.2: a card that came from outside the game into a hidden zone. Not
        // even its owner may look at a library card (CR 401.2).
        GameEvent::ZoneChanged {
            from: origin,
            to: to @ (Zone::Hand | Zone::Library),
            record,
            ..
        } if origin.is_none() => {
            *to == Zone::Hand && can_view_private_for_player(record.arrival.owner)
        }
        // Intensity is digital-only and has no CR entry. CR 400.2 + CR 402.3 + CR 401.2: an
        // effect that intensifies every owned copy also names the copies in hidden zones.
        GameEvent::ObjectIntensified { object_id, .. } => {
            unseated_identity(state, *object_id).is_none()
                || state.objects.get(object_id).is_some_and(|object| {
                    object.zone == Zone::Hand && can_view_private_for_player(object.owner)
                })
        }
        GameEvent::ObjectConjured { audience, .. } => {
            conjured_card_visible_to(*audience, can_view_private_for_player)
        }
        GameEvent::LibraryPileDisclosed(..)
        | GameEvent::SpellCast { .. }
        | GameEvent::SpellCopied { .. }
        | GameEvent::ZoneChanged { .. }
        | GameEvent::Explored { .. }
        | GameEvent::LandPlayed { .. }
        | GameEvent::AbilityTriggered { .. }
        | GameEvent::SagaChapterAbilityResolved { .. }
        | GameEvent::EffectResolved { .. }
        | GameEvent::CardsRevealed { .. }
        | GameEvent::CreatureExploited { .. } => true,
        // Classed `ByHand` but named by no arm: withhold it.
        _ => false,
    }
}

/// CR 400.2 + CR 401.2: whether a viewer may learn which object a conjure
/// created.
fn conjured_card_visible_to(
    audience: ConjuredCardAudience,
    can_view_private_for_player: impl Fn(PlayerId) -> bool,
) -> bool {
    match audience {
        ConjuredCardAudience::Everyone => true,
        ConjuredCardAudience::HiddenZone {
            owner,
            zone: Zone::Hand,
            ..
        } => can_view_private_for_player(owner),
        ConjuredCardAudience::HiddenZone { .. } | ConjuredCardAudience::Unrecorded => false,
    }
}

/// CR 400.2: a retained event keeps its slot, so a conjure the viewer may not
/// see loses its name and object there instead of being dropped.
fn redact_retained_conjure_event(
    event: &mut GameEvent,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) {
    match event {
        GameEvent::ObjectConjured {
            object_id,
            name,
            audience,
        } if !conjured_card_visible_to(*audience, can_view_private_for_player) => {
            *object_id = ObjectId(0);
            HIDDEN_CARD_NAME.clone_into(name);
        }
        GameEvent::AbilityTriggered { causes, .. } => {
            for cause in causes {
                redact_retained_conjure_event(cause, can_view_private_for_player);
            }
        }
        _ => {}
    }
}

/// Whether a library-origin `ZoneChanged` event may be sent to `viewer`.
///
/// The `ZoneChangeRecord` snapshots the card's real identity at move time, so
/// face-down manifest/cloak moves and face-down exiles must be gated the same
/// way `filter_state_for_viewer` gates the post-move object — not by a fixed
/// destination-zone allowlist.
#[allow(clippy::too_many_arguments)]
fn library_zone_change_visible_to_viewer(
    state: &GameState,
    viewer: PlayerId,
    object_id: ObjectId,
    to: Zone,
    owner: PlayerId,
    event_face_down: bool,
    event_identity: Option<ObjectIncarnationRef>,
    hidden_search_viewers: &HiddenSearchAudiences,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> bool {
    if matches!(to, Zone::Hand | Zone::Library) {
        return viewer_has_private_access_to_player(state, viewer, owner);
    }

    // The card was looked at in a hidden library and the event-time move was
    // explicitly concealed in Exile.  This permission is audience-scoped; card
    // ownership alone is intentionally insufficient for a cross-owner search.
    // Keep the event-time marker authoritative even after a later continuation
    // moves the card out of Exile, rather than falling through to the live
    // object (whose face-down flag is cleared on zone exit).
    if event_face_down && to == Zone::Exile {
        return event_identity
            .and_then(|identity| hidden_search_viewers.get(&identity))
            .is_some_and(|audience| audience.contains(&viewer))
            || state.objects.get(&object_id).is_some_and(|obj| {
                obj.zone == Zone::Exile
                    && obj.face_down
                    && face_down_exile_visible_to_viewer(
                        state,
                        object_id,
                        obj,
                        can_view_private_for_player,
                    )
            });
    }

    let Some(obj) = state.objects.get(&object_id) else {
        return true;
    };

    if obj.face_down || (event_face_down && obj.is_face_down_component()) {
        match to {
            Zone::Battlefield | Zone::Stack => {
                return can_view_private_for_player(obj.controller)
                    || viewer_may_look_at_face_down(state, object_id, can_view_private_for_player);
            }
            Zone::Exile => {
                return face_down_exile_visible_to_viewer(
                    state,
                    object_id,
                    obj,
                    can_view_private_for_player,
                );
            }
            _ => {}
        }
    }

    true
}

/// Mirrors the face-down exile redaction in `filter_state_for_viewer`.
fn face_down_exile_visible_to_viewer(
    state: &GameState,
    object_id: ObjectId,
    obj: &crate::game::game_object::GameObject,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> bool {
    let foretell_ok = obj.foretold && can_view_private_for_player(obj.owner);
    foretell_ok || look_link_lets_view(state, object_id, can_view_private_for_player)
}

/// CR 406.3 + CR 702.75a: a look link lets the viewer look at face-down exiled
/// `object_id` if its live rule admits them now or they are latched.
fn look_link_lets_view(
    state: &GameState,
    object_id: ObjectId,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> bool {
    state.exile_links.iter().any(|link| {
        let crate::types::game_state::ExileLinkKind::HideawayLookable {
            grant,
            lookers,
            source_incarnation,
        } = &link.kind
        else {
            return false;
        };
        link.exiled_id == object_id
            && (lookers
                .iter()
                .any(|player| can_view_private_for_player(*player))
                || crate::game::exile_links::look_grant_admits(
                    state,
                    link.source_id,
                    *grant,
                    *source_incarnation,
                )
                .is_some_and(can_view_private_for_player))
    })
}

/// CR 708.5: `viewer` may look at face-down permanent `obj_id` they do not
/// control if they control an active `MayLookAtFaceDown` permission whose
/// affected filter matches the permanent. The permission has two sources:
///   1. A printed continuous static (Found Footage) — scanned from the
///      battlefield. Its affected filter is resolved from the static's source
///      controller (the viewer), so `controller: Opponent` scopes to the
///      viewer's opponents.
///   2. A duration-bound transient continuous effect created by a resolving
///      activated ability (Lumbering Laundry's "Until end of turn, you may look
///      at face-down creatures you don't control any time"). The TCE's
///      `controller` is the viewer and its `affected` carries the same
///      face-down/controller filter, so it is read identically.
fn viewer_may_look_at_face_down(
    state: &GameState,
    obj_id: ObjectId,
    can_view_private_for_player: &impl Fn(PlayerId) -> bool,
) -> bool {
    use crate::types::ability::ContinuousModification;
    use crate::types::statics::{StaticMode, StaticModeKind};
    // CR 708.5: O(1) presence gate covers ONLY the battlefield-static authority. The
    // duration-bound `transient_continuous_effects` scan below is a separate authority
    // the index does not track, so wrap the loop rather than early-returning `false`.
    if super::functioning_abilities::static_kind_present(state, StaticModeKind::MayLookAtFaceDown) {
        crate::game::perf_counters::record_static_full_scan(); // counter fires only on real scan
        for (source, def) in super::functioning_abilities::battlefield_active_statics(state) {
            if !matches!(def.mode, StaticMode::MayLookAtFaceDown) {
                continue;
            }
            if !can_view_private_for_player(source.controller) {
                continue;
            }
            let Some(filter) = def.affected.as_ref() else {
                continue;
            };
            let ctx = super::filter::FilterContext::from_source(state, source.id);
            if super::filter::matches_target_filter(state, obj_id, filter, &ctx) {
                return true;
            }
        }
    }

    // CR 708.5 + CR 608.2c + CR 611.2c: Duration-bound permission from a resolved
    // ability. CR 708.5 is the base own-permanent look right; CR 608.2c binds "you"
    // to the ability's controller at resolution; CR 611.2c makes this rules-modifying
    // effect's affected set dynamic (re-evaluated each query, not frozen at creation).
    for tce in &state.transient_continuous_effects {
        if !can_view_private_for_player(tce.controller) {
            continue;
        }
        let grants_look = tce.modifications.iter().any(|m| {
            matches!(
                m,
                ContinuousModification::AddStaticMode {
                    mode: StaticMode::MayLookAtFaceDown,
                }
            )
        });
        if !grants_look {
            continue;
        }
        // CR 611.2b + CR 611.3a: every gate of a resolution-created effect must
        // hold for it to apply; `transient_gate_conditions` is the authority over
        // which those are, shared with the static-mode TCE queries in
        // `static_abilities.rs`.
        if !super::layers::transient_gate_conditions(tce).all(|condition| {
            super::layers::evaluate_condition(state, condition, tce.controller, tce.source_id)
        }) {
            continue;
        }
        // CR 608.2c: "you" is latched to the player who controlled the ability at
        // resolution (the stored `tce.controller`), NOT the source's current
        // battlefield controller. CR 611.2c: because this is a rules-modifying
        // continuous effect (it grants a look permission, it does not modify
        // characteristics or change control), its affected set stays dynamic — we
        // re-evaluate the affected filter (e.g. "you don't control" =
        // `ControllerRef::Opponent`) against that latched controller on each query.
        // A later control change of the source must not reinterpret who the looker
        // may see. `from_source` would derive `source_controller` from the current
        // object and silently rebind "you" to the new controller.
        let ctx = super::filter::FilterContext::from_source_with_controller(
            tce.source_id,
            tce.controller,
        );
        if super::filter::matches_target_filter(state, obj_id, &tce.affected, &ctx) {
            return true;
        }
    }
    false
}

/// CR 400.2 + CR 701.20a + CR 701.62a: whether a reveal recorded in `revealed`
/// shows `id` to EVERY seated player.
///
/// Every member qualifies except the cards a pending manifest dread looked at,
/// which `manifest_dread::resolve` records in `revealed_cards` for its
/// controller only (manifest dread LOOKS at them). This is the
/// seat-independent half of [`identity_projection_for_viewer`]'s library
/// decision; the CR 106.7 publicity gate (`could_produce`) asks the same
/// question through this function, so the two cannot drift.
pub(crate) fn revealed_to_every_seat(
    state: &GameState,
    revealed: &HashSet<ObjectId>,
    id: ObjectId,
) -> bool {
    revealed.contains(&id)
        && !matches!(
            &state.waiting_for,
            WaitingFor::ManifestDreadChoice { cards, .. } if cards.contains(&id)
        )
}

fn is_visible_revealed_card(state: &GameState, viewer: PlayerId, obj_id: ObjectId) -> bool {
    state.revealed_cards.contains(&obj_id)
        || state.viewer_knows_card_identity(viewer, obj_id)
        || stack_bound_reveal_unhides(state, obj_id)
        || state.objects.get(&obj_id).is_some_and(|obj| {
            state.public_revealed_cards.contains(&obj_id) && obj.zone != Zone::Library
        })
}

/// CR 701.20a + CR 401.2: a card whose reveal caused a triggered ability stays
/// revealed until that ability leaves the stack. That lease discloses the
/// card's identity on its current object only outside a library: a library card
/// keeps its hidden projection, because showing it would also disclose its
/// position, and CR 401.2 keeps that from every player (the owner included).
/// The identity of a library-resident leased card is published only through
/// `DerivedViews::stack_revealed_cards`, which carries no object id.
fn stack_bound_reveal_unhides(state: &GameState, obj_id: ObjectId) -> bool {
    state.holds_stack_bound_reveal(obj_id)
        && state
            .objects
            .get(&obj_id)
            .is_some_and(|obj| obj.zone != Zone::Library)
}

/// CR 400.2 + CR 401.2: the library occurrences whose identity this audience's
/// projection hides. An object id in this set is a bare position handle, so no
/// viewer-copy carrier may pair it with that card's identity (name, last-known
/// snapshot, or reveal order). `None` is the unseated audience.
pub(crate) fn hidden_library_ids(state: &GameState, viewer: Option<PlayerId>) -> HashSet<ObjectId> {
    let projection = match viewer {
        Some(viewer) => identity_projection_for_viewer(state, viewer),
        None => identity_projection_for_unseated_viewer(state),
    };
    projection
        .into_iter()
        .filter(|(id, projection)| hides_library_occurrence(state, *id, *projection))
        .map(|(id, _)| id)
        .collect()
}

fn hides_library_occurrence(
    state: &GameState,
    obj_id: ObjectId,
    projection: IdentityProjection,
) -> bool {
    matches!(projection, IdentityProjection::Hidden)
        && state
            .objects
            .get(&obj_id)
            .is_some_and(|obj| obj.zone == Zone::Library)
}

/// Removes printed-card identity from a viewer projection while retaining the
/// public object identity and runtime state needed to render the game.
fn redact_backing_card(obj: &mut crate::game::game_object::GameObject) {
    obj.card_id = CardId(0);
    obj.token_rules_text = None;
    obj.attraction_lights.clear();
    obj.source_related_token_ids.clear();
    obj.spellbook.clear();
    obj.copied_solve_condition = None;
    // The condition is printed text, and an unsolved state would reveal that a face-down
    // card is a Case. A solved designation (CR 720.3b) that players saw stays;
    // `redact_face_down_marks` and `hide_card` clear the others.
    obj.case_state = obj
        .case_state
        .take()
        .filter(|case| case.is_solved)
        .map(|case| crate::game::game_object::CaseState {
            solve_condition: None,
            ..case
        });
    obj.parse_warnings.clear();
    obj.back_face = None;
    obj.set_stored_perpetual_base(None);
    // An empty record would show that the hidden card was edited.
    if obj.shown_perpetual_base().is_none() {
        obj.perpetual_pt_bases = None;
    }
    // Redacted with `back_face`. Only a double-faced copy token carries it. Such a token can be in a
    // hidden zone only between a zone change and the state-based action that removes it (CR 111.7),
    // and it can't be turned face down (CR 712.13); the redaction covers that window.
    obj.double_faced_token_alternative = None;
    // CR 400.2: a hidden card's token-ness identifies its pile position
    // (Horde libraries mix tokens and cards), so it redacts like every other
    // printed characteristic — mirroring `redact_zone_change_record`'s
    // `record.is_token = false`. The Horde-deck flag and the pinned library
    // rarity go with it: both are loader-seeded per-card metadata with no
    // public face while hidden.
    obj.is_horde_deck_token = false;
    obj.horde_library_rarity = None;
    obj.specialize_faces = None;
    obj.cleave_variant = None;
    obj.modal = None;
    obj.additional_cost = None;
    obj.strive_cost = None;
    obj.casting_restrictions.clear();
    obj.casting_options.clear();
    obj.casting_permissions.clear();
    obj.unimplemented_mechanics.clear();

    obj.base_printed_ref = None;
    obj.base_trigger_printed_origins.clear();
    // CR 400.2 + CR 708.5: the printing identifies the physical card exactly as its name does,
    // so it leaves with the name, live and base value alike.
    obj.printing = DisplayOnly::default();
    obj.base_printing = DisplayOnly::default();
}

fn redact_printed_identity(obj: &mut crate::game::game_object::GameObject) {
    redact_backing_card(obj);
    obj.base_name = HIDDEN_CARD_NAME.to_string();
    obj.is_token = false;
    obj.display_source = crate::game::game_object::DisplaySource::Card;
    obj.token_image_ref = None;
    obj.token_art = None;
}

/// CR 702.168b + CR 708.5 + CR 708.9: a face-down spell resolving onto the
/// battlefield remains face down. Keep the public `Stack -> Battlefield` move
/// event while redacting its `ZoneChangeRecord` (which carries
/// `trigger_source_context.card_id` and printed identity) for viewers who may
/// not look at the face-down object.
fn redact_face_down_zone_change_event(
    event: &mut GameEvent,
    state: &GameState,
    viewer: PlayerId,
    spectator: bool,
) {
    if let GameEvent::ZoneChanged {
        object_id,
        from: Some(Zone::Stack),
        to: Zone::Battlefield,
        record,
    } = event
    {
        let was_face_down = record
            .trigger_source_context
            .as_ref()
            .is_some_and(|ctx| ctx.face_down)
            || state
                .objects
                .get(object_id)
                .is_some_and(|obj| obj.face_down || obj.is_face_down_component());
        if was_face_down {
            let controller = state
                .objects
                .get(object_id)
                .map_or(record.arrival.controller, |obj| obj.controller);
            let may_see = matches!(state.waiting_for, WaitingFor::GameOver { .. })
                || (!spectator
                    && (viewer_has_private_access_to_player(state, viewer, controller)
                        || viewer_may_look_at_face_down(state, *object_id, &|p| {
                            viewer_has_private_access_to_player(state, viewer, p)
                        })));
            if !may_see {
                redact_zone_change_record(record);
            }
        }
    }
}

/// CR 708.3 + CR 708.5: retained entries can still carry the hidden card's identity
/// after its face-down body is covered by a public merge component.
fn redact_observed_face_down_entry_event(
    event: &mut GameEvent,
    face_down_observed_ids: &HashSet<ObjectId>,
) {
    match event {
        GameEvent::ZoneChanged {
            object_id,
            from,
            to: Zone::Battlefield,
            record,
        } if *from != Some(Zone::Graveyard)
            && face_down_observed_ids.contains(object_id)
            && record
                .trigger_source_context
                .as_ref()
                .is_some_and(|ctx| ctx.face_down) =>
        {
            redact_zone_change_record(record);
        }
        GameEvent::AbilityTriggered { causes, .. } => {
            for cause in causes {
                redact_observed_face_down_entry_event(cause, face_down_observed_ids);
            }
        }
        _ => {}
    }
}

/// CR 121.2 + CR 402.3 + CR 401.3 + CR 400.2: project a draw event for a
/// viewer without private access to the drawer. Draws happen one card at a
/// time (CR 121.2), so each `CardDrawn` becomes a single-card
/// `CardsDrawn { count: 1 }` that may also carry `hand_slot`, a display index into the hand as it
/// stands after the batch. Anyone may count the cards in another player's
/// hand and library (CR 402.3, CR 401.3), but hand and library are hidden
/// zones (CR 400.2), so the projected event carries no `object_id` and no
/// `nth_in_turn` / `nth_in_step` ordinals.
///
/// A viewer with private access to the drawer keeps the raw `CardDrawn`.
///
/// Delivery gate: `record_drawn_card` records a draw whenever the drawn object
/// leaves the library, even when a replacement leaves it outside the hand.
/// Only a card that actually arrived in the hand produces a draw flight for an
/// opponent, so look back to the LAST earlier `ZoneChanged` for the same
/// `object_id` in this batch and project only when that move's destination is
/// `Zone::Hand`. With no earlier move, or any other destination, drop the
/// event (fail closed).
fn project_card_drawn_for_viewer(
    event: &GameEvent,
    events: &[GameEvent],
    index: usize,
    state: &GameState,
    viewer: PlayerId,
) -> Option<GameEvent> {
    let GameEvent::CardDrawn {
        player_id,
        object_id,
        ..
    } = event
    else {
        return Some(event.clone());
    };
    if viewer_has_private_access_to_player(state, viewer, *player_id) {
        return Some(event.clone());
    }
    let last_earlier_destination = events[..index]
        .iter()
        .rev()
        .find_map(|earlier| match earlier {
            GameEvent::ZoneChanged {
                object_id: moved,
                to,
                ..
            } if moved == object_id => Some(*to),
            _ => None,
        });
    if last_earlier_destination != Some(Zone::Hand) {
        return None;
    }
    // Display index, not a rules concept: where this card sits in the drawer's hand after the
    // batch. A card keeps its id across zones, so the viewer cannot tell a card drawn again
    // (Timetwister) from one it kept by comparing hands. Only the last draw of an object in the
    // batch reports a slot, and only if the object ended in the hand.
    let drawn_again = events[index + 1..].iter().any(|later| {
        matches!(later, GameEvent::CardDrawn { object_id: again, .. } if again == object_id)
    });
    let hand_slot = (!drawn_again)
        .then(|| {
            state
                .players
                .iter()
                .find(|player| player.id == *player_id)?
                .hand
                .iter()
                .position(|card| card == object_id)
        })
        .flatten()
        .and_then(|slot| u32::try_from(slot).ok());
    Some(GameEvent::CardsDrawn {
        player_id: *player_id,
        count: 1,
        hand_slot,
    })
}

/// CR 400.2 + CR 708.5: projected casts keep their public stack references.
/// A viewer without private access cannot see the stable card ID or associated
/// cast facts for a face-down spell. Spectators receive the same mask on all casts.
fn redact_spell_cast_event(event: &mut GameEvent, state: &GameState, viewer: Option<PlayerId>) {
    match event {
        GameEvent::SpellCast {
            card_id,
            controller,
            object_id,
            cast_mana_value,
            cast_mana_spent,
            cast_incarnation,
            linked_exile,
        } => {
            linked_exile.clear();
            if !viewer.is_some_and(|viewer| {
                viewer_has_private_access_to_player(state, viewer, *controller)
            }) && (viewer
                .is_none_or(|viewer| !state.players.iter().any(|player| player.id == viewer))
                || state
                    .objects
                    .get(object_id)
                    .is_some_and(|object| object.face_down || object.is_face_down_component()))
            {
                *card_id = CardId(0);
                *cast_mana_value = None;
                *cast_mana_spent = None;
                *cast_incarnation = None;
            }
        }
        GameEvent::SpellCopied {
            card_id,
            controller,
            object_id,
            original_id,
        } => {
            if state
                .objects
                .get(original_id)
                .is_some_and(|object| object.face_down || object.is_face_down_component())
                || (!viewer.is_some_and(|viewer| {
                    viewer_has_private_access_to_player(state, viewer, *controller)
                }) && (viewer
                    .is_none_or(|viewer| !state.players.iter().any(|player| player.id == viewer))
                    || state
                        .objects
                        .get(object_id)
                        .is_some_and(|object| object.face_down)))
            {
                *card_id = CardId(0);
            }
        }
        GameEvent::LandPlayed { linked_exile, .. } => linked_exile.clear(),
        GameEvent::AbilityTriggered { causes, .. } => {
            for cause in causes {
                redact_spell_cast_event(cause, state, viewer);
            }
        }
        _ => {}
    }
}

/// CR 400.2 + CR 724.4: Remove private hand arrival linkage from retained event
/// history before it can follow a live visibility grant.
fn project_pile_hand_history(record: &mut ZoneChangeRecord, viewer: Option<PlayerId>) {
    if record
        .pile_hand_controller
        .take()
        .is_some_and(|controller| {
            viewer.is_none_or(|viewer| viewer != record.arrival.owner && viewer != controller)
        })
    {
        record.object_id = ObjectId(0);
        record.entered_incarnation = None;
        redact_zone_change_record(record);
    }
}

fn project_retained_pile_event(event: &mut GameEvent, viewer: Option<PlayerId>) {
    match event {
        GameEvent::LibraryPileDisclosed(disclosure) => **disclosure = disclosure.for_viewer(viewer),
        GameEvent::ZoneChanged {
            object_id, record, ..
        } if record.pile_hand_controller.is_some() => {
            project_pile_hand_history(record, viewer);
            *object_id = record.object_id;
        }
        GameEvent::AbilityTriggered { causes, .. } => {
            for cause in causes {
                project_retained_pile_event(cause, viewer);
            }
        }
        _ => {}
    }
}

/// The retained event shapes that carry a `ZoneChangeRecord` or a `TriggerSourceContext`:
/// `ZoneChanged`, `CreatureExploited` (the sacrificed victim's record) and
/// `SagaChapterAbilityResolved` (the Saga's latched trigger-source context). A record whose
/// object is hidden is redacted whole; otherwise only its private context data and engine
/// copy observation are removed. The Saga context is never redacted whole here.
fn redact_hidden_zone_change_event(event: &mut GameEvent, hidden_ids: &HashSet<ObjectId>) {
    match event {
        GameEvent::ZoneChanged {
            object_id,
            record,
            from: _,
            to: _,
        } => {
            if hidden_ids.contains(object_id) {
                redact_zone_change_record(record);
            } else {
                redact_public_zone_change_record(record, hidden_ids);
            }
        }
        GameEvent::CreatureExploited {
            exploiter: _,
            exploiter_incarnation: _,
            sacrificed,
            record,
        } => {
            if hidden_ids.contains(sacrificed) {
                redact_zone_change_record(record);
            } else {
                redact_public_zone_change_record(record, hidden_ids);
            }
        }
        GameEvent::SagaChapterAbilityResolved {
            saga,
            controller: _,
            chapter: _,
            final_chapter: _,
        } => {
            redact_source_context(saga, hidden_ids);
        }
        // CR 400.2 + CR 708.5: an observer's `AbilityTriggered` event nests the
        // observed firing's cause events; each is hidden exactly as the same
        // event is at top level.
        GameEvent::AbilityTriggered { causes, .. } => {
            for cause in causes {
                redact_hidden_zone_change_event(cause, hidden_ids);
            }
        }
        _ => {}
    }
}

/// CR 400.2 + CR 708.5: redacts the cause records an `AbilityTriggered` event nests,
/// against `hidden_ids` (the viewer's hidden and face-down ids). No-op for every other
/// event.
fn redact_ability_triggered_causes(event: &mut GameEvent, hidden_ids: &HashSet<ObjectId>) {
    if let GameEvent::AbilityTriggered { causes, .. } = event {
        for cause in causes {
            redact_hidden_zone_change_event(cause, hidden_ids);
        }
    }
}

/// CR 601.2h + CR 106.3 + CR 400.2 (and, for the linked-exile vector, CR 406.3 + CR 406.3a +
/// CR 607.2a): a spell's payment snapshots name the source of each mana spent, as that source existed when the mana was paid. The cast object stays public,
/// but a source that has since moved into a zone the viewer cannot see is a hidden card: its
/// entry keeps `source_id` and its slot (vector length and order are payment facts), and
/// only its last-known identity (`lki`) is blanked. Entries naming a visible source are
/// untouched, as are the spell's `mana_spent_to_cast*` / `colors_spent_to_cast` facts.
///
/// Accepted display divergence: a derived "mana from a <type> source" quantity computed on
/// the projected state reads the blanked types of a hidden source. Those quantities are
/// rules decisions evaluated on authoritative state, never on the projection.
///
/// The same carriers (every `ZoneChangeRecord` of a visible object and every
/// `TriggerSourceContext`) also latch `linked_exile_snapshot`, the cards linked as exiled
/// with the source (CR 603.10a). A member whose `exiled_id` is a hidden card (a face-down
/// hideaway card the viewer may not look at, CR 406.3) keeps its slot, id and owner and has
/// only its `mana_value` zeroed (`redact_linked_exile_snapshot`); the same hidden-id set
/// decides both, so an authorized looker keeps real values. A record of a hidden object is
/// anonymised whole, as before. Accepted display divergence: a quantity such as 'total mana
/// value of cards exiled with this' computed on the projected state reads 0 for a hidden
/// member; rules decisions run on authoritative state.
///
/// Carriers covered: public `objects`; public departed stack spells (object and entry
/// ability); the zone-change and sacrifice ledgers; a `Duration::UntilEvent` effect's
/// `duration_event_source`; the `ZoneChanged`, `CreatureExploited` and
/// `SagaChapterAbilityResolved` events held as a stack or resolving entry's
/// `trigger_event`, in `stack_trigger_event_batches`, `current_trigger_event(s)`,
/// `pending_trigger_event_batch`, `pending_attack_trigger_events`,
/// `consumed_before_priority_trigger_events`, `deferred_entry_events` (event; its
/// `held_triggers` are cleared for every audience), `unsettled_entry_batch_events`, a paused
/// player-scope sacrifice's `deferred_events`, the pending trigger's `trigger_event`, a
/// deferred or ordering trigger context's `trigger_event` and `trigger_events` and a
/// context's `causes`, the
/// `trigger_event` of the `TriggerTargetSelection` (with its `trigger_events`),
/// `UnlessPayment`, `UnlessPaymentChooseCost`, `ChooseObjectsSelection` and
/// `EachPlayerCopyChosenSelection` prompts, and as a creation look-back event; and
/// `ResolvedAbility::trigger_source` (with its sub/else chain) on stack and resolving
/// entries and on delayed, pending, deferred and ordering triggers; plus every retained
/// `ResolvedAbility` or `PendingManaAbility` reachable by a viewer: the
/// `pending_effect`/`ability`/`pending_ability` of the prompts that hold one
/// (`UnlessPayment`, `UnlessPaymentChooseCost`, `WardDiscardChoice`,
/// `WardSacrificeChoice`, `UnlessBounceChoice`, `ExploreChoice`, `ReturnAsAuraTarget`,
/// `MoveCountersDistribution`, `RemoveCountersChoice`, `MultiTargetSelection`,
/// `RepeatDecision`, `ClashChooseOpponent`, `ChooseFromZoneOpponentChooser`), the
/// `PendingCast` of `pending_cast` and of casting prompts, the `PendingManaAbility`
/// `resume`/`cost_move_resume` (and the `trigger_event` of an unless-payment resume) held
/// by `PayManaAbilityMana`, `ManaAbilityManaPayment`, `PayAmountChoice`, `PayCost`,
/// `CollectEvidenceChoice` and `ChooseManaColor`, `ManaChoiceContext::ResolvingEffect`,
/// `CollectEvidenceResume::Effect`,
/// and the roots `pending_player_scope_sacrifice_choice`,
/// `pending_player_scope_choice`, `pending_player_scope_unless_payment`,
/// `pending_simultaneous_unless` (with its `trigger_event`),
/// `pending_player_scope_unless_punishment`, `pending_scoped_library_search`,
/// `pending_library_search_delivery`, `epic_effects` and the prevention riders of
/// `replacement_continuations`, which every shield's `runtime_execute` names
/// (`redact_waiting_for_payment`, `redact_paused_ability_payment`). Applied
/// after every `WaitingFor` rebuild so no rebuild re-clones an unredacted prompt.
///
/// Not carriers because no viewer receives them: `pending_cost_move_resume`,
/// `pending_deferred_life_cost_resume`, `pending_triggered_mana_resume`,
/// `pending_discard_batch`, `pending_single_discard`, `pending_cleanup_discards`,
/// `resolution_stack` and the other private resume cursors
/// cleared above, `payment_transaction` (`None` in every projection); not serialized:
/// `pending_discard_for_cost`, `resolving_player_scope_tail`,
/// `resolving_created_token_seats`;
/// `return_result_frames`, `LogicalZoneChangeGroup` latches and
/// `ResolvedCommands.zone_change_record` (cleared with `resolution_stack` /
/// `resolved_rules_journal`), `NamedChoiceSource.context` and `OpponentGuessOwner.context`
/// (cleared for every viewer); `created_tokens_this_turn` records carry no linked-exile
/// vector by construction.
///
/// Out of scope: the `cast_cost_paid_object` family (`GameObject`, `TriggerSourceContext`,
/// `PendingManaAbility.cost_paid_object`, `SpellContext.cost_paid_object(s)`/
/// `effect_context_object`/`amassed_army_object`), a different payload
/// (`CostPaidObjectSnapshot`) and writer set; event carriers outside the loops above;
/// raw-event transport; stable-id tracking and `proposer_hidden_view` (#9377 section 1).
///
/// The payment wire census covers only the `mana_spent_source_snapshots` key;
/// `assert_linked_exile_census` in the 9377 integration file covers `linked_exile_snapshot`.
fn redact_payment_source_snapshots(
    snapshots: &mut [crate::types::game_state::ManaSpentSourceSnapshot],
    hidden_ids: &HashSet<ObjectId>,
) {
    for snapshot in snapshots.iter_mut() {
        let crate::types::game_state::ManaSpentSourceSnapshot { source_id, lki } = snapshot;
        if hidden_ids.contains(source_id) {
            redact_lki_snapshot(lki);
        }
    }
}

/// A hidden member keeps its slot; only its mana value identifies the card (CR 406.3a).
fn redact_linked_exile_members(
    members: &mut [crate::types::game_state::LinkedExileSnapshot],
    hidden_ids: &HashSet<ObjectId>,
) {
    for member in members.iter_mut() {
        if hidden_ids.contains(&member.exiled_id) {
            redact_linked_exile_snapshot(member);
        }
    }
}

/// Read-only twin of `redact_linked_exile_members`: does any member name a hidden card?
fn linked_exile_names_hidden_member(
    members: &[crate::types::game_state::LinkedExileSnapshot],
    hidden_ids: &HashSet<ObjectId>,
) -> bool {
    members
        .iter()
        .any(|member| hidden_ids.contains(&member.exiled_id))
}

/// Blanks the hidden-source payment entries and zeroes hidden linked-exile members of one
/// latched source context.
fn redact_source_context_hidden_members(
    context: &mut crate::types::game_state::TriggerSourceContext,
    hidden_ids: &HashSet<ObjectId>,
) {
    if !hidden_ids.is_empty() {
        redact_payment_source_snapshots(&mut context.mana_spent_source_snapshots, hidden_ids);
        redact_linked_exile_members(&mut context.linked_exile_snapshot, hidden_ids);
    }
    if context.face_down || hidden_ids.contains(&context.identity.reference.object_id) {
        context.case_state = None;
        crate::game::effects::spellbook::clear_source_books(context);
    }
}

/// Saved contexts do not record why a source was face down. Live object
/// projections own disclosure of Class and Case marks, not these snapshots.
fn redact_source_context(
    context: &mut crate::types::game_state::TriggerSourceContext,
    hidden_ids: &HashSet<ObjectId>,
) {
    context.case_state = None;
    context.class_level = None;
    redact_source_context_hidden_members(context, hidden_ids);
}

fn source_context_needs_redaction(
    context: &crate::types::game_state::TriggerSourceContext,
    hidden_ids: &HashSet<ObjectId>,
) -> bool {
    context.case_state.is_some()
        || context.class_level.is_some()
        || source_context_names_hidden_member(context, hidden_ids)
}

/// Read-only twin of `redact_source_context_hidden_members`: does the context name a hidden
/// mana source or a hidden linked-exile member?
fn source_context_names_hidden_member(
    context: &crate::types::game_state::TriggerSourceContext,
    hidden_ids: &HashSet<ObjectId>,
) -> bool {
    payment_names_hidden_source(&context.mana_spent_source_snapshots, hidden_ids)
        || linked_exile_names_hidden_member(&context.linked_exile_snapshot, hidden_ids)
        || ((context.face_down || hidden_ids.contains(&context.identity.reference.object_id))
            && (context.case_state.is_some()
                || crate::game::effects::spellbook::source_has_book(context)))
}

/// A zone-change record of a public object latches the object's payment snapshots inside its
/// trigger-source context, and the cards linked as exiled with it both on the record and in
/// that context. Remove the engine-only copy data and project those snapshots.
fn redact_public_zone_change_record(
    record: &mut crate::types::game_state::ZoneChangeRecord,
    hidden_ids: &HashSet<ObjectId>,
) {
    record.departure_copy = None;
    if !hidden_ids.is_empty() {
        redact_linked_exile_members(&mut record.linked_exile_snapshot, hidden_ids);
    }
    if let Some(context) = record.trigger_source_context.as_mut() {
        redact_source_context(context, hidden_ids);
    }
}

/// Redact a resolved ability's latched source context and payment snapshots
/// across its whole sub/else chain.
fn redact_ability_payment(
    ability: &mut crate::types::ability::ResolvedAbility,
    hidden_ids: &HashSet<ObjectId>,
) {
    redact_ability_payment_with(ability, hidden_ids, redact_source_context);
}

fn redact_ability_payment_with(
    ability: &mut crate::types::ability::ResolvedAbility,
    hidden_ids: &HashSet<ObjectId>,
    redact_context: impl Fn(&mut crate::types::game_state::TriggerSourceContext, &HashSet<ObjectId>)
        + Copy,
) {
    // CR 602.2a + CR 602.5c: the announcement-bound usage key and the
    // activation record are engine authority — never shown to a viewer.
    // Cleared on every prompt-held carrier, including resolving abilities,
    // before the trigger-source payment entries below.
    ability.announced_usage_key = None;
    ability.context.granted_activation_mana_spending = None;
    ability.activation_record = None;
    // CR 708.5: the source may be face down by now. Only the engine's token lookup reads this card.
    ability.context.copied_face = None;
    // CR 400.2: a spellbook list names the card it is printed on.
    if hidden_ids.contains(&ability.source_id) {
        crate::game::effects::spellbook::clear_ability_books(ability);
    }
    if let Some(context) = ability.trigger_source.as_mut() {
        redact_context(context, hidden_ids);
    }
    if let Some(noted) = ability.noted_mana_payment.as_mut() {
        redact_payment_source_snapshots(&mut noted.mana_spent_source_snapshots, hidden_ids);
    }
    for (_, child) in ability.child_links_mut() {
        redact_ability_payment_with(child, hidden_ids, redact_context);
    }
}

/// Read-only twin of `redact_payment_source_snapshots`: does any entry name a hidden source?
/// Payment only; a source context's selectors ask `source_context_names_hidden_member`,
/// which also asks about hidden linked-exile members.
fn payment_names_hidden_source(
    snapshots: &[crate::types::game_state::ManaSpentSourceSnapshot],
    hidden_ids: &HashSet<ObjectId>,
) -> bool {
    snapshots
        .iter()
        .any(|snapshot| hidden_ids.contains(&snapshot.source_id))
}

/// Read-only selector for a latched ability tree. The caller chooses whether
/// marks alone are enough to require editing the snapshot.
fn ability_payment_needs_redaction(
    ability: &crate::types::ability::ResolvedAbility,
    hidden_ids: &HashSet<ObjectId>,
    context_needs_redaction: impl Fn(&crate::types::game_state::TriggerSourceContext, &HashSet<ObjectId>) -> bool
        + Copy,
) -> bool {
    (hidden_ids.contains(&ability.source_id) && crate::game::effects::spellbook::has_book(ability))
        || ability
            .trigger_source
            .as_ref()
            .is_some_and(|context| context_needs_redaction(context, hidden_ids))
        || ability.noted_mana_payment.as_ref().is_some_and(|noted| {
            payment_names_hidden_source(&noted.mana_spent_source_snapshots, hidden_ids)
        })
        || ability.child_links().any(|(_, child)| {
            ability_payment_needs_redaction(child, hidden_ids, context_needs_redaction)
        })
}

/// A paused cast keeps its spell ability; blank only its hidden-source payment entries and
/// hidden linked-exile members' mana values, and mask `card_id` / `alternative_cost_keyword`
/// when the cast object's identity is hidden from this viewer (CR 708.5). Its commit
/// finalization is server authority.
fn redact_pending_cast_payment(
    pending: &mut crate::types::game_state::PendingCast,
    hidden_ids: &HashSet<ObjectId>,
    hidden_identity_ids: &HashSet<ObjectId>,
    selection_is_private: &impl Fn(ObjectId) -> bool,
) {
    redact_ability_payment(&mut pending.ability, hidden_ids);
    pending.linked_exile.clear();
    pending.prepaid_finalization = None;
    // CR 400.2 + CR 402.3: a hand card held for a deferred exile cost stays
    // private until the commit, even when the viewer knows the card.
    for exile in pending.deferred_exiled_objects.iter_mut() {
        exile.object_ids.retain(|&id| !selection_is_private(id));
    }
    // Dropped early in the projection too, but a prompt rebuilt from the full state since
    // then has it again. It holds a copy of the announced ability.
    pending.activation_trigger_collection = None;
    if hidden_identity_ids.contains(&pending.object_id) {
        pending.card_id = CardId(0);
        pending.alternative_cost_keyword = None;
    }
}

/// A paused mana ability keeps the ability it pays for in its resume cursors. Its
/// `cost_paid_object` is the out-of-scope `CostPaidObjectSnapshot` sibling (see
/// `redact_payment_source_snapshots`).
fn redact_pending_mana_ability_payment(
    pending: &mut crate::types::game_state::PendingManaAbility,
    hidden_ids: &HashSet<ObjectId>,
    face_down_ids: &HashSet<ObjectId>,
) {
    // CR 602.2a + CR 602.5c: the paused mana ability's own announced usage
    // key is engine authority — never shown to a viewer. The single
    // choke point: every owner call site routes through here.
    pending.announced_usage_key = None;
    pending.granted_activation_payment = None;
    pending.selected_taps_for_mana.clear();
    // CR 400.2 + CR 613.1f: the activation-time definition snapshot is a
    // stamped clone like the TCE grant payloads — a mana ability a hidden-zone
    // provider donated (Thranduil holding a graveyard Elf's ability) names the
    // provider once the activation pauses at a prompt. Walk the same node axis
    // as the object/TCE walks; nested pendings recurse through this choke
    // point via `ManaAbilityManaPayment`. Projection only.
    if let Some(snapshot) = pending.ability_snapshot.as_mut() {
        granter_symbols_mut::each_node(DefinitionNodeMut::Ability(snapshot), &mut |node| {
            redact_granter_lineage_node(node, hidden_ids);
        });
    }
    redact_mana_ability_resume_payment(&mut pending.resume, hidden_ids, face_down_ids);
    if let Some(resume) = pending.cost_move_resume.as_mut() {
        redact_mana_ability_resume_payment(resume, hidden_ids, face_down_ids);
    }
}

/// CR 118.12a + CR 605.3b: an unless-payment (or effect cost) paid through a mana ability
/// that paused keeps the paused ability, and an unless-payment keeps its trigger event. A
/// mana ability activated inside another's payment window keeps that outer
/// `PendingManaAbility`, redacted the same way.
fn redact_mana_ability_resume_payment(
    resume: &mut crate::types::game_state::ManaAbilityResume,
    hidden_ids: &HashSet<ObjectId>,
    face_down_ids: &HashSet<ObjectId>,
) {
    use crate::types::game_state::ManaAbilityResume;
    match resume {
        ManaAbilityResume::UnlessPayment {
            pending_effect,
            trigger_event,
            ..
        } => {
            pending_effect.terminal_report = None;
            redact_ability_payment(pending_effect, hidden_ids);
            if let Some(event) = trigger_event.as_mut() {
                redact_hidden_zone_change_event(event, hidden_ids);
            }
        }
        ManaAbilityResume::EffectPayCost { ability, .. } => {
            redact_ability_payment(ability, hidden_ids);
        }
        // CR 605.3a: the outer mana ability whose payment window this one was activated in.
        ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } => redact_pending_mana_ability_payment(pending_mana_ability, hidden_ids, face_down_ids),
        ManaAbilityResume::OptionalEffectPayment {
            source_id,
            source_display_name,
            ..
        } if hidden_ids.contains(source_id) || face_down_ids.contains(source_id) => {
            *source_display_name = Default::default();
        }
        // CR 400.2 + CR 702.143a: a foretell card in hand is in a hidden zone,
        // and its effective foretell cast cost is not public information. Zero
        // it for viewers who cannot see the card; the {2} payment cost is public.
        ManaAbilityResume::Foretell {
            object_id, cost, ..
        } if hidden_ids.contains(object_id) => {
            *cost = crate::types::mana::ManaCost::generic(0);
        }
        // Keep this complete rather than using a catch-all: a new resume must decide
        // whether it retains an ability. None of these holds one.
        ManaAbilityResume::Priority
        | ManaAbilityResume::CompanionToHand { .. }
        | ManaAbilityResume::PlanarDieRoll { .. }
        | ManaAbilityResume::TurnFaceUp { .. }
        | ManaAbilityResume::EndContinuousEffect { .. }
        | ManaAbilityResume::RoomUnlock { .. }
        | ManaAbilityResume::Foretell { .. }
        | ManaAbilityResume::ManaPayment { .. }
        | ManaAbilityResume::ManaSourceSelection { .. }
        | ManaAbilityResume::CombatTaxPayment { .. }
        // CR 608.2d + CR 400.2: the parked optional-effect prompt carries
        // display fields, including the captured source name; the resolution
        // authority stays in the parked `OptionalEffectFrame` on the
        // resolution stack.
        | ManaAbilityResume::OptionalEffectPayment { .. }
        | ManaAbilityResume::PhyrexianCastPayment { .. }
        | ManaAbilityResume::FinalizePendingManaPayment { .. } => {}
    }
}

/// A mana color choice keeps either the paused mana ability or the resolving ability.
fn redact_mana_choice_context_payment(
    context: &mut crate::types::game_state::ManaChoiceContext,
    hidden_ids: &HashSet<ObjectId>,
    face_down_ids: &HashSet<ObjectId>,
) {
    use crate::types::game_state::ManaChoiceContext;
    match context {
        ManaChoiceContext::ManaAbility(pending) => {
            redact_pending_mana_ability_payment(pending, hidden_ids, face_down_ids);
        }
        ManaChoiceContext::ResolvingEffect(ability) => redact_ability_payment(ability, hidden_ids),
    }
}

/// CR 601.2h + CR 113.7a + CR 400.2: a prompt that pauses a resolving or casting ability
/// retains that ability, including the payment snapshots and linked-exile members its
/// `trigger_source` latched. The prompt reaches every viewer, so a hidden mana source's
/// entry is blanked there and a hidden linked-exile member's mana value is zeroed; the
/// public ability spine (source, controller, effect, targets, description) is kept. The
/// authoritative prompt keeps the full ability for resolution (CR 608.2h).
///
/// This match is NOT exhaustive: it lists the carrier variants and falls through a
/// wildcard arm for every variant that retains no `ResolvedAbility`, `PendingCast` or
/// `PendingManaAbility`. That is deliberate, so this function adds no arm for the loop
/// shortcut prompt and the loop-shortcut writer census
/// (tests/integration/loop_shortcut_offer_writer_census.rs) stays unchanged. A future
/// `WaitingFor` variant that holds a `ResolvedAbility` or `PendingCast` must be added here
/// by hand: the compiler will not flag it, and the independent JSON key-walk oracle in
/// `paused_ability_carriers_blank_only_hidden_mana_source_payment_snapshots` only checks
/// the variants it seeds. A `WaitingFor` field of type `ResolvedAbility`, `PendingCast`,
/// `PendingManaAbility`, `ManaAbilityResume`, `CostResume`, `CollectEvidenceResume` or
/// `ManaChoiceContext` must be listed here or in `pending_cast_mut`; the compiler does not
/// enforce it.
fn redact_waiting_for_payment(
    waiting_for: &mut WaitingFor,
    hidden_ids: &HashSet<ObjectId>,
    hidden_identity_ids: &HashSet<ObjectId>,
    face_down_ids: &HashSet<ObjectId>,
    selection_is_private: &impl Fn(ObjectId) -> bool,
) {
    use crate::types::game_state::{CollectEvidenceResume, CostResume};
    // Every casting prompt that holds a `PendingCast` (including a `PayCost` spell resume
    // and a casting `CollectEvidenceChoice`); the match below covers only the rest.
    if let Some(pending) = waiting_for.pending_cast_mut() {
        redact_pending_cast_payment(
            pending,
            hidden_ids,
            hidden_identity_ids,
            selection_is_private,
        );
    }
    match waiting_for {
        WaitingFor::DistributeAmong {
            scope: DistributionScope::ResolutionCandidates { pending_effect },
            ..
        } => redact_ability_payment(pending_effect, hidden_ids),
        WaitingFor::UnlessPayment { pending_effect, .. }
        | WaitingFor::UnlessPaymentChooseCost { pending_effect, .. }
        | WaitingFor::WardDiscardChoice { pending_effect, .. }
        | WaitingFor::WardSacrificeChoice { pending_effect, .. }
        | WaitingFor::UnlessBounceChoice { pending_effect, .. }
        | WaitingFor::UnlessBlightChoice { pending_effect, .. }
        => {
            pending_effect.terminal_report = None;
            redact_ability_payment(pending_effect, hidden_ids);
        }
        WaitingFor::ExploreChoice { pending_effect, .. }
        | WaitingFor::ReturnAsAuraTarget { pending_effect, .. }
        | WaitingFor::MoveCountersDistribution { pending_effect, .. }
        => {
            redact_ability_payment(pending_effect, hidden_ids);
        }
        WaitingFor::RemoveCountersChoice { available, pending_effect, result_producer, .. } => {
            available.retain(|row| !hidden_ids.contains(&row.object_id));
            *result_producer = None;
            redact_ability_payment(pending_effect, hidden_ids);
        }
        WaitingFor::MultiTargetSelection {
            pending_ability, ..
        }
        // CR 400.2: the batch-semantics token-host pause
        // (`effects/token.rs` clones the raw creating ability into
        // `pending_ability`) carries the same trigger-source payment
        // snapshots as the multi-target pause and needs the same
        // viewer-keyed redaction — otherwise a hidden cost-paid mana
        // source leaks to opponents and unseated viewers.
        | WaitingFor::ChooseTokenHost {
            pending_ability, ..
        } => redact_ability_payment(pending_ability, hidden_ids),
        WaitingFor::RepeatDecision { ability, .. }
        | WaitingFor::ClashChooseOpponent { ability, .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { ability, .. } => {
            redact_ability_payment(ability, hidden_ids);
        }
        // CR 605.3a + CR 117.1d: both the hybrid-choice prompt and the payment window hold
        // the activation (and, through its resume cursors, the outer ability it pays for).
        WaitingFor::PayManaAbilityMana {
            pending_mana_ability,
            ..
        }
        | WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        } => redact_pending_mana_ability_payment(pending_mana_ability, hidden_ids, face_down_ids),
        // CR 605.3b: a reveal selection inside a mana ability's immediate
        // resolution (Metalworker) carries the paused activation.
        WaitingFor::PayAmountChoice {
            pending_mana_ability,
            ..
        }
        | WaitingFor::RevealChoice {
            pending_mana_ability,
            ..
        } => {
            if let Some(pending) = pending_mana_ability.as_deref_mut() {
                redact_pending_mana_ability_payment(pending, hidden_ids, face_down_ids);
            }
        }
        WaitingFor::ChooseManaColor { context, .. } => {
            redact_mana_choice_context_payment(context, hidden_ids, face_down_ids);
        }
        WaitingFor::PayCost { resume, .. } => match resume {
            CostResume::ManaAbility { mana_ability } => {
                redact_pending_mana_ability_payment(mana_ability, hidden_ids, face_down_ids);
            }
            // The spell resumes are the `pending_cast_mut()` call above.
            // `TeamTapPayment`'s creature ids are public board state (already
            // surfaced as prompt `choices`) and its cost filter is card text
            // (public, like an `UnlessPayment` cost) — but its carried
            // resolving ability needs the same viewer-keyed redaction as
            // every other carried ability.
            CostResume::Spell { .. }
            | CostResume::SpellCost { .. }
            | CostResume::Resolution
            | CostResume::TurnFaceUp { .. } => {}
            CostResume::TeamTapPayment { ability, .. } => {
                redact_ability_payment(ability, hidden_ids);
            }
        },
        WaitingFor::CollectEvidenceChoice { resume, .. } => match resume.as_mut() {
            CollectEvidenceResume::Effect { pending_ability } => {
                redact_ability_payment(pending_ability, hidden_ids);
            }
            // Carries only the source id: no ability payment to redact.
            CollectEvidenceResume::Resolution { .. } => {}
            CollectEvidenceResume::ManaAbility {
                pending_mana_ability,
            } => redact_pending_mana_ability_payment(pending_mana_ability, hidden_ids, face_down_ids),
            // The casting resume is the `pending_cast_mut()` call above.
            CollectEvidenceResume::Casting { .. } => {}
        },
        // Deliberate wildcard (see the doc comment): every other variant leaves nothing for
        // this match to redact. A casting prompt's `PendingCast` is the `pending_cast_mut()`
        // call above; a `ChooseOneOfBranch` / `DigRestSplitChoice` `continuation` is cleared
        // for every viewer earlier in the projection and its `completion` is dropped by the
        // every-viewer rebuild of the prompt; the rest retain no `ResolvedAbility`,
        // `PendingCast` or `PendingManaAbility`.
        _ => {}
    }
}

/// CR 601.2h + CR 113.7a + CR 400.2: the root-held paused abilities every viewer receives
/// (a paused cast, a player-scope sacrifice, return or unless-payment, a scoped library search and
/// its delivery, an Epic spell copy, and a resolution-installed prevention rider,
/// CR 615.5). Only hidden-source payment entries are blanked and hidden linked-exile
/// members' mana values zeroed, except that a `replacement_continuations` entry no shield
/// names any more is blanked whole once it names a hidden object.
fn redact_paused_ability_payment(
    state: &mut GameState,
    hidden_ids: &HashSet<ObjectId>,
    hidden_identity_ids: &HashSet<ObjectId>,
    selection_is_private: &impl Fn(ObjectId) -> bool,
) {
    if let Some(pending) = state.pending_cast.as_deref_mut() {
        redact_pending_cast_payment(
            pending,
            hidden_ids,
            hidden_identity_ids,
            selection_is_private,
        );
    }
    if let Some(choice) = state.pending_player_scope_sacrifice_choice.as_mut() {
        redact_ability_payment(&mut choice.ability, hidden_ids);
        choice.completion.departure_snapshots.clear();
    }
    if let Some(choice) = state.pending_player_scope_choice.as_mut() {
        redact_ability_payment(&mut choice.ability, hidden_ids);
    }
    if let Some(pending) = state.pending_player_scope_unless_payment.as_deref_mut() {
        pending.pending_effect.terminal_report = None;
        redact_ability_payment(&mut pending.pending_effect, hidden_ids);
    }
    if let Some(poll) = state.pending_simultaneous_unless.as_deref_mut() {
        redact_ability_payment(&mut poll.ability, hidden_ids);
    }
    if let Some(poll) = state.pending_player_scope_unless_punishment.as_deref_mut() {
        poll.terminal_report = None;
        redact_ability_payment(&mut poll.ability, hidden_ids);
    }
    if let Some(search) = state.pending_scoped_library_search.as_mut() {
        redact_ability_payment(&mut search.ability, hidden_ids);
        if let Some(after_scope) = search.after_scope.as_deref_mut() {
            redact_ability_payment(after_scope, hidden_ids);
        }
    }
    if let Some(crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
        after_scope: Some(after_scope),
        ..
    }) = state.pending_library_search_delivery.as_deref_mut()
    {
        redact_ability_payment(after_scope, hidden_ids);
    }
    for epic in &mut state.epic_effects {
        redact_ability_payment(&mut epic.spell, hidden_ids);
    }
    // CR 615.5 + CR 400.2: the arena keeps every rider for the rest of the game, including
    // riders whose shield ended and riders whose host this projection hid (`hide_card` ran
    // above and cleared the host's definitions). An entry that no `runtime_execute` in the
    // projected state names, and that names a hidden object as its source, or whose latched
    // source context names a hidden mana source or linked-exile member, becomes an inert
    // `NoOp` with source `ObjectId(0)`, so a single snapshot
    // cannot pair that hidden id with the rider's effect. Its position stays, because live
    // handles resolve by position. A rider some definition still names keeps the payment
    // redaction below unchanged. When no rider names a hidden object, the reference walk
    // is skipped.
    let hidden_source_riders: Vec<usize> = state
        .replacement_continuations
        .iter()
        .enumerate()
        .filter(|(_, rider)| {
            hidden_ids.contains(&rider.source_id)
                || ability_payment_needs_redaction(
                    rider,
                    hidden_ids,
                    source_context_names_hidden_member,
                )
        })
        .map(|(index, _)| index)
        .collect();
    if !hidden_source_riders.is_empty() {
        // A state that fails to serialize cannot reach a viewer; an empty set blanks
        // every candidate, so the failure reveals nothing.
        let referenced = state
            .referenced_replacement_continuations()
            .unwrap_or_default();
        for index in hidden_source_riders {
            if referenced.contains(&(index as u64)) {
                continue;
            }
            if let Some(rider) = state.replacement_continuations.get_mut(index) {
                *rider = crate::types::ability::ResolvedAbility::new(
                    crate::types::ability::Effect::NoOp,
                    Vec::new(),
                    ObjectId(0),
                    rider.controller,
                );
            }
        }
    }
    for index in 0..state.replacement_continuations.len() {
        let rider = &state.replacement_continuations[index];
        if rider.context.copied_face.is_some()
            || ability_payment_needs_redaction(rider, hidden_ids, source_context_needs_redaction)
        {
            if let Some(rider) = state.replacement_continuations.get_mut(index) {
                redact_ability_payment(rider, hidden_ids);
            }
        }
    }
}

/// CR 400.2 + CR 400.7: id-keyed history that names an object the viewer cannot identify.
///
/// `hide_card` blanks the object itself, but the engine keeps the `ObjectId` stable across
/// zone moves, so every side table keyed by (or recording) that id would otherwise let an
/// observer holding a single snapshot read the hidden card's name or mana value.
///
/// Policy, per table:
/// - id-keyed LKI (`lki_cache`, `lki_by_incarnation`, `lki_copiable_values`,
///   `lki_copiable_values_by_incarnation`, `departed_stack_spells`, and `linked_exile_lki`
///   keyed by a hidden source) is dropped;
/// - a departed activated ability whose source is hidden from the viewer is dropped (the
///   same rule as a departed spell keyed by a hidden id: once the ability left the stack,
///   its CR 701.20a reveal or its source's public zone is gone);
/// - a hidden `linked_exile_lki` member keeps its slot (the per-source count is read) but
///   loses its mana value, and the same rule applies to the `linked_exile_snapshot` vectors
///   nested in zone-change records and source contexts;
/// - cast-history records keep every characteristic the cast-history cost and count readers
///   filter on, and lose only the name and the id link (`redact_spell_cast_record`);
/// - the turn's entry, sacrifice, damage, attack-declaration and counter-added ledgers keep
///   every record (counts are preserved) with the hidden object's identifying fields blanked;
/// - a public departed stack spell keeps its entry; only the payment snapshots naming a
///   hidden mana source are blanked (`redact_payment_source_snapshots`) and, in its entry
///   ability's latched source contexts, the hidden linked-exile members' mana values are zeroed.
///
/// Accepted limitation: the battlefield-entry, sacrifice, damage and counter-added ledgers
/// are blanked projection-wide, including the characteristic columns (`core_types`, mana
/// value) their cost and condition readers filter on. A derived view computed on the
/// projected state (`derive_views`, e.g. a displayed cost reduced by "a creature entered
/// under your control this turn") can therefore differ from the authoritative value when the only
/// matching record names a hidden id. The divergence is limited to DISPLAY-only derived
/// views over a hidden-id record; rules decisions read authoritative state. This follows
/// the accepted `zone_changes_this_turn` / `redact_zone_change_record` precedent.
///
/// CR 400.2 + CR 613.1f: blank the hidden lineage stamps on one definition
/// node. Ability nodes carry the head stamp plus the re-donation chain;
/// trigger, static, and replacement nodes carry a head stamp only. Shared by
/// the object-ability walk and the transient-effect walk below.
fn redact_granter_lineage_node(node: DefinitionNodeMut<'_>, hidden_ids: &HashSet<ObjectId>) {
    let stamp_names_hidden = |stamp: Option<ObjectIncarnationRef>| {
        stamp.is_some_and(|s| hidden_ids.contains(&s.object_id))
    };
    match node {
        DefinitionNodeMut::Ability(def) => {
            if stamp_names_hidden(def.granting_object) {
                def.granting_object = None;
            }
            def.grant_chain
                .retain(|stamp| !hidden_ids.contains(&stamp.object_id));
        }
        DefinitionNodeMut::Trigger(def) => {
            if stamp_names_hidden(def.granting_object) {
                def.granting_object = None;
            }
        }
        DefinitionNodeMut::Static(def) => {
            if stamp_names_hidden(def.granting_object) {
                def.granting_object = None;
            }
        }
        DefinitionNodeMut::Replacement(def) => {
            if stamp_names_hidden(def.granting_object) {
                def.granting_object = None;
            }
        }
    }
}

/// CR 400.2 + CR 613.1f: whether one definition node names a hidden id in its
/// lineage stamps. The pre-pass twin of [`redact_granter_lineage_node`].
fn lineage_node_names_hidden(node: DefinitionNode<'_>, hidden_ids: &HashSet<ObjectId>) -> bool {
    match node {
        DefinitionNode::Ability(def) => {
            def.granting_object
                .is_some_and(|stamp| hidden_ids.contains(&stamp.object_id))
                || def
                    .grant_chain
                    .iter()
                    .any(|stamp| hidden_ids.contains(&stamp.object_id))
        }
        DefinitionNode::Trigger(def) => def
            .granting_object
            .is_some_and(|stamp| hidden_ids.contains(&stamp.object_id)),
        DefinitionNode::Static(def) => def
            .granting_object
            .is_some_and(|stamp| hidden_ids.contains(&stamp.object_id)),
        DefinitionNode::Replacement(def) => def
            .granting_object
            .is_some_and(|stamp| hidden_ids.contains(&stamp.object_id)),
    }
}

/// Projection only: authoritative state keeps the full records the engine reads for
/// look-back (CR 608.2h, CR 603.10a).
fn redact_hidden_identity_side_tables(
    state: &mut GameState,
    hidden_ids: &HashSet<ObjectId>,
    hidden_identity_ids: &HashSet<ObjectId>,
) {
    for id in hidden_identity_ids {
        state.lki_cache.remove(id);
        state.lki_by_incarnation.remove(id);
        // CR 707.2: copiable values are the hidden card's printed identity.
        state.lki_copiable_values.remove(id);
        state.lki_copiable_values_by_incarnation.remove(id);
    }
    for id in hidden_ids {
        state.departed_stack_spells.remove(id);
        state.linked_exile_lki.remove(id);
    }
    // CR 400.2 + CR 613.1f: a layer-6 grant stamps the provider's incarnation
    // onto the recipient's live definition (`granting_object`, pushed into
    // `grant_chain` on re-donation). A face-down battlefield provider matches
    // the grant filter's InZone pin, so its stamp survives the layer pass even
    // though its identity is hidden from this viewer. Blank those entries in
    // the projection so no lineage names a hidden id, while authoritative
    // state keeps the full chain (legitimate transitive budgets survive).
    // Projection only: projection never feeds legality.
    //
    // The walk is the writer's own node axis (`each_node`, the same walker
    // `stamp_granter` uses): the head stamp is the layer-6 write site, and
    // nested ability nodes carry stamps on a granted whole-body re-donation.
    // `base_abilities` is walked too — printed defs carry no stamps, so the
    // pre-pass short-circuits without cloning.
    for (_, object) in state.objects.iter_mut() {
        for abilities in [&mut object.abilities, &mut object.base_abilities] {
            if abilities.iter().any(|def| {
                let mut names_hidden = false;
                granter_symbols::each_node(DefinitionNode::Ability(def), &mut |node| {
                    names_hidden |= lineage_node_names_hidden(node, hidden_ids);
                });
                names_hidden
            }) {
                for def in Arc::make_mut(abilities) {
                    granter_symbols_mut::each_node(DefinitionNodeMut::Ability(def), &mut |node| {
                        redact_granter_lineage_node(node, hidden_ids);
                    });
                }
            }
        }
    }
    // CR 400.2 + CR 613.1f: transient continuous effects snapshot donor
    // abilities verbatim (`snapshot_granted_modifications`), so a TCE holds a
    // stamped clone after the object walk blanked the live donor. Walk the
    // same node axis over every grant payload, and blank the effect's own
    // `granting_object` when it names a hidden id. Projection only.
    for effect in state.transient_continuous_effects.iter_mut() {
        if effect
            .granting_object
            .is_some_and(|stamp| hidden_ids.contains(&stamp.object_id))
        {
            effect.granting_object = None;
        }
        let hidden_recipient =
            crate::game::layers::filter_names_single_object(&effect.affected, effect.source_id)
                .is_some_and(|id| hidden_identity_ids.contains(&id));
        for modification in effect.modifications.iter_mut() {
            match modification {
                crate::types::ability::ContinuousModification::CopyValues { values, .. }
                    if hidden_recipient =>
                {
                    values.solve_condition = None;
                    crate::game::effects::spellbook::clear_copied_books(values);
                }
                crate::types::ability::ContinuousModification::GrantAbility { definition } => {
                    granter_symbols_mut::each_node(
                        DefinitionNodeMut::Ability(definition),
                        &mut |node| {
                            redact_granter_lineage_node(node, hidden_ids);
                        },
                    );
                }
                crate::types::ability::ContinuousModification::GrantTrigger { trigger } => {
                    granter_symbols_mut::each_node(
                        DefinitionNodeMut::Trigger(trigger),
                        &mut |node| {
                            redact_granter_lineage_node(node, hidden_ids);
                        },
                    );
                }
                crate::types::ability::ContinuousModification::GrantStaticAbility {
                    definition,
                } => {
                    granter_symbols_mut::each_node(
                        DefinitionNodeMut::Static(definition),
                        &mut |node| {
                            redact_granter_lineage_node(node, hidden_ids);
                        },
                    );
                }
                crate::types::ability::ContinuousModification::GrantReplacement { replacement } => {
                    granter_symbols_mut::each_node(
                        DefinitionNodeMut::Replacement(replacement),
                        &mut |node| {
                            redact_granter_lineage_node(node, hidden_ids);
                        },
                    );
                }
                _ => {}
            }
        }
    }
    // CR 400.2: a departed activated ability names its source and carries that source's
    // ability. Once the source is hidden from this viewer the record is dropped, as a
    // departed spell keyed by a hidden id is. Projection only.
    state
        .departed_activated_abilities
        .retain(|_, entry| !hidden_ids.contains(&entry.source_id));
    // Same for a departed triggered ability: it names its source and carries
    // that source's ability. Projection only.
    state
        .departed_triggered_abilities
        .retain(|_, entry| !hidden_ids.contains(&entry.source_id));
    // CR 601.2h + CR 400.2: only public-id departed spells remain; each keeps its entry and
    // object, and loses the last-known identity of any hidden mana source that paid for it.
    // A read-only pass selects the incarnations that name a hidden source; only those are
    // taken mutably, so this pass does not force a copy of any other departed spell.
    let departed_to_redact: Vec<(ObjectId, u64)> = state
        .departed_stack_spells
        .iter()
        .flat_map(|(id, incarnations)| {
            incarnations
                .iter()
                .filter(|(_, departed)| {
                    payment_names_hidden_source(
                        &departed.object.mana_spent_source_snapshots,
                        hidden_ids,
                    ) || departed.entry.ability().is_some_and(|ability| {
                        ability_payment_needs_redaction(
                            ability,
                            hidden_ids,
                            source_context_names_hidden_member,
                        )
                    })
                })
                .map(move |(incarnation, _)| (*id, *incarnation))
        })
        .collect();
    for (id, incarnation) in departed_to_redact {
        if let Some(departed) = state
            .departed_stack_spells
            .get_mut(&id)
            .and_then(|incarnations| incarnations.get_mut(&incarnation))
        {
            redact_payment_source_snapshots(
                &mut departed.object.mana_spent_source_snapshots,
                hidden_ids,
            );
            if let Some(ability) = departed.entry.ability_mut() {
                redact_ability_payment_with(
                    ability,
                    hidden_ids,
                    redact_source_context_hidden_members,
                );
            }
        }
    }
    // Each entry keeps its incarnation bounds (`departed`, `successor`); only the hidden
    // members of its snapshot lose their mana value.
    for entries in state.linked_exile_lki.values_mut() {
        for lki in entries.iter_mut() {
            let crate::types::game_state::LinkedExileLki {
                departed: _,
                successor: _,
                snapshot,
            } = lki;
            redact_linked_exile_members(snapshot, hidden_ids);
        }
    }

    for records in state
        .spells_cast_this_turn_by_player
        .values_mut()
        .chain(state.spells_cast_this_game_by_player.values_mut())
    {
        for record in records.iter_mut() {
            record.linked_exile.clear();
            if record
                .spell_object_id
                .is_some_and(|id| hidden_identity_ids.contains(&id))
            {
                redact_spell_cast_record(record);
            }
        }
    }

    for record in state.battlefield_entries_this_turn.iter_mut() {
        if hidden_identity_ids.contains(&record.object_id) {
            redact_battlefield_entry_record(record);
        }
    }
    for record in state.sacrificed_permanents_this_turn.iter_mut() {
        if hidden_identity_ids.contains(&record.object_id) {
            redact_zone_change_record(record);
        } else {
            redact_public_zone_change_record(record, hidden_identity_ids);
        }
    }
    if state
        .player_damage_history
        .iter()
        .any(|entry| hidden_identity_ids.contains(&entry.source_id))
    {
        for entry in Arc::make_mut(&mut state.player_damage_history).iter_mut() {
            if hidden_identity_ids.contains(&entry.source_id) {
                redact_damage_source(
                    &mut entry.source_id,
                    &mut entry.source_incarnation,
                    &mut entry.source_name,
                    &mut entry.source_core_types,
                );
            }
        }
    }
    // CR 400.2 + CR 400.7: Redact hidden source identities across both current-
    // and last-turn damage ledgers so a hidden card cannot leak across a turn boundary.
    for record in state
        .damage_dealt_this_turn
        .iter_mut()
        .chain(state.damage_dealt_last_turn.iter_mut())
    {
        if hidden_identity_ids.contains(&record.source_id) {
            redact_damage_record_source(record);
        }
    }
    for record in state.attacker_declarations_this_turn.iter_mut() {
        if hidden_identity_ids.contains(&record.object_id) {
            redact_lki_snapshot(&mut record.lki);
        }
    }
    for record in state.counter_added_this_turn.records_mut() {
        if hidden_identity_ids.contains(&record.object_id) {
            redact_counter_added_record(record);
        }
    }
}

/// CR 122.6 + CR 400.7: the counter-added ledger keys each record by the recipient's id, so
/// the record keeps who put how many of which counter on that id, and its controller/owner
/// (the per-player counts are preserved), and loses every characteristic that identifies the
/// now-hidden recipient. Display divergence over a hidden-id record is accepted as for the
/// other ledgers; the counter quantities that read this ledger run on authoritative state.
fn redact_counter_added_record(record: &mut crate::types::game_state::CounterAddedRecord) {
    let crate::types::game_state::CounterAddedRecord {
        actor: _,
        object_id: _,
        incarnation: _,
        counter_type: _,
        count: _,
        name,
        core_types,
        subtypes,
        supertypes,
        keywords,
        colors,
        mana_value,
        controller: _,
        owner: _,
    } = record;
    *name = HIDDEN_CARD_NAME.to_string();
    core_types.clear();
    subtypes.clear();
    supertypes.clear();
    keywords.clear();
    colors.clear();
    *mana_value = 0;
}

/// A hidden linked-exile member keeps its slot so the per-source count stays correct; only
/// its mana value identifies the card.
fn redact_linked_exile_snapshot(member: &mut crate::types::game_state::LinkedExileSnapshot) {
    let crate::types::game_state::LinkedExileSnapshot {
        exiled_id: _,
        owner: _,
        mana_value,
        incarnation: _,
        supplier: _,
    } = member;
    *mana_value = 0;
}

/// CR 400.7: the record is kept (storm and cast counts read its length) together with every
/// characteristic the cast-history cost and count readers filter on, which were public when
/// the spell was cast. Only the name and the id link that ties the record to the now-hidden
/// object are cleared; with no id the record is an anonymous history entry. A same-id record
/// for a hidden object denotes a prior object, so clearing the link never changes an
/// own-cast exclusion for a spell still on the stack. `prepared_copy_source` is an id-only
/// link (no name, characteristics or LKI) and is kept; stable-id tracking is out of scope.
fn redact_spell_cast_record(record: &mut crate::types::game_state::SpellCastRecord) {
    let crate::types::game_state::SpellCastRecord {
        linked_exile: _,
        name,
        core_types: _,
        supertypes: _,
        subtypes: _,
        keywords: _,
        colors: _,
        mana_value: _,
        has_x_in_cost: _,
        has_adventure: _,
        from_zone: _,
        from_outside_game: _,
        cast_variant: _,
        was_kicked: _,
        spell_object_id,
        // An id-only link kept as-is; stable-id tracking is out of scope.
        prepared_copy_source: _,
    } = record;
    *name = HIDDEN_CARD_NAME.to_string();
    *spell_object_id = None;
}

/// The entry ledger's id is a non-optional key, so the record keeps its id and controller
/// (the count is preserved) and loses every characteristic that identifies the card.
/// Status is not a characteristic (CR 110.5a), and a permanent's face-up/face-down
/// status is public (CR 110.5), so redaction preserves face state and token identity.
fn redact_battlefield_entry_record(record: &mut crate::types::game_state::BattlefieldEntryRecord) {
    let crate::types::game_state::BattlefieldEntryRecord {
        token_status: _,
        object_id: _,
        name,
        core_types,
        subtypes,
        supertypes,
        colors,
        keywords,
        controller: _,
        // CR 110.5: status is public and is not a characteristic, so redaction
        // preserves it.
        face_state: _,
    } = record;
    *name = HIDDEN_CARD_NAME.to_string();
    core_types.clear();
    subtypes.clear();
    supertypes.clear();
    colors.clear();
    keywords.clear();
}

/// CR 400.2 + CR 708.5: keep the hit anonymous in both histories. A stable
/// source id alone could identify a card now in hand or manifested face down.
/// Use the viewer's placeholder for a required id and drop the incarnation.
fn redact_damage_source(
    id: &mut ObjectId,
    incarnation: &mut Option<u64>,
    name: &mut String,
    core_types: &mut Vec<crate::types::card_type::CoreType>,
) {
    *id = ObjectId(0);
    *incarnation = None;
    *name = HIDDEN_CARD_NAME.to_owned();
    core_types.clear();
}

fn redact_damage_record_source(record: &mut crate::types::game_state::DamageRecord) {
    let crate::types::game_state::DamageRecord {
        source_id,
        source_controller: _,
        target: _,
        target_controller: _,
        target_incarnation: _,
        source_incarnation,
        amount: _,
        is_combat: _,
        source_name,
        source_core_types,
        source_subtypes,
        source_supertypes,
        source_keywords,
        source_power,
        source_toughness,
        source_colors,
        source_mana_value,
        source_controller_snapshot: _,
        source_owner: _,
        source_zone: _,
        excess: _,
    } = record;
    redact_damage_source(
        source_id,
        source_incarnation,
        source_name,
        source_core_types,
    );
    source_subtypes.clear();
    source_supertypes.clear();
    source_keywords.clear();
    *source_power = None.into();
    *source_toughness = None.into();
    source_colors.clear();
    *source_mana_value = 0;
}

/// An LKI snapshot of a now-hidden object keeps controller, owner and status flags and loses
/// every characteristic that identifies the card.
fn redact_lki_snapshot(snapshot: &mut crate::types::game_state::LKISnapshot) {
    let crate::types::game_state::LKISnapshot {
        name,
        token_image_ref,
        power,
        toughness,
        base_power,
        base_toughness,
        mana_value,
        controller: _,
        owner: _,
        card_types,
        subtypes,
        supertypes,
        keywords,
        colors,
        chosen_attributes,
        counters,
        tapped: _,
        is_suspected: _,
        was_prepared: _,
        ring_bearer_of: _,
        attachments,
        produceable_mana_types,
        intensity,
    } = snapshot;
    *name = HIDDEN_CARD_NAME.to_string();
    *intensity = 0;
    // CR 106.7: what the object could produce is read from its abilities, so it
    // identifies the card as much as its other characteristics do.
    produceable_mana_types.clear();
    *token_image_ref = None;
    *power = None.into();
    *toughness = None.into();
    *base_power = None.into();
    *base_toughness = None.into();
    *mana_value = 0;
    card_types.clear();
    subtypes.clear();
    supertypes.clear();
    keywords.clear();
    colors.clear();
    chosen_attributes.clear();
    counters.read_mut(Reader::Outside).clear();
    attachments.clear();
}

fn redact_zone_change_record(record: &mut crate::types::game_state::ZoneChangeRecord) {
    record.library_pile_seat = Default::default();
    record.name = HIDDEN_CARD_NAME.to_string();
    record.core_types.clear();
    record.subtypes.clear();
    record.supertypes.clear();
    record.keywords.clear();
    record.trigger_definitions.clear();
    record.trigger_source_context = None;
    record.departure_copy = None;
    record.power = (None).into();
    record.toughness = (None).into();
    record.base_power = (None).into();
    record.base_toughness = (None).into();
    record.colors.clear();
    record.mana_value = 0;
    record.cast_from_zone = None;
    record.played_from_zone = None;
    record.attachments.clear();
    record.linked_exile_snapshot.clear();
    record.is_token = false;
    record.combat_status = Default::default();
    record.block_pairs.clear();
    record.co_departed.clear();
    record.co_entered.clear();
}

fn hide_card(state: &mut GameState, obj_id: ObjectId) {
    state.attribution.remove(&obj_id);
    if let Some(obj) = state.objects.get_mut(&obj_id) {
        // CR 400.2: library and hand are hidden zones — a viewer without
        // look-permission may not see the card's face or any printed-card
        // metadata that identifies it.
        obj.face_down = true;
        obj.name = HIDDEN_CARD_NAME.to_string();
        redact_printed_identity(obj);
        obj.case_state = None;
        obj.class_level = None;
        obj.forget_face_down_marks();
        // CR 708.2a + CR 708.4: base characteristics clear here, not in `redact_printed_identity`,
        // because a face-down permanent's or spell's base values are its public characteristics.
        obj.set_copiable_base_power(None);
        obj.set_copiable_base_toughness(None);
        obj.set_layer_base_power(None);
        obj.set_layer_base_toughness(None);
        obj.base_loyalty = None;
        obj.base_printed_loyalty = None;
        obj.base_defense = None;
        obj.base_card_types = Default::default();
        obj.base_mana_cost = Default::default();
        obj.base_keywords.clear();
        Arc::make_mut(&mut obj.base_abilities).clear();
        Arc::make_mut(&mut obj.base_trigger_definitions).clear();
        Arc::make_mut(&mut obj.base_replacement_definitions).clear();
        Arc::make_mut(&mut obj.base_static_definitions).clear();
        obj.base_color.clear();
        Arc::make_mut(&mut obj.abilities).clear();
        obj.clear_keywords();
        obj.set_power(None);
        obj.set_toughness(None);
        obj.set_loyalty(None);
        obj.printed_loyalty = None;
        obj.set_defense(None);
        obj.card_types = Default::default();
        obj.mana_cost = Default::default();
        obj.color.clear();
        obj.trigger_definitions.clear();
        obj.replacement_definitions.clear();
        obj.static_definitions.clear();
        obj.printed_ref = None;
        obj.foretold = false;
        // A stub leaves the key out, so it cannot tell that this card was a
        // permanent that made (or could have made) a linked choice.
        obj.linked_color = LinkedColor::Legacy;
        // A perpetual change follows the card into the hidden zone and would
        // tell it apart there.
        obj.perpetual_mods.clear();
        obj.perpetual_pt_bases = None;
        redact_secret_agenda_choices(obj);
    }
}

/// CR 702.106c + CR 702.106f: a face-down agenda's secretly chosen names — and how
/// many names the agenda takes — belong to the controller who chose them. Only the
/// turn-face-up special action publishes them (`conspiracy::turn_hidden_agenda_face_up`);
/// every projection that discloses less than that keeps these fields off the wire.
fn redact_secret_agenda_choices(obj: &mut crate::game::game_object::GameObject) {
    obj.secret_chosen_names.clear();
    obj.agenda_name_count = 0;
}

fn record_hidden_replacement_candidate_source(
    candidate_source_ids: Option<&HashSet<ObjectId>>,
    hidden_candidate_source_ids: &mut HashSet<ObjectId>,
    source_id: ObjectId,
) {
    if candidate_source_ids.is_some_and(|source_ids| source_ids.contains(&source_id)) {
        hidden_candidate_source_ids.insert(source_id);
    }
}

/// CR 708.5 + CR 702.106e: Write the hidden card's printed face onto a projection
/// for a viewer entitled to look under it — the controller, a look-permission
/// static's beneficiary, or every player at the CR 708.9 game-end reveal. This is
/// an identity disclosure only: it never publishes a face-down conspiracy's secret
/// agenda choices, which [`redact_secret_agenda_choices`] keeps off every other
/// viewer's wire.
fn reveal_face_down_printed_identity(obj: &mut crate::game::game_object::GameObject) {
    if let Some(back_face) = &obj.back_face {
        obj.name = back_face.name.clone();
        obj.base_name = back_face.name.clone();
        obj.printed_ref = back_face.printed_ref.clone();
        obj.base_printed_ref = back_face.printed_ref.clone();
        if obj.zone == Zone::Command && obj.is_conspiracy {
            obj.card_types = back_face.card_types.clone();
            obj.base_card_types = back_face.card_types.clone();
            obj.mana_cost = back_face.mana_cost.clone();
            obj.keywords = back_face.keywords.clone();
        }
    }
}

/// Runs before the stored face is removed, which an older save needs for the answer.
fn redact_face_down_marks(obj: &mut crate::game::game_object::GameObject) {
    obj.record_public_marks();
    if !obj.class_level_public {
        obj.class_level = None;
    }
    if obj.case_solved_public {
        if let Some(case) = &mut obj.case_state {
            case.solve_condition = None;
        }
    } else {
        obj.case_state = None;
    }
}

fn redact_face_down_component(obj: &mut crate::game::game_object::GameObject) {
    redact_face_down_marks(obj);
    redact_backing_card(obj);
}

fn redact_face_down_identity_from_observer(obj: &mut crate::game::game_object::GameObject) {
    redact_face_down_marks(obj);
    obj.name = HIDDEN_CARD_NAME.to_string();
    redact_printed_identity(obj);
    obj.printed_ref = None;
    // CR 708.5 + CR 708.2: a face-down permanent has no name and no abilities,
    // and no player but its controller may look at the card underneath.
    // This applies equally to face-down conspiracies in the command zone (CR 905.4a / CR 702.106a).
    // `parse_warnings` survives the face-down transformation on the
    // authoritative object (measured: a manifested card keeps the printed
    // face's warnings), so it must be redacted here for the same reason
    // `back_face` is — it is evidence about the hidden printed text.
    obj.parse_warnings.clear();
    // CR 315.5b + CR 702.106f: clear runtime ability definitions, chosen attributes,
    // secret names, and the agenda's name count for face-down command-zone
    // conspiracies so they don't leak their abilities or secret choices to observers.
    // `is_conspiracy` stays: it is the public display classification, not a
    // characteristic. Battlefield face-down permanents must keep their granted
    // runtime abilities/replacements.
    if obj.zone == Zone::Command {
        Arc::make_mut(&mut obj.abilities).clear();
        obj.trigger_definitions = Default::default();
        obj.static_definitions = Default::default();
        obj.replacement_definitions = Default::default();
        obj.chosen_attributes.clear();
        redact_secret_agenda_choices(obj);
        obj.card_types = Default::default();
        obj.mana_cost = crate::types::mana::ManaCost::NoCost;
        obj.clear_keywords();
        obj.color.clear();
    }
}

/// CR 603.3b + CR 400.2: A pending trigger awaiting its
/// controller's ordering choice may carry private data —
/// the firing `GameEvent` can reference hidden-zone objects
/// (library look/scry/surveil/mill triggers), and the
/// modal/distribute/mode_abilities/description fields describe
/// the controller's not-yet-public choices. Strip every payload
/// an opponent has no rules-permission to see, leaving only
/// the public spine (source_id, controller, timestamp, ability,
/// condition, target_constraints, subject_match_count, die_result,
/// may_trigger_origin) plus the public scheduling metadata on the wrapping
/// context needed for the engine to keep running on
/// the wire and for the opponent's frontend to render an
/// "opponent is ordering N triggers" indicator.
fn redact_pending_trigger_for_observer(pending: &mut crate::game::triggers::PendingTrigger) {
    pending.trigger_event = None;
    pending.damage_total = None;
    pending.modal = None;
    pending.distribute = None;
    pending.mode_abilities.clear();
    pending.description = None;
}

/// CR 603.3b + CR 400.2: Wrapping-context variant of
/// [`redact_pending_trigger_for_observer`] that also clears the
/// `trigger_events` sidecar (the full simultaneous-event set for
/// batched triggers, which can reference hidden-zone objects) and the
/// `causes` record, a second copy of those events. Scheduling
/// provenance is public metadata and is intentionally preserved.
fn redact_pending_trigger_context_for_observer(
    ctx: &mut crate::game::triggers::PendingTriggerContext,
) {
    redact_pending_trigger_for_observer(&mut ctx.pending);
    ctx.trigger_events.clear();
    ctx.causes.clear();
}

/// CR 400.2 + CR 401.2: an `EffectResolved` subject snapshot, or an
/// `Explored` explorer snapshot, pairs a hidden library occurrence's object id
/// with its identity. The authoritative event keeps it (trigger matching reads
/// it); a viewer copy drops it.
///
/// The subject of a `CastCopyOfCard` is for `ReplayPlayer` alone. The card can be in any zone, or
/// face down in exile (CR 406.3), so every viewer copy drops it.
fn redact_hidden_library_event(event: &mut GameEvent, hidden_library: &HashSet<ObjectId>) {
    if let GameEvent::EffectResolved {
        kind: EffectKind::CastCopyOfCard,
        subject,
        ..
    } = event
    {
        *subject = None;
        return;
    }
    let snapshot = match event {
        GameEvent::EffectResolved { subject, .. } => subject,
        GameEvent::Explored { explorer, .. } => explorer,
        _ => return,
    };
    if snapshot
        .as_ref()
        .is_some_and(|snapshot| hidden_library.contains(&snapshot.identity.object_id))
    {
        *snapshot = None;
    }
}

/// CR 400.2 + CR 401.2: a resolved ability's `effect_context_object` (the "that
/// card" referent) pairs its object id with that card's last-known identity.
/// When the object is a hidden library occurrence, a viewer copy drops the
/// snapshot, across the whole sub/else chain. The rules state keeps it.
fn redact_hidden_library_ability(
    ability: &mut crate::types::ability::ResolvedAbility,
    hidden_library: &HashSet<ObjectId>,
) {
    if ability
        .effect_context_object
        .as_ref()
        .is_some_and(|snapshot| hidden_library.contains(&snapshot.object_id))
    {
        ability.effect_context_object = None;
    }
    for (_, child) in ability.child_links_mut() {
        redact_hidden_library_ability(child, hidden_library);
    }
}

fn redact_hidden_library_pending_trigger(
    pending: &mut crate::game::triggers::PendingTrigger,
    hidden_library: &HashSet<ObjectId>,
) {
    redact_hidden_library_ability(&mut pending.ability, hidden_library);
    if let Some(event) = pending.trigger_event.as_mut() {
        redact_hidden_library_event(event, hidden_library);
    }
}

fn redact_hidden_library_trigger_context(
    ctx: &mut crate::game::triggers::PendingTriggerContext,
    hidden_library: &HashSet<ObjectId>,
) {
    redact_hidden_library_pending_trigger(&mut ctx.pending, hidden_library);
    for event in &mut ctx.trigger_events {
        redact_hidden_library_event(event, hidden_library);
    }
}

/// CR 401.2 + CR 701.20a: a revealed card that ends in a library at a hidden
/// position keeps its identity public only while its reveal lasts, and only
/// through unindexed presentation (`DerivedViews::stack_revealed_cards`,
/// `CardsRevealed.card_names`). Every viewer-copy carrier that would pair that
/// occurrence's object id with its identity is cleared here, for every
/// audience, the owner included (no player may know a library's order).
fn redact_hidden_library_identity_carriers(
    filtered: &mut GameState,
    hidden_library: &HashSet<ObjectId>,
) {
    // The lease map is rules bookkeeping, and its exact `ObjectIncarnationRef`
    // is a position handle; the presentation derived from it is the public
    // surface.
    *filtered.stack_bound_reveals = Default::default();
    // Resolution bookkeeping written in reveal order (the same order as
    // `CardsRevealed.card_names`), so its ids join to the names. No client
    // reads it.
    filtered.last_revealed_ids.clear();
    // A tracked set is the engine's "revealed this way" population, kept in
    // reveal order. Its members that sit in a library are position handles that
    // join to the public ordered names (CR 401.2), so the viewer copy drops them;
    // the engine's own copy keeps the full population for its quantity readers.
    {
        let in_library = |id: &ObjectId| {
            hidden_library.contains(id)
                || filtered
                    .objects
                    .get(id)
                    .is_some_and(|object| object.zone == Zone::Library)
        };
        let hidden: HashSet<ObjectId> = filtered
            .tracked_object_sets
            .values()
            .flatten()
            .filter(|id| in_library(id))
            .copied()
            .collect();
        if !hidden.is_empty() {
            for (_, members) in filtered.tracked_object_sets.iter_mut() {
                members.retain(|id| !hidden.contains(id));
            }
            for (_, causes) in filtered.tracked_set_member_causes.iter_mut() {
                causes.retain(|id, _| !hidden.contains(id));
            }
            for (_, origins) in filtered.tracked_set_member_origins.iter_mut() {
                origins.retain(|id, _| !hidden.contains(id));
            }
        }
    }
    for entry in filtered
        .stack
        .iter_mut()
        .chain(filtered.resolving_stack_entry.iter_mut())
        .chain(
            filtered
                .departed_activated_abilities
                .iter_mut()
                .map(|(_, entry)| entry),
        )
        .chain(
            filtered
                .departed_triggered_abilities
                .iter_mut()
                .map(|(_, entry)| entry),
        )
    {
        match &mut entry.kind {
            StackEntryKind::Spell {
                ability: Some(ability),
                ..
            }
            | StackEntryKind::ActivatedAbility { ability, .. } => {
                redact_hidden_library_ability(ability, hidden_library);
            }
            StackEntryKind::TriggeredAbility {
                ability,
                trigger_event,
                ..
            } => {
                redact_hidden_library_ability(ability, hidden_library);
                if let Some(event) = trigger_event.as_mut() {
                    redact_hidden_library_event(event, hidden_library);
                }
            }
            StackEntryKind::Spell { ability: None, .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => {}
        }
    }
    for event in filtered
        .stack_trigger_event_batches
        .values_mut()
        .flatten()
        .chain(filtered.current_trigger_event.iter_mut())
        .chain(filtered.current_trigger_events.iter_mut())
        .chain(filtered.pending_trigger_event_batch.iter_mut())
        .chain(filtered.pending_attack_trigger_events.iter_mut())
        .chain(
            filtered
                .consumed_before_priority_trigger_events
                .iter_mut()
                .map(|occurrence| &mut occurrence.event),
        )
    {
        redact_hidden_library_event(event, hidden_library);
    }
    if let Some(pending) = filtered.pending_trigger.as_mut() {
        redact_hidden_library_pending_trigger(pending, hidden_library);
    }
    if let Some(order) = filtered.pending_trigger_order.as_mut() {
        for ctx in order
            .groups
            .iter_mut()
            .flat_map(|group| group.triggers.iter_mut())
        {
            redact_hidden_library_trigger_context(ctx, hidden_library);
        }
    }
    for ctx in filtered.deferred_triggers.projection_mut() {
        redact_hidden_library_trigger_context(ctx, hidden_library);
    }
    match &mut filtered.waiting_for {
        WaitingFor::TriggerTargetSelection {
            trigger_event,
            trigger_events,
            ..
        } => {
            for event in trigger_event.iter_mut().chain(trigger_events.iter_mut()) {
                redact_hidden_library_event(event, hidden_library);
            }
        }
        WaitingFor::RevealUntilBottomOrder {
            reveal_until_hit_snapshot,
            ..
        } if reveal_until_hit_snapshot
            .as_ref()
            .is_some_and(|snapshot| hidden_library.contains(&snapshot.identity.object_id)) =>
        {
            *reveal_until_hit_snapshot = None;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::client_view::{client_view, Viewer};
    use crate::game::effects::dig::constrained_dig_fixture::{
        budget_dig, budget_le_4, library_card, main_phase_state, resolve_dig,
    };
    use crate::game::engine::{apply, EngineError};
    use crate::game::merge::{merge_object_onto, MergeSide};
    use crate::game::morph::{apply_face_down_creature_characteristics, manifest};
    use crate::game::printed_cards::snapshot_object_face;
    use crate::game::replacement::{
        continue_replacement, replace_event, replacement_choice_waiting_for, ReplacementResult,
    };
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::zones::{create_object, move_to_zone};
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, BeholdCostAction, CostPaidObjectSnapshot,
        Effect, FaceDownProfile, QuantityExpr, ReplacementDefinition, ResolvedAbility,
        TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::ability::{EffectKind, TargetRef};
    use crate::types::actions::GameAction;
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::counter::CounterType;
    use crate::types::events::PlayerActionKind;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::AlternativeCastKeyword;
    use crate::types::game_state::{
        ActiveLibrarySearch, AutoMayChoice, BattlefieldEntryRecord, CastPaymentMode,
        CastingVariant, CostResume, CounterAddedRecord, DamageRecord, DelayedTrigger,
        DepartedStackSpell, DistributionUnit, FrozenScopedSearchFoundDisposition, LinkedExileLki,
        LinkedExileSnapshot, ManaAbilityCostCursor, ManaAbilityCostResolutionMode,
        ManaAbilityResume, ManaSpentSourceSnapshot, MayTriggerAutoChoiceKey, MayTriggerOrigin,
        PendingBeginGameAbility, PendingCast, PendingCostMoveCompletion, PendingCostMoveResume,
        PendingManaAbility, PendingPlayerScopeChoice, PendingSacrificeCostCompletion,
        PendingScopedLibrarySearch, PendingSearchFoundBatch, PendingTriggerOrder,
        PreparedScopedLibrarySearchChoice, SpellCastRecord, StackEntry, TargetEffectDetail,
        TriggerOrderGroup,
    };
    use crate::types::identifiers::{CardId, ObjectIncarnationRef, ReplacementContinuationId};
    use crate::types::keywords::{Keyword, WardCost};
    use crate::types::mana::ManaCost;
    use crate::types::proposed_event::{ProposedEvent, SearchFoundDisposition};
    use crate::types::replacements::ReplacementEvent;
    use crate::types::resolution::OptionalEffectFrame;
    use crate::types::resolved_commands::{
        ResolvedInformationAudience, ResolvedInformationEdit, ResolvedInformationLifetime,
    };
    use crate::types::zones::{ExileCostSourceZone, Zone};
    use rand::RngCore;
    use std::collections::BTreeSet;

    /// Row V21c, building block (CR 400.2 + CR 708.5): a cause nested in an
    /// observer's `AbilityTriggered` event is hidden exactly as the same
    /// `ZoneChanged` is at top level.
    #[test]
    fn redact_hidden_zone_change_event_redacts_each_nested_cause() {
        use crate::types::events::TriggeredAbilityOrigin;
        let hidden = ObjectId(7);
        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            hidden,
            Some(crate::types::zones::Zone::Library),
            crate::types::zones::Zone::Battlefield,
        );
        record.name = "Secret Card".to_string();
        record.core_types.push(CoreType::Creature);
        let entry = GameEvent::ZoneChanged {
            object_id: hidden,
            from: Some(crate::types::zones::Zone::Library),
            to: crate::types::zones::Zone::Battlefield,
            record: Box::new(record),
        };
        let hidden_ids: HashSet<ObjectId> = [hidden].into_iter().collect();

        let mut top_level = entry.clone();
        redact_hidden_zone_change_event(&mut top_level, &hidden_ids);
        // Reach guard: the redaction acts on the top-level copy.
        assert_ne!(top_level, entry);

        let mut observed = GameEvent::AbilityTriggered {
            stack_entry: Some(ObjectId(50)),
            source_id: ObjectId(8),
            controller: PlayerId(1),
            origin: TriggeredAbilityOrigin::SourceAbility,
            causes: vec![entry],
        };
        redact_hidden_zone_change_event(&mut observed, &hidden_ids);
        let GameEvent::AbilityTriggered { causes, .. } = observed else {
            panic!("the event keeps its variant");
        };
        assert_eq!(causes, vec![top_level]);
    }

    /// U4 — CR 708.5: the battlefield-entry observation table is engine-internal (a face-down
    /// entrant's projection carries its card identity), so every viewer projection strips it.
    #[test]
    fn viewer_projections_strip_battlefield_entry_observations() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Observed".to_string(),
            Zone::Battlefield,
        );
        let observation =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        state.battlefield_entry_observations.insert(0, observation);
        assert!(
            !state.battlefield_entry_observations.is_empty(),
            "precondition"
        );
        for viewer in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            assert!(
                filter_state_for_scope(&state, viewer)
                    .battlefield_entry_observations
                    .is_empty(),
                "viewer {viewer:?} must not receive the observation table"
            );
        }
    }

    /// In-process projection hygiene (not serialization: the counter is `serde(skip)`): a viewer
    /// clone carries no priority-window count, and the authoritative state keeps it.
    #[test]
    fn viewer_projections_zero_the_priority_window_count() {
        let mut state = GameState::new_two_player(42);
        state.priority_windows_opened = 12;
        for viewer in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert_eq!(filtered.priority_windows_opened, 0, "{viewer:?}");
        }
        assert_eq!(state.priority_windows_opened, 12);
    }

    /// CR 400.2 + CR 401.2: the trigger-limit ledgers are keyed by stable ObjectIds — a
    /// hidden library card's position handle among them — so every viewer projection
    /// clears the whole family, for a hidden and a public source alike, and the
    /// authoritative state keeps them.
    #[test]
    fn viewer_projections_clear_the_trigger_limit_ledgers() {
        use crate::types::ability::{
            TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef, TriggerDefinitionRef,
        };
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Library Sentinel".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, hidden, Zone::Library, &mut events);
        let public = create_object(
            &mut state,
            CardId(8),
            PlayerId(0),
            "Public Watcher".to_string(),
            Zone::Battlefield,
        );
        for id in [hidden, public] {
            let key = TriggerDefinitionRef {
                source: ObjectIncarnationRef::of(id, state.objects[&id].incarnation),
                occurrence: TriggerDefinitionOccurrenceRef::Printed {
                    base_set: TriggerBaseSetInstanceRef::INITIAL,
                    printed_index: 0,
                },
            };
            state.triggers_fired_this_turn.insert(key.clone());
            state.trigger_fire_counts_this_turn.insert(key.clone(), 1);
            state
                .triggers_fired_this_turn_per_opponent
                .insert((key.clone(), PlayerId(1)));
            state
                .trigger_indicated_actions_this_turn
                .insert((key.clone(), PlayerId(0)));
            state.triggers_fired_this_game.insert(key.clone());
            state
                .triggered_abilities_added_mana_this_turn
                .insert((key.clone(), PlayerId(0)));
            state
                .batched_zone_change_trigger_fired
                .insert((key, state.turn_number, 0));
        }
        assert_eq!(state.objects[&hidden].zone, Zone::Library, "precondition");
        let authoritative = state.clone();

        for filtered in [
            filter_state_for_viewer(&state, PlayerId(0)),
            filter_state_for_unseated_viewer(&state),
        ] {
            assert!(filtered.triggers_fired_this_turn.is_empty());
            assert!(filtered.trigger_fire_counts_this_turn.is_empty());
            assert!(filtered.triggers_fired_this_turn_per_opponent.is_empty());
            assert!(filtered.trigger_indicated_actions_this_turn.is_empty());
            assert!(filtered.triggers_fired_this_game.is_empty());
            assert!(filtered.triggered_abilities_added_mana_this_turn.is_empty());
            assert!(filtered.batched_zone_change_trigger_fired.is_empty());
        }
        assert_eq!(state.triggers_fired_this_turn.len(), 2);
        assert_eq!(state.trigger_fire_counts_this_turn.len(), 2);
        assert_eq!(state.triggers_fired_this_turn_per_opponent.len(), 2);
        assert_eq!(state.trigger_indicated_actions_this_turn.len(), 2);
        assert_eq!(state.triggers_fired_this_game.len(), 2);
        assert_eq!(state.triggered_abilities_added_mana_this_turn.len(), 2);
        assert_eq!(state.batched_zone_change_trigger_fired.len(), 2);
        assert!(
            state == authoritative,
            "filtering leaves the authoritative state unchanged"
        );
    }

    /// CR 400.2 + CR 400.7: a permanent that returns to its owner's hand leaves id-keyed LKI
    /// behind. The opponent's projection must not name it, in any table, while the owner's
    /// own view keeps the history the engine needs.
    #[test]
    fn hidden_zone_move_leaves_no_name_in_opponent_side_tables() {
        for destination in [Zone::Hand, Zone::Library] {
            let mut state = GameState::new_two_player(42);
            let owner = PlayerId(0);
            let secret = create_object(
                &mut state,
                CardId(7),
                owner,
                "Sentinel Bears".to_string(),
                Zone::Battlefield,
            );
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, secret, destination, &mut events);

            assert!(
                state.lki_cache.contains_key(&secret),
                "precondition: the departure recorded LKI for the {destination:?} move"
            );

            let opponent = serde_json::to_string(&filter_state_for_viewer(&state, PlayerId(1)))
                .expect("opponent projection serializes");
            assert!(
                !opponent.contains("Sentinel Bears"),
                "opponent projection names the hidden card after a move to {destination:?}"
            );

            // The owner can see their own hand, but not their own library, so only the hand
            // move leaves the card identified to them and keeps its LKI.
            let owner_view = filter_state_for_viewer(&state, owner);
            assert_eq!(
                owner_view.lki_cache.contains_key(&secret),
                destination == Zone::Hand,
                "owner LKI retention after a move to {destination:?}"
            );
        }
    }

    /// CR 400.2: a departed trigger record whose source is hidden from the
    /// viewer is dropped from the projection, as a departed activation record
    /// is; a public source's record is kept. SHAPE test: the records are
    /// seeded, not written by the production writer (V1 drives that path).
    #[test]
    fn departed_trigger_with_hidden_source_is_dropped_for_opponent() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let secret = create_object(
            &mut state,
            CardId(7),
            owner,
            "Sentinel Bears".to_string(),
            Zone::Battlefield,
        );
        let public = create_object(
            &mut state,
            CardId(8),
            owner,
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let departed_trigger = |id: ObjectId, source_id: ObjectId| StackEntry {
            id,
            source_id,
            controller: owner,
            kind: StackEntryKind::TriggeredAbility {
                source_id,
                ability: Box::new(ResolvedAbility::new(Effect::NoOp, vec![], source_id, owner)),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        };
        let hidden_id = ObjectId(901);
        let kept_id = ObjectId(902);
        state
            .departed_triggered_abilities
            .insert(hidden_id, departed_trigger(hidden_id, secret));
        state
            .departed_triggered_abilities
            .insert(kept_id, departed_trigger(kept_id, public));
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, secret, Zone::Hand, &mut events);

        assert!(
            state.departed_triggered_abilities.contains_key(&hidden_id)
                && state.departed_triggered_abilities.contains_key(&kept_id),
            "reach guard: authoritative state keeps both records"
        );
        let opponent = filter_state_for_viewer(&state, PlayerId(1));
        assert!(
            !opponent
                .departed_triggered_abilities
                .contains_key(&hidden_id),
            "the hidden source's departed trigger is dropped for the opponent"
        );
        assert!(
            opponent.departed_triggered_abilities.contains_key(&kept_id),
            "reach guard: the public source's departed trigger is kept"
        );
        assert!(
            state.departed_triggered_abilities.contains_key(&hidden_id),
            "authoritative state keeps the hidden source's record"
        );
    }

    /// CR 400.2 + CR 400.7: the cast-history, entry, sacrifice, damage and attack-declaration
    /// ledgers and the linked-exile LKI record a hidden object by id. The opponent's
    /// projection blanks the identifying fields but keeps every record, so the counts those
    /// ledgers answer are unchanged. Cast records keep the characteristics cost and count
    /// readers filter on and lose only the name and the id link. SHAPE test: the records are
    /// seeded, not written by their production writers (those are driven in
    /// tests/integration/issue_9377_hidden_identity_side_tables.rs).
    #[test]
    fn hidden_object_ledger_records_are_blanked_but_counted_for_opponent() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let opponent_id = PlayerId(1);
        let secret = create_object(
            &mut state,
            CardId(7),
            owner,
            "Ledger Sentinel".to_string(),
            Zone::Hand,
        );
        let public_member = create_object(
            &mut state,
            CardId(8),
            owner,
            "Public Exile Member".to_string(),
            Zone::Exile,
        );
        let cast = SpellCastRecord {
            name: "Ledger Sentinel".to_string(),
            core_types: vec![CoreType::Creature],
            mana_value: 4,
            spell_object_id: Some(secret),
            ..Default::default()
        };
        state
            .spells_cast_this_turn_by_player
            .entry(owner)
            .or_default()
            .push_back(cast.clone());
        state
            .spells_cast_this_game_by_player
            .entry(owner)
            .or_default()
            .push_back(cast);
        state
            .battlefield_entries_this_turn
            .push_back(BattlefieldEntryRecord {
                token_status: Some(crate::types::game_state::EntryTokenStatus::Nontoken),
                object_id: secret,
                name: "Ledger Sentinel".to_string(),
                core_types: vec![CoreType::Creature],
                subtypes: Vec::new(),
                supertypes: Vec::new(),
                colors: Vec::new(),
                keywords: Vec::new(),
                controller: owner,
                face_state: crate::types::game_state::FaceState::FaceDown,
            });
        state
            .sacrificed_permanents_this_turn
            .push_back(ZoneChangeRecord {
                departed_face_down: None,
                name: "Ledger Sentinel".to_string(),
                ..ZoneChangeRecord::test_minimal(secret, Some(Zone::Battlefield), Zone::Graveyard)
            });
        state.linked_exile_lki.insert(
            ObjectId(9_999),
            vec![LinkedExileLki {
                departed: 1,
                successor: 2,
                snapshot: vec![
                    LinkedExileSnapshot {
                        exiled_id: secret,
                        owner,
                        mana_value: 4,
                        incarnation: state.objects[&secret].incarnation,
                        supplier: None,
                    },
                    LinkedExileSnapshot {
                        exiled_id: public_member,
                        owner,
                        mana_value: 3,
                        incarnation: state.objects[&public_member].incarnation,
                        supplier: None,
                    },
                ],
            }],
        );
        state.damage_dealt_this_turn.push_back(DamageRecord {
            source_id: secret,
            source_controller: owner,
            target: crate::types::ability::TargetRef::Player(opponent_id),
            target_controller: opponent_id,
            amount: 2,
            source_name: "Ledger Sentinel".to_string(),
            source_core_types: vec![CoreType::Creature],
            source_mana_value: 4,
            ..Default::default()
        });
        state.damage_dealt_last_turn.push_back(DamageRecord {
            source_id: secret,
            source_controller: owner,
            target: crate::types::ability::TargetRef::Player(opponent_id),
            target_controller: opponent_id,
            amount: 2,
            source_name: "Ledger Sentinel".to_string(),
            source_core_types: vec![CoreType::Creature],
            source_mana_value: 4,
            ..Default::default()
        });
        let attack_record = state.objects[&secret].snapshot_for_attack_declaration(secret);
        state.attacker_declarations_this_turn.push(attack_record);
        let counter_record = |object_id: ObjectId, name: &str| CounterAddedRecord {
            actor: owner,
            object_id,
            incarnation: Some(0),
            counter_type: CounterType::Plus1Plus1,
            count: 1,
            name: name.to_string(),
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Bear".to_string()],
            supertypes: Vec::new(),
            keywords: Vec::new(),
            colors: vec![crate::types::mana::ManaColor::Green],
            mana_value: 4,
            controller: owner,
            owner,
        };
        state.counter_added_this_turn.insert(
            counter_record(secret, "Ledger Sentinel"),
            std::num::NonZeroU32::MIN,
        );
        state.counter_added_this_turn.insert(
            counter_record(public_member, "Public Exile Member"),
            std::num::NonZeroU32::MIN,
        );

        // Reach-guards: every seeded record names the card before projection.
        assert_eq!(
            state.spells_cast_this_turn_by_player[&owner][0].name,
            "Ledger Sentinel"
        );
        assert_eq!(
            state.damage_dealt_this_turn[0].source_name,
            "Ledger Sentinel"
        );
        assert_eq!(
            state.damage_dealt_last_turn[0].source_name,
            "Ledger Sentinel"
        );
        assert_eq!(
            state.attacker_declarations_this_turn[0].lki.name,
            "Ledger Sentinel"
        );
        assert_eq!(
            state.linked_exile_lki[&ObjectId(9_999)][0].snapshot[0].mana_value,
            4
        );
        assert_eq!(
            state.counter_added_this_turn.entries()[0].record.name,
            "Ledger Sentinel"
        );

        let opponent = filter_state_for_viewer(&state, opponent_id);
        assert_eq!(
            opponent.objects[&secret].name, HIDDEN_CARD_NAME,
            "reach-guard: the hand card is hidden from the opponent"
        );
        let json = serde_json::to_string(&opponent).expect("opponent projection serializes");
        assert!(
            !json.contains("Ledger Sentinel"),
            "opponent projection still names the hidden card in a ledger"
        );

        for records in [
            &opponent.spells_cast_this_turn_by_player[&owner],
            &opponent.spells_cast_this_game_by_player[&owner],
        ] {
            assert_eq!(records.len(), 1);
            let record = &records[0];
            assert_eq!(record.name, HIDDEN_CARD_NAME);
            assert_eq!(record.spell_object_id, None);
            assert_eq!(
                record.core_types,
                vec![CoreType::Creature],
                "cast-history filter columns stay so cost readers agree with raw state"
            );
            assert_eq!(record.mana_value, 4);
        }

        assert_eq!(opponent.battlefield_entries_this_turn.len(), 1);
        assert_eq!(
            opponent.battlefield_entries_this_turn[0].name,
            HIDDEN_CARD_NAME
        );
        assert!(opponent.battlefield_entries_this_turn[0]
            .core_types
            .is_empty());
        assert_eq!(
            opponent.battlefield_entries_this_turn[0].face_state,
            crate::types::game_state::FaceState::FaceDown,
            "CR 110.5: face-up/face-down status is public and survives redaction"
        );
        assert_eq!(
            opponent.battlefield_entries_this_turn[0].token_status,
            Some(crate::types::game_state::EntryTokenStatus::Nontoken)
        );
        assert_eq!(opponent.sacrificed_permanents_this_turn.len(), 1);
        assert_eq!(
            opponent.sacrificed_permanents_this_turn[0].name,
            HIDDEN_CARD_NAME
        );

        let entries = &opponent.linked_exile_lki[&ObjectId(9_999)];
        assert_eq!(entries.len(), 1, "the linked-exile entry is kept");
        assert_eq!(
            (entries[0].departed, entries[0].successor),
            (1, 2),
            "the incarnation bounds are not identity"
        );
        let members = &entries[0].snapshot;
        assert_eq!(members.len(), 2, "the linked-exile count is preserved");
        assert_eq!(
            members[0].mana_value, 0,
            "a hidden linked-exile card keeps no mana value"
        );
        assert_eq!(
            members[1].mana_value, 3,
            "a public linked-exile member keeps its mana value"
        );

        assert_eq!(opponent.damage_dealt_this_turn.len(), 1);
        let damage = &opponent.damage_dealt_this_turn[0];
        assert_eq!(damage.source_name, HIDDEN_CARD_NAME);
        assert!(damage.source_core_types.is_empty());
        assert_eq!(damage.source_mana_value, 0);
        assert_eq!(damage.amount, 2, "the damage amount is not identity");

        assert!(
            opponent.damage_dealt_last_turn.is_empty(),
            "viewer projection clears damage_dealt_last_turn (no viewer consumer; avoids wire bloat and cross-turn leakage)"
        );

        let unseated = filter_state_for_unseated_viewer(&state);
        let unseated_json =
            serde_json::to_string(&unseated).expect("unseated projection serializes");
        assert!(
            !unseated_json.contains("Ledger Sentinel"),
            "unseated projection must not leak hidden last-turn damage source"
        );
        assert!(
            unseated.damage_dealt_last_turn.is_empty(),
            "unseated projection clears damage_dealt_last_turn"
        );

        // Defense-in-depth: `redact_hidden_identity_side_tables` also redacts
        // `damage_dealt_last_turn` directly when invoked on an un-cleared state.
        let mut direct_redacted = state.clone();
        redact_hidden_identity_side_tables(
            &mut direct_redacted,
            &HashSet::from([secret]),
            &HashSet::from([secret]),
        );
        assert_eq!(direct_redacted.damage_dealt_last_turn.len(), 1);
        let last_damage = &direct_redacted.damage_dealt_last_turn[0];
        assert_eq!(last_damage.source_name, HIDDEN_CARD_NAME);
        assert!(last_damage.source_core_types.is_empty());
        assert_eq!(last_damage.source_mana_value, 0);
        assert_eq!(
            last_damage.amount, 2,
            "last-turn damage amount is not identity"
        );

        assert_eq!(opponent.attacker_declarations_this_turn.len(), 1);
        let attack = &opponent.attacker_declarations_this_turn[0];
        assert_eq!(attack.object_id, secret);
        assert_eq!(attack.lki.name, HIDDEN_CARD_NAME);
        assert_eq!(attack.lki.mana_value, 0);

        // CR 122.6: the counter ledger keeps who put how many of which counter on the
        // hidden id, and blanks every characteristic of the recipient.
        assert_eq!(opponent.counter_added_this_turn.len(), 2);
        let counter = &opponent.counter_added_this_turn.entries()[0].record;
        assert_eq!(counter.name, HIDDEN_CARD_NAME);
        assert!(counter.core_types.is_empty());
        assert!(counter.subtypes.is_empty());
        assert!(counter.colors.is_empty());
        assert_eq!(counter.mana_value, 0);
        assert_eq!(
            (
                counter.actor,
                counter.object_id,
                &counter.counter_type,
                counter.count,
                counter.controller,
                counter.owner
            ),
            (owner, secret, &CounterType::Plus1Plus1, 1, owner, owner),
            "the counted columns are not identity"
        );
        assert_eq!(
            opponent.counter_added_this_turn.entries()[1],
            state.counter_added_this_turn.entries()[1],
            "a public recipient keeps its counter record"
        );

        let owner_view = filter_state_for_viewer(&state, owner);
        assert_eq!(
            owner_view.spells_cast_this_turn_by_player[&owner][0].name, "Ledger Sentinel",
            "the owner keeps their own hand card's history"
        );
        assert_eq!(
            owner_view.spells_cast_this_turn_by_player[&owner][0].spell_object_id,
            Some(secret)
        );
        assert_eq!(
            owner_view.damage_dealt_this_turn[0].source_name,
            "Ledger Sentinel"
        );
        assert!(
            owner_view.damage_dealt_last_turn.is_empty(),
            "owner viewer projection also clears damage_dealt_last_turn"
        );
    }

    /// CR 601.2h + CR 106.3 + CR 400.2: each public carrier listed on
    /// `redact_payment_source_snapshots` that latches a cast object's payment snapshots
    /// blanks ONLY the entry whose mana source is now hidden, keeping its `source_id`, the
    /// vector length and order, and the visible-source sibling. SHAPE test: those carriers
    /// are seeded directly, including those the real-writer boards in
    /// tests/integration/issue_9377_hidden_identity_side_tables.rs cannot reach (sacrifice
    /// ledger, resolving entry, trigger-event batches, `SagaChapterAbilityResolved` and
    /// `CreatureExploited` trigger events, delayed / pending / deferred / ordering triggers
    /// and their trigger events, the trigger-event queues and prompts, a paused sacrifice
    /// batch, an until-event effect, a departed entry's ability, sub-abilities). The waiting
    /// triggers are the opponent's, so the opponent's projection keeps their event carriers.
    /// Creation look-back events are not seeded.
    ///
    /// CR 406.3 + CR 406.3a + CR 607.2a: the seeded record also latches a
    /// `linked_exile_snapshot` naming a face-down member the opponent may not look at and a
    /// face-up member; every carrier zeroes only the hidden member's mana value. The
    /// live-source producer `trigger_source_context_for_latch` (triggers.rs ~2103) writes the
    /// same `ResolvedAbility.trigger_source` field. The registered Windbrisk board reaches
    /// only the departure-record producer. The ability carrier is covered by the seeded
    /// shape tests.
    #[test]
    fn public_carriers_blank_only_hidden_mana_source_payment_snapshots() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let opponent_id = PlayerId(1);
        let hidden_source = create_object(
            &mut state,
            CardId(11),
            owner,
            "Secret Island".to_string(),
            Zone::Hand,
        );
        let public_source = create_object(
            &mut state,
            CardId(12),
            owner,
            "Public Forest".to_string(),
            Zone::Battlefield,
        );
        let paid = create_object(
            &mut state,
            CardId(13),
            owner,
            "Paid Permanent".to_string(),
            Zone::Battlefield,
        );
        let departed = create_object(
            &mut state,
            CardId(14),
            owner,
            "Departed Spell".to_string(),
            Zone::Graveyard,
        );
        let payment = vec![
            ManaSpentSourceSnapshot {
                source_id: hidden_source,
                lki: state.objects[&hidden_source].snapshot_for_mana_spent(),
            },
            ManaSpentSourceSnapshot {
                source_id: public_source,
                lki: state.objects[&public_source].snapshot_for_mana_spent(),
            },
        ];
        for id in [paid, departed] {
            state
                .objects
                .get_mut(&id)
                .expect("seeded object")
                .mana_spent_source_snapshots = payment.clone();
        }
        let mut record = state.objects[&paid].snapshot_for_zone_change(
            paid,
            Some(Zone::Stack),
            Zone::Battlefield,
        );
        assert_eq!(
            record
                .trigger_source_context
                .as_ref()
                .map(|context| context.mana_spent_source_snapshots.clone()),
            Some(payment.clone()),
            "reach-guard: the zone-change record latches the payment"
        );
        // CR 603.10a + CR 607.2a: the record (and, synced, its context) also latches the
        // cards linked as exiled with the paid permanent, one of them face down and hidden
        // from the opponent (CR 406.3). Seeded before any carrier below clones the record.
        let linked = seed_linked_exile_members(&mut state, owner, paid);
        let hidden_member = linked[0].exiled_id;
        record.linked_exile_snapshot = linked.clone();
        record.sync_trigger_source_context();
        let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), paid, owner);
        ability.trigger_source = record.trigger_source_context.clone();
        let chained = ability.clone();
        ability.sub_ability = Some(Box::new(chained.clone()));
        ability.else_ability = Some(Box::new(chained));
        let event = GameEvent::ZoneChanged {
            object_id: paid,
            from: Some(Zone::Stack),
            to: Zone::Battlefield,
            record: Box::new(record.clone()),
        };
        // The two other retained event shapes that latch the payment: a Saga's chapter
        // resolution (its trigger-source context) and an exploit (the victim's record).
        let saga_event = GameEvent::SagaChapterAbilityResolved {
            saga: Box::new(
                record
                    .trigger_source_context
                    .clone()
                    .expect("reach-guarded above"),
            ),
            controller: owner,
            chapter: 1,
            final_chapter: 3,
        };
        let exploit_event = GameEvent::CreatureExploited {
            exploiter: paid,
            exploiter_incarnation: None,
            sacrificed: paid,
            record: Box::new(record.clone()),
        };
        let trigger_entry = StackEntry {
            id: ObjectId(800),
            source_id: paid,
            controller: owner,
            kind: StackEntryKind::TriggeredAbility {
                source_id: paid,
                ability: Box::new(ability.clone()),
                condition: None,
                trigger_event: Some(event.clone()),
                description: None,
                source_name: "Paid Permanent".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        };
        // The opponent controls the waiting triggers, so their own projection keeps the
        // trigger-collection event carriers that a non-controller has cleared.
        let pending = || {
            let mut pending = crate::game::triggers::PendingTrigger::ordinary(
                paid,
                opponent_id,
                None,
                Box::new(ability.clone()),
                0,
            );
            pending.trigger_event = Some(event.clone());
            pending
        };
        let all_events = vec![event.clone(), saga_event.clone(), exploit_event.clone()];
        let context = || {
            let mut context = crate::game::triggers::PendingTriggerContext::single(pending());
            context.trigger_events = all_events.clone();
            context
        };
        state.zone_changes_this_turn.push_back(record.clone());
        state
            .sacrificed_permanents_this_turn
            .push_back(record.clone());
        state.stack.push_back(trigger_entry.clone());
        for (id, other_event) in [
            (ObjectId(802), &saga_event),
            (ObjectId(803), &exploit_event),
        ] {
            let mut entry = StackEntry {
                id,
                ..trigger_entry.clone()
            };
            if let StackEntryKind::TriggeredAbility { trigger_event, .. } = &mut entry.kind {
                *trigger_event = Some(other_event.clone());
            }
            state.stack.push_back(entry);
        }
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(801),
            ..trigger_entry.clone()
        });
        state.stack_trigger_event_batches.insert(
            ObjectId(800),
            vec![event.clone(), saga_event.clone(), exploit_event.clone()],
        );
        state.current_trigger_event = Some(event.clone());
        state.current_trigger_events.extend([
            event.clone(),
            saga_event.clone(),
            exploit_event.clone(),
        ]);
        state.delayed_triggers.push(DelayedTrigger::new(
            crate::types::ability::DelayedTriggerCondition::AtNextPhase {
                phase: crate::types::phase::Phase::End,
            },
            Box::new(ability.clone()),
            owner,
            paid,
            true,
        ));
        state.pending_trigger = Some(Box::new(pending()));
        state.deferred_triggers.projection_mut().push(context());
        state.pending_trigger_order = Some(PendingTriggerOrder {
            groups: vec![TriggerOrderGroup {
                controller: opponent_id,
                triggers: vec![context()],
                ordered: false,
            }],
            resume_after_ordering: None,
        });
        state.pending_trigger_event_batch = all_events.clone();
        state.pending_attack_trigger_events = all_events.clone();
        state.deferred_entry_events = vec![crate::types::game_state::ParkedEntry::pending(
            event.clone(),
            None,
        )];
        state.unsettled_entry_batch_events = vec![event.clone()];

        state.consumed_before_priority_trigger_events =
            vec![crate::game::triggers::ConsumedTriggerEventOccurrence {
                event: event.clone(),
                occurrence: 0,
                scope: Default::default(),
            }];
        state.pending_player_scope_sacrifice_choice = Some(
            crate::types::game_state::PendingPlayerScopeSacrificeChoice {
                ability: Box::new(ResolvedAbility::new(Effect::NoOp, Vec::new(), paid, owner)),
                remaining_players: Vec::new(),
                selections: Vec::new(),
                completion: crate::types::game_state::PendingPlayerScopeSacrificeCompletion {
                    deferred_events: all_events.clone(),
                    ..Default::default()
                },
                resolving_entry: None,
            },
        );
        state.pending_simultaneous_unless = Some(Box::new(
            crate::types::game_state::PendingSimultaneousUnless {
                ability: Box::new(ResolvedAbility::new(Effect::NoOp, Vec::new(), paid, owner)),
                unless_pay: crate::types::ability::UnlessPayModifier {
                    kind: Default::default(),
                    cost: crate::types::ability::AbilityCost::Tap,
                    payer: TargetFilter::ScopedPlayer,
                },
                instances: 1,
                // CR 603.10 + CR 101.4: a delivery paused mid-way holds a
                // completed step's `ZoneChanged` and the discard pick not yet
                // delivered (retained only for its chooser).
                phase: crate::types::game_state::SimultaneousUnlessPhase::Delivering(
                    crate::types::game_state::SimultaneousUnlessDelivery {
                        discards: vec![(
                            opponent_id,
                            ObjectIncarnationRef::from_object(&state.objects[&paid]),
                        )],
                        unpaid: Vec::new(),
                        sacrifices: Vec::new(),
                        held_events: vec![event.clone()],
                    },
                ),
                trigger_event: Some(event.clone()),
                resolving_entry: None,
            },
        ));
        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: opponent_id,
            trigger_controller: Some(opponent_id),
            trigger_event: Some(event.clone()),
            trigger_events: all_events.clone(),
            target_slots: Vec::new(),
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress::default(),
            source_id: Some(paid),
            description: None,
        };
        // CR 611.2a: an until-event effect latches its source's context when created.
        state.transient_continuous_effects.push_back(
            crate::types::game_state::TransientContinuousEffect {
                id: 1,
                source_id: paid,
                controller: owner,
                timestamp: 1,
                duration: crate::types::ability::Duration::UntilEvent {
                    event: Box::new(crate::types::ability::TriggerDefinition::new(
                        crate::types::triggers::TriggerMode::ChangesZone,
                    )),
                },
                affected: TargetFilter::SelfRef,
                affected_recipient: None,
                fixed_affected_set: None,
                modifications: Vec::new(),
                condition: None,
                duration_subject: None,
                duration_event_source: record.trigger_source_context.clone().map(Box::new),
                chosen_direction: None,
                end_permission: None,
                granting_object: None,
                source_name: "Paid Permanent".to_string(),
                public_source_name: Default::default(),
                // Merge seam (upstream/main): object-anchored test effect,
                // never an installer-bound bar.
                bound_actor: None,
            },
        );
        let departed_object = state.objects[&departed].clone();
        let departed_spell = |ability: ResolvedAbility, object: GameObject| DepartedStackSpell {
            entry: StackEntry {
                id: departed,
                source_id: departed,
                controller: owner,
                kind: StackEntryKind::Spell {
                    card_id: CardId(14),
                    ability: Some(Box::new(ability)),
                    casting_variant: CastingVariant::default(),
                    actual_mana_spent: 2,
                },
            },
            object: Box::new(object),
        };
        // Incarnation 2 names the hidden source only in its entry ability's sub-ability, so
        // the read-only selection must find it through the ability chain alone.
        let mut unpaid_object = departed_object.clone();
        unpaid_object.mana_spent_source_snapshots.clear();
        let mut sub_only = ResolvedAbility::new(Effect::NoOp, Vec::new(), departed, owner);
        sub_only.sub_ability = Some(Box::new(ability.clone()));
        state.departed_stack_spells.insert(
            departed,
            im::HashMap::from(vec![
                (1u64, departed_spell(ability.clone(), departed_object)),
                (2u64, departed_spell(sub_only, unpaid_object)),
            ]),
        );
        // CR 113.7a + CR 608.2h: a countered activated ability of the public `paid` source
        // keeps its entry whole, latched ability chain and in-flight activation record
        // included; the projection redacts it exactly as it did on the stack (CR 400.2).
        let departed_activation = ObjectId(804);
        let mut departed_ability = ability.clone();
        departed_ability.activation_record = Some(Box::new(
            crate::types::game_state::AbilityActivationRecord {
                activator: owner,
                source: paid,
                source_lki: state.objects[&paid].snapshot_public_characteristics(),
                source_zone: Zone::Battlefield,
                ability_tag: None,
                is_loyalty_ability: false,
                activation_cost: crate::types::events::BoundActivationCost::Unknown,
                targets: Vec::new(),
            },
        ));
        state.departed_activated_abilities.insert(
            departed_activation,
            StackEntry {
                id: departed_activation,
                source_id: paid,
                controller: owner,
                kind: StackEntryKind::ActivatedAbility {
                    source_id: paid,
                    ability: Box::new(departed_ability),
                },
            },
        );
        // A departed trigger of the same public source gets the per-entry
        // redaction a live stack entry gets. Seeds `ability` (trigger-source
        // payment + linked members, sub/else chain), never an activation
        // record — production never latches one onto a trigger.
        let departed_trigger = ObjectId(805);
        state.departed_triggered_abilities.insert(
            departed_trigger,
            StackEntry {
                id: departed_trigger,
                source_id: paid,
                controller: owner,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: paid,
                    ability: Box::new(ability.clone()),
                    condition: None,
                    trigger_event: Some(event.clone()),
                    description: None,
                    source_name: "Paid Permanent".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            },
        );
        let departed_activation_record = |state: &GameState| {
            state.departed_activated_abilities[&departed_activation]
                .ability()
                .and_then(|ability| ability.activation_record.clone())
        };
        assert!(
            departed_activation_record(&state).is_some(),
            "reach-guard: the departed activation carries its activation record"
        );

        // Every payment vector the projection retains, labelled by carrier.
        fn carriers(state: &GameState) -> Vec<(String, Vec<ManaSpentSourceSnapshot>)> {
            let mut out = Vec::new();
            let mut push = |label: &str, payment: &[ManaSpentSourceSnapshot]| {
                out.push((label.to_string(), payment.to_vec()));
            };
            let from_ability = |ability: &ResolvedAbility| {
                ability
                    .trigger_source
                    .as_ref()
                    .map(|context| context.mana_spent_source_snapshots.clone())
                    .unwrap_or_default()
            };
            let from_event = |event: &GameEvent| match event {
                GameEvent::ZoneChanged { record, .. }
                | GameEvent::CreatureExploited { record, .. } => record
                    .trigger_source_context
                    .as_ref()
                    .map(|context| context.mana_spent_source_snapshots.clone())
                    .unwrap_or_default(),
                GameEvent::SagaChapterAbilityResolved { saga, .. } => {
                    saga.mana_spent_source_snapshots.clone()
                }
                _ => Vec::new(),
            };
            for (id, object) in state.objects.iter() {
                if !object.mana_spent_source_snapshots.is_empty() {
                    push(
                        &format!("object {id:?}"),
                        &object.mana_spent_source_snapshots,
                    );
                }
            }
            for record in &state.zone_changes_this_turn {
                if let Some(context) = record.trigger_source_context.as_ref() {
                    push(
                        "zone_changes_this_turn",
                        &context.mana_spent_source_snapshots,
                    );
                }
            }
            for record in &state.sacrificed_permanents_this_turn {
                if let Some(context) = record.trigger_source_context.as_ref() {
                    push(
                        "sacrificed_permanents_this_turn",
                        &context.mana_spent_source_snapshots,
                    );
                }
            }
            for entry in state.stack.iter().chain(state.resolving_stack_entry.iter()) {
                if let Some(ability) = entry.ability() {
                    push(
                        &format!("entry {:?} ability", entry.id),
                        &from_ability(ability),
                    );
                    if let Some(sub) = ability.sub_ability.as_deref() {
                        push(
                            &format!("entry {:?} sub_ability", entry.id),
                            &from_ability(sub),
                        );
                    }
                    if let Some(other) = ability.else_ability.as_deref() {
                        push(
                            &format!("entry {:?} else_ability", entry.id),
                            &from_ability(other),
                        );
                    }
                }
                if let StackEntryKind::TriggeredAbility {
                    trigger_event: Some(event),
                    ..
                } = &entry.kind
                {
                    push(
                        &format!("entry {:?} trigger_event", entry.id),
                        &from_event(event),
                    );
                }
            }
            for events in state.stack_trigger_event_batches.values() {
                for event in events {
                    push("stack_trigger_event_batches", &from_event(event));
                }
            }
            if let Some(event) = state.current_trigger_event.as_ref() {
                push("current_trigger_event", &from_event(event));
            }
            for event in &state.current_trigger_events {
                push("current_trigger_events", &from_event(event));
            }
            for trigger in &state.delayed_triggers {
                push("delayed_triggers", &from_ability(&trigger.ability));
            }
            if let Some(pending) = state.pending_trigger.as_ref() {
                push("pending_trigger", &from_ability(&pending.ability));
            }
            for context in &state.deferred_triggers {
                push("deferred_triggers", &from_ability(&context.pending.ability));
            }
            if let Some(order) = state.pending_trigger_order.as_ref() {
                for group in &order.groups {
                    for context in &group.triggers {
                        push(
                            "pending_trigger_order",
                            &from_ability(&context.pending.ability),
                        );
                    }
                }
            }
            if let Some(event) = state
                .pending_trigger
                .as_ref()
                .and_then(|pending| pending.trigger_event.as_ref())
            {
                push("pending_trigger trigger_event", &from_event(event));
            }
            let order_contexts = state
                .pending_trigger_order
                .iter()
                .flat_map(|order| order.groups.iter())
                .flat_map(|group| group.triggers.iter());
            for (label, context) in state
                .deferred_triggers
                .iter()
                .map(|context| ("deferred_triggers", context))
                .chain(order_contexts.map(|context| ("pending_trigger_order", context)))
            {
                if let Some(event) = context.pending.trigger_event.as_ref() {
                    push(&format!("{label} trigger_event"), &from_event(event));
                }
                for event in &context.trigger_events {
                    push(&format!("{label} trigger_events"), &from_event(event));
                }
            }
            for (label, events) in [
                (
                    "pending_trigger_event_batch",
                    &state.pending_trigger_event_batch,
                ),
                (
                    "pending_attack_trigger_events",
                    &state.pending_attack_trigger_events,
                ),
                (
                    "unsettled_entry_batch_events",
                    &state.unsettled_entry_batch_events,
                ),
            ] {
                for event in events {
                    push(label, &from_event(event));
                }
            }
            for event in state.parked_entry_events() {
                push("deferred_entry_events", &from_event(event));
            }
            for occurrence in &state.consumed_before_priority_trigger_events {
                push(
                    "consumed_before_priority_trigger_events",
                    &from_event(&occurrence.event),
                );
            }
            if let Some(choice) = state.pending_player_scope_sacrifice_choice.as_ref() {
                for event in &choice.completion.deferred_events {
                    push("pending_player_scope_sacrifice_choice", &from_event(event));
                }
            }
            if let Some(poll) = state.pending_simultaneous_unless.as_deref() {
                for event in poll.trigger_event.iter() {
                    push("pending_simultaneous_unless", &from_event(event));
                }
                for event in poll.delivery().into_iter().flat_map(|d| &d.held_events) {
                    push("pending_simultaneous_unless", &from_event(event));
                }
            }
            match &state.waiting_for {
                WaitingFor::TriggerTargetSelection {
                    trigger_event,
                    trigger_events,
                    ..
                } => {
                    for event in trigger_event.iter() {
                        push("TriggerTargetSelection trigger_event", &from_event(event));
                    }
                    for event in trigger_events {
                        push("TriggerTargetSelection trigger_events", &from_event(event));
                    }
                }
                WaitingFor::UnlessPayment {
                    trigger_event: Some(event),
                    ..
                } => push("UnlessPayment trigger_event", &from_event(event)),
                WaitingFor::UnlessPaymentChooseCost {
                    trigger_event: Some(event),
                    ..
                } => push("UnlessPaymentChooseCost trigger_event", &from_event(event)),
                WaitingFor::ChooseObjectsSelection {
                    trigger_event: Some(event),
                    ..
                } => push("ChooseObjectsSelection trigger_event", &from_event(event)),
                WaitingFor::EachPlayerCopyChosenSelection {
                    trigger_event: Some(event),
                    ..
                } => push(
                    "EachPlayerCopyChosenSelection trigger_event",
                    &from_event(event),
                ),
                _ => {}
            }
            for effect in &state.transient_continuous_effects {
                if let Some(context) = effect.duration_event_source.as_deref() {
                    push(
                        "transient_continuous_effects duration_event_source",
                        &context.mana_spent_source_snapshots,
                    );
                }
            }
            for (id, entry) in state.departed_activated_abilities.iter() {
                if let Some(ability) = entry.ability() {
                    push(
                        &format!("departed activation {id:?} ability"),
                        &from_ability(ability),
                    );
                    if let Some(sub) = ability.sub_ability.as_deref() {
                        push(
                            &format!("departed activation {id:?} sub_ability"),
                            &from_ability(sub),
                        );
                    }
                    if let Some(other) = ability.else_ability.as_deref() {
                        push(
                            &format!("departed activation {id:?} else_ability"),
                            &from_ability(other),
                        );
                    }
                }
            }
            for (id, entry) in state.departed_triggered_abilities.iter() {
                if let Some(ability) = entry.ability() {
                    push(
                        &format!("departed trigger {id:?} ability"),
                        &from_ability(ability),
                    );
                    if let Some(sub) = ability.sub_ability.as_deref() {
                        push(
                            &format!("departed trigger {id:?} sub_ability"),
                            &from_ability(sub),
                        );
                    }
                    if let Some(other) = ability.else_ability.as_deref() {
                        push(
                            &format!("departed trigger {id:?} else_ability"),
                            &from_ability(other),
                        );
                    }
                }
            }
            for (_, incarnations) in state.departed_stack_spells.iter() {
                for (incarnation, spell) in incarnations.iter() {
                    if !spell.object.mana_spent_source_snapshots.is_empty() {
                        push(
                            &format!("departed {incarnation} object"),
                            &spell.object.mana_spent_source_snapshots,
                        );
                    }
                    if let Some(ability) = spell.entry.ability() {
                        if ability.trigger_source.is_some() {
                            push(
                                &format!("departed {incarnation} entry ability"),
                                &from_ability(ability),
                            );
                        }
                        if let Some(sub) = ability.sub_ability.as_deref() {
                            push(
                                &format!("departed {incarnation} entry sub_ability"),
                                &from_ability(sub),
                            );
                        }
                    }
                }
            }
            out
        }

        let raw = carriers(&state);
        let expected_labels = [
            "zone_changes_this_turn",
            "sacrificed_permanents_this_turn",
            "entry ObjectId(800) ability",
            "entry ObjectId(800) sub_ability",
            "entry ObjectId(800) else_ability",
            "entry ObjectId(800) trigger_event",
            "entry ObjectId(801) ability",
            "entry ObjectId(801) trigger_event",
            // `SagaChapterAbilityResolved` and `CreatureExploited` trigger events; both are
            // also seeded into the batches and `current_trigger_events` below.
            "entry ObjectId(802) trigger_event",
            "entry ObjectId(803) trigger_event",
            "stack_trigger_event_batches",
            "current_trigger_event",
            "current_trigger_events",
            "delayed_triggers",
            "pending_trigger",
            "deferred_triggers",
            "pending_trigger_order",
            // Trigger-collection event carriers, kept by their controller (the opponent).
            "pending_trigger trigger_event",
            "deferred_triggers trigger_event",
            "deferred_triggers trigger_events",
            "pending_trigger_order trigger_event",
            "pending_trigger_order trigger_events",
            "pending_trigger_event_batch",
            "TriggerTargetSelection trigger_event",
            "TriggerTargetSelection trigger_events",
            // Event queues and the until-event effect that every viewer keeps.
            "pending_attack_trigger_events",
            "consumed_before_priority_trigger_events",
            "deferred_entry_events",
            "unsettled_entry_batch_events",
            "pending_player_scope_sacrifice_choice",
            "pending_simultaneous_unless",
            "transient_continuous_effects duration_event_source",
            "departed 1 object",
            "departed 1 entry ability",
            "departed 1 entry sub_ability",
            "departed 2 entry sub_ability",
            "departed activation ObjectId(804) ability",
            "departed activation ObjectId(804) sub_ability",
            "departed activation ObjectId(804) else_ability",
            "departed trigger ObjectId(805) ability",
            "departed trigger ObjectId(805) sub_ability",
            "departed trigger ObjectId(805) else_ability",
        ];
        for label in expected_labels {
            assert!(
                raw.iter().any(|(carrier, _)| carrier == label),
                "reach-guard: the seeded `{label}` carrier is present"
            );
        }
        for (carrier, carried) in &raw {
            assert_eq!(
                carried, &payment,
                "reach-guard: raw `{carrier}` names both sources"
            );
        }

        let opponent = filter_state_for_viewer(&state, opponent_id);
        assert_eq!(
            opponent.objects[&hidden_source].name, HIDDEN_CARD_NAME,
            "reach-guard: the mana source in hand is hidden from the opponent"
        );
        assert_eq!(opponent.objects[&paid].name, "Paid Permanent");
        let projected = carriers(&opponent);
        let projected_labels: Vec<&String> = projected.iter().map(|(label, _)| label).collect();
        for label in expected_labels {
            assert!(
                projected.iter().any(|(carrier, _)| carrier == label),
                "the public `{label}` carrier is kept; carriers: {projected_labels:?}"
            );
        }
        for (carrier, carried) in &projected {
            assert_eq!(carried.len(), 2, "{carrier}: payment vector length kept");
            assert_eq!(carried[0].source_id, hidden_source, "{carrier}: id kept");
            assert_eq!(
                carried[0].lki.name, HIDDEN_CARD_NAME,
                "{carrier}: the hidden mana source is still named"
            );
            assert!(carried[0].lki.card_types.is_empty(), "{carrier}");
            assert_eq!(
                carried[1], payment[1],
                "{carrier}: the visible mana source's entry is kept"
            );
        }

        let owner_view = filter_state_for_viewer(&state, owner);
        for (carrier, carried) in carriers(&owner_view) {
            assert_eq!(carried, payment, "owner keeps `{carrier}` intact");
        }
        assert_eq!(
            carriers(&state),
            raw,
            "authoritative state is untouched by the projection"
        );
        // CR 602.2: the activation record is engine authority, cleared from every viewer's
        // copy of the departed activation as from a live one; authoritative state keeps it.
        let spectator_view = filter_state_for_unseated_viewer(&state);
        for (label, view) in [
            ("opponent", &opponent),
            ("spectator", &spectator_view),
            ("owner", &owner_view),
        ] {
            assert!(
                view.departed_activated_abilities
                    .contains_key(&departed_activation),
                "reach-guard ({label}): the public source's departed activation is kept"
            );
            assert!(
                departed_activation_record(view).is_none(),
                "{label}: the departed activation's activation record is cleared"
            );
        }
        assert!(
            departed_activation_record(&state).is_some(),
            "authoritative state keeps the departed activation's record"
        );

        // CR 406.3 + CR 406.3a: the linked-exile vectors ride the same carriers. Independent
        // JSON key-walk oracle over the whole state; the visible member and every id, owner,
        // slot and order survive, and only the hidden member's mana value is zeroed.
        let raw_linked = linked_arrays_under(&state, "");
        let raw_linked_paths: Vec<&String> = raw_linked.iter().map(|(path, _)| path).collect();
        for prefix in [
            "/zone_changes_this_turn/",
            "/sacrificed_permanents_this_turn/",
            "/stack/",
            "/resolving_stack_entry/",
            "/stack_trigger_event_batches/",
            "/current_trigger_event/",
            "/current_trigger_events/",
            "/delayed_triggers/",
            "/pending_trigger/",
            "/deferred_triggers/",
            "/pending_trigger_order/",
            "/pending_trigger_event_batch/",
            "/pending_attack_trigger_events/",
            "/deferred_entry_events/",
            "/unsettled_entry_batch_events/",
            "/consumed_before_priority_trigger_events/",
            "/pending_player_scope_sacrifice_choice/",
            "/pending_simultaneous_unless/",
            "/waiting_for/",
            "/transient_continuous_effects/",
            "/departed_stack_spells/",
            "/departed_activated_abilities/",
            "/departed_triggered_abilities/",
        ] {
            assert!(
                raw_linked
                    .iter()
                    .any(|(path, carried)| path.starts_with(prefix) && carried == &linked),
                "reach-guard: a raw `{prefix}` carrier latches the linked members; \
                 paths: {raw_linked_paths:#?}"
            );
        }
        for (path, carried) in &raw_linked {
            assert!(
                carried.is_empty() || carried == &linked,
                "reach-guard: raw `{path}` holds the seeded members"
            );
        }
        assert_eq!(
            opponent.objects[&hidden_member].name, HIDDEN_CARD_NAME,
            "reach-guard: the face-down member is hidden from the opponent"
        );
        let opponent_linked = linked_arrays_under(&opponent, "");
        assert_eq!(
            opponent_linked
                .iter()
                .map(|(path, _)| path)
                .collect::<Vec<_>>(),
            raw_linked_paths,
            "opponent: every linked-exile carrier is kept"
        );
        assert_eq!(
            assert_linked_members_zeroed(&raw_linked, &opponent_linked, hidden_member, "opponent"),
            raw_linked
                .iter()
                .filter(|(_, carried)| !carried.is_empty())
                .count(),
            "opponent: the hidden member is zeroed in every carrier"
        );
        let spectator = filter_state_for_unseated_viewer(&state);
        assert_eq!(
            spectator.objects[&hidden_member].name, HIDDEN_CARD_NAME,
            "reach-guard: the face-down member is hidden from a spectator"
        );
        assert!(
            assert_linked_members_zeroed(
                &raw_linked,
                &linked_arrays_under(&spectator, ""),
                hidden_member,
                "spectator",
            ) > 0,
            "spectator: the hidden member is zeroed"
        );
        assert_eq!(
            owner_view.objects[&hidden_member].name, "Secret Hideaway",
            "reach-guard: the owner, a latched looker, may look at the face-down member"
        );
        for (path, carried) in linked_arrays_under(&owner_view, "") {
            assert!(
                raw_linked
                    .iter()
                    .any(|(raw_path, raw_members)| *raw_path == path && *raw_members == carried),
                "owner keeps `{path}` intact"
            );
        }
        assert_eq!(
            linked_arrays_under(&state, ""),
            raw_linked,
            "authoritative linked-exile vectors are untouched by the projections"
        );

        // The other prompts that hold a trigger event reach every viewer; each is seeded
        // alone because `waiting_for` holds one prompt. The unless-payment prompts'
        // `pending_effect` latches the payment too (its own rows are in
        // `paused_ability_carriers_blank_only_hidden_mana_source_payment_snapshots`).
        let pending_effect = || Box::new(ability.clone());
        let prompts = [
            (
                "UnlessPayment trigger_event",
                WaitingFor::UnlessPayment {
                    player: opponent_id,
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 2 },
                    },
                    pending_effect: pending_effect().into(),
                    trigger_event: Some(event.clone()),
                    effect_description: None,
                    remaining: Vec::new(),
                    affected_object: None,
                    repeat: None,
                },
            ),
            (
                "UnlessPaymentChooseCost trigger_event",
                WaitingFor::UnlessPaymentChooseCost {
                    player: opponent_id,
                    costs: Vec::new(),
                    pending_effect: pending_effect().into(),
                    trigger_event: Some(event.clone()),
                    effect_description: None,
                    remaining_choices: Vec::new(),
                    chosen: Vec::new(),
                    affected_object: None,
                },
            ),
            (
                "ChooseObjectsSelection trigger_event",
                WaitingFor::ChooseObjectsSelection {
                    player: opponent_id,
                    eligible: Vec::new(),
                    min: 0,
                    max: None,
                    trigger_event: Some(event.clone()),
                },
            ),
            (
                "EachPlayerCopyChosenSelection trigger_event",
                WaitingFor::EachPlayerCopyChosenSelection {
                    player: opponent_id,
                    eligible: Vec::new(),
                    min: 0,
                    max: 1,
                    choose_filter: TargetFilter::Any,
                    copy_modifications: Vec::new(),
                    scale: None,
                    choose_scope: Default::default(),
                    source_id: paid,
                    source_controller: owner,
                    remaining_players: Vec::new(),
                    all_choices: Vec::new(),
                    scoped_players: Vec::new(),
                    trigger_event: Some(event.clone()),
                },
            ),
        ];
        for (label, prompt) in prompts {
            let mut prompted = state.clone();
            prompted.waiting_for = prompt;
            assert!(
                carriers(&prompted)
                    .iter()
                    .any(|(carrier, carried)| carrier == label && carried == &payment),
                "reach-guard: the raw `{label}` names both sources"
            );
            let view = filter_state_for_viewer(&prompted, opponent_id);
            let raw_prompt_linked = linked_arrays_under(&prompted, "/waiting_for/");
            assert!(
                raw_prompt_linked
                    .iter()
                    .any(|(_, carried)| carried == &linked),
                "reach-guard: the raw `{label}` latches the linked members"
            );
            let prompt_linked = linked_arrays_under(&view, "/waiting_for/");
            assert_eq!(
                prompt_linked.len(),
                raw_prompt_linked.len(),
                "{label}: every linked-exile array is kept"
            );
            assert_eq!(
                assert_linked_members_zeroed(
                    &raw_prompt_linked,
                    &prompt_linked,
                    hidden_member,
                    label
                ),
                raw_prompt_linked
                    .iter()
                    .filter(|(_, carried)| !carried.is_empty())
                    .count(),
                "{label}: the hidden linked member is zeroed in every array"
            );
            let projected = carriers(&view);
            let Some((_, carried)) = projected.iter().find(|(carrier, _)| carrier == label) else {
                panic!("the public `{label}` carrier is kept");
            };
            assert_eq!(carried[0].source_id, hidden_source, "{label}: id kept");
            assert_eq!(
                carried[0].lki.name, HIDDEN_CARD_NAME,
                "{label}: the hidden mana source is blanked"
            );
            assert_eq!(
                carried[1], payment[1],
                "{label}: the visible mana source's entry is kept"
            );
            if let WaitingFor::UnlessPayment { pending_effect, .. }
            | WaitingFor::UnlessPaymentChooseCost { pending_effect, .. } = &view.waiting_for
            {
                let carried = &pending_effect
                    .trigger_source
                    .as_ref()
                    .expect("the prompt keeps its ability's source context")
                    .mana_spent_source_snapshots;
                assert_eq!(carried[0].source_id, hidden_source, "{label}: id kept");
                assert_eq!(
                    carried[0].lki.name, HIDDEN_CARD_NAME,
                    "{label}: the pending_effect's hidden mana source is blanked"
                );
                assert_eq!(carried[1], payment[1], "{label}: pending_effect visible");
            }
        }

        // U-H2. CR 400.2 + CR 401.2 + CR 603.3: a parked as-enters roll's held trigger
        // contexts are engine continuations; every audience's projection drops them, the
        // owner's included, and the parked entry stays. Seeded on a separate state so
        // the assertions above are untouched.
        let mut held_state = state.clone();
        held_state.deferred_entry_events[0].held_triggers = vec![context()];
        assert_eq!(
            held_state.deferred_entry_events[0].held_triggers[0]
                .pending
                .ability
                .trigger_source
                .as_ref()
                .map(|source| source.mana_spent_source_snapshots.clone()),
            Some(payment.clone()),
            "reach-guard: the held context names the hidden mana source"
        );
        for (audience, view) in [
            (
                "opponent",
                filter_state_for_viewer(&held_state, opponent_id),
            ),
            ("spectator", filter_state_for_unseated_viewer(&held_state)),
            ("owner", filter_state_for_viewer(&held_state, owner)),
        ] {
            assert_eq!(
                view.deferred_entry_events.len(),
                1,
                "{audience}: the parked entry stays"
            );
            assert!(
                view.deferred_entry_events[0].held_triggers.is_empty(),
                "{audience}: the held contexts are dropped"
            );
            let wire = serde_json::to_value(&view).expect("the projection serializes");
            assert!(
                wire["deferred_entry_events"][0]
                    .get("held_triggers")
                    .is_none(),
                "{audience}: no held_triggers key on the wire"
            );
        }
        assert_eq!(
            held_state.deferred_entry_events[0].held_triggers,
            vec![context()],
            "the authoritative state keeps its held contexts"
        );
    }

    /// CR 406.3 + CR 406.3a: the three carriers whose copy-on-write pass first SELECTS what
    /// to redact (a departed stack spell's entry ability, an object replacement rider, an
    /// until-event effect's `duration_event_source`) latch a source context whose payment
    /// names only a VISIBLE mana source but whose linked-exile vector names a face-down
    /// member hidden from the opponent. The selectors must pick them by the linked member
    /// alone, so the opponent and a spectator see only that member's mana value zeroed;
    /// the owner (a latched looker) and authoritative state keep the real value.
    #[test]
    fn selector_gated_carriers_zero_hidden_linked_exile_member_without_hidden_payer() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let opponent_id = PlayerId(1);
        let public_source = create_object(
            &mut state,
            CardId(12),
            owner,
            "Public Forest".to_string(),
            Zone::Battlefield,
        );
        let paid = create_object(
            &mut state,
            CardId(13),
            owner,
            "Paid Permanent".to_string(),
            Zone::Battlefield,
        );
        let departed = create_object(
            &mut state,
            CardId(14),
            owner,
            "Departed Spell".to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&paid)
            .expect("seeded object")
            .mana_spent_source_snapshots = vec![ManaSpentSourceSnapshot {
            source_id: public_source,
            lki: state.objects[&public_source].snapshot_for_mana_spent(),
        }];
        let linked = seed_linked_exile_members(&mut state, owner, paid);
        let hidden_member = linked[0].exiled_id;
        let mut record = state.objects[&paid].snapshot_for_zone_change(
            paid,
            Some(Zone::Stack),
            Zone::Battlefield,
        );
        record.linked_exile_snapshot = linked.clone();
        record.sync_trigger_source_context();
        let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), paid, owner);
        ability.trigger_source = record.trigger_source_context.clone();
        // The departed entry names the linked member only in its sub-ability.
        let mut sub_only = ResolvedAbility::new(Effect::NoOp, Vec::new(), departed, owner);
        sub_only.sub_ability = Some(Box::new(ability.clone()));
        state.departed_stack_spells.insert(
            departed,
            im::HashMap::from(vec![(
                1u64,
                DepartedStackSpell {
                    entry: StackEntry {
                        id: departed,
                        source_id: departed,
                        controller: owner,
                        kind: StackEntryKind::Spell {
                            card_id: CardId(14),
                            ability: Some(Box::new(sub_only)),
                            casting_variant: CastingVariant::default(),
                            actual_mana_spent: 2,
                        },
                    },
                    object: Box::new(state.objects[&departed].clone()),
                },
            )]),
        );
        let rider = state.install_replacement_continuation(ability.clone());
        state
            .objects
            .get_mut(&paid)
            .expect("paid object")
            .replacement_definitions =
            vec![ReplacementDefinition::new(ReplacementEvent::DamageDone).runtime_execute(rider)]
                .into();
        state.transient_continuous_effects.push_back(
            crate::types::game_state::TransientContinuousEffect {
                id: 1,
                source_id: paid,
                controller: owner,
                timestamp: 1,
                duration: crate::types::ability::Duration::UntilEvent {
                    event: Box::new(crate::types::ability::TriggerDefinition::new(
                        crate::types::triggers::TriggerMode::ChangesZone,
                    )),
                },
                affected: TargetFilter::SelfRef,
                affected_recipient: None,
                fixed_affected_set: None,
                modifications: Vec::new(),
                condition: None,
                duration_subject: None,
                duration_event_source: record.trigger_source_context.clone().map(Box::new),
                chosen_direction: None,
                end_permission: None,
                granting_object: None,
                source_name: "Paid Permanent".to_string(),
                public_source_name: Default::default(),
                // Merge seam (upstream/main): object-anchored test effect,
                // never an installer-bound bar.
                bound_actor: None,
            },
        );

        let opponent = filter_state_for_viewer(&state, opponent_id);
        let spectator = filter_state_for_unseated_viewer(&state);
        let owner_view = filter_state_for_viewer(&state, owner);
        assert_eq!(
            opponent.objects[&hidden_member].name, HIDDEN_CARD_NAME,
            "reach-guard: the face-down member is hidden from the opponent"
        );
        assert_eq!(
            opponent.objects[&public_source].name, "Public Forest",
            "reach-guard: the only payer is visible, so no payment entry selects a carrier"
        );
        for prefix in [
            format!("/departed_stack_spells/{}/", departed.0),
            "/replacement_continuations/".to_string(),
            "/transient_continuous_effects/".to_string(),
        ] {
            let raw = linked_arrays_under(&state, &prefix);
            assert!(
                !raw.is_empty() && raw.iter().all(|(_, carried)| carried == &linked),
                "reach-guard: raw `{prefix}` latches both linked members: {raw:#?}"
            );
            for (viewer, view) in [("opponent", &opponent), ("spectator", &spectator)] {
                let projected = linked_arrays_under(view, &prefix);
                assert_eq!(
                    projected.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                    raw.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                    "{viewer}: `{prefix}` keeps every linked-exile array"
                );
                assert_eq!(
                    assert_linked_members_zeroed(
                        &raw,
                        &projected,
                        hidden_member,
                        &format!("{viewer} `{prefix}`"),
                    ),
                    raw.len(),
                    "{viewer}: `{prefix}` zeroes the hidden linked member"
                );
            }
            assert_eq!(
                linked_arrays_under(&owner_view, &prefix),
                raw,
                "the owner keeps `{prefix}` intact"
            );
            assert_eq!(
                linked_arrays_under(&state, &prefix),
                raw,
                "authoritative `{prefix}` is untouched"
            );
        }
    }

    /// Hiding a departed player's hand is presentation, so it belongs to the filter alone. The
    /// rules side answers from `hidden_from`, and recorded games replay with that answer.
    #[test]
    fn a_leavers_exiled_hand_card_is_hidden_by_the_filter_not_by_hidden_from() {
        use crate::game::scenario_db::GameScenarioDbExt;

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db);
        let mut runner = scenario.build();
        assert!(hidden_from(runner.state(), P0).contains(&dragon));
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("conceding is legal");

        let state = runner.state();
        assert!(state.eliminated_players.contains(&P1), "reach: P1 left");
        assert_eq!(state.objects[&dragon].zone, Zone::Exile);
        assert_eq!(state.objects[&dragon].name, "Shivan Dragon");
        assert!(!hidden_from(state, P0).contains(&dragon));
        // CR 402.3: P0 never saw this hand.
        assert_eq!(
            filter_state_for_viewer(state, P0).objects[&dragon].name,
            HIDDEN_CARD_NAME
        );
    }

    /// The same split for the loser's hand between the games of a match.
    #[test]
    fn a_lost_games_hand_is_hidden_by_the_filter_not_by_hidden_from() {
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::match_config::{MatchPhase, MatchType};

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.state_mut().match_config.match_type = MatchType::Bo3;
        assert!(hidden_from(runner.state(), P0).contains(&dragon));
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("conceding is legal");

        let state = runner.state();
        assert_eq!(
            state.match_phase,
            MatchPhase::BetweenGames,
            "reach: the match goes on"
        );
        assert_eq!(state.objects[&dragon].zone, Zone::Hand);
        assert_eq!(state.objects[&dragon].name, "Shivan Dragon");
        assert!(!hidden_from(state, P0).contains(&dragon));
        // CR 402.3: P0 never saw this hand.
        assert_eq!(
            filter_state_for_viewer(state, P0).objects[&dragon].name,
            HIDDEN_CARD_NAME
        );
    }

    #[test]
    fn discard_picker_projects_choices_and_keeps_its_resume_event_in_the_save() {
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::game_state::PersistedGameState;
        use crate::types::mana::{ManaType, ManaUnit};

        // Drekavac: “When this creature enters, sacrifice it unless you discard a
        // noncreature card.” CR 118.12a: the controller can choose to pay the cost.
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let drekavac = scenario.add_real_card(P0, "Drekavac", Zone::Hand, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        let island = scenario.add_real_card(P0, "Island", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            [ManaType::Black, ManaType::Colorless]
                .into_iter()
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        runner.cast(drekavac).commit();
        for _ in 0..4 {
            runner.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::UnlessPayment {
                player: P0,
                trigger_event: Some(GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. }),
                ..
            } if *object_id == drekavac
        ));
        runner.act(GameAction::PayUnlessCost { pay: true }).unwrap();
        let state = runner.state();
        let WaitingFor::WardDiscardChoice {
            cards,
            trigger_event:
                Some(GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                }),
            ..
        } = &state.waiting_for
        else {
            panic!("the discard selection must carry the entry event for its continuation")
        };
        assert_eq!(*object_id, drekavac);
        assert!(cards.contains(&forest) && cards.contains(&island));
        for (view, sees_hand) in [
            (filter_state_for_viewer(state, P0), true),
            (filter_state_for_viewer(state, P1), false),
            (filter_state_for_unseated_viewer(state), false),
        ] {
            let wire = serde_json::to_value(&view.waiting_for).unwrap();
            assert_eq!(wire["type"], "WardDiscardChoice");
            assert!(wire["data"].get("trigger_event").is_none());
            let WaitingFor::WardDiscardChoice {
                cards: visible,
                remaining: 1,
                ..
            } = view.waiting_for
            else {
                panic!("the public prompt must still select one card")
            };
            if sees_hand {
                assert_eq!(&visible, cards);
            } else {
                assert!(visible.is_empty());
            }
        }
        let bytes = serde_json::to_vec(&PersistedGameState::capture(state.clone())).unwrap();
        let restored = serde_json::from_slice::<PersistedGameState>(&bytes)
            .unwrap()
            .into_game_state()
            .unwrap();
        assert_eq!(restored.waiting_for, state.waiting_for);
    }

    /// The payment fixture shared by the paused-ability carrier rows: a hidden mana source
    /// (`Secret Island`, in its owner's hand), a visible one (`Public Forest`), and a public
    /// paid permanent whose two-node ability latches both payment entries, and both members
    /// of `linked` (a face-down card hidden from the opponent, a face-up card).
    struct PaymentFixture {
        state: GameState,
        owner: PlayerId,
        opponent: PlayerId,
        hidden_source: ObjectId,
        paid: ObjectId,
        payment: Vec<ManaSpentSourceSnapshot>,
        linked: Vec<LinkedExileSnapshot>,
        ability: ResolvedAbility,
        event: GameEvent,
    }

    fn payment_fixture() -> PaymentFixture {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let hidden_source = create_object(
            &mut state,
            CardId(11),
            owner,
            "Secret Island".to_string(),
            Zone::Hand,
        );
        let public_source = create_object(
            &mut state,
            CardId(12),
            owner,
            "Public Forest".to_string(),
            Zone::Battlefield,
        );
        let paid = create_object(
            &mut state,
            CardId(13),
            owner,
            "Paid Permanent".to_string(),
            Zone::Battlefield,
        );
        let payment = vec![
            ManaSpentSourceSnapshot {
                source_id: hidden_source,
                lki: state.objects[&hidden_source].snapshot_for_mana_spent(),
            },
            ManaSpentSourceSnapshot {
                source_id: public_source,
                lki: state.objects[&public_source].snapshot_for_mana_spent(),
            },
        ];
        state
            .objects
            .get_mut(&paid)
            .expect("seeded object")
            .mana_spent_source_snapshots = payment.clone();
        let mut record = state.objects[&paid].snapshot_for_zone_change(
            paid,
            Some(Zone::Stack),
            Zone::Battlefield,
        );
        let linked = seed_linked_exile_members(&mut state, owner, paid);
        record.linked_exile_snapshot = linked.clone();
        record.sync_trigger_source_context();
        let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), paid, owner);
        ability.trigger_source = record.trigger_source_context.clone();
        // A second payment-bearing node, so the chain walk is exercised too.
        ability.sub_ability = Some(Box::new(ability.clone()));
        let event = GameEvent::ZoneChanged {
            object_id: paid,
            from: Some(Zone::Stack),
            to: Zone::Battlefield,
            record: Box::new(record),
        };
        PaymentFixture {
            state,
            owner,
            opponent: PlayerId(1),
            hidden_source,
            paid,
            payment,
            linked,
            ability,
            event,
        }
    }

    /// Independent oracle: every `mana_spent_source_snapshots` array at any depth of the
    /// state's JSON whose path starts with `prefix`. It shares no variant list with the
    /// typed redaction.
    fn payment_arrays_under(
        state: &GameState,
        prefix: &str,
    ) -> Vec<(String, Vec<ManaSpentSourceSnapshot>)> {
        key_arrays_under(state, "mana_spent_source_snapshots", prefix)
    }

    /// The same independent oracle over every `linked_exile_snapshot` array.
    fn linked_arrays_under(
        state: &GameState,
        prefix: &str,
    ) -> Vec<(String, Vec<LinkedExileSnapshot>)> {
        key_arrays_under(state, "linked_exile_snapshot", prefix)
    }

    /// Every array under the JSON key `key`, at any depth of the state's JSON, whose path
    /// starts with `prefix`, deserialized as `T`.
    fn key_arrays_under<T: serde::de::DeserializeOwned>(
        state: &GameState,
        key: &str,
        prefix: &str,
    ) -> Vec<(String, Vec<T>)> {
        fn walk<T: serde::de::DeserializeOwned>(
            value: &serde_json::Value,
            key: &str,
            path: &str,
            out: &mut Vec<(String, Vec<T>)>,
        ) {
            match value {
                serde_json::Value::Object(map) => {
                    for (name, child) in map {
                        let child_path = format!("{path}/{name}");
                        if name == key && child.is_array() {
                            out.push((
                                child_path.clone(),
                                serde_json::from_value(child.clone())
                                    .expect("a snapshot array deserializes"),
                            ));
                        }
                        walk(child, key, &child_path, out);
                    }
                }
                serde_json::Value::Array(items) => {
                    for (index, child) in items.iter().enumerate() {
                        walk(child, key, &format!("{path}/{index}"), out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(
            &state
                .to_value_with_client_unread_journals()
                .expect("state serializes"),
            key,
            "",
            &mut out,
        );
        out.retain(|(path, _)| path.starts_with(prefix));
        out
    }

    /// Two cards linked as exiled with `source`: a face-down card only its owner may look
    /// at (CR 406.3: a `HideawayLookable` link latching the owner as a looker) and a face-up
    /// card. Returns the latched member vector `[hidden (mana value 4), public (mana value 3)]`.
    fn seed_linked_exile_members(
        state: &mut GameState,
        owner: PlayerId,
        source: ObjectId,
    ) -> Vec<LinkedExileSnapshot> {
        let hidden = create_object(
            state,
            CardId(15),
            owner,
            "Secret Hideaway".to_string(),
            Zone::Exile,
        );
        state
            .objects
            .get_mut(&hidden)
            .expect("seeded object")
            .face_down = true;
        let public = create_object(
            state,
            CardId(16),
            owner,
            "Public Exile".to_string(),
            Zone::Exile,
        );
        state.exile_links.push(crate::types::game_state::ExileLink {
            exiled_id: hidden,
            source_id: source,
            kind: crate::types::game_state::ExileLinkKind::HideawayLookable {
                grant: crate::types::game_state::LookGrant::Player { player: owner },
                lookers: std::collections::BTreeSet::from([owner]),
                source_incarnation: 0,
            },
            supplier: None,
        });
        vec![
            LinkedExileSnapshot {
                exiled_id: hidden,
                owner,
                mana_value: 4,
                incarnation: state.objects[&hidden].incarnation,
                supplier: None,
            },
            LinkedExileSnapshot {
                exiled_id: public,
                owner,
                mana_value: 3,
                incarnation: state.objects[&public].incarnation,
                supplier: None,
            },
        ]
    }

    /// Every projected linked-exile array sits at a raw path with the same length, ids,
    /// owners and order; a member naming `hidden` has only its mana value zeroed and every
    /// other member equals the raw member. Returns how many hidden members were checked.
    fn assert_linked_members_zeroed(
        raw: &[(String, Vec<LinkedExileSnapshot>)],
        projected: &[(String, Vec<LinkedExileSnapshot>)],
        hidden: ObjectId,
        label: &str,
    ) -> usize {
        let mut zeroed = 0;
        for (path, carried) in projected {
            let Some((_, raw_members)) = raw.iter().find(|(raw_path, _)| raw_path == path) else {
                panic!("{label}: projected `{path}` has no raw counterpart");
            };
            assert_eq!(carried.len(), raw_members.len(), "{label} {path}: length");
            for (member, raw_member) in carried.iter().zip(raw_members) {
                if raw_member.exiled_id == hidden {
                    assert_eq!(
                        *member,
                        LinkedExileSnapshot {
                            exiled_id: raw_member.exiled_id,
                            owner: raw_member.owner,
                            mana_value: 0,
                            incarnation: raw_member.incarnation,
                            supplier: None,
                        },
                        "{label} {path}: the hidden member keeps id and owner, loses its mana value"
                    );
                    zeroed += 1;
                } else {
                    assert_eq!(
                        member, raw_member,
                        "{label} {path}: a visible member is unchanged"
                    );
                }
            }
        }
        zeroed
    }

    fn payment_mana_ability(fixture: &PaymentFixture) -> Box<PendingManaAbility> {
        let mut pending = dummy_pending_mana_ability(fixture.owner, ObjectId(9_900));
        pending.resume = ManaAbilityResume::UnlessPayment {
            outer_player: None,
            cost: Box::new(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            }),
            pending_effect: Box::new(fixture.ability.clone().into()),
            trigger_event: Some(fixture.event.clone()),
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };
        pending.cost_move_resume = Some(ManaAbilityResume::EffectPayCost {
            payer: fixture.owner,
            return_to: fixture.owner,
            ability: Box::new(fixture.ability.clone()),
            cost: Box::new(AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            }),
        });
        pending
    }

    fn payment_cast(fixture: &PaymentFixture) -> Box<PendingCast> {
        let mut pending = dummy_pending_cast(fixture.paid, CardId(13), fixture.owner);
        pending.ability = Box::new(fixture.ability.clone());
        pending
    }

    /// CR 708.5: the card that an ability keeps for its tokens is for the engine alone, also in a
    /// choice prompt, in a prompt that waits behind trigger ordering, and in a prevention shield's
    /// follow-up.
    #[test]
    fn no_view_names_a_kept_card_in_a_choice_prompt_or_a_rider() {
        use crate::types::ability::{Effect, ResolvedAbility, SpellContext};
        let face = crate::types::card::PrintedCardRef {
            oracle_id: "id".to_string(),
            face_name: "Hex Parasite".to_string(),
        };
        let mut state = GameState::new_two_player(42);
        let mut rider = ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(1), PlayerId(0));
        rider.set_copied_face_recursive(Some(face.clone()));
        state.replacement_continuations.push_back(rider.clone());
        state.pending_trigger_order = Some(crate::types::game_state::PendingTriggerOrder {
            groups: Vec::new(),
            resume_after_ordering: Some(Box::new(WaitingFor::DistributeAmong {
                player: PlayerId(0),
                total: 1,
                targets: Vec::new(),
                unit: crate::types::game_state::DistributionUnit::Damage,
                scope: DistributionScope::ResolutionCandidates {
                    pending_effect: Box::new(rider),
                },
            })),
        });
        state.waiting_for = WaitingFor::ChooseOneOfBranch {
            player: PlayerId(0),
            controller: PlayerId(0),
            source_id: ObjectId(1),
            branches: Vec::new(),
            branch_descriptions: Vec::new(),
            parent_occurrences: Default::default(),
            context: SpellContext {
                copied_face: Some(Box::new(face)),
                ..Default::default()
            },
            continuation: None,
            replacement_applied: Default::default(),
            remaining_players: Vec::new(),
            trigger_context: None,
        };
        let faces = |state: &GameState| {
            let json = serde_json::to_string(state).unwrap();
            json.matches("copied_face").count()
        };
        assert_eq!(faces(&state), 3);
        for view in [
            filter_state_for_viewer(&state, PlayerId(0)),
            filter_state_for_viewer(&state, PlayerId(1)),
            filter_state_for_unseated_viewer(&state),
        ] {
            assert_eq!(view.replacement_continuations.len(), 1);
            let order = view.pending_trigger_order.as_ref().unwrap();
            assert!(order.resume_after_ordering.is_some());
            assert!(matches!(
                view.waiting_for,
                WaitingFor::ChooseOneOfBranch { .. }
            ));
            assert_eq!(faces(&view), 0);
        }
    }

    /// CR 601.2h + CR 113.7a + CR 118.12a + CR 400.2: every prompt-held and root-held
    /// paused ability (and paused mana ability) that a viewer receives blanks ONLY the
    /// payment entry of a mana source now hidden from that viewer, keeping ids, slots,
    /// order and the visible sibling; the owner keeps the full vector and the
    /// authoritative state is untouched. The same rows zero only the hidden member's mana
    /// value in every latched `linked_exile_snapshot` (CR 406.3). SHAPE test with an independent JSON-walk oracle:
    /// each carrier is seeded alone on a clone of the fixture. The `PayCost` and
    /// `CostTypeChoice` rows are viewed by an opponent who cannot see the caster's hand,
    /// so the projection rebuilds those prompts from authoritative state; they fail if the
    /// payment redaction runs before that rebuild. The production witnesses are
    /// `frost_titan_tax_prompt_blanks_hidden_mana_source` and
    /// `frost_titan_pili_pala_payment_window_blanks_hidden_mana_source` in
    /// tests/integration/issue_9377_hidden_identity_side_tables.rs.
    #[test]
    fn paused_ability_carriers_blank_only_hidden_mana_source_payment_snapshots() {
        use crate::types::game_state::{
            CollectEvidenceResume, EpicEffect, LibrarySearchDeliveryResume, ManaChoiceContext,
            ManaChoicePrompt, PayableResource, PendingPlayerScopeSacrificeChoice,
            PendingPlayerScopeUnlessPayment, PendingPlayerScopeUnlessPunishment,
            ScopedLibrarySearchPhase,
        };
        let fixture = payment_fixture();
        let (owner, opponent_id, paid) = (fixture.owner, fixture.opponent, fixture.paid);
        let effect = || Box::new(fixture.ability.clone());
        let mana_ability = || payment_mana_ability(&fixture);
        let cast = || payment_cast(&fixture);
        let pay_life = || AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 2 },
        };
        type Seed<'a> = Box<dyn Fn(&mut GameState) + 'a>;
        let prompt = |waiting_for: WaitingFor| -> Seed<'static> {
            Box::new(move |state: &mut GameState| state.waiting_for = waiting_for.clone())
        };
        // (label, JSON path prefix, expected payment arrays, seed). A `ResolvedAbility`
        // contributes two arrays (root and sub-ability); a payment-bearing
        // `PendingManaAbility` five (two abilities plus the unless-payment trigger event).
        let rows: Vec<(&str, String, usize, Seed<'_>)> = vec![
            (
                "UnlessPayment",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::UnlessPayment {
                    player: opponent_id,
                    cost: pay_life(),
                    pending_effect: effect().into(),
                    trigger_event: None,
                    effect_description: None,
                    remaining: Vec::new(),
                    affected_object: None,
                    repeat: None,
                }),
            ),
            (
                "UnlessPaymentChooseCost",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::UnlessPaymentChooseCost {
                    player: opponent_id,
                    costs: Vec::new(),
                    pending_effect: effect().into(),
                    trigger_event: None,
                    effect_description: None,
                    remaining_choices: Vec::new(),
                    chosen: Vec::new(),
                    affected_object: None,
                }),
            ),
            (
                "WardDiscardChoice",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::WardDiscardChoice {
                    player: opponent_id,
                    cards: Vec::new(),
                    pending_effect: effect().into(),
                    trigger_event: None,
                    remaining: 1,
                    filter: None,
                }),
            ),
            (
                "WardSacrificeChoice",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::WardSacrificeChoice {
                    player: opponent_id,
                    permanents: Vec::new(),
                    pending_effect: effect().into(),
                    remaining: 1,
                    min_total_power: None,
                    trigger_event: None,
                }),
            ),
            (
                "UnlessBounceChoice",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::UnlessBounceChoice {
                    player: opponent_id,
                    permanents: Vec::new(),
                    pending_effect: effect().into(),
                    remaining: 1,
                }),
            ),
            (
                "ExploreChoice",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ExploreChoice {
                    player: owner,
                    source_id: paid,
                    choosable: Vec::new(),
                    remaining: Vec::new(),
                    pending_effect: effect(),
                }),
            ),
            (
                "ReturnAsAuraTarget",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ReturnAsAuraTarget {
                    player: owner,
                    source_id: paid,
                    returned_id: paid,
                    legal_targets: Vec::new(),
                    pending_effect: effect(),
                }),
            ),
            (
                "MoveCountersDistribution",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::MoveCountersDistribution {
                    player: owner,
                    source_id: paid,
                    counter_type: None,
                    available: Vec::new(),
                    destinations: Vec::new(),
                    pending_effect: effect(),
                }),
            ),
            (
                "RemoveCountersChoice",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::RemoveCountersChoice {
                    player: owner,
                    available: Vec::new(),
                    max_total: None,
                    min_total: 0,
                    optionality: Default::default(),
                    result_producer: None,
                    pending_effect: effect(),
                }),
            ),
            (
                "MultiTargetSelection",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::MultiTargetSelection {
                    player: owner,
                    legal_targets: Vec::new(),
                    min_targets: 0,
                    max_targets: 1,
                    pending_ability: effect(),
                }),
            ),
            (
                // CR 400.2: the batch token-host pause carries
                // the same trigger-source payment snapshots as the
                // multi-target pause (production path: `effects/token.rs`
                // clones the raw creating ability) and gets the same
                // viewer-keyed redaction.
                "ChooseTokenHost",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ChooseTokenHost {
                    player: owner,
                    source_id: paid,
                    legal_targets: Vec::new(),
                    pending_ability: effect(),
                    chosen_hosts: Vec::new(),
                }),
            ),
            (
                "RepeatDecision",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::RepeatDecision {
                    player: owner,
                    ability: effect(),
                }),
            ),
            (
                "ClashChooseOpponent",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ClashChooseOpponent {
                    player: owner,
                    candidates: vec![opponent_id],
                    ability: effect(),
                }),
            ),
            (
                "ChooseFromZoneOpponentChooser",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ChooseFromZoneOpponentChooser {
                    prior_choices: Default::default(),
                    player: owner,
                    candidates: vec![opponent_id],
                    ability: effect(),
                    purpose: Default::default(),
                    outside_game_subset: None,
                    suspended_vote: None,
                }),
            ),
            (
                "ChooseXValue pending_cast",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ChooseXValue {
                    player: owner,
                    min: 0,
                    max: 5,
                    pending_cast: cast(),
                    convoke_mode: None,
                    x_cost_previews: Vec::new(),
                }),
            ),
            (
                "PayManaAbilityMana",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::PayManaAbilityMana {
                    player: owner,
                    options: Vec::new(),
                    pending_mana_ability: mana_ability(),
                }),
            ),
            (
                // CR 605.3a: a mana ability activated inside another's payment window
                // resumes that outer (payment-bearing) activation.
                "PayManaAbilityMana ManaAbilityManaPayment resume",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::PayManaAbilityMana {
                    player: owner,
                    options: Vec::new(),
                    pending_mana_ability: {
                        let mut inner = dummy_pending_mana_ability(owner, ObjectId(9_901));
                        inner.resume = ManaAbilityResume::ManaAbilityManaPayment {
                            pending_mana_ability: mana_ability(),
                        };
                        inner
                    },
                }),
            ),
            (
                // CR 605.3a + CR 117.1d: the payment window of a mana ability whose own
                // mana cost is unpaid holds that activation and its resume cursors.
                "ManaAbilityManaPayment",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::ManaAbilityManaPayment {
                    player: owner,
                    pending_mana_ability: mana_ability(),
                }),
            ),
            (
                // A payment window opened inside another payment window.
                "ManaAbilityManaPayment ManaAbilityManaPayment resume",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::ManaAbilityManaPayment {
                    player: owner,
                    pending_mana_ability: {
                        let mut inner = dummy_pending_mana_ability(owner, ObjectId(9_902));
                        inner.resume = ManaAbilityResume::ManaAbilityManaPayment {
                            pending_mana_ability: mana_ability(),
                        };
                        inner
                    },
                }),
            ),
            (
                "PayAmountChoice",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::PayAmountChoice {
                    player: owner,
                    resource: PayableResource::Energy,
                    min: 0,
                    max: 1,
                    accumulated: 0,
                    source_id: paid,
                    pending_mana_ability: Some(mana_ability()),
                }),
            ),
            (
                "ChooseManaColor ManaAbility",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::ChooseManaColor {
                    player: owner,
                    choice: ManaChoicePrompt::SingleColor {
                        options: Vec::new(),
                    },
                    context: ManaChoiceContext::ManaAbility(mana_ability()),
                }),
            ),
            (
                "ChooseManaColor ResolvingEffect",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::ChooseManaColor {
                    player: owner,
                    choice: ManaChoicePrompt::SingleColor {
                        options: Vec::new(),
                    },
                    context: ManaChoiceContext::ResolvingEffect(effect()),
                }),
            ),
            (
                "CollectEvidenceChoice Effect",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::CollectEvidenceChoice {
                    player: owner,
                    minimum_mana_value: 1,
                    cards: Vec::new(),
                    resume: Box::new(CollectEvidenceResume::Effect {
                        pending_ability: effect(),
                    }),
                }),
            ),
            (
                "CollectEvidenceChoice ManaAbility",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::CollectEvidenceChoice {
                    player: owner,
                    minimum_mana_value: 1,
                    cards: Vec::new(),
                    resume: Box::new(CollectEvidenceResume::ManaAbility {
                        pending_mana_ability: mana_ability(),
                    }),
                }),
            ),
            (
                "CollectEvidenceChoice Casting",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::CollectEvidenceChoice {
                    player: owner,
                    minimum_mana_value: 1,
                    cards: Vec::new(),
                    resume: Box::new(CollectEvidenceResume::Casting {
                        pending_cast: cast(),
                        source: Default::default(),
                    }),
                }),
            ),
            (
                "PayCost ManaAbility (rebuilt for the opponent)",
                "/waiting_for/".to_string(),
                5,
                prompt(WaitingFor::PayCost {
                    player: owner,
                    kind: PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Hand,
                    },
                    choices: vec![fixture.hidden_source],
                    count: 1,
                    min_count: 1,
                    resume: CostResume::ManaAbility {
                        mana_ability: mana_ability(),
                    },
                }),
            ),
            (
                "PayCost Spell (rebuilt for the opponent)",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::PayCost {
                    player: owner,
                    kind: PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Hand,
                    },
                    choices: vec![fixture.hidden_source],
                    count: 1,
                    min_count: 1,
                    resume: CostResume::Spell { spell: cast() },
                }),
            ),
            (
                "CostTypeChoice (rebuilt for the opponent)",
                "/waiting_for/".to_string(),
                2,
                prompt(WaitingFor::CostTypeChoice {
                    player: owner,
                    choice_type: crate::types::ability::ChoiceType::CreatureType {
                        options: Vec::new(),
                    },
                    options: vec!["Goblin".to_string()],
                    pending_cast: cast(),
                }),
            ),
            (
                "pending_cast",
                "/pending_cast/".to_string(),
                2,
                Box::new(|state: &mut GameState| state.pending_cast = Some(cast())),
            ),
            (
                "pending_player_scope_sacrifice_choice",
                "/pending_player_scope_sacrifice_choice/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_player_scope_sacrifice_choice =
                        Some(PendingPlayerScopeSacrificeChoice {
                            ability: effect(),
                            remaining_players: Vec::new(),
                            selections: Vec::new(),
                            completion: Default::default(),
                            resolving_entry: None,
                        });
                }),
            ),
            (
                "pending_player_scope_choice",
                "/pending_player_scope_choice/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_player_scope_choice = Some(PendingPlayerScopeChoice {
                        ability: effect(),
                        remaining_players: Vec::new(),
                        selections: Vec::new(),
                        announced_discarders: Default::default(),
                    });
                }),
            ),
            (
                "pending_player_scope_unless_payment",
                "/pending_player_scope_unless_payment/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_player_scope_unless_payment =
                        Some(Box::new(PendingPlayerScopeUnlessPayment {
                            pending_effect: effect().into(),
                            remaining_players: Vec::new(),
                            declining_players: Vec::new(),
                            current_player: opponent_id,
                            cost: pay_life(),
                            payments: Vec::new(),
                        }));
                }),
            ),
            (
                "pending_player_scope_unless_punishment",
                "/pending_player_scope_unless_punishment/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_player_scope_unless_punishment =
                        Some(Box::new(PendingPlayerScopeUnlessPunishment {
                            terminal_report: None,
                            ability: effect(),
                            current_player: opponent_id,
                            remaining_players: Vec::new(),
                            declining_players: Vec::new(),
                            payments: Vec::new(),
                            current_picks: Vec::new(),
                            trigger_event: None,
                        }));
                }),
            ),
            (
                "pending_simultaneous_unless",
                "/pending_simultaneous_unless/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_simultaneous_unless = Some(Box::new(
                        crate::types::game_state::PendingSimultaneousUnless {
                            ability: effect(),
                            unless_pay: crate::types::ability::UnlessPayModifier {
                                kind: Default::default(),
                                cost: pay_life(),
                                payer: TargetFilter::ScopedPlayer,
                            },
                            instances: 1,
                            phase: crate::types::game_state::SimultaneousUnlessPhase::Collecting(
                                crate::types::game_state::SimultaneousUnlessCollection {
                                    current_player: opponent_id,
                                    next_instance: 0,
                                    remaining_players: Vec::new(),
                                    answers: Vec::new(),
                                    hidden_discards: Vec::new(),
                                },
                            ),
                            trigger_event: None,
                            resolving_entry: None,
                        },
                    ));
                }),
            ),
            (
                "pending_scoped_library_search",
                "/pending_scoped_library_search/".to_string(),
                4,
                Box::new(|state: &mut GameState| {
                    state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
                        completion: Default::default(),
                        ability: effect(),
                        phase: ScopedLibrarySearchPhase::Delivering {
                            placement: None,
                            search_keys: vec![owner],
                        },
                        after_scope: Some(effect()),
                    });
                }),
            ),
            (
                "pending_scoped_library_search with placement",
                "/pending_scoped_library_search/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    use crate::types::ability::LibraryPosition;
                    use crate::types::game_state::{
                        ScopedLibrarySearchCompletion, ScopedShufflePlacement,
                    };
                    state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
                        ability: effect(),
                        completion: ScopedLibrarySearchCompletion::ShuffleThenPlace {
                            position: LibraryPosition::Top,
                        },
                        phase: ScopedLibrarySearchPhase::Delivering {
                            search_keys: vec![owner],
                            placement: Some(ScopedShufflePlacement {
                                position: LibraryPosition::Top,
                                survivors: vec![(owner, ObjectIncarnationRef::of(paid, 0))],
                            }),
                        },
                        after_scope: None,
                    });
                }),
            ),
            (
                "pending_library_search_delivery",
                "/pending_library_search_delivery/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.pending_library_search_delivery =
                        Some(Box::new(LibrarySearchDeliveryResume::Scoped {
                            player: owner,
                            source_id: paid,
                            search_keys: vec![owner],
                            grants: Vec::new(),
                            after_scope: Some(effect()),
                        }));
                }),
            ),
            (
                "epic_effects",
                "/epic_effects/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    state.epic_effects = vec![EpicEffect {
                        controller: owner,
                        prototype_id: paid,
                        spell: effect(),
                    }];
                }),
            ),
            (
                "pending_damage_replacements rider",
                "/replacement_continuations/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    let rider = state.install_replacement_continuation(fixture.ability.clone());
                    state.pending_damage_replacements =
                        vec![ReplacementDefinition::new(ReplacementEvent::DamageDone)
                            .runtime_execute(rider)];
                }),
            ),
            (
                "object replacement_definitions rider",
                "/replacement_continuations/".to_string(),
                2,
                Box::new(|state: &mut GameState| {
                    let rider = state.install_replacement_continuation(fixture.ability.clone());
                    state
                        .objects
                        .get_mut(&paid)
                        .expect("paid object")
                        .replacement_definitions =
                        vec![ReplacementDefinition::new(ReplacementEvent::DamageDone)
                            .runtime_execute(rider)]
                        .into();
                }),
            ),
        ];

        for (label, prefix, expected, seed) in &rows {
            let mut state = fixture.state.clone();
            seed(&mut state);
            let raw = payment_arrays_under(&state, prefix);
            assert_eq!(
                raw.len(),
                *expected,
                "reach-guard: `{label}` seeds {expected} payment arrays under {prefix}: {raw:#?}"
            );
            for (path, carried) in &raw {
                assert_eq!(
                    carried, &fixture.payment,
                    "reach-guard: raw `{label}` {path} names both sources"
                );
            }
            // CR 406.3: every source context there also latches the linked members (a
            // trigger event's record adds its own record-level array).
            let raw_linked = linked_arrays_under(&state, prefix);
            assert!(
                raw_linked.len() >= *expected,
                "reach-guard: `{label}` seeds a linked-exile array per source context: \
                 {raw_linked:#?}"
            );
            for (path, carried) in &raw_linked {
                assert_eq!(
                    carried, &fixture.linked,
                    "reach-guard: raw `{label}` {path} latches both linked members"
                );
            }

            for (viewer, view) in [
                ("opponent", filter_state_for_viewer(&state, opponent_id)),
                ("spectator", filter_state_for_unseated_viewer(&state)),
            ] {
                assert_eq!(
                    view.objects[&fixture.hidden_source].name, HIDDEN_CARD_NAME,
                    "reach-guard ({viewer}): the mana source in hand is hidden"
                );
                match (&state.waiting_for, &view.waiting_for) {
                    (WaitingFor::PayCost { .. }, WaitingFor::PayCost { choices, .. }) => {
                        assert!(
                            choices.iter().all(|id| *id == ObjectId(0)),
                            "reach-guard ({viewer}): `{label}` was rebuilt for this viewer"
                        );
                    }
                    (
                        WaitingFor::CostTypeChoice { .. },
                        WaitingFor::CostTypeChoice { options, .. },
                    ) => {
                        assert!(
                            options.is_empty(),
                            "reach-guard ({viewer}): `{label}` was rebuilt for this viewer"
                        );
                    }
                    _ => {}
                }
                let projected = payment_arrays_under(&view, prefix);
                assert_eq!(
                    projected.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                    raw.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                    "{viewer}: `{label}` keeps every payment array"
                );
                for (path, carried) in &projected {
                    assert_eq!(carried.len(), 2, "{viewer} `{label}` {path}: length kept");
                    assert_eq!(
                        carried[0].source_id, fixture.hidden_source,
                        "{viewer} `{label}` {path}: id kept"
                    );
                    assert_eq!(
                        carried[0].lki.name, HIDDEN_CARD_NAME,
                        "{viewer} `{label}` {path}: the hidden mana source is still named"
                    );
                    assert!(
                        carried[0].lki.card_types.is_empty(),
                        "{viewer} `{label}` {path}"
                    );
                    assert_eq!(
                        carried[1], fixture.payment[1],
                        "{viewer} `{label}` {path}: the visible mana source's entry is kept"
                    );
                }
                assert_eq!(
                    view.objects[&fixture.linked[0].exiled_id].name, HIDDEN_CARD_NAME,
                    "reach-guard ({viewer}): the face-down linked member is hidden"
                );
                let projected_linked = linked_arrays_under(&view, prefix);
                assert_eq!(
                    projected_linked
                        .iter()
                        .map(|(path, _)| path)
                        .collect::<Vec<_>>(),
                    raw_linked.iter().map(|(path, _)| path).collect::<Vec<_>>(),
                    "{viewer}: `{label}` keeps every linked-exile array"
                );
                assert_eq!(
                    assert_linked_members_zeroed(
                        &raw_linked,
                        &projected_linked,
                        fixture.linked[0].exiled_id,
                        &format!("{viewer} `{label}`"),
                    ),
                    raw_linked.len(),
                    "{viewer}: `{label}` zeroes the hidden linked member in every array"
                );
            }
            assert_eq!(
                payment_arrays_under(&filter_state_for_viewer(&state, owner), prefix),
                raw,
                "the owner keeps `{label}` intact"
            );
            assert_eq!(
                linked_arrays_under(&filter_state_for_viewer(&state, owner), prefix),
                raw_linked,
                "the owner, a latched looker, keeps `{label}`'s linked members intact"
            );
            assert_eq!(
                payment_arrays_under(&state, prefix),
                raw,
                "authoritative `{label}` is untouched by the projections"
            );
            assert_eq!(
                linked_arrays_under(&state, prefix),
                raw_linked,
                "authoritative `{label}` linked members are untouched by the projections"
            );
        }

        // Negative controls: carriers no viewer receives are absent from every projection.
        let mut state = fixture.state.clone();
        state.pending_cost_move_resume = Some(PendingCostMoveResume::ManaAbilityPayment {
            pending: mana_ability(),
            cursor: ManaAbilityCostCursor {
                remaining: Vec::new(),
                activation: Default::default(),
                remaining_life_payments: Vec::new(),
                resolution_mode: ManaAbilityCostResolutionMode::Interactive,
                excluded_sources: Vec::new(),
                sub_cost_demand: None,
                next_tapper: 0,
                next_discard: 0,
                next_exiled: 0,
                next_sacrificed: 0,
                next_counter_choice: 0,
                cost_removed_counters: None,
                counter_removal: None,
                selected_exile_remaining: None,
                selected_sacrifice_remaining: None,
                deferred_cost_events: Vec::new(),
                current_action_deferred_start: 0,
                parent: None,
            },
        });
        state.waiting_for = WaitingFor::ChooseOneOfBranch {
            player: owner,
            controller: owner,
            source_id: paid,
            branches: Vec::new(),
            branch_descriptions: Vec::new(),
            parent_occurrences: Default::default(),
            context: Default::default(),
            continuation: Some(effect()),
            replacement_applied: Default::default(),
            remaining_players: Vec::new(),
            trigger_context: None,
        };
        assert_eq!(
            payment_arrays_under(&state, "/pending_cost_move_resume/").len(),
            5,
            "reach-guard: the raw cost-move cursor latches the payment"
        );
        assert_eq!(
            payment_arrays_under(&state, "/waiting_for/").len(),
            2,
            "reach-guard: the raw ChooseOneOf continuation latches the payment"
        );
        for view in [
            filter_state_for_viewer(&state, opponent_id),
            filter_state_for_viewer(&state, owner),
            filter_state_for_unseated_viewer(&state),
        ] {
            assert!(view.pending_cost_move_resume.is_none());
            assert!(matches!(
                view.waiting_for,
                WaitingFor::ChooseOneOfBranch {
                    continuation: None,
                    ..
                }
            ));
        }
        let mut state = fixture.state.clone();
        state.pending_cleanup_discards = Some(Box::default());
        let authoritative = serde_json::to_value(&state).expect("authoritative state serializes");
        assert!(authoritative.get("pending_cleanup_discards").is_some());
        for view in state
            .players
            .iter()
            .map(|p| filter_state_for_viewer(&state, p.id))
            .chain(std::iter::once(filter_state_for_unseated_viewer(&state)))
        {
            assert!(view.pending_cleanup_discards.is_none());
            assert!(serde_json::to_value(&view)
                .unwrap()
                .get("pending_cleanup_discards")
                .is_none());
        }
        assert_eq!(serde_json::to_value(&state).unwrap(), authoritative);
    }

    /// CR 702.50a + CR 707.10 + CR 400.2: an in-flight Epic upkeep copy names its
    /// snapshot by handle, so the stack carries no copy of the snapshot's payment
    /// record; the one snapshot is the stored `EpicEffect`, which is redacted. A
    /// hidden mana source latched in it reaches no viewer through the stack.
    #[test]
    fn in_flight_epic_copy_trigger_discloses_no_hidden_mana_source() {
        let fixture = payment_fixture();
        let mut state = fixture.state.clone();
        crate::game::effects::epic::arm_epic(
            &mut state,
            fixture.paid,
            fixture.owner,
            fixture.ability.clone(),
        );
        state.active_player = fixture.owner;
        state.phase = crate::types::phase::Phase::Upkeep;
        crate::game::triggers::check_delayed_triggers(
            &mut state,
            &[GameEvent::PhaseChanged {
                phase: crate::types::phase::Phase::Upkeep,
            }],
        );
        let top = state
            .stack
            .back()
            .expect("reach-guard: the Epic trigger is on the stack");
        assert!(
            matches!(top.kind, StackEntryKind::TriggeredAbility { .. })
                && matches!(
                    top.ability().map(|ability| &ability.effect),
                    Some(Effect::EpicCopy { .. })
                ),
            "reach-guard: the stack top is the triggered EpicCopy"
        );
        assert_eq!(
            payment_arrays_under(&state, "/epic_effects/").len(),
            2,
            "reach-guard: the stored snapshot latches root and sub payment arrays"
        );
        assert!(
            payment_arrays_under(&state, "/stack/").is_empty(),
            "the in-flight trigger holds only the handle, no snapshot payment record"
        );

        for (viewer, view) in [
            (
                "opponent",
                filter_state_for_viewer(&state, fixture.opponent),
            ),
            ("spectator", filter_state_for_unseated_viewer(&state)),
        ] {
            for prefix in ["/stack/", "/epic_effects/"] {
                for (path, carried) in payment_arrays_under(&view, prefix) {
                    assert_eq!(
                        carried[0].lki.name, HIDDEN_CARD_NAME,
                        "{viewer} {path}: the hidden mana source is still named"
                    );
                    assert!(carried[0].lki.card_types.is_empty(), "{viewer} {path}");
                }
            }
            assert_eq!(
                payment_arrays_under(&view, "/epic_effects/").len(),
                2,
                "{viewer}: the projection keeps the stored snapshot's payment arrays"
            );
        }
    }

    /// CR 702.110b + CR 400.2: a `CreatureExploited` record whose sacrificed victim is now
    /// hidden is redacted whole, exactly like a `ZoneChanged` record of a hidden object.
    /// SHAPE test: the event is seeded directly as the current trigger event.
    #[test]
    fn exploited_record_of_hidden_victim_is_redacted_whole() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(0);
        let opponent_id = PlayerId(1);
        let exploiter = create_object(
            &mut state,
            CardId(21),
            owner,
            "Public Exploiter".to_string(),
            Zone::Battlefield,
        );
        let victim = create_object(
            &mut state,
            CardId(22),
            owner,
            "Secret Victim".to_string(),
            Zone::Hand,
        );
        let record = state.objects[&victim].snapshot_for_zone_change(
            victim,
            Some(Zone::Battlefield),
            Zone::Graveyard,
        );
        state.current_trigger_event = Some(GameEvent::CreatureExploited {
            exploiter,
            exploiter_incarnation: None,
            sacrificed: victim,
            record: Box::new(record),
        });
        let victim_record = |state: &GameState| match state.current_trigger_event.as_ref() {
            Some(GameEvent::CreatureExploited { record, .. }) => {
                (record.name.clone(), record.trigger_source_context.is_some())
            }
            other => panic!("expected the exploit event, got {other:?}"),
        };
        assert_eq!(
            victim_record(&state),
            ("Secret Victim".to_string(), true),
            "reach-guard: the raw record names the victim and latches its context"
        );

        let opponent = filter_state_for_viewer(&state, opponent_id);
        assert_eq!(
            opponent.objects[&victim].name, HIDDEN_CARD_NAME,
            "reach-guard: the victim in hand is hidden from the opponent"
        );
        assert_eq!(
            victim_record(&opponent),
            (HIDDEN_CARD_NAME.to_string(), false),
            "the hidden victim's exploit record is redacted whole"
        );
        assert_eq!(
            victim_record(&filter_state_for_viewer(&state, owner)),
            ("Secret Victim".to_string(), true),
            "the owner keeps the record"
        );
    }

    /// The reader for one object decides like the map of the whole game (CR 400.2 + CR 406.3 +
    /// CR 701.62a + CR 708.5 + CR 731.2e).
    #[test]
    fn unseated_identity_agrees_with_the_unseated_projection() {
        fn add(state: &mut GameState, name: &str, zone: Zone) -> ObjectId {
            let card_id = CardId(state.next_object_id);
            create_object(state, card_id, P0, name.to_string(), zone)
        }
        fn turn_down(state: &mut GameState, id: ObjectId) {
            let object = state.objects.get_mut(&id).unwrap();
            object.back_face = Some(snapshot_object_face(object));
            object.face_down = true;
            object.name.clear();
        }
        let mut state = GameState::new_two_player(42);
        let state = &mut state;
        let in_hand = add(state, "In hand", Zone::Hand);
        let in_library = add(state, "In library", Zone::Library);
        let revealed = add(state, "Revealed", Zone::Hand);
        state.revealed_cards.insert(revealed);
        let shown_before = add(state, "Shown before", Zone::Hand);
        state.public_revealed_cards.insert(shown_before);
        let drawn_back = add(state, "Put back", Zone::Library);
        state.public_revealed_cards.insert(drawn_back);
        let face_down = add(state, "Face down", Zone::Battlefield);
        turn_down(state, face_down);
        let pile = add(state, "Top of a pile", Zone::Battlefield);
        state.objects.get_mut(&pile).unwrap().component_face_down = Some(true);
        let exiled = add(state, "Exiled face down", Zone::Exile);
        state.objects.get_mut(&exiled).unwrap().face_down = true;
        let exiled_revealed = add(state, "Two faces, revealed", Zone::Exile);
        turn_down(state, exiled_revealed);
        state.revealed_cards.insert(exiled_revealed);
        let cast_from_exile = add(state, "Cast from exile", Zone::Exile);
        turn_down(state, cast_from_exile);
        let spell = add(state, "Spell", Zone::Stack);
        for id in [cast_from_exile, spell] {
            state.stack.push_back(StackEntry {
                id,
                source_id: id,
                controller: P0,
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: None,
                    casting_variant: CastingVariant::default(),
                    actual_mana_spent: 0,
                },
            });
        }
        let attraction = add(state, "Attraction", Zone::Command);
        state.players[0].attraction_deck.push_back(attraction);
        let scheme = add(state, "Scheme", Zone::Command);
        state.objects.get_mut(&scheme).unwrap().face_down = true;
        state.scheme_deck.push_back(scheme);
        let in_graveyard = add(state, "In graveyard", Zone::Graveyard);
        let looked_at = add(state, "Looked at for manifest dread", Zone::Library);
        state.revealed_cards.insert(looked_at);
        state.waiting_for = WaitingFor::ManifestDreadChoice {
            player: P0,
            cards: vec![looked_at],
            source_id: spell,
        };

        let map = identity_projection_for_unseated_viewer(state);
        for (id, object) in state.objects.iter() {
            assert_eq!(
                unseated_identity(state, *id),
                map.get(id).copied(),
                "{:?} {:?}",
                object.name,
                object.zone
            );
        }
        use IdentityProjection::{FaceDownComponentRedacted, FaceDownRedacted, Hidden};
        for (id, expected) in [
            (in_hand, Some(Hidden)),
            (in_library, Some(Hidden)),
            (revealed, None),
            (shown_before, None),
            (drawn_back, Some(Hidden)),
            (face_down, Some(FaceDownRedacted)),
            (pile, Some(FaceDownComponentRedacted)),
            (exiled, Some(Hidden)),
            (exiled_revealed, None),
            (cast_from_exile, Some(FaceDownRedacted)),
            (spell, None),
            (attraction, Some(Hidden)),
            (scheme, Some(Hidden)),
            (in_graveyard, None),
            (looked_at, Some(Hidden)),
        ] {
            assert_eq!(
                unseated_identity(state, id),
                expected,
                "{:?}",
                state.objects[&id].name
            );
        }
    }

    /// V-1 (CR 400.2 + CR 701.20a + CR 701.62a): `revealed_to_every_seat` is
    /// the seated projection's own library rule. A plain reveal shows the top
    /// card to every seat; the cards a pending manifest dread looked at stay
    /// hidden from the opponent and visible to their controller, though both
    /// sit in `revealed_cards`.
    #[test]
    fn revealed_to_every_seat_is_the_seated_projections_rule() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::phase::Phase;

        for manifest_dread in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let source = scenario.add_creature(P0, "Dread Source", 1, 1).id();
            scenario.add_spell_to_library_top(P0, "Second", false);
            let top = scenario.add_spell_to_library_top(P0, "Top", false).id();
            let mut runner = scenario.build();
            if manifest_dread {
                let ability = ResolvedAbility::new(Effect::ManifestDread, vec![], source, P0);
                let mut events = Vec::new();
                crate::game::effects::manifest_dread::resolve(
                    runner.state_mut(),
                    &ability,
                    &mut events,
                )
                .expect("manifest dread resolves");
                assert!(
                    matches!(
                        &runner.state().waiting_for,
                        WaitingFor::ManifestDreadChoice { cards, .. } if cards.contains(&top)
                    ),
                    "reach-guard: manifest dread is pending over the top card"
                );
            } else {
                runner.state_mut().revealed_cards.insert(top);
            }
            let state = runner.state();
            assert!(state.revealed_cards.contains(&top), "reach-guard");

            assert_eq!(
                revealed_to_every_seat(state, &state.revealed_cards, top),
                !manifest_dread,
                "manifest dread: {manifest_dread}"
            );
            assert_eq!(
                identity_projection_for_viewer(state, P1).contains_key(&top),
                manifest_dread,
                "the opponent's view, manifest dread: {manifest_dread}"
            );
            assert!(
                !identity_projection_for_viewer(state, P0).contains_key(&top),
                "the controller sees the card either way"
            );
            assert!(
                !revealed_to_every_seat(state, &state.revealed_cards, source),
                "a card no reveal recorded"
            );
        }
    }

    #[test]
    fn viewer_projection_redacts_private_cube_booster_pool() {
        let mut state = GameState::new_two_player(42);
        let expected_pool = vec![
            "Dealt cube card".to_string(),
            "Undealt cube sentinel".to_string(),
            "Undealt cube sentinel".to_string(),
        ];
        state.booster_pack_pool = Some(Arc::new(expected_pool.clone()));

        let projected = filter_state_for_viewer(&state, PlayerId(1));

        assert_eq!(state.booster_pack_pool.as_deref(), Some(&expected_pool));
        assert!(projected.booster_pack_pool.is_none());
        assert!(!serde_json::to_string(&projected)
            .expect("viewer projection serializes")
            .contains("Undealt cube sentinel"));
    }

    /// CR 701.17c + CR 400.2: an effect can find a milled card only when the
    /// zone it moved to from the library is a PUBLIC zone. The action event
    /// carries an `ObjectId` handle to the departed card, so a viewer without
    /// private access must not receive one whose destination is hidden — the
    /// same predicate that already gates the paired library-origin `ZoneChanged`.
    #[test]
    fn milled_event_is_gated_on_a_public_destination() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Milled Card".to_string(),
            Zone::Library,
        );
        let milled = |to: Zone| GameEvent::Milled {
            player_id: PlayerId(1),
            object_id: card,
            to,
        };
        let events = vec![milled(Zone::Library), milled(Zone::Graveyard)];

        // The opponent (no private access to P1's library) sees only the
        // public-destination mill. The surviving graveyard event is the live
        // control: a filter that dropped everything, or never ran, fails here.
        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(0)),
            vec![milled(Zone::Graveyard)]
        );

        // The owner receives both.
        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(1)),
            events
        );
    }

    #[test]
    fn choose_one_prompt_redacts_runtime_continuation_for_every_viewer() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Private Card".to_string(),
            Zone::Hand,
        );
        state.waiting_for = WaitingFor::ChooseOneOfBranch {
            player: PlayerId(0),
            controller: PlayerId(0),
            source_id: ObjectId(9),
            branches: Vec::new(),
            branch_descriptions: Vec::new(),
            parent_occurrences: Default::default(),
            context: Default::default(),
            continuation: Some(Box::new(ResolvedAbility::new(
                Effect::NoOp,
                vec![crate::types::ability::TargetRef::Object(hidden)],
                ObjectId(9),
                PlayerId(0),
            ))),
            replacement_applied: Default::default(),
            remaining_players: Vec::new(),
            trigger_context: None,
        };

        for viewer in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert!(matches!(
                filtered.waiting_for,
                WaitingFor::ChooseOneOfBranch {
                    continuation: None,
                    ..
                }
            ));
        }
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch {
                continuation: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn priority_passing_preferences_are_visible_only_to_their_owner() {
        use crate::types::game_state::PriorityPassingMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state
            .priority_passing_modes
            .insert(PlayerId(0), PriorityPassingMode::SkipLowUseWindows);
        state
            .priority_passing_modes
            .insert(PlayerId(1), PriorityPassingMode::SkipLowUseWindows);
        for player in [PlayerId(0), PlayerId(1)] {
            state
                .priority_passing_returns
                .insert(player, PriorityPassingMode::FullControl);
        }

        let p0 = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(p0.priority_passing_modes.len(), 1);
        assert_eq!(
            p0.priority_passing_mode(PlayerId(0)),
            PriorityPassingMode::SkipLowUseWindows
        );
        assert_eq!(
            p0.priority_passing_mode(PlayerId(1)),
            PriorityPassingMode::Standard
        );
        assert_eq!(p0.priority_passing_returns.len(), 1);
        assert_eq!(
            p0.priority_passing_returns.get(&PlayerId(0)),
            Some(&PriorityPassingMode::FullControl)
        );
        let spectator = filter_state_for_unseated_viewer(&state);
        assert!(spectator.priority_passing_modes.is_empty());
        assert!(spectator.priority_passing_returns.is_empty());
    }

    #[test]
    fn a_loop_recording_key_is_visible_only_to_its_owner() {
        use crate::types::phase::PhaseStopScope;
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.loop_keys_held = [
            (PlayerId(0), PhaseStopScope::OwnTurn),
            (PlayerId(1), PhaseStopScope::AllTurns),
        ]
        .into();

        let p0 = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            p0.loop_keys_held,
            std::collections::BTreeMap::from([(PlayerId(0), PhaseStopScope::OwnTurn)])
        );
        assert_eq!(
            filter_state_for_viewer(&state, PlayerId(1)).loop_keys_held,
            std::collections::BTreeMap::from([(PlayerId(1), PhaseStopScope::AllTurns)])
        );
        assert!(filter_state_for_viewer(&state, PlayerId(2))
            .loop_keys_held
            .is_empty());
        assert!(filter_state_for_unseated_viewer(&state)
            .loop_keys_held
            .is_empty());
    }

    /// The Auto-pass expiry count rides on the seat, whose count every viewer sees: each
    /// increment source (a turn start, the opening mulligans and begin-game abilities, the end
    /// of a game) is public, and the client stamps its Auto-pass pick with its own seat's count.
    #[test]
    fn the_auto_pass_expiry_count_reaches_every_viewer() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.players[0].auto_pass_boundary = 2;
        state.players[1].auto_pass_boundary = 5;

        for viewer in [PlayerId(0), PlayerId(1)] {
            let seen = filter_state_for_viewer(&state, viewer);
            assert_eq!(
                (
                    seen.auto_pass_boundary(PlayerId(0)),
                    seen.auto_pass_boundary(PlayerId(1))
                ),
                (2, 5),
                "{viewer:?} reads the count of its own seat"
            );
        }
        let spectator = filter_state_for_unseated_viewer(&state);
        assert_eq!(spectator.auto_pass_boundary(PlayerId(0)), 2);
    }

    #[test]
    fn interrupted_auto_pass_window_is_visible_only_to_its_owner() {
        use crate::types::game_state::PriorityPassingMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        for player in [PlayerId(0), PlayerId(1)] {
            state
                .priority_passing_modes
                .insert(player, PriorityPassingMode::AutoPass);
            state.priority_passing_interrupted.insert(player);
        }

        let p0 = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            p0.priority_passing_interrupted,
            std::collections::BTreeSet::from([PlayerId(0)])
        );
        let spectator = filter_state_for_unseated_viewer(&state);
        assert!(spectator.priority_passing_interrupted.is_empty());
    }

    /// The reaction-aware Pass turn record is visible to its seat and to the
    /// player who installed it (a controller), and to nobody else.
    #[test]
    fn pass_turn_shortcut_is_visible_only_to_its_seat_and_installer() {
        use crate::types::game_state::{AutoPassMode, PassTurnShortcut, TurnBoundary};

        let record = |installer| PassTurnShortcut {
            installer,
            mode: AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            },
            consumed_step: None,
            held_for: None,
            passed_triggers: Vec::new(),
            released_window: None,
        };
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        // Seat 0 installed its own request; seat 1's request was installed by
        // seat 2 (a controller).
        state
            .pass_turn_shortcuts
            .insert(PlayerId(0), record(PlayerId(0)));
        state
            .pass_turn_shortcuts
            .insert(PlayerId(1), record(PlayerId(2)));

        let seats = |viewer: PlayerId| -> Vec<PlayerId> {
            filter_state_for_viewer(&state, viewer)
                .pass_turn_shortcuts
                .keys()
                .copied()
                .collect()
        };
        assert_eq!(seats(PlayerId(0)), vec![PlayerId(0)]);
        assert_eq!(seats(PlayerId(1)), vec![PlayerId(1)]);
        assert_eq!(seats(PlayerId(2)), vec![PlayerId(1)]);
        assert!(filter_state_for_unseated_viewer(&state)
            .pass_turn_shortcuts
            .is_empty());
    }

    fn dummy_pending_cast(
        object_id: ObjectId,
        card_id: CardId,
        caster: PlayerId,
    ) -> Box<PendingCast> {
        Box::new(PendingCast {
            linked_exile: Vec::new(),
            alternative_cost_keyword: None,
            object_id,
            card_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "Dummy".to_string(),
                    description: None,
                },
                vec![],
                object_id,
                caster,
            )),
            cost: ManaCost::NoCost,
            prepaid_actual_mana_spent: None,
            base_cost: None,
            declared_mana_additions: Vec::new(),
            accepted_cost_reductions: Vec::new(),
            cost_reduction_election: None,
            activation_cost_snapshot: None,
            activation_cost: None,
            activation_cost_paused_on_draw: false,
            deferred_hand_discard_cost: None,
            prepaid_finalization: None,
            deferred_life_gain_cost: None,
            deferred_counter_cost: None,
            activation_ability_index: None,
            pending_loyalty_activation_player: None,
            target_constraints: vec![],
            crime_candidate: false,
            casting_variant: CastingVariant::Normal,
            casting_permission_index: None,
            cast_timing_permission: None,
            distribute: None,
            origin_zone: crate::types::zones::Zone::Hand,
            additional_cost_flow: None,
            deferred_required_additional_cost: None,
            additional_cost_queue: Vec::new(),
            additional_cost_prompt: None,
            paying_additional_cost: None,
            object_cost_origin: Default::default(),
            deferred_discard_origin: Default::default(),
            additional_cost_source: crate::types::game_state::SpellCostSource::Other,
            additional_cost_payment_mode: None,
            deferred_modal_choice: None,
            deferred_target_selection: false,
            chosen_modes: Vec::new(),
            additional_cost_decided: false,
            keyword_queue_before_targets: false,
            alternative_cost_election:
                crate::types::game_state::SpellAlternativeCostElection::Undecided,
            declared_kickers_to_pay: Vec::new(),
            declined_kickers: Vec::new(),
            convoked_creatures: Vec::new(),
            delved_cards: Vec::new(),
            deferred_sacrificed_permanents: Vec::new(),
            deferred_exiled_objects: Default::default(),
            deferred_tapped_permanents: Vec::new(),
            unpaid_replicate_energy: 0,
            pinned_pool_units: Vec::new(),
            cancel_restore_prepared_source: None,
            payment_mode: CastPaymentMode::Auto,
            assist_state: crate::types::game_state::AssistState::NotOffered,
            activation_residual: crate::types::game_state::ActivationResidual::None,
            activation_target_selection:
                crate::types::game_state::ActivationTargetSelection::Pending,
            activation_cost_committed: false,
            blight_in_flight: None,
            alt_cost_grant_source: None,
            activation_trigger_collection: None,
            activation_phyrexian_intent: None,
            restore_face_down_in_origin_zone: None,
        })
    }

    #[test]
    fn unless_payment_projection_redacts_private_iteration_members_and_damage_receipts() {
        let mut state = GameState::new_two_player(42);
        let mut pending = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "private loop probe".to_string(),
                description: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        pending.context.parent_target_iteration_members = Some(vec![ObjectId(1), ObjectId(2)]);
        pending.context.direct_damage_result = Some(DamageInstructionResult::Dealt {
            recipient: None,
            exact_recipients: Some(Arc::new(vec![ObjectIncarnationRef::of(ObjectId(11), 2)])),
        });
        state.waiting_for = WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost: AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            pending_effect: Box::new(pending.into()),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            affected_object: None,
            repeat: None,
        };

        let filtered = filter_state_for_viewer(&state, PlayerId(1));
        let WaitingFor::UnlessPayment { pending_effect, .. } = filtered.waiting_for else {
            panic!("the viewer projection must retain the payment prompt");
        };
        assert_eq!(
            pending_effect.context.parent_target_iteration_members, None,
            "a viewer snapshot must not expose the private look-result object ids"
        );
        assert!(
            matches!(
                pending_effect.context.direct_damage_result,
                Some(DamageInstructionResult::Dealt {
                    exact_recipients: None,
                    ..
                })
            ),
            "the viewer keeps the result tag but receives no private damage receipts"
        );
    }

    /// CR 608.2d: the paused resolution-time division effect is retained in
    /// authoritative state, but its resolution-only look-result provenance never
    /// reaches a viewer through the typed filter. The direct client serializer's
    /// own redaction is pinned in `derived_views` on an unfiltered state.
    #[test]
    fn resolution_division_projection_redacts_private_iteration_members() {
        let mut state = GameState::new_two_player(42);
        let mut pending = ResolvedAbility::new(
            Effect::unimplemented("private loop probe", "private loop probe"),
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        pending.context.parent_target_iteration_members = Some(vec![ObjectId(1), ObjectId(2)]);
        state.waiting_for = WaitingFor::DistributeAmong {
            player: PlayerId(0),
            total: 3,
            targets: vec![
                TargetRef::Object(ObjectId(1)),
                TargetRef::Object(ObjectId(2)),
            ],
            unit: DistributionUnit::Damage,
            scope: DistributionScope::ResolutionCandidates {
                pending_effect: Box::new(pending),
            },
        };

        let members = |waiting_for: &WaitingFor| match waiting_for {
            WaitingFor::DistributeAmong {
                scope: DistributionScope::ResolutionCandidates { pending_effect },
                ..
            } => pending_effect
                .context
                .parent_target_iteration_members
                .clone(),
            other => panic!("the prompt must survive projection, got {other:?}"),
        };

        // Typed viewer filter.
        let filtered = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(members(&filtered.waiting_for), None);

        // Authoritative state still carries the provenance for the resume.
        assert!(members(&state.waiting_for).is_some());
    }

    /// CR 400.2 + CR 614.9: historical recipients can now be in a hidden zone.
    #[test]
    fn damage_allocation_redacts_each_origin_without_reordering_rows() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(&mut state, CardId(1), P1, "Hidden".into(), Zone::Hand);
        let public = create_object(
            &mut state,
            CardId(2),
            P0,
            "Public".into(),
            Zone::Battlefield,
        );
        let first = DamageRow {
            occurrence: 1,
            source: None,
            origin: TargetRef::Object(public),
            additional_origins: vec![],
            recipient: TargetRef::Object(public),
            via: vec![],
            incoming: 1,
            max: 1,
        };
        let mut merged = DamageRow {
            occurrence: 2,
            origin: TargetRef::Player(P1),
            additional_origins: vec![TargetRef::Object(hidden), TargetRef::Object(public)],
            recipient: TargetRef::Player(P0),
            incoming: 3,
            max: 2,
            ..first.clone()
        };
        state.waiting_for = WaitingFor::DistributeAmong {
            player: P0,
            total: 2,
            targets: vec![first.recipient.clone(), merged.recipient.clone()],
            unit: DistributionUnit::Damage,
            scope: DistributionScope::DamageReplacement {
                destination: TargetRef::Player(P1),
                rows: vec![first.clone(), merged.clone()],
            },
        };
        let rows_for = |viewer| {
            let WaitingFor::DistributeAmong {
                scope: DistributionScope::DamageReplacement { rows, .. },
                ..
            } = filter_state_for_scope(&state, viewer).waiting_for
            else {
                panic!("expected the damage allocation prompt");
            };
            rows
        };
        assert_ne!(hidden, ObjectId(0));
        merged.additional_origins[0] = TargetRef::Object(ObjectId(0));
        assert_eq!(rows_for(Some(P0)), vec![first, merged]);
        assert!(rows_for(Some(P1)).is_empty());
        assert!(rows_for(None).is_empty());
    }

    fn dummy_pending_mana_ability(
        player: PlayerId,
        source_id: ObjectId,
    ) -> Box<PendingManaAbility> {
        Box::new(PendingManaAbility {
            player,
            source_id,
            ability_index: None,
            rules_execution_node: None,
            ability_snapshot: None,
            granted_activation_payment: None,
            announced_source_incarnation: None,
            announced_usage_key: None,
            color_override: None,
            resume: ManaAbilityResume::Priority,
            cost_move_resume: None,
            selected_taps_for_mana: Vec::new(),
            chosen_tappers: None,
            chosen_discards: Vec::new(),
            chosen_mana_payment: None,
            payment_mode: CastPaymentMode::Auto,
            pinned_pool_units: Vec::new(),
            chosen_counter_counts: Vec::new(),
            chosen_x: None,
            collected_evidence: Vec::new(),
            chosen_exiled: Vec::new(),
            chosen_sacrificed_battlefield: Vec::new(),
            cost_paid_object: None,
            cost_removed_counters: None,
            batch_siblings: Vec::new(),
        })
    }

    #[test]
    fn viewer_projection_omits_selected_mana_producers_in_nested_pending_activations() {
        use crate::types::ability::{TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef};
        let selected = crate::types::mana::TapsForManaSelection {
            source: crate::types::identifiers::ObjectIncarnationRef::of(ObjectId(910), 4),
            occurrence: TriggerDefinitionOccurrenceRef::Printed {
                base_set: TriggerBaseSetInstanceRef::INITIAL,
                printed_index: 1,
            },
            production_override: crate::types::game_state::ProductionOverride::SingleColor(
                crate::types::mana::ManaType::Green,
            ),
        };
        let mut parent = dummy_pending_mana_ability(PlayerId(0), ObjectId(911));
        parent.selected_taps_for_mana.push(selected.clone());
        let mut child = dummy_pending_mana_ability(PlayerId(0), ObjectId(912));
        child
            .selected_taps_for_mana
            .push(crate::types::mana::TapsForManaSelection {
                source: crate::types::identifiers::ObjectIncarnationRef::of(ObjectId(913), 7),
                production_override: crate::types::game_state::ProductionOverride::SingleColor(
                    crate::types::mana::ManaType::Blue,
                ),
                ..selected
            });
        assert_ne!(parent.selected_taps_for_mana, child.selected_taps_for_mana);
        child.resume = ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability: parent,
        };
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ManaAbilityManaPayment {
            player: PlayerId(0),
            pending_mana_ability: child,
        };
        for viewer in [PlayerId(0), PlayerId(1)] {
            let projected = filter_state_for_viewer(&state, viewer);
            let WaitingFor::ManaAbilityManaPayment {
                pending_mana_ability,
                ..
            } = &projected.waiting_for
            else {
                panic!("projection retains the existing public prompt");
            };
            assert!(pending_mana_ability.selected_taps_for_mana.is_empty());
            let ManaAbilityResume::ManaAbilityManaPayment {
                pending_mana_ability,
            } = &pending_mana_ability.resume
            else {
                panic!("projection retains the parent shape");
            };
            assert!(pending_mana_ability.selected_taps_for_mana.is_empty());
        }
        let WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        } = &state.waiting_for
        else {
            unreachable!()
        };
        assert_eq!(pending_mana_ability.selected_taps_for_mana.len(), 1);
        let ManaAbilityResume::ManaAbilityManaPayment {
            pending_mana_ability,
        } = &pending_mana_ability.resume
        else {
            unreachable!()
        };
        assert_eq!(pending_mana_ability.selected_taps_for_mana.len(), 1);
    }

    #[test]
    fn viewer_projection_omits_resolution_frames_and_preserves_named_choice_authority() {
        use crate::types::ability::ChoiceType;
        use crate::types::game_state::{NamedChoiceSource, NamedChoiceSourceBinding};
        use crate::types::resolution::PendingProliferateActions;

        let mut state = GameState::new_two_player(42);
        state.push_proliferate_frame(PendingProliferateActions {
            actor: PlayerId(0),
            source_id: ObjectId(9_504),
            referent_set: None,
            remaining: 1,
        });
        let choice_type = ChoiceType::Labeled {
            options: vec!["Anchor".to_string()],
        };
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: choice_type.clone(),
            options: vec!["Anchor".to_string()],
            source: None,
            persist_player: Some(PlayerId(1)),
        };

        let source_less_view = filter_state_for_viewer(&state, PlayerId(1));
        assert!(source_less_view.resolution_stack.is_empty());
        assert!(matches!(
            source_less_view.waiting_for,
            WaitingFor::NamedChoice {
                substituted_quality: _,
                purpose: _,
                prior_quality_choices: _,
                decision_subject_id: _,
                free_entry: _,
                player: PlayerId(0),
                ref choice_type,
                ref options,
                source: None,
                persist_player: Some(PlayerId(1)),
            } if *choice_type == ChoiceType::Labeled {
                options: vec!["Anchor".to_string()]
            } && options == &vec!["Anchor".to_string()]
        ));

        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Choice source".to_string(),
            Zone::Battlefield,
        );
        let context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source_id).unwrap(),
        );
        let source = NamedChoiceSource::from_trigger_source(
            context,
            NamedChoiceSourceBinding::ResolutionContext,
        );
        let expected_prompt = source.prompt.clone();
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type,
            options: vec!["Anchor".to_string()],
            source: Some(source),
            persist_player: None,
        };

        let source_bound_view = filter_state_for_viewer(&state, PlayerId(0));
        assert!(source_bound_view.resolution_stack.is_empty());
        match source_bound_view.waiting_for {
            WaitingFor::NamedChoice {
                free_entry: None,
                source: Some(source),
                persist_player,
                ..
            } => {
                assert_eq!(source.prompt, expected_prompt);
                assert_eq!(source.binding, NamedChoiceSourceBinding::ResolutionContext);
                assert!(source.context.is_none());
                assert_eq!(persist_player, None);
            }
            other => panic!("expected source-bound NamedChoice, got {other:?}"),
        }

        assert!(
            !state.resolution_stack.is_empty(),
            "filtering must not mutate the authoritative continuation"
        );
    }

    #[test]
    fn redacts_private_stack_resolution_session_from_every_viewer() {
        use crate::types::ability::KeywordAction;
        use crate::types::game_state::{
            StackEntry, StackEntryKind, StackResolutionAutoPassOverlay, StackResolutionBudget,
            StackResolutionEntryFence, StackResolutionPolicy, StackResolutionSession,
        };

        let mut state = GameState::new_two_player(42);
        let entry = StackEntry {
            id: ObjectId(71),
            source_id: ObjectId(72),
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::Equip {
                    equipment: ObjectIncarnationRef::of(ObjectId(72), 0),
                    target_creature: ObjectIncarnationRef::of(ObjectId(73), 0),
                },
            },
        };
        state.stack_resolution_session = Some(StackResolutionSession {
            entries: vec![StackResolutionEntryFence::capture(&entry)],
            cursor: 0,
            representatives: std::collections::BTreeSet::from([PlayerId(0)]),
            verified_pass_owners: std::collections::BTreeSet::new(),
            budget: StackResolutionBudget::from_legacy_max_resolutions(3),
            policy: StackResolutionPolicy::Committed,
            auto_pass_overlay: StackResolutionAutoPassOverlay {
                baseline: std::collections::BTreeMap::new(),
            },
        });

        assert!(
            state.stack_resolution_session.is_some(),
            "fixture has authority"
        );
        for viewer in [PlayerId(0), PlayerId(1), PlayerId(u8::MAX)] {
            assert!(
                filter_state_for_viewer(&state, viewer)
                    .stack_resolution_session
                    .is_none(),
                "viewer {viewer:?} must not receive frozen execution authority"
            );
        }
    }

    #[test]
    fn redacts_rng_seed_from_every_viewer() {
        // A distinctive non-zero seed so a leak is unmistakable.
        let mut state = GameState::new_two_player(0x1234_5678_9abc_def0);
        assert_eq!(state.rng_seed, 0x1234_5678_9abc_def0);

        // Advance the ChaCha20 stream as gameplay would and snapshot the offset,
        // so the high-water is non-zero. Issue #5466 sibling: a leaked word
        // offset hands an attacker the keystream alignment for free, so the
        // filter must redact the stream position as well as the seed.
        for _ in 0..5 {
            state
                .rng
                .draw(crate::types::game_state::RandomDraw::Outcome)
                .next_u32();
        }
        state.capture_rng_word_pos();
        let source_word_pos = state.rng.high_water();
        assert_ne!(
            source_word_pos, 0,
            "test precondition: stream position must be non-zero to prove redaction"
        );

        // Seat viewers and the non-seat spectator must never see the real seed
        // or the serialized stream position.
        for viewer in [PlayerId(0), PlayerId(1), PlayerId(u8::MAX)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert_eq!(
                filtered.rng_seed, 0,
                "rng_seed must be redacted for viewer {viewer:?}"
            );
            assert_eq!(
                filtered.rng.high_water(),
                0,
                "rng_word_pos must be redacted for viewer {viewer:?}"
            );
        }

        // The authoritative source state is untouched by filtering.
        assert_eq!(state.rng_seed, 0x1234_5678_9abc_def0);
        assert_eq!(state.rng.high_water(), source_word_pos);
    }

    #[test]
    fn liminal_entry_state_serializes_but_is_filtered_from_viewers() {
        let mut state = GameState::new_two_player(42);
        let entry_ref = ObjectId(99);
        state.liminal_entries.insert(
            entry_ref,
            crate::types::game_state::LiminalEntry {
                blocking_attacker: None,
                copy_settlement: None,
                object: crate::types::game_state::LiminalEntrant::Token(
                    crate::types::game_state::TokenProjection::materialize(
                        crate::game::game_object::GameObject::new(
                            entry_ref,
                            CardId(99),
                            PlayerId(0),
                            "Liminal Token".to_string(),
                            Zone::Battlefield,
                        ),
                    ),
                ),
                name: "Liminal Token".to_string(),
                source_id: ObjectId(1),
                controller: PlayerId(0),
                enters_attacking: false,
                attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                attach_to: None,
                sacrifice_at: None,
                remaining_count: 0,
                created_ids: Vec::new(),
                copy_resume: None,
                spec_resume: None,
                enter_tapped: crate::types::proposed_event::EtbTapState::Unspecified,
                enter_with_counters: Vec::new(),
                kind: crate::types::game_state::LiminalEntryKind::Token,
                replacement_applied: std::collections::HashSet::new(),
            },
        );
        state.pending_liminal_entry_resume =
            Some(crate::types::game_state::PendingLiminalEntryResume::Token {
                source_id: entry_ref,
                player: PlayerId(0),
                event: crate::types::proposed_event::ProposedEvent::TokenEntry {
                    redirected_to: None,
                    entry_ref,
                    enter_tapped: crate::types::proposed_event::EtbTapState::Unspecified,
                    enter_with_counters: Vec::new(),
                    enter_with_choices: None,
                    applied: std::collections::HashSet::new(),
                },
            });

        let serialized = serde_json::to_string(&state).unwrap();
        let restored: GameState = serde_json::from_str(&serialized).unwrap();
        assert!(restored.liminal_entries.contains_key(&entry_ref));
        assert!(restored.pending_liminal_entry_resume.is_some());

        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        assert!(filtered.liminal_entries.is_empty());
        assert!(filtered.pending_liminal_entry_resume.is_none());
    }

    #[test]
    fn search_found_batch_is_visible_only_to_searcher() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.pending_search_found_batch = Some(Box::new(PendingSearchFoundBatch {
            searcher: PlayerId(1),
            library_owner: Some(PlayerId(1)),
            remaining: vec![ObjectIncarnationRef::of(ObjectId(101), 4)],
            survivors: vec![ObjectIncarnationRef::of(ObjectId(102), 5)],
            current: None,
            continuation: crate::types::game_state::PendingSearchFoundContinuation::Standard {
                split: None,
            },
            visibility: crate::types::game_state::SearchFoundVisibility::Private,
        }));

        let searcher_view = filter_state_for_viewer(&state, PlayerId(1));
        let batch = searcher_view.pending_search_found_batch.unwrap();
        assert_eq!(batch.remaining[0].object_id, ObjectId(101));
        assert_eq!(batch.survivors[0].object_id, ObjectId(102));

        for viewer in [PlayerId(0), PlayerId(2)] {
            let batch = filter_state_for_viewer(&state, viewer)
                .pending_search_found_batch
                .expect("opaque batch remains serialized");
            assert_eq!(batch.remaining[0].object_id, ObjectId(0));
            assert_eq!(batch.survivors[0].object_id, ObjectId(0));
        }
    }

    /// Library -> Hand move followed by the `CardDrawn` it records, in
    /// production order. The record names a real printed card (Brainstorm:
    /// "Draw three cards, then put two cards from your hand on top of your
    /// library in any order."; Divination: "Draw two cards.").
    fn hand_draw_events(
        object_id: ObjectId,
        drawer: PlayerId,
        nth_in_turn: u32,
        nth_in_step: u32,
    ) -> Vec<GameEvent> {
        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            object_id,
            Some(Zone::Library),
            Zone::Hand,
        );
        record.name = "Brainstorm".to_string();
        record.owner = drawer;
        record.arrival.owner = drawer;
        // Production order: `record_drawn_card` runs after the zone move, so
        // the Library -> Hand `ZoneChanged` precedes the `CardDrawn`.
        vec![
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Hand,
                record: Box::new(record),
            },
            GameEvent::CardDrawn {
                player_id: drawer,
                object_id,
                nth_in_turn,
                nth_in_step,
            },
        ]
    }

    #[test]
    fn filters_library_draw_events_for_non_drawer() {
        let state = GameState::new_two_player(42);
        let events = hand_draw_events(ObjectId(99), PlayerId(0), 1, 1);

        // Test 1: the drawer keeps the raw CardDrawn with its ordinals intact.
        let drawer = filter_events_for_viewer(&events, &state, PlayerId(0));
        assert_eq!(drawer, events);
        assert!(matches!(
            &drawer[1],
            GameEvent::CardDrawn {
                player_id,
                object_id,
                nth_in_turn,
                nth_in_step,
            } if *player_id == PlayerId(0)
                && *object_id == ObjectId(99)
                && *nth_in_turn == 1
                && *nth_in_step == 1
        ));

        // Tests 2 + 7: the opponent gets exactly the identity-free projection;
        // the Library -> Hand ZoneChanged stays hidden.
        let opponent = filter_events_for_viewer(&events, &state, PlayerId(1));
        assert_eq!(
            opponent,
            vec![GameEvent::CardsDrawn {
                player_id: PlayerId(0),
                count: 1,
                hand_slot: None,
            }]
        );
        let json = serde_json::to_string(&opponent[0]).expect("projected draw serializes");
        assert!(!json.contains("object_id"), "{json}");
        assert!(!json.contains("nth_in_"), "{json}");
        assert!(!json.contains("Brainstorm"), "{json}");
    }

    #[test]
    fn library_draw_projection_reaches_spectator() {
        let state = GameState::new_two_player(42);
        let events = hand_draw_events(ObjectId(99), PlayerId(0), 1, 1);

        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(u8::MAX)),
            vec![GameEvent::CardsDrawn {
                player_id: PlayerId(0),
                count: 1,
                hand_slot: None,
            }]
        );
    }

    #[test]
    fn four_player_draw_projection_reaches_every_non_drawing_seat() {
        let state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        let drawer = PlayerId(2);
        let events = hand_draw_events(ObjectId(99), drawer, 3, 3);

        assert_eq!(filter_events_for_viewer(&events, &state, drawer), events);
        for seat in 0..4u8 {
            let viewer = PlayerId(seat);
            if viewer == drawer {
                continue;
            }
            assert_eq!(
                filter_events_for_viewer(&events, &state, viewer),
                vec![GameEvent::CardsDrawn {
                    player_id: drawer,
                    count: 1,
                    hand_slot: None,
                }],
                "seat {seat} must receive the identity-free projection"
            );
        }
    }

    #[test]
    fn consecutive_opponent_draws_keep_order_interleaved_with_public_events() {
        let state = GameState::new_two_player(42);
        let drawer = PlayerId(1);
        let mut events = Vec::new();
        for nth in 1..=3u32 {
            events.extend(hand_draw_events(
                ObjectId(100 + u64::from(nth)),
                drawer,
                nth,
                nth,
            ));
            if nth == 1 {
                events.push(GameEvent::PriorityPassed {
                    player_id: PlayerId(0),
                });
            }
        }

        // Divination ("Draw two cards.") and Brainstorm draw one card at a time
        // (CR 121.2): three draws become three projections in their original
        // positions, with the public PriorityPassed keeping its slot.
        let projected = GameEvent::CardsDrawn {
            player_id: drawer,
            count: 1,
            hand_slot: None,
        };
        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(0)),
            vec![
                projected.clone(),
                GameEvent::PriorityPassed {
                    player_id: PlayerId(0),
                },
                projected.clone(),
                projected,
            ]
        );
    }

    /// `record_drawn_card` records a draw whenever the drawn object leaves the
    /// library, wherever it ends up. The projection requires the last earlier
    /// move for the same object to end in the hand.
    ///
    /// The event lists below are made-up inputs for the filter: they pin its
    /// gate on the last earlier move, not engine output. The Hand → Graveyard
    /// list in particular is not something a draw produces. The real draw run
    /// through the engine is `cr121_opponent_draw_projection`.
    #[test]
    fn draw_projection_is_gated_on_last_arrival_in_hand() {
        let state = GameState::new_two_player(42);
        let drawer = PlayerId(0);
        let opponent = PlayerId(1);
        let zone_changed = |object_id: ObjectId, from: Zone, to: Zone, name: &str| {
            let mut record =
                crate::types::game_state::ZoneChangeRecord::test_minimal(object_id, Some(from), to);
            record.name = name.to_string();
            record.owner = drawer;
            record.arrival.owner = drawer;
            GameEvent::ZoneChanged {
                object_id,
                from: Some(from),
                to,
                record: Box::new(record),
            }
        };
        let drawn = |object_id: ObjectId, nth: u32| GameEvent::CardDrawn {
            player_id: drawer,
            object_id,
            nth_in_turn: nth,
            nth_in_step: nth,
        };
        let is_draw = |event: &GameEvent| {
            matches!(
                event,
                GameEvent::CardDrawn { .. } | GameEvent::CardsDrawn { .. }
            )
        };

        // Library -> Exile (a replacement that sends the drawn card to exile) then
        // CardDrawn: the opponent gets no draw event; the drawer still gets
        // the raw CardDrawn.
        let exiled = vec![
            zone_changed(ObjectId(99), Zone::Library, Zone::Exile, "Island"),
            drawn(ObjectId(99), 1),
        ];
        let opponent_exiled = filter_events_for_viewer(&exiled, &state, opponent);
        assert!(
            !opponent_exiled.iter().any(is_draw),
            "a card sent to Exile is not a hand draw: {opponent_exiled:?}"
        );
        let drawer_exiled = filter_events_for_viewer(&exiled, &state, drawer);
        assert!(
            drawer_exiled.iter().any(|event| matches!(
                event,
                GameEvent::CardDrawn {
                    player_id,
                    object_id,
                    ..
                } if *player_id == drawer && *object_id == ObjectId(99)
            )),
            "the drawer still receives the raw CardDrawn: {drawer_exiled:?}"
        );

        // Library -> Hand then CardDrawn: the opponent gets the projection.
        let to_hand = hand_draw_events(ObjectId(99), drawer, 1, 1);
        assert_eq!(
            filter_events_for_viewer(&to_hand, &state, opponent),
            vec![GameEvent::CardsDrawn {
                player_id: drawer,
                count: 1,
                hand_slot: None,
            }]
        );

        // A CardDrawn with no earlier ZoneChanged in the slice fails closed.
        let orphan = vec![drawn(ObjectId(99), 1)];
        assert!(!filter_events_for_viewer(&orphan, &state, opponent)
            .iter()
            .any(is_draw));

        // Two earlier ZoneChanged for one object: the look-back anchors on the
        // LAST one before the CardDrawn. Library -> Hand then Hand -> Graveyard
        // leaves the card in the graveyard, so no draw event is projected.
        let moved_on = vec![
            zone_changed(ObjectId(99), Zone::Library, Zone::Hand, "Island"),
            zone_changed(ObjectId(99), Zone::Hand, Zone::Graveyard, "Island"),
            drawn(ObjectId(99), 1),
        ];
        let opponent_moved_on = filter_events_for_viewer(&moved_on, &state, opponent);
        assert!(
            !opponent_moved_on.iter().any(is_draw),
            "the last earlier move ended in the graveyard, not the hand: {opponent_moved_on:?}"
        );

        // The reverse ordering proves the last move wins: Library -> Exile then
        // Exile -> Hand then CardDrawn projects.
        let returned = vec![
            zone_changed(ObjectId(99), Zone::Library, Zone::Exile, "Island"),
            zone_changed(ObjectId(99), Zone::Exile, Zone::Hand, "Island"),
            drawn(ObjectId(99), 1),
        ];
        let opponent_returned = filter_events_for_viewer(&returned, &state, opponent);
        assert!(
            opponent_returned.iter().any(|event| matches!(
                event,
                GameEvent::CardsDrawn { player_id, count, .. }
                    if *player_id == drawer && *count == 1
            )),
            "the last earlier move into the hand projects the draw: {opponent_returned:?}"
        );
        assert!(!opponent_returned
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })));
    }

    #[test]
    fn library_draw_events_visible_to_turn_controller() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(1);
        state.turn_decision_controller = Some(PlayerId(0));
        let event = GameEvent::CardDrawn {
            player_id: PlayerId(1),
            object_id: ObjectId(99),
            nth_in_turn: 1,
            nth_in_step: 1,
        };

        let controller =
            filter_events_for_viewer(std::slice::from_ref(&event), &state, PlayerId(0));
        assert_eq!(controller, vec![event]);
    }

    #[test]
    fn filters_opponent_mulligan_hand_to_library_events() {
        let state = GameState::new_two_player(42);
        let owner = PlayerId(1);
        let opponent = PlayerId(0);

        let mut mulligan = crate::types::game_state::ZoneChangeRecord::test_minimal(
            ObjectId(98),
            Some(Zone::Hand),
            Zone::Library,
        );
        mulligan.name = "Secret Mulligan Card".to_string();
        mulligan.owner = owner;
        let mut discard = crate::types::game_state::ZoneChangeRecord::test_minimal(
            ObjectId(99),
            Some(Zone::Hand),
            Zone::Graveyard,
        );
        discard.name = "Public Discard".to_string();
        discard.owner = owner;
        let events = vec![
            GameEvent::ZoneChanged {
                object_id: ObjectId(98),
                from: Some(Zone::Hand),
                to: Zone::Library,
                record: Box::new(mulligan),
            },
            GameEvent::ZoneChanged {
                object_id: ObjectId(99),
                from: Some(Zone::Hand),
                to: Zone::Graveyard,
                record: Box::new(discard),
            },
        ];

        assert_eq!(filter_events_for_viewer(&events, &state, owner), events);
        let visible = filter_events_for_viewer(&events, &state, opponent);
        assert_eq!(visible.len(), 1);
        assert!(matches!(
            &visible[0],
            GameEvent::ZoneChanged {
                from: Some(Zone::Hand),
                to: Zone::Graveyard,
                record,
                ..
            } if record.name == "Public Discard"
        ));
        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(u8::MAX)),
            visible
        );
    }

    #[test]
    fn library_draw_events_visible_to_shared_team_turn_controller() {
        let active_player = PlayerId(0);
        let drawer = PlayerId(1);
        let turn_controller = PlayerId(2);
        let observer = PlayerId(3);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = active_player;
        state.turn_decision_controller = Some(turn_controller);
        assert_eq!(
            turn_control::authorized_submitter_for_player(&state, drawer),
            turn_controller,
            "the shared-team turn controller must authorize decisions for the drawer"
        );

        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            ObjectId(99),
            Some(Zone::Library),
            Zone::Hand,
        );
        record.name = "Secret Teammate Card".to_string();
        record.owner = drawer;
        record.arrival.owner = drawer;
        let events = vec![
            GameEvent::ZoneChanged {
                object_id: ObjectId(99),
                from: Some(Zone::Library),
                to: Zone::Hand,
                record: Box::new(record),
            },
            GameEvent::CardDrawn {
                player_id: drawer,
                object_id: ObjectId(99),
                nth_in_turn: 1,
                nth_in_step: 1,
            },
        ];

        assert_eq!(filter_events_for_viewer(&events, &state, drawer), events);
        assert_eq!(
            filter_events_for_viewer(&events, &state, turn_controller),
            events,
            "the controller of the active shared team must receive the teammate's private draw events"
        );
        assert_eq!(
            filter_events_for_viewer(&events, &state, observer),
            vec![GameEvent::CardsDrawn {
                player_id: drawer,
                count: 1,
                hand_slot: None,
            }],
            "an observer without turn-control authority receives only the identity-free draw projection"
        );
    }

    #[test]
    fn library_face_down_battlefield_zone_change_hidden_from_opponent() {
        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        let _secret = create_object(
            &mut state,
            CardId(7),
            controller,
            "Secret Manifest".to_string(),
            Zone::Library,
        );

        let mut events = Vec::new();
        manifest(&mut state, controller, &mut events).unwrap();

        let controller_filtered = filter_events_for_viewer(&events, &state, controller);
        let lib_to_bf: Vec<_> = controller_filtered
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::ZoneChanged {
                        from: Some(Zone::Library),
                        to: Zone::Battlefield,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(lib_to_bf.len(), 1);
        if let GameEvent::ZoneChanged { record, .. } = lib_to_bf[0] {
            assert_eq!(record.name, "Secret Manifest");
        } else {
            panic!("expected ZoneChanged");
        }

        let opponent = filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(opponent.iter().all(|e| !matches!(
            e,
            GameEvent::ZoneChanged {
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                ..
            }
        )));

        let spectator = filter_events_for_viewer(&events, &state, PlayerId(u8::MAX));
        assert!(spectator.iter().all(|e| !matches!(
            e,
            GameEvent::ZoneChanged {
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                ..
            }
        )));
    }

    #[test]
    fn library_to_exile_reveal_zone_change_stays_public() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(1);
        let card = create_object(
            &mut state,
            CardId(3),
            owner,
            "Cascade Card".to_string(),
            Zone::Exile,
        );

        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            card,
            Some(Zone::Library),
            Zone::Exile,
        );
        record.name = "Cascade Card".to_string();
        record.owner = owner;
        record.arrival.owner = owner;

        let events = vec![GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Library),
            to: Zone::Exile,
            record: Box::new(record),
        }];

        let opponent = filter_events_for_viewer(&events, &state, PlayerId(0));
        assert_eq!(opponent.len(), 1);
        if let GameEvent::ZoneChanged { record, .. } = &opponent[0] {
            assert_eq!(record.name, "Cascade Card");
        } else {
            panic!("expected ZoneChanged");
        }
    }

    fn cast_projection_fixture() -> (GameState, [GameEvent; 3]) {
        use crate::types::mana::ManaCostShard;

        let mut state = GameState::new_two_player(42);
        let events = [
            (CardId(701), P1, "Den Protector", true, 0, 3, 13),
            (CardId(702), P0, "Opt", false, 1, 2, 17),
            (CardId(703), P1, "Glimmer of Genius", false, 4, 5, 29),
        ]
        .map(
            |(card_id, controller, name, face_down, mana_value, spent, incarnation)| {
                let object_id =
                    create_object(&mut state, card_id, controller, name.into(), Zone::Stack);
                let spell = state.objects.get_mut(&object_id).unwrap();
                spell.face_down = face_down;
                if !face_down {
                    spell.mana_cost = ManaCost::Cost {
                        shards: vec![ManaCostShard::Blue],
                        generic: mana_value - 1,
                    };
                }
                spell.mana_spent_to_cast_amount = spent;
                spell.incarnation = incarnation;
                let event = GameEvent::spell_cast(&state, &state.objects[&object_id], controller);
                assert_eq!(
                    event,
                    GameEvent::SpellCast {
                        card_id,
                        controller,
                        object_id,
                        cast_mana_value: Some(mana_value),
                        cast_mana_spent: Some(spent),
                        cast_incarnation: Some(incarnation),
                        linked_exile: Vec::new(),
                    }
                );
                event
            },
        );
        (state, events)
    }

    fn cast_without_identifying_facts(event: &GameEvent) -> GameEvent {
        let GameEvent::SpellCast {
            controller,
            object_id,
            ..
        } = event
        else {
            panic!("expected a spell cast");
        };
        GameEvent::SpellCast {
            card_id: CardId(0),
            controller: *controller,
            object_id: *object_id,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        }
    }

    #[test]
    fn opponent_spell_cast_hides_stable_card_id_but_keeps_public_stack_reference() {
        let (state, events) = cast_projection_fixture();
        let [hidden, own, public] = &events;
        assert_eq!(
            filter_events_for_viewer(&events, &state, P0),
            [
                cast_without_identifying_facts(hidden),
                own.clone(),
                public.clone()
            ]
        );
        assert_eq!(filter_events_for_viewer(&events, &state, P1), events);
        assert_eq!(
            filter_events_for_viewer(&events, &state, PlayerId(u8::MAX)),
            events.each_ref().map(cast_without_identifying_facts)
        );
    }

    #[test]
    fn state_projection_redacts_retained_spell_cast_facts() {
        use crate::types::events::TriggeredAbilityOrigin;

        let (mut state, [hidden, _, public]) = cast_projection_fixture();
        let birgi = create_object(
            &mut state,
            CardId(704),
            P1,
            "Birgi, God of Storytelling".into(),
            Zone::Battlefield,
        );
        for cast in [&hidden, &public] {
            let GameEvent::SpellCast {
                card_id,
                controller,
                object_id,
                cast_mana_spent: Some(spent),
                ..
            } = *cast
            else {
                panic!("expected a populated cast");
            };
            state.stack.push_back(StackEntry {
                id: object_id,
                source_id: object_id,
                controller,
                kind: StackEntryKind::Spell {
                    card_id,
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: spent,
                },
            });
            let trigger = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            state.stack.push_back(StackEntry {
                id: trigger,
                source_id: birgi,
                controller: P1,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: birgi,
                    ability: Box::new(ResolvedAbility::new(Effect::NoOp, vec![], birgi, P1)),
                    condition: None,
                    trigger_event: Some(cast.clone()),
                    description: None,
                    source_name: "Birgi, God of Storytelling".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
            state.stack_trigger_event_batches.insert(
                trigger,
                vec![GameEvent::AbilityTriggered {
                    stack_entry: Some(trigger),
                    source_id: birgi,
                    controller: P1,
                    origin: TriggeredAbilityOrigin::SourceAbility,
                    causes: vec![cast.clone()],
                }],
            );
        }

        fn retained_casts(state: &GameState) -> Vec<(&GameEvent, &GameEvent)> {
            state
                .stack
                .iter()
                .filter_map(|entry| match &entry.kind {
                    StackEntryKind::TriggeredAbility { trigger_event, .. } => {
                        let batch = &state.stack_trigger_event_batches[&entry.id];
                        let [GameEvent::AbilityTriggered { causes, .. }] = batch.as_slice() else {
                            panic!("expected a retained nested cause");
                        };
                        let [nested] = causes.as_slice() else {
                            panic!("expected exactly one nested cause");
                        };
                        Some((trigger_event.as_ref().expect("retained cast"), nested))
                    }
                    _ => None,
                })
                .collect()
        }

        let masked_hidden = cast_without_identifying_facts(&hidden);
        let masked_public = cast_without_identifying_facts(&public);
        for (viewer, expected) in [
            (P1, [&hidden, &public]),
            (P0, [&masked_hidden, &public]),
            (PlayerId(u8::MAX), [&masked_hidden, &masked_public]),
        ] {
            let projected = filter_state_for_viewer(&state, viewer);
            let observed = retained_casts(&projected);
            assert_eq!(observed.len(), 2);
            for ((direct, nested), expected) in observed.into_iter().zip(expected) {
                assert_eq!(direct, expected, "direct state cast for {viewer:?}");
                assert_eq!(nested, expected, "nested state cast for {viewer:?}");
            }
            assert_eq!(
                retained_casts(&state),
                [(&hidden, &hidden), (&public, &public)]
            );
        }
    }

    #[test]
    fn foretold_hand_to_exile_zone_change_is_hidden_from_opponent_and_spectator() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(1);
        let foretold = create_object(
            &mut state,
            CardId(704),
            owner,
            "Secret Foretell".to_string(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&foretold).unwrap();
        obj.foretold = true;
        obj.face_down = true;
        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            foretold,
            Some(Zone::Hand),
            Zone::Exile,
        );
        record.name = "Secret Foretell".to_string();
        record.owner = owner;
        record.arrival.owner = owner;
        let events = vec![
            GameEvent::ZoneChanged {
                object_id: foretold,
                from: Some(Zone::Hand),
                to: Zone::Exile,
                record: Box::new(record),
            },
            GameEvent::Foretold {
                player_id: owner,
                object_id: foretold,
            },
        ];

        assert_eq!(filter_events_for_viewer(&events, &state, owner), events);
        for viewer in [PlayerId(0), PlayerId(u8::MAX)] {
            let visible = filter_events_for_viewer(&events, &state, viewer);
            assert!(matches!(
                visible.as_slice(),
                [GameEvent::Foretold { object_id, .. }] if *object_id == foretold
            ));
        }
    }

    #[test]
    fn non_search_face_down_exile_departure_keeps_public_fallback() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(705),
            PlayerId(1),
            "Public Face-Down Exile".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&card).unwrap().face_down = true;

        let mut record =
            state.objects[&card].snapshot_for_zone_change(card, Some(Zone::Exile), Zone::Graveyard);
        record.name = "Public Face-Down Exile".to_string();
        record.owner = PlayerId(1);
        record.arrival.owner = PlayerId(1);
        record
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        let events = vec![GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Exile),
            to: Zone::Graveyard,
            record: Box::new(record),
        }];

        for viewer in [PlayerId(0), PlayerId(u8::MAX)] {
            let visible = filter_events_for_viewer(&events, &state, viewer);
            assert!(
                visible.iter().any(|event| matches!(
                    event,
                    GameEvent::ZoneChanged { object_id, .. } if *object_id == card
                )),
                "ordinary face-down Exile departure must remain public without hidden-search evidence"
            );
        }
    }

    #[test]
    fn hidden_search_face_down_exile_departure_to_public_zone_is_public() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(706),
            PlayerId(1),
            "Hidden Search Public Departure".to_string(),
            Zone::Graveyard,
        );
        let identity = ObjectIncarnationRef::from_object(&state.objects[&card]);
        let mut record =
            state.objects[&card].snapshot_for_zone_change(card, Some(Zone::Exile), Zone::Graveyard);
        record
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        state.completed_hidden_search_audiences.push(
            crate::types::game_state::HiddenSearchAudience {
                identity: record
                    .trigger_source_context()
                    .expect("source identity remains exact")
                    .identity
                    .reference,
                audience: vec![PlayerId(0)],
            },
        );
        assert_eq!(
            identity,
            record
                .trigger_source_context()
                .expect("source identity remains exact")
                .identity
                .reference
        );
        let event = GameEvent::ZoneChanged {
            object_id: card,
            from: Some(Zone::Exile),
            to: Zone::Graveyard,
            record: Box::new(record),
        };

        for viewer in [PlayerId(0), PlayerId(1), PlayerId(u8::MAX)] {
            assert_eq!(
                filter_events_for_viewer(std::slice::from_ref(&event), &state, viewer),
                vec![event.clone()],
                "a face-up public destination must not inherit audience-only filtering"
            );
        }
    }

    #[test]
    fn library_mill_zone_change_stays_public() {
        let state = GameState::new_two_player(42);
        let mut record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            ObjectId(7),
            Some(Zone::Library),
            Zone::Graveyard,
        );
        record.name = "Milled Card".to_string();
        record.owner = PlayerId(1);
        record.arrival.owner = PlayerId(1);

        let events = vec![GameEvent::ZoneChanged {
            object_id: ObjectId(7),
            from: Some(Zone::Library),
            to: Zone::Graveyard,
            record: Box::new(record),
        }];

        let opponent = filter_events_for_viewer(&events, &state, PlayerId(0));
        assert_eq!(opponent.len(), 1);
        if let GameEvent::ZoneChanged { record, .. } = &opponent[0] {
            assert_eq!(record.name, "Milled Card");
        } else {
            panic!("expected ZoneChanged");
        }
    }

    #[test]
    fn filters_other_players_may_trigger_auto_choices() {
        let mut state = GameState::new_two_player(42);
        state.set_may_trigger_auto_choice(
            MayTriggerAutoChoiceKey {
                player: PlayerId(0),
                source_id: ObjectId(10),
                origin: MayTriggerOrigin::Printed { trigger_index: 0 },
            },
            AutoMayChoice::Accept,
        );
        state.set_may_trigger_auto_choice(
            MayTriggerAutoChoiceKey {
                player: PlayerId(1),
                source_id: ObjectId(11),
                origin: MayTriggerOrigin::Printed { trigger_index: 0 },
            },
            AutoMayChoice::Decline,
        );

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(filtered.may_trigger_auto_choices.len(), 1);
        assert_eq!(
            filtered.may_trigger_auto_choices[0].selector.player(),
            PlayerId(0)
        );
    }

    /// CR 603.3b: saved trigger-ordering templates are per-player private preference
    /// state — a viewer sees only the ones they may privately view.
    ///
    /// The REASON is CR 724.4 private access, not opponent-ness: a player controlling another
    /// player is normally an opponent and DOES see the controlled seat's templates (row R1-j
    /// asserts that direction). This board has no turn control and no latched search-decision
    /// authority, so `can_view_private_for_player` is exactly owner-equality here, which is
    /// why this row is unmodified by the unification.
    #[test]
    fn filters_other_players_decision_templates() {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
            PinnedDecision, ReplayMode,
        };
        use crate::types::game_state::YieldTarget;

        let template = |owner: PlayerId, card_id: u64| {
            let src = YieldTarget::AllCopies {
                card_id: CardId(card_id),
                trigger_description: None,
            };
            DecisionTemplate {
                owner,
                decisions: vec![PinnedDecision::Order {
                    slot: DecisionSlot::first(src.clone(), ChoicePoint::TriggerOrder),
                    pos: 0,
                }],
                replay: ReplayMode::Static,
                key: DecisionGroupKey::from_sources(&[src], DecisionKind::TriggerOrdering),
            }
        };

        let mut state = GameState::new_two_player(42);
        // Distinct keys (different card ids) so both templates coexist.
        state.set_trigger_order_template(template(PlayerId(0), 100));
        state.set_trigger_order_template(template(PlayerId(1), 200));
        assert_eq!(state.decision_templates.len(), 2);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        // Own-kept AND other-removed: without the retain, P1's template leaks into P0's
        // view (len 2) or an inverted retain drops P0's own (len 0) — both fail here.
        assert_eq!(filtered.decision_templates.len(), 1);
        assert_eq!(filtered.decision_templates[0].owner, PlayerId(0));
    }

    /// **Row R1-j — carrier 4 answers "may this viewer see it" with the SAME predicate as
    /// carriers 1 and 2.** CR 724.4: "If information about an object in the game would be
    /// visible to the player being controlled, it's visible to both that player and the
    /// player controlling them." A controlling player is normally an opponent, so strict
    /// owner-equality denied them a template they are entitled to — while the
    /// `LoopShortcut` / `RespondToShortcut` carriers directly above already used
    /// `can_view_private_for_player`. One question, one predicate.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// BOTH directions ride ONE instrument on ONE board: turn control in effect ⇒ RETAINED;
    /// the identical board with the control record removed ⇒ DROPPED. Without the second
    /// half the change would read as "everyone now sees everything". The shipped row
    /// `filters_other_players_decision_templates` above is the third guard: a plain
    /// non-owner with no control still loses the template, and that row is unmodified.
    ///
    /// REVERT-PROBE: restore `retain(|t| t.owner == viewer)` ⇒ the controller loses the
    /// controlled seat's template ⇒ the RETAINED assertion FAILS, while the DROPPED
    /// assertion and the shipped row stay green.
    #[test]
    fn r1j_a_controlling_player_sees_the_controlled_seats_decision_template() {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
            PinnedDecision, ReplayMode,
        };
        use crate::types::game_state::YieldTarget;

        let controller = PlayerId(0);
        let controlled = PlayerId(1);
        let src = YieldTarget::AllCopies {
            card_id: CardId(100),
            trigger_description: None,
        };
        let template = DecisionTemplate {
            owner: controlled,
            decisions: vec![PinnedDecision::Order {
                slot: DecisionSlot::first(src.clone(), ChoicePoint::TriggerOrder),
                pos: 0,
            }],
            replay: ReplayMode::Static,
            key: DecisionGroupKey::from_sources(&[src], DecisionKind::TriggerOrdering),
        };

        let mut state = GameState::new_two_player(42);
        state.set_trigger_order_template(template);
        assert_eq!(
            state.decision_templates.len(),
            1,
            "reach-guard: the unprojected state really carries the template"
        );

        // ── DROPPED: no turn control, viewer != owner (the pre-unification behaviour, which
        //    the unification preserves) ──
        assert!(
            filter_state_for_viewer(&state, controller)
                .decision_templates
                .is_empty(),
            "with no control in effect a non-owner still loses it — the predicate did not \
             become a pass-through"
        );

        // ── RETAINED: the SAME board with `controller` taking `controlled`'s turn. The
        //    control is scoped to the ACTIVE player's decisions — see
        //    `turn_control::effective_authority_for_player`, which is the authority the
        //    reach-guard below reads rather than restating. ──
        let mut controlled_state = state.clone();
        controlled_state.active_player = controlled;
        controlled_state.turn_decision_controller = Some(controller);
        assert_eq!(
            turn_control::authorized_submitter_for_player(&controlled_state, controlled),
            controller,
            "reach-guard: the control record really is in effect, so the retain below is \
             keyed to CR 724.4 and not to the fixture"
        );
        let projected = filter_state_for_viewer(&controlled_state, controller);
        assert_eq!(
            projected.decision_templates.len(),
            1,
            "CR 724.4: the controlling player sees the controlled seat's template"
        );
        assert_eq!(projected.decision_templates[0].owner, controlled);

        // And the controlled player still sees their own — the widening is additive.
        assert_eq!(
            filter_state_for_viewer(&controlled_state, controlled)
                .decision_templates
                .len(),
            1,
            "the owner never lost their own copy"
        );
    }

    /// CR 117.3d: priority yields are private preference state — a viewer sees
    /// only their own, never an opponent's.
    #[test]
    fn filters_other_players_priority_yields() {
        let mut state = GameState::new_two_player(42);
        state.add_priority_yield(
            PlayerId(0),
            crate::types::game_state::YieldTarget::AllCopies {
                card_id: CardId(9),
                trigger_description: None,
            },
        );
        state.add_priority_yield(
            PlayerId(1),
            crate::types::game_state::YieldTarget::AllCopies {
                card_id: CardId(10),
                trigger_description: None,
            },
        );

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(filtered.priority_yields.len(), 1);
        assert_eq!(filtered.priority_yields[0].player, PlayerId(0));
    }

    #[test]
    fn hidden_cards_redact_source_token_metadata() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Token Source".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&card_id).unwrap();
            obj.source_related_token_ids = vec!["secret-token-id".to_string()];
            obj.token_image_ref = Some(crate::types::card::TokenImageRef {
                scryfall_id: "secret-scryfall-id".to_string(),
                scryfall_oracle_id: Some("secret-oracle-id".to_string()),
                face_name: None,
                preset_id: "secret-preset-id".to_string(),
            });
        }

        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        let hidden = filtered.objects.get(&card_id).unwrap();

        assert_eq!(hidden.name, "Hidden Card");
        assert!(hidden.source_related_token_ids.is_empty());
        assert!(hidden.token_image_ref.is_none());
    }

    #[test]
    fn hidden_cards_redact_back_face_identity() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Front Face".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&card_id).unwrap();
            let mut back_face = snapshot_object_face(obj);
            back_face.name = "Secret Back Face".to_string();
            obj.back_face = Some(back_face);
        }

        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        let hidden = filtered.objects.get(&card_id).unwrap();

        assert_eq!(hidden.name, "Hidden Card");
        assert!(hidden.back_face.is_none());
    }

    /// CR 400.2: a non-owner's hidden-zone projection must not carry printed
    /// identity through baseline characteristics or card metadata. The owner
    /// arm proves each sentinel is present before the observer projection.
    #[test]
    fn hidden_hand_card_redacts_printed_identity_metadata_from_opponent() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Secret Printed Card".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&card_id).unwrap();
            let card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Secret Type".to_string()],
            };
            obj.base_name = "Secret Base Name".to_string();
            obj.token_rules_text = Some("Secret token rules".to_string());
            obj.spellbook = vec!["Secret Spellbook Card".to_string()];
            obj.unimplemented_mechanics = vec!["Secret mechanic".to_string()];
            obj.set_power(Some(7));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_power(Some(7));
            obj.set_copiable_base_toughness(Some(9));
            obj.set_shown_perpetual_base(Some((5, 6)));
            obj.card_types = card_types.clone();
            obj.base_card_types = card_types;
            obj.mana_cost = ManaCost::generic(7);
            obj.base_mana_cost = ManaCost::generic(7);
        }

        let owner_view = filter_state_for_viewer(&state, PlayerId(1));
        let owned = owner_view.objects.get(&card_id).unwrap();
        assert_eq!(owned.base_name, "Secret Base Name");
        assert_eq!(owned.spellbook, vec!["Secret Spellbook Card".to_string()]);
        assert_eq!(
            owned.token_rules_text.as_deref(),
            Some("Secret token rules")
        );
        assert_eq!(
            owned.unimplemented_mechanics,
            vec!["Secret mechanic".to_string()]
        );
        assert_eq!(owned.copiable_base_power(Reader::Outside), Some(7));
        assert_eq!(owned.copiable_base_toughness(Reader::Outside), Some(9));
        assert_eq!(owned.shown_perpetual_base(), Some((5, 6)));
        assert_ne!(owned.base_card_types, CardType::default());
        assert_eq!(owned.base_mana_cost, ManaCost::generic(7));

        let opponent_view = filter_state_for_viewer(&state, PlayerId(0));
        let hidden = opponent_view.objects.get(&card_id).unwrap();
        assert_eq!(hidden.name, HIDDEN_CARD_NAME);
        assert_eq!(hidden.card_id, CardId(0));
        assert_eq!(hidden.base_name, HIDDEN_CARD_NAME);
        assert!(hidden.token_rules_text.is_none());
        assert!(hidden.spellbook.is_empty());
        assert!(hidden.unimplemented_mechanics.is_empty());
        assert_eq!(hidden.power(Reader::Outside), None);
        assert_eq!(hidden.toughness(Reader::Outside), None);
        assert_eq!(hidden.copiable_base_power(Reader::Outside), None);
        assert_eq!(hidden.copiable_base_toughness(Reader::Outside), None);
        assert_eq!(hidden.perpetual_pt_bases, None);
        assert_eq!(hidden.card_types, CardType::default());
        assert_eq!(hidden.base_card_types, CardType::default());
        assert_eq!(hidden.mana_cost, ManaCost::default());
        assert_eq!(hidden.base_mana_cost, ManaCost::default());

        let serialized = serde_json::to_string(hidden).unwrap();
        for secret in [
            "Secret Printed Card",
            "Secret Base Name",
            "Secret token rules",
            "Secret Spellbook Card",
            "Secret mechanic",
            "Secret Type",
        ] {
            assert!(
                !serialized.contains(secret),
                "hidden card's serialized payload must not reveal {secret:?}"
            );
        }
    }

    /// CR 400.2: a hand is a hidden zone. `parse_warnings` is derived from the
    /// hidden face's printed text — an `IgnoredRemainder`/`SwallowedClause`
    /// payload quotes that text verbatim, and `skip_serializing_if` makes the
    /// field's mere presence a fingerprint (891 of 35,657 faces carry one).
    /// Matched pair: the owner keeps the diagnostic, the opponent gets nothing.
    /// The owner arm is the reach-guard — without it an empty-opponent
    /// assertion would pass even if the field were never populated.
    #[test]
    fn hidden_hand_card_redacts_parse_warnings_from_opponent() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Warned Card".to_string(),
            Zone::Hand,
        );
        state.objects.get_mut(&card_id).unwrap().parse_warnings = vec![
            crate::parser::oracle_ir::diagnostic::OracleDiagnostic::IgnoredRemainder {
                text: "and each opponent loses 2 life".to_string(),
                parser: "effect_chain".to_string(),
                line_index: 0,
            },
        ];

        let owner_view = filter_state_for_viewer(&state, PlayerId(1));
        let owned = owner_view.objects.get(&card_id).unwrap();
        assert_eq!(owned.name, "Warned Card");
        assert_eq!(
            owned.parse_warnings.len(),
            1,
            "reach guard: the owner must still see the diagnostic, otherwise \
             the opponent assertion below is vacuous"
        );

        let opponent_view = filter_state_for_viewer(&state, PlayerId(0));
        let hidden = opponent_view.objects.get(&card_id).unwrap();
        assert_eq!(hidden.name, "Hidden Card");
        assert!(
            hidden.parse_warnings.is_empty(),
            "opponent must not receive parse diagnostics for a hidden-zone card"
        );
        // The wire payload is the actual leak vector: assert on the serialized
        // bytes, not just the in-memory field.
        assert!(
            !serde_json::to_string(hidden)
                .unwrap()
                .contains("each opponent loses 2 life"),
            "hidden card's serialized payload must not quote its printed text"
        );
    }

    /// CR 708.9: at the end of the game, face-down permanents are revealed to
    /// all players, so an opponent's projection carries the real identity.
    #[test]
    fn game_over_reveals_face_down_permanent_to_observer() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let controller = PlayerId(0);
        let secret = create_object(
            &mut state,
            CardId(7),
            controller,
            "Secret Manifest".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&secret).unwrap().card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        };
        let mut events = Vec::new();
        manifest(&mut state, controller, &mut events).unwrap();

        let hidden = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(hidden.objects[&secret].name, "Hidden Card");

        state.waiting_for = WaitingFor::GameOver { winner: None };
        let revealed = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(revealed.objects[&secret].name, "Secret Manifest");
    }

    /// CR 708.9: face-down components are revealed at game end even when
    /// absorption leaves them outside the independent battlefield membership.
    #[test]
    fn game_over_reveals_absorbed_face_down_component_to_observer() {
        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        let root = create_object(
            &mut state,
            CardId(8),
            controller,
            "Face-up root".to_string(),
            Zone::Battlefield,
        );
        let component = create_object(
            &mut state,
            CardId(9),
            controller,
            "Secret component".to_string(),
            Zone::Stack,
        );
        let printed_face = snapshot_object_face(&state.objects[&component]);
        state.objects.get_mut(&component).unwrap().back_face = Some(printed_face);
        apply_face_down_creature_characteristics(
            state.objects.get_mut(&component).unwrap(),
            &FaceDownProfile::vanilla_2_2(),
        );
        // The stack resolver has already popped the component before this
        // production merge boundary absorbs it into the battlefield survivor.
        merge_object_onto(
            &mut state,
            component,
            root,
            MergeSide::Bottom,
            &mut Vec::new(),
        );
        assert_eq!(state.objects[&component].zone, Zone::Battlefield);
        assert!(!state.battlefield.contains(&component));
        assert!(state.objects[&root].merged_components.contains(&component));
        assert!(!state.objects[&root].face_down);

        assert!(!identity_projection_for_viewer(&state, PlayerId(1)).contains_key(&component));
        let before_game_end = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(before_game_end.objects[&component].name, "");

        state.waiting_for = WaitingFor::GameOver { winner: None };
        let revealed = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(revealed.objects[&component].name, "Secret component");
        assert!(revealed.objects[&component].back_face.is_some());
        assert!(state.objects[&component].face_down);
    }

    /// CR 708.5 + CR 708.2: a face-down permanent has no name and no abilities,
    /// and only its controller may look at the card underneath. `manifest` does
    /// not reset `parse_warnings`, so the printed face's diagnostics survive on
    /// the authoritative object and must be redacted for every other viewer —
    /// the same reason `back_face` is redacted on this path.
    #[test]
    fn face_down_permanent_redacts_parse_warnings_from_observer() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let controller = PlayerId(0);
        let secret = create_object(
            &mut state,
            CardId(7),
            controller,
            "Secret Manifest".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&secret).unwrap();
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.parse_warnings = vec![
                crate::parser::oracle_ir::diagnostic::OracleDiagnostic::IgnoredRemainder {
                    text: "and each opponent loses 2 life".to_string(),
                    parser: "effect_chain".to_string(),
                    line_index: 0,
                },
            ];
        }

        let mut events = Vec::new();
        manifest(&mut state, controller, &mut events).unwrap();
        // Reach guard: the field genuinely survives the face-down transform, so
        // the observer assertion below is not vacuous.
        assert_eq!(
            state.objects[&secret].parse_warnings.len(),
            1,
            "manifest must leave the printed face's diagnostics on the object"
        );

        let controller_view = filter_state_for_viewer(&state, controller);
        assert_eq!(
            controller_view.objects[&secret].parse_warnings.len(),
            1,
            "the controller may look at their own face-down permanent"
        );

        let observer_view = filter_state_for_viewer(&state, PlayerId(1));
        let observed = observer_view.objects.get(&secret).unwrap();
        assert_eq!(observed.name, "Hidden Card");
        assert!(
            observed.parse_warnings.is_empty(),
            "observer must not receive parse diagnostics for a face-down permanent"
        );
    }

    #[test]
    fn search_choice_is_visible_to_turn_controller() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hidden Tutor Target".to_string(),
            Zone::Library,
        );
        state.active_player = PlayerId(1);
        state.turn_decision_controller = Some(PlayerId(0));
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(1),
            library_owner: None,
            cards: vec![card_id],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        match filtered.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => assert_eq!(cards, vec![card_id]),
            other => panic!("expected SearchChoice, got {other:?}"),
        }
        assert_eq!(
            filtered.objects.get(&card_id).map(|obj| obj.name.as_str()),
            Some("Hidden Tutor Target")
        );
    }

    #[test]
    fn redacted_search_choice_preserves_ordering_hint() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hidden Ordered Target".to_string(),
            Zone::Library,
        );
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: Some(PlayerId(0)),
            cards: vec![card_id],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: crate::types::ability::SearchOrderingHint::OrderedToLibraryTop,
            split: None,
        };

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        match filtered.waiting_for {
            WaitingFor::SearchChoice {
                cards,
                ordering_hint,
                ..
            } => {
                assert_eq!(cards, vec![ObjectId(0)]);
                assert_eq!(
                    ordering_hint,
                    crate::types::ability::SearchOrderingHint::OrderedToLibraryTop
                );
            }
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn redacted_dig_choice_preserves_mode_for_private_and_public_piles() {
        use crate::types::game_state::DigChoiceMode;

        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ordered card".to_string(),
            Zone::Library,
        );
        state.waiting_for = WaitingFor::DigChoice {
            mode: DigChoiceMode::ReorderAllToLibraryTop,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            cards: vec![card],
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: false,
            selectable_cards: vec![card],
            kept_destination: Some(Zone::Library),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: crate::types::ability::DigRestOrder::Preserve,
            source_id: None,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        for revealed in [false, true] {
            if revealed {
                state.revealed_cards.insert(card);
            }
            for (viewer, expected_card) in [(PlayerId(0), card), (PlayerId(1), ObjectId(0))] {
                let filtered = filter_state_for_viewer(&state, viewer);
                let WaitingFor::DigChoice {
                    mode,
                    cards,
                    selectable_cards,
                    ..
                } = filtered.waiting_for
                else {
                    panic!("expected DigChoice");
                };
                assert_eq!(mode, DigChoiceMode::ReorderAllToLibraryTop);
                assert_eq!(cards, vec![expected_card]);
                assert_eq!(selectable_cards, cards);
            }
        }
    }

    /// CR 101.4a + CR 701.23i: In a three-player simultaneous library search,
    /// each selector sees only their own already-found cards and only the
    /// current searcher sees that search's candidates. The deferred delivery
    /// state must not leak a prior selector's library object ids to the third
    /// player while the current `SearchChoice` is correctly redacted.
    #[test]
    fn scoped_library_search_redacts_prior_selection_and_current_candidates_per_viewer() {
        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        let p2 = PlayerId(2);
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let p0_selected = create_object(
            &mut state,
            CardId(1),
            p0,
            "P0 Secret Forest".to_string(),
            Zone::Library,
        );
        let p1_candidate = create_object(
            &mut state,
            CardId(2),
            p1,
            "P1 Secret Island".to_string(),
            Zone::Library,
        );
        let source_id = ObjectId(99);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "test scoped search".to_string(),
                    description: None,
                },
                Vec::new(),
                source_id,
                p0,
            )),
            phase: crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices: Vec::new(),
                next_selection_index: 0,
                current_player: Some(p1),
                selections: vec![(
                    p0,
                    vec![ObjectIncarnationRef::from_object(
                        &state.objects[&p0_selected],
                    )],
                )],
                frozen_dispositions: Vec::new(),
                pending_reveals: Vec::new(),
            },
            after_scope: None,
        });
        state.waiting_for = WaitingFor::SearchChoice {
            player: p1,
            library_owner: None,
            cards: vec![p1_candidate],
            count: 1,
            reveal: false,
            up_to: true,
            allows_partial_find: true,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        let p0_view = filter_state_for_viewer(&state, p0);
        let p0_pending = p0_view
            .pending_scoped_library_search
            .expect("P0 view retains the deferred search state");
        let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
            selections,
            ..
        } = p0_pending.phase
        else {
            panic!("expected CollectSelections")
        };
        assert_eq!(selections[0].1[0].object_id, p0_selected);
        assert!(matches!(
            p0_view.waiting_for,
            WaitingFor::SearchChoice { cards, count: 0, .. } if cards.is_empty()
        ));

        let p1_view = filter_state_for_viewer(&state, p1);
        let p1_pending = p1_view
            .pending_scoped_library_search
            .expect("P1 view retains the deferred search state");
        let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
            selections,
            ..
        } = p1_pending.phase
        else {
            panic!("expected CollectSelections")
        };
        assert!(selections[0].1.is_empty());
        assert!(matches!(
            p1_view.waiting_for,
            WaitingFor::SearchChoice { cards, .. } if cards == vec![p1_candidate]
        ));

        let p2_view = filter_state_for_viewer(&state, p2);
        let p2_pending = p2_view
            .pending_scoped_library_search
            .expect("spectating player retains only the public pending-state shape");
        let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
            selections,
            ..
        } = p2_pending.phase
        else {
            panic!("expected CollectSelections")
        };
        assert!(selections[0].1.is_empty());
        assert!(matches!(
            p2_view.waiting_for,
            WaitingFor::SearchChoice { cards, count: 0, .. } if cards.is_empty()
        ));
    }

    #[test]
    fn scoped_shuffle_placement_projection_omits_hidden_rows_and_roundtrips() {
        use crate::types::ability::LibraryPosition;
        use crate::types::game_state::{
            ScopedLibrarySearchCompletion, ScopedLibrarySearchPhase, ScopedShufflePlacement,
        };
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        let observer = PlayerId(0);
        let p1 = PlayerId(1);
        let p2 = PlayerId(2);
        let latched_controller = PlayerId(3);
        let survivors: Vec<_> = [(p1, vec![p1, latched_controller]), (p2, vec![p2])]
            .into_iter()
            .map(|(searcher, audience)| {
                let id = create_object(
                    &mut state,
                    CardId(1),
                    searcher,
                    "Private find".into(),
                    Zone::Library,
                );
                let identity = ObjectIncarnationRef::from_object(&state.objects[&id]);
                state.active_library_searches.insert(
                    ActiveLibrarySearch::try_new(
                        searcher,
                        searcher,
                        Some(searcher),
                        audience,
                        vec![(searcher, Zone::Library, identity)],
                    )
                    .unwrap(),
                );
                (searcher, identity)
            })
            .collect();
        assert_eq!(survivors[0].1.incarnation, survivors[1].1.incarnation);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            ability: Box::new(ResolvedAbility::new(
                Effect::Shuffle {
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                ObjectId(99),
                observer,
            )),
            completion: ScopedLibrarySearchCompletion::ShuffleThenPlace {
                position: LibraryPosition::Top,
            },
            phase: ScopedLibrarySearchPhase::Delivering {
                search_keys: vec![p1, p2],
                placement: Some(ScopedShufflePlacement {
                    position: LibraryPosition::Top,
                    survivors: survivors.clone(),
                }),
            },
            after_scope: None,
        });

        for (viewer, expected) in [
            (observer, &survivors[..0]),
            (p1, &survivors[..1]),
            (latched_controller, &survivors[..1]),
            (p2, &survivors[1..]),
        ] {
            let view = filter_state_for_viewer(&state, viewer);
            let restored: GameState =
                serde_json::from_value(serde_json::to_value(&view).unwrap()).unwrap();
            for projected in [view, restored] {
                let ScopedLibrarySearchPhase::Delivering {
                    placement: Some(placement),
                    ..
                } = projected.pending_scoped_library_search.unwrap().phase
                else {
                    panic!("the viewer must retain the delivery phase");
                };
                assert_eq!(placement.survivors, expected);
            }
        }
    }

    #[test]
    fn scoped_hidden_search_uses_latched_audience_after_live_control_changes() {
        let p0 = PlayerId(0);
        let latched_controller = PlayerId(1);
        let live_controller = PlayerId(2);
        let later_searcher = PlayerId(3);
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        let p0_hidden = create_object(
            &mut state,
            CardId(10),
            p0,
            "P0 latched search card".to_string(),
            Zone::Library,
        );
        let later_candidate = create_object(
            &mut state,
            CardId(11),
            later_searcher,
            "Later APNAP search card".to_string(),
            Zone::Library,
        );
        let p0_exact = ObjectIncarnationRef::from_object(&state.objects[&p0_hidden]);
        let later_exact = ObjectIncarnationRef::from_object(&state.objects[&later_candidate]);
        state.active_library_searches.insert(
            ActiveLibrarySearch::try_new(
                p0,
                p0,
                Some(p0),
                vec![p0, latched_controller],
                vec![(p0, Zone::Library, p0_exact)],
            )
            .unwrap(),
        );
        state.active_player = p0;
        state.turn_decision_controller = Some(live_controller);
        state.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "latched scoped search test".to_string(),
                    description: None,
                },
                Vec::new(),
                ObjectId(99),
                p0,
            )),
            phase: crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices: vec![
                    PreparedScopedLibrarySearchChoice {
                        player: p0,
                        library_owner: Some(p0),
                        candidates: vec![p0_exact],
                        offered_count: Some(1),
                        announced_selection: Some(vec![p0_exact]),
                        filter: TargetFilter::Any,
                        count: 1,
                        reveal: false,
                        up_to: false,
                        allows_partial_find: false,
                        constraint: crate::types::ability::SearchSelectionConstraint::None,
                        ordering_hint: Default::default(),
                    },
                    PreparedScopedLibrarySearchChoice {
                        player: later_searcher,
                        library_owner: Some(later_searcher),
                        candidates: vec![later_exact],
                        offered_count: Some(1),
                        announced_selection: None,
                        filter: TargetFilter::Any,
                        count: 1,
                        reveal: false,
                        up_to: false,
                        allows_partial_find: false,
                        constraint: crate::types::ability::SearchSelectionConstraint::None,
                        ordering_hint: Default::default(),
                    },
                ],
                next_selection_index: 2,
                current_player: Some(later_searcher),
                selections: vec![(p0, vec![p0_exact])],
                frozen_dispositions: vec![FrozenScopedSearchFoundDisposition {
                    searcher: p0,
                    identity: p0_exact,
                    disposition: SearchFoundDisposition::Original,
                }],
                pending_reveals: Vec::new(),
            },
            after_scope: None,
        });
        state.waiting_for = WaitingFor::SearchChoice {
            player: later_searcher,
            library_owner: Some(later_searcher),
            cards: vec![later_candidate],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        for (viewer, can_see_p0_search) in [
            (p0, true),
            (latched_controller, true),
            (live_controller, false),
        ] {
            let view = filter_state_for_viewer(&state, viewer);
            let pending = view.pending_scoped_library_search.unwrap();
            let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
                prepared_choices,
                selections,
                frozen_dispositions,
                ..
            } = pending.phase
            else {
                panic!("expected CollectSelections")
            };
            let prepared = prepared_choices
                .iter()
                .find(|choice| choice.player == p0)
                .unwrap();
            if can_see_p0_search {
                assert_eq!(prepared.candidates[0].object_id, p0_hidden);
                assert_eq!(prepared.offered_count, Some(1));
                assert_eq!(
                    prepared.announced_selection.as_ref().unwrap()[0].object_id,
                    p0_hidden,
                );
                assert_eq!(selections[0].1[0].object_id, p0_hidden);
                assert_eq!(frozen_dispositions[0].identity.object_id, p0_hidden);
            } else {
                assert!(prepared.candidates.is_empty());
                assert_eq!(prepared.offered_count, Some(0));
                assert!(prepared
                    .announced_selection
                    .as_ref()
                    .is_some_and(Vec::is_empty));
                assert!(selections[0].1.is_empty());
                assert!(frozen_dispositions.is_empty());
            }
        }
    }

    #[test]
    fn public_reveal_memory_keeps_opponent_hand_card_visible() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Known Hand Card".to_string(),
            Zone::Hand,
        );
        state.public_revealed_cards.insert(card_id);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(
            filtered.objects.get(&card_id).map(|obj| obj.name.as_str()),
            Some("Known Hand Card")
        );
    }

    #[test]
    fn public_reveal_memory_does_not_expose_library_order() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Known Library Card".to_string(),
            Zone::Library,
        );
        state.public_revealed_cards.insert(card_id);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(
            filtered.objects.get(&card_id).map(|obj| obj.name.as_str()),
            Some("Hidden Card")
        );
    }

    /// Debug permission does not alter normal hidden-zone visibility. The
    /// explicit debug browser receives its separately authorized projection.
    #[test]
    fn debug_permission_keeps_all_unrevealed_library_cards_hidden() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.debug_mode = true;
        state.debug_permitted.insert(PlayerId(0));
        state.debug_permitted.insert(PlayerId(1));
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "My Library Card".to_string(),
            Zone::Library,
        );
        let opp = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Library Card".to_string(),
            Zone::Library,
        );

        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            filtered.objects.get(&own).map(|obj| obj.name.as_str()),
            Some("Hidden Card"),
            "debug permission must not make normal library objects visible"
        );
        assert_eq!(
            filtered.objects.get(&opp).map(|obj| obj.name.as_str()),
            Some("Hidden Card"),
            "opponent's library stays hidden during debug actions"
        );
    }

    /// Permission alone is not a debug capability. This prevents a stale
    /// permission set from exposing a library after debug mode is disabled.
    #[test]
    fn debug_permission_without_debug_mode_keeps_own_library_hidden() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.debug_permitted.insert(PlayerId(0));
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "My Library Card".to_string(),
            Zone::Library,
        );

        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            filtered.objects.get(&own).map(|obj| obj.name.as_str()),
            Some("Hidden Card"),
            "a stale debug permission must not reveal a library"
        );
    }

    /// Builds a two-player game with one hand card and one library card for the
    /// opponent (PlayerId(1)), returning `(state, hand_card, library_card)`.
    fn opponent_hand_and_library_state() -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let hand_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Hand Card".to_string(),
            Zone::Hand,
        );
        let library_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Library Card".to_string(),
            Zone::Library,
        );
        (state, hand_card, library_card)
    }

    /// The "show hands" disclosure restores opponent hand identities for a
    /// viewer with debug identity access, and only hands: libraries stay hidden.
    #[test]
    fn debug_hand_disclosure_reveals_opponent_hand_only() {
        // Debug grants as the WASM bridge seeds them (`initialize_debug_permissions`):
        // a sandbox game grants every seat; a local non-sandbox game grants only
        // the local seat.
        let grants: [&[PlayerId]; 2] = [&[PlayerId(0), PlayerId(1)], &[PlayerId(0)]];
        for grant in grants {
            let (mut state, hand_card, library_card) = opponent_hand_and_library_state();
            state.debug_mode = true;
            state.debug_permitted.extend(grant.iter().copied());

            let filtered = filter_state_for_viewer_with_hand_disclosure(
                &state,
                PlayerId(0),
                HandDisclosure::DebugRevealAll,
            );

            let revealed = &filtered.objects[&hand_card];
            assert_eq!(revealed.name, "Opponent Hand Card", "grant={grant:?}");
            assert!(revealed.display_visible_to_viewer);
            assert!(filtered.players[1].hand.contains(&hand_card));
            assert_eq!(filtered.objects[&library_card].name, HIDDEN_CARD_NAME);
            assert!(!filtered.objects[&library_card].display_visible_to_viewer);
        }
    }

    /// Without explicit debug identity access, or without asking for it, the
    /// disclosure is the ordinary CR 400.2 projection: the hand stays hidden.
    #[test]
    fn debug_hand_disclosure_requires_request_and_debug_identity_access() {
        // (debug_mode, viewer explicitly permitted, disclosure requested)
        let cases = [
            (true, true, HandDisclosure::Rules),
            // A non-sandbox multiplayer game: debug mode with an unrestricted
            // (empty) permission set is not an explicit identity grant.
            (true, false, HandDisclosure::DebugRevealAll),
            (false, true, HandDisclosure::DebugRevealAll),
        ];
        for (debug_mode, permitted, disclosure) in cases {
            let (mut state, hand_card, _) = opponent_hand_and_library_state();
            state.debug_mode = debug_mode;
            if permitted {
                state.debug_permitted.insert(PlayerId(0));
            }

            let filtered =
                filter_state_for_viewer_with_hand_disclosure(&state, PlayerId(0), disclosure);

            assert_eq!(
                filtered.objects[&hand_card].name, HIDDEN_CARD_NAME,
                "debug_mode={debug_mode} permitted={permitted} disclosure={disclosure:?}"
            );
            assert!(!filtered.objects[&hand_card].display_visible_to_viewer);
            assert_eq!(
                serde_json::to_value(&filtered).expect("projection serializes"),
                serde_json::to_value(filter_state_for_viewer(&state, PlayerId(0)))
                    .expect("projection serializes"),
                "an unauthorized or unrequested disclosure is the rules projection"
            );
        }
    }

    #[test]
    fn scry_choice_is_visible_to_its_player_but_not_an_opponent() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Scryed Card".to_string(),
            Zone::Library,
        );
        state.waiting_for = WaitingFor::ScryChoice {
            player: PlayerId(0),
            cards: vec![card],
        };

        let searcher_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            searcher_view
                .objects
                .get(&card)
                .map(|obj| obj.name.as_str()),
            Some("Scryed Card")
        );

        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(
            opponent_view
                .objects
                .get(&card)
                .map(|obj| obj.name.as_str()),
            Some("Hidden Card")
        );
        assert!(matches!(
            opponent_view.waiting_for,
            WaitingFor::ScryChoice { cards, .. } if cards == vec![ObjectId(0)]
        ));
    }

    #[test]
    fn dig_bottom_order_ids_are_redacted_for_an_opponent() {
        let mut state = GameState::new_two_player(42);
        let cards: Vec<ObjectId> = (1..=2)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(i),
                    PlayerId(0),
                    format!("Looked {i}"),
                    Zone::Library,
                )
            })
            .collect();
        state.waiting_for = WaitingFor::DigBottomOrder {
            player: PlayerId(0),
            source_id: ObjectId(99),
            cards: cards.clone(),
        };

        let own_view = filter_state_for_viewer(&state, PlayerId(0));
        assert!(matches!(
            own_view.waiting_for,
            WaitingFor::DigBottomOrder { cards: ref c, .. } if *c == cards
        ));
        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        assert!(matches!(
            opponent_view.waiting_for,
            WaitingFor::DigBottomOrder { cards: ref c, .. } if *c == vec![ObjectId(0); 2]
        ));
    }

    /// CR 400.2 + CR 701.20e: a dig keep's budget is printed on the card, so a
    /// viewer without private access still sees it on both rebuilt prompts —
    /// the private pile (full pile, public count) and the pile revealed to
    /// every seat (eligibility lengths kept) — while every card identity is
    /// blanked.
    #[test]
    fn dig_budget_survives_both_non_chooser_rebuilds() {
        let opponent_prompt = |reveal: bool| {
            let (mut state, source) = main_phase_state();
            for mana_value in [1, 3, 2] {
                library_card(
                    &mut state,
                    ManaCost::generic(mana_value),
                    CoreType::Artifact,
                );
            }
            for _ in 0..2 {
                library_card(&mut state, ManaCost::zero(), CoreType::Land);
            }
            let mut effect = budget_dig(Some(budget_le_4()));
            let Effect::Dig {
                filter,
                reveal: dig_reveal,
                ..
            } = &mut effect
            else {
                unreachable!("budget_dig builds a Dig");
            };
            // Ao's "nonland permanent cards": three of the five looked-at cards.
            *filter = TargetFilter::Typed(
                TypedFilter::permanent().with_type(TypeFilter::Non(Box::new(TypeFilter::Land))),
            );
            *dig_reveal = reveal;
            resolve_dig(&mut state, source, effect);
            filter_state_for_viewer(&state, P1).waiting_for
        };

        let WaitingFor::DigChoice {
            cards,
            selectable_cards,
            keep_count,
            constraint,
            ..
        } = opponent_prompt(false)
        else {
            panic!("expected the opponent's DigChoice projection");
        };
        assert_eq!((cards.len(), selectable_cards.len(), keep_count), (5, 5, 5));
        assert!(cards
            .iter()
            .chain(&selectable_cards)
            .all(|id| *id == ObjectId(0)));
        assert_eq!(constraint, Some(budget_le_4()), "private pile");

        let WaitingFor::DigChoice {
            cards,
            selectable_cards,
            keep_count,
            constraint,
            ..
        } = opponent_prompt(true)
        else {
            panic!("expected the opponent's DigChoice projection");
        };
        assert_eq!((cards.len(), selectable_cards.len(), keep_count), (5, 3, 3));
        assert!(cards
            .iter()
            .chain(&selectable_cards)
            .all(|id| *id == ObjectId(0)));
        assert_eq!(
            constraint,
            Some(budget_le_4()),
            "pile revealed to every seat"
        );
    }

    /// CR 701.25a: surveil is "look at the top N cards of your library" — the
    /// surveilling player must see those identities while the prompt is open,
    /// and no one else may. Regression guard for the surveil prompt rendering
    /// "Hidden Card" to its own player: `visibility.rs` redacts every library
    /// object and un-redacts through a named allowlist, and `SurveilChoice` was
    /// missing from it (`scry_visible` had the identical exemption).
    #[test]
    fn surveil_choice_is_visible_to_its_player_but_not_an_opponent() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Surveiled Card".to_string(),
            Zone::Library,
        );
        state.waiting_for = WaitingFor::SurveilChoice {
            player: PlayerId(0),
            cards: vec![card],
        };

        let surveiler_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            surveiler_view
                .objects
                .get(&card)
                .map(|obj| obj.name.as_str()),
            Some("Surveiled Card")
        );
        assert!(
            surveiler_view.objects[&card].display_visible_to_viewer,
            "the client renders the surveil prompt from display_visible_to_viewer"
        );

        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(
            opponent_view
                .objects
                .get(&card)
                .map(|obj| obj.name.as_str()),
            Some("Hidden Card")
        );
        assert!(matches!(
            opponent_view.waiting_for,
            WaitingFor::SurveilChoice { cards, .. } if cards == vec![ObjectId(0)]
        ));
    }

    #[test]
    fn durable_product_knowledge_survives_reveal_cleanup_for_its_viewer_only() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card = create_object(
            &mut state,
            CardId(900),
            PlayerId(1),
            "Known Hand Card".to_string(),
            Zone::Hand,
        );
        state.remember_card_identities([PlayerId(0)], &[card]);
        state.advance_library_knowledge_epoch(PlayerId(1));
        assert_eq!(state.library_knowledge_boundary_generation(PlayerId(1)), 1);

        let viewer = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(viewer.objects[&card].name, "Known Hand Card");
        assert!(viewer.objects[&card].display_visible_to_viewer);
        assert!(viewer.product_knowledge_state.facts.is_empty());
        assert!(viewer.product_knowledge_state.library_epochs.is_empty());
        assert!(viewer
            .product_knowledge_state
            .action_library_knowledge_generations
            .is_empty());
        state.clear_completed_hidden_search_audiences();
        assert_eq!(state.library_knowledge_boundary_generation(PlayerId(1)), 0);
        let wire = serde_json::to_value(&viewer).expect("viewer state serializes");
        assert_eq!(
            wire["objects"][card.0.to_string()]["display_visible_to_viewer"],
            true,
            "the engine sends display visibility on the object itself"
        );
        assert!(
            wire.get("viewer_known_card_ids").is_none(),
            "the legacy visibility side-channel is not sent to clients"
        );

        let other = filter_state_for_viewer(&state, PlayerId(2));
        assert_eq!(other.objects[&card].name, HIDDEN_CARD_NAME);
        assert!(!other.objects[&card].display_visible_to_viewer);
    }

    #[test]
    fn library_product_knowledge_expires_on_reorder_without_erasing_hand_knowledge() {
        let mut state = GameState::new_two_player(42);
        let library = create_object(
            &mut state,
            CardId(901),
            PlayerId(1),
            "Known Library Card".to_string(),
            Zone::Library,
        );
        let hand = create_object(
            &mut state,
            CardId(902),
            PlayerId(1),
            "Known Hand Card".to_string(),
            Zone::Hand,
        );
        state.remember_card_identities([PlayerId(0)], &[library, hand]);
        crate::game::zones::reorder_within_library(&mut state, PlayerId(1), &[library], None);

        assert!(!state.viewer_knows_card_identity(PlayerId(0), library));
        assert!(state.viewer_knows_card_identity(PlayerId(0), hand));

        let viewer = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(viewer.objects[&library].name, HIDDEN_CARD_NAME);
        assert_eq!(viewer.objects[&hand].name, "Known Hand Card");
    }

    #[test]
    fn expired_library_knowledge_is_canonical_after_reorder() {
        let mut state = GameState::new_two_player(42);
        let library = create_object(
            &mut state,
            CardId(903),
            PlayerId(1),
            "Known Library Card".to_string(),
            Zone::Library,
        );
        let baseline = state.clone();

        state.remember_card_identities([PlayerId(0)], &[library]);
        crate::game::zones::reorder_within_library(&mut state, PlayerId(1), &[library], Some(0));

        assert_ne!(
            state, baseline,
            "the live action boundary generation must remain available to privacy filtering"
        );
        assert_eq!(
            state
                .product_knowledge_state
                .action_library_knowledge_generations,
            vec![0, 1]
        );
        assert_eq!(
            state.normalize_for_loop(),
            baseline.normalize_for_loop(),
            "loop snapshots must ignore action-scoped privacy provenance after the action"
        );
    }

    /// CR 400.7 + CR 122.2: A card that was publicly revealed in hand (e.g.
    /// by Duress, Telepathy, Coercion) and is then shuffled back into its
    /// owner's library becomes a new object. If that card is later drawn
    /// again, the persistent reveal memory must NOT leak into the new
    /// hand-zone object — opponents should not retroactively know the
    /// freshly drawn card's identity. This drives the reveal clear in
    /// `zone_exit_bookkeeping` (zones.rs) through real `move_to_zone`
    /// calls, not a shape assertion on the HashSet directly.
    #[test]
    fn public_reveal_memory_clears_when_card_changes_zones() {
        use crate::game::zones::move_to_zone;
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Duressed Card".to_string(),
            Zone::Hand,
        );
        state.public_revealed_cards.insert(card_id);
        state.remember_card_identities([PlayerId(0), PlayerId(1)], &[card_id]);

        // While in hand, the opponent (PlayerId(0)) sees it by name.
        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            filtered.objects.get(&card_id).map(|obj| obj.name.as_str()),
            Some("Duressed Card"),
            "reveal memory should show the card while it is in hand"
        );

        // Hand → Library: the reveal memory must be dropped at the zone
        // boundary. The library-zone gate in `is_visible_revealed_card`
        // would otherwise hide it incidentally — we check the underlying
        // set so the test would have caught the original bug.
        let mut events = Vec::new();
        move_to_zone(&mut state, card_id, Zone::Library, &mut events);
        assert!(
            !state.public_revealed_cards.contains(&card_id),
            "public_revealed_cards must be cleared on zone change (CR 400.7)"
        );
        assert!(state.product_knowledge_state.facts.is_empty());

        // Library → Hand (draw the same storage id back). Without the fix,
        // the persistent flag would resurface visibility for the opponent.
        move_to_zone(&mut state, card_id, Zone::Hand, &mut events);
        let filtered = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            filtered.objects.get(&card_id).map(|obj| obj.name.as_str()),
            Some("Hidden Card"),
            "re-drawn card must not inherit prior reveal state — it is a new object per CR 400.7"
        );
    }

    /// CR 701.20a: a PUBLIC reveal survives a move into a hand. "To reveal a
    /// card, show that card to all players" — once they have been shown it,
    /// putting it into a hand does not unshow it, so the opponent must still
    /// identify the card (Malevolent Rumble, Narset, Parter of Veils: "reveal …
    /// and put it into your hand"). CR 401.2: the same card moving into a
    /// LIBRARY retires the reveal, because library order is not public — the
    /// neighbouring `public_reveal_memory_clears_when_card_changes_zones` test
    /// owns that half.
    ///
    /// Revert probe: retire the public reveal on every destination (the pre-fix
    /// behavior) ⇒ the hand assertion below FAILS.
    #[test]
    fn public_reveal_memory_survives_a_move_into_a_hand() {
        let mut state = GameState::new_two_player(42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Rumbled Card".to_string(),
            Zone::Library,
        );
        // The momentary reveal window a reveal-dig opens (CR 701.20a), plus the
        // durable publication the `CardsRevealed` event boundary records — the
        // same pair a `Dig { reveal: true }` produces.
        state.revealed_cards.insert(card_id);
        state
            .resolve_and_apply_information(
                &[card_id],
                ResolvedInformationAudience::Public,
                ResolvedInformationLifetime::UntilZoneChange,
                ResolvedInformationEdit::Reveal,
            )
            .expect("a live library occurrence is published")
            .expect("the reveal is journaled");
        assert_eq!(
            filter_state_for_viewer(&state, PlayerId(1)).objects[&card_id].name,
            "Rumbled Card",
            "the reveal is public while the card sits in the library"
        );

        let mut events = Vec::new();
        move_to_zone(&mut state, card_id, Zone::Hand, &mut events);
        assert!(
            state.public_revealed_cards.contains(&card_id),
            "CR 701.20a: a public reveal must survive a move into a hand"
        );
        assert_eq!(
            filter_state_for_viewer(&state, PlayerId(1)).objects[&card_id].name,
            "Rumbled Card",
            "the opponent must still identify the revealed card now that it is a hand card"
        );

        // CR 401.2: a library destination is the one hidden zone that retires
        // the publication, so the identity never resurfaces later.
        move_to_zone(&mut state, card_id, Zone::Library, &mut events);
        assert!(
            !state.public_revealed_cards.contains(&card_id),
            "a move into a library must retire the public reveal"
        );
        assert_eq!(
            filter_state_for_viewer(&state, PlayerId(1)).objects[&card_id].name,
            "Hidden Card",
            "a card put back into a library is hidden again"
        );
    }

    /// Unit 2, site #21 (multi-authority): `viewer_may_look_at_face_down` gates ONLY
    /// its battlefield `MayLookAtFaceDown` scan behind the O(1) presence index (wrap,
    /// not early-return), and falls through UNCHANGED to the duration-bound
    /// `transient_continuous_effects` authority the index does not track. Three cases:
    /// (a) a TCE grant with the index PRECISE-absent still permits the look — proving
    /// the wrap did not early-`return false` and suppress the TCE (revert-failing);
    /// (b) neither authority => no look; (c) a battlefield static (index present) falls
    /// through and permits the look.
    #[test]
    fn face_down_look_tce_survives_precise_battlefield_gate() {
        use crate::types::ability::{
            ContinuousModification, ControllerRef, Duration, StaticDefinition, TargetFilter,
            TypedFilter,
        };
        use crate::types::statics::{StaticMode, StaticModeKind};

        // Viewer P0; face-down creature controlled by opponent P1.
        let mut state = GameState::new_two_player(42);
        let face_down = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Face Down".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&face_down).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.face_down = true;
        }
        // Viewer P0 can see only their own private information.
        let can_view = |p: PlayerId| p == PlayerId(0);
        let opp_creature =
            || TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::Opponent));

        // (b) Neither authority present, index precise => no look.
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            !crate::game::functioning_abilities::static_kind_present(
                &state,
                StaticModeKind::MayLookAtFaceDown
            ),
            "precondition: no battlefield MayLookAtFaceDown static"
        );
        assert!(
            !viewer_may_look_at_face_down(&state, face_down, &can_view),
            "no authority => the viewer may not look"
        );

        // (a) TCE grant (controller P0) with the battlefield index still absent.
        state.add_transient_continuous_effect(
            ObjectId(999),
            PlayerId(0),
            Duration::UntilEndOfTurn,
            opp_creature(),
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::MayLookAtFaceDown,
            }],
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            !crate::game::functioning_abilities::static_kind_present(
                &state,
                StaticModeKind::MayLookAtFaceDown
            ),
            "the TCE authority must NOT flip the battlefield-static presence index"
        );
        assert!(
            viewer_may_look_at_face_down(&state, face_down, &can_view),
            "TCE-granted look must survive the battlefield-static gate (revert-failing)"
        );

        // (c) Battlefield static (index present) — presence-positive fall-through.
        let mut state = GameState::new_two_player(42);
        let face_down = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Face Down".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&face_down).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.face_down = true;
        }
        let looker = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Found Footage".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&looker)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::MayLookAtFaceDown).affected(opp_creature()));
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            viewer_may_look_at_face_down(&state, face_down, &can_view),
            "a battlefield MayLookAtFaceDown static permits the look on fall-through"
        );
    }

    #[test]
    fn filtered_state_hides_pending_begin_game_queue() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Opening Hand Card".to_string(),
            Zone::Hand,
        );
        state
            .pending_begin_game_abilities
            .push(PendingBeginGameAbility {
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Hidden Begin Game Ability".to_string(),
                        description: None,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                )),
            });
        state.resolving_begin_game_abilities = true;

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        assert!(filtered.pending_begin_game_abilities.is_empty());
        assert!(!filtered.resolving_begin_game_abilities);
        assert_eq!(state.pending_begin_game_abilities.len(), 1);
        assert!(state.resolving_begin_game_abilities);
    }

    #[test]
    fn search_choice_is_hidden_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hidden Tutor Target".to_string(),
            Zone::Library,
        );
        state.active_player = PlayerId(1);
        state.turn_decision_controller = Some(PlayerId(0));
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(1),
            library_owner: None,
            cards: vec![card_id],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        let filtered = filter_state_for_viewer(&state, PlayerId(2));

        match filtered.waiting_for {
            WaitingFor::SearchChoice { cards, .. } => assert_eq!(cards, vec![ObjectId(0)]),
            other => panic!("expected SearchChoice, got {other:?}"),
        }
    }

    #[test]
    fn opponent_commander_in_command_zone_remains_visible() {
        let mut state = GameState::new(FormatConfig::commander(), 2, 42);
        let commander_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Commander".to_string(),
            Zone::Command,
        );
        state.objects.get_mut(&commander_id).unwrap().is_commander = true;

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(filtered.command_zone, im::vector![commander_id]);
        let commander = filtered.objects.get(&commander_id).unwrap();
        assert_eq!(commander.name, "Opponent Commander");
        assert!(!commander.face_down);
        assert_eq!(commander.zone, Zone::Command);
        assert!(commander.is_commander);
    }

    #[test]
    fn supplementary_deck_cards_are_hidden_from_all_viewers() {
        let mut state = GameState::new_two_player(42);
        let plane_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Secret Plane".to_string(),
            Zone::Command,
        );
        state
            .objects
            .get_mut(&plane_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Plane);
        state.planar_deck.push_back(plane_id);

        let scheme_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Secret Scheme".to_string(),
            Zone::Command,
        );
        state
            .objects
            .get_mut(&scheme_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Scheme);
        state.scheme_deck.push_back(scheme_id);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(
            filtered.objects.get(&plane_id).map(|obj| obj.name.as_str()),
            Some("Hidden Card")
        );
        assert_eq!(
            filtered
                .objects
                .get(&scheme_id)
                .map(|obj| obj.name.as_str()),
            Some("Hidden Card")
        );
        assert_eq!(filtered.planar_deck, im::vector![plane_id]);
        assert_eq!(filtered.scheme_deck, im::vector![scheme_id]);
    }

    #[test]
    fn boss_pile_cards_are_hidden_from_all_viewers() {
        let mut state = GameState::new_two_player(42);
        let boss_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Secret Boss".to_string(),
            Zone::Command,
        );
        state.objects.get_mut(&boss_id).unwrap().face_down = true;
        state.boss_deck.push_back(boss_id);

        for viewer in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert_eq!(
                filtered.objects.get(&boss_id).map(|obj| obj.name.as_str()),
                Some("Hidden Card"),
                "boss pile identity hidden from {viewer:?}"
            );
            assert_eq!(filtered.boss_deck, im::vector![boss_id]);
        }
    }

    /// CR 400.2 makes the command zone public "except for those cards that some rule or
    /// effect specifically allow to be face down". No rule states outright that an
    /// Attraction deck is face down; three ENTAIL it. CR 701.51b opens one by turning the
    /// card face up, which presupposes it was not. CR 718.6a contrasts the junkyard as "a
    /// single face-up pile separate from any player's Attraction deck". CR 730.5a turns a
    /// supplementary-deck card face down — at subgame cleanup only, reaching Attraction
    /// decks because CR 718.2 + CR 100.2d make one a supplementary deck. Deck members are
    /// therefore hidden until revealed, mirroring the library. The paired revealed card is
    /// the discriminator: only the `revealed_cards` exclusion separates the two, so a
    /// projection that dropped the Attraction collection reddens the first assertion while
    /// a projection that hid the whole collection reddens the second.
    #[test]
    fn attraction_deck_cards_are_hidden_unless_revealed() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Costume Shop".to_string(),
            Zone::Command,
        );
        let revealed = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Balloon Stand".to_string(),
            Zone::Command,
        );
        state.players[0].attraction_deck.push_back(hidden);
        state.players[0].attraction_deck.push_back(revealed);
        state.revealed_cards.insert(revealed);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(
            filtered.objects.get(&hidden).map(|obj| obj.name.as_str()),
            Some(HIDDEN_CARD_NAME),
            "the owner's own unrevealed Attraction card is redacted for every viewer"
        );
        assert_eq!(
            filtered.objects.get(&revealed).map(|obj| obj.name.as_str()),
            Some("Balloon Stand"),
            "CR 701.20a: a revealed Attraction card keeps its identity"
        );
    }

    /// Contraptions are an Unstable mechanic the Comprehensive Rules expressly exclude
    /// (CR 701.45a), so the engine models the deck on the Attraction deck's hidden-order
    /// shape rather than under a rule. The row pins that modelling decision the same way:
    /// unrevealed member redacted, revealed member intact.
    #[test]
    fn contraption_deck_cards_are_hidden_unless_revealed() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hard Hat Area".to_string(),
            Zone::Command,
        );
        let revealed = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bee-Bee Gun".to_string(),
            Zone::Command,
        );
        state.players[0].contraption_deck.push_back(hidden);
        state.players[0].contraption_deck.push_back(revealed);
        state.revealed_cards.insert(revealed);

        let filtered = filter_state_for_viewer(&state, PlayerId(0));

        assert_eq!(
            filtered.objects.get(&hidden).map(|obj| obj.name.as_str()),
            Some(HIDDEN_CARD_NAME),
            "the owner's own unrevealed Contraption card is redacted for every viewer"
        );
        assert_eq!(
            filtered.objects.get(&revealed).map(|obj| obj.name.as_str()),
            Some("Bee-Bee Gun"),
            "a revealed Contraption card keeps its identity"
        );
    }

    // CR 601.2 + CR 400.2: A spell being cast is on the stack and is public information —
    // opponents see the caster, the spell, chosen targets, and mana payment progress
    // as it happens (the MTGA "Opponent is casting X" experience). The tests below guard
    // against regression of the pre-correction behavior that cleared `pending_cast` for
    // non-caster viewers, which was both rules-incorrect and inconsistent with the
    // inline `pending_cast` fields on `WaitingFor::{ChooseXValue, TargetSelection,
    // ModeChoice, ...}` that always leaked through unfiltered.

    #[test]
    fn pending_cast_remains_visible_to_non_caster_during_mana_payment() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };
        state.pending_cast = Some(dummy_pending_cast(ObjectId(10), CardId(1), PlayerId(0)));

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        assert!(
            filtered.pending_cast.is_some(),
            "non-caster must see opponent's pending cast during ManaPayment (CR 601.2 + CR 400.2)"
        );
        let pc = filtered.pending_cast.as_ref().unwrap();
        assert_eq!(pc.object_id, ObjectId(10));
        assert_eq!(pc.card_id, CardId(1));
    }

    #[test]
    fn pending_cast_remains_visible_to_non_caster_during_choose_x_value() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        let pending = dummy_pending_cast(ObjectId(20), CardId(2), PlayerId(0));
        state.waiting_for = WaitingFor::ChooseXValue {
            player: PlayerId(0),
            min: 0,
            max: 5,
            pending_cast: pending.clone(),
            convoke_mode: None,
            x_cost_previews: vec![],
        };
        state.pending_cast = Some(pending);

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        assert!(
            filtered.pending_cast.is_some(),
            "non-caster must see opponent's pending cast during ChooseXValue (CR 601.2 + CR 400.2)"
        );
    }

    #[test]
    fn pending_cast_remains_visible_to_non_caster_during_target_selection() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        let pending = dummy_pending_cast(ObjectId(30), CardId(3), PlayerId(0));
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast: pending.clone(),
            target_slots: vec![],
            mode_labels: Vec::new(),
            selection: Default::default(),
        };
        state.pending_cast = Some(pending);

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        assert!(
            filtered.pending_cast.is_some(),
            "non-caster must see opponent's pending cast during TargetSelection (CR 601.2 + CR 400.2)"
        );
    }

    #[test]
    fn pending_cast_remains_visible_to_non_caster_during_mode_choice() {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        let pending = dummy_pending_cast(ObjectId(40), CardId(4), PlayerId(0));
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: crate::types::ability::ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 2,
                ..Default::default()
            },
            pending_cast: pending.clone(),
            unavailable_modes: vec![],
        };
        state.pending_cast = Some(pending);

        let filtered = filter_state_for_viewer(&state, PlayerId(1));

        assert!(
            filtered.pending_cast.is_some(),
            "non-caster must see opponent's pending cast during ModeChoice (CR 601.2 + CR 400.2)"
        );
    }

    /// CR 400.2: hand is a hidden zone. The eligible-cards list for an
    /// exile-from-hand cost reveals "blue cards in caster's hand − 1" to
    /// opponents and must be redacted, while the caster's own view is
    /// preserved.
    #[test]
    fn exile_from_hand_for_cost_is_hidden_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Blue Pitch Card".to_string(),
            Zone::Hand,
        );
        let pending = dummy_pending_cast(ObjectId(50), CardId(99), PlayerId(1));
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(1),
            kind: PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Hand,
            },
            choices: vec![card_id],
            count: 1,
            min_count: 0,
            resume: CostResume::Spell { spell: pending },
        };

        // Caster sees the real ID.
        let filtered_self = filter_state_for_viewer(&state, PlayerId(1));
        match filtered_self.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone { zone },
                choices: cards,
                count,
                player,
                ..
            } => {
                assert_eq!(zone, ExileCostSourceZone::Hand);
                assert_eq!(cards, vec![card_id]);
                assert_eq!(count, 1);
                assert_eq!(player, PlayerId(1));
            }
            other => panic!("expected PayCost ExileFromZone, got {other:?}"),
        }

        // Opponent sees a placeholder, but `count` and `resume` survive.
        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        match filtered_opp.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone { zone },
                choices: cards,
                count,
                player,
                resume:
                    CostResume::Spell {
                        spell: pending_cast,
                    },
                ..
            } => {
                assert_eq!(zone, ExileCostSourceZone::Hand);
                assert_eq!(cards, vec![ObjectId(0)]);
                assert_eq!(count, 1);
                assert_eq!(player, PlayerId(1));
                assert_eq!(pending_cast.object_id, ObjectId(50));
            }
            other => panic!("expected PayCost ExileFromZone, got {other:?}"),
        }
    }

    #[test]
    fn exile_for_mana_ability_from_hand_is_hidden_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Hidden mana cost card".to_string(),
            Zone::Hand,
        );
        let other_card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Other hidden mana cost card".to_string(),
            Zone::Hand,
        );
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(1),
            kind: PayCostKind::ExileFromManaZone { zone: Zone::Hand },
            choices: vec![card_id, other_card_id],
            count: 1,
            min_count: 0,
            resume: CostResume::ManaAbility {
                mana_ability: dummy_pending_mana_ability(PlayerId(1), ObjectId(50)),
            },
        };

        let filtered_self = filter_state_for_viewer(&state, PlayerId(1));
        match filtered_self.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromManaZone { zone },
                choices: cards,
                count,
                ..
            } => {
                assert_eq!(zone, Zone::Hand);
                assert_eq!(cards, vec![card_id, other_card_id]);
                assert_eq!(count, 1);
            }
            other => panic!("expected PayCost ExileFromManaZone, got {other:?}"),
        }

        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        match filtered_opp.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromManaZone { zone },
                choices: cards,
                count,
                ..
            } => {
                assert_eq!(zone, Zone::Hand);
                assert_eq!(cards, vec![ObjectId(0)]);
                assert_eq!(count, 1);
            }
            other => panic!("expected PayCost ExileFromManaZone, got {other:?}"),
        }
    }

    #[test]
    fn behold_for_cost_hides_matching_hand_choices_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let public_choice = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Public Dragon".to_string(),
            Zone::Battlefield,
        );
        let private_choice = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Hidden Dragon".to_string(),
            Zone::Hand,
        );
        let pending = dummy_pending_cast(ObjectId(51), CardId(99), PlayerId(1));
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(1),
            kind: PayCostKind::Behold {
                action: BeholdCostAction::ChooseOrReveal,
            },
            choices: vec![public_choice, private_choice],
            count: 1,
            min_count: 0,
            resume: CostResume::Spell { spell: pending },
        };

        let filtered_self = filter_state_for_viewer(&state, PlayerId(1));
        match filtered_self.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::Behold { .. },
                choices,
                count,
                ..
            } => {
                assert_eq!(choices, vec![public_choice, private_choice]);
                assert_eq!(count, 1);
            }
            other => panic!("expected PayCost Behold, got {other:?}"),
        }

        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        match filtered_opp.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::Behold { .. },
                choices,
                count,
                resume:
                    CostResume::Spell {
                        spell: pending_cast,
                    },
                ..
            } => {
                assert_eq!(choices, vec![public_choice]);
                assert_eq!(count, 1);
                assert_eq!(pending_cast.object_id, ObjectId(51));
            }
            other => panic!("expected PayCost Behold, got {other:?}"),
        }
    }

    /// Issue #1518 (Pithing Needle): a permanent's chosen card name is public
    /// information (CR 400.2) and MUST remain visible to opponents after the
    /// per-viewer redaction. `filter_state_for_viewer` only redacts cards in
    /// hidden zones; a face-up battlefield permanent keeps its
    /// `chosen_attributes` for every viewer, so the opponent can see which name
    /// was chosen.
    #[test]
    fn chosen_card_name_on_battlefield_permanent_is_visible_to_opponents() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let needle = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pithing Needle".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&needle)
            .unwrap()
            .chosen_attributes
            .push(crate::types::ability::ChosenAttribute::CardName(
                "Goblin Guide".to_string(),
            ));

        // The opponent (PlayerId(1)) must still see the chosen name.
        let filtered = filter_state_for_viewer(&state, PlayerId(1));
        let seen = &filtered.objects[&needle].chosen_attributes;
        assert!(
            seen.iter().any(|a| matches!(
                a,
                crate::types::ability::ChosenAttribute::CardName(name) if name == "Goblin Guide"
            )),
            "opponent must see the chosen card name on a battlefield permanent, got {seen:?}"
        );
    }

    /// CR 402.3: a permanent that chose a color and returned to its owner's hand
    /// is an ordinary hidden card to the opponent; the record of a linked choice
    /// must not mark it. No view carries the record, on the battlefield either:
    /// there the color is public in `chosen_attributes`.
    #[test]
    fn hidden_card_omits_the_linked_color() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let mare = scenario
            .add_creature_to_hand_from_oracle(
                P0,
                "Diamond Mare",
                1,
                3,
                "As this creature enters, choose a color.\n\
                 Whenever you cast a spell of the chosen color, you gain 1 life.",
            )
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Unsummon",
                true,
                "Return target creature to its owner's hand.",
            )
            .id();
        let mut runner = scenario.build();
        runner.cast(mare).resolve();
        runner
            .act(GameAction::ChooseOption {
                choice: "Red".to_string(),
            })
            .expect("choose the color");
        runner.advance_until_stack_empty();
        let opponent_sees_the_key = |state: &GameState| {
            serde_json::to_value(&filter_state_for_viewer(state, P1).objects[&mare])
                .expect("the projected object serializes")
                .get("linked_color")
                .is_some()
        };
        let on_battlefield = (
            runner.state().objects[&mare].zone,
            opponent_sees_the_key(runner.state()),
        );
        runner.cast(unsummon).target_object(mare).resolve();
        let in_hand = (
            runner.state().objects[&mare].zone,
            opponent_sees_the_key(runner.state()),
        );
        assert_eq!(
            [on_battlefield, in_hand],
            [(Zone::Battlefield, false), (Zone::Hand, false)]
        );
    }

    /// CR 607.2d: `GameObject::linked_color` is engine bookkeeping. Every way a
    /// state reaches a person is a view and omits it at any depth; every way the
    /// engine hands a state to itself (saves, AI workers) keeps it.
    ///
    /// A new way to send a state belongs in one of the two lists below; a new
    /// field that holds a whole `GameObject` belongs in the states they send.
    #[test]
    fn no_view_carries_the_linked_color() {
        use crate::game::derived_views::ClientGameStateRef;
        use crate::types::game_state::{
            EnteringAuraAuthority, LiminalEntrant, LiminalEntry, LiminalEntryKind,
            PendingRepeatIteration, PersistedGameState, StagedSpellCopy, TokenProjection,
            TrustedGameStateEnvelope,
        };
        use crate::types::resolved_commands::ResolvedCopyCreationCommand;
        use serde_json::{to_value, Value};

        fn count(value: &Value) -> usize {
            match value {
                Value::Object(fields) => fields
                    .iter()
                    .map(|(key, child)| usize::from(key == "linked_color") + count(child))
                    .sum(),
                Value::Array(items) => items.iter().map(count).sum(),
                _ => 0,
            }
        }

        let mut scenario = GameScenario::new();
        let mare = scenario.add_vanilla(P0, 1, 3);
        let bear = scenario.add_vanilla(P1, 2, 2);
        let own_card = scenario
            .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
            .id();
        let hidden_card = scenario
            .add_creature_to_hand(P1, "Runeclaw Bear", 2, 2)
            .id();
        let aura = scenario
            .add_enchantment_from_oracle(
                P0,
                "Pacifism",
                "Enchant creature\nEnchanted creature can't attack or block.",
            )
            .with_subtypes(vec!["Aura"])
            .id();
        let mut state = scenario.build().state().clone();
        state.debug_mode = true;
        state.debug_permitted.insert(P0);
        let set = state.objects[&mare].characteristic_set();
        state.objects.get_mut(&mare).unwrap().linked_color = LinkedColor::Chosen {
            color: crate::types::mana::ManaColor::Red,
            set,
        };
        let departed = departed_record(state.objects[&mare].clone());
        state
            .departed_stack_spells
            .insert(mare, im::HashMap::from(vec![(1u64, departed)]));
        // CR 303.4f: an Aura copy waits for its host with its entrant parked.
        state.waiting_for = WaitingFor::ReturnAsAuraTarget {
            player: P0,
            source_id: aura,
            returned_id: aura,
            legal_targets: vec![TargetRef::Object(mare), TargetRef::Object(bear)],
            pending_effect: Box::new(ResolvedAbility::new(Effect::NoOp, vec![], aura, P0)),
        };
        state.entering_aura_authority = Some(EnteringAuraAuthority {
            aura_id: aura,
            entrant: Box::new(state.objects[&aura].clone()),
        });
        for id in [bear, own_card, hidden_card, aura] {
            assert_eq!(state.objects[&id].linked_color, LinkedColor::Undefined);
        }
        // Every live object, the departed spell and the entrant.
        let saved = state.objects.len() + 2;

        // The carriers a projection drops whole: an entry in progress, a copy
        // birth in the rules journal and a staged spell copy.
        let at_rest = state.clone();
        state.liminal_entries.insert(
            ObjectId(900),
            LiminalEntry {
                blocking_attacker: None,
                copy_settlement: None,
                object: LiminalEntrant::Token(TokenProjection::materialize(
                    state.objects[&bear].clone(),
                )),
                name: "Liminal Token".to_string(),
                source_id: bear,
                controller: P1,
                enters_attacking: false,
                attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                attach_to: None,
                sacrifice_at: None,
                remaining_count: 0,
                created_ids: Vec::new(),
                copy_resume: None,
                spec_resume: None,
                enter_tapped: crate::types::proposed_event::EtbTapState::Unspecified,
                enter_with_counters: Vec::new(),
                kind: LiminalEntryKind::Token,
                replacement_applied: std::collections::HashSet::new(),
            },
        );
        let cause = state.current_or_begin_rules_execution_node();
        let body = Box::new(state.objects[&bear].clone());
        state
            .resolved_rules_journal
            .record_copy_creation(ResolvedCopyCreationCommand {
                resulting_next_object_id: body.id.0 + 1,
                body,
                cause,
            })
            .expect("the copy birth is journaled");
        let staged = departed_record(state.objects[&bear].clone());
        state.push_repeat_for(PendingRepeatIteration {
            ability: Box::new(ResolvedAbility::new(Effect::NoOp, vec![], bear, P1)),
            tracked_members: vec![bear],
            iterated_counter_kinds: vec![],
            next_iteration: 1,
            total_iterations: 1,
            order_fixed: None,
            staged_copies: Some(vec![StagedSpellCopy {
                entry: staged.entry,
                object: Some(staged.object),
                original_id: bear,
                copied_trigger_firing: None,
                trigger_event_batch: None,
            }]),
            spell_copy_sources: vec![],
            spell_copy_base_counts: None,
            created_tokens: None,
        });

        let owner = filter_state_for_viewer(&state, P0);
        let revealed = filter_state_for_viewer_with_hand_disclosure(
            &state,
            P0,
            HandDisclosure::DebugRevealAll,
        );
        // The carriers are in the views, so their silence below means something.
        assert!(owner.departed_stack_spells[&mare].contains_key(&1));
        assert!(owner.entering_aura_authority.is_some());
        assert_eq!(owner.objects[&own_card].name, "Grizzly Bears");
        assert_eq!(revealed.objects[&hidden_card].name, "Runeclaw Bear");

        let local = client_view(
            &state,
            &[],
            &[],
            Viewer::Seat(P0, HandDisclosure::DebugRevealAll),
        );
        let views = [
            // Server messages, P2P guests, native bridge, saved final views.
            ("own seat", to_value(&owner)),
            ("opponent", to_value(filter_state_for_viewer(&state, P1))),
            // The server's spectator sentinel.
            (
                "spectator",
                to_value(filter_state_for_viewer(&state, PlayerId(u8::MAX))),
            ),
            (
                "unseated",
                to_value(filter_state_for_unseated_viewer(&state)),
            ),
            ("debug reveal", to_value(&revealed)),
            // The browser's own envelope: local seat, P2P host's guest snapshot,
            // replay viewer (`replay_seek_js`) and the unseated form.
            (
                "local seat",
                to_value(ClientGameStateRef::from_view(&state, &local)),
            ),
            (
                "guest snapshot",
                to_value(ClientGameStateRef::wrap_filtered(&state, &owner, Some(P0))),
            ),
            (
                "replay viewer",
                to_value(ClientGameStateRef::wrap(&state, Some(P0))),
            ),
            (
                "unseated client",
                to_value(ClientGameStateRef::wrap(&state, None)),
            ),
        ];
        for (name, view) in views {
            assert_eq!(count(&view.expect(name)), 0, "{name}");
        }

        let full_states = [
            ("raw state", to_value(&state), saved + 3),
            // Server database and takeback.
            (
                "persisted state",
                to_value(PersistedGameState::capture(at_rest.clone())),
                saved,
            ),
            // Browser saves, P2P host resume and AI workers.
            (
                "trusted envelope",
                to_value(TrustedGameStateEnvelope::capture(at_rest)),
                saved,
            ),
        ];
        for (name, full, records) in full_states {
            assert_eq!(count(&full.expect(name)), records, "{name}");
        }
    }

    #[test]
    fn drawn_this_turn_choice_private_tracking_is_hidden_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Drawn Secret".to_string(),
            Zone::Hand,
        );
        state
            .cards_drawn_this_turn
            .insert(PlayerId(1), vec![card_id]);
        state.waiting_for = WaitingFor::DrawnThisTurnTopdeckChoice {
            player: PlayerId(1),
            cards: vec![card_id],
            count: 1,
            min_count: 0,
            life_payment: 4,
            source_id: ObjectId(99),
        };

        let filtered_self = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(
            filtered_self.cards_drawn_this_turn.get(&PlayerId(1)),
            Some(&vec![card_id])
        );
        match filtered_self.waiting_for {
            WaitingFor::DrawnThisTurnTopdeckChoice { cards, .. } => {
                assert_eq!(cards, vec![card_id]);
            }
            other => panic!("expected DrawnThisTurnTopdeckChoice, got {other:?}"),
        }

        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        assert!(
            !filtered_opp
                .cards_drawn_this_turn
                .contains_key(&PlayerId(1)),
            "opponents must not learn which hidden hand cards were drawn this turn"
        );
        match filtered_opp.waiting_for {
            WaitingFor::DrawnThisTurnTopdeckChoice { cards, .. } => {
                assert_eq!(cards, vec![ObjectId(0)]);
            }
            other => panic!("expected DrawnThisTurnTopdeckChoice, got {other:?}"),
        }
    }

    /// CR 400.2: Graveyard is a public zone. The escape eligibility list
    /// (`ExileForCost { zone: Graveyard, .. }`) must NOT be redacted for
    /// non-controller viewers.
    #[test]
    fn exile_for_cost_graveyard_is_not_redacted() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Escape Filler".to_string(),
            Zone::Graveyard,
        );
        let pending = dummy_pending_cast(ObjectId(50), CardId(99), PlayerId(1));
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(1),
            kind: PayCostKind::ExileFromZone {
                zone: ExileCostSourceZone::Graveyard,
            },
            choices: vec![card_id],
            count: 1,
            min_count: 0,
            resume: CostResume::Spell { spell: pending },
        };

        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        match filtered_opp.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromZone { zone },
                choices: cards,
                ..
            } => {
                assert_eq!(zone, ExileCostSourceZone::Graveyard);
                assert_eq!(
                    cards,
                    vec![card_id],
                    "graveyard variant must NOT be redacted"
                );
            }
            other => panic!("expected PayCost ExileFromZone, got {other:?}"),
        }
    }

    #[test]
    fn exile_for_mana_ability_graveyard_is_not_redacted() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Titans' Nest filler".to_string(),
            Zone::Graveyard,
        );
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(1),
            kind: PayCostKind::ExileFromManaZone {
                zone: Zone::Graveyard,
            },
            choices: vec![card_id],
            count: 1,
            min_count: 0,
            resume: CostResume::ManaAbility {
                mana_ability: dummy_pending_mana_ability(PlayerId(1), ObjectId(50)),
            },
        };

        let filtered_opp = filter_state_for_viewer(&state, PlayerId(2));
        match filtered_opp.waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::ExileFromManaZone { zone },
                choices: cards,
                ..
            } => {
                assert_eq!(zone, Zone::Graveyard);
                assert_eq!(
                    cards,
                    vec![card_id],
                    "graveyard mana ability cost choices must NOT be redacted"
                );
            }
            other => panic!("expected PayCost ExileFromManaZone, got {other:?}"),
        }
    }

    #[test]
    fn choose_from_zone_choice_is_hidden_from_non_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Tracked Card".to_string(),
            Zone::Exile,
        );
        state.active_player = PlayerId(1);
        state.turn_decision_controller = Some(PlayerId(0));
        state.waiting_for = WaitingFor::ChooseFromZoneChoice {
            prior_choices: Default::default(),
            player: PlayerId(1),
            cards: vec![card_id],
            count: 1,
            up_to: false,
            constraint: None,
            source_id: ObjectId(99),
            reciprocal_role: None,
        };

        let filtered = filter_state_for_viewer(&state, PlayerId(2));

        match filtered.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards, vec![ObjectId(0)])
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }
    }

    /// Heist (and any `ChooseFromZoneChoice` over a hidden zone like a
    /// library) must reveal the candidate card identities to the prompt
    /// player — the look step's reminder text is "Look at three random
    /// nonland cards", so without this the controller would be forced into
    /// a blind pick. A regression in the library-hiding loop (e.g. dropping
    /// the `choose_from_zone_hidden_visible` membership check) redacts the
    /// underlying object even though the cards ARRAY is still visible, so
    /// the UI/client reads "Hidden Card" for every candidate. This test
    /// pins both layers: the prompt-player view sees the real card name,
    /// and a non-prompt opponent still sees "Hidden Card" (proving the
    /// reveal is prompt-player-scoped, not a global leak).
    #[test]
    fn choose_from_zone_choice_library_cards_visible_to_prompt_player_only() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        // P0 will be the heisting controller; P1 owns the library heisted.
        // Put a named nonland in P1's library and surface it via a
        // ChooseFromZoneChoice whose prompt player is P0.
        let card_id = create_object(
            &mut state,
            CardId(7),
            PlayerId(1),
            "Heisted Bear".to_string(),
            Zone::Library,
        );
        state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(1))
            .unwrap()
            .library
            .push_back(card_id);
        state.active_player = PlayerId(0);
        state.turn_decision_controller = Some(PlayerId(0));
        state.waiting_for = WaitingFor::ChooseFromZoneChoice {
            prior_choices: Default::default(),
            player: PlayerId(0),
            cards: vec![card_id],
            count: 1,
            up_to: false,
            constraint: None,
            source_id: ObjectId(99),
            reciprocal_role: None,
        };

        // The prompt player must see the real card identity.
        let p0_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            p0_view.objects[&card_id].name, "Heisted Bear",
            "the prompt player must see the Heist candidate's real identity"
        );
        // The cards ARRAY is also intact for the prompt player (not redacted
        // to ObjectId(0) placeholders).
        match p0_view.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![card_id],
                    "the prompt player must see the real candidate ids"
                );
            }
            other => panic!("expected ChooseFromZoneChoice for P0, got {other:?}"),
        }

        // A non-prompt opponent still sees a redacted identity — the reveal
        // is prompt-player-scoped, not a global leak.
        let p1_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(
            p1_view.objects[&card_id].name, "Hidden Card",
            "the non-prompt opponent must NOT see the Heist candidate identity"
        );
        match p1_view.waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(
                    cards,
                    vec![ObjectId(0)],
                    "the non-prompt opponent must see redacted placeholder ids"
                );
            }
            other => panic!("expected ChooseFromZoneChoice for P1, got {other:?}"),
        }
    }

    #[test]
    fn trigger_target_selection_event_context_redacts_by_trigger_controller() {
        let trigger_event = crate::types::events::GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: ObjectId(10),
            target: crate::types::ability::TargetRef::Object(ObjectId(20)),
            amount: 3,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: PlayerId(1),
            trigger_controller: Some(PlayerId(0)),
            trigger_event: Some(trigger_event.clone()),
            trigger_events: vec![trigger_event.clone()],
            target_slots: vec![crate::types::game_state::TargetSelectionSlot {
                legal_targets: vec![crate::types::ability::TargetRef::Object(ObjectId(20))],
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: crate::types::game_state::TargetSelectionProgress::default(),
            source_id: Some(ObjectId(10)),
            description: Some("private trigger text".to_string()),
        };

        let controller_view = filter_state_for_viewer(&state, PlayerId(0));
        match controller_view.waiting_for {
            WaitingFor::TriggerTargetSelection {
                trigger_event: prompt_event,
                trigger_events,
                ..
            } => {
                assert_eq!(prompt_event, Some(trigger_event.clone()));
                assert_eq!(trigger_events, vec![trigger_event]);
            }
            other => panic!("expected trigger target selection, got {other:?}"),
        }

        let prompted_non_controller_view = filter_state_for_viewer(&state, PlayerId(1));
        match prompted_non_controller_view.waiting_for {
            WaitingFor::TriggerTargetSelection {
                trigger_event,
                trigger_events,
                description,
                ..
            } => {
                assert!(trigger_event.is_none());
                assert!(trigger_events.is_empty());
                assert_eq!(description.as_deref(), Some("private trigger text"));
            }
            other => panic!("expected trigger target selection, got {other:?}"),
        }
    }

    /// CR 903.10a: commander damage is public game state — every viewer
    /// (the dealing player, the receiving player, and every spectator) must
    /// see how much damage each commander has dealt to each player. The
    /// visibility filter must therefore preserve `commander_damage` verbatim
    /// for every viewer, and `derive_views` must populate the
    /// per-victim grouping irrespective of who is viewing.
    #[test]
    fn commander_damage_is_visible_to_every_viewer() {
        use crate::game::derived_views::derive_views;
        use crate::types::game_state::CommanderDamageEntry;

        let mut state = GameState::new(FormatConfig::commander(), 2, 42);
        let cmd = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Public Commander".to_string(),
            Zone::Command,
        );
        state.objects.get_mut(&cmd).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd,
            damage: 7,
        });

        for viewer in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert_eq!(
                filtered.commander_damage.len(),
                1,
                "viewer {viewer:?} must see the commander-damage entry",
            );
            let views = derive_views(&filtered, Some(viewer));
            let from_p0 = views
                .commander_damage_by_attacker
                .get(&PlayerId(0))
                .unwrap_or_else(|| {
                    panic!("viewer {viewer:?} must see P0's attacker entry");
                });
            assert_eq!(from_p0.len(), 1);
            assert_eq!(from_p0[0].victim, PlayerId(1));
            assert_eq!(from_p0[0].damage, 7);
            assert_eq!(from_p0[0].commander, cmd);
        }
    }

    #[test]
    fn foretold_exile_card_identity_visible_only_to_owner() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Foretold Test".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&card_id).unwrap();
            obj.foretold = true;
            obj.face_down = true;
        }

        let owner_view = filter_state_for_viewer(&state, PlayerId(0));
        let owner_obj = owner_view.objects.get(&card_id).unwrap();
        assert_eq!(owner_obj.name, "Foretold Test");
        assert!(owner_obj.foretold);
        assert!(owner_obj.face_down);

        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        let opponent_obj = opponent_view.objects.get(&card_id).unwrap();
        assert_eq!(opponent_obj.name, "Hidden Card");
        assert!(!opponent_obj.foretold);
        assert!(opponent_obj.face_down);
        assert!(opponent_obj.casting_permissions.is_empty());
    }

    #[test]
    fn generic_face_down_exile_card_identity_hidden_from_everyone() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let card_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Necropotence Exile".to_string(),
            Zone::Exile,
        );
        state.objects.get_mut(&card_id).unwrap().face_down = true;

        let owner_view = filter_state_for_viewer(&state, PlayerId(0));
        let owner_obj = owner_view.objects.get(&card_id).unwrap();
        assert_eq!(owner_obj.name, "Hidden Card");
        assert!(owner_obj.face_down);

        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        let opponent_obj = opponent_view.objects.get(&card_id).unwrap();
        assert_eq!(opponent_obj.name, "Hidden Card");
        assert!(opponent_obj.face_down);
    }

    /// Issue #2024 (Manifest): CR 708.5 — "At any time, you may look at a
    /// face-down permanent you control." A manifested (or morph/disguise/cloak)
    /// face-down battlefield permanent stores its real identity in `back_face`.
    /// The permanent's *controller* must keep that identity in their filtered
    /// view so the client can show them the face, while opponents must have it
    /// redacted (CR 708.5 — you can't look at a face-down permanent controlled
    /// by another player).
    #[test]
    fn face_down_battlefield_permanent_identity_visible_only_to_controller() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let controller = PlayerId(0);
        let secret = create_object(
            &mut state,
            CardId(7),
            controller,
            "Secret Manifest".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&secret).unwrap();
            obj.set_power(Some(5));
            obj.set_toughness(Some(4));
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.apply_perpetual_modification(
                &crate::types::ability::PerpetualModification::SetBasePowerToughness {
                    power: 5,
                    toughness: 4,
                },
                &[],
            );
        }

        let mut events = Vec::new();
        manifest(&mut state, controller, &mut events).unwrap();

        // Server-side, the face-down 2/2 carries its real identity in back_face.
        assert!(state.objects[&secret].face_down);
        assert_eq!(state.objects[&secret].stored_perpetual_base(), Some((5, 4)));
        assert_eq!(state.objects[&secret].zone, Zone::Battlefield);
        let stored = state.objects[&secret].back_face.as_ref().unwrap();
        assert_eq!(stored.name, "Secret Manifest");

        // CR 708.5: the controller may look at their own face-down permanent —
        // their filtered view keeps the underlying identity in back_face.
        let controller_view = filter_state_for_viewer(&state, controller);
        let controller_obj = controller_view.objects.get(&secret).unwrap();
        assert!(controller_obj.face_down);
        assert_eq!(controller_obj.name, "Secret Manifest");
        assert_eq!(controller_obj.power(Reader::Outside), Some(2));
        assert_eq!(controller_obj.toughness(Reader::Outside), Some(2));
        let controller_back = controller_obj
            .back_face
            .as_ref()
            .expect("controller must retain back_face to look at their own manifest");
        assert_eq!(controller_back.name, "Secret Manifest");
        assert_eq!(controller_back.power, Some(5));

        // CR 708.5: an opponent can't look at it — back_face is redacted, but
        // the public 2/2 face is still shown.
        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        let opponent_obj = opponent_view.objects.get(&secret).unwrap();
        assert!(opponent_obj.face_down);
        assert_eq!(opponent_obj.name, "Hidden Card");
        assert!(
            opponent_obj.back_face.is_none(),
            "opponent must not see the manifested card's hidden identity"
        );
        assert_eq!(opponent_obj.perpetual_pt_bases, None);
        assert_eq!(opponent_obj.power(Reader::Outside), Some(2));
        assert_eq!(opponent_obj.toughness(Reader::Outside), Some(2));
    }

    #[test]
    fn replacement_choice_redacts_hidden_candidate_source_for_non_actor() {
        let controller = PlayerId(0);
        let opponent = PlayerId(1);
        let mut state = GameState::new_two_player(42);
        let finality_source = create_object(
            &mut state,
            CardId(1),
            controller,
            "Secret Finality".to_string(),
            Zone::Battlefield,
        );
        let finality_back_face = snapshot_object_face(&state.objects[&finality_source]);
        let finality = state
            .objects
            .get_mut(&finality_source)
            .expect("finality permanent exists");
        finality.face_down = true;
        finality.back_face = Some(finality_back_face);
        finality
            .counters_mut(Reader::Outside)
            .insert(CounterType::Finality, 1);

        let redirect_source = create_object(
            &mut state,
            CardId(2),
            opponent,
            "Public Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .expect("competing redirect exists")
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Library,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: Vec::new(),
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ))
            .destination_zone(Zone::Graveyard)]
        .into();

        let mut events = Vec::new();
        let result = replace_event(
            &mut state,
            ProposedEvent::zone_change(finality_source, Zone::Battlefield, Zone::Graveyard, None),
            &mut events,
        );
        assert!(
            matches!(result, ReplacementResult::NeedsChoice(player) if player == controller),
            "the finality redirect and competing redirect must surface a real ordering choice"
        );
        state.waiting_for = replacement_choice_waiting_for(controller, &state);

        let controller_view = filter_state_for_viewer(&state, controller);
        assert!(
            controller_view
                .pending_replacement
                .as_ref()
                .is_some_and(|pending| {
                    pending
                        .candidates
                        .iter()
                        .any(|candidate| candidate.source == finality_source)
                }),
            "the authorized chooser must retain the real replacement continuation"
        );
        let controller_snapshot = serde_json::to_value(&controller_view)
            .expect("authorized viewer snapshot must serialize");
        assert!(
            controller_snapshot["pending_replacement"]["candidates"]
                .as_array()
                .is_some_and(|candidates| {
                    candidates
                        .iter()
                        .any(|candidate| candidate["source"] == finality_source.0)
                }),
            "the authorized viewer's serialized snapshot must retain the replacement source"
        );

        let finality_index = match &controller_view.waiting_for {
            WaitingFor::ReplacementChoice {
                candidate_count,
                candidates,
                ..
            } => {
                assert_eq!(*candidate_count, 2);
                let finality_index = candidates
                    .iter()
                    .position(|candidate| candidate.source_id == finality_source)
                    .expect("the controller must retain the finality candidate identity");
                assert_eq!(
                    candidates[finality_index].source_name, "Secret Finality",
                    "the controller must retain the hidden candidate's real identity"
                );
                assert!(
                    candidates.iter().any(|candidate| {
                        candidate.source_id == redirect_source
                            && candidate.source_name == "Public Redirect"
                    }),
                    "the actor must retain the public competing candidate"
                );
                finality_index
            }
            other => panic!("expected ReplacementChoice for controller, got {other:?}"),
        };

        let opponent_view = filter_state_for_viewer(&state, opponent);
        assert!(
            opponent_view.pending_replacement.is_none(),
            "an unauthorized viewer must not receive the replacement continuation"
        );
        let opponent_snapshot =
            serde_json::to_value(&opponent_view).expect("opponent viewer snapshot must serialize");
        assert!(
            opponent_snapshot["pending_replacement"].is_null(),
            "the serialized snapshot must omit the replacement continuation"
        );
        assert_eq!(
            opponent_view.objects[&finality_source].name, HIDDEN_CARD_NAME,
            "test precondition: the opponent must not see the face-down source"
        );
        match &opponent_view.waiting_for {
            WaitingFor::ReplacementChoice {
                candidate_count,
                candidates,
                ..
            } => {
                assert_eq!(*candidate_count, 2);
                assert_eq!(candidates[finality_index].source_id, ObjectId(0));
                assert_eq!(candidates[finality_index].source_name, HIDDEN_CARD_NAME);
                assert!(
                    !candidates
                        .iter()
                        .any(|candidate| candidate.source_id == finality_source),
                    "opponent must not receive the hidden finality source identifier"
                );
                assert!(
                    candidates.iter().any(|candidate| {
                        candidate.source_id == redirect_source
                            && candidate.source_name == "Public Redirect"
                    }),
                    "redaction must preserve visible replacement candidates"
                );
            }
            other => panic!("expected ReplacementChoice for opponent, got {other:?}"),
        }
        let serialized_candidates = opponent_snapshot["waiting_for"]["data"]["candidates"]
            .as_array()
            .expect("replacement candidates must serialize as an array");
        assert_eq!(
            serialized_candidates[finality_index]["source_id"],
            serde_json::Value::from(0),
            "the serialized waiting summary must not expose the hidden source"
        );
        assert!(
            !serialized_candidates
                .iter()
                .any(|candidate| { candidate["source_id"] == finality_source.0 }),
            "neither serialized replacement surface may expose the hidden source"
        );

        let ReplacementResult::Execute(ProposedEvent::ZoneChange { to, .. }) =
            continue_replacement(&mut state, finality_index, &mut events)
        else {
            panic!("the controller must be able to resolve the real finality candidate");
        };
        assert_eq!(to, Zone::Exile);
    }

    #[test]
    fn replacement_choice_shared_team_turn_controller_receives_private_continuation() {
        let active_player = PlayerId(0);
        let affected_teammate = PlayerId(1);
        let turn_controller = PlayerId(2);
        let unauthorized_opponent = PlayerId(3);
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = active_player;
        state.turn_decision_controller = Some(turn_controller);

        let hidden_source = create_object(
            &mut state,
            CardId(3),
            affected_teammate,
            "Secret Teammate Replacement".to_string(),
            Zone::Battlefield,
        );
        let hidden_back_face = snapshot_object_face(&state.objects[&hidden_source]);
        let hidden_object = state
            .objects
            .get_mut(&hidden_source)
            .expect("hidden replacement source exists");
        hidden_object.face_down = true;
        hidden_object.back_face = Some(hidden_back_face);
        hidden_object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Finality, 1);

        let redirect_source = create_object(
            &mut state,
            CardId(4),
            unauthorized_opponent,
            "Public Redirect".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&redirect_source)
            .expect("competing redirect exists")
            .replacement_definitions = vec![ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Library,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: Vec::new(),
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ))
            .destination_zone(Zone::Graveyard)]
        .into();

        let mut events = Vec::new();
        let result = replace_event(
            &mut state,
            ProposedEvent::zone_change(hidden_source, Zone::Battlefield, Zone::Graveyard, None),
            &mut events,
        );
        assert!(
            matches!(result, ReplacementResult::NeedsChoice(player) if player == affected_teammate),
            "the teammate's finality and competing redirect must surface a real ordering choice"
        );
        state.waiting_for = replacement_choice_waiting_for(affected_teammate, &state);

        assert_eq!(
            turn_control::authorized_submitter_for_player(&state, affected_teammate),
            turn_controller,
            "CR 724.5 + CR 805.8: controlling the active team's turn authorizes the controller for a teammate's choice"
        );

        let controller_view = filter_state_for_viewer(&state, turn_controller);
        assert!(
            controller_view.pending_replacement.is_some(),
            "the legal team-turn replacement chooser must retain the continuation"
        );
        let controller_source = controller_view
            .objects
            .get(&hidden_source)
            .expect("the hidden replacement source must remain visible to the controller");
        assert_eq!(controller_source.name, "Secret Teammate Replacement");
        assert_eq!(
            controller_source
                .back_face
                .as_ref()
                .expect("the controller must receive the face-down source identity")
                .name,
            "Secret Teammate Replacement"
        );
        let WaitingFor::ReplacementChoice { candidates, .. } = controller_view.waiting_for else {
            panic!("expected ReplacementChoice for the authorized turn controller");
        };
        let finality_index = candidates
            .iter()
            .position(|candidate| candidate.source_id == hidden_source)
            .expect("the controller must receive the face-down replacement source");
        assert_eq!(
            candidates[finality_index].source_name,
            "Secret Teammate Replacement"
        );

        let teammate_view = filter_state_for_viewer(&state, affected_teammate);
        assert!(
            teammate_view.pending_replacement.is_none(),
            "the controlled teammate must not receive the controller's replacement continuation"
        );

        let observer_view = filter_state_for_viewer(&state, unauthorized_opponent);
        assert!(
            observer_view.pending_replacement.is_none(),
            "an unauthorized opposing observer must not receive the continuation"
        );
        assert_eq!(
            observer_view.objects[&hidden_source].name, HIDDEN_CARD_NAME,
            "the observer must not receive the face-down source identity"
        );
        assert!(
            observer_view.objects[&hidden_source].back_face.is_none(),
            "the observer must not receive the face-down source's back face"
        );
        let WaitingFor::ReplacementChoice { candidates, .. } = observer_view.waiting_for else {
            panic!("expected ReplacementChoice for the observer");
        };
        assert_eq!(candidates[finality_index].source_id, ObjectId(0));
        assert_eq!(candidates[finality_index].source_name, HIDDEN_CARD_NAME);

        assert!(
            matches!(
                apply(
                    &mut state,
                    affected_teammate,
                    GameAction::ChooseReplacement {
                        index: finality_index,
                    },
                ),
                Err(EngineError::WrongPlayer)
            ),
            "the controlled teammate must not submit the controller's replacement choice"
        );
        apply(
            &mut state,
            turn_controller,
            GameAction::ChooseReplacement {
                index: finality_index,
            },
        )
        .expect("the controlling player must submit the visible replacement choice");
        assert_eq!(state.objects[&hidden_source].zone, Zone::Exile);
        assert!(state.pending_replacement.is_none());
    }

    /// CR 708.5 (Found Footage class): "You may look at face-down creatures your
    /// opponents control any time." A `MayLookAtFaceDown` static controlled by
    /// the viewer reveals the matched opponent's face-down identity to the
    /// viewer, while a viewer WITHOUT the static keeps the default redaction.
    /// Discriminating: the `found_back.name` assertion (the static is present)
    /// fails — back_face redacts to None — if the `viewer_may_look_at_face_down`
    /// branch in `filter_state_for_viewer` is removed.
    #[test]
    fn found_footage_reveals_opponent_face_down_to_static_controller_only() {
        use crate::types::ability::{
            ControllerRef, FilterProp, StaticDefinition, TargetFilter, TypedFilter,
        };
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let looker = PlayerId(0);
        let opponent = PlayerId(1);
        let turn_controller = PlayerId(2);

        // The opponent manifests a creature face down on the battlefield.
        let secret = create_object(
            &mut state,
            CardId(7),
            opponent,
            "Opposing Spy".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&secret).unwrap();
            obj.set_power(Some(5));
            obj.set_toughness(Some(4));
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
        }
        let mut events = Vec::new();
        manifest(&mut state, opponent, &mut events).unwrap();
        assert!(state.objects[&secret].face_down);

        // Without the static, the looker (an opponent of the controller) cannot
        // see the hidden identity — the CR 708.5 default redaction.
        let baseline = filter_state_for_viewer(&state, looker);
        assert!(
            baseline.objects[&secret].back_face.is_none(),
            "without Found Footage, the looker must not see the opponent's face-down identity"
        );

        // The looker now controls Found Footage: "you may look at face-down
        // creatures your opponents control any time."
        let found_footage = create_object(
            &mut state,
            CardId(0xF00),
            looker,
            "Found Footage".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&found_footage).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.entered_battlefield_turn = Some(0);
            obj.static_definitions.push(
                StaticDefinition::new(StaticMode::MayLookAtFaceDown).affected(TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::Opponent)
                        .properties(vec![FilterProp::FaceDown]),
                )),
            );
        }

        // With the static, the looker now sees the opponent's hidden identity.
        let found_view = filter_state_for_viewer(&state, looker);
        let found_obj = found_view.objects.get(&secret).unwrap();
        assert!(
            found_obj.face_down,
            "the permanent is still face down (CR 708.2)"
        );
        let found_back = found_obj
            .back_face
            .as_ref()
            .expect("with Found Footage, the looker must see the opponent's face-down identity");
        assert_eq!(found_back.name, "Opposing Spy");
        assert_eq!(found_back.power, Some(5));

        // A player controlling the looker's turn gets the same private view the
        // looker would get, matching the rest of `filter_state_for_viewer`.
        state.active_player = looker;
        state.turn_decision_controller = Some(turn_controller);
        let controlled_turn_view = filter_state_for_viewer(&state, turn_controller);
        assert!(
            controlled_turn_view.objects[&secret].back_face.is_some(),
            "the turn controller must inherit the active player's look permission"
        );

        // The opponent (controller) still sees their own permanent regardless.
        let owner_view = filter_state_for_viewer(&state, opponent);
        assert!(owner_view.objects[&secret].back_face.is_some());
    }

    /// CR 708.5 + CR 611.2c + CR 514.2 (Lumbering Laundry class): the DURATION-BOUND
    /// look permission. Lumbering Laundry's "{2}: Until end of turn, you may look
    /// at face-down creatures you don't control any time." resolves into a
    /// `MayLookAtFaceDown` transient continuous effect controlled by the looker.
    /// While it is active the looker sees the matched opponent's face-down
    /// identity; once the `UntilEndOfTurn` TCE is pruned at cleanup, the default
    /// CR 708.5 redaction returns.
    ///
    /// Discriminating on two axes:
    ///   - the `granted_back.name` assertion (permission active) fails — back_face
    ///     redacts to None — if the transient-continuous-effect scan added to
    ///     `viewer_may_look_at_face_down` is removed (the printed-static scan
    ///     alone never sees this permission).
    ///   - the post-prune `back_face.is_none()` assertion fails if the permission
    ///     were modeled as permanent rather than bounded to end of turn.
    #[test]
    fn lumbering_laundry_reveals_opponent_face_down_until_end_of_turn() {
        use crate::types::ability::{
            ContinuousModification, ControllerRef, Duration, FilterProp, StaticDefinition,
            TargetFilter, TypedFilter,
        };
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let looker = PlayerId(0);
        let opponent = PlayerId(1);

        // The opponent manifests a creature face down on the battlefield.
        let secret = create_object(
            &mut state,
            CardId(7),
            opponent,
            "Laundered Spy".to_string(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&secret).unwrap();
            obj.set_power(Some(6));
            obj.set_toughness(Some(3));
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
        }
        let mut events = Vec::new();
        manifest(&mut state, opponent, &mut events).unwrap();
        assert!(state.objects[&secret].face_down);

        // Without any permission, the looker cannot see the hidden identity.
        let baseline = filter_state_for_viewer(&state, looker);
        assert!(
            baseline.objects[&secret].back_face.is_none(),
            "without the permission, the looker must not see the opponent's face-down identity"
        );

        // The looker activates Lumbering Laundry: resolution registers an
        // UntilEndOfTurn MayLookAtFaceDown transient continuous effect over the
        // "face-down creatures you don't control" filter, controlled by the looker.
        let source = create_object(
            &mut state,
            CardId(0x1A5),
            looker,
            "Lumbering Laundry".to_string(),
            Zone::Battlefield,
        );
        let affected = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::Opponent)
                .properties(vec![FilterProp::FaceDown]),
        );
        state.add_transient_continuous_effect(
            source,
            looker,
            Duration::UntilEndOfTurn,
            affected,
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::MayLookAtFaceDown,
            }],
            None,
        );

        // With the permission active, the looker sees the opponent's identity.
        let granted_view = filter_state_for_viewer(&state, looker);
        let granted_obj = granted_view.objects.get(&secret).unwrap();
        assert!(
            granted_obj.face_down,
            "the permanent is still face down (CR 708.2)"
        );
        let granted_back = granted_obj.back_face.as_ref().expect(
            "with the duration-bound permission, the looker must see the opponent's face-down identity",
        );
        assert_eq!(granted_back.name, "Laundered Spy");
        assert_eq!(granted_back.power, Some(6));

        // The opponent's own face-down creature must NOT have the permission
        // stamped onto its own static definitions by the layer system (the
        // permission is player-scoped, not an object grant). The opponent always
        // sees their own permanent (CR 708.5) regardless.
        crate::game::layers::evaluate_layers(&mut state);
        assert!(
            !state.objects[&secret]
                .static_definitions
                .iter_all()
                .any(|sd| sd.mode == StaticMode::MayLookAtFaceDown),
            "the look permission must not be applied to the opponent's creature as an object grant"
        );

        // CR 514.2: prune the UntilEndOfTurn effect at cleanup — the permission
        // ends and the default redaction returns.
        crate::game::layers::prune_end_of_turn_effects(&mut state);
        let expired_view = filter_state_for_viewer(&state, looker);
        assert!(
            expired_view.objects[&secret].back_face.is_none(),
            "after end of turn the duration-bound permission must expire and redact again"
        );

        // Sanity: a `StaticDefinition` carrying the same mode on the source as a
        // PRINTED static (Found Footage path) would also expose the identity, so
        // the duration-bound and permanent forms share one visibility authority.
        let _ = StaticDefinition::new(StaticMode::MayLookAtFaceDown);
    }

    /// CR 608.2c: the controller of a resolved ability is the one its instructions
    /// bind, so "you" is fixed to the player who controlled the ability at
    /// resolution. CR 611.2c: as a rules-modifying continuous effect its affected
    /// set stays dynamic, so it keeps re-evaluating against that latched "you". The
    /// duration-bound look permission ("you may look at face-down creatures you
    /// don't control") must keep evaluating its `ControllerRef::Opponent` filter
    /// against the original looker even after Lumbering Laundry changes
    /// controller, so the original looker keeps seeing the same opponents'
    /// face-down creatures for the rest of the turn.
    ///
    /// Three players are needed to make the bug observable. The looker's OWN
    /// face-down permanents are always visible to them under the CR 708.5 base
    /// rule, so the wrong-side *gain* can't be seen on the looker's own creature.
    /// The discriminator is the *loss* of access to a creature controlled by the
    /// player the source moves to:
    ///   - CR 608.2c: Correct (filter "you" = stored `tce.controller` = P0): `Opponent`
    ///     matches every creature P0 doesn't control — both `p1_secret` and
    ///     `p2_secret` stay visible.
    ///   - Buggy (`from_source` rebinds "you" to the source's new controller P1):
    ///     `Opponent` now excludes P1's own creature, so `p1_secret` redacts
    ///     (`back_face` → `None`) and the first assertion fails. `p2_secret` is a
    ///     positive control proving the permission is still active (not merely
    ///     disabled), so a vacuous "permission turned off" regression can't pass.
    #[test]
    fn lumbering_laundry_look_permission_survives_source_control_change() {
        use crate::types::ability::{
            ContinuousModification, ControllerRef, Duration, FilterProp, TargetFilter, TypedFilter,
        };
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let looker = PlayerId(0);
        let opp_a = PlayerId(1);
        let opp_b = PlayerId(2);

        // Each opponent manifests a face-down creature.
        let p1_secret = create_object(
            &mut state,
            CardId(7),
            opp_a,
            "Laundered Spy".to_string(),
            Zone::Library,
        );
        let p2_secret = create_object(
            &mut state,
            CardId(8),
            opp_b,
            "Pressed Shirt".to_string(),
            Zone::Library,
        );
        for (id, p, t) in [(p1_secret, 6, 3), (p2_secret, 1, 1)] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(p));
            obj.set_toughness(Some(t));
            obj.card_types = CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
        }
        let mut events = Vec::new();
        manifest(&mut state, opp_a, &mut events).unwrap();
        manifest(&mut state, opp_b, &mut events).unwrap();
        assert!(state.objects[&p1_secret].face_down);
        assert!(state.objects[&p2_secret].face_down);

        // The looker activates Lumbering Laundry: the resolved ability registers an
        // UntilEndOfTurn MayLookAtFaceDown TCE over "face-down creatures you don't
        // control", controlled by the looker.
        let source = create_object(
            &mut state,
            CardId(0x1A5),
            looker,
            "Lumbering Laundry".to_string(),
            Zone::Battlefield,
        );
        let affected = TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::Opponent)
                .properties(vec![FilterProp::FaceDown]),
        );
        state.add_transient_continuous_effect(
            source,
            looker,
            Duration::UntilEndOfTurn,
            affected,
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::MayLookAtFaceDown,
            }],
            None,
        );

        // Lumbering Laundry changes controller to P1 after the ability resolves
        // (e.g. a control-swap effect). The look permission belongs to the original
        // looker for the rest of the turn (CR 608.2c) — the source's new controller
        // is irrelevant to who "you" is.
        state.objects.get_mut(&source).unwrap().controller = opp_a;

        let view = filter_state_for_viewer(&state, looker);
        // Discriminator: the original looker still sees P1's face-down creature even
        // though the source is now controlled by P1.
        let p1_back = view.objects[&p1_secret].back_face.as_ref().expect(
            "after the source changes controller to P1, the original looker must still see P1's \
             face-down identity (CR 608.2c fixes \"you\" to the resolution-time controller)",
        );
        assert_eq!(p1_back.name, "Laundered Spy");
        // Positive control: P2's creature was visible before and stays visible,
        // proving the permission is still active rather than merely disabled.
        let p2_back = view.objects[&p2_secret]
            .back_face
            .as_ref()
            .expect("the looker continues to see P2's face-down identity");
        assert_eq!(p2_back.name, "Pressed Shirt");
    }

    /// CR 400.2 — Invoke Calamity's `FreeCastWindow` lists the controller's
    /// eligible HAND cards as candidates. An opponent viewer must NOT learn which
    /// hand card ids are eligible; the controller sees the real ids.
    #[test]
    fn free_cast_window_hides_hand_candidates_from_opponent() {
        let mut state = GameState::new_two_player(42);
        let hand_candidate = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hand Sorcery".to_string(),
            Zone::Hand,
        );
        state.waiting_for = WaitingFor::CastOffer {
            player: PlayerId(0),
            kind: CastOfferKind::FreeCastWindow {
                candidates: vec![hand_candidate],
                remaining_casts: Some(2),
                remaining_mv_budget: Some(6),
                face_policy: crate::types::ability::ResolutionCastFacePolicy::new(
                    crate::types::ability::TargetFilter::Any,
                    crate::types::game_state::zero_object_id(),
                    PlayerId(0),
                    None,
                ),
                zones: vec![Zone::Graveyard, Zone::Hand],
                graveyard_replacement: Some(
                    crate::types::ability::SpellStackToGraveyardReplacement::Exile,
                ),
                enters_with_modifications: crate::types::ability::PendingEntersModifications {
                    modifications: vec![
                        crate::types::ability::ContinuousModification::AddKeyword {
                            keyword: crate::types::keywords::Keyword::Haste,
                        },
                    ],
                    cast_filter: None,
                    duration: None,
                },
                member_pool: vec![hand_candidate],
            },
        };

        // The controller sees the real candidate ids (and the public scalars).
        let controller_view = filter_state_for_viewer(&state, PlayerId(0));
        match controller_view.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        remaining_mv_budget,
                        ..
                    },
                ..
            } => {
                assert_eq!(candidates, vec![hand_candidate]);
                assert_eq!(remaining_casts, Some(2));
                assert_eq!(remaining_mv_budget, Some(6));
            }
            other => panic!("expected FreeCastWindow for controller, got {other:?}"),
        }

        // An opponent sees opaque placeholders, not the hand candidate id; the
        // public scalars (count, budget, rider) are preserved.
        let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
        match opponent_view.waiting_for {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        remaining_mv_budget,
                        graveyard_replacement,
                        enters_with_modifications,
                        member_pool,
                        ..
                    },
                ..
            } => {
                assert!(
                    !candidates.contains(&hand_candidate),
                    "opponent must not see the controller's hand candidate id"
                );
                assert_eq!(candidates, vec![ObjectId(0)]);
                // CR 400.2: the member pool is redacted exactly like the
                // candidates — it references the same private ids.
                assert!(
                    !member_pool.contains(&hand_candidate),
                    "opponent must not see the controller's hand id via the member pool"
                );
                assert_eq!(member_pool, vec![ObjectId(0)]);
                assert_eq!(remaining_casts, Some(2));
                assert_eq!(remaining_mv_budget, Some(6));
                assert_eq!(
                    graveyard_replacement.as_ref(),
                    Some(&crate::types::ability::SpellStackToGraveyardReplacement::Exile)
                );
                // CR 608.2c: the gains-modifications rider is public — the
                // opponent-facing redaction must pass it through unredacted.
                assert_eq!(
                    enters_with_modifications.modifications,
                    vec![crate::types::ability::ContinuousModification::AddKeyword {
                        keyword: crate::types::keywords::Keyword::Haste,
                    }],
                    "the public gains rider must survive opponent redaction"
                );
            }
            other => panic!("expected FreeCastWindow for opponent, got {other:?}"),
        }
    }

    /// CR 608.2d: The resolved yes/no answer to a `GuessSubject::Proposition`
    /// (`proposition_truth`) must never reach any viewer over the wire — for The
    /// Seventh Doctor the guesser IS the viewer receiving the `WaitingFor`, so an
    /// un-redacted answer would let them guess correctly every time. The engine
    /// resolves correctness on the unfiltered state, so it is stripped for all.
    #[test]
    fn opponent_guess_proposition_truth_is_redacted_for_all_viewers() {
        use crate::types::ability::ChoiceType;
        let mut state = GameState::new_two_player(42);
        // Source controlled by PlayerId(1); the guesser is PlayerId(0).
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "The Seventh Doctor".to_string(),
            Zone::Battlefield,
        );
        let source_context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source).unwrap(),
        );
        let expected_prompt =
            crate::types::game_state::PromptSourceBinding::from_trigger_source(&source_context);
        state.waiting_for = WaitingFor::OpponentGuess {
            player: PlayerId(0),
            options: vec!["greater".to_string(), "not greater".to_string()],
            choice_type: ChoiceType::Labeled {
                options: vec!["greater".to_string(), "not greater".to_string()],
            },
            source: crate::types::game_state::OpponentGuessSource {
                prompt: expected_prompt.clone(),
            },
            owner: Some(Box::new(crate::types::game_state::OpponentGuessOwner {
                context: source_context,
                committed_choice: None,
            })),
            proposition_truth: Some(true),
        };

        for viewer in [PlayerId(0), PlayerId(1)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            match filtered.waiting_for {
                WaitingFor::OpponentGuess {
                    proposition_truth,
                    source,
                    owner,
                    ..
                } => {
                    assert_eq!(
                        proposition_truth, None,
                        "proposition_truth must be stripped for viewer {viewer:?}"
                    );
                    assert_eq!(source.prompt, expected_prompt);
                    assert_eq!(owner, None);
                }
                other => panic!("expected OpponentGuess, got {other:?}"),
            }
        }
        // The unfiltered state keeps the answer so the engine can resolve it.
        assert!(matches!(
            state.waiting_for,
            WaitingFor::OpponentGuess {
                proposition_truth: Some(true),
                ..
            }
        ));
    }

    /// CR 101.4b + CR 608.2d: a number a player chose is that player's secret.
    /// The per-player ledger behind `QuantityRef::PlayerChosenNumber` (Wheel of
    /// Misfortune's "each player secretly chooses a number 0 or greater") is
    /// redacted from every other viewer — and, because it is an engine ledger
    /// rather than a rendered fact, it stays redacted regardless of what the game
    /// is currently waiting on. A window-scoped rule would leak the moment the
    /// prompt closed but the secret was still live (The Toymaker's Trap's
    /// committed number, guessed at during an `OpponentGuess`).
    ///
    /// Fail-on-revert: without the redaction the second chooser's client shows
    /// the first chooser's number and the "secret" is free information.
    #[test]
    fn player_chosen_number_is_private_to_that_player() {
        use crate::types::ability::{ChoiceType, ChosenAttribute, NumberDistinctness};
        let mut state = GameState::new_two_player(42);
        // P0 has already answered; P1 is the pending chooser.
        state.players[0].chosen_attributes = vec![ChosenAttribute::Number(4)];
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(1),
            choice_type: ChoiceType::NumberRange {
                min: 0,
                max: Some(20),
                distinctness: NumberDistinctness::Repeatable,
            },
            options: (0..=20u8).map(|n| n.to_string()).collect(),
            source: None,
            persist_player: None,
        };

        let chooser_view = filter_state_for_viewer(&state, PlayerId(1));
        assert!(
            chooser_view.players[0].chosen_attributes.is_empty(),
            "the pending chooser must not see the number already chosen by P0"
        );
        let owner_view = filter_state_for_viewer(&state, PlayerId(0));
        assert!(
            owner_view.players[0]
                .chosen_attributes
                .contains(&ChosenAttribute::Number(4)),
            "a player always sees their own chosen number"
        );

        // Still redacted once the prompt window has closed — the secret can
        // outlive the prompt (a pending guess against it, CR 608.2d).
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(
            filter_state_for_viewer(&state, PlayerId(1)).players[0]
                .chosen_attributes
                .is_empty(),
            "privacy is a property of the attribute kind, not of the current prompt"
        );

        // CR 101.4 + CR 608.2c: the OTHER side of the contract. Once the card's
        // reveal instruction publishes the number (`Number` → `RevealedNumber`,
        // performed by `Effect::RevealChosenNumbers`), every viewer sees it —
        // otherwise the engine would keep information secret after the
        // instruction that makes it public.
        state.players[0].reveal_chosen_number();
        assert!(
            filter_state_for_viewer(&state, PlayerId(1)).players[0]
                .chosen_attributes
                .contains(&ChosenAttribute::RevealedNumber(4)),
            "a revealed number must be visible to every player"
        );
        assert!(
            filter_state_for_viewer(&state, PlayerId(0)).players[0]
                .chosen_attributes
                .contains(&ChosenAttribute::RevealedNumber(4)),
            "revealing must not hide the number from its own chooser"
        );
    }

    /// CR 101.4: `reveal_chosen_number` is the single typed transition — it
    /// preserves the VALUE (every rules read must agree across the reveal),
    /// is idempotent, and is a no-op for a player who chose nothing (CR 609.3),
    /// which is what lets a card name every player when only some chose.
    #[test]
    fn revealing_a_chosen_number_preserves_value_and_tolerates_non_choosers() {
        use crate::types::ability::ChosenAttribute;
        let mut state = GameState::new_two_player(42);
        state.players[0].chosen_attributes = vec![ChosenAttribute::Number(7)];

        assert_eq!(state.players[0].reveal_chosen_number(), Some(7));
        assert_eq!(
            state.players[0].chosen_number(),
            Some(7),
            "the value a rules read sees is unchanged by the reveal"
        );
        assert_eq!(
            state.players[0].reveal_chosen_number(),
            Some(7),
            "revealing an already-revealed number is idempotent"
        );
        assert_eq!(
            state.players[0]
                .chosen_attributes
                .iter()
                .filter(|a| matches!(
                    a,
                    ChosenAttribute::Number(_) | ChosenAttribute::RevealedNumber(_)
                ))
                .count(),
            1,
            "a player holds exactly one chosen number, in exactly one state"
        );

        // A player who chose nothing reveals nothing, and gains no attribute.
        assert_eq!(state.players[1].reveal_chosen_number(), None);
        assert!(state.players[1].chosen_attributes.is_empty());
    }

    /// CR 608.2d: For a `GuessSubject::CommittedChoice` (The Toymaker's Trap),
    /// only the MOST-RECENTLY committed number is hidden from the guesser — it is
    /// the secret of the pending guess. Numbers chosen on earlier upkeeps were
    /// already revealed ("then you reveal the number you chose") and stay public,
    /// so the guesser's client can still see which numbers are used up. The
    /// controller always sees the full committed history.
    #[test]
    fn opponent_guess_hides_only_last_committed_number_from_guesser() {
        use crate::types::ability::{ChoiceType, ChosenAttribute, NumberDistinctness};
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "The Toymaker's Trap".to_string(),
            Zone::Battlefield,
        );
        // Number(3) was revealed on a prior upkeep; Number(5) is this upkeep's
        // secret commit.
        state.objects.get_mut(&source).unwrap().chosen_attributes =
            vec![ChosenAttribute::Number(3), ChosenAttribute::Number(5)];
        let source_context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&source).unwrap(),
        );
        state.waiting_for = WaitingFor::OpponentGuess {
            player: PlayerId(0),
            options: (1..=5).map(|n| n.to_string()).collect(),
            choice_type: ChoiceType::NumberRange {
                min: 1,
                max: Some(5),
                distinctness: NumberDistinctness::DistinctFromSourceHistory,
            },
            source: crate::types::game_state::OpponentGuessSource {
                prompt: crate::types::game_state::PromptSourceBinding::from_trigger_source(
                    &source_context,
                ),
            },
            owner: Some(Box::new(crate::types::game_state::OpponentGuessOwner {
                context: source_context,
                committed_choice: Some(ChosenAttribute::Number(5)),
            })),
            proposition_truth: None,
        };

        // Guesser (non-controller): the last committed number (5) is hidden, the
        // already-revealed earlier number (3) stays visible.
        let guesser_view = filter_state_for_viewer(&state, PlayerId(0));
        let guesser_attrs = &guesser_view.objects[&source].chosen_attributes;
        assert!(
            guesser_attrs.contains(&ChosenAttribute::Number(3)),
            "the earlier, already-revealed number must stay visible to the guesser"
        );
        assert!(
            !guesser_attrs.contains(&ChosenAttribute::Number(5)),
            "the pending-guess secret (last committed number) must be hidden"
        );

        // Controller: sees the full committed history.
        let controller_view = filter_state_for_viewer(&state, PlayerId(1));
        let controller_attrs = &controller_view.objects[&source].chosen_attributes;
        assert!(controller_attrs.contains(&ChosenAttribute::Number(3)));
        assert!(controller_attrs.contains(&ChosenAttribute::Number(5)));

        // A later same-id object is not the prompt source. It may have its own
        // public chosen number, which must not be hidden by the old prompt.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        crate::game::zones::move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
        state.objects.get_mut(&source).unwrap().chosen_attributes =
            vec![ChosenAttribute::Number(5)];
        let returned_view = filter_state_for_viewer(&state, PlayerId(0));
        assert!(
            returned_view.objects[&source]
                .chosen_attributes
                .contains(&ChosenAttribute::Number(5)),
            "a same-id higher incarnation must not be redacted as the prompt source"
        );
    }

    #[test]
    fn paused_cost_move_resume_is_server_authoritative_for_unauthorized_viewers() {
        let mut state = GameState::new_two_player(42);
        state.next_object_id = 70_001;
        let hidden = create_object(
            &mut state,
            CardId(70_001),
            PlayerId(0),
            "Paused Cost Secret".to_string(),
            Zone::Hand,
        );
        let mut pending = *dummy_pending_mana_ability(PlayerId(0), ObjectId(70_002));
        pending.chosen_discards = vec![hidden];
        pending.chosen_exiled = vec![hidden];
        pending.cost_paid_object = Some(CostPaidObjectSnapshot {
            resolution_read_zone: None,
            cost_origin: Default::default(),
            object_id: hidden,
            lki: state.objects[&hidden].snapshot_for_mana_spent(),
            incarnation: 0,
        });
        let mana_resume = PendingCostMoveResume::ManaAbilityPayment {
            pending: Box::new(pending),
            cursor: ManaAbilityCostCursor {
                remaining: Vec::new(),
                activation: Default::default(),
                remaining_life_payments: Vec::new(),
                resolution_mode: ManaAbilityCostResolutionMode::Interactive,
                excluded_sources: Vec::new(),
                sub_cost_demand: None,
                next_tapper: 0,
                next_discard: 0,
                next_exiled: 0,
                next_sacrificed: 0,
                next_counter_choice: 0,
                cost_removed_counters: None,
                counter_removal: None,
                selected_exile_remaining: Some(vec![hidden]),
                selected_sacrifice_remaining: None,
                deferred_cost_events: Vec::new(),
                current_action_deferred_start: 0,
                parent: None,
            },
        };
        let resumes = vec![
            PendingCostMoveResume::Cast {
                player: PlayerId(0),
                pending: Some(dummy_pending_cast(hidden, CardId(70_001), PlayerId(0))),
                chosen: vec![hidden],
                paused_at_index: 0,
                destination: Zone::Exile,
                library_position: None,
                completion: PendingCostMoveCompletion::FinishPending,
                requested_cost_count: None,
                deferred_cost_events: Vec::new(),
                departure_record_indices: Vec::new(),
                completed_action: None,
                departure_snapshots: Vec::new(),
            },
            PendingCostMoveResume::Foretell {
                player: PlayerId(0),
                object_id: hidden,
                cost: ManaCost::generic(1),
                turn_foretold: 7,
            },
            PendingCostMoveResume::Cast {
                player: PlayerId(0),
                pending: Some(dummy_pending_cast(hidden, CardId(70_003), PlayerId(0))),
                chosen: vec![hidden],
                paused_at_index: 0,
                destination: Zone::Exile,
                library_position: None,
                completion: PendingCostMoveCompletion::FinalizeDelvedCast {
                    phyrexian_choices: None,
                    pre_payment_checks: None,
                },
                requested_cost_count: None,
                deferred_cost_events: Vec::new(),
                departure_record_indices: Vec::new(),
                completed_action: None,
                departure_snapshots: Vec::new(),
            },
            PendingCostMoveResume::SacrificeForCost {
                player: PlayerId(0),
                pending: None,
                chosen: vec![hidden],
                paused_at_index: 0,
                completion: PendingSacrificeCostCompletion::ResolutionOptionalPayment {
                    frame: Box::new(OptionalEffectFrame {
                        completed_look: Default::default(),
                        parked_poll: None,
                        ability: Box::new(ResolvedAbility::new(
                            Effect::NoOp,
                            vec![],
                            ObjectId(70_002),
                            PlayerId(0),
                        )),
                        trigger_event: None,
                        trigger_events: Vec::new(),
                        trigger_match_count: None,
                        damage_total: None,
                        return_result_occurrence: None,
                        replacement_action: None,
                        prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
                    }),
                    selected: vec![ObjectIncarnationRef::from_object(&state.objects[&hidden])],
                },
                deferred_cost_events: Vec::new(),
                departure_record_indices: Vec::new(),
                completed_action: None,
                departure_snapshots: Vec::new(),
            },
            mana_resume,
        ];
        state.pending_deferred_life_cost_resume =
            Some(crate::types::game_state::DeferredLifeCostResume::Cast {
                player: PlayerId(0),
                pending: Some(dummy_pending_cast(hidden, CardId(70_001), PlayerId(0))),
                remaining_life_payments: vec![2],
                resume_at_resolution_depth: 0,
            });

        for resume in resumes {
            state.pending_cost_move_resume = Some(resume);
            let authoritative_resume = serde_json::to_string(&state.pending_cost_move_resume)
                .expect("the authoritative cost continuation serializes");
            assert!(
                authoritative_resume.contains("70001"),
                "the authoritative continuation contains the private object ID"
            );
            if matches!(
                &state.pending_cost_move_resume,
                Some(PendingCostMoveResume::ManaAbilityPayment { .. })
            ) {
                assert!(
                    authoritative_resume.contains("Paused Cost Secret"),
                    "the mana continuation contains the private cost-payment LKI"
                );
            }

            let opponent_view = filter_state_for_viewer(&state, PlayerId(1));
            assert!(
                opponent_view.pending_cost_move_resume.is_none(),
                "a non-acting opponent must not receive a paused cost continuation"
            );
            assert!(
                opponent_view.pending_deferred_life_cost_resume.is_none(),
                "a viewer must not receive a deferred life-cost continuation"
            );
            let wire = serde_json::to_string(&opponent_view)
                .expect("the filtered multiplayer snapshot serializes");
            assert!(
                !wire.contains("\"pendingCostMoveResume\":{\"type\"")
                    && !wire.contains("\"pending_cost_move_resume\":{\"type\"")
                    && !wire.contains("\"pendingDeferredLifeCostResume\":{\"type\"")
                    && !wire.contains("\"pending_deferred_life_cost_resume\":{\"type\""),
                "the viewer snapshot must not serialize a paused continuation's IDs or LKI"
            );
        }

        assert!(
            state.pending_cost_move_resume.is_some(),
            "filtering must not alter the authoritative server continuation"
        );
        assert!(
            state.pending_deferred_life_cost_resume.is_some(),
            "filtering must not alter the authoritative deferred life-cost continuation"
        );
    }

    /// CR 400.2 + CR 608.2c: `pending_discard_batch` is the EFFECT layer's twin
    /// of the cost cursor above. It retains the object IDs of cards still in a
    /// HAND — a hidden zone — plus the instruction's pre-pause event span, so it
    /// must be absent from every viewer projection, including the projection of
    /// the player who owns the live replacement prompt. `hide_card` is an
    /// allowlist, so a new state carrier defaults to LEAKED and this has to be
    /// measured rather than assumed.
    ///
    /// REVERT PROBE (RUN, not reasoned): delete
    /// `filtered.pending_discard_batch = None;` from `filter_state_for_viewer`.
    /// Observed first failure — "viewer PlayerId(0) must not receive the parked
    /// discard batch". The later per-viewer and wire-string assertions never run
    /// (the first panic ends the test), so it is that one which discriminates.
    #[test]
    fn parked_discard_batch_is_absent_from_every_viewer_projection() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(70_007),
            PlayerId(0),
            "Hand Secret".to_string(),
            Zone::Hand,
        );
        state.pending_discard_batch =
            Some(Box::new(crate::types::game_state::PendingDiscardBatch {
                player: PlayerId(0),
                cursor: crate::types::game_state::DiscardBatchCursor::All {
                    remaining: vec![hidden],
                },
                completion: crate::types::game_state::PendingDiscardBatchCompletion::Standard,
                source_id: ObjectId(9_300),
                effect_kind: crate::types::ability::EffectKind::Discard,
                paused_card: crate::types::identifiers::ObjectIncarnationRef::of(hidden, 0),
                discard_frame: None,
                cause: crate::types::game_state::DiscardCause::Effect,
                fan_out: None,
                preceding_events: Vec::new(),
                occurrence_owner: Some(
                    crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction,
                ),
                noun: Some(crate::types::game_state::DiscardNoun::Unrestricted),
            }));
        state.clause_minimum_snapshot =
            Some(crate::types::game_state::ClauseMinimumSnapshot::default());

        let authoritative = serde_json::to_string(&state.pending_discard_batch)
            .expect("the authoritative batch serializes");
        assert!(
            authoritative.contains(&hidden.0.to_string()),
            "reach guard: the authoritative carrier really does hold the hand card's ID"
        );

        for viewer in [PlayerId(0), PlayerId(1)] {
            let view = filter_state_for_viewer(&state, viewer);
            assert!(
                view.pending_discard_batch.is_none(),
                "viewer {viewer:?} must not receive the parked discard batch"
            );
            assert!(
                view.clause_minimum_snapshot.is_none(),
                "viewer {viewer:?} must not receive the paused clause's private aggregate"
            );
            let wire = serde_json::to_string(&view).expect("the filtered snapshot serializes");
            assert!(
                !wire.contains("\"pendingDiscardBatch\":{")
                    && !wire.contains("\"pending_discard_batch\":{"),
                "viewer {viewer:?}'s snapshot must not serialize the carrier at all"
            );
        }

        assert!(
            state.pending_discard_batch.is_some(),
            "filtering must not alter the authoritative server carrier"
        );
    }

    /// CR 400.2: `pending_single_discard` names a card still in a HAND (a hidden
    /// zone) and must be absent from every viewer projection, mirroring
    /// `pending_discard_batch`. REVERT PROBE: delete
    /// `filtered.pending_single_discard = None;` from `filter_state_for_scope`.
    #[test]
    fn parked_single_discard_is_absent_from_every_viewer_projection() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(70_008),
            PlayerId(0),
            "Hand Secret".to_string(),
            Zone::Hand,
        );
        state.pending_single_discard =
            Some(Box::new(crate::types::game_state::PendingSingleDiscard {
                paused_card: crate::types::identifiers::ObjectIncarnationRef::of(hidden, 0),
                player: PlayerId(0),
                source_id: None,
            }));

        let authoritative = serde_json::to_string(&state.pending_single_discard)
            .expect("the authoritative carrier serializes");
        assert!(
            authoritative.contains(&hidden.0.to_string()),
            "reach guard: the authoritative carrier really does hold the hand card's ID"
        );

        for viewer in [PlayerId(0), PlayerId(1)] {
            let view = filter_state_for_viewer(&state, viewer);
            assert!(
                view.pending_single_discard.is_none(),
                "viewer {viewer:?} must not receive the parked single discard"
            );
            let wire = serde_json::to_string(&view).expect("the filtered snapshot serializes");
            assert!(
                !wire.contains("\"pendingSingleDiscard\":{")
                    && !wire.contains("\"pending_single_discard\":{"),
                "viewer {viewer:?}'s snapshot must not serialize the carrier at all"
            );
        }

        assert!(
            state.pending_single_discard.is_some(),
            "filtering must not alter the authoritative server carrier"
        );
    }

    /// CR 400.2 + CR 616.1: an exile-until replacement continuation carries
    /// hidden library order and is server-only for every viewer.
    #[test]
    fn parked_exile_from_top_until_is_absent_from_every_viewer_projection() {
        let mut state = GameState::new_two_player(42);
        let pending = create_object(
            &mut state,
            CardId(70_008),
            PlayerId(0),
            "Pending Secret".to_string(),
            Zone::Library,
        );
        let remaining = create_object(
            &mut state,
            CardId(70_009),
            PlayerId(0),
            "Remaining Secret".to_string(),
            Zone::Library,
        );
        state.pending_exile_from_top_until = Some(Box::new(
            crate::types::game_state::PendingExileFromTopUntil {
                pending_card: pending,
                remaining: vec![remaining],
                linked_batch: Vec::new(),
                cumulative: 0,
                hits: Vec::new(),
            },
        ));
        let authoritative = serde_json::to_string(&state.pending_exile_from_top_until)
            .expect("authoritative continuation serializes");
        assert!(authoritative.contains(&remaining.0.to_string()));

        for viewer in [PlayerId(0), PlayerId(1)] {
            let view = filter_state_for_viewer(&state, viewer);
            assert!(view.pending_exile_from_top_until.is_none());
            let wire = serde_json::to_string(&view).expect("filtered state serializes");
            assert!(
                !wire.contains("pendingExileFromTopUntil")
                    && !wire.contains("pending_exile_from_top_until")
            );
        }
        assert!(state.pending_exile_from_top_until.is_some());
    }

    /// CR 510.2 + CR 616.1: `pending_combat_lifelink` is the parked
    /// combat-damage batch. Its `batch_events` can carry effect events that
    /// `filter_events_for_viewer` redacts in the live stream — a hidden-zone
    /// `ZoneChanged` among them — and its `prevention_tally` names replacement
    /// sources, so it must be absent from every viewer projection including the
    /// choosing player's own.
    ///
    /// REVERT PROBE: delete `filtered.pending_combat_lifelink = None;` from
    /// `filter_state_for_viewer` — the first per-viewer assertion below fails.
    #[test]
    fn parked_combat_lifelink_is_absent_from_every_viewer_projection() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(70_017),
            PlayerId(0),
            "Library Secret".to_string(),
            Zone::Library,
        );
        let record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            hidden,
            Some(Zone::Library),
            Zone::Battlefield,
        );
        state.pending_combat_lifelink =
            Some(Box::new(crate::types::game_state::PendingCombatLifelink {
                damage_batch_id: Default::default(),
                remaining: std::collections::VecDeque::from(vec![
                    crate::types::game_state::PendingLifelinkGain {
                        controller: PlayerId(0),
                        amount: 3,
                        damage_source: Default::default(),
                    },
                ]),
                staged_gains: Vec::new(),
                awaiting_staged_gain: false,
                batch_events: vec![GameEvent::ZoneChanged {
                    object_id: hidden,
                    from: Some(Zone::Library),
                    to: Zone::Battlefield,
                    record: Box::new(record),
                }],
                damage_to_players: Vec::new(),
                prevention_tally: Vec::new(),
                sub_step: crate::types::game_state::CombatDamageSubStep::Regular,
                replacement: None,
                unpreventable_damage_riders: Vec::new(),
                phase_c_remnant: None,
            }));

        let authoritative = serde_json::to_string(&state.pending_combat_lifelink)
            .expect("the authoritative record serializes");
        assert!(
            authoritative.contains(&hidden.0.to_string()),
            "reach guard: the authoritative carrier really does hold the library card's ID"
        );

        for viewer in [PlayerId(0), PlayerId(1)] {
            let view = filter_state_for_viewer(&state, viewer);
            assert!(
                view.pending_combat_lifelink.is_none(),
                "viewer {viewer:?} must not receive the parked combat-damage batch"
            );
            let wire = serde_json::to_string(&view).expect("the filtered snapshot serializes");
            assert!(
                !wire.contains("\"pendingCombatLifelink\":{")
                    && !wire.contains("\"pending_combat_lifelink\":{"),
                "viewer {viewer:?}'s snapshot must not serialize the carrier at all"
            );
        }

        assert!(
            state.pending_combat_lifelink.is_some(),
            "filtering must not alter the authoritative server carrier"
        );
    }

    /// CR 605.4a + CR 117.3c (plan Step 6): the triggered-mana continuation and
    /// the trigger-construction priority recipient are trusted persistence
    /// authority. They must survive an authoritative round trip exactly, and
    /// must be absent from **every** viewer projection — including the
    /// projection of the player who owns the live prompt.
    ///
    /// Each carrier gets a distinct sentinel so the two redaction lines are
    /// independently revert-sensitive: deleting either clearing statement leaves
    /// its own sentinel (the private description string, or the exact nonactive
    /// `PlayerId`) reachable in a viewer snapshot while the other row still
    /// passes.
    #[test]
    fn triggered_mana_sidecar_and_construction_recipient_are_erased_from_every_viewer() {
        let (state, marker) = triggered_mana_projection_fixture();

        // Trusted persistence retains both authorities exactly, and the live
        // public prompt is unchanged.
        let trusted = serde_json::to_value(&state).expect("authoritative state serializes");
        assert!(
            trusted["pending_triggered_mana_resume"].is_object(),
            "trusted persistence must retain the triggered-mana continuation"
        );
        assert_eq!(
            trusted["pending_trigger_construction_priority_recipient"], 1,
            "trusted persistence must retain the exact carried recipient"
        );
        let trusted_text = serde_json::to_string(&state).expect("authoritative state serializes");
        assert!(
            trusted_text.contains(marker),
            "test precondition: the private sidecar payload is really present"
        );
        let restored: GameState =
            serde_json::from_value(trusted).expect("the authoritative state round-trips");
        assert_eq!(
            restored.pending_triggered_mana_resume, state.pending_triggered_mana_resume,
            "the sidecar and its rules-execution node must survive serde exactly"
        );
        assert_eq!(
            restored.pending_trigger_construction_priority_recipient,
            Some(PlayerId(1)),
            "the carried recipient must survive serde exactly"
        );

        // The prompt owner is P0; P1 is the carried recipient; P2 is an
        // unrelated opponent. None of them may receive either carrier.
        for viewer in [PlayerId(0), PlayerId(1), PlayerId(2)] {
            let filtered = filter_state_for_viewer(&state, viewer);
            assert!(
                filtered.pending_triggered_mana_resume.is_none(),
                "viewer {viewer:?} must not receive the triggered-mana continuation"
            );
            assert!(
                filtered
                    .pending_trigger_construction_priority_recipient
                    .is_none(),
                "viewer {viewer:?} must not receive the construction priority recipient"
            );
            let wire = serde_json::to_string(&filtered).expect("the filtered snapshot serializes");
            assert!(
                !wire.contains(marker),
                "viewer {viewer:?} snapshot leaked the private sidecar payload"
            );
            assert!(
                !wire.contains("pending_triggered_mana_resume")
                    && !wire.contains("pendingTriggeredManaResume")
                    && !wire.contains("pending_trigger_construction_priority_recipient")
                    && !wire.contains("pendingTriggerConstructionPriorityRecipient"),
                "viewer {viewer:?} snapshot leaked a carrier field name"
            );
            assert!(
                matches!(
                    filtered.waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                ),
                "the public prompt remains the complete viewer-facing surface"
            );
        }

        assert!(
            state.pending_triggered_mana_resume.is_some()
                && state.pending_trigger_construction_priority_recipient == Some(PlayerId(1)),
            "filtering must not alter the authoritative carriers"
        );
    }

    #[test]
    fn face_down_source_name_is_redacted_from_the_parked_mana_resume() {
        use crate::types::game_state::{
            CastPaymentMode, ManaAbilityResume, PendingManaAbility, WaitingFor,
        };

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(80_011),
            PlayerId(1),
            "Sneaky".to_string(),
            Zone::Battlefield,
        );
        let source_object = state.objects.get_mut(&source).unwrap();
        source_object.face_down = true;
        source_object.back_face = Some(crate::game::game_object::BackFaceData {
            name: "Sneaky".to_string(),
            ..Default::default()
        });
        let resume = ManaAbilityResume::OptionalEffectPayment {
            player: PlayerId(0),
            decision_subject_id: None,
            source_id: source,
            source_display_name: crate::types::display_only::DisplayOnly::new(Some(
                "Sneaky".to_string(),
            )),
            description: None,
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        state.waiting_for = WaitingFor::ManaAbilityManaPayment {
            player: PlayerId(0),
            pending_mana_ability: Box::new(PendingManaAbility {
                player: PlayerId(0),
                source_id: source,
                ability_index: None,
                rules_execution_node: None,
                ability_snapshot: None,
                granted_activation_payment: None,
                announced_source_incarnation: None,
                announced_usage_key: None,
                color_override: None,
                resume,
                cost_move_resume: None,
                selected_taps_for_mana: Vec::new(),
                chosen_tappers: None,
                chosen_discards: Vec::new(),
                chosen_mana_payment: None,
                payment_mode: CastPaymentMode::Auto,
                pinned_pool_units: Vec::new(),
                chosen_counter_counts: Vec::new(),
                chosen_x: None,
                collected_evidence: Vec::new(),
                chosen_exiled: Vec::new(),
                chosen_sacrificed_battlefield: Vec::new(),
                cost_paid_object: None,
                cost_removed_counters: None,
                batch_siblings: Vec::new(),
            }),
        };

        let projected = filter_state_for_viewer(&state, PlayerId(0));
        let WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        } = &projected.waiting_for
        else {
            panic!(
                "projection changed the mana prompt: {:?}",
                projected.waiting_for
            );
        };
        let ManaAbilityResume::OptionalEffectPayment {
            source_display_name,
            ..
        } = &pending_mana_ability.resume
        else {
            panic!("projection changed the mana resume");
        };
        assert!(
            source_display_name.is_none(),
            "a face-down source's captured name must not reach an opponent through the parked resume"
        );

        let WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        } = &state.waiting_for
        else {
            panic!("authoritative prompt changed");
        };
        let ManaAbilityResume::OptionalEffectPayment {
            source_display_name,
            ..
        } = &pending_mana_ability.resume
        else {
            panic!("authoritative resume changed");
        };
        assert_eq!(
            source_display_name.get().as_deref(),
            Some("Sneaky"),
            "the authoritative prompt keeps the captured name"
        );
    }

    #[test]
    fn optional_source_display_name_is_only_redacted_for_a_present_hidden_source() {
        for opponent_may in [false, true] {
            for (zone, exists, hidden) in [
                (Zone::Hand, true, true),
                (Zone::Graveyard, true, false),
                (Zone::Graveyard, false, false),
            ] {
                let mut state = GameState::new_two_player(42);
                let source = if exists {
                    create_object(
                        &mut state,
                        CardId(80_010),
                        PlayerId(1),
                        "Hidden Source".to_string(),
                        zone,
                    )
                } else {
                    ObjectId(80_010)
                };
                let captured = Some("Captured Name".to_string());
                state.waiting_for = if opponent_may {
                    WaitingFor::OpponentMayChoice {
                        player: PlayerId(0),
                        decision_subject_id: None,
                        source_id: source,
                        source_display_name: crate::types::display_only::DisplayOnly::new(
                            captured.clone(),
                        ),
                        description: None,
                        remaining: vec![PlayerId(1)],
                    }
                } else {
                    WaitingFor::OptionalEffectChoice {
                        player: PlayerId(0),
                        decision_subject_id: None,
                        source_id: source,
                        source_display_name: crate::types::display_only::DisplayOnly::new(
                            captured.clone(),
                        ),
                        description: None,
                        may_trigger_key: None,
                        same_card_may_trigger_choice_available: false,
                    }
                };

                let projected = filter_state_for_viewer(&state, PlayerId(0));
                let projected_name = match &projected.waiting_for {
                    WaitingFor::OptionalEffectChoice {
                        source_display_name,
                        ..
                    }
                    | WaitingFor::OpponentMayChoice {
                        source_display_name,
                        ..
                    } => source_display_name.get().clone(),
                    other => panic!("projection changed the prompt variant: {other:?}"),
                };
                assert_eq!(
                    projected_name,
                    (!hidden).then(|| "Captured Name".to_string()),
                    "a hidden present source is redacted; a public or absent one keeps its captured LKI name"
                );
                assert_eq!(
                    match &state.waiting_for {
                        WaitingFor::OptionalEffectChoice {
                            source_display_name,
                            ..
                        }
                        | WaitingFor::OpponentMayChoice {
                            source_display_name,
                            ..
                        } => source_display_name.get().clone(),
                        _ => unreachable!(),
                    },
                    captured,
                    "projection must not mutate the authoritative prompt"
                );
            }
        }
    }

    #[test]
    fn optional_decision_subject_identity_is_projected_for_both_prompt_siblings() {
        for opponent_may in [false, true] {
            for (zone, face_down, subject_exists, visible) in [
                (Zone::Exile, false, true, true),
                (Zone::Library, false, true, false),
                (Zone::Hand, false, true, false),
                (Zone::Exile, true, true, false),
                (Zone::Exile, false, false, false),
            ] {
                let mut state = GameState::new_two_player(42);
                let source = create_object(
                    &mut state,
                    CardId(80_000),
                    PlayerId(0),
                    "Public Source".to_string(),
                    Zone::Battlefield,
                );
                let subject = if subject_exists {
                    let subject = create_object(
                        &mut state,
                        CardId(80_001),
                        PlayerId(1),
                        "Private Subject".to_string(),
                        zone,
                    );
                    state.objects.get_mut(&subject).unwrap().face_down = face_down;
                    subject
                } else {
                    ObjectId(80_001)
                };
                state.waiting_for = if opponent_may {
                    WaitingFor::OpponentMayChoice {
                        player: PlayerId(0),
                        decision_subject_id: Some(subject),
                        source_id: source,
                        source_display_name: Default::default(),
                        description: None,
                        remaining: vec![PlayerId(1)],
                    }
                } else {
                    WaitingFor::OptionalEffectChoice {
                        player: PlayerId(0),
                        decision_subject_id: Some(subject),
                        source_id: source,
                        source_display_name: Default::default(),
                        description: None,
                        may_trigger_key: None,
                        same_card_may_trigger_choice_available: false,
                    }
                };

                let projected = filter_state_for_viewer(&state, PlayerId(0));
                let projected_subject = match &projected.waiting_for {
                    WaitingFor::OptionalEffectChoice {
                        decision_subject_id,
                        ..
                    }
                    | WaitingFor::OpponentMayChoice {
                        decision_subject_id,
                        ..
                    } => *decision_subject_id,
                    other => panic!("projection changed the prompt variant: {other:?}"),
                };
                assert_eq!(projected_subject, visible.then_some(subject));
                assert!(
                    matches!(
                        state.waiting_for,
                        WaitingFor::OptionalEffectChoice {
                            decision_subject_id: Some(id),
                            ..
                        } | WaitingFor::OpponentMayChoice {
                            decision_subject_id: Some(id),
                            ..
                        } if id == subject
                    ),
                    "viewer projection must not mutate authoritative state"
                );

                let wire = serde_json::to_value(&projected.waiting_for)
                    .expect("projected prompt serializes");
                if visible {
                    assert_eq!(wire["data"]["decision_subject_id"], subject.0);
                } else {
                    assert!(
                        wire["data"].get("decision_subject_id").is_none(),
                        "redacted optional subject must not cross the viewer wire: {wire}"
                    );
                }
            }
        }
    }

    /// A three-player authoritative state carrying both Step-6 authorities:
    /// a live `TriggeredManaResume` whose pending context holds a private
    /// description sentinel and a real `TriggeredMana` rules-execution node plus
    /// an accepted tail, and a construction recipient naming nonactive P1 while
    /// P0 owns the live prompt. Returns the private sentinel.
    fn triggered_mana_projection_fixture() -> (GameState, &'static str) {
        use crate::game::triggers::{PendingTrigger, PendingTriggerContext};
        use crate::types::ability::QuantityExpr;
        use crate::types::game_state::{
            ManaTriggerFixedPointResume, TriggeredManaResume, TriggeredManaStage,
        };
        use crate::types::resolved_commands::{RulesExecutionNodeRef, SettlementNodeOrdinal};

        const MARKER: &str = "SIDECAR-PRIVATE-ORACLE-SENTINEL";

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.next_object_id = 70_501;
        let hidden = create_object(
            &mut state,
            CardId(70_501),
            PlayerId(0),
            "Hidden Sidecar Source".to_string(),
            Zone::Battlefield,
        );
        let work = |description: &str| {
            let mut pending = PendingTrigger::ordinary(
                hidden,
                PlayerId(0),
                None,
                Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    Vec::new(),
                    hidden,
                    PlayerId(0),
                )),
                1,
            );
            pending.description = Some(description.to_string());
            PendingTriggerContext::single(pending)
        };

        state.pending_triggered_mana_resume = Some(Box::new(TriggeredManaResume {
            current: Box::new(work(MARKER)),
            current_override: None,
            rules_execution_node: RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(3)),
            accepted_tail: vec![work("accepted tail")],
            collected_batches: Vec::new(),
            outer_resume: ManaTriggerFixedPointResume::Parent,
            stage: TriggeredManaStage::ResolvingBody,
        }));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));
        state.waiting_for = WaitingFor::OptionalEffectChoice {
            player: PlayerId(0),
            decision_subject_id: None,
            source_id: hidden,
            source_display_name: Default::default(),
            description: Some("Accepted triggered mana may".to_string()),
            may_trigger_key: None,
            same_card_may_trigger_choice_available: false,
        };
        (state, MARKER)
    }

    #[test]
    fn active_search_grants_only_exact_incarnation_and_filters_event_by_latched_audience() {
        let mut state = GameState::new_two_player(7);
        let looked = create_object(
            &mut state,
            CardId(91),
            PlayerId(1),
            "Looked Card".to_string(),
            Zone::Library,
        );
        let unlooked = create_object(
            &mut state,
            CardId(92),
            PlayerId(1),
            "Unlooked Card".to_string(),
            Zone::Library,
        );
        let exact = ObjectIncarnationRef::from_object(&state.objects[&looked]);
        state.active_library_searches.insert(
            ActiveLibrarySearch::try_new(
                PlayerId(0),
                PlayerId(1),
                Some(PlayerId(1)),
                vec![PlayerId(0)],
                vec![(PlayerId(1), Zone::Library, exact)],
            )
            .unwrap(),
        );
        let event = GameEvent::HiddenSearchViewed {
            searcher: PlayerId(0),
            cards: vec![capture_library_search_card_view(&state.objects[&looked])],
            audience: vec![PlayerId(0)],
        };

        let searcher_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(searcher_view.objects[&looked].name, "Looked Card");
        assert_eq!(searcher_view.objects[&unlooked].name, HIDDEN_CARD_NAME);
        assert_eq!(
            filter_events_for_viewer(std::slice::from_ref(&event), &state, PlayerId(0)),
            vec![event.clone()]
        );
        assert!(filter_events_for_viewer(&[event], &state, PlayerId(1)).is_empty());

        state.objects.get_mut(&looked).unwrap().incarnation += 1;
        let reincarnated_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(reincarnated_view.objects[&looked].name, HIDDEN_CARD_NAME);
    }

    #[test]
    fn hidden_search_event_visibility_is_scoped_per_card() {
        let mut state = GameState::new_two_player(7);
        let first = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "First Hidden Card".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(102),
            PlayerId(1),
            "Second Hidden Card".to_string(),
            Zone::Library,
        );
        let mut first_record =
            state.objects[&first].snapshot_for_zone_change(first, Some(Zone::Library), Zone::Exile);
        first_record
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        let mut second_record = state.objects[&second].snapshot_for_zone_change(
            second,
            Some(Zone::Library),
            Zone::Exile,
        );
        second_record
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        let events = vec![
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                cards: vec![capture_library_search_card_view(&state.objects[&first])],
                audience: vec![PlayerId(0)],
            },
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(1),
                cards: vec![capture_library_search_card_view(&state.objects[&second])],
                audience: vec![PlayerId(1)],
            },
            GameEvent::ZoneChanged {
                object_id: first,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(first_record),
            },
            GameEvent::ZoneChanged {
                object_id: second,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(second_record),
            },
        ];
        let first_view = filter_events_for_viewer(&events, &state, PlayerId(0));
        let second_view = filter_events_for_viewer(&events, &state, PlayerId(1));
        assert!(first_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == first
        )));
        assert!(!first_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == second
        )));
        assert!(second_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == second
        )));
        assert!(!second_view.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == first
        )));
    }

    #[test]
    fn context_free_zone_change_keeps_hidden_search_snapshots_aligned() {
        let mut state = GameState::new_two_player(7);
        let hidden = create_object(
            &mut state,
            CardId(106),
            PlayerId(1),
            "Hidden Search Card".to_string(),
            Zone::Library,
        );
        let public_id = ObjectId(99);
        let mut public_record = crate::types::game_state::ZoneChangeRecord::test_minimal(
            public_id,
            Some(Zone::Hand),
            Zone::Graveyard,
        );
        public_record.name = "Public Legacy Event".to_string();
        public_record.owner = PlayerId(1);
        public_record.arrival.owner = PlayerId(1);

        let mut hidden_record = state.objects[&hidden].snapshot_for_zone_change(
            hidden,
            Some(Zone::Library),
            Zone::Exile,
        );
        hidden_record
            .trigger_source_context
            .as_mut()
            .expect("library snapshot carries source context")
            .face_down = true;

        let events = vec![
            GameEvent::ZoneChanged {
                object_id: public_id,
                from: Some(Zone::Hand),
                to: Zone::Graveyard,
                record: Box::new(public_record),
            },
            GameEvent::ZoneChanged {
                object_id: hidden,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(hidden_record),
            },
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                cards: vec![capture_library_search_card_view(&state.objects[&hidden])],
                audience: vec![PlayerId(0)],
            },
        ];

        let visible = filter_events_for_viewer(&events, &state, PlayerId(0));
        assert!(matches!(
            visible.first(),
            Some(GameEvent::ZoneChanged { object_id, .. }) if *object_id == public_id
        ));
        assert!(!visible.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == hidden
        )));
        assert!(visible.iter().any(|event| matches!(
            event,
            GameEvent::HiddenSearchViewed { audience, .. }
                if audience.as_slice() == [PlayerId(0)]
        )));
        assert_eq!(visible.len(), 2);
    }

    #[test]
    fn hidden_search_audience_follows_exact_zone_lineage_not_reused_object_id() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 7);
        let object_id = create_object(
            &mut state,
            CardId(103),
            PlayerId(1),
            "Reused Hidden Card".to_string(),
            Zone::Library,
        );
        // Keep the library genuinely multi-card so the production shuffle
        // helper emits the same CR 701.24a boundary as a real game.
        let _shuffle_witness = create_object(
            &mut state,
            CardId(104),
            PlayerId(1),
            "Shuffle Witness".to_string(),
            Zone::Library,
        );
        let unrelated_id = create_object(
            &mut state,
            CardId(105),
            PlayerId(2),
            "Unrelated Library Card".to_string(),
            Zone::Library,
        );
        // Ordinary SearchLibrary does not create durable ProductKnowledge.
        // This guard makes the regression depend on the transient boundary
        // generation rather than on remembered library facts.
        assert!(
            (0..3).all(|viewer| { !state.viewer_knows_card_identity(PlayerId(viewer), object_id) })
        );
        let unrelated_generation = state.library_knowledge_boundary_generation(PlayerId(2));

        let mut unrelated_record = state.objects[&unrelated_id].snapshot_for_zone_change(
            unrelated_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        unrelated_record
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut unrelated_record);

        let identity_a = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let search_view = capture_library_search_card_view(&state.objects[&object_id]);
        let mut record_a = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        record_a
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_a);

        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let identity_b = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let mut record_b = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Exile),
            Zone::Hand,
        );
        record_b
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_b);

        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        state.advance_library_knowledge_epoch(PlayerId(1));
        let generation_after_return_to_library =
            state.library_knowledge_boundary_generation(PlayerId(1));
        assert_ne!(generation_after_return_to_library, 0);
        let mut record_c_to_library = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Hand),
            Zone::Library,
        );
        record_c_to_library
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_c_to_library);

        // This is the silent boundary: it advances the action-scoped generation
        // without emitting a ZoneChanged or ShuffledLibrary event.
        let generation_before_reorder = state.library_knowledge_boundary_generation(PlayerId(1));
        crate::game::zones::reorder_within_library(
            &mut state,
            PlayerId(1),
            &[_shuffle_witness],
            Some(0),
        );
        let generation_after_reorder = state.library_knowledge_boundary_generation(PlayerId(1));
        assert_ne!(generation_before_reorder, generation_after_reorder);
        assert_eq!(
            unrelated_generation,
            state.library_knowledge_boundary_generation(PlayerId(2))
        );
        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let identity_d = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let post_reorder_search = capture_library_search_card_view(&state.objects[&object_id]);
        let mut record_d_to_exile = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        record_d_to_exile
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_d_to_exile);

        // Reusing the same ObjectId without a contiguous incarnation edge must
        // remain isolated from both search audiences.
        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let identity_e = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let mut record_e = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        record_e
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_e);

        let events = vec![
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(2),
                cards: vec![capture_library_search_card_view(
                    &state.objects[&unrelated_id],
                )],
                audience: vec![PlayerId(2)],
            },
            GameEvent::ZoneChanged {
                object_id: unrelated_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(unrelated_record),
            },
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                cards: vec![search_view],
                audience: vec![PlayerId(0)],
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(record_a),
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Exile),
                to: Zone::Hand,
                record: Box::new(record_b),
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Library,
                record: Box::new(record_c_to_library),
            },
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(2),
                cards: vec![post_reorder_search],
                audience: vec![PlayerId(2)],
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(record_d_to_exile),
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(record_e),
            },
        ];

        let viewer_events = filter_events_for_viewer(&events, &state, PlayerId(0));
        let owner_events = filter_events_for_viewer(&events, &state, PlayerId(1));
        let post_reorder_searcher_events = filter_events_for_viewer(&events, &state, PlayerId(2));
        let spectator_events = filter_events_for_viewer(&events, &state, PlayerId(u8::MAX));
        assert!(viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_a)
        )));
        assert!(viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, from: Some(Zone::Exile), to: Zone::Hand, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_b)
        )));
        assert!(!viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(!viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_e)
        )));
        assert!(post_reorder_searcher_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(!post_reorder_searcher_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_e)
        )));
        assert!(!owner_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(!spectator_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(post_reorder_searcher_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id: event_object_id, .. }
                if *event_object_id == unrelated_id
        )));
    }

    #[test]
    fn hidden_search_audience_rejects_stale_lineage_after_shuffle() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 7);
        let object_id = create_object(
            &mut state,
            CardId(106),
            PlayerId(1),
            "Shuffled Hidden Card".to_string(),
            Zone::Library,
        );
        let _witness = create_object(
            &mut state,
            CardId(107),
            PlayerId(1),
            "Shuffle Witness".to_string(),
            Zone::Library,
        );
        // The ordinary hidden search has no durable ProductKnowledge fact;
        // the production shuffle must be witnessed by the transient seam.
        assert!(
            (0..3).all(|viewer| { !state.viewer_knows_card_identity(PlayerId(viewer), object_id) })
        );

        let identity_a = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let search_view = capture_library_search_card_view(&state.objects[&object_id]);
        let mut record_a = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        record_a
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_a);

        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let identity_b = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let mut record_b = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Exile),
            Zone::Hand,
        );
        record_b
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_b);

        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let _identity_c = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        state.advance_library_knowledge_epoch(PlayerId(1));
        let mut record_c_to_library = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Hand),
            Zone::Library,
        );
        record_c_to_library
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_c_to_library);

        let generation_before_shuffle = state.library_knowledge_boundary_generation(PlayerId(1));
        let mut shuffle_events = Vec::new();
        crate::game::effects::change_zone::shuffle_library(
            &mut state,
            PlayerId(1),
            &mut shuffle_events,
        );
        assert_eq!(
            shuffle_events,
            vec![GameEvent::PlayerPerformedAction {
                player_id: PlayerId(1),
                action: PlayerActionKind::ShuffledLibrary,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            }]
        );
        assert_ne!(
            generation_before_shuffle,
            state.library_knowledge_boundary_generation(PlayerId(1))
        );

        state.objects.get_mut(&object_id).unwrap().incarnation += 1;
        let identity_d = ObjectIncarnationRef::from_object(&state.objects[&object_id]);
        let post_shuffle_search = capture_library_search_card_view(&state.objects[&object_id]);
        let mut record_d_to_exile = state.objects[&object_id].snapshot_for_zone_change(
            object_id,
            Some(Zone::Library),
            Zone::Exile,
        );
        record_d_to_exile
            .trigger_source_context
            .as_mut()
            .expect("zone-change snapshot carries source context")
            .face_down = true;
        crate::game::restrictions::record_zone_change(&mut state, &mut record_d_to_exile);

        let events = [
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(0),
                cards: vec![search_view],
                audience: vec![PlayerId(0)],
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(record_a),
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Exile),
                to: Zone::Hand,
                record: Box::new(record_b),
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Library,
                record: Box::new(record_c_to_library),
            },
            shuffle_events[0].clone(),
            GameEvent::HiddenSearchViewed {
                searcher: PlayerId(2),
                cards: vec![post_shuffle_search],
                audience: vec![PlayerId(2)],
            },
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Exile,
                record: Box::new(record_d_to_exile),
            },
        ];

        let viewer_events = filter_events_for_viewer(&events, &state, PlayerId(0));
        let owner_events = filter_events_for_viewer(&events, &state, PlayerId(1));
        let post_shuffle_searcher_events = filter_events_for_viewer(&events, &state, PlayerId(2));
        let spectator_events = filter_events_for_viewer(&events, &state, PlayerId(u8::MAX));
        assert!(viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_a)
        )));
        assert!(viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, from: Some(Zone::Exile), to: Zone::Hand, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_b)
        )));
        assert!(!viewer_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(post_shuffle_searcher_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(!owner_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                .trigger_source_context
                .as_ref()
                .is_some_and(|context| context.identity.reference == identity_d)
        )));
        assert!(!spectator_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { record, to: Zone::Exile, .. }
                if record
                .trigger_source_context
                .as_ref()
                .is_some_and(|context| context.identity.reference == identity_d)
        )));
    }

    #[test]
    fn hidden_search_snapshot_captures_current_front_and_back_faces() {
        let mut state = GameState::new_two_player(7);
        let card = create_object(
            &mut state,
            CardId(93),
            PlayerId(1),
            "Front Face".to_string(),
            Zone::Library,
        );
        let front_ref = crate::types::card::PrintedCardRef {
            oracle_id: "front-oracle".to_string(),
            face_name: "Front Face".to_string(),
        };
        let current_ref = crate::types::card::PrintedCardRef {
            oracle_id: "current-oracle".to_string(),
            face_name: "Current Face".to_string(),
        };
        let back_ref = crate::types::card::PrintedCardRef {
            oracle_id: "back-oracle".to_string(),
            face_name: "Back Face".to_string(),
        };
        {
            let object = state.objects.get_mut(&card).unwrap();
            object.base_name = "Front Face".to_string();
            object.base_printed_ref = Some(front_ref.clone());
            object.name = "Current Face".to_string();
            object.printed_ref = Some(current_ref.clone());
            let mut back = snapshot_object_face(object);
            back.name = "Back Face".to_string();
            back.printed_ref = Some(back_ref.clone());
            object.back_face = Some(back);
        }

        let snapshot = capture_library_search_card_view(&state.objects[&card]);

        assert_eq!(
            snapshot.identity,
            ObjectIncarnationRef::from_object(&state.objects[&card])
        );
        assert_eq!(snapshot.current_face.name, "Current Face");
        assert_eq!(snapshot.current_face.printed_ref, Some(current_ref));
        assert_eq!(snapshot.front_face.name, "Front Face");
        assert_eq!(snapshot.front_face.printed_ref, Some(front_ref));
        let back = snapshot.back_face.expect("stored back face is captured");
        assert_eq!(back.name, "Back Face");
        assert_eq!(back.printed_ref, Some(back_ref));
    }

    // ── item-4 C2b row D5-h — the offer's own `declaration` never crosses the viewer boundary
    //    carrying an object identity the viewer may not see ──

    const D5H_PROPOSER: PlayerId = PlayerId(0);
    const D5H_VIEWER: PlayerId = PlayerId(1);

    /// One `LoopShortcut` offer whose declaration carries whatever `decisions` builds from the
    /// HIDDEN card's id and the fixture's slot. The card sits in the PROPOSER's hand, so the
    /// non-proposer viewer cannot privately view its owner and `target_hidden` answers `true`
    /// for it.
    ///
    /// EVERY arm of D5-h and D5-h/2 mints through here, so the fixture spells the
    /// `WaitingFor::LoopShortcut` anchor exactly once (this is a counted site in
    /// `tests/integration/loop_shortcut_offer_writer_census.rs`, which pins the per-file
    /// multiset — a second literal in this file would fail that row).
    fn d5h_offer_decisions(
        decisions: impl FnOnce(
            ObjectId,
            &crate::analysis::decision_template::DecisionSlot,
        ) -> Vec<crate::analysis::decision_template::PinnedDecision>,
    ) -> GameState {
        d5h_offer_decisions_slotted(|_hidden| d5h_public_slot_source(), decisions)
    }

    /// The `DecisionSlot` source every pre-existing arm of this fixture family uses: an identity
    /// naming no occupant of a private zone, so the slot leg of `pins_name_hidden_source` answers
    /// `false` for it on every carrier.
    fn d5h_public_slot_source() -> crate::analysis::decision_template::DecisionSource {
        crate::types::game_state::YieldTarget::ThisObject {
            source_id: ObjectId(777),
            incarnation: Some(1),
            trigger_description: None,
        }
    }

    /// [`d5h_offer_decisions`] with the fixture's `DecisionSlot` source under the caller's
    /// control, so an arm can put the HIDDEN card in the slot the schema co-publishes. The
    /// wrapper above passes today's source, so every existing arm is unchanged.
    fn d5h_offer_decisions_slotted(
        slot_source: impl FnOnce(ObjectId) -> crate::analysis::decision_template::DecisionSource,
        decisions: impl FnOnce(
            ObjectId,
            &crate::analysis::decision_template::DecisionSlot,
        ) -> Vec<crate::analysis::decision_template::PinnedDecision>,
    ) -> GameState {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionPoint, DecisionPointKind,
            DecisionSlot, DecisionTemplate, IterationCount, ReplayMode, ShortcutDecisionSchema,
        };
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(4242),
            D5H_PROPOSER,
            "Secret Card".to_string(),
            Zone::Hand,
        );
        let slot = DecisionSlot::first(slot_source(hidden), ChoicePoint::AnnouncedTarget);
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer: D5H_PROPOSER,
            predicted_winner: None,
            certificate: crate::analysis::loop_check::LoopCertificate {
                unbounded: vec![],
                rising: vec![],
                win_kind: Some(crate::analysis::loop_check::WinKind::LethalDamage),
                win_kind_at: None,
                mandatory: false,
                residual_board_delta: crate::analysis::resource::BoardDelta::default(),
                per_cycle: None,
                period_objects: Default::default(),
            },
            schema: ShortcutDecisionSchema {
                suggested_declaration: None,
                leading_aims: Vec::new(),
                iteration_count: IterationCount::Fixed(3),
                repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
                deliverable_capacity: 3,
                headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
                points: vec![DecisionPoint {
                    slot: slot.clone(),
                    kind: DecisionPointKind::Targets {
                        legal_targets: vec![crate::types::ability::TargetRef::Player(D5H_VIEWER)],
                        min_targets: 1,
                        max_targets: 1,
                        ordered: false,
                    },
                }],
                convoke_tappable_count: 0,
            },
            declaration: Some(DecisionTemplate {
                owner: D5H_PROPOSER,
                decisions: decisions(hidden, &slot),
                replay: ReplayMode::Scheduled {
                    count: IterationCount::Fixed(3),
                },
                key: DecisionGroupKey::from_sources(&[slot.source], DecisionKind::LoopChoice),
            }),
            counted_take: Default::default(),
            period: Default::default(),
        };
        state
    }

    /// The ONE-pin shorthand D5-h uses: a single `PinnedDecision::Targets` carrying `pins`.
    fn d5h_offer(
        pins: impl FnOnce(ObjectId) -> Vec<crate::analysis::decision_template::TargetPin>,
    ) -> GameState {
        use crate::analysis::decision_template::PinnedDecision;
        d5h_offer_decisions(|hidden, slot| {
            vec![PinnedDecision::Targets {
                slot: slot.clone(),
                targets: pins(hidden),
            }]
        })
    }

    /// The declaration AS PROJECTED for `viewer`. Both arms of D5-h read through here, so the
    /// read also spells the census anchor exactly once.
    fn d5h_projected_offer(
        state: &GameState,
        viewer: PlayerId,
    ) -> (
        Option<crate::analysis::decision_template::DecisionTemplate>,
        crate::analysis::decision_template::ShortcutDecisionSchema,
    ) {
        match filter_state_for_viewer(state, viewer).waiting_for {
            WaitingFor::LoopShortcut {
                declaration,
                schema,
                ..
            } => (declaration, schema),
            other => panic!("the fixture parks on the CR 733.2a offer, got {other:?}"),
        }
    }

    fn d5h_projected_declaration(
        state: &GameState,
        viewer: PlayerId,
    ) -> Option<crate::analysis::decision_template::DecisionTemplate> {
        d5h_projected_offer(state, viewer).0
    }

    /// **Row D5-h — a `ByIdentity` pin naming a hidden object drops the WHOLE declaration for a
    /// non-proposer viewer.**
    ///
    /// CR 733.2b gives each other player the right to "shorten [the proposal] by naming a place
    /// where they will make a game choice that's different than what's been proposed" — so what
    /// they receive must be the whole proposal or none of it. A partially-redacted pin set would
    /// show a sequence the proposer never suggested, which is why this is ALL-OR-NOTHING rather
    /// than a per-pin filter. A `TargetPin::Player` travels unredacted because seat identity is
    /// public IN THIS ENGINE — no CR rule states that, and the redaction comment says so; CR
    /// 115.2 only establishes that a seat can be a targeted (hence pinnable) value.
    ///
    /// # This path is UNREACHABLE through today's publisher, and the row says so
    ///
    /// `announced_target_pins` mints `ByIdentity` only for `TargetRef::Object`, and the
    /// bounded publisher's own conjuncts (`TargetAnnouncement::Chosen`, and player-valued legal
    /// sets on every tracked board — measured `any ByIdentity pin? false` on all five drives)
    /// keep object pins out of a published slot today. The row exists so a publisher relaxation
    /// cannot silently open the leak; it is not evidence that the leak is live.
    ///
    /// # Non-vacuity
    ///
    /// The all-`Player` arm is the paired positive from the SAME fixture one pin apart: a
    /// redactor that dropped EVERY declaration would satisfy the hidden arm and fail this one.
    /// The proposer's own projection is asserted too, so "drop it for everybody" fails twice.
    ///
    /// REVERT-PROBE: make the redaction's `TargetPin::ByIdentity(_)` arm answer `false` (pass
    /// through unfiltered) ⇒ the hidden arm's `is_none()` flips while both positives stay green.
    ///
    /// *What wrong implementation would still pass this row?* One that redacts the declaration
    /// but leaks the same identity through `schema.points` — that surface has its own row,
    /// `loop_shortcut_schema_redacts_hidden_targets_for_non_controller`.
    #[test]
    fn d5h_a_hidden_object_pin_drops_the_whole_declaration_for_a_non_proposer() {
        use crate::analysis::decision_template::TargetPin;

        // ── the hidden arm ──
        let hidden_state = d5h_offer(|hidden| {
            vec![
                TargetPin::ByIdentity(crate::types::game_state::YieldTarget::ThisObject {
                    source_id: hidden,
                    incarnation: Some(1),
                    trigger_description: None,
                }),
                TargetPin::Player(D5H_VIEWER),
            ]
        });
        // Reach-guards: the UNPROJECTED offer really carries a declaration (else `is_none()`
        // below would be satisfied by a fixture that never had one), and the viewer really is a
        // non-proposer (else the redaction block never runs at all).
        assert!(
            d5h_projected_declaration(&hidden_state, D5H_PROPOSER).is_some(),
            "reach-guard + positive: the PROPOSER's own projection keeps the declaration, so the \
             drop below is keyed to the viewer boundary rather than to the fixture"
        );
        assert_ne!(D5H_VIEWER, D5H_PROPOSER);
        assert!(
            d5h_projected_declaration(&hidden_state, D5H_VIEWER).is_none(),
            "CR 733.2b: one pin naming an object this viewer may not see drops the ENTIRE \
             declaration — a partial pin set would state a proposal that was never made"
        );

        // ── the paired positive: every pin is a seat, which carries no hidden identity ──
        let public_state = d5h_offer(|_hidden| vec![TargetPin::Player(D5H_VIEWER)]);
        assert_eq!(
            d5h_projected_declaration(&public_state, D5H_VIEWER),
            d5h_projected_declaration(&public_state, D5H_PROPOSER),
            "an all-seat declaration is public and reaches the opponent UNCHANGED — without this \
             arm a redactor that dropped everything would pass the hidden arm above"
        );
        assert!(
            d5h_projected_declaration(&public_state, D5H_VIEWER).is_some(),
            "and it is genuinely present, not two matching `None`s"
        );
    }

    /// **Row D5-h/2 — the ACROSS-PIN axis: a declaration whose FIRST pin is public and whose
    /// SECOND names a hidden object still drops WHOLE.**
    ///
    /// D5-h above and both integration rows build a ONE-element `decisions` vector, and on a
    /// one-element vector `pins.iter().any(..)` and `pins.iter().all(..)` are the same function —
    /// so the PIN-LEVEL quantifier of `pins_name_hidden_source` was discriminated by no row in the
    /// tree (measured: flipping the OUTER `any` to `all` left lib and integration fully green).
    /// CR 733.2b is all-or-nothing across the WHOLE pin set, not within one pin: a declaration
    /// that survives because only *some* of its pins name hidden objects states a proposal that
    /// was never made.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The PUBLIC pin is FIRST, so an implementation that stops at the first pin — `all(..)`, or a
    /// `decisions.first()` peek — keeps the declaration and fails the negative below. Paired
    /// positives: the proposer's own projection keeps it, and an all-public TWO-pin declaration
    /// reaches the non-proposer unchanged, so a redactor that dropped every multi-pin declaration
    /// fails here. The pin count and the first pin's variant are asserted on the projected
    /// proposer copy, so a fixture that silently built one pin (or a hidden first pin) cannot
    /// satisfy the negative for the wrong reason.
    ///
    /// REVERT-PROBE (measured both directions, `item4-run/t-r0-fold/REPORT.md`): outer
    /// `pins.iter().any` -> `.all` in `pins_name_hidden_source` ⇒ this row FAILS while every other
    /// row in `game::visibility::tests` stays green; restored ⇒ it passes.
    #[test]
    fn d5h2_a_public_pin_ahead_of_a_hidden_one_still_drops_the_whole_declaration() {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionSlot, PinnedDecision, TargetPin,
        };
        use crate::types::mana::ManaColor;

        // ── the hostile arm: pin 1 carries no identity, pin 2 names the hidden hand card ──
        let hidden_state = d5h_offer_decisions(|hidden, slot| {
            vec![
                // CR 608.2d: a colour choice is not the announcement the helper publishes, so it
                // mints its own slot from that source at its own point; the `Targets` sibling
                // below does mean the published choice and keeps the helper's slot.
                PinnedDecision::ManaColor {
                    slot: DecisionSlot::first(slot.source.clone(), ChoicePoint::ManaColor),
                    color: ManaColor::Blue,
                },
                PinnedDecision::Targets {
                    slot: slot.clone(),
                    targets: vec![TargetPin::ByIdentity(
                        crate::types::game_state::YieldTarget::ThisObject {
                            source_id: hidden,
                            incarnation: Some(1),
                            trigger_description: None,
                        },
                    )],
                },
            ]
        });
        let proposer_copy = d5h_projected_declaration(&hidden_state, D5H_PROPOSER)
            .expect("reach-guard + positive: the PROPOSER's own projection keeps the declaration");
        assert_eq!(
            proposer_copy.decisions.len(),
            2,
            "reach-guard: the fixture really carries TWO pins — `any` and `all` are the same \
             function on a one-pin vector, which is why this row exists"
        );
        assert!(
            matches!(proposer_copy.decisions[0], PinnedDecision::ManaColor { .. }),
            "reach-guard: the FIRST pin carries no hidden identity, so a check that stops at \
             `decisions[0]` must look further to answer correctly"
        );
        assert!(
            d5h_projected_declaration(&hidden_state, D5H_VIEWER).is_none(),
            "CR 733.2b: ONE pin naming an object this viewer may not see drops the ENTIRE \
             declaration, however many public pins precede it"
        );

        // ── the paired positive: the SAME two-pin shape with no hidden identity travels whole ──
        let public_state = d5h_offer_decisions(|_hidden, slot| {
            vec![
                PinnedDecision::ManaColor {
                    slot: slot.clone(),
                    color: ManaColor::Blue,
                },
                PinnedDecision::Targets {
                    slot: slot.clone(),
                    targets: vec![TargetPin::Player(D5H_VIEWER)],
                },
            ]
        });
        assert_eq!(
            d5h_projected_declaration(&public_state, D5H_VIEWER),
            d5h_projected_declaration(&public_state, D5H_PROPOSER),
            "a two-pin declaration with no hidden identity reaches the opponent UNCHANGED — \
             without this arm a redactor that dropped every multi-pin declaration would pass the \
             negative above"
        );
        assert!(
            d5h_projected_declaration(&public_state, D5H_VIEWER).is_some(),
            "and it is genuinely present, not two matching `None`s"
        );
    }

    /// **Row R1-k — the WITHIN-RANKING axis: a public subject ahead of a hidden one inside
    /// ONE `Scheduled` pin still drops the WHOLE declaration.**
    ///
    /// This is `d5h2`'s shape one level further down. `d5h2` is a public *pin* ahead of a
    /// hidden one; this is a public *subject* ahead of a hidden one inside a single pin —
    /// which the `Ranking` parameterization newly makes possible. The redaction walk must
    /// descend into every subject of every step, not stop at the head the current episode
    /// would resolve: the whole ranking travels with the projected declaration CR 733.2b
    /// lets the responder accept or shorten even though the drive resolves only the head, so
    /// a hidden identity there leaks on exactly the same footing as one in the head.
    ///
    /// # Coverage this row creates rather than repeats
    ///
    /// `TargetPin::Scheduled` has exactly ONE occurrence in this file — the production arm
    /// inside `pins_name_hidden_source` — and zero in its tests, so before this row NOTHING
    /// in the tree failed for either mutation below.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The PUBLIC subject is FIRST, so a walk that reads only `head()` keeps the declaration
    /// and fails the negative. Paired positives: the proposer's own projection keeps it in
    /// the hidden arm, and an ALL-PUBLIC two-subject ranking on the same board reaches the
    /// non-proposer unchanged — so a redactor that dropped every ranked declaration fails
    /// here. The head's publicness is asserted structurally on the proposer's copy, so a
    /// fixture that silently built a hidden head cannot satisfy the negative for the wrong
    /// reason.
    ///
    /// REVERT-PROBES: (a) walk only `ranking.head()` instead of `iter()` ⇒ the hidden TAIL is
    /// never seen ⇒ the declaration survives for the non-proposer ⇒ FAILS; (b) write
    /// `AnnouncementSubject::Object(_) => false` (mirroring the `Seat => false` line directly
    /// above it) ⇒ FAILS. Both leave every other row in this module green.
    ///
    /// This row mints through `d5h_offer_decisions` and reads through
    /// `d5h_projected_declaration`, so it adds NO new `WaitingFor::LoopShortcut {` literal.
    /// `tests/integration/loop_shortcut_offer_writer_census.rs` is the authority for this
    /// file's production multiset; a new production literal requires its own adjudication.
    #[test]
    fn r1k_a_public_subject_ahead_of_a_hidden_one_in_a_ranking_still_drops_the_declaration() {
        use crate::analysis::decision_template::{
            AnnouncementSubject, PinnedDecision, Ranking, TargetPin, TargetSchedule,
        };
        use crate::types::game_state::YieldTarget;

        // A card identity occupies no zone, so `source_hidden` answers `false` for it by an
        // explicit production arm — a head that is public BY RULE, not by absence.
        let public_subject = AnnouncementSubject::Object(YieldTarget::AllCopies {
            card_id: CardId(4242),
            trigger_description: None,
        });
        let ranked_pin =
            |ranking: Ranking, slot: &crate::analysis::decision_template::DecisionSlot| {
                vec![PinnedDecision::Targets {
                    slot: slot.clone(),
                    targets: vec![TargetPin::Scheduled(TargetSchedule::Constant(ranking))],
                }]
            };

        // ── the hostile arm: subject 1 is public, subject 2 names the hidden hand card ──
        let hidden_state = d5h_offer_decisions(|hidden, slot| {
            let ranking = Ranking::new(vec![
                public_subject.clone(),
                AnnouncementSubject::Object(YieldTarget::ThisObject {
                    source_id: hidden,
                    incarnation: Some(1),
                    trigger_description: None,
                }),
            ])
            .expect("two distinct subjects");
            ranked_pin(ranking, slot)
        });
        let proposer_copy = d5h_projected_declaration(&hidden_state, D5H_PROPOSER)
            .expect("reach-guard + positive: the PROPOSER's own projection keeps the declaration");
        match &proposer_copy.decisions[0] {
            PinnedDecision::Targets { targets, .. } => {
                match &targets[0] {
                    TargetPin::Scheduled(TargetSchedule::Constant(ranking)) => {
                        assert_eq!(
                            ranking.iter().count(),
                            2,
                            "reach-guard: the ranking really carries TWO subjects — on a \
                             one-subject ranking `head()` and `iter()` are the same function, \
                             which is why this row exists"
                        );
                        assert_eq!(
                            ranking.head(),
                            &public_subject,
                            "reach-guard: the HEAD carries no hidden identity, so a walk that \
                             stops at the head must look further to answer correctly"
                        );
                    }
                    other => panic!("the fixture pins a Constant ranking, got {other:?}"),
                };
            }
            other => panic!("the fixture pins one Targets decision, got {other:?}"),
        }
        assert!(
            d5h_projected_declaration(&hidden_state, D5H_VIEWER).is_none(),
            "CR 733.2b: ONE subject naming an object this viewer may not see drops the ENTIRE \
             declaration, however many public subjects precede it in the ranking"
        );

        // ── the paired positive: the SAME two-subject shape with no hidden identity ──
        let public_state = d5h_offer_decisions(|_hidden, slot| {
            let ranking = Ranking::new(vec![
                public_subject.clone(),
                AnnouncementSubject::Seat(D5H_VIEWER),
            ])
            .expect("two distinct subjects");
            ranked_pin(ranking, slot)
        });
        assert_eq!(
            d5h_projected_declaration(&public_state, D5H_VIEWER),
            d5h_projected_declaration(&public_state, D5H_PROPOSER),
            "a two-subject ranking with no hidden identity reaches the opponent UNCHANGED — \
             without this arm a redactor that dropped every ranked declaration would pass the \
             negative above"
        );
        assert!(
            d5h_projected_declaration(&public_state, D5H_VIEWER).is_some(),
            "and it is genuinely present, not two matching `None`s"
        );
    }

    // ── The `DecisionSlot.source` leg, over the carriers `pins_name_hidden_source` serves ──

    /// One CR 733.2b accept-or-shorten window whose proposal carries a template built from
    /// `decisions`, over a `DecisionSlot` built from `slot_source`.
    ///
    /// `slot_source` receives `(hidden, permanent)`: the PROPOSER's hand card, which
    /// `target_hidden` answers `true` for at a non-proposer viewer, and a battlefield permanent
    /// it answers `false` for. Carrier 2 publishes NO schema, so nothing else on this window
    /// re-states the slot.
    ///
    /// The redaction arm is guarded on `proposal.proposer`'s private access rather than the
    /// viewer's, so every arm below reads as a non-proposer for the drop to be reachable at all.
    fn d5h_proposal_decisions(
        slot_source: impl FnOnce(
            ObjectId,
            ObjectId,
        ) -> crate::analysis::decision_template::DecisionSource,
        decisions: impl FnOnce(
            ObjectId,
            &crate::analysis::decision_template::DecisionSlot,
        ) -> Vec<crate::analysis::decision_template::PinnedDecision>,
    ) -> GameState {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
            IterationCount, ReplayMode,
        };
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(4242),
            D5H_PROPOSER,
            "Secret Card".to_string(),
            Zone::Hand,
        );
        let permanent = create_object(
            &mut state,
            CardId(4243),
            D5H_PROPOSER,
            "Open Permanent".to_string(),
            Zone::Battlefield,
        );
        let slot = DecisionSlot::first(slot_source(hidden, permanent), ChoicePoint::MayGate);
        let decisions = decisions(hidden, &slot);
        let declaration = DecisionTemplate {
            owner: D5H_PROPOSER,
            decisions,
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(3),
            },
            key: DecisionGroupKey::from_sources(&[slot.source], DecisionKind::LoopChoice),
        };
        state.waiting_for = WaitingFor::RespondToShortcut {
            player: D5H_VIEWER,
            remaining_players: Vec::new(),
            proposal: crate::analysis::loop_check::ShortcutProposal {
                proposer: D5H_PROPOSER,
                predicted_winner: None,
                count: IterationCount::Fixed(3),
                unbounded: Vec::new(),
                rising: Vec::new(),
                win_kind: Some(crate::analysis::loop_check::WinKind::LethalDamage),
                win_kind_at: None,
                template: Some(declaration.clone()),
                per_cycle: None,
                shortened_by: None,
                published_declaration: Some(declaration),
                leading_aims: Vec::new(),
                counted_take: Default::default(),
                period: Default::default(),
                deliverable_capacity: Some(3),
            },
        };
        state
    }

    /// The proposal's template AS PROJECTED for `viewer`.
    fn d5h_projected_template(
        state: &GameState,
        viewer: PlayerId,
    ) -> Option<crate::analysis::decision_template::DecisionTemplate> {
        projected_proposal(state, viewer).template
    }

    /// The proposal AS PROJECTED for `viewer`.
    fn projected_proposal(
        state: &GameState,
        viewer: PlayerId,
    ) -> crate::analysis::loop_check::ShortcutProposal {
        match filter_state_for_viewer(state, viewer).waiting_for {
            WaitingFor::RespondToShortcut { proposal, .. } => proposal,
            other => panic!("the fixture parks on the CR 733.2b respond window, got {other:?}"),
        }
    }

    /// **On a carrier that publishes no schema, the pin's own `DecisionSlot` source is redacted,
    /// and a slot naming a battlefield permanent is not.**
    ///
    /// Naming which decision each published answer belongs to means naming that decision's slot
    /// source, so a slot naming an occupant of a zone this viewer may not see is an identity the
    /// responder-facing copy hands over with no other seam to drop it. All-or-nothing per
    /// CR 733.2b, the same disposition every other leg of this authority takes.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The declaration's ONLY pin is a `MayChoice`, whose value leg answers `false`
    /// unconditionally — so the drop below can come from the slot leg and from nothing else. The
    /// pin variant is asserted structurally on the proposer's own copy, so a fixture that
    /// silently built a `Targets` pin carrying a hidden identity could not satisfy the negative
    /// for the wrong reason. The paired positive is the SAME declaration one slot source apart,
    /// on a battlefield permanent, and it is asserted PRESENT rather than merely equal — a
    /// redactor that dropped every respond-side template would satisfy the negative and fail it.
    ///
    /// REVERT-PROBES: make the `MayChoice` arm answer `false` again (drop `slot_source_hidden`
    /// from it) ⇒ the hidden arm's `is_none()` flips; pass `PinCarrier::OfferWithSchema` at the
    /// `RespondToShortcut` call site ⇒ the same assertion flips.
    #[test]
    fn a_hidden_slot_source_drops_the_responder_facing_template_and_a_visible_one_survives() {
        use crate::analysis::decision_template::{MayChoiceOption, PinnedDecision};
        use crate::types::game_state::YieldTarget;

        let may_only =
            |_hidden: ObjectId, slot: &crate::analysis::decision_template::DecisionSlot| {
                vec![PinnedDecision::MayChoice {
                    slot: slot.clone(),
                    take: MayChoiceOption::Take,
                }]
            };

        // ── leg 1, ADMITTED: the answered decision's slot names the proposer's hand card ──
        let hidden_state = d5h_proposal_decisions(
            |hidden, _permanent| YieldTarget::ThisObject {
                source_id: hidden,
                incarnation: Some(1),
                trigger_description: None,
            },
            may_only,
        );
        let proposer_copy = d5h_projected_template(&hidden_state, D5H_PROPOSER).expect(
            "reach-guard + positive: the PROPOSER's own projection keeps the template, so the \
             drop below is keyed to the viewer boundary rather than to the fixture",
        );
        assert!(
            matches!(
                proposer_copy.decisions.as_slice(),
                [PinnedDecision::MayChoice { .. }]
            ),
            "reach-guard: the declaration's only pin is a `MayChoice`, whose VALUE leg answers \
             `false` unconditionally — so the drop below is attributable to the slot leg alone"
        );
        assert_ne!(D5H_VIEWER, D5H_PROPOSER);
        assert!(
            d5h_projected_template(&hidden_state, D5H_VIEWER).is_none(),
            "CR 733.2b: a slot naming an object this viewer may not see drops the ENTIRE \
             template on a carrier that publishes no schema to re-state it"
        );
        let WaitingFor::RespondToShortcut { proposal, .. } = &hidden_state.waiting_for else {
            unreachable!("the fixture parks on the respond window");
        };
        assert!(
            proposal.template.is_some() && proposal.published_declaration.is_some(),
            "reach-guard: the unprojected proposal carries both declarations"
        );
        assert!(
            projected_proposal(&hidden_state, D5H_PROPOSER)
                .published_declaration
                .is_some(),
            "the proposer's own projection keeps the published declaration"
        );
        assert_eq!(
            projected_proposal(&hidden_state, D5H_VIEWER).published_declaration,
            None,
            "CR 733.2b: the published declaration carries the same pins and is dropped with the \
             template"
        );

        // ── leg 2, REFUSED: the same declaration whose slot names a battlefield permanent ──
        let visible_state = d5h_proposal_decisions(
            |_hidden, permanent| YieldTarget::ThisObject {
                source_id: permanent,
                incarnation: Some(1),
                trigger_description: None,
            },
            may_only,
        );
        assert_eq!(
            d5h_projected_template(&visible_state, D5H_VIEWER),
            d5h_projected_template(&visible_state, D5H_PROPOSER),
            "a slot on a public permanent names nothing to hide, so the template reaches the \
             responder UNCHANGED — without this arm a redactor that dropped everything would \
             pass the negative above"
        );
        assert!(
            d5h_projected_template(&visible_state, D5H_VIEWER).is_some(),
            "and it is genuinely present, not two matching `None`s"
        );
        assert!(
            projected_proposal(&visible_state, D5H_VIEWER)
                .published_declaration
                .is_some(),
            "and so is the published declaration beside it"
        );
    }

    /// **Carrier 1 is UNCHANGED: an offer whose own schema co-publishes the slot still hands its
    /// declaration to a non-proposer.**
    ///
    /// This is the member the repair must REFUSE to admit, and it is what makes the extension
    /// carrier-scoped rather than global. The offer arm re-states the same `DecisionSlot.source`
    /// as `schema.points[].slot.source`, unredacted, so dropping the declaration for it would
    /// hide nothing that same arm hands over — and would start dropping offers for no gain. The
    /// SOURCE is the axis both the predicate and the assertion below read; the pin here answers a
    /// CR 603.5 "may" while the schema publishes a CR 601.2c announcement, so the two slots
    /// deliberately do NOT coincide whole.
    ///
    /// # Non-vacuity / discrimination
    ///
    /// The slot source IS the hidden hand card — the very input leg 1 drops on — and the schema
    /// point carrying it is asserted to survive the projection, so "the offer publishes the slot
    /// anyway" is measured here rather than assumed. The paired negative on the identical
    /// instrument is the same offer whose pin VALUE names that card: carrier 1 still drops that,
    /// so this row cannot be satisfied by an arm that redacts nothing at all.
    ///
    /// REVERT-PROBE: pass `PinCarrier::PinsOnly` at the `LoopShortcut` call site ⇒ the first
    /// assertion below flips while leg 1 stays green.
    #[test]
    fn the_offer_carrier_keeps_a_declaration_whose_slot_source_its_schema_copublishes() {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionPointKind, DecisionSlot, MayChoiceOption, PinnedDecision,
        };
        use crate::types::game_state::YieldTarget;

        let hidden_slot = |hidden: ObjectId| YieldTarget::ThisObject {
            source_id: hidden,
            incarnation: Some(1),
            trigger_description: None,
        };

        let state = d5h_offer_decisions_slotted(hidden_slot, |_hidden, slot| {
            // CR 603.5. The helper leaves the CHOICE closed — it hard-codes its published kind as
            // `Targets` — so a pin that means a different choice mints its own slot from the
            // helper's source rather than cloning a slot whose point it does not mean.
            vec![PinnedDecision::MayChoice {
                slot: DecisionSlot::first(slot.source.clone(), ChoicePoint::MayGate),
                take: MayChoiceOption::Take,
            }]
        });
        let (declaration, schema) = d5h_projected_offer(&state, D5H_VIEWER);
        let kept = declaration.as_ref().expect(
            "CR 733.2b: carrier 1 keeps its declaration — the slot leg is skipped where the \
             offer's own schema re-states the same `DecisionSlot.source` unredacted",
        );
        let PinnedDecision::MayChoice { slot, .. } = &kept.decisions[0] else {
            panic!(
                "the fixture pins one optional decision, got {:?}",
                kept.decisions
            );
        };
        assert_eq!(
            schema
                .points
                .iter()
                .map(|point| point.slot.source.clone())
                .collect::<Vec<_>>(),
            vec![slot.source.clone()],
            "reach-guard: the schema really does co-publish that very source to this viewer, \
             which is the whole ground for skipping the leg here"
        );
        assert!(
            matches!(schema.points[0].kind, DecisionPointKind::Targets { .. }),
            "reach-guard: the co-publishing point is the fixture's own announced-target point"
        );
        let YieldTarget::ThisObject { source_id, .. } = &slot.source else {
            panic!("the fixture slots a live object, got {:?}", slot.source);
        };
        let slotted = &state.objects[source_id];
        assert!(
            slotted.zone == Zone::Hand && slotted.owner == D5H_PROPOSER,
            "reach-guard: the slotted object really is an occupant of a zone this NON-proposer \
             viewer may not see, so `source_hidden` answers `true` for it — the leg is skipped \
             here by CARRIER, not because the input is public"
        );

        // ── the paired negative on the identical instrument: carrier 1 still redacts a pin
        //    VALUE naming the same card, so this row is not satisfied by "carrier 1 drops
        //    nothing ever".
        let value_state = d5h_offer_decisions_slotted(hidden_slot, |hidden, slot| {
            vec![PinnedDecision::Targets {
                slot: slot.clone(),
                targets: vec![crate::analysis::decision_template::TargetPin::ByIdentity(
                    YieldTarget::ThisObject {
                        source_id: hidden,
                        incarnation: Some(1),
                        trigger_description: None,
                    },
                )],
            }]
        });
        assert!(
            d5h_projected_declaration(&value_state, D5H_VIEWER).is_none(),
            "carrier 1's VALUE leg is untouched by this repair: a pin naming the hidden card \
             still drops the whole declaration"
        );
    }

    // ─────────────────────────────────────────────────────────────────────────────────────
    // CR 400.2 — the hoisted identity authority. Every row asserts the MAP
    // `identity_projection_for_viewer` returns, never a wire field, so a leaf that is
    // applied at the wrong place cannot pass by producing the same bytes.
    // ─────────────────────────────────────────────────────────────────────────────────────

    use crate::game::game_object::GameObject;

    /// CR 601.2a: `top_of_library_grant_for_object` requires a non-`None` `affected`
    /// filter — the permission scopes WHICH top cards it names — so a bare
    /// `StaticDefinition::new` would make every row below vacuously refuse.
    fn top_of_library_static() -> crate::types::ability::StaticDefinition {
        use crate::types::ability::{CardPlayMode, StaticDefinition};
        use crate::types::statics::{CastFrequency, StaticMode};
        let mut def = StaticDefinition::new(StaticMode::TopOfLibraryCastPermission {
            library: crate::types::ability::ControllerRef::You,
            mana_spend_permission: None,
            play_mode: CardPlayMode::Cast,
            frequency: CastFrequency::Unlimited,
            alt_cost: None,
            enters_modifications: Default::default(),
        });
        def.affected = Some(TargetFilter::Any);
        def
    }

    fn proj(state: &GameState, viewer: PlayerId, id: ObjectId) -> Option<IdentityProjection> {
        identity_projection_for_viewer(state, viewer)
            .get(&id)
            .copied()
    }

    /// **The hand collection is scoped to opponents.** Both cards sit in a hand; only the
    /// owner differs, so the entry is the ownership rule speaking and not the zone.
    #[test]
    fn the_authority_hides_an_opponents_hand_card_and_leaves_the_viewers_own_alone() {
        let mut state = GameState::new_two_player(7);
        let mine = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".into(),
            Zone::Hand,
        );
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".into(),
            Zone::Hand,
        );

        assert_eq!(
            proj(&state, PlayerId(0), theirs),
            Some(IdentityProjection::Hidden)
        );
        assert_eq!(
            proj(&state, PlayerId(0), mine),
            None,
            "absence is the decision for a hand card: the viewer's own hand is never hidden"
        );
    }

    /// **CR 400.2: every library is hidden, the viewer's own included.** The battlefield
    /// control is what proves the entry is the LIBRARY's, not a blanket hide.
    #[test]
    fn the_authority_hides_every_library_including_the_viewers_own() {
        let mut state = GameState::new_two_player(7);
        let mine = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine".into(),
            Zone::Library,
        );
        state.players[0].library.push_back(mine);
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".into(),
            Zone::Library,
        );
        state.players[1].library.push_back(theirs);
        let board = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Board".into(),
            Zone::Battlefield,
        );
        state.battlefield.push_back(board);

        assert_eq!(
            proj(&state, PlayerId(0), mine),
            Some(IdentityProjection::Hidden)
        );
        assert_eq!(
            proj(&state, PlayerId(0), theirs),
            Some(IdentityProjection::Hidden)
        );
        assert_eq!(
            proj(&state, PlayerId(0), board),
            None,
            "a public zone gets no entry"
        );
    }

    /// **CR 708.5: the face-down battlefield pair is TWO-SIDED, and both sides are explicit
    /// entries.** The same permanent under two controllers takes the two different leaves;
    /// neither side is ever `None`, which is what makes absence unusable as a decision there.
    #[test]
    fn a_face_down_permanent_reveals_to_its_controller_and_redacts_for_an_observer() {
        let mut state = GameState::new_two_player(7);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Face Down".into(),
            Zone::Battlefield,
        );
        state.battlefield.push_back(id);
        {
            let obj = state.objects.get_mut(&id).expect("just created");
            obj.face_down = true;
            obj.back_face = Some(snapshot_object_face(&GameObject::new(
                ObjectId(999),
                CardId(42),
                PlayerId(0),
                "Grizzly Bears".into(),
                Zone::Battlefield,
            )));
        }

        assert_eq!(
            proj(&state, PlayerId(0), id),
            Some(IdentityProjection::FaceDownRevealed),
            "CR 708.5: the controller may look"
        );
        assert_eq!(
            proj(&state, PlayerId(1), id),
            Some(IdentityProjection::FaceDownRedacted),
            "an observer may not, and gets an explicit redaction entry rather than absence"
        );
    }

    /// **CR 601.2a + CR 406.3b: the cast exemption drops exactly the card the gate admits.**
    ///
    /// The static admits only the TOP card of its controller's library, so the second library
    /// card is the in-row paired positive: it stays `Hidden` on the same board, which is what
    /// proves the exemption is the gate's verdict and not "a library under a permanent".
    /// The wrong-owner arm moves the same static to a player who does not own the library,
    /// where the gate refuses for every seat and the card is hidden again.
    #[test]
    fn the_cast_exemption_drops_only_the_library_card_the_gate_admits() {
        let build = |static_controller: PlayerId| -> (GameState, ObjectId, ObjectId) {
            let mut state = GameState::new_two_player(7);
            let top = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Top".into(),
                Zone::Library,
            );
            let next = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Next".into(),
                Zone::Library,
            );
            state.players[0].library.push_back(top);
            state.players[0].library.push_back(next);
            let source = create_object(
                &mut state,
                CardId(3),
                static_controller,
                "Realmwalker".into(),
                Zone::Battlefield,
            );
            state.battlefield.push_back(source);
            let def = top_of_library_static();
            state
                .objects
                .get_mut(&source)
                .expect("just created")
                .static_definitions = vec![def].into();
            (state, top, next)
        };

        let (state, top, next) = build(PlayerId(0));
        assert_eq!(
            proj(&state, PlayerId(0), top),
            None,
            "the admitted top card is exempt from hiding"
        );
        assert_eq!(
            proj(&state, PlayerId(0), next),
            Some(IdentityProjection::Hidden),
            "PAIRED POSITIVE on the same board: the card the gate does NOT admit stays hidden"
        );

        // The gate refuses for every seat when the static's controller owns no library the
        // permission can name, so the exemption does not fire.
        let (state, top, _next) = build(PlayerId(1));
        assert_eq!(
            proj(&state, PlayerId(0), top),
            Some(IdentityProjection::Hidden),
            "a static under a non-owner admits nothing and the top card is hidden again"
        );
    }

    /// **The exemption is scoped by private access, not by the seat's own gate verdict.**
    ///
    /// Same board both times; the only difference is which viewer asks. CR 724.4 gives the
    /// exemption to a viewer holding private access to the admitted player; a bare opponent
    /// holds none, so the card stays hidden for them.
    #[test]
    fn the_cast_exemption_does_not_reach_a_viewer_without_private_access() {
        let mut state = GameState::new_two_player(7);
        let top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Top".into(),
            Zone::Library,
        );
        state.players[0].library.push_back(top);
        let source = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Realmwalker".into(),
            Zone::Battlefield,
        );
        state.battlefield.push_back(source);
        state
            .objects
            .get_mut(&source)
            .expect("just created")
            .static_definitions = vec![top_of_library_static()].into();

        assert_eq!(
            proj(&state, PlayerId(0), top),
            None,
            "reach guard: P0 is exempted"
        );
        assert_eq!(
            proj(&state, PlayerId(1), top),
            Some(IdentityProjection::Hidden),
            "an opponent holds no private access to P0 and gets no exemption"
        );
    }

    /// The OBJECT-CARRIED permission route into the exemption. Every row above takes the
    /// `player`-parameterised static route, where the object holds no `CastingPermission` and
    /// the grantee predicate is vacuously true. P1 ownership is what lets the gate's
    /// `obj.owner != player` exile disjunct admit P0; `face_down` is what makes the exile
    /// collection walk the card at all.
    fn face_down_exile_under_alt_cost_grant(granted_to: Option<PlayerId>) -> (GameState, ObjectId) {
        use crate::types::ability::{AbilityCost, CastingPermission};
        let mut state = GameState::new_two_player(7);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Exiled Card".into(),
            Zone::Exile,
        );
        let obj = state.objects.get_mut(&card).expect("just created");
        obj.face_down = true;
        obj.casting_permissions = vec![CastingPermission::ExileWithAltAbilityCost {
            cost: AbilityCost::Mana {
                cost: crate::types::mana::ManaCost::zero(),
            },
            constraint: None,
            granted_to,
            duration: None,
            source_id: None,
            cast_cost_modifier: None,
        }];
        (state, card)
    }

    /// **CR 406.3b: the exemption fires only where the grant NAMES its grantee.**
    ///
    /// `casting::exile_alt_cost_permission_grants_to_player` reads an absent `granted_to` as
    /// granting to EVERY player, so the gate admits a seat no effect named. An exemption
    /// inheriting that reading un-redacts a face-down exiled card on the wire for that seat;
    /// `casting::cast_permissions_name_their_grantee` is what refuses. The `Some` arm is the
    /// paired positive on the same board, so the row cannot pass by an exemption that refuses
    /// everything.
    #[test]
    fn the_cast_exemption_refuses_a_grant_that_names_no_grantee() {
        let (unnamed, card) = face_down_exile_under_alt_cost_grant(None);
        assert!(
            crate::game::casting::castable_from_current_zone(
                &unnamed,
                unnamed.objects.get(&card).expect("live"),
                PlayerId(0),
                None,
            ),
            "reach guard: the gate ADMITS the unnamed seat, so the exemption is what refuses"
        );
        assert_eq!(
            proj(&unnamed, PlayerId(0), card),
            Some(IdentityProjection::Hidden),
            "an absent `granted_to` names no subject, so the card stays hidden for that seat"
        );

        let (named, card) = face_down_exile_under_alt_cost_grant(Some(PlayerId(0)));
        assert_eq!(
            proj(&named, PlayerId(0), card),
            None,
            "PAIRED POSITIVE: the same grant naming the viewer exempts the same card"
        );
        assert_eq!(
            proj(&named, PlayerId(1), card),
            Some(IdentityProjection::Hidden),
            "and it names ONE seat: the card's own owner is not the grantee and stays hidden"
        );
    }

    /// **The exemption asks about an ORDINARY announcement — the `variant_override: None`
    /// scope.**
    ///
    /// CR 702.35a: a madness card is exiled on discard and its owner "may cast it by paying
    /// [cost] rather than paying its mana cost" — an announcement, never a standing one — and
    /// the exemption passes `None`, so the card keeps its `Hidden` entry. The two gate calls
    /// are the in-row reach guard: the same card on the same board is admitted under
    /// `Some(Madness)` and refused under `None`, so the entry is the override scope speaking
    /// and not a card the gate refuses outright.
    #[test]
    fn the_cast_exemption_asks_about_an_ordinary_announcement_not_a_madness_one() {
        use crate::game::casting::castable_from_current_zone;
        use crate::types::game_state::CastingVariant;
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(7);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Madness Card".into(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&card).expect("just created");
            obj.face_down = true;
            obj.keywords = vec![Keyword::Madness(crate::types::mana::ManaCost::zero())];
        }

        let live = state.objects.get(&card).expect("live");
        assert!(
            castable_from_current_zone(&state, live, PlayerId(0), Some(CastingVariant::Madness)),
            "reach guard: the madness announcement DOES admit this card from exile"
        );
        assert!(
            !castable_from_current_zone(&state, live, PlayerId(0), None),
            "and an ordinary announcement does not — the two verdicts differ on this board"
        );
        assert_eq!(
            proj(&state, PlayerId(0), card),
            Some(IdentityProjection::Hidden),
            "so the card a madness cast would move stays hidden under the exemption's scope"
        );
    }

    /// **CR 708.5: the exemption does not reach the two-sided face-down pair.**
    ///
    /// `has_during_resolution_alt_cost_permission` is the gate's one disjunct with no zone
    /// test, so a BATTLEFIELD object carrying that grant is admitted — and the pair still
    /// keeps its explicit entry, because the face-down leaf is what writes the redacted name
    /// and dropping the entry would publish the hidden card's own name instead. Both arms are
    /// the same permanent under the same grant; only the controller differs.
    #[test]
    fn the_cast_exemption_leaves_the_two_sided_face_down_pair_alone() {
        use crate::types::ability::{
            CastingPermission, ExileGrantCostProvenance, ResolutionCastCleanup,
            ResolutionMvRejectAction,
        };

        let build = |controller: PlayerId| -> (GameState, ObjectId) {
            let mut state = GameState::new_two_player(7);
            let id = create_object(
                &mut state,
                CardId(1),
                controller,
                "Face Down".into(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).expect("just created");
            obj.face_down = true;
            obj.back_face = Some(snapshot_object_face(&GameObject::new(
                ObjectId(999),
                CardId(42),
                controller,
                "Grizzly Bears".into(),
                Zone::Battlefield,
            )));
            obj.casting_permissions = vec![CastingPermission::ExileWithAltCost {
                source_id: None,
                cost: crate::types::mana::ManaCost::zero(),
                cost_provenance: ExileGrantCostProvenance::Alternative,
                cast_transformed: false,
                constraint: None,
                granted_to: Some(PlayerId(0)),
                resolution_cleanup: Some(ResolutionCastCleanup {
                    source_id: ObjectId(998),
                    offer_id: None,
                    face_policy: crate::types::ability::ResolutionCastFacePolicy::new(
                        crate::types::ability::TargetFilter::Any,
                        ObjectId(998),
                        PlayerId(0),
                        None,
                    ),
                    exiled_misses: Vec::new(),
                    delayed_trigger_receipts: Vec::new(),
                    indicated_action: None,
                    reject_action: ResolutionMvRejectAction::BottomWithMisses,
                    success_action: Default::default(),
                }),
                duration: None,
                graveyard_replacement: None,
                enters_with_counter: None,
                enters_with_modifications: Default::default(),
                mana_spend_permission: None,
                cast_cost_modifier: None,
                single_use_group: None,
                alt_ability_cost: None,
            }];
            (state, id)
        };

        let (observed, id) = build(PlayerId(1));
        assert!(
            crate::game::casting::castable_from_current_zone(
                &observed,
                observed.objects.get(&id).expect("live"),
                PlayerId(0),
                None,
            ),
            "reach guard: the zone-test-free disjunct ADMITS P0 for a battlefield object"
        );
        assert_eq!(
            proj(&observed, PlayerId(0), id),
            Some(IdentityProjection::FaceDownRedacted),
            "the admitted non-controller still gets the redaction entry, never absence"
        );

        let (controlled, id) = build(PlayerId(0));
        assert_eq!(
            proj(&controlled, PlayerId(0), id),
            Some(IdentityProjection::FaceDownRevealed),
            "PAIRED POSITIVE: the same permanent under the same grant, controlled by the \
             viewer, takes the other leaf of the same pair"
        );
    }

    /// `proposer_hidden_view` applies the redaction leaves and skips the reveal.
    ///
    /// CR 708.2a: the drive clone is `apply()`ed, so it must not carry a name a face-down
    /// permanent does not have. The hand card is the paired positive proving the clone
    /// redacts at all.
    #[test]
    fn proposer_hidden_view_hides_but_never_writes_a_face_down_name() {
        let mut state = GameState::new_two_player(7);
        let theirs = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".into(),
            Zone::Hand,
        );
        let fd = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Face Down".into(),
            Zone::Battlefield,
        );
        state.battlefield.push_back(fd);
        {
            let obj = state.objects.get_mut(&fd).expect("just created");
            obj.face_down = true;
            obj.back_face = Some(snapshot_object_face(&GameObject::new(
                ObjectId(999),
                CardId(42),
                PlayerId(0),
                "Grizzly Bears".into(),
                Zone::Battlefield,
            )));
        }

        let view = proposer_hidden_view(&state, PlayerId(0));
        assert_eq!(
            view.objects[&theirs].name, HIDDEN_CARD_NAME,
            "the opponent's hand card is blanked on the drive clone"
        );
        assert_eq!(
            view.objects[&fd].name, "Face Down",
            "CR 708.2a: the reveal leaf is a no-op here — the clone keeps the face-down object \
             untouched rather than gaining the back face's name"
        );
        assert!(
            view.objects[&fd].back_face.is_some(),
            "and loses no information: `back_face` is still carried unredacted"
        );

        // The wire projection is the other consumer and DOES write the display name — the
        // control that proves the assertion above is about this consumer, not about the leaf
        // never firing anywhere.
        let wire = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(wire.objects[&fd].name, "Grizzly Bears");
    }

    #[test]
    fn shortcut_drive_can_turn_and_split_a_pile_without_the_buried_face() {
        use crate::database::CardDatabase;
        use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::actions::GameAction;
        use crate::types::mana::{ManaType, ManaType::*, ManaUnit};
        use crate::types::phase::Phase;

        let db = CardDatabase::from_integration_fixture_cached().expect("printed card fixture");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let class = scenario.add_real_card(P0, "Barbarian Class", Zone::Library, &db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Library, &db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
        let shift = scenario.add_real_card(P0, "Reality Shift", Zone::Hand, &db);
        let top = scenario.add_real_card(P0, "Migratory Greathorn", Zone::Hand, &db);
        let cyber = scenario.add_real_card(P1, "Cyber Conversion", Zone::Hand, &db);
        let open = scenario.add_real_card(P1, "Break Open", Zone::Hand, &db);
        let swords = scenario.add_real_card(P1, "Swords to Plowshares", Zone::Hand, &db);
        let model = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, &db);
        let weave = scenario.add_real_card(P1, "Mirrorweave", Zone::Hand, &db);
        let mut runner = scenario.build();
        let fund = |runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]| {
            for &kind in mana {
                runner.state_mut().players[usize::from(player.0)]
                    .mana_pool
                    .add(ManaUnit::new(kind, ObjectId(0), false, vec![]));
            }
        };
        let round = |runner: &mut GameRunner| {
            for _ in 0..2 {
                runner.act(GameAction::PassPriority).unwrap();
            }
        };
        fund(&mut runner, P0, &[Blue, Colorless]);
        runner
            .cast(shift)
            .target_object(bears)
            .resolve()
            .assert_zone(&[class], Zone::Battlefield);
        assert!(runner.state().objects[&class].face_down);
        assert!(proposer_hidden_view(runner.state(), P0).objects[&class]
            .back_face
            .is_some());
        assert!(proposer_hidden_view(runner.state(), P1).objects[&class]
            .back_face
            .is_none());
        fund(&mut runner, P0, &[Green, Colorless, Colorless]);
        runner.cast(top).target_object(class).commit();
        round(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { merging_id, target_id, .. }
                if merging_id == top && target_id == class
        ));
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: MergeSide::Top,
            })
            .unwrap();
        round(&mut runner);
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::SearchChoice { cards, .. } if cards.contains(&forest)
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![forest],
            })
            .unwrap();

        let start = runner.state();
        assert_eq!(
            start.objects[&class].merged_components.as_slice(),
            &[top, class]
        );
        assert!(proposer_hidden_view(start, P0).objects[&class]
            .back_face
            .is_some());
        let mut copy_drive = GameRunner::from_state(proposer_hidden_view(start, P1));
        copy_drive.act(GameAction::PassPriority).unwrap();
        fund(&mut copy_drive, P1, &[White, White, Colorless, Colorless]);
        let copy = copy_drive.cast(weave).target_object(model).resolve();
        copy.assert_zone(&[weave], Zone::Graveyard);
        assert!(copy.state().stack.is_empty());
        assert_eq!(copy.state().objects[&class].name, "Grizzly Bears");
        assert!(copy.state().objects[&class].back_face.is_none());

        let (shared, blanked) = shared_hidden_view(start, &[P0, P1], KnownTo::EveryViewer);
        assert!(blanked.contains(&class));
        for (frame, knows_face) in [
            (start.clone(), true),
            (proposer_hidden_view(start, P1), false),
            (shared, false),
        ] {
            assert_eq!(frame.objects[&class].back_face.is_some(), knows_face);
            assert_eq!(frame.objects[&class].name, "Migratory Greathorn");
            let mut drive = GameRunner::from_state(frame);
            for (spell, mana) in [
                (cyber, &[Blue, Blue][..]),
                (open, &[Red, Colorless][..]),
                (swords, &[White][..]),
            ] {
                assert!(matches!(
                    drive.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
                drive.act(GameAction::PassPriority).unwrap();
                fund(&mut drive, P1, mana);
                let outcome = drive.cast(spell).target_object(class).resolve();
                outcome.assert_zone(&[spell], Zone::Graveyard);
                assert!(outcome.state().stack.is_empty());
                match spell {
                    id if id == cyber => assert!(outcome.state().objects[&class].face_down),
                    id if id == open => {
                        assert!(!outcome.state().objects[&class].face_down);
                        assert_eq!(outcome.state().objects[&class].name, "Migratory Greathorn");
                    }
                    _ => outcome.assert_zone(&[class, top], Zone::Exile),
                }
            }
            let end = drive.state();
            assert_eq!(end.objects[&top].name, "Migratory Greathorn");
            assert_eq!(end.objects[&class].name == "Barbarian Class", knows_face);
            let as_of = proposer_hidden_view_as_of(start, end, P1);
            assert_ne!(as_of.objects[&class].name, "Barbarian Class");
            assert!(shown(end, P1, &blanked).contains(&class));
        }
    }

    #[test]
    fn proposer_hidden_view_as_of_redacts_class_and_case_marks_only_on_live_objects() {
        use crate::game::game_object::CaseState;
        use crate::game::morph::manifest_card;
        use crate::types::ability::SolveCondition;

        let mut state = GameState::new_two_player(7);
        let class = create_object(
            &mut state,
            CardId(1),
            P0,
            "Barbarian Class".into(),
            Zone::Hand,
        );
        let case = create_object(
            &mut state,
            CardId(2),
            P0,
            "Case of the Stashed Skeleton".into(),
            Zone::Hand,
        );
        state.objects[&class].class_level = Some(1);
        state.objects[&case].case_state = Some(CaseState {
            is_solved: false,
            solve_condition: Some(Arc::new(SolveCondition::Text {
                description: "You control no suspected Skeletons.".into(),
            })),
        });
        let assert_projection = |state: &GameState, step| {
            let read_marks = |state: &GameState| {
                (
                    state.objects[&class].class_level,
                    state.objects[&case].case_state.clone(),
                )
            };
            let observer = proposer_hidden_view_as_of(state, state, P1);
            assert_eq!(
                read_marks(&observer),
                (None, None),
                "7, {step}, opponent: live marks"
            );
            let controller = proposer_hidden_view_as_of(state, state, P0);
            if state.objects[&class].zone != Zone::Library {
                assert_eq!(
                    read_marks(&controller),
                    read_marks(state),
                    "7, {step}, controller: live marks"
                );
            }
            for (view, label) in [(&observer, "opponent"), (&controller, "controller")] {
                assert_eq!(
                    view.zone_changes_this_turn, state.zone_changes_this_turn,
                    "7, {step}, {label}: saved contexts must remain executable"
                );
            }
        };
        assert_projection(&state, "hand");
        let mut events = Vec::new();
        move_to_zone(&mut state, class, Zone::Library, &mut events);
        move_to_zone(&mut state, case, Zone::Library, &mut events);
        for id in [class, case] {
            let context = state
                .zone_changes_this_turn
                .iter()
                .find(|row| row.object_id == id)
                .and_then(|row| row.trigger_source_context.as_ref())
                .expect("7, active board: hand-to-library move captured a source context");
            assert_eq!(
                context.class_level,
                (id == class).then_some(1),
                "7, active board: saved level"
            );
            assert_eq!(
                context.case_state.is_some(),
                id == case,
                "7, active board: saved case"
            );
        }
        assert_projection(&state, "library");
        for id in [class, case] {
            manifest_card(
                &mut state,
                P0,
                id,
                id,
                FaceDownProfile::cloaked_2_2(),
                None,
                &mut events,
            )
            .expect("7, active board: cloak from the library");
        }
        assert_projection(&state, "cloaked");
        let top = create_object(
            &mut state,
            CardId(3),
            P0,
            "Migratory Greathorn".into(),
            Zone::Stack,
        );
        assert!(
            merge_object_onto(&mut state, top, class, MergeSide::Top, &mut events),
            "7, active board: merge onto the cloaked Class"
        );
        assert!(
            !state.objects[&class].face_down
                && state.objects[&class].component_face_down == Some(true),
            "7, active board: Class component is hidden under a face-up card"
        );
        assert_projection(&state, "mutated");

        // A recording from before the rule plays its loops with the view it was made with.
        let looked_ahead = |state: &GameState| {
            let view = proposer_hidden_view_as_of(state, state, P1);
            let pile = &view.objects[&class];
            (
                pile.back_face.is_some(),
                pile.class_level,
                hidden_from(state, P1).contains(&class),
            )
        };
        assert_eq!(looked_ahead(&state), (false, None, true));
        let mut older = state.clone();
        older.card_identity_rules = CardIdentityRules::Lost;
        assert_eq!(looked_ahead(&older), (true, Some(1), false));
        // Face down again, the pile is hidden under both rules; only its level was still seen.
        let pile = older.objects.get_mut(&class).unwrap();
        pile.face_down = true;
        pile.case_state = Some(CaseState {
            is_solved: false,
            solve_condition: Some(Arc::new(SolveCondition::Text {
                description: "kept".into(),
            })),
        });
        assert_eq!(looked_ahead(&older), (false, Some(1), true));
        // Played on from the blanked view, the pile is no longer tracked: turning it up reveals
        // nothing, and a later frame is left alone.
        let source = proposer_hidden_view_as_of(&older, &older, P1);
        let case = source.objects[&class].case_state.as_ref();
        assert!(case.is_some_and(|case| case.solve_condition.is_some()));
        assert!(!hidden_from(&source, P1).contains(&class));
        let mut later = older.clone();
        later.objects.get_mut(&class).unwrap().face_down = false;
        let seen = proposer_hidden_view_as_of(&source, &later, P1);
        assert!(seen.objects[&class].back_face.is_some());
        assert!(shown(&later, P1, &hidden_from(&source, P1)).is_empty());

        // The view over several seats withholds the level unless each of them may see it.
        for (viewers, known, level) in [
            (&[P1][..], KnownTo::EveryViewer, None),
            (&[P0, P1][..], KnownTo::EveryViewer, None),
            (&[P0, P1][..], KnownTo::AnyViewer, Some(1)),
            (&[P0][..], KnownTo::EveryViewer, Some(1)),
        ] {
            let (view, blanked) = shared_hidden_view(&state, viewers, known);
            assert_eq!(
                view.objects[&class].class_level, level,
                "7, mutated, {viewers:?} {known:?}: level"
            );
            assert_eq!(
                blanked.contains(&class),
                level.is_none(),
                "7, mutated, {viewers:?} {known:?}: track a blanked component for reveals"
            );
        }
    }

    /// CR 401.2 + CR 401.4: the shared viewer projection breaks the
    /// identity-to-position link in a hidden ordered zone. A card a viewer
    /// learned while it was revealed keeps its stable object id, so the
    /// projected library must not place that id at the position it truly
    /// occupies; a card still legitimately shown keeps its true slot.
    #[test]
    fn hidden_library_order_breaks_the_identity_to_position_link() {
        let mut state = GameState::new_two_player(7);
        let revealed_top = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Revealed Top".into(),
            Zone::Library,
        );
        // Created before `hidden_higher_id`, so its object id is lower while it
        // truly sits BELOW that card: the canonical id order cannot coincide
        // with this library's real order.
        let hidden_lower_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Hidden Lower Id".into(),
            Zone::Library,
        );
        let hidden_higher_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Hidden Higher Id".into(),
            Zone::Library,
        );
        assert!(hidden_lower_id < hidden_higher_id);
        state.players[0].library.clear();
        state.players[0].library.push_back(revealed_top);
        state.players[0].library.push_back(hidden_higher_id);
        state.players[0].library.push_back(hidden_lower_id);
        state.revealed_cards.insert(revealed_top);

        for (label, projected) in [
            ("P0", filter_state_for_viewer(&state, PlayerId(0))),
            ("P1", filter_state_for_viewer(&state, PlayerId(1))),
            ("unseated", filter_state_for_unseated_viewer(&state)),
        ] {
            let order: Vec<ObjectId> = projected.players[0].library.iter().copied().collect();
            assert_eq!(order.len(), 3, "{label}: the zone keeps every member");
            assert_eq!(
                order[0], revealed_top,
                "{label}: CR 701.20a — a card still revealed keeps its true slot"
            );
            assert_eq!(
                &order[1..],
                &[hidden_lower_id, hidden_higher_id],
                "{label}: hidden members take canonical id-order slots"
            );
            assert_eq!(
                projected.objects[&hidden_higher_id].name, HIDDEN_CARD_NAME,
                "{label}: and carry no printed identity"
            );
        }
    }

    /// CR 401.2: a revealed card that now sits in a library at a hidden
    /// position loses its id from the viewer copy of `CardsRevealed` (every
    /// seat, the owner included, and a spectator); a revealed library card
    /// still showing and a non-library card keep theirs, and the names are
    /// untouched.
    #[test]
    fn cards_revealed_drops_only_hidden_library_ids_for_every_viewer() {
        let mut state = GameState::new_two_player(42);
        let bottomed = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bottomed".to_string(),
            Zone::Library,
        );
        let still_revealed = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Still Revealed".to_string(),
            Zone::Library,
        );
        state.revealed_cards.insert(still_revealed);
        let in_hand = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "In Hand".to_string(),
            Zone::Hand,
        );
        let names = vec![
            "Bottomed".to_string(),
            "Still Revealed".to_string(),
            "In Hand".to_string(),
        ];
        let event = GameEvent::CardsRevealed {
            player: PlayerId(0),
            card_ids: vec![bottomed, still_revealed, in_hand],
            card_names: names.clone(),
            occurrences: state.disclosed_occurrences(&[bottomed, still_revealed, in_hand]),
        };
        for viewer in [PlayerId(0), PlayerId(1), PlayerId(99)] {
            assert_eq!(
                filter_events_for_viewer(std::slice::from_ref(&event), &state, viewer),
                vec![GameEvent::CardsRevealed {
                    player: PlayerId(0),
                    card_ids: vec![still_revealed, in_hand],
                    card_names: names.clone(),
                    // The disclosed occurrences are never sent to a viewer.
                    occurrences: Vec::new(),
                }],
                "viewer {viewer:?}"
            );
        }
    }

    #[test]
    fn hidden_library_tracked_member_origins_are_redacted_for_every_audience() {
        let mut state = GameState::new_two_player(42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            P0,
            "Hidden Member".to_string(),
            Zone::Battlefield,
        );
        let public = create_object(
            &mut state,
            CardId(2),
            P0,
            "Public Member".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        for member in [hidden, public] {
            crate::game::zones::move_to_zone(&mut state, member, Zone::Graveyard, &mut events);
        }
        crate::game::effects::publish_tracked_set_with_causes(
            &mut state,
            vec![
                (hidden, Some(crate::types::ability::ThisWayCause::Destroyed)),
                (public, Some(crate::types::ability::ThisWayCause::Destroyed)),
            ],
        );
        let set = state.chain_tracked_set_id.expect("published set");
        let origins = state.tracked_set_member_origins[&set].clone();
        assert_eq!(
            origins.len(),
            2,
            "reach guard: both real departures are stamped"
        );
        assert_eq!(origins[&hidden].departed_from, Some(Zone::Battlefield));
        crate::game::zones::move_to_zone(&mut state, hidden, Zone::Library, &mut events);

        // CR 401.2: no audience may recover a hidden library position from
        // tracked membership, its cause, or its departure provenance.
        for projected in [
            filter_state_for_viewer(&state, P0),
            filter_state_for_viewer(&state, P1),
            filter_state_for_unseated_viewer(&state),
        ] {
            assert_eq!(projected.tracked_object_sets[&set], vec![public]);
            assert_eq!(projected.tracked_set_member_causes[&set].len(), 1);
            assert!(projected.tracked_set_member_causes[&set].contains_key(&public));
            assert_eq!(projected.tracked_set_member_origins[&set].len(), 1);
            assert_eq!(
                projected.tracked_set_member_origins[&set][&public],
                origins[&public]
            );
        }
        assert_eq!(state.tracked_object_sets[&set], vec![hidden, public]);
        assert_eq!(state.tracked_set_member_causes[&set].len(), 2);
        assert_eq!(state.tracked_set_member_origins[&set], origins);
    }

    /// CR 400.2 + CR 401.2: an `Explored` explorer snapshot naming a hidden
    /// library occurrence is dropped from the viewer's copy; a snapshot naming a
    /// public object is kept; the `EffectResolved` subject redaction is
    /// unchanged beside it.
    #[test]
    fn redact_hidden_library_event_drops_hidden_explorer_snapshot() {
        use crate::types::triggers::ExploredCard;
        let mut state = GameState::new_two_player(42);
        let library_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tomb Robber".to_string(),
            Zone::Library,
        );
        let permanent = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        let hidden_library = hidden_library_ids(&state, Some(PlayerId(1)));
        assert!(
            hidden_library.contains(&library_card) && !hidden_library.contains(&permanent),
            "reach guard: only the library card is hidden from the opponent"
        );
        let explored = |object: ObjectId| GameEvent::Explored {
            explorer: state.capture_event_object_snapshot(object).map(Box::new),
            revealed: Some(ExploredCard::Land),
        };

        let mut hidden_event = explored(library_card);
        assert!(
            matches!(
                &hidden_event,
                GameEvent::Explored {
                    explorer: Some(_),
                    ..
                }
            ),
            "reach guard: the library snapshot was captured"
        );
        redact_hidden_library_event(&mut hidden_event, &hidden_library);
        assert_eq!(
            hidden_event,
            GameEvent::Explored {
                explorer: None,
                revealed: Some(ExploredCard::Land),
            }
        );

        let public_event = explored(permanent);
        let mut public_copy = public_event.clone();
        redact_hidden_library_event(&mut public_copy, &hidden_library);
        assert_eq!(public_copy, public_event);

        let mut resolved = GameEvent::EffectResolved {
            kind: EffectKind::RevealUntil,
            source_id: ObjectId(900),
            subject: state
                .capture_event_object_snapshot(library_card)
                .map(Box::new),
        };
        redact_hidden_library_event(&mut resolved, &hidden_library);
        assert!(matches!(
            resolved,
            GameEvent::EffectResolved { subject: None, .. }
        ));
    }

    /// CR 406.3: the card that a departed player would have copied may be face down in exile. No
    /// viewer gets it, neither with the event nor with a trigger that holds the event.
    #[test]
    fn the_card_of_a_departed_players_copy_reaches_no_viewer() {
        let mut state = GameState::new_two_player(42);
        let (owner, name) = (PlayerId(0), "Hidden Card".to_string());
        let card = create_object(&mut state, CardId(1), owner, name, Zone::Exile);
        state.objects.get_mut(&card).expect("the card").face_down = true;
        let event = GameEvent::EffectResolved {
            kind: EffectKind::CastCopyOfCard,
            source_id: ObjectId(900),
            subject: state.capture_event_object_snapshot(card).map(Box::new),
        };
        let names_the_card = |event: &GameEvent| matches!(event, GameEvent::EffectResolved { subject, .. } if subject.is_some());
        assert!(names_the_card(&event), "the snapshot was captured");
        state.current_trigger_event = Some(event.clone());

        let spectator = PlayerId(99);
        for viewer in [PlayerId(0), PlayerId(1), spectator] {
            let events = filter_events_for_viewer(std::slice::from_ref(&event), &state, viewer);
            assert_eq!(events.len(), 1);
            assert!(!names_the_card(&events[0]), "{viewer:?}");
            let shown = filter_state_for_viewer(&state, viewer);
            let held = shown.current_trigger_event.iter().any(names_the_card);
            assert!(!held, "{viewer:?}");
        }
    }

    /// CR 400.2 + CR 401.2: an `EffectResolved` subject naming a hidden library
    /// occurrence is dropped from the viewer copy of the event stream and of
    /// every projected event carrier, and a ResolvedAbility's library
    /// `effect_context_object` is dropped from the projection; a battlefield
    /// subject is untouched in both. The authoritative state keeps all of it.
    #[test]
    fn hidden_library_identity_is_dropped_from_viewer_event_and_ability_carriers() {
        use crate::types::game_state::StackEntry;
        let mut state = GameState::new_two_player(42);
        let library_card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Library Card".to_string(),
            Zone::Library,
        );
        let permanent = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Permanent".to_string(),
            Zone::Battlefield,
        );
        let resolved = |object: ObjectId, state: &GameState| GameEvent::EffectResolved {
            kind: EffectKind::RevealUntil,
            source_id: ObjectId(900),
            subject: state.capture_event_object_snapshot(object).map(Box::new),
        };
        let library_event = resolved(library_card, &state);
        let permanent_event = resolved(permanent, &state);
        assert!(
            matches!(
                &library_event,
                GameEvent::EffectResolved {
                    subject: Some(_),
                    ..
                }
            ),
            "reach guard: the library snapshot was captured"
        );
        let with_context = |object: ObjectId, state: &GameState| {
            let mut ability =
                ResolvedAbility::new(Effect::NoOp, Vec::new(), ObjectId(900), PlayerId(0));
            let object = state.objects.get(&object).expect("object");
            ability.effect_context_object = Some(CostPaidObjectSnapshot::capture(
                object,
                object.snapshot_public_characteristics(),
            ));
            ability
        };
        for (id, object, event) in [
            (ObjectId(800), library_card, library_event.clone()),
            (ObjectId(801), permanent, permanent_event.clone()),
        ] {
            state.stack.push_back(StackEntry {
                id,
                source_id: ObjectId(900),
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: ObjectId(900),
                    ability: Box::new(with_context(object, &state)),
                    condition: None,
                    trigger_event: Some(event.clone()),
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
            state.current_trigger_events.push(event);
        }
        // A departed activation record of a public source gets the per-entry
        // redaction a live stack entry gets.
        for (id, object) in [(ObjectId(810), library_card), (ObjectId(811), permanent)] {
            state.departed_activated_abilities.insert(
                id,
                StackEntry {
                    id,
                    source_id: permanent,
                    controller: PlayerId(0),
                    kind: StackEntryKind::ActivatedAbility {
                        source_id: permanent,
                        ability: Box::new(with_context(object, &state)),
                    },
                },
            );
        }
        // Same for departed trigger records.
        for (id, object) in [(ObjectId(812), library_card), (ObjectId(813), permanent)] {
            state.departed_triggered_abilities.insert(
                id,
                StackEntry {
                    id,
                    source_id: permanent,
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id: permanent,
                        ability: Box::new(with_context(object, &state)),
                        condition: None,
                        trigger_event: None,
                        description: None,
                        source_name: String::new(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                },
            );
        }
        let departed_context = |state: &GameState, id: ObjectId| {
            state.departed_activated_abilities[&id]
                .ability()
                .and_then(|ability| ability.effect_context_object.as_ref())
                .map(|snapshot| snapshot.object_id)
        };
        let departed_trigger_context = |state: &GameState, id: ObjectId| {
            state.departed_triggered_abilities[&id]
                .ability()
                .and_then(|ability| ability.effect_context_object.as_ref())
                .map(|snapshot| snapshot.object_id)
        };
        state.last_revealed_ids = vec![library_card];

        let stripped = |event: &GameEvent| match event {
            GameEvent::EffectResolved {
                kind, source_id, ..
            } => GameEvent::EffectResolved {
                kind: *kind,
                source_id: *source_id,
                subject: None,
            },
            other => other.clone(),
        };
        for viewer in [PlayerId(0), PlayerId(1)] {
            assert_eq!(
                filter_events_for_viewer(
                    &[library_event.clone(), permanent_event.clone()],
                    &state,
                    viewer
                ),
                vec![stripped(&library_event), permanent_event.clone()],
                "event stream, viewer {viewer:?}"
            );
            let projected = filter_state_for_viewer(&state, viewer);
            assert!(projected.last_revealed_ids.is_empty());
            assert_eq!(
                projected.current_trigger_events,
                vec![stripped(&library_event), permanent_event.clone()]
            );
            let carried: Vec<_> = projected
                .stack
                .iter()
                .map(|entry| match &entry.kind {
                    StackEntryKind::TriggeredAbility {
                        ability,
                        trigger_event,
                        ..
                    } => (
                        ability.effect_context_object.as_ref().map(|s| s.object_id),
                        trigger_event.clone(),
                    ),
                    _ => unreachable!(),
                })
                .collect();
            assert_eq!(
                carried,
                vec![
                    (None, Some(stripped(&library_event))),
                    (Some(permanent), Some(permanent_event.clone())),
                ],
                "stack carriers, viewer {viewer:?}"
            );
            assert_eq!(
                (
                    departed_context(&projected, ObjectId(810)),
                    departed_context(&projected, ObjectId(811)),
                ),
                (None, Some(permanent)),
                "departed activation carriers, viewer {viewer:?}"
            );
            assert_eq!(
                (
                    departed_trigger_context(&projected, ObjectId(812)),
                    departed_trigger_context(&projected, ObjectId(813)),
                ),
                (None, Some(permanent)),
                "departed trigger carriers, viewer {viewer:?}"
            );
        }
        let projected = filter_state_for_unseated_viewer(&state);
        assert!(projected.last_revealed_ids.is_empty());
        assert_eq!(
            projected.current_trigger_events,
            vec![stripped(&library_event), permanent_event.clone()]
        );
        assert_eq!(departed_context(&projected, ObjectId(810)), None);
        assert_eq!(departed_trigger_context(&projected, ObjectId(812)), None);
        assert_eq!(state.last_revealed_ids, vec![library_card]);
        assert_eq!(
            departed_context(&state, ObjectId(810)),
            Some(library_card),
            "the rules state keeps the departed record's context"
        );
        assert_eq!(
            departed_trigger_context(&state, ObjectId(812)),
            Some(library_card),
            "the rules state keeps the departed trigger's context"
        );
        assert!(matches!(
            &state.current_trigger_events[0],
            GameEvent::EffectResolved {
                subject: Some(_),
                ..
            }
        ));

        // U-H3. CR 400.2 + CR 401.2 + CR 603.3: a held as-enters roll context whose
        // ability names the library card is dropped from every viewer's parked entry.
        let roll = GameEvent::DieRolled {
            player_id: PlayerId(0),
            sides: 6,
            result: Some(4),
            pre_entry_source: Some(permanent),
        };
        let mut parked = crate::types::game_state::ParkedEntry::occurred(roll);
        parked.held_triggers = vec![crate::game::triggers::PendingTriggerContext::single(
            crate::game::triggers::PendingTrigger::ordinary(
                ObjectId(900),
                PlayerId(0),
                None,
                Box::new(with_context(library_card, &state)),
                0,
            ),
        )];
        state.deferred_entry_events.push(parked);
        let authoritative = state.deferred_entry_events.clone();
        assert_eq!(
            authoritative[0].held_triggers[0]
                .pending
                .ability
                .effect_context_object
                .as_ref()
                .map(|snapshot| snapshot.object_id),
            Some(library_card),
            "reach guard: the held context names the library card"
        );
        for (viewer, projected) in [
            ("P0", filter_state_for_viewer(&state, PlayerId(0))),
            ("P1", filter_state_for_viewer(&state, PlayerId(1))),
            ("unseated", filter_state_for_unseated_viewer(&state)),
        ] {
            assert_eq!(projected.deferred_entry_events.len(), 1, "{viewer}");
            assert!(
                projected.deferred_entry_events[0].held_triggers.is_empty(),
                "{viewer}: the held context is dropped"
            );
        }
        assert_eq!(
            state.deferred_entry_events, authoritative,
            "the rules state keeps the held context"
        );
    }

    fn exile_with_alt_cost_permission(
        source: ObjectId,
        owner: PlayerId,
        offer_id: Option<crate::types::identifiers::ResolutionCastOfferId>,
        receipts: Vec<crate::types::ability::ResolutionCastDelayedTriggerReceipt>,
    ) -> crate::types::ability::CastingPermission {
        use crate::types::ability::{
            CastingPermission, ExileGrantCostProvenance, ResolutionCastCleanup,
            ResolutionCastFacePolicy, ResolutionCastSuccessAction, ResolutionMvRejectAction,
        };

        CastingPermission::ExileWithAltCost {
            cost: ManaCost::SelfManaCost,
            cost_provenance: ExileGrantCostProvenance::NormalCost,
            cast_transformed: false,
            constraint: None,
            granted_to: Some(owner),
            resolution_cleanup: Some(ResolutionCastCleanup {
                source_id: source,
                offer_id,
                face_policy: ResolutionCastFacePolicy::new(TargetFilter::Any, source, owner, None),
                exiled_misses: Vec::new(),
                reject_action: ResolutionMvRejectAction::RemainExiled,
                success_action: ResolutionCastSuccessAction::BottomMisses,
                delayed_trigger_receipts: receipts,
                indicated_action: None,
            }),
            duration: None,
            source_id: None,
            graveyard_replacement: None,
            enters_with_counter: None,
            enters_with_modifications: Default::default(),
            mana_spend_permission: None,
            cast_cost_modifier: None,
            single_use_group: None,
            alt_ability_cost: None,
        }
    }

    fn departed_record(
        object: crate::game::game_object::GameObject,
    ) -> crate::types::game_state::DepartedStackSpell {
        use crate::types::game_state::{DepartedStackSpell, StackEntry, StackEntryKind};

        let id = object.id;
        let controller = object.controller;
        DepartedStackSpell {
            entry: StackEntry {
                id,
                source_id: id,
                controller,
                kind: StackEntryKind::ActivatedAbility {
                    source_id: id,
                    ability: Box::new(ResolvedAbility::new(Effect::NoOp, vec![], id, controller)),
                },
            },
            object: Box::new(object),
        }
    }

    /// The construction this projection replaced: every entry taken mutably.
    fn every_entry_redaction(state: &GameState) -> GameState {
        let mut projected = state.clone();
        redact_paid_cast_cleanup_authority(&mut projected.waiting_for);
        let object_ids: Vec<_> = projected.objects.keys().copied().collect();
        for object_id in object_ids {
            if let Some(object) = projected.objects.get_mut(&object_id) {
                redact_casting_permission_cleanup_authority(&mut object.casting_permissions);
            }
        }
        for (_, incarnations) in projected.departed_stack_spells.iter_mut() {
            for (_, departed) in incarnations.iter_mut() {
                redact_casting_permission_cleanup_authority(
                    &mut departed.object.casting_permissions,
                );
            }
        }
        projected
    }

    fn dina_fixture() -> GameState {
        use std::io::Read;

        let gz = include_bytes!("../../tests/fixtures/dina_conqueror_4p.json.gz");
        let mut json = String::new();
        flate2::read::GzDecoder::new(&gz[..])
            .read_to_string(&mut json)
            .expect("fixture .json.gz must inflate to UTF-8 JSON");
        let mut envelope: serde_json::Value =
            serde_json::from_str(&json).expect("dump envelope parses as JSON");
        // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
        crate::types::game_state::record_captured_onsets(&mut envelope);
        serde_json::from_value::<crate::types::game_state::PersistedGameState>(
            envelope["gameState"].clone(),
        )
        .expect("gameState deserializes through the production decoder")
        .into_game_state()
        .expect("persisted test snapshot satisfies the checked restore contract")
    }

    fn sole_cleanup(
        permissions: &[crate::types::ability::CastingPermission],
    ) -> &crate::types::ability::ResolutionCastCleanup {
        match permissions {
            [crate::types::ability::CastingPermission::ExileWithAltCost {
                resolution_cleanup: Some(cleanup),
                ..
            }] => cleanup,
            other => panic!("expected one ExileWithAltCost permission with a cleanup: {other:?}"),
        }
    }

    #[test]
    fn paid_cast_cleanup_projection_shares_maps_with_nothing_to_redact() {
        use crate::types::ability::CastingPermission;

        let owner = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(9_001),
            owner,
            "Cleanup source".into(),
            Zone::Battlefield,
        );
        let redacted = create_object(
            &mut state,
            CardId(9_002),
            owner,
            "Already redacted".into(),
            Zone::Exile,
        );
        let adventurer = create_object(
            &mut state,
            CardId(9_003),
            owner,
            "Adventurer".into(),
            Zone::Exile,
        );
        state
            .objects
            .get_mut(&redacted)
            .unwrap()
            .casting_permissions = vec![exile_with_alt_cost_permission(
            source,
            owner,
            None,
            Vec::new(),
        )];
        state
            .objects
            .get_mut(&adventurer)
            .unwrap()
            .casting_permissions = vec![CastingPermission::AdventureCreature];
        let departed = departed_record(state.objects[&redacted].clone());
        state
            .departed_stack_spells
            .entry(ObjectId(9_999))
            .or_default()
            .insert(0, departed);

        assert!(matches!(
            state.objects[&redacted].casting_permissions.as_slice(),
            [CastingPermission::ExileWithAltCost {
                resolution_cleanup: Some(_),
                ..
            }]
        ));
        assert!(!state.objects[&adventurer].casting_permissions.is_empty());
        assert!(!state.departed_stack_spells.is_empty());

        let projected = project_paid_cast_cleanup_authority(&state);

        assert!(
            projected.objects.ptr_eq(&state.objects),
            "a state with nothing to redact must share its object map with the projection"
        );
        assert!(
            projected
                .departed_stack_spells
                .ptr_eq(&state.departed_stack_spells),
            "a state with nothing to redact must share its departed spells with the projection"
        );
    }

    #[test]
    fn paid_cast_cleanup_projection_equals_every_entry_redaction() {
        use crate::types::ability::{CastingPermission, ResolutionCastDelayedTriggerReceipt};
        use crate::types::identifiers::{
            DelayedTriggerInstanceId, DelayedTriggerToken, ResolutionCastOfferId,
        };

        let mut state = dina_fixture();
        let mut ids: Vec<ObjectId> = state.objects.keys().copied().collect();
        ids.sort();
        let (dirty, adventurer, source) = (ids[0], ids[1], ids[2]);
        let owner = state.objects[&dirty].owner;
        let offer_id = ResolutionCastOfferId(73);
        let receipt = ResolutionCastDelayedTriggerReceipt {
            offer_id,
            token: DelayedTriggerToken(37),
            instance: DelayedTriggerInstanceId(41),
            source_id: source,
        };
        state.objects.get_mut(&dirty).unwrap().casting_permissions =
            vec![exile_with_alt_cost_permission(
                source,
                owner,
                Some(offer_id),
                vec![receipt],
            )];
        state
            .objects
            .get_mut(&adventurer)
            .unwrap()
            .casting_permissions = vec![CastingPermission::AdventureCreature];
        let departed_id = ObjectId(ids.last().unwrap().0 + 1);
        let departed = departed_record(state.objects[&dirty].clone());
        state
            .departed_stack_spells
            .entry(departed_id)
            .or_default()
            .insert(0, departed);

        let before = serde_json::to_value(&state).unwrap();
        let reference = every_entry_redaction(&state);
        let projected = project_paid_cast_cleanup_authority(&state);

        assert!(
            serde_json::to_value(&projected).unwrap() == serde_json::to_value(&reference).unwrap(),
            "the projection must equal the every-entry redaction"
        );

        let authoritative_object = sole_cleanup(&state.objects[&dirty].casting_permissions);
        let authoritative_departed = sole_cleanup(
            &state.departed_stack_spells[&departed_id][&0]
                .object
                .casting_permissions,
        );
        for cleanup in [authoritative_object, authoritative_departed] {
            assert!(cleanup.offer_id.is_some() && !cleanup.delayed_trigger_receipts.is_empty());
        }
        let projected_object = sole_cleanup(&projected.objects[&dirty].casting_permissions);
        let projected_departed = sole_cleanup(
            &projected.departed_stack_spells[&departed_id][&0]
                .object
                .casting_permissions,
        );
        for cleanup in [projected_object, projected_departed] {
            assert!(cleanup.offer_id.is_none() && cleanup.delayed_trigger_receipts.is_empty());
        }
        assert!(
            serde_json::to_value(&state).unwrap() == before,
            "projecting must not alter the authoritative state"
        );

        assert!(
            !std::ptr::eq(&state.objects[&dirty], &projected.objects[&dirty]),
            "a redacted object must be written, not shared"
        );
        let shared = ids
            .iter()
            .filter(|id| **id != dirty)
            .filter(|id| std::ptr::eq(&state.objects[*id], &projected.objects[*id]))
            .count();
        assert!(
            shared > 0,
            "redacting one object must not copy every other object"
        );
    }

    #[test]
    fn un_actions_gotcha_offers_and_opt_in_are_filtered_to_viewer() {
        let mut state = GameState::new_two_player(42);
        state.un_actions.enabled_players = vec![PlayerId(0), PlayerId(1)];
        let binding = crate::types::identifiers::ObjectIdentityBinding::new(
            crate::types::identifiers::ObjectIncarnationRef {
                object_id: ObjectId(100),
                incarnation: 0,
            },
            Zone::Graveyard,
        );
        state.un_actions.gotcha_offers = vec![
            crate::types::un_actions::GotchaOffer {
                id: 1,
                player: PlayerId(0),
                source: binding,
                returns: binding,
            },
            crate::types::un_actions::GotchaOffer {
                id: 2,
                player: PlayerId(1),
                source: binding,
                returns: binding,
            },
        ];

        // Viewer P0 sees only P0's offer and P0's enabled status.
        let p0_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(p0_view.un_actions.enabled_players, vec![PlayerId(0)]);
        assert_eq!(p0_view.un_actions.gotcha_offers.len(), 1);
        assert_eq!(p0_view.un_actions.gotcha_offers[0].id, 1);
        assert_eq!(p0_view.un_actions.gotcha_offers[0].player, PlayerId(0));

        // Viewer P1 sees only P1's offer and P1's enabled status.
        let p1_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_eq!(p1_view.un_actions.enabled_players, vec![PlayerId(1)]);
        assert_eq!(p1_view.un_actions.gotcha_offers.len(), 1);
        assert_eq!(p1_view.un_actions.gotcha_offers[0].id, 2);
        assert_eq!(p1_view.un_actions.gotcha_offers[0].player, PlayerId(1));

        // Unseated spectator sees no gotcha offers and no enabled players.
        let spectator_view = filter_state_for_unseated_viewer(&state);
        assert!(spectator_view.un_actions.enabled_players.is_empty());
        assert!(spectator_view.un_actions.gotcha_offers.is_empty());
    }

    /// CR 603.2h: a resolution cast's carried "Do this only once each turn" limit is
    /// rules-execution authority. Both carriers — the paid `GraveyardPaidCast` offer and
    /// the elected `ExileWithAltCost` permission — reach every viewer with it cleared,
    /// beside the existing `offer_id` redaction, while the authoritative state keeps it.
    #[test]
    fn resolution_cast_indicated_action_is_redacted_from_viewer_copies() {
        use crate::types::ability::{
            CastingPermission, IndicatedActionLimit, ResolutionCastCleanup,
            TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef, TriggerDefinitionRef,
        };
        use crate::types::identifiers::{ObjectIncarnationRef, ResolutionCastOfferId};

        let owner = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(9_101),
            owner,
            "Limited source".into(),
            Zone::Battlefield,
        );
        let hit_card = create_object(
            &mut state,
            CardId(9_102),
            owner,
            "Offered card".into(),
            Zone::Graveyard,
        );
        let limit = IndicatedActionLimit {
            ledger_ref: TriggerDefinitionRef {
                source: ObjectIncarnationRef::of(source, 0),
                occurrence: TriggerDefinitionOccurrenceRef::Printed {
                    base_set: TriggerBaseSetInstanceRef::INITIAL,
                    printed_index: 0,
                },
            },
            controller: owner,
        };
        let offer_id = ResolutionCastOfferId(91);
        let mut permission =
            exile_with_alt_cost_permission(source, owner, Some(offer_id), Vec::new());
        let CastingPermission::ExileWithAltCost {
            resolution_cleanup: Some(permission_cleanup),
            ..
        } = &mut permission
        else {
            unreachable!("the helper builds an ExileWithAltCost with a cleanup");
        };
        permission_cleanup.indicated_action = Some(Box::new(limit.clone()));
        let offer_cleanup: ResolutionCastCleanup = permission_cleanup.clone();
        state
            .objects
            .get_mut(&hit_card)
            .unwrap()
            .casting_permissions = vec![permission];
        state.waiting_for = WaitingFor::CastOffer {
            player: owner,
            kind: CastOfferKind::GraveyardPaidCast {
                hit_card,
                mana_spend_permission: None,
                graveyard_replacement: None,
                enters_with_modifications: Default::default(),
                cast_transformed: false,
                additional_cost: None,
                cleanup: offer_cleanup,
                alternative_cost: None,
            },
        };
        let before = serde_json::to_value(&state).unwrap();

        for viewer in [owner, PlayerId(1)] {
            let view = filter_state_for_viewer(&state, viewer);
            let WaitingFor::CastOffer {
                kind: CastOfferKind::GraveyardPaidCast { cleanup, .. },
                ..
            } = &view.waiting_for
            else {
                panic!("{viewer:?}: the viewer keeps the public paid-cast prompt");
            };
            assert_eq!(
                cleanup.offer_id, None,
                "reach: the offer cleanup was redacted"
            );
            assert_eq!(cleanup.indicated_action, None, "{viewer:?}: offer carrier");
            let permission_cleanup = sole_cleanup(&view.objects[&hit_card].casting_permissions);
            assert_eq!(permission_cleanup.offer_id, None);
            assert_eq!(
                permission_cleanup.indicated_action, None,
                "{viewer:?}: permission carrier"
            );
        }

        assert!(
            serde_json::to_value(&state).unwrap() == before,
            "redacting viewer copies must not alter the authoritative state"
        );
        let WaitingFor::CastOffer {
            kind: CastOfferKind::GraveyardPaidCast { cleanup, .. },
            ..
        } = &state.waiting_for
        else {
            unreachable!("the authoritative prompt is unchanged");
        };
        assert_eq!(cleanup.indicated_action.as_deref(), Some(&limit));
        assert_eq!(
            sole_cleanup(&state.objects[&hit_card].casting_permissions)
                .indicated_action
                .as_deref(),
            Some(&limit)
        );
    }

    /// Test of Faith's Oracle text: its resolution installs one rider in the arena.
    const TEST_OF_FAITH: &str = "Prevent the next 3 damage that would be dealt to target \
         creature this turn. For each 1 damage prevented this way, put a +1/+1 counter on \
         that creature.";

    /// CR 615.5: Test of Faith resolved onto P0's Bear, face up or face down (CR 708.2,
    /// with the card underneath kept in `back_face`, as a morph or manifest keeps it).
    /// Returns the state, the Bear, and the spell, now in its owner's graveyard.
    fn test_of_faith_on_bear(face_down: bool) -> (GameState, ObjectId, ObjectId) {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Bear", 3, 3).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Test of Faith", true, TEST_OF_FAITH)
            .id();
        let mut runner = scenario.build();
        if face_down {
            let object = runner.state_mut().objects.get_mut(&bear).unwrap();
            let back_face = snapshot_object_face(object);
            object.back_face = Some(back_face);
            apply_face_down_creature_characteristics(object, &FaceDownProfile::vanilla_2_2());
        }
        runner.cast(spell).target_objects(&[bear]).resolve();
        let state = runner.state().clone();
        assert!(
            state.objects[&bear].replacement_definitions.len() == 1
                && state.objects[&bear].replacement_definitions[0].runtime_execute
                    == Some(ReplacementContinuationId(0))
                && state.replacement_continuations.len() == 1
                && state.replacement_continuations[0].source_id == spell
                && state.objects[&spell].zone == Zone::Graveyard,
            "reach guard: Test of Faith installed one rider, sourced by the spell, that the \
             Bear's shield names (face_down={face_down})"
        );
        (state, bear, spell)
    }

    /// The ids `projection` hides by name.
    fn hidden_in(projection: &GameState) -> HashSet<ObjectId> {
        projection
            .objects
            .iter()
            .filter(|(_, object)| object.name == HIDDEN_CARD_NAME)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The projection decodes through the transport path.
    fn decode_projection(projection: &GameState) -> GameState {
        serde_json::from_value::<GameState>(serde_json::to_value(projection).unwrap())
            .unwrap_or_else(|error| panic!("the projection decodes: {error}"))
    }

    /// CR 615.5 + CR 400.2: an opponent's projection keeps `replacement_continuations`
    /// whole, so a projected shield's handle still names an entry: the projection decodes
    /// through the transport path and the handle resolves to the installed rider, for a
    /// face-up host and for a face-down one (CR 708.2 + CR 708.5) alike.
    #[test]
    fn projected_replacement_rider_handle_decodes_through_the_transport_path() {
        for face_down in [false, true] {
            let (state, bear, _) = test_of_faith_on_bear(face_down);
            let shield = &state.objects[&bear].replacement_definitions[0];
            let expected_projection = if face_down {
                Some(IdentityProjection::FaceDownRedacted)
            } else {
                None
            };
            assert_eq!(
                identity_projection_for_viewer(&state, P1)
                    .get(&bear)
                    .copied(),
                expected_projection,
                "reach guard: the opponent's identity decision (face_down={face_down})"
            );

            let projection = filter_state_for_viewer(&state, P1);
            if face_down {
                assert!(
                    projection.objects[&bear].name == HIDDEN_CARD_NAME
                        && projection.objects[&bear].back_face.is_none()
                        && state.objects[&bear].back_face.is_some(),
                    "the opponent sees the face-down Bear's identity redacted"
                );
            } else {
                assert_eq!(projection.objects[&bear].name, "Bear");
            }
            assert_eq!(
                projection.replacement_continuations, state.replacement_continuations,
                "the projection keeps the arena whole (face_down={face_down})"
            );
            let decoded = decode_projection(&projection);
            let projected = &decoded.objects[&bear].replacement_definitions[0];
            assert_eq!(
                projected.runtime_execute, shield.runtime_execute,
                "the projected shield keeps its handle (face_down={face_down})"
            );
            assert_eq!(
                decoded.replacement_rider(projected),
                state.replacement_rider(shield),
                "the projected handle resolves to the installed rider (face_down={face_down})"
            );
        }
    }

    /// CR 615.5 + CR 400.2 + CR 400.7: Test of Faith's rider outlives its shield in the
    /// arena. Once the Bear dies and the spell returns to its owner's hand, no definition
    /// in the opponent's projection names the rider and its source is hidden, so the
    /// opponent receives an inert entry at the same position while the owner, who sees
    /// that hand, keeps it whole. With `host_hidden`, the hand card carries the shield, so
    /// the authoritative state still names the rider and only the projection's
    /// `hide_card` leaves it unnamed.
    #[test]
    fn unreferenced_rider_naming_a_hidden_source_is_blanked_for_the_opponent() {
        for host_hidden in [false, true] {
            let (mut state, bear, spell) = test_of_faith_on_bear(false);
            let shield = state.objects[&bear].replacement_definitions[0].clone();
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, bear, Zone::Graveyard, &mut events);
            crate::game::zones::move_to_zone(&mut state, spell, Zone::Hand, &mut events);
            if host_hidden {
                state
                    .objects
                    .get_mut(&spell)
                    .unwrap()
                    .replacement_definitions
                    .push(shield);
            }
            let expected_references = if host_hidden {
                BTreeSet::from([0])
            } else {
                BTreeSet::new()
            };
            assert_eq!(
                state.referenced_replacement_continuations().unwrap(),
                expected_references,
                "reach guard: the authoritative references (host_hidden={host_hidden})"
            );

            let opponent = filter_state_for_viewer(&state, P1);
            assert!(
                hidden_in(&opponent).contains(&spell),
                "reach guard: the spell in its owner's hand is hidden from the opponent"
            );
            assert_eq!(
                opponent.replacement_continuations.len(),
                1,
                "the entry keeps its position (host_hidden={host_hidden})"
            );
            let blanked = &opponent.replacement_continuations[0];
            assert!(
                blanked.source_id == ObjectId(0)
                    && matches!(blanked.effect, Effect::NoOp)
                    && blanked.sub_ability.is_none(),
                "the opponent's entry reveals nothing about the hidden spell \
                 (host_hidden={host_hidden}): {blanked:?}"
            );
            assert_eq!(
                state.replacement_continuations[0].source_id, spell,
                "the authoritative arena is untouched"
            );
            assert_eq!(
                filter_state_for_viewer(&state, P0).replacement_continuations,
                state.replacement_continuations,
                "the owner sees its own hand, so its entry stays whole"
            );
            assert_eq!(
                decode_projection(&opponent).replacement_continuations,
                opponent.replacement_continuations,
                "the redacted projection decodes (host_hidden={host_hidden})"
            );
        }
    }

    /// CR 615.5 + CR 400.2: a rider that a live shield still names keeps today's
    /// projection when its source is hidden: the payment redaction alone, so it equals the
    /// authoritative rider modulo that redaction and keeps its source. Covers an
    /// object-hosted shield on a public host and a floating `pending_damage_replacements`
    /// shield.
    #[test]
    fn referenced_rider_naming_a_hidden_source_keeps_its_projection() {
        for floating in [false, true] {
            let (mut state, bear, spell) = test_of_faith_on_bear(false);
            if floating {
                let shield = state.objects[&bear].replacement_definitions[0].clone();
                state
                    .objects
                    .get_mut(&bear)
                    .unwrap()
                    .replacement_definitions
                    .clear();
                state.pending_damage_replacements.push(shield);
            }
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, spell, Zone::Hand, &mut events);
            assert_eq!(
                state.referenced_replacement_continuations().unwrap(),
                BTreeSet::from([0]),
                "reach guard: a live shield names the rider (floating={floating})"
            );

            let opponent = filter_state_for_viewer(&state, P1);
            let hidden = hidden_in(&opponent);
            assert!(
                hidden.contains(&spell) && !hidden.contains(&bear),
                "reach guard: the source is hidden and the host is public"
            );
            let mut expected = state.replacement_continuations[0].clone();
            redact_ability_payment(&mut expected, &hidden);
            assert_eq!(
                opponent.replacement_continuations[0], expected,
                "a live rider keeps today's projection (floating={floating})"
            );
            assert_eq!(opponent.replacement_continuations[0].source_id, spell);
        }
    }

    /// CR 615.5 + CR 400.2: a rider no shield names any more, whose source stays in a
    /// public zone, names no hidden object, so the opponent receives it unchanged.
    #[test]
    fn unreferenced_rider_naming_only_public_objects_is_not_blanked() {
        let (mut state, bear, spell) = test_of_faith_on_bear(false);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, bear, Zone::Graveyard, &mut events);
        assert!(
            state
                .referenced_replacement_continuations()
                .unwrap()
                .is_empty(),
            "reach guard: the shield ended, so no definition names the rider"
        );

        let opponent = filter_state_for_viewer(&state, P1);
        assert!(
            !hidden_in(&opponent).contains(&spell),
            "reach guard: the spell stays public in its owner's graveyard"
        );
        assert_eq!(
            opponent.replacement_continuations, state.replacement_continuations,
            "an unreferenced rider naming only public objects is projected unchanged"
        );
    }

    const SOUL_SUMMONS: &str = "Manifest the top card of your library. (Put it onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)";
    const CRYPTIC_COAT: &str = "When this Equipment enters, cloak the top card of your library, then attach this Equipment to it. (To cloak a card, put it onto the battlefield face down as a 2/2 creature with ward {2}. Turn it face up any time for its mana cost if it's a creature card.)\nEquipped creature gets +1/+0 and can't be blocked.\n{1}{U}: Return this Equipment to its owner's hand.";
    const HIDDEN_DRAGONSLAYER: &str = "Lifelink\nMegamorph {2}{W} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its megamorph cost and put a +1/+1 counter on it.)\nWhen this creature is turned face up, destroy target creature with power 4 or greater an opponent controls.";

    fn after_layer_pass(mut view: GameState) -> GameState {
        crate::game::layers::mark_layers_full(&mut view);
        crate::game::layers::flush_layers(&mut view);
        view
    }

    /// Serra Angel ({3}{W}{W} Creature — Angel 4/4, Flying, Vigilance) on top of P0's library.
    fn serra_angel_on_library_top(scenario: &mut GameScenario) -> ObjectId {
        let angel = scenario.add_card_to_library_top(P0, "Serra Angel");
        let obj = scenario.state.objects.get_mut(&angel).unwrap();
        obj.card_types = CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Angel".to_string()],
        };
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(4));
        obj.set_toughness(Some(4));
        obj.set_copiable_base_power(Some(4));
        obj.set_copiable_base_toughness(Some(4));
        obj.keywords = vec![Keyword::Flying, Keyword::Vigilance];
        obj.base_keywords = obj.keywords.clone();
        angel
    }

    fn soul_summons_manifests_serra_angel() -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let angel = serra_angel_on_library_top(&mut scenario);
        let summons = scenario
            .add_spell_to_hand_from_oracle(P0, "Soul Summons", false, SOUL_SUMMONS)
            .id();
        let mut runner = scenario.build();
        runner.cast(summons).resolve();
        let state = runner.state().clone();
        assert!(
            state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "reach guard: Soul Summons resolved completely"
        );
        let obj = &state.objects[&angel];
        assert!(
            obj.zone == Zone::Battlefield && obj.face_down && obj.back_face.is_some(),
            "reach guard: Serra Angel was manifested face down"
        );
        (state, angel)
    }

    fn assert_redacted_for_p1(state: &GameState, id: ObjectId) {
        assert_eq!(
            identity_projection_for_viewer(state, P1).get(&id).copied(),
            Some(IdentityProjection::FaceDownRedacted),
            "reach guard: the opponent may not look under the face-down object"
        );
    }

    fn object_json(state: &GameState, id: ObjectId) -> String {
        serde_json::to_string(&state.objects[&id]).expect("object serializes")
    }

    /// CR 708.2a + CR 701.40a: an observer's view of a manifested card keeps its public 2/2
    /// Creature values, live and base, through a layer pass.
    #[test]
    fn manifest_observer_view_keeps_face_down_base_characteristics_through_layer_pass() {
        let (state, angel) = soul_summons_manifests_serra_angel();
        assert_redacted_for_p1(&state, angel);

        let view = after_layer_pass(proposer_hidden_view(&state, P1));
        let obj = &view.objects[&angel];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(2), Some(2))
        );
        assert_eq!(
            (
                obj.copiable_base_power(Reader::Outside),
                obj.copiable_base_toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert_eq!(obj.card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(obj.base_card_types.core_types, vec![CoreType::Creature]);
    }

    /// CR 708.5: the card under a manifest stays hidden from an observer in both consumers;
    /// its base values are the face-down 2/2, never the hidden card's 4/4.
    #[test]
    fn manifest_observer_views_never_carry_the_hidden_card() {
        let (state, angel) = soul_summons_manifests_serra_angel();
        assert_redacted_for_p1(&state, angel);
        let needles = ["Serra Angel", "Angel", "Vigilance", "Flying"];

        let controller = object_json(&filter_state_for_viewer(&state, P0), angel);
        for needle in ["Serra Angel", "Vigilance", "Flying"] {
            assert!(
                controller.contains(needle),
                "control: the controller's view names {needle}"
            );
        }

        let hidden = proposer_hidden_view(&state, P1);
        let views = [
            ("hidden view", hidden.clone()),
            ("hidden view after a layer pass", after_layer_pass(hidden)),
            ("wire snapshot", filter_state_for_viewer(&state, P1)),
        ];
        for (label, view) in &views {
            let obj = &view.objects[&angel];
            assert_eq!(obj.name, HIDDEN_CARD_NAME, "{label}");
            assert!(obj.back_face.is_none(), "{label}");
            let json = object_json(view, angel);
            for needle in needles {
                assert!(!json.contains(needle), "{label} leaks {needle}");
            }
        }
        for (label, view) in &views {
            let obj = &view.objects[&angel];
            assert_eq!(
                (
                    obj.copiable_base_power(Reader::Outside),
                    obj.copiable_base_toughness(Reader::Outside)
                ),
                (Some(2), Some(2)),
                "{label}"
            );
        }
    }

    /// CR 701.58a: an observer's view of a cloaked card keeps its public 2/2 Creature base
    /// values and its ward {2}.
    #[test]
    fn cloak_observer_view_keeps_face_down_base_characteristics_and_ward() {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let angel = serra_angel_on_library_top(&mut scenario);
        let coat = scenario
            .add_artifact_to_hand_from_oracle(P0, "Cryptic Coat", CRYPTIC_COAT)
            .with_subtypes(vec!["Equipment"])
            .id();
        let mut runner = scenario.build();
        runner.cast(coat).resolve();
        runner.resolve_top();
        let state = runner.state().clone();
        let ward = vec![Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))];
        let cloaked = &state.objects[&angel];
        assert!(
            cloaked.zone == Zone::Battlefield
                && cloaked.face_down
                && cloaked.back_face.is_some()
                && cloaked.keywords == ward
                && cloaked.base_keywords == ward,
            "reach guard: the ETB trigger cloaked Serra Angel with ward {{2}}"
        );
        assert_redacted_for_p1(&state, angel);
        assert_eq!(
            state.objects[&coat]
                .attached_to
                .as_ref()
                .and_then(|attached| attached.as_object()),
            Some(angel),
            "reach guard: the Coat equips the cloaked card"
        );

        let view = after_layer_pass(proposer_hidden_view(&state, P1));
        let obj = &view.objects[&angel];
        assert_eq!(
            (
                obj.copiable_base_power(Reader::Outside),
                obj.copiable_base_toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            (Some(3), Some(2))
        );
        assert_eq!(obj.base_card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(obj.keywords, ward);
        assert_eq!(obj.base_keywords, ward);
    }

    /// CR 708.4 + CR 708.2a: a spell cast face down keeps its public 2/2 Creature base values
    /// in an observer's view while on the stack, and its card stays hidden.
    #[test]
    fn face_down_stack_spell_observer_view_keeps_face_down_base_characteristics() {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(crate::types::phase::Phase::PreCombatMain);
        let slayer = scenario
            .add_creature_to_hand(P0, "Hidden Dragonslayer", 2, 1)
            .with_subtypes(vec!["Human", "Warrior"])
            .from_oracle_text_with_keywords(&["Lifelink", "Megamorph"], HIDDEN_DRAGONSLAYER)
            .id();
        let colorless = || {
            crate::types::mana::ManaUnit::new(
                crate::types::mana::ManaType::Colorless,
                ObjectId(0),
                false,
                vec![],
            )
        };
        scenario.with_mana_pool(P0, vec![colorless(), colorless(), colorless()]);
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&slayer].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: slayer,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::AlternativeCastChoice {
                    keyword: crate::types::game_state::AlternativeCastKeyword::FaceDown,
                    ..
                }
            ),
            "reach guard: megamorph offers the face-down cast"
        );
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: crate::types::actions::AlternativeCastDecision::Alternative,
            })
            .unwrap();
        let state = runner.state().clone();
        assert!(
            state.stack.iter().any(|entry| entry.id == slayer)
                && state.objects[&slayer].face_down
                && state.objects[&slayer].back_face.is_some(),
            "reach guard: Hidden Dragonslayer is a face-down spell on the stack"
        );
        assert_redacted_for_p1(&state, slayer);
        let needles = ["Dragonslayer", "Human", "Warrior", "Lifelink", "Megamorph"];
        let controller = object_json(&filter_state_for_viewer(&state, P0), slayer);
        for needle in needles {
            assert!(
                controller.contains(needle),
                "control: the controller's view names {needle}"
            );
        }

        let views = [
            (
                "hidden view after a layer pass",
                after_layer_pass(proposer_hidden_view(&state, P1)),
            ),
            ("wire snapshot", filter_state_for_viewer(&state, P1)),
        ];
        for (label, view) in &views {
            let json = object_json(view, slayer);
            for needle in needles {
                assert!(!json.contains(needle), "{label} leaks {needle}");
            }
        }
        for (label, view) in &views {
            let obj = &view.objects[&slayer];
            assert_eq!(
                (
                    obj.copiable_base_power(Reader::Outside),
                    obj.copiable_base_toughness(Reader::Outside)
                ),
                (Some(2), Some(2)),
                "{label}"
            );
            assert_eq!(
                obj.base_card_types.core_types,
                vec![CoreType::Creature],
                "{label}"
            );
        }
    }

    /// CR 701.20a + CR 400.2: a reveal selection offered before anything is revealed
    /// ("reveal any number of artifact cards in your hand") lists the matching cards of the
    /// chooser's HIDDEN hand. The chooser keeps every candidate; an opponent or an unseated
    /// spectator learns neither which cards match nor how many.
    #[test]
    fn reveal_choice_candidates_are_private_to_the_chooser() {
        use crate::types::ability::{ObjectSelectionCardinality, TargetFilter};
        let reveal_candidates = |waiting_for: &WaitingFor| match waiting_for {
            WaitingFor::RevealChoice { cards, .. } => cards.clone(),
            other => panic!("expected a RevealChoice, got {other:?}"),
        };
        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Artifact A".to_string(),
            Zone::Hand,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Artifact B".to_string(),
            Zone::Hand,
        );
        state.waiting_for = WaitingFor::RevealChoice {
            player: PlayerId(0),
            cards: vec![a, b],
            filter: TargetFilter::Any,
            optional: false,
            decline_runs_continuation: false,
            cardinality: ObjectSelectionCardinality::AnyNumber,
            pending_mana_ability: None,
        };

        // Zero revealed so far: the chooser sees every option, nobody else sees any.
        assert_eq!(
            reveal_candidates(&filter_state_for_viewer(&state, PlayerId(0)).waiting_for),
            vec![a, b]
        );
        assert!(
            reveal_candidates(&filter_state_for_viewer(&state, PlayerId(1)).waiting_for).is_empty()
        );
        assert!(
            reveal_candidates(&filter_state_for_unseated_viewer(&state).waiting_for).is_empty()
        );

        // CR 400.2: the projection never conditions on which candidates are
        // already public — partially or fully revealed, a viewer without access
        // to the chooser's hand still receives no candidate list.
        for revealed in [a, b] {
            state.revealed_cards.insert(revealed);
            assert!(
                reveal_candidates(&filter_state_for_viewer(&state, PlayerId(1)).waiting_for)
                    .is_empty()
            );
            assert!(
                reveal_candidates(&filter_state_for_unseated_viewer(&state).waiting_for).is_empty()
            );
        }
        assert_eq!(
            reveal_candidates(&filter_state_for_viewer(&state, PlayerId(0)).waiting_for),
            vec![a, b]
        );
    }

    #[test]
    fn actor_only_prompts_are_concealed() {
        let player = PlayerId(0);
        let object_id = ObjectId(1);
        let card_id = CardId(1);
        let pending_cast = PendingCast::new(
            object_id,
            card_id,
            ResolvedAbility::new(Effect::Planeswalk, vec![], object_id, player),
            ManaCost::NoCost,
        );
        let prompts = [
            WaitingFor::SpliceOffer {
                player,
                pending_cast: Box::new(pending_cast),
                eligible: vec![object_id],
            },
            WaitingFor::ModalFaceChoice {
                player,
                object_id,
                card_id,
                payment_mode: CastPaymentMode::Auto,
                resolution_additional_cost: None,
            },
            WaitingFor::AlternativeCastChoice {
                player,
                object_id,
                card_id,
                payment_mode: CastPaymentMode::Auto,
                keyword: AlternativeCastKeyword::Warp,
                normal_cost: ManaCost::NoCost,
                alternative_cost: None,
                alternative_additional_cost: None,
                alternative_additional_cost_description: None,
            },
            WaitingFor::CastingVariantChoice {
                player,
                object_id,
                card_id,
                payment_mode: CastPaymentMode::Auto,
                options: vec![],
            },
            WaitingFor::MiracleReveal {
                player,
                object_id,
                cost: ManaCost::NoCost,
                displaced_player: player,
            },
        ];
        let mut state = GameState::new_two_player(42);
        for prompt in prompts {
            assert_eq!(prompt_audience(&prompt), PromptAudience::ActorOnly);
            assert_eq!(prompt.acting_player(), Some(player), "{prompt:?}");
            state.waiting_for = prompt;
            assert_eq!(
                concealed_prompt_for_viewer(&state, None),
                Some(WaitingFor::Priority { player })
            );
        }
    }

    #[test]
    fn a_public_event_reaches_everyone() {
        let state = GameState::new_two_player(42);
        let events = [GameEvent::LifeChanged {
            player_id: PlayerId(0),
            position: Default::default(),
            amount: -1,
            new_total: Default::default(),
            damage_source: Default::default(),
        }];
        for viewer in [PlayerId(1), PlayerId(u8::MAX)] {
            assert_eq!(
                filter_events_for_viewer(&events, &state, viewer),
                events.to_vec()
            );
        }
    }
}
