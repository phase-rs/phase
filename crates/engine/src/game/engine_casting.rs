use crate::game::object_reads::Reader;
use std::collections::BTreeSet;

use serde::ser::{Impossible, SerializeMap, SerializeStruct};
use serde::{Serialize, Serializer};

use crate::types::ability::{
    AbilityCost, AbilityUseTally, ActivationRestriction, AdditionalCost, BeholdCostAction,
    TapCreaturesSelectionMode, TargetFilter,
};
use crate::types::actions::GameAction;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    ActionDisposition, ActivationReversal, CastOfferKind, CastTimingRoute, CastingVariant,
    CollectEvidenceResume, GameState, ManaHistory, ManaHistoryPhase, ManaStep, PendingCast,
    PendingCastOwner, PendingCastStage, PendingManaAbility, PersistedRestoreError, PlayerDeckPool,
    ResolutionPaymentTranscriptEntry, SpellCastReversal, SpellCastUndo, SpellPaymentInverse,
    WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaCost;
use crate::types::player::PlayerId;
use crate::types::resolved_commands::{ResolvedPromptTransition, ResolvedRulesCommand};
use crate::types::zones::{ExileCostSourceZone, Zone};

use super::engine::EngineError;
use super::game_object::UndecodedObjectRules;
use super::{casting, casting_costs, mana_abilities, restrictions};
use casting_costs::{CostSelection, SpellCostPayment};

// A cast can start after its enclosing action consumed a parent choice. Share
// that action's existing rollback boundary and retain only the changed members
// needed to reconstruct the later pre-announcement point. Both live only until
// the input finishes; no additional GameState is cloned for this checkpoint.
pub(super) struct CastStartBoundary {
    pub(super) object_id: ObjectId,
    journal_start: usize,
    from_action_boundary: CastUndoLists,
}

/// CR 601.2h + CR 734.1: how one admitted action of an incomplete cast
/// enters the cast's reversal record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CastUndoAction {
    /// An ordinary casting action. Its journal may show part of the total
    /// cost being paid (CR 601.2h).
    Casting,
    /// CR 734.1: the player reverses a mana ability they activated while
    /// casting. Mana abilities are activated before costs are paid
    /// (CR 601.2g), so reversing one pays no cost: it never begins the
    /// cast's inverse, and folds into one an earlier payment began.
    ManaAbilityReversal,
}

impl CastUndoAction {
    /// The role of `action`. Enumerate every variant so a new action must
    /// explicitly declare whether it can reverse a mana ability.
    pub(super) fn of(action: &GameAction) -> Self {
        match action {
            GameAction::UntapLandForMana { .. } => Self::ManaAbilityReversal,
            GameAction::PassPriority
            | GameAction::ChooseMeldPair { .. }
            | GameAction::ChooseEntryAttackTarget { .. }
            | GameAction::PlayLand { .. }
            | GameAction::CastSpell { .. }
            | GameAction::Foretell { .. }
            | GameAction::ActivateAbility { .. }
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
            | GameAction::TapLandForMana { .. }
            | GameAction::ActivateManaSource { .. }
            | GameAction::BackToManaPayment
            | GameAction::SpendPoolMana { .. }
            | GameAction::UnspendPoolMana { .. }
            | GameAction::SelectCards { .. }
            | GameAction::ArrangeLibraryTop { .. }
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
            | GameAction::Equip { .. }
            | GameAction::CrewVehicle { .. }
            | GameAction::ActivateStation { .. }
            | GameAction::SaddleMount { .. }
            | GameAction::Transform { .. }
            | GameAction::PlayFaceDown { .. }
            | GameAction::TurnFaceUp { .. }
            | GameAction::SubmitSideboard { .. }
            | GameAction::ChoosePlayDraw { .. }
            | GameAction::ChooseStartingPlayer { .. }
            | GameAction::ChooseDrawStepPlayer { .. }
            | GameAction::ChooseOption { .. }
            | GameAction::SubmitBid { .. }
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
            | GameAction::ActivateNinjutsu { .. }
            | GameAction::CastSpellAsSneak { .. }
            | GameAction::CastSpellAsWebSlinging { .. }
            | GameAction::CastSpellForFree { .. }
            | GameAction::CastSpellAsMiracle { .. }
            | GameAction::CastSpellAsMadness { .. }
            | GameAction::DecideOptionalEffect { .. }
            | GameAction::ChooseResolutionOptionalPaymentBranch { .. }
            | GameAction::RespondToSpliceOffer { .. }
            | GameAction::DecideOptionalEffectAndRemember { .. }
            | GameAction::PayUnlessCost { .. }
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
            | GameAction::DeclareCompanion { .. }
            | GameAction::ChooseSecretAgendaNames { .. }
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
            | GameAction::CastPreparedCopy { .. }
            | GameAction::ChooseSpecializeColor { .. }
            | GameAction::CastParadigmCopy { .. }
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
            | GameAction::RevokeResolveAllConsent { .. } => Self::Casting,
        }
    }
}

/// Which serialization a cast-undo capture produces.
#[derive(Clone, Copy)]
enum CastUndoForm {
    /// CR 734.1: the exact serialization, display-only data included, so a
    /// cancelled cast restores every value.
    Exact,
    /// CR 104.4b + CR 203.1 + CR 206.1: the rules projection of the typed value,
    /// which omits display-only data such as a printing.
    Rules,
}

impl CastUndoForm {
    fn to_value<T: serde::Serialize + ?Sized>(
        self,
        value: &T,
    ) -> serde_json::Result<serde_json::Value> {
        match self {
            Self::Exact => serde_json::to_value(value),
            Self::Rules => crate::types::display_only::rules_projection(value),
        }
    }
}

/// Whether the descriptor being written keeps a comparison list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ComparisonIdentity {
    Projected,
    /// A descriptor saved before the comparison list existed; it keeps none
    /// until its reversal ends.
    Legacy,
}

impl ComparisonIdentity {
    fn of(reversal: &crate::types::game_state::SpellCastReversal) -> Self {
        match reversal.comparison_undo {
            Some(_) => Self::Projected,
            None => Self::Legacy,
        }
    }
}

/// One typed state's captures, taken from the same value. The rules capture is
/// absent for a legacy descriptor.
struct CastUndoValues {
    exact: serde_json::Value,
    rules: Option<serde_json::Value>,
}

impl CastUndoValues {
    fn capture(state: &GameState, identity: ComparisonIdentity) -> Result<Self, EngineError> {
        Ok(Self {
            exact: cast_undo_value(state, CastUndoForm::Exact)?,
            rules: match identity {
                ComparisonIdentity::Projected => Some(cast_undo_value(state, CastUndoForm::Rules)?),
                ComparisonIdentity::Legacy => None,
            },
        })
    }

    /// Apply an earlier inverse to both captures in lockstep. A step without a
    /// comparison list drops the rules capture: a legacy inverse never yields one.
    #[cfg(any(test, feature = "test-support"))]
    fn undo(
        &mut self,
        restoration: &[crate::types::game_state::SpellCastUndo],
        comparison: Option<&[crate::types::game_state::SpellCastUndo]>,
    ) -> Result<(), EngineError> {
        for edit in restoration.iter().rev() {
            apply_cast_undo(&mut self.exact, edit)?;
        }
        match (&mut self.rules, comparison) {
            (Some(rules), Some(edits)) => {
                for edit in edits.iter().rev() {
                    apply_cast_undo(rules, edit)?;
                }
            }
            (Some(_), None) => self.rules = None,
            (None, _) => {}
        }
        Ok(())
    }
}

/// The inverse edits from one capture back to an earlier one, in both forms.
#[derive(Clone, Debug, PartialEq)]
struct CastUndoLists {
    restoration: Vec<crate::types::game_state::SpellCastUndo>,
    comparison: Option<Vec<crate::types::game_state::SpellCastUndo>>,
}

impl CastUndoLists {
    /// The edits that turn `after` back into `before`; the comparison list
    /// exists only when both captures have a rules form.
    fn between(before: &CastUndoValues, after: &CastUndoValues) -> Self {
        let diff = |before: &serde_json::Value, after: &serde_json::Value| {
            let mut edits = Vec::new();
            collect_cast_undo(Some(before), Some(after), &mut Vec::new(), &mut edits);
            edits
        };
        Self {
            restoration: diff(&before.exact, &after.exact),
            comparison: match (&before.rules, &after.rules) {
                (Some(before), Some(after)) => Some(diff(before, after)),
                (Some(_), None) | (None, Some(_)) | (None, None) => None,
            },
        }
    }

    fn install(self, root: &mut crate::types::game_state::SpellCastReversal) {
        root.undo = self.restoration;
        root.comparison_undo = self.comparison;
    }
}

struct CastUndoFrame {
    action_boundary: std::sync::Arc<GameState>,
    cast_start: Option<CastStartBoundary>,
}

thread_local! {
    static CAST_START_BOUNDARIES: std::cell::RefCell<Vec<CastUndoFrame>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static CONFIRMED_TAKE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn in_confirmed_take() -> bool {
    CONFIRMED_TAKE.with(|flag| flag.get())
}

/// CR 733.2a + CR 734.1: while a confirmed take replays its recorded choices, the take's own
/// snapshot is the undo authority, so no cast installs a per-cast reversal.
#[must_use]
pub(crate) struct ConfirmedTakeGuard(bool);

impl ConfirmedTakeGuard {
    pub(crate) fn enter() -> Self {
        Self(CONFIRMED_TAKE.with(|flag| flag.replace(true)))
    }
}

impl Drop for ConfirmedTakeGuard {
    fn drop(&mut self) {
        CONFIRMED_TAKE.with(|flag| flag.set(self.0));
    }
}

pub(super) struct CastUndoBoundaryGuard;

impl CastUndoBoundaryGuard {
    pub(super) fn enter(action_boundary: std::sync::Arc<GameState>) -> Self {
        CAST_START_BOUNDARIES.with(|boundaries| {
            boundaries.borrow_mut().push(CastUndoFrame {
                action_boundary,
                cast_start: None,
            });
        });
        Self
    }

    pub(super) fn take(&self) -> Option<CastStartBoundary> {
        CAST_START_BOUNDARIES.with(|boundaries| {
            boundaries
                .borrow_mut()
                .last_mut()
                .and_then(|frame| frame.cast_start.take())
        })
    }

    // Restore in place so each rejection branch in the action boundary
    // doesn't reserve another GameState on the caller's stack.
    pub(super) fn restore(self, state: &mut GameState, action_boundary: std::sync::Arc<GameState>) {
        drop(self);
        *state = super::precast_copy_shortcut::restore_action_boundary(action_boundary);
    }
}

impl Drop for CastUndoBoundaryGuard {
    fn drop(&mut self) {
        CAST_START_BOUNDARIES.with(|boundaries| {
            boundaries.borrow_mut().pop();
        });
    }
}

/// CR 601.2a + CR 734.1: retain the precise pre-announcement point as changes
/// relative to the existing action boundary, rather than cloning another game.
pub(super) fn remember_cast_start(
    state: &GameState,
    object_id: ObjectId,
) -> Result<(), EngineError> {
    CAST_START_BOUNDARIES.with(|boundaries| {
        if let Some(frame) = boundaries.borrow_mut().last_mut() {
            let members = CastUndoMembers::changed(state, &frame.action_boundary, &[]);
            let build = |side: &GameState, form| {
                let value = cast_undo_projected_value(side, &members, form)?;
                #[cfg(feature = "test-support")]
                super::perf_counters::record_cast_start_bytes(
                    serde_json::to_vec(&value).map_or(0, |bytes| bytes.len()),
                );
                Ok(value)
            };
            // A fresh descriptor follows this call, and it always carries a
            // comparison list.
            let lists: Result<CastUndoLists, EngineError> = (|| {
                Ok(CastUndoLists {
                    restoration: cast_undo_edits(state, &frame.action_boundary, &[], |side| {
                        build(side, CastUndoForm::Exact)
                    })?,
                    comparison: Some(cast_undo_edits(
                        state,
                        &frame.action_boundary,
                        &[],
                        |side| build(side, CastUndoForm::Rules),
                    )?),
                })
            })();
            #[cfg(feature = "test-support")]
            check_cast_start_reference(state, &frame.action_boundary, &lists);
            let lists = lists?;
            #[cfg(feature = "test-support")]
            super::perf_counters::record_cast_start_boundary();
            // Synchronous completed casts no longer need their checkpoints.
            frame.cast_start = Some(CastStartBoundary {
                object_id,
                journal_start: state.resolved_rules_journal.entries().len(),
                from_action_boundary: lists,
            });
        }
        Ok(())
    })
}

/// CR 734.1: restore the whole cast's payments before consuming its cleanup.
/// Bad client answers remain ordinary rejected actions; callers use this only
/// for an explicit cancel or a typed failure of the casting procedure.
pub(super) fn restore_spell_cast_before_cancel(
    state: &mut GameState,
    player: PlayerId,
    pending: &PendingCast,
    parent: Option<ObjectId>,
) -> Result<(), EngineError> {
    if pending.activation_ability_index.is_some() {
        return Ok(());
    }
    let Some(reversal) = state.spell_cast_reversal.take() else {
        if pending.alternative_cost_election
            == crate::types::game_state::SpellAlternativeCostElection::Legacy
        {
            return Err(EngineError::ActionNotAllowed("This saved casting step cannot be canceled safely; finish it or load an earlier save".into()));
        }
        return Ok(());
    };
    if reversal.object_id != pending.object_id || reversal.player != player {
        state.spell_cast_reversal = Some(reversal);
        return Err(EngineError::InvalidAction(
            "Cast reversal owner mismatch".into(),
        ));
    }
    if let Some(payment) = &reversal.payment {
        return restore_sparse_cast_fields(state, &payment.undo, parent);
    }
    if !reversal.cost_mutations {
        // No earlier non-mana payment needs undoing. Keep legal mana
        // activations and let the ordinary cancellation remove the declaration.
        return Ok(());
    }
    // CR 734.1: a library disclosure, shuffle or non-stack transfer cannot
    // be undone. Keep that payment window intact rather than pretend to cancel.
    if reversal.library_undo_forbidden {
        state.spell_cast_reversal = Some(reversal);
        return Err(EngineError::ActionNotAllowed(
            "Cannot undo a library disclosure, shuffle or transfer".into(),
        ));
    }
    super::play_trace::cast_mana_abilities_reversed(state);
    restore_sparse_cast_fields(state, &reversal.undo, parent)
}

pub(super) fn restore_sparse_cast_fields(
    state: &mut GameState,
    undo: &[SpellCastUndo],
    parent: Option<ObjectId>,
) -> Result<(), EngineError> {
    // CR 734.1: cancellation applies the restoration list only.
    let mut value = cast_undo_value(state, CastUndoForm::Exact)?;
    let mut changed = std::collections::BTreeSet::new();
    for edit in undo.iter().rev() {
        let Some(field) = edit.path().first() else {
            return Err(EngineError::InvalidAction("Empty cast undo path".into()));
        };
        changed.insert(field.clone());
        apply_cast_undo(&mut value, edit)?;
    }
    // CR 601.2 + CR 734.1: records made after the inverse's base, by the abandoned proposal or
    // the cancel, survive its splices but lie past the allocators it restores.
    if let Some(journal) = value.get_mut(JOURNAL_KEY) {
        crate::types::resolved_commands::ResolvedRulesJournal::retain_allocated_serialized(journal)
            .map_err(|error| {
                EngineError::InvalidAction(format!("Invalid cast undo journal: {error}"))
            })?;
    }
    // CR 606.3: the ordinary object decoder skips per-permanent rule state.
    // Each serialized object carries it beside itself (`cast_undo_value`), so
    // the captured inverse restores it as one unit. The other skipped object
    // read-outs are derived again by finalization.
    let carried = value
        .get_mut(OBJECTS_KEY)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| EngineError::InvalidAction("Invalid cast undo objects".into()))?
        .iter_mut()
        .map(|(id, object)| {
            let rules = object
                .as_object_mut()
                .and_then(|object| object.remove(CAST_UNDO_OBJECT_RULES))
                .ok_or_else(|| {
                    EngineError::InvalidAction("Missing cast undo object rules".into())
                })?;
            Ok((
                serde_json::from_str::<ObjectId>(id).map_err(invalid_cast_undo_rules)?,
                serde_json::from_value::<UndecodedObjectRules>(rules)
                    .map_err(invalid_cast_undo_rules)?,
            ))
        })
        .collect::<Result<Vec<_>, EngineError>>()?;
    let mut restored = crate::types::game_state::GameStateDecode::decode_cast_inverse(
        value, parent,
    )
    .map_err(|error| EngineError::InvalidAction(format!("Invalid cast undo state: {error}")))?;
    for (id, rules) in carried {
        restored
            .objects
            .get_mut(&id)
            .ok_or_else(|| EngineError::InvalidAction("Missing cast undo rules object".into()))?
            .restore_undecoded_rules(rules);
    }
    // CR 702.16p: an inverse recorded by an older save names a permanent's
    // start snapshots by their slot keys. This decode is the second place a
    // serialized object enters the game (the first is
    // `PersistedGameState::prepare_for_restore`), so it runs the same
    // migration before the restored objects are installed and layers flush.
    // Otherwise the refresh would take a fresh snapshot for an effect that
    // started long before the canceled cast.
    crate::game::effects::attach::migrate_legacy_protection_start_snapshots(&mut restored);
    restored.settle_marks_of_an_older_save();
    // A cancelled cast can restore parked work. Keep the live allocator so
    // already published damage reports cannot acquire a second meaning.
    restored
        .resolution_stack
        .restore_last_damage_batch_id(state.resolution_stack.last_damage_batch_id());
    state.restore_cast_fields(restored, &changed);
    // CR 734.1 + CR 106.4: the inverse can rewind the journal past the producer
    // records a payment entry wrote for retained mana while the live pools, whose
    // serialized form that entry never changed, keep their custody. A rewound
    // journal no longer vouches for them.
    if changed.contains(JOURNAL_KEY) {
        state.mark_mana_pools_unverified();
    }
    // Restored members are decoded content, whose first derivation records no settle point.
    state.layers_dirty.mark_restored();
    Ok(())
}

/// CR 734.1: whether the inverse of the whole cast can take back every payment.
fn whole_cast_is_reversible(cast: &SpellCastReversal) -> bool {
    cast.undoes_every_payment && !cast.library_undo_forbidden
}

/// CR 734.1: whether the open cast can still be reversed, given what this action did since
/// `journal_start`. "Players may not reverse actions that moved cards to a library", and the
/// inverse has to take back every payment. The payment's own inverse does if no other payment
/// came before it.
pub(super) fn open_cast_is_reversible(state: &GameState, journal_start: usize) -> bool {
    state.spell_cast_reversal.as_ref().is_some_and(|cast| {
        whole_cast_is_reversible(cast)
            || cast
                .payment
                .as_ref()
                .is_some_and(|payment| payment.undoes_every_payment)
    }) && !cast_has_library_barrier(state, journal_start)
}

/// CR 734.1: a cast that a player's departure left unpayable is reversed whole if it can be, with
/// the mana abilities of its automatic payment. Only otherwise is the payment's own inverse kept.
pub(super) fn prefer_whole_cast_inverse(state: &mut GameState) {
    if let Some(cast) = state
        .spell_cast_reversal
        .as_mut()
        .filter(|cast| cast.payment.is_some() && whole_cast_is_reversible(cast))
    {
        std::sync::Arc::make_mut(cast).payment = None;
    }
}

/// CR 616.1: whether a payment or a mana ability is in progress and waits for a choice.
fn payment_waits_for_choice(state: &GameState) -> bool {
    state.pending_replacement.is_some()
        || state.pending_cost_move_resume.is_some()
        || state.pending_deferred_life_cost_resume.is_some()
        || state.pending_discard_for_cost.is_some()
        || state.pending_triggered_mana_resume.is_some()
}

/// CR 616.1 + CR 734.1: the inverse begins with the action that makes the first payment. Until
/// then, notes at the end of each action whether anything waits for a choice, a mana ability
/// included. An inverse that begins there can't take it back.
pub(super) fn note_cast_undo_start(state: &mut GameState) {
    let nothing_waits = !payment_waits_for_choice(state);
    if let Some(cast) = state
        .spell_cast_reversal
        .as_mut()
        .filter(|cast| !cast.cost_mutations && cast.undoes_every_payment != nothing_waits)
    {
        std::sync::Arc::make_mut(cast).undoes_every_payment = nothing_waits;
    }
}

/// CR 601.2g: whether the open cast waits for its mana payment. A blight cost that waits for a
/// choice keeps the cast in the same place, but it is a payment for the spell (CR 601.2h).
fn cast_awaits_mana(state: &GameState) -> bool {
    state
        .pending_cast_at(PendingCastOwner::External)
        .is_some_and(|cast| cast.blight_in_flight.is_none())
}

fn cast_has_library_barrier(state: &GameState, journal_start: usize) -> bool {
    library_barrier_in(
        state,
        journal_start..state.resolved_rules_journal.entries().len(),
        None,
    )
}

fn library_barrier_in(
    state: &GameState,
    range: std::ops::Range<usize>,
    leaver: Option<PlayerId>,
) -> bool {
    state.resolved_rules_journal.entries().iter().skip(range.start).take(range.len())
        .any(|entry| match entry.command.as_ref() {
            Some(
                crate::types::resolved_commands::ResolvedRulesCommand::LibraryShuffle(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::LibraryArrangement(_),
            ) => true,
            Some(crate::types::resolved_commands::ResolvedRulesCommand::ZoneChange(change)) => {
                change.to == Zone::Library
                    || (change.from == Zone::Library && change.to != Zone::Stack
                        // Only the departure itself takes the owner's library out of the game.
                        && !(leaver == Some(change.owner)
                            && change.to == Zone::Exile
                            && state.eliminated_players.contains(&change.owner)))
            }
            Some(crate::types::resolved_commands::ResolvedRulesCommand::Information(info)) => {
                info.edit == crate::types::resolved_commands::ResolvedInformationEdit::Reveal
                    && info.occurrences.iter().any(|occurrence| {
                        state
                            .objects
                            .get(&occurrence.object_id)
                            .is_some_and(|object| object.zone == Zone::Library)
                    })
            }
            None | Some(
                crate::types::resolved_commands::ResolvedRulesCommand::ManaInsert(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ManaSpend(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::PlayerEdit(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ObjectEdit(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ObjectCounter(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ObjectTransform(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::Attachment(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::DelayedTriggerInstall(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ContinuousEffect(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::CombatMembership(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ControllerOverride(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ObjectProvenance(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ObjectCease(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::PlayerLeave(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::TokenCreation(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::CopyCreation(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::LedgerEdit(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::RandomDraw(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::FrameTransition(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::PromptTransition(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::TriggerCollection(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::StackPush(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::StackEntryFinalize(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::UncommittedTriggerRemoval(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::StackRemoval(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::StackEntryEdit(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ZoneRecord(_)
                | crate::types::resolved_commands::ResolvedRulesCommand::ManaPoolEdit(_)
            ) => false,
        })
}

/// CR 601.2g + CR 734.1: for a cast with no earlier payment, or one that a
/// library operation keeps from being reversed whole, start a separate
/// inverse immediately before spending mana. Even automatic activations in
/// this input precede the base. Until the action finishes, the edits map its
/// boundary to that base.
pub(super) fn begin_spell_payment(state: &mut GameState) -> Result<(), EngineError> {
    let Some(root) = &state.spell_cast_reversal else {
        return Ok(());
    };
    // CR 702.132a: an assisting player's mana already started this payment.
    if root.payment.is_some() {
        return Ok(());
    }
    // CR 734.1: a payment made before this point (a cost paid at declaration,
    // or a permanent tapped for the cost) is refunded only by the whole-cast
    // inverse. That inverse also reverses the cast's mana abilities, which
    // the rule lets their controller do. A separate inverse starting here
    // would keep those abilities and lose the earlier refund. It is still
    // needed once a library operation forbids the whole-cast inverse:
    // without it a failed payment could be neither completed nor reversed.
    // The action that spends the mana can also have made such a payment. If it
    // answered a choice of a mana ability (CR 601.2g), it made none: the rest
    // of that ability is only recorded like one.
    let action = CAST_START_BOUNDARIES.with(|boundaries| {
        let frames = boundaries.borrow();
        let before = &frames.last()?.action_boundary;
        Some((
            before.resolved_rules_journal.entries().len(),
            payment_waits_for_choice(before) && cast_awaits_mana(before),
        ))
    });
    let Some((action_start, finished_mana_ability)) = action else {
        return Ok(());
    };
    if !finished_mana_ability {
        note_spell_cost_mutations(state, action_start);
    }
    let root = state.spell_cast_reversal.as_ref().unwrap();
    let paid_before = root.cost_mutations;
    if paid_before
        && !root.library_undo_forbidden
        && !cast_has_library_barrier(state, root.journal_start)
    {
        return Ok(());
    }
    let generated_mana_since = |state: &GameState, start| {
        state
            .resolved_rules_journal
            .entries_since(start)
            .iter()
            .any(|entry| {
                matches!(
                    entry.command.as_ref(),
                    Some(crate::types::resolved_commands::ResolvedRulesCommand::ManaInsert(_))
                )
            })
    };
    CAST_START_BOUNDARIES.with(|boundaries| {
        let frames = boundaries.borrow();
        let Some(frame) = frames.last() else {
            return Ok(());
        };
        // A manual pass normally begins at the desired boundary. Only an
        // activation in this same action needs a mid-action checkpoint, or one
        // that this action's answer completed (CR 616.1).
        let before = &frame.action_boundary;
        let edits = if payment_waits_for_choice(before)
            || generated_mana_since(state, action_start)
            || cast_has_library_barrier(state, action_start)
        {
            fold_cast_inverse(state, before, &[], Some(&[]))?
        } else {
            CastUndoLists {
                restoration: Vec::new(),
                comparison: Some(Vec::new()),
            }
        };
        let root = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
        root.payment = Some(Box::new(SpellPaymentInverse {
            journal_start: state.resolved_rules_journal.entries().len(),
            undo: edits.restoration,
            comparison_undo: edits
                .comparison
                .expect("new payment has a rules projection"),
            undoes_every_payment: !paid_before,
        }));
        Ok(())
    })
}

/// CR 734.1: a library operation in the spell's own payment can't be undone by
/// an inverse. When the answer that made it leaves a cost unpayable, reject the
/// answer with everything it did, and reverse the cast from the prompt with the
/// inverse it has: the payment's own, or the whole cast's.
#[inline(never)]
pub(super) fn rewind_library_payment(
    state: &mut GameState,
    before: &GameState,
    action_start: usize,
    pending: Box<PendingCast>,
) -> Box<PendingCast> {
    let reversible = before.spell_cast_reversal.as_ref().is_some_and(|root| {
        root.object_id == pending.object_id
            && (root.payment.is_some() || !root.cost_mutations || !root.library_undo_forbidden)
    });
    let Some(prompted) = before
        .active_cast_announcement()
        .filter(|cast| reversible && cast.object_id == pending.object_id)
        .filter(|_| cast_has_library_barrier(state, action_start))
        .cloned()
    else {
        return pending;
    };
    let window = state.ingress_life_window.take();
    *state = super::precast_copy_shortcut::clone_action_boundary(before);
    state.ingress_life_window = window;
    super::announcement_triggers::begin_action(state);
    Box::new(prompted)
}

/// CR 734.1: a typed failure selects the payment inverse when the cast has
/// one. Every other failure and voluntary cancel use the full cast inverse,
/// including reversible mana actions.
pub(super) fn record_failed_spell_payment(
    state: &mut GameState,
    before: &GameState,
    action_start: usize,
    role: CastUndoAction,
) -> Result<(), EngineError> {
    if state
        .spell_cast_reversal
        .as_ref()
        .is_some_and(|root| root.payment.is_some())
    {
        return record_payment_inverse(state, before, action_start);
    }
    record_spell_cast_undo(state, before, action_start, None, role)
}

/// CR 734.1: every prompt shares this fold. A library operation after
/// payment began invalidates both inverses. Earlier ones affect only the
/// full cast inverse.
fn record_payment_inverse(
    state: &mut GameState,
    before: &GameState,
    action_start: usize,
) -> Result<(), EngineError> {
    let Some(payment) = state
        .spell_cast_reversal
        .as_ref()
        .and_then(|root| root.payment.as_ref())
    else {
        return Ok(());
    };
    if cast_has_library_barrier(state, action_start.max(payment.journal_start)) {
        let root = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
        root.payment = None;
        root.cost_mutations = true;
        root.library_undo_forbidden = true;
        return Ok(());
    }
    let edits = fold_cast_inverse(before, state, &payment.undo, Some(&payment.comparison_undo));
    #[cfg(feature = "test-support")]
    check_cast_undo_reference(
        state,
        before,
        &payment.undo,
        Some(&payment.comparison_undo),
        action_start,
        None,
        &edits,
    );
    let edits = edits?;
    let root = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
    let payment = root.payment.as_mut().unwrap();
    payment.undo = edits.restoration;
    payment.comparison_undo = edits.comparison.expect("payment has a rules projection");
    Ok(())
}

/// CR 734.1: record the inverse of one admitted action using its existing
/// boundary snapshot. Only changed values survive this call; no game snapshot
/// is retained in the casting descriptor or written into a save. Only members
/// that can differ from the boundary are serialized (`CastUndoMembers`); the
/// stored inverse is the one the complete-state comparison (`cast_undo_value`)
/// yields. A mana-ability reversal records only into an inverse an earlier
/// payment began.
pub(super) fn record_spell_cast_undo(
    state: &mut GameState,
    before: &GameState,
    action_start: usize,
    cast_start: Option<&CastStartBoundary>,
    role: CastUndoAction,
) -> Result<(), EngineError> {
    if state.spell_cast_reversal.is_none() {
        return Ok(());
    }
    record_payment_inverse(state, before, action_start)?;
    let action_start = cast_start.map_or(action_start, |boundary| boundary.journal_start);
    match role {
        // CR 601.2g: this action answered a question that a mana ability asked after its mana,
        // and the cast still waits for its payment. The rest of that ability pays no cost.
        CastUndoAction::Casting
            if before.has_produced_mana_root()
                && cast_awaits_mana(before)
                && cast_awaits_mana(state) => {}
        CastUndoAction::Casting => note_spell_cost_mutations(state, action_start),
        CastUndoAction::ManaAbilityReversal => {
            // CR 734.1: reversing a mana ability is no payment (CR 601.2h), so it is
            // never evidence of a cost mutation. After a real payment it is still
            // recorded below, folded into that payment's inverse.
        }
    }
    let root = state.spell_cast_reversal.as_ref().unwrap();
    // CR 601.2g–h + CR 734.1: keep a provisional inverse across a mixed
    // spell's mana window. A later payment may need the original printing,
    // mana sources and library barrier. Until a cost actually changes,
    // cancellation still leaves independent mana abilities in place.
    let mixed_window = |s: &GameState| {
        s.pending_cast.as_deref().is_some_and(|spell| {
            spell.object_id == root.object_id
                && !spell.unpaid_spell_costs.is_empty()
                && matches!(s.waiting_for, WaitingFor::ManaPayment { .. })
        })
    };
    if !root.cost_mutations && root.undo.is_empty() && !mixed_window(before) && !mixed_window(state)
    {
        return Ok(());
    }
    let journal_start = root.journal_start.max(action_start);
    if root.library_undo_forbidden || cast_has_library_barrier(state, journal_start) {
        std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap())
            .library_undo_forbidden = true;
        return Ok(());
    }
    // Both forms use the same sparse member selection, but fold their own
    // inverse: already-erased restoration JSON cannot provide rules identity.
    let (folded, comparison): (&[SpellCastUndo], Option<&[SpellCastUndo]>) =
        match (cast_start, before.spell_cast_reversal.as_deref()) {
            (Some(boundary), _) => (
                &boundary.from_action_boundary.restoration,
                boundary.from_action_boundary.comparison.as_deref(),
            ),
            (None, Some(prior)) => (&prior.undo, prior.comparison_undo.as_deref()),
            (None, None) => (&[], Some(&[])),
        };
    let comparison = root.comparison_undo.as_ref().and(comparison);
    let edits = fold_cast_inverse(before, state, folded, comparison);
    #[cfg(feature = "test-support")]
    check_cast_undo_reference(
        state,
        before,
        folded,
        comparison,
        action_start,
        cast_start,
        &edits,
    );
    let edits = edits?;
    store_cast_undo(
        std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap()),
        action_start,
        edits,
    );
    Ok(())
}

fn fold_cast_inverse(
    before: &GameState,
    state: &GameState,
    folded: &[SpellCastUndo],
    comparison: Option<&[SpellCastUndo]>,
) -> Result<CastUndoLists, EngineError> {
    let members = CastUndoMembers::changed(
        before,
        state,
        folded.iter().chain(comparison.into_iter().flatten()),
    );
    let build = |side: &GameState, form| {
        let value = cast_undo_projected_value(side, &members, form)?;
        #[cfg(feature = "test-support")]
        count_cast_undo_value(&value);
        Ok(value)
    };

    Ok(CastUndoLists {
        restoration: cast_undo_edits(before, state, folded, |side| {
            build(side, CastUndoForm::Exact)
        })?,
        comparison: match comparison {
            Some(folded) => Some(cast_undo_edits(before, state, folded, |side| {
                build(side, CastUndoForm::Rules)
            })?),
            None => None,
        },
    })
}

impl ManaStep {
    fn new(
        before: &GameState,
        state: &GameState,
        action: ResolutionPaymentTranscriptEntry,
        occurrence: Option<usize>,
    ) -> Self {
        let start = before.resolved_rules_journal.entries().len();
        Self {
            action,
            occurrence,
            rng: before.rng.get_word_pos()..state.rng.get_word_pos(),
            journal: start..state.resolved_rules_journal.entries().len(),
            next_pip_id: before.next_pip_id,
            next_object_id: before.next_object_id,
            check_waited: super::sba::check_waits_for_reversal(before),
        }
    }

    fn replay(&mut self, live: &GameState, game: &mut GameState) -> Option<()> {
        game.next_pip_id = self.next_pip_id;
        game.next_object_id = self.next_object_id;
        let start = game.resolved_rules_journal.entries().len();
        let entry = &self.action;
        let leaver = match &entry.action {
            GameAction::Concede { player_id } => Some(*player_id),
            _ => None,
        };
        let result = super::engine::apply_admitted_recorded_action(
            game,
            entry.authenticated_actor,
            entry.semantic_owner,
            entry.action.clone(),
            super::engine::AnswerJournal::Record,
        )
        .ok()?;
        game.activation_reversal = None;
        if !result.disposition.is_applied()
            || game.rng.get_word_pos() != self.rng.end
            || !same_receipts(live, self.journal.clone(), game, start)
            || library_barrier_in(live, self.journal.clone(), leaver)
                != library_barrier_in(
                    game,
                    start..game.resolved_rules_journal.entries().len(),
                    leaver,
                )
        {
            return None;
        }
        self.journal = start..game.resolved_rules_journal.entries().len();
        Some(())
    }
}

impl ManaHistory {
    fn new(state: &GameState) -> Option<Self> {
        Some(Self {
            owner: state.waiting_for.acting_player()?,
            base: Vec::new(),
            knowledge: state.product_knowledge_state.clone(),
            abilities: Vec::new(),
            steps: Vec::new(),
            phase: ManaHistoryPhase::InProgress { open: Vec::new() },
        })
    }

    fn install(self, state: &mut GameState) {
        state.activation_reversal = Some(std::sync::Arc::new(ActivationReversal {
            undo: Vec::new(),
            history: Some(self),
        }));
    }

    pub(super) fn newest(&self, source: ObjectId) -> Option<usize> {
        self.eligible()?
            .iter()
            .rev()
            .copied()
            .find(|&i| self.abilities.get(i).is_some_and(|a| a.object_id == source))
    }

    pub(super) fn eligible(&self) -> Option<&[usize]> {
        match &self.phase {
            ManaHistoryPhase::Offered { eligible, .. } => Some(eligible),
            ManaHistoryPhase::InProgress { .. } | ManaHistoryPhase::Replaying { .. } => None,
        }
    }

    fn remove(&mut self, index: usize) {
        self.abilities.remove(index);
        self.steps.retain_mut(|step| {
            if let Some(i) = &mut step.occurrence {
                if *i == index {
                    return false;
                }
                if *i > index {
                    *i -= 1;
                }
            }
            true
        });
    }

    // CR 605.3a: a nested activation owns its own choices and payments.
    fn record(
        &mut self,
        before: &GameState,
        state: &GameState,
        entry: ResolutionPaymentTranscriptEntry,
    ) -> Option<()> {
        let ManaHistoryPhase::InProgress { open } = &mut self.phase else {
            return None;
        };
        match &entry.action {
            GameAction::UntapLandForMana { object_id } => {
                if let Some(i) = self
                    .abilities
                    .iter()
                    .rposition(|a| a.object_id == *object_id)
                {
                    self.remove(i);
                } else {
                    self.steps.push(ManaStep::new(before, state, entry, None));
                }
                return Some(());
            }
            GameAction::CancelCast => {
                let i = open.pop()?;
                self.abilities.get(i)?;
                self.remove(i);
                return Some(());
            }
            GameAction::ActivateAbility { .. }
            | GameAction::ActivateManaSource { .. }
            | GameAction::TapLandForMana { .. } => {
                let object_id = entry.action.source_object()?;
                open.push(self.abilities.len());
                self.abilities.push(super::derived_views::VisibleCard {
                    object_id,
                    name: before.objects.get(&object_id)?.name.clone(),
                });
            }
            _ => {}
        }
        let occurrence = *open.last()?;
        self.abilities.get(occurrence)?;
        self.steps
            .push(ManaStep::new(before, state, entry, Some(occurrence)));
        if matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { .. } | WaitingFor::ManaAbilityManaPayment { .. }
        ) {
            open.truncate(state.waiting_for.suspended_mana_abilities().count());
        }
        Some(())
    }

    // CR 734.1: include triggered production, but never a nested ability's receipts.
    fn independent(&self, state: &GameState, index: usize) -> Option<()> {
        let mut produced = BTreeSet::new();
        let mut spent = BTreeSet::new();
        for step in &self.steps {
            let own = step.occurrence == Some(index);
            if step.journal.start > step.journal.end
                || step.journal.end > state.resolved_rules_journal.entries().len()
            {
                return None;
            }
            if own && library_barrier_in(state, step.journal.clone(), None) {
                return None;
            }
            for at in step.journal.clone() {
                let entry = state.resolved_rules_journal.entries().get(at)?;
                match &entry.command {
                    Some(ResolvedRulesCommand::ManaInsert(insert)) if own => {
                        produced.insert(insert.unit.pip_id);
                    }
                    Some(ResolvedRulesCommand::ManaSpend(payment)) if !own => {
                        spent.extend(payment.units.iter().map(|u| u.unit.pip_id));
                    }
                    _ => {}
                }
            }
        }
        produced.is_disjoint(&spent).then_some(())
    }

    // CR 734.1 + CR 117.5: keep the announcement open until all standing abilities finish.
    fn replay(&self, live: &GameState, omit: usize) -> Option<(GameState, Self)> {
        self.independent(live, omit)?;
        let frame = super::lifecycle::enter_action_frame();
        let mut game = inverse_base(live, &self.base, None).ok()?;
        game.play_trace = None;
        game.product_knowledge_state.clone_from(&self.knowledge);
        let pending = game.active_cast_announcement()?.clone();
        if pending.activation_ability_index.is_none() || pending.ability.controller != self.owner {
            return None;
        }
        let mut kept = self.clone();
        kept.remove(omit);
        let ManaHistoryPhase::Offered {
            leaver,
            rng_position,
            later,
            eligible,
        } = &mut kept.phase
        else {
            return None;
        };
        // CR 734.1: the abilities that stand keep their random results, and what was drawn
        // for the omitted one is not drawn again.
        for step in &mut kept.steps {
            game.rng.set_word_pos(step.rng.start);
            step.replay(live, &mut game)?;
        }
        game.rng.set_word_pos(*rng_position);
        eligible.clear();
        Self::hold_undecided_losses(live, later, &mut game)?;
        game.next_object_id = game.next_object_id.max(live.next_object_id);
        game.next_pip_id = game.next_pip_id.max(live.next_pip_id);
        let mut events = Vec::new();
        if let Some(player) = leaver {
            let _ = super::elimination::concede_with_drain(
                &mut game,
                *player,
                super::triggers::DeferredTriggerDrainPolicy::Skip,
                &mut events,
            );
        }
        super::elimination::abandon_reversed_activation(
            &mut game,
            &pending,
            ActionDisposition::Reversed,
        );
        let mut settle = |game: &mut GameState| {
            if matches!(game.waiting_for, WaitingFor::Priority { .. }) {
                game.trigger_construction_finisher_ran_this_action = false;
                let start = events.len();
                super::engine::settle_owed_boundary_after_departure(
                    game,
                    &mut events,
                    start,
                    Some(self.owner),
                );
            }
        };
        settle(&mut game);
        super::un_actions::announce_pending_tells(&mut game);
        for i in 0..later.len() {
            Self::hold_undecided_losses(live, &later[i..], &mut game)?;
            later[i].replay(live, &mut game)?;
        }
        Self::hold_undecided_losses(live, &[], &mut game)?;
        if later.last().is_some_and(|step| step.check_waited)
            || super::sba::player_loss_ready(&game)
        {
            settle(&mut game);
        }
        game.activation_reversal = None;
        // CR 734.2: a later departure and its triggers leave priority with the reversing player.
        if matches!(game.waiting_for, WaitingFor::Priority { .. }) {
            game.set_waiting_for(WaitingFor::Priority { player: self.owner });
        } else if super::triggers::is_trigger_construction_prompt(&game.waiting_for) {
            super::triggers::preserve_trigger_construction_priority_recipient(
                &mut game, self.owner,
            );
        }
        game.next_object_id = game.next_object_id.max(live.next_object_id);
        game.next_pip_id = game.next_pip_id.max(live.next_pip_id);
        frame.discard();
        same_library_play(live, &game).then_some((game, kept))
    }

    // CR 704.3 + CR 734.1: a replay applies only losses that the live game has
    // applied. Whoever acts in the `rest` of the replay was still playing then.
    fn hold_undecided_losses(
        live: &GameState,
        rest: &[ManaStep],
        game: &mut GameState,
    ) -> Option<()> {
        let mut undecided = super::players::apnap_order(live);
        undecided.extend(rest.iter().map(|step| step.action.authenticated_actor));
        let mut marker = Self::new(live)?;
        marker.phase = ManaHistoryPhase::Replaying {
            undecided,
            check_waits: rest.first().is_some_and(|step| step.check_waited),
        };
        marker.install(game);
        Some(())
    }
}

/// Whether `action` leaves a pending mana reversal to its player and is replayed
/// with it: a concession, or a capability of the submitting seat itself, such as
/// an Un-card gesture and the opt-in that allows it.
pub(super) fn independent_of_decision(action: &GameAction) -> bool {
    matches!(
        action,
        GameAction::Concede { .. } | GameAction::UnAction { .. }
    ) || (action.is_submitter_scoped() && !action.is_actor_scoped_preference())
}

/// CR 734.1: the player gave up the choice, so the taps it covered stand. The
/// ordinary untap can't replace it: it misses a departed source's extra mana.
pub(super) fn end_mana_reversal(state: &mut GameState) {
    let root = state.activation_reversal.take();
    if let Some(h) = root.as_deref().and_then(|root| root.history.as_ref()) {
        if let Some(taps) = state.lands_tapped_for_mana.get_mut(&h.owner) {
            taps.retain(|id| h.abilities.iter().all(|a| a.object_id != *id));
        }
    }
}

/// On a private replay board, the players whose loss waits for the live game.
pub(super) fn replay_undecided(state: &GameState) -> Option<&[PlayerId]> {
    match &state.activation_reversal.as_ref()?.history.as_ref()?.phase {
        ManaHistoryPhase::Replaying { undecided, .. } => Some(undecided),
        _ => None,
    }
}

/// On a private replay board, whether the check waits as it did in the live game.
pub(super) fn replay_holds_check(state: &GameState) -> bool {
    let history = state
        .activation_reversal
        .as_ref()
        .and_then(|root| root.history.as_ref());
    history.is_some_and(|h| {
        matches!(
            h.phase,
            ManaHistoryPhase::Replaying {
                check_waits: true,
                ..
            }
        )
    })
}

/// Whether mana abilities activated now are recorded so that each can be reversed.
pub(super) fn records_mana_abilities(state: &GameState) -> bool {
    state
        .activation_reversal
        .as_ref()
        .and_then(|root| root.history.as_ref())
        .is_some_and(|h| matches!(h.phase, ManaHistoryPhase::InProgress { .. }))
}

pub(super) fn offer(state: &GameState) -> Option<&ManaHistory> {
    state
        .activation_reversal
        .as_ref()?
        .history
        .as_ref()
        .filter(|h| h.eligible().is_some())
}

#[cfg(feature = "test-support")]
impl super::scenario::GameRunner {
    /// Inspect the newest occurrence before replay checks can mask a dependency.
    pub fn mana_ability_is_independent(&self, source: ObjectId) -> Option<bool> {
        let history = offer(self.state())?;
        let index = history
            .abilities
            .iter()
            .rposition(|a| a.object_id == source)?;
        Some(history.independent(self.state(), index).is_some())
    }
}

pub(super) fn reverse_offered_mana(
    state: &mut GameState,
    player: PlayerId,
    source: ObjectId,
) -> Result<bool, EngineError> {
    let Some(h) = offer(state).filter(|h| h.owner == player) else {
        return Ok(false);
    };
    let Some(index) = h.newest(source) else {
        return Ok(false);
    };
    let (mut game, history) = h.replay(state, index).ok_or_else(|| {
        EngineError::InvalidAction("Mana ability can no longer be reversed".into())
    })?;
    let edits = rebased_undo(&mut game, state)?;
    restore_sparse_cast_fields(state, &edits, None)?;
    state.next_object_id = game.next_object_id;
    state.next_pip_id = game.next_pip_id;
    history.install(state);
    Ok(true)
}

// CR 734.1: payments are cancelled; legal mana abilities stand until chosen.
pub(super) fn refund_activation(
    state: &mut GameState,
    leaver: Option<PlayerId>,
) -> Result<ActionDisposition, EngineError> {
    let Some(root) = state.activation_reversal.take() else {
        return Ok(ActionDisposition::Applied);
    };
    restore_sparse_cast_fields(state, &root.undo, None)?;
    if let Some(mut history) = std::sync::Arc::unwrap_or_clone(root).history {
        history.phase = ManaHistoryPhase::Offered {
            leaver,
            rng_position: state.rng.get_word_pos(),
            later: Vec::new(),
            eligible: Vec::new(),
        };
        history.install(state);
    }
    Ok(ActionDisposition::Reversed)
}

pub(super) fn finish_mana_history(
    state: &mut GameState,
    before: &GameState,
    action: Option<Box<ResolutionPaymentTranscriptEntry>>,
) {
    if replay_undecided(state).is_some() {
        return;
    }
    let Some(root) = state.activation_reversal.take() else {
        return;
    };
    let mut root = std::sync::Arc::unwrap_or_clone(root);
    if let Some(h) = &mut root.history {
        if state.game_end.is_some() || !super::players::is_alive(state, h.owner) {
            return;
        }
        if before
            .activation_reversal
            .as_ref()
            .is_some_and(|r| r.history.is_some())
            && !opening_mana_window(before, state)
        {
            let Ok(base) = fold_cast_inverse(before, state, &h.base, None) else {
                return;
            };
            h.base = base.restoration;
        }
        if let Some(entry) = action {
            match &mut h.phase {
                ManaHistoryPhase::InProgress { open } if independent_of_decision(&entry.action) => {
                    if matches!(entry.action, GameAction::Concede { .. }) {
                        if matches!(state.waiting_for, WaitingFor::ManaPayment { .. }) {
                            open.clear();
                        }
                    } else if !root.undo.is_empty() {
                        // CR 734.1: keep the independent action on both sides of
                        // the refund, even when payment already edited its fields.
                        let frame = super::lifecycle::enter_action_frame();
                        let Ok(undo) = independent_action_on_inverse_base(
                            before,
                            &root.undo,
                            None,
                            entry.authenticated_actor,
                            entry.semantic_owner,
                            entry.action.clone(),
                        )
                        .and_then(|mut retained| rebased_undo(&mut retained, state)) else {
                            return;
                        };
                        frame.discard();
                        root.undo = undo;
                    }
                    let mut step = ManaStep::new(before, state, *entry, None);
                    // CR 734.1: the refund drops the payment's own journal entries.
                    let prior = before.activation_reversal.as_deref();
                    let base = |game, undo: &[SpellCastUndo]| {
                        let game = inverse_base(game, undo, None).ok()?;
                        Some(game.resolved_rules_journal.entries().len())
                    };
                    if let Some(prior) = prior.filter(|_| !root.undo.is_empty()) {
                        let (Some(start), Some(end)) =
                            (base(before, &prior.undo), base(state, &root.undo))
                        else {
                            return;
                        };
                        step.journal = start..end;
                    }
                    h.steps.push(step);
                }
                ManaHistoryPhase::Offered { later, .. }
                    if offer(before)
                        .is_some_and(|old| old.abilities.len() == h.abilities.len()) =>
                {
                    later.push(ManaStep::new(before, state, *entry, None));
                }
                _ => {}
            }
        }
        if h.abilities.is_empty() && h.eligible().is_some() {
            return;
        }
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            let ids = (0..h.abilities.len())
                .filter(|&i| h.replay(state, i).is_some())
                .collect();
            if let ManaHistoryPhase::Offered { eligible, .. } = &mut h.phase {
                *eligible = ids;
            }
        }
    }
    state.activation_reversal = Some(std::sync::Arc::new(root));
}

fn opening_mana_window(before: &GameState, state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::ManaPayment { .. })
        && (matches!(
            before.waiting_for,
            WaitingFor::Priority { .. } | WaitingFor::TargetSelection { .. }
        ) || (!matches!(
            before.waiting_for,
            WaitingFor::ManaPayment { .. } | WaitingFor::ManaAbilityManaPayment { .. }
        ) && super::engine::activation_cost_still_open(before, &before.waiting_for)))
        && state
            .active_cast_announcement()
            .is_some_and(|p| p.activation_ability_index.is_some() && !p.activation_cost_committed)
}

/// CR 602.2b + CR 601.2g: a paid prefix or a legacy inverse stays whole.
pub(super) fn settle_activation_reversal(
    state: &mut GameState,
    before: &GameState,
    retain: bool,
    action: Option<&ResolutionPaymentTranscriptEntry>,
) {
    if offer(state).is_some() || replay_undecided(state).is_some() {
        return;
    }
    state.activation_reversal = None;
    if !retain {
        return;
    }
    let prior = before
        .activation_reversal
        .as_deref()
        .filter(|r| r.history.as_ref().is_none_or(|h| h.eligible().is_none()));
    let folded = prior.map_or(&[][..], |root| root.undo.as_slice());
    let mut history = prior.and_then(|root| root.history.clone());
    let undo = if (prior.is_none() || history.is_some()) && opening_mana_window(before, state) {
        history = ManaHistory::new(state);
        Vec::new()
    } else if let (Some(h), Some(entry)) = (&mut history, action) {
        if !(matches!(before.waiting_for, WaitingFor::ManaPayment { .. })
            && matches!(
                entry.action,
                GameAction::SpendPoolMana { .. } | GameAction::UnspendPoolMana { .. }
            ))
            && h.record(before, state, entry.clone()).is_none()
        {
            return;
        }
        folded.to_vec()
    } else {
        if cast_has_library_barrier(state, before.resolved_rules_journal.entries().len()) {
            return;
        }
        let Ok(undo) = fold_cast_inverse(before, state, folded, None) else {
            return;
        };
        if matches!(before.waiting_for, WaitingFor::Priority { .. })
            && (super::engine::activation_cost_still_open(state, &state.waiting_for)
                || matches!(state.waiting_for, WaitingFor::TargetSelection { .. }))
        {
            history = ManaHistory::new(state);
        } else if matches!(state.waiting_for, WaitingFor::ManaPayment { .. })
            && !matches!(before.waiting_for, WaitingFor::ManaPayment { .. })
        {
            history = None;
        }
        undo.restoration
    };
    state.activation_reversal = Some(std::sync::Arc::new(ActivationReversal { undo, history }));
}

fn same_receipts(
    live: &GameState,
    journal: std::ops::Range<usize>,
    replay: &GameState,
    replay_start: usize,
) -> bool {
    // Node numbers change on replay. Compare the actual payments and
    // disclosures, including those that expired before the window returned.
    fn receipts(
        game: &GameState,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = &ResolvedRulesCommand> {
        game.resolved_rules_journal
            .entries()
            .iter()
            .skip(range.start)
            .take(range.len())
            .filter_map(|entry| entry.command.as_ref())
            .filter(|command| {
                matches!(
                    command,
                    ResolvedRulesCommand::ManaInsert(_)
                        | ResolvedRulesCommand::ManaSpend(_)
                        | ResolvedRulesCommand::Information(_)
                )
            })
    }
    let identity = |unit: &crate::types::mana::ManaUnit| unit.clone().into_shape_and_pip();
    let mut actual = receipts(
        replay,
        replay_start..replay.resolved_rules_journal.entries().len(),
    );
    for expected in receipts(live, journal) {
        let same = match (expected, actual.next()) {
            // Auto-payment must not silently re-activate an omitted source.
            (ResolvedRulesCommand::ManaInsert(a), Some(ResolvedRulesCommand::ManaInsert(b))) => {
                a.player == b.player && identity(&a.unit) == identity(&b.unit)
            }
            (ResolvedRulesCommand::ManaSpend(a), Some(ResolvedRulesCommand::ManaSpend(b))) => {
                a.payer == b.payer
                    && a.recipient == b.recipient
                    && a.units
                        .iter()
                        .map(|u| identity(&u.unit))
                        .eq(b.units.iter().map(|u| identity(&u.unit)))
            }
            (ResolvedRulesCommand::Information(a), Some(ResolvedRulesCommand::Information(b))) => {
                a.occurrences == b.occurrences
                    && a.audience == b.audience
                    && a.lifetime == b.lifetime
                    && a.edit == b.edit
            }
            _ => false,
        };
        if !same {
            return false;
        }
    }
    actual.next().is_none()
}

fn same_library_play(live: &GameState, replay: &GameState) -> bool {
    live.rng_seed == replay.rng_seed
        && live.rng.get_word_pos() == replay.rng.get_word_pos()
        && live
            .players
            .iter()
            .map(|p| p.id)
            .eq(replay.players.iter().map(|p| p.id))
        && live
            .players
            .iter()
            .all(|p| live.library_of(p.id) == replay.library_of(p.id))
        && live.revealed_cards == replay.revealed_cards
        && live.public_revealed_cards == replay.public_revealed_cards
        && live.stack_bound_reveals == replay.stack_bound_reveals
        && live.unindexed_library_pile_reveals == replay.unindexed_library_pile_reveals
        && live.product_knowledge_state.facts == replay.product_knowledge_state.facts
        && live.product_knowledge_state.departed_hidden_cards
            == replay.product_knowledge_state.departed_hidden_cards
        && live.product_knowledge_state.library_epochs
            == replay.product_knowledge_state.library_epochs
}

/// CR 734.1: the inverse edits that turn `after` back into `before` once the
/// `folded` inverse of earlier steps is replayed onto `before`. `build` makes
/// both values; the fold and the diff are the same whichever builder is used.
fn cast_undo_edits(
    before: &GameState,
    after: &GameState,
    folded: &[SpellCastUndo],
    build: impl Fn(&GameState) -> Result<serde_json::Value, EngineError>,
) -> Result<Vec<SpellCastUndo>, EngineError> {
    let mut before_value = build(before)?;
    for edit in folded.iter().rev() {
        apply_cast_undo(&mut before_value, edit)?;
    }
    let after_value = build(after)?;
    let mut edits = Vec::new();
    collect_cast_undo(
        Some(&before_value),
        Some(&after_value),
        &mut Vec::new(),
        &mut edits,
    );
    Ok(edits)
}

/// CR 734.1: replace the reversal's inverse with one action's. The journal
/// start moves to that action only while no earlier inverse is retained.
fn store_cast_undo(root: &mut SpellCastReversal, action_start: usize, edits: CastUndoLists) {
    if root.undo.is_empty() {
        root.journal_start = action_start;
    }
    edits.install(root);
}

/// CR 734.1 + CR 800.4a: a concession is independent of a casting payment.
/// Rebase its inverse through the ordinary reducer, so canceling the spell can
/// never restore a departed player or remove the departure's journal entries.
/// The reconstructed state is local to this call, never part of the descriptor.
pub(super) fn preserve_independent_cast_action(
    state: &mut GameState,
    before: &GameState,
    authenticated_actor: PlayerId,
    semantic_owner: PlayerId,
    action: crate::types::actions::GameAction,
) -> Result<(), EngineError> {
    let Some(root) = before.spell_cast_reversal.as_ref() else {
        return Ok(());
    };
    let Some(current) = state.spell_cast_reversal.as_mut() else {
        return Ok(());
    };
    // CR 800.4a: a payment that began while the player left has no inverse of its own, because
    // that inverse would begin in the middle of the departure.
    if root.payment.is_none() && current.payment.is_some() {
        std::sync::Arc::make_mut(current).payment = None;
    }
    if root.payment.is_none() && root.library_undo_forbidden {
        return Ok(());
    }
    if root.payment.is_none() && !root.cost_mutations && root.undo.is_empty() {
        // CR 616.1 + CR 734.1: a payment that waited for a choice can go on when a player leaves.
        // The inverse begins after this action, so it can't take that payment back.
        // CR 601.2g: if the cast still waits for its mana payment, only a mana ability went on, and
        // the rest of that ability is no payment for the spell.
        if !(cast_awaits_mana(before) && cast_awaits_mana(state)) {
            note_spell_cost_mutations(state, before.resolved_rules_journal.entries().len());
            let cast = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
            cast.undoes_every_payment &= !cast.cost_mutations;
        }
        return Ok(());
    }
    let identity = ComparisonIdentity::of(root);
    let parent = before.active_cast_announcement().and_then(|cast| {
        (cast.object_id == root.object_id && casting::resolution_cast_is_in_flight(before, cast))
            .then(|| before.resolving_stack_entry.as_ref().map(|entry| entry.id))
            .flatten()
    });
    // Each state holds event receipts of the concession, under other keys once a payment has
    // moved a card. The next action starts without them, so an inverse can't address them.
    let mut settled = state.clone();
    settled.clear_completed_hidden_search_audiences();
    if let Some(payment) = &root.payment {
        let mut retained = independent_action_on_inverse_base(
            before,
            &payment.undo,
            parent,
            authenticated_actor,
            semantic_owner,
            action.clone(),
        )?;
        retained.clear_completed_hidden_search_audiences();
        let lists = CastUndoLists::between(
            &CastUndoValues::capture(&retained, ComparisonIdentity::Projected)?,
            &CastUndoValues::capture(&settled, ComparisonIdentity::Projected)?,
        );
        let current = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
        current.payment = Some(Box::new(SpellPaymentInverse {
            journal_start: retained.resolved_rules_journal.entries().len(),
            undo: lists.restoration,
            comparison_undo: lists.comparison.expect("payment has a rules projection"),
            undoes_every_payment: payment.undoes_every_payment,
        }));
        if root.library_undo_forbidden {
            return Ok(());
        }
    }
    let mut retained = independent_action_on_inverse_base(
        before,
        &root.undo,
        parent,
        authenticated_actor,
        semantic_owner,
        action,
    )?;
    retained.clear_completed_hidden_search_audiences();
    // The rebased descriptor keeps the form of the descriptor being rebased.
    let retained_values = CastUndoValues::capture(&retained, identity)?;
    let current_values = CastUndoValues::capture(&settled, identity)?;
    let lists = CastUndoLists::between(&retained_values, &current_values);
    let current = std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap());
    current.journal_start = retained.resolved_rules_journal.entries().len();
    lists.install(current);
    Ok(())
}

/// CR 734.1 + CR 800.4a: replay only the departure on the inverse base.
/// Its triggers wait with the live announcement's other deferred triggers.
/// Only the consuming reversal publishes this departure's events.
pub(super) fn preserve_independent_activation_action(
    state: &mut GameState,
    before: &GameState,
    retain: bool,
    action: &GameAction,
) -> Option<Vec<GameEvent>> {
    if offer(state).is_some() || replay_undecided(state).is_some() {
        return None;
    }
    if !retain {
        state.activation_reversal = None;
        return None;
    }
    let root = before.activation_reversal.as_deref()?;
    let GameAction::Concede { player_id } = action else {
        return None;
    };
    state.activation_reversal = None;
    let departure =
        before.resolved_rules_journal.entries().len()..state.resolved_rules_journal.entries().len();
    if library_barrier_in(state, departure, Some(*player_id)) {
        return None;
    }
    let mut retained = inverse_base(before, &root.undo, None).ok()?;
    let mut events = Vec::new();
    let _ = super::elimination::concede_with_drain(
        &mut retained,
        *player_id,
        super::triggers::DeferredTriggerDrainPolicy::Skip,
        &mut events,
    );
    let undo = if root.undo.is_empty() {
        Vec::new()
    } else {
        rebased_undo(&mut retained, state).ok()?
    };
    let history = root.history.clone();
    state.activation_reversal = Some(std::sync::Arc::new(ActivationReversal { undo, history }));
    Some(events)
}

/// CR 734.1: the inverse edits from `state` to a rebuilt base, journal included.
fn rebased_undo(
    retained: &mut GameState,
    state: &GameState,
) -> Result<Vec<SpellCastUndo>, EngineError> {
    // Each state holds the action's event receipts under its own keys. The next action starts
    // without them, so an inverse can't address them.
    let mut settled = state.clone();
    settled.clear_completed_hidden_search_audiences();
    retained.clear_completed_hidden_search_audiences();
    cast_undo_edits(retained, &settled, &[], |side| {
        cast_undo_value(side, CastUndoForm::Exact)
    })
}

fn inverse_base(
    before: &GameState,
    undo: &[SpellCastUndo],
    parent: Option<ObjectId>,
) -> Result<GameState, EngineError> {
    let mut retained = before.clone();
    retained.spell_cast_reversal = None;
    retained.activation_reversal = None;
    restore_sparse_cast_fields(&mut retained, undo, parent)?;
    Ok(retained)
}

/// `before` returned to an inverse's base by `undo`, with an independent action re-applied
/// there. The result is local to its caller, never part of a descriptor.
fn independent_action_on_inverse_base(
    before: &GameState,
    undo: &[SpellCastUndo],
    parent: Option<ObjectId>,
    authenticated_actor: PlayerId,
    semantic_owner: PlayerId,
    action: crate::types::actions::GameAction,
) -> Result<GameState, EngineError> {
    let mut retained = inverse_base(before, undo, parent)?;
    super::engine::apply_admitted_recorded_action(
        &mut retained,
        authenticated_actor,
        semantic_owner,
        action,
        super::engine::AnswerJournal::Record,
    )?;
    Ok(retained)
}

fn cast_undo_value(
    state: &GameState,
    form: CastUndoForm,
) -> Result<serde_json::Value, EngineError> {
    let mut value = form.to_value(state).map_err(cannot_record_cast_undo)?;
    // The descriptor is not part of the compared state. In particular, prior
    // inverse edits must never become input to another inverse, and its
    // fragments are already-erased JSON that a rules projection cannot see a
    // printing inside. No extra GameState clone is needed for this
    // serialization boundary.
    let members = value
        .as_object_mut()
        .expect("GameState serializes as an object");
    members.remove(REVERSAL_KEY);
    members.remove(ACTIVATION_REVERSAL_KEY);
    carry_object_rules(state, &mut value, form)?;
    Ok(value)
}

/// Serialized `GameState` key of the object store, a cast-undo value member.
const OBJECTS_KEY: &str = "objects";
/// Serialized `GameState` key of the deck pools, a cast-undo value member.
const DECK_POOLS_KEY: &str = "deck_pools";
/// Serialized `GameState` key of the reversal descriptor, never part of a
/// cast-undo value.
const REVERSAL_KEY: &str = "spell_cast_reversal";
/// Serialized `GameState` key of the open activation's inverse, never part of a cast-undo value.
const ACTIVATION_REVERSAL_KEY: &str = "activation_reversal";

fn cannot_record_cast_undo(error: serde_json::Error) -> EngineError {
    EngineError::InvalidAction(format!("Cannot record cast undo: {error}"))
}

/// Serialized `GameState` key of the resolved-rules journal, a cast-undo value member.
const JOURNAL_KEY: &str = "resolved_rules_journal";

/// CR 734.1: the members of a pair of game states a cast's inverse can need.
/// A member the two states hold in the same allocations serializes identically
/// in both, so leaving it out of both values removes no inverse edit.
#[derive(Debug, PartialEq, Eq)]
struct CastUndoMembers {
    objects: CastUndoObjects,
    /// The journal entries below this index are the same allocations in both
    /// states and are named by no folded edit.
    journal_entries_from: usize,
    /// The journal's settlement nodes below this index are equal in both
    /// states and are named by no folded edit.
    journal_nodes_from: usize,
    /// Top-level members, by serialized key, both states hold in the same
    /// storage and no folded edit addresses.
    shared: BTreeSet<&'static str>,
}

/// The game objects a cast-undo value serializes.
#[derive(Debug, PartialEq, Eq)]
enum CastUndoObjects {
    /// Every object in the store.
    All,
    /// Only these ids. Every other object is the same allocation in both
    /// states and is named by no folded edit.
    Only(BTreeSet<ObjectId>),
}

/// Whether one top-level serialized entry belongs to a cast-undo value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryFate {
    Kept,
    Omitted,
}

impl CastUndoObjects {
    /// Adds the object a serialized `objects` key names. A key that names no
    /// object widens the selection to every object.
    fn include_key(&mut self, key: &str) {
        match self {
            Self::All => {}
            Self::Only(ids) => match serde_json::from_str::<ObjectId>(key) {
                Ok(id) => {
                    ids.insert(id);
                }
                Err(_) => *self = Self::All,
            },
        }
    }
}

impl CastUndoMembers {
    /// The members that can differ between `before` and `after` once the
    /// `folded` inverse is replayed onto `before`: everything either state
    /// does not share with the other, plus everything a folded edit addresses.
    fn changed<'a>(
        before: &GameState,
        after: &GameState,
        folded: impl IntoIterator<Item = &'a SpellCastUndo>,
    ) -> Self {
        let (before_journal, after_journal) = (
            &before.resolved_rules_journal,
            &after.resolved_rules_journal,
        );
        let mut members = Self {
            objects: CastUndoObjects::Only(before.objects.unshared_ids(&after.objects)),
            journal_entries_from: before_journal
                .entries()
                .iter()
                .zip(after_journal.entries())
                .take_while(|(before, after)| std::sync::Arc::ptr_eq(before, after))
                .count(),
            journal_nodes_from: before_journal
                .nodes()
                .iter()
                .zip(after_journal.nodes())
                .take_while(|(before, after)| before == after)
                .count(),
            shared: storage_shared_members(before, after),
        };
        for edit in folded {
            if let Some(bound) = journal_window_bound(edit, "entries") {
                members.journal_entries_from = members.journal_entries_from.min(bound);
            }
            if let Some(bound) = journal_window_bound(edit, "nodes") {
                members.journal_nodes_from = members.journal_nodes_from.min(bound);
            }
            if let Some(member) = edit.path().first() {
                members.shared.remove(member.as_str());
            }
            match edit.path() {
                [member, key, ..] if member == OBJECTS_KEY => members.objects.include_key(key),
                [member, ..] if member == OBJECTS_KEY => members.objects = CastUndoObjects::All,
                _ => {}
            }
        }
        members
    }

    /// Whether the top-level serialized entry `key` belongs to the value.
    fn fate(&self, key: &str) -> EntryFate {
        match key {
            REVERSAL_KEY | ACTIVATION_REVERSAL_KEY => EntryFate::Omitted,
            OBJECTS_KEY => match self.objects {
                CastUndoObjects::All => EntryFate::Kept,
                CastUndoObjects::Only(_) => EntryFate::Omitted,
            },
            key if self.shared.contains(key) => EntryFate::Omitted,
            JOURNAL_KEY if self.journal_entries_from > 0 || self.journal_nodes_from > 0 => {
                EntryFate::Omitted
            }
            _ => EntryFate::Kept,
        }
    }
}

/// The least index of the journal's `list` that `edit` addresses: the splice's
/// index, the item a path runs through, or 0 for the journal or the list whole.
fn journal_window_bound(edit: &SpellCastUndo, list: &str) -> Option<usize> {
    match (edit, edit.path()) {
        (SpellCastUndo::Splice { index, .. }, [member, field])
            if member == JOURNAL_KEY && field == list =>
        {
            Some(*index)
        }
        (_, [member, field, item, ..]) if member == JOURNAL_KEY && field == list => {
            Some(item.parse().unwrap_or(0))
        }
        (_, [member]) if member == JOURNAL_KEY => Some(0),
        (_, [member, field]) if member == JOURNAL_KEY && field == list => Some(0),
        _ => None,
    }
}

/// The resolved-rules journal in its serialized shape, with each entry below
/// `entries_from` and each node below `nodes_from` written `null`.
struct JournalWindow<'a> {
    journal: &'a crate::types::resolved_commands::ResolvedRulesJournal,
    entries_from: usize,
    nodes_from: usize,
}

/// A list with each item below `from` written `null`.
struct ItemsFrom<'a, T> {
    items: &'a im::Vector<T>,
    from: usize,
}

impl<T: Serialize + Clone> Serialize for ItemsFrom<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            self.items
                .iter()
                .enumerate()
                .map(|(index, item)| (index >= self.from).then_some(item)),
        )
    }
}

impl Serialize for JournalWindow<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let journal = self.journal;
        let settles = !journal.settles().is_empty();
        let mut wire =
            serializer.serialize_struct("ResolvedRulesJournalWire", 6 + usize::from(settles))?;
        wire.serialize_field("next_command_ordinal", &journal.next_command_ordinal())?;
        wire.serialize_field(
            "next_settlement_node_ordinal",
            &journal.next_settlement_node_ordinal(),
        )?;
        wire.serialize_field(
            "entries",
            &ItemsFrom {
                items: journal.entries(),
                from: self.entries_from,
            },
        )?;
        wire.serialize_field(
            "nodes",
            &ItemsFrom {
                items: journal.nodes(),
                from: self.nodes_from,
            },
        )?;
        wire.serialize_field("produced_mana", journal.produced_mana())?;
        wire.serialize_field("spent_mana", journal.spent_mana())?;
        if settles {
            wire.serialize_field("settles", journal.settles())?;
        }
        wire.end()
    }
}

/// The persistent top-level members `before` and `after` hold in the same
/// storage, by serialized key. A member missing from the list is always
/// serialized, which costs bytes and never an edit.
fn storage_shared_members(before: &GameState, after: &GameState) -> BTreeSet<&'static str> {
    macro_rules! ptr_eq_members {
        ($($field:ident),* $(,)?) => {
            [$((stringify!($field), before.$field.ptr_eq(&after.$field))),*]
        };
    }
    ptr_eq_members!(
        battlefield,
        stack,
        exile,
        command_zone,
        transient_continuous_effects,
        attribution,
        tracked_object_sets,
        tracked_set_member_causes,
        tracked_set_member_origins,
        activated_abilities_this_turn,
        activated_abilities_this_game,
        departed_activated_abilities_this_turn,
        departed_activated_abilities_this_game,
        ability_resolutions_this_turn,
        created_tokens_this_turn,
        counter_added_this_turn,
        sacrificed_permanents_this_turn,
        zone_changes_this_turn,
        battlefield_entry_observations,
        batched_zone_change_trigger_fired,
        battlefield_entries_this_turn,
        damage_dealt_this_turn,
        creatures_exploited_this_turn,
        creature_types_dealt_combat_damage_this_turn,
        last_vote_ballots,
        replacement_continuations,
        lki_cache,
        lki_copiable_values,
        lki_by_incarnation,
        lki_copiable_values_by_incarnation,
        departed_stack_spells,
        departed_activated_abilities,
        planar_deck,
        scheme_deck,
        boss_deck,
    )
    .into_iter()
    .chain([
        (
            DECK_POOLS_KEY,
            deck_pools_share_storage(&before.deck_pools, &after.deck_pools),
        ),
        (
            JOURNAL_KEY,
            before
                .resolved_rules_journal
                .shares_storage_with(&after.resolved_rules_journal),
        ),
        (
            "damage_tally",
            match (before.damage_tally.get(), after.damage_tally.get()) {
                (Some(before), Some(after)) => std::sync::Arc::ptr_eq(before, after),
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            },
        ),
    ])
    .filter_map(|(key, shared)| shared.then_some(key))
    .collect()
}

/// True when both states hold the same seats' pools, pairwise in the same
/// storage.
fn deck_pools_share_storage(before: &[PlayerDeckPool], after: &[PlayerDeckPool]) -> bool {
    before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|(before, after)| before.shares_storage_with(after))
}

/// CR 734.1: the cast-undo value of `state` restricted to `members`. It equals
/// [`cast_undo_value`] with the omitted members removed and the `Only` objects
/// kept.
fn cast_undo_projected_value(
    state: &GameState,
    members: &CastUndoMembers,
    form: CastUndoForm,
) -> Result<serde_json::Value, EngineError> {
    let mut value = state
        .serialize(CastUndoProjection { members, form })
        .map_err(cannot_record_cast_undo)?;
    match &members.objects {
        CastUndoObjects::All => {}
        CastUndoObjects::Only(ids) => {
            let restricted = state.objects.restricted_to(ids);
            let objects = match form {
                CastUndoForm::Exact => crate::types::object_map::serialize_sorted(
                    &restricted,
                    serde_json::value::Serializer,
                ),
                CastUndoForm::Rules => form.to_value(&restricted),
            }
            .map_err(cannot_record_cast_undo)?;
            value
                .as_object_mut()
                .expect("GameState serializes as an object")
                .insert(OBJECTS_KEY.into(), objects);
        }
    }
    if (members.journal_entries_from > 0 || members.journal_nodes_from > 0)
        && !members.shared.contains(JOURNAL_KEY)
    {
        // CR 734.1: items both states hold unchanged produce no edit, and `collect_cast_undo`
        // never splices inside a common prefix, so writing them null in both values keeps every
        // edit.
        let journal = form
            .to_value(&JournalWindow {
                journal: &state.resolved_rules_journal,
                entries_from: members.journal_entries_from,
                nodes_from: members.journal_nodes_from,
            })
            .map_err(cannot_record_cast_undo)?;
        value
            .as_object_mut()
            .expect("GameState serializes as an object")
            .insert(JOURNAL_KEY.into(), journal);
    }
    carry_object_rules(state, &mut value, form)?;
    Ok(value)
}

/// Counts one changed-member value `record_spell_cast_undo` built.
#[cfg(feature = "test-support")]
fn count_cast_undo_value(value: &serde_json::Value) {
    super::perf_counters::record_cast_undo_value(
        value
            .get(OBJECTS_KEY)
            .and_then(serde_json::Value::as_object)
            .map_or(0, serde_json::Map::len),
        value
            .get(DECK_POOLS_KEY)
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len),
        value
            .get(JOURNAL_KEY)
            .and_then(|journal| journal.get("entries"))
            .and_then(serde_json::Value::as_array)
            .map_or(0, |entries| {
                entries.iter().filter(|entry| !entry.is_null()).count()
            }),
    );
}

/// Serializes a `GameState` as a cast-undo value holding only the top-level
/// entries `members` keeps. Each kept typed value is serialized directly in
/// the requested form, including flattened members arriving through
/// `serialize_entry`; the resulting JSON is moved into the map, not copied.
struct CastUndoProjection<'a> {
    members: &'a CastUndoMembers,
    form: CastUndoForm,
}

/// The top-level entries of a [`CastUndoProjection`].
struct CastUndoEntries<'a> {
    inner: serde_json::Map<String, serde_json::Value>,
    members: &'a CastUndoMembers,
    form: CastUndoForm,
    /// The GameState member last passed to `serialize_key`.
    pending: Option<String>,
}

fn not_a_game_state() -> serde_json::Error {
    serde::ser::Error::custom("a cast-undo value projects a map-shaped game state")
}

impl<'a> Serializer for CastUndoProjection<'a> {
    type Ok = serde_json::Value;
    type Error = serde_json::Error;
    type SerializeSeq = Impossible<serde_json::Value, serde_json::Error>;
    type SerializeTuple = Impossible<serde_json::Value, serde_json::Error>;
    type SerializeTupleStruct = Impossible<serde_json::Value, serde_json::Error>;
    type SerializeTupleVariant = Impossible<serde_json::Value, serde_json::Error>;
    type SerializeMap = CastUndoEntries<'a>;
    type SerializeStruct = CastUndoEntries<'a>;
    type SerializeStructVariant = Impossible<serde_json::Value, serde_json::Error>;

    fn serialize_map(self, len: Option<usize>) -> Result<CastUndoEntries<'a>, serde_json::Error> {
        Ok(CastUndoEntries {
            inner: serde_json::Map::with_capacity(len.unwrap_or(0)),
            members: self.members,
            form: self.form,
            pending: None,
        })
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<CastUndoEntries<'a>, serde_json::Error> {
        self.serialize_map(Some(len))
    }

    fn serialize_bool(self, _: bool) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_i8(self, _: i8) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_i16(self, _: i16) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_i32(self, _: i32) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_i64(self, _: i64) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_u8(self, _: u8) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_u16(self, _: u16) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_u32(self, _: u32) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_u64(self, _: u64) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_f32(self, _: f32) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_f64(self, _: f64) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_char(self, _: char) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_str(self, _: &str) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_none(self) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_some<T: ?Sized + Serialize>(
        self,
        _: &T,
    ) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_unit(self) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_unit_struct(
        self,
        _: &'static str,
    ) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<serde_json::Value, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, serde_json::Error> {
        Err(not_a_game_state())
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, serde_json::Error> {
        Err(not_a_game_state())
    }
}

impl CastUndoEntries<'_> {
    /// GameState's top-level members, including flattened members, have string keys.
    fn member_key<K: ?Sized + Serialize>(key: &K) -> Result<String, serde_json::Error> {
        match serde_json::to_value(key)? {
            serde_json::Value::String(name) => Ok(name),
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_) => Err(not_a_game_state()),
        }
    }

    fn insert<T: ?Sized + Serialize>(
        &mut self,
        key: String,
        value: &T,
    ) -> Result<(), serde_json::Error> {
        match self.members.fate(&key) {
            EntryFate::Kept => {
                self.inner.insert(key, self.form.to_value(value)?);
                Ok(())
            }
            EntryFate::Omitted => Ok(()),
        }
    }
}

impl SerializeMap for CastUndoEntries<'_> {
    type Ok = serde_json::Value;
    type Error = serde_json::Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), serde_json::Error> {
        self.pending = Some(Self::member_key(key)?);
        Ok(())
    }

    fn serialize_value<T: ?Sized + Serialize>(
        &mut self,
        value: &T,
    ) -> Result<(), serde_json::Error> {
        match self.pending.take() {
            Some(key) => self.insert(key, value),
            None => Err(serde::ser::Error::custom(
                "a cast-undo value entry arrived without its key",
            )),
        }
    }

    fn serialize_entry<K: ?Sized + Serialize, V: ?Sized + Serialize>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), serde_json::Error> {
        self.insert(Self::member_key(key)?, value)
    }

    fn end(self) -> Result<serde_json::Value, serde_json::Error> {
        Ok(serde_json::Value::Object(self.inner))
    }
}

impl SerializeStruct for CastUndoEntries<'_> {
    type Ok = serde_json::Value;
    type Error = serde_json::Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), serde_json::Error> {
        match self.members.fate(key) {
            EntryFate::Kept => self.insert(key.into(), value),
            EntryFate::Omitted => Ok(()),
        }
    }

    fn end(self) -> Result<serde_json::Value, serde_json::Error> {
        Ok(serde_json::Value::Object(self.inner))
    }
}

#[cfg(feature = "test-support")]
thread_local! {
    static CAST_UNDO_REFERENCE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test support: while held, every cast-undo record on this thread is also
/// computed over the complete serialized states (`cast_undo_value`), and the
/// two `SpellCastReversal`s must be identical; a difference panics with both.
#[cfg(feature = "test-support")]
#[must_use]
pub struct CastUndoReferenceCheck(());

#[cfg(feature = "test-support")]
impl CastUndoReferenceCheck {
    pub fn enable() -> Self {
        CAST_UNDO_REFERENCE_DEPTH.with(|depth| depth.set(depth.get() + 1));
        Self(())
    }
}

#[cfg(feature = "test-support")]
impl Drop for CastUndoReferenceCheck {
    fn drop(&mut self) {
        CAST_UNDO_REFERENCE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// CR 734.1: under [`CastUndoReferenceCheck`], compare the reversal this
/// record stores with the one the complete-state comparison stores.
#[cfg(feature = "test-support")]
fn check_cast_undo_reference(
    state: &GameState,
    before: &GameState,
    folded: &[SpellCastUndo],
    comparison: Option<&[SpellCastUndo]>,
    action_start: usize,
    cast_start: Option<&CastStartBoundary>,
    edits: &Result<CastUndoLists, EngineError>,
) {
    if CAST_UNDO_REFERENCE_DEPTH.with(std::cell::Cell::get) == 0 {
        return;
    }
    let root = state
        .spell_cast_reversal
        .as_deref()
        .expect("a recording step owns a reversal");
    let reference = (|| {
        let identity = ComparisonIdentity::of(root);
        let mut before_values = CastUndoValues::capture(before, identity)?;
        before_values.undo(folded, comparison)?;
        let after_values = CastUndoValues::capture(state, identity)?;
        Ok(CastUndoLists::between(&before_values, &after_values))
    })();
    let stored = |edits: &Result<CastUndoLists, EngineError>| {
        edits
            .as_ref()
            .map(|edits| {
                let mut reversal = root.clone();
                store_cast_undo(&mut reversal, action_start, edits.clone());
                reversal
            })
            .map_err(ToString::to_string)
    };
    assert_eq!(
        stored(edits),
        stored(&reference),
        "CR 734.1: the changed-member cast-undo record diverged from the complete-state record"
    );
    super::perf_counters::record_cast_undo_reference_check();
    if cast_start.is_some() {
        super::perf_counters::record_cast_undo_cast_start_reference_check();
    }
}

/// CR 734.1 + CR 601.2a: under [`CastUndoReferenceCheck`], compare the
/// cast-start boundary built from changed members with the one the
/// complete-state comparison builds.
#[cfg(feature = "test-support")]
fn check_cast_start_reference(
    state: &GameState,
    action_boundary: &GameState,
    lists: &Result<CastUndoLists, EngineError>,
) {
    if CAST_UNDO_REFERENCE_DEPTH.with(std::cell::Cell::get) == 0 {
        return;
    }
    let reference: Result<CastUndoLists, EngineError> = (|| {
        let identity = ComparisonIdentity::Projected;
        Ok(CastUndoLists::between(
            &CastUndoValues::capture(state, identity)?,
            &CastUndoValues::capture(action_boundary, identity)?,
        ))
    })();
    assert_eq!(
        lists.as_ref().map_err(ToString::to_string),
        reference.as_ref().map_err(ToString::to_string),
        "CR 734.1: the changed-member cast-start boundary diverged from the complete-state boundary"
    );
    super::perf_counters::record_cast_start_boundary_check();
}

/// Adds each serialized object's `UndecodedObjectRules`, which the ordinary
/// object serializer skips, beside the object (`CAST_UNDO_OBJECT_RULES`).
fn carry_object_rules(
    state: &GameState,
    value: &mut serde_json::Value,
    form: CastUndoForm,
) -> Result<(), EngineError> {
    let objects = value
        .get_mut(OBJECTS_KEY)
        .and_then(serde_json::Value::as_object_mut)
        .ok_or_else(|| EngineError::InvalidAction("Invalid cast undo objects".into()))?;
    for (id, object) in objects.iter_mut() {
        let id = serde_json::from_str::<ObjectId>(id).map_err(invalid_cast_undo_rules)?;
        let rules = state
            .objects
            .get(&id)
            .ok_or_else(|| EngineError::InvalidAction("Missing cast undo rules object".into()))?
            .undecoded_rules();
        object
            .as_object_mut()
            .ok_or_else(|| EngineError::InvalidAction("Invalid cast undo object".into()))?
            .insert(
                CAST_UNDO_OBJECT_RULES.into(),
                form.to_value(&rules).map_err(invalid_cast_undo_rules)?,
            );
    }
    Ok(())
}

/// Serialized key of an object's `UndecodedObjectRules` inside a cast-undo value.
const CAST_UNDO_OBJECT_RULES: &str = "cast_undo_object_rules";

fn invalid_cast_undo_rules(error: serde_json::Error) -> EngineError {
    EngineError::InvalidAction(format!("Invalid cast undo object rules: {error}"))
}

/// CR 734.1: whether `after` is the game `before` was, apart from what a cancelled
/// activation leaves behind (the allocators and the journal), the identity of floating mana
/// (a land untapped and tapped again adds the same mana) and the activation counts nothing
/// reads, the order of a hand, and each
/// seat's settings for passing priority. No cost or mana ability depends on those. A board
/// that can't be compared counts as changed.
pub(super) fn boards_differ_only_in_records(before: &GameState, after: &GameState) -> bool {
    let mut members = CastUndoMembers::changed(before, after, &[]);
    members.shared.insert(JOURNAL_KEY);
    if activation_counts_read_alike(before, after) {
        members.shared.extend([
            "activated_abilities_this_turn",
            "activated_abilities_this_game",
        ]);
    }
    cast_undo_edits(before, after, &[], |side| {
        cast_undo_projected_value(side, &members, CastUndoForm::Exact)
    })
    .is_ok_and(|edits| edits.iter().all(is_record_edit))
}

/// CR 602.5b: whether the two boards count activations alike, except of abilities whose
/// count nothing reads. Taking back a land's tap for mana leaves its count in place.
fn activation_counts_read_alike(before: &GameState, after: &GameState) -> bool {
    [
        (
            &before.activated_abilities_this_turn,
            &after.activated_abilities_this_turn,
        ),
        (
            &before.activated_abilities_this_game,
            &after.activated_abilities_this_game,
        ),
    ]
    .into_iter()
    .all(|(before, after_counts)| {
        before
            .keys()
            .chain(after_counts.keys())
            .filter(|key| before.get(key) != after_counts.get(key))
            .all(|key| activation_count_is_unread(after, key))
    })
}

/// CR 602.5b: whether `key` counts a mana ability that neither limits how often it can be
/// activated nor reads how often it was.
fn activation_count_is_unread(
    state: &GameState,
    key: &crate::types::game_state::AbilityUsageKey,
) -> bool {
    let Some(source) = state.objects.get(&key.source) else {
        return false;
    };
    (0..source.abilities.len())
        .filter_map(|index| casting::activation_ability_definition(state, key.source, index))
        .find(|ability| restrictions::ability_usage_key_for_definition(key.source, ability) == *key)
        .is_some_and(|ability| {
            mana_abilities::is_mana_ability(&ability)
                && !ability.reads_ability_use_count(AbilityUseTally::Activated)
                && !ability
                    .activation_restrictions
                    .iter()
                    .any(limits_activation_count)
        })
}

/// CR 602.5b: whether `restriction` compares a number of activations.
fn limits_activation_count(restriction: &ActivationRestriction) -> bool {
    match restriction {
        ActivationRestriction::OnlyOnceEachTurn
        | ActivationRestriction::OnlyOnce
        | ActivationRestriction::MaxTimesEachTurn { .. } => true,
        ActivationRestriction::AsSorcery
        | ActivationRestriction::AsInstant
        | ActivationRestriction::DuringYourTurn
        | ActivationRestriction::DuringYourUpkeep
        | ActivationRestriction::DuringCombat
        | ActivationRestriction::BeforeAttackersDeclared
        | ActivationRestriction::BeforeCombatDamage
        | ActivationRestriction::RequiresCondition { .. }
        | ActivationRestriction::IsSolved
        | ActivationRestriction::SourceIsHarnessed
        | ActivationRestriction::ClassLevelIs { .. }
        | ActivationRestriction::LevelCounterRange { .. }
        | ActivationRestriction::CounterThreshold { .. }
        | ActivationRestriction::MatchesCardCastTiming => false,
    }
}

fn is_record_edit(edit: &SpellCastUndo) -> bool {
    match edit {
        SpellCastUndo::Hand { removed, added, .. } => removed.is_empty() && added.is_empty(),
        SpellCastUndo::Value { path, .. } | SpellCastUndo::Splice { path, .. } => {
            is_mana_identity(path)
                || path.first().is_some_and(|member| {
                    [
                        "cancelled_casts",
                        "active_interaction_slots",
                        "auto_pass",
                        "phase_stops",
                        "priority_passing_modes",
                        "priority_passing_returns",
                        "priority_passing_interrupted",
                    ]
                    .contains(&member.as_str())
                })
        }
    }
}

/// Whether `path` names the id of one unit in a player's mana pool. Two units that differ
/// only in it are equal (`ManaUnit`).
fn is_mana_identity(path: &[String]) -> bool {
    matches!(
        path,
        [players, _, pool, mana, _, id]
            if players == "players" && pool == "mana_pool" && mana == "mana" && id == "pip_id"
    )
}

fn cast_undo_preserves(field: &str) -> bool {
    [
        "state_revision",
        "rng_word_pos",
        "rng_seed",
        "play_trace",
        "next_object_id",
        "next_spell_announcement",
        "next_pip_id",
        "next_resolution_cast_offer_id",
        "next_delayed_trigger_token",
        "next_delayed_trigger_instance",
        "next_logical_zone_change_group_id",
        "next_timestamp",
        "next_continuous_effect_id",
        "next_end_effect_group_id",
        "next_tracked_set_id",
        "next_return_result_occurrence_id",
        "next_extra_phase_id",
        "next_resolve_all_consent_epoch",
        "next_interaction_serial",
    ]
    .contains(&field)
}

fn collect_cast_undo(
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
    path: &mut Vec<String>,
    edits: &mut Vec<crate::types::game_state::SpellCastUndo>,
) {
    use crate::types::game_state::SpellCastUndo as U;
    use serde_json::Value as V;
    if before == after {
        return;
    }
    match (before, after) {
        (Some(V::Object(before)), Some(V::Object(after))) => {
            let keys: std::collections::BTreeSet<_> = before.keys().chain(after.keys()).collect();
            for key in keys {
                if path.is_empty() && cast_undo_preserves(key) {
                    continue;
                }
                path.push(key.clone());
                collect_cast_undo(before.get(key), after.get(key), path, edits);
                path.pop();
            }
        }
        (Some(V::Array(before)), Some(V::Array(after)))
            if path.len() == 3 && path[0] == "players" && path[2] == "hand" =>
        {
            let removed = before
                .iter()
                .enumerate()
                .filter(|(_, id)| !after.contains(id))
                .map(|(index, id)| (index, id.clone()))
                .collect();
            let added = after
                .iter()
                .filter(|id| !before.contains(id))
                .cloned()
                .collect();
            edits.push(U::Hand {
                path: path.clone(),
                removed,
                added,
            });
        }
        (Some(V::Array(before)), Some(V::Array(after))) if before.len() == after.len() => {
            for (index, (before, after)) in before.iter().zip(after).enumerate() {
                path.push(index.to_string());
                collect_cast_undo(Some(before), Some(after), path, edits);
                path.pop();
            }
        }
        (Some(V::Array(before)), Some(V::Array(after))) => {
            let prefix = before.iter().zip(after).take_while(|(a, b)| a == b).count();
            let suffix = before[prefix..]
                .iter()
                .rev()
                .zip(after[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            edits.push(U::Splice {
                path: path.clone(),
                index: prefix,
                remove: after.len() - prefix - suffix,
                insert: before[prefix..before.len() - suffix].to_vec(),
            });
        }
        _ => edits.push(U::Value {
            path: path.clone(),
            before: before.cloned(),
        }),
    }
}

fn undo_path_mut<'a>(
    value: &'a mut serde_json::Value,
    path: &[String],
) -> Result<&'a mut serde_json::Value, EngineError> {
    let mut current = value;
    for part in path {
        current = match current {
            serde_json::Value::Object(fields) => fields.get_mut(part),
            serde_json::Value::Array(items) => {
                part.parse::<usize>().ok().and_then(|i| items.get_mut(i))
            }
            _ => None,
        }
        .ok_or_else(|| EngineError::InvalidAction("Cast undo path no longer exists".into()))?;
    }
    Ok(current)
}

fn apply_cast_undo(
    value: &mut serde_json::Value,
    edit: &crate::types::game_state::SpellCastUndo,
) -> Result<(), EngineError> {
    use crate::types::game_state::SpellCastUndo as U;
    match edit {
        U::Value { path, before } => {
            let (last, parent) = path
                .split_last()
                .ok_or_else(|| EngineError::InvalidAction("Empty cast undo path".into()))?;
            match undo_path_mut(value, parent)? {
                serde_json::Value::Object(fields) => match before {
                    Some(before) => {
                        fields.insert(last.clone(), before.clone());
                    }
                    None => {
                        fields.remove(last);
                    }
                },
                serde_json::Value::Array(items) => {
                    let index = last
                        .parse::<usize>()
                        .ok()
                        .filter(|i| *i < items.len())
                        .ok_or_else(|| {
                            EngineError::InvalidAction("Invalid cast undo index".into())
                        })?;
                    items[index] = before.clone().ok_or_else(|| {
                        EngineError::InvalidAction("Missing cast undo value".into())
                    })?;
                }
                _ => {
                    return Err(EngineError::InvalidAction(
                        "Invalid cast undo parent".into(),
                    ))
                }
            }
        }
        U::Splice {
            path,
            index,
            remove,
            insert,
        } => {
            let items = undo_path_mut(value, path)?.as_array_mut().ok_or_else(|| {
                EngineError::InvalidAction("Cast undo splice is not an array".into())
            })?;
            let end = index
                .checked_add(*remove)
                .filter(|end| *index <= items.len() && *end <= items.len())
                .ok_or_else(|| EngineError::InvalidAction("Invalid cast undo splice".into()))?;
            items.splice(*index..end, insert.iter().cloned());
        }
        U::Hand {
            path,
            removed,
            added,
        } => {
            let items = undo_path_mut(value, path)?.as_array_mut().ok_or_else(|| {
                EngineError::InvalidAction("Cast undo hand is not an array".into())
            })?;
            items.retain(|id| !added.contains(id));
            for (index, id) in removed {
                if items.contains(id) {
                    return Err(EngineError::InvalidAction(
                        "Cast undo would duplicate a hand card".into(),
                    ));
                }
                items.insert((*index).min(items.len()), id.clone());
            }
        }
    }
    Ok(())
}

/// CR 601.2h: semantic resource commands of the casting proposal are the
/// evidence of a cost mutation; separate mana nodes keep their own identity.
pub(super) fn note_spell_cost_mutations(state: &mut GameState, action_start: usize) {
    use crate::types::resolved_commands::{ResolvedRulesCommand as C, RulesExecutionNodeRef as N};
    let Some(root) = state.spell_cast_reversal.as_ref() else {
        return;
    };
    if root.cost_mutations {
        return;
    }
    let changed = state
        .resolved_rules_journal
        .entries_since(action_start.max(root.journal_start))
        .iter()
        .any(|entry| {
            if !matches!(entry.node, N::Proposal(_) | N::Payment(_)) {
                return false;
            }
            match entry.command.as_ref() {
                Some(C::ManaSpend(spend)) => matches!(spend.recipient,
                    crate::types::resolved_commands::ManaPaymentRecipient::Object(object)
                        if object.object_id == root.object_id),
                Some(
                    C::PlayerEdit(_)
                    | C::ObjectEdit(_)
                    | C::ObjectCounter(_)
                    | C::ZoneChange(_)
                    | C::Attachment(_)
                    | C::ObjectTransform(_)
                    | C::ControllerOverride(_)
                    | C::ObjectCease(_)
                    | C::CopyCreation(_)
                    | C::ManaPoolEdit(_),
                ) => true,
                None
                | Some(
                    C::ManaInsert(_)
                    | C::DelayedTriggerInstall(_)
                    | C::ContinuousEffect(_)
                    | C::CombatMembership(_)
                    | C::ObjectProvenance(_)
                    | C::PlayerLeave(_)
                    | C::TokenCreation(_)
                    | C::Information(_)
                    | C::LedgerEdit(_)
                    | C::LibraryShuffle(_)
                    | C::RandomDraw(_)
                    | C::LibraryArrangement(_)
                    | C::FrameTransition(_)
                    | C::PromptTransition(_)
                    | C::TriggerCollection(_)
                    | C::StackPush(_)
                    | C::StackEntryFinalize(_)
                    | C::UncommittedTriggerRemoval(_)
                    | C::StackRemoval(_)
                    | C::StackEntryEdit(_)
                    | C::ZoneRecord(_),
                ) => false,
            }
        });
    // CR 616.1: a sacrifice that waits for a replacement choice is a payment that has begun, so
    // the inverse has to go back past the action that began it.
    if changed || casting_costs::spell_sacrifice_consult_awaits_replacement_choice(state) {
        std::sync::Arc::make_mut(state.spell_cast_reversal.as_mut().unwrap()).cost_mutations = true;
    }
}

pub(super) fn cancel_pending_cast(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: &PendingCast,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(root) = state.spell_cast_reversal.as_mut().filter(|root| {
        root.object_id == pending_cast.object_id && pending_cast.activation_ability_index.is_none()
    }) {
        std::sync::Arc::make_mut(root).payment = None;
    }
    reverse_pending_cast(state, player, pending_cast, events)
}

pub(super) fn reverse_pending_cast(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: &PendingCast,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if pending_cast.activation_cost_committed {
        return Err(EngineError::ActionNotAllowed(
            "Cannot cancel an activation after a cost is paid".to_string(),
        ));
    }
    // CR 601.2: if a player cannot comply with a casting step, that illegal
    // cast returns to the moment before the spell was proposed. This rules
    // note covers only that incomplete-casting rollback fact.
    //
    // Capture and consume the exact resolution-owned grant before generic
    // rollback removes the placeholder stack entry.  A resolution cast must
    // dispose of its offered card/misses and resume the parked parent exactly
    // once.  No other cast has such a cleanup: a madness or miracle cast
    // returns to its offer, and the rest return to Priority.
    // CR 734.1: return the announcement carrier from action-local custody
    // before replaying its inverse. No events of the undone input are staged.
    super::announcement_triggers::end_action(state, &[]);
    let resolution_cleanup = match pending_cast.casting_permission_index {
        Some(index) => casting::resolution_cast_cleanup(
            state,
            player,
            pending_cast.object_id,
            pending_cast.card_id,
            index,
        )?
        .cloned(),
        None => None,
    };
    let parent = resolution_cleanup
        .as_ref()
        .and_then(|_| state.resolving_stack_entry.as_ref().map(|entry| entry.id));
    // Read before the restore, which can rewind the journal.
    let offer = originating_cast_offer(state, pending_cast);
    restore_spell_cast_before_cancel(state, player, pending_cast, parent)?;
    // The inverse can give the grant back its mana value limit, so the grant is
    // consumed only now.
    if let (Some(index), Some(_)) = (pending_cast.casting_permission_index, &resolution_cleanup) {
        casting::take_resolution_cast_cleanup(
            state,
            player,
            pending_cast.object_id,
            pending_cast.card_id,
            index,
        )?;
    }
    // CR 734.1: retain the pending owner's shape until inverse edits have
    // restored it, then retire that owner together with the announcement.
    if state.pending_cast.as_ref().is_some_and(|pending| {
        pending.object_id == pending_cast.object_id
            && pending.activation_ability_index == pending_cast.activation_ability_index
    }) {
        state.pending_cast = None;
    }
    casting::handle_cancel_cast(state, pending_cast, events);
    if let Some(cleanup) = resolution_cleanup {
        let resumed_from = events.len();
        let waiting_for = super::engine_resolution_choices::abort_resolution_cast(
            state,
            player,
            pending_cast.object_id,
            cleanup,
            events,
        )?;
        // CR 603.2 + CR 608.2g: the rest of the resolution that offered the cast can stop at
        // another choice. What it triggered until then waits for the next priority.
        super::triggers::park_observer_triggers_if_paused(state, events, resumed_from);
        return Ok(waiting_for);
    }
    Ok(offer.unwrap_or(WaitingFor::Priority { player }))
}

/// CR 734.1 + CR 734.2: the "may cast" offer a madness or miracle cast was made from
/// (CR 702.35a, CR 702.94a). Reversing the cast returns its caster there, to redo it in a legal
/// way or decline. The journal holds the offer as it was shown, latched cost included, and keeps
/// it while the cast is live (`GameState::retire_repetition_journal`).
///
/// `None` for every other cast. The variant tells them apart: an offer declined earlier this turn
/// is still in the journal when its card is cast another way.
fn originating_cast_offer(state: &GameState, pending: &PendingCast) -> Option<WaitingFor> {
    if !matches!(
        pending.casting_variant,
        CastingVariant::Madness | CastingVariant::Miracle
    ) {
        return None;
    }
    state
        .resolved_rules_journal
        .entries()
        .iter()
        .rev()
        .find_map(|entry| {
            let Some(ResolvedRulesCommand::PromptTransition(command)) = &entry.command else {
                return None;
            };
            let ResolvedPromptTransition::Prompt { expected_old, .. } = &command.transition else {
                return None;
            };
            matches!(
                expected_old,
                WaitingFor::CastOffer {
                    kind: CastOfferKind::Madness { object_id, .. }
                        | CastOfferKind::Miracle { object_id, .. },
                    ..
                } if *object_id == pending.object_id
            )
            .then(|| expected_old.clone())
        })
}

/// CR 601.2a–d + CR 601.6: gives a pending cast that an old save recorded only as cast "as
/// though it had flash" a timing route, or reverses it while its proposal is still open.
pub(crate) fn restore_legacy_cast_timing_routes(
    state: &mut GameState,
) -> Result<(), PersistedRestoreError> {
    let ids = std::mem::take(&mut state.legacy_unrouted_pending_casts);
    let owners = state.live_pending_cast_owners();
    let Some(pending) = owners
        .first()
        .and_then(|owner| state.pending_cast_at(*owner))
        .filter(|pending| ids.contains(&pending.object_id))
        .cloned()
    else {
        return Ok(());
    };
    // CR 601.2a: the caster, who need not control the card being cast.
    let player = pending.ability.controller;
    // A legacy route is recovered from the proposal's own timing authority, and a cast is
    // reversed only while its proposal (CR 601.2a–d) is still open and that authority finds no
    // route; after the proposal, CR 601.6 keeps the cast.
    let proposal_open = state.pending_cast_stage() == Some(PendingCastStage::Proposal);
    let timing_open_without_flash = state.objects.get(&pending.object_id).is_some_and(|obj| {
        restrictions::check_spell_timing(
            state,
            player,
            obj,
            casting::combined_spell_ability_def(obj).as_ref(),
            false,
            pending.casting_variant,
        )
        .is_ok()
    });
    // CR 601.2b + CR 601.3c: an energy debit made during this cast under a timing
    // alternative-cost grant is that cost's election.
    let paid_alternative = (matches!(
        pending.alternative_cost_election,
        crate::types::game_state::SpellAlternativeCostElection::Undecided
            | crate::types::game_state::SpellAlternativeCostElection::Offered
    ) && casting_energy_debited(state, &pending))
    .then(|| {
        casting_costs::spell_alternative_cost_for_timing(
            state,
            player,
            pending.object_id,
            pending.casting_variant,
            crate::types::ability::CastTimingPermission::AsThoughHadFlash,
        )
    })
    .flatten();
    let route = restrictions::open_flash_timing_routes(
        state,
        player,
        pending.object_id,
        pending.casting_variant,
    )
    .first()
    .copied()
    .or(paid_alternative
        .as_ref()
        .map(|_| CastTimingRoute::AlternativeCost));
    match route {
        None if proposal_open && !timing_open_without_flash => {
            // CR 601.3 + CR 734.1: nothing allows this cast to begin now, so the incomplete
            // proposal is reversed.
            let next =
                cancel_pending_cast(state, player, &pending, &mut Vec::new()).map_err(|error| {
                    PersistedRestoreError::LegacyPendingCastNotRestorable(error.to_string())
                })?;
            state.set_waiting_for(next);
            if !state.live_pending_cast_owners().is_empty() {
                return Err(PersistedRestoreError::LegacyPendingCastNotRestorable(
                    "a pending cast owner survived the reversal".to_string(),
                ));
            }
        }
        route => {
            // `Permission` adds no route-specific cost or target requirement to a kept cast.
            let route = route.unwrap_or(CastTimingRoute::Permission);
            for owner in owners.iter().copied() {
                if let Some(mut live) = state.pending_cast_at(owner).cloned() {
                    live.cast_timing_permission = Some(route);
                    if let Some(grant) = &paid_alternative {
                        casting_costs::record_elected_alternative_cost(
                            state,
                            player,
                            &mut live,
                            &grant.cost,
                            grant.once_per_turn_source,
                        );
                    }
                    state.edit_pending_cast_at(owner, |slot| *slot = live);
                }
            }
            if paid_alternative.is_some()
                && pending.alternative_cost_election
                    == crate::types::game_state::SpellAlternativeCostElection::Offered
            {
                // CR 118.9a + CR 601.2b: the debit already made this cast's one alternative-cost
                // election, so the release's second offer of it is retired.
                let accepted = state
                    .pending_cast_at(owners[0])
                    .cloned()
                    .expect("the legacy cast's owner is live");
                let mut next = state.clone();
                let mut events = Vec::new();
                let waiting = casting_costs::finish_pending_cost_or_cast(
                    &mut next,
                    player,
                    accepted.clone(),
                    &mut events,
                )
                .map_err(|error| {
                    PersistedRestoreError::LegacyPendingCastNotRestorable(error.to_string())
                })?;
                next.set_waiting_for(waiting);
                if events.is_empty() {
                    *state = next;
                } else {
                    // CR 601.2g: a cast whose next step acts waits at its mana-payment window, so
                    // that step runs as the player's next action.
                    state.pending_cast = Some(Box::new(accepted));
                    state.set_waiting_for(WaitingFor::ManaPayment {
                        player,
                        convoke_mode: None,
                    });
                }
            }
        }
    }
    Ok(())
}

/// CR 107.3c + CR 601.2b: an old save's pitch prompt recorded no paid cost, so the exile leg of
/// the elected alternative cost (a permission's, else the spell's own accepted one) is recovered
/// for the exile handler that reads X from it.
pub(crate) fn restore_legacy_pitch_cost_resume(state: &mut GameState) {
    use crate::types::game_state::{
        CostResume, PayCostKind, SpellAlternativeCostElection, SpellCostSource,
    };
    let WaitingFor::PayCost {
        kind: PayCostKind::ExileFromZone { zone },
        resume: CostResume::Spell { spell },
        ..
    } = &state.waiting_for
    else {
        return;
    };
    // An announced X is never read from the paid cost, and a fresh prompt stores the leg
    // unconcretized only while X is unannounced.
    if spell.activation_ability_index.is_some() || spell.ability.chosen_x.is_some() {
        return;
    }
    let player = spell.ability.controller;
    let elected = casting_costs::elected_cast_alternative_ability_cost(
        state,
        player,
        spell.object_id,
        spell.casting_variant,
        spell.casting_permission_index,
    )
    .or_else(|| {
        if spell.alternative_cost_election != SpellAlternativeCostElection::Accepted {
            return None;
        }
        casting_costs::payable_spell_alternative_cost_details_at_index(
            state,
            player,
            spell.object_id,
            spell.casting_permission_index,
        )
        .map(|alternative| alternative.cost)
    });
    let Some(leg) = elected
        .as_ref()
        .and_then(casting::find_non_self_exile)
        .filter(|(_, leg_zone, _)| ExileCostSourceZone::try_from_zone(*leg_zone) == Some(*zone))
        .map(|(count, leg_zone, filter)| AbilityCost::Exile {
            count,
            zone: Some(leg_zone),
            filter: filter.cloned(),
        })
    else {
        return;
    };
    let spell = spell.clone();
    state.edit_waiting_for(|waiting| {
        if let WaitingFor::PayCost { resume, .. } = waiting {
            *resume = CostResume::SpellCost {
                spell,
                cost: Box::new(leg),
                source: SpellCostSource::Other,
            };
        }
    });
}

/// Whether the caster lost energy to a cost of `pending` within its reversal window.
fn casting_energy_debited(state: &GameState, pending: &PendingCast) -> bool {
    use crate::types::resolved_commands::{
        ResolvedPlayerEdit, ResolvedPlayerEditCommand, ResolvedRulesCommand as C,
        RulesExecutionNodeRef as N,
    };
    let Some(reversal) = state
        .spell_cast_reversal
        .as_ref()
        .filter(|reversal| reversal.object_id == pending.object_id)
    else {
        return false;
    };
    state
        .resolved_rules_journal
        .entries_since(reversal.journal_start)
        .iter()
        .any(|entry| {
            matches!(entry.node, N::Proposal(_) | N::Payment(_))
                && matches!(
                    entry.command,
                    Some(C::PlayerEdit(ResolvedPlayerEditCommand {
                        player,
                        edit: ResolvedPlayerEdit::Energy { delta },
                        ..
                    })) if player == pending.ability.controller && delta < 0
                )
        })
}

pub(super) fn handle_target_selection_select_targets(
    state: &mut GameState,
    player: PlayerId,
    targets: Vec<crate::types::ability::TargetRef>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_select_targets(state, player, targets, events)
}

pub(super) fn handle_target_selection_choose_target(
    state: &mut GameState,
    player: PlayerId,
    target: Option<crate::types::ability::TargetRef>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_choose_target(state, player, target, events)
}

pub(super) fn handle_optional_cost_choice(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    cost: &AdditionalCost,
    index: usize,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_decide_additional_cost(state, player, pending_cast, cost, index, events)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_defiler_payment(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    life_cost: u32,
    mana_reduction: &crate::types::mana::ManaCost,
    reach: crate::types::statics::CostReductionReach,
    index: usize,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_defiler_payment(
        state,
        player,
        pending_cast,
        life_cost,
        mana_reduction,
        reach,
        index == 0,
        events,
    )
}

/// CR 601.2f + CR 602.2b: Apply the caster's elected reduction order to an
/// ACTIVATION. The order is validated as a strict permutation of the prompt's
/// reductions (a malformed election is `InvalidAction` with the prompt left
/// live); a valid one either continues the activation or reverses it.
pub(super) fn resume_activation_cost_election(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: &PendingCast,
    reductions: &[crate::types::casting_costs::CostReductionEntry],
    order: &[usize],
    hybrid_announcement: &[crate::types::mana::ManaCostShard],
    events: &mut Vec<GameEvent>,
) -> Result<casting::ActivationElectionResume, EngineError> {
    // An activation cost has no hybrid symbol any reduction could announce
    // (CR 118.7a: its reductions are generic-only), so the announcement axis is
    // empty and only the order is elected.
    casting::validate_cost_reduction_election(order, hybrid_announcement, reductions, &[])
        .map_err(EngineError::InvalidAction)?;
    let order = order
        .iter()
        .map(|&index| reductions[index].provenance)
        .collect();
    casting::resume_activation_after_cost_election(state, player, pending_cast, order, events)
}

/// CR 601.2b + CR 601.2f: Apply the caster's elected cost-determination choices.
pub(super) fn handle_order_cost_reductions(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    reductions: &[crate::types::casting_costs::CostReductionEntry],
    order: &[usize],
    hybrid_announcement: &[crate::types::mana::ManaCostShard],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_order_cost_reductions(
        state,
        player,
        pending_cast,
        reductions,
        order,
        hybrid_announcement,
        events,
    )
}

pub(super) fn handle_discard_for_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    count: usize,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_discard_for_cost(
        state,
        player,
        pending_cast,
        count,
        legal_cards,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_reveal_for_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    count: usize,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    shared_quality: Option<crate::types::ability::SharedQuality>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_reveal_for_cost(
        state,
        player,
        pending_cast,
        count,
        legal_cards,
        chosen,
        shared_quality,
        events,
    )
}

pub(super) fn handle_activation_cost_one_of_choice(
    state: &mut GameState,
    player: PlayerId,
    pending: PendingCast,
    costs: &[AbilityCost],
    index: usize,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_activation_cost_one_of_choice(state, player, pending, costs, index, events)
}

pub(super) fn handle_sacrifice_for_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    paid_cost: Option<SpellCostPayment<'_>>,
    selection: CostSelection<'_>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_sacrifice_for_cost(state, player, pending_cast, paid_cost, selection, events)
}

pub(super) fn handle_return_to_hand_for_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    count: usize,
    permanents: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting::handle_return_to_hand_for_cost(
        state,
        player,
        pending_cast,
        count,
        permanents,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_tap_creatures_for_spell_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    min_count: usize,
    count: usize,
    mode: TapCreaturesSelectionMode,
    direction: crate::types::ability::TapStateChange,
    creatures: &[ObjectId],
    chosen: &[ObjectId],
    paid_cost: Option<casting_costs::SpellCostPayment<'_>>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_tap_creatures_for_spell_cost(
        state,
        player,
        pending_cast,
        min_count,
        count,
        mode,
        direction,
        creatures,
        chosen,
        paid_cost,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_behold_for_cost(
    state: &mut GameState,
    player: PlayerId,
    pending_cast: PendingCast,
    count: usize,
    choices: &[ObjectId],
    action: BeholdCostAction,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_behold_for_cost(
        state,
        player,
        pending_cast,
        count,
        choices,
        action,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_tap_creatures_for_mana_ability(
    state: &mut GameState,
    min_count: usize,
    count: usize,
    mode: TapCreaturesSelectionMode,
    direction: crate::types::ability::TapStateChange,
    creatures: &[ObjectId],
    pending_mana_ability: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    mana_abilities::handle_tap_creatures_for_mana_ability(
        state,
        min_count,
        count,
        mode,
        direction,
        creatures,
        pending_mana_ability,
        chosen,
        events,
    )
}

pub(super) fn handle_discard_for_mana_ability(
    state: &mut GameState,
    count: usize,
    legal_cards: &[ObjectId],
    pending_mana_ability: &PendingManaAbility,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    mana_abilities::handle_discard_for_mana_ability(
        state,
        count,
        legal_cards,
        pending_mana_ability,
        chosen,
        events,
    )
}

pub(super) fn handle_choose_mana_color(
    state: &mut GameState,
    pending_mana_ability: &PendingManaAbility,
    prompt: &crate::types::game_state::ManaChoicePrompt,
    chosen: crate::types::game_state::ManaChoice,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    mana_abilities::handle_choose_mana_color(state, pending_mana_ability, prompt, chosen, events)
}

/// CR 605.3a: Bulk-activate identical, choice-free sibling mana sources with the
/// color just chosen (the player's other Treasures, etc.). Thin forward to the
/// engine authority in `mana_abilities`.
pub(super) fn batch_activate_mana_siblings(
    state: &mut GameState,
    pending_mana_ability: &PendingManaAbility,
    chosen: &crate::types::game_state::ManaChoice,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    mana_abilities::batch_activate_mana_siblings(state, pending_mana_ability, chosen, count, events)
}

pub(super) fn handle_pay_mana_ability_mana(
    state: &mut GameState,
    options: &[Vec<crate::types::mana::ManaType>],
    pending_mana_ability: &PendingManaAbility,
    payment: &[crate::types::mana::ManaType],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    mana_abilities::handle_pay_mana_ability_mana(
        state,
        options,
        pending_mana_ability,
        payment,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_exile_for_cost(
    state: &mut GameState,
    player: PlayerId,
    zone: ExileCostSourceZone,
    pending_cast: PendingCast,
    count: usize,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    paid_cost: Option<casting_costs::SpellCostPayment<'_>>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_exile_for_cost(
        state,
        player,
        zone,
        pending_cast,
        count,
        legal_cards,
        chosen,
        paid_cost,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_put_into_library_for_cost(
    state: &mut GameState,
    player: PlayerId,
    zone: ExileCostSourceZone,
    position: crate::types::ability::LibraryPosition,
    pending_cast: PendingCast,
    count: usize,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_put_into_library_for_cost(
        state,
        player,
        zone,
        position,
        pending_cast,
        count,
        legal_cards,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_exile_aggregate_for_cost(
    state: &mut GameState,
    player: PlayerId,
    zone: crate::types::zones::Zone,
    function: crate::types::ability::AggregateFunction,
    property: crate::types::ability::ObjectProperty,
    comparator: crate::types::ability::Comparator,
    value: i32,
    filter: &TargetFilter,
    pending_cast: PendingCast,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_exile_aggregate_for_cost(
        state,
        player,
        zone,
        function,
        property,
        comparator,
        value,
        filter,
        pending_cast,
        legal_cards,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_exile_permanent_for_cost(
    state: &mut GameState,
    player: PlayerId,
    filter: Option<TargetFilter>,
    pending_cast: PendingCast,
    count: usize,
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_exile_permanent_for_cost(
        state,
        player,
        filter,
        pending_cast,
        count,
        legal_cards,
        chosen,
        events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_exile_materials_for_cost(
    state: &mut GameState,
    player: PlayerId,
    materials: TargetFilter,
    pending_cast: PendingCast,
    bounds: (usize, usize),
    legal_cards: &[ObjectId],
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    casting_costs::handle_exile_materials_for_cost(
        state,
        player,
        materials,
        pending_cast,
        bounds,
        legal_cards,
        chosen,
        events,
    )
}

pub(super) fn handle_collect_evidence_cancel(
    state: &mut GameState,
    player: PlayerId,
    resume: &CollectEvidenceResume,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    match resume {
        CollectEvidenceResume::Casting { pending_cast, .. } => {
            let pending_cast = state
                .pending_cast
                .clone()
                .unwrap_or_else(|| pending_cast.clone());
            cancel_pending_cast(state, player, &pending_cast, events)
        }
        // CR 605.3a permits the inner mana-ability activation during the
        // enclosing payment. Phase lets the player withdraw at this unpaid cost
        // prompt and reuses the CR 734.1 reversal path for that inner activation
        // only, through its saved resume; the enclosing payment window or
        // activation continues unchanged.
        CollectEvidenceResume::ManaAbility {
            pending_mana_ability,
        } => super::mana_abilities::cancel_mana_ability_activation(
            state,
            player,
            pending_mana_ability.source_id,
            pending_mana_ability.resume.clone(),
            events,
        ),
        // CR 608.2d + CR 701.59b + CR 117.2e: an effect's evidence prompt is a
        // choice made while that ability resolves. The instruction is mandatory
        // or was accepted as an option, which is offered only while it is
        // payable, so there is no cast to back out of and no priority to return
        // to: the prompt stays until evidence is chosen.
        CollectEvidenceResume::Resolution { .. } => Err(EngineError::ActionNotAllowed(
            "Collect evidence was chosen while resolving; choose the evidence to exile".into(),
        )),
        CollectEvidenceResume::Effect { .. } => Ok(WaitingFor::Priority { player }),
    }
}

pub(super) fn handle_harmonize_tap_choice(
    state: &mut GameState,
    player: PlayerId,
    eligible_creatures: &[ObjectId],
    pending_cast: PendingCast,
    creature_id: Option<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let mut pending = pending_cast;

    if let Some(creature_id) = creature_id {
        if !eligible_creatures.contains(&creature_id) {
            return Err(EngineError::ActionNotAllowed(
                "Creature not eligible for Harmonize tap".into(),
            ));
        }

        let obj = state
            .objects
            .get(&creature_id)
            .ok_or_else(|| EngineError::InvalidAction("Creature no longer exists".into()))?;
        if obj.zone != Zone::Battlefield || obj.tapped {
            return Err(EngineError::InvalidAction(
                "Creature is no longer eligible for Harmonize tap".into(),
            ));
        }

        // CR 702.180a: the tapped creature's power reduces the generic cost.
        let power = obj.power(Reader::Keyword).unwrap_or(0).max(0) as u32;

        // CR 701.26a + CR 508.1f: route the Harmonize tap through the single
        // authority so a "can't become tapped" creature is refused.
        crate::game::restrictions::tap_permanent_for_cost(state, player, creature_id, events)?;

        if let ManaCost::Cost {
            ref mut generic, ..
        } = pending.cost
        {
            *generic = generic.saturating_sub(power);
        }
    }

    let base_cost = pending.base_cost.clone();
    let lock = casting_costs::CostLockInput::from_pending(&pending);
    casting_costs::pay_and_push_adventure(
        state,
        player,
        pending.object_id,
        pending.card_id,
        *pending.ability,
        &pending.cost,
        base_cost,
        pending.casting_variant,
        pending.casting_permission_index,
        pending.cast_timing_permission,
        pending.distribute,
        pending.origin_zone,
        pending.payment_mode,
        lock,
        events,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::game::zones::create_object;
    use crate::types::card_printing::{CardPrinting, SharedPrinting};
    use crate::types::display_only::DisplayOnly;
    use crate::types::game_state::{SpellCastReversal, SpellCastUndo, ZoneChangeRecord};
    use crate::types::identifiers::CardId;
    use crate::types::object_map::sweep_test_support::state_with_objects;

    fn printing(tag: &str) -> SharedPrinting {
        SharedPrinting::new(CardPrinting::owner(tag, "1"))
    }

    fn stamp(state: &mut GameState, id: ObjectId, tag: &str) {
        let object = state.objects.get_mut(&id).expect("object exists");
        object.printing = DisplayOnly::new(Some(printing(tag)));
        object.base_printing = DisplayOnly::new(Some(printing(tag)));
    }

    fn conceal(state: &mut GameState, id: ObjectId) {
        state
            .objects
            .get_mut(&id)
            .expect("object exists")
            .conceal_printing();
    }

    /// Two battlefield objects: X carries `x_tag`, Y carries a fixed printing.
    fn board(x_tag: &str) -> (GameState, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let x = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Object X".into(),
            Zone::Battlefield,
        );
        let y = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Object Y".into(),
            Zone::Battlefield,
        );
        stamp(&mut state, x, x_tag);
        stamp(&mut state, y, "SYYY");
        (state, x, y)
    }

    fn with_descriptor(
        state: &mut GameState,
        object_id: ObjectId,
        comparison_undo: Option<Vec<SpellCastUndo>>,
    ) {
        let mut reversal = SpellCastReversal::announced(object_id, PlayerId(0), 0);
        reversal.comparison_undo = comparison_undo;
        reversal.cost_mutations = true;
        state.spell_cast_reversal = Some(Arc::new(reversal));
    }

    fn edit_path(edit: &SpellCastUndo) -> &[String] {
        match edit {
            SpellCastUndo::Value { path, .. }
            | SpellCastUndo::Splice { path, .. }
            | SpellCastUndo::Hand { path, .. } => path,
        }
    }

    fn object_field(id: ObjectId, field: &str) -> Vec<String> {
        vec!["objects".into(), id.0.to_string(), field.into()]
    }

    fn holds_edit(list: &[SpellCastUndo], path: &[String]) -> bool {
        list.iter().any(|edit| edit_path(edit) == path)
    }

    fn holds_printing_of(list: &[SpellCastUndo], id: ObjectId) -> bool {
        holds_edit(list, &object_field(id, "printing"))
            || holds_edit(list, &object_field(id, "base_printing"))
    }

    fn holds_any_printing(list: &[SpellCastUndo]) -> bool {
        list.iter().any(|edit| {
            edit_path(edit)
                .iter()
                .any(|part| part == "printing" || part == "base_printing")
        })
    }

    fn without_printing_of(list: &[SpellCastUndo], id: ObjectId) -> Vec<SpellCastUndo> {
        list.iter()
            .filter(|edit| {
                edit_path(edit) != object_field(id, "printing")
                    && edit_path(edit) != object_field(id, "base_printing")
            })
            .cloned()
            .collect()
    }

    fn captures(state: &GameState) -> CastUndoValues {
        CastUndoValues::capture(state, ComparisonIdentity::Projected).expect("capture")
    }

    fn direct(before: &GameState, after: &GameState) -> CastUndoLists {
        CastUndoLists::between(&captures(before), &captures(after))
    }

    fn spliced_at(list: &[SpellCastUndo]) -> usize {
        match list {
            [SpellCastUndo::Splice { index, .. }] => *index,
            other => panic!("expected exactly one splice, got {other:?}"),
        }
    }

    /// Cast-start flow over `board(x_tag)`: a parent choice changes life and
    /// conceals Y before the cast start; the cost then changes life and conceals X.
    struct CastStartFlow {
        boundary_lists: CastUndoLists,
        reversal: Arc<SpellCastReversal>,
        expected: CastUndoLists,
        x: ObjectId,
        y: ObjectId,
    }

    fn cast_start_flow(x_tag: &str) -> CastStartFlow {
        let (action_boundary, x, y) = board(x_tag);
        let mut cast_start = action_boundary.clone();
        cast_start.players[0].life -= 1;
        conceal(&mut cast_start, y);

        let guard = CastUndoBoundaryGuard::enter(Arc::new(action_boundary.clone()));
        remember_cast_start(&cast_start, x).expect("cast start recorded");
        let boundary = guard.take().expect("the cast start is retained");

        let mut now = cast_start.clone();
        now.players[0].life -= 3;
        conceal(&mut now, x);
        with_descriptor(&mut now, x, Some(Vec::new()));
        record_spell_cast_undo(
            &mut now,
            &action_boundary,
            0,
            Some(&boundary),
            CastUndoAction::Casting,
        )
        .expect("recorded");

        CastStartFlow {
            boundary_lists: boundary.from_action_boundary,
            reversal: now.spell_cast_reversal.clone().expect("descriptor kept"),
            expected: direct(&cast_start, &now),
            x,
            y,
        }
    }

    // CR 734.1 + CR 104.4b: the cast-start boundary keeps both inverses, so a
    // printing concealed before the cast start folds out of both lists and the
    // comparison list never holds a printing.
    #[test]
    fn cast_start_boundary_records_both_lists_in_lockstep() {
        let a = cast_start_flow("SAAA");
        let b = cast_start_flow("SBBB");

        // Reach: the boundary holds Y's concealment in the restoration list only.
        assert!(holds_printing_of(&a.boundary_lists.restoration, a.y));
        let boundary_comparison = a
            .boundary_lists
            .comparison
            .as_deref()
            .expect("a fresh boundary keeps a comparison list");
        assert!(!boundary_comparison.is_empty(), "the life edit is retained");
        assert!(!holds_any_printing(boundary_comparison));

        // Both final lists are the direct diffs of the cast start against now.
        assert_eq!(a.reversal.undo, a.expected.restoration);
        assert_eq!(a.reversal.comparison_undo, a.expected.comparison);
        let comparison = a.reversal.comparison_undo.as_deref().expect("comparison");
        assert!(holds_edit(
            comparison,
            &["players".into(), "0".into(), "life".into()]
        ));
        assert!(!holds_any_printing(comparison));

        // The concealment before the cast start is folded away; the cost's own is kept.
        assert!(!holds_printing_of(&a.reversal.undo, a.y));
        assert!(holds_edit(&a.reversal.undo, &object_field(a.x, "printing")));
        assert!(holds_edit(
            &a.reversal.undo,
            &object_field(a.x, "base_printing")
        ));

        // The printing-only twin has an equal comparison list and a restoration
        // list that differs by exactly X's two printing edits.
        assert_eq!(a.reversal.comparison_undo, b.reversal.comparison_undo);
        assert_ne!(a.reversal.undo, b.reversal.undo);
        assert_eq!(
            without_printing_of(&a.reversal.undo, a.x),
            without_printing_of(&b.reversal.undo, b.x)
        );
        assert_eq!(a.reversal.undo.len() - 2, {
            without_printing_of(&a.reversal.undo, a.x).len()
        });
    }

    // CR 734.1 + CR 104.4b: composing the prior inverse into the next action's
    // boundary gives the same lists, in both forms, as one direct diff.
    #[test]
    fn folded_inverse_equals_the_direct_inverse_in_both_forms() {
        let (pre, x, _y) = board("SAAA");
        let mut s1 = pre.clone();
        s1.players[0].life -= 2;
        conceal(&mut s1, x);
        with_descriptor(&mut s1, x, Some(Vec::new()));
        record_spell_cast_undo(&mut s1, &pre, 0, None, CastUndoAction::Casting)
            .expect("first action recorded");
        let first = s1.spell_cast_reversal.clone().expect("descriptor");
        assert!(holds_printing_of(&first.undo, x), "reach: s1 concealed X");

        let mut s2 = s1.clone();
        s2.players[1].life -= 2;
        record_spell_cast_undo(&mut s2, &s1, 0, None, CastUndoAction::Casting)
            .expect("second action recorded");
        let folded = s2.spell_cast_reversal.clone().expect("descriptor");

        let expected = direct(&pre, &s2);
        assert_eq!(folded.undo, expected.restoration);
        assert_eq!(folded.comparison_undo, expected.comparison);
        assert_ne!(folded.undo, first.undo, "reach: the fold rewrote the list");
        assert!(holds_printing_of(&folded.undo, x));
        let comparison = folded.comparison_undo.as_deref().expect("comparison");
        assert!(!holds_any_printing(comparison));
    }

    // CR 734.1: a descriptor saved before the comparison list existed gains none
    // through any composition step.
    #[test]
    fn a_legacy_descriptor_gains_no_comparison_list() {
        let (before, x, _y) = board("SAAA");
        let mut state = before.clone();
        state.players[0].life -= 2;
        with_descriptor(&mut state, x, None);
        record_spell_cast_undo(&mut state, &before, 0, None, CastUndoAction::Casting)
            .expect("recorded");
        let reversal = state.spell_cast_reversal.clone().expect("descriptor");
        assert!(
            !reversal.undo.is_empty(),
            "reach: the restoration list was rewritten"
        );
        assert_eq!(reversal.comparison_undo, None);

        let mut values = captures(&state);
        assert!(
            values.rules.is_some(),
            "reach: a projected capture has a rules form"
        );
        values.undo(&[], None).expect("applies");
        assert!(values.rules.is_none());

        let full = captures(&state);
        let legacy = CastUndoValues::capture(&state, ComparisonIdentity::Legacy).expect("capture");
        assert!(legacy.rules.is_none());
        assert_eq!(CastUndoLists::between(&full, &legacy).comparison, None);
        assert_eq!(CastUndoLists::between(&legacy, &full).comparison, None);
        assert_eq!(CastUndoLists::between(&legacy, &legacy).comparison, None);
        assert_eq!(
            CastUndoLists::between(&full, &full).comparison,
            Some(Vec::new())
        );
    }

    fn zone_change_record(state: &GameState, id: ObjectId, tag: &str) -> ZoneChangeRecord {
        let mut object = state.objects.get(&id).expect("object exists").clone();
        object.printing = DisplayOnly::new(Some(printing(tag)));
        object.snapshot_for_zone_change(id, Some(Zone::Battlefield), Zone::Graveyard)
    }

    fn with_records(base: &GameState, records: &[&ZoneChangeRecord]) -> GameState {
        let mut state = base.clone();
        state.zone_changes_this_turn = records.iter().map(|record| (*record).clone()).collect();
        state
    }

    /// Both lists, applied to their own after-capture, reproduce their before-capture.
    fn assert_each_list_is_exact(before: &GameState, after: &GameState) -> CastUndoLists {
        let lists = direct(before, after);
        let mut restored = captures(after);
        restored
            .undo(&lists.restoration, lists.comparison.as_deref())
            .expect("applies");
        let expected = captures(before);
        assert_eq!(restored.exact, expected.exact);
        assert_eq!(restored.rules, expected.rules);
        lists
    }

    // CR 734.1 + CR 104.4b: two records that are equal as rules data but differ in
    // a display-only printing give each form its own splice position, and each list
    // is exact in its own representation.
    #[test]
    fn projected_equal_array_elements_keep_each_list_exact() {
        let (base, x, _y) = board("SAAA");
        let r1 = zone_change_record(&base, x, "S1");
        let r2 = zone_change_record(&base, x, "S2");
        assert!(r1 == r2, "reach: the records are equality-transparent");
        assert_ne!(
            serde_json::to_value(&r1).expect("record serializes"),
            serde_json::to_value(&r2).expect("record serializes"),
            "reach: their exact JSON differs"
        );

        // Removal: [R1, R2] -> [R2].
        let removal = assert_each_list_is_exact(
            &with_records(&base, &[&r1, &r2]),
            &with_records(&base, &[&r2]),
        );
        assert_eq!(spliced_at(&removal.restoration), 0);
        assert_eq!(
            spliced_at(removal.comparison.as_deref().expect("comparison")),
            1
        );

        // Insertion: [R2] -> [R1, R2].
        let insertion = assert_each_list_is_exact(
            &with_records(&base, &[&r2]),
            &with_records(&base, &[&r1, &r2]),
        );
        assert_eq!(spliced_at(&insertion.restoration), 0);
        assert_eq!(
            spliced_at(insertion.comparison.as_deref().expect("comparison")),
            1
        );

        // The removal twin: same splice index, other payload; equal comparison list.
        let twin = assert_each_list_is_exact(
            &with_records(&base, &[&r2, &r1]),
            &with_records(&base, &[&r1]),
        );
        assert_eq!(spliced_at(&twin.restoration), 0);
        assert_ne!(twin.restoration, removal.restoration);
        assert_eq!(twin.comparison, removal.comparison);

        // A rules difference (the record's name) separates the comparison list.
        let mut renamed = r1.clone();
        renamed.name = "Another name".into();
        let rules_twin = assert_each_list_is_exact(
            &with_records(&base, &[&renamed, &r2]),
            &with_records(&base, &[&r2]),
        );
        assert_ne!(rules_twin.comparison, removal.comparison);
    }

    /// CR 602.5b: one more activation of a plain mana ability is no difference between two
    /// boards; of an ability limited to a number of activations, it is.
    #[test]
    fn boards_differ_by_an_activation_count_only_where_it_limits() {
        let limited = |name: &str, oracle: &str, printed: &[ActivationRestriction]| {
            let mut scenario = crate::game::scenario::GameScenario::new();
            let source = scenario
                .add_creature_from_oracle(PlayerId(0), name, 1, 1, oracle)
                .id();
            let before = scenario.build().state().clone();
            let ability = &before.objects[&source].abilities[0];
            assert!(mana_abilities::is_mana_ability(ability), "{name}");
            assert_eq!(ability.activation_restrictions, printed, "{name}");
            let key = restrictions::ability_usage_key(&before, source, 0).expect("its key");
            let mut after = before.clone();
            after.activated_abilities_this_turn.insert(key.clone(), 1);
            after.activated_abilities_this_game.insert(key, 1);
            !boards_differ_only_in_records(&before, &after)
        };
        assert!(!limited("Llanowar Elves", "{T}: Add {G}.", &[]));
        assert!(limited(
            "Wall of Roots",
            "Defender\nPut a -0/-1 counter on this creature: Add {G}. Activate only once each turn.",
            &[ActivationRestriction::OnlyOnceEachTurn],
        ));
        assert!(limited(
            "Loot, the Pathfinder",
            "Double strike, vigilance, haste\n\
             Exhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\n\
             Exhaust — {U}, {T}: Draw three cards.\n\
             Exhaust — {R}, {T}: Loot deals 3 damage to any target.",
            &[ActivationRestriction::OnlyOnce],
        ));
        assert!(limited(
            "Manaforge Cinder",
            "{1}: Add {B} or {R}. Activate no more than three times each turn.",
            &[ActivationRestriction::MaxTimesEachTurn { count: 3 }],
        ));
    }

    /// An inverse edit restoring `id`'s untapped status.
    fn untap_edit(id: ObjectId) -> SpellCastUndo {
        SpellCastUndo::Value {
            path: vec![OBJECTS_KEY.into(), id.0.to_string(), "tapped".into()],
            before: Some(serde_json::json!(false)),
        }
    }

    /// True when an edit addresses the object `id`.
    fn names_object(edits: &[SpellCastUndo], id: ObjectId) -> bool {
        let key = id.0.to_string();
        edits.iter().any(|edit| {
            matches!(edit.path(), [member, named, ..] if member == OBJECTS_KEY && *named == key)
        })
    }

    /// Objects the step wrote, plus shared objects a folded edit names, are
    /// serialized; a shared object nothing names is not.
    #[test]
    fn changed_members_name_objects_a_folded_edit_addresses() {
        let (before, ids) = state_with_objects(&[(PlayerId(0), Zone::Battlefield); 3]);
        let (written, folded, untouched) = (ids[0], ids[1], ids[2]);
        let mut after = before.clone();
        after
            .objects
            .get_mut(&written)
            .expect("fixture object")
            .tapped = true;
        assert!(before.objects.shares_object_with(&after.objects, folded));
        assert!(before.objects.shares_object_with(&after.objects, untouched));

        let members = CastUndoMembers::changed(&before, &after, &[untap_edit(folded)]);

        assert_eq!(
            members.objects,
            CastUndoObjects::Only(BTreeSet::from([written, folded]))
        );
        assert_eq!(members.fate(OBJECTS_KEY), EntryFate::Omitted);
        assert_eq!(members.fate(REVERSAL_KEY), EntryFate::Omitted);
        assert_eq!(members.fate("players"), EntryFate::Kept);
    }

    /// CR 734.1: a folded edit that addresses a journal item lowers that list's
    /// window to it, so the windowed edits equal the complete ones.
    #[test]
    fn changed_members_window_the_journal_below_a_folded_edit() {
        let mut before = GameState::new_two_player(1);
        for _ in 0..4 {
            before.resolved_rules_journal.begin_proposal().unwrap();
        }
        let mut after = before.clone();
        after.resolved_rules_journal.begin_proposal().unwrap();
        let entries = before.resolved_rules_journal.entries().len();
        let nodes = before.resolved_rules_journal.nodes().len();
        let inserted = serde_json::to_value(&before.resolved_rules_journal.entries()[0])
            .expect("an entry serializes");
        let splice = SpellCastUndo::Splice {
            path: vec![JOURNAL_KEY.into(), "entries".into()],
            index: 2,
            remove: 0,
            insert: vec![inserted],
        };
        let node_write = SpellCastUndo::Value {
            path: vec![
                JOURNAL_KEY.into(),
                "nodes".into(),
                "1".into(),
                "journal_ordinals".into(),
            ],
            before: Some(serde_json::json!([])),
        };

        for (folded, bounds) in [(splice, (2, nodes)), (node_write, (entries, 1))] {
            let folded = [folded];
            let members = CastUndoMembers::changed(&before, &after, &folded);
            let windowed = cast_undo_edits(&before, &after, &folded, |side| {
                cast_undo_projected_value(side, &members, CastUndoForm::Exact)
            })
            .expect("the windowed edits build");
            let complete = cast_undo_edits(&before, &after, &folded, |side| {
                cast_undo_value(side, CastUndoForm::Exact)
            })
            .expect("the complete edits build");
            assert_eq!(windowed, complete);
            assert_eq!(members.fate(JOURNAL_KEY), EntryFate::Omitted);
            assert_eq!(
                (members.journal_entries_from, members.journal_nodes_from),
                bounds
            );
        }
    }

    /// CR 734.1: a journal item changed below both states' lengths starts its
    /// list's window, so the windowed edits equal the complete ones.
    #[test]
    fn changed_members_window_the_journal_at_an_item_changed_in_place() {
        use crate::types::identifiers::TrackedSetId;
        use crate::types::resolved_commands::{
            ResolvedLedgerEdit, ResolvedLedgerEditCommand, TrackedSetRow,
        };

        let mut before = GameState::new_two_player(1);
        let nodes: Vec<_> = (0..4)
            .map(|_| before.resolved_rules_journal.begin_proposal().unwrap())
            .collect();
        // An action-retained command under `cause`.
        let tracked_set = |cause| ResolvedLedgerEditCommand {
            edit: ResolvedLedgerEdit::TrackedSet {
                set: TrackedSetId(1),
                expected_old: Box::default(),
                resulting: Box::new(TrackedSetRow {
                    members: Some(Vec::new()),
                    ..TrackedSetRow::default()
                }),
            },
            cause,
        };

        // (a) A command recorded under node 1 grows that node in place.
        let mut grown = before.clone();
        grown
            .resolved_rules_journal
            .record_ledger_edit(tracked_set(nodes[1]))
            .unwrap();

        // (b) Retiring the command at entry 4 moves the proposal after it down
        // to index 4, below both lengths.
        let mut recorded = before.clone();
        recorded
            .resolved_rules_journal
            .record_ledger_edit(tracked_set(nodes[3]))
            .unwrap();
        recorded.resolved_rules_journal.begin_proposal().unwrap();
        let mut retired = recorded.clone();
        retired.resolved_rules_journal.retire_action_scoped_since(4);
        assert_eq!(
            (
                recorded.resolved_rules_journal.entries().len(),
                retired.resolved_rules_journal.entries().len()
            ),
            (6, 5),
            "reach: the retirement drops one entry and keeps the one after it"
        );

        for (leg, before, after, bounds) in [
            ("node grown in place", &before, &grown, (4, 1)),
            ("entries moved down", &recorded, &retired, (4, 3)),
        ] {
            let members = CastUndoMembers::changed(before, after, &[]);
            let windowed = cast_undo_edits(before, after, &[], |side| {
                cast_undo_projected_value(side, &members, CastUndoForm::Exact)
            })
            .expect("the windowed edits build");
            let complete = cast_undo_edits(before, after, &[], |side| {
                cast_undo_value(side, CastUndoForm::Exact)
            })
            .expect("the complete edits build");
            assert_eq!(windowed, complete, "{leg}");
            assert_eq!(members.fate(JOURNAL_KEY), EntryFate::Omitted);
            assert_eq!(
                (members.journal_entries_from, members.journal_nodes_from),
                bounds,
                "{leg}"
            );
        }
    }

    /// The window at zero mirrors the journal's serialized wire in both forms.
    #[test]
    fn journal_window_at_zero_serializes_as_the_journal() {
        let mut state = GameState::new_two_player(1);
        for _ in 0..2 {
            state.resolved_rules_journal.begin_proposal().unwrap();
        }
        let journal = &state.resolved_rules_journal;
        let window = JournalWindow {
            journal,
            entries_from: 0,
            nodes_from: 0,
        };
        for form in [CastUndoForm::Exact, CastUndoForm::Rules] {
            assert_eq!(
                form.to_value(&window).expect("the window serializes"),
                form.to_value(journal).expect("the journal serializes")
            );
        }
    }

    /// A folded edit that addresses the whole store, or a key that names no
    /// object, makes every object part of the value.
    #[test]
    fn changed_members_fall_back_to_every_object_for_an_unresolvable_objects_path() {
        let (before, ids) = state_with_objects(&[(PlayerId(0), Zone::Battlefield); 2]);
        let after = before.clone();
        let whole_store = SpellCastUndo::Value {
            path: vec![OBJECTS_KEY.into()],
            before: Some(serde_json::json!({})),
        };
        let not_an_id = SpellCastUndo::Value {
            path: vec![OBJECTS_KEY.into(), "not-an-id".into(), "x".into()],
            before: None,
        };
        assert_eq!(
            CastUndoMembers::changed(&before, &after, &[]).objects,
            CastUndoObjects::Only(BTreeSet::new())
        );

        let whole = CastUndoMembers::changed(&before, &after, &[whole_store]);
        let unnamed = CastUndoMembers::changed(&before, &after, &[not_an_id, untap_edit(ids[0])]);

        assert_eq!(whole.objects, CastUndoObjects::All);
        assert_eq!(unnamed.objects, CastUndoObjects::All);
        assert_eq!(whole.fate(OBJECTS_KEY), EntryFate::Kept);
    }

    /// Deck pools are left out only while both states share their storage and
    /// no folded edit addresses them; equal content is not enough.
    #[test]
    fn changed_members_serialize_deck_pools_only_when_written_or_folded() {
        let mut before = GameState::new_two_player(42);
        before.deck_pools = vec![
            PlayerDeckPool {
                player: PlayerId(0),
                ..Default::default()
            },
            PlayerDeckPool {
                player: PlayerId(1),
                ..Default::default()
            },
        ];
        let shared = before.clone();
        let mut written = before.clone();
        Arc::make_mut(&mut written.deck_pools[1].current_main);
        assert_eq!(written.deck_pools, before.deck_pools);
        let mut fewer = before.clone();
        fewer.deck_pools.pop();
        let pool_edit = SpellCastUndo::Value {
            path: vec![DECK_POOLS_KEY.into(), "0".into(), "player".into()],
            before: Some(serde_json::json!(0)),
        };

        assert_eq!(
            CastUndoMembers::changed(&before, &shared, &[]).fate(DECK_POOLS_KEY),
            EntryFate::Omitted
        );
        assert_eq!(
            CastUndoMembers::changed(&before, &written, &[]).fate(DECK_POOLS_KEY),
            EntryFate::Kept
        );
        assert_eq!(
            CastUndoMembers::changed(&before, &fewer, &[]).fate(DECK_POOLS_KEY),
            EntryFate::Kept
        );
        assert_eq!(
            CastUndoMembers::changed(&before, &shared, &[pool_edit]).fate(DECK_POOLS_KEY),
            EntryFate::Kept
        );
    }

    /// CR 734.1: a member both states hold in the same storage is omitted; one
    /// written since, or named by a folded edit, is kept. The changed-member
    /// edits equal the complete ones in each case.
    #[test]
    fn changed_members_omit_storage_shared_members_unless_written_or_folded() {
        const ZONE_CHANGES: &str = "zone_changes_this_turn";
        let (mut before, ids) = state_with_objects(&[(PlayerId(0), Zone::Battlefield); 2]);
        let record = zone_change_record(&before, ids[0], "SZZZ");
        before.zone_changes_this_turn.push_back(record.clone());
        before.resolved_rules_journal.begin_proposal().unwrap();
        let shared = before.clone();
        let mut written = before.clone();
        written.zone_changes_this_turn.push_back(record);
        let fold = SpellCastUndo::Value {
            path: vec![ZONE_CHANGES.into()],
            before: Some(serde_json::json!([])),
        };
        let edits_equal_complete = |after: &GameState, folded: &[SpellCastUndo]| {
            let members = CastUndoMembers::changed(&before, after, folded);
            let changed = cast_undo_edits(&before, after, folded, |side| {
                cast_undo_projected_value(side, &members, CastUndoForm::Exact)
            })
            .expect("the changed-member edits build");
            let complete = cast_undo_edits(&before, after, folded, |side| {
                cast_undo_value(side, CastUndoForm::Exact)
            })
            .expect("the complete edits build");
            assert_eq!(changed, complete);
            (members, complete)
        };
        let names_zone_changes = |edits: &[SpellCastUndo]| {
            edits
                .iter()
                .any(|edit| matches!(edit.path(), [member, ..] if member == ZONE_CHANGES))
        };

        let (unchanged, unchanged_edits) = edits_equal_complete(&shared, &[]);
        assert_eq!(unchanged.fate(ZONE_CHANGES), EntryFate::Omitted);
        assert_eq!(unchanged.fate(JOURNAL_KEY), EntryFate::Omitted);
        assert!(unchanged_edits.is_empty());

        let (after_write, write_edits) = edits_equal_complete(&written, &[]);
        assert_eq!(after_write.fate(ZONE_CHANGES), EntryFate::Kept);
        assert_eq!(after_write.fate(JOURNAL_KEY), EntryFate::Omitted);
        assert!(
            names_zone_changes(&write_edits),
            "reach-guard: the write is recorded"
        );

        let (after_fold, fold_edits) = edits_equal_complete(&shared, &[fold]);
        assert_eq!(after_fold.fate(ZONE_CHANGES), EntryFate::Kept);
        assert!(
            names_zone_changes(&fold_edits),
            "reach-guard: the folded edit is undone"
        );
    }

    /// The projection keeps every kept top-level entry exactly as
    /// `serde_json::to_value` serializes it, flattened members included, and
    /// leaves out exactly the omitted ones.
    #[test]
    fn a_complete_projection_matches_the_complete_cast_undo_value() {
        let (mut state, ids) = state_with_objects(&[
            (PlayerId(0), Zone::Battlefield),
            (PlayerId(1), Zone::Hand),
            (PlayerId(0), Zone::Graveyard),
        ]);
        state.product_knowledge_state.library_epochs.push(3);
        state.deck_pools = vec![PlayerDeckPool {
            player: PlayerId(0),
            ..Default::default()
        }];
        state.spell_cast_reversal = Some(Arc::new(SpellCastReversal {
            object_id: ids[0],
            player: PlayerId(0),
            journal_start: 0,
            undo: vec![untap_edit(ids[0])],
            comparison_undo: Some(Vec::new()),
            cost_mutations: true,
            library_undo_forbidden: false,
            payment: None,
            undoes_every_payment: true,
        }));
        let complete =
            cast_undo_value(&state, CastUndoForm::Exact).expect("the complete value builds");
        assert!(serde_json::to_value(&state)
            .expect("the state serializes")
            .get(REVERSAL_KEY)
            .is_some());
        assert!(complete.get(REVERSAL_KEY).is_none());
        assert!(complete.get("library_knowledge_epochs").is_some());
        assert_eq!(
            complete[OBJECTS_KEY].as_object().map(serde_json::Map::len),
            Some(3)
        );
        assert_eq!(complete[DECK_POOLS_KEY].as_array().map(Vec::len), Some(1));

        let every_member = CastUndoMembers {
            objects: CastUndoObjects::All,
            journal_entries_from: 0,
            journal_nodes_from: 0,
            shared: BTreeSet::new(),
        };
        assert_eq!(
            cast_undo_projected_value(&state, &every_member, CastUndoForm::Exact)
                .expect("the projection builds"),
            complete
        );

        let kept = ids[1].0.to_string();
        let changed_members = CastUndoMembers {
            objects: CastUndoObjects::Only(BTreeSet::from([ids[1]])),
            journal_entries_from: 0,
            journal_nodes_from: 0,
            shared: BTreeSet::from([DECK_POOLS_KEY]),
        };
        let mut expected = complete.clone();
        let fields = expected.as_object_mut().expect("the value is an object");
        fields.remove(DECK_POOLS_KEY);
        fields
            .get_mut(OBJECTS_KEY)
            .and_then(serde_json::Value::as_object_mut)
            .expect("the value holds objects")
            .retain(|key, _| *key == kept);
        assert_eq!(
            cast_undo_projected_value(&state, &changed_members, CastUndoForm::Exact)
                .expect("the projection builds"),
            expected
        );
    }

    /// CR 734.1: an object an earlier step wrote is shared by this step's
    /// boundary and result, yet its folded inverse must survive. The
    /// changed-member edits equal the complete ones; identity alone does not.
    #[test]
    fn changed_member_edits_equal_complete_edits_with_a_folded_shared_object() {
        let (start, ids) = state_with_objects(&[(PlayerId(0), Zone::Battlefield); 3]);
        let (paid, written) = (ids[0], ids[1]);
        let mut boundary = start.clone();
        boundary
            .objects
            .get_mut(&paid)
            .expect("fixture object")
            .tapped = true;
        let folded = cast_undo_edits(&start, &boundary, &[], |side| {
            cast_undo_value(side, CastUndoForm::Exact)
        })
        .expect("the earlier step records");
        assert!(names_object(&folded, paid));
        let mut after = boundary.clone();
        after
            .objects
            .get_mut(&written)
            .expect("fixture object")
            .tapped = true;
        assert!(boundary.objects.shares_object_with(&after.objects, paid));

        let members = CastUndoMembers::changed(&boundary, &after, &folded);
        let changed = cast_undo_edits(&boundary, &after, &folded, |side| {
            cast_undo_projected_value(side, &members, CastUndoForm::Exact)
        })
        .expect("the changed-member edits build");
        let complete = cast_undo_edits(&boundary, &after, &folded, |side| {
            cast_undo_value(side, CastUndoForm::Exact)
        })
        .expect("the complete edits build");

        assert_eq!(changed, complete);
        assert!(names_object(&complete, paid));
        assert!(names_object(&changed, paid));
        assert!(names_object(&complete, written));

        let identity_only = CastUndoMembers {
            objects: CastUndoObjects::Only(boundary.objects.unshared_ids(&after.objects)),
            journal_entries_from: 0,
            journal_nodes_from: 0,
            shared: storage_shared_members(&boundary, &after),
        };
        let without_fold = cast_undo_edits(&boundary, &after, &folded, |side| {
            cast_undo_projected_value(side, &identity_only, CastUndoForm::Exact)
        });
        assert_ne!(without_fold.ok(), Some(complete));
    }

    /// CR 734.1: a step that removes one object and adds another, after an
    /// earlier step's folded edit named an object absent from both sides of
    /// it. This reaches the one-sided arms of `ObjectMap::unshared_ids` and
    /// `ObjectMap::restricted_to`'s skip of absent ids together, and the
    /// changed-member edits still equal the complete ones.
    #[test]
    fn changed_member_edits_equal_complete_edits_across_added_and_removed_objects() {
        let (start, ids) = state_with_objects(&[(PlayerId(0), Zone::Battlefield); 3]);
        let (gone_earlier, removed, kept) = (ids[0], ids[1], ids[2]);
        let mut boundary = start.clone();
        boundary
            .objects
            .remove(&gone_earlier)
            .expect("fixture object");
        let folded = cast_undo_edits(&start, &boundary, &[], |side| {
            cast_undo_value(side, CastUndoForm::Exact)
        })
        .expect("the earlier step records");
        assert!(
            names_object(&folded, gone_earlier),
            "reach-guard: the fold names an object neither side of the next step holds"
        );

        let mut after = boundary.clone();
        let mut moved = after.objects.remove(&removed).expect("fixture object");
        let added = ObjectId(ids.iter().map(|id| id.0).max().expect("fixture ids") + 1);
        moved.id = added;
        after.objects.insert(added, moved);

        let members = CastUndoMembers::changed(&boundary, &after, &folded);
        let changed = cast_undo_edits(&boundary, &after, &folded, |side| {
            cast_undo_projected_value(side, &members, CastUndoForm::Exact)
        })
        .expect("the changed-member edits build");
        let complete = cast_undo_edits(&boundary, &after, &folded, |side| {
            cast_undo_value(side, CastUndoForm::Exact)
        })
        .expect("the complete edits build");

        assert_eq!(changed, complete);
        assert!(
            names_object(&complete, removed),
            "reach-guard: the removal is recorded"
        );
        assert!(
            names_object(&complete, added),
            "reach-guard: the addition is recorded"
        );
        assert!(!names_object(&complete, kept));
    }
}
