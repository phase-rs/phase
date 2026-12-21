//! The repetition comparator: which `GameState` fields differ between two states.
//!
//! Two values are equal when their `Debug` renderings agree, with each map or set's entries
//! unordered: a field compares by [`position_eq`] when the census walk calls its type closure
//! clean, and by [`rendered_eq`] otherwise. A field
//! outside the comparison is bound `_` below with the rule that makes it no part of the
//! position. Both sides are clones (analysis mutates no live state), brought to the same derived
//! state first by [`recompute_derived`] and the action-boundary clears.
//!
//! A repetition's delta is the journal slice it appended ([`slice_between`]).

use crate::game::object_reads::Reader;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Debug};
use std::rc::Rc;
use std::sync::Arc;

use crate::analysis::decision_template::{DecisionGroupKey, DecisionTemplate, PinnedDecision};
use crate::analysis::resource::{
    bound_comparators, functioning_comparators, AnnouncedLead, ChargeBound, FunctioningComparator,
    ObjectGrowthVerdict, PeriodicDelta, RecurrenceCover, ResourceVector, SegmentLegs,
};
use crate::game::combat::{
    AttackTarget, AttackerInfo, BlockHistoryPair, CombatParticipation, DamageAssignment,
    DamageTarget,
};
use crate::game::functioning_abilities::active_trigger_definitions;
use crate::game::game_object::{
    AttachTarget, ExileSupplier, GameObject, LinkedAbilitySource, PairedExileSupplier,
};
use crate::game::mana_sources::ManaSourceOption;
use crate::game::period_batch::{
    apply_slice_observing, apply_slice_settling, BatchRefusal, Settles,
};
use crate::game::period_confirm::Label as PromptLabel;
use crate::game::triggers::{
    source_context_for_definition, trigger_source_context_for_latch,
    ConsumedTriggerEventOccurrence, PendingTrigger, PendingTriggerContext,
};
use crate::game::{filter, layers, lethal_damage, quantity};
use crate::types::ability::{
    ActivatedAbilityGrant, BattlefieldArrival, CharacteristicSetRef, Comparator,
    CopyEffectInstanceRef, CostPaidObjectRecord, CostPaidObjectSnapshot, Effect,
    ForwardedResultContext, GameRestriction, GrantedActivationManaSpending,
    GrantedActivationPaymentSnapshot, KeywordAction, NotedManaPayment, PendingForwardedZoneResult,
    QuantityExpr, ReplacementDefinition, ResolvedAbility, ResolvedCoinBranches, RestrictionScope,
    SpellContext, TargetFilter, TargetRef, ThisWayCause, TriggerDefinition, TriggerDefinitionRef,
};
use crate::types::actions::GameAction;
use crate::types::counter::CounterType;
use crate::types::events::{GameEvent, LifeProjection, PlayerActionKind, ReportedLife, Targeter};
use crate::types::game_state::{
    AbilityActivationRecord, AbilityUsageKey, ActivationTargetFact, AssignedCombatDamage,
    AssignedDamageRecipient, AttachmentSnapshot, AttackDeclarationRecord, BattlefieldEntryRecord,
    CastOccurrence, CyclingOccurrence, DamageRecord, DelayedTrigger, LKISnapshot, LinkedExileLki,
    LinkedExileSnapshot, ManaSpentSourceSnapshot, MayTriggerOrigin, SpellAnnouncement,
    SpellCastRecord, StackEntry, StackEntryKind, TrackedMemberOrigin, TransientContinuousEffect,
    TriggerSourceContext, YieldTarget, ZoneChangeCombatStatus, ZoneChangeRecord,
};
use crate::types::game_state::{
    CostResume, DamageOption, DamageRow, DistributionScope, ExploreCompletion, GameRng, GameState,
    InsertedPhaseResume, ManaAbilityResume, ManaChoiceContext, MayTriggerAutoChoiceKey,
    PendingCast, PendingCounterPostAction, PendingManaAbility, PendingTriggerSummary,
    ReplacementCandidateSummary, ResolvingTriggerContext, TargetSelectionProgress,
    TargetSelectionSlot, WaitingFor,
};
use crate::types::identifiers::{
    DelayedInstallIdentity, DelayedTriggerOrigin, ObjectId, ObjectIdentityBinding,
    ObjectIncarnationRef, TrackedSetId, TriggerFiring,
};
use crate::types::keywords::Keyword;
use crate::types::mana::{
    ManaPipId, ManaPool, ManaSourceSelection, ManaUnit, TapsForManaSelection,
};
use crate::types::object_map::ObjectMap;
use crate::types::player::{Player, PlayerCounterKind, PlayerId};
use crate::types::replacements::ReplacementEvent;
use crate::types::resolution::{
    CapturedDeclarationPayload, OptionalEffectFrame, ParkedOpponentMayPoll, PendingDieRoll,
    PendingProliferateActions, ResolutionFrame,
};
use crate::types::resolved_commands::{
    CastStamp, DrawnResult, ManaPaymentRecipient, ObjectProvenanceEdit, PoolUnitEdit,
    PositionalWithdrawal, ProducedManaUnit, ResolvedAttachmentCommand, ResolvedCausedEdit,
    ResolvedCombatMembershipCommand, ResolvedCombatMembershipEdit, ResolvedCommandJournalEntry,
    ResolvedCommandOrdinal, ResolvedContinuousEffectCommand, ResolvedContinuousEffectEdit,
    ResolvedContinuousEffectRetirementCommand, ResolvedControllerOverrideCommand,
    ResolvedCopyCreationCommand, ResolvedDelayedTriggerCommand, ResolvedFrameTransition,
    ResolvedFrameTransitionCommand, ResolvedInformationCommand, ResolvedInformationLifetime,
    ResolvedKeyEdit, ResolvedLedgerEdit, ResolvedLedgerEditCommand,
    ResolvedLibraryArrangementCommand, ResolvedLibraryShuffleCommand, ResolvedLoopDecisionCounter,
    ResolvedManaInsertCommand, ResolvedManaPoolEditCommand, ResolvedManaSpendCommand,
    ResolvedManaSpentUnit, ResolvedObjectCeaseCommand, ResolvedObjectCounterCommand,
    ResolvedObjectCounterEdit, ResolvedObjectEdit, ResolvedObjectEditCommand,
    ResolvedObjectProvenanceCommand, ResolvedObjectTransformCommand, ResolvedPlayerEdit,
    ResolvedPlayerEditCommand, ResolvedPlayerLeaveCommand, ResolvedPoolUnitEdit,
    ResolvedPromptTransition, ResolvedPromptTransitionCommand, ResolvedRandomDrawCommand,
    ResolvedRowEdit, ResolvedRowRewrite, ResolvedRulesCommand, ResolvedRulesJournal,
    ResolvedStackEntryEditCommand, ResolvedStackEntryFinalizeCommand, ResolvedStackPushCommand,
    ResolvedStackRemovalCommand, ResolvedTokenCreationCommand, ResolvedTriggerCollection,
    ResolvedTriggerCollectionCommand, ResolvedTriggerLedgerEdit, ResolvedTurnTally,
    ResolvedUncommittedTriggerRemovalCommand, ResolvedZoneChangeCommand, ResolvedZoneRecordCommand,
    ResolvedZoneRecordEdit, RetainedStickerTimestamp, RulesExecutionNodeKind,
    RulesExecutionNodeRef, SettlementNode, SettlementNodeOrdinal, SpentManaUnit, TrackedSetRow,
    TriggerQueueWithdrawal,
};
use crate::types::zones::Zone;

/// One differing field. `sub` names the differing field of an `objects` or `players` entry,
/// collapsed over which entry it was.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RepetitionField {
    pub field: &'static str,
    pub sub: Option<String>,
}

impl fmt::Display for RepetitionField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.sub {
            Some(sub) => write!(f, "{}.*.{sub}", self.field),
            None => f.write_str(self.field),
        }
    }
}

/// How the census walk reads a type whose `PartialEq` or `Debug` is hand-written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionRead {
    /// Under `RenderingStrict` its `PartialEq` compares exactly what its `Debug` writes, so the
    /// walk descends into its fields.
    Fieldwise,
    /// As `Fieldwise`, through the named types instead of its private fields.
    Through(&'static [&'static str]),
    /// Its equality and rendering agree whatever it holds.
    Opaque,
    /// No `PositionEq` operand reaches it; the walk taints it when reached.
    Unread,
}

/// Member types the strict `CombatState` comparison actually reads, in first-use
/// order: every compared field's leaf types except the transient pre-payment
/// board, which both `PartialEq` and `Debug` skip. Shared by both censuses so
/// the two classifications cannot disagree about the comparison surface.
const COMBAT_STATE_THROUGH: &[&str] = &[
    "AttackerInfo",
    "ObjectId",
    "ObjectIncarnationRef",
    "AttackedPermanentKinds",
    "PlayerId",
    "GameEvent",
    "BlockHistoryPair",
    "RemovedAttackerDefender",
    "DamageAssignment",
];

/// Every hand-written `Debug` impl in `crates/engine/src` and `crates/phase-ast/src`: its class,
/// and what its rendering omits with what the comparator does about each.
pub const DEBUG_CENSUS: &[(&str, PositionRead, &str)] = &[
    (
        "ManaPool",
        PositionRead::Through(&["ManaShape", "ManaPipId"]),
        "omits provenance, compared through is_verified, and next_slot, a slot allocator",
    ),
    ("ObjectMap", PositionRead::Fieldwise, "renders every entry"),
    (
        "TriggerSourceContext",
        PositionRead::Fieldwise,
        "omits printing, display data whose equality is constant, and subject_scope, matching-local",
    ),
    (
        "PreEntryBoardCache",
        PositionRead::Unread,
        "renders whether a scratch board is leased; dropped by Clone, never position",
    ),
    (
        "DisplayOnly",
        PositionRead::Opaque,
        "renders a constant; its contents are display data",
    ),
    (
        "CardDbHandle",
        PositionRead::Unread,
        "renders a face count; the card database is static reference data",
    ),
    (
        "RunFrontier",
        PositionRead::Unread,
        "renders a constant; an offer's performance memo, derived from its position",
    ),
    (
        "Effect",
        PositionRead::Fieldwise,
        "renders every field as JSON; a CounterType string and an unmaterialized trigger \
         occurrence ref could render two values alike, and no position state holds either",
    ),
    (
        "AbilityDefinition",
        PositionRead::Fieldwise,
        "renders every field as JSON, as Effect",
    ),
    (
        "StagedBatchDelivery",
        PositionRead::Fieldwise,
        "omits destruction_member_index, a derived lookup cache equality skips",
    ),
    (
        "DeferredTriggerQueue",
        PositionRead::Fieldwise,
        "omits its held stages and resume mark only while neither is set",
    ),
    (
        "ShortenAdmissionMemo",
        PositionRead::Unread,
        "renders a constant; a pre-cast Shorten verdict memo, derived from its position",
    ),
    (
        "CombatState",
        PositionRead::Through(COMBAT_STATE_THROUGH),
        "renders the compared member types; skips pre_payment_board like PartialEq",
    ),
];

/// Every hand-written `PartialEq` impl in `crates/engine/src` and `crates/phase-ast/src`, `Self`
/// and cross-type: its class, and what it skips outside `RenderingStrict`.
pub const PARTIAL_EQ_CENSUS: &[(&str, PositionRead, &str)] = &[
    ("ManaUnit", PositionRead::Fieldwise, "skips pip_id"),
    (
        "ManaPool",
        PositionRead::Through(&["ManaShape", "ManaPipId"]),
        "skips each unit's pip",
    ),
    (
        "ResolvedAbility",
        PositionRead::Fieldwise,
        "skips announced_usage_key, unaligned pins and cost-paid records past their ids",
    ),
    (
        "CombatState",
        PositionRead::Through(COMBAT_STATE_THROUGH),
        "skips the damage-step working state and the transient pre_payment_board",
    ),
    (
        "LifeTotalReading",
        PositionRead::Fieldwise,
        "skips its reading",
    ),
    (
        "DamageResultSource",
        PositionRead::Fieldwise,
        "skips its source",
    ),
    ("ExileLink", PositionRead::Fieldwise, "skips supplier"),
    (
        "LinkedExileSnapshot",
        PositionRead::Fieldwise,
        "skips supplier",
    ),
    (
        "DepartedStackSpell",
        PositionRead::Fieldwise,
        "skips what object_content_eq skips",
    ),
    (
        "TriggerSourceContext",
        PositionRead::Fieldwise,
        "skips nothing; printing and subject_scope only under the scope",
    ),
    (
        "AnswerReceipts",
        PositionRead::Opaque,
        "skips everything; compares by rendering under the scope",
    ),
    (
        "ProducedManaUnit",
        PositionRead::Fieldwise,
        "skips nothing; compares its unit's pip_id",
    ),
    (
        "SpentManaUnit",
        PositionRead::Fieldwise,
        "skips nothing; compares its unit's pip_id",
    ),
    (
        "ResolvedRulesJournal",
        PositionRead::Fieldwise,
        "skips nothing; an entry shared by pointer is equal without a walk",
    ),
    ("DisplayOnly", PositionRead::Opaque, "always equal"),
    (
        "SpellCastReversal",
        PositionRead::Unread,
        "skips undo when a comparison undo is present",
    ),
    (
        "GameState",
        PositionRead::Unread,
        "CR 104.4b's equality, looser by design",
    ),
    (
        "BatchRunKey",
        PositionRead::Unread,
        "skips source_id between same-source members",
    ),
    (
        "DeferredTriggerQueue",
        PositionRead::Fieldwise,
        "cross-type, against a Vec of deferred triggers, equal only while no stage is held; ignores the resume mark",
    ),
    ("FaceIndex", PositionRead::Unread, "test-only"),
    (
        "StagedBatchDelivery",
        PositionRead::Fieldwise,
        "skips destruction_member_index, a derived lookup cache its rendering omits",
    ),
    (
        "PreviewObjectRoot",
        PositionRead::Unread,
        "compares object-map identity; a speculative replacement-index seed, never position",
    ),
];

/// Foreign types whose `PartialEq` agrees with their `Debug` in both directions, the hashed ones
/// order-insensitively on both sides.
pub const FOREIGN_POSITION_EQ: &[&str] = &[
    "Vec",
    "VecDeque",
    "SmallVec",
    "BTreeMap",
    "BTreeSet",
    "HashMap",
    "HashSet",
    "Option",
    "Box",
    "Arc",
    "Rc",
    "Cow",
    "String",
    "str",
    "bool",
    "char",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "NonZeroU8",
    "NonZeroU16",
    "NonZeroU32",
    "NonZeroU64",
    "NonZeroUsize",
    "NonZeroI8",
    "NonZeroI16",
    "NonZeroI32",
    "NonZeroI64",
    "NonZeroIsize",
    "PhantomData",
    "Range",
    "Vector",
    "OrdMap",
    "OrdSet",
];

/// Foreign types whose `Debug` renders no contents, and where the comparator reads them instead.
pub const FOREIGN_OPAQUE_DEBUG: &[(&str, &str)] =
    &[("ChaChaXCore", "rng word position and outcome draws")];

/// The types a record or replay check compares by [`position_eq`]; the census walk requires each
/// one's closure to be clean.
pub trait PositionEq: PartialEq + Debug {}

impl PositionEq for StackEntry {}
impl PositionEq for StackEntryKind {}
impl PositionEq for RepetitionSlice {}
impl PositionEq for ResolvedCommandJournalEntry {}
impl<T: PositionEq> PositionEq for Arc<T> {}
impl<T: PositionEq> PositionEq for Vec<T> {}
impl PositionEq for SettlementNode {}
impl PositionEq for ProducedManaUnit {}
impl PositionEq for SpentManaUnit {}
impl PositionEq for ResolvedCommandOrdinal {}
impl PositionEq for PendingTriggerContext {}
impl PositionEq for DelayedTrigger {}
impl PositionEq for ZoneChangeRecord {}
impl PositionEq for LinkedExileLki {}
impl PositionEq for BattlefieldEntryRecord {}
impl PositionEq for GameObject {}
impl PositionEq for Player {}
impl PositionEq for WaitingFor {}
impl PositionEq for GameRestriction {}
impl PositionEq for ReplacementDefinition {}

/// Whether `a` and `b` render equal, decided by `PartialEq` under `RenderingStrict`.
pub fn position_eq<T: PositionEq + ?Sized>(a: &T, b: &T) -> bool {
    scoped_eq(a, b)
}

fn scoped_eq<T: PartialEq + ?Sized>(a: &T, b: &T) -> bool {
    let _strict = crate::types::mana::RenderingStrict::enter();
    a == b
}

thread_local! {
    static RENDERING: std::cell::Cell<String> = const { std::cell::Cell::new(String::new()) };
}

/// A `fmt::Write` that consumes `rest` and fails at, and after, the first chunk it does not start
/// with, so a `Debug` that ignores the error and keeps writing cannot match a later chunk.
struct Matching<'a> {
    rest: Option<&'a str>,
}

impl fmt::Write for Matching<'_> {
    fn write_str(&mut self, chunk: &str) -> fmt::Result {
        self.rest = self.rest.and_then(|rest| rest.strip_prefix(chunk));
        self.rest.map(|_| ()).ok_or(fmt::Error)
    }
}

/// Whether `a` and `b` render equal by pretty `Debug`, up to the iteration order of any map or
/// set at any depth.
pub fn rendered_eq<T: Debug>(a: &T, b: &T) -> bool {
    use std::fmt::Write as _;
    // Taken, so a call nested in a rendering gets its own buffer.
    let mut rendering = RENDERING.with(std::cell::Cell::take);
    rendering.clear();
    write!(rendering, "{a:?}").expect("a Debug implementation returned an error");
    let mut matching = Matching {
        rest: Some(&rendering),
    };
    let compact_eq = write!(matching, "{b:?}").is_ok() && matching.rest == Some("");
    RENDERING.with(|cell| cell.set(rendering));
    // Equal compact renderings are equal values; only a differing pair pays for the sort.
    compact_eq || canonical_debug(a) == canonical_debug(b)
}

/// `value`'s pretty `Debug` rendering with every map or set block's entries in sorted order.
fn canonical_debug<T: Debug>(value: &T) -> String {
    let text = format!("{value:#?}");
    let lines: Vec<&str> = text.lines().collect();
    let mut out = String::with_capacity(text.len() + 1);
    push_canonical(&lines, &mut out);
    out
}

/// Pushes `lines`, sorting the entries of each map or set block: a line ending `{` with nothing
/// or a `: ` before it (a struct's `{` follows its name), whose entries each end at a `,` line
/// one indent deeper.
fn push_canonical(lines: &[&str], out: &mut String) {
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let mut rest = lines;
    while let Some((&line, tail)) = rest.split_first() {
        out.push_str(line);
        out.push('\n');
        rest = tail;
        let opens_map = line
            .trim_start()
            .strip_suffix('{')
            .is_some_and(|head| head.is_empty() || head.ends_with(": "));
        if !opens_map {
            continue;
        }
        let depth = indent(line);
        let Some(close) = rest.iter().position(|next| indent(next) <= depth) else {
            continue;
        };
        let (body, after) = rest.split_at(close);
        let mut entries = Vec::new();
        let mut start = 0;
        for (end, entry_line) in body.iter().enumerate() {
            if indent(entry_line) == depth + 4 && entry_line.ends_with(',') {
                let mut entry = String::new();
                push_canonical(&body[start..=end], &mut entry);
                entries.push(entry);
                start = end + 1;
            }
        }
        if start == body.len() {
            entries.sort_unstable();
            entries.iter().for_each(|entry| out.push_str(entry));
        } else {
            push_canonical(body, out);
        }
        rest = after;
    }
}

/// Recomputes the state derived from the position: the layer pass (CR 613.1), then every
/// object's display projection, which `finalize_display_state` refreshes only for objects marked
/// dirty.
pub fn recompute_derived(state: &mut GameState) {
    crate::game::layers::evaluate_layers(state);
    crate::game::public_state::mark_public_state_all_dirty(state);
    crate::game::public_state::finalize_display_state(state);
}

/// Drops the action-scoped state no settle beat reads: the CR 608.2c anaphora id slots, and the
/// player-action transients and hidden-search sidecar `apply()` resets as each action starts.
pub fn clear_action_scope(state: &mut GameState) {
    crate::game::engine::clear_frame_bookkeeping(state);
    state.clear_completed_hidden_search_audiences();
}

/// Whether `a` and `b` are the same position; stops at the first differing field.
pub fn repetition_states_equal(a: &GameState, b: &GameState) -> bool {
    compare(a, b, true).is_empty()
}

/// The fields in which `a` and `b` differ, each once, in field order.
pub fn repetition_state_diff(a: &GameState, b: &GameState) -> Vec<RepetitionField> {
    compare(a, b, false)
}

/// The fields in which `a` and `b` differ, or only the first of them when `first` holds.
fn compare(a: &GameState, b: &GameState, first: bool) -> Vec<RepetitionField> {
    let mut a = a.clone();
    let mut b = b.clone();
    for state in [&mut a, &mut b] {
        recompute_derived(state);
        clear_action_scope(state);
    }
    let mut diff = Diff {
        fields: Vec::new(),
        first,
    };
    let GameState {
        turn_number,
        active_player,
        phase,
        players,
        // Display data, set only on a viewer's projection by `visibility::filter_state_for_scope`.
        card_back_seats: _,
        priority_player,
        turn_decision_controller,
        turn_decision_control_timestamp,
        active_full_turn_control,
        active_combat_phase_control,
        active_library_searches,
        active_search_decision_controls,
        objects,
        next_object_id,
        next_delayed_trigger_token,
        next_delayed_trigger_instance,
        next_resolution_cast_offer_id,
        next_damage_delivery_owner_id,
        next_attach_operation_id,
        next_logical_zone_change_group_id,
        next_pip_id,
        next_spell_announcement,
        resolved_rules_journal,
        ability_onset_record,
        active_payment_pins,
        active_rules_execution_node,
        // A recording cursor for prompt commands, cleared as each action begins.
        action_prompt_node: _,
        active_copy_token_resolution_tokens,
        active_casting_permission_index,
        active_exile_cast_route,
        active_graveyard_permission_latch,
        active_top_of_library_cast_latch,
        active_paid_resolution_offer_tail,
        active_spend_only_on_x_count,
        ingress_life_window,
        released_entry_rows,
        replacement_quantity_overflow,
        active_auto_tap_row_policy,
        battlefield,
        stack,
        stack_paid_facts,
        exile,
        command_zone,
        rng_seed,
        rng,
        combat,
        // Rewind history, not board position (likewise omitted from `PartialEq for GameState`).
        block_declaration_backup: _,
        waiting_for,
        game_end,
        next_resolve_all_consent_epoch,
        viewer_projection,
        // Serialization policy for filtered snapshots only. It never changes a game position.
        viewer_serialization: _,
        resolve_all_consent_run,
        stack_resolution_session,
        interaction_session_id,
        interaction_generation,
        next_interaction_serial,
        // Prompt bindings, re-bound by `interaction::rebind_interaction_slots_after_action` for the frame reached.
        active_interaction_slots: _,
        has_pending_cast,
        foreign_library_look_snapshot,
        allows_cancel_cast,
        lands_played_this_turn,
        max_lands_per_turn,
        // CR 117.3d: reset by `priority::reset_priority` when the next cycle is reseeded.
        priority_pass_count: _,
        pending_replacement,
        pending_simultaneous_token_clause,
        pending_combat_lifelink,
        liminal_entries,
        pending_liminal_entry_resume,
        entering_aura_authority,
        replacement_may_cost_paused,
        staged_population_parent,
        // A replacement consult's scratch, installed and restored within one call, so `None`
        // between actions.
        replacement_destructions: _,
        // Per-member shuffle captures are popped before returning from delivery.
        staged_library_shuffle_captures: _,
        deferred_entry_events,
        unsettled_entry_batch_events,
        pending_token_battlefield_entry,
        // CR 613.1: a layer cache, cleared by `layers::evaluate_layers`.
        layers_dirty: _,
        layers_read_current_step,
        // CR 613.1: a layer cache, rebuilt by `layers::evaluate_layers`.
        static_gate_truth: _,
        // CR 603.2: rebuilt from the battlefield by `trigger_index::ensure_ready`.
        trigger_index: _,
        // CR 614.1: rebuilt from active replacements by `replacement::prepare_replacement_index_for_pipeline`.
        replacement_index: _,
        static_source_index,
        static_mode_presence,
        loop_decision_tally,
        play_trace,
        precast_shortcut_runtime,
        life_safety_probe,
        next_timestamp,
        public_state_dirty,
        // A reader-side memo key, not game state.
        state_revision: _,
        // A presentation count of opened priority windows, excluded from `PartialEq`.
        priority_windows_opened: _,
        // A hold's identity counter, excluded from `PartialEq`.
        loop_key_edges: _,
        transient_continuous_effects,
        next_continuous_effect_id,
        next_end_effect_group_id,
        // CR 613.1: display attribution, rebuilt by `layers::evaluate_layers`.
        attribution: _,
        // CR 613.1: a layer cache, rebuilt by `layers::evaluate_layers`.
        remote_type_layer_recipients: _,
        day_night,
        spells_cast_this_turn,
        most_spells_cast_by_one_previous_active_player,
        cancelled_casts,
        pending_activations,
        pending_trigger,
        pending_trigger_firing,
        pending_trigger_event_batch,
        pending_trigger_entry,
        deferred_triggers,
        pending_trigger_order,
        consumed_before_priority_trigger_events,
        exile_links,
        paradigm_primed,
        delayed_triggers,
        tracked_object_sets,
        next_tracked_set_id,
        // CR 608.2c: no command records the chain's tracked set, and between resolutions it is
        // the last resolution's residue.
        chain_tracked_set_id: _,
        return_result_frames,
        active_return_result_occurrence,
        next_return_result_occurrence_id,
        resolving_modal_instruction,
        tracked_set_member_causes,
        tracked_set_member_origins,
        tracked_set_participants,
        commander_cast_count,
        commander_cast_owners,
        commander_declined_zone_return,
        objects_that_dealt_damage,
        extra_turns,
        extra_turn_sequence_anchor,
        turns_to_skip,
        steps_to_skip,
        pending_combat_phase_skips,
        combat_phase_skip_next_turn,
        scheduled_turn_controls,
        extra_phases,
        extra_phase_resume,
        next_extra_phase_id,
        last_added_phase_ids,
        turn_direction,
        current_combat_attacker_restriction,
        current_combat_attacker_restriction_source,
        seat_order,
        format_config,
        fixed_team_seed_remainder,
        eliminated_players,
        commander_damage,
        // CR 117.3d: reset by `priority::reset_priority` when the next cycle is reseeded.
        priority_passes: _,
        auto_pass,
        pass_turn_shortcuts,
        phase_stops,
        priority_passing_modes,
        priority_passing_returns,
        priority_passing_interrupted,
        lands_tapped_for_mana,
        prepaid_mulligan_bottoms,
        debug_mode,
        debug_permitted,
        debug_infinite_mana,
        unbounded_resources,
        unbounded_rising,
        unbounded_loop_pile,
        unbounded_counter_targets,
        unimplemented_oracle_ids,
        pending_trigger_abandons,
        loop_detection,
        loop_keys_held,
        match_config,
        match_phase,
        match_score,
        match_forfeit_result,
        game_number,
        current_starting_player,
        next_game_chooser,
        deck_pools,
        outside_game_cards_brought_in,
        sideboard_submitted,
        triggers_fired_this_turn,
        trigger_fire_counts_this_turn,
        triggers_fired_this_turn_per_opponent,
        trigger_indicated_actions_this_turn,
        triggers_fired_this_game,
        triggered_abilities_added_mana_this_turn,
        activated_abilities_this_turn,
        activated_abilities_this_game,
        departed_activated_abilities_this_turn,
        departed_activated_abilities_this_game,
        crew_activated_this_turn,
        crew_resolved_this_turn,
        crew_history_this_turn,
        creatures_fought_this_turn,
        loyalty_abilities_activated_this_turn,
        extra_loyalty_activations_this_turn,
        exerted_this_turn,
        object_tap_count_this_turn,
        object_counter_placement_count_this_turn,
        pending_attack_trigger_events,
        ability_resolutions_this_turn,
        graveyard_cast_permissions_used,
        graveyard_cast_permissions_used_per_type,
        pending_permanent_type_slot,
        hand_cast_free_permissions_used,
        alt_cost_grant_permissions_used,
        abilities_activated_this_turn_by_player,
        exile_play_permissions_used,
        exile_play_single_use_consumed,
        exile_cast_permissions_used,
        top_of_library_cast_permissions_used,
        cards_exiled_with_source_this_turn,
        first_card_drawn_this_turn,
        cards_drawn_this_turn,
        pending_miracle_offers,
        pending_paradigm_remaining_offers,
        spells_cast_this_game,
        spells_cast_this_game_by_player,
        cycles_completed_this_game_by_player,
        spells_cast_this_turn_by_player,
        lands_played_this_turn_by_player,
        players_who_searched_library_this_turn,
        player_actions_this_turn,
        players_attacked_this_step,
        players_attacked_this_turn,
        attacking_creatures_this_turn,
        attacked_defenders_this_turn,
        attacked_players_directly_this_turn,
        attacked_defenders_last_turn,
        creature_attacked_defenders_this_turn,
        creature_blocked_attackers_this_turn,
        steps_started_this_turn,
        creatures_attacked_this_turn,
        attacker_declarations_this_turn,
        creatures_blocked_this_turn,
        players_who_created_token_this_turn,
        players_who_flipped_coins_this_turn,
        created_tokens_this_turn,
        counter_added_this_turn,
        players_who_discarded_card_this_turn,
        cards_discarded_this_turn_by_player,
        players_who_sacrificed_artifact_this_turn,
        sacrificed_permanents_this_turn,
        zone_changes_this_turn,
        battlefield_entry_observations,
        instruction_boundary_marks,
        batched_zone_change_trigger_fired,
        battlefield_entries_this_turn,
        damage_dealt_this_turn,
        damage_dealt_last_turn,
        player_damage_history,
        creatures_exploited_this_turn,
        assassin_or_commander_dealt_combat_damage_this_turn,
        creature_types_dealt_combat_damage_this_turn,
        mana_spent_on_spells_this_turn,
        pending_spell_cost_reductions,
        pending_next_spell_modifiers,
        pending_etb_counters,
        modal_modes_chosen_this_turn,
        modal_modes_chosen_this_game,
        revealed_cards,
        public_revealed_cards,
        stack_bound_reveals,
        product_knowledge_state,
        resolution_stack,
        payment_transaction,
        spell_cast_reversal,
        activation_reversal,
        payment_transaction_replay,
        payment_transaction_just_handled,
        resolving_continuation_attach_host,
        resolving_head_payment_origin,
        resolving_player_scope_tail,
        resolving_created_token_seats,
        merged_card_component_route,
        leaving_game_departure,
        resolution_coin_flip,
        repeat_process_requested,
        pending_player_scope_sacrifice_choice,
        pending_player_scope_choice,
        pending_player_scope_unless_payment,
        pending_player_scope_unless_punishment,
        pending_simultaneous_unless,
        pending_discard_batch,
        pending_cleanup_discards,
        pending_hero_event,
        pending_horde_reveal,
        pending_damage_post_loss,
        pending_damage_post_counter,
        pending_single_discard,
        pending_exile_from_top_until,
        pending_mass_library_order_choice,
        pending_scoped_library_search,
        pending_player_scope_reveal,
        pending_library_search_delivery,
        completed_hidden_search_audiences,
        pending_search_found_batch,
        pending_die_roll_instruction,
        may_trigger_auto_choices,
        un_actions,
        say_payment,
        replacement_auto_choices,
        replacement_auto_choice_tail,
        decision_templates,
        priority_yields,
        pending_begin_game_abilities,
        resolving_begin_game_abilities,
        last_named_choice,
        chosen_counter_kind_this_resolution,
        chosen_color_this_resolution,
        named_color_this_resolution,
        named_label_this_resolution,
        named_card_name_this_resolution,
        placed_sticker_this_resolution,
        noted_numbers_this_resolution,
        // DisplayOnly: evidence of a chosen library order affects prompt wording only.
        arranged_libraries_this_resolution: _,
        last_chosen_damage_source,
        all_creature_types,
        all_card_names,
        card_face_registry,
        meld_pair_registry,
        card_db,
        booster_shelf,
        booster_pack_pool,
        log_player_names,
        last_created_token_ids,
        last_revealed_ids,
        revealed_publications,
        private_library_piles,
        unindexed_library_pile_reveals,
        scoped_reveal_sets,
        tracked_set_publication_generation,
        last_parent_target_missing_reason,
        private_look_ids,
        private_look_player,
        last_zone_changed_ids,
        last_put_at_library_position_arrived,
        exile_rider_countered_ids,
        last_vote_ballots,
        die_results_this_resolution,
        player_actions_this_way,
        settled_discards_this_way,
        last_effect_amount,
        last_effect_excess_amount,
        die_result_this_resolution,
        die_result_publication,
        last_effect_count,
        last_effect_counts_by_player,
        clause_minimum_snapshot,
        control_change_captures,
        next_control_change_capture_id,
        control_change_observations,
        next_control_change_observation_id,
        exiled_from_hand_this_resolution,
        monarch,
        city_blessing,
        enduring_story,
        epic_effects,
        replacement_continuations,
        restrictions,
        pending_damage_replacements,
        pending_step_end_mana_handlers,
        pending_phase_transition_progress,
        deferred_step_trigger_resume,
        step_entry_resume,
        pending_team_draw_step,
        pending_draw_step_teams,
        pending_untap_declines,
        current_trigger_event,
        current_trigger_match_count,
        current_trigger_damage_total,
        resolving_stack_entry,
        resolving_trigger_firing,
        resolving_spell_final_part,
        resolving_stack_outcome,
        resolving_stack_object,
        resolving_stack_metadata,
        pending_resolution_completion,
        announced_source_x,
        turn_up_paid_cost_source,
        resolution_source_relatch,
        current_trigger_events,
        last_discover_value,
        stack_trigger_event_batches,
        stack_trigger_firings,
        lki_cache,
        lki_copiable_values,
        lki_by_incarnation,
        lki_copiable_values_by_incarnation,
        departed_stack_spells,
        departed_activated_abilities,
        departed_triggered_abilities,
        linked_exile_lki,
        cost_payment_failed_flag,
        pending_taps_for_mana_overrides,
        current_triggered_mana_override,
        pending_cost_move_resume,
        pending_deferred_life_cost_resume,
        pending_triggered_mana_resume,
        pending_trigger_construction_priority_recipient,
        active_accepted_triggered_mana_node,
        mana_subresolution_depth,
        // A debug witness reset at action entry, never part of state equality.
        trigger_construction_finisher_ran_this_action: _,
        // Execution-local: `resolve_chain_body` sets it for one step and restores it after.
        current_step_targets_hydrated_from_event_context: _,
        // A memo of a CR 117.5 settle, not position.
        settle_witness: _,
        // CR 614.12: a scratch allocation for one copy-owner delivery, dropped by `Clone`.
        pre_entry_board_cache: _,
        active_simultaneous_entrants,
        active_departure_combat,
        next_extra_turn_id,
        last_granted_extra_turn_ids,
        current_extra_turn,
        instruction_scopes,
        // CR 608.2c: execution-local bookkeeping of the instruction scope that closed last;
        // no command records it.
        last_closed_instruction: _,
        // CR 608.2c: `effects::within_counted_repeat_iteration` raises it and restores it on
        // return, so it is 0 between actions.
        repeat_iteration_depth: _,
        layer_control_changes,
        announced_control_changes,
        pending_discard_for_cost,
        pending_cast,
        legacy_unrouted_pending_casts,
        legacy_unmarked_placement_queue,
        legacy_unrecorded_damage_last_turn,
        missing_player_damage_history,
        in_flight_spell_trigger_carrier,
        announcement_event_scope,
        ring_level,
        ring_bearer,
        ring_tempt_count,
        dungeon_progress,
        planar_deck,
        planar_controller,
        planar_die_actions_this_turn,
        scheme_deck,
        // DisplayOnly: the record of schemes set in motion is presentation only.
        scheme_history: _,
        archenemy,
        horde_wave_remaining,
        horde_wave_nontokens_remaining,
        horde_turn_index,
        horde_postcombat_activation_queue,
        horde_seats,
        active_horde_index,
        boss_deck,
        boss_stage,
        baxter_set_aside,
        initiative,
        combat_prevention_tally,
        damage_batch_ledger,
        damage_event_losses,
    } = &a;
    macro_rules! compare {
        ($method:ident: $($field:ident),* $(,)?) => {
            $( diff.$method(stringify!($field), $field, &b.$field); )*
        };
    }
    compare!(by_eq:
        turn_number, active_player, phase, priority_player, turn_decision_controller,
        turn_decision_control_timestamp, active_full_turn_control, active_combat_phase_control,
        next_object_id, next_delayed_trigger_token, next_delayed_trigger_instance,
        next_resolution_cast_offer_id, next_logical_zone_change_group_id, next_pip_id,
        next_spell_announcement, resolved_rules_journal, ability_onset_record, active_payment_pins,
        active_rules_execution_node, active_copy_token_resolution_tokens,
        active_casting_permission_index, active_exile_cast_route, active_graveyard_permission_latch,
        active_top_of_library_cast_latch, active_paid_resolution_offer_tail,
        active_spend_only_on_x_count, ingress_life_window,
        released_entry_rows, replacement_quantity_overflow, active_auto_tap_row_policy, battlefield,
        stack, exile, command_zone, rng_seed, combat, waiting_for, game_end,
        next_resolve_all_consent_epoch, viewer_projection, resolve_all_consent_run,
        stack_resolution_session, interaction_generation, next_interaction_serial, has_pending_cast,
        foreign_library_look_snapshot, allows_cancel_cast, lands_played_this_turn,
        max_lands_per_turn, pending_replacement,
        pending_simultaneous_token_clause, pending_combat_lifelink, replacement_may_cost_paused,
        staged_population_parent, deferred_entry_events,
        unsettled_entry_batch_events, pending_token_battlefield_entry, layers_read_current_step,
        static_mode_presence, loop_decision_tally, next_timestamp, public_state_dirty,
        transient_continuous_effects, next_continuous_effect_id, next_end_effect_group_id,
        day_night, spells_cast_this_turn, most_spells_cast_by_one_previous_active_player,
        cancelled_casts, pending_activations, pending_trigger, pending_trigger_firing,
        pending_trigger_event_batch, pending_trigger_entry, deferred_triggers,
        pending_trigger_order, consumed_before_priority_trigger_events, exile_links,
        paradigm_primed, delayed_triggers, next_tracked_set_id,
        return_result_frames, active_return_result_occurrence, next_return_result_occurrence_id,
        resolving_modal_instruction, extra_turns, extra_turn_sequence_anchor, turns_to_skip,
        pending_combat_phase_skips, combat_phase_skip_next_turn, scheduled_turn_controls,
        extra_phases, extra_phase_resume, next_extra_phase_id, last_added_phase_ids, turn_direction,
        current_combat_attacker_restriction, current_combat_attacker_restriction_source, seat_order,
        format_config, fixed_team_seed_remainder, eliminated_players, commander_damage, debug_mode,
        debug_permitted,
        debug_infinite_mana, unbounded_resources, unbounded_rising, unbounded_loop_pile,
        unbounded_counter_targets, unimplemented_oracle_ids, pending_trigger_abandons, loop_detection, loop_keys_held, match_config,
        match_phase, match_score, match_forfeit_result, game_number, current_starting_player,
        next_game_chooser, deck_pools, outside_game_cards_brought_in, sideboard_submitted,
        pending_attack_trigger_events, pending_permanent_type_slot, pending_miracle_offers,
        pending_paradigm_remaining_offers, player_actions_this_turn, steps_started_this_turn,
        attacker_declarations_this_turn, created_tokens_this_turn, counter_added_this_turn,
        sacrificed_permanents_this_turn, zone_changes_this_turn, battlefield_entry_observations,
        instruction_boundary_marks, battlefield_entries_this_turn, damage_dealt_this_turn,
        damage_dealt_last_turn,
        player_damage_history,
        creatures_exploited_this_turn, pending_spell_cost_reductions, pending_next_spell_modifiers,
        pending_etb_counters, stack_bound_reveals, product_knowledge_state, resolution_stack,
        payment_transaction_replay, payment_transaction_just_handled,
        resolving_continuation_attach_host, resolving_head_payment_origin,
        resolving_player_scope_tail, resolving_created_token_seats, merged_card_component_route,
        leaving_game_departure, resolution_coin_flip, repeat_process_requested,
        pending_player_scope_sacrifice_choice, pending_player_scope_choice,
        pending_player_scope_unless_payment, pending_player_scope_unless_punishment,
        pending_simultaneous_unless, pending_discard_batch, pending_cleanup_discards, pending_hero_event,
        pending_horde_reveal, pending_damage_post_loss, pending_damage_post_counter,
        pending_single_discard, pending_exile_from_top_until, pending_mass_library_order_choice,
        pending_scoped_library_search, pending_library_search_delivery,
        completed_hidden_search_audiences, pending_search_found_batch, pending_die_roll_instruction,
        may_trigger_auto_choices, un_actions, say_payment, replacement_auto_choices,
        replacement_auto_choice_tail, decision_templates, priority_yields,
        pending_begin_game_abilities, resolving_begin_game_abilities, last_named_choice,
        chosen_counter_kind_this_resolution, chosen_color_this_resolution,
        named_color_this_resolution, named_label_this_resolution, named_card_name_this_resolution,
        placed_sticker_this_resolution, noted_numbers_this_resolution, last_chosen_damage_source,
        all_creature_types, all_card_names, booster_shelf, booster_pack_pool, log_player_names,
        last_created_token_ids, last_revealed_ids, revealed_publications,
        private_library_piles, unindexed_library_pile_reveals,
        last_parent_target_missing_reason, private_look_ids, private_look_player,
        last_zone_changed_ids, last_put_at_library_position_arrived,
        exile_rider_countered_ids, last_vote_ballots, die_results_this_resolution,
        last_effect_amount,
        last_effect_excess_amount, die_result_this_resolution, die_result_publication,
        last_effect_count, control_change_captures, next_control_change_capture_id,
        control_change_observations, next_control_change_observation_id,
        exiled_from_hand_this_resolution, monarch, epic_effects, replacement_continuations,
        restrictions, pending_damage_replacements, pending_step_end_mana_handlers,
        pending_phase_transition_progress,
        deferred_step_trigger_resume, step_entry_resume, pending_team_draw_step,
        pending_draw_step_teams, pending_untap_declines, current_trigger_event, current_trigger_match_count,
        current_trigger_damage_total, resolving_stack_entry, resolving_trigger_firing, resolving_spell_final_part,
        resolving_stack_outcome, resolving_stack_object, resolving_stack_metadata, pending_resolution_completion,
        announced_source_x,
        turn_up_paid_cost_source, resolution_source_relatch, current_trigger_events,
        last_discover_value, cost_payment_failed_flag, current_triggered_mana_override,
        pending_cost_move_resume, pending_deferred_life_cost_resume, pending_triggered_mana_resume,
        pending_trigger_construction_priority_recipient, active_accepted_triggered_mana_node,
        mana_subresolution_depth, pending_discard_for_cost, pending_cast,
        legacy_unrouted_pending_casts, in_flight_spell_trigger_carrier, announcement_event_scope,
        planar_deck, planar_controller, scheme_deck, archenemy, horde_wave_remaining,
        horde_wave_nontokens_remaining, horde_turn_index, horde_postcombat_activation_queue,
        horde_seats, active_horde_index, boss_deck, boss_stage, baxter_set_aside, initiative,
        damage_batch_ledger, damage_event_losses, active_simultaneous_entrants,
        active_departure_combat, next_extra_turn_id,
        last_granted_extra_turn_ids, current_extra_turn, instruction_scopes, layer_control_changes,
        announced_control_changes, stack_paid_facts,
        tracked_object_sets, tracked_set_member_causes, tracked_set_member_origins,
        tracked_set_participants, commander_cast_count, commander_cast_owners,
        commander_declined_zone_return, objects_that_dealt_damage, steps_to_skip, auto_pass,
        pass_turn_shortcuts, phase_stops, priority_passing_modes, priority_passing_returns, priority_passing_interrupted, lands_tapped_for_mana, prepaid_mulligan_bottoms,
        triggers_fired_this_turn, trigger_fire_counts_this_turn,
        triggers_fired_this_turn_per_opponent, trigger_indicated_actions_this_turn,
        triggers_fired_this_game, triggered_abilities_added_mana_this_turn,
        activated_abilities_this_turn, activated_abilities_this_game,
        departed_activated_abilities_this_turn, departed_activated_abilities_this_game,
        crew_activated_this_turn, crew_resolved_this_turn, crew_history_this_turn,
        creatures_fought_this_turn, loyalty_abilities_activated_this_turn,
        extra_loyalty_activations_this_turn, exerted_this_turn, object_tap_count_this_turn,
        object_counter_placement_count_this_turn, ability_resolutions_this_turn,
        graveyard_cast_permissions_used, graveyard_cast_permissions_used_per_type,
        hand_cast_free_permissions_used, alt_cost_grant_permissions_used,
        abilities_activated_this_turn_by_player, exile_play_permissions_used,
        exile_play_single_use_consumed, exile_cast_permissions_used,
        top_of_library_cast_permissions_used, cards_exiled_with_source_this_turn,
        first_card_drawn_this_turn, cards_drawn_this_turn, spells_cast_this_game,
        spells_cast_this_game_by_player, cycles_completed_this_game_by_player,
        spells_cast_this_turn_by_player,
        lands_played_this_turn_by_player, players_who_searched_library_this_turn,
        players_attacked_this_step, players_attacked_this_turn, attacking_creatures_this_turn,
        attacked_defenders_this_turn, attacked_players_directly_this_turn,
        attacked_defenders_last_turn, creature_attacked_defenders_this_turn,
        creature_blocked_attackers_this_turn, creatures_attacked_this_turn,
        creatures_blocked_this_turn, players_who_created_token_this_turn,
        players_who_flipped_coins_this_turn, players_who_discarded_card_this_turn,
        cards_discarded_this_turn_by_player, players_who_sacrificed_artifact_this_turn,
        batched_zone_change_trigger_fired, assassin_or_commander_dealt_combat_damage_this_turn,
        creature_types_dealt_combat_damage_this_turn, mana_spent_on_spells_this_turn,
        modal_modes_chosen_this_turn, modal_modes_chosen_this_game, revealed_cards,
        public_revealed_cards, card_face_registry, meld_pair_registry, player_actions_this_way,
        settled_discards_this_way,
        last_effect_counts_by_player, city_blessing, enduring_story, stack_trigger_event_batches,
        stack_trigger_firings, lki_cache, lki_copiable_values, lki_by_incarnation,
        lki_copiable_values_by_incarnation, departed_stack_spells, departed_activated_abilities,
        linked_exile_lki, pending_taps_for_mana_overrides, ring_level, ring_bearer, ring_tempt_count,
        dungeon_progress, planar_die_actions_this_turn, combat_prevention_tally,
        next_damage_delivery_owner_id, next_attach_operation_id, pending_player_scope_reveal,
        scoped_reveal_sets,
        tracked_set_publication_generation, departed_triggered_abilities,
        legacy_unmarked_placement_queue, legacy_unrecorded_damage_last_turn,
        missing_player_damage_history,
    );
    compare!(by_render:
        pending_liminal_entry_resume, entering_aura_authority, static_source_index, play_trace,
        precast_shortcut_runtime, life_safety_probe, card_db, clause_minimum_snapshot,
        liminal_entries, active_library_searches, active_search_decision_controls,
        interaction_session_id, payment_transaction, spell_cast_reversal, activation_reversal,
    );
    diff.objects(objects, &b.objects);
    diff.players(players, &b.players);
    // `GameRng`'s rendering omits its ChaCha core, so it is compared through its stream
    // position, high-water and outcome draws (the seed is `rng_seed`).
    diff.by_eq(
        "rng",
        &(rng.get_word_pos(), rng.high_water(), rng.outcome_draws()),
        &(
            b.rng.get_word_pos(),
            b.rng.high_water(),
            b.rng.outcome_draws(),
        ),
    );
    diff.fields
}

struct Diff {
    fields: Vec<RepetitionField>,
    /// Stop at the first differing field.
    first: bool,
}

impl Diff {
    fn push(&mut self, field: &'static str, sub: Option<String>) {
        self.fields.push(RepetitionField { field, sub });
    }

    fn decided(&self) -> bool {
        self.first && !self.fields.is_empty()
    }

    fn by_eq<T: PartialEq + Debug>(&mut self, field: &'static str, a: &T, b: &T) {
        if !self.decided() && !scoped_eq(a, b) {
            self.push(field, None);
        }
    }

    fn by_render<T: Debug>(&mut self, field: &'static str, a: &T, b: &T) {
        if !self.decided() && !rendered_eq(a, b) {
            self.push(field, None);
        }
    }

    fn objects(&mut self, a: &ObjectMap, b: &ObjectMap) {
        if self.decided() {
            return;
        }
        let mut subs = BTreeSet::new();
        for (id, a_object) in a.iter() {
            match b.get(id) {
                Some(b_object) if position_eq(a_object, b_object) => {}
                Some(b_object) => subs.extend(entry_diff(a_object, b_object)),
                None => {
                    subs.insert("<absent-from-b>".to_string());
                }
            }
            if self.first && !subs.is_empty() {
                break;
            }
        }
        if !(self.first && !subs.is_empty()) && b.keys().any(|id| !a.contains_key(id)) {
            subs.insert("<absent-from-a>".to_string());
        }
        for sub in subs {
            self.push("objects", Some(sub));
        }
    }

    fn players(&mut self, a: &[Player], b: &[Player]) {
        if self.decided() {
            return;
        }
        let mut subs = BTreeSet::new();
        if a.len() != b.len() {
            subs.insert("<count>".to_string());
        }
        for (a_player, b_player) in a.iter().zip(b) {
            if self.first && !subs.is_empty() {
                break;
            }
            if !position_eq(a_player, b_player) {
                subs.extend(entry_diff(a_player, b_player));
            }
            // `ManaPool`'s rendering omits its provenance.
            if a_player.mana_pool.is_verified() != b_player.mana_pool.is_verified() {
                subs.insert("mana_pool".to_string());
            }
        }
        for sub in subs {
            self.push("players", Some(sub));
        }
    }
}

/// The differing fields of two entries, by their [`rendered_eq`] renderings.
fn entry_diff<T: Debug>(a: &T, b: &T) -> Vec<String> {
    if format!("{a:?}") == format!("{b:?}") {
        return Vec::new();
    }
    let (a_text, b_text) = (canonical_debug(a), canonical_debug(b));
    let (a_fields, b_fields) = (debug_fields(&a_text), debug_fields(&b_text));
    let names: BTreeSet<&str> = a_fields.keys().chain(b_fields.keys()).copied().collect();
    names
        .into_iter()
        .filter(|name| a_fields.get(name) != b_fields.get(name))
        .map(str::to_string)
        .collect()
}

/// A pretty `Debug` struct rendering split by top-level field: each field's name and lines.
fn debug_fields(text: &str) -> BTreeMap<&str, Vec<&str>> {
    let mut fields: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut current = "<head>";
    for line in text.lines() {
        if let Some(name) = line
            .strip_prefix("    ")
            .filter(|rest| !rest.starts_with(' '))
            .and_then(|rest| rest.split_once(':'))
            .map(|(name, _)| name)
            .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            current = name;
        }
        fields.entry(current).or_default().push(line);
    }
    fields
}

/// The journal records one repetition appended, in journal order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RepetitionSlice {
    pub entries: im::Vector<Arc<ResolvedCommandJournalEntry>>,
    pub nodes: im::Vector<SettlementNode>,
    pub produced: im::Vector<ProducedManaUnit>,
    pub spent: im::Vector<SpentManaUnit>,
    pub settles: im::Vector<ResolvedCommandOrdinal>,
}

/// The lengths of a journal's record vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JournalLengths {
    entries: usize,
    nodes: usize,
    produced: usize,
    spent: usize,
    settles: usize,
}

impl JournalLengths {
    pub(crate) fn of(journal: &ResolvedRulesJournal) -> Self {
        Self {
            entries: journal.entries().len(),
            nodes: journal.nodes().len(),
            produced: journal.produced_mana().len(),
            spent: journal.spent_mana().len(),
            settles: journal.settles().len(),
        }
    }
}

impl RepetitionSlice {
    /// What `journal` holds past `start`, by position.
    pub(crate) fn appended(journal: &ResolvedRulesJournal, start: JournalLengths) -> Self {
        Self {
            entries: journal.entries().skip(start.entries),
            nodes: journal.nodes().skip(start.nodes),
            produced: journal.produced_mana().skip(start.produced),
            spent: journal.spent_mana().skip(start.spent),
            settles: journal.settles().skip(start.settles),
        }
    }
}

/// The slice `b`'s journal appended to `a`'s, or `None` unless `b`'s journal extends `a`'s
/// record for record within `a`'s turn: the turn boundary truncates the journal and restarts its
/// ordinals, so a new turn's first records can repeat the last turn's.
pub fn slice_between(a: &GameState, b: &GameState) -> Option<RepetitionSlice> {
    fn extends<T: PositionEq + Clone>(a: &im::Vector<T>, b: &im::Vector<T>) -> bool {
        a.len() <= b.len() && a.iter().zip(b.iter()).all(|(x, y)| position_eq(x, y))
    }
    // A clone shares each entry it did not rewrite, so a shared entry is equal without a walk.
    fn extends_shared<T: PositionEq>(a: &im::Vector<Arc<T>>, b: &im::Vector<Arc<T>>) -> bool {
        a.len() <= b.len()
            && a.iter()
                .zip(b.iter())
                .all(|(x, y)| Arc::ptr_eq(x, y) || position_eq(x, y))
    }
    let same_turn = a.turn_number == b.turn_number;
    let (a, b) = (&a.resolved_rules_journal, &b.resolved_rules_journal);
    (same_turn
        && extends_shared(a.entries(), b.entries())
        && extends(a.nodes(), b.nodes())
        && extends(a.produced_mana(), b.produced_mana())
        && extends(a.spent_mana(), b.spent_mana())
        && extends(a.settles(), b.settles()))
    .then(|| RepetitionSlice::appended(b, JournalLengths::of(a)))
}

/// Whether the repetitions from `a` to `b` drew a coin or die result.
pub(crate) fn draws_between(a: &GameState, b: &GameState) -> bool {
    slice_between(a, b).is_some_and(|slice| receipts(&slice).next().is_some())
}

/// A high-water mark a repetition mints identities from; each operand it minted advances by the
/// mark's stride.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, strum::EnumIter)]
pub(crate) enum Allocator {
    CommandOrdinal,
    NodeOrdinal,
    /// CR 111.1: a new token is a new object with a fresh id; a moved object keeps its id under a new incarnation (CR 400.7).
    Object,
    /// CR 613.7: a fresh timestamp orders the new object or effect after every earlier one.
    Timestamp,
    /// The handle a resolution-created effect is addressed by.
    ContinuousEffect,
    /// CR 116.2c: the group naming every effect one resolution installed.
    EndEffectGroup,
    Pip,
    DelayedTriggerToken,
    DelayedTriggerInstance,
    ExtraPhase,
    SpellAnnouncement,
    LogicalZoneChangeGroup,
    TrackedSet,
    /// The generation a player-scoped reveal is current under; each tracked-set publication
    /// advances it.
    TrackedSetPublication,
    /// The identity of one damage instruction, minted as it begins.
    DamageDeliveryOwner,
    /// The identity of one Attach operation, minted as it begins.
    AttachOperation,
    DrawSequenceFrame,
    DiscardFrame,
    PostReplacementFrame,
}

impl Allocator {
    fn read(self, state: &GameState) -> u64 {
        match self {
            Self::CommandOrdinal => state.resolved_rules_journal.next_command_ordinal().0,
            Self::NodeOrdinal => {
                state
                    .resolved_rules_journal
                    .next_settlement_node_ordinal()
                    .0
            }
            Self::Object => state.next_object_id,
            Self::Timestamp => state.next_timestamp,
            Self::ContinuousEffect => state.next_continuous_effect_id,
            Self::EndEffectGroup => state.next_end_effect_group_id,
            Self::Pip => state.next_pip_id,
            Self::DelayedTriggerToken => state.next_delayed_trigger_token,
            Self::DelayedTriggerInstance => state.next_delayed_trigger_instance,
            Self::ExtraPhase => state.next_extra_phase_id,
            Self::SpellAnnouncement => state.next_spell_announcement,
            Self::LogicalZoneChangeGroup => state.next_logical_zone_change_group_id,
            Self::TrackedSet => state.next_tracked_set_id,
            Self::TrackedSetPublication => state.tracked_set_publication_generation,
            Self::DamageDeliveryOwner => state.next_damage_delivery_owner_id,
            Self::AttachOperation => state.next_attach_operation_id,
            Self::DrawSequenceFrame => state.resolution_stack.next_draw_sequence_frame_id(),
            Self::DiscardFrame => state.resolution_stack.next_discard_frame_id(),
            Self::PostReplacementFrame => state.resolution_stack.last_post_replacement_frame_id(),
        }
    }

    fn write(self, state: &mut GameState, value: u64) {
        match self {
            // Re-recording allocates the journal's own ordinals.
            Self::CommandOrdinal | Self::NodeOrdinal => {}
            Self::Object => state.next_object_id = value,
            Self::Timestamp => state.next_timestamp = value,
            Self::ContinuousEffect => state.next_continuous_effect_id = value,
            Self::EndEffectGroup => state.next_end_effect_group_id = value,
            Self::Pip => state.next_pip_id = value,
            Self::DelayedTriggerToken => state.next_delayed_trigger_token = value,
            Self::DelayedTriggerInstance => state.next_delayed_trigger_instance = value,
            Self::ExtraPhase => state.next_extra_phase_id = value,
            Self::SpellAnnouncement => state.next_spell_announcement = value,
            Self::LogicalZoneChangeGroup => state.next_logical_zone_change_group_id = value,
            Self::TrackedSet => state.next_tracked_set_id = value,
            Self::TrackedSetPublication => state.tracked_set_publication_generation = value,
            Self::DamageDeliveryOwner => state.next_damage_delivery_owner_id = value,
            Self::AttachOperation => state.next_attach_operation_id = value,
            Self::DrawSequenceFrame => state
                .resolution_stack
                .restore_next_draw_sequence_frame_id(value),
            Self::DiscardFrame => state.resolution_stack.restore_next_discard_frame_id(value),
            Self::PostReplacementFrame => state
                .resolution_stack
                .restore_last_post_replacement_frame_id(value),
        }
    }
}

/// Every allocator's mark on one frame. The interaction serial is a decimal string, kept beside
/// its generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Marks {
    numeric: BTreeMap<Allocator, u64>,
    interaction_generation: u64,
    interaction_serial: String,
}

/// How far each mark moved over one repetition; the serial's in `increment_decimal` steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Strides {
    numeric: BTreeMap<Allocator, u64>,
    interaction_serial: u64,
}

impl Marks {
    pub(crate) fn of(state: &GameState) -> Self {
        use strum::IntoEnumIterator;
        Self {
            numeric: Allocator::iter().map(|a| (a, a.read(state))).collect(),
            interaction_generation: state.interaction_generation,
            interaction_serial: state.next_interaction_serial.clone(),
        }
    }

    /// Sets every mark of `state` to this one advanced by `strides`; `None` when the serial would
    /// roll over into the next generation.
    pub(crate) fn restore_advanced(&self, strides: &Strides, state: &mut GameState) -> Option<()> {
        let mut serial = self.interaction_serial.clone();
        for _ in 0..strides.interaction_serial {
            serial = crate::game::interaction::increment_decimal(&serial)?;
        }
        for (&allocator, &mark) in &self.numeric {
            allocator.write(state, mark.checked_add(strides.numeric[&allocator])?);
        }
        state.interaction_generation = self.interaction_generation;
        state.next_interaction_serial = serial;
        Some(())
    }
}

impl Strides {
    /// The marks' movement from `s1` to `s2`; `None` when one moved backwards or the serial
    /// changed generation.
    pub(crate) fn measure(s1: &GameState, s2: &GameState) -> Option<Self> {
        Self::between(&Marks::of(s1), &Marks::of(s2))
    }

    /// The movement from marks `a` to marks `b`; `None` as [`Strides::measure`].
    fn between(a: &Marks, b: &Marks) -> Option<Self> {
        let numeric = a
            .numeric
            .iter()
            .map(|(&allocator, &mark)| Some((allocator, b.numeric[&allocator].checked_sub(mark)?)))
            .collect::<Option<_>>()?;
        if a.interaction_generation != b.interaction_generation {
            return None;
        }
        Some(Self {
            numeric,
            interaction_serial: serial_steps(&a.interaction_serial, &b.interaction_serial)?,
        })
    }

    /// The s₁→s₂ strides, refused unless the numeric ones equal the s₀→s₁ strides; the serial is
    /// exempt, since no operand holds it.
    pub(crate) fn steady(frames: [&GameState; 3]) -> Option<Self> {
        let [s0, s1, s2] = frames;
        let strides = Self::measure(s1, s2)?;
        (Self::measure(s0, s1)?.numeric == strides.numeric).then_some(strides)
    }
}

/// One draw a re-based repetition makes in place of its template's: the result and the live
/// generator span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Draw {
    drawn: DrawnResult,
    pre: u128,
    post: u128,
}

/// How a template's allocator values move to a later repetition: per allocator, the low end of
/// the window of values its predecessor minted and it carried, and one offset; the live values of
/// what its start frame carries from earlier; and the draws that replace its receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rebase {
    moves: BTreeMap<Allocator, (u64, u64)>,
    correspondence: BTreeMap<(Allocator, u64), u64>,
    draws: Option<Vec<Draw>>,
}

impl Rebase {
    /// The strided advance: the window is the stride below the mark, and the offset the stride.
    /// The window holds only the previous repetition's mints because certification requires
    /// equal strides over both measured pairs. It draws nothing.
    pub(crate) fn steady(marks: &Marks, strides: &Strides) -> Self {
        Self {
            moves: marks
                .numeric
                .iter()
                .map(|(&allocator, &mark)| {
                    let stride = strides.numeric[&allocator];
                    (allocator, (mark.saturating_sub(stride), stride))
                })
                .collect(),
            correspondence: BTreeMap::new(),
            draws: None,
        }
    }

    /// A group member's template moved to the repetition starting at `live`: the window starts at
    /// the template predecessor's mark and the offset is the live start's mark less the
    /// template's. One offset serves carried values because the group key fixes the predecessor's
    /// mints per allocator. A value minted before the template's start that `correspondence`
    /// pairs takes its live value. `None` when a mark moved backwards.
    pub(crate) fn grouped(
        template: [&Marks; 2],
        live: &Marks,
        correspondence: BTreeMap<(Allocator, u64), u64>,
        draws: Vec<Draw>,
    ) -> Option<Self> {
        let [predecessor, start] = template;
        Some(Self {
            correspondence: correspondence
                .into_iter()
                .filter(|((allocator, value), _)| {
                    start
                        .numeric
                        .get(allocator)
                        .is_some_and(|mark| value < mark)
                })
                .collect(),
            moves: start
                .numeric
                .iter()
                .map(|(&allocator, &mark)| {
                    Some((
                        allocator,
                        (
                            predecessor.numeric[&allocator],
                            live.numeric[&allocator].checked_sub(mark)?,
                        ),
                    ))
                })
                .collect::<Option<_>>()?,
            draws: Some(draws),
        })
    }

    /// An allocator operand in the window, minted by the template or carried into it, moves by
    /// the offset; a smaller one names something older and stays. `None` on overflow.
    pub(crate) fn advance(&self, allocator: Allocator, value: &mut u64) -> Option<()> {
        if let Some(&live) = self.correspondence.get(&(allocator, *value)) {
            *value = live;
            return Some(());
        }
        let (low, offset) = self.moves[&allocator];
        if *value >= low {
            *value = value.checked_add(offset)?;
        }
        Some(())
    }
}

/// CR 400.7 + CR 608.2h: the live value of each allocator value `template`'s stack carries from
/// before its repetition, paired entry by entry with `live`'s stack: a pending trigger keeps its
/// source's last known information from whichever repetition moved it. Stacks or entries that do
/// not pair, or a pairing that is not one to one per allocator, refuse.
pub(crate) fn start_correspondence(
    template: &GameState,
    live: &GameState,
) -> Result<BTreeMap<(Allocator, u64), u64>, BatchRefusal> {
    const REFUSED: BatchRefusal = BatchRefusal::Unrepresentable;
    if template.stack.len() != live.stack.len() {
        return Err(REFUSED);
    }
    let ids = |entry: &StackEntry| {
        let mut entry = entry.clone();
        let mut ids = Vec::new();
        entry.operands(&mut |operand| {
            if let Operand::Id(allocator, value) = operand {
                ids.push((allocator, *value));
            }
        });
        ids
    };
    let mut forward = BTreeMap::new();
    let mut backward = BTreeMap::new();
    for (template_entry, live_entry) in template.stack.iter().zip(live.stack.iter()) {
        let (template_ids, live_ids) = (ids(template_entry), ids(live_entry));
        if template_ids.len() != live_ids.len() {
            return Err(REFUSED);
        }
        for ((allocator, from), (live_allocator, to)) in template_ids.into_iter().zip(live_ids) {
            if allocator != live_allocator
                || *forward.entry((allocator, from)).or_insert(to) != to
                || *backward.entry((allocator, to)).or_insert(from) != from
            {
                return Err(REFUSED);
            }
        }
    }
    Ok(forward)
}

/// What a repetition's start contributes to re-basing a later repetition: its marks, the lengths
/// of the sequences readings name, its journal lengths and its index in the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Footprint {
    marks: Marks,
    lengths: BTreeMap<Sequence, usize>,
    journal: JournalLengths,
    turn: u32,
    repetition: u32,
}

impl Footprint {
    pub(crate) fn of(state: &GameState, repetition: u32) -> Self {
        Self {
            marks: Marks::of(state),
            lengths: Sequence::all(state)
                .map(|sequence| (sequence, sequence.len(state)))
                .collect(),
            journal: JournalLengths::of(&state.resolved_rules_journal),
            turn: state.turn_number,
            repetition,
        }
    }

    fn len(&self, sequence: Sequence) -> Option<usize> {
        self.lengths.get(&sequence).copied()
    }

    /// The level [`levels`] reads for `key` on the state this footprint was taken of.
    fn level(&self, key: SeqKey) -> i128 {
        match key {
            SeqKey::Alloc(allocator) => self.marks.numeric.get(&allocator).map_or(0, |&m| m.into()),
            SeqKey::Len(sequence) => self.len(sequence).map_or(0, |len| len as i128),
            SeqKey::Read(_) => 0,
        }
    }
}

/// The `increment_decimal` steps from serial `from` to serial `to`; `None` when `to` is smaller
/// or not reached.
fn serial_steps(from: &str, to: &str) -> Option<u64> {
    let below = |a: &str, b: &str| (a.len(), a) < (b.len(), b);
    let mut current = from.to_string();
    let mut steps = 0;
    while current != to {
        if !below(&current, to) {
            return None;
        }
        current = crate::game::interaction::increment_decimal(&current)?;
        steps += 1;
    }
    Some(steps)
}

/// Where a numeric operand is stored.
pub(crate) enum ReadingRef<'a> {
    U32(&'a mut u32),
    U64(&'a mut u64),
    Usize(&'a mut usize),
    I32(&'a mut i32),
    I64(&'a mut i64),
}

/// The resource kind a recorded amount belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ResourceKey {
    Life,
    Energy,
    Counters,
}

/// A resource balance a reading reads or an amount moves: whose, and of what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Balance {
    Life(PlayerId),
    /// CR 122.1: counters with the same name are interchangeable, so an object holds one balance
    /// per kind.
    Counters(ObjectId, CounterType),
    /// CR 107.14 + CR 122.1: a player's energy counters.
    Energy(PlayerId),
    /// CR 122.1: counters of one kind on a player.
    PlayerCounters(PlayerId, PlayerCounterKind),
}

/// What a recorded amount changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AmountSubject {
    /// A balance, with the sign the amount moves it by as the amount rises.
    Balance(Balance, i128),
    /// CR 120.1: damage dealt to the recipient, whose results are recorded as their own amounts.
    Damage(TargetRef),
}

impl AmountSubject {
    /// The resource kind the amount belongs to.
    fn key(&self) -> ResourceKey {
        match self {
            Self::Balance(Balance::Life(_), _) | Self::Damage(_) => ResourceKey::Life,
            Self::Balance(Balance::Energy(_), _) => ResourceKey::Energy,
            Self::Balance(Balance::Counters(..) | Balance::PlayerCounters(..), _) => {
                ResourceKey::Counters
            }
        }
    }
}

impl Balance {
    /// The balance on `state`, on `incarnation` of its object when it names one; `None` when its
    /// holder is absent there.
    fn read(&self, state: &GameState, incarnation: Option<u64>) -> Option<i128> {
        let player = |id: &PlayerId| state.players.iter().find(|player| player.id == *id);
        match self {
            Self::Life(id) => player(id).map(|player| i128::from(player.life)),
            Self::Energy(id) => player(id).map(|player| i128::from(player.energy)),
            Self::PlayerCounters(id, kind) => {
                player(id).map(|player| i128::from(player.player_counter(kind)))
            }
            Self::Counters(id, kind) => state
                .objects
                .get(id)
                .filter(|obj| incarnation.is_none_or(|incarnation| obj.incarnation == incarnation))
                .map(|obj| {
                    i128::from(
                        obj.counters(Reader::Outside)
                            .get(kind)
                            .copied()
                            .unwrap_or(0),
                    )
                }),
        }
    }
}

/// A sequence the state keeps, which a reading indexes, takes a position in, or measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Sequence {
    ZoneChanges,
    BattlefieldEntries,
    Sacrificed,
    DamageDealt,
    PlayerActions,
    Stack,
    DeferredTriggers,
    DelayedTriggers,
    TransientEffects,
    Restrictions,
    Shields,
    /// CR 400.1: a zone, in its holder's container.
    Zone(Zone, PlayerId),
    SpellsCastThisTurn(PlayerId),
    SpellsCastThisGame(PlayerId),
    ActivationsThisTurn(PlayerId),
    CardsDrawnThisTurn(PlayerId),
    CyclesThisGame(PlayerId),
    /// The timestamp allocator's mark, which a truncated timestamp is drawn below.
    Timestamps,
}

impl Sequence {
    fn len(self, state: &GameState) -> usize {
        match self {
            Self::ZoneChanges => state.zone_changes_this_turn.len(),
            Self::BattlefieldEntries => state.battlefield_entries_this_turn.len(),
            Self::Sacrificed => state.sacrificed_permanents_this_turn.len(),
            Self::DamageDealt => state.damage_dealt_this_turn.len(),
            Self::PlayerActions => state.player_actions_this_turn.len(),
            Self::Stack => state.stack.len(),
            Self::DeferredTriggers => state.deferred_triggers.len(),
            Self::DelayedTriggers => state.delayed_triggers.len(),
            Self::TransientEffects => state.transient_continuous_effects.len(),
            Self::Restrictions => state.restrictions.len(),
            Self::Shields => state.pending_damage_replacements.len(),
            Self::Zone(zone, owner) => crate::game::zones::zone_container_len(state, zone, owner),
            Self::SpellsCastThisTurn(player) => state
                .spells_cast_this_turn_by_player
                .get(&player)
                .map_or(0, im::Vector::len),
            Self::SpellsCastThisGame(player) => state
                .spells_cast_this_game_by_player
                .get(&player)
                .map_or(0, im::Vector::len),
            Self::ActivationsThisTurn(player) => state
                .abilities_activated_this_turn_by_player
                .get(&player)
                .map_or(0, im::Vector::len),
            Self::CardsDrawnThisTurn(player) => {
                state.cards_drawn_this_turn.get(&player).map_or(0, Vec::len)
            }
            Self::CyclesThisGame(player) => state
                .cycles_completed_this_game_by_player
                .get(&player)
                .map_or(0, im::Vector::len),
            Self::Timestamps => usize::try_from(state.next_timestamp).unwrap_or(usize::MAX),
        }
    }

    /// Every sequence `state` keeps.
    fn all(state: &GameState) -> impl Iterator<Item = Self> + '_ {
        const ZONES: [Zone; 7] = [
            Zone::Library,
            Zone::Hand,
            Zone::Graveyard,
            Zone::Battlefield,
            Zone::Stack,
            Zone::Exile,
            Zone::Command,
        ];
        [
            Self::ZoneChanges,
            Self::BattlefieldEntries,
            Self::Sacrificed,
            Self::DamageDealt,
            Self::PlayerActions,
            Self::Stack,
            Self::DeferredTriggers,
            Self::DelayedTriggers,
            Self::TransientEffects,
            Self::Restrictions,
            Self::Shields,
            Self::Timestamps,
        ]
        .into_iter()
        .chain(state.players.iter().flat_map(|player| {
            let id = player.id;
            ZONES
                .into_iter()
                .map(move |zone| Self::Zone(zone, id))
                .chain([
                    Self::SpellsCastThisTurn(id),
                    Self::SpellsCastThisGame(id),
                    Self::ActivationsThisTurn(id),
                    Self::CardsDrawnThisTurn(id),
                    Self::CyclesThisGame(id),
                ])
        }))
    }
}

/// An object characteristic a reading reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Characteristic {
    Power,
    Toughness,
    BasePower,
    BaseToughness,
    Intensity,
    MarkedDamage,
    Transformations,
}

/// A frame quantity a reading reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Count {
    Length(Sequence),
    /// The characteristic of the object the frame holds under that id.
    Characteristic(ObjectId, Characteristic),
    TurnTally(ResolvedTurnTally),
    LoopDecision(ResolvedLoopDecisionCounter),
    /// CR 603.2h: how many times this turn the trigger fired.
    TriggerFires(TriggerDefinitionRef),
    SpellsCastThisTurn,
    SpellsCastThisGame(PlayerId),
    ActivationsThisTurn(AbilityUsageKey),
    ActivationsThisGame(AbilityUsageKey),
    CrimesThisTurn(PlayerId),
    DrawsThisTurn(PlayerId),
    DrawsThisStep(PlayerId),
    /// CR 508.3a: how many times this turn the object's incarnation was declared as an attacker.
    AttackDeclarations(ObjectId, u64),
}

impl Count {
    /// The quantity on `state`; `None` when its subject is absent there.
    fn read(&self, state: &GameState) -> Option<i128> {
        let player = |id: &PlayerId| state.players.iter().find(|player| player.id == *id);
        match self {
            Self::Length(sequence) => Some(sequence.len(state) as i128),
            Self::Characteristic(id, characteristic) => {
                let obj = state.objects.get(id)?;
                match characteristic {
                    Characteristic::Power => obj.power(Reader::Outside).map(i128::from),
                    Characteristic::Toughness => obj.toughness(Reader::Outside).map(i128::from),
                    Characteristic::BasePower => {
                        obj.copiable_base_power(Reader::Outside).map(i128::from)
                    }
                    Characteristic::BaseToughness => {
                        obj.copiable_base_toughness(Reader::Outside).map(i128::from)
                    }
                    Characteristic::Intensity => Some(i128::from(obj.intensity)),
                    Characteristic::MarkedDamage => {
                        Some(i128::from(obj.damage_marked(Reader::Outside)))
                    }
                    Characteristic::Transformations => Some(i128::from(obj.transformation_count)),
                }
            }
            Self::TurnTally(tally) => Some(i128::from(crate::game::ledger::turn_tally_count(
                state, *tally,
            ))),
            Self::LoopDecision(counter) => Some(i128::from(
                crate::game::ledger::loop_decision_count(&state.loop_decision_tally, *counter),
            )),
            Self::TriggerFires(trigger) => Some(i128::from(
                state
                    .trigger_fire_counts_this_turn
                    .get(trigger)
                    .copied()
                    .unwrap_or(0),
            )),
            Self::SpellsCastThisTurn => Some(i128::from(state.spells_cast_this_turn)),
            Self::SpellsCastThisGame(id) => Some(i128::from(
                state.spells_cast_this_game.get(id).copied().unwrap_or(0),
            )),
            Self::ActivationsThisTurn(key) => Some(i128::from(
                state
                    .activated_abilities_this_turn
                    .get(key)
                    .copied()
                    .unwrap_or(0),
            )),
            Self::ActivationsThisGame(key) => Some(i128::from(
                state
                    .activated_abilities_this_game
                    .get(key)
                    .copied()
                    .unwrap_or(0),
            )),
            Self::CrimesThisTurn(id) => {
                player(id).map(|p| i128::from(p.crimes_committed_this_turn))
            }
            Self::DrawsThisTurn(id) => player(id).map(|p| i128::from(p.cards_drawn_this_turn)),
            Self::DrawsThisStep(id) => player(id).map(|p| i128::from(p.cards_drawn_this_step)),
            Self::AttackDeclarations(id, incarnation) => Some(
                crate::game::combat::attack_declarations_this_turn(state, *id, *incarnation)
                    as i128,
            ),
        }
    }
}

/// CR 608.2c: the register a later "that much" or "excess" reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Register {
    Amount,
    Excess,
}

impl Register {
    fn read(self, state: &GameState) -> Option<i32> {
        match self {
            Self::Amount => state.last_effect_amount,
            Self::Excess => state.last_effect_excess_amount,
        }
    }
}

/// What a reading reads, which decides how it moves when its slice is re-based onto another
/// repetition's start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadingSubject {
    /// A balance, on the named incarnation of its object when it names one.
    Balance(Balance, Option<u64>),
    /// An index into an append-only sequence.
    Sequence(Sequence),
    /// A position in a sequence entries leave, with the entry's minted id when it has one.
    Position(Sequence, Option<(Allocator, u64)>),
    Count(Count),
    Register(Register),
    /// An amount the same repetition applies, reported.
    Reports,
    /// The run's repetition index.
    Repetition,
    /// A value the repetition's own shape fixes.
    Fixed,
}

/// The sequence a recorded row belongs to, and what a reading of its index reads.
pub(crate) trait RowSequence {
    const SEQUENCE: Sequence;
    /// The authority that orders a withdrawal of these rows.
    const ORDER: ListOrder = ListOrder::Unordered;

    /// The subject of a reading of this row's index.
    fn subject(&self) -> ReadingSubject;
}

impl RowSequence for ZoneChangeRecord {
    const SEQUENCE: Sequence = Sequence::ZoneChanges;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Sequence(Self::SEQUENCE)
    }
}

impl RowSequence for BattlefieldEntryRecord {
    const SEQUENCE: Sequence = Sequence::BattlefieldEntries;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Sequence(Self::SEQUENCE)
    }
}

impl RowSequence for TransientContinuousEffect {
    const SEQUENCE: Sequence = Sequence::TransientEffects;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Position(Self::SEQUENCE, Some((Allocator::ContinuousEffect, self.id)))
    }
}

impl RowSequence for GameRestriction {
    const SEQUENCE: Sequence = Sequence::Restrictions;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Position(Self::SEQUENCE, None)
    }
}

impl RowSequence for ReplacementDefinition {
    const SEQUENCE: Sequence = Sequence::Shields;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Position(Self::SEQUENCE, None)
    }
}

impl RowSequence for DelayedTrigger {
    const SEQUENCE: Sequence = Sequence::DelayedTriggers;

    fn subject(&self) -> ReadingSubject {
        let entry = match &self.provenance {
            DelayedInstallIdentity::ReceiptEligible(origin) => {
                Some((Allocator::DelayedTriggerInstance, origin.instance.0))
            }
            DelayedInstallIdentity::LegacyDelayed => None,
        };
        ReadingSubject::Position(Self::SEQUENCE, entry)
    }
}

impl RowSequence for PendingTriggerContext {
    const SEQUENCE: Sequence = Sequence::DeferredTriggers;
    const ORDER: ListOrder = ListOrder::Queue;

    fn subject(&self) -> ReadingSubject {
        ReadingSubject::Position(
            Self::SEQUENCE,
            Some((Allocator::Timestamp, u64::from(self.pending.timestamp))),
        )
    }
}

/// One operand a slice records, by how it moves from one repetition to the next.
pub(crate) enum Operand<'a> {
    /// Drawn from an allocator: minted in the repetition when at or above its mark.
    Id(Allocator, &'a mut u64),
    Object(&'a mut ObjectId, Holder),
    /// The incarnation of the named object, as recorded before the object's id is visited.
    Incarnation(ObjectId, &'a mut u64),
    /// A count or magnitude read off the state, with what it reads.
    Reading(ReadingSubject, ReadingRef<'a>),
    /// A recorded change to a resource, with what it changes.
    Amount(AmountSubject, ReadingRef<'a>),
    /// The named object's card characteristics in a zone-change record follow, up to the
    /// record's `CardSnapshotEnd`.
    CardSnapshot(ObjectId),
    /// The record whose card characteristics end here.
    CardSnapshotEnd(&'a mut ZoneChangeRecord),
    /// A vector its producer keeps in id order, visited after its operands.
    IdSorted(IdSorted<'a>),
    /// What a prompt offers, derived from the state when it asks: condition 1 compares the
    /// choices made (CR 732.2a), not these, and takes the second repetition's.
    Offered(&'a mut dyn OfferedValue),
    /// CR 705.1 + CR 706.2: a coin flip's or die roll's receipt, whose result and generator span
    /// are the lookahead's draw for the repetition the slice is moved to.
    Receipt(&'a mut ResolvedRandomDrawCommand),
    /// A list's elements follow, up to its `List`.
    ListOpen,
    /// The list whose elements end here.
    List(ListCarrier<'a>),
    /// A slot holding what a trigger read from its source, after the slot's own operands.
    SourceRead(SourceValue<'a>),
}

/// Who scopes an object operand's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holder {
    /// The record that carries it.
    Record,
    /// The mana unit with this pip, whose source it is.
    Unit(ManaPipId),
    /// A payment record's copy of the source of a unit it spent, which names no unit.
    Payment,
}

/// A prompt's offered choice set or snapshot, of any type.
pub(crate) trait OfferedValue {
    fn value(&self) -> Box<dyn std::any::Any>;
    fn assign(&mut self, value: Box<dyn std::any::Any>) -> bool;
}

impl<T: Clone + 'static> OfferedValue for T {
    fn value(&self) -> Box<dyn std::any::Any> {
        Box::new(self.clone())
    }

    fn assign(&mut self, value: Box<dyn std::any::Any>) -> bool {
        match value.downcast::<T>() {
            Ok(value) => {
                *self = *value;
                true
            }
            Err(_) => false,
        }
    }
}

/// Writes `from`'s offered values over `onto`'s in walk order; false when their kinds differ.
fn take_offered(onto: &mut RepetitionSlice, from: &RepetitionSlice) -> bool {
    let mut values = Vec::new();
    from.clone().operands(&mut |operand| {
        if let Operand::Offered(offered) = operand {
            values.push(offered.value());
        }
    });
    let mut values = values.into_iter();
    let mut kinds_match = true;
    onto.operands(&mut |operand| {
        if let Operand::Offered(offered) = operand {
            kinds_match &= values.next().is_some_and(|value| offered.assign(value));
        }
    });
    kinds_match && values.next().is_none()
}

/// Whether `state`'s prompt offers nothing, as a repetition boundary's must for no taken offer
/// to outlive the slice that carries it.
fn offers_nothing(state: &GameState) -> bool {
    let mut prompt = state.waiting_for.clone();
    let mut none = true;
    prompt.operands(&mut |operand| none &= !matches!(operand, Operand::Offered(_)));
    none
}

/// A vector whose producer sorts it by id, which an advanced id can leave out of order.
pub(crate) enum IdSorted<'a> {
    /// `CombatParticipation::capture`'s attackers and blockers, and the halt's involved objects.
    Objects(&'a mut Vec<ObjectId>),
    /// `combat::live_block_pairs_of`'s pairs.
    BlockPairs(&'a mut Vec<BlockHistoryPair>),
    /// `ledger::tracked_set_row`'s causes, keyed by member.
    Causes(&'a mut Vec<(ObjectId, ThisWayCause)>),
    /// `ledger::tracked_set_row`'s origins, keyed by member.
    Origins(&'a mut Vec<(ObjectId, TrackedMemberOrigin)>),
}

impl IdSorted<'_> {
    fn restore(self) {
        match self {
            Self::Objects(ids) => ids.sort_unstable(),
            Self::BlockPairs(pairs) => pairs.sort_unstable(),
            Self::Causes(causes) => causes.sort_unstable_by_key(|(id, _)| *id),
            Self::Origins(origins) => origins.sort_unstable_by_key(|(id, _)| *id),
        }
    }
}

/// Puts each id-sorted vector of `value` back in its producer's order. Runs only once an advance
/// is complete, since `advance_values` pairs plan steps with value slots by walk position.
fn restore_producer_order(value: &mut impl AdvanceOperands) {
    value.operands(&mut |operand| {
        if let Operand::IdSorted(sorted) = operand {
            sorted.restore();
        }
    });
}

/// The authority that orders a list's elements, declared where the walk visits the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListOrder {
    /// The deferred trigger queue: the controller's last order answer for the sources it placed,
    /// else the collection's placement key.
    Queue,
    /// An order prompt's triggers, in their queue rows' collection order.
    Prompt,
    /// Stack pushes, in push order.
    Pushed,
    /// Target lists, in the battlefield scan's order.
    Battlefield,
    /// An order answer's indices into its prompt.
    AnswerIndices,
    /// CR 603.3b: a trigger-ordering template's sources and pins, by the last order answer.
    OrderAnswer,
    /// No declared authority.
    Unordered,
}

/// A walked list, with the authority that orders it.
pub(crate) struct ListCarrier<'a> {
    pub(crate) order: ListOrder,
    pub(crate) list: &'a mut dyn ListEdit,
}

/// A list's elements, of any type, read and edited by position.
pub(crate) trait ListEdit {
    fn element_count(&self) -> usize;
    fn element(&self, at: usize) -> &dyn std::any::Any;
    fn element_operands(&mut self, at: usize, f: &mut dyn FnMut(Operand<'_>));
    /// Keeps the elements `keep` marks, in order.
    fn retain(&mut self, keep: &[bool]);
    /// Inserts a copy of the element at `from` before the element at `at`.
    fn insert_copy(&mut self, at: usize, from: usize);
    /// Inserts a clone of `element` before the element at `at`; `false` when the list holds
    /// another type.
    fn insert_element(&mut self, at: usize, element: &dyn std::any::Any) -> bool;
    /// The list as indices, for an order answer.
    fn indices(&mut self) -> Option<&mut Vec<usize>> {
        None
    }
}

/// `ListEdit` for a sequence type with `len`, indexing, `retain` and `insert`.
macro_rules! sequence_list_edit {
    ($($sequence:ident)::+) => {
        impl<T: AdvanceOperands + Clone + 'static> ListEdit for $($sequence)::+<T> {
            fn element_count(&self) -> usize {
                self.len()
            }

            fn element(&self, at: usize) -> &dyn std::any::Any {
                &self[at]
            }

            fn element_operands(&mut self, at: usize, mut f: &mut dyn FnMut(Operand<'_>)) {
                self[at].operands(&mut f);
            }

            fn retain(&mut self, keep: &[bool]) {
                let mut keep = keep.iter();
                $($sequence)::+::retain(self, |_| keep.next().copied().unwrap_or(true));
            }

            fn insert_copy(&mut self, at: usize, from: usize) {
                let copy = self[from].clone();
                self.insert(at, copy);
            }

            fn insert_element(&mut self, at: usize, element: &dyn std::any::Any) -> bool {
                element
                    .downcast_ref::<T>()
                    .map(|element| self.insert(at, element.clone()))
                    .is_some()
            }
        }
    };
}

sequence_list_edit!(Vec);
sequence_list_edit!(im::Vector);

impl ListEdit for Vec<usize> {
    fn element_count(&self) -> usize {
        self.len()
    }

    fn element(&self, at: usize) -> &dyn std::any::Any {
        &self[at]
    }

    fn element_operands(&mut self, _: usize, _: &mut dyn FnMut(Operand<'_>)) {}

    fn retain(&mut self, keep: &[bool]) {
        let mut keep = keep.iter();
        Vec::retain(self, |_| keep.next().copied().unwrap_or(true));
    }

    fn insert_copy(&mut self, at: usize, from: usize) {
        self.insert(at, self[from]);
    }

    fn insert_element(&mut self, at: usize, element: &dyn std::any::Any) -> bool {
        element
            .downcast_ref::<usize>()
            .map(|element| self.insert(at, *element))
            .is_some()
    }

    fn indices(&mut self) -> Option<&mut Vec<usize>> {
        Some(self)
    }
}

/// Walks `list`'s elements between the carrier's operands, `order` its authority.
fn listed<T: AdvanceOperands + Clone + 'static>(
    list: &mut Vec<T>,
    order: ListOrder,
    f: &mut impl FnMut(Operand<'_>),
) {
    f(Operand::ListOpen);
    list.iter_mut().for_each(|value| value.operands(f));
    f(Operand::List(ListCarrier { order, list }));
}

/// A slot holding a value the trigger collection or push read from a trigger's source.
pub(crate) enum SourceValue<'a> {
    Definition(&'a mut TriggerDefinitionRef),
    /// A collected trigger's timestamp: its source's entered turn.
    EnteredTurn(ObjectId, &'a mut u32),
    Id(&'a mut ObjectId),
    Reference(&'a mut ObjectIncarnationRef),
    /// A triggered ability built from its source's context.
    Ability(&'a mut ResolvedAbility),
}

/// The operand-advance authority: every operand a slice record carries, in a fixed order.
/// Destructuring is exhaustive, so a new field fails to compile until classified; a field bound
/// `_` is compared whole, so a difference there refuses the delta.
pub(crate) trait AdvanceOperands {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>));
}

impl<T: AdvanceOperands> AdvanceOperands for Option<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        if let Some(value) = self {
            value.operands(f);
        }
    }
}

impl<T: AdvanceOperands + Clone + 'static> AdvanceOperands for Vec<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        listed(self, ListOrder::Unordered, f);
    }
}

impl<T: AdvanceOperands> AdvanceOperands for Box<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        self.as_mut().operands(f);
    }
}

impl AdvanceOperands for ObjectId {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Object(self, Holder::Record));
    }
}

impl AdvanceOperands for ObjectIncarnationRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            incarnation,
        } = self;
        f(Operand::Incarnation(*object_id, incarnation));
        f(Operand::Object(object_id, Holder::Record));
    }
}

impl AdvanceOperands for ResolvedCommandOrdinal {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::CommandOrdinal, &mut self.0));
    }
}

impl AdvanceOperands for SettlementNodeOrdinal {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::NodeOrdinal, &mut self.0));
    }
}

impl AdvanceOperands for ManaPipId {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::Pip, &mut self.0));
    }
}

fn reading(f: &mut impl FnMut(Operand<'_>), subject: ReadingSubject, value: ReadingRef<'_>) {
    f(Operand::Reading(subject, value));
}

impl AdvanceOperands for RulesExecutionNodeRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Proposal(ordinal) | Self::PlayerLeave(ordinal) => ordinal.operands(f),
            Self::ActivatedMana(ordinal)
            | Self::TriggeredMana(ordinal)
            | Self::Payment(ordinal) => ordinal.operands(f),
        }
    }
}

impl AdvanceOperands for ManaPaymentRecipient {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Object(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for TriggerDefinitionRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            occurrence: _,
        } = self;
        source.operands(f);
        f(Operand::SourceRead(SourceValue::Definition(self)));
    }
}

impl AdvanceOperands for RulesExecutionNodeKind {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Proposal | Self::PlayerLeave => {}
            Self::ActivatedMana { source } => source.operands(f),
            Self::TriggeredMana { source, trigger } => {
                source.operands(f);
                trigger.operands(f);
            }
            Self::Payment {
                payer: _,
                recipient,
            } => recipient.operands(f),
        }
    }
}

impl AdvanceOperands for SettlementNode {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            ordinal,
            identity,
            kind,
            caused_by,
            depends_on,
            bundle_parent,
            produced_pips,
            spent_pips,
            journal_ordinals,
        } = self;
        ordinal.operands(f);
        identity.operands(f);
        kind.operands(f);
        caused_by.operands(f);
        depends_on.operands(f);
        bundle_parent.operands(f);
        produced_pips.operands(f);
        spent_pips.operands(f);
        journal_ordinals.operands(f);
    }
}

impl AdvanceOperands for ManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            color: _,
            source_id,
            pip_id,
            supertype: _,
            source_could_produce_two_or_more_colors: _,
            restrictions: _,
            grants: _,
            expiry: _,
        } = self;
        f(Operand::Object(source_id, Holder::Unit(*pip_id)));
        pip_id.operands(f);
    }
}

impl AdvanceOperands for ProducedManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { unit, producer } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for SpentManaUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            unit,
            producer,
            payment,
            recipient,
        } = self;
        unit.operands(f);
        producer.operands(f);
        payment.operands(f);
        recipient.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaInsertCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            unit,
            producer,
        } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaSpentUnit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { unit, producer } = self;
        unit.operands(f);
        producer.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaSpendCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            payer: _,
            recipient,
            payment,
            units,
        } = self;
        recipient.operands(f);
        payment.operands(f);
        units.operands(f);
    }
}

impl AdvanceOperands for ResolvedPlayerEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player,
            edit,
            cause,
        } = self;
        match edit {
            // The deltas are signed, so each rises as its balance does.
            ResolvedPlayerEdit::Life { delta } => f(Operand::Amount(
                AmountSubject::Balance(Balance::Life(*player), 1),
                ReadingRef::I32(delta),
            )),
            ResolvedPlayerEdit::Energy { delta } => f(Operand::Amount(
                AmountSubject::Balance(Balance::Energy(*player), 1),
                ReadingRef::I32(delta),
            )),
            ResolvedPlayerEdit::Counter { kind, delta } => f(Operand::Amount(
                AmountSubject::Balance(Balance::PlayerCounters(*player, *kind), 1),
                ReadingRef::I32(delta),
            )),
            ResolvedPlayerEdit::Speed { old: _, new: _ } => {}
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            edit,
            cause,
        } = self;
        object.operands(f);
        match edit {
            ResolvedObjectEdit::Status {
                status: _,
                expected_old: _,
                new: _,
            } => {}
            // Each amount advances by its measured stride; an old amount the state does not hold
            // refuses at the applier.
            ResolvedObjectEdit::MarkedDamage { expected_old, new } => {
                let damage = Count::Characteristic(object.object_id, Characteristic::MarkedDamage);
                reading(
                    f,
                    ReadingSubject::Count(damage.clone()),
                    ReadingRef::U32(expected_old),
                );
                reading(f, ReadingSubject::Count(damage), ReadingRef::U32(new));
            }
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectCounterCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            counter_type,
            expected_old,
            edit,
            cause,
        } = self;
        object.operands(f);
        let balance = Balance::Counters(object.object_id, counter_type.clone());
        f(Operand::Reading(
            ReadingSubject::Balance(balance.clone(), Some(object.incarnation)),
            ReadingRef::U32(expected_old),
        ));
        let (count, sign) = match edit {
            ResolvedObjectCounterEdit::Add { actor: _, count } => (count, 1),
            ResolvedObjectCounterEdit::Remove { count } => (count, -1),
        };
        f(Operand::Amount(
            AmountSubject::Balance(balance, sign),
            ReadingRef::U32(count),
        ));
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectTransformCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_old_transformed: _,
            resulting_transformed: _,
            resulting_timestamp,
            resulting_transformation_count,
            cause,
        } = self;
        object.operands(f);
        f(Operand::Id(Allocator::Timestamp, resulting_timestamp));
        reading(
            f,
            ReadingSubject::Count(Count::Characteristic(
                object.object_id,
                Characteristic::Transformations,
            )),
            ReadingRef::U32(resulting_transformation_count),
        );
        cause.operands(f);
    }
}

impl AdvanceOperands for AttachTarget {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Object(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for ResolvedAttachmentCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            attachment,
            expected_old_host,
            resulting_host,
            resulting_timestamp,
            cause,
        } = self;
        attachment.operands(f);
        expected_old_host.operands(f);
        resulting_host.operands(f);
        if let Some(timestamp) = resulting_timestamp {
            f(Operand::Id(Allocator::Timestamp, timestamp));
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for AttackTarget {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Planeswalker(object) | Self::Battle(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for AttackerInfo {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            defending_player: _,
            attack_target,
            blocked: _,
            band_id: _,
        } = self;
        object_id.operands(f);
        attack_target.operands(f);
    }
}

impl AdvanceOperands for DamageAssignment {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { target, amount } = self;
        match target {
            DamageTarget::Object(object) => object.operands(f),
            DamageTarget::Player(_) => {}
        }
        reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
    }
}

impl AdvanceOperands for CombatParticipation {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            attacking,
            blocking,
            blocked_by,
            damage_assignments,
            attacked_by,
            outgoing_attack_target_identity,
        } = self;
        attacking.operands(f);
        blocking.operands(f);
        blocked_by.operands(f);
        f(Operand::IdSorted(IdSorted::Objects(blocked_by)));
        damage_assignments.operands(f);
        attacked_by.operands(f);
        f(Operand::IdSorted(IdSorted::Objects(attacked_by)));
        if let Some(identity) = outgoing_attack_target_identity {
            identity.operands(f);
        }
    }
}

impl AdvanceOperands for ResolvedCombatMembershipCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            edit,
            cause,
        } = self;
        object.operands(f);
        match edit {
            ResolvedCombatMembershipEdit::Attack {
                resulting_defending_player: _,
                resulting_attack_target,
                resulting_attack_target_identity,
            } => {
                resulting_attack_target.operands(f);
                resulting_attack_target_identity.operands(f);
            }
            ResolvedCombatMembershipEdit::Block {
                resulting_attacker,
                expected_attacker_blocked: _,
            } => resulting_attacker.operands(f),
            ResolvedCombatMembershipEdit::MarkBlocked => {}
            ResolvedCombatMembershipEdit::Remove {
                expected_participation,
            } => expected_participation.operands(f),
            ResolvedCombatMembershipEdit::RetireAttacked {
                expected_attacked_by,
            } => expected_attacked_by.operands(f),
            ResolvedCombatMembershipEdit::Reselect {
                expected_attack_target,
                expected_attack_target_identity,
                resulting_defending_player: _,
                resulting_attack_target,
                resulting_attack_target_identity,
            } => {
                expected_attack_target.operands(f);
                expected_attack_target_identity.operands(f);
                resulting_attack_target.operands(f);
                resulting_attack_target_identity.operands(f);
            }
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedControllerOverrideCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_old_base_controller: _,
            expected_old_controller: _,
            resulting_controller: _,
            zone_change_index,
            battlefield_entry_index,
            cause,
        } = self;
        object.operands(f);
        if let Some(index) = zone_change_index {
            reading(
                f,
                ReadingSubject::Sequence(Sequence::ZoneChanges),
                ReadingRef::Usize(index),
            );
        }
        if let Some(index) = battlefield_entry_index {
            reading(
                f,
                ReadingSubject::Sequence(Sequence::BattlefieldEntries),
                ReadingRef::Usize(index),
            );
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectProvenanceCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            edit,
            cause,
        } = self;
        object.operands(f);
        match edit {
            ObjectProvenanceEdit::EntrySource { old, new } => {
                old.operands(f);
                new.operands(f);
            }
            ObjectProvenanceEdit::Cast { old, new } => {
                old.operands(f);
                new.operands(f);
            }
            ObjectProvenanceEdit::EntryGroup { old, new } => {
                for timestamp in [old.as_mut(), new.as_mut()].into_iter().flatten() {
                    f(Operand::Id(Allocator::Timestamp, timestamp));
                }
            }
            ObjectProvenanceEdit::PlayedFrom { old: _, new: _ }
            | ObjectProvenanceEdit::Discarded { old: _, new: _ } => {}
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for CastStamp {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            cast_from_zone: _,
            cast_controller: _,
            cost_x_paid: _,
            convoked_creatures,
            kickers_paid: _,
            gift_recipient: _,
            chosen_modes: _,
            additional_cost_payments: _,
            additional_cost_payment_count: _,
            cast_timing_permission: _,
            cast_permission_enter_tapped: _,
            cast_variant_paid: _,
            phyrexian_life_paid: _,
            fused_split_spell: _,
            mana_spent_to_cast: _,
            mana_spent_to_cast_amount: _,
            colors_spent_to_cast: _,
            mana_spent_source_snapshots,
            cast_cost_paid_object,
            spell_announcement,
            cast_occurrence,
            cast_spell_keywords: _,
            cast_casualty_grant_sources,
            cast_face_committed: _,
        } = self;
        convoked_creatures.operands(f);
        mana_spent_source_snapshots.operands(f);
        cast_cost_paid_object.operands(f);
        spell_announcement.operands(f);
        cast_occurrence.operands(f);
        cast_casualty_grant_sources.operands(f);
    }
}

impl AdvanceOperands for BattlefieldEntryRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            name: _,
            core_types: _,
            subtypes: _,
            supertypes: _,
            colors: _,
            keywords: _,
            controller: _,
            face_state: _,
            token_status: _,
        } = self;
        object_id.operands(f);
    }
}

impl<T: AdvanceOperands + RowSequence> AdvanceOperands for ResolvedRowRewrite<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            index,
            expected_old,
            resulting,
        } = self;
        reading(f, expected_old.subject(), ReadingRef::Usize(index));
        expected_old.operands(f);
        resulting.operands(f);
    }
}

impl AdvanceOperands for ResolvedZoneRecordCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { edit, cause } = self;
        match edit {
            ResolvedZoneRecordEdit::Append {
                record,
                battlefield_entry,
                expected_index,
            } => {
                record.operands(f);
                battlefield_entry.operands(f);
                reading(
                    f,
                    ReadingSubject::Sequence(Sequence::ZoneChanges),
                    ReadingRef::Usize(expected_index),
                );
            }
            ResolvedZoneRecordEdit::Sacrificed {
                record,
                player: _,
                expected_len,
            } => {
                record.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(Sequence::Sacrificed)),
                    ReadingRef::U32(expected_len),
                );
            }
            ResolvedZoneRecordEdit::ObservationSettled {
                position,
                observation,
            } => {
                reading(
                    f,
                    ReadingSubject::Sequence(Sequence::ZoneChanges),
                    ReadingRef::Usize(position),
                );
                observation.operands(f);
            }
            ResolvedZoneRecordEdit::IncarnationAdvanced { object, step: _ } => object.operands(f),
            ResolvedZoneRecordEdit::Rewrite {
                zone_change,
                battlefield_entry,
            } => {
                zone_change.operands(f);
                battlefield_entry.operands(f);
            }
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedManaPoolEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            units,
            cause,
        } = self;
        for ResolvedPoolUnitEdit { old, edit } in units {
            old.operands(f);
            match edit {
                PoolUnitEdit::Lost => {}
                PoolUnitEdit::Reshaped(new) => new.operands(f),
            }
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedObjectCeaseCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            expected_zone: _,
            owner: _,
            cause,
        } = self;
        object.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedPlayerLeaveCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { player: _, cause } = self;
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedTokenCreationCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            owner: _,
            entry_timestamp,
            entry_turn: _,
            body,
            resulting_tapped: _,
            entry_choices: _,
            resulting_next_object_id,
            entry_zone: _,
            cause,
        } = self;
        object.operands(f);
        f(Operand::Id(Allocator::Timestamp, entry_timestamp));
        f(Operand::Id(Allocator::Object, resulting_next_object_id));
        cause.operands(f);
        // The body is compared whole; a copy of the trigger's own source names it here.
        if let crate::types::resolved_commands::ResolvedTokenBody::Copy { copy, .. } = body {
            f(Operand::SourceRead(SourceValue::Id(&mut copy.source_id)));
            if let Some(donor) = &mut copy.donor {
                f(Operand::SourceRead(SourceValue::Reference(donor)));
            }
        }
    }
}

impl AdvanceOperands for ResolvedInformationCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            occurrences,
            audience: _,
            lifetime,
            edit: _,
            cause,
        } = self;
        occurrences.operands(f);
        match lifetime {
            ResolvedInformationLifetime::UntilStackObjectLeaves { stack_entry } => {
                stack_entry.operands(f)
            }
            ResolvedInformationLifetime::UntilActionBoundary
            | ResolvedInformationLifetime::UntilZoneChange => {}
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for SpellCastRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            linked_exile,
            name: _,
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
            prepared_copy_source,
        } = self;
        linked_exile.operands(f);
        spell_object_id.operands(f);
        prepared_copy_source.operands(f);
    }
}

impl AdvanceOperands for AbilityUsageKey {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            provenance,
            description: _,
            fingerprint: _,
            grant_chain,
        } = self;
        source.operands(f);
        provenance.operands(f);
        grant_chain.operands(f);
    }
}

impl AdvanceOperands for AttachmentSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            identity,
            controller: _,
            kind: _,
        } = self;
        object_id.operands(f);
        identity.operands(f);
    }
}

/// A reading of each present characteristic of `object`.
fn characteristics<const N: usize>(
    f: &mut impl FnMut(Operand<'_>),
    object: ObjectId,
    values: [(&mut Option<i32>, Characteristic); N],
) {
    for (value, characteristic) in values {
        if let Some(value) = value {
            reading(
                f,
                ReadingSubject::Count(Count::Characteristic(object, characteristic)),
                ReadingRef::I32(value),
            );
        }
    }
}

/// The operands of `lki`, the last known information of `object`.
fn lki_operands(lki: &mut LKISnapshot, object: ObjectId, f: &mut impl FnMut(Operand<'_>)) {
    let LKISnapshot {
        name: _,
        token_image_ref: _,
        power,
        toughness,
        base_power,
        base_toughness,
        mana_value: _,
        controller: _,
        owner: _,
        card_types: _,
        subtypes: _,
        supertypes: _,
        keywords: _,
        colors: _,
        chosen_attributes: _,
        counters,
        tapped: _,
        is_suspected: _,
        was_prepared: _,
        ring_bearer_of: _,
        attachments,
        produceable_mana_types: _,
        intensity,
    } = lki;
    characteristics(
        f,
        object,
        [
            (power.read_mut(Reader::Outside), Characteristic::Power),
            (
                toughness.read_mut(Reader::Outside),
                Characteristic::Toughness,
            ),
            (
                base_power.read_mut(Reader::Outside),
                Characteristic::BasePower,
            ),
            (
                base_toughness.read_mut(Reader::Outside),
                Characteristic::BaseToughness,
            ),
        ],
    );
    let mut counters: Vec<_> = counters.read_mut(Reader::Outside).iter_mut().collect();
    counters.sort_by(|a, b| a.0.cmp(b.0));
    for (kind, count) in counters {
        f(Operand::Reading(
            ReadingSubject::Balance(Balance::Counters(object, kind.clone()), None),
            ReadingRef::U32(count),
        ));
    }
    attachments.operands(f);
    reading(
        f,
        ReadingSubject::Count(Count::Characteristic(object, Characteristic::Intensity)),
        ReadingRef::U32(intensity),
    );
}

impl AdvanceOperands for ActivationTargetFact {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Player(_) => {}
            Self::Object { id, lki } => {
                id.operands(f);
                lki_operands(lki, *id, f);
            }
        }
    }
}

impl AdvanceOperands for AbilityActivationRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            activator: _,
            source,
            source_lki,
            source_zone: _,
            ability_tag: _,
            is_loyalty_ability: _,
            activation_cost: _,
            targets,
        } = self;
        source.operands(f);
        lki_operands(source_lki, *source, f);
        targets.operands(f);
    }
}

impl AdvanceOperands for DamageRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            source_controller: _,
            target,
            target_controller: _,
            target_incarnation,
            source_incarnation,
            amount,
            is_combat: _,
            source_name: _,
            source_core_types: _,
            source_subtypes: _,
            source_supertypes: _,
            source_keywords: _,
            source_power,
            source_toughness,
            source_colors: _,
            source_mana_value: _,
            source_controller_snapshot: _,
            source_owner: _,
            source_zone: _,
            excess,
        } = self;
        if let Some(incarnation) = source_incarnation {
            f(Operand::Incarnation(*source_id, incarnation));
        }
        source_id.operands(f);
        if let (TargetRef::Object(object), Some(incarnation)) = (&*target, target_incarnation) {
            f(Operand::Incarnation(*object, incarnation));
        }
        match target {
            TargetRef::Object(object) => object.operands(f),
            TargetRef::Player(_) => {}
        }
        // CR 120.3a + CR 120.3c: the life or loyalty damage takes is recorded as its own edit.
        f(Operand::Amount(
            AmountSubject::Damage(target.clone()),
            ReadingRef::U32(amount),
        ));
        characteristics(
            f,
            *source_id,
            [
                (
                    source_power.read_mut(Reader::Outside),
                    Characteristic::Power,
                ),
                (
                    source_toughness.read_mut(Reader::Outside),
                    Characteristic::Toughness,
                ),
            ],
        );
        // CR 120.10: excess damage is the part of the amount past lethal damage, loyalty or
        // defense, so it rises only as the amount does.
        reading(f, ReadingSubject::Reports, ReadingRef::U32(excess));
    }
}

impl AdvanceOperands for PlayerActionKind {
    fn operands(&mut self, _: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::AcceptedOptionalEffect
            | Self::SearchedLibrary
            | Self::Scry
            | Self::Surveil
            | Self::CollectEvidence
            | Self::ShuffledLibrary
            | Self::Proliferate
            | Self::Investigate
            | Self::Forage
            | Self::Draw
            | Self::Discard
            | Self::FaceDilemma => {}
        }
    }
}

impl AdvanceOperands for ResolvedTurnTally {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::AbilityResolved {
                source,
                ability_index: _,
            } => source.operands(f),
            // CR 400.7: the tapped incarnation, an exact object reference.
            Self::ObjectTapped { object } => object.operands(f),
            Self::CounterPlacement { object } => object.operands(f),
            Self::ManaSpentOnSpells { player: _ } | Self::CardsDiscarded { player: _ } => {}
        }
    }
}

/// The operands of `edit`, a ledger edit of `trigger`.
fn trigger_ledger_operands(
    edit: &mut ResolvedTriggerLedgerEdit,
    trigger: &TriggerDefinitionRef,
    f: &mut impl FnMut(Operand<'_>),
) {
    match edit {
        ResolvedTriggerLedgerEdit::OncePerTurn
        | ResolvedTriggerLedgerEdit::OncePerGame
        | ResolvedTriggerLedgerEdit::OncePerOpponentPerTurn { opponent: _ }
        | ResolvedTriggerLedgerEdit::IndicatedActionTaken { player: _ } => {}
        ResolvedTriggerLedgerEdit::MaxTimesPerTurn { expected_old } => reading(
            f,
            ReadingSubject::Count(Count::TriggerFires(trigger.clone())),
            ReadingRef::U32(expected_old),
        ),
        ResolvedTriggerLedgerEdit::BatchedZoneChanges {
            turn_zone_change_keys,
        } => {
            for (_, index) in turn_zone_change_keys {
                reading(
                    f,
                    ReadingSubject::Sequence(Sequence::ZoneChanges),
                    ReadingRef::Usize(index),
                );
            }
        }
    }
}

impl AdvanceOperands for ResolvedLedgerEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { edit, cause } = self;
        match edit {
            ResolvedLedgerEdit::CompletedCycle {
                player,
                record: _,
                expected_history_len,
                stack_entry,
            } => {
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(Sequence::CyclesThisGame(*player))),
                    ReadingRef::Usize(expected_history_len),
                );
                stack_entry.operands(f);
            }
            ResolvedLedgerEdit::SpellCast {
                player,
                record,
                expected_turn_count,
                expected_game_count,
                expected_turn_history_len,
                expected_game_history_len,
            } => {
                record.operands(f);
                let player = *player;
                for (count, value) in [
                    (Count::SpellsCastThisTurn, expected_turn_count),
                    (Count::SpellsCastThisGame(player), expected_game_count),
                    (
                        Count::Length(Sequence::SpellsCastThisTurn(player)),
                        expected_turn_history_len,
                    ),
                    (
                        Count::Length(Sequence::SpellsCastThisGame(player)),
                        expected_game_history_len,
                    ),
                ] {
                    reading(f, ReadingSubject::Count(count), ReadingRef::U32(value));
                }
            }
            ResolvedLedgerEdit::AbilityActivated {
                key,
                expected_turn_count,
                expected_game_count,
                record,
                expected_turn_history_len,
            } => {
                key.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::ActivationsThisTurn(key.clone())),
                    ReadingRef::U32(expected_turn_count),
                );
                reading(
                    f,
                    ReadingSubject::Count(Count::ActivationsThisGame(key.clone())),
                    ReadingRef::U32(expected_game_count),
                );
                record.operands(f);
                if let (Some(len), Some(record)) = (expected_turn_history_len, record) {
                    reading(
                        f,
                        ReadingSubject::Count(Count::Length(Sequence::ActivationsThisTurn(
                            record.activator,
                        ))),
                        ReadingRef::U32(len),
                    );
                }
            }
            ResolvedLedgerEdit::CrimeCommitted {
                player,
                expected_turn_count,
            } => reading(
                f,
                ReadingSubject::Count(Count::CrimesThisTurn(*player)),
                ReadingRef::U32(expected_turn_count),
            ),
            ResolvedLedgerEdit::TriggerFired { trigger, edit } => {
                trigger.operands(f);
                trigger_ledger_operands(edit, trigger, f);
            }
            ResolvedLedgerEdit::OncePerTurnPermission {
                source,
                permission: _,
            } => source.operands(f),
            ResolvedLedgerEdit::CardsDrawn {
                player,
                drawn_object,
                attempted_empty_library: _,
                expected_has_drawn_this_turn: _,
                resulting_has_drawn_this_turn: _,
                expected_cards_drawn_this_turn,
                resulting_cards_drawn_this_turn,
                expected_cards_drawn_this_step,
                resulting_cards_drawn_this_step,
                expected_drew_from_empty_library: _,
                resulting_drew_from_empty_library: _,
                expected_drawn_cards_len,
                resulting_drawn_cards_len,
                expected_first_card_drawn_this_turn,
                resulting_first_card_drawn_this_turn,
            } => {
                drawn_object.operands(f);
                let player = *player;
                let drawn = Count::Length(Sequence::CardsDrawnThisTurn(player));
                for (count, value) in [
                    (Count::DrawsThisTurn(player), expected_cards_drawn_this_turn),
                    (
                        Count::DrawsThisTurn(player),
                        resulting_cards_drawn_this_turn,
                    ),
                    (Count::DrawsThisStep(player), expected_cards_drawn_this_step),
                    (
                        Count::DrawsThisStep(player),
                        resulting_cards_drawn_this_step,
                    ),
                    (drawn.clone(), expected_drawn_cards_len),
                    (drawn, resulting_drawn_cards_len),
                ] {
                    reading(f, ReadingSubject::Count(count), ReadingRef::U32(value));
                }
                expected_first_card_drawn_this_turn.operands(f);
                resulting_first_card_drawn_this_turn.operands(f);
            }
            ResolvedLedgerEdit::LoopDecisionTallied {
                counter,
                expected_old,
            } => reading(
                f,
                ReadingSubject::Count(Count::LoopDecision(*counter)),
                ReadingRef::U64(expected_old),
            ),
            ResolvedLedgerEdit::TurnTally {
                tally,
                expected_old,
                by: _,
                // Either direction reads the tally's prior value, `expected_old`.
                change: _,
            } => {
                tally.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::TurnTally(*tally)),
                    ReadingRef::U32(expected_old),
                );
            }
            ResolvedLedgerEdit::PlayerActionRecorded {
                player: _,
                action,
                expected_len,
            } => {
                action.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(Sequence::PlayerActions)),
                    ReadingRef::U32(expected_len),
                );
            }
            ResolvedLedgerEdit::DamageDealt {
                record,
                expected_len,
            } => {
                record.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(Sequence::DamageDealt)),
                    ReadingRef::U32(expected_len),
                );
            }
            ResolvedLedgerEdit::CreatureFought { fighter } => fighter.operands(f),
            ResolvedLedgerEdit::CommanderZoneReturnDeclined { commander } => commander.operands(f),
            ResolvedLedgerEdit::CoinFlip { edit: _ } => {}
            ResolvedLedgerEdit::DecisionTemplateKey {
                expected_old,
                resulting,
            } => {
                expected_old.operands(f);
                resulting.operands(f);
            }
            ResolvedLedgerEdit::TrackedSet {
                set,
                expected_old,
                resulting,
            } => {
                set.operands(f);
                expected_old.operands(f);
                resulting.operands(f);
            }
        }
        cause.operands(f);
    }
}

impl AdvanceOperands for DecisionTemplate {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            owner: _,
            decisions,
            replay: _,
            key: DecisionGroupKey { sources, kind: _ },
        } = self;
        listed(sources, ListOrder::OrderAnswer, f);
        listed(decisions, ListOrder::OrderAnswer, f);
        // CR 603.3b: the key's sources ascend by identity (`DecisionGroupKey::from_sources`) and a
        // pin's `pos` is its trigger's place in the batch, which a member's insert or removal moves.
        sources.sort();
        for (at, decision) in decisions.iter_mut().enumerate() {
            if let PinnedDecision::Order { pos, .. } = decision {
                // The producer's own cast (`triggers::build_ephemeral_order_template`).
                *pos = at as u8;
            }
        }
    }
}

impl AdvanceOperands for (YieldTarget, usize) {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let (source, _multiplicity) = self;
        source.operands(f);
    }
}

impl AdvanceOperands for PinnedDecision {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Order { slot, pos: _ } => slot.source.operands(f),
            // CR 603.3b: only an `Order` pin names a trigger's source.
            Self::Targets { .. }
            | Self::Mode { .. }
            | Self::MayChoice { .. }
            | Self::UnlessBreak { .. }
            | Self::ConvokeTaps { .. }
            | Self::ManaColor { .. }
            | Self::CleanupDiscard { .. } => {}
        }
    }
}

impl AdvanceOperands for YieldTarget {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            YieldTarget::ThisObject {
                source_id,
                incarnation,
                trigger_description: _,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*source_id, incarnation));
                }
                source_id.operands(f);
            }
            // A printed card names no object of the repetition.
            YieldTarget::AllCopies { .. } => {}
        }
    }
}

impl AdvanceOperands for TrackedSetRow {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            members,
            causes,
            origins,
            participants: _,
        } = self;
        members.operands(f);
        for (id, _) in causes.iter_mut().flatten() {
            id.operands(f);
        }
        for (id, origin) in origins.iter_mut().flatten() {
            let TrackedMemberOrigin {
                departed_from: _,
                departure_incarnation,
            } = origin;
            f(Operand::Incarnation(*id, departure_incarnation));
            id.operands(f);
        }
        if let Some(causes) = causes {
            f(Operand::IdSorted(IdSorted::Causes(causes)));
        }
        if let Some(origins) = origins {
            f(Operand::IdSorted(IdSorted::Origins(origins)));
        }
    }
}

impl AdvanceOperands for ResolvedLibraryShuffleCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            precondition_order,
            resulting_order,
            excluded,
            pre_word_pos: _,
            post_word_pos: _,
            cause,
        } = self;
        precondition_order.operands(f);
        resulting_order.operands(f);
        excluded.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedRandomDrawCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Receipt(self));
        self.cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedLibraryArrangementCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            precondition_order,
            resulting_order,
            retired_reveals,
            cause,
        } = self;
        precondition_order.operands(f);
        resulting_order.operands(f);
        retired_reveals.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedCopyCreationCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            body,
            resulting_next_object_id,
            cause,
        } = self;
        // Every other body field is compared whole.
        f(Operand::Incarnation(body.id, &mut body.incarnation));
        f(Operand::Object(&mut body.id, Holder::Record));
        body.prepared_copy_source.operands(f);
        body.spell_announcement.operands(f);
        body.cast_occurrence.operands(f);
        f(Operand::Id(Allocator::Timestamp, &mut body.timestamp));
        f(Operand::Id(Allocator::Object, resulting_next_object_id));
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedFrameTransitionCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { transition, cause } = self;
        transition.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedFrameTransition {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Push { frame }
            | Self::InsertParentOfActive { frame }
            | Self::ParkBeneathLivePrompt { frame }
            | Self::ReplaceActive { frame } => frame.operands(f),
            Self::PopExpected { kind: _ } => {}
        }
    }
}

impl AdvanceOperands for ResolutionFrame {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            // CR 603.5: an optional trigger parks its resolving ability at the choice; its readings advance like the stack entry's.
            Self::OptionalEffect(frame) => frame.operands(f),
            // CR 706.3b + CR 608.2h: a parked roll keeps its source and the resolving trigger's
            // context, which name the repetition's objects.
            Self::DieRoll(frame) => frame.operands(f),
            Self::Proliferate(frame) => frame.operands(f),
            Self::CounterAdditions(queue) => {
                if let Some(completion) = &mut queue.completion {
                    for action in &mut completion.post_actions {
                        if let PendingCounterPostAction::ContinueProliferateActions { pending } =
                            action
                        {
                            pending.operands(f);
                        }
                    }
                }
            }
            Self::AbilityContinuation(_)
            | Self::RepeatFor(_)
            | Self::RepeatUntil(_)
            | Self::RepeatedOptionalPayment(_)
            | Self::ChangeZone(_)
            | Self::BatchDelivery(_)
            | Self::CounterMoves(_)
            | Self::CounterRemovals(_)
            | Self::CopyToken(_)
            | Self::DebugCardEntries(_)
            | Self::EachPlayerCopyChosen(_)
            | Self::ChooseOneOf(_)
            | Self::VoteBallot(_)
            | Self::PerPlayerZoneChoice(_)
            | Self::PerCategoryZoneChoice(_)
            | Self::CoinFlip(_)
            | Self::MultiDraw(_)
            | Self::Discard(_)
            | Self::ConniveReentry(_)
            | Self::LifeTotalAssignment(_)
            | Self::SpellResolution(_)
            | Self::MutateMerge(_)
            | Self::CipherEncode(_)
            | Self::EntryAttackSeat(_)
            | Self::PostReplacement(_)
            | Self::UnlessCompletion(_) => {}
        }
    }
}

impl AdvanceOperands for PendingProliferateActions {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            actor: _,
            source_id,
            referent_set,
            remaining: _,
        } = self;
        source_id.operands(f);
        referent_set.operands(f);
    }
}

impl AdvanceOperands for PendingDieRoll {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            controller: _,
            roller: _,
            quantity_controller: _,
            scoped_player: _,
            targets,
            sides: _,
            results: _,
            // Card-text definitions, as `ResolvedAbility::effect`.
            ignore_rules: _,
            results_table: _,
            modifier: _,
            die_result: _,
            next_index: _,
            running_total: _,
            rolled_any: _,
            rolled_results: _,
            forced_ignored: _,
            chain_root_targets,
            trigger_context,
            illegal_target_slots: _,
            chain_root_target_pins,
            declared_capture,
            local_target_pins,
            keyed_target_incarnations,
            declared_player: _,
            chain_tracked_set_id,
        } = self;
        source_id.operands(f);
        targets.operands(f);
        chain_root_targets.operands(f);
        trigger_context.operands(f);
        chain_root_target_pins.operands(f);
        declared_capture.operands(f);
        local_target_pins.operands(f);
        keyed_target_incarnations.operands(f);
        chain_tracked_set_id.operands(f);
    }
}

impl AdvanceOperands for ResolvingTriggerContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            event,
            events,
            match_count: _,
            damage_total: _,
            die_result: _,
        } = self;
        event.operands(f);
        events.operands(f);
    }
}

impl AdvanceOperands for CapturedDeclarationPayload {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            targets,
            target_pins,
            ahead: _,
            declared_players: _,
        } = self;
        targets.operands(f);
        target_pins.operands(f);
    }
}

impl AdvanceOperands for OptionalEffectFrame {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            completed_look: _,
            ability,
            trigger_event,
            trigger_events,
            trigger_match_count: _,
            damage_total: _,
            return_result_occurrence: _,
            replacement_action: _,
            parked_poll,
            prompt_owner: _,
        } = self;
        ability.operands(f);
        trigger_event.operands(f);
        trigger_events.operands(f);
        parked_poll.operands(f);
    }
}

impl AdvanceOperands for ParkedOpponentMayPoll {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            next: _,
            remaining: _,
            decision_subject_id,
            source_id,
            description: _,
            source_display_name: _,
        } = self;
        decision_subject_id.operands(f);
        source_id.operands(f);
    }
}

impl AdvanceOperands for RetainedStickerTimestamp {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            locator: _,
            prior_timestamp,
            timestamp,
        } = self;
        f(Operand::Id(Allocator::Timestamp, prior_timestamp));
        f(Operand::Id(Allocator::Timestamp, timestamp));
    }
}

impl AdvanceOperands for TargetRef {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Object(object) => object.operands(f),
            Self::Player(_) => {}
        }
    }
}

impl AdvanceOperands for SpellAnnouncement {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::Id(Allocator::SpellAnnouncement, &mut self.0));
    }
}

impl AdvanceOperands for CyclingOccurrence {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            activator,
            journal_index,
        } = self;
        reading(
            f,
            ReadingSubject::Sequence(Sequence::CyclesThisGame(*activator)),
            ReadingRef::Usize(journal_index),
        );
    }
}

impl AdvanceOperands for CastOccurrence {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            caster,
            turn_journal_index,
        } = self;
        reading(
            f,
            ReadingSubject::Sequence(Sequence::SpellsCastThisTurn(*caster)),
            ReadingRef::U32(turn_journal_index),
        );
    }
}

impl AdvanceOperands for ObjectIdentityBinding {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            reference,
            expected_zone: _,
        } = self;
        reference.operands(f);
    }
}

impl AdvanceOperands for CostPaidObjectSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            lki,
            incarnation,
            resolution_read_zone: _,
            cost_origin: _,
        } = self;
        f(Operand::Incarnation(*object_id, incarnation));
        object_id.operands(f);
        lki_operands(lki, *object_id, f);
    }
}

impl AdvanceOperands for CostPaidObjectRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Captured(snapshot) => snapshot.operands(f),
            Self::MembershipOnly(object) => object.operands(f),
        }
    }
}

impl AdvanceOperands for LinkedExileSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            exiled_id,
            owner: _,
            mana_value: _,
            incarnation,
            supplier,
        } = self;
        f(Operand::Incarnation(*exiled_id, incarnation));
        exiled_id.operands(f);
        match supplier {
            Some(ExileSupplier::Paired(source)) => source.operands(f),
            Some(ExileSupplier::Granted) | None => {}
        }
    }
}

impl AdvanceOperands for LinkedAbilitySource {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            creator,
            characteristic_set,
        } = self;
        creator.operands(f);
        match characteristic_set {
            CharacteristicSetRef::Own => {}
            CharacteristicSetRef::Copied(CopyEffectInstanceRef {
                continuous_effect_id,
                modification_index: _,
            }) => f(Operand::Id(
                Allocator::ContinuousEffect,
                continuous_effect_id,
            )),
        }
    }
}

impl AdvanceOperands for PairedExileSupplier {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        // The slot names a trigger within the pair's own characteristic set, compared whole like
        // `TriggerDefinitionRef`'s occurrence.
        let Self { pair, slot: _ } = self;
        pair.operands(f);
    }
}

impl AdvanceOperands for ZoneChangeCombatStatus {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            attacking: _,
            blocking: _,
            blocked: _,
            attacking_alone: _,
            blocking_alone: _,
            defending_player: _,
            attack_target,
            attack_target_identity,
        } = self;
        attack_target.operands(f);
        attack_target_identity.operands(f);
    }
}

impl AdvanceOperands for BlockHistoryPair {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { blocker, attacker } = self;
        blocker.operands(f);
        attacker.operands(f);
    }
}

impl AdvanceOperands for ManaSpentSourceSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { source_id, lki } = self;
        f(Operand::Object(source_id, Holder::Payment));
        lki_operands(lki, *source_id, f);
    }
}

impl AdvanceOperands for AttackDeclarationRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            incarnation,
            ordinal_this_turn,
            lki,
            is_token: _,
            is_commander: _,
        } = self;
        let declarations =
            incarnation.map(|incarnation| Count::AttackDeclarations(*object_id, incarnation));
        if let Some(incarnation) = incarnation {
            f(Operand::Incarnation(*object_id, incarnation));
        }
        object_id.operands(f);
        lki_operands(lki, *object_id, f);
        if let (Some(declarations), Some(ordinal)) = (declarations, ordinal_this_turn) {
            reading(
                f,
                ReadingSubject::Count(declarations),
                ReadingRef::U32(ordinal),
            );
        }
    }
}

impl AdvanceOperands for TriggerSourceContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            identity,
            lki,
            card_id: _,
            printed_ref: _,
            printing: _,
            is_token: _,
            created_outside_game: _,
            face_down: _,
            mana_cost: _,
            transformed: _,
            transformed_permanent: _,
            is_renowned: _,
            is_saddled: _,
            echo_due: _,
            harnessed: _,
            saddled_by,
            convoked_creatures,
            case_state: _,
            class_level: _,
            trigger_entries: _,
            timestamp,
            entered_battlefield_turn: _,
            paired_with,
            pair_controller: _,
            attached_to,
            attachments,
            linked_exile_snapshot,
            cards_exiled_this_turn,
            combat_status,
            cast_from_zone: _,
            played_from_zone: _,
            entered_via_ability_source,
            cast_controller: _,
            phase_status: _,
            cast_variant_paid: _,
            cast_timing_permission: _,
            cost_x_paid: _,
            cast_spell_keywords: _,
            mana_spent_to_cast: _,
            colors_spent_to_cast: _,
            mana_spent_to_cast_amount: _,
            mana_spent_source_snapshots,
            kickers_paid: _,
            additional_cost_payment_count: _,
            additional_cost_payments: _,
            gift_recipient: _,
            cast_cost_paid_object,
            granting_object,
            subject_scope: _,
        } = self;
        identity.operands(f);
        lki_operands(lki, identity.reference.object_id, f);
        saddled_by.operands(f);
        convoked_creatures.operands(f);
        f(Operand::Id(Allocator::Timestamp, timestamp));
        paired_with.operands(f);
        attached_to.operands(f);
        attachments.operands(f);
        linked_exile_snapshot.operands(f);
        cards_exiled_this_turn.operands(f);
        combat_status.operands(f);
        entered_via_ability_source.operands(f);
        mana_spent_source_snapshots.operands(f);
        cast_cost_paid_object.operands(f);
        granting_object.operands(f);
    }
}

impl AdvanceOperands for ZoneChangeRecord {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object_id,
            name: _,
            core_types: _,
            subtypes: _,
            supertypes: _,
            keywords: _,
            trigger_definitions: _,
            trigger_source_context,
            power,
            toughness,
            base_power,
            base_toughness,
            colors: _,
            mana_value: _,
            controller: _,
            owner: _,
            library_pile_seat: _,
            pile_hand_controller: _,
            arrival: _,
            from_zone: _,
            cast_from_zone: _,
            played_from_zone: _,
            to_zone: _,
            attachments,
            linked_exile_snapshot,
            is_token: _,
            combat_status,
            block_pairs,
            co_departed,
            co_entered,
            entered_incarnation,
            attached_to,
            turn_zone_change_index,
            recorded_turn_number: _,
            is_suspected: _,
            was_prepared: _,
            departed_face_down: _,
            departure: _,
            instruction_lead: _,
            departure_copy: _,
        } = &mut *self;
        if let Some(incarnation) = entered_incarnation {
            f(Operand::Incarnation(*object_id, incarnation));
        }
        object_id.operands(f);
        attachments.operands(f);
        linked_exile_snapshot.operands(f);
        combat_status.operands(f);
        block_pairs.operands(f);
        f(Operand::IdSorted(IdSorted::BlockPairs(block_pairs)));
        co_departed.operands(f);
        co_entered.operands(f);
        reading(
            f,
            ReadingSubject::Sequence(Sequence::ZoneChanges),
            ReadingRef::Usize(turn_zone_change_index),
        );
        f(Operand::CardSnapshot(*object_id));
        trigger_source_context.operands(f);
        characteristics(
            f,
            *object_id,
            [
                (power.read_mut(Reader::Outside), Characteristic::Power),
                (
                    toughness.read_mut(Reader::Outside),
                    Characteristic::Toughness,
                ),
                (
                    base_power.read_mut(Reader::Outside),
                    Characteristic::BasePower,
                ),
                (
                    base_toughness.read_mut(Reader::Outside),
                    Characteristic::BaseToughness,
                ),
            ],
        );
        attached_to.operands(f);
        f(Operand::CardSnapshotEnd(self));
    }
}

impl AdvanceOperands for ForwardedResultContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            battlefield_arrivals,
            targets,
            object_incarnations,
            phase_population: _,
        } = self;
        battlefield_arrivals.operands(f);
        targets.operands(f);
        object_incarnations.operands(f);
    }
}

impl AdvanceOperands for BattlefieldArrival {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            controller: _,
        } = self;
        object.operands(f);
    }
}

impl AdvanceOperands for PendingForwardedZoneResult {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            producer,
            producer_effect: _,
            selected,
            group,
        } = self;
        producer.operands(f);
        selected.operands(f);
        if let Some(group) = group {
            f(Operand::Id(Allocator::LogicalZoneChangeGroup, &mut group.0));
        }
    }
}

impl AdvanceOperands for SpellContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            granted_activation_mana_spending,
            branch_instruction_card_type: _,
            revealed_cards_by_player,
            resolving_controller: _,
            delayed_watch_incarnation,
            settled_damage_guards: _,
            parked_damage_batch: _,
            joined_damage_run: _,
            face_down_in_exile: _,
            discard_cause: _,
            granting_object,
            creation_lookback_event,
            outer_declared_players: _,
            creation_illegal_referents,
            boon_captured_noted_number: _,
            boon_trigger_batch_objects,
            forwarded_result_context,
            pending_forwarded_zone_result,
            exile_until_batch,
            duration_events: _,
            pay_cost_paid_life_amount: _,
            cost_removed_counter_amount: _,
            loyalty_counters_removed: _,
            mana_tap_state: _,
            direct_discard_result: _,
            direct_damage_result: _,
            damage_delivery_owner: _,
            parent_target_iteration_members,
            prior_effect_result: _,
            announcing_opponent: _,
            mode_chooser: _,
            gift_recipient: _,
            additional_cost_paid: _,
            alternative_mana_cost_paid: _,
            alt_cost_grant_source,
            graveyard_permission_authority: _,
            graveyard_permission_latch: _,
            top_of_library_cast_latch: _,
            additional_cost_payment_count: _,
            additional_cost_payments: _,
            kickers_paid: _,
            chosen_modes: _,
            optional_effect_performed: _,
            unperformed_compound_instruction: _,
            guess_outcome: _,
            accepting_player: _,
            cast_from_zone: _,
            cast_controller: _,
            cast_active_player: _,
            cast_phase: _,
            chain_root_targets,
            coin_branch_slot_base: _,
            controller_controlled_as_cast: _,
            ability_tag: _,
            source_transformation_count: _,
            attach_target_bindings: _,
            target_damage_source: _,
            triggering_spell,
            source_ability_provenance: _,
            announced_this_ability: _,
            linked_exile_reader,
            prior_player_choices: _,
            table_quality_choice_seat: _,
            table_quality_choice_team: _,
            object_player_assignment: _,
            pending_choice_member,
            trigger_bound_player: _,
            performed_actions_this_way: _,
        } = self;
        granted_activation_mana_spending.operands(f);
        delayed_watch_incarnation.operands(f);
        granting_object.operands(f);
        creation_lookback_event.operands(f);
        creation_illegal_referents.operands(f);
        boon_trigger_batch_objects.operands(f);
        forwarded_result_context.operands(f);
        pending_forwarded_zone_result.operands(f);
        exile_until_batch.operands(f);
        parent_target_iteration_members.operands(f);
        alt_cost_grant_source.operands(f);
        chain_root_targets.operands(f);
        triggering_spell.operands(f);
        linked_exile_reader.operands(f);
        pending_choice_member.operands(f);
        for (_, card) in revealed_cards_by_player
            .iter_mut()
            .flat_map(|revealed| revealed.cards.iter_mut())
        {
            card.operands(f);
        }
    }
}

impl AdvanceOperands for ResolvedCoinBranches {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { won, lost } = self;
        for branch in [won, lost].into_iter().flatten() {
            ability_operands(branch, false, f);
        }
    }
}

impl AdvanceOperands for ResolvedAbility {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        ability_operands(self, true, f);
    }
}

/// `ability`'s operands; a chain's `head` is the ability built from its trigger's source.
fn ability_operands(ability: &mut ResolvedAbility, head: bool, f: &mut impl FnMut(Operand<'_>)) {
    {
        let ResolvedAbility {
            effect: _,
            targets,
            declares_chosen_group: _,
            reads_chosen_group: _,
            declares_return_result: _,
            reads_return_result: _,
            linked_exile_role: _,
            source_id,
            cast_occurrence,
            cycling_occurrence,
            source_incarnation,
            announced_source_incarnation,
            trigger_source,
            trigger_definition_ref,
            delayed_origin: _,
            force_block_attacker,
            target_incarnations,
            target_pins,
            legacy_selected_target_incarnations,
            chosen_target_slots: _,
            activation_cost_reduction: _,
            activation_record,
            announced_usage_key,
            illegal_target_slots: _,
            unjudged_target_slots: _,
            illegal_local_target_slots: _,
            declared_player_target_slots: _,
            controller: _,
            original_controller: _,
            scoped_player: _,
            kind: _,
            sub_ability,
            else_ability,
            coin_branches,
            duration: _,
            condition: _,
            context,
            optional_targeting: _,
            optional: _,
            optional_player: _,
            optional_for: _,
            multi_target: _,
            target_constraints: _,
            target_choice_timing: _,
            description: _,
            selected_mode_labels: _,
            modal_instruction_ordinal: _,
            detached_remainder: _,
            repeat_for: _,
            repeat_timing: _,
            min_x_value: _,
            announced_x: _,
            cant_be_copied: _,
            illegal_targets_disposition: _,
            copy_count_status: _,
            forward_result: _,
            unless_pay: _,
            distribution,
            distribute: _,
            player_scope: _,
            starting_with: _,
            chosen_x: _,
            cost_paid_object,
            noted_mana_payment,
            cost_paid_objects,
            instruction_join: _,
            effect_context_object,
            amassed_army_object,
            ability_index: _,
            may_trigger_origin,
            target_selection_mode: _,
            target_chooser: _,
            chosen_players: _,
            repeat_until: _,
            replacement_applied: _,
            sub_link: _,
            target_reads: _,
            entry_onset: _,
            printed_clause: _,
            accepted_counter_placement: _,
            sibling_condition: _,
            modal: _,
            mode_abilities: _,
            parent_target_missing_reason: _,
            control_change_instruction: _,
            instruction_card_type: _,
        } = ability;
        targets.operands(f);
        for incarnation in [source_incarnation, announced_source_incarnation]
            .into_iter()
            .flatten()
        {
            f(Operand::Incarnation(*source_id, incarnation));
        }
        if let Some(NotedManaPayment {
            types: _,
            mana_spent_source_snapshots,
            source_incarnation,
        }) = noted_mana_payment
        {
            f(Operand::Incarnation(*source_id, source_incarnation));
            mana_spent_source_snapshots.operands(f);
        }
        source_id.operands(f);
        cast_occurrence.operands(f);
        cycling_occurrence.operands(f);
        trigger_source.operands(f);
        trigger_definition_ref.operands(f);
        force_block_attacker.operands(f);
        target_incarnations.operands(f);
        target_pins.operands(f);
        legacy_selected_target_incarnations.operands(f);
        activation_record.operands(f);
        announced_usage_key.operands(f);
        for link in [sub_ability, else_ability].into_iter().flatten() {
            ability_operands(link, false, f);
        }
        coin_branches.operands(f);
        context.operands(f);
        for (target, portion) in distribution.iter_mut().flatten() {
            target.operands(f);
            // CR 601.2d: an announced division.
            reading(f, ReadingSubject::Fixed, ReadingRef::U32(portion));
        }
        cost_paid_object.operands(f);
        cost_paid_objects.operands(f);
        effect_context_object.operands(f);
        amassed_army_object.operands(f);
        may_trigger_origin.operands(f);
    }
    if head && ability.trigger_source.is_some() {
        f(Operand::SourceRead(SourceValue::Ability(ability)));
    }
}

impl AdvanceOperands for MayTriggerOrigin {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Definition { definition_ref } => definition_ref.operands(f),
            Self::Printed { trigger_index: _ } | Self::Keyword { keyword: _ } => {}
        }
    }
}

impl AdvanceOperands for AssignedCombatDamage {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            target,
            amount,
        } = self;
        source.operands(f);
        match target {
            AssignedDamageRecipient::Object(object) => object.operands(f),
            AssignedDamageRecipient::Player(_) => {}
        }
        let recipient = match target {
            AssignedDamageRecipient::Object(object) => TargetRef::Object(object.object_id),
            AssignedDamageRecipient::Player(player) => TargetRef::Player(*player),
        };
        f(Operand::Amount(
            AmountSubject::Damage(recipient),
            ReadingRef::U32(amount),
        ));
    }
}

impl AdvanceOperands for KeywordAction {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Equip {
                equipment,
                target_creature,
            } => {
                equipment.operands(f);
                target_creature.operands(f);
            }
            Self::Crew {
                source,
                paid_creature_ids,
            }
            | Self::Saddle {
                source,
                paid_creature_ids,
            } => {
                source.operands(f);
                paid_creature_ids.operands(f);
            }
            Self::Station {
                source,
                paid_creature_id,
                snapshot_power,
            } => {
                source.operands(f);
                paid_creature_id.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::Characteristic(
                        *paid_creature_id,
                        Characteristic::Power,
                    )),
                    ReadingRef::U32(snapshot_power),
                );
            }
        }
    }
}

impl AdvanceOperands for StackEntryKind {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Spell {
                card_id: _,
                ability,
                casting_variant: _,
                actual_mana_spent: _,
            } => ability.operands(f),
            Self::ActivatedAbility { source_id, ability } => {
                source_id.operands(f);
                ability.operands(f);
            }
            Self::TriggeredAbility {
                source_id,
                ability,
                condition: _,
                trigger_event,
                description: _,
                source_name: _,
                subject_match_count: _,
                damage_total: _,
                die_result: _,
                provenance: _,
            } => {
                source_id.operands(f);
                ability.operands(f);
                trigger_event.operands(f);
            }
            Self::KeywordAction { action } => action.operands(f),
            Self::CombatDamage {
                sub_step: _,
                assignments,
            } => assignments.operands(f),
        }
    }
}

impl AdvanceOperands for StackEntry {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            id,
            source_id,
            controller: _,
            kind,
        } = self;
        id.operands(f);
        source_id.operands(f);
        kind.operands(f);
    }
}

impl AdvanceOperands for DelayedTriggerOrigin {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            token,
            instance,
            source_id,
            offer_id: _,
        } = self;
        f(Operand::Id(Allocator::DelayedTriggerToken, &mut token.0));
        f(Operand::Id(
            Allocator::DelayedTriggerInstance,
            &mut instance.0,
        ));
        source_id.operands(f);
    }
}

impl AdvanceOperands for DelayedInstallIdentity {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::LegacyDelayed => {}
            Self::ReceiptEligible(origin) => origin.operands(f),
        }
    }
}

impl AdvanceOperands for TriggerFiring {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Ordinary | Self::LegacyDelayed | Self::UnknownLegacy => {}
            Self::ReceiptEligible(origin) => origin.operands(f),
        }
    }
}

impl AdvanceOperands for DelayedTrigger {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            condition: _,
            ability,
            controller: _,
            source_id,
            one_shot: _,
            kind: _,
            provenance,
        } = self;
        ability.operands(f);
        source_id.operands(f);
        provenance.operands(f);
    }
}

impl AdvanceOperands for ResolvedDelayedTriggerCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            trigger,
            token,
            expected_installed_count,
            cause,
        } = self;
        trigger.operands(f);
        f(Operand::Id(Allocator::DelayedTriggerToken, &mut token.0));
        reading(
            f,
            ReadingSubject::Count(Count::Length(Sequence::DelayedTriggers)),
            ReadingRef::Usize(expected_installed_count),
        );
        cause.operands(f);
    }
}

impl AdvanceOperands for TransientContinuousEffect {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            id,
            source_id,
            controller: _,
            timestamp,
            duration: _,
            affected: _,
            affected_recipient,
            fixed_affected_set,
            modifications: _,
            condition: _,
            duration_subject,
            duration_event_source,
            end_permission,
            granting_object,
            source_name: _,
            bound_actor: _,
        } = self;
        f(Operand::Id(Allocator::ContinuousEffect, id));
        source_id.operands(f);
        f(Operand::Id(Allocator::Timestamp, timestamp));
        affected_recipient.operands(f);
        fixed_affected_set.operands(f);
        duration_subject.operands(f);
        duration_event_source.operands(f);
        if let Some(permission) = end_permission {
            f(Operand::Id(
                Allocator::EndEffectGroup,
                &mut permission.group.0,
            ));
        }
        granting_object.operands(f);
    }
}

impl AdvanceOperands for RestrictionScope {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::SourcesControlledBy(_) => {}
            Self::SpecificSource(object) | Self::DamageToTarget(object) => object.operands(f),
        }
    }
}

impl AdvanceOperands for GameRestriction {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::DamagePreventionDisabled {
                source,
                expiry: _,
                scope,
            } => {
                source.operands(f);
                scope.operands(f);
            }
            Self::ProhibitActivity {
                source,
                affected_players: _,
                expiry: _,
                activity: _,
            }
            | Self::CantEnterBattlefieldFrom {
                source,
                expiry: _,
                filter: _,
            } => source.operands(f),
        }
    }
}

impl AdvanceOperands for ReplacementDefinition {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            event: _,
            execute: _,
            runtime_execute: _,
            mode: _,
            choice_authority: _,
            valid_card: _,
            triggering_spell,
            chosen_damage_source,
            redirect_destination,
            description: _,
            condition: _,
            destination_zone: _,
            active_zones: _,
            damage_modification: _,
            damage_source_filter: _,
            damage_target_filter: _,
            target_recipient_incarnation: _,
            combat_scope: _,
            prevention_application_scope: _,
            draw_scope: _,
            die_ignore_rule: _,
            planeswalk_scope: _,
            shield_kind: _,
            quantity_modification: _,
            token_owner_scope: _,
            token_owner_redirect: _,
            valid_player: _,
            consume_on_apply: _,
            is_consumed: _,
            expiry: _,
            redirect_target: _,
            mana_modification: _,
            mana_replacement_scope: _,
            additional_token_spec: _,
            ensure_token_specs: _,
            counter_match: _,
            enters_under: _,
            source_controller: _,
            source_object,
            origin: _,
            counter_replacement_subject: _,
            granting_object,
            entry_payment_max: _,
            purpose: _,
        } = self;
        triggering_spell.operands(f);
        chosen_damage_source.operands(f);
        redirect_destination.operands(f);
        source_object.operands(f);
        granting_object.operands(f);
    }
}

impl<T: AdvanceOperands + RowSequence + Clone + 'static> AdvanceOperands for ResolvedRowEdit<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Append { expected_len, row } => {
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(T::SEQUENCE)),
                    ReadingRef::Usize(expected_len),
                );
                row.operands(f);
            }
            Self::Withdraw(withdrawal) => withdrawal.operands(f),
            Self::Rewrite(rewrite) => rewrite.operands(f),
        }
    }
}

impl AdvanceOperands for TrackedSetId {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        // `TrackedSetId(0)` is the parse-time placeholder, never allocated.
        if self.0 != 0 {
            f(Operand::Id(Allocator::TrackedSet, &mut self.0));
        }
    }
}

impl<K: AdvanceOperands + Clone + 'static> AdvanceOperands for ResolvedKeyEdit<K> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Consume(key) => key.operands(f),
            Self::Release(keys) => keys.operands(f),
        }
    }
}

impl<E: AdvanceOperands> AdvanceOperands for ResolvedCausedEdit<E> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { edit, cause } = self;
        edit.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedContinuousEffectEdit {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Install(ResolvedContinuousEffectCommand {
                effect,
                expected_installed_count,
                resulting_next_continuous_effect_id,
                resulting_next_end_effect_group_id,
                resulting_next_timestamp,
                cause,
            }) => {
                effect.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::Length(Sequence::TransientEffects)),
                    ReadingRef::Usize(expected_installed_count),
                );
                f(Operand::Id(
                    Allocator::ContinuousEffect,
                    resulting_next_continuous_effect_id,
                ));
                f(Operand::Id(
                    Allocator::EndEffectGroup,
                    resulting_next_end_effect_group_id,
                ));
                f(Operand::Id(Allocator::Timestamp, resulting_next_timestamp));
                cause.operands(f);
            }
            Self::Retire(ResolvedContinuousEffectRetirementCommand { effects, cause }) => {
                effects.operands(f);
                cause.operands(f);
            }
            Self::Rewrite(edit) => edit.operands(f),
            Self::Restriction(edit) => edit.operands(f),
            Self::Shield(edit) => edit.operands(f),
            Self::SingleUsePlay(edit) => edit.operands(f),
        }
    }
}

impl AdvanceOperands for ResolvedZoneChangeCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            resulting_incarnation,
            from: _,
            to,
            destination_position,
            owner,
            rebound_from: _,
            entry_timestamp,
            retained_sticker_timestamps,
            turn_zone_change_index,
            zone_change_record,
            cause,
        } = self;
        f(Operand::Incarnation(
            object.object_id,
            resulting_incarnation,
        ));
        object.operands(f);
        reading(
            f,
            ReadingSubject::Position(
                Sequence::Zone(*to, *owner),
                Some((Allocator::Object, object.object_id.0)),
            ),
            ReadingRef::Usize(destination_position),
        );
        if let Some(timestamp) = entry_timestamp {
            f(Operand::Id(Allocator::Timestamp, timestamp));
        }
        retained_sticker_timestamps.operands(f);
        reading(
            f,
            ReadingSubject::Sequence(Sequence::ZoneChanges),
            ReadingRef::Usize(turn_zone_change_index),
        );
        zone_change_record.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for PendingTrigger {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            controller: _,
            condition: _,
            ability,
            timestamp,
            target_constraints: _,
            distribute: _,
            trigger_event,
            modal: _,
            mode_abilities: _,
            description: _,
            may_trigger_origin,
            subject_match_count: _,
            damage_total: _,
            die_result: _,
            provenance: _,
        } = self;
        source_id.operands(f);
        ability.operands(f);
        // Not an allocator draw: a collected trigger's source entered turn
        // (`collect_matching_triggers`' `timestamp`), and 0 or the turn number from other producers.
        reading(
            f,
            ReadingSubject::Sequence(Sequence::Timestamps),
            ReadingRef::U32(timestamp),
        );
        f(Operand::SourceRead(SourceValue::EnteredTurn(
            *source_id, timestamp,
        )));
        trigger_event.operands(f);
        may_trigger_origin.operands(f);
    }
}

impl AdvanceOperands for PendingTriggerContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            pending,
            trigger_events,
            duration_events: _,
            dispatch_origin: _,
            batch_origin: _,
            firing,
            causes,
            target_prompt_policy: _,
            placement_process: _,
        } = self;
        pending.operands(f);
        trigger_events.operands(f);
        firing.operands(f);
        causes.operands(f);
    }
}

impl AdvanceOperands for ConsumedTriggerEventOccurrence {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            event,
            occurrence,
            scope: _,
        } = self;
        event.operands(f);
        reading(f, ReadingSubject::Fixed, ReadingRef::Usize(occurrence));
    }
}

impl AdvanceOperands for ResolvedTriggerCollectionCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { collection, cause } = self;
        match collection {
            // CR 603.3b + CR 101.4: a trigger list naming a member's source takes the
            // collection's or the controller's order.
            ResolvedTriggerCollection::DeferPending { contexts } => {
                listed(contexts, ListOrder::Queue, f)
            }
            ResolvedTriggerCollection::ConsumeBeforePriority { occurrences } => {
                listed(occurrences, ListOrder::Pushed, f)
            }
            ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(withdrawal)) => {
                withdrawal.operands(f)
            }
            ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Delayed(withdrawal)) => {
                withdrawal.operands(f)
            }
            ResolvedTriggerCollection::Rewrite(rewrites) => rewrites.operands(f),
            ResolvedTriggerCollection::CaptureLki {
                object,
                lki,
                copiable: _,
                scope: _,
            } => {
                let id = object.object_id;
                object.operands(f);
                lki_operands(lki, id, f);
            }
            ResolvedTriggerCollection::LinkedExile {
                source,
                expected_old,
                resulting,
            } => {
                let id = *source;
                source.operands(f);
                for LinkedExileLki {
                    departed,
                    successor,
                    snapshot,
                } in expected_old.iter_mut().chain(resulting.iter_mut())
                {
                    f(Operand::Incarnation(id, departed));
                    f(Operand::Incarnation(id, successor));
                    snapshot.operands(f);
                }
            }
            // A zone-ledger length, so it moves as that ledger's indices do.
            ResolvedTriggerCollection::BoundaryMark { position } => reading(
                f,
                ReadingSubject::Sequence(Sequence::ZoneChanges),
                ReadingRef::Usize(position),
            ),
            // The hold position, so a period whose hold position moves is performed.
            ResolvedTriggerCollection::Hold { from, order: _ } => {
                reading(f, ReadingSubject::Fixed, ReadingRef::Usize(from))
            }
            ResolvedTriggerCollection::Release => {}
        }
        cause.operands(f);
    }
}

impl<T: AdvanceOperands + RowSequence + Clone + 'static> AdvanceOperands
    for PositionalWithdrawal<T>
{
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { positions, removed } = self;
        for (position, row) in positions.iter_mut().zip(removed.iter()) {
            reading(f, row.subject(), ReadingRef::Usize(position));
        }
        f(Operand::ListOpen);
        removed.iter_mut().for_each(|row| row.operands(f));
        f(Operand::List(ListCarrier {
            order: T::ORDER,
            list: self,
        }));
    }
}

/// The `(position, row)` pairs as one list: a position moves with the pairs deleted or inserted
/// below it, and an inserted row takes its predecessor's position plus one.
impl<T: AdvanceOperands + Clone + 'static> ListEdit for PositionalWithdrawal<T> {
    fn element_count(&self) -> usize {
        self.removed.len()
    }

    fn element(&self, at: usize) -> &dyn std::any::Any {
        &self.removed[at]
    }

    fn element_operands(&mut self, at: usize, mut f: &mut dyn FnMut(Operand<'_>)) {
        self.removed[at].operands(&mut f);
    }

    fn retain(&mut self, keep: &[bool]) {
        let deleted: Vec<usize> = self
            .positions
            .iter()
            .zip(keep)
            .filter(|(_, kept)| !**kept)
            .map(|(position, _)| *position)
            .collect();
        for position in &mut self.positions {
            *position -= deleted.iter().filter(|gone| **gone < *position).count();
        }
        ListEdit::retain(&mut self.positions, keep);
        ListEdit::retain(&mut self.removed, keep);
    }

    fn insert_copy(&mut self, at: usize, from: usize) {
        let position = at
            .checked_sub(1)
            .and_then(|before| self.positions.get(before))
            .map_or(0, |before| before + 1);
        self.positions[at..]
            .iter_mut()
            .for_each(|later| *later += 1);
        self.positions.insert(at, position);
        ListEdit::insert_copy(&mut self.removed, at, from);
    }

    fn insert_element(&mut self, at: usize, element: &dyn std::any::Any) -> bool {
        let Some(element) = element.downcast_ref::<T>() else {
            return false;
        };
        let position = at
            .checked_sub(1)
            .and_then(|before| self.positions.get(before))
            .map_or(0, |before| before + 1);
        self.positions[at..]
            .iter_mut()
            .for_each(|later| *later += 1);
        self.positions.insert(at, position);
        self.removed.insert(at, element.clone());
        true
    }
}

impl AdvanceOperands for ResolvedStackPushCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            entry,
            trigger_firing,
            origin: _,
            resulting_position,
            spell_announcement,
            interrupted_actors: _,
            cause,
        } = self;
        entry.operands(f);
        trigger_firing.operands(f);
        reading(
            f,
            ReadingSubject::Position(Sequence::Stack, Some((Allocator::Object, entry.id.0))),
            ReadingRef::Usize(resulting_position),
        );
        spell_announcement.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedStackEntryFinalizeCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            entry_position,
            expected_old_kind,
            resulting_kind,
            expected_old_paid_facts: _,
            resulting_paid_facts: _,
            expected_old_cast_occurrence,
            resulting_cast_occurrence,
            resulting_cycling_occurrence,
            interrupted_actors: _,
            cause,
        } = self;
        object.operands(f);
        reading(
            f,
            ReadingSubject::Position(Sequence::Stack, Some((Allocator::Object, object.0))),
            ReadingRef::Usize(entry_position),
        );
        expected_old_kind.operands(f);
        resulting_kind.operands(f);
        expected_old_cast_occurrence.operands(f);
        resulting_cast_occurrence.operands(f);
        resulting_cycling_occurrence.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedStackEntryEditCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            object,
            entry_position,
            expected_old,
            resulting,
            cause,
        } = self;
        object.operands(f);
        reading(
            f,
            ReadingSubject::Position(Sequence::Stack, Some((Allocator::Object, object.0))),
            ReadingRef::Usize(entry_position),
        );
        expected_old.operands(f);
        resulting.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedUncommittedTriggerRemovalCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            consumed_entry_id,
            removed,
            resulting_depth,
            cause,
        } = self;
        consumed_entry_id.operands(f);
        removed.operands(f);
        reading(
            f,
            ReadingSubject::Count(Count::Length(Sequence::Stack)),
            ReadingRef::Usize(resulting_depth),
        );
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedStackRemovalCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            entry,
            index,
            resulting_depth,
            cause,
        } = self;
        entry.operands(f);
        reading(
            f,
            ReadingSubject::Position(Sequence::Stack, Some((Allocator::Object, entry.id.0))),
            ReadingRef::Usize(index),
        );
        reading(
            f,
            ReadingSubject::Count(Count::Length(Sequence::Stack)),
            ReadingRef::Usize(resulting_depth),
        );
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedPromptTransitionCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { transition, cause } = self;
        transition.operands(f);
        cause.operands(f);
    }
}

impl AdvanceOperands for ResolvedPromptTransition {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Prompt {
                expected_old,
                resulting,
            } => {
                expected_old.operands(f);
                resulting.operands(f);
            }
            Self::Answer { prompt, answer } => {
                prompt.operands(f);
                answer.operands(f);
            }
            // CR 608.2c: "that much" is a reading, so a linear series advances.
            Self::EffectAmounts {
                expected_old,
                resulting,
            } => {
                for (subject, value) in [
                    (
                        ReadingSubject::Register(Register::Amount),
                        &mut expected_old.0,
                    ),
                    (
                        ReadingSubject::Register(Register::Excess),
                        &mut expected_old.1,
                    ),
                    (ReadingSubject::Reports, &mut resulting.0),
                    (ReadingSubject::Reports, &mut resulting.1),
                ] {
                    if let Some(value) = value {
                        reading(f, subject, ReadingRef::I32(value));
                    }
                }
            }
            Self::PlayerActionsThisWay {
                expected_old,
                resulting,
            } => {
                for (_, kind) in expected_old.iter_mut().chain(resulting.iter_mut()) {
                    kind.operands(f);
                }
            }
            Self::ExtraPhaseResume {
                expected_old,
                resulting,
            } => {
                for resume in expected_old.iter_mut().chain(resulting.iter_mut()) {
                    let InsertedPhaseResume {
                        anchor: _,
                        segment: _,
                        entry,
                    } = resume;
                    f(Operand::Id(Allocator::ExtraPhase, &mut entry.0));
                }
            }
            Self::TopLevelResolutionBegins => {}
        }
    }
}

impl AdvanceOperands for WaitingFor {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            WaitingFor::TriggerTargetSelection {
                player: _,
                trigger_controller: _,
                trigger_event,
                trigger_events,
                target_slots,
                mode_labels: _,
                target_constraints: _,
                selection,
                source_id,
                description: _,
            } => {
                trigger_event.operands(f);
                trigger_events.operands(f);
                target_slots.operands(f);
                selection.operands(f);
                source_id.operands(f);
            }
            // The explore carrier names an exact incarnation, which differs
            // every repetition. Its Incarnation + Object operands let the period
            // batch align it, as for `GameEvent::Explored`.
            WaitingFor::DigChoice {
                mode: _,
                player: _,
                library_owner: _,
                cards: _,
                keep_count: _,
                public_keep_count: _,
                up_to: _,
                selectable_cards: _,
                kept_destination: _,
                rest_destination: _,
                rest_remainder: _,
                rest_split_top_count: _,
                rest_order: _,
                source_id: _,
                enter_tapped: _,
                enters_attacking: _,
                enter_with_counters: _,
                second_keep: _,
                prior_kept: _,
                constraint: _,
                explore_completion,
            } => {
                if let Some(ExploreCompletion {
                    explorer,
                    revealed: _,
                }) = explore_completion
                {
                    explorer.operands(f);
                }
            }
            WaitingFor::TargetSelection {
                player: _,
                pending_cast,
                target_slots,
                mode_labels: _,
                selection,
            } => {
                pending_cast.operands(f);
                target_slots.operands(f);
                selection.operands(f);
            }
            WaitingFor::ChooseManaColor {
                player: _,
                choice: _,
                context,
            } => {
                context.operands(f);
            }
            // CR 605.3b + CR 608.2d: a recipient prompt carries its paid mana ability as the
            // color prompt does; the rest of the prompt is compared whole.
            WaitingFor::NamedChoice {
                purpose: _,
                prior_quality_choices: _,
                substituted_quality: _,
                player: _,
                choice_type: _,
                options: _,
                source,
                persist_player: _,
                free_entry: _,
                decision_subject_id: _,
            } => {
                if let Some(pending) = source
                    .as_mut()
                    .and_then(|source| source.pending_mana_ability.as_deref_mut())
                {
                    pending.operands(f);
                }
            }
            WaitingFor::PayCost {
                player: _,
                kind: _,
                choices,
                count: _,
                min_count: _,
                resume,
            } => {
                f(Operand::Offered(choices));
                resume.operands(f);
            }
            WaitingFor::OrderTriggers {
                player: _,
                triggers,
            } => listed(triggers, ListOrder::Prompt, f),
            WaitingFor::ReplacementChoice {
                player: _,
                candidate_count: _,
                candidates,
                kind: _,
                last_applied_decides: _,
                remember_identity: _,
            } => {
                candidates.operands(f);
            }
            WaitingFor::DistributeAmong {
                player: _,
                total: _,
                targets,
                unit: _,
                scope,
            } => match scope {
                DistributionScope::DamageReplacement { destination, rows } => {
                    targets.operands(f);
                    destination.operands(f);
                    rows.operands(f);
                }
                DistributionScope::AnnouncedTargets
                | DistributionScope::ResolutionCandidates { .. } => {}
            },
            WaitingFor::OptionalCostChoice {
                player: _,
                cost: _,
                times_kicked: _,
                origin: _,
                gift_kind: _,
                pending_cast,
            } => {
                pending_cast.operands(f);
            }
            WaitingFor::OptionalEffectChoice {
                player: _,
                decision_subject_id,
                source_id,
                description: _,
                source_display_name: _,
                may_trigger_key,
                same_card_may_trigger_choice_available: _,
            } => {
                decision_subject_id.operands(f);
                source_id.operands(f);
                may_trigger_key.operands(f);
            }
            WaitingFor::ProliferateChoice {
                player: _,
                eligible,
            } => {
                eligible.operands(f);
            }
            WaitingFor::ManaSourceSelection {
                player: _,
                options,
                convoke_mode: _,
            } => {
                options.operands(f);
            }
            WaitingFor::EffectZoneChoice {
                player: _,
                cards,
                count: _,
                min_count: _,
                up_to: _,
                source_id,
                effect_kind: _,
                zone: _,
                destination: _,
                enter_tapped: _,
                enter_transformed: _,
                enters_under_player: _,
                enters_attacking: _,
                owner_library: _,
                track_exiled_by_source: _,
                face_down_in_exile: _,
                face_down_profile: _,
                with_entry_effect: _,
                enter_with_counters: _,
                conditional_enter_with_counters: _,
                count_param: _,
                library_position: _,
                library_shuffle: _,
                mass_library_order: _,
                is_cost_payment: _,
                enters_modified_if: _,
                duration: _,
                performed_by: _,
                privacy_zones: _,
                prior_choices: _,
            } => {
                cards.operands(f);
                source_id.operands(f);
            }
            WaitingFor::AbilityModeChoice {
                player: _,
                modal: _,
                source_id,
                mode_abilities: _,
                is_activated: _,
                ability_index: _,
                ability_cost: _,
                activation_cost_snapshot: _,
                activation_payment_mode: _,
                unavailable_modes: _,
            } => {
                source_id.operands(f);
            }
            WaitingFor::ReplacementDecisionOrder { player: _, objects } => {
                objects.operands(f);
            }
            WaitingFor::ChooseOneOfBranch {
                player: _,
                controller: _,
                source_id: _,
                branches: _,
                branch_descriptions: _,
                parent_occurrences: _,
                context: _,
                continuation: _,
                replacement_applied: _,
                remaining_players: _,
                trigger_context,
            } => trigger_context.operands(f),
            // CR 732.2a: a shortcut's game choices are the answers; what negotiation offers is taken.
            WaitingFor::LoopShortcut { .. }
            | WaitingFor::RespondToShortcut { .. }
            | WaitingFor::PrecastCopyShortcutOffer { .. }
            | WaitingFor::RespondToPrecastCopyShortcut { .. } => f(Operand::Offered(self)),
            WaitingFor::Priority { .. }
            | WaitingFor::ResolveAllConsent { .. }
            | WaitingFor::ResolveAllReady { .. }
            | WaitingFor::MeldPairChoice { .. }
            | WaitingFor::MeldAttackTargetChoice { .. }
            | WaitingFor::EntryAttackTargetChoice { .. }
            | WaitingFor::MulliganDecision { .. }
            | WaitingFor::OpeningHandBottomCards { .. }
            | WaitingFor::ManaPayment { .. }
            | WaitingFor::AssistChoosePlayer { .. }
            | WaitingFor::AssistPayment { .. }
            | WaitingFor::ChooseXValue { .. }
            | WaitingFor::DeclareAttackers { .. }
            | WaitingFor::DeclareBlockers { .. }
            | WaitingFor::UntapChoice { .. }
            | WaitingFor::ChooseUntapSubset { .. }
            | WaitingFor::ExertChoice { .. }
            | WaitingFor::EnlistChoice { .. }
            | WaitingFor::GameOver { .. }
            | WaitingFor::EntryControllerChoice { .. }
            | WaitingFor::CopyTargetChoice { .. }
            | WaitingFor::ExploreChoice { .. }
            | WaitingFor::ReturnAsAuraTarget { .. }
            | WaitingFor::ChooseTokenHost { .. }
            | WaitingFor::EquipTarget { .. }
            | WaitingFor::CrewVehicle { .. }
            | WaitingFor::StationTarget { .. }
            | WaitingFor::SaddleMount { .. }
            | WaitingFor::ScryChoice { .. }
            | WaitingFor::LibraryTopArrangement { .. }
            | WaitingFor::RippleRevealChoice { .. }
            | WaitingFor::RippleBottomOrder { .. }
            | WaitingFor::RevealUntilBottomOrder { .. }
            | WaitingFor::DigBottomOrder { .. }
            | WaitingFor::ArrangePlanarDeckTopChoice { .. }
            | WaitingFor::RedistributeLifeTotals { .. }
            | WaitingFor::CoinFlipKeepChoice { .. }
            | WaitingFor::DieKeepChoice { .. }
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
            | WaitingFor::ConniveDiscard { .. }
            | WaitingFor::DiscardChoice { .. }
            | WaitingFor::HeroEventChoice { .. }
            | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
            | WaitingFor::LearnChoice { .. }
            | WaitingFor::ManifestDreadChoice { .. }
            | WaitingFor::BetweenGamesSideboard { .. }
            | WaitingFor::BetweenGamesChoosePlayDraw { .. }
            | WaitingFor::ChooseStartingPlayer { .. }
            | WaitingFor::ChooseDrawStepOrder { .. }
            | WaitingFor::OpponentGuess { .. }
            | WaitingFor::SpellbookDraft { .. }
            | WaitingFor::DamageSourceChoice { .. }
            | WaitingFor::ModeChoice { .. }
            | WaitingFor::DiscardToHandSize { .. }
            | WaitingFor::ChooseGiftRecipient { .. }
            | WaitingFor::SpliceOffer { .. }
            | WaitingFor::DefilerPayment { .. }
            | WaitingFor::OrderCostReductions { .. }
            | WaitingFor::CastOffer { .. }
            | WaitingFor::ModalFaceChoice { .. }
            | WaitingFor::AlternativeCastChoice { .. }
            | WaitingFor::MutateMergeChoice { .. }
            | WaitingFor::CipherEncodeChoice { .. }
            | WaitingFor::CastingVariantChoice { .. }
            | WaitingFor::ChoosePermanentTypeSlot { .. }
            | WaitingFor::MultiTargetSelection { .. }
            | WaitingFor::ResolutionOptionalPaymentChoice { .. }
            | WaitingFor::PairChoice { .. }
            | WaitingFor::TributeChoice { .. }
            | WaitingFor::MiracleReveal { .. }
            | WaitingFor::OpponentMayChoice { .. }
            | WaitingFor::UnlessPayment { .. }
            | WaitingFor::UnlessPaymentChooseCost { .. }
            | WaitingFor::WardDiscardChoice { .. }
            | WaitingFor::WardSacrificeChoice { .. }
            | WaitingFor::UnlessBlightChoice { .. }
            | WaitingFor::UnlessBounceChoice { .. }
            | WaitingFor::ChooseRingBearer { .. }
            | WaitingFor::ChooseRoomDoor { .. }
            | WaitingFor::ChooseDungeon { .. }
            | WaitingFor::ChooseDungeonRoom { .. }
            | WaitingFor::SpecializeColor { .. }
            | WaitingFor::ActivationCostOneOfChoice { .. }
            | WaitingFor::CostTypeChoice { .. }
            | WaitingFor::BlightChoice { .. }
            | WaitingFor::PayManaAbilityMana { .. }
            | WaitingFor::ManaAbilityManaPayment { .. }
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
            | WaitingFor::TimeTravelChoice { .. }
            | WaitingFor::ChooseObjectsSelection { .. }
            | WaitingFor::CategoryChoice { .. }
            | WaitingFor::EachPlayerCopyChosenSelection { .. }
            | WaitingFor::KeepWithinTotalPowerChoice { .. }
            | WaitingFor::KeepExactPermanentsChoice { .. }
            | WaitingFor::CopyRetarget { .. }
            | WaitingFor::AssignCombatDamage { .. }
            | WaitingFor::AssignBlockerDamage { .. }
            | WaitingFor::MoveCountersDistribution { .. }
            | WaitingFor::RemoveCountersChoice { .. }
            | WaitingFor::PayAmountChoice { .. }
            | WaitingFor::RetargetChoice { .. }
            | WaitingFor::CombatTaxPayment { .. }
            | WaitingFor::PhyrexianPayment { .. } => {}
        }
    }
}

impl AdvanceOperands for GameAction {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            GameAction::TapLandForMana { selection, .. } => selection.operands(f),
            GameAction::ActivateManaSource { selection } => selection.operands(f),
            GameAction::UntapLandForMana { object_id } => object_id.operands(f),
            GameAction::SelectCards { cards } => cards.operands(f),
            GameAction::SelectTargets { targets } => targets.operands(f),
            GameAction::ChooseTarget { target } => target.operands(f),
            GameAction::ChooseDamageSource { source } => source.operands(f),
            GameAction::TapForConvoke {
                object_id,
                mana_type: _,
            } => object_id.operands(f),
            GameAction::ChooseLegend { keep } => keep.operands(f),
            GameAction::OrderTriggers { order } => {
                f(Operand::ListOpen);
                f(Operand::List(ListCarrier {
                    order: ListOrder::AnswerIndices,
                    list: order,
                }));
            }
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
            | GameAction::ArrangeLibraryTop { .. }
            | GameAction::BackToManaPayment
            | GameAction::SpendPoolMana { .. }
            | GameAction::UnspendPoolMana { .. }
            | GameAction::ChooseRemoveCounterCostDistribution { .. }
            | GameAction::SelectCoinFlips { .. }
            | GameAction::SelectDieRolls { .. }
            | GameAction::ChooseOutsideGameCards { .. }
            | GameAction::ChooseReplacement { .. }
            | GameAction::ChooseReplacementAndRemember { .. }
            | GameAction::SetReplacementAutoChoice { .. }
            | GameAction::ChooseEntryController { .. }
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
            | GameAction::SubmitVoteCandidate { .. }
            | GameAction::SubmitSpellbookDraft { .. }
            | GameAction::SubmitPilePartition { .. }
            | GameAction::ChoosePile { .. }
            | GameAction::ChooseBranch { .. }
            | GameAction::SubmitLifeRedistribution { .. }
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
            | GameAction::RevokeResolveAllConsent { .. } => {}
        }
    }
}

impl AdvanceOperands for ManaChoiceContext {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::ManaAbility(pending) => pending.operands(f),
            Self::ResolvingEffect(ability) => ability.operands(f),
        }
    }
}

impl AdvanceOperands for MayTriggerAutoChoiceKey {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            source_id,
            origin,
        } = self;
        source_id.operands(f);
        origin.operands(f);
    }
}

impl AdvanceOperands for TargetSelectionSlot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            legal_targets,
            optional: _,
            chooser: _,
            effect_kind: _,
            effect_detail: _,
        } = self;
        offered_targets(legal_targets, f);
    }
}

/// A target list: its elements are offered, and kept in the battlefield scan's order.
fn offered_targets(targets: &mut Vec<TargetRef>, f: &mut impl FnMut(Operand<'_>)) {
    f(Operand::ListOpen);
    f(Operand::List(ListCarrier {
        order: ListOrder::Battlefield,
        list: targets,
    }));
    f(Operand::Offered(targets));
}

impl AdvanceOperands for TargetSelectionProgress {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            current_slot: _,
            selected_slots,
            current_legal_targets,
            repair,
        } = self;
        selected_slots.operands(f);
        offered_targets(current_legal_targets, f);
        for crate::game::ability_utils::HeldTargetAnswer {
            position: _,
            target,
        } in repair.iter_mut().flat_map(|held| held.iter_mut())
        {
            target.operands(f);
        }
    }
}

impl AdvanceOperands for PendingTriggerSummary {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            source_name: _,
            description: _,
        } = self;
        source_id.operands(f);
    }
}

impl AdvanceOperands for ReplacementCandidateSummary {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source_id,
            source_name: _,
            description: _,
            damage,
        } = self;
        source_id.operands(f);
        damage.operands(f);
    }
}

impl AdvanceOperands for DamageOption {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self { rows, destination } = self;
        rows.operands(f);
        destination.operands(f);
    }
}

impl AdvanceOperands for DamageRow {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            occurrence: _, // Local to the batch, independent of object allocation.
            source,
            origin,
            additional_origins,
            recipient,
            via,
            incoming: _,
            max: _,
        } = self;
        source.operands(f);
        origin.operands(f);
        additional_origins.operands(f);
        recipient.operands(f);
        via.operands(f);
    }
}

impl AdvanceOperands for GrantedActivationPaymentSnapshot {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            spending,
            ability_tag: _,
            mana_color_constraint: _,
        } = self;
        spending.operands(f);
    }
}

impl AdvanceOperands for GrantedActivationManaSpending {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            grant,
            concession: _,
        } = self;
        grant.operands(f);
    }
}

impl AdvanceOperands for ActivatedAbilityGrant {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            transient_id,
            mod_index: _,
            recipient,
            beneficiary: _,
        } = self;
        f(Operand::Id(Allocator::ContinuousEffect, transient_id));
        recipient.operands(f);
    }
}

impl AdvanceOperands for ManaSourceSelection {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            ability_index: _,
            mana_type: _,
            output: _,
            atomic_combination: _,
            restrictions: _,
            penalty: _,
            taps_for_mana,
        } = self;
        source.operands(f);
        taps_for_mana.operands(f);
    }
}

impl AdvanceOperands for TapsForManaSelection {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            source,
            occurrence: _,
            production_override: _,
        } = self;
        source.operands(f);
    }
}

impl AdvanceOperands for PendingManaAbility {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            player: _,
            source_id,
            ability_index: _,
            rules_execution_node,
            ability_snapshot: _,
            granted_activation_payment,
            announced_source_incarnation,
            announced_usage_key,
            color_override: _,
            selected_taps_for_mana,
            resume,
            cost_move_resume,
            chosen_tappers,
            chosen_discards,
            chosen_mana_payment: _,
            payment_mode: _,
            pinned_pool_units,
            chosen_counter_counts: _,
            chosen_x: _,
            collected_evidence,
            chosen_exiled,
            chosen_sacrificed_battlefield,
            cost_paid_object,
            cost_removed_counters: _,
            batch_siblings,
        } = self;
        if let Some(incarnation) = announced_source_incarnation {
            f(Operand::Incarnation(*source_id, incarnation));
        }
        source_id.operands(f);
        rules_execution_node.operands(f);
        granted_activation_payment.operands(f);
        announced_usage_key.operands(f);
        selected_taps_for_mana.operands(f);
        resume.operands(f);
        cost_move_resume.operands(f);
        chosen_tappers.operands(f);
        chosen_discards.operands(f);
        pinned_pool_units.operands(f);
        collected_evidence.operands(f);
        chosen_exiled.operands(f);
        chosen_sacrificed_battlefield.operands(f);
        cost_paid_object.operands(f);
        batch_siblings.operands(f);
    }
}

impl AdvanceOperands for ManaAbilityResume {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::TurnFaceUp {
                player: _,
                source,
                cost: _,
                announced_x: _,
                cost_source: _,
            } => source.operands(f),
            Self::RoomUnlock {
                player: _,
                object_id,
                door: _,
                cost: _,
            }
            | Self::Foretell {
                player: _,
                object_id,
                cost: _,
                payment_cost: _,
                turn_foretold: _,
            } => object_id.operands(f),
            Self::ManaSourceSelection {
                player: _,
                options,
                convoke_mode: _,
            } => options.operands(f),
            Self::UnlessPayment {
                outer_player: _,
                cost: _,
                pending_effect,
                trigger_event,
                effect_description: _,
                remaining: _,
                affected_object,
                repeat: _,
            } => {
                pending_effect.operands(f);
                trigger_event.operands(f);
                affected_object.operands(f);
            }
            Self::CombatTaxPayment {
                player: _,
                context: _,
                total_cost: _,
                per_creature,
                pending: _,
            } => {
                for (id, _) in per_creature {
                    id.operands(f);
                }
            }
            Self::EffectPayCost {
                payer: _,
                return_to: _,
                ability,
                cost: _,
            } => ability.operands(f),
            Self::ManaAbilityManaPayment {
                pending_mana_ability,
            } => pending_mana_ability.operands(f),
            Self::OptionalEffectPayment {
                player: _,
                decision_subject_id,
                source_id,
                description: _,
                source_display_name: _,
                may_trigger_key,
                same_card_may_trigger_choice_available: _,
            } => {
                decision_subject_id.operands(f);
                source_id.operands(f);
                may_trigger_key.operands(f);
            }
            Self::Priority
            | Self::CompanionToHand { .. }
            | Self::PlanarDieRoll { .. }
            | Self::EndContinuousEffect { .. }
            | Self::ManaPayment { .. }
            | Self::PhyrexianCastPayment { .. }
            | Self::FinalizePendingManaPayment { .. } => {}
        }
    }
}

impl AdvanceOperands for CostResume {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::Spell { spell }
            | Self::SpellCost {
                spell,
                cost: _,
                source: _,
            } => spell.operands(f),
            Self::ManaAbility { mana_ability } => mana_ability.operands(f),
            Self::TeamTapPayment {
                aggregate: _,
                eligible,
                selected,
                remaining: _,
                filter: _,
                ability,
            } => {
                eligible.operands(f);
                selected.operands(f);
                ability.operands(f);
            }
            Self::TurnFaceUp {
                source,
                cost_source: _,
                remaining_cost: _,
            } => source.operands(f),
            Self::Resolution => {}
        }
    }
}

/// An activation's record inside a prompt: its source's last known information is what the
/// prompt shows, so it is offered, not advanced.
fn offered_activation_record(
    record: &mut AbilityActivationRecord,
    f: &mut impl FnMut(Operand<'_>),
) {
    let AbilityActivationRecord {
        activator: _,
        source,
        source_lki,
        source_zone: _,
        ability_tag: _,
        is_loyalty_ability: _,
        activation_cost: _,
        targets,
    } = record;
    source.operands(f);
    f(Operand::Offered(source_lki));
    targets.operands(f);
}

impl AdvanceOperands for PendingCast {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            linked_exile,
            object_id,
            card_id: _,
            ability,
            cost: _,
            prepaid_actual_mana_spent: _,
            base_cost: _,
            declared_mana_additions: _,
            accepted_cost_reductions: _,
            cost_reduction_election: _,
            activation_cost_snapshot: _,
            activation_cost: _,
            activation_cost_paused_on_draw: _,
            deferred_hand_discard_cost: _,
            prepaid_finalization: _,
            deferred_life_gain_cost: _,
            activation_ability_index: _,
            pending_loyalty_activation_player: _,
            target_constraints: _,
            crime_candidate: _,
            casting_variant: _,
            alternative_cost_keyword: _,
            casting_permission_index: _,
            cast_timing_permission: _,
            distribute: _,
            origin_zone: _,
            additional_cost_flow: _,
            deferred_required_additional_cost: _,
            additional_cost_queue: _,
            additional_cost_prompt: _,
            paying_additional_cost: _,
            object_cost_origin: _,
            deferred_discard_origin: _,
            additional_cost_source: _,
            additional_cost_payment_mode: _,
            deferred_modal_choice: _,
            deferred_target_selection: _,
            chosen_modes: _,
            additional_cost_decided: _,
            keyword_queue_before_targets: _,
            alternative_cost_election: _,
            declared_kickers_to_pay: _,
            declined_kickers: _,
            convoked_creatures,
            delved_cards,
            deferred_sacrificed_permanents: _,
            deferred_tapped_permanents: _,
            unpaid_replicate_energy: _,
            pinned_pool_units,
            cancel_restore_prepared_source,
            payment_mode: _,
            assist_state: _,
            activation_residual: _,
            activation_target_selection: _,
            activation_cost_committed: _,
            blight_in_flight: _,
            alt_cost_grant_source,
            activation_trigger_collection,
            activation_phyrexian_intent: _,
            restore_face_down_in_origin_zone: _,
        } = self;
        if let Some(record) = activation_trigger_collection
            .as_deref_mut()
            .and_then(|collection| collection.announced_ability_mut())
            .and_then(|ability| ability.activation_record.as_deref_mut())
        {
            f(Operand::Offered(&mut record.source_lki));
        }
        object_id.operands(f);
        let record = ability.activation_record.take();
        ability.operands(f);
        ability.activation_record = record;
        if let Some(record) = ability.activation_record.as_deref_mut() {
            offered_activation_record(record, f);
        }
        convoked_creatures.operands(f);
        delved_cards.operands(f);
        pinned_pool_units.operands(f);
        cancel_restore_prepared_source.operands(f);
        alt_cost_grant_source.operands(f);
        linked_exile.operands(f);
    }
}

impl AdvanceOperands for ResolvedRulesCommand {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::ManaInsert(command) => command.operands(f),
            Self::ManaSpend(command) => command.operands(f),
            Self::PlayerEdit(command) => command.operands(f),
            Self::ObjectEdit(command) => command.operands(f),
            Self::ObjectCounter(command) => command.operands(f),
            Self::ObjectTransform(command) => command.operands(f),
            Self::Attachment(command) => command.operands(f),
            Self::DelayedTriggerInstall(command) => command.operands(f),
            Self::ContinuousEffect(command) => command.operands(f),
            Self::CombatMembership(command) => command.operands(f),
            Self::ControllerOverride(command) => command.operands(f),
            Self::ObjectProvenance(command) => command.operands(f),
            Self::ObjectCease(command) => command.operands(f),
            Self::PlayerLeave(command) => command.operands(f),
            Self::TokenCreation(command) => command.operands(f),
            Self::Information(command) => command.operands(f),
            Self::LedgerEdit(command) => command.operands(f),
            Self::LibraryShuffle(command) => command.operands(f),
            Self::RandomDraw(command) => command.operands(f),
            Self::ZoneChange(command) => command.operands(f),
            Self::FrameTransition(command) => command.operands(f),
            Self::PromptTransition(command) => command.operands(f),
            Self::TriggerCollection(command) => command.operands(f),
            Self::StackPush(command) => command.operands(f),
            Self::StackEntryFinalize(command) => command.operands(f),
            Self::UncommittedTriggerRemoval(command) => command.operands(f),
            Self::StackRemoval(command) => command.operands(f),
            Self::StackEntryEdit(command) => command.operands(f),
            Self::ZoneRecord(command) => command.operands(f),
            Self::ManaPoolEdit(command) => command.operands(f),
            Self::CopyCreation(command) => command.operands(f),
            Self::LibraryArrangement(command) => command.operands(f),
        }
    }
}

impl AdvanceOperands for ResolvedCommandJournalEntry {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            ordinal,
            node,
            command,
        } = self;
        ordinal.operands(f);
        node.operands(f);
        command.operands(f);
    }
}

impl<T: AdvanceOperands + Clone> AdvanceOperands for Arc<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        Arc::make_mut(self).operands(f);
    }
}

impl<T: AdvanceOperands + Clone + 'static> AdvanceOperands for im::Vector<T> {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        f(Operand::ListOpen);
        self.iter_mut().for_each(|value| value.operands(f));
        f(Operand::List(ListCarrier {
            order: ListOrder::Unordered,
            list: self,
        }));
    }
}

impl AdvanceOperands for RepetitionSlice {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        let Self {
            entries,
            nodes,
            produced,
            spent,
            settles,
        } = self;
        // The slice's own vectors are its journal, not lists of a record.
        entries.iter_mut().for_each(|value| value.operands(f));
        nodes.iter_mut().for_each(|value| value.operands(f));
        produced.iter_mut().for_each(|value| value.operands(f));
        spent.iter_mut().for_each(|value| value.operands(f));
        settles.iter_mut().for_each(|value| value.operands(f));
    }
}

impl AdvanceOperands for GameEvent {
    fn operands(&mut self, f: &mut impl FnMut(Operand<'_>)) {
        match self {
            Self::GameStarted
            | Self::HiddenSearchViewed {
                searcher: _,
                cards: _,
                audience: _,
            }
            | Self::TurnStarted {
                player_id: _,
                turn_number: _,
            }
            | Self::ExtraTurnCreated {
                player_id: _,
                anchor: _,
            }
            | Self::PhaseChanged { phase: _ }
            | Self::PhaseChangedFor {
                phase: _,
                player: _,
            }
            | Self::PriorityPassed { player_id: _ }
            | Self::ManaRecolored {
                player_id: _,
                from: _,
                to: _,
            }
            | Self::PlayerLost {
                player_id: _,
                reasons: _,
            }
            | Self::MulliganStarted
            | Self::PlayerPhasedOut { player_id: _ }
            | Self::PlayerPhasedIn { player_id: _ }
            | Self::GameOver { winner: _ }
            | Self::UnTellPerformed { player: _, tell: _ }
            | Self::PhraseSaid {
                player: _,
                phrase: _,
            }
            | Self::DayNightChanged {
                new_state: _,
                previous: _,
            }
            | Self::ChosenNumbersRevealed { numbers: _ }
            | Self::PlayerEliminated { player_id: _ }
            | Self::CrimeCommitted { player_id: _ }
            | Self::FaceDilemmaPlaced { player_id: _ }
            | Self::PlayerPerformedAction {
                player_id: _,
                action: _,
                look_count: _,
                scry_bottom_count: _,
                scry_top_count: _,
            }
            | Self::MonarchChanged { player_id: _ }
            | Self::CityBlessingGained { player_id: _ }
            | Self::EnduringStoryGained { player_id: _ }
            | Self::DieRollIgnored {
                player_id: _,
                sides: _,
                result: _,
            }
            | Self::StartingPlayerContest {
                rounds: _,
                winner: _,
            }
            | Self::CoinFlipped {
                player_id: _,
                won: _,
            }
            | Self::RoomEntered {
                player_id: _,
                dungeon: _,
                room_index: _,
                room_name: _,
            }
            | Self::DungeonCompleted {
                player_id: _,
                dungeon: _,
            }
            | Self::PlanarDieRolled {
                player_id: _,
                face: _,
            }
            | Self::InitiativeTaken { player_id: _ }
            | Self::AttractionsRolledToVisit {
                player_id: _,
                rolls: _,
            }
            | Self::CompanionRevealed {
                player: _,
                card_name: _,
            }
            | Self::CompanionMovedToHand {
                player: _,
                card_name: _,
            }
            | Self::SpeedChanged {
                player: _,
                old_speed: _,
                new_speed: _,
            }
            | Self::PhysicalContestStarted {
                kind: _,
                participants: _,
            }
            | Self::PhysicalContestResolved {
                kind: _,
                participants: _,
                result: _,
            }
            | Self::Clash {
                controller: _,
                opponent: _,
                controller_mana_value: _,
                opponent_mana_value: _,
                result: _,
            }
            | Self::DebugActionUsed {
                player_id: _,
                description: _,
            }
            | Self::DebugPermissionGranted {
                host: _,
                player_id: _,
            }
            | Self::DebugPermissionRevoked {
                host: _,
                player_id: _,
            } => {}
            Self::SpellCast {
                card_id: _,
                controller: _,
                object_id,
                cast_mana_value: _,
                cast_mana_spent: _,
                cast_incarnation,
                linked_exile,
            } => {
                if let Some(incarnation) = cast_incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
                linked_exile.operands(f);
            }
            Self::LandPlayed {
                object_id,
                player_id: _,
                from_zone: _,
                linked_exile,
            } => {
                object_id.operands(f);
                linked_exile.operands(f);
            }
            Self::XValueChosen {
                player: _,
                object_id,
                value: _,
            }
            | Self::Foretold {
                player_id: _,
                object_id,
            }
            | Self::BecameForetold { object_id }
            | Self::PermanentUntapped { object_id }
            | Self::PermanentPhasedOut {
                object_id,
                indirect: _,
            }
            | Self::PermanentPhasedIn { object_id }
            | Self::StackPushed { object_id }
            | Self::StackResolved {
                object_id,
                outcome: _,
            }
            | Self::Milled {
                player_id: _,
                object_id,
                to: _,
            }
            | Self::DamageCleared { object_id }
            | Self::Evolved { object_id }
            | Self::ObjectTouched {
                player: _,
                object_id,
            }
            | Self::ObjectConjured { object_id, name: _ }
            | Self::CardCopyCreated { object_id, name: _ }
            | Self::ControllerChanged {
                object_id,
                old_controller: _,
                new_controller: _,
                evidence: _,
            }
            | Self::Transformed { object_id }
            | Self::Flipped { object_id }
            | Self::Specialized {
                object_id,
                color: _,
            }
            | Self::TurnedFaceDown { object_id }
            | Self::Cycled {
                player_id: _,
                object_id,
            }
            | Self::Regenerated { object_id }
            | Self::CreatureSuspected { object_id }
            | Self::CreatureNoLongerSuspected { object_id }
            | Self::Detained { object_id }
            | Self::BecamePrepared { object_id }
            | Self::BecameUnprepared { object_id }
            | Self::CaseSolved { object_id }
            | Self::ClassLevelGained {
                object_id,
                level: _,
            }
            | Self::RoomDoorUnlocked {
                player_id: _,
                object_id,
                door: _,
                fully_unlocked: _,
            }
            | Self::BecomesPlotted {
                object_id,
                player_id: _,
            }
            | Self::AttractionOpened {
                player_id: _,
                object_id,
            }
            | Self::ContraptionAssembled {
                player_id: _,
                object_id,
                sprocket: _,
            }
            | Self::StickerPlaced {
                player_id: _,
                object_id,
                kind: _,
            } => {
                object_id.operands(f);
            }
            Self::Mutated {
                merged_id,
                merging_id,
                controller: _,
            } => {
                merged_id.operands(f);
                merging_id.operands(f);
            }
            Self::Augmented {
                merged_id,
                augmenting_id,
                controller: _,
            } => {
                merged_id.operands(f);
                augmenting_id.operands(f);
            }
            Self::Melded {
                object_id,
                partner_id,
                controller: _,
            } => {
                object_id.operands(f);
                partner_id.operands(f);
            }
            Self::SpellCopied {
                card_id: _,
                controller: _,
                object_id,
                original_id,
            } => {
                object_id.operands(f);
                original_id.operands(f);
            }
            Self::AbilityActivated {
                player_id: _,
                source_id,
                kind: _,
                departed_source_lki,
                trigger_state: _,
                stack_entry,
                activation_cost: _,
                loyalty_counters_removed: _,
            } => {
                source_id.operands(f);
                if let Some(lki) = departed_source_lki {
                    lki_operands(lki, *source_id, f);
                }
                stack_entry.operands(f);
            }
            Self::ZoneChanged {
                object_id,
                from: _,
                to: _,
                record,
            } => {
                object_id.operands(f);
                record.operands(f);
            }
            Self::LifeChanged {
                player_id,
                amount,
                new_total,
                damage_source,
            } => {
                reading(f, ReadingSubject::Reports, ReadingRef::I32(amount));
                if let Some(ReportedLife { total, projection }) = &mut new_total.0 {
                    f(Operand::Reading(
                        ReadingSubject::Balance(Balance::Life(*player_id), None),
                        ReadingRef::I32(total),
                    ));
                    // The projection is the total's against the starting total its bar records,
                    // so a moved total moves it.
                    if let Some(bar) = projection.and_then(|projection| projection.bar) {
                        *projection = LifeProjection::of(*total, bar.starting);
                    }
                }
                damage_source.0.operands(f);
            }
            Self::ManaAdded {
                player_id: _,
                mana_type: _,
                source_id,
                tap_state: _,
            }
            | Self::TappedForMana {
                player_id: _,
                source_id,
                produced: _,
                tap_state: _,
            }
            | Self::ManaAbilityProduced {
                player_id: _,
                source_id,
                produced: _,
                resolution: _,
                trigger_state: _,
            }
            | Self::ManaPoolEmptied {
                player_id: _,
                source_id,
                color: _,
            }
            | Self::EffectResolved {
                kind: _,
                source_id,
                subject: _,
            }
            | Self::ContinuousEffectEnded {
                group: _,
                source_id,
                player: _,
            }
            | Self::ReplacementApplied {
                source_id,
                event_type: _,
            }
            | Self::Firebend {
                source_id,
                controller: _,
            }
            | Self::Airbend {
                source_id,
                controller: _,
            }
            | Self::Earthbend {
                source_id,
                controller: _,
            }
            | Self::Waterbend {
                source_id,
                controller: _,
            }
            | Self::NinjutsuActivated {
                player_id: _,
                source_id,
            }
            | Self::KeywordAbilityActivated {
                ability_tag: _,
                player_id: _,
                source_id,
                is_mana_ability: _,
            }
            | Self::VoteCast {
                voter: _,
                choice: _,
                source_id,
            }
            | Self::VoteResolved {
                source_id,
                tallies: _,
            } => {
                source_id.operands(f);
            }
            Self::ManaBurn {
                player_id: _,
                amount,
            } => {
                reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
            }
            Self::PermanentTapped {
                object_id,
                caused_by,
                incarnation,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
                caused_by.operands(f);
            }
            Self::TurnedFaceUp {
                object_id,
                incarnation,
                zone: _,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
            }
            Self::CreatureExerted {
                object_id,
                player: _,
                origin: _,
                attack_permission,
            } => {
                object_id.operands(f);
                attack_permission.operands(f);
            }
            Self::CreatureEnlisted {
                attacker,
                tapped,
                tapped_snapshot,
            } => {
                attacker.operands(f);
                tapped.operands(f);
                tapped_snapshot.operands(f);
            }
            // The snapshot names an exact incarnation, which differs on every
            // repetition; its Incarnation + Object operands let the period
            // batch align it.
            Self::Explored {
                explorer,
                revealed: _,
            } => {
                if let Some(explorer) = explorer {
                    explorer.identity.operands(f);
                }
            }
            Self::ArmyAmassed {
                object_id,
                source_id,
                controller: _,
            }
            | Self::TokenCreated {
                object_id,
                name: _,
                source_id,
            } => {
                object_id.operands(f);
                source_id.operands(f);
            }
            Self::CardsDrawn {
                player_id: _,
                count,
                hand_slot: _,
            } => {
                reading(f, ReadingSubject::Reports, ReadingRef::U32(count));
            }
            Self::CardDrawn {
                player_id,
                object_id,
                nth_in_turn,
                nth_in_step,
            } => {
                object_id.operands(f);
                reading(
                    f,
                    ReadingSubject::Count(Count::DrawsThisTurn(*player_id)),
                    ReadingRef::U32(nth_in_turn),
                );
                reading(
                    f,
                    ReadingSubject::Count(Count::DrawsThisStep(*player_id)),
                    ReadingRef::U32(nth_in_step),
                );
            }
            Self::Discarded {
                player_id: _,
                object_id,
                source_id,
            } => {
                object_id.operands(f);
                source_id.operands(f);
            }
            // CR 400.7: the departed incarnation advances with its object, as
            // `PermanentTapped`'s does.
            Self::CreatureDestroyed {
                object_id,
                source_id,
                incarnation,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
                source_id.operands(f);
            }
            Self::PermanentSacrificed {
                object_id,
                player_id: _,
                incarnation,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
            }
            Self::AbilityTriggered {
                stack_entry,
                source_id,
                controller: _,
                origin: _,
                causes,
            } => {
                stack_entry.operands(f);
                source_id.operands(f);
                causes.operands(f);
            }
            Self::ResolutionHalted { involved } => {
                involved.operands(f);
                f(Operand::IdSorted(IdSorted::Objects(involved)));
            }
            Self::ShortcutRepetition {
                controller: _,
                repetition,
            } => {
                reading(f, ReadingSubject::Repetition, ReadingRef::U32(repetition));
            }
            Self::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: _,
                excess,
                source_incarnation,
                target_incarnation,
            } => {
                if let Some(incarnation) = source_incarnation {
                    f(Operand::Incarnation(*source_id, incarnation));
                }
                if let (TargetRef::Object(id), Some(incarnation)) = (&*target, target_incarnation) {
                    f(Operand::Incarnation(*id, incarnation));
                }
                source_id.operands(f);
                target.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
                reading(f, ReadingSubject::Reports, ReadingRef::U32(excess));
            }
            Self::DamagePrevented {
                source_id,
                target,
                amount,
            } => {
                source_id.operands(f);
                target.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
            }
            Self::SpellCountered {
                object_id,
                countered_by,
                countered_by_controller: _,
            } => {
                object_id.operands(f);
                countered_by.operands(f);
            }
            // CR 733.1: an undone cast; only the spell it concerns is an operand.
            Self::SpellCastCancelled {
                player_id: _,
                object_id,
                returned_to: _,
            } => {
                object_id.operands(f);
            }
            Self::CounterAdded {
                object_id,
                counter_type: _,
                count,
                actor: _,
                instruction_lead: _,
            }
            | Self::CounterRemoved {
                object_id,
                counter_type: _,
                count,
                instruction_lead: _,
            } => {
                object_id.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(count));
            }
            Self::DieRolled {
                player_id: _,
                sides: _,
                result: _,
                pre_entry_source,
            } => {
                pre_entry_source.operands(f);
            }
            Self::SagaChapterAbilityResolved {
                saga,
                controller: _,
                chapter: _,
                final_chapter: _,
            } => {
                saga.operands(f);
            }
            Self::ObjectIntensified { object_id, amount } => {
                object_id.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
            }
            Self::GotchaSaid {
                player: _,
                source,
                returns,
            } => {
                source.operands(f);
                returns.operands(f);
            }
            Self::Attached {
                attachment_id,
                target,
            } => {
                attachment_id.operands(f);
                target.operands(f);
            }
            Self::Unattached {
                attachment_id,
                old_target,
            } => {
                attachment_id.operands(f);
                old_target.operands(f);
            }
            Self::AttackersDeclared {
                attacker_ids,
                defending_player: _,
                attacks,
                declaration_records,
            } => {
                attacker_ids.operands(f);
                for (attacker, target) in attacks {
                    attacker.operands(f);
                    target.operands(f);
                }
                declaration_records.operands(f);
            }
            Self::BlockersDeclared {
                assignments,
                blocker_incarnations,
            } => {
                for (index, (blocker, attacker)) in assignments.iter_mut().enumerate() {
                    if let Some(Some(incarnation)) = blocker_incarnations.get_mut(index) {
                        f(Operand::Incarnation(*blocker, incarnation));
                    }
                    blocker.operands(f);
                    attacker.operands(f);
                }
            }
            Self::AttackerBecameBlocked {
                attacker,
                attacker_incarnation,
            } => {
                if let Some(incarnation) = attacker_incarnation {
                    f(Operand::Incarnation(*attacker, incarnation));
                }
                attacker.operands(f);
            }
            Self::AttackerBecameBlockedByFilteredBlocker { attacker, blocker } => {
                attacker.operands(f);
                blocker.operands(f);
            }
            Self::CombatTaxPaid {
                player: _,
                total_mana_value,
            } => {
                reading(
                    f,
                    ReadingSubject::Reports,
                    ReadingRef::U32(total_mana_value),
                );
            }
            Self::CombatTaxDeclined { player: _, dropped } => {
                dropped.operands(f);
            }
            Self::BecomesTarget {
                target,
                source_id,
                source_controller: _,
                targeter,
            } => {
                target.operands(f);
                source_id.operands(f);
                match targeter {
                    Some(Targeter::Spell(announcement)) => announcement.operands(f),
                    Some(Targeter::Ability(_)) | None => {}
                }
            }
            Self::VehicleCrewed {
                vehicle_id,
                source,
                creatures,
            } => {
                vehicle_id.operands(f);
                source.operands(f);
                creatures.operands(f);
            }
            Self::Stationed {
                spacecraft_id,
                creature_id,
                counters_added,
            } => {
                spacecraft_id.operands(f);
                creature_id.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(counters_added));
            }
            Self::Saddled {
                mount_id,
                source,
                creatures,
            } => {
                mount_id.operands(f);
                source.operands(f);
                creatures.operands(f);
            }
            Self::LibraryPileDisclosed(disclosure) => disclosure.private_cards.operands(f),
            Self::CardsRevealed {
                player: _,
                card_ids,
                card_names: _,
                occurrences,
            } => {
                card_ids.operands(f);
                occurrences.operands(f);
            }
            Self::CombatDamageDealtToPlayer {
                player_id: _,
                source_amounts,
                total_damage,
                source_incarnations,
            } => {
                for (source, amount) in source_amounts {
                    source.operands(f);
                    reading(f, ReadingSubject::Reports, ReadingRef::U32(amount));
                }
                reading(f, ReadingSubject::Reports, ReadingRef::U32(total_damage));
                source_incarnations.operands(f);
            }
            Self::CardPredicateGuessMade {
                player_id: _,
                source_id,
                choice: _,
            }
            | Self::CardNamed {
                player_id: _,
                source_id,
                name: _,
            } => {
                source_id.operands(f);
            }
            Self::RingTemptsYou {
                player_id: _,
                chosen_bearer,
            } => {
                chosen_bearer.operands(f);
            }
            Self::Planeswalked {
                player_id: _,
                from,
                to,
            } => {
                from.operands(f);
                to.operands(f);
            }
            Self::ChaosEnsued { plane_id } => {
                plane_id.operands(f);
            }
            Self::SchemeSetInMotion {
                player_id: _,
                scheme_id,
            }
            | Self::SchemeAbandoned {
                player_id: _,
                scheme_id,
            } => {
                scheme_id.operands(f);
            }
            Self::AttractionVisited {
                player_id: _,
                roll: _,
                attraction_id,
            } => {
                attraction_id.operands(f);
            }
            Self::ContraptionCranked {
                player_id: _,
                sprocket: _,
                contraption_id,
            } => {
                contraption_id.operands(f);
            }
            Self::CreatureExploited {
                exploiter,
                exploiter_incarnation,
                sacrificed,
                record,
            } => {
                if let Some(incarnation) = exploiter_incarnation {
                    f(Operand::Incarnation(*exploiter, incarnation));
                }
                exploiter.operands(f);
                sacrificed.operands(f);
                record.operands(f);
            }
            Self::EnergyChanged { player: _, delta }
            | Self::PlayerCounterChanged {
                player: _,
                counter_kind: _,
                delta,
            } => {
                reading(f, ReadingSubject::Reports, ReadingRef::I32(delta));
            }
            Self::ManaExpended {
                player_id,
                amount_spent,
                new_cumulative,
            } => {
                reading(f, ReadingSubject::Reports, ReadingRef::U32(amount_spent));
                reading(
                    f,
                    ReadingSubject::Count(Count::TurnTally(ResolvedTurnTally::ManaSpentOnSpells {
                        player: *player_id,
                    })),
                    ReadingRef::U32(new_cumulative),
                );
            }
            Self::PowerToughnessChanged {
                object_id,
                incarnation,
                kind: _,
                power,
                toughness,
                power_delta,
                toughness_delta,
            } => {
                if let Some(incarnation) = incarnation {
                    f(Operand::Incarnation(*object_id, incarnation));
                }
                object_id.operands(f);
                let id = *object_id;
                reading(
                    f,
                    ReadingSubject::Count(Count::Characteristic(id, Characteristic::Power)),
                    ReadingRef::I32(power),
                );
                reading(
                    f,
                    ReadingSubject::Count(Count::Characteristic(id, Characteristic::Toughness)),
                    ReadingRef::I32(toughness),
                );
                reading(f, ReadingSubject::Reports, ReadingRef::I64(power_delta));
                reading(f, ReadingSubject::Reports, ReadingRef::I64(toughness_delta));
            }
            Self::CascadeMissed {
                controller: _,
                source_id,
                exiled_count,
            } => {
                source_id.operands(f);
                reading(f, ReadingSubject::Reports, ReadingRef::U32(exiled_count));
            }
        }
    }
}

impl ReadingRef<'_> {
    fn get(&self) -> i128 {
        match self {
            Self::U32(value) => i128::from(**value),
            Self::U64(value) => i128::from(**value),
            Self::Usize(value) => **value as i128,
            Self::I32(value) => i128::from(**value),
            Self::I64(value) => i128::from(**value),
        }
    }

    /// `None` when `value` is outside the stored type's range.
    fn set(&mut self, value: i128) -> Option<()> {
        match self {
            Self::U32(stored) => **stored = value.try_into().ok()?,
            Self::U64(stored) => **stored = value.try_into().ok()?,
            Self::Usize(stored) => **stored = value.try_into().ok()?,
            Self::I32(stored) => **stored = value.try_into().ok()?,
            Self::I64(stored) => **stored = value.try_into().ok()?,
        }
        Some(())
    }
}

/// A resource a repetition took by its position in an order read on its start frame: the next
/// repetition takes whatever holds that position on its own start frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Positional {
    /// The player whose order it is: the library's owner, or the payer.
    owner: PlayerId,
    order: PositionOrder,
    index: usize,
    id: ObjectId,
    incarnation: u64,
    timestamp: u64,
    /// The zone the repetition moves the card to.
    landing: Zone,
    departure: crate::analysis::resource::LibraryDeparture,
}

/// The order a positional resource's index is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PositionOrder {
    /// CR 121.1 + CR 701.17a: draws and mills take the top cards of the owner's library.
    Library,
    /// CR 601.2g + CR 601.2h + CR 732.2a: which source a payment sacrifices is the payer's choice,
    /// which no rule orders, so the next repetition's is the payer's own auto-tap order read on
    /// its frame.
    ManaSources,
}

/// The pre-existing resources `slice` takes by position, each at its position in `start`: the
/// cards it moves out of a library, and the sources whose mana ability it activates and which it
/// moves off the battlefield (the sacrifice the ability's cost makes); with `start`'s source rows
/// for those sources' payers.
fn positional_cards(slice: &RepetitionSlice, start: &GameState) -> (Vec<Positional>, SourceRows) {
    use crate::analysis::resource::LibraryDeparture;
    let moved = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ZoneChange(command)) if command.from == Zone::Library => {
                // CR 701.17a: the journal does not tell a mill from another move out of a
                // library, so a move that is no draw reads as a mill, which can only end a walk.
                let departure = LibraryDeparture::Mill;
                Some((
                    command.owner,
                    command.object.object_id,
                    command.to,
                    departure,
                ))
            }
            Some(ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                edit:
                    ResolvedLedgerEdit::CardsDrawn {
                        player,
                        drawn_object: Some(drawn),
                        ..
                    },
                cause: _,
            })) => Some((*player, drawn.object_id, Zone::Hand, LibraryDeparture::Draw)),
            _ => None,
        });
    let mut cards: Vec<Positional> = Vec::new();
    for (owner, id, landing, departure) in moved {
        // CR 121.1: a card the slice draws is a draw, whichever record names it first.
        if let Some(card) = cards.iter_mut().find(|card| card.id == id) {
            if departure == LibraryDeparture::Draw {
                card.departure = departure;
            }
            continue;
        }
        if id.0 >= start.next_object_id {
            continue;
        }
        let index = start
            .players
            .iter()
            .find(|player| player.id == owner)
            .and_then(|player| player.library.index_of(&id));
        if let (Some(index), Some(object)) = (index, start.objects.get(&id)) {
            cards.push(Positional {
                owner,
                order: PositionOrder::Library,
                index,
                id,
                incarnation: object.incarnation,
                timestamp: object.timestamp,
                landing,
                departure,
            });
        }
    }
    let mut sources: Vec<(ObjectId, Zone)> = Vec::new();
    for node in slice.nodes.iter() {
        let RulesExecutionNodeKind::ActivatedMana { source } = &node.kind else {
            continue;
        };
        let id = source.object_id;
        if id.0 >= start.next_object_id || sources.iter().any(|(seen, _)| *seen == id) {
            continue;
        }
        let landing = slice.entries.iter().find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ZoneChange(command))
                if command.object.object_id == id && command.from == Zone::Battlefield =>
            {
                Some(command.to)
            }
            _ => None,
        });
        if let Some(landing) = landing {
            sources.push((id, landing));
        }
    }
    let rows = source_rows(
        start,
        sources
            .iter()
            .filter_map(|(id, _)| start.objects.get(id).map(|object| object.controller)),
    );
    for (id, landing) in sources {
        let Some(object) = start.objects.get(&id) else {
            continue;
        };
        let index = rows
            .get(&object.controller)
            .and_then(|order| order.iter().position(|(source, _)| *source == id));
        if let Some(index) = index {
            cards.push(Positional {
                owner: object.controller,
                order: PositionOrder::ManaSources,
                index,
                id,
                incarnation: object.incarnation,
                timestamp: object.timestamp,
                landing,
                departure: LibraryDeparture::Other,
            });
        }
    }
    (cards, rows)
}

/// Each positional card paired with what holds its position on `frame`, whose source rows are
/// `rows`.
fn successors(
    cards: &[Positional],
    frame: &GameState,
    rows: &SourceRows,
) -> Result<Vec<(Positional, Positional)>, BatchRefusal> {
    cards
        .iter()
        .map(|card| {
            let id = match card.order {
                PositionOrder::Library => frame
                    .players
                    .iter()
                    .find(|player| player.id == card.owner)
                    .and_then(|player| player.library.get(card.index).copied()),
                PositionOrder::ManaSources => rows
                    .get(&card.owner)
                    .and_then(|order| order.get(card.index))
                    .map(|(id, _)| *id),
            }
            .ok_or(BatchRefusal::Position)?;
            let object = frame.objects.get(&id).ok_or(BatchRefusal::Position)?;
            Ok((
                *card,
                Positional {
                    id,
                    incarnation: object.incarnation,
                    timestamp: object.timestamp,
                    ..*card
                },
            ))
        })
        .collect()
}

/// Each payer's sources on one frame in the order an automatic payment chooses among them, with
/// their rows.
type SourceRows = BTreeMap<PlayerId, Vec<(ObjectId, Vec<ManaSourceOption>)>>;

fn source_rows(frame: &GameState, payers: impl IntoIterator<Item = PlayerId>) -> SourceRows {
    payers
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|payer| {
            let rows = crate::game::casting_costs::auto_tap_source_rows(frame, payer);
            (payer, rows)
        })
        .collect()
}

fn source_payers(cards: &[Positional]) -> impl Iterator<Item = PlayerId> + '_ {
    cards
        .iter()
        .filter(|card| card.order == PositionOrder::ManaSources)
        .map(|card| card.owner)
}

/// Per payer, the rows at each order position up to its last positional source's, without their
/// object ids: what the payment chooses among there.
type SourcePrefix = Vec<(PlayerId, Vec<Vec<ManaSourceOption>>)>;

fn source_prefix(rows: &SourceRows, cards: &[Positional]) -> SourcePrefix {
    let mut last: BTreeMap<PlayerId, usize> = BTreeMap::new();
    for card in cards
        .iter()
        .filter(|card| card.order == PositionOrder::ManaSources)
    {
        let at = last.entry(card.owner).or_insert(card.index);
        *at = (*at).max(card.index);
    }
    last.into_iter()
        .map(|(payer, last)| {
            let prefix = rows
                .get(&payer)
                .into_iter()
                .flatten()
                .take(last + 1)
                .map(|(_, options)| {
                    options
                        .iter()
                        .map(|option| ManaSourceOption {
                            object_id: ObjectId(0),
                            ..option.clone()
                        })
                        .collect()
                })
                .collect();
            (payer, prefix)
        })
        .collect()
}

type Resolved = (Vec<(Positional, Positional)>, SourceRows, SourcePrefix);

/// `cards` re-resolved on `frame`, with the frame's source rows and their prefix; refused where
/// the frame lacks a position or its prefix differs from `prefix`, the one the template paid from.
fn resolve_positions(
    cards: &[Positional],
    prefix: &SourcePrefix,
    frame: &GameState,
) -> Result<Resolved, BatchRefusal> {
    let rows = source_rows(frame, source_payers(cards));
    let moved = successors(cards, frame, &rows)?;
    let frame_prefix = source_prefix(&rows, cards);
    if frame_prefix != *prefix {
        return Err(BatchRefusal::Position);
    }
    Ok((moved, rows, frame_prefix))
}

/// CR 601.2h: a positional source's successor is interchangeable with the source the template
/// took only if each zone-change record of it in the advanced slice is its own. A `{T}` cost taps
/// the source before it moves, so for such a source the record's `tapped` stands.
fn card_fields_hold(
    slice: &RepetitionSlice,
    moved: &[(Positional, Positional)],
    frame: &GameState,
    rows: &SourceRows,
) -> Result<(), BatchRefusal> {
    for (_, next) in moved
        .iter()
        .filter(|(_, next)| next.order == PositionOrder::ManaSources)
    {
        let object = frame.objects.get(&next.id).ok_or(BatchRefusal::Position)?;
        // CR 305.6: a row without an ability index is a basic land's intrinsic `{T}` ability.
        let taps = rows
            .get(&next.owner)
            .and_then(|order| order.get(next.index))
            .is_some_and(|(_, options)| {
                options.iter().all(|option| {
                    option.ability_index.is_none_or(|index| {
                        object.abilities.get(index).is_some_and(|ability| {
                            crate::game::mana_sources::has_tap_component(&ability.cost)
                        })
                    })
                })
            });
        for entry in slice.entries.iter() {
            let Some(ResolvedRulesCommand::ZoneChange(command)) = &entry.command else {
                continue;
            };
            if command.object.object_id != next.id {
                continue;
            }
            let record = &command.zone_change_record;
            let mut observed = object.clone();
            if let (true, Some(context)) = (taps, record.trigger_source_context.as_ref()) {
                observed.tapped = context.lki.tapped;
            }
            let mut copy = record.clone();
            recapture(&mut copy, &observed);
            if copy != *record {
                return Err(BatchRefusal::Position);
            }
        }
    }
    Ok(())
}

/// CR 106.4 + CR 118.3a: a floating unit a payment in the slice spends that the slice did not add,
/// by its rank in its payer's pool at the spend, the pool walked from the slice's start by the
/// slice's own inserts and spends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PoolPositional {
    payer: PlayerId,
    /// The spend's index among the slice's entries.
    entry: usize,
    /// The unit's index among the spend's units.
    within: usize,
    slot: usize,
    unit: ManaUnit,
    producer: RulesExecutionNodeRef,
}

fn pools_of(state: &GameState) -> BTreeMap<PlayerId, ManaPool> {
    state
        .players
        .iter()
        .map(|player| (player.id, player.mana_pool.clone()))
        .collect()
}

/// CR 601.2h: within one payment class the payment picks the first unit in slot order, while
/// across classes its pick follows live counts; so a rank is its choice only where every unit in
/// the pool is interchangeable with the one it took.
fn one_class(pool: &ManaPool, unit: &ManaUnit) -> bool {
    let (shape, _) = unit.clone().into_shape_and_pip();
    pool.shapes()
        .all(|(other, _)| crate::game::mana_payment::interchangeable(other, &shape))
}

/// The units `slice`, starting at `start`, spends by their rank in a one-class pool.
fn pool_positional(slice: &RepetitionSlice, start: &GameState) -> Vec<PoolPositional> {
    if !slice
        .entries
        .iter()
        .any(|entry| matches!(entry.command, Some(ResolvedRulesCommand::ManaSpend(_))))
    {
        return Vec::new();
    }
    let mut pools = pools_of(start);
    let mut inserted = BTreeSet::new();
    let mut units = Vec::new();
    for (entry, record) in slice.entries.iter().enumerate() {
        match &record.command {
            Some(ResolvedRulesCommand::ManaInsert(command)) => {
                inserted.insert(command.unit.pip_id);
                if let Some(pool) = pools.get_mut(&command.player) {
                    pool.insert_journaled(command.unit.clone());
                }
            }
            Some(ResolvedRulesCommand::ManaSpend(command)) => {
                let Some(pool) = pools.get_mut(&command.payer) else {
                    return Vec::new();
                };
                for (within, spent) in command.units.iter().enumerate() {
                    if !inserted.contains(&spent.unit.pip_id)
                        && producer_ordinal(&spent.producer).is_some()
                        && one_class(pool, &spent.unit)
                    {
                        let Some(slot) = pool
                            .units()
                            .position(|unit| unit.pip_id == spent.unit.pip_id)
                        else {
                            return Vec::new();
                        };
                        units.push(PoolPositional {
                            payer: command.payer,
                            entry,
                            within,
                            slot,
                            unit: spent.unit.clone(),
                            producer: spent.producer,
                        });
                    }
                    if pool
                        .remove_exact(std::slice::from_ref(&spent.unit))
                        .is_err()
                    {
                        return Vec::new();
                    }
                }
            }
            Some(ResolvedRulesCommand::ManaPoolEdit(_)) => return Vec::new(),
            _ => {}
        }
    }
    units
}

/// Each pool-positional unit of `template` paired with the unit at its rank on `frame`, the pools
/// walked from `frame` by the template's inserts and spends, each pip minted at a template entry
/// moved by `mint`. Refused where the walked pool is not one class with the unit, lacks the rank,
/// or the unit's producer is of another kind.
fn pool_successors(
    units: &[PoolPositional],
    template: &RepetitionSlice,
    mint: impl Fn(usize, u64) -> Option<u64>,
    frame: &GameState,
) -> Result<Vec<(PoolPositional, PoolPositional)>, BatchRefusal> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let minted = |entry: usize, unit: &ManaUnit| -> Result<ManaUnit, BatchRefusal> {
        let mut unit = unit.clone();
        unit.pip_id.0 = mint(entry, unit.pip_id.0).ok_or(BatchRefusal::Unrepresentable)?;
        Ok(unit)
    };
    let mut pools = pools_of(frame);
    let mut pairs = Vec::new();
    for (entry, record) in template.entries.iter().enumerate() {
        match &record.command {
            Some(ResolvedRulesCommand::ManaInsert(command)) => {
                if let Some(pool) = pools.get_mut(&command.player) {
                    pool.insert_journaled(minted(entry, &command.unit)?);
                }
            }
            Some(ResolvedRulesCommand::ManaSpend(command)) => {
                let pool = pools
                    .get_mut(&command.payer)
                    .ok_or(BatchRefusal::Position)?;
                for (within, spent) in command.units.iter().enumerate() {
                    let removed = match units
                        .iter()
                        .find(|unit| unit.entry == entry && unit.within == within)
                    {
                        Some(unit) => {
                            if !one_class(pool, &unit.unit) {
                                return Err(BatchRefusal::Position);
                            }
                            let next = pool.units().nth(unit.slot).ok_or(BatchRefusal::Position)?;
                            let producer = frame
                                .resolved_rules_journal
                                .produced_mana()
                                .iter()
                                .rev()
                                .find(|produced| produced.unit.pip_id == next.pip_id)
                                .map(|produced| produced.producer)
                                .ok_or(BatchRefusal::Position)?;
                            if std::mem::discriminant(&producer)
                                != std::mem::discriminant(&unit.producer)
                            {
                                return Err(BatchRefusal::Position);
                            }
                            pairs.push((
                                unit.clone(),
                                PoolPositional {
                                    unit: next.clone(),
                                    producer,
                                    ..unit.clone()
                                },
                            ));
                            next
                        }
                        None => minted(entry, &spent.unit)?,
                    };
                    pool.remove_exact(std::slice::from_ref(&removed))
                        .map_err(|_| BatchRefusal::Position)?;
                }
            }
            Some(ResolvedRulesCommand::ManaPoolEdit(_)) => {
                return Err(BatchRefusal::Unrepresentable);
            }
            _ => {}
        }
    }
    Ok(pairs)
}

/// Each template unit's producer node ordinal to its successor's. One activation mints several
/// units, so a producer names a settlement node, not a unit: refused unless one-to-one.
fn producer_map(
    pairs: &[(PoolPositional, PoolPositional)],
) -> Result<BTreeMap<u64, u64>, BatchRefusal> {
    let mut map = BTreeMap::new();
    for (template, successor) in pairs {
        let (Some(from), Some(to)) = (
            producer_ordinal(&template.producer),
            producer_ordinal(&successor.producer),
        ) else {
            return Err(BatchRefusal::Unrepresentable);
        };
        if *map.entry(from).or_insert(to) != to {
            return Err(BatchRefusal::Unrepresentable);
        }
    }
    let mut seen = BTreeSet::new();
    if map.values().all(|&to| seen.insert(to)) {
        Ok(map)
    } else {
        Err(BatchRefusal::Unrepresentable)
    }
}

/// CR 106.3: each source of a pool-positional unit `template` spends, to its successor's. A
/// payment record names a spent unit only by its source, so that name moves only when every unit
/// `template` spends from it moves to one source, the units outside the pool to the name `record`
/// gives the source; otherwise it maps to `None`.
fn payment_sources(
    template: &RepetitionSlice,
    pool: &[(PoolPositional, PoolPositional)],
    record: impl Fn(ObjectId) -> Option<ObjectId>,
) -> BTreeMap<ObjectId, Option<ObjectId>> {
    let mut map = BTreeMap::new();
    for (unit, next) in pool {
        let to = Some(next.unit.source_id);
        map.entry(unit.unit.source_id)
            .and_modify(|mapped: &mut Option<ObjectId>| {
                if *mapped != to {
                    *mapped = None;
                }
            })
            .or_insert(to);
    }
    for (entry, slot) in template.entries.iter().enumerate() {
        let Some(ResolvedRulesCommand::ManaSpend(spend)) = &slot.command else {
            continue;
        };
        for (within, spent) in spend.units.iter().enumerate() {
            if !pool
                .iter()
                .any(|(unit, _)| (unit.entry, unit.within) == (entry, within))
            {
                if let Some(mapped) = map.get_mut(&spent.unit.source_id) {
                    if *mapped != record(spent.unit.source_id) {
                        *mapped = None;
                    }
                }
            }
        }
    }
    map
}

/// CR 601.2h: a payment record's read of one source, taken as it paid, stands for another
/// only when the two read alike on the frame.
fn reads_alike(frame: &GameState, recorded: ObjectId, successor: ObjectId) -> bool {
    recorded == successor
        || matches!(
            (frame.objects.get(&recorded), frame.objects.get(&successor)),
            (Some(a), Some(b)) if a.snapshot_for_mana_spent() == b.snapshot_for_mana_spent()
        )
}

/// A unit's producer as a settlement node ordinal; a command-produced unit has none, so it is not
/// pool-positional.
fn producer_ordinal(node: &RulesExecutionNodeRef) -> Option<u64> {
    match node {
        RulesExecutionNodeRef::ActivatedMana(ordinal)
        | RulesExecutionNodeRef::TriggeredMana(ordinal)
        | RulesExecutionNodeRef::Payment(ordinal) => Some(ordinal.0),
        RulesExecutionNodeRef::Proposal(_) | RulesExecutionNodeRef::PlayerLeave(_) => None,
    }
}

/// The ids of the library cards among `cards`, whose records re-capturing replaces.
fn library_ids(cards: &[Positional]) -> Vec<ObjectId> {
    cards
        .iter()
        .filter(|card| card.order == PositionOrder::Library)
        .map(|card| card.id)
        .collect()
}

type CarriedInto = (Vec<(Positional, Positional)>, Vec<Carried>);

/// A card the repetition before a template moved out of a library (CR 121.1, CR 701.17a) that
/// the template still names, as a pushed draw trigger names the card it drew: the next
/// repetition names the card the template moved from the paired position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Carried {
    /// The carried card, with its incarnation at the template's start.
    card: Positional,
    /// The template's positional card it is paired with.
    partner: Positional,
}

/// The departures of the repetition before the one `s0` starts, read from `s0`'s zone ledger
/// from `from`, that repetition's start length, per order from its zone (a library, the
/// battlefield), landing where the template's cards of that order land; each paired in ledger
/// order with the card of `template` (the positional cards of the repetition from `s0`) of that
/// order. Pairs nothing in an order on a count, owner or landing mismatch, or a departed card
/// whose incarnation is unknown.
fn carried_cards(s0: &GameState, from: usize, template: &[Positional]) -> Vec<Carried> {
    [
        (PositionOrder::Library, Zone::Library),
        (PositionOrder::ManaSources, Zone::Battlefield),
    ]
    .into_iter()
    .flat_map(|(order, zone)| carried_from(s0, from, template, order, zone))
    .collect()
}

fn carried_from(
    s0: &GameState,
    from: usize,
    template: &[Positional],
    order: PositionOrder,
    zone: Zone,
) -> Vec<Carried> {
    let template: Vec<&Positional> = template
        .iter()
        .filter(|card| card.order == order && card.landing != zone)
        .collect();
    if template.is_empty() {
        return Vec::new();
    }
    let landings: BTreeSet<Zone> = template.iter().map(|card| card.landing).collect();
    let departures: Vec<&ZoneChangeRecord> = s0
        .zone_changes_this_turn
        .iter()
        .skip(from)
        .filter(|record| record.from_zone == Some(zone) && landings.contains(&record.to_zone))
        .collect();
    if departures.len() != template.len() {
        return Vec::new();
    }
    departures
        .into_iter()
        .zip(template)
        .map(|(record, partner)| {
            let incarnation = match (s0.objects.get(&record.object_id), order) {
                (Some(object), _) => object.incarnation,
                // CR 704.5d: a ceased token is in no zone; its incarnation is the one its
                // departure observed.
                (None, PositionOrder::ManaSources) => {
                    record
                        .trigger_source_context
                        .as_ref()
                        .map(|context| context.identity.reference)
                        .filter(|reference| reference.object_id == record.object_id)?
                        .incarnation
                }
                (None, PositionOrder::Library) => return None,
            };
            (record.owner == partner.owner && record.to_zone == partner.landing).then_some(
                Carried {
                    card: Positional {
                        id: record.object_id,
                        incarnation,
                        ..*partner
                    },
                    partner: *partner,
                },
            )
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// Each carried card paired with its partner as `frame` holds it, which the template's operands
/// advance to; and the carried cards of the repetition starting at `frame`: each partner, carried
/// into its own successor in `moved`.
fn carried_into(
    carried: &[Carried],
    moved: &[(Positional, Positional)],
    frame: &GameState,
) -> Option<CarriedInto> {
    carried
        .iter()
        .map(|carried| {
            let incarnation = match (
                frame.objects.get(&carried.partner.id),
                carried.partner.order,
            ) {
                (Some(object), _) => object.incarnation,
                // CR 704.5d: a ceased token keeps the incarnation its departure recorded.
                (None, PositionOrder::ManaSources) => carried.partner.incarnation,
                (None, PositionOrder::Library) => return None,
            };
            let partner = Positional {
                incarnation,
                ..carried.partner
            };
            let (_, successor) = moved
                .iter()
                .find(|(card, _)| card.id == carried.partner.id)?;
            Some((
                (carried.card, partner),
                Carried {
                    card: partner,
                    partner: *successor,
                },
            ))
        })
        .collect::<Option<Vec<_>>>()
        .map(|pairs| pairs.into_iter().unzip())
}

/// Replaces the card characteristics of `record` with `card`'s, keeping what the zone-change
/// authority filled in.
fn recapture(record: &mut ZoneChangeRecord, card: &GameObject) {
    let fresh = card.snapshot_for_zone_change(record.object_id, record.from_zone, record.to_zone);
    let ZoneChangeRecord {
        departed_face_down,
        object_id: _,
        name: _,
        core_types: _,
        subtypes: _,
        supertypes: _,
        keywords: _,
        trigger_definitions: _,
        trigger_source_context: _,
        power: _,
        toughness: _,
        base_power: _,
        base_toughness: _,
        colors: _,
        mana_value: _,
        controller: _,
        owner: _,
        library_pile_seat,
        pile_hand_controller,
        arrival,
        from_zone: _,
        cast_from_zone: _,
        played_from_zone: _,
        to_zone: _,
        attachments,
        linked_exile_snapshot,
        is_token: _,
        combat_status,
        block_pairs,
        co_departed,
        co_entered,
        entered_incarnation,
        attached_to: _,
        turn_zone_change_index,
        recorded_turn_number,
        is_suspected: _,
        was_prepared: _,
        departure,
        instruction_lead,
        departure_copy,
    } = std::mem::replace(record, fresh);
    record.library_pile_seat = library_pile_seat;
    record.pile_hand_controller = pile_hand_controller;
    record.arrival = arrival;
    record.attachments = attachments;
    record.linked_exile_snapshot = linked_exile_snapshot;
    record.combat_status = combat_status;
    record.block_pairs = block_pairs;
    record.co_departed = co_departed;
    record.co_entered = co_entered;
    record.entered_incarnation = entered_incarnation;
    record.turn_zone_change_index = turn_zone_change_index;
    record.recorded_turn_number = recorded_turn_number;
    record.departed_face_down = departed_face_down;
    record.departure = departure;
    record.instruction_lead = instruction_lead;
    record.departure_copy = departure_copy;
}

/// What [`move_onto`] produced: the moved slice, each positional card with its successor, the
/// mana-source prefix on the frame, and each pool-positional unit with its successor.
struct MovedOnto {
    slice: RepetitionSlice,
    moved: Vec<(Positional, Positional)>,
    prefix: SourcePrefix,
    pool: Vec<(PoolPositional, PoolPositional)>,
}

/// The one identity pipeline every advance runs, strided or grouped: `template`'s positional
/// cards (`units.0`) to their successors on `frame`, its carried cards paired by `carried`, its
/// pool-positional units (`units.1`) to theirs, every identity moved by `rebase`, and the moved
/// cards' recorded fields checked on `frame`.
fn move_onto(
    template: &RepetitionSlice,
    units: (&[Positional], &[PoolPositional]),
    prefix: &SourcePrefix,
    rebase: &Rebase,
    frame: &GameState,
    carried: impl FnOnce(
        &[(Positional, Positional)],
    ) -> Result<Vec<(Positional, Positional)>, BatchRefusal>,
) -> Result<MovedOnto, BatchRefusal> {
    let (positional, pool) = units;
    let (moved, rows, prefix) = resolve_positions(positional, prefix, frame)?;
    let carried = carried(&moved)?;
    let mint = |_, mut pip| rebase.advance(Allocator::Pip, &mut pip).map(|()| pip);
    let pool = pool_successors(pool, template, mint, frame)?;
    let slice = advance_identities(template, rebase, &moved, &carried, &pool, frame)?;
    card_fields_hold(&slice, &moved, frame, &rows)?;
    Ok(MovedOnto {
        slice,
        moved,
        prefix,
        pool,
    })
}

/// `template` with its identities moved to the repetition starting at `frame`: minted operands by
/// `rebase`, each positional card to its successor, each carried card to its partner, each
/// pool-positional unit to its successor with its producer and source, and each receipt to
/// `rebase`'s draw in order.
fn advance_identities(
    template: &RepetitionSlice,
    rebase: &Rebase,
    moved: &[(Positional, Positional)],
    carried: &[(Positional, Positional)],
    pool: &[(PoolPositional, PoolPositional)],
    frame: &GameState,
) -> Result<RepetitionSlice, BatchRefusal> {
    let successor = |id: ObjectId| moved.iter().chain(carried).find(|(card, _)| card.id == id);
    let unit_successor = |pip: u64| {
        pool.iter()
            .find(|(unit, _)| unit.unit.pip_id.0 == pip)
            .map(|(_, next)| next)
    };
    let producers = producer_map(pool)?;
    let payment_sources = payment_sources(template, pool, |id| match successor(id) {
        Some((_, next)) => Some(next.id),
        None => {
            let mut value = id.0;
            rebase
                .advance(Allocator::Object, &mut value)
                .map(|()| ObjectId(value))
        }
    });
    let mut slice = template.clone();
    let mut represented = true;
    let mut draws = rebase.draws.as_deref().map(<[Draw]>::iter);
    slice.operands(&mut |operand| match operand {
        Operand::Id(allocator, value) => {
            // A pip, a timestamp or an ordinal is minted once, so the value names the unit, the
            // object or the producer.
            let substituted = match allocator {
                Allocator::Pip => unit_successor(*value).map(|next| next.unit.pip_id.0),
                Allocator::NodeOrdinal => producers.get(value).copied(),
                Allocator::Timestamp => moved
                    .iter()
                    .find(|(card, _)| {
                        card.order == PositionOrder::ManaSources && card.timestamp == *value
                    })
                    .map(|(_, next)| next.timestamp),
                Allocator::CommandOrdinal
                | Allocator::Object
                | Allocator::ContinuousEffect
                | Allocator::EndEffectGroup
                | Allocator::DelayedTriggerToken
                | Allocator::DelayedTriggerInstance
                | Allocator::ExtraPhase
                | Allocator::SpellAnnouncement
                | Allocator::LogicalZoneChangeGroup
                | Allocator::TrackedSet
                | Allocator::TrackedSetPublication
                | Allocator::DamageDeliveryOwner
                | Allocator::AttachOperation
                | Allocator::DrawSequenceFrame
                | Allocator::DiscardFrame
                | Allocator::PostReplacementFrame => None,
            };
            match substituted {
                Some(next) => *value = next,
                None => represented &= rebase.advance(allocator, value).is_some(),
            }
        }
        Operand::Object(id, holder) => {
            let unit_source = match holder {
                Holder::Unit(pip) => unit_successor(pip.0).map(|next| next.unit.source_id),
                Holder::Payment => match payment_sources.get(id) {
                    Some(Some(source)) if reads_alike(frame, *id, *source) => Some(*source),
                    Some(_) => {
                        represented = false;
                        None
                    }
                    None => None,
                },
                Holder::Record => None,
            };
            match (unit_source, successor(*id)) {
                (Some(source), _) => *id = source,
                (None, Some((_, next))) => *id = next.id,
                (None, None) => {
                    represented &= rebase.advance(Allocator::Object, &mut id.0).is_some();
                }
            }
        }
        Operand::Incarnation(id, value) => {
            if let Some((card, next)) = successor(id) {
                match (*value)
                    .checked_sub(card.incarnation)
                    .and_then(|offset| offset.checked_add(next.incarnation))
                {
                    Some(advanced) => *value = advanced,
                    None => represented = false,
                }
            }
        }
        Operand::CardSnapshotEnd(record) => {
            if let Some(card) = moved
                .iter()
                .find(|(_, next)| {
                    next.order == PositionOrder::Library && next.id == record.object_id
                })
                .and_then(|(_, next)| frame.objects.get(&next.id))
            {
                recapture(record, card);
            }
        }
        // CR 732.2a: a coin flip or die roll is predictable only as a draw made for this
        // repetition, so a steady advance, which draws nothing, cannot represent one.
        Operand::Receipt(receipt) => match draws.as_mut().and_then(Iterator::next) {
            Some(draw) if draw_kind(&draw.drawn) == draw_kind(&receipt.drawn) => {
                receipt.drawn = draw.drawn;
                receipt.pre_word_pos = draw.pre;
                receipt.post_word_pos = draw.post;
            }
            Some(_) | None => represented = false,
        },
        Operand::CardSnapshot(_)
        | Operand::Reading(..)
        | Operand::Amount(..)
        | Operand::IdSorted(_)
        | Operand::Offered(_)
        | Operand::ListOpen
        | Operand::List(_)
        | Operand::SourceRead(_) => {}
    });
    let drew_all = draws.is_none_or(|mut rest| rest.next().is_none());
    (represented && drew_all)
        .then_some(slice)
        .ok_or(BatchRefusal::Unrepresentable)
}

/// What a value operand counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Incarnation,
    Reading,
    Amount(ResourceKey),
}

/// The balance a value operand reads, or moves with a sign, in the slice it was walked in.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Track {
    Reads(Balance),
    Moves(Balance, i128),
}

/// What a value operand [`value_slots`] visits names.
enum Subject<'s> {
    /// The object whose incarnation it is.
    Incarnation(ObjectId),
    Reading(&'s ReadingSubject),
    Amount(&'s AmountSubject),
}

/// Visits the value operands of `slice` in walk order, with each one's subject, but those inside
/// the card snapshot of a card in `positional`, which re-capturing replaces.
fn value_slots(
    slice: &mut RepetitionSlice,
    positional: &[ObjectId],
    mut f: impl FnMut(Slot, Option<Track>, Subject<'_>, ReadingRef<'_>),
) {
    let mut in_card = false;
    slice.operands(&mut |operand| match operand {
        Operand::CardSnapshot(id) => in_card = positional.contains(&id),
        Operand::CardSnapshotEnd(_) => in_card = false,
        _ if in_card => {}
        Operand::Incarnation(id, value) if !positional.contains(&id) => {
            f(
                Slot::Incarnation,
                None,
                Subject::Incarnation(id),
                ReadingRef::U64(value),
            );
        }
        Operand::Reading(subject, value) => {
            let track = match &subject {
                ReadingSubject::Balance(balance, _) => Some(Track::Reads(balance.clone())),
                ReadingSubject::Sequence(_)
                | ReadingSubject::Position(..)
                | ReadingSubject::Count(_)
                | ReadingSubject::Register(_)
                | ReadingSubject::Reports
                | ReadingSubject::Repetition
                | ReadingSubject::Fixed => None,
            };
            f(Slot::Reading, track, Subject::Reading(&subject), value)
        }
        Operand::Amount(subject, value) => {
            let track = match &subject {
                AmountSubject::Balance(balance, sign) => Some(Track::Moves(balance.clone(), *sign)),
                AmountSubject::Damage(_) => None,
            };
            f(
                Slot::Amount(subject.key()),
                track,
                Subject::Amount(&subject),
                value,
            )
        }
        Operand::Id(..)
        | Operand::Object(..)
        | Operand::Incarnation(..)
        | Operand::IdSorted(_)
        | Operand::Offered(_)
        | Operand::Receipt(_)
        | Operand::ListOpen
        | Operand::List(_)
        | Operand::SourceRead(_) => {}
    });
}

fn slot_values(slice: &RepetitionSlice, positional: &[ObjectId]) -> Vec<(Slot, i128)> {
    let mut slice = slice.clone();
    let mut values = Vec::new();
    value_slots(&mut slice, positional, |slot, _, _, value| {
        values.push((slot, value.get()))
    });
    values
}

/// The subject of each value operand [`value_slots`] visits that is an amount.
fn slot_subjects(slice: &RepetitionSlice, positional: &[ObjectId]) -> Vec<Option<AmountSubject>> {
    let mut slice = slice.clone();
    let mut subjects = Vec::new();
    value_slots(&mut slice, positional, |_, _, subject, _| {
        subjects.push(match subject {
            Subject::Amount(subject) => Some(subject.clone()),
            Subject::Incarnation(_) | Subject::Reading(_) => None,
        })
    });
    subjects
}

/// How far one value operand moves per repetition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Planned {
    slot: Slot,
    by: i128,
}

/// Moves each value operand of `slice` by its plan. A reading of a balance rises, on each later
/// repetition, by the growth of the amounts that move that balance in `slice`; `repetition` is
/// how many repetitions past the second measured one `slice` is.
fn advance_values(
    slice: &mut RepetitionSlice,
    positional: &[ObjectId],
    plan: &[Planned],
    repetition: i128,
) -> Result<(), BatchRefusal> {
    let mut tracks = Vec::new();
    value_slots(slice, positional, |_, track, _, _| tracks.push(track));
    let growth = |balance: &Balance| -> i128 {
        plan.iter()
            .zip(&tracks)
            .filter_map(|(planned, track)| match track {
                Some(Track::Moves(moved, sign)) if moved == balance => Some(sign * planned.by),
                _ => None,
            })
            .sum()
    };
    let mut planned = plan.iter();
    let mut represented = true;
    value_slots(slice, positional, |slot, track, _, mut value| {
        let Some(step) = planned.next().filter(|step| step.slot == slot) else {
            represented = false;
            return;
        };
        let by = match track {
            Some(Track::Reads(balance)) => step.by + repetition * growth(&balance),
            Some(Track::Moves(..)) | None => step.by,
        };
        represented &= value
            .get()
            .checked_add(by)
            .and_then(|advanced| value.set(advanced))
            .is_some();
    });
    (represented && planned.next().is_none())
        .then_some(())
        .ok_or(BatchRefusal::Unrepresentable)
}

/// How a repetition's recorded amounts change from one repetition to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrowthLeaf {
    /// Every amount repeats unchanged.
    Constant,
    /// Some amount rises by the same increment each repetition.
    Linear,
    /// CR 707.2: each repetition's run of self-copying triggers is a fixed multiple of the last.
    SelfMultiplying,
}

/// The quantity a triggered ability's effect changes a resource by, signed as the recorded amount
/// moves when the quantity rises, and the subject of the amount it records for each of `acted_on`
/// it can change.
fn trigger_quantity<'e>(
    effect: &'e Effect,
    acted_on: &[TargetRef],
) -> Option<(&'e QuantityExpr, i128, Vec<AmountSubject>)> {
    let players = |balance: fn(PlayerId) -> Balance| -> Vec<AmountSubject> {
        acted_on
            .iter()
            .filter_map(|target| match target {
                TargetRef::Player(player) => Some(AmountSubject::Balance(balance(*player), 1)),
                TargetRef::Object(_) => None,
            })
            .collect()
    };
    match effect {
        Effect::GainLife { amount, .. } => Some((amount, 1, players(Balance::Life))),
        Effect::LoseLife { amount, .. } => Some((amount, -1, players(Balance::Life))),
        Effect::GainEnergy { amount } => Some((amount, 1, players(Balance::Energy))),
        Effect::DealDamage { amount, .. } => Some((
            amount,
            1,
            acted_on
                .iter()
                .cloned()
                .map(AmountSubject::Damage)
                .collect(),
        )),
        Effect::PutCounter {
            count,
            counter_type,
            ..
        } => Some((
            count,
            1,
            acted_on
                .iter()
                .filter_map(|target| match target {
                    TargetRef::Object(object) => Some(AmountSubject::Balance(
                        Balance::Counters(*object, counter_type.clone()),
                        1,
                    )),
                    TargetRef::Player(_) => None,
                })
                .collect(),
        )),
        _ => None,
    }
}

/// Whether `expr` is built only from references, constants, offsets, multiples and sums, so a
/// constant rise of what it references rises it by a constant.
fn linear_expr(expr: &QuantityExpr) -> bool {
    match expr {
        QuantityExpr::Ref { .. } | QuantityExpr::Fixed { .. } => true,
        QuantityExpr::Offset { inner, .. } | QuantityExpr::Multiply { inner, .. } => {
            linear_expr(inner)
        }
        QuantityExpr::Sum { exprs } => exprs.iter().all(linear_expr),
        QuantityExpr::DivideRounded { .. }
        | QuantityExpr::ClampMin { .. }
        | QuantityExpr::UpTo { .. }
        | QuantityExpr::Power { .. }
        | QuantityExpr::Difference { .. }
        | QuantityExpr::Max { .. } => false,
    }
}

/// `expr`'s rise per repetition over the three frames, when it rises by a constant.
fn linear_prediction(
    expr: &QuantityExpr,
    frames: [&GameState; 3],
    controller: PlayerId,
    source: ObjectId,
) -> Option<i128> {
    if !linear_expr(expr) {
        return None;
    }
    let [a, b, c] = frames.map(|frame| {
        i128::from(crate::game::quantity::resolve_quantity(
            frame, expr, controller, source,
        ))
    });
    (b - a == c - b).then_some(b - a)
}

/// The per-repetition rise of each amount the slice's triggered abilities record, by subject.
fn linear_predictions(
    slice: &RepetitionSlice,
    frames: [&GameState; 3],
) -> Vec<(AmountSubject, i128)> {
    let rising: Vec<(ObjectId, &Effect, i128)> = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                StackEntryKind::TriggeredAbility { ability, .. } => Some((push.entry.id, ability)),
                _ => None,
            },
            _ => None,
        })
        .filter_map(|(id, ability)| {
            let (expr, sign, _) = trigger_quantity(&ability.effect, &[])?;
            let rise = linear_prediction(expr, frames, ability.controller, ability.source_id)?;
            (rise != 0).then_some((id, &ability.effect, sign * rise))
        })
        .collect();
    if rising.is_empty() {
        return Vec::new();
    }
    let acted_on = prediction_subjects(slice, frames[1]);
    rising
        .into_iter()
        .flat_map(|(id, effect, by)| {
            let subjects = acted_on
                .get(&id)
                .and_then(|targets| trigger_quantity(effect, targets))
                .map(|(_, _, subjects)| subjects)
                .unwrap_or_default();
            subjects.into_iter().map(move |subject| (subject, by))
        })
        .collect()
}

/// What the root of each triggered ability `slice` pushes and resolves acts on, keyed by its stack
/// entry: answered on `slice` re-applied from `s1`, at the board just before the entry's
/// `StackRemoval`, where its resolution begins (CR 405.5) and every choice made as it was put on
/// the stack is made (CR 603.3d).
fn prediction_subjects(
    slice: &RepetitionSlice,
    s1: &GameState,
) -> BTreeMap<ObjectId, Vec<TargetRef>> {
    let mut pushed = BTreeSet::new();
    let mut before_removal = BTreeMap::new();
    for (index, entry) in slice.entries.iter().enumerate() {
        match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push))
                if matches!(push.entry.kind, StackEntryKind::TriggeredAbility { .. }) =>
            {
                pushed.insert(push.entry.id);
            }
            // The push precedes the removal, so `index` is at least 1.
            Some(ResolvedRulesCommand::StackRemoval(removal))
                if pushed.contains(&removal.entry.id) =>
            {
                before_removal.insert(index - 1, removal.entry.id);
            }
            _ => {}
        }
    }
    let mut acted_on = BTreeMap::new();
    let mut state = s1.clone();
    let mut index = 0;
    // A refusal leaves each entry whose observation it precedes without subjects.
    let _ = apply_slice_observing(&mut state, slice, |board| {
        if let Some(id) = before_removal.get(&index) {
            if let Some(entry) = board.stack.iter().find(|entry| entry.id == *id) {
                // CR 614.1a + CR 616.1: condition 1 matches each prediction to its subject's
                // measured amount, so a replacement that changes the amount or the event stays
                // unmatched there.
                let reach = crate::game::effects::stack_reach::stack_entry_node_reach_gated(
                    board,
                    entry,
                    crate::game::effects::stack_reach::ReplacementGate::ReadThrough,
                );
                if let Some(root) = reach.into_iter().next() {
                    acted_on.insert(*id, root.acted_on);
                }
            }
        }
        index += 1;
    });
    acted_on
}

/// Whether amounts are predicted, or every differing amount is left unmatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Predictions {
    Enabled,
    #[cfg(feature = "test-support")]
    Disabled,
}

/// The indices of `measured` a prediction covers. Each amount takes one remaining prediction of its
/// subject and rise; amounts that move one balance by one rise are interchangeable (CR 119.3,
/// CR 122.1).
fn covered(
    measured: &[(AmountSubject, i128)],
    mut predicted: Vec<(AmountSubject, i128)>,
) -> Vec<usize> {
    measured
        .iter()
        .enumerate()
        .filter(|(_, amount)| {
            predicted
                .iter()
                .position(|prediction| prediction == *amount)
                .map(|at| predicted.swap_remove(at))
                .is_some()
        })
        .map(|(index, _)| index)
        .collect()
}

/// Keeps each differing amount's measured increment where a leaf predicts it and zeroes the
/// rest, so an unpredicted amount fails condition 1.
fn predict_amounts(
    plan: &mut [Planned],
    slice: &RepetitionSlice,
    positional: &[ObjectId],
    frames: [&GameState; 3],
    normalize: &impl Fn(&GameState) -> GameState,
    holder: PlayerId,
    predictions: Predictions,
) {
    let differing: Vec<usize> = plan
        .iter()
        .enumerate()
        .filter(|(_, planned)| matches!(planned.slot, Slot::Amount(_)) && planned.by != 0)
        .map(|(index, _)| index)
        .collect();
    if differing.is_empty() {
        return;
    }
    let unmatched = match predictions {
        #[cfg(feature = "test-support")]
        Predictions::Disabled => differing,
        Predictions::Enabled => {
            let subjects = slot_subjects(slice, positional);
            let (indices, measured): (Vec<usize>, Vec<(AmountSubject, i128)>) = differing
                .iter()
                .filter_map(|&index| Some((index, (subjects.get(index)?.clone()?, plan[index].by))))
                .unzip();
            let covered: Vec<usize> = covered(&measured, linear_predictions(slice, frames))
                .into_iter()
                .map(|at| indices[at])
                .collect();
            let unmatched: Vec<usize> = differing
                .into_iter()
                .filter(|index| !covered.contains(index))
                .collect();
            // CR 613.4c: the growth-read arm certifies a constant rise of what a static reads, so
            // each remaining amount's measured rise is its prediction.
            if !unmatched.is_empty()
                && matches!(
                    crate::game::engine::certify_object_growth_frames(
                        frames, normalize, holder, None, None
                    ),
                    ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::GrowthRead))
                )
            {
                Vec::new()
            } else {
                unmatched
            }
        }
    };
    for index in unmatched {
        plan[index].by = 0;
    }
}

fn leaf_of(plan: &[Planned]) -> GrowthLeaf {
    if plan
        .iter()
        .any(|planned| matches!(planned.slot, Slot::Amount(_)) && planned.by != 0)
    {
        GrowthLeaf::Linear
    } else {
        GrowthLeaf::Constant
    }
}

/// CR 613.1 + CR 732.2c: where the applied repetitions settle. The engine reads CR 732.2c as
/// no player receiving priority inside a stretch, so a settle there is owed only to a read of
/// derived state by what the stretch applies or by the next settle's own comparison with the
/// last. `AtEnd` needs the measured pair, applied from `s0` with no settle, to reach `s2`, and
/// no functioning dynamic quantity to apply to a recipient of its counter adds, whose record
/// copies that recipient's characteristics.
fn settles(frames: [&GameState; 3], second: &RepetitionSlice, strides: &Strides) -> Settles {
    let [s0, s1, s2] = frames;
    let Some(first) = slice_between(s0, s1) else {
        return Settles::AtEachPoint;
    };
    let unread = || {
        let mut applied = s0.clone();
        apply_slice_settling(&mut applied, &first, Settles::AtEnd, |_| {}).ok()?;
        Marks::of(s0).restore_advanced(&Strides::measure(s0, s1)?, &mut applied)?;
        apply_slice_settling(&mut applied, second, Settles::AtEnd, |_| {}).ok()?;
        Marks::of(s1).restore_advanced(strides, &mut applied)?;
        repetition_states_equal(&applied, s2).then_some(())
    };
    let recipients: BTreeSet<ObjectId> = [&first, second]
        .into_iter()
        .flat_map(|slice| &slice.entries)
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ObjectCounter(ResolvedObjectCounterCommand {
                object,
                edit: ResolvedObjectCounterEdit::Add { .. },
                ..
            })) => Some(object.object_id),
            _ => None,
        })
        .collect();
    // CR 611.3a: a quantified effect applies to whatever its affected filter admits, judged
    // with the controller the layers use.
    let unquantified = || {
        let quantified: Vec<_> = frames
            .iter()
            .map(|frame| {
                layers::collect_shared_active_continuous_effects_matching(frame, |m| {
                    quantity::continuous_modification_dynamic_quantity(m).is_some()
                })
                .0
            })
            .collect();
        recipients.iter().all(|&id| {
            let mut present = frames
                .iter()
                .zip(&quantified)
                .filter(|(frame, _)| frame.objects.contains_key(&id))
                .peekable();
            present.peek().is_some()
                && present.all(|(frame, effects)| {
                    !effects.iter().any(|effect| {
                        let controller = layers::active_effect_condition_controller(frame, effect);
                        filter::matches_target_filter(
                            frame,
                            id,
                            &effect.affected_filter,
                            &filter::FilterContext::from_source_with_controller(
                                effect.source_id,
                                controller,
                            ),
                        )
                    })
                })
        })
    };
    if unread().is_some() && unquantified() {
        Settles::AtEnd
    } else {
        Settles::AtEachPoint
    }
}

/// The second measured repetition's slice and what it takes to advance it to the next one.
struct Measured {
    advanced: RepetitionSlice,
    slice: RepetitionSlice,
    positional: Vec<Positional>,
    carried: Vec<Carried>,
    pool: Vec<PoolPositional>,
    prefix: SourcePrefix,
    marks: Marks,
    strides: Strides,
    plan: Vec<Planned>,
}

impl Measured {
    /// Measures two consecutive repetitions over `frames`, `edit` applied to the second's slice;
    /// `None` when they do not have one shape.
    fn of(
        frames: [&GameState; 3],
        normalize: &impl Fn(&GameState) -> GameState,
        holder: PlayerId,
        predictions: Predictions,
        edit: impl FnOnce(&mut RepetitionSlice),
    ) -> Option<Self> {
        let [s0, s1, s2] = frames;
        let first = slice_between(s0, s1)?;
        let mut slice = slice_between(s1, s2)?;
        edit(&mut slice);
        let strides = Strides::steady(frames)?;
        let (cards, start_rows) = positional_cards(&first, s0);
        let len0 = s0.zone_changes_this_turn.len();
        // The one-stride lookback: the repetition before `s0` moved as many records as this one.
        let lookback = s1
            .zone_changes_this_turn
            .len()
            .checked_sub(len0)
            .and_then(|stride| len0.checked_sub(stride));
        let mut carried = Vec::new();
        let MovedOnto {
            slice: mut advanced,
            moved,
            prefix,
            pool,
        } = move_onto(
            &first,
            (&cards, &pool_positional(&first, s0)),
            &source_prefix(&start_rows, &cards),
            &Rebase::steady(&Marks::of(s0), &strides),
            s1,
            |moved| {
                let measured =
                    lookback.map_or_else(Vec::new, |from| carried_cards(s0, from, &cards));
                let (substituted, kept) = carried_into(&measured, moved, s1).unwrap_or_default();
                carried = kept;
                Ok(substituted)
            },
        )
        .ok()?;
        // The plan is measured against `slice`, which is in producer order, so it is fixed in
        // that order; `advance_values` keeps every order.
        restore_producer_order(&mut advanced);
        let positional: Vec<Positional> = moved.into_iter().map(|(_, next)| next).collect();
        let ids = library_ids(&positional);
        let (before, after) = (slot_values(&advanced, &ids), slot_values(&slice, &ids));
        if before.len() != after.len() || before.iter().zip(&after).any(|(a, b)| a.0 != b.0) {
            return None;
        }
        let mut plan: Vec<Planned> = before
            .iter()
            .zip(&after)
            .map(|(&(slot, a), &(_, b))| Planned { slot, by: b - a })
            .collect();
        predict_amounts(
            &mut plan,
            &slice,
            &ids,
            frames,
            normalize,
            holder,
            predictions,
        );
        advance_values(&mut advanced, &ids, &plan, 0).ok()?;
        if !frames.into_iter().all(offers_nothing) || !take_offered(&mut advanced, &slice) {
            return None;
        }
        Some(Self {
            advanced,
            slice,
            positional,
            carried,
            pool: pool.into_iter().map(|(_, next)| next).collect(),
            prefix,
            marks: Marks::of(s1),
            strides,
            plan,
        })
    }

    /// Condition 1: the first repetition advanced is the second.
    fn condition_one(&self) -> bool {
        position_eq(&self.advanced, &self.slice)
    }

    /// The first repetition advanced and applied to `s1`, its marks restored; `observe` sees each
    /// boundary of the application.
    fn reapplied(&self, s1: &GameState, observe: impl FnMut(&GameState)) -> Option<GameState> {
        let mut applied = s1.clone();
        crate::game::period_batch::apply_slice_observing(&mut applied, &self.advanced, observe)
            .ok()?;
        self.marks.restore_advanced(&self.strides, &mut applied)?;
        Some(applied)
    }

    /// Condition 2: the first repetition advanced and applied to `s1` reaches `s2`. The
    /// application samples the segment's watches and life legs at each boundary; a linear leaf's
    /// first repetition is applied from `s0` and sampled too.
    fn certified(self, frames: [&GameState; 3], holder: PlayerId) -> Option<CertifiedDelta> {
        let [s0, s1, s2] = frames;
        if !self.condition_one() {
            return None;
        }
        let watches = gather_watches(frames, &self.slice);
        let observed = watches.as_deref().unwrap_or_default();
        let mut second = Sampler::start(observed, s1);
        let applied = self.reapplied(s1, |state| second.sample(state))?;
        if !repetition_states_equal(&applied, s2) {
            return None;
        }
        let first = match leaf_of(&self.plan) {
            GrowthLeaf::Constant | GrowthLeaf::SelfMultiplying => None,
            GrowthLeaf::Linear => {
                let mut first = Sampler::start(observed, s0);
                let mut replayed = s0.clone();
                crate::game::period_batch::apply_slice_observing(
                    &mut replayed,
                    &slice_between(s0, s1)?,
                    |state| first.sample(state),
                )
                .ok()?;
                Some(first)
            }
        };
        let segment = Segment::measure(frames, holder, watches.as_deref(), second, first);
        let settles = settles(frames, &self.advanced, &self.strides);
        Some(self.delta_from(frames, segment, settles))
    }

    /// The delta that applies the repetitions after the one starting at `frames[2]`.
    fn delta_from(
        self,
        frames: [&GameState; 3],
        segment: Segment,
        settles: Settles,
    ) -> CertifiedDelta {
        let [s0, s1, s2] = frames;
        let second = ResourceVector::period(s1, s2);
        let growth = ResourceVector::delta(&ResourceVector::period(s0, s1), &second);
        let leaf = leaf_of(&self.plan);
        CertifiedDelta {
            start: Marks::of(s2),
            start_lengths: JournalLengths::of(&s2.resolved_rules_journal),
            settles,
            budget: (second.advanced_by(&growth, 1), growth),
            stride: Stride::Steady {
                template: self.slice,
                template_marks: self.marks,
                positional: self.positional,
                carried: self.carried,
                pool: self.pool,
                prefix: self.prefix,
                strides: self.strides,
                plan: self.plan,
                leaf,
                segment,
            },
        }
    }
}

/// A certified repetition delta: it applies the repetitions after the frame it starts at.
#[derive(Debug, Clone)]
pub struct CertifiedDelta {
    start: Marks,
    start_lengths: JournalLengths,
    settles: Settles,
    /// The life rates `repetition_budget` reads: a repetition's gain and the rise per later
    /// repetition (a library-order law gives its second repetition's, with no rise).
    budget: (ResourceVector, ResourceVector),
    stride: Stride,
}

/// What a certified delta's repetitions advance from.
// Held inline, one per certified delta and never in a collection, so boxing would only add an
// allocation per certification.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum Stride {
    /// Three consecutive repetition starts measured one stride: each repetition is the last one
    /// advanced.
    Steady {
        template: RepetitionSlice,
        template_marks: Marks,
        positional: Vec<Positional>,
        carried: Vec<Carried>,
        pool: Vec<PoolPositional>,
        prefix: SourcePrefix,
        strides: Strides,
        plan: Vec<Planned>,
        leaf: GrowthLeaf,
        segment: Segment,
    },
    /// Each repetition is the first member of the certified group its drawn results key,
    /// re-based onto its start.
    Grouped(GroupedDelta),
    /// Each repetition is its remainder advanced and its occurrences laid by its law.
    Occurrences(OccurrenceDelta),
}

/// The certified groups a grouped delta draws its repetitions from, and the repetition that
/// ended at its start.
#[derive(Debug, Clone)]
struct GroupedDelta {
    groups: Rc<[Rc<CertifiedGroup>]>,
    orders: usize,
    predecessor: Predecessor,
    repetition: u32,
}

/// CR 732.2a: certifies that the repetition starting at `frames[2]` and every later one are
/// reached by advancing and applying the measured journal slice, without performing them.
/// `normalize` and `holder` are the period's frame normalization and holder, which the
/// growth-read leaf certifies with.
pub fn certify(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
) -> Option<CertifiedDelta> {
    // Each measured repetition's walk from its start: an end certifies nothing, and an
    // occurrence certifies only through the library-order law.
    let [s0, s1, s2] = frames;
    let walks = [
        measured_walk(s0, &slice_between(s0, s1)?),
        measured_walk(s1, &slice_between(s1, s2)?),
    ];
    if walks.iter().any(|walk| walk.end.is_some()) {
        return None;
    }
    if walks.iter().any(|walk| !walk.occurrences.is_empty()) {
        return certify_library_order(frames, walks, holder);
    }
    match Measured::of(frames, &normalize, holder, Predictions::Enabled, |_| {}) {
        Some(measured) => measured.certified(frames, holder),
        None => certify_multiplying(frames, holder),
    }
}

/// CR 707.2 + CR 603.2: what one member of a run binds from its trigger's source, as the trigger
/// collection and push read it: the source context, the definition ref and the trigger index.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MemberBinding {
    source: TriggerSourceContext,
    definition: Option<TriggerDefinitionRef>,
    index: Option<usize>,
}

impl MemberBinding {
    /// The binding `entry`'s trigger was pushed with (USER ruling (ii)).
    fn of_entry(entry: &StackEntry) -> Option<Self> {
        let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
            return None;
        };
        Some(Self {
            source: ability.trigger_source.clone()?,
            definition: ability.trigger_definition_ref.clone(),
            index: ability.ability_index,
        })
    }

    fn id(&self) -> ObjectId {
        self.source.identity.reference.object_id
    }
}

/// One member of a slice's run: its push and removal entries, its stack entry and its binding.
#[derive(Debug, Clone)]
struct RunMember {
    push: usize,
    removal: usize,
    entry: ObjectId,
    binding: MemberBinding,
}

/// CR 707.2 + CR 608.2c: whether `ability` copies its own source on `state`, by its effect or
/// the met `ConditionInstead` swap.
fn copies_own_source_on(state: &GameState, ability: &ResolvedAbility) -> bool {
    let effect = match ability.sub_ability.as_deref() {
        Some(swap)
            if matches!(&swap.condition, Some(crate::types::ability::AbilityCondition::ConditionInstead { inner })
                if crate::game::effects::evaluate_condition(inner, state, ability)) =>
        {
            &swap.effect
        }
        _ => &ability.effect,
    };
    crate::analysis::resource::copies_own_source(effect)
}

/// Whether `entry` is a priority pass: a prompt change whose result is priority.
fn priority_pass(entry: &ResolvedCommandJournalEntry) -> bool {
    matches!(
        &entry.command,
        Some(ResolvedRulesCommand::PromptTransition(command))
            if matches!(
                command.transition,
                ResolvedPromptTransition::Prompt {
                    resulting: WaitingFor::Priority { .. },
                    ..
                }
            )
    )
}

/// Where the resolution removed at `removal` ends. With no token before the first priority pass
/// after it, that pass; otherwise the first prompt transition after its first token.
fn block_end(slice: &RepetitionSlice, removal: usize) -> Option<usize> {
    let command = |i: usize| slice.entries.get(i).and_then(|e| e.command.as_ref());
    let n = slice.entries.len();
    let token = |i: usize| matches!(command(i), Some(ResolvedRulesCommand::TokenCreation(_)));
    let pass = (removal..n).find(|&i| priority_pass(&slice.entries[i]));
    if let Some(pass) = pass.filter(|&pass| !(removal..pass).any(token)) {
        return Some(pass);
    }
    let token = (removal..n).find(|&i| token(i))?;
    (token..n).find(|&i| matches!(command(i), Some(ResolvedRulesCommand::PromptTransition(_))))
}

/// CR 117.3d + CR 117.4: where the resolution removed at `removal` opens: the first prompt
/// transition after the previous resolution's block end and before the removal, every seat
/// passing between two resolutions.
fn block_opening(slice: &RepetitionSlice, previous_end: usize, removal: usize) -> Option<usize> {
    (previous_end + 1..removal).find(|&i| {
        matches!(
            slice.entries[i].command,
            Some(ResolvedRulesCommand::PromptTransition(_))
        )
    })
}

/// `slice`'s run re-applied from `start`: the removals copying their own source where their
/// resolution begins (CR 405.5, CR 113.7a), with the copies each member's block records; `None`
/// unless those removals are one contiguous block of the slice's removals, at least two, whose
/// blocks record equal, nonzero copies.
fn predicted_run(start: &GameState, slice: &RepetitionSlice) -> Option<(Vec<RunMember>, u64)> {
    let removed = |index: usize| match slice.entries.get(index)?.command.as_ref()? {
        ResolvedRulesCommand::StackRemoval(removal) => match &removal.entry.kind {
            StackEntryKind::TriggeredAbility { ability, .. } => Some((removal.entry.id, ability)),
            _ => None,
        },
        _ => None,
    };
    let might_copy = |ability: &ResolvedAbility| {
        let copies = crate::analysis::resource::copies_own_source;
        copies(&ability.effect)
            || ability
                .sub_ability
                .as_deref()
                .is_some_and(|s| copies(&s.effect))
    };
    let removals: Vec<usize> = (0..slice.entries.len())
        .filter(|&index| removed(index).is_some())
        .collect();
    let candidates = removals
        .iter()
        .filter(|&&index| removed(index).is_some_and(|(_, ability)| might_copy(ability)))
        .count();
    if candidates < 2 {
        return None;
    }
    let mut copying = BTreeSet::new();
    let mut state = start.clone();
    let mut next = 0;
    apply_slice_observing(&mut state, slice, |board| {
        next += 1;
        if removed(next).is_some_and(|(_, ability)| copies_own_source_on(board, ability)) {
            copying.insert(next);
        }
    })
    .ok()?;
    let run: Vec<usize> = removals
        .iter()
        .copied()
        .skip_while(|index| !copying.contains(index))
        .take_while(|index| copying.contains(index))
        .collect();
    // CR 614.1a: a member's copies are the copy tokens its block records, after replacements.
    let copies = |removal: usize| {
        let block = slice.entries.iter().take(block_end(slice, removal)? + 1);
        let made = block.skip(removal).filter(|entry| {
            matches!(&entry.command, Some(ResolvedRulesCommand::TokenCreation(token))
                if matches!(token.body, crate::types::resolved_commands::ResolvedTokenBody::Copy { .. }))
        });
        Some(made.count() as u64)
    };
    let made = copies(*run.first()?)?;
    let unequal = run.iter().any(|&removal| copies(removal) != Some(made));
    if made == 0 || run.len() < 2 || run.len() != copying.len() || unequal {
        return None;
    }
    let members = run
        .into_iter()
        .map(|removal| {
            let (entry, _) = removed(removal)?;
            let (push, binding) = slice.entries.iter().enumerate().find_map(|(at, e)| {
                match e.command.as_ref()? {
                    ResolvedRulesCommand::StackPush(push) if push.entry.id == entry => {
                        Some((at, MemberBinding::of_entry(&push.entry)?))
                    }
                    _ => None,
                }
            })?;
            Some(RunMember {
                push,
                removal,
                entry,
                binding,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((members, made))
}

/// A member's parts: its push, and its resolution block. An occurrence's resolution is its
/// opening, through its removal, and its block, with the reset its resolution leaves for the next
/// one; its batch's are the collection's deferral and withdrawal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Push,
    Block,
    Opening,
    Reset,
    Defer,
    Withdraw,
}

impl Part {
    /// Whether the part is a batch's, not a member's or an occurrence's.
    fn batch(self) -> bool {
        matches!(self, Self::Defer | Self::Withdraw)
    }
}

/// Where a slice's record sits: in the remainder, by remainder entry, or in member `j`'s part
/// (members counted from 0 in resolution order) at an offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Rest(usize),
    Member(Part, usize, usize),
}

/// A unit of a slice's layout: one remainder entry, or one member part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Rest(usize),
    Member(Part, usize),
}

impl Place {
    fn item(self) -> Item {
        match self {
            Self::Rest(r) => Item::Rest(r),
            Self::Member(part, j, _) => Item::Member(part, j),
        }
    }
}

/// The place of each entry, node and settle point of a slice, in order.
#[derive(Debug, Clone)]
struct Places {
    entries: Vec<Place>,
    nodes: Vec<Place>,
    settles: Vec<Place>,
}

impl Places {
    fn only(&self, keep: impl Fn(&Place) -> bool) -> Self {
        let only = |places: &[Place]| places.iter().copied().filter(|p| keep(p)).collect();
        Self {
            entries: only(&self.entries),
            nodes: only(&self.nodes),
            settles: only(&self.settles),
        }
    }

    /// `slice`'s records whose place `keep` admits; mana units are no member's part.
    fn pick(&self, slice: &RepetitionSlice, keep: impl Fn(&Place) -> bool) -> RepetitionSlice {
        fn picked<T: Clone>(
            values: &im::Vector<T>,
            places: &[Place],
            keep: &impl Fn(&Place) -> bool,
        ) -> im::Vector<T> {
            values
                .iter()
                .zip(places)
                .filter(|(_, place)| keep(place))
                .map(|(value, _)| value.clone())
                .collect()
        }
        RepetitionSlice {
            entries: picked(&slice.entries, &self.entries, &keep),
            nodes: picked(&slice.nodes, &self.nodes, &keep),
            produced: slice.produced.clone(),
            spent: slice.spent.clone(),
            settles: picked(&slice.settles, &self.settles, &keep),
        }
    }
}

/// How a slice's parts are laid among its remainder's entries.
#[derive(Debug, Clone, Copy)]
enum Lay<'a> {
    /// CR 405.5, member j's push directly before member j − 1's, and blocks 2..m in order
    /// after member 1's, whose push lead and block end are the remainder entries `anchors` names.
    Run {
        anchors: (usize, usize),
        members: usize,
    },
    /// Each batch by its own records (its moved cards, and its occurrences in queue order):
    /// its deferral directly before the `ConsumeBeforePriority` that follows its cards' moves, its
    /// withdrawal directly after the first priority pass after that, its pushes in queue order,
    /// the last-queued occurrence's opening and block, then for each earlier one its opening, the
    /// next one's reset and its block; the first-queued one's reset directly after the first
    /// stack removal after that run.
    Batches(&'a [LaidCards]),
}

/// A batch's moved cards, and its occurrences in queue order.
type LaidCards = (Vec<ObjectId>, Vec<usize>);

/// The remainder's entries `rest` with the parts laid by the authority `lay` names; `None` when a
/// batch's places are not in `rest`.
fn layout(rest: &[&ResolvedCommandJournalEntry], lay: Lay<'_>) -> Option<Vec<Item>> {
    let command = |r: usize| rest.get(r).and_then(|entry| entry.command.as_ref());
    let mut before: BTreeMap<usize, Vec<Item>> = BTreeMap::new();
    let mut after: BTreeMap<usize, Vec<Item>> = BTreeMap::new();
    match lay {
        Lay::Run { anchors, members } => {
            before.insert(
                anchors.0,
                (1..members)
                    .rev()
                    .map(|j| Item::Member(Part::Push, j))
                    .collect(),
            );
            after.insert(
                anchors.1,
                (1..members).map(|j| Item::Member(Part::Block, j)).collect(),
            );
        }
        Lay::Batches(batches) => {
            for (b, (cards, queue)) in batches.iter().enumerate() {
                let moved = (0..rest.len()).rfind(|&r| {
                    matches!(command(r), Some(ResolvedRulesCommand::ZoneChange(change))
                        if change.from == Zone::Library && cards.contains(&change.object.object_id))
                })?;
                let consume = (moved..rest.len()).find(|&r| {
                    matches!(command(r), Some(ResolvedRulesCommand::TriggerCollection(collection))
                        if matches!(collection.collection, ResolvedTriggerCollection::ConsumeBeforePriority { .. }))
                })?;
                let defer_at = match consume.checked_sub(1) {
                    Some(r) if command(r).is_none() => r,
                    _ => consume,
                };
                let pass = (consume..rest.len()).find(|&r| priority_pass(rest[r]))?;
                // The first-queued reset needs a removal after the run.
                let removal = (pass..rest.len())
                    .find(|&r| matches!(command(r), Some(ResolvedRulesCommand::StackRemoval(_))))?;
                before
                    .entry(defer_at)
                    .or_default()
                    .push(Item::Member(Part::Defer, b));
                let run = after.entry(pass).or_default();
                run.push(Item::Member(Part::Withdraw, b));
                run.extend(queue.iter().map(|&j| Item::Member(Part::Push, j)));
                let (&last, earlier) = queue.split_last()?;
                run.extend([
                    Item::Member(Part::Opening, last),
                    Item::Member(Part::Block, last),
                ]);
                for (at, &j) in earlier.iter().enumerate().rev() {
                    run.extend([
                        Item::Member(Part::Opening, j),
                        Item::Member(Part::Reset, queue[at + 1]),
                        Item::Member(Part::Block, j),
                    ]);
                }
                after
                    .entry(removal)
                    .or_default()
                    .push(Item::Member(Part::Reset, queue[0]));
            }
        }
    }
    let mut items = Vec::with_capacity(rest.len());
    for r in 0..rest.len() {
        items.extend(before.remove(&r).unwrap_or_default());
        items.push(Item::Rest(r));
        items.extend(after.remove(&r).unwrap_or_default());
    }
    Some(items)
}

/// A slice partitioned into its remainder and its parts: a run's members (`Laid::of`), or a
/// repetition's occurrences and batches (`Laid::of_occurrences`).
#[derive(Debug, Clone)]
struct Laid {
    members: Vec<RunMember>,
    places: Places,
    items: Vec<Item>,
    anchors: (usize, usize),
    occurrences: Vec<LaidOccurrence>,
    batches: Vec<LaidBatch>,
}

impl Laid {
    /// Member j ≥ 2 owns its push and its block, from the first priority pass after member
    /// j − 1's block through the pass after its token, each command with the journal entry before
    /// it; nodes go with their first journal entry, settle points with the entry before them.
    /// `None` when the parts overlap or the measured layout is not the authority's.
    fn of(slice: &RepetitionSlice, members: Vec<RunMember>) -> Option<Self> {
        let n = slice.entries.len();
        let command = |i: usize| {
            slice
                .entries
                .get(i)
                .and_then(|entry| entry.command.as_ref())
        };
        let lead = |i: usize| match i.checked_sub(1) {
            Some(before) if command(before).is_none() => before,
            _ => i,
        };
        let mut owned: Vec<Option<Place>> = vec![None; n];
        for (j, member) in members.iter().enumerate().skip(1) {
            // The opening's round is the block's.
            let opening = block_opening(
                slice,
                block_end(slice, members[j - 1].removal)?,
                member.removal,
            )?;
            for (part, first, last) in [
                (Part::Push, lead(member.push), member.push),
                (
                    Part::Block,
                    lead(opening),
                    block_end(slice, member.removal)?,
                ),
            ] {
                for (offset, i) in (first..=last).enumerate() {
                    if owned[i].replace(Place::Member(part, j, offset)).is_some() {
                        return None;
                    }
                }
            }
        }
        let mut rest = 0..;
        let entries: Vec<Place> = owned
            .into_iter()
            .map(|place| place.or_else(|| rest.next().map(Place::Rest)))
            .collect::<Option<_>>()?;
        let by_ordinal: BTreeMap<u64, Place> = slice
            .entries
            .iter()
            .zip(&entries)
            .map(|(entry, place)| (entry.ordinal.0, *place))
            .collect();
        let nodes = slice
            .nodes
            .iter()
            .map(|node| by_ordinal.get(&node.journal_ordinals.first()?.0).copied())
            .collect::<Option<_>>()?;
        let settles = slice
            .settles
            .iter()
            .map(|settle| by_ordinal.get(&settle.0.checked_sub(1)?).copied())
            .collect::<Option<_>>()?;
        let rest_of = |i: usize| match entries.get(i)? {
            Place::Rest(r) => Some(*r),
            Place::Member(..) => None,
        };
        let first = members.first()?;
        let anchors = (
            rest_of(lead(first.push))?,
            rest_of(block_end(slice, first.removal)?)?,
        );
        let rest: Vec<&ResolvedCommandJournalEntry> = (slice.entries.iter().zip(&entries))
            .filter(|(_, place)| matches!(place, Place::Rest(_)))
            .map(|(entry, _)| entry.as_ref())
            .collect();
        let lay = Lay::Run {
            anchors,
            members: members.len(),
        };
        let items = layout(&rest, lay)?;
        let mut measured: Vec<Item> = entries.iter().map(|place| place.item()).collect();
        measured.dedup();
        (measured == items).then_some(Self {
            members,
            places: Places {
                entries,
                nodes,
                settles,
            },
            items,
            anchors,
            occurrences: Vec::new(),
            batches: Vec::new(),
        })
    }
}

/// What an operand draws from or indexes: an allocator, or a sequence's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SeqKey {
    Alloc(Allocator),
    Len(Sequence),
    /// The subject a reading reads, by its index in its law's subjects.
    Read(usize),
}

fn levels(state: &GameState) -> BTreeMap<SeqKey, i128> {
    use strum::IntoEnumIterator;
    Allocator::iter()
        .map(|allocator| (SeqKey::Alloc(allocator), i128::from(allocator.read(state))))
        .chain(sequence_levels(state))
        .collect()
}

fn sequence_levels(state: &GameState) -> impl Iterator<Item = (SeqKey, i128)> + '_ {
    Sequence::all(state).map(|sequence| (SeqKey::Len(sequence), sequence.len(state) as i128))
}

fn level<K: Ord>(levels: &BTreeMap<K, i128>, key: K) -> i128 {
    levels.get(&key).copied().unwrap_or(0)
}

/// The allocator marks a command records: each names the next value, and draws none.
fn recorded_marks(entry: &ResolvedCommandJournalEntry) -> Vec<(Allocator, u64)> {
    match &entry.command {
        Some(ResolvedRulesCommand::TokenCreation(token)) => {
            vec![(Allocator::Object, token.resulting_next_object_id)]
        }
        Some(ResolvedRulesCommand::CopyCreation(copy)) => {
            vec![(Allocator::Object, copy.resulting_next_object_id)]
        }
        Some(ResolvedRulesCommand::ContinuousEffect(edit)) => match &**edit {
            ResolvedContinuousEffectEdit::Install(install) => vec![
                (
                    Allocator::ContinuousEffect,
                    install.resulting_next_continuous_effect_id,
                ),
                (
                    Allocator::EndEffectGroup,
                    install.resulting_next_end_effect_group_id,
                ),
                (Allocator::Timestamp, install.resulting_next_timestamp),
            ],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// A record's operand walk.
type RecordWalk<'a> = dyn FnMut(&mut dyn FnMut(Operand<'_>)) + 'a;

/// What each layout item adds to each sequence.
type Additions = BTreeMap<(Item, SeqKey), i128>;

/// Where each value at or above its sequence's level was first drawn.
type FirstDraws = BTreeMap<(SeqKey, i128), Place>;

/// What each record of a slice draws and moves, `records` being the slice `real` (applied from
/// `start`) with its entries walked in `order` at the places `places` names: where each value at
/// or above its level was first drawn (a node drawing only its own ordinal, every other value it
/// names an entry drew), and per layout item each allocator's draws there and the change there in
/// each sequence's length and in each of `subjects`.
fn drawn_and_added(
    start: &GameState,
    real: &RepetitionSlice,
    records: &RepetitionSlice,
    order: &[usize],
    places: &Places,
    subjects: &[ReadingSubject],
) -> Option<(FirstDraws, Additions)> {
    let read = |state: &GameState| -> BTreeMap<SeqKey, i128> {
        let reads = (subjects.iter().enumerate())
            .map(|(at, subject)| (SeqKey::Read(at), read_subject(subject, state)));
        sequence_levels(state).chain(reads).collect()
    };
    let mut walk = vec![read(start)];
    apply_slice_observing(&mut start.clone(), real, |board| walk.push(read(board))).ok()?;
    if walk.len() != real.entries.len() + 1 || order.len() != real.entries.len() {
        return None;
    }
    let floor = levels(start);
    let (mut drawn, mut added) = (BTreeMap::new(), Additions::new());
    for (&i, place) in order.iter().zip(&places.entries) {
        for (key, from) in &walk[i] {
            let to = level(&walk[i + 1], *key);
            *added.entry((place.item(), *key)).or_insert(0) += to - from;
            if matches!(key, SeqKey::Len(_)) {
                for value in *from..to {
                    drawn.entry((*key, value)).or_insert(*place);
                }
            }
        }
    }
    let mut first_draws =
        |record: &mut RecordWalk<'_>, place: Place, marks: &[(Allocator, u64)], node: bool| {
            record(&mut |operand| {
                let (allocator, value) = match operand {
                    Operand::Id(allocator, value) => (allocator, *value),
                    Operand::Object(id, _) => (Allocator::Object, id.0),
                    _ => return,
                };
                let key = SeqKey::Alloc(allocator);
                if (!node || allocator == Allocator::NodeOrdinal)
                    && !marks.contains(&(allocator, value))
                    && i128::from(value) >= level(&floor, key)
                {
                    drawn.entry((key, i128::from(value))).or_insert(place);
                }
            });
        };
    for (entry, place) in records.entries.iter().zip(&places.entries) {
        let (marks, mut entry) = (recorded_marks(entry), entry.clone());
        first_draws(
            &mut |f| entry.operands(&mut |o| f(o)),
            *place,
            &marks,
            false,
        );
    }
    for (node, place) in records.nodes.iter().zip(&places.nodes) {
        let mut node = node.clone();
        first_draws(&mut |f| node.operands(&mut |o| f(o)), *place, &[], true);
    }
    for ((key, _), place) in &drawn {
        if matches!(key, SeqKey::Alloc(_)) {
            *added.entry((place.item(), *key)).or_insert(0) += 1;
        }
    }
    Some((drawn, added))
}

/// The law over a measured slice: every sequence's level at its start, what each template part
/// and each remainder entry adds to it (a part by its kind's, a batch's by the collection's), the
/// window the repetition before it carried, where in the slice each value at or above its start
/// level was first drawn, and the subjects whose readings the parts move.
#[derive(Debug, Clone)]
struct Law {
    start: BTreeMap<SeqKey, i128>,
    added: Additions,
    carried: BTreeMap<SeqKey, i128>,
    drawn: FirstDraws,
    /// Each sequence's (R, M), and the interaction serial's in `increment_decimal` steps.
    fit: BTreeMap<SeqKey, (i128, i128)>,
    serial: (i128, i128),
    subjects: Vec<ReadingSubject>,
}

impl Law {
    /// Every sequence advances by R + (m − 1)·M over a repetition of run m; M is the template's
    /// addition wherever the template adds to the sequence. `None` when the law does not fit.
    fn of(
        frames: [&GameState; 3],
        slice: &RepetitionSlice,
        laid: &Laid,
        factor: u64,
    ) -> Option<Self> {
        let s0 = frames[0];
        let starts = frames.map(levels);
        let order: Vec<usize> = (0..slice.entries.len()).collect();
        let (drawn, by_item) = drawn_and_added(s0, slice, slice, &order, &laid.places, &[])?;
        // A run's members are of one kind, member 1's.
        let added: Additions = (by_item.into_iter())
            .filter_map(|((item, key), by)| match item {
                Item::Member(part, 1) => Some(((Item::Member(part, 0), key), by)),
                Item::Rest(_) => Some(((item, key), by)),
                Item::Member(..) => None,
            })
            .collect();
        let factor = i128::from(factor);
        let m0 = laid.members.len() as i128;
        let m1 = m0 * factor;
        let keys: BTreeSet<SeqKey> = starts
            .iter()
            .flat_map(|levels| levels.keys().copied())
            .collect();
        if m0 % factor != 0 {
            return None;
        }
        let spread = m1 - m0;
        let fit = |d0: i128, d1: i128| {
            let per = ((d1 - d0) % spread == 0).then_some((d1 - d0) / spread)?;
            Some((d0 - (m0 - 1) * per, per))
        };
        let (mut carried, mut fits) = (BTreeMap::new(), BTreeMap::new());
        for key in keys {
            let (remainder, per) = fit(
                level(&starts[1], key) - level(&starts[0], key),
                level(&starts[2], key) - level(&starts[1], key),
            )?;
            let template = [Part::Push, Part::Block]
                .iter()
                .map(|part| level(&added, (Item::Member(*part, 0), key)))
                .sum::<i128>();
            if template != 0 && template != per {
                return None;
            }
            carried.insert(key, remainder + (m0 / factor - 1) * per);
            fits.insert(key, (remainder, per));
        }
        let steps = |[a, b]: [&GameState; 2]| {
            serial_steps(&a.next_interaction_serial, &b.next_interaction_serial).map(i128::from)
        };
        let serial = fit(steps([s0, frames[1]])?, steps([frames[1], frames[2]])?)?;
        let [start, ..] = starts;
        Some(Self {
            start,
            added,
            carried,
            drawn,
            fit: fits,
            serial,
            subjects: Vec::new(),
        })
    }

    /// Each mark's stride over a repetition of run `run`: R + (run − 1)·M by the fit.
    fn strides(&self, run: u64) -> Option<Strides> {
        use strum::IntoEnumIterator;
        let at = |(remainder, per): (i128, i128)| {
            u64::try_from(remainder + (i128::from(run) - 1) * per).ok()
        };
        let numeric = Allocator::iter()
            .map(|allocator| Some((allocator, at(*self.fit.get(&SeqKey::Alloc(allocator))?)?)))
            .collect::<Option<_>>()?;
        Some(Strides {
            numeric,
            interaction_serial: at(self.serial)?,
        })
    }

    /// `footprint` stepped back one repetition by the law: the predecessor of the repetition it
    /// starts.
    fn stepped(&self, footprint: &Footprint) -> Option<Footprint> {
        let mut stepped = footprint.clone();
        for (allocator, mark) in &mut stepped.marks.numeric {
            let back = level(&self.carried, SeqKey::Alloc(*allocator));
            *mark = u64::try_from(i128::from(*mark) - back).ok()?;
        }
        for (sequence, len) in &mut stepped.lengths {
            let back = level(&self.carried, SeqKey::Len(*sequence));
            *len = usize::try_from(*len as i128 - back).ok()?;
        }
        Some(stepped)
    }
}

/// The operand rule, from the template's records to the destination's: a value at or above its
/// sequence's start level moves by the destination's start level less the law's and by what the
/// items laid before its place add, its place being where the law's slice first drew it (a mark, or
/// a value no record draws, at its own record); one the repetition before the law's start carried
/// moves to the same offset in the destination's predecessor window; an older one stays. A reading
/// of a subject the parts move moves by what they add before it. `owner` is the template's member
/// or occurrence (or batch, flagged) and the destination's it moves to (`None`: the remainder);
/// `sums` is each side's laid-before sums under the law; `cards` renames each library card the
/// records name.
struct Mover<'a> {
    law: &'a Law,
    sums: &'a [LaidSums; 2],
    owner: Option<(bool, usize, usize)>,
    renamed: Option<(&'a MemberBinding, &'a MemberBinding)>,
    cards: &'a [(ObjectId, ObjectId)],
    /// Each identity a pool unit the records take by position names, to its successor's.
    units: &'a [(Allocator, u64, u64)],
    destination: &'a Destination<'a>,
}

/// D4a: the repetition a template is moved to: its start, and the start footprints of its
/// predecessor and of itself.
struct Destination<'a> {
    start: &'a GameState,
    footprints: [Footprint; 2],
}

/// A side's layout under a law: each item's first place, and per sequence what the items laid
/// before each place add.
struct LaidSums {
    at: BTreeMap<Item, usize>,
    sums: BTreeMap<SeqKey, Vec<i128>>,
}

impl LaidSums {
    /// Each side's sums under `law`, side by side with `items` and `kinds`.
    fn sides(law: &Law, items: [&[Item]; 2], kinds: [&[usize]; 2]) -> [Self; 2] {
        [0, 1].map(|side| Self::of(&law.added, items[side], kinds[side]))
    }

    /// `items`' sums, each item adding its kind's addition.
    fn of(added: &Additions, items: &[Item], kinds: &[usize]) -> Self {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_laid_items_summed(items.len() as u64);
        let mut at = BTreeMap::new();
        let mut sums: BTreeMap<SeqKey, Vec<i128>> =
            added.keys().map(|&(_, key)| (key, vec![0])).collect();
        for (index, item) in items.iter().enumerate() {
            at.entry(*item).or_insert(index);
            let item = Self::kind(kinds, *item);
            for (key, sums) in &mut sums {
                sums.push(sums[index] + level(added, (item, *key)));
            }
        }
        Self { at, sums }
    }

    /// The template item whose addition `item` adds: its owner's kind's part, a batch's the
    /// collection's.
    fn kind(kinds: &[usize], item: Item) -> Item {
        match item {
            Item::Member(part, _) if part.batch() => Item::Member(part, 0),
            Item::Member(part, j) => Item::Member(part, kinds.get(j).copied().unwrap_or(0)),
            Item::Rest(r) => Item::Rest(r),
        }
    }

    /// What the items laid before `item` add to `key`; `None` when `item` is not laid.
    fn before(&self, item: Item, key: SeqKey) -> Option<i128> {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_laid_sum_read();
        let at = *self.at.get(&item)?;
        Some(self.sums.get(&key).map_or(0, |sums| sums[at]))
    }
}

impl Mover<'_> {
    fn to(&self, place: Place) -> Option<Place> {
        match (place, self.owner) {
            (Place::Rest(r), _) => Some(Place::Rest(r)),
            (Place::Member(part, from, offset), Some((batch, owner, to)))
                if part.batch() == batch && from == owner =>
            {
                Some(Place::Member(part, to, offset))
            }
            (Place::Member(..), _) => None,
        }
    }

    /// What the items laid before `from`'s destination add less what those before `from` add.
    fn laid_shift(&self, key: SeqKey, from: Place) -> Option<i128> {
        let [template, destination] = self.sums;
        Some(destination.before(self.to(from)?.item(), key)? - template.before(from.item(), key)?)
    }

    fn shift(&self, key: SeqKey, from: Place) -> Option<i128> {
        Some(
            self.destination.footprints[1].level(key) - level(&self.law.start, key)
                + self.laid_shift(key, from)?,
        )
    }

    fn drawn(&self, key: SeqKey, value: i128, own: Place, mark: bool) -> Option<i128> {
        let start = level(&self.law.start, key);
        let carried = level(&self.law.carried, key);
        if value >= start {
            let from = match mark {
                true => own,
                false => self.law.drawn.get(&(key, value)).copied().unwrap_or(own),
            };
            Some(value + self.shift(key, from)?)
        } else if value >= start - carried {
            Some(value + carried + self.destination.footprints[0].level(key) - start)
        } else {
            Some(value)
        }
    }

    /// Moves `record`'s identities and sequence readings; `false` when one cannot move.
    fn record(
        &self,
        record: &mut impl AdvanceOperands,
        own: Place,
        marks: &[(Allocator, u64)],
    ) -> bool {
        let mut moved = true;
        // A renamed card's snapshot is re-captured whole, so no reading inside it moves.
        let mut in_card = false;
        record.operands(&mut |operand| {
            moved &= match operand {
                Operand::CardSnapshot(card) => {
                    in_card = self.cards.iter().any(|(from, _)| *from == card);
                    true
                }
                Operand::CardSnapshotEnd(_) => {
                    in_card = false;
                    true
                }
                Operand::Reading(..) if in_card => true,
                Operand::Id(allocator, value) => {
                    let unit = self
                        .units
                        .iter()
                        .find(|(a, from, _)| *a == allocator && from == value);
                    let mark = marks.contains(&(allocator, *value));
                    match unit {
                        Some(&(_, _, to)) => Some(i128::from(to)),
                        None => self.drawn(SeqKey::Alloc(allocator), i128::from(*value), own, mark),
                    }
                    .and_then(|next| u64::try_from(next).ok())
                    .map(|next| *value = next)
                    .is_some()
                }
                Operand::Object(id, _) => {
                    let card = self.cards.iter().find(|(from, _)| from == id);
                    match (card, self.renamed) {
                        (Some(&(_, card)), _) => {
                            *id = card;
                            true
                        }
                        (None, Some((from, to))) if *id == from.id() => {
                            *id = to.id();
                            true
                        }
                        (None, _) => self
                            .drawn(
                                SeqKey::Alloc(Allocator::Object),
                                i128::from(id.0),
                                own,
                                false,
                            )
                            .and_then(|next| u64::try_from(next).ok())
                            .map(|next| id.0 = next)
                            .is_some(),
                    }
                }
                Operand::Reading(subject, mut value) => match &subject {
                    ReadingSubject::Sequence(sequence) => self
                        .drawn(SeqKey::Len(*sequence), value.get(), own, false)
                        .and_then(|next| value.set(next))
                        .is_some(),
                    ReadingSubject::Position(sequence, _)
                    | ReadingSubject::Count(Count::Length(sequence)) => self
                        .shift(SeqKey::Len(*sequence), own)
                        .and_then(|by| value.set(value.get() + by))
                        .is_some(),
                    // The start difference is the subject plan's.
                    ReadingSubject::Balance(..) | ReadingSubject::Count(_) => {
                        match self.law.subjects.iter().position(|read| *read == subject) {
                            Some(at) => self
                                .laid_shift(SeqKey::Read(at), own)
                                .and_then(|by| value.set(value.get() + by))
                                .is_some(),
                            None => true,
                        }
                    }
                    _ => true,
                },
                Operand::Receipt(_) => false,
                _ => true,
            };
        });
        moved
    }
}

/// Which member-bound slots `walk` visits hold `from`'s values, in walk order.
fn bound_slots(walk: impl FnOnce(&mut dyn FnMut(Operand<'_>)), from: &MemberBinding) -> Vec<bool> {
    let mut slots = Vec::new();
    walk(&mut |operand| {
        if let Operand::SourceRead(slot) = operand {
            slots.push(match slot {
                SourceValue::Definition(definition) => from.definition.as_ref() == Some(definition),
                SourceValue::EnteredTurn(source, _) => source == from.id(),
                SourceValue::Id(id) => *id == from.id(),
                SourceValue::Reference(reference) => *reference == from.source.identity.reference,
                SourceValue::Ability(ability) => {
                    ability.trigger_source.as_ref() == Some(&from.source)
                }
            });
        }
    });
    slots
}

/// Writes `to`'s values whole over the member-bound slots `slots` marks, after renaming each
/// object operand `renamed` pairs and `incarnation`'s source incarnation to `to`'s; `None` when
/// `to` lacks a value a marked slot holds.
fn write_bound(
    walk: impl FnOnce(&mut dyn FnMut(Operand<'_>)),
    slots: &[bool],
    to: &MemberBinding,
    renamed: &[(ObjectId, ObjectId)],
    incarnation: Option<ObjectId>,
) -> Option<()> {
    let mut slots = slots.iter();
    let mut written = true;
    walk(&mut |operand| match operand {
        Operand::Object(id, _) => {
            if let Some((_, next)) = renamed.iter().find(|(named, _)| named == id) {
                *id = *next;
            }
        }
        Operand::Incarnation(id, value) if Some(id) == incarnation => {
            *value = to.source.identity.reference.incarnation;
        }
        Operand::SourceRead(slot) if slots.next() == Some(&true) => match slot {
            SourceValue::Definition(definition) => match &to.definition {
                Some(bound) => *definition = bound.clone(),
                None => written = false,
            },
            // A collected trigger's timestamp is its source's entered turn (`collect_matching_triggers`).
            SourceValue::EnteredTurn(_, turn) => {
                *turn = to.source.entered_battlefield_turn.unwrap_or(0);
            }
            SourceValue::Id(id) => *id = to.id(),
            SourceValue::Reference(reference) => *reference = to.source.identity.reference,
            SourceValue::Ability(ability) => {
                crate::game::triggers::stamp_trigger_source(
                    ability,
                    &to.source,
                    to.definition.as_ref(),
                );
                ability.ability_index = to.index;
            }
        },
        _ => {}
    });
    written.then_some(())
}

/// The objects a list's element names at its own level, outside any list it holds.
fn own_objects(list: &mut dyn ListEdit, at: usize) -> Vec<ObjectId> {
    #[cfg(feature = "test-support")]
    INSERT_TALLY.with(|cell| {
        let mut tally = cell.get();
        if tally.counting {
            tally.counts.walks += 1;
            cell.set(tally);
        }
    });
    let (mut depth, mut ids) = (0usize, Vec::new());
    list.element_operands(at, &mut |operand| match operand {
        Operand::ListOpen => depth += 1,
        Operand::List(_) => depth -= 1,
        Operand::Object(id, _) if depth == 0 => ids.push(*id),
        _ => {}
    });
    ids
}

/// `slice` without the parts `laid` places outside its remainder (members 2..m's, or its
/// occurrences' and batches'), members 2..m's elements deleted from every declared list, and each
/// order answer renumbered through its prompt's deletion; `None` when a list no authority orders
/// holds one.
fn reduce(slice: &RepetitionSlice, laid: &Laid) -> Option<RepetitionSlice> {
    let named: Vec<ObjectId> = (laid.members.iter().skip(1))
        .flat_map(|member| [member.entry, member.binding.id()])
        .collect();
    let mut reduced = laid
        .places
        .pick(slice, |place| matches!(place, Place::Rest(_)));
    let strip = |record: &mut RecordWalk<'_>| {
        let mut declared = true;
        let mut prompt: Vec<bool> = Vec::new();
        record(&mut |operand| {
            let Operand::List(ListCarrier { order, list }) = operand else {
                return;
            };
            if let Some(indices) = list.indices() {
                // CR 603.3b: an order answer indexes the prompt walked just before it.
                if !prompt.is_empty() {
                    *indices = indices
                        .iter()
                        .filter(|&&i| prompt.get(i) == Some(&true))
                        .map(|&i| prompt[..i].iter().filter(|kept| **kept).count())
                        .collect();
                }
                return;
            }
            let keep: Vec<bool> = (0..list.element_count())
                .map(|at| !own_objects(list, at).iter().any(|id| named.contains(id)))
                .collect();
            if order == ListOrder::Prompt {
                prompt.clone_from(&keep);
            }
            if keep.contains(&false) {
                declared &= order != ListOrder::Unordered;
                list.retain(&keep);
            }
        });
        declared
    };
    let mut declared = true;
    for entry in reduced.entries.iter_mut() {
        declared &= strip(&mut |f| entry.operands(&mut |o| f(o)));
    }
    for node in reduced.nodes.iter_mut() {
        declared &= strip(&mut |f| node.operands(&mut |o| f(o)));
    }
    declared.then_some(reduced)
}

/// A list key under a declared authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ListKey {
    /// CR 603.3b: the chosen remainder, by its rank in the last order answer.
    Answered(usize),
    /// CR 603.3b + CR 101.4: the collection's placement key, ties by source id.
    Collected(crate::game::triggers::TriggerPlacementKey, ObjectId),
    /// A prompt's trigger, by its queue row's collection key.
    Prompted(Option<crate::game::triggers::TriggerPlacementKey>, ObjectId),
    /// A position: the push's journal entry, or the battlefield scan's index.
    At(usize, u64),
}

/// Inserts each member's element into the declared lists of a slice's remainder records, in
/// journal order, where each list's authority puts its source.
struct Inserter<'a> {
    frame: &'a GameState,
    members: Vec<(&'a MemberBinding, ObjectId)>,
    pushes: BTreeMap<ObjectId, usize>,
    queued: BTreeMap<ObjectId, crate::game::triggers::TriggerPlacementKey>,
    answered: Vec<ObjectId>,
    prompt: Option<(Vec<PromptLabel>, Vec<PromptLabel>, Vec<ObjectId>)>,
    /// Each laid batch's elements, in queue order.
    batches: Vec<Vec<PendingTriggerContext>>,
}

impl Inserter<'_> {
    /// CR 603.3b + CR 101.4: a queue row's placement by the collection, ties by source id.
    fn collected_key(frame: &GameState, row: &PendingTriggerContext) -> ListKey {
        ListKey::Collected(
            crate::game::triggers::trigger_placement_key(frame, row),
            row.pending.source_id,
        )
    }

    /// Lays batch `b`'s elements in place of those its part's list holds; a part's node opener
    /// holds no list.
    fn elements(&self, b: usize, entry: &mut ResolvedCommandJournalEntry) -> Option<()> {
        if entry.command.is_none() {
            return Some(());
        }
        let elements = self.batches.get(b)?;
        let list = batch_list(entry)?;
        let measured = list.element_count();
        for element in elements {
            if !list.insert_element(list.element_count(), element) {
                return None;
            }
        }
        let keep: Vec<bool> = (0..measured)
            .map(|_| false)
            .chain(elements.iter().map(|_| true))
            .collect();
        list.retain(&keep);
        Some(())
    }

    fn record(&mut self, walk: impl FnOnce(&mut dyn FnMut(Operand<'_>))) -> bool {
        let mut inserted = true;
        walk(&mut |operand| {
            if let Operand::List(ListCarrier { order, list }) = operand {
                inserted &= self.list(order, list).is_some();
            }
        });
        inserted
    }

    fn key(&self, order: ListOrder, list: &mut dyn ListEdit, at: usize) -> Option<ListKey> {
        let ids = own_objects(list, at);
        if let Some(key) = mutant_key(order, &ids) {
            return Some(key);
        }
        match order {
            ListOrder::Queue => {
                let row = list.element(at).downcast_ref::<PendingTriggerContext>()?;
                let source = row.pending.source_id;
                Some(match self.answered.iter().position(|id| *id == source) {
                    Some(rank) if !mutant_ignores_answer() => ListKey::Answered(rank),
                    _ => Self::collected_key(self.frame, row),
                })
            }
            ListOrder::Prompt => {
                let source = *ids.first()?;
                Some(ListKey::Prompted(self.queued.get(&source).copied(), source))
            }
            ListOrder::Pushed => ids
                .iter()
                .find_map(|id| self.pushes.get(id))
                .map(|&entry| ListKey::At(entry, 0)),
            // Target lists keep the battlefield scan's order.
            ListOrder::Battlefield => {
                let id = *ids.first()?;
                let battlefield = &self.frame.battlefield;
                Some(match battlefield.iter().position(|on| *on == id) {
                    Some(index) => ListKey::At(index, 0),
                    None => ListKey::At(battlefield.len(), id.0),
                })
            }
            ListOrder::OrderAnswer => {
                let source = *ids.first()?;
                (self.answered.iter())
                    .position(|id| *id == source)
                    .map(ListKey::Answered)
            }
            ListOrder::AnswerIndices | ListOrder::Unordered => None,
        }
    }

    /// Each member 2..m's element copied from member 1's and placed where the list's authority
    /// puts it.
    fn insert_members(&self, order: ListOrder, list: &mut dyn ListEdit) -> Option<()> {
        let Some(&(first, first_entry)) = self.members.first() else {
            return Some(());
        };
        let names_first = |list: &mut dyn ListEdit, at: usize| {
            own_objects(list, at)
                .iter()
                .any(|id| *id == first.id() || *id == first_entry)
        };
        // An insert moves no element's key, so each key is computed once.
        let mut keys: Vec<Option<ListKey>> = (0..list.element_count())
            .map(|at| self.key(order, list, at))
            .collect();
        let mut found = (0..list.element_count()).find(|&at| names_first(list, at));
        for (j, &(member, entry)) in self.members.iter().enumerate().skip(1) {
            let Some(base) = found else { break };
            let last = list.element_count();
            list.insert_copy(last, base);
            let slots = bound_slots(|f| list.element_operands(last, f), first);
            write_bound(
                |f| list.element_operands(last, f),
                &slots,
                member,
                &[(first.id(), member.id()), (first_entry, entry)],
                Some(first.id()),
            )?;
            let (at, key) = match mutant_place(list, base, j) {
                Some(at) => (Some(at), self.key(order, list, last)),
                None => {
                    let key = self.key(order, list, last)?;
                    let at = keys.iter().position(|k| k.is_some_and(|k| k > key));
                    (at, Some(key))
                }
            };
            let placed = match at.filter(|&at| at < last) {
                Some(at) => {
                    list.insert_copy(at, last);
                    let mut keep = vec![true; last + 2];
                    keep[last + 1] = false;
                    list.retain(&keep);
                    keys.insert(at, key);
                    at
                }
                None => {
                    keys.push(key);
                    last
                }
            };
            // Member 1's element is the first element naming member 1.
            let shifted = if placed <= base { base + 1 } else { base };
            found = Some(if placed < shifted && names_first(list, placed) {
                placed
            } else {
                shifted
            });
        }
        Some(())
    }

    fn list(&mut self, order: ListOrder, list: &mut dyn ListEdit) -> Option<()> {
        let summaries = |list: &dyn ListEdit| -> Option<Vec<PendingTriggerSummary>> {
            (0..list.element_count())
                .map(|at| list.element(at).downcast_ref().cloned())
                .collect()
        };
        if let Some(indices) = list.indices() {
            if let Some((reduced, expanded, sources)) = &self.prompt {
                if expanded.len() != reduced.len() {
                    let recorded: Vec<PromptLabel> = indices
                        .iter()
                        .map(|&i| reduced.get(i).cloned())
                        .collect::<Option<_>>()?;
                    *indices = crate::game::period_confirm::grown_order(&recorded, expanded)?;
                }
                self.answered = indices
                    .iter()
                    .map(|&i| sources.get(i).copied())
                    .collect::<Option<_>>()?;
            }
            return Some(());
        }
        let reduced = (order == ListOrder::Prompt)
            .then(|| summaries(list))
            .flatten();
        if order != ListOrder::Unordered {
            #[cfg(feature = "test-support")]
            let entering = list.element_count();
            #[cfg(feature = "test-support")]
            tally_open();
            let inserted = self.insert_members(order, list);
            #[cfg(feature = "test-support")]
            tally_close(entering, list.element_count());
            inserted?;
        }
        match order {
            ListOrder::Queue => {
                for at in 0..list.element_count() {
                    if let Some(row) = list.element(at).downcast_ref::<PendingTriggerContext>() {
                        self.queued.entry(row.pending.source_id).or_insert_with(|| {
                            crate::game::triggers::trigger_placement_key(self.frame, row)
                        });
                    }
                }
            }
            ListOrder::Prompt => {
                let expanded = summaries(list)?;
                self.prompt = Some((
                    crate::game::period_confirm::summary_labels(&reduced?),
                    crate::game::period_confirm::summary_labels(&expanded),
                    expanded.iter().map(|summary| summary.source_id).collect(),
                ));
            }
            ListOrder::Pushed
            | ListOrder::Battlefield
            | ListOrder::AnswerIndices
            | ListOrder::OrderAnswer
            | ListOrder::Unordered => {}
        }
        Some(())
    }
}

/// Measured records that a later repetition's parts are moved from: a run's member 2, or a
/// library-order law's remainder, kind or collection, under the law and layout they were measured
/// by.
#[derive(Debug, Clone)]
struct Template {
    law: Law,
    laid: Laid,
    /// The template's records (member 2's parts, or a library-order remainder's, kind's or
    /// collection's), and their places.
    records: RepetitionSlice,
    places: Places,
    stepped: Footprint,
    /// The start the records were measured from, and its footprint.
    start: GameState,
    start_footprint: Footprint,
}

impl Template {
    fn of(
        frames: [&GameState; 3],
        slice: &RepetitionSlice,
        laid: Laid,
        factor: u64,
    ) -> Option<Self> {
        let law = Law::of(frames, slice, &laid, factor)?;
        let template = |place: &Place| matches!(place, Place::Member(_, 1, _));
        let records = laid.places.pick(slice, template);
        let places = laid.places.only(template);
        Self::of_part(
            law,
            laid,
            records,
            places,
            frames[0],
            Footprint::of(frames[0], 0),
        )
    }

    /// `records` at `places` of the slice `laid` lays from `start`, whose footprint is
    /// `start_footprint`, under `law`.
    fn of_part(
        law: Law,
        laid: Laid,
        records: RepetitionSlice,
        places: Places,
        start: &GameState,
        start_footprint: Footprint,
    ) -> Option<Self> {
        Some(Self {
            stepped: law.stepped(&start_footprint)?,
            records,
            places,
            law,
            laid,
            start: start.clone(),
            start_footprint,
        })
    }

    /// The template's records moved by `mover`, at their destination places.
    fn part(&self, mover: &Mover<'_>) -> Option<(RepetitionSlice, Places)> {
        let moved = self.moved(&self.records, &self.places, mover)?;
        let to = |places: &[Place]| -> Option<Vec<Place>> {
            places.iter().map(|p| mover.to(*p)).collect()
        };
        let places = Places {
            entries: to(&self.places.entries)?,
            nodes: to(&self.places.nodes)?,
            settles: to(&self.places.settles)?,
        };
        Some((moved, places))
    }

    /// `records` at `places` moved to the mover's destination: identities and sequences by the
    /// operand rule, every other value by its subject on the two starts (`subject_plan`), and the
    /// member-bound slots written whole last.
    fn moved(
        &self,
        records: &RepetitionSlice,
        places: &Places,
        mover: &Mover<'_>,
    ) -> Option<RepetitionSlice> {
        Self::move_records(
            &self.start,
            [&self.stepped, &self.start_footprint],
            records,
            places,
            mover,
        )
    }

    /// [`Template::moved`] from `s0`, whose predecessor's and own footprints are `measured`.
    fn move_records(
        s0: &GameState,
        measured: [&Footprint; 2],
        records: &RepetitionSlice,
        places: &Places,
        mover: &Mover<'_>,
    ) -> Option<RepetitionSlice> {
        let frame = mover.destination.start;
        let side = TemplateSide::from_parts(records, s0);
        // CR 121.1 + CR 701.17a: a library card the records take by position names the card
        // holding that position on the destination, which the mover renames it to.
        let (successors, rows, _) = resolve_positions(&side.cards, &side.prefix, frame).ok()?;
        let library = |(card, _): &(Positional, Positional)| card.order == PositionOrder::Library;
        if !successors.iter().all(library) {
            return None;
        }
        let cards: Vec<(ObjectId, ObjectId)> = (mover.cards.iter().copied())
            .chain(successors.iter().map(|(card, next)| (card.id, next.id)))
            .collect();
        // CR 106.4 + CR 601.2h: a floating unit the records spend is the destination's at its rank.
        let mint = |entry: usize, pip: u64| {
            let own = *places.entries.get(entry)?;
            let pip = mover.drawn(SeqKey::Alloc(Allocator::Pip), i128::from(pip), own, false)?;
            u64::try_from(pip).ok()
        };
        let pool = pool_successors(&side.pool, records, mint, frame).ok()?;
        let units: Vec<(Allocator, u64, u64)> = (pool.iter())
            .map(|(unit, next)| (Allocator::Pip, unit.unit.pip_id.0, next.unit.pip_id.0))
            .chain(
                (producer_map(&pool).ok()?.into_iter())
                    .map(|(from, to)| (Allocator::NodeOrdinal, from, to)),
            )
            .collect();
        let mover = &Mover {
            cards: &cards,
            units: &units,
            ..*mover
        };
        let mut moved = records.clone();
        for (entry, own) in moved.entries.iter_mut().zip(&places.entries) {
            let marks = recorded_marks(entry);
            if !mover.record(entry, *own, &marks) {
                return None;
            }
        }
        for (node, own) in moved.nodes.iter_mut().zip(&places.nodes) {
            if !mover.record(node, *own, &[]) {
                return None;
            }
        }
        let own = Place::Rest(0);
        let produced = moved
            .produced
            .iter_mut()
            .all(|unit| mover.record(unit, own, &[]));
        if !produced
            || !moved
                .spent
                .iter_mut()
                .all(|unit| mover.record(unit, own, &[]))
        {
            return None;
        }
        for (settle, own) in moved.settles.iter_mut().zip(&places.settles) {
            // A settle point names the ordinal after its entry's.
            let key = SeqKey::Alloc(Allocator::CommandOrdinal);
            let entry = mover.drawn(key, i128::from(settle.0) - 1, *own, false)?;
            settle.0 = u64::try_from(entry + 1).ok()?;
        }
        let mut held = true;
        moved.operands(&mut |operand| match operand {
            Operand::Incarnation(id, value) => {
                if let Some((card, next)) = successors.iter().find(|(_, next)| next.id == id) {
                    match value
                        .checked_sub(card.incarnation)
                        .and_then(|offset| offset.checked_add(next.incarnation))
                    {
                        Some(advanced) => *value = advanced,
                        None => held = false,
                    }
                }
            }
            Operand::CardSnapshotEnd(record) => {
                let next = successors
                    .iter()
                    .find(|(_, next)| next.id == record.object_id);
                if let Some(card) = next.and_then(|(_, next)| frame.objects.get(&next.id)) {
                    recapture(record, card);
                }
            }
            _ => {}
        });
        if !held || card_fields_hold(&moved, &successors, frame, &rows).is_err() {
            return None;
        }
        let next: Vec<Positional> = successors.iter().map(|(_, next)| *next).collect();
        let ids = library_ids(&next);
        let [predecessor, live] = &mover.destination.footprints;
        let mut plan = subject_plan(
            &side,
            [records, &moved],
            &ids,
            measured,
            [predecessor, live],
            [s0, mover.destination.start],
        )
        .ok()?;
        for (step, (_, named)) in plan.iter_mut().zip(&side.slots) {
            if let Named::Reading(
                ReadingSubject::Sequence(_)
                | ReadingSubject::Position(..)
                | ReadingSubject::Count(Count::Length(_)),
                _,
            ) = named
            {
                step.by = 0;
            }
        }
        advance_values(&mut moved, &ids, &plan, 0).ok()?;
        if let Some((from, to)) = mover.renamed {
            let slots = bound_slots(|f| records.clone().operands(&mut |o| f(o)), from);
            write_bound(|f| moved.operands(&mut |o| f(o)), &slots, to, &[], None)?;
        }
        restore_producer_order(&mut moved);
        Some(moved)
    }

    /// `reduce`'s inverse: `remainder` with member j's parts (the template's moved
    /// to member j and bound to `bindings[j]`) laid by the authority, and member j's element of
    /// each declared list (member 1's, rebound) inserted where that list's authority puts it.
    fn expand(
        &self,
        remainder: &RepetitionSlice,
        anchors: (usize, usize),
        bindings: &[MemberBinding],
        first_entry: ObjectId,
        destination: &Destination<'_>,
    ) -> Option<RepetitionSlice> {
        let lay = Lay::Run {
            anchors,
            members: bindings.len(),
        };
        let items = layout(&entries_of(remainder), lay)?;
        let template = &self.laid.members.get(1)?.binding;
        let sums = LaidSums::sides(&self.law, [&self.laid.items, &items], [&[], &[]]);
        let mut parts = Vec::new();
        let mut members = vec![(bindings.first()?, first_entry)];
        for (j, binding) in bindings.iter().enumerate().skip(1) {
            let mover = Mover {
                law: &self.law,
                sums: &sums,
                owner: Some((false, 1, j)),
                renamed: Some((template, binding)),
                cards: &[],
                units: &[],
                destination,
            };
            let (moved, places) = self.part(&mover)?;
            let entry = moved
                .entries
                .iter()
                .find_map(|entry| match &entry.command {
                    Some(ResolvedRulesCommand::StackPush(push)) => Some(push.entry.id),
                    _ => None,
                })?;
            members.push((binding, entry));
            parts.push((moved, places));
        }
        let inserter = Inserter {
            frame: destination.start,
            members,
            pushes: BTreeMap::new(),
            queued: BTreeMap::new(),
            answered: Vec::new(),
            prompt: None,
            batches: Vec::new(),
        };
        Self::lay(remainder, &parts, &sums[1].at, inserter).map(|(slice, _)| slice)
    }

    /// `remainder` with each moved part laid at the places `at` indexes; `inserter` inserts each
    /// member's element into the remainder's declared lists and lays each batch part's elements.
    /// With each entry's place.
    fn lay(
        remainder: &RepetitionSlice,
        parts: &[(RepetitionSlice, Places)],
        at: &BTreeMap<Item, usize>,
        mut inserter: Inserter<'_>,
    ) -> Option<(RepetitionSlice, Vec<Place>)> {
        let index = |place: Place| -> Option<(usize, usize)> {
            let offset = match place {
                Place::Member(_, _, offset) => offset,
                Place::Rest(_) => 0,
            };
            Some((*at.get(&place.item())?, offset))
        };
        let mut entries = Vec::new();
        let rest_of: BTreeMap<u64, usize> = remainder
            .entries
            .iter()
            .enumerate()
            .map(|(r, entry)| (entry.ordinal.0, r))
            .collect();
        for (r, entry) in remainder.entries.iter().enumerate() {
            entries.push((index(Place::Rest(r))?, Place::Rest(r), entry.clone()));
        }
        let mut nodes = Vec::new();
        for node in &remainder.nodes {
            let r = *rest_of.get(&node.journal_ordinals.first()?.0)?;
            nodes.push((index(Place::Rest(r))?, true, node.clone()));
        }
        let mut settles = Vec::new();
        for settle in &remainder.settles {
            let r = *rest_of.get(&settle.0.checked_sub(1)?)?;
            settles.push((index(Place::Rest(r))?, *settle));
        }
        for (moved, places) in parts {
            for (entry, place) in moved.entries.iter().zip(&places.entries) {
                entries.push((index(*place)?, *place, entry.clone()));
            }
            for (node, place) in moved.nodes.iter().zip(&places.nodes) {
                nodes.push((index(*place)?, false, node.clone()));
            }
            for (settle, place) in moved.settles.iter().zip(&places.settles) {
                settles.push((index(*place)?, *settle));
            }
        }
        entries.sort_by_key(|(at, _, _)| *at);
        nodes.sort_by_key(|(at, _, _)| *at);
        settles.sort_by_key(|(at, _)| *at);
        inserter.pushes = entries
            .iter()
            .enumerate()
            .filter_map(|(at, (_, _, entry))| match &entry.command {
                Some(ResolvedRulesCommand::StackPush(push)) => Some((push.entry.id, at)),
                _ => None,
            })
            .collect();
        let mut inserted = true;
        for (_, place, entry) in &mut entries {
            match *place {
                Place::Rest(_) => {
                    inserted &= inserter.record(|f| entry.operands(&mut |o| f(o)));
                }
                Place::Member(part, b, _) if part.batch() => {
                    inserted &= inserter.elements(b, Arc::make_mut(entry)).is_some();
                }
                Place::Member(..) => {}
            }
        }
        for (_, rest, node) in &mut nodes {
            if *rest {
                inserted &= inserter.record(|f| node.operands(&mut |o| f(o)));
            }
        }
        let places = entries.iter().map(|(_, place, _)| *place).collect();
        inserted.then(|| {
            let slice = RepetitionSlice {
                entries: entries.into_iter().map(|(_, _, entry)| entry).collect(),
                nodes: nodes.into_iter().map(|(_, _, node)| node).collect(),
                produced: remainder.produced.clone(),
                spent: remainder.spent.clone(),
                settles: settles.into_iter().map(|(_, settle)| settle).collect(),
            };
            (slice, places)
        })
    }
}

/// A slice's journal entries, in order.
fn entries_of(slice: &RepetitionSlice) -> Vec<&ResolvedCommandJournalEntry> {
    slice.entries.iter().map(|entry| entry.as_ref()).collect()
}

/// CR 707.2 + CR 111.1: how a self-multiplying period's object count grows. The take's first
/// repetition has run `first`, each run is `factor` times the one before, and a repetition of run
/// m adds `remainder + member·m` objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectLaw {
    pub first: u64,
    pub factor: u64,
    pub remainder: i64,
    pub member: i64,
}

impl ObjectLaw {
    fn measure(frames: [&GameState; 3], runs: [u64; 2], factor: u64) -> Option<Self> {
        let count = |state: &GameState| i64::try_from(state.objects.len()).ok();
        let [c0, c1, c2] = [count(frames[0])?, count(frames[1])?, count(frames[2])?];
        let (d0, d1) = (c1 - c0, c2 - c1);
        let [m0, m1] = runs.map(|run| i64::try_from(run).ok());
        let (m0, m1) = (m0?, m1?);
        let spread = m1 - m0;
        if spread <= 0 || (d1 - d0) % spread != 0 {
            return None;
        }
        let member = (d1 - d0) / spread;
        Some(Self {
            first: runs[0],
            factor,
            remainder: d0 - member * m0,
            member,
        })
    }
}

/// An occurrence delta's measurements, and what its repetitions are applied from: the
/// remainder each repetition advances, and the law that lays its occurrences.
#[derive(Debug, Clone)]
struct OccurrenceDelta {
    /// A measured slice without its occurrences.
    remainder: RepetitionSlice,
    /// `s1`'s footprint: the start of the first applied repetition's predecessor.
    predecessor: Footprint,
    law: OccurrenceLaw,
}

/// What lays an occurrence delta's occurrences.
// One per certified delta and never in a collection, so boxing would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum OccurrenceLaw {
    /// Each repetition's run is a fixed multiple of the last.
    SelfMultiplying {
        objects: ObjectLaw,
        template: Template,
        /// Slice 2's anchors, which condition 3 certified.
        anchors: (usize, usize),
        /// The trigger every member fires, and its controller.
        leaf: TriggerDefinition,
        controller: PlayerId,
        /// Slice 2's run, and each run's multiple of the one before.
        count: u64,
        factor: u64,
    },
    /// The triggers that the cards a repetition moves out of a library fire, tallied.
    LibraryOrder(LibraryOrder),
}

/// D4d: the members of the repetition starting at `frame`, bound from their sources as the
/// trigger collection binds them, in resolution order; `None` unless `run` sources fire `leaf`.
// CR 603.2 + CR 603.3b: every source of the trigger fires together; condition 3 certifies on the
// measured slice that the controller's order resolves them newest first (CR 405.5).
fn members(
    frame: &GameState,
    leaf: &TriggerDefinition,
    controller: PlayerId,
    run: u64,
) -> Option<Vec<MemberBinding>> {
    let mut members: Vec<MemberBinding> = frame
        .battlefield
        .iter()
        .filter_map(|id| {
            let source = frame
                .objects
                .get(id)
                .filter(|o| o.controller == controller)?;
            let active =
                active_trigger_definitions(frame, source).find(|a| a.definition == leaf)?;
            let context = trigger_source_context_for_latch(frame, source);
            Some(MemberBinding {
                source: source_context_for_definition(&context, active.definition).into_owned(),
                definition: Some(active.definition_ref),
                index: Some(active.live_index),
            })
        })
        .collect();
    if members.len() as u64 != run {
        return None;
    }
    members.sort_by_key(|member| {
        std::cmp::Reverse((
            member.source.entered_battlefield_turn.unwrap_or(0),
            member.id(),
        ))
    });
    Some(members)
}

/// Members 3.. of a run (`members`, resolution order) from member 2's live part, its journal
/// from its resolve call (`start`) to member 3's (`now`), the last cut at what member 2's
/// resolution wrote (`resolved`). `None` when the part touches mana or a member cannot move.
pub(crate) fn tally_members(
    start: &GameState,
    resolved: JournalLengths,
    now: &GameState,
    template: &StackEntry,
    members: &[StackEntry],
) -> Option<RepetitionSlice> {
    let from = JournalLengths::of(&start.resolved_rules_journal);
    let part = RepetitionSlice::appended(&now.resolved_rules_journal, from);
    if !part.produced.is_empty() || !part.spent.is_empty() {
        return None;
    }
    let (before, after) = (levels(start), levels(now));
    let at = |n: usize| (0..n).map(|o| Place::Member(Part::Block, 1, o)).collect();
    let places = Places {
        entries: at(part.entries.len()),
        nodes: at(part.nodes.len()),
        settles: at(part.settles.len()),
    };
    let footprint = Footprint::of(start, 0);
    let destination = Destination {
        start: now,
        footprints: [footprint.clone(), footprint.clone()],
    };
    let named = MemberBinding::of_entry(template)?;
    // Member 2's live part, moved to each later member; each minted value moves by the members
    // laid before it.
    let items: Vec<Item> = (1..=members.len() + 1)
        .map(|j| Item::Member(Part::Block, j))
        .collect();
    let added = (after.iter())
        .map(|(key, to)| {
            let item = Item::Member(Part::Block, 0);
            ((item, *key), to - level(&before, *key))
        })
        .collect();
    let law = Law {
        start: before,
        added,
        carried: BTreeMap::new(),
        drawn: BTreeMap::new(),
        fit: BTreeMap::new(),
        serial: (0, 0),
        subjects: Vec::new(),
    };
    let sums = LaidSums::sides(&law, [&items[..1], &items], [&[], &[]]);
    let mut tallied = RepetitionSlice::default();
    for (index, entry) in members.iter().enumerate() {
        let to = MemberBinding::of_entry(entry)?;
        let mover = Mover {
            law: &law,
            sums: &sums,
            owner: Some((false, 1, index + 2)),
            renamed: Some((&named, &to)),
            cards: &[],
            units: &[],
            destination: &destination,
        };
        let mut moved =
            Template::move_records(start, [&footprint, &footprint], &part, &places, &mover)?;
        // The entry was pushed before the part began, so no record drew it.
        write_bound(
            |f| moved.operands(&mut |o| f(o)),
            &[],
            &to,
            &[(template.id, entry.id)],
            None,
        )?;
        if index + 1 == members.len() {
            moved.entries.truncate(resolved.entries - from.entries);
            moved.nodes.truncate(resolved.nodes - from.nodes);
            moved.settles.truncate(resolved.settles - from.settles);
        }
        tallied.entries.append(moved.entries);
        tallied.nodes.append(moved.nodes);
        tallied.settles.append(moved.settles);
    }
    Some(tallied)
}

/// Certifies `frames` as a multiplying pair (CR 707.2). Each slice has one run, the second
/// `1 + c` times the first (condition 1); slice 1's remainder moved to slice 2 is slice 2's,
/// offered values taken (condition 2); slice 2 is rebuilt from its remainder by the layout
/// authority (condition 3); and slice 2 re-applied from `s1` reaches `s2` (condition 4).
fn certify_multiplying(frames: [&GameState; 3], holder: PlayerId) -> Option<CertifiedDelta> {
    let [s0, s1, s2] = frames;
    if !frames.into_iter().all(offers_nothing) {
        return None;
    }
    let (first, second) = (slice_between(s0, s1)?, slice_between(s1, s2)?);
    let (run0, copies) = predicted_run(s0, &first)?;
    let (run1, copies1) = predicted_run(s1, &second)?;
    let factor = copies.checked_add(1)?;
    let runs = [run0.len() as u64, run1.len() as u64];
    if copies1 != copies || runs[0].checked_mul(factor)? != runs[1] {
        return None;
    }
    let laid = Laid::of(&second, run1)?;
    let template = Template::of(frames, &first, Laid::of(&first, run0)?, factor)?;
    let [remainder, reduced] = [reduce(&first, &template.laid)?, reduce(&second, &laid)?];
    // D4d: the trigger slice 1's template member fired, read on `s0`, binds slice 2's members.
    let named = &template.laid.members.get(1)?.binding;
    let leaf = active_trigger_definitions(s0, s0.objects.get(&named.id())?)
        .find(|active| named.definition.as_ref() == Some(&active.definition_ref))?
        .definition
        .clone();
    let controller = named.source.lki.controller;
    let bindings = members(s1, &leaf, controller, runs[1])?;
    let destination = Destination {
        start: s1,
        footprints: [template.start_footprint.clone(), Footprint::of(s1, 1)],
    };
    // Condition 2: member 1 of each slice binds whichever source the order resolves first.
    let sums = LaidSums::sides(
        &template.law,
        [&template.laid.items, &laid.items],
        [&[], &[]],
    );
    let mover = Mover {
        law: &template.law,
        sums: &sums,
        owner: None,
        renamed: Some((&template.laid.members[0].binding, &bindings[0])),
        cards: &[],
        units: &[],
        destination: &destination,
    };
    let rest = |place: &Place| matches!(place, Place::Rest(_));
    let mut moved = template.moved(&remainder, &template.laid.places.only(rest), &mover)?;
    if !take_offered(&mut moved, &reduced) || !position_eq(&moved, &reduced) {
        return None;
    }
    // Condition 3: the layout and the frame's bindings are certified on the measured slice.
    let entry = laid.members[0].entry;
    let expanded = template.expand(&reduced, laid.anchors, &bindings, entry, &destination)?;
    if !position_eq(&expanded, &second) {
        return None;
    }
    // Condition 4.
    let watches = gather_watches(frames, &second);
    let mut sampler = Sampler::start(watches.as_deref().unwrap_or_default(), s1);
    let mut applied = s1.clone();
    apply_slice_observing(&mut applied, &second, |state| sampler.sample(state)).ok()?;
    let strides = Strides::measure(s1, s2)?;
    Marks::of(s1).restore_advanced(&strides, &mut applied)?;
    if !repetition_states_equal(&applied, s2) {
        return None;
    }
    // CR 732.2a: a law no later repetition can be applied by counts nothing for an offer or a take.
    if !Segment::measure(frames, holder, watches.as_deref(), sampler, None).repeats() {
        return None;
    }
    let objects = ObjectLaw::measure(frames, runs, factor)?;
    let later = ResourceVector::period(s1, s2);
    let growth = ResourceVector::delta(&ResourceVector::period(s0, s1), &later);
    Some(CertifiedDelta {
        start: Marks::of(s2),
        start_lengths: JournalLengths::of(&s2.resolved_rules_journal),
        settles: settles(frames, &second, &strides),
        budget: (later.advanced_by(&growth, 1), growth),
        stride: Stride::Occurrences(OccurrenceDelta {
            remainder,
            predecessor: destination.footprints[1].clone(),
            law: OccurrenceLaw::SelfMultiplying {
                objects,
                anchors: laid.anchors,
                leaf,
                controller,
                count: runs[1],
                factor,
                template,
            },
        }),
    })
}

/// One occurrence of a measured slice: its stack entry, kind and card, its push, removal and
/// reset entries, and its batch.
#[derive(Debug, Clone)]
struct LaidOccurrence {
    kind: OccurrenceKind,
    card: ObjectId,
    push: usize,
    removal: usize,
    reset: usize,
    batch: usize,
}

/// CR 603.3b: one collection of a slice's occurrences: its deferral and withdrawal entries, and
/// its occurrences in queue order.
#[derive(Debug, Clone)]
struct LaidBatch {
    defer: usize,
    withdraw: usize,
    queue: Vec<usize>,
}

/// The card a trigger event moved.
fn event_card(event: Option<&GameEvent>) -> Option<ObjectId> {
    match event? {
        GameEvent::ZoneChanged { object_id, .. } => Some(*object_id),
        _ => None,
    }
}

/// Whether a trigger of `source` with `definition`, fired by `card`'s move, is `kind`'s.
fn fired_as(
    kind: &OccurrenceKind,
    card: ObjectId,
    (source, definition, event): (ObjectId, Option<&TriggerDefinitionRef>, Option<&GameEvent>),
) -> bool {
    source == kind.source && definition == Some(&kind.definition) && event_card(event) == Some(card)
}

fn pushed_as(entry: &StackEntry, kind: &OccurrenceKind, card: ObjectId) -> bool {
    match &entry.kind {
        StackEntryKind::TriggeredAbility {
            ability,
            trigger_event,
            ..
        } => fired_as(
            kind,
            card,
            (
                entry.source_id,
                ability.trigger_definition_ref.as_ref(),
                trigger_event.as_ref(),
            ),
        ),
        _ => false,
    }
}

fn queued_as(context: &PendingTriggerContext, kind: &OccurrenceKind, card: ObjectId) -> bool {
    let pending = &context.pending;
    fired_as(
        kind,
        card,
        (
            pending.source_id,
            pending.ability.trigger_definition_ref.as_ref(),
            pending.trigger_event.as_ref(),
        ),
    )
}

/// The deferral's contexts and the withdrawal's elements a batch part carries.
fn batch_list(entry: &mut ResolvedCommandJournalEntry) -> Option<&mut dyn ListEdit> {
    match &mut entry.command {
        Some(ResolvedRulesCommand::TriggerCollection(command)) => match &mut command.collection {
            ResolvedTriggerCollection::DeferPending { contexts } => Some(contexts),
            ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(withdrawal)) => {
                Some(withdrawal)
            }
            _ => None,
        },
        _ => None,
    }
}

impl Laid {
    /// `slice`'s occurrences, each a card `walk` tallies whose trigger the repetition
    /// pushed, laid by position: each batch's deferral and withdrawal, and each occurrence's push,
    /// opening, block and reset. Each command goes with the journal entry before it, nodes with
    /// their first journal entry, settle points with the entry before them; a node whose second
    /// entry is a reset is opened at its first entry after it. `None` when a collection carries an
    /// element its batch's occurrences do not own, a reset lies outside the slice, parts overlap, or the measured layout is not the authority's. With the slice in that
    /// order, each reset referring only to itself and joining no node, and each of its entries'
    /// index in `slice`.
    fn of_occurrences(
        slice: &RepetitionSlice,
        start: &GameState,
        walk: &PositionalWalk,
    ) -> Option<(Self, RepetitionSlice, Vec<usize>)> {
        let entries = &slice.entries;
        let n = entries.len();
        let command = |i: usize| entries.get(i).and_then(|entry| entry.command.as_ref());
        let lead = |i: usize| match i.checked_sub(1) {
            Some(before) if command(before).is_none() => before,
            _ => i,
        };
        let removal_of = |entry: ObjectId| {
            (0..n).find(|&i| {
                matches!(command(i), Some(ResolvedRulesCommand::StackRemoval(removal))
                    if removal.entry.id == entry)
            })
        };
        let removals = |range: std::ops::Range<usize>| {
            range.filter(|&i| matches!(command(i), Some(ResolvedRulesCommand::StackRemoval(_))))
        };
        // The deferred queue as the slice builds it: the deferral each context came from.
        let mut queue: Vec<Option<usize>> = vec![None; start.deferred_triggers.len()];
        let mut withdrawn: BTreeMap<usize, Vec<Option<usize>>> = BTreeMap::new();
        let mut last_withdraw = None;
        let mut unmatched: Vec<&Occurrence> = walk.occurrences.iter().collect();
        let mut pushed: Vec<(usize, &Occurrence, usize, ObjectId)> = Vec::new();
        for i in 0..n {
            match command(i) {
                Some(ResolvedRulesCommand::TriggerCollection(collection)) => {
                    match &collection.collection {
                        ResolvedTriggerCollection::DeferPending { contexts } => {
                            queue.extend(contexts.iter().map(|_| Some(i)));
                        }
                        ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(
                            withdrawal,
                        )) => {
                            let origins = (withdrawal.positions.iter())
                                .map(|&position| queue.get(position).copied().flatten())
                                .collect();
                            for &position in withdrawal.positions.iter().rev() {
                                if position < queue.len() {
                                    queue.remove(position);
                                }
                            }
                            withdrawn.insert(i, origins);
                            last_withdraw = Some(i);
                        }
                        _ => {}
                    }
                }
                Some(ResolvedRulesCommand::StackPush(push)) => {
                    let found = (unmatched.iter()).position(|occurrence| {
                        pushed_as(&push.entry, &occurrence.kind, occurrence.card)
                    });
                    if let Some(at) = found {
                        pushed.push((i, unmatched.remove(at), last_withdraw?, push.entry.id));
                    }
                }
                _ => {}
            }
        }
        if !unmatched.is_empty() {
            return None;
        }
        let mut batches: Vec<LaidBatch> = Vec::new();
        let mut occurrences = Vec::new();
        for (j, &(push, occurrence, withdraw, entry)) in pushed.iter().enumerate() {
            let batch = match batches.iter().position(|batch| batch.withdraw == withdraw) {
                Some(batch) => batch,
                None => {
                    let defer = withdrawn.get(&withdraw)?.first().copied().flatten()?;
                    batches.push(LaidBatch {
                        defer,
                        withdraw,
                        queue: Vec::new(),
                    });
                    batches.len() - 1
                }
            };
            batches[batch].queue.push(j);
            let removal = removal_of(entry)?;
            // Its resolution left "that much" set, so the next top-level resolution resets it.
            let block_end = block_end(slice, removal)?;
            let next = removals(block_end..n).next()?;
            let reset = (next..n)
                .find(|&i| matches!(command(i), Some(ResolvedRulesCommand::PromptTransition(_))))?;
            if !matches!(command(reset), Some(ResolvedRulesCommand::PromptTransition(transition))
                if transition.transition == ResolvedPromptTransition::TopLevelResolutionBegins)
            {
                return None;
            }
            occurrences.push(LaidOccurrence {
                kind: occurrence.kind.clone(),
                card: occurrence.card,
                push,
                removal,
                reset,
                batch,
            });
        }
        // A batch's collection carries exactly its occurrences, from one deferral.
        for batch in &batches {
            let origins = withdrawn.get(&batch.withdraw)?;
            let carried = |i: usize| match command(i) {
                Some(ResolvedRulesCommand::TriggerCollection(collection)) => {
                    match &collection.collection {
                        ResolvedTriggerCollection::DeferPending { contexts } => {
                            Some(contexts.clone())
                        }
                        ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(
                            withdrawal,
                        )) => Some(withdrawal.removed.clone()),
                        _ => None,
                    }
                }
                _ => None,
            };
            let owned = |contexts: Vec<PendingTriggerContext>| {
                contexts.len() == batch.queue.len()
                    && contexts.iter().zip(&batch.queue).all(|(context, &j)| {
                        let occurrence: &LaidOccurrence = &occurrences[j];
                        queued_as(context, &occurrence.kind, occurrence.card)
                    })
            };
            if origins.iter().any(|origin| *origin != Some(batch.defer))
                || !owned(carried(batch.defer)?)
                || !owned(carried(batch.withdraw)?)
            {
                return None;
            }
        }
        let mut owned: Vec<Option<(Part, usize)>> = vec![None; n];
        fn own(
            owned: &mut [Option<(Part, usize)>],
            part: Part,
            j: usize,
            range: std::ops::RangeInclusive<usize>,
        ) -> Option<()> {
            for i in range {
                if owned[i].replace((part, j)).is_some() {
                    return None;
                }
            }
            Some(())
        }
        for (j, occurrence) in occurrences.iter().enumerate() {
            own(
                &mut owned,
                Part::Reset,
                j,
                occurrence.reset..=occurrence.reset,
            )?;
        }
        for (b, batch) in batches.iter().enumerate() {
            own(&mut owned, Part::Defer, b, lead(batch.defer)..=batch.defer)?;
            own(
                &mut owned,
                Part::Withdraw,
                b,
                lead(batch.withdraw)..=batch.withdraw,
            )?;
        }
        for (j, occurrence) in occurrences.iter().enumerate() {
            let previous = removals(0..occurrence.removal).next_back()?;
            let opening = block_opening(slice, block_end(slice, previous)?, occurrence.removal)?;
            own(
                &mut owned,
                Part::Push,
                j,
                lead(occurrence.push)..=occurrence.push,
            )?;
            own(
                &mut owned,
                Part::Opening,
                j,
                lead(opening)..=occurrence.removal,
            )?;
            let end = block_end(slice, occurrence.removal)?;
            for slot in &mut owned[occurrence.removal + 1..=end] {
                match slot {
                    None => *slot = Some((Part::Block, j)),
                    Some((Part::Reset, other)) if *other != j => {}
                    Some(_) => return None,
                }
            }
        }
        let is_reset = |i: usize| matches!(owned[i], Some((Part::Reset, _)));
        let index: BTreeMap<u64, usize> = (entries.iter().enumerate())
            .map(|(i, entry)| (entry.ordinal.0, i))
            .collect();
        let mut canonical: Vec<usize> = (0..n).collect();
        for node in &slice.nodes {
            let journal: Vec<usize> = (node.journal_ordinals.iter())
                .map(|ordinal| index.get(&ordinal.0).copied())
                .collect::<Option<_>>()?;
            if let [opener, second, later @ ..] = journal.as_slice() {
                if is_reset(*second) && !is_reset(*opener) {
                    if let Some(&next) = later.iter().find(|&&i| !is_reset(i)) {
                        canonical.retain(|i| i != opener);
                        let at = canonical.iter().position(|&i| i == next)?;
                        canonical.insert(at, *opener);
                    }
                }
            }
        }
        let floor = Allocator::CommandOrdinal.read(start);
        let mut stripped = slice.clone();
        let resets: Vec<u64> = (0..n)
            .filter(|&i| is_reset(i))
            .map(|i| entries[i].ordinal.0)
            .collect();
        for node in stripped.nodes.iter_mut() {
            let opener = node.journal_ordinals.first().copied();
            (node.journal_ordinals).retain(|o| Some(*o) == opener || !resets.contains(&o.0));
        }
        for i in (0..n).filter(|&i| is_reset(i)) {
            let entry = Arc::make_mut(stripped.entries.get_mut(i)?);
            let own = entry.ordinal.0;
            entry.operands(&mut |operand| {
                if let Operand::Id(Allocator::CommandOrdinal, value) = operand {
                    if *value >= floor {
                        *value = own;
                    }
                }
            });
        }
        let mut places = vec![Place::Rest(0); n];
        let mut offsets: BTreeMap<(Part, usize), usize> = BTreeMap::new();
        let mut rest = 0;
        for &i in &canonical {
            places[i] = match owned[i] {
                Some((part, j)) => {
                    let offset = offsets.entry((part, j)).or_insert(0);
                    *offset += 1;
                    Place::Member(part, j, *offset - 1)
                }
                None => {
                    rest += 1;
                    Place::Rest(rest - 1)
                }
            };
        }
        let canonical_slice = reordered(&stripped, &canonical, floor)?;
        let nodes = (canonical_slice.nodes.iter())
            .map(|node| {
                let at = node.journal_ordinals.first()?.0.checked_sub(floor)?;
                Some(places[*canonical.get(usize::try_from(at).ok()?)?])
            })
            .collect::<Option<_>>()?;
        let settles = (slice.settles.iter())
            .map(|settle| Some(places[*index.get(&settle.0.checked_sub(1)?)?]))
            .collect::<Option<_>>()?;
        let reduced: Vec<&ResolvedCommandJournalEntry> = (canonical.iter())
            .filter(|&&i| owned[i].is_none())
            .map(|&i| entries[i].as_ref())
            .collect();
        let laid: Vec<LaidCards> = (batches.iter())
            .map(|batch| {
                let cards = batch.queue.iter().map(|&j| occurrences[j].card).collect();
                (cards, batch.queue.clone())
            })
            .collect();
        let items = layout(&reduced, Lay::Batches(&laid))?;
        let mut measured: Vec<Item> = canonical.iter().map(|&i| places[i].item()).collect();
        measured.dedup();
        if measured != items {
            return None;
        }
        let laid = Self {
            members: Vec::new(),
            places: Places {
                entries: canonical.iter().map(|&i| places[i]).collect(),
                nodes,
                settles,
            },
            items,
            anchors: (0, 0),
            occurrences,
            batches,
        };
        Some((laid, canonical_slice, canonical))
    }

    /// CR 603.3b: the context occurrence `j`'s batch deferral carries for it, at its queue
    /// position in `slice`, the slice laid.
    fn element(&self, slice: &RepetitionSlice, j: usize) -> Option<PendingTriggerContext> {
        let batch = self.batches.get(self.occurrences.get(j)?.batch)?;
        let position = batch.queue.iter().position(|&o| o == j)?;
        let mut defer = (**slice.entries.get(batch.defer)?).clone();
        (batch_list(&mut defer)?.element(position))
            .downcast_ref::<PendingTriggerContext>()
            .cloned()
    }
}

/// `slice`'s entries in `order`, each command ordinal at or above `floor` renumbered to its
/// entry's position from `floor`, and its nodes in their openers' order, each taking the slice's
/// node ordinals in that order; `None` when one names no entry.
fn reordered(slice: &RepetitionSlice, order: &[usize], floor: u64) -> Option<RepetitionSlice> {
    let renamed: BTreeMap<u64, u64> = (order.iter().enumerate())
        .map(|(k, &i)| Some((slice.entries.get(i)?.ordinal.0, floor + k as u64)))
        .collect::<Option<_>>()?;
    let mut named = true;
    let mut moved = RepetitionSlice {
        entries: order.iter().map(|&i| slice.entries[i].clone()).collect(),
        nodes: slice.nodes.clone(),
        produced: slice.produced.clone(),
        spent: slice.spent.clone(),
        settles: im::Vector::new(),
    };
    moved.operands(&mut |operand| {
        if let Operand::Id(Allocator::CommandOrdinal, value) = operand {
            if *value >= floor {
                match renamed.get(value) {
                    Some(next) => *value = *next,
                    None => named = false,
                }
            }
        }
    });
    // A settle point names the ordinal after its entry's.
    for settle in &slice.settles {
        let next = match settle.0.checked_sub(1) {
            Some(entry) if entry >= floor => renamed.get(&entry)? + 1,
            _ => settle.0,
        };
        moved.settles.push_back(ResolvedCommandOrdinal(next));
    }
    // A node's ordinal is drawn when its opener is journaled.
    let mut ordinals: Vec<u64> = moved.nodes.iter().map(|node| node.ordinal.0).collect();
    ordinals.sort_unstable();
    let mut nodes: Vec<SettlementNode> = moved.nodes.iter().cloned().collect();
    nodes.sort_by_key(|node| node.journal_ordinals.first().map(|ordinal| ordinal.0));
    let renode: BTreeMap<u64, u64> = (nodes.iter().zip(ordinals))
        .map(|(node, ordinal)| (node.ordinal.0, ordinal))
        .collect();
    moved.nodes = nodes.into_iter().collect();
    moved.operands(&mut |operand| {
        if let Operand::Id(Allocator::NodeOrdinal, value) = operand {
            if let Some(next) = renode.get(value) {
                *value = *next;
            }
        }
    });
    named.then_some(moved)
}

/// The canonical order undone on a laid slice whose entries are at `places`: each reset laid
/// back after the opener of the node of the first prompt transition after it, joining that node
/// second, and referring to the opener again.
fn reopened(slice: &RepetitionSlice, places: &[Place]) -> Option<RepetitionSlice> {
    let floor = slice.entries.iter().map(|entry| entry.ordinal.0).min()?;
    let is_reset = |i: usize| matches!(places.get(i), Some(Place::Member(Part::Reset, ..)));
    let entry = |i: usize| &slice.entries[i];
    let mut order: Vec<usize> = (0..slice.entries.len()).collect();
    let mut joins = Vec::new();
    let mut at = 0;
    while at < order.len() {
        if is_reset(order[at]) {
            let next = (at + 1..order.len()).find(|&k| {
                !is_reset(order[k])
                    && matches!(
                        entry(order[k]).command,
                        Some(ResolvedRulesCommand::PromptTransition(_))
                    )
            })?;
            let RulesExecutionNodeRef::Proposal(opener) = entry(order[next]).node else {
                return None;
            };
            let from = order.iter().position(|&i| entry(i).ordinal == opener)?;
            joins.push((order[at], order[from]));
            if from > at {
                let opener = order.remove(from);
                order.insert(at, opener);
                at += 1;
            }
        }
        at += 1;
    }
    let mut laid = reordered(slice, &order, floor)?;
    let position: BTreeMap<usize, u64> = (order.iter().enumerate())
        .map(|(k, &i)| (i, floor + k as u64))
        .collect();
    for (reset, opener) in joins {
        let (reset, opener) = (position[&reset], position[&opener]);
        let entry = Arc::make_mut(laid.entries.get_mut(usize::try_from(reset - floor).ok()?)?);
        entry.operands(&mut |operand| {
            if let Operand::Id(Allocator::CommandOrdinal, value) = operand {
                if *value == reset {
                    *value = opener;
                }
            }
        });
        entry.ordinal = ResolvedCommandOrdinal(reset);
        let node = (laid.nodes.iter_mut())
            .find(|node| node.journal_ordinals.first().map(|o| o.0) == Some(opener))?;
        node.journal_ordinals
            .insert(1, ResolvedCommandOrdinal(reset));
    }
    let mut settles: Vec<ResolvedCommandOrdinal> = laid.settles.iter().copied().collect();
    settles.sort_unstable();
    laid.settles = settles.into_iter().collect();
    Some(laid)
}

/// The subjects whose readings the parts move by what they add: each balance, and each count
/// but a sequence's length, that a reading of `slices` reads.
fn read_subjects(slices: &[&RepetitionSlice]) -> Vec<ReadingSubject> {
    let mut subjects = Vec::new();
    for slice in slices {
        (*slice).clone().operands(&mut |operand| {
            if let Operand::Reading(
                subject @ (ReadingSubject::Balance(..) | ReadingSubject::Count(_)),
                _,
            ) = operand
            {
                if !matches!(subject, ReadingSubject::Count(Count::Length(_)))
                    && !subjects.contains(&subject)
                {
                    subjects.push(subject);
                }
            }
        });
    }
    subjects
}

fn read_subject(subject: &ReadingSubject, state: &GameState) -> i128 {
    match subject {
        ReadingSubject::Balance(balance, held) => balance.read(state, *held),
        ReadingSubject::Sequence(sequence) => Some(sequence.len(state) as i128),
        ReadingSubject::Count(count) => count.read(state),
        _ => None,
    }
    .unwrap_or(0)
}

/// A `LibraryOrder` delta's templates: the second measured slice's remainder, which every
/// repetition is moved from; each kind's; and the collection's, with its batch there. With the
/// remainder's positional side and the strides of the remainder, of a batch and of each kind's
/// occurrence (CR 603.2c + CR 732.1b).
#[derive(Debug, Clone)]
struct LibraryOrder {
    remainder: Template,
    kinds: Vec<KindTemplate>,
    collection: (Template, usize),
    side: TemplateSide,
    rates: OccurrenceRates,
    holder: PlayerId,
}

/// An occurrence kind's template: its first measured occurrence's parts, that occurrence and its
/// card there, and the element its batch's collection carries for it.
#[derive(Debug, Clone)]
struct KindTemplate {
    kind: OccurrenceKind,
    template: Template,
    owner: usize,
    card: ObjectId,
    element: PendingTriggerContext,
}

impl KindTemplate {
    /// Binds `record`, cut from this template, to `card`, whose move out of its library
    /// `remainder` holds.
    fn bind(
        &self,
        record: &mut impl AdvanceOperands,
        card: ObjectId,
        remainder: &RepetitionSlice,
    ) -> Option<()> {
        // CR 603.2: the trigger event is the destination's own move of its card.
        let moving = remainder
            .entries
            .iter()
            .find_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::ZoneChange(change))
                    if change.from == Zone::Library && change.object.object_id == card =>
                {
                    Some(change.zone_change_record.clone())
                }
                _ => None,
            })?;
        record.operands(&mut |operand| match operand {
            Operand::Object(id, _) if *id == self.card => *id = card,
            Operand::CardSnapshotEnd(snapshot) if snapshot.object_id == card => {
                *snapshot = moving.clone();
            }
            _ => {}
        });
        Some(())
    }
}

/// Δ_r = R + b_r·C + Σ_k n_{r,k}·M_k per allocator, and the serial's constant steps.
#[derive(Debug, Clone)]
struct OccurrenceRates {
    remainder: BTreeMap<Allocator, i128>,
    collection: BTreeMap<Allocator, i128>,
    kinds: Vec<BTreeMap<Allocator, i128>>,
    serial: u64,
}

impl OccurrenceRates {
    fn strides(&self, batches: usize, kinds: impl IntoIterator<Item = usize>) -> Option<Strides> {
        let mut numeric = self.remainder.clone();
        let mut add = |rates: &BTreeMap<Allocator, i128>, times: i128| {
            for (allocator, rate) in rates {
                *numeric.entry(*allocator).or_insert(0) += times * rate;
            }
        };
        add(&self.collection, batches as i128);
        for kind in kinds {
            add(self.kinds.get(kind)?, 1);
        }
        Some(Strides {
            numeric: numeric
                .into_iter()
                .map(|(allocator, stride)| Some((allocator, u64::try_from(stride).ok()?)))
                .collect::<Option<_>>()?,
            interaction_serial: self.serial,
        })
    }
}

impl LibraryOrder {
    fn template(&self, kind: &OccurrenceKind) -> Option<usize> {
        self.kinds
            .iter()
            .position(|template| template.kind == *kind)
    }

    /// Each occurrence's kind, of the slice `laid` lays.
    fn kinds_of(&self, laid: &Laid) -> Option<Vec<usize>> {
        (laid.occurrences.iter())
            .map(|occurrence| self.template(&occurrence.kind))
            .collect()
    }

    /// `reduce`'s inverse: `rest`'s records moved to `destination`, with a batch
    /// laid for each collection of `walk`'s occurrences there and its occurrences laid by the
    /// layout, each part its kind's or the collection's template moved by the operand rule and
    /// bound to its card; and the strides the repetition moves the marks by.
    fn expand(
        &self,
        rest: &Template,
        walk: &PositionalWalk,
        destination: &Destination<'_>,
    ) -> Option<(RepetitionSlice, Strides)> {
        let frame = destination.start;
        let side = TemplateSide::from_parts(&rest.records, &rest.start);
        let (successors, ..) = resolve_positions(&side.cards, &side.prefix, frame).ok()?;
        let entries = entries_of(&rest.records);
        let command = |r: usize| entries[r].command.as_ref();
        // CR 603.3b: a mill's moved cards fire one collection; its contexts queue by the
        // collection's placement key, ties in the mill's card order.
        let mut occurrences: Vec<(usize, usize, usize, ObjectId, ObjectId)> = Vec::new();
        for occurrence in &walk.occurrences {
            let (card, _) = successors
                .iter()
                .find(|(_, next)| next.id == occurrence.card)?;
            let moved = (0..entries.len()).find(|&r| {
                matches!(command(r), Some(ResolvedRulesCommand::ZoneChange(change))
                    if change.from == Zone::Library && change.object.object_id == card.id)
            })?;
            let consume = (moved..entries.len()).find(|&r| {
                matches!(command(r), Some(ResolvedRulesCommand::TriggerCollection(collection))
                    if matches!(collection.collection, ResolvedTriggerCollection::ConsumeBeforePriority { .. }))
            })?;
            let kind = self.template(&occurrence.kind)?;
            occurrences.push((consume, moved, kind, card.id, occurrence.card));
        }
        occurrences.sort_by_key(|&(consume, moved, ..)| (consume, moved));
        let mut batches: Vec<(usize, LaidCards)> = Vec::new();
        for (j, &(consume, _, _, card, _)) in occurrences.iter().enumerate() {
            match batches.iter_mut().find(|(at, _)| *at == consume) {
                Some((_, (cards, queue))) => {
                    cards.push(card);
                    queue.push(j);
                }
                None => batches.push((consume, (vec![card], vec![j]))),
            }
        }
        for (_, (_, queue)) in &mut batches {
            let element = |j: usize| &self.kinds[occurrences[j].2].element;
            queue.sort_by_key(|&j| Inserter::collected_key(frame, element(j)));
        }
        let laid: Vec<LaidCards> = batches.into_iter().map(|(_, batch)| batch).collect();
        let items = layout(&entries, Lay::Batches(&laid))?;
        let kinds: Vec<usize> = occurrences.iter().map(|occurrence| occurrence.2).collect();
        let rest_kinds = self.kinds_of(&rest.laid)?;
        let rest_sums =
            LaidSums::sides(&rest.law, [&rest.laid.items, &items], [&rest_kinds, &kinds]);
        let mover = Mover {
            law: &rest.law,
            sums: &rest_sums,
            owner: None,
            renamed: None,
            cards: &[],
            units: &[],
            destination,
        };
        let remainder = rest.moved(&rest.records, &rest.places, &mover)?;
        let occurring: BTreeSet<usize> = kinds.iter().copied().collect();
        let kind_sums = (occurring.into_iter())
            .map(|kind| {
                let template = &self.kinds[kind].template;
                let template_kinds = self.kinds_of(&template.laid)?;
                let items = [&template.laid.items[..], &items];
                let sums = LaidSums::sides(&template.law, items, [&template_kinds, &kinds]);
                Some((kind, sums))
            })
            .collect::<Option<BTreeMap<_, _>>>()?;
        let mut parts = Vec::new();
        for (j, &(_, _, kind, _, card)) in occurrences.iter().enumerate() {
            let template = &self.kinds[kind];
            let mover = Mover {
                law: &template.template.law,
                sums: kind_sums.get(&kind)?,
                owner: Some((false, template.owner, j)),
                renamed: None,
                cards: &[(template.card, card)],
                units: &[],
                destination,
            };
            let (mut moved, places) = template.template.part(&mover)?;
            template.bind(&mut moved, card, &remainder)?;
            parts.push((moved, places));
        }
        let (collection, batch) = &self.collection;
        let collection_kinds = self.kinds_of(&collection.laid)?;
        let collection_sums = LaidSums::sides(
            &collection.law,
            [&collection.laid.items, &items],
            [&collection_kinds, &kinds],
        );
        for b in 0..laid.len() {
            let mover = Mover {
                law: &collection.law,
                sums: &collection_sums,
                owner: Some((true, *batch, b)),
                renamed: None,
                cards: &[],
                units: &[],
                destination,
            };
            parts.push(collection.part(&mover)?);
        }
        let mut elements = Vec::new();
        for (_, queue) in &laid {
            let mut batch = Vec::new();
            for &j in queue {
                let (_, _, kind, _, card) = occurrences[j];
                let template = &self.kinds[kind];
                let mut element = template.element.clone();
                template.bind(&mut element, card, &remainder)?;
                batch.push(element);
            }
            elements.push(batch);
        }
        let inserter = Inserter {
            frame,
            members: Vec::new(),
            pushes: BTreeMap::new(),
            queued: BTreeMap::new(),
            answered: Vec::new(),
            prompt: None,
            batches: elements,
        };
        let (slice, places) = Template::lay(&remainder, &parts, &rest_sums[1].at, inserter)?;
        Some((
            reopened(&slice, &places)?,
            self.rates.strides(laid.len(), kinds)?,
        ))
    }
}

/// Certifies `frames` as a library-order pair (CR 603.2c + CR 732.1b) from each measured
/// repetition's walk. Each slice is laid by its occurrences; slice 1's remainder moved onto `s1`
/// is slice 2's, offered values taken; both give one remainder stride R; and each slice is its
/// remainder expanded over its own occurrences, and re-applied from its start with the law's
/// strides reaches its end.
fn certify_library_order(
    frames: [&GameState; 3],
    walks: [PositionalWalk; 2],
    holder: PlayerId,
) -> Option<CertifiedDelta> {
    use strum::IntoEnumIterator;
    let [s0, s1, s2] = frames;
    if !frames.into_iter().all(offers_nothing) {
        return None;
    }
    let slices = [slice_between(s0, s1)?, slice_between(s1, s2)?];
    let laid: Vec<(Laid, RepetitionSlice, Vec<usize>)> = (0..2)
        .map(|m| Laid::of_occurrences(&slices[m], frames[m], &walks[m]))
        .collect::<Option<_>>()?;
    let subjects = read_subjects(&[&laid[0].1, &laid[1].1]);
    let measured: Vec<_> = (laid.iter().enumerate())
        .map(|(m, (at, canonical, order))| {
            drawn_and_added(
                frames[m], &slices[m], canonical, order, &at.places, &subjects,
            )
        })
        .collect::<Option<_>>()?;
    // A kind's template is its first occurrence; the collection's, the first batch.
    let mut kinds: Vec<(OccurrenceKind, usize, usize)> = Vec::new();
    for (m, (at, ..)) in laid.iter().enumerate() {
        for (j, occurrence) in at.occurrences.iter().enumerate() {
            if !kinds.iter().any(|(kind, ..)| *kind == occurrence.kind) {
                kinds.push((occurrence.kind.clone(), m, j));
            }
        }
    }
    let collection = laid.iter().position(|(at, ..)| !at.batches.is_empty())?;
    // A kind's parts add what its template's do; a batch's, what the collection's do.
    let mut parts = Additions::new();
    for (k, (_, m, j)) in kinds.iter().enumerate() {
        for (&(item, key), &by) in &measured[*m].1 {
            if let Item::Member(part, owner) = item {
                if !part.batch() && owner == *j {
                    parts.insert((Item::Member(part, k), key), by);
                }
            }
        }
    }
    for (&(item, key), &by) in &measured[collection].1 {
        if matches!(item, Item::Member(part, 0) if part.batch()) {
            parts.insert((item, key), by);
        }
    }
    // An allocator no record names draws only inside a firing, so its rate is the firing's.
    let named: BTreeSet<Allocator> = (measured.iter())
        .flat_map(|(drawn, _)| drawn.keys())
        .filter_map(|(key, _)| match key {
            SeqKey::Alloc(allocator) => Some(*allocator),
            SeqKey::Len(_) | SeqKey::Read(_) => None,
        })
        .collect();
    let rate = |item: Item, allocator: Allocator| level(&parts, (item, SeqKey::Alloc(allocator)));
    let mut kind_rates = Vec::new();
    for (k, (kind, m, _)) in kinds.iter().enumerate() {
        let start = frames[*m];
        let source = start.objects.get(&kind.source)?;
        let def = active_trigger_definitions(start, source)
            .find(|active| active.definition_ref == kind.definition)?
            .definition;
        let fired = crate::analysis::resource::performed_firing(start, source, def)?;
        let rates: BTreeMap<Allocator, i128> = Allocator::iter()
            .map(|allocator| {
                let by = match named.contains(&allocator) {
                    true => [Part::Push, Part::Opening, Part::Block, Part::Reset]
                        .into_iter()
                        .map(|part| rate(Item::Member(part, k), allocator))
                        .sum(),
                    false => i128::from(allocator.read(&fired)) - i128::from(allocator.read(start)),
                };
                (allocator, by)
            })
            .collect();
        kind_rates.push(rates);
    }
    let collection_rates: BTreeMap<Allocator, i128> = Allocator::iter()
        .map(|allocator| {
            let by = [Part::Defer, Part::Withdraw]
                .into_iter()
                .map(|part| rate(Item::Member(part, 0), allocator))
                .sum();
            (allocator, by)
        })
        .collect();
    let kinds_in = |at: &Laid| -> Option<Vec<usize>> {
        (at.occurrences.iter())
            .map(|occurrence| kinds.iter().position(|(kind, ..)| *kind == occurrence.kind))
            .collect()
    };
    let kinds_at = [kinds_in(&laid[0].0)?, kinds_in(&laid[1].0)?];
    let remainder = |m: usize| -> BTreeMap<Allocator, i128> {
        let batches = laid[m].0.batches.len() as i128;
        Allocator::iter()
            .map(|allocator| {
                let mut by = i128::from(allocator.read(frames[m + 1]))
                    - i128::from(allocator.read(frames[m]))
                    - batches * collection_rates[&allocator];
                for &kind in &kinds_at[m] {
                    by -= kind_rates[kind][&allocator];
                }
                (allocator, by)
            })
            .collect()
    };
    let rates = remainder(0);
    let steps = |[a, b]: [&GameState; 2]| {
        serial_steps(&a.next_interaction_serial, &b.next_interaction_serial)
    };
    let serial = steps([s0, s1])?;
    if remainder(1) != rates || steps([s1, s2])? != serial {
        return None;
    }
    // Each slice's law: its own remainder's additions beside the templates'; the repetition
    // before slice 2's carried slice 1's draws, the one before slice 1's the remainder stride R.
    let starts = [levels(s0), levels(s1)];
    let laws: Vec<Law> = (0..2)
        .map(|m| {
            let (drawn, added) = &measured[m];
            let mut all = parts.clone();
            all.extend((added.iter()).filter(|((item, _), _)| matches!(item, Item::Rest(_))));
            let start = levels(frames[m]);
            let carried = (start.keys())
                .map(|&key| {
                    let back = level(&starts[1], key) - level(&starts[0], key);
                    let back = match (m, key) {
                        (0, SeqKey::Alloc(allocator)) => rates[&allocator],
                        // A sequence the repetition before `s0` grew by no more than it holds.
                        (0, _) => back.clamp(0, level(&starts[0], key)),
                        _ => back,
                    };
                    (key, back)
                })
                .collect();
            Law {
                start,
                added: all,
                carried,
                drawn: drawn.clone(),
                fit: BTreeMap::new(),
                serial: (0, 0),
                subjects: subjects.clone(),
            }
        })
        .collect();
    let template = |m: usize, keep: &dyn Fn(&Place) -> bool, records: Option<RepetitionSlice>| {
        let (at, canonical, _) = &laid[m];
        let records = records.unwrap_or_else(|| at.places.pick(canonical, keep));
        let footprint = Footprint::of(frames[m], m as u32);
        Template::of_part(
            laws[m].clone(),
            at.clone(),
            records,
            at.places.only(keep),
            frames[m],
            footprint,
        )
    };
    let rest = |place: &Place| matches!(place, Place::Rest(_));
    let rests = [
        template(0, &rest, Some(reduce(&laid[0].1, &laid[0].0)?))?,
        template(1, &rest, Some(reduce(&laid[1].1, &laid[1].0)?))?,
    ];
    // Slice 1's remainder moved onto `s1` is slice 2's.
    let destination = Destination {
        start: s1,
        footprints: [Footprint::of(s0, 0), Footprint::of(s1, 1)],
    };
    let sums = LaidSums::sides(
        &rests[0].law,
        [&laid[0].0.items, &laid[1].0.items],
        [&kinds_at[0], &kinds_at[1]],
    );
    let mover = Mover {
        law: &rests[0].law,
        sums: &sums,
        owner: None,
        renamed: None,
        cards: &[],
        units: &[],
        destination: &destination,
    };
    let mut moved = rests[0].moved(&rests[0].records, &rests[0].places, &mover)?;
    if !take_offered(&mut moved, &rests[1].records) || !position_eq(&moved, &rests[1].records) {
        return None;
    }
    let mut templates = Vec::new();
    for (kind, m, j) in &kinds {
        let (at, ..) = &laid[*m];
        let own = |place: &Place| matches!(place, Place::Member(part, owner, _) if !part.batch() && owner == j);
        templates.push(KindTemplate {
            kind: kind.clone(),
            template: template(*m, &own, None)?,
            owner: *j,
            card: at.occurrences.get(*j)?.card,
            element: at.element(&slices[*m], *j)?,
        });
    }
    let batch = |place: &Place| matches!(place, Place::Member(part, 0, _) if part.batch());
    let [first, second] = rests;
    let law = LibraryOrder {
        side: TemplateSide::from_parts(&second.records, s1),
        remainder: second,
        kinds: templates,
        collection: (template(collection, &batch, None)?, 0),
        rates: OccurrenceRates {
            remainder: rates,
            collection: collection_rates,
            kinds: kind_rates,
            serial,
        },
        holder,
    };
    // Each slice is its remainder expanded, and re-applied with the law's strides reaches its
    // end. Its losses are walked repetition by repetition at the breakpoints, so no segment is
    // measured.
    let mut strides = None;
    for (m, rest) in [&first, &law.remainder].into_iter().enumerate() {
        let (start, end) = (frames[m], frames[m + 1]);
        let destination = Destination {
            start,
            footprints: [rest.stepped.clone(), Footprint::of(start, m as u32)],
        };
        let (expanded, advanced) = law.expand(rest, &walks[m], &destination)?;
        if !position_eq(&expanded, &slices[m]) {
            return None;
        }
        let mut applied = start.clone();
        crate::game::period_batch::apply_slice(&mut applied, &expanded).ok()?;
        Marks::of(start).restore_advanced(&advanced, &mut applied)?;
        if !repetition_states_equal(&applied, end) {
            return None;
        }
        strides = Some(advanced);
    }
    let later = ResourceVector::period(s1, s2);
    let still = ResourceVector::delta(&later, &later);
    Some(CertifiedDelta {
        start: Marks::of(s2),
        start_lengths: JournalLengths::of(&s2.resolved_rules_journal),
        settles: settles(frames, &slices[1], &strides?),
        // A tallied repetition's rate is its own occurrences'; none rises from one to the next.
        budget: (later, still),
        stride: Stride::Occurrences(OccurrenceDelta {
            remainder: law.remainder.records.clone(),
            predecessor: Footprint::of(s1, 1),
            law: OccurrenceLaw::LibraryOrder(law),
        }),
    })
}

impl OccurrenceDelta {
    /// Whether the repetition from `frame` must be performed for what its walk tallies: its walk
    /// ends there, or names an occurrence whose kind the law has no template for.
    fn untallied(&self, frame: &GameState) -> bool {
        match &self.law {
            OccurrenceLaw::SelfMultiplying { .. } => false,
            OccurrenceLaw::LibraryOrder(law) => {
                let walk = positional_crossing(&law.side.cards, frame, 1, Crossings::Every);
                walk.end.is_some()
                    || (walk.occurrences.iter())
                        .any(|occurrence| law.template(&occurrence.kind).is_none())
            }
        }
    }
}

/// CR 603.2c + CR 732.1b: whether the repetition from `state` tallies an occurrence `delta` has
/// no template for; the next measured window opens on that repetition, so it is measured there.
pub(crate) fn opens_window(delta: &CertifiedDelta, state: &GameState) -> bool {
    let (cards, law) = match &delta.stride {
        Stride::Steady { positional, .. } => (&positional[..], None),
        Stride::Occurrences(OccurrenceDelta {
            law: OccurrenceLaw::LibraryOrder(law),
            ..
        }) => (&law.side.cards[..], Some(law)),
        Stride::Grouped(_) | Stride::Occurrences(_) => return false,
    };
    let walk = positional_crossing(cards, state, 1, Crossings::Every);
    walk.end.is_none()
        && (walk.occurrences.iter()).any(|o| law.is_none_or(|law| law.template(&o.kind).is_none()))
}

/// The walk of the repetition from `start` to `end`, horizon 1: its end, and its occurrences'
/// count.
#[cfg(feature = "test-support")]
pub fn repetition_walk_for_tests(
    start: &GameState,
    end: &GameState,
) -> Option<(Option<u32>, usize)> {
    let walk = measured_walk(start, &slice_between(start, end)?);
    Some((walk.end, walk.occurrences.len()))
}

/// P1's placement mutants: a test swaps the layout authority for one of them.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Authority,
    /// Members as one block directly after member 1's element.
    AfterMemberOne,
    /// Each member's element at its id's rank among the list's elements.
    AscendingId,
    /// Queue rows by the collection key alone, the order answer unread.
    CollectionKeyOnly,
    BattlefieldById,
}

#[cfg(feature = "test-support")]
thread_local! {
    static PLACEMENT: std::cell::Cell<Placement> = const { std::cell::Cell::new(Placement::Authority) };
}

/// Sets this thread's placement rule.
#[cfg(feature = "test-support")]
pub fn layout_for_tests(placement: Placement) {
    PLACEMENT.with(|cell| cell.set(placement));
}

/// What `Inserter::list` did on declared lists since the last read: the element walks it made,
/// the elements it sized (elements on entry plus members inserted), and the members inserted.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InsertTally {
    pub walks: u64,
    pub sized: u64,
    pub inserted: u64,
}

#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Default)]
struct InsertTallyCell {
    counting: bool,
    counts: InsertTally,
}

#[cfg(feature = "test-support")]
thread_local! {
    static INSERT_TALLY: std::cell::Cell<InsertTallyCell> = const {
        std::cell::Cell::new(InsertTallyCell {
            counting: false,
            counts: InsertTally {
                walks: 0,
                sized: 0,
                inserted: 0,
            },
        })
    };
}

#[cfg(feature = "test-support")]
fn tally_open() {
    INSERT_TALLY.with(|cell| {
        let mut tally = cell.get();
        tally.counting = true;
        cell.set(tally);
    });
}

/// Closes one declared list's tally: `entering` elements sized, plus each one inserted.
#[cfg(feature = "test-support")]
fn tally_close(entering: usize, leaving: usize) {
    INSERT_TALLY.with(|cell| {
        let mut tally = cell.get();
        tally.counting = false;
        tally.counts.sized += leaving as u64;
        tally.counts.inserted += leaving.saturating_sub(entering) as u64;
        cell.set(tally);
    });
}

/// This thread's [`InsertTally`] since the last read, reset.
#[cfg(feature = "test-support")]
pub fn insert_tally_for_tests() -> InsertTally {
    INSERT_TALLY.with(|cell| cell.replace(InsertTallyCell::default()).counts)
}

#[cfg(feature = "test-support")]
fn mutant_key(order: ListOrder, ids: &[ObjectId]) -> Option<ListKey> {
    let id = ids.first()?.0;
    match (PLACEMENT.with(std::cell::Cell::get), order) {
        (Placement::BattlefieldById, ListOrder::Battlefield) => Some(ListKey::At(0, id)),
        _ => None,
    }
}

#[cfg(not(feature = "test-support"))]
fn mutant_key(_: ListOrder, _: &[ObjectId]) -> Option<ListKey> {
    None
}

#[cfg(feature = "test-support")]
fn mutant_ignores_answer() -> bool {
    PLACEMENT.with(std::cell::Cell::get) == Placement::CollectionKeyOnly
}

#[cfg(not(feature = "test-support"))]
fn mutant_ignores_answer() -> bool {
    false
}

#[cfg(feature = "test-support")]
fn mutant_place(list: &mut dyn ListEdit, base: usize, member: usize) -> Option<usize> {
    let last = list.element_count() - 1;
    match PLACEMENT.with(std::cell::Cell::get) {
        Placement::AfterMemberOne => Some(base + member),
        Placement::AscendingId => {
            let id = own_objects(list, last).first().copied();
            Some(
                (0..last)
                    .filter(|&at| own_objects(list, at).first().copied() < id)
                    .count(),
            )
        }
        _ => None,
    }
}

#[cfg(not(feature = "test-support"))]
fn mutant_place(_: &mut dyn ListEdit, _: usize, _: usize) -> Option<usize> {
    None
}

/// Condition 2's residual over `frames`: the fields where the first repetition advanced and
/// applied to `frames[1]` differs from `frames[2]`; `None` when the repetitions do not measure or
/// the application refuses.
#[cfg(feature = "test-support")]
pub fn condition_two_residual_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
) -> Option<Vec<RepetitionField>> {
    let measured = Measured::of(frames, &normalize, holder, Predictions::Enabled, |_| {})?;
    let applied = measured.reapplied(frames[1], |_| {})?;
    Some(repetition_state_diff(&applied, frames[2]))
}

/// Which of two measured repetitions a stated condition read changed its answer across.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredRepetition {
    First,
    Second,
}

/// CR 608.2c + CR 603.4: the comparisons `entry` reads — its ability's and its trigger's
/// intervening-if — bound on `state`.
pub(crate) fn stack_entry_comparators(
    entry: &StackEntry,
    state: &GameState,
) -> Vec<FunctioningComparator> {
    let Some(ability) = entry.ability() else {
        return Vec::new();
    };
    let mut reads = Vec::new();
    if let StackEntryKind::TriggeredAbility {
        condition: Some(condition),
        ..
    } = &entry.kind
    {
        crate::game::ability_scan::trigger_condition_comparators(condition, &mut reads);
    }
    crate::game::ability_scan::resolved_ability_comparators(ability, &mut reads);
    bound_comparators(state, ability.source_id, ability.controller, reads)
}

/// The comparisons the abilities `slice` pushes read, bound on `state`.
fn pushed_comparators(slice: &RepetitionSlice, state: &GameState) -> Vec<FunctioningComparator> {
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => Some(&push.entry),
            _ => None,
        })
        .flat_map(|entry| stack_entry_comparators(entry, state))
        .collect()
}

/// CR 732.1b: the measured repetition across whose start and end frames some stated condition
/// read changes its answer — the functioning ones at each frame and those of each ability the
/// repetitions pushed; a read unresolvable at either frame of a pair is skipped.
pub fn two_frame(frames: [&GameState; 3]) -> Option<MeasuredRepetition> {
    let [s0, s1, s2] = frames;
    let mut reads: Vec<FunctioningComparator> = Vec::new();
    let pushed = [slice_between(s0, s1), slice_between(s1, s2)];
    for frame in frames {
        let found = functioning_comparators(frame).into_iter().chain(
            pushed
                .iter()
                .flatten()
                .flat_map(|slice| pushed_comparators(slice, frame)),
        );
        for record in found {
            if !reads.contains(&record) {
                reads.push(record);
            }
        }
    }
    let answers = |frame: &GameState| -> Vec<Option<bool>> {
        reads
            .iter()
            .map(|record| {
                let crate::game::ability_scan::ComparatorRead::Stated(read) = &record.read else {
                    return None;
                };
                record
                    .sides(frame)
                    .map(|(lhs, rhs)| read.comparator.evaluate(lhs, rhs))
            })
            .collect()
    };
    let changes = |a: &[Option<bool>], b: &[Option<bool>]| {
        a.iter()
            .zip(b)
            .any(|pair| matches!(pair, (Some(x), Some(y)) if x != y))
    };
    let [a0, a1, a2] = [s0, s1, s2].map(answers);
    if changes(&a0, &a1) {
        Some(MeasuredRepetition::First)
    } else if changes(&a1, &a2) {
        Some(MeasuredRepetition::Second)
    } else {
        None
    }
}

/// CR 118.3: a count a repetition spends from, which cannot go below zero.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pool {
    /// CR 122.1: the object's counters of one kind.
    Counters(ObjectId, CounterType),
    /// CR 122.1: the player's energy counters.
    Energy(PlayerId),
    PlayerCounter(PlayerId, PlayerCounterKind),
}

/// What one watch reads a signed margin of.
#[derive(Debug, Clone, PartialEq)]
enum WatchKey {
    /// A functioning condition's stated comparison: `lhs − rhs`.
    Condition(FunctioningComparator),
    /// CR 704.5f / CR 704.5g / CR 704.5i / CR 704.5v: how far a permanent is from the
    /// state-based action that would put it into its owner's graveyard.
    Survival(ObjectId),
    Pool(Pool),
}

/// One margin a segment samples, and the comparison its answer is.
#[derive(Debug, Clone, PartialEq)]
struct Watch {
    key: WatchKey,
    comparator: Comparator,
}

impl Watch {
    /// A condition is answered by its stated comparator, a survival above zero, a pool at or
    /// above it; `None` for an unstated condition, whose margin is unknown.
    fn of(key: WatchKey) -> Option<Self> {
        let comparator = match &key {
            WatchKey::Condition(record) => match &record.read {
                crate::game::ability_scan::ComparatorRead::Stated(read) => read.comparator,
                crate::game::ability_scan::ComparatorRead::Unstated => return None,
            },
            WatchKey::Survival(_) => Comparator::GT,
            WatchKey::Pool(_) => Comparator::GE,
        };
        Some(Watch { key, comparator })
    }

    /// The comparator's answer on `state`; `None` when the margin cannot be read there.
    fn answer(&self, state: &GameState) -> Option<bool> {
        let margin = self.margin(state)?;
        let margin = i32::try_from(margin.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).ok()?;
        Some(self.comparator.evaluate(margin, 0))
    }

    /// The margin on `state`; `None` when it cannot be read there.
    fn margin(&self, state: &GameState) -> Option<i64> {
        match &self.key {
            WatchKey::Condition(record) => record
                .sides(state)
                .map(|(lhs, rhs)| i64::from(lhs) - i64::from(rhs)),
            WatchKey::Survival(id) => survival_margin(state, *id),
            WatchKey::Pool(Pool::Counters(id, kind)) => state.objects.get(id).map(|obj| {
                i64::from(
                    obj.counters(Reader::Outside)
                        .get(kind)
                        .copied()
                        .unwrap_or(0),
                )
            }),
            WatchKey::Pool(Pool::Energy(player)) => state
                .players
                .iter()
                .find(|p| p.id == *player)
                .map(|p| i64::from(p.energy)),
            WatchKey::Pool(Pool::PlayerCounter(player, kind)) => state
                .players
                .iter()
                .find(|p| p.id == *player)
                .map(|p| i64::from(p.player_counter(kind))),
        }
    }
}

/// CR 704.5f + CR 704.5g + CR 702.12b / CR 704.5i / CR 704.5v: a battlefield creature's
/// toughness, and unless it has indestructible its lethal-damage threshold (at least 1) less its
/// damage, a planeswalker's loyalty, a battle's defense, the least that applies; `None` for any
/// other object.
fn survival_margin(state: &GameState, id: ObjectId) -> Option<i64> {
    use crate::types::card_type::CoreType;
    let obj = state.objects.get(&id)?;
    if obj.zone != Zone::Battlefield {
        return None;
    }
    let is = |kind: CoreType| obj.card_types.core_types.contains(&kind);
    [
        is(CoreType::Creature)
            .then_some(obj.toughness(Reader::Outside))
            .flatten()
            .map(|t| {
                // CR 704.5g + CR 702.12b: lethal damage by its authority's threshold (power under Zilortha), at least 1 marked; indestructible ignores it.
                let t = i64::from(t);
                if obj.has_keyword(&Keyword::Indestructible) {
                    t
                } else {
                    let lethal = lethal_damage::lethal_damage_threshold(state, obj).max(1);
                    t.min(i64::from(lethal) - i64::from(obj.damage_marked(Reader::Outside)))
                }
            }),
        is(CoreType::Planeswalker)
            .then_some(obj.loyalty(Reader::Outside))
            .flatten()
            .map(i64::from),
        is(CoreType::Battle)
            .then_some(obj.defense(Reader::Outside))
            .flatten()
            .map(i64::from),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// CR 704.5f + CR 704.5g / CR 704.5i / CR 704.5v + CR 732.1b: the measured repetition across
/// which a permanent's survival margin stops being positive or the permanent leaves the
/// battlefield; a departure by another route is named too, and the named repetition is one
/// already performed.
pub(crate) fn survival_crossing(frames: [&GameState; 3]) -> Option<MeasuredRepetition> {
    let crosses = |start: &GameState, end: &GameState| {
        start.battlefield.iter().any(|id| {
            survival_margin(start, *id).is_some_and(|margin| margin > 0)
                && survival_margin(end, *id).is_none_or(|margin| margin <= 0)
        })
    };
    let [s0, s1, s2] = frames;
    if crosses(s0, s1) {
        Some(MeasuredRepetition::First)
    } else if crosses(s1, s2) {
        Some(MeasuredRepetition::Second)
    } else {
        None
    }
}

/// CR 704.5f + CR 704.5g / CR 704.5i / CR 704.5v: whether a permanent on `end`'s battlefield whose
/// survival margin was positive on `start` has none left on `end`. A permanent the repetition
/// moved away is its own command's change, not a lapse.
fn survival_lapse(start: &GameState, end: &GameState) -> bool {
    end.battlefield.iter().any(|id| {
        survival_margin(start, *id).is_some_and(|margin| margin > 0)
            && survival_margin(end, *id).is_some_and(|margin| margin <= 0)
    })
}

/// What one recorded command contributes to a segment's end.
#[derive(Debug, Clone, PartialEq)]
enum CommandKind {
    /// The loss arm, the positional arm, or nothing reads it.
    Other,
    /// The repetition moved a card into a library, shuffled one (CR 701.24a), or removed a player
    /// (CR 800.4a): its order or its seats are not the next repetition's.
    Breakpoint,
    /// CR 613.1: a continuous effect may change any permanent's toughness.
    EveryPermanent,
    Watches(Vec<WatchKey>),
}

/// The kind of `command`.
fn command_kind(command: &ResolvedRulesCommand) -> CommandKind {
    use ResolvedRulesCommand as C;
    match command {
        // CR 118.3: an object counter removed is spent; an object's counters move its survival.
        C::ObjectCounter(counter) => {
            let object = counter.object.object_id;
            let mut keys = vec![WatchKey::Survival(object)];
            if let ResolvedObjectCounterEdit::Remove { .. } = counter.edit {
                keys.push(WatchKey::Pool(Pool::Counters(
                    object,
                    counter.counter_type.clone(),
                )));
            }
            CommandKind::Watches(keys)
        }
        C::PlayerEdit(edit) => match &edit.edit {
            // CR 704.5a / CR 704.5c: the loss arm's.
            ResolvedPlayerEdit::Life { .. }
            | ResolvedPlayerEdit::Counter {
                kind: PlayerCounterKind::Poison,
                ..
            } => CommandKind::Other,
            ResolvedPlayerEdit::Energy { delta } if *delta < 0 => {
                CommandKind::Watches(vec![WatchKey::Pool(Pool::Energy(edit.player))])
            }
            ResolvedPlayerEdit::Energy { .. } => CommandKind::Other,
            ResolvedPlayerEdit::Counter { kind, .. } => CommandKind::Watches(vec![WatchKey::Pool(
                Pool::PlayerCounter(edit.player, *kind),
            )]),
            ResolvedPlayerEdit::Speed { .. } => CommandKind::Other,
        },
        // CR 701.24a: a library the repetition reordered or randomized.
        C::ZoneChange(zone_change) if zone_change.to == Zone::Library => CommandKind::Breakpoint,
        C::LibraryShuffle(_) | C::LibraryArrangement(_) => CommandKind::Breakpoint,
        // CR 705.1 + CR 706.2: a receipt is the random operand, which only a grouped re-base moves.
        C::RandomDraw(_) => CommandKind::Other,
        C::PlayerLeave(_) => CommandKind::Breakpoint,
        C::ContinuousEffect(_) => CommandKind::EveryPermanent,
        // A move out of a library is the positional arm's; any other moves no watched count.
        C::ZoneChange(_) => CommandKind::Other,
        // Only pips the repetition minted certify, so spending them never runs short.
        C::ManaInsert(_) | C::ManaSpend(_) => CommandKind::Other,
        // Object edits, attachments, control, provenance, ceasing, tokens, information and pool
        // losses change no count a watch reads, except marked damage, which a survival margin
        // reads through the named-object watch; a toughness or power they move through layers is
        // read at s₂.
        C::ObjectEdit(_)
        | C::ObjectTransform(_)
        | C::Attachment(_)
        | C::ControllerOverride(_)
        | C::ObjectProvenance(_)
        | C::ManaPoolEdit(_)
        | C::ObjectCease(_)
        | C::TokenCreation(_)
        | C::CopyCreation(_)
        | C::Information(_) => CommandKind::Other,
        // Bookkeeping of the stack, triggers, frames and ledgers, which condition 1 holds equal.
        C::DelayedTriggerInstall(_)
        | C::CombatMembership(_)
        | C::LedgerEdit(_)
        | C::FrameTransition(_)
        | C::PromptTransition(_)
        | C::TriggerCollection(_)
        | C::StackPush(_)
        | C::StackEntryFinalize(_)
        | C::UncommittedTriggerRemoval(_)
        | C::StackRemoval(_)
        | C::StackEntryEdit(_)
        | C::ZoneRecord(_) => CommandKind::Other,
    }
}

/// The watches a segment samples, from `s2` and `slice`, the repetition that ends there; `None`
/// when a functioning read is unstated or a command ends the segment at its first repetition.
fn gather_watches(frames: [&GameState; 3], slice: &RepetitionSlice) -> Option<Vec<Watch>> {
    fn push(watches: &mut Vec<Watch>, watch: Watch) {
        if !watches.contains(&watch) {
            watches.push(watch);
        }
    }
    let [s0, s1, s2] = frames;
    let mut watches = Vec::new();
    for record in functioning_comparators(s2)
        .into_iter()
        .chain(pushed_comparators(slice, s2))
    {
        push(&mut watches, Watch::of(WatchKey::Condition(record))?);
    }
    let mut every_permanent = false;
    for command in slice
        .entries
        .iter()
        .filter_map(|entry| entry.command.as_ref())
    {
        match command_kind(command) {
            CommandKind::Other => {}
            CommandKind::Breakpoint => return None,
            CommandKind::EveryPermanent => every_permanent = true,
            CommandKind::Watches(keys) => {
                for watch in keys.into_iter().filter_map(Watch::of) {
                    push(&mut watches, watch);
                }
            }
        }
    }
    let mut named = BTreeSet::new();
    slice.clone().operands(&mut |operand| match operand {
        Operand::Object(id, _) => {
            named.insert(*id);
        }
        Operand::Amount(AmountSubject::Balance(Balance::Counters(id, _), _), _) => {
            named.insert(id);
        }
        _ => {}
    });
    let mut ids: Vec<ObjectId> = s2.objects.keys().copied().collect();
    ids.sort();
    for id in ids {
        let Some(margin) = survival_margin(s2, id) else {
            continue;
        };
        if every_permanent
            || named.contains(&id)
            || [s0, s1]
                .iter()
                .any(|frame| survival_margin(frame, id) != Some(margin))
        {
            if let Some(watch) = Watch::of(WatchKey::Survival(id)) {
                push(&mut watches, watch);
            }
        }
    }
    Some(watches)
}

/// The margins of each watch and the life legs, sampled at each boundary of one applied
/// repetition, its start included.
struct Sampler<'a> {
    watches: &'a [Watch],
    margins: Vec<Vec<Option<i64>>>,
    lives: Vec<i32>,
    legs: Vec<GameState>,
}

impl<'a> Sampler<'a> {
    fn start(watches: &'a [Watch], start: &GameState) -> Self {
        Sampler {
            watches,
            margins: watches.iter().map(|w| vec![w.margin(start)]).collect(),
            lives: start.players.iter().map(|p| p.life).collect(),
            legs: Vec::new(),
        }
    }

    /// CR 704.3: a boundary of the application, a superset of the repetition's priority points;
    /// the state is kept wherever a seat's life changed.
    fn sample(&mut self, state: &GameState) {
        for (watch, margins) in self.watches.iter().zip(&mut self.margins) {
            margins.push(watch.margin(state));
        }
        let lives: Vec<i32> = state.players.iter().map(|p| p.life).collect();
        if lives != self.lives {
            self.lives = lives;
            self.legs.push(state.clone());
        }
    }
}

/// A watch's start margins V(−1), V(0), V(1) over the three frames and each boundary's offset
/// from its repetition's start margin, `[o(−1), o(0)]`.
#[derive(Debug, Clone)]
struct SampledWatch {
    comparator: Comparator,
    margins: [i64; 3],
    offsets: Vec<[i64; 2]>,
}

/// Where a certified segment's quantities cross, as `certify` measured them.
#[derive(Debug, Clone, Default)]
struct Segment {
    holder: PlayerId,
    loss: PeriodicDelta,
    /// `None` when the segment ends at its first repetition.
    watches: Option<Vec<SampledWatch>>,
}

impl Segment {
    fn measure(
        frames: [&GameState; 3],
        holder: PlayerId,
        watches: Option<&[Watch]>,
        second: Sampler<'_>,
        first: Option<Sampler<'_>>,
    ) -> Self {
        let sampled = watches.map(|watches| {
            watches
                .iter()
                .enumerate()
                .filter_map(|(at, watch)| {
                    let [v0, v1, v2] = frames.map(|frame| watch.margin(frame));
                    let (v0, v1, v2) = (v0?, v1?, v2?);
                    let second: Vec<i64> =
                        second.margins[at].iter().copied().collect::<Option<_>>()?;
                    let first: Vec<i64> = match &first {
                        Some(first) => first.margins[at].iter().copied().collect::<Option<_>>()?,
                        None => second.iter().map(|m| m - v1 + v0).collect(),
                    };
                    (first.len() == second.len()).then(|| SampledWatch {
                        comparator: watch.comparator,
                        margins: [v0, v1, v2],
                        offsets: first
                            .iter()
                            .zip(&second)
                            .map(|(a, b)| [a - v0, b - v1])
                            .collect(),
                    })
                })
                .collect()
        });
        let legs = SegmentLegs {
            first: first.map(|first| first.legs),
            second: second.legs,
        };
        Segment {
            holder,
            loss: PeriodicDelta::of_segment(frames, &legs, holder),
            watches: sampled,
        }
    }

    /// Whether every later repetition answers what the measured one did: every watch's margins
    /// are equal across the three frames, and no life charge or growth of one moves.
    // CR 608.2h: each member's answer is determined as it resolves, and certification fixed those
    // answers at the measured repetition's boundaries, so no boundary offset is read here.
    fn repeats(&self) -> bool {
        self.watches.as_ref().is_some_and(|watches| {
            watches.iter().all(|watch| {
                watch
                    .margins
                    .iter()
                    .all(|margin| *margin == watch.margins[0])
            })
        }) && self
            .loss
            .seat_life_charge
            .iter()
            .chain(&self.loss.seat_life_charge_growth)
            .all(|(_, charge)| *charge == 0)
    }
}

/// CR 732.2a: the first repetition r in `1..=horizon` from the segment's start at some boundary
/// of which `comparator` answers the extrapolated margin differently than at that boundary in the
/// measured second repetition (r = 0). The start margin V(r) is the quadratic through
/// `margins` = V(−1), V(0), V(1); boundary j's offset from it grows by `o_j(0) − o_j(−1)`.
fn margin_crossing(
    margins: [i64; 3],
    offsets: &[[i64; 2]],
    comparator: Comparator,
    horizon: u32,
) -> Option<u32> {
    let [v0, v1, v2] = margins;
    let step = v2.saturating_sub(v1);
    let bend = step.saturating_sub(v1.saturating_sub(v0));
    let answer = |margin: i64| comparator.evaluate(margin.signum() as i32, 0);
    let measured: Vec<bool> = offsets
        .iter()
        .map(|&[_, o0]| answer(v1.saturating_add(o0)))
        .collect();
    let mut start = v2;
    for r in 1..=horizon {
        let reps = i64::from(r);
        let crosses = offsets.iter().zip(&measured).any(|(&[om1, o0], &was)| {
            let offset = o0.saturating_add(reps.saturating_mul(o0.saturating_sub(om1)));
            answer(start.saturating_add(offset)) != was
        });
        if crosses {
            return Some(r);
        }
        start = start
            .saturating_add(step)
            .saturating_add(reps.saturating_mul(bend));
    }
    None
}

/// CR 603.2 + CR 113.6k / CR 113.6b / CR 614.1a: whether `card`, moved from its library to
/// `landing`, has a trigger, replacement or static that functions there and not from the library
/// (so a CDA, functioning in all zones by CR 604.3, never does), or a self-scoped replacement of
/// its move there.
fn functions_where_moved(card: &GameObject, landing: Zone) -> bool {
    use crate::game::functioning_abilities::{
        replacement_functions_from_zone, static_functions_from_zone,
    };
    use crate::game::triggers::trigger_definition_functions_in_zone;
    let changes = |functions_from: &dyn Fn(Zone) -> bool| {
        functions_from(landing) && !functions_from(Zone::Library)
    };
    card.trigger_definitions.iter_all().any(|entry| {
        changes(&|zone| trigger_definition_functions_in_zone(entry.definition(), zone))
    }) || card.replacement_definitions.iter_all().any(|def| {
        changes(&|zone| replacement_functions_from_zone(def, zone))
            || (def.event == ReplacementEvent::Moved
                && def.valid_card == Some(TargetFilter::SelfRef)
                && def.destination_zone == Some(landing))
    }) || card
        .static_definitions
        .iter_all()
        .any(|def| changes(&|zone| static_functions_from_zone(card, def, zone)))
}

/// CR 603.2c: the trigger an occurrence fires, which selects the template it applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OccurrenceKind {
    source: ObjectId,
    definition: TriggerDefinitionRef,
}

/// CR 603.2c: a trigger that a card a repetition moves out of its library fires, tallied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Occurrence {
    repetition: u32,
    kind: OccurrenceKind,
    card: ObjectId,
}

/// What [`positional_crossing`] walked: the repetition its walk ends at, and the occurrences it
/// tallies before that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PositionalWalk {
    end: Option<u32>,
    occurrences: Vec<Occurrence>,
}

impl PositionalWalk {
    /// What a stride that tallies nothing stops at: the end, or the first occurrence's repetition.
    fn first_stop(&self) -> Option<u32> {
        let first = self
            .occurrences
            .first()
            .map(|occurrence| occurrence.repetition);
        self.end.into_iter().chain(first).min()
    }
}

/// The triggers functioning on a walk's frame, and the closure of each kind, asked once a walk.
struct Observers<'s> {
    frame: &'s GameState,
    board: Vec<(&'s GameObject, &'s TriggerDefinition)>,
    closed: Vec<(OccurrenceKind, bool)>,
}

impl<'s> Observers<'s> {
    fn of(frame: &'s GameState) -> Self {
        Self {
            frame,
            board: crate::analysis::resource::functioning_board_triggers(frame).collect(),
            closed: Vec::new(),
        }
    }

    /// CR 603.2 + CR 603.2c: the kinds of the triggers moving `card` out of its library to
    /// `landing` fires, one occurrence each; `None` where the move ends the walk: a replacement of
    /// the move or an ability that functions where it lands (CR 614.1a, CR 113.6b), or a trigger
    /// the walk does not admit.
    fn tallied_move(
        &mut self,
        card: &GameObject,
        landing: Zone,
        departure: crate::analysis::resource::LibraryDeparture,
    ) -> Option<Vec<OccurrenceKind>> {
        use crate::analysis::resource::{admitted_departure_loss, departed_card_matches};
        let frame = self.frame;
        if functions_where_moved(card, landing) {
            return None;
        }
        let own = active_trigger_definitions(frame, card)
            .filter(|active| {
                crate::game::triggers::trigger_definition_functions_in_zone(
                    active.definition,
                    landing,
                )
            })
            .map(|active| (card, active.definition));
        let fired: Vec<(&GameObject, &TriggerDefinition)> = (self.board.iter().copied())
            .filter(|(source, _)| source.id != card.id)
            .chain(own)
            .filter(|(source, def)| {
                departed_card_matches(frame, source, def, card.id, landing, departure)
            })
            .collect();
        if fired.is_empty() {
            return Some(Vec::new());
        }
        // CR 603.2 + CR 603.2d + CR 603.3 + CR 117.5: the walk admits only what the runtime's
        // collection and one performed firing confirm. The law counts an occurrence's journal
        // writes as exactly one Push, Opening, Block and Reset, so a move is an occurrence only
        // when the collection triggers its observer exactly once and that firing, performed on the
        // walk's frame, triggers nothing, asks nothing and errs nothing.
        let mut kinds = Vec::new();
        for (source, def) in fired {
            // CR 701.24a: a reordering trigger (a shuffle-back) is never admitted, so it ends the
            // walk.
            admitted_departure_loss(source, def)?;
            let definition = active_trigger_definitions(frame, source)
                .find(|active| active.definition == def)?
                .definition_ref;
            let kind = OccurrenceKind {
                source: source.id,
                definition,
            };
            let closed = match self.closed.iter().find(|(known, _)| *known == kind) {
                Some((_, closed)) => *closed,
                None => {
                    let closed =
                        crate::analysis::resource::performed_firing(frame, source, def).is_some();
                    self.closed.push((kind.clone(), closed));
                    closed
                }
            };
            if !closed {
                return None;
            }
            kinds.push(kind);
        }
        let contexts = crate::game::triggers::collect_pending_triggers(
            &mut frame.clone(),
            &crate::analysis::resource::library_departure_events(card, landing, departure),
        );
        let once = |kind: &OccurrenceKind| {
            let fires = |context: &&PendingTriggerContext| {
                context.pending.source_id == kind.source
                    && context.pending.ability.trigger_definition_ref.as_ref()
                        == Some(&kind.definition)
            };
            contexts.iter().filter(fires).count() == 1
        };
        (contexts.len() == kinds.len() && kinds.iter().all(once)).then_some(kinds)
    }
}

/// CR 121.1 + CR 701.17a: walks the repetitions from `frame` within `horizon`, tallying the
/// triggers each card it moves out of a library fires, and ends at the first that would move a
/// card from a library position its library no longer holds (CR 104.3c, CR 701.17b) or a card
/// whose move the walk does not tally. Under [`Crossings::Foreign`] only the holder's draw from an
/// exhausted library ends it at exhaustion.
fn positional_crossing(
    cards: &[Positional],
    frame: &GameState,
    horizon: u32,
    crossings: Crossings,
) -> PositionalWalk {
    let mut walk = PositionalWalk::default();
    let mut cards: Vec<&Positional> = cards
        .iter()
        .filter(|card| card.order == PositionOrder::Library)
        .collect();
    if cards.is_empty() {
        return walk;
    }
    let mut observers = Observers::of(frame);
    let mut libraries: BTreeMap<PlayerId, Vec<ObjectId>> = frame
        .players
        .iter()
        .map(|player| (player.id, player.library.iter().copied().collect()))
        .collect();
    for k in 1..=horizon {
        let mut moved = Vec::new();
        let mut exhausted = Vec::new();
        for (at, card) in cards.iter().enumerate() {
            let next = libraries
                .get(&card.owner)
                .and_then(|library| library.get(card.index))
                .copied();
            let Some(next) = next else {
                // CR 121.4 + CR 704.5b: the holder's draw from an empty library ends the holder.
                // CR 701.17b + CR 101.3: a mill from one mills what it can, any other move does
                // nothing, and another player's draw ends that player, the loop's own axis.
                match crossings {
                    Crossings::Foreign(holder)
                        if card.owner != holder || card.landing != Zone::Hand =>
                    {
                        exhausted.push(at);
                        continue;
                    }
                    Crossings::Every | Crossings::Foreign(_) => {
                        walk.end = Some(k);
                        return walk;
                    }
                }
            };
            let tallied = frame
                .objects
                .get(&next)
                .and_then(|obj| observers.tallied_move(obj, card.landing, card.departure));
            let Some(kinds) = tallied else {
                walk.end = Some(k);
                return walk;
            };
            walk.occurrences
                .extend(kinds.into_iter().map(|kind| Occurrence {
                    repetition: k,
                    kind,
                    card: next,
                }));
            moved.push((card.owner, next));
        }
        for at in exhausted.into_iter().rev() {
            cards.remove(at);
        }
        if cards.is_empty() {
            return walk;
        }
        for (owner, id) in moved {
            if let Some(library) = libraries.get_mut(&owner) {
                library.retain(|card| *card != id);
            }
        }
    }
    walk
}

/// The walk of the repetition `slice` records from `start`, horizon 1: the walk that names a
/// measured repetition's occurrences.
fn measured_walk(start: &GameState, slice: &RepetitionSlice) -> PositionalWalk {
    positional_crossing(
        &positional_cards(slice, start).0,
        start,
        1,
        Crossings::Every,
    )
}

/// Which crossings a breakpoint reader names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crossings {
    /// Every crossing, each of which ends a closed-form application.
    Every,
    /// Only the crossings outside the loop's own axes, relative to this holder.
    Foreign(PlayerId),
}

/// What [`foreign_breakpoint`] reads of a certified delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForeignCrossing {
    /// The delta states no crossing the reader can scope.
    Unread,
    /// No foreign crossing within the horizon.
    Clear,
    /// The first repetition, counted from the frame, at which a foreign crossing lies.
    At(u32),
}

/// CR 732.2a: the first repetition from `frame` within `horizon` at which a crossing outside the
/// loop's own axes lies: the holder's elimination, the holder's draw from an empty library, a card
/// that functions where it lands, or a watched margin.
pub(crate) fn foreign_breakpoint(
    delta: &CertifiedDelta,
    frame: &GameState,
    horizon: u32,
) -> ForeignCrossing {
    if !delta.starts_at(frame) {
        return ForeignCrossing::Unread;
    }
    match &delta.stride {
        Stride::Steady {
            positional,
            segment,
            ..
        } if segment.watches.is_some() => steady_breakpoint(
            positional,
            segment,
            frame,
            horizon,
            Crossings::Foreign(segment.holder),
        )
        .map_or(ForeignCrossing::Clear, ForeignCrossing::At),
        Stride::Steady { .. } | Stride::Grouped(_) => ForeignCrossing::Unread,
        Stride::Occurrences(delta) => match &delta.law {
            OccurrenceLaw::SelfMultiplying { .. } => ForeignCrossing::Clear,
            OccurrenceLaw::LibraryOrder(law) => {
                let foreign = Crossings::Foreign(law.holder);
                positional_crossing(&law.side.cards, frame, horizon, foreign)
                    .end
                    .map_or(ForeignCrossing::Clear, ForeignCrossing::At)
            }
        },
    }
}

/// CR 732.1b + CR 704.3: the first repetition, counted from `frame` (1 is the next), within
/// `horizon`, that must be performed rather than applied; `Some(1)` on a frame the delta does not
/// apply from. A repetition a grouped delta cannot re-base is named too.
pub fn first_breakpoint(delta: &CertifiedDelta, frame: &GameState, horizon: u32) -> Option<u32> {
    if !delta.starts_at(frame) {
        return Some(1);
    }
    match &delta.stride {
        Stride::Steady {
            positional,
            segment,
            ..
        } => steady_breakpoint(positional, segment, frame, horizon, Crossings::Every),
        // CR 704.3 + CR 704.5a: a tallied repetition's loss depends on what it moves, so a tallied
        // stretch is walked repetition by repetition, as a grouped one is.
        Stride::Grouped(_)
        | Stride::Occurrences(OccurrenceDelta {
            law: OccurrenceLaw::LibraryOrder(_),
            ..
        }) => grouped_walk(delta, &mut frame.clone(), horizon)
            .unwrap_or_else(|(repetition, _)| Some(repetition)),
        Stride::Occurrences(OccurrenceDelta {
            law: OccurrenceLaw::SelfMultiplying { .. },
            ..
        }) => None,
    }
}

/// What [`apply_to_breakpoint`] left on the state it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Batched {
    /// `k` repetitions applied; the next is performed.
    Applied(u32),
    /// `k` repetitions applied; the next could not be re-based for a reason that is neither an
    /// unknown key nor a crossing, so it and every later one are performed.
    Ended(u32),
    /// The application refused, and the state is the frame again.
    Refused,
}

/// CR 732.1b + CR 732.2a: applies the repetitions after those `delta` was certified over, from
/// `state`, up to the first within `horizon` that must be performed, leaving `state` at the end of
/// the last one applied. A frame the delta does not apply from applies none.
pub(crate) fn apply_to_breakpoint(
    delta: &CertifiedDelta,
    state: &mut GameState,
    horizon: u32,
) -> Batched {
    if !delta.starts_at(state) {
        return Batched::Applied(0);
    }
    let breakpoint = match &delta.stride {
        Stride::Steady {
            positional,
            segment,
            ..
        } => steady_breakpoint(positional, segment, state, horizon, Crossings::Every),
        Stride::Occurrences(OccurrenceDelta {
            law: OccurrenceLaw::SelfMultiplying { .. },
            ..
        }) => None,
        Stride::Grouped(_)
        | Stride::Occurrences(OccurrenceDelta {
            law: OccurrenceLaw::LibraryOrder(_),
            ..
        }) => {
            let walked = grouped_walk(delta, state, horizon);
            let k = match walked {
                Ok(breakpoint) => breakpoint.map_or(horizon, |breakpoint| breakpoint - 1),
                Err((breakpoint, _)) => breakpoint - 1,
            };
            if k >= 1 {
                recompute_derived(state);
            }
            return match walked {
                Ok(_) => Batched::Applied(k),
                Err(_) => Batched::Ended(k),
            };
        }
    };
    let k = breakpoint.map_or(horizon, |breakpoint| breakpoint.saturating_sub(1));
    if k >= 1 {
        let restore = state.clone();
        if crate::game::period_batch::commit(state, delta, k).is_err() {
            *state = restore;
            return Batched::Refused;
        }
    }
    Batched::Applied(k)
}

/// The least of the loss arm's first departure, the first watched crossing, and the positional
/// arm's, each under `crossings`.
fn steady_breakpoint(
    positional: &[Positional],
    segment: &Segment,
    frame: &GameState,
    horizon: u32,
    crossings: Crossings,
) -> Option<u32> {
    let Some(watches) = &segment.watches else {
        return (horizon >= 1).then_some(1);
    };
    // A crossing past `horizon` is discarded below, so the walk stops there.
    let loss = segment
        .loss
        .elimination_cascade_within(
            frame,
            segment.holder,
            None,
            None,
            &[],
            ChargeBound::Ceiling,
            AnnouncedLead::None,
            horizon.min(crate::analysis::resource::cascade_horizon(frame)),
        )
        .and_then(|cascade| {
            // CR 704.5a + CR 732.2a: an offer never eliminates its proposer, and an opponent's
            // elimination is a drain's own axis end.
            let mut entries = cascade.entries.iter();
            match crossings {
                Crossings::Every => entries.next(),
                Crossings::Foreign(holder) => entries.find(|entry| entry.seats.contains(&holder)),
            }
            .map(|entry| entry.repetition)
        });
    let watched = watches
        .iter()
        .filter_map(|watch| {
            margin_crossing(watch.margins, &watch.offsets, watch.comparator, horizon)
        })
        .min();
    let positional = positional_crossing(positional, frame, horizon, crossings).first_stop();
    [loss, watched, positional]
        .into_iter()
        .flatten()
        .filter(|&repetition| repetition <= horizon)
        .min()
}

/// CR 732.1b + CR 704.3: applies the members on `state`, each in drawn order, and names the first
/// that must be performed: where a player would lose at any boundary of it (CR 704.5a/b/c,
/// CR 704.6c), its group's regime fails on its end, its stated conditions cross, a permanent's
/// survival lapses, its positional cards no longer hold (CR 121.4), or its draws key no certified
/// group, or it moves a card whose firings its law does not tally. `state` is left at that member's start, or at the end of member `horizon`. Watches are
/// compared on the member's end only: a repetition may move a watched quantity and restore it
/// within itself. `Err((r, refusal))`: `r` could not be re-based for a reason that is neither an
/// unknown key nor a crossing, so it and every later one are performed.
fn grouped_walk(
    delta: &CertifiedDelta,
    state: &mut GameState,
    horizon: u32,
) -> Result<Option<u32>, (u32, BatchRefusal)> {
    let mut advancing = delta.advancing();
    for repetition in 1..=horizon {
        if let Stride::Occurrences(occurrences) = &delta.stride {
            if occurrences.untallied(state) {
                return Ok(Some(repetition));
            }
        }
        let start = state.clone();
        let mut loses = false;
        let stop = match crate::game::period_batch::apply_one(
            state,
            &mut advancing,
            delta.settles(),
            |board, _| loses |= crate::game::sba::has_pending_player_loss_sba(board, None),
        ) {
            Ok(()) => {
                let end = &*state;
                (loses
                    || !advancing.regime_holds(end)
                    || two_frame([&start, &start, end]).is_some()
                    || survival_lapse(&start, end)
                    || positional_crossing(advancing.positional(), &start, 1, Crossings::Every)
                        .first_stop()
                        .is_some())
                .then_some(Ok(Some(repetition)))
            }
            Err(BatchRefusal::NoGroup) => Some(Ok(Some(repetition))),
            Err(refusal) => Some(Err((repetition, refusal))),
        };
        if let Some(stop) = stop {
            // The member is performed, so no part of its application stays.
            *state = start;
            return stop;
        }
        crate::game::period_batch::commit_applied(
            state,
            start.resolved_rules_journal.entries().len(),
        );
    }
    Ok(None)
}

impl CertifiedDelta {
    pub fn leaf(&self) -> GrowthLeaf {
        match &self.stride {
            Stride::Steady { leaf, .. } => *leaf,
            // A grouped delta measures no rise from one member to the next.
            Stride::Grouped(_) => GrowthLeaf::Constant,
            Stride::Occurrences(delta) => match delta.law {
                OccurrenceLaw::SelfMultiplying { .. } => GrowthLeaf::SelfMultiplying,
                // Each tallied repetition's amounts are its own occurrences'.
                OccurrenceLaw::LibraryOrder(_) => GrowthLeaf::Constant,
            },
        }
    }

    /// A self-multiplying delta's object law.
    pub(crate) fn object_law(&self) -> Option<ObjectLaw> {
        match &self.stride {
            Stride::Occurrences(OccurrenceDelta {
                law: OccurrenceLaw::SelfMultiplying { objects, .. },
                ..
            }) => Some(*objects),
            Stride::Steady { .. } | Stride::Grouped(_) | Stride::Occurrences(_) => None,
        }
    }

    pub fn settles(&self) -> Settles {
        self.settles
    }

    /// The life rates `repetition_budget` reads: a repetition's gain and the rise per later
    /// repetition (a library-order law gives its second repetition's, with no rise).
    pub(crate) fn budget(&self) -> (&ResourceVector, &ResourceVector) {
        (&self.budget.0, &self.budget.1)
    }

    /// Whether `state` is the frame the delta applies from.
    pub(crate) fn starts_at(&self, state: &GameState) -> bool {
        Marks::of(state) == self.start
            && JournalLengths::of(&state.resolved_rules_journal) == self.start_lengths
    }

    pub(crate) fn advancing(&self) -> Advancing<'_> {
        match &self.stride {
            Stride::Steady {
                template,
                template_marks,
                positional,
                carried,
                pool,
                prefix,
                strides,
                plan,
                ..
            } => Advancing(Next::Steady {
                strides,
                plan,
                template: template.clone(),
                marks: template_marks.clone(),
                positional: positional.clone(),
                carried: carried.clone(),
                pool: pool.clone(),
                prefix: prefix.clone(),
                repetition: 0,
            }),
            Stride::Grouped(grouped) => Advancing(Next::Grouped {
                groups: &grouped.groups,
                orders: grouped.orders,
                predecessor: grouped.predecessor.clone(),
                repetition: grouped.repetition,
                member: None,
            }),
            Stride::Occurrences(delta) => Advancing(Next::Occurrences {
                delta,
                run: match delta.law {
                    OccurrenceLaw::SelfMultiplying { count, .. } => count,
                    OccurrenceLaw::LibraryOrder(_) => 0,
                },
                repetition: 2,
                predecessor: delta.predecessor.clone(),
                strides: None,
            }),
        }
    }
}

/// The last applied repetition of a certified delta, which the next one advances from.
pub(crate) struct Advancing<'a>(Next<'a>);

// One per walk or application, never in a collection, so boxing would only add an allocation.
#[allow(clippy::large_enum_variant)]
enum Next<'a> {
    Steady {
        strides: &'a Strides,
        plan: &'a [Planned],
        template: RepetitionSlice,
        marks: Marks,
        positional: Vec<Positional>,
        carried: Vec<Carried>,
        pool: Vec<PoolPositional>,
        prefix: SourcePrefix,
        repetition: i128,
    },
    Grouped {
        groups: &'a [Rc<CertifiedGroup>],
        orders: usize,
        predecessor: Predecessor,
        repetition: u32,
        /// The member last advanced: its group and its positional cards at its start.
        member: Option<(Rc<CertifiedGroup>, Vec<Positional>)>,
    },
    /// An occurrence delta: a multiplying one's last advanced run, the next repetition's index
    /// from `s0`, its predecessor's start footprint, and the last advance's strides.
    Occurrences {
        delta: &'a OccurrenceDelta,
        run: u64,
        repetition: u32,
        predecessor: Footprint,
        strides: Option<Strides>,
    },
}

impl Advancing<'_> {
    /// The slice of the repetition starting at `frame`.
    pub(crate) fn advance(&mut self, frame: &GameState) -> Result<RepetitionSlice, BatchRefusal> {
        match &mut self.0 {
            Next::Steady {
                strides,
                plan,
                template,
                marks,
                positional,
                carried,
                pool,
                prefix,
                repetition,
            } => {
                let mut next_carried = Vec::new();
                let MovedOnto {
                    mut slice,
                    moved,
                    prefix: next_prefix,
                    pool: next_pool,
                } = move_onto(
                    template,
                    (positional, pool),
                    prefix,
                    &Rebase::steady(marks, strides),
                    frame,
                    |moved| {
                        let (substituted, kept) =
                            carried_into(carried, moved, frame).ok_or(BatchRefusal::Position)?;
                        next_carried = kept;
                        Ok(substituted)
                    },
                )?;
                let next_positional: Vec<Positional> =
                    moved.into_iter().map(|(_, next)| next).collect();
                let ids = library_ids(&next_positional);
                *repetition += 1;
                advance_values(&mut slice, &ids, plan, *repetition)?;
                // The next advance walks the template in the plan's order, so only the result is
                // sorted.
                *template = slice.clone();
                restore_producer_order(&mut slice);
                *marks = Marks::of(frame);
                *positional = next_positional;
                *carried = next_carried;
                *pool = next_pool.into_iter().map(|(_, next)| next).collect();
                *prefix = next_prefix;
                Ok(slice)
            }
            Next::Grouped {
                groups,
                orders,
                predecessor,
                repetition,
                member,
            } => {
                let mut rng = frame.rng.clone();
                let (index, draws) = lookahead(
                    groups.iter().map(|group| &group.key),
                    *orders,
                    &predecessor.shape,
                    &mut rng,
                )
                .ok_or(BatchRefusal::NoGroup)?;
                let group = Rc::clone(&groups[index]);
                let live = Footprint::of(frame, *repetition);
                let (slice, positional) = rebase(
                    &group.member,
                    &group.side,
                    &predecessor.footprint,
                    frame,
                    &live,
                    draws,
                )?;
                *predecessor = Predecessor {
                    footprint: live,
                    shape: group.member.shape.clone(),
                };
                *repetition += 1;
                *member = Some((group, positional));
                Ok(slice)
            }
            // D4e: repetition r + 1 is the remainder moved onto `frame` and expanded over the
            // members its sources bind there.
            Next::Occurrences {
                delta,
                run,
                repetition,
                predecessor,
                strides,
            } => {
                const REFUSED: BatchRefusal = BatchRefusal::Unrepresentable;
                let (template, anchors, leaf, controller, factor) = match &delta.law {
                    OccurrenceLaw::SelfMultiplying {
                        template,
                        anchors,
                        leaf,
                        controller,
                        factor,
                        ..
                    } => (template, *anchors, leaf, *controller, *factor),
                    // Repetition r + 1 is the remainder moved onto `frame` and expanded over
                    // the occurrences its walk tallies there.
                    OccurrenceLaw::LibraryOrder(law) => {
                        let live = Footprint::of(frame, *repetition);
                        resolve_positions(&law.side.cards, &law.side.prefix, frame)?;
                        let walk = positional_crossing(&law.side.cards, frame, 1, Crossings::Every);
                        if walk.end.is_some() {
                            return Err(BatchRefusal::Position);
                        }
                        let destination = Destination {
                            start: frame,
                            footprints: [predecessor.clone(), live.clone()],
                        };
                        let (slice, next) = law
                            .expand(&law.remainder, &walk, &destination)
                            .ok_or(REFUSED)?;
                        *strides = Some(next);
                        *predecessor = live;
                        *repetition += 1;
                        return Ok(slice);
                    }
                };
                *run = run.checked_mul(factor).ok_or(REFUSED)?;
                let bindings = members(frame, leaf, controller, *run).ok_or(REFUSED)?;
                let live = Footprint::of(frame, *repetition);
                let destination = Destination {
                    start: frame,
                    footprints: [predecessor.clone(), live.clone()],
                };
                let lay = Lay::Run {
                    anchors,
                    members: bindings.len(),
                };
                let items = layout(&entries_of(&delta.remainder), lay).ok_or(REFUSED)?;
                let sums =
                    LaidSums::sides(&template.law, [&template.laid.items, &items], [&[], &[]]);
                let mover = Mover {
                    law: &template.law,
                    sums: &sums,
                    owner: None,
                    renamed: Some((&template.laid.members[0].binding, &bindings[0])),
                    cards: &[],
                    units: &[],
                    destination: &destination,
                };
                let rest = |place: &Place| matches!(place, Place::Rest(_));
                let remainder = template
                    .moved(&delta.remainder, &template.laid.places.only(rest), &mover)
                    .ok_or(REFUSED)?;
                // Member 1's entry id is not bound; it moves by the operand rule.
                let entry = i128::from(template.laid.members[0].entry.0);
                let first_entry = mover
                    .drawn(
                        SeqKey::Alloc(Allocator::Object),
                        entry,
                        Place::Rest(anchors.0),
                        false,
                    )
                    .and_then(|next| u64::try_from(next).ok())
                    .ok_or(REFUSED)?;
                let slice = template
                    .expand(
                        &remainder,
                        anchors,
                        &bindings,
                        ObjectId(first_entry),
                        &destination,
                    )
                    .ok_or(REFUSED)?;
                *strides = Some(template.law.strides(*run).ok_or(REFUSED)?);
                *predecessor = live;
                *repetition += 1;
                Ok(slice)
            }
        }
    }

    /// The strides the last advanced repetition moved the marks by.
    pub(crate) fn strides(&self) -> Option<&Strides> {
        match &self.0 {
            Next::Steady { strides, .. } => Some(strides),
            Next::Grouped { member, .. } => member.as_ref().map(|(group, _)| &group.strides),
            Next::Occurrences { strides, .. } => strides.as_ref(),
        }
    }

    /// The positional cards of the last advanced repetition, at its start.
    fn positional(&self) -> &[Positional] {
        match &self.0 {
            Next::Steady { positional, .. } => positional,
            Next::Grouped { member, .. } => member
                .as_ref()
                .map_or(&[][..], |(_, positional)| positional.as_slice()),
            Next::Occurrences { .. } => &[],
        }
    }

    /// Whether the last advanced member's group regime holds on `state`; a steady delta has none.
    pub(crate) fn regime_holds(&self, state: &GameState) -> bool {
        match &self.0 {
            Next::Steady { .. } | Next::Occurrences { .. } => true,
            Next::Grouped { member, .. } => member
                .as_ref()
                .is_none_or(|(group, _)| group.regime_holds(state)),
        }
    }
}

/// CR 705.1 + CR 706.2: what a draw draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawKind {
    Coin,
    Die(u8),
}

fn draw_kind(drawn: &DrawnResult) -> DrawKind {
    match drawn {
        DrawnResult::Coin(_) => DrawKind::Coin,
        DrawnResult::Die { sides, .. } => DrawKind::Die(*sides),
    }
}

/// The lookahead's sampler: a draw of `like`'s kind from `rng`, through the live samplers.
fn redraw(like: &DrawnResult, rng: &mut GameRng) -> DrawnResult {
    match like {
        DrawnResult::Coin(_) => {
            DrawnResult::Coin(crate::game::effects::flip_coin::sample_coin(rng))
        }
        DrawnResult::Die { sides, .. } => DrawnResult::Die {
            sides: *sides,
            natural: crate::game::effects::roll_die::sample_natural(rng, *sides),
        },
    }
}

/// The slice's draw receipts, in journal order.
fn receipts(slice: &RepetitionSlice) -> impl Iterator<Item = &ResolvedRandomDrawCommand> {
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::RandomDraw(receipt)) => Some(receipt),
            _ => None,
        })
}

/// CR 732.2a: the results the repetition from `start` to `end` drew, when its receipts chain over
/// its generator span and are its every outcome draw; `None` when it drew without a receipt,
/// whose result is not a predictable one.
fn chained_results(
    slice: &RepetitionSlice,
    start: &GameState,
    end: &GameState,
) -> Option<Vec<DrawnResult>> {
    let mut cursor = start.rng.get_word_pos();
    let mut results = Vec::new();
    for receipt in receipts(slice) {
        if receipt.pre_word_pos != cursor {
            return None;
        }
        cursor = receipt.post_word_pos;
        results.push(receipt.drawn);
    }
    let draws = end
        .rng
        .outcome_draws()
        .checked_sub(start.rng.outcome_draws())?;
    (cursor == end.rng.get_word_pos() && usize::try_from(draws).ok() == Some(results.len()))
        .then_some(results)
}

/// A slice's command kinds in order and its mints per allocator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shape {
    kinds: Vec<Option<std::mem::Discriminant<ResolvedRulesCommand>>>,
    mints: BTreeMap<Allocator, u64>,
}

impl Shape {
    /// The shape of `slice`, recorded from `start` to `end`; `None` when a mark moved backwards.
    fn of(slice: &RepetitionSlice, start: &Marks, end: &Marks) -> Option<Self> {
        Some(Self {
            kinds: slice
                .entries
                .iter()
                .map(|entry| entry.command.as_ref().map(std::mem::discriminant))
                .collect(),
            mints: Strides::between(start, end)?.numeric,
        })
    }
}

/// A repetition, as the next one's predecessor: its start's footprint and its slice's shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Predecessor {
    footprint: Footprint,
    shape: Shape,
}

impl Predecessor {
    /// The repetition from the frame `start` was taken on to `end`; `None` across a turn
    /// boundary, which truncates the journal.
    pub(crate) fn of(start: Footprint, end: &GameState) -> Option<Self> {
        if start.turn != end.turn_number {
            return None;
        }
        let slice = RepetitionSlice::appended(&end.resolved_rules_journal, start.journal);
        let shape = Shape::of(&slice, &start.marks, &Marks::of(end))?;
        Some(Self {
            footprint: start,
            shape,
        })
    }
}

/// One performed repetition a group measured.
#[derive(Debug, Clone)]
struct Member {
    start: GameState,
    end: GameState,
    slice: RepetitionSlice,
    predecessor: Footprint,
    footprint: Footprint,
    shape: Shape,
}

/// CR 603.3b + CR 706.2: what groups a repetition: the run's applied-order count, its
/// predecessor's shape, and the results it drew in draw order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GroupKey {
    orders: usize,
    predecessor: Shape,
    results: Vec<DrawnResult>,
}

/// Whether two result sequences after one predecessor shape disagree on what is drawn next where
/// they first part: a draw of another kind, or a draw where the other ends. Such a result decides
/// a later draw through a quantity outside its draws and shape.
fn disagree(a: &[DrawnResult], b: &[DrawnResult]) -> bool {
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    match (a.get(common), b.get(common)) {
        (Some(x), Some(y)) => draw_kind(x) != draw_kind(y),
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
    }
}

/// CR 732.2a: walks the result prefixes `keys` share after `shape`, drawing each next result from
/// `rng`, to the key whose results it drew under `orders`. The position of that key, and the
/// draws with their generator spans; `None` where no key continues or ends there.
fn lookahead<'k>(
    keys: impl Iterator<Item = &'k GroupKey> + Clone,
    orders: usize,
    shape: &Shape,
    rng: &mut GameRng,
) -> Option<(usize, Vec<Draw>)> {
    let mut draws: Vec<Draw> = Vec::new();
    loop {
        let drawn: Vec<DrawnResult> = draws.iter().map(|draw| draw.drawn).collect();
        let mut next = None;
        for (index, key) in keys.clone().enumerate() {
            if key.predecessor != *shape || !key.results.starts_with(&drawn) {
                continue;
            }
            match key.results.get(drawn.len()) {
                None if key.orders == orders => return Some((index, draws)),
                None => {}
                Some(like) => next = next.or(Some(*like)),
            }
        }
        let like = next?;
        let pre = rng.get_word_pos();
        let drawn = redraw(&like, rng);
        draws.push(Draw {
            drawn,
            pre,
            post: rng.get_word_pos(),
        });
    }
}

/// Each watch's answer on `state`.
fn answers(watches: &[Watch], state: &GameState) -> Vec<Option<bool>> {
    watches.iter().map(|watch| watch.answer(state)).collect()
}

/// A group whose two first members certified (CR 732.1b): its first member, which every later
/// member is re-based from, and its regime.
#[derive(Debug)]
pub(crate) struct CertifiedGroup {
    key: GroupKey,
    member: Member,
    side: TemplateSide,
    strides: Strides,
    watches: Vec<Watch>,
    /// Each watch's answer on the first member's start.
    answers: Vec<Option<bool>>,
    /// The first member's period, and the rise from it to the second member's.
    gain: ResourceVector,
    rise: ResourceVector,
}

impl CertifiedGroup {
    /// CR 704.5a + CR 732.1b: the group answers for a repetition starting at `state` only where
    /// each watch answers as on its first member's start and no player would lose.
    fn regime_holds(&self, state: &GameState) -> bool {
        answers(&self.watches, state) == self.answers
            && !crate::game::sba::has_pending_player_loss_sba(state, None)
    }
}

#[derive(Debug)]
enum Stage {
    One(Box<Member>),
    /// The watches gathered over the second member, which a pair always has.
    Pair {
        first: Box<Member>,
        second: Box<Member>,
        watches: Vec<Watch>,
    },
    Certified(Rc<CertifiedGroup>),
}

#[derive(Debug)]
struct Group {
    key: GroupKey,
    stage: Stage,
}

impl Stage {
    /// CR 704.5a + CR 732.1b: this group after `member` is fed to it. Its regime holds on
    /// `member`'s start where its watches, over its pair (its two members, or its member and
    /// `member`), answer as on its first member's start and no player would lose; a member it
    /// fails on replaces the group. A one-member group's member it holds for becomes the second,
    /// with those watches; a pair whose watches cannot be gathered never forms.
    fn fed(self, member: Box<Member>) -> Self {
        let holds = |watches: &[Watch], first: &Member| {
            answers(watches, &member.start) == answers(watches, &first.start)
                && !crate::game::sba::has_pending_player_loss_sba(&member.start, None)
        };
        match self {
            Stage::One(first) => {
                match gather_watches([&first.start, &member.start, &member.end], &member.slice) {
                    Some(watches) if holds(&watches, &first) => Stage::Pair {
                        first,
                        second: member,
                        watches,
                    },
                    Some(_) | None => Stage::One(member),
                }
            }
            Stage::Pair {
                first,
                second,
                watches,
            } if holds(&watches, &first) => Stage::Pair {
                first,
                second,
                watches,
            },
            Stage::Certified(group) if group.regime_holds(&member.start) => Stage::Certified(group),
            Stage::Pair { .. } | Stage::Certified(_) => Stage::One(member),
        }
    }

    /// CR 732.1b: the group `key` names with its pair certified; itself where it holds no pair,
    /// and `Err` with the pair kept where the pair refuses.
    fn certified(self, key: &GroupKey, live: &GameState) -> Result<Self, Self> {
        let (first, second, watches) = match self {
            Stage::Pair {
                first,
                second,
                watches,
            } => (first, second, watches),
            stage @ (Stage::One(_) | Stage::Certified(_)) => return Ok(stage),
        };
        let Some((side, strides)) = certify_group(&first, &second, live) else {
            return Err(Stage::Pair {
                first,
                second,
                watches,
            });
        };
        let gain = ResourceVector::period(&first.start, &first.end);
        let rise =
            ResourceVector::delta(&gain, &ResourceVector::period(&second.start, &second.end));
        let certified = CertifiedGroup {
            key: key.clone(),
            answers: answers(&watches, &first.start),
            member: *first,
            side,
            strides,
            watches,
            gain,
            rise,
        };
        Ok(Stage::Certified(Rc::new(certified)))
    }
}

/// What the group store answers for the next repetition.
// Consumed by value at once by `perform`, so boxing would only add an allocation per lookup.
#[allow(clippy::large_enum_variant)]
pub(crate) enum GroupAnswer {
    /// A certified group answers.
    Certified(CertifiedDelta),
    /// No certified group answers yet.
    Learning,
    /// The group the next repetition's draws reach refused to certify.
    Refused,
}

/// The measured repetitions of a random loop, grouped by what decides their slices.
#[derive(Debug, Default)]
pub(crate) struct Groups {
    groups: Vec<Group>,
}

impl Groups {
    /// CR 732.2a: the answer for the repetition starting at `live` after `predecessor`. A
    /// two-member group the lookahead reaches is certified here, once.
    pub(crate) fn lookup(
        &mut self,
        live: &GameState,
        orders: usize,
        predecessor: &Predecessor,
    ) -> GroupAnswer {
        let mut rng = live.rng.clone();
        let Some((index, _)) = lookahead(
            self.groups.iter().map(|group| &group.key),
            orders,
            &predecessor.shape,
            &mut rng,
        ) else {
            return GroupAnswer::Learning;
        };
        if matches!(self.groups[index].stage, Stage::Pair { .. }) {
            let Group { key, stage } = self.groups.remove(index);
            match stage.certified(&key, live) {
                Ok(stage) => self.groups.insert(index, Group { key, stage }),
                Err(stage) => {
                    self.groups.insert(index, Group { key, stage });
                    return GroupAnswer::Refused;
                }
            }
        }
        match &self.groups[index].stage {
            Stage::Certified(certified) if certified.regime_holds(live) => {
                GroupAnswer::Certified(self.delta(live, orders, predecessor))
            }
            // CR 732.1b: a group measured before a crossing answers nothing after it; the window
            // measures, and the member fed there replaces the group.
            Stage::Certified(_) | Stage::One(_) | Stage::Pair { .. } => GroupAnswer::Learning,
        }
    }

    /// The answer at a segment's start, after the repetition `predecessor` names.
    pub(crate) fn resume(
        &mut self,
        live: &GameState,
        orders: usize,
        predecessor: Option<&Predecessor>,
    ) -> GroupAnswer {
        match predecessor {
            Some(predecessor) if !self.groups.is_empty() => self.lookup(live, orders, predecessor),
            Some(_) | None => GroupAnswer::Learning,
        }
    }

    /// Feeds the newest repetition of the window `frames`, starting at index `repetition`, as a
    /// member, then answers for the repetition starting at `frames[2]`. `Refused` when its draws
    /// do not chain or disagree with a stored group's after the same shape.
    pub(crate) fn measure(
        &mut self,
        frames: [&GameState; 3],
        orders: usize,
        repetition: u32,
    ) -> GroupAnswer {
        let [s0, s1, s2] = frames;
        let predecessor = Footprint::of(s0, repetition);
        let footprint = Footprint::of(s1, repetition + 1);
        let (Some(first), Some(slice)) = (slice_between(s0, s1), slice_between(s1, s2)) else {
            return GroupAnswer::Refused;
        };
        // A member whose walk ends or tallies is no group's.
        if measured_walk(s1, &slice) != PositionalWalk::default() {
            return GroupAnswer::Refused;
        }
        let (Some(predecessor_shape), Some(shape), Some(results)) = (
            Shape::of(&first, &predecessor.marks, &footprint.marks),
            Shape::of(&slice, &footprint.marks, &Marks::of(s2)),
            chained_results(&slice, s1, s2),
        ) else {
            return GroupAnswer::Refused;
        };
        let key = GroupKey {
            orders,
            predecessor: predecessor_shape,
            results,
        };
        let member = Member {
            start: s1.clone(),
            end: s2.clone(),
            slice,
            predecessor,
            footprint: footprint.clone(),
            shape: shape.clone(),
        };
        if !self.feed(key, Box::new(member)) {
            return GroupAnswer::Refused;
        }
        self.lookup(s2, orders, &Predecessor { footprint, shape })
    }

    /// Stores `member` under `key`: a new key opens a group; a member whose start the key's
    /// group regime fails on replaces the group; otherwise it becomes a one-member group's
    /// second member, and is not stored past two. False, storing nothing, where its results
    /// disagree with a stored group's after the same predecessor shape.
    fn feed(&mut self, key: GroupKey, member: Box<Member>) -> bool {
        if self.groups.iter().any(|group| {
            group.key.predecessor == key.predecessor && disagree(&group.key.results, &key.results)
        }) {
            return false;
        }
        match self.groups.iter().position(|group| group.key == key) {
            None => self.groups.push(Group {
                key,
                stage: Stage::One(member),
            }),
            Some(index) => {
                let Group { key, stage } = self.groups.remove(index);
                self.groups.insert(
                    index,
                    Group {
                        key,
                        stage: stage.fed(member),
                    },
                );
            }
        }
        true
    }

    /// The grouped delta from `live`, over every certified group.
    fn delta(&self, live: &GameState, orders: usize, predecessor: &Predecessor) -> CertifiedDelta {
        let groups: Rc<[Rc<CertifiedGroup>]> = self
            .groups
            .iter()
            .filter_map(|group| match &group.stage {
                Stage::Certified(certified) => Some(Rc::clone(certified)),
                Stage::One(_) | Stage::Pair { .. } => None,
            })
            .collect();
        // Per seat, the greatest life rate any certified group measured.
        let most = |rate: fn(&CertifiedGroup) -> &ResourceVector| {
            let mut life = BTreeMap::new();
            for group in groups.iter() {
                for (&seat, &value) in &rate(group).life {
                    let most = life.entry(seat).or_insert(value);
                    *most = (*most).max(value);
                }
            }
            ResourceVector {
                life,
                ..ResourceVector::default()
            }
        };
        let budget = (most(|group| &group.gain), most(|group| &group.rise));
        CertifiedDelta {
            start: Marks::of(live),
            start_lengths: JournalLengths::of(&live.resolved_rules_journal),
            settles: Settles::AtEachPoint,
            budget,
            stride: Stride::Grouped(GroupedDelta {
                groups,
                orders,
                predecessor: predecessor.clone(),
                repetition: predecessor.footprint.repetition + 1,
            }),
        }
    }
}

/// CR 732.1b: certifies a group from its first two members: the first re-based onto the second's
/// start, applied there, reaches the second's end. The first's side of the re-base and its
/// strides. `live` is the frame the lookup asks from.
fn certify_group(
    first: &Member,
    second: &Member,
    live: &GameState,
) -> Option<(TemplateSide, Strides)> {
    #[cfg(feature = "test-support")]
    let forced = forced_group_refusal(live);
    #[cfg(not(feature = "test-support"))]
    let _ = live;
    if ![&first.start, &first.end, &second.start, &second.end]
        .into_iter()
        .all(offers_nothing)
    {
        return None;
    }
    let draws = receipts(&second.slice)
        .map(|receipt| Draw {
            drawn: receipt.drawn,
            pre: receipt.pre_word_pos,
            post: receipt.post_word_pos,
        })
        .collect();
    let side = TemplateSide::of(first);
    let rebased = rebase(
        first,
        &side,
        &second.predecessor,
        &second.start,
        &second.footprint,
        draws,
    );
    let (mut advanced, _) = rebased.ok()?;
    if !take_offered(&mut advanced, &second.slice) {
        return None;
    }
    let strides = Strides::measure(&first.start, &first.end)?;
    let mut applied = second.start.clone();
    apply_slice_observing(&mut applied, &advanced, |_| {}).ok()?;
    Marks::of(&second.start).restore_advanced(&strides, &mut applied)?;
    #[cfg(feature = "test-support")]
    let end = if forced {
        let mut end = second.end.clone();
        if let Some(player) = end
            .players
            .iter_mut()
            .find(|player| player.id == PlayerId(1))
        {
            player.life += 1;
        }
        end
    } else {
        second.end.clone()
    };
    #[cfg(not(feature = "test-support"))]
    let end = second.end.clone();
    repetition_states_equal(&applied, &end).then_some((side, strides))
}

/// A template member's own side of the grouped re-base: functions of the member alone.
#[derive(Debug, Clone)]
struct TemplateSide {
    cards: Vec<Positional>,
    pool: Vec<PoolPositional>,
    prefix: SourcePrefix,
    ids: Vec<ObjectId>,
    /// The value slots of the template slice.
    slots: Vec<(Slot, Named)>,
}

impl TemplateSide {
    fn of(template: &Member) -> Self {
        Self::from_parts(&template.slice, &template.start)
    }

    fn from_parts(slice: &RepetitionSlice, start: &GameState) -> Self {
        let (cards, start_rows) = positional_cards(slice, start);
        let ids = library_ids(&cards);
        Self {
            pool: pool_positional(slice, start),
            prefix: source_prefix(&start_rows, &cards),
            slots: named_slots(slice, &ids),
            cards,
            ids,
        }
    }
}

/// `template`'s slice moved onto the repetition starting at `live` after the one whose
/// start `live_predecessor` is: identities by the grouped re-base, carried cards from the
/// predecessors' own windows, values by their subjects, and receipts replaced by `draws`. With
/// the positional cards at `live`.
fn rebase(
    template: &Member,
    side: &TemplateSide,
    live_predecessor: &Footprint,
    live: &GameState,
    live_footprint: &Footprint,
    draws: Vec<Draw>,
) -> Result<(RepetitionSlice, Vec<Positional>), BatchRefusal> {
    let window = |footprint: &Footprint| {
        footprint
            .len(Sequence::ZoneChanges)
            .ok_or(BatchRefusal::Position)
    };
    let rebase = Rebase::grouped(
        [&template.predecessor.marks, &template.footprint.marks],
        &live_footprint.marks,
        start_correspondence(&template.start, live)?,
        draws,
    )
    .ok_or(BatchRefusal::Unrepresentable)?;
    let MovedOnto {
        mut slice, moved, ..
    } = move_onto(
        &template.slice,
        (&side.cards, &side.pool),
        &side.prefix,
        &rebase,
        live,
        |moved| {
            let successors: Vec<Positional> = moved.iter().map(|(_, next)| *next).collect();
            let measured =
                carried_cards(&template.start, window(&template.predecessor)?, &side.cards);
            let carried_live = carried_cards(live, window(live_predecessor)?, &successors);
            if measured.len() != carried_live.len() {
                return Err(BatchRefusal::Position);
            }
            Ok(measured
                .iter()
                .zip(&carried_live)
                .map(|(measured, live)| (measured.card, live.card))
                .collect())
        },
    )?;
    let successors: Vec<Positional> = moved.into_iter().map(|(_, next)| next).collect();
    let ids = library_ids(&successors);
    let plan = subject_plan(
        side,
        [&template.slice, &slice],
        &ids,
        [&template.predecessor, &template.footprint],
        [live_predecessor, live_footprint],
        [&template.start, live],
    )?;
    advance_values(&mut slice, &ids, &plan, 0)?;
    restore_producer_order(&mut slice);
    Ok((slice, successors))
}

/// What a value slot names, collected from one walk.
#[derive(Debug, Clone)]
enum Named {
    Incarnation(ObjectId),
    Reading(ReadingSubject, i128),
    /// An amount, with the balance it moves when it moves one.
    Amount(Option<Track>),
}

/// What each value slot of `slice` names, its positional library cards being `ids`.
fn named_slots(slice: &RepetitionSlice, ids: &[ObjectId]) -> Vec<(Slot, Named)> {
    let mut slice = slice.clone();
    let mut named = Vec::new();
    value_slots(&mut slice, ids, |slot, track, subject, value| {
        named.push((
            slot,
            match subject {
                Subject::Incarnation(id) => Named::Incarnation(id),
                Subject::Reading(subject) => Named::Reading(subject.clone(), value.get()),
                Subject::Amount(_) => Named::Amount(track),
            },
        ));
    });
    named
}

/// How far each value slot moves from the template, recorded from `starts[0]`, to the
/// repetition starting at `starts[1]`, by its subject; `slices` are the template and its
/// identity-advanced copy, walked in parallel, with the template's slots and positional library
/// cards in `side` and the copy's in `advanced_ids`.
/// An amount a pushed triggered ability's quantity links moves by that quantity's difference
/// between the starts; any other amount stays, fixed by the repetition's draws or content.
fn subject_plan(
    side: &TemplateSide,
    slices: [&RepetitionSlice; 2],
    advanced_ids: &[ObjectId],
    measured: [&Footprint; 2],
    live: [&Footprint; 2],
    starts: [&GameState; 2],
) -> Result<Vec<Planned>, BatchRefusal> {
    const REFUSED: BatchRefusal = BatchRefusal::Unrepresentable;
    let advanced = named_slots(slices[1], advanced_ids);
    if side.slots.len() != advanced.len() {
        return Err(REFUSED);
    }
    let mut amount_shifts = linked_amount_shifts(slices, &side.ids, starts)?.into_iter();
    let amounts_stay = amount_shifts.len() == 0;
    // Each balance's shift so far from the amounts before a reading of it.
    let mut balance_shifts: Vec<(Balance, i128)> = Vec::new();
    let [from, to] = starts;
    // The absent rule: both present move by their difference, neither stays, one refuses.
    let differ = |a: Option<i128>, b: Option<i128>| match (a, b) {
        (Some(a), Some(b)) => Ok(b - a),
        (None, None) => Ok(0),
        (Some(_), None) | (None, Some(_)) => Err(REFUSED),
    };
    let len = |footprint: &Footprint, sequence: Sequence| {
        footprint
            .len(sequence)
            .map(|len| len as i128)
            .ok_or(REFUSED)
    };
    let start_difference =
        |sequence: Sequence| Ok(len(live[1], sequence)? - len(measured[1], sequence)?);
    // The id rule over a sequence: an index at or above the predecessor's start length was
    // appended by the predecessor or the repetition, and moves by the start-length difference.
    let index = |sequence: Sequence, value: i128| -> Result<i128, BatchRefusal> {
        if value >= len(measured[0], sequence)? {
            start_difference(sequence)
        } else {
            Ok(0)
        }
    };
    let incarnation = |state: &GameState, id: ObjectId| {
        state
            .objects
            .get(&id)
            .map(|obj| i128::from(obj.incarnation))
    };
    let mut registers = Vec::new();
    let plan = side
        .slots
        .iter()
        .zip(&advanced)
        .enumerate()
        .map(|(at, ((slot, template), (live_slot, advanced)))| {
            if slot != live_slot {
                return Err(REFUSED);
            }
            let by = match (template, advanced) {
                (Named::Incarnation(a), Named::Incarnation(b)) => {
                    differ(incarnation(from, *a), incarnation(to, *b))?
                }
                (Named::Amount(track), Named::Amount(_)) => {
                    let by = amount_shifts
                        .as_slice()
                        .first()
                        .filter(|(shifted, _)| *shifted == at)
                        .map(|&(_, by)| by);
                    let by = by.map_or(0, |by| {
                        amount_shifts.next();
                        by
                    });
                    if let (Some(Track::Moves(balance, sign)), true) = (track, by != 0) {
                        balance_shifts.push((balance.clone(), sign * by));
                    }
                    by
                }
                (Named::Reading(subject, value), Named::Reading(live_subject, _)) => {
                    match (subject, live_subject) {
                        (
                            ReadingSubject::Balance(balance, held),
                            ReadingSubject::Balance(live_balance, live_held),
                        ) => {
                            let shifted: i128 = balance_shifts
                                .iter()
                                .filter(|(moved, _)| moved == balance)
                                .map(|(_, by)| by)
                                .sum();
                            // CR 400.7: the live read names the live object's incarnation.
                            let live_held = match (balance, live_balance, *live_held) {
                                (Balance::Counters(a, _), Balance::Counters(b, _), Some(held)) => {
                                    let moved = i128::from(held)
                                        + differ(incarnation(from, *a), incarnation(to, *b))?;
                                    Some(u64::try_from(moved).map_err(|_| REFUSED)?)
                                }
                                (_, _, held) => held,
                            };
                            differ(balance.read(from, *held), live_balance.read(to, live_held))?
                                + shifted
                        }
                        (ReadingSubject::Sequence(sequence), ReadingSubject::Sequence(_))
                        | (ReadingSubject::Position(sequence, _), ReadingSubject::Position(..)) => {
                            index(*sequence, *value)?
                        }
                        (ReadingSubject::Count(count), ReadingSubject::Count(live_count)) => {
                            // CR 400.7: the live read names the live object's incarnation.
                            let live_count = match (count, live_count) {
                                (
                                    Count::AttackDeclarations(a, held),
                                    Count::AttackDeclarations(b, _),
                                ) => {
                                    let moved = i128::from(*held)
                                        + differ(incarnation(from, *a), incarnation(to, *b))?;
                                    Count::AttackDeclarations(
                                        *b,
                                        u64::try_from(moved).map_err(|_| REFUSED)?,
                                    )
                                }
                                _ => live_count.clone(),
                            };
                            differ(count.read(from), live_count.read(to))?
                        }
                        (ReadingSubject::Register(register), ReadingSubject::Register(_)) => {
                            // A later read reads the slice's own write, which stays.
                            if registers.contains(register) {
                                0
                            } else {
                                registers.push(*register);
                                differ(
                                    register.read(from).map(i128::from),
                                    register.read(to).map(i128::from),
                                )?
                            }
                        }
                        (ReadingSubject::Repetition, ReadingSubject::Repetition) => {
                            i128::from(live[1].repetition) - i128::from(measured[1].repetition)
                        }
                        // A reported amount would need the shift of what it reports.
                        (ReadingSubject::Reports, ReadingSubject::Reports) if amounts_stay => 0,
                        (ReadingSubject::Fixed, ReadingSubject::Fixed) => 0,
                        _ => return Err(REFUSED),
                    }
                }
                _ => return Err(REFUSED),
            };
            Ok(Planned { slot: *slot, by })
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Every linked amount found its slot.
    if amount_shifts.next().is_some() {
        return Err(REFUSED);
    }
    Ok(plan)
}

/// The nonzero shift of each amount slot of `slices[0]` (by walk index) a pushed triggered
/// ability's quantity links: the quantity on `starts[1]` for the moved ability less the
/// template's on `starts[0]`, signed as the amount moves, each matched to the first remaining
/// slot of its subject. `Err` where the slices push different abilities or a shift finds no slot.
fn linked_amount_shifts(
    slices: [&RepetitionSlice; 2],
    template_ids: &[ObjectId],
    starts: [&GameState; 2],
) -> Result<Vec<(usize, i128)>, BatchRefusal> {
    let pushed = |slice: &RepetitionSlice| -> Vec<(ObjectId, ResolvedAbility)> {
        slice
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                    StackEntryKind::TriggeredAbility { ability, .. } => {
                        Some((push.entry.id, (**ability).clone()))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    let (template, advanced) = (pushed(slices[0]), pushed(slices[1]));
    if template.len() != advanced.len() {
        return Err(BatchRefusal::Unrepresentable);
    }
    let value = |ability: &ResolvedAbility, state: &GameState| {
        trigger_quantity(&ability.effect, &[]).map(|(expr, sign, _)| {
            sign * i128::from(quantity::resolve_quantity(
                state,
                expr,
                ability.controller,
                ability.source_id,
            ))
        })
    };
    let rising: Vec<(ObjectId, &Effect, i128)> = template
        .iter()
        .zip(&advanced)
        .filter_map(|((id, a), (_, b))| {
            let rise = value(b, starts[1])? - value(a, starts[0])?;
            (rise != 0).then_some((*id, &a.effect, rise))
        })
        .collect();
    if rising.is_empty() {
        return Ok(Vec::new());
    }
    let acted_on = prediction_subjects(slices[0], starts[0]);
    let mut predicted: Vec<(AmountSubject, i128)> = rising
        .into_iter()
        .flat_map(|(id, effect, by)| {
            acted_on
                .get(&id)
                .and_then(|targets| trigger_quantity(effect, targets))
                .map(|(_, _, subjects)| subjects)
                .unwrap_or_default()
                .into_iter()
                .map(move |subject| (subject, by))
        })
        .collect();
    let mut shifts = Vec::new();
    for (index, subject) in slot_subjects(slices[0], template_ids)
        .into_iter()
        .enumerate()
    {
        if let Some(at) = subject.and_then(|subject| {
            predicted
                .iter()
                .position(|(predicted, _)| *predicted == subject)
        }) {
            shifts.push((index, predicted.swap_remove(at).1));
        }
    }
    if predicted.is_empty() {
        Ok(shifts)
    } else {
        Err(BatchRefusal::Unrepresentable)
    }
}

#[cfg(feature = "test-support")]
thread_local! {
    static GROUP_REFUSAL: std::cell::RefCell<Option<GroupRefusal>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "test-support")]
struct GroupRefusal {
    from_attempt: u32,
    attempts: u32,
    forced_at: Option<u64>,
}

/// From the `from_attempt`-th group certification attempt on this thread, each attempt certifies
/// against its second member's end with P1's life raised by 1, so it refuses.
#[cfg(feature = "test-support")]
pub fn arm_group_refusal(from_attempt: u32) {
    GROUP_REFUSAL.with(|armed| {
        *armed.borrow_mut() = Some(GroupRefusal {
            from_attempt,
            attempts: 0,
            forced_at: None,
        });
    });
}

/// Disarms [`arm_group_refusal`]: the live frame's outcome draw count at the first forced
/// refusal, if one was forced.
#[cfg(feature = "test-support")]
pub fn take_forced_group_refusal() -> Option<u64> {
    GROUP_REFUSAL.with(|armed| armed.borrow_mut().take().and_then(|armed| armed.forced_at))
}

/// Counts one certification attempt from `live`; whether it is forced to refuse.
#[cfg(feature = "test-support")]
fn forced_group_refusal(live: &GameState) -> bool {
    GROUP_REFUSAL.with(|armed| {
        let mut armed = armed.borrow_mut();
        let Some(armed) = armed.as_mut() else {
            return false;
        };
        armed.attempts += 1;
        let forced = armed.attempts >= armed.from_attempt;
        if forced && armed.forced_at.is_none() {
            armed.forced_at = Some(live.rng.outcome_draws());
        }
        forced
    })
}

/// The grouped re-base on frames: the template repetition `template` ([predecessor start, start, end])
/// re-based onto the repetition starting at `live[1]` after the one starting at `live[0]`, its
/// receipts replaced by the template's draws redrawn from `live[1]`'s generator.
#[cfg(feature = "test-support")]
pub fn grouped_rebase_for_tests(
    template: [&GameState; 3],
    live: [&GameState; 2],
) -> Result<RepetitionSlice, BatchRefusal> {
    let [predecessor, start, end] = template;
    let slice = slice_between(start, end).ok_or(BatchRefusal::StaleFrame)?;
    let footprint = Footprint::of(start, 1);
    let shape = Shape::of(&slice, &footprint.marks, &Marks::of(end))
        .ok_or(BatchRefusal::Unrepresentable)?;
    let mut rng = live[1].rng.clone();
    let draws = receipts(&slice)
        .map(|receipt| {
            let pre = rng.get_word_pos();
            let drawn = redraw(&receipt.drawn, &mut rng);
            Draw {
                drawn,
                pre,
                post: rng.get_word_pos(),
            }
        })
        .collect();
    let member = Member {
        start: start.clone(),
        end: end.clone(),
        slice,
        predecessor: Footprint::of(predecessor, 0),
        footprint,
        shape,
    };
    rebase(
        &member,
        &TemplateSide::of(&member),
        &Footprint::of(live[0], 0),
        live[1],
        &Footprint::of(live[1], 1),
        draws,
    )
    .map(|(slice, _)| slice)
}

/// `certify`'s leaf on `frames` and its object law.
#[cfg(feature = "test-support")]
pub fn certified_leaf_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
) -> Option<(GrowthLeaf, Option<ObjectLaw>)> {
    certify(frames, normalize, holder).map(|delta| (delta.leaf(), delta.object_law()))
}

/// The run `predicted_run` predicts on the slice from `a` to `b`: its member count and each
/// member's copies.
#[cfg(feature = "test-support")]
pub fn predicted_run_for_tests(a: &GameState, b: &GameState) -> Option<(usize, u64)> {
    predicted_run(a, &slice_between(a, b)?).map(|(run, copies)| (run.len(), copies))
}

/// What certification measured on edited frames, for rows that check its conditions apart.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertificationProbe {
    pub leaf: GrowthLeaf,
    pub condition_one: bool,
    pub certified: bool,
}

/// Certification over `frames` with `edit` applied to the second measured slice; `None` when the
/// two slices do not have one shape.
#[cfg(feature = "test-support")]
pub fn probe_certification_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
    edit: impl FnOnce(&mut RepetitionSlice),
) -> Option<CertificationProbe> {
    probe_certification(frames, &normalize, holder, Predictions::Enabled, edit)
}

/// [`probe_certification_for_tests`] with every differing amount left unpredicted.
#[cfg(feature = "test-support")]
pub fn probe_certification_without_predictions_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
) -> Option<CertificationProbe> {
    probe_certification(frames, &normalize, holder, Predictions::Disabled, |_| {})
}

#[cfg(feature = "test-support")]
fn probe_certification(
    frames: [&GameState; 3],
    normalize: &impl Fn(&GameState) -> GameState,
    holder: PlayerId,
    predictions: Predictions,
    edit: impl FnOnce(&mut RepetitionSlice),
) -> Option<CertificationProbe> {
    let measured = Measured::of(frames, normalize, holder, predictions, edit)?;
    let leaf = leaf_of(&measured.plan);
    let condition_one = measured.condition_one();
    let certified = measured.certified(frames, holder).is_some();
    Some(CertificationProbe {
        leaf,
        condition_one,
        certified,
    })
}

/// The slices the delta measured over `frames` predicts for the repetitions starting at each of
/// `starts`, in order and certified or not; `None` when the measured slices do not have one shape
/// or a prediction refuses.
#[cfg(feature = "test-support")]
pub fn predicted_slices_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
    starts: &[&GameState],
) -> Option<Vec<RepetitionSlice>> {
    let delta = Measured::of(frames, &normalize, holder, Predictions::Enabled, |_| {})?.delta_from(
        frames,
        Segment::default(),
        Settles::AtEachPoint,
    );
    let mut advancing = delta.advancing();
    starts
        .iter()
        .map(|start| advancing.advance(start).ok())
        .collect()
}

/// Condition 1's comparison of a predicted slice with the performed one: the performed slice's
/// offered values taken, then position equality.
#[cfg(feature = "test-support")]
pub fn condition_one_equal_for_tests(
    predicted: &RepetitionSlice,
    performed: &RepetitionSlice,
) -> bool {
    let mut predicted = predicted.clone();
    take_offered(&mut predicted, performed) && position_eq(&predicted, performed)
}

/// The linear trigger-quantity leaf's prediction for `expr` over `frames`.
#[cfg(feature = "test-support")]
pub fn linear_prediction_for_tests(
    expr: &QuantityExpr,
    frames: [&GameState; 3],
    controller: PlayerId,
    source: ObjectId,
) -> Option<i128> {
    linear_prediction(expr, frames, controller, source)
}

/// The repetition [`foreign_breakpoint`] names from the third of `frames` within `horizon`, once
/// they certify for `holder`; `None` when it names none.
#[cfg(feature = "test-support")]
pub fn foreign_breakpoint_for_tests(
    frames: [&GameState; 3],
    holder: PlayerId,
    horizon: u32,
) -> Option<u32> {
    let delta = certify(frames, GameState::clone, holder)?;
    match foreign_breakpoint(&delta, frames[2], horizon) {
        ForeignCrossing::At(repetition) => Some(repetition),
        ForeignCrossing::Unread | ForeignCrossing::Clear => None,
    }
}

/// The verdict the growth-read leaf reads.
#[cfg(feature = "test-support")]
pub fn growth_read_verdict_for_tests(
    frames: [&GameState; 3],
    normalize: impl Fn(&GameState) -> GameState,
    holder: PlayerId,
) -> ObjectGrowthVerdict {
    crate::game::engine::certify_object_growth_frames(frames, normalize, holder, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn a_laid_sum_is_the_walk_over_the_items_laid_before_it() {
        use Item::{Member, Rest};
        let items = [
            Member(Part::Push, 2),
            Member(Part::Push, 1),
            Rest(0),
            Member(Part::Defer, 1),
            Rest(1),
            Member(Part::Opening, 0),
            Member(Part::Withdraw, 1),
            Member(Part::Block, 1),
            Member(Part::Block, 2),
        ];
        let object = SeqKey::Alloc(Allocator::Object);
        let stack = SeqKey::Len(Sequence::Stack);
        let added: Additions = [
            ((Rest(0), object), 2),
            ((Rest(1), stack), 1),
            ((Member(Part::Push, 0), object), 1),
            ((Member(Part::Push, 1), object), 3),
            ((Member(Part::Block, 0), stack), -1),
            ((Member(Part::Defer, 0), SeqKey::Read(0)), 5),
            ((Member(Part::Withdraw, 0), object), 4),
        ]
        .into_iter()
        .collect();
        let keys = [
            stack,
            object,
            SeqKey::Read(0),
            SeqKey::Alloc(Allocator::Timestamp),
        ];
        for (kinds, pinned) in [(&[][..], 8), (&[1, 0, 1][..], 10)] {
            let sums = LaidSums::of(&added, &items, kinds);
            let walk = |item: Item, key: SeqKey| {
                let at = items.iter().position(|laid| *laid == item)?;
                Some(
                    items[..at]
                        .iter()
                        .map(|laid| level(&added, (LaidSums::kind(kinds, *laid), key)))
                        .sum::<i128>(),
                )
            };
            for item in items.iter().copied().chain([Rest(9)]) {
                for key in keys {
                    assert_eq!(sums.before(item, key), walk(item, key), "{item:?} {key:?}");
                }
            }
            assert_eq!(sums.before(Member(Part::Block, 2), object), Some(pinned));
            assert_eq!(sums.before(Rest(9), object), None);
            assert_eq!(
                sums.before(Rest(1), SeqKey::Alloc(Allocator::Timestamp)),
                Some(0)
            );
        }
    }

    /// A multiplying segment repeats only where every watch's margins stay equal and no life
    /// charge or growth moves; a boundary offset certification fixed is not read.
    #[test]
    fn a_multiplying_segment_repeats_only_where_no_quantity_moves() {
        let segment = |watches: Option<Vec<SampledWatch>>, charge| Segment {
            holder: PlayerId(0),
            loss: PeriodicDelta {
                seat_life_charge: vec![(PlayerId(1), charge)],
                ..Default::default()
            },
            watches,
        };
        let watch = |margins, offsets| {
            Some(vec![SampledWatch {
                comparator: Comparator::GE,
                margins,
                offsets,
            }])
        };
        let legs = [
            ("G-shaped", watch([0, 0, 0], vec![[1, 1], [0, 0]]), 0, true),
            (
                "interior crossing",
                watch([0, 0, 0], vec![[-1, -1]]),
                0,
                true,
            ),
            ("moving margins", watch([3, 4, 5], vec![[0, 0]]), 0, false),
            ("life charge", watch([0, 0, 0], vec![[0, 0]]), 2, false),
            ("no watches", None, 0, false),
        ];
        for (name, watches, charge, repeats) in legs {
            assert_eq!(segment(watches, charge).repeats(), repeats, "{name}");
        }
    }

    /// CR 608.2c: the chain's tracked set is between-resolution residue, while the arena stays
    /// compared.
    #[test]
    fn repetition_ignores_the_chain_tracked_set_but_not_the_arena() {
        let base = GameState::new_two_player(7);
        let mut chain = base.clone();
        chain.chain_tracked_set_id = Some(crate::types::identifiers::TrackedSetId(3));
        assert!(repetition_states_equal(&base, &chain));
        let mut arena = base.clone();
        arena.next_tracked_set_id += 1;
        assert!(!repetition_states_equal(&base, &arena));
    }

    /// CR 704.5a + CR 732.2a: the foreign scope names the holder's elimination, not an
    /// opponent's, which `Every` names first.
    #[test]
    fn the_foreign_scope_names_only_the_holders_elimination() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 7);
        state.players[0].life = 5;
        state.players[1].life = 2;
        let segment = Segment {
            holder: PlayerId(0),
            loss: PeriodicDelta {
                delta: ResourceVector {
                    life: BTreeMap::from([(PlayerId(0), -1), (PlayerId(1), -1)]),
                    ..Default::default()
                },
                ..Default::default()
            },
            watches: Some(Vec::new()),
        };
        let read = |crossings| steady_breakpoint(&[], &segment, &state, 20, crossings);
        assert_eq!(read(Crossings::Every), Some(2));
        assert_eq!(read(Crossings::Foreign(PlayerId(0))), Some(5));
        assert_eq!(read(Crossings::Foreign(PlayerId(1))), Some(2));
    }

    /// CR 121.4 + CR 701.17b + CR 101.3: under the foreign scope a card from an exhausted library
    /// leaves the positional walk unless it is the holder's draw.
    #[test]
    fn the_foreign_positional_walk_ends_only_at_the_holders_draw() {
        let mut state = GameState::new_two_player(7);
        for n in 0..2 {
            crate::game::zones::create_object(
                &mut state,
                CardId(n),
                PlayerId(0),
                "Grizzly Bears".to_string(),
                Zone::Library,
            );
        }
        let card = |owner, landing| Positional {
            owner: PlayerId(owner),
            order: PositionOrder::Library,
            index: 0,
            id: ObjectId(900),
            incarnation: 0,
            timestamp: 0,
            landing,
            departure: match landing {
                Zone::Hand => crate::analysis::resource::LibraryDeparture::Draw,
                _ => crate::analysis::resource::LibraryDeparture::Mill,
            },
        };
        let read = |cards: &[Positional], crossings| {
            positional_crossing(cards, &state, 20, crossings).first_stop()
        };
        let foreign = Crossings::Foreign(PlayerId(0));
        // P1's library is empty: its draw ends P1, and its mill mills nothing.
        for landing in [Zone::Hand, Zone::Graveyard] {
            assert_eq!(read(&[card(1, landing)], Crossings::Every), Some(1));
            assert_eq!(read(&[card(1, landing)], foreign), None);
        }
        assert_eq!(
            read(&[card(1, Zone::Hand)], Crossings::Foreign(PlayerId(1))),
            Some(1)
        );
        // P0 draws its two cards, then draws from an empty library.
        let both = [card(1, Zone::Hand), card(0, Zone::Hand)];
        assert_eq!(read(&both, Crossings::Every), Some(1));
        assert_eq!(read(&both, foreign), Some(3));
        assert_eq!(read(&[card(0, Zone::Graveyard)], foreign), None);
    }

    /// CR 701.17a + CR 121.1: Glowing One ("Whenever a player mills a nonland card, you gain 1
    /// life.") ends the walk at a milled Grizzly Bears and not at a drawn one.
    #[test]
    fn only_a_mill_fires_a_milled_observer_on_the_walk() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::ability::AbilityKind;
        use crate::types::phase::Phase;
        let db = crate::test_support::shared_card_db();
        // Wand of Vertebrae's "{T}: Mill a card." and Archivist's "{T}: Draw a card.", recorded.
        let walk = |mover: &str, glowing: bool| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            if glowing {
                scenario.add_real_card(P0, "Glowing One", Zone::Battlefield, db);
            }
            let source = scenario.add_real_card(P0, mover, Zone::Battlefield, db);
            let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
            let mut runner = scenario.build();
            let index = (runner.state().objects[&source].abilities.iter())
                .position(|a| a.kind == AbilityKind::Activated)
                .expect("the tap ability");
            let before = runner.state().clone();
            runner.activate(source, index).resolve();
            let slice = slice_between(&before, runner.state()).expect("one turn");
            let moved: Vec<_> = (positional_cards(&slice, &before).0.iter())
                .map(|card| (card.id == bears, card.landing))
                .collect();
            (moved, measured_walk(&before, &slice).end)
        };
        assert_eq!(
            walk("Wand of Vertebrae", true),
            (vec![(true, Zone::Graveyard)], Some(1)),
            "milled beside Glowing One"
        );
        assert_eq!(
            walk("Wand of Vertebrae", false),
            (vec![(true, Zone::Graveyard)], None),
            "milled alone"
        );
        assert_eq!(
            walk("Archivist", true),
            (vec![(true, Zone::Hand)], None),
            "drawn beside Glowing One"
        );
    }

    /// CR 732.2a: what a prompt offers is taken from the second repetition, not advanced, and a
    /// prompt that offers anything is not one a repetition boundary may hold.
    #[test]
    fn a_prompt_offer_is_taken_from_the_second_repetition() {
        use crate::types::game_state::PayCostKind;
        let pay = |choices: Vec<u64>| WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::Discard,
            choices: choices.into_iter().map(ObjectId).collect(),
            count: 1,
            min_count: 1,
            resume: CostResume::Resolution,
        };
        let slice = |resulting: WaitingFor| {
            let mut journal = ResolvedRulesJournal::default();
            let start = JournalLengths::of(&journal);
            let cause = journal.begin_proposal().expect("the journal has room");
            journal
                .record_prompt_transition(ResolvedPromptTransitionCommand {
                    transition: ResolvedPromptTransition::Prompt {
                        expected_old: WaitingFor::Priority {
                            player: PlayerId(0),
                        },
                        resulting,
                    },
                    cause,
                })
                .expect("the transition records");
            RepetitionSlice::appended(&journal, start)
        };
        let second = slice(pay(vec![30, 31]));
        let mut first = slice(pay(vec![20]));
        assert_ne!(first, second, "reach: the offers differ");
        assert!(take_offered(&mut first, &second));
        assert_eq!(first, second);
        let mut offerless = slice(WaitingFor::Priority {
            player: PlayerId(1),
        });
        assert!(
            !take_offered(&mut offerless, &second),
            "an offer the slice does not hold refuses"
        );

        let (mut state, _) = board();
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(offers_nothing(&state));
        state.waiting_for = pay(vec![20]);
        assert!(!offers_nothing(&state));
    }

    /// An operand walk over a slice's copy copies each entry it visits and leaves the entries the
    /// slice was cut from as recorded.
    #[test]
    fn an_operand_walk_over_a_slice_copy_never_writes_through() {
        let mut journal = ResolvedRulesJournal::default();
        journal.begin_proposal().expect("the journal has room");
        let start = JournalLengths::of(&journal);
        for _ in 0..3 {
            journal.begin_proposal().expect("the journal has room");
        }
        let source = RepetitionSlice::appended(&journal, start);
        let ids = |slice: &RepetitionSlice| {
            let mut entries = slice.entries.clone();
            let mut out = Vec::new();
            entries.operands(&mut |operand| {
                if let Operand::Id(_, id) = operand {
                    out.push(*id);
                }
            });
            out
        };
        let recorded_ids = ids(&source);
        let recorded: Vec<ResolvedCommandJournalEntry> = source
            .entries
            .iter()
            .map(|entry| (**entry).clone())
            .collect();

        let mut walked = source.clone();
        let mut visited = 0;
        walked.operands(&mut |operand| {
            if let Operand::Id(_, id) = operand {
                *id += 1000;
                visited += 1;
            }
        });

        assert!(visited > 0 && !recorded_ids.is_empty());
        let after: Vec<ResolvedCommandJournalEntry> = source
            .entries
            .iter()
            .map(|entry| (**entry).clone())
            .collect();
        assert_eq!(after, recorded);
        assert_eq!(ids(&source), recorded_ids);
        for (walked, source) in walked.entries.iter().zip(&source.entries) {
            assert!(!Arc::ptr_eq(walked, source));
            assert_eq!(walked.ordinal.0, source.ordinal.0 + 1000);
        }
    }

    fn board() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(7);
        let bear = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        (state, bear)
    }

    fn rendered(value: &mut impl AdvanceOperands) -> Vec<String> {
        let number = |value: &ReadingRef<'_>| match value {
            ReadingRef::U32(v) => u64::from(**v),
            ReadingRef::U64(v) => **v,
            ReadingRef::Usize(v) => **v as u64,
            ReadingRef::I32(v) => **v as u64,
            ReadingRef::I64(v) => **v as u64,
        };
        let mut out = Vec::new();
        value.operands(&mut |operand| {
            out.push(match operand {
                Operand::Id(allocator, v) => format!("Id({allocator:?}, {v})"),
                Operand::Object(id, _) => format!("Object({})", id.0),
                Operand::Incarnation(id, v) => format!("Incarnation({}, {v})", id.0),
                Operand::Reading(subject, v) => format!("Reading({subject:?}, {})", number(&v)),
                Operand::Amount(subject, v) => format!("Amount({subject:?}, {})", number(&v)),
                Operand::CardSnapshot(id) => format!("CardSnapshot({})", id.0),
                Operand::CardSnapshotEnd(record) => {
                    format!("CardSnapshotEnd({})", record.object_id.0)
                }
                Operand::IdSorted(_)
                | Operand::Offered(_)
                | Operand::Receipt(_)
                | Operand::ListOpen
                | Operand::List(_)
                | Operand::SourceRead(_) => return,
            })
        });
        out
    }

    fn counter(object: u64, cause: u64) -> ResolvedObjectCounterCommand {
        ResolvedObjectCounterCommand {
            object: ObjectIncarnationRef::of(ObjectId(object), 2),
            counter_type: crate::types::counter::CounterType::Plus1Plus1,
            expected_old: 3,
            edit: ResolvedObjectCounterEdit::Add {
                actor: PlayerId(0),
                count: 1,
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(cause)),
        }
    }

    fn tap(object: u64, cause: u64) -> ResolvedObjectEditCommand {
        ResolvedObjectEditCommand {
            object: ObjectIncarnationRef::of(ObjectId(object), 0),
            edit: ResolvedObjectEdit::Status {
                status: crate::types::resolved_commands::ResolvedObjectStatus::Tapped,
                expected_old: false,
                new: true,
            },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(cause)),
        }
    }

    #[test]
    fn the_walker_classifies_each_operand_of_a_command() {
        assert_eq!(
            rendered(&mut counter(5, 10)),
            [
                "Incarnation(5, 2)",
                "Object(5)",
                "Reading(Balance(Counters(ObjectId(5), Plus1Plus1), Some(2)), 3)",
                "Amount(Balance(Counters(ObjectId(5), Plus1Plus1), 1), 1)",
                "Id(CommandOrdinal, 10)",
            ]
        );
        let mut removal = counter(5, 10);
        removal.edit = ResolvedObjectCounterEdit::Remove { count: 1 };
        assert_eq!(
            rendered(&mut removal)[3],
            "Amount(Balance(Counters(ObjectId(5), Plus1Plus1), -1), 1)"
        );
        let mut unit = crate::types::mana::ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(40),
            false,
            Vec::new(),
        );
        unit.pip_id = ManaPipId(7);
        let mut insert = ResolvedManaInsertCommand {
            player: PlayerId(0),
            unit,
            producer: RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(4)),
        };
        assert_eq!(
            rendered(&mut insert),
            ["Object(40)", "Id(Pip, 7)", "Id(NodeOrdinal, 4)"]
        );
    }

    /// CR 113.2c + CR 609.4b: an announced grant's payment rider names its installing effect
    /// and its recipient, so both advance with the repetition like the record's other ids.
    #[test]
    fn a_granted_activation_payment_advances_its_effect_and_recipient() {
        let mut snapshot = GrantedActivationPaymentSnapshot {
            spending: GrantedActivationManaSpending {
                grant: ActivatedAbilityGrant {
                    transient_id: 9,
                    mod_index: 1,
                    recipient: ObjectIncarnationRef::of(ObjectId(5), 2),
                    beneficiary: PlayerId(0),
                },
                concession: crate::types::ability::ManaSpendConcession {
                    input_type: Some(crate::types::mana::ManaType::Blue),
                    permission: crate::types::ability::ManaSpendPermission::AnyColor,
                },
            },
            ability_tag: None,
            mana_color_constraint: Default::default(),
        };
        let expected = ["Id(ContinuousEffect, 9)", "Incarnation(5, 2)", "Object(5)"];
        assert_eq!(rendered(&mut snapshot), expected);
        let mut context = SpellContext {
            granted_activation_mana_spending: Some(Box::new(snapshot)),
            ..Default::default()
        };
        assert_eq!(rendered(&mut context), expected);
    }

    fn amount_subjects(value: &mut impl AdvanceOperands) -> Vec<AmountSubject> {
        let mut out = Vec::new();
        value.operands(&mut |operand| {
            if let Operand::Amount(subject, _) = operand {
                out.push(subject);
            }
        });
        out
    }

    /// CR 119.3 + CR 122.1 + CR 120.1: each recorded amount names the balance it moves, with its
    /// sign, or the recipient of the damage it deals.
    #[test]
    fn every_amount_names_its_subject() {
        use crate::types::player::PlayerCounterKind;
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let mut edits = [
            ResolvedPlayerEdit::Life { delta: 2 },
            ResolvedPlayerEdit::Energy { delta: 1 },
            ResolvedPlayerEdit::Counter {
                kind: PlayerCounterKind::Poison,
                delta: 1,
            },
        ]
        .map(|edit| ResolvedPlayerEditCommand {
            player: p1,
            edit,
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(1)),
        });
        let players: Vec<AmountSubject> = edits.iter_mut().flat_map(amount_subjects).collect();
        assert_eq!(
            players,
            [
                AmountSubject::Balance(Balance::Life(p1), 1),
                AmountSubject::Balance(Balance::Energy(p1), 1),
                AmountSubject::Balance(Balance::PlayerCounters(p1, PlayerCounterKind::Poison), 1),
            ]
        );
        let mut removal = counter(5, 10);
        removal.edit = ResolvedObjectCounterEdit::Remove { count: 1 };
        let p1p1 = |sign| {
            AmountSubject::Balance(
                Balance::Counters(ObjectId(5), crate::types::counter::CounterType::Plus1Plus1),
                sign,
            )
        };
        assert_eq!(amount_subjects(&mut counter(5, 10)), [p1p1(1)]);
        assert_eq!(amount_subjects(&mut removal), [p1p1(-1)]);
        for target in [TargetRef::Player(p1), TargetRef::Object(ObjectId(5))] {
            let mut record = DamageRecord {
                source_id: ObjectId(3),
                target: target.clone(),
                amount: 2,
                ..Default::default()
            };
            assert_eq!(
                amount_subjects(&mut record),
                [AmountSubject::Damage(target)]
            );
        }
        let mut combat = AssignedCombatDamage {
            source: ObjectIncarnationRef::of(ObjectId(3), 0),
            target: AssignedDamageRecipient::Player(p0),
            amount: 2,
        };
        assert_eq!(
            amount_subjects(&mut combat),
            [AmountSubject::Damage(TargetRef::Player(p0))]
        );
        combat.target = AssignedDamageRecipient::Object(ObjectIncarnationRef::of(ObjectId(5), 1));
        assert_eq!(
            amount_subjects(&mut combat),
            [AmountSubject::Damage(TargetRef::Object(ObjectId(5)))]
        );
    }

    fn life(player: u8) -> AmountSubject {
        AmountSubject::Balance(Balance::Life(PlayerId(player)), 1)
    }

    /// Aetherflux Reservoir ("Whenever you cast a spell, you gain 1 life for each spell you've
    /// cast this turn.") predicts its controller's gain, which never covers another seat's.
    #[test]
    fn a_prediction_covers_only_its_own_subjects_amount() {
        assert_eq!(
            covered(&[(life(1), 1)], vec![(life(0), 1)]),
            Vec::<usize>::new()
        );
        assert_eq!(covered(&[(life(0), 1)], vec![(life(0), 1)]), [0]);
        assert_eq!(
            covered(&[(life(0), 2)], vec![(life(0), 1)]),
            Vec::<usize>::new()
        );
        let placed = AmountSubject::Balance(
            Balance::Counters(ObjectId(5), crate::types::counter::CounterType::Plus1Plus1),
            1,
        );
        let removed = AmountSubject::Balance(
            Balance::Counters(ObjectId(5), crate::types::counter::CounterType::Plus1Plus1),
            -1,
        );
        assert_eq!(
            covered(&[(removed, 1)], vec![(placed, 1)]),
            Vec::<usize>::new()
        );
    }

    /// Batroc the Leaper ("When Batroc enters, he deals damage equal to his power to each of up to
    /// X targets, where X is the number of times he was kicked."): one prediction per recipient,
    /// and a prediction covers one amount.
    #[test]
    fn each_prediction_covers_one_amount_of_each_subject_it_names() {
        assert_eq!(
            covered(&[(life(0), 1), (life(0), 1)], vec![(life(0), 1)]),
            [0]
        );
        let damage = Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        };
        let recipients = [
            TargetRef::Player(PlayerId(1)),
            TargetRef::Player(PlayerId(2)),
        ];
        let (_, sign, subjects) = trigger_quantity(&damage, &recipients).expect("a damage amount");
        assert_eq!(
            subjects,
            recipients
                .iter()
                .cloned()
                .map(AmountSubject::Damage)
                .collect::<Vec<_>>()
        );
        let predicted: Vec<(AmountSubject, i128)> = subjects
            .iter()
            .cloned()
            .map(|subject| (subject, sign))
            .collect();
        assert_eq!(covered(&predicted, predicted.clone()), [0, 1]);
    }

    /// A gain whose reach answers nothing names no subject, so it predicts no amount.
    #[test]
    fn a_trigger_acting_on_nothing_names_no_subject() {
        let gain = Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        };
        assert_eq!(
            trigger_quantity(&gain, &[]).map(|(_, sign, subjects)| (sign, subjects)),
            Some((1, Vec::new()))
        );
        assert_eq!(
            trigger_quantity(&gain, &[TargetRef::Player(PlayerId(0))])
                .map(|(_, _, subjects)| subjects),
            Some(vec![life(0)])
        );
    }

    /// Hellkite Charger's attack shape, as Firebender Ascension's observer reads it: a
    /// trigger of the attacker reaches the stack, its body a filler ability (`Effect::Draw`).
    #[test]
    fn a_triggered_ability_event_and_its_causes_are_walked() {
        let charger = ObjectId(5);
        let attack = || GameEvent::AttackersDeclared {
            attacker_ids: vec![charger],
            defending_player: PlayerId(1),
            attacks: vec![(charger, AttackTarget::Player(PlayerId(1)))],
            declaration_records: Vec::new(),
        };
        let mut triggered = GameEvent::AbilityTriggered {
            stack_entry: Some(ObjectId(8)),
            source_id: charger,
            controller: PlayerId(0),
            origin: crate::types::events::TriggeredAbilityOrigin::SourceAbility,
            causes: vec![attack()],
        };
        assert_eq!(
            rendered(&mut triggered),
            ["Object(8)", "Object(5)", "Object(5)", "Object(5)"]
        );

        let mut context = PendingTriggerContext::single(PendingTrigger::ordinary(
            charger,
            PlayerId(0),
            None,
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
                Vec::new(),
                charger,
                PlayerId(0),
            )),
            1,
        ));
        let without = rendered(&mut context);
        context.causes = vec![attack()];
        let with = rendered(&mut context);
        assert_eq!(with[..without.len()], without[..]);
        assert_eq!(with[without.len()..], ["Object(5)", "Object(5)"]);
    }

    /// Frames before and after a repetition that minted three objects and four journal entries.
    fn stride_frames() -> (GameState, GameState) {
        let mut s1 = GameState::new_two_player(7);
        s1.next_object_id = 40;
        for _ in 0..10 {
            s1.resolved_rules_journal.begin_proposal().unwrap();
        }
        let mut s2 = s1.clone();
        s2.next_object_id = 43;
        for _ in 0..4 {
            s2.resolved_rules_journal.begin_proposal().unwrap();
        }
        (s1, s2)
    }

    #[test]
    fn minted_operands_advance_by_the_stride_and_older_ones_stay() {
        let (s1, s2) = stride_frames();
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        let start = Rebase::steady(&Marks::of(&s1), &strides);
        let advanced = |mut commands: (ResolvedObjectEditCommand, ResolvedObjectCounterCommand)| {
            let mut advance = |operand: Operand<'_>| match operand {
                Operand::Id(allocator, value) => start.advance(allocator, value).unwrap(),
                Operand::Object(id, _) => start.advance(Allocator::Object, &mut id.0).unwrap(),
                Operand::Incarnation(..)
                | Operand::Reading(..)
                | Operand::Amount(..)
                | Operand::CardSnapshot(_)
                | Operand::CardSnapshotEnd(_)
                | Operand::IdSorted(_)
                | Operand::Offered(_)
                | Operand::Receipt(_)
                | Operand::ListOpen
                | Operand::List(_)
                | Operand::SourceRead(_) => {}
            };
            commands.0.operands(&mut advance);
            commands.1.operands(&mut advance);
            commands
        };
        // The minted Treasure (41) and the repetition's own proposal (10) advance; the older
        // creature (5) and the earlier proposal (2) stay.
        assert_eq!(
            advanced((tap(41, 10), counter(5, 2))),
            (tap(44, 14), counter(5, 2))
        );
        // One stride below the mark the repetition before minted it (38, proposal 7): carried.
        assert_eq!(
            advanced((tap(38, 7), counter(36, 5))),
            (tap(41, 11), counter(36, 5))
        );
        assert_ne!(
            advanced((tap(41, 10), counter(5, 2))),
            (tap(45, 14), counter(5, 2)),
            "an off-stride minted id"
        );
    }

    /// An effect a repetition installs advances its id and its termination group by their
    /// strides, while an older effect the repetition ends keeps its id.
    #[test]
    fn a_minted_continuous_effect_advances_and_an_older_retired_one_stays() {
        use crate::types::ability::{Duration, TargetFilter};
        use crate::types::game_state::EndEffectPermission;
        use crate::types::mana::ManaCost;
        let mut s1 = GameState::new_two_player(7);
        let older = s1
            .add_transient_continuous_effect(
                ObjectId(1),
                PlayerId(0),
                Duration::UntilEndOfTurn,
                TargetFilter::SpecificObject { id: ObjectId(1) },
                vec![],
                None,
            )
            .expect("an untimed effect begins");
        s1.next_continuous_effect_id += 10;
        s1.next_timestamp += 10;
        s1.next_end_effect_group_id = 5;
        let mut s2 = s1.clone();
        let group = s2.next_end_effect_group();
        let minted = s2
            .add_transient_continuous_effect_with_end_permission(
                ObjectId(1),
                PlayerId(0),
                Duration::UntilEndOfTurn,
                TargetFilter::SpecificObject { id: ObjectId(1) },
                vec![],
                None,
                EndEffectPermission {
                    group,
                    cost: ManaCost::zero(),
                },
            )
            .expect("an untimed effect begins");
        assert!(s2.retire_and_journal_continuous_effects(|_, effect| effect.id == older));
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        let start = Rebase::steady(&Marks::of(&s1), &strides);
        let mut slice = slice_between(&s1, &s2).expect("one turn");
        slice.operands(&mut |operand| match operand {
            Operand::Id(allocator, value) => start.advance(allocator, value).unwrap(),
            Operand::Object(id, _) => start.advance(Allocator::Object, &mut id.0).unwrap(),
            Operand::Incarnation(..)
            | Operand::Reading(..)
            | Operand::Amount(..)
            | Operand::CardSnapshot(_)
            | Operand::CardSnapshotEnd(_)
            | Operand::IdSorted(_)
            | Operand::Offered(_)
            | Operand::Receipt(_)
            | Operand::ListOpen
            | Operand::List(_)
            | Operand::SourceRead(_) => {}
        });
        let edits: Vec<ResolvedContinuousEffectEdit> = slice
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::ContinuousEffect(edit)) => Some(edit.as_ref().clone()),
                _ => None,
            })
            .collect();
        let [ResolvedContinuousEffectEdit::Install(install), ResolvedContinuousEffectEdit::Retire(retire)] =
            edits.as_slice()
        else {
            panic!("reach: the slice installs one effect and retires one, found {edits:?}");
        };
        assert_eq!(install.effect.id, minted + 1);
        assert_eq!(
            install
                .effect
                .end_permission
                .as_ref()
                .map(|permission| permission.group),
            Some(crate::types::game_state::EndEffectGroupId(group.0 + 1))
        );
        assert_eq!(
            (
                install.resulting_next_continuous_effect_id,
                install.resulting_next_end_effect_group_id
            ),
            (
                s2.next_continuous_effect_id + 1,
                s2.next_end_effect_group_id + 1
            )
        );
        assert_eq!(
            retire
                .effects
                .iter()
                .map(|effect| effect.id)
                .collect::<Vec<_>>(),
            vec![older]
        );
    }

    #[test]
    fn strides_measure_each_mark_and_the_serial_in_steps() {
        let (mut s1, mut s2) = stride_frames();
        s1.next_interaction_serial = "8".to_string();
        s2.next_interaction_serial = "12".to_string();
        s2.next_timestamp = s1.next_timestamp + 2;
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        assert_eq!(strides.numeric[&Allocator::Object], 3);
        assert_eq!(strides.numeric[&Allocator::CommandOrdinal], 4);
        assert_eq!(strides.numeric[&Allocator::Timestamp], 2);
        assert_eq!(strides.numeric[&Allocator::DrawSequenceFrame], 0);
        assert_eq!(strides.interaction_serial, 4);

        let mut s3 = s2.clone();
        Marks::of(&s2)
            .restore_advanced(&strides, &mut s3)
            .expect("no rollover");
        assert_eq!(s3.next_object_id, 46);
        assert_eq!(s3.next_timestamp, s2.next_timestamp + 2);
        assert_eq!(s3.next_interaction_serial, "16");

        let refused = |edit: fn(&mut GameState)| {
            let mut s2 = s2.clone();
            edit(&mut s2);
            Strides::measure(&s1, &s2)
        };
        assert_eq!(refused(|s| s.interaction_generation += 1), None);
        assert_eq!(
            refused(|s| s.next_interaction_serial = "7".to_string()),
            None
        );
        assert_eq!(
            refused(|s| s.next_interaction_serial = "08".to_string()),
            None
        );
        assert_eq!(refused(|s| s.next_object_id = 39), None);

        let mut full = s2.clone();
        full.next_interaction_serial = "9".repeat(32);
        assert_eq!(
            Marks::of(&full).restore_advanced(&strides, &mut s3),
            None,
            "the serial would roll over into the next generation"
        );
    }

    #[test]
    fn strides_are_steady_only_when_both_pairs_move_alike() {
        let (s0, s1) = stride_frames();
        let mut s2 = s1.clone();
        s2.next_object_id = 46;
        for _ in 0..4 {
            s2.resolved_rules_journal.begin_proposal().unwrap();
        }
        let steady_from = |first_mark: u64| {
            let mut s0 = s0.clone();
            s0.next_object_id = first_mark;
            Strides::steady([&s0, &s1, &s2])
        };
        let strides = steady_from(40).expect("both pairs mint three objects");
        assert_eq!(strides.numeric[&Allocator::Object], 3);
        // 40, minted before s₀ = 41, would sit in slice₂'s window [40, 43).
        assert_eq!(steady_from(41), None);
        // 39, minted in s₀→s₁, would sit below that window and stay.
        assert_eq!(steady_from(39), None);

        let mut carried = 40;
        Rebase::steady(
            &Marks::of(&s1),
            &Strides::measure(&s1, &s2).expect("every mark moved forward"),
        )
        .advance(Allocator::Object, &mut carried)
        .expect("no overflow");
        assert_eq!(
            carried, 43,
            "the window admits 40 when nothing checks the strides"
        );

        let (mut s0, mut s1, mut s2) = (s0.clone(), s1.clone(), s2.clone());
        s0.next_interaction_serial = "1".to_string();
        s1.next_interaction_serial = "3".to_string();
        s2.next_interaction_serial = "4".to_string();
        assert!(
            Strides::steady([&s0, &s1, &s2]).is_some(),
            "the serial is exempt"
        );
    }

    /// A tracked-set rewrite's minted set advances by the stride while the placeholder
    /// `TrackedSetId(0)` stays, and a member that is a moved positional card becomes its
    /// successor, its origin's incarnation advanced with it.
    #[test]
    fn a_tracked_set_rewrite_advances_its_minted_set_and_its_moved_members() {
        use crate::types::ability::ThisWayCause;
        use crate::types::identifiers::TrackedSetId;
        let mut s1 = GameState::new_two_player(7);
        s1.next_tracked_set_id = 1;
        let mut s2 = s1.clone();
        s2.next_tracked_set_id = 2;
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");
        assert_eq!(
            strides.numeric[&Allocator::TrackedSet],
            1,
            "reach: a nonzero stride"
        );

        let (card, successor) = (ObjectId(30), ObjectId(31));
        let mut recorded = s1.clone();
        for set in [TrackedSetId(0), TrackedSetId(1)] {
            crate::game::ledger::rewrite_tracked_set(&mut recorded, set, |row| {
                row.members = Some(vec![card]);
                row.causes = Some(vec![(card, ThisWayCause::Exiled)]);
                row.origins = Some(vec![(
                    card,
                    TrackedMemberOrigin {
                        departed_from: Zone::Library,
                        departure_incarnation: 0,
                    },
                )]);
            });
        }
        let template = slice_between(&s1, &recorded).expect("one turn");
        let positional = |id, incarnation| Positional {
            owner: PlayerId(0),
            order: PositionOrder::Library,
            index: 0,
            id,
            incarnation,
            timestamp: 0,
            landing: Zone::Exile,
            departure: crate::analysis::resource::LibraryDeparture::Mill,
        };
        let advanced = advance_identities(
            &template,
            &Rebase::steady(&Marks::of(&s1), &strides),
            &[(positional(card, 0), positional(successor, 3))],
            &[],
            &[],
            &s2,
        )
        .expect("representable");
        let rewrites: Vec<_> = advanced
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                    edit: ResolvedLedgerEdit::TrackedSet { set, resulting, .. },
                    ..
                })) => Some((set.0, resulting.as_ref().clone())),
                _ => None,
            })
            .collect();
        let row = TrackedSetRow {
            members: Some(vec![successor]),
            causes: Some(vec![(successor, ThisWayCause::Exiled)]),
            origins: Some(vec![(
                successor,
                TrackedMemberOrigin {
                    departed_from: Zone::Library,
                    departure_incarnation: 3,
                },
            )]),
            participants: None,
        };
        assert_eq!(rewrites, vec![(0, row.clone()), (2, row)]);
    }

    /// A repetition that mills the top card and tracks it with a kept card, whose next top card's
    /// id sorts before the kept card's, advances to the next repetition's slice.
    #[test]
    fn a_measured_advance_restores_the_tracked_set_row_id_order() {
        use crate::types::identifiers::TrackedSetId;
        let card = |state: &mut GameState, zone| {
            crate::game::zones::create_object(
                state,
                CardId(1),
                PlayerId(0),
                "Forest".to_string(),
                zone,
            )
        };
        let mut s0 = GameState::new_two_player(7);
        let successor = card(&mut s0, Zone::Library);
        let kept = card(&mut s0, Zone::Graveyard);
        let milled = card(&mut s0, Zone::Library);
        *s0.library_of_mut(PlayerId(0)) = [milled, successor].into_iter().collect();
        s0.next_tracked_set_id = 1;
        let repeat = |state: &GameState| {
            let mut next = state.clone();
            let top = next.library_of(PlayerId(0))[0];
            crate::game::zones::move_to_zone(&mut next, top, Zone::Graveyard, &mut Vec::new());
            let set = TrackedSetId(next.next_tracked_set_id);
            next.next_tracked_set_id += 1;
            crate::game::ledger::rewrite_tracked_set(&mut next, set, |row| {
                let mut causes = vec![(kept, ThisWayCause::Milled), (top, ThisWayCause::Milled)];
                causes.sort_unstable_by_key(|(id, _)| *id);
                row.members = Some(vec![kept, top]);
                row.causes = Some(causes);
            });
            next
        };
        let s1 = repeat(&s0);
        let s2 = repeat(&s1);
        let measured = Measured::of(
            [&s0, &s1, &s2],
            &GameState::clone,
            PlayerId(0),
            Predictions::Enabled,
            |_| {},
        )
        .expect("one shape");
        assert!(measured.condition_one());
    }

    /// A repetition that mills the top card and tracks a kept card with the card milled the
    /// repetition before, whose id sorts before the kept card's, plans each member's origin from
    /// its own measured incarnation.
    #[test]
    fn a_measured_carried_member_keeps_its_own_origin_when_it_sorts_first() {
        use crate::types::identifiers::TrackedSetId;
        let card = |state: &mut GameState| {
            crate::game::zones::create_object(
                state,
                CardId(1),
                PlayerId(0),
                "Forest".to_string(),
                Zone::Library,
            )
        };
        let mill = |state: &mut GameState, id, to| {
            crate::game::zones::move_to_zone(state, id, to, &mut Vec::new());
        };
        let mut s0 = GameState::new_two_player(7);
        let carried = card(&mut s0);
        let kept = card(&mut s0);
        let prior = card(&mut s0);
        let successor = card(&mut s0);
        *s0.library_of_mut(PlayerId(0)) = [kept, prior, carried, successor].into_iter().collect();
        mill(&mut s0, kept, Zone::Exile);
        mill(&mut s0, kept, Zone::Graveyard);
        mill(&mut s0, prior, Zone::Graveyard);
        s0.next_tracked_set_id = 1;
        // The live incarnation: the publisher's `live - 1` sits below the carried card's
        // incarnation, which `advance_identities` refuses.
        let origin = |state: &GameState, id: ObjectId, departed_from| {
            (
                id,
                TrackedMemberOrigin {
                    departed_from,
                    departure_incarnation: state.objects[&id].incarnation,
                },
            )
        };
        let repeat = |state: &GameState| {
            let mut next = state.clone();
            let earlier = next.zone_changes_this_turn.last().unwrap().object_id;
            let top = next.library_of(PlayerId(0))[0];
            mill(&mut next, top, Zone::Graveyard);
            let set = TrackedSetId(next.next_tracked_set_id);
            next.next_tracked_set_id += 1;
            let mut causes = vec![
                (kept, ThisWayCause::Milled),
                (earlier, ThisWayCause::Milled),
            ];
            causes.sort_unstable_by_key(|(id, _)| *id);
            let mut origins = vec![
                origin(&next, kept, Zone::Exile),
                origin(&next, earlier, Zone::Library),
            ];
            origins.sort_unstable_by_key(|(id, _)| *id);
            crate::game::ledger::rewrite_tracked_set(&mut next, set, |row| {
                row.members = Some(vec![kept, earlier]);
                row.causes = Some(causes);
                row.origins = Some(origins);
            });
            next
        };
        let s1 = repeat(&s0);
        let s2 = repeat(&s1);
        let (kept_origin, carried_origin) = (
            origin(&s2, kept, Zone::Exile),
            origin(&s2, carried, Zone::Library),
        );
        assert!(
            carried < kept && kept < prior,
            "reach: the carried successor sorts before the kept member, which sorts before the card it replaces"
        );
        assert_ne!(
            kept_origin.1.departure_incarnation, carried_origin.1.departure_incarnation,
            "reach: the members' origins differ"
        );

        let measured = Measured::of(
            [&s0, &s1, &s2],
            &GameState::clone,
            PlayerId(0),
            Predictions::Enabled,
            |_| {},
        )
        .expect("one shape");
        assert_eq!(
            measured
                .positional
                .iter()
                .map(|card| card.id)
                .collect::<Vec<_>>(),
            vec![successor],
            "reach: the carried member is not positional"
        );
        let origins: Vec<_> = measured
            .advanced
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                    edit: ResolvedLedgerEdit::TrackedSet { resulting, .. },
                    ..
                })) => resulting.origins.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(origins, vec![vec![carried_origin, kept_origin]]);
    }

    /// A moved card whose successor sorts before a kept card leaves the advanced and restored
    /// row's causes and origins in the id order the live row keeps, while the members keep their
    /// order.
    #[test]
    fn an_advanced_tracked_set_row_keeps_its_keys_in_id_order() {
        use crate::types::ability::ThisWayCause;
        use crate::types::identifiers::TrackedSetId;
        let mut s1 = GameState::new_two_player(7);
        s1.next_tracked_set_id = 1;
        let mut s2 = s1.clone();
        s2.next_tracked_set_id = 2;
        let strides = Strides::measure(&s1, &s2).expect("every mark moved forward");

        let (kept, card, successor) = (ObjectId(10), ObjectId(30), ObjectId(5));
        let origin = |departure_incarnation| TrackedMemberOrigin {
            departed_from: Zone::Library,
            departure_incarnation,
        };
        let mut recorded = s1.clone();
        crate::game::ledger::rewrite_tracked_set(&mut recorded, TrackedSetId(1), |row| {
            row.members = Some(vec![kept, card]);
            row.causes = Some(vec![
                (kept, ThisWayCause::Milled),
                (card, ThisWayCause::Milled),
            ]);
            row.origins = Some(vec![(kept, origin(0)), (card, origin(0))]);
        });
        let template = slice_between(&s1, &recorded).expect("one turn");
        let positional = |id, incarnation| Positional {
            owner: PlayerId(0),
            order: PositionOrder::Library,
            index: 0,
            id,
            incarnation,
            timestamp: 0,
            landing: Zone::Graveyard,
            departure: crate::analysis::resource::LibraryDeparture::Mill,
        };
        let mut advanced = advance_identities(
            &template,
            &Rebase::steady(&Marks::of(&s1), &strides),
            &[(positional(card, 0), positional(successor, 3))],
            &[],
            &[],
            &s2,
        )
        .expect("representable");
        restore_producer_order(&mut advanced);
        let rewrites: Vec<_> = advanced
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                    edit: ResolvedLedgerEdit::TrackedSet { set, resulting, .. },
                    ..
                })) => Some((set.0, resulting.as_ref().clone())),
                _ => None,
            })
            .collect();
        let row = TrackedSetRow {
            members: Some(vec![kept, successor]),
            causes: Some(vec![
                (successor, ThisWayCause::Milled),
                (kept, ThisWayCause::Milled),
            ]),
            origins: Some(vec![(successor, origin(3)), (kept, origin(0))]),
            participants: None,
        };
        assert_eq!(rewrites, vec![(2, row)]);
    }

    /// Rewrites every `from` operand of `value` to `to`, as an advance does a moved card.
    fn advance_object(value: &mut impl AdvanceOperands, from: ObjectId, to: ObjectId) {
        value.operands(&mut |operand| {
            if let Operand::Object(id, _) = operand {
                if *id == from {
                    *id = to;
                }
            }
        });
    }

    /// CR 400.7 + CR 614.9: both pins and both public projections carry object
    /// identities. The occurrence numbers and damage amounts stay batch-local.
    #[test]
    fn damage_replacement_operands_advance_without_renumbering_hits() {
        use crate::types::game_state_kinds::DistributionUnit;

        let records = |[source, origin, other, recipient, via, destination]: [ObjectId; 6]| {
            let mut shield = ReplacementDefinition::new(ReplacementEvent::DamageDone);
            shield.chosen_damage_source = Some(ObjectIncarnationRef::of(source, 3));
            shield.redirect_destination = Some(ObjectIncarnationRef::of(destination, 4));
            let rows = vec![
                DamageRow {
                    occurrence: 7,
                    source: Some(source),
                    origin: TargetRef::Object(recipient),
                    additional_origins: vec![],
                    recipient: TargetRef::Object(recipient),
                    via: vec![],
                    incoming: 4,
                    max: 2,
                },
                DamageRow {
                    occurrence: 8,
                    source: Some(source),
                    origin: TargetRef::Object(origin),
                    additional_origins: vec![TargetRef::Object(other)],
                    recipient: TargetRef::Object(recipient),
                    via: vec![via],
                    incoming: 2,
                    max: 2,
                },
            ];
            let candidate = ReplacementCandidateSummary {
                source_id: ObjectId(0),
                source_name: String::new(),
                description: String::new(),
                damage: Some(Box::new(DamageOption {
                    rows: rows.clone(),
                    destination: Some(TargetRef::Object(destination)),
                })),
            };
            let prompt = WaitingFor::DistributeAmong {
                player: PlayerId(1),
                total: 2,
                targets: vec![TargetRef::Object(recipient); 2],
                unit: DistributionUnit::Damage,
                scope: DistributionScope::DamageReplacement {
                    destination: TargetRef::Object(destination),
                    rows,
                },
            };
            (shield, candidate, prompt)
        };
        let original = [7, 8, 9, 10, 11, 12].map(ObjectId);
        let advanced = [17, 18, 19, 20, 21, 22].map(ObjectId);
        let (mut shield, mut candidate, mut prompt) = records(original);
        for (from, to) in original.into_iter().zip(advanced) {
            advance_object(&mut shield, from, to);
            advance_object(&mut candidate, from, to);
            advance_object(&mut prompt, from, to);
        }
        assert_eq!((shield, candidate, prompt), records(advanced));
    }

    /// Each id-sorted vector an advance rewrites is id-sorted again once restored, as its live
    /// capture is.
    #[test]
    fn an_advanced_id_keeps_each_id_sorted_vector_in_order() {
        let (low, high, successor) = (ObjectId(10), ObjectId(30), ObjectId(5));
        let pin = |object_id| ObjectIncarnationRef {
            object_id,
            incarnation: 0,
        };

        let mut participation = CombatParticipation {
            blocked_by: vec![low, high],
            attacked_by: vec![low, high],
            ..CombatParticipation::default()
        };
        advance_object(&mut participation, high, successor);
        restore_producer_order(&mut participation);
        assert_eq!(participation.attacked_by, vec![successor, low]);
        assert_eq!(participation.blocked_by, vec![successor, low]);

        let pair = |blocker| BlockHistoryPair {
            blocker: pin(blocker),
            attacker: pin(ObjectId(40)),
        };
        let mut record = ZoneChangeRecord {
            departed_face_down: None,
            block_pairs: vec![pair(low), pair(high)],
            ..ZoneChangeRecord::test_minimal(ObjectId(40), Some(Zone::Battlefield), Zone::Graveyard)
        };
        advance_object(&mut record, high, successor);
        restore_producer_order(&mut record);
        assert_eq!(record.block_pairs, vec![pair(successor), pair(low)]);

        let mut halt = GameEvent::ResolutionHalted {
            involved: vec![low, high],
        };
        advance_object(&mut halt, high, successor);
        restore_producer_order(&mut halt);
        assert_eq!(
            halt,
            GameEvent::ResolutionHalted {
                involved: vec![successor, low],
            }
        );
    }

    /// Over two later repetitions that each carry a member to a card whose id sorts before the
    /// kept member's, each member keeps its own planned step and each result is in id order.
    #[test]
    fn each_member_keeps_its_own_step_when_a_carried_successor_sorts_first() {
        use crate::types::identifiers::TrackedSetId;
        let card = |state: &mut GameState, zone| {
            crate::game::zones::create_object(
                state,
                CardId(1),
                PlayerId(0),
                "Forest".to_string(),
                zone,
            )
        };
        let mut start = GameState::new_two_player(7);
        let partner = card(&mut start, Zone::Library);
        let next = card(&mut start, Zone::Library);
        card(&mut start, Zone::Library);
        let kept = card(&mut start, Zone::Graveyard);
        let carried = card(&mut start, Zone::Graveyard);
        start.next_tracked_set_id = 1;
        let mut end = start.clone();
        end.next_tracked_set_id = 2;
        let strides = Strides::measure(&start, &end).expect("every mark moved forward");

        let origin = |departure_incarnation| TrackedMemberOrigin {
            departed_from: Zone::Library,
            departure_incarnation,
        };
        let mut recorded = start.clone();
        crate::game::ledger::rewrite_tracked_set(&mut recorded, TrackedSetId(1), |row| {
            row.members = Some(vec![kept, carried]);
            row.causes = Some(vec![
                (kept, ThisWayCause::Milled),
                (carried, ThisWayCause::Milled),
            ]);
            row.origins = Some(vec![(kept, origin(4)), (carried, origin(0))]);
        });
        let template = slice_between(&start, &recorded).expect("one turn");
        // Fixed in the template's order: the kept member's origin steps by 2, the carried one's by 0.
        let plan = slot_values(&template, &[])
            .into_iter()
            .map(|(slot, value)| Planned {
                slot,
                by: if slot == Slot::Incarnation && value == 4 {
                    2
                } else {
                    0
                },
            })
            .collect();
        let top = |id| Positional {
            owner: PlayerId(0),
            order: PositionOrder::Library,
            index: 0,
            id,
            incarnation: 0,
            timestamp: 0,
            landing: Zone::Graveyard,
            departure: crate::analysis::resource::LibraryDeparture::Mill,
        };
        let delta = CertifiedDelta {
            start: Marks::of(&end),
            start_lengths: JournalLengths::of(&end.resolved_rules_journal),
            settles: Settles::AtEachPoint,
            budget: Default::default(),
            stride: Stride::Steady {
                template,
                template_marks: Marks::of(&start),
                positional: vec![top(partner)],
                carried: vec![Carried {
                    card: top(carried),
                    partner: top(partner),
                }],
                pool: Vec::new(),
                prefix: Vec::new(),
                strides,
                plan,
                leaf: GrowthLeaf::Constant,
                segment: Segment::default(),
            },
        };
        let mut first = end.clone();
        crate::game::zones::move_to_zone(&mut first, partner, Zone::Graveyard, &mut Vec::new());
        let mut second = first.clone();
        crate::game::zones::move_to_zone(&mut second, next, Zone::Graveyard, &mut Vec::new());

        let rows = |slice: RepetitionSlice| -> Vec<TrackedSetRow> {
            slice
                .entries
                .into_iter()
                .map(Arc::unwrap_or_clone)
                .filter_map(|entry| match entry.command {
                    Some(ResolvedRulesCommand::LedgerEdit(ResolvedLedgerEditCommand {
                        edit: ResolvedLedgerEdit::TrackedSet { resulting, .. },
                        ..
                    })) => Some(*resulting),
                    _ => None,
                })
                .collect()
        };
        let row = |successor, incarnation, kept_incarnation| TrackedSetRow {
            members: Some(vec![kept, successor]),
            causes: Some(vec![
                (successor, ThisWayCause::Milled),
                (kept, ThisWayCause::Milled),
            ]),
            origins: Some(vec![
                (successor, origin(incarnation)),
                (kept, origin(kept_incarnation)),
            ]),
            participants: None,
        };
        let mut advancing = delta.advancing();
        assert_eq!(
            rows(advancing.advance(&first).expect("advances")),
            vec![row(partner, first.objects[&partner].incarnation, 6)]
        );
        assert_eq!(
            rows(advancing.advance(&second).expect("advances")),
            vec![row(next, second.objects[&next].incarnation, 8)]
        );
    }

    #[test]
    fn a_slice_spans_one_turn_of_the_journal() {
        let (mut a, _) = board();
        a.resolved_rules_journal.begin_proposal().unwrap();
        let mut b = a.clone();
        b.resolved_rules_journal.begin_proposal().unwrap();
        let slice = slice_between(&a, &b).expect("a within-turn pair has a slice");
        assert_eq!((slice.entries.len(), slice.nodes.len()), (1, 1));

        let mut next = b.clone();
        next.turn_number += 1;
        next.reset_resolved_rules_journal();
        assert_eq!(slice_between(&b, &next), None, "truncated");
        next.resolved_rules_journal.begin_proposal().unwrap();
        next.resolved_rules_journal.begin_proposal().unwrap();
        assert_eq!(
            next.resolved_rules_journal.entries(),
            b.resolved_rules_journal.entries(),
            "the next turn restarts the same records"
        );
        assert_eq!(slice_between(&a, &next), None, "restarted");
    }

    fn reported(a: &GameState, b: &GameState) -> Vec<String> {
        repetition_state_diff(a, b)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn damage_replay_changes_lifetime_history_only_for_new_facts() {
        let (mut state, bear) = board();
        let cause = state.current_or_begin_rules_execution_node();
        let hit = |expected_len, amount| ResolvedLedgerEditCommand {
            cause,
            edit: ResolvedLedgerEdit::DamageDealt {
                expected_len,
                record: Box::new(DamageRecord {
                    source_id: bear,
                    target: TargetRef::Player(PlayerId(1)),
                    amount,
                    ..Default::default()
                }),
            },
        };
        crate::game::ledger::apply_resolved_ledger_edit(&mut state, &hit(0, 2)).unwrap();
        let mut missing = state.clone();
        missing.player_damage_history = Default::default();
        assert_eq!(reported(&missing, &state), ["player_damage_history"]);
        assert!(!repetition_states_equal(&missing, &state));

        let first = state.clone();
        crate::game::ledger::apply_resolved_ledger_edit(&mut state, &hit(1, 3)).unwrap();
        assert_eq!(reported(&first, &state), ["damage_dealt_this_turn"]);
        assert_eq!(state.damage_dealt_this_turn[0].amount, 2);
        assert_eq!(state.damage_dealt_this_turn[1].amount, 3);
        assert_eq!(state.player_damage_history, first.player_damage_history);
    }

    #[test]
    fn a_difference_in_any_compared_field_is_reported() {
        let (base, bear) = board();
        type Plant = fn(&mut GameState, ObjectId);
        let plants: [(Plant, &str); 7] = [
            (|s, _| s.turn_number += 1, "turn_number"),
            (|s, _| s.planar_deck.push_back(ObjectId(999)), "planar_deck"),
            (
                |s, bear| {
                    s.object_tap_count_this_turn
                        .insert(ObjectIncarnationRef::of(bear, 1), 1);
                },
                "object_tap_count_this_turn",
            ),
            (
                |s, bear| s.objects.get_mut(&bear).unwrap().tapped = true,
                "objects.*.tapped",
            ),
            (|s, _| s.players[1].life -= 1, "players.*.life"),
            (
                |s, _| s.players[0].mana_pool.mark_unverified(),
                "players.*.mana_pool",
            ),
            (
                |s, _| {
                    let pos = s.rng.get_word_pos();
                    s.rng.set_word_pos(pos + 16)
                },
                "rng",
            ),
        ];
        for (plant, field) in plants {
            let mut planted = base.clone();
            plant(&mut planted, bear);
            assert_eq!(reported(&base, &planted), [field], "plant in {field}");
        }
    }

    #[test]
    fn excluded_fields_are_named_by_rule() {
        let (base, _) = board();
        let mut planted = base.clone();
        planted.state_revision += 1;
        planted.priority_pass_count += 1;
        assert_eq!(reported(&base, &planted), Vec::<String>::new());

        let source = include_str!("repetition_delta.rs");
        let body = &source[..source
            .find("compare!(by_eq")
            .expect("the comparison follows the bindings")];
        let mut excluded = 0;
        let lines: Vec<&str> = body.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if crate::source_census::code(line)
                .trim_end()
                .ends_with(": _,")
            {
                excluded += 1;
                assert!(
                    lines[index - 1].trim_start().starts_with("//"),
                    "{line} has no rule"
                );
            }
        }
        assert!(
            excluded >= 12,
            "the walk found {excluded} excluded bindings"
        );
    }

    #[test]
    fn a_clone_of_a_live_state_compares_equal() {
        let (base, bear) = board();
        assert_eq!(reported(&base, &base.clone()), Vec::<String>::new());

        // Equal hashed containers built separately differ only in iteration order.
        let keys: Vec<ObjectId> = (100..116).map(ObjectId).collect();
        let counter_types: Vec<_> = (0..8)
            .map(|n| crate::types::CounterType::Generic(format!("c{n}")))
            .collect();
        let mut a = base.clone();
        a.object_tap_count_this_turn = keys
            .iter()
            .map(|&id| (ObjectIncarnationRef::of(id, 1), 1))
            .collect();
        *a.objects
            .get_mut(&bear)
            .unwrap()
            .counters_mut(Reader::Outside) =
            counter_types.iter().cloned().map(|c| (c, 1)).collect();
        let mut b = a.clone();
        let rebuilt = (0..64).find_map(|_| {
            let taps: HashMap<ObjectIncarnationRef, u32> = keys
                .iter()
                .rev()
                .map(|&id| (ObjectIncarnationRef::of(id, 1), 1))
                .collect();
            let counters: HashMap<_, u32> = counter_types
                .iter()
                .rev()
                .cloned()
                .map(|c| (c, 1))
                .collect();
            let a_counters = a.objects.get(&bear).unwrap().counters(Reader::Outside);
            (format!("{taps:?}") != format!("{:?}", a.object_tap_count_this_turn)
                && format!("{counters:?}") != format!("{a_counters:?}"))
            .then_some((taps, counters))
        });
        let (taps, counters) = rebuilt.expect("separately built maps render in a different order");
        b.object_tap_count_this_turn = taps;
        *b.objects
            .get_mut(&bear)
            .unwrap()
            .counters_mut(Reader::Outside) = counters;
        assert_eq!(reported(&a, &b), Vec::<String>::new());

        b.objects
            .get_mut(&bear)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(counter_types[0].clone(), 2);
        assert_eq!(reported(&a, &b), ["objects.*.counters"]);
    }

    #[test]
    fn a_nested_map_compares_by_entries_and_a_list_by_order() {
        let (base, _) = board();
        let defenders: Vec<PlayerId> = (0..16).map(PlayerId).collect();
        let mut a = base.clone();
        a.creature_attacked_defenders_this_turn
            .insert(ObjectId(100), defenders.iter().copied().collect());
        let mut b = a.clone();
        let rendered = format!(
            "{:?}",
            a.creature_attacked_defenders_this_turn[&ObjectId(100)]
        );
        let rebuilt = (0..64)
            .map(|_| defenders.iter().rev().copied().collect::<HashSet<_>>())
            .find(|set| format!("{set:?}") != rendered)
            .expect("a separately built set renders in a different order");
        b.creature_attacked_defenders_this_turn
            .insert(ObjectId(100), rebuilt);
        assert_eq!(reported(&a, &b), Vec::<String>::new());

        let mut a = base.clone();
        a.lands_tapped_for_mana
            .insert(PlayerId(0), vec![ObjectId(1), ObjectId(2)]);
        let mut b = base.clone();
        b.lands_tapped_for_mana
            .insert(PlayerId(0), vec![ObjectId(2), ObjectId(1)]);
        assert_eq!(reported(&a, &b), ["lands_tapped_for_mana"]);
    }

    /// A pin `ResolvedAbility`'s `PartialEq` skips, a total `LifeTotalReading`'s skips, and a hit's
    /// source `DamageResultSource`'s skips, are each reported.
    #[test]
    fn a_difference_a_partial_eq_skips_is_reported() {
        use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
        use crate::types::events::{DamageResultSource, GameEvent, LifeTotalReading, ReportedLife};
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::identifiers::ObjectIncarnationRef;
        let (base, bear) = board();
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            vec![],
            bear,
            PlayerId(0),
        );
        let entry = StackEntry {
            id: ObjectId(900),
            source_id: bear,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: bear,
                ability: Box::new(ability),
            },
        };
        let life = |total| {
            vec![GameEvent::LifeChanged {
                player_id: PlayerId(1),
                amount: -1,
                new_total: LifeTotalReading(Some(ReportedLife {
                    total,
                    projection: None,
                })),
                damage_source: Default::default(),
            }]
        };
        let mut a = base.clone();
        a.departed_activated_abilities
            .insert(entry.id, entry.clone());
        a.stack_trigger_event_batches
            .insert(ObjectId(901), life(19));

        let mut pinned = a.clone();
        let StackEntryKind::ActivatedAbility { ability, .. } = &mut pinned
            .departed_activated_abilities
            .get_mut(&entry.id)
            .unwrap()
            .kind
        else {
            unreachable!()
        };
        ability
            .target_pins
            .push(Some(ObjectIncarnationRef::of(bear, 1)));
        assert_eq!(
            pinned.departed_activated_abilities,
            a.departed_activated_abilities
        );
        assert_eq!(reported(&a, &pinned), ["departed_activated_abilities"]);

        let mut reread = a.clone();
        reread
            .stack_trigger_event_batches
            .insert(ObjectId(901), life(18));
        assert_eq!(
            reread.stack_trigger_event_batches,
            a.stack_trigger_event_batches
        );
        assert_eq!(reported(&a, &reread), ["stack_trigger_event_batches"]);

        let mut hit = a.clone();
        let Some(GameEvent::LifeChanged { damage_source, .. }) = hit
            .stack_trigger_event_batches
            .get_mut(&ObjectId(901))
            .and_then(|events| events.first_mut())
        else {
            unreachable!()
        };
        *damage_source = DamageResultSource(Some(bear));
        assert_eq!(
            hit.stack_trigger_event_batches,
            a.stack_trigger_event_batches
        );
        assert_eq!(reported(&a, &hit), ["stack_trigger_event_batches"]);
    }

    /// Every `impl <trait_name>` in `file`, nested modules included.
    fn trait_impl_items<'f>(file: &'f syn::File, trait_name: &str) -> Vec<&'f syn::ItemImpl> {
        fn walk<'f>(items: &'f [syn::Item], trait_name: &str, out: &mut Vec<&'f syn::ItemImpl>) {
            for item in items {
                match item {
                    syn::Item::Impl(item) => {
                        if item
                            .trait_
                            .as_ref()
                            .and_then(|(_, path, _)| path.segments.last())
                            .is_some_and(|segment| segment.ident == trait_name)
                        {
                            out.push(item);
                        }
                    }
                    syn::Item::Mod(module) => {
                        if let Some((_, items)) = &module.content {
                            walk(items, trait_name, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&file.items, trait_name, &mut out);
        out
    }

    /// The last segment of `item`'s self type, when it is a path.
    fn self_type_name(item: &syn::ItemImpl) -> Option<String> {
        match item.self_ty.as_ref() {
            syn::Type::Path(ty) => ty.path.segments.last().map(|s| s.ident.to_string()),
            _ => None,
        }
    }

    /// The self types of every `impl <trait_name>` in `file`, whatever its type arguments.
    fn trait_impls(file: &syn::File, trait_name: &str) -> Vec<String> {
        trait_impl_items(file, trait_name)
            .into_iter()
            .filter_map(self_type_name)
            .collect()
    }

    /// Every `PositionEq` impl in `files`, whichever file holds it, labelled by its self type's
    /// last segment, with the taints of its whole self type under the impl's type parameters.
    fn position_eq_operand_taints(
        files: &[syn::File],
        types: &Types,
    ) -> Vec<(String, BTreeSet<String>)> {
        files
            .iter()
            .flat_map(|file| trait_impl_items(file, "PositionEq"))
            .map(|item| {
                type Bounds = syn::punctuated::Punctuated<syn::TypeParamBound, syn::Token![+]>;
                let requires_position_eq = |bounds: &Bounds| {
                    bounds.iter().any(|bound| {
                        matches!(bound, syn::TypeParamBound::Trait(bound)
                            if bound.path.segments.last().is_some_and(|s| s.ident == "PositionEq"))
                    })
                };
                // A type parameter counts as clean only where the impl requires `PositionEq` of it.
                let params: Vec<String> = item
                    .generics
                    .type_params()
                    .filter(|param| {
                        requires_position_eq(&param.bounds)
                            || item
                                .generics
                                .where_clause
                                .iter()
                                .flat_map(|clause| &clause.predicates)
                                .any(|predicate| {
                                    matches!(predicate, syn::WherePredicate::Type(predicate)
                                        if matches!(&predicate.bounded_ty, syn::Type::Path(ty)
                                            if ty.qself.is_none() && ty.path.is_ident(&param.ident))
                                        && requires_position_eq(&predicate.bounds))
                                })
                    })
                    .map(|param| param.ident.to_string())
                    .collect();
                let taints = types.walk_type(&item.self_ty, &params).taints;
                (self_type_name(item).unwrap_or_default(), taints)
            })
            .collect()
    }

    /// Every `.rs` file under `crates/engine/src` and `crates/phase-ast/src`, parsed, skipping
    /// the directories `skip` names.
    fn source_files(skip: &[&str]) -> Vec<syn::File> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        let mut dirs = vec![root.join("src"), root.join("../phase-ast/src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("source dir reads") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    if !skip.iter().any(|name| path.ends_with(name)) {
                        dirs.push(path);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).expect("source reads");
                    files.push(syn::parse_file(&text).unwrap_or_else(|e| panic!("{path:?}: {e}")));
                }
            }
        }
        files
    }

    #[test]
    fn every_hand_written_debug_impl_is_classified() {
        let files = source_files(&[]);
        let found = |trait_name: &str| -> BTreeSet<String> {
            files
                .iter()
                .flat_map(|file| trait_impls(file, trait_name))
                .collect()
        };
        let classified = |census: &[(&str, PositionRead, &str)]| -> BTreeSet<String> {
            census.iter().map(|(ty, _, _)| ty.to_string()).collect()
        };
        let debug = found("Debug");
        assert!(debug.contains("ManaPool"), "the walk found {debug:?}");
        assert_eq!(debug, classified(DEBUG_CENSUS));
        let partial_eq = found("PartialEq");
        assert!(
            partial_eq.contains("ResolvedAbility"),
            "the walk found {partial_eq:?}"
        );
        assert_eq!(partial_eq, classified(PARTIAL_EQ_CENSUS));
        for (ty, class, _) in DEBUG_CENSUS {
            if let Some((_, other, _)) = PARTIAL_EQ_CENSUS.iter().find(|(name, _, _)| name == ty) {
                assert_eq!(class, other, "{ty} carries one class in both lists");
            }
        }

        let commented = syn::parse_file("struct Foo; // impl fmt::Debug for Foo {}").unwrap();
        assert!(trait_impls(&commented, "Debug").is_empty());
        let nested = syn::parse_file("mod m { impl std::fmt::Debug for Foo { } }").unwrap();
        assert_eq!(trait_impls(&nested, "Debug"), ["Foo"]);
        let cross = syn::parse_file("impl PartialEq<Vec<u8>> for Foo { }").unwrap();
        assert_eq!(trait_impls(&cross, "PartialEq"), ["Foo"]);

        // Two pools equal in units, differing only in what `ManaPool`'s rendering omits.
        let (base, _) = board();
        let mut unverified = base.clone();
        unverified.players[0].mana_pool.mark_unverified();
        assert_eq!(
            format!("{:?}", base.players[0].mana_pool),
            format!("{:?}", unverified.players[0].mana_pool)
        );
        assert_eq!(reported(&base, &unverified), ["players.*.mana_pool"]);
    }

    /// Path roots whose types are foreign to the walked crates.
    const FOREIGN_ROOTS: &[&str] = &[
        "std",
        "core",
        "alloc",
        "im",
        "serde",
        "serde_json",
        "rand",
        "rand_chacha",
        "smallvec",
        "indexmap",
    ];

    #[derive(Clone)]
    struct TypeDef {
        generics: Vec<String>,
        fields: Vec<syn::Type>,
        derives_partial_eq: bool,
        derives_debug: bool,
    }

    /// Every non-test struct, enum and alias, by name, with the types whose `PartialEq` (`Self`
    /// only) or `Debug` is hand-written.
    #[derive(Default)]
    struct Types {
        defs: BTreeMap<String, Vec<TypeDef>>,
        aliases: BTreeMap<String, Vec<syn::Type>>,
        hand_partial_eq: BTreeSet<String>,
        hand_debug: BTreeSet<String>,
    }

    fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
        attrs.iter().any(|attr| {
            attr.path().is_ident("cfg")
                && attr
                    .meta
                    .require_list()
                    .is_ok_and(|list| list.tokens.to_string() == "test")
        })
    }

    fn derives(attrs: &[syn::Attribute], trait_name: &str) -> bool {
        attrs.iter().any(|attr| {
            (attr.path().is_ident("derive") || attr.path().is_ident("cfg_attr"))
                && attr.meta.require_list().is_ok_and(|list| {
                    list.tokens
                        .to_string()
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|token| token == trait_name)
                })
        })
    }

    impl Types {
        fn of(files: &[syn::File]) -> Self {
            let mut types = Self::default();
            for file in files {
                types.read(&file.items);
            }
            types
        }

        fn define<'f>(
            &mut self,
            ident: &syn::Ident,
            generics: &syn::Generics,
            attrs: &[syn::Attribute],
            fields: impl Iterator<Item = &'f syn::Field>,
        ) {
            self.defs
                .entry(ident.to_string())
                .or_default()
                .push(TypeDef {
                    generics: generics
                        .type_params()
                        .map(|p| p.ident.to_string())
                        .collect(),
                    fields: fields.map(|field| field.ty.clone()).collect(),
                    derives_partial_eq: derives(attrs, "PartialEq"),
                    derives_debug: derives(attrs, "Debug"),
                });
        }

        fn read(&mut self, items: &[syn::Item]) {
            for item in items {
                match item {
                    syn::Item::Struct(s) if !is_cfg_test(&s.attrs) => {
                        self.define(&s.ident, &s.generics, &s.attrs, s.fields.iter())
                    }
                    syn::Item::Enum(e) if !is_cfg_test(&e.attrs) => self.define(
                        &e.ident,
                        &e.generics,
                        &e.attrs,
                        e.variants.iter().flat_map(|v| v.fields.iter()),
                    ),
                    syn::Item::Type(t) if !is_cfg_test(&t.attrs) => self
                        .aliases
                        .entry(t.ident.to_string())
                        .or_default()
                        .push((*t.ty).clone()),
                    syn::Item::Impl(i) if !is_cfg_test(&i.attrs) => {
                        let (Some((_, path, _)), syn::Type::Path(ty)) = (&i.trait_, &*i.self_ty)
                        else {
                            continue;
                        };
                        let (Some(trait_), Some(name)) =
                            (path.segments.last(), ty.path.segments.last())
                        else {
                            continue;
                        };
                        let name = name.ident.to_string();
                        if trait_.ident == "PartialEq" && trait_.arguments.is_none() {
                            self.hand_partial_eq.insert(name);
                        } else if trait_.ident == "Debug" {
                            self.hand_debug.insert(name);
                        }
                    }
                    syn::Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                        if let Some((_, items)) = &m.content {
                            self.read(items);
                        }
                    }
                    _ => {}
                }
            }
        }

        fn is_local(&self, name: &str) -> bool {
            self.defs.contains_key(name) || self.aliases.contains_key(name)
        }

        /// Whether `name`'s hand-written `PartialEq` or `Debug` is classed `Opaque`.
        fn is_opaque(&self, name: &str) -> bool {
            [
                (&self.hand_partial_eq, PARTIAL_EQ_CENSUS),
                (&self.hand_debug, DEBUG_CENSUS),
            ]
            .iter()
            .any(|(hand, census)| {
                hand.contains(name)
                    && census
                        .iter()
                        .any(|(ty, class, _)| *ty == name && *class == PositionRead::Opaque)
            })
        }

        /// The types `root`'s closure reaches and why it is not clean, if it is not.
        fn walk_named(&self, root: &str) -> Walk<'_> {
            let mut walk = Walk {
                types: self,
                seen: BTreeSet::new(),
                taints: BTreeSet::new(),
            };
            walk.named(root);
            walk
        }

        /// The types `ty`'s closure reaches and why it is not clean, with `params` as type
        /// parameters.
        fn walk_type(&self, ty: &syn::Type, params: &[String]) -> Walk<'_> {
            let mut walk = Walk {
                types: self,
                seen: BTreeSet::new(),
                taints: BTreeSet::new(),
            };
            walk.ty(ty, params);
            walk
        }
    }

    struct Walk<'a> {
        types: &'a Types,
        seen: BTreeSet<String>,
        taints: BTreeSet<String>,
    }

    impl Walk<'_> {
        /// How `name`'s `trait_name` impl reads: derived, its census class, or `None` (tainted).
        fn read(
            &mut self,
            name: &str,
            trait_name: &str,
            derived: bool,
            hand: &BTreeSet<String>,
            census: &[(&str, PositionRead, &str)],
        ) -> Option<PositionRead> {
            if hand.contains(name) {
                match census.iter().find(|(ty, _, _)| *ty == name) {
                    Some((_, PositionRead::Unread, _)) => {
                        self.taints.insert(format!("unread {trait_name} {name}"));
                        None
                    }
                    Some((_, class, _)) => Some(*class),
                    None => {
                        self.taints
                            .insert(format!("unclassified {trait_name} {name}"));
                        None
                    }
                }
            } else if derived {
                Some(PositionRead::Fieldwise)
            } else {
                self.taints.insert(format!("no {trait_name} {name}"));
                None
            }
        }

        fn named(&mut self, name: &str) {
            if !self.seen.insert(name.to_string()) {
                return;
            }
            let types = self.types;
            for target in types.aliases.get(name).into_iter().flatten() {
                self.ty(target, &[]);
            }
            let Some(defs) = types.defs.get(name) else {
                return;
            };
            let partial_eq = self.read(
                name,
                "PartialEq",
                defs.iter().any(|def| def.derives_partial_eq),
                &types.hand_partial_eq,
                PARTIAL_EQ_CENSUS,
            );
            let debug = self.read(
                name,
                "Debug",
                defs.iter().any(|def| def.derives_debug),
                &types.hand_debug,
                DEBUG_CENSUS,
            );
            let (Some(partial_eq), Some(debug)) = (partial_eq, debug) else {
                return;
            };
            match (partial_eq, debug) {
                (PositionRead::Opaque, _) | (_, PositionRead::Opaque) => {}
                (PositionRead::Through(through), _) | (_, PositionRead::Through(through)) => {
                    through.iter().for_each(|ty| self.named(ty))
                }
                _ => {
                    for def in defs {
                        for field in &def.fields {
                            self.ty(field, &def.generics);
                        }
                    }
                }
            }
        }

        fn ty(&mut self, ty: &syn::Type, params: &[String]) {
            match ty {
                syn::Type::Path(path) if path.qself.is_none() => {
                    let segments = &path.path.segments;
                    let first = segments[0].ident.to_string();
                    let name = segments[segments.len() - 1].ident.to_string();
                    // An opaque type's equality and rendering ignore what it holds.
                    if !self.types.is_opaque(&name) {
                        for segment in segments {
                            if let syn::PathArguments::AngleBracketed(args) = &segment.arguments {
                                for arg in &args.args {
                                    if let syn::GenericArgument::Type(arg) = arg {
                                        self.ty(arg, params);
                                    }
                                }
                            }
                        }
                    }
                    let foreign_root = segments.len() > 1 && FOREIGN_ROOTS.contains(&&*first);
                    if segments.len() == 1 && params.contains(&name) {
                    } else if name == "f32" || name == "f64" {
                        self.taints.insert(format!("float {name}"));
                    } else if !foreign_root && self.types.is_local(&name) {
                        self.named(&name);
                    } else if !FOREIGN_POSITION_EQ.contains(&&*name) {
                        self.taints.insert(format!("foreign {first}::{name}"));
                    }
                }
                syn::Type::Reference(r) => self.ty(&r.elem, params),
                syn::Type::Array(a) => self.ty(&a.elem, params),
                syn::Type::Slice(s) => self.ty(&s.elem, params),
                syn::Type::Paren(p) => self.ty(&p.elem, params),
                syn::Type::Group(g) => self.ty(&g.elem, params),
                syn::Type::Tuple(t) => t.elems.iter().for_each(|elem| self.ty(elem, params)),
                other => {
                    let kind = match other {
                        syn::Type::TraitObject(_) => "trait object",
                        syn::Type::ImplTrait(_) => "impl Trait",
                        syn::Type::BareFn(_) => "fn pointer",
                        syn::Type::Ptr(_) => "raw pointer",
                        syn::Type::Path(_) => "qualified path",
                        _ => "unwalkable type",
                    };
                    self.taints.insert(kind.to_string());
                }
            }
        }
    }

    /// The `GameState` fields `declare_game_state!` declares, with their types.
    fn game_state_fields(files: &[syn::File]) -> BTreeMap<String, syn::Type> {
        use syn::parse::Parser;
        let fields = files
            .iter()
            .flat_map(|file| &file.items)
            .find_map(|item| match item {
                syn::Item::Macro(m) if m.mac.path.is_ident("declare_game_state") => Some(m),
                _ => None,
            })
            .expect("declare_game_state! is invoked");
        let parse = |input: syn::parse::ParseStream| {
            syn::punctuated::Punctuated::<syn::Field, syn::Token![,]>::parse_terminated_with(
                input,
                syn::Field::parse_named,
            )
        };
        parse
            .parse2(fields.mac.tokens.clone())
            .expect("the fields parse")
            .into_iter()
            .map(|field| (field.ident.expect("named").to_string(), field.ty))
            .collect()
    }

    /// The `compare!` groups in `compare`'s body, by method.
    fn compare_groups(file: &syn::File) -> BTreeMap<String, BTreeSet<String>> {
        let compare = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(f) if f.sig.ident == "compare" => Some(f),
                _ => None,
            })
            .expect("compare is defined");
        let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for stmt in &compare.block.stmts {
            let syn::Stmt::Macro(m) = stmt else { continue };
            if !m.mac.path.is_ident("compare") {
                continue;
            }
            let text = m.mac.tokens.to_string();
            let (method, fields) = text.split_once(':').expect("a method precedes the fields");
            groups.entry(method.trim().to_string()).or_default().extend(
                fields
                    .split(',')
                    .map(str::trim)
                    .filter(|field| !field.is_empty())
                    .map(str::to_string),
            );
        }
        groups
    }

    /// Each compared field and each `PositionEq` operand decides by `PartialEq` only where its type
    /// closure agrees with its rendering.
    #[test]
    fn the_census_walk_assigns_each_compared_field_its_mechanism() {
        let files = source_files(&["bin"]);
        let types = Types::of(&files);
        let fields = game_state_fields(&files);
        let this = syn::parse_file(include_str!("repetition_delta.rs")).expect("this file parses");

        let groups = compare_groups(&this);
        let (by_eq, by_render) = (&groups["by_eq"], &groups["by_render"]);
        let mut misplaced = Vec::new();
        for field in by_eq.iter().chain(by_render) {
            let ty = fields
                .get(field)
                .unwrap_or_else(|| panic!("{field} is a GameState field"));
            let walk = types.walk_type(ty, &[]);
            if walk.taints.is_empty() != by_eq.contains(field) {
                misplaced.push(format!("{field}: {:?}", walk.taints));
            }
        }
        assert!(by_eq.contains("stack") && by_render.contains("play_trace"));
        assert_eq!(misplaced, Vec::<String>::new());

        let operands = position_eq_operand_taints(&files, &types);
        assert!(
            operands.iter().any(|(operand, _)| operand == "StackEntry"),
            "{operands:?}"
        );
        for (operand, taints) in &operands {
            assert_eq!(taints, &BTreeSet::new(), "{operand}");
        }
        // An impl in a file other than its type's, one on a foreign wrapper of it, and one over a
        // parameter not bound by `PositionEq` are walked and refused.
        let planted = [
            syn::parse_file("#[derive(PartialEq, Debug)] struct S { x: f64 }").unwrap(),
            syn::parse_file(
                "impl PositionEq for S {} impl PositionEq for Arc<S> {} \
                 impl<T: PartialEq + Debug> PositionEq for Vec<T> {}",
            )
            .unwrap(),
        ];
        let planted_taints = position_eq_operand_taints(&planted, &Types::of(&planted));
        assert!(
            planted_taints.len() == 3
                && planted_taints.iter().all(|(_, taints)| !taints.is_empty()),
            "{planted_taints:?}"
        );
        let bounded =
            [syn::parse_file("impl<T> PositionEq for Arc<T> where T: PositionEq {}").unwrap()];
        assert_eq!(
            position_eq_operand_taints(&bounded, &Types::of(&bounded)),
            [("Arc".to_string(), BTreeSet::new())]
        );
        let stack_entry = types.walk_named("StackEntry");
        assert!(
            stack_entry.seen.contains("ResolvedAbility")
                && stack_entry.seen.contains("TriggerSourceContext"),
            "the walk reaches the strict types"
        );

        // The record and replay checks that keep their own `PartialEq` reach no impl whose
        // equality depends on the scope.
        let scoped: BTreeSet<&str> = PARTIAL_EQ_CENSUS
            .iter()
            .filter(|(_, class, _)| {
                matches!(class, PositionRead::Fieldwise | PositionRead::Through(_))
            })
            .map(|(ty, _, _)| *ty)
            .collect();
        for kept in ["TrackedSetRow", "CastStamp", "BattlefieldEntryRecord"] {
            let walk = types.walk_named(kept);
            assert_eq!(walk.taints, BTreeSet::new(), "{kept}");
            let reached: Vec<&String> = walk
                .seen
                .iter()
                .filter(|ty| scoped.contains(ty.as_str()))
                .collect();
            assert_eq!(reached, Vec::<&String>::new(), "{kept}");
        }

        let control = |source: &str| {
            let types = Types::of(&[syn::parse_file(source).expect("the control parses")]);
            types.walk_named("S").taints
        };
        assert!(!control("#[derive(PartialEq, Debug)] struct S { x: f64 }").is_empty());
        assert!(
            !control("#[derive(PartialEq, Debug)] struct S { x: std::sync::Mutex<u32> }")
                .is_empty()
        );
        assert!(!control(
            "#[derive(Debug)] struct S { x: u32 } impl PartialEq for S { fn eq(&self, _: &Self) -> bool { true } }"
        )
        .is_empty());
        assert!(!control("#[derive(PartialEq, Debug)] struct S { x: Declared }").is_empty());
        assert_eq!(
            control("#[derive(PartialEq, Debug)] struct S { x: Vec<u32>, y: Option<String> }"),
            BTreeSet::new()
        );
        let opaque = "struct DisplayOnly<T>(T); \
             impl<T> PartialEq for DisplayOnly<T> { fn eq(&self, _: &Self) -> bool { true } } \
             impl<T> std::fmt::Debug for DisplayOnly<T> { \
             fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) } }";
        assert_eq!(
            control(&format!(
                "#[derive(PartialEq, Debug)] struct S {{ x: DisplayOnly<f64> }} {opaque}"
            )),
            BTreeSet::new()
        );
        assert!(!control("#[derive(PartialEq, Debug)] struct S { x: Vec<f64> }").is_empty());
    }

    /// The producer map pairs activations one to one.
    #[test]
    fn a_pool_producer_map_is_one_to_one() {
        let unit = ManaUnit::new(
            crate::types::mana::ManaType::Colorless,
            ObjectId(0),
            false,
            Vec::new(),
        );
        let positional = |producer| PoolPositional {
            payer: PlayerId(0),
            entry: 0,
            within: 0,
            slot: 0,
            unit: unit.clone(),
            producer,
        };
        let activation =
            |ordinal| RulesExecutionNodeRef::ActivatedMana(SettlementNodeOrdinal(ordinal));
        let pairs = |ordinals: &[(u64, u64)]| -> Vec<(PoolPositional, PoolPositional)> {
            ordinals
                .iter()
                .map(|&(from, to)| (positional(activation(from)), positional(activation(to))))
                .collect()
        };
        assert_eq!(
            producer_map(&pairs(&[(1, 10), (2, 11)])),
            Ok(BTreeMap::from([(1, 10), (2, 11)]))
        );
        assert_eq!(
            producer_map(&pairs(&[(1, 10), (1, 11)])),
            Err(BatchRefusal::Unrepresentable)
        );
        assert_eq!(
            producer_map(&pairs(&[(1, 10), (2, 10)])),
            Err(BatchRefusal::Unrepresentable)
        );
    }

    /// CR 106.3: a payment record's source moves to the one source its pool-positional units move
    /// to, and to none when they part or a unit spent from outside the pool keeps another name.
    #[test]
    fn a_payment_source_moves_only_to_one_successor_source() {
        use crate::types::mana::ManaType;
        let unit = |source| ManaUnit::new(ManaType::Colorless, ObjectId(source), false, Vec::new());
        let node = RulesExecutionNodeRef::ActivatedMana(SettlementNodeOrdinal(0));
        let positional = |within, source| PoolPositional {
            payer: PlayerId(0),
            entry: 0,
            within,
            slot: 0,
            unit: unit(source),
            producer: node,
        };
        let pairs = |sources: &[(u64, u64)]| -> Vec<(PoolPositional, PoolPositional)> {
            sources
                .iter()
                .enumerate()
                .map(|(within, &(from, to))| (positional(within, from), positional(within, to)))
                .collect()
        };
        let spending = |sources: &[u64]| RepetitionSlice {
            entries: im::vector![Arc::new(ResolvedCommandJournalEntry {
                ordinal: ResolvedCommandOrdinal(0),
                node,
                command: Some(ResolvedRulesCommand::ManaSpend(ResolvedManaSpendCommand {
                    payer: PlayerId(0),
                    recipient: ManaPaymentRecipient::Player(PlayerId(0)),
                    payment: node,
                    units: sources
                        .iter()
                        .map(|&source| ResolvedManaSpentUnit {
                            unit: unit(source),
                            producer: node,
                        })
                        .collect(),
                })),
            })],
            ..RepetitionSlice::default()
        };
        let kept = |id| Some(id);
        assert_eq!(
            payment_sources(&spending(&[3, 4]), &pairs(&[(3, 4), (4, 4)]), kept),
            BTreeMap::from([
                (ObjectId(3), Some(ObjectId(4))),
                (ObjectId(4), Some(ObjectId(4)))
            ])
        );
        assert_eq!(
            payment_sources(&spending(&[3, 3]), &pairs(&[(3, 4), (3, 5)]), kept),
            BTreeMap::from([(ObjectId(3), None)])
        );
        assert_eq!(
            payment_sources(&spending(&[3, 3]), &pairs(&[(3, 4)]), kept),
            BTreeMap::from([(ObjectId(3), None)])
        );
        assert_eq!(
            payment_sources(&spending(&[3, 3]), &pairs(&[(3, 3)]), kept),
            BTreeMap::from([(ObjectId(3), Some(ObjectId(3)))])
        );
    }

    /// CR 601.2h: Sol Ring's ("{T}: Add {C}{C}.") {1} paid from floating Plains and Forest mana
    /// ("({T}: Add {W}.)", "({T}: Add {G}.)") spends by class counts, not slot order: from
    /// `[W, G, G, G]` the W, from `[G, G, W, W, W]` a G. A spend from a pool of two classes is not
    /// positional, and a positional spend refuses a frame whose pool holds two.
    #[test]
    fn a_pool_spend_is_positional_only_within_one_payment_class() {
        use crate::game::scenario::{GameRunner, GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::actions::GameAction;
        use crate::types::game_state::CastPaymentMode;
        use crate::types::mana::ManaType;
        use crate::types::phase::Phase;

        fn act(runner: &mut GameRunner, action: GameAction) {
            let shown = format!("{action:?}");
            runner
                .act(action)
                .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"));
        }
        fn tap(runner: &mut GameRunner, land: ObjectId) {
            let (_, _, grouped) = crate::ai_support::legal_actions_full(runner.state());
            let selection = grouped
                .get(&land)
                .into_iter()
                .flatten()
                .find_map(|action| match action {
                    GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
                    _ => None,
                })
                .expect("the engine authors the land's mana selection");
            act(
                runner,
                GameAction::TapLandForMana {
                    selection,
                    payment_mode: CastPaymentMode::Auto,
                },
            );
        }
        fn cast(runner: &mut GameRunner, object_id: ObjectId) {
            let card_id = runner.state().objects[&object_id].card_id;
            act(
                runner,
                GameAction::CastSpell {
                    object_id,
                    card_id,
                    targets: Vec::new(),
                    payment_mode: CastPaymentMode::Auto,
                },
            );
        }
        fn resolve(runner: &mut GameRunner) {
            while !runner.state().stack.is_empty() {
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                act(runner, GameAction::PassPriority);
            }
        }
        fn spent(slice: &RepetitionSlice) -> Vec<ManaUnit> {
            slice
                .entries
                .iter()
                .filter_map(|entry| match &entry.command {
                    Some(ResolvedRulesCommand::ManaSpend(command)) => Some(command.units.clone()),
                    _ => None,
                })
                .flatten()
                .map(|spent| spent.unit)
                .collect()
        }
        let colors = |units: &[ManaUnit]| units.iter().map(|unit| unit.color).collect::<Vec<_>>();
        let pool = |state: &GameState| state.players[0].mana_pool.units().collect::<Vec<_>>();

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let plains: Vec<ObjectId> = (0..4)
            .map(|_| scenario.add_real_card(P0, "Plains", Zone::Battlefield, db))
            .collect();
        let forests: Vec<ObjectId> = (0..3)
            .map(|_| scenario.add_real_card(P0, "Forest", Zone::Battlefield, db))
            .collect();
        let rings: Vec<ObjectId> = (0..3)
            .map(|_| scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db))
            .collect();
        let mut runner = scenario.build();
        tap(&mut runner, plains[0]);
        for forest in &forests {
            tap(&mut runner, *forest);
        }
        let s0 = runner.state().clone();
        cast(&mut runner, rings[0]);
        let s1 = runner.state().clone();
        resolve(&mut runner);
        let b0 = runner.state().clone();
        cast(&mut runner, rings[1]);
        let b1 = runner.state().clone();
        resolve(&mut runner);
        for land in &plains[1..] {
            tap(&mut runner, *land);
        }
        let f = runner.state().clone();
        assert_eq!(
            colors(&pool(&s0)),
            [
                ManaType::White,
                ManaType::Green,
                ManaType::Green,
                ManaType::Green
            ]
        );
        assert_eq!(
            colors(&pool(&f)),
            [
                ManaType::Green,
                ManaType::Green,
                ManaType::White,
                ManaType::White,
                ManaType::White
            ]
        );

        let a = slice_between(&s0, &s1).expect("one turn");
        assert_eq!(colors(&spent(&a)), [ManaType::White]);
        assert!(pool_positional(&a, &s0).is_empty());
        let strides = Strides::measure(&s0, &s1).expect("every mark moved forward");
        let advanced = advance_identities(
            &a,
            &Rebase::steady(&Marks::of(&s0), &strides),
            &[],
            &[],
            &[],
            &f,
        )
        .expect("advances");
        let mut held = f.players[0].mana_pool.clone();
        assert!(
            held.remove_exact(&spent(&advanced)).is_err(),
            "the template's W is not in f's pool"
        );

        let b = slice_between(&b0, &b1).expect("one turn");
        assert_eq!(colors(&spent(&b)), [ManaType::Green]);
        let units = pool_positional(&b, &b0);
        assert_eq!(
            units.len(),
            1,
            "reach: a one-class pool's spend is positional"
        );
        let strides = Strides::measure(&b0, &b1).expect("every mark moved forward");
        assert_eq!(
            pool_successors(
                &units,
                &b,
                |_, mut pip| {
                    let rebase = Rebase::steady(&Marks::of(&b0), &strides);
                    rebase.advance(Allocator::Pip, &mut pip).map(|()| pip)
                },
                &f
            ),
            Err(BatchRefusal::Position)
        );
    }
}

/// Real-card boards whose states hold one value of each class end the census names; shared by the
/// equality rows here and the record and replay rows in `types::resolved_commands`.
#[cfg(test)]
pub(crate) mod position_eq_tests {
    use super::*;
    use crate::game::combat::{AttackTarget, DamageAssignment, DamageTarget};
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::actions::GameAction;
    use crate::types::events::LifeTotalReading;
    use crate::types::game_state::{
        AbilityUsageKey, CastPaymentMode, ManaChoice, SpellCastUndo, SubjectIncarnationScope,
        WaitingFor,
    };
    use crate::types::mana::{ManaColor, ManaCost, ManaType};
    use crate::types::phase::Phase;
    use crate::types::zones::Zone;
    use std::collections::HashMap;

    fn main_phase() -> GameScenario {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
    }

    fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
        (0..count)
            .map(|_| ManaUnit::new(color, ObjectId(0), false, Vec::new()))
            .collect()
    }

    /// Passes priority while the stack holds something and `stop` does not hold.
    fn pass_until(runner: &mut crate::game::scenario::GameRunner, stop: fn(&WaitingFor) -> bool) {
        for _ in 0..40 {
            let state = runner.state();
            if stop(&state.waiting_for)
                || !matches!(state.waiting_for, WaitingFor::Priority { .. })
                || state.stack.is_empty()
            {
                return;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes");
        }
    }

    /// `a` and `b` are `==` outside the scope, and the comparator refuses them, as their renderings
    /// do.
    fn refused_under_the_scope<T: PositionEq>(a: &T, b: &T) {
        assert!(a == b, "a class end: equal outside the scope");
        assert!(!position_eq(a, b));
        assert!(!rendered_eq(a, b));
    }

    /// CR 603.3d: Niv-Mizzet, Parun ("Whenever you draw a card, Niv-Mizzet deals 1 damage to any
    /// target. / Whenever a player casts an instant or sorcery spell, you draw a card.") with
    /// Divination cast, at its damage trigger's target prompt; the trigger's entry and Niv.
    pub(crate) fn niv_damage_trigger() -> (StackEntry, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        let niv = scenario.add_real_card(P0, "Niv-Mizzet, Parun", Zone::Battlefield, db);
        let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
        scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Blue);
        }
        let mut runner = scenario.build();
        drop(runner.cast(divination).commit());
        pass_until(&mut runner, |waiting| {
            matches!(waiting, WaitingFor::TriggerTargetSelection { .. })
        });
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }),
            "{:?}",
            state.waiting_for
        );
        let entry = state
            .stack
            .back()
            .expect("the trigger is on the stack")
            .clone();
        assert!(
            entry.source_id == niv
                && entry
                    .ability()
                    .is_some_and(|ability| ability.trigger_source.is_some()),
            "Niv's trigger carries its source context"
        );
        (entry, niv)
    }

    /// CR 700.4: Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.") sacrifices
    /// Gravecrawler beside Zulaport Cutthroat ("Whenever this creature or another creature you
    /// control dies, each opponent loses 1 life and you gain 1 life."), adding {B}; Zulaport's
    /// trigger is on the stack.
    pub(crate) fn altar_sacrificed() -> (GameState, ObjectId) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
        let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
        let mut runner = scenario.build();
        for action in [
            GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
            GameAction::SelectCards {
                cards: vec![gravecrawler],
            },
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Black),
                count: 1,
            },
        ] {
            runner.act(action).expect("the Altar activates");
        }
        (runner.state().clone(), gravecrawler)
    }

    /// CR 602.2b: Elixir of Immortality ("{2}, {T}: You gain 5 life. Shuffle this artifact and
    /// your graveyard into their owner's library.") activated with two Swamps; its ability is on
    /// the stack.
    pub(crate) fn elixir_activated() -> GameState {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        let elixir = scenario.add_real_card(P0, "Elixir of Immortality", Zone::Battlefield, db);
        for _ in 0..2 {
            scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        runner
            .act(GameAction::ActivateAbility {
                source_id: elixir,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the Elixir activates");
        let state = runner.state().clone();
        assert!(
            matches!(state.stack.back().map(|entry| &entry.kind),
                Some(StackEntryKind::ActivatedAbility { source_id, .. }) if *source_id == elixir),
            "{:?}",
            state.waiting_for
        );
        state
    }

    /// CR 120.3a + CR 603.2 + CR 701.22a: Play with Fire ("Play with Fire deals 2 damage to any
    /// target. If a player is dealt damage this way, scry 1.") at P1 beside P0's Exquisite Blood
    /// ("Whenever an opponent loses life, you gain that much life.") pauses on P0's scry, so
    /// Exquisite Blood's context waits in the deferred queue (CR 603.3).
    pub(crate) fn play_with_fire_paused() -> GameState {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        scenario.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
        let fire = scenario.add_real_card(P0, "Play with Fire", Zone::Hand, db);
        scenario.with_library_top(P0, &["Lib One", "Lib Two", "Lib Three"]);
        scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
        let mut runner = scenario.build();
        drop(runner.cast(fire).target_player(P1).commit());
        pass_until(&mut runner, |_| false);
        let state = runner.state().clone();
        assert!(
            state
                .deferred_triggers
                .iter()
                .any(
                    |context| context.trigger_events.iter().any(|event| matches!(
                        event,
                        GameEvent::LifeChanged {
                            new_total: LifeTotalReading(Some(_)),
                            ..
                        }
                    ))
                ),
            "Exquisite Blood's queued context carries P1's life total, at {:?}",
            state.waiting_for
        );
        state
    }

    /// `ResolvedAbility` through a stack entry, and `TriggerSourceContext` through its
    /// `trigger_source`.
    #[test]
    fn a_stack_entry_differs_in_what_its_ability_skips() {
        let (entry, niv) = niv_damage_trigger();
        let edited = |edit: &dyn Fn(&mut ResolvedAbility)| {
            let mut entry = entry.clone();
            edit(entry.ability_mut().expect("a triggered ability"));
            entry
        };
        let key = AbilityUsageKey {
            source: niv,
            provenance: None,
            description: None,
            fingerprint: "Niv-Mizzet, Parun".to_string(),
            grant_chain: Vec::new(),
        };
        refused_under_the_scope(
            &entry,
            &edited(&|ability| ability.announced_usage_key = Some(Box::new(key.clone()))),
        );
        refused_under_the_scope(
            &entry,
            &edited(&|ability| {
                ability
                    .target_pins
                    .push(Some(ObjectIncarnationRef::of(niv, 1)))
            }),
        );
        let lki = entry
            .ability()
            .and_then(|ability| ability.trigger_source.as_ref())
            .map(|context| context.lki.clone())
            .expect("a source context");
        let captured = edited(&|ability| {
            ability.cost_paid_objects =
                vec![CostPaidObjectRecord::Captured(CostPaidObjectSnapshot {
                    object_id: niv,
                    lki: lki.clone(),
                    incarnation: 1,
                    resolution_read_zone: None,
                    cost_origin: Default::default(),
                })]
        });
        let membership = edited(&|ability| {
            ability.cost_paid_objects = vec![CostPaidObjectRecord::MembershipOnly(niv)]
        });
        refused_under_the_scope(&captured, &membership);

        let context = |edit: &dyn Fn(&mut TriggerSourceContext)| {
            edited(&|ability| edit(ability.trigger_source.as_mut().expect("a source context")))
        };
        let scoped =
            context(&|context| context.subject_scope = SubjectIncarnationScope::DepartureWindow);
        assert!(entry != scoped);
        assert!(position_eq(&entry, &scoped) && rendered_eq(&entry, &scoped));
        let costed = context(&|context| context.mana_cost = ManaCost::zero());
        assert!(entry != costed);
        assert!(!position_eq(&entry, &costed) && !rendered_eq(&entry, &costed));
    }

    /// `ManaPool` through `Player`, and `ManaUnit` through the journal entry that inserted it.
    #[test]
    fn a_pool_and_its_journaled_unit_differ_in_their_pip() {
        let (state, _) = altar_sacrificed();
        let player = &state.players[0];
        let (slot, unit) = player
            .mana_pool
            .slotted_units()
            .next()
            .expect("the Altar added mana");
        assert_eq!(unit.color, ManaType::Black);
        let mut repipped = player.clone();
        repipped
            .mana_pool
            .set_pip_at(slot, ManaPipId(unit.pip_id.0 + 1000));
        refused_under_the_scope(player, &repipped);

        let insert = state
            .resolved_rules_journal
            .entries()
            .iter()
            .find(|entry| matches!(entry.command, Some(ResolvedRulesCommand::ManaInsert(_))))
            .expect("the Altar's mana is journaled")
            .clone();
        let mut repipped = insert.clone();
        let Some(ResolvedRulesCommand::ManaInsert(command)) =
            &mut Arc::make_mut(&mut repipped).command
        else {
            unreachable!("matched above")
        };
        command.unit.pip_id = ManaPipId(command.unit.pip_id.0 + 1000);
        refused_under_the_scope(&insert, &repipped);
    }

    /// `LifeTotalReading` through the queued `PendingTriggerContext`.
    #[test]
    fn a_queued_context_differs_in_its_life_reading() {
        let state = play_with_fire_paused();
        let context = state.deferred_triggers[0].clone();
        let mut reread = context.clone();
        for event in &mut reread.trigger_events {
            if let GameEvent::LifeChanged {
                new_total: LifeTotalReading(Some(total)),
                ..
            } = event
            {
                total.total += 1;
            }
        }
        refused_under_the_scope(&context, &reread);
    }

    fn reported(a: &GameState, b: &GameState) -> Vec<String> {
        repetition_state_diff(a, b)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// `CombatState` through the window comparison: a pending assignment differs; an order-only
    /// difference in its assignments map does not.
    #[test]
    fn a_combat_differs_in_its_pending_damage_and_not_in_its_map_order() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let firemind =
            scenario.add_real_card(P0, "Niv-Mizzet, the Firemind", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(firemind, AttackTarget::Player(P1))])
            .expect("the Firemind attacks");
        let state = runner.state().clone();
        assert!(state
            .combat
            .as_ref()
            .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == firemind)));

        let mut pending = state.clone();
        pending.combat.as_mut().unwrap().pending_damage.push((
            firemind,
            DamageAssignment {
                target: DamageTarget::Player(P1),
                amount: 5,
            },
        ));
        assert_eq!(state.combat, pending.combat);
        assert!(!rendered_eq(&state.combat, &pending.combat));
        assert!(!repetition_states_equal(&state, &pending));
        assert_eq!(reported(&state, &pending), ["combat"]);

        let keys: Vec<ObjectId> = (100..116).map(ObjectId).collect();
        let assigned = |id: ObjectId| {
            (
                id,
                vec![DamageAssignment {
                    target: DamageTarget::Object(id),
                    amount: 1,
                }],
            )
        };
        let mut a = state.clone();
        a.combat.as_mut().unwrap().damage_assignments =
            keys.iter().copied().map(assigned).collect();
        let rendered = format!("{:?}", a.combat);
        let rebuilt = (0..64)
            .map(|_| {
                keys.iter()
                    .rev()
                    .copied()
                    .map(assigned)
                    .collect::<HashMap<_, _>>()
            })
            .find(|map| {
                let mut combat = a.combat.clone();
                combat.as_mut().unwrap().damage_assignments = map.clone();
                format!("{combat:?}") != rendered
            })
            .expect("a separately built map renders in a different order");
        let mut b = a.clone();
        b.combat.as_mut().unwrap().damage_assignments = rebuilt;
        assert_ne!(format!("{:?}", a.combat), format!("{:?}", b.combat));
        assert!(rendered_eq(&a.combat, &b.combat));
        assert!(repetition_states_equal(&a, &b));
        assert_eq!(reported(&a, &b), Vec::<String>::new());
    }

    /// CR 701.54a + CR 701.54d: Nazgûl ("When this creature enters, the Ring tempts you."), the
    /// only creature P0 controls, at the Ring's top tier: one more temptation keeps the level and
    /// the bearer and moves only the completed-temptation count, which the comparison refuses.
    #[test]
    fn a_temptation_at_the_top_tier_differs_in_its_count_alone() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        let nazgul = scenario.add_real_card(P0, "Nazgûl", Zone::Battlefield, db);
        let mut before = scenario.build().state().clone();
        before
            .ring_level
            .insert(P0, crate::game::effects::ring::RING_LEVEL_CAP);
        before.ring_bearer.insert(P0, Some(nazgul));
        before.ring_tempt_count.insert(P0, 4);
        let mut after = before.clone();
        let tempt = ResolvedAbility::new(Effect::RingTemptsYou, vec![], nazgul, P0);
        crate::game::effects::ring::resolve(&mut after, &tempt, &mut Vec::new())
            .expect("the Ring tempts P0");
        assert_eq!(after.ring_tempt_count[&P0], 5);
        assert!(!repetition_states_equal(&before, &after));
        assert_eq!(reported(&before, &after), ["ring_tempt_count"]);
    }

    /// CR 607.2a: Borg Cube ("Whenever this Spacecraft enters or attacks, assimilate a creature
    /// card exiled with it.") reads only its own pair's pile, so a link or a linked-exile LKI entry
    /// that differs only in its supplier is a different position.
    #[test]
    fn a_linked_exile_differs_in_its_supplier() {
        use crate::game::exile_links::{exiled_card_snapshot, resolving_exile_supplier};
        use crate::game::zones::create_object;
        use crate::types::ability::AbilityProvenance;
        use crate::types::game_state::{ExileLink, ExileLinkKind};
        use crate::types::identifiers::CardId;

        let mut state = GameState::new_two_player(7);
        let cube = create_object(
            &mut state,
            CardId(1),
            P0,
            "Borg Cube".into(),
            Zone::Battlefield,
        );
        let card = create_object(&mut state, CardId(2), P1, "Exiled".into(), Zone::Exile);
        let mut ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            cube,
            P0,
        );
        ability.source_incarnation = Some(state.objects[&cube].incarnation);
        ability.set_source_ability_provenance_recursive(Some(AbilityProvenance::Characteristic(
            CharacteristicSetRef::Own,
        )));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(900),
            source_id: cube,
            controller: P0,
            kind: StackEntryKind::ActivatedAbility {
                source_id: cube,
                ability: Box::new(ability),
            },
        });
        let paired = resolving_exile_supplier(&state, cube).expect("the pair resolves");
        assert!(matches!(paired, ExileSupplier::Paired(_)));
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&cube]);
        let pile = |state: &GameState| -> Vec<ObjectId> {
            crate::game::players::linked_exile_pile(state, &context)
                .iter()
                .map(|snapshot| snapshot.exiled_id)
                .collect()
        };

        let linked = |supplier| {
            let mut state = state.clone();
            state.exile_links.push(ExileLink {
                exiled_id: card,
                source_id: cube,
                kind: ExileLinkKind::TrackedBySource,
                supplier: Some(supplier),
            });
            state
        };
        let (a, b) = (linked(paired), linked(ExileSupplier::Granted));
        assert_eq!((pile(&a), pile(&b)), (vec![card], vec![]));
        assert!(!repetition_states_equal(&a, &b));
        assert_eq!(reported(&a, &b), ["exile_links"]);

        // CR 400.7: the Cube is a new object, so its old incarnation's pile is read from the LKI.
        state.objects.get_mut(&cube).unwrap().incarnation += 1;
        let departed = |supplier| {
            let mut state = state.clone();
            let snapshot =
                exiled_card_snapshot(&state, card, Some(supplier)).expect("the card is in exile");
            state.linked_exile_lki.insert(
                cube,
                vec![LinkedExileLki {
                    departed: context.identity.reference.incarnation,
                    successor: state.objects[&cube].incarnation,
                    snapshot: vec![snapshot],
                }],
            );
            state
        };
        let (a, b) = (departed(paired), departed(ExileSupplier::Granted));
        assert_eq!((pile(&a), pile(&b)), (vec![card], vec![]));
        assert!(!repetition_states_equal(&a, &b));
        assert_eq!(reported(&a, &b), ["linked_exile_lki"]);
    }

    /// `rendered_eq` decides as the whole renderings do: equal compact renderings, or else equal
    /// canonical ones; a call nested in a rendering decides on its own.
    #[test]
    fn rendered_eq_keeps_its_contract() {
        use crate::game::period_confirm::{AnswerReceipts, PerformedReach};
        fn reference<T: Debug>(a: &T, b: &T) -> bool {
            format!("{a:?}") == format!("{b:?}") || canonical_debug(a) == canonical_debug(b)
        }
        fn decides<T: Debug>(a: &T, b: &T, expected: bool) {
            assert_eq!(rendered_eq(a, b), expected, "{a:?} against {b:?}");
            assert_eq!(
                reference(a, b),
                expected,
                "the reference, {a:?} against {b:?}"
            );
        }
        decides(&"abc", &"abc", true);
        decides(&"abc", &"abd", false);
        decides(&1u32, &12u32, false);
        decides(&12u32, &1u32, false);

        let keys: Vec<u32> = (0..16).collect();
        let forward: HashMap<u32, u32> = keys.iter().map(|&key| (key, key)).collect();
        let reversed = (0..64)
            .map(|_| {
                keys.iter()
                    .rev()
                    .map(|&key| (key, key))
                    .collect::<HashMap<_, _>>()
            })
            .find(|map| format!("{map:?}") != format!("{forward:?}"))
            .expect("a separately built map renders in a different order");
        decides(&forward, &reversed, true);

        // Writes `self.0`, ignores the result, then writes "AB".
        struct Swallow(&'static str);
        impl Debug for Swallow {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let _ = f.write_str(self.0);
                f.write_str("AB")
            }
        }
        decides(&Swallow(""), &Swallow("X"), false);

        struct Nested(AnswerReceipts, AnswerReceipts);
        impl Debug for Nested {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", rendered_eq(&self.0, &self.1))
            }
        }
        let empty = AnswerReceipts::default();
        let mut declared = AnswerReceipts::default();
        declared.record_declared(
            1,
            PerformedReach {
                decisions: Vec::new(),
                reach: 0,
                ending: None,
                departures: Vec::new(),
            },
        );
        let same = || Nested(empty.clone(), empty.clone());
        let differs = || Nested(empty.clone(), declared.clone());
        decides(&same(), &differs(), false);
        decides(&differs(), &differs(), true);

        assert!(empty == declared, "equality-transparent outside the scope");
        let _strict = crate::types::mana::RenderingStrict::enter();
        assert!(empty == empty.clone());
        assert!(empty != declared);
    }

    /// CR 608.2h: `DepartedStackSpell` through the window comparison, after Cancel ("Counter
    /// target spell.") counters Lightning Bolt ("Lightning Bolt deals 3 damage to any target.");
    /// and `SpellCastReversal`, a rendered field, during Lightning Bolt's announcement (CR 601.2).
    #[test]
    fn a_departed_spell_and_an_announced_reversal_differ_in_what_they_skip() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = main_phase();
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let cancel = scenario.add_real_card(P1, "Cancel", Zone::Hand, db);
        scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
        scenario.with_mana_pool(P1, mana(ManaType::Blue, 3));
        let mut runner = scenario.build();

        let card_id = runner.state().objects[&bolt].card_id;
        let mut announced = runner.state().clone();
        crate::game::engine::apply(
            &mut announced,
            P0,
            GameAction::CastSpell {
                object_id: bolt,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the Bolt is announced");
        assert!(
            announced.spell_cast_reversal.is_some(),
            "{:?}",
            announced.waiting_for
        );
        let mut reversed = announced.clone();
        std::sync::Arc::make_mut(reversed.spell_cast_reversal.as_mut().unwrap())
            .undo
            .push(SpellCastUndo::Value {
                path: vec!["turn_number".to_string()],
                before: None,
            });
        assert!(reversed
            .spell_cast_reversal
            .as_ref()
            .is_some_and(|reversal| reversal.comparison_undo.is_some()));
        assert_eq!(announced.spell_cast_reversal, reversed.spell_cast_reversal);
        assert!(!repetition_states_equal(&announced, &reversed));
        assert_eq!(reported(&announced, &reversed), ["spell_cast_reversal"]);

        drop(runner.cast(bolt).target_player(P1).commit());
        runner.act(GameAction::PassPriority).expect("P0 passes");
        drop(runner.cast(cancel).target_object(bolt).commit());
        pass_until(&mut runner, |_| false);
        let countered = runner.state().clone();
        let departed = countered
            .departed_stack_spells
            .get(&bolt)
            .expect("the countered Bolt is recorded");
        assert_eq!(departed.len(), 1);
        let mut restamped = countered.clone();
        for (_, spell) in restamped
            .departed_stack_spells
            .get_mut(&bolt)
            .unwrap()
            .iter_mut()
        {
            spell.object.timestamp += 1;
        }
        assert_eq!(
            countered.departed_stack_spells,
            restamped.departed_stack_spells
        );
        assert!(!repetition_states_equal(&countered, &restamped));
        assert_eq!(reported(&countered, &restamped), ["departed_stack_spells"]);
    }
}

#[cfg(test)]
mod breakpoint_tests {
    use super::*;
    use crate::game::scenario::GameScenario;
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::ability::{AbilityKind, Effect};
    use crate::types::phase::Phase;

    /// The commands of one activation of `card`'s first activated ability whose effect `pick`
    /// accepts, beside two Swamps and a Swamp in P0's graveyard, and the watches its slice
    /// gathers over frames whose first two are the board before it.
    fn activated(
        card: &str,
        counters: u32,
        pick: impl Fn(&Effect) -> bool,
    ) -> (Vec<ResolvedRulesCommand>, Option<Vec<Watch>>) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..2 {
            scenario.add_real_card(PlayerId(0), "Swamp", Zone::Battlefield, db);
        }
        scenario.add_real_card(PlayerId(0), "Swamp", Zone::Graveyard, db);
        let source = scenario.add_real_card(PlayerId(0), card, Zone::Battlefield, db);
        let mut runner = scenario.build();
        if counters > 0 {
            runner
                .state_mut()
                .objects
                .get_mut(&source)
                .expect("the source")
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, counters);
        }
        let index = runner.state().objects[&source]
            .abilities
            .iter()
            .position(|a| a.kind == AbilityKind::Activated && pick(&a.effect))
            .expect("the activated ability");
        let before = runner.state().clone();
        runner.activate(source, index).resolve();
        let after = runner.state().clone();
        let slice = slice_between(&before, &after).expect("one turn");
        let commands = slice
            .entries
            .iter()
            .filter_map(|entry| entry.command.clone())
            .collect();
        (commands, gather_watches([&before, &before, &after], &slice))
    }

    /// CR 701.24a: Elixir of Immortality ("{2}, {T}: You gain 5 life. Shuffle this artifact and
    /// your graveyard into their owner's library.") randomizes a library, so its repetition ends
    /// the segment; Spike Feeder's "Remove a +1/+1 counter from this creature: You gain 2 life."
    /// shuffles nothing and spends a pool.
    #[test]
    fn a_library_shuffle_is_a_breakpoint_and_a_counter_spend_is_not() {
        let (commands, watches) = activated("Elixir of Immortality", 0, |_| true);
        let shuffles: Vec<CommandKind> = commands
            .iter()
            .filter(|command| matches!(command, ResolvedRulesCommand::LibraryShuffle(_)))
            .map(command_kind)
            .collect();
        assert_eq!(shuffles, vec![CommandKind::Breakpoint]);
        assert_eq!(watches, None);

        let (commands, watches) = activated("Spike Feeder", 2, |effect| {
            matches!(effect, Effect::GainLife { .. })
        });
        assert!(commands
            .iter()
            .all(|command| command_kind(command) != CommandKind::Breakpoint));
        let watches = watches.expect("no breakpoint");
        assert!(
            watches
                .iter()
                .any(|watch| matches!(watch.key, WatchKey::Pool(Pool::Counters(..)))),
            "{watches:?}"
        );
    }

    fn energy(delta: i32) -> ResolvedRulesCommand {
        ResolvedRulesCommand::PlayerEdit(ResolvedPlayerEditCommand {
            player: PlayerId(0),
            edit: ResolvedPlayerEdit::Energy { delta },
            cause: RulesExecutionNodeRef::Proposal(ResolvedCommandOrdinal(1)),
        })
    }

    /// CR 118.3: Aether Hub's "{T}, Pay {E}: Add one mana of any color." spends P0's energy,
    /// which cannot go below zero; a gain spends nothing.
    #[test]
    fn an_energy_spend_is_a_pool() {
        assert_eq!(
            command_kind(&energy(-1)),
            CommandKind::Watches(vec![WatchKey::Pool(Pool::Energy(PlayerId(0)))])
        );
        assert_eq!(command_kind(&energy(1)), CommandKind::Other);
    }

    /// CR 119.3: Serra Ascendant ("As long as you have 30 or more life, this creature gets +5/+5
    /// and has flying.") read beside Aetherflux Reservoir ("Whenever you cast a spell, you gain 1
    /// life for each spell you've cast this turn."), at lives 11, 13, 16 (margins life − 30).
    #[test]
    fn the_linear_walk_extrapolates_the_second_difference_and_the_offset_growth() {
        let margins = [-19, -17, -14];
        let start_only = [[0, 0]];
        assert_eq!(
            margin_crossing(margins, &start_only, Comparator::GE, 20),
            Some(4)
        );
        assert_eq!(
            margin_crossing(margins, &start_only, Comparator::GE, 3),
            None
        );
        let after_gain = [[0, 0], [2, 3]];
        assert_eq!(
            margin_crossing(margins, &after_gain, Comparator::GE, 20),
            Some(3)
        );
        assert_eq!(
            margin_crossing(margins, &after_gain, Comparator::GE, 2),
            None
        );
    }

    /// CR 603.2 + CR 608.2c: a trigger a repetition puts on the stack reads its own conditions —
    /// Scute Swarm's "If you control six or more lands, create a token that's a copy of this
    /// creature instead." is gathered from the slice's push when a sixth land enters.
    #[test]
    fn a_pushed_trigger_s_condition_is_read_from_its_push() {
        use crate::game::ability_scan::{ComparatorRead, ConditionComparator};
        use crate::types::ability::{QuantityExpr, QuantityRef};
        const SCUTE: &str = "Landfall — Whenever a land you control enters, create a 1/1 green Insect creature token. If you control six or more lands, create a token that's a copy of this creature instead.";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(PlayerId(0), "Scute Swarm", 1, 1, SCUTE);
        for _ in 0..5 {
            scenario.add_land(PlayerId(0), "Forest");
        }
        let land = scenario.add_land_to_hand(PlayerId(0), "Forest").id();
        let mut runner = scenario.build();
        let before = runner.state().clone();
        let card_id = before.objects[&land].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: land,
                card_id,
            })
            .expect("the land play");
        let after = runner.state().clone();
        let slice = slice_between(&before, &after).expect("one turn");
        assert!(
            slice.entries.iter().any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::StackPush(push))
                    if matches!(push.entry.kind, StackEntryKind::TriggeredAbility { .. })
            )),
            "reach: the landfall trigger is pushed"
        );
        let reads = pushed_comparators(&slice, &after);
        assert!(
            reads.iter().any(|record| matches!(
                &record.read,
                ComparatorRead::Stated(ConditionComparator {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { .. }
                    },
                    rhs: QuantityExpr::Fixed { value: 6 },
                    ..
                })
            )),
            "{reads:?}"
        );
    }

    /// CR 603.4 + CR 608.2c: a trigger a repetition puts on the stack reads its intervening-if —
    /// Nissa, Vastwood Seer's "if you control seven or more lands" is gathered from the slice's
    /// push when a seventh land enters.
    #[test]
    fn a_pushed_trigger_s_intervening_if_is_read_from_its_push() {
        use crate::game::ability_scan::{ComparatorRead, ConditionComparator};
        use crate::types::ability::{QuantityExpr, QuantityRef};
        const NISSA: &str = "When Nissa enters, you may search your library for a basic Forest card, reveal it, put it into your hand, then shuffle.\nWhenever a land you control enters, if you control seven or more lands, exile Nissa, then return her to the battlefield transformed under her owner's control.";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(PlayerId(0), "Nissa, Vastwood Seer", 2, 2, NISSA);
        for _ in 0..6 {
            scenario.add_land(PlayerId(0), "Forest");
        }
        let land = scenario.add_land_to_hand(PlayerId(0), "Forest").id();
        let mut runner = scenario.build();
        let before = runner.state().clone();
        let card_id = before.objects[&land].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: land,
                card_id,
            })
            .expect("the land play");
        let after = runner.state().clone();
        let slice = slice_between(&before, &after).expect("one turn");
        assert!(
            slice.entries.iter().any(|entry| matches!(
                &entry.command,
                Some(ResolvedRulesCommand::StackPush(push))
                    if matches!(
                        push.entry.kind,
                        StackEntryKind::TriggeredAbility { condition: Some(_), .. }
                    )
            )),
            "reach: the landfall trigger is pushed with its intervening-if"
        );
        let reads = pushed_comparators(&slice, &after);
        assert!(
            reads.iter().any(|record| matches!(
                &record.read,
                ComparatorRead::Stated(ConditionComparator {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { .. }
                    },
                    rhs: QuantityExpr::Fixed { value: 7 },
                    ..
                })
            )),
            "{reads:?}"
        );
    }

    /// `state` with `damage` marked on each of `ids`.
    fn marked(state: &GameState, ids: &[ObjectId], damage: u32) -> GameState {
        let mut state = state.clone();
        for id in ids {
            state
                .objects
                .get_mut(id)
                .expect("a creature")
                .set_damage_marked(damage);
        }
        state
    }

    /// CR 702.12b + CR 704.5f + CR 704.5g: Darksteel Myr ("Indestructible (Damage and effects that
    /// say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still
    /// dies.)") and an Ornithopter ("Flying") under its controller's Darksteel Forge ("Artifacts
    /// you control have indestructible. (Effects that say \"destroy\" don't destroy them. Artifact
    /// creatures with indestructible can't be destroyed by damage.)") cross on no damage; an
    /// opponent's Ornithopter, the Ornithopter once the Forge is gone, and the Myr at toughness 0
    /// still cross.
    #[test]
    fn an_indestructible_creature_crosses_on_its_toughness_and_not_its_damage() {
        let db = crate::test_support::shared_card_db();
        let board = |forge: bool| {
            let mut scenario = GameScenario::new_n_player(2, 7);
            scenario.at_phase(Phase::PreCombatMain);
            let ids = [
                scenario.add_real_card(PlayerId(0), "Darksteel Myr", Zone::Battlefield, db),
                scenario.add_real_card(PlayerId(0), "Ornithopter", Zone::Battlefield, db),
                scenario.add_real_card(PlayerId(1), "Ornithopter", Zone::Battlefield, db),
            ];
            if forge {
                scenario.add_real_card(PlayerId(0), "Darksteel Forge", Zone::Battlefield, db);
            }
            let mut state = scenario.build().state().clone();
            layers::evaluate_layers(&mut state);
            (state, ids)
        };
        let (with, [myr, granted, unreached]) = board(true);
        assert!(with.objects[&granted].has_keyword(&Keyword::Indestructible));
        assert!(!with.objects[&unreached].has_keyword(&Keyword::Indestructible));

        let five = marked(&with, &[myr, granted, unreached], 5);
        assert_eq!(
            [myr, granted, unreached].map(|id| survival_margin(&five, id)),
            [Some(1), Some(2), Some(-3)]
        );

        let frames = [0, 1, 2].map(|damage| marked(&with, &[myr, granted], damage));
        assert_eq!(survival_crossing(frames.each_ref()), None);
        let frames = [0, 1, 2].map(|damage| marked(&with, &[unreached], damage));
        assert_eq!(
            survival_crossing(frames.each_ref()),
            Some(MeasuredRepetition::Second)
        );

        let (without, ids) = board(false);
        assert_eq!(ids, [myr, granted, unreached]);
        let with = marked(&with, &[granted], 5);
        let without = marked(&without, &[granted], 5);
        assert_eq!(
            survival_crossing([&with, &with, &without]),
            Some(MeasuredRepetition::Second)
        );
        assert_eq!(survival_crossing([&with, &with, &with]), None);

        let mut shrunk = with.clone();
        shrunk
            .objects
            .get_mut(&myr)
            .expect("the Myr")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 1);
        layers::evaluate_layers(&mut shrunk);
        assert_eq!(shrunk.objects[&myr].toughness(Reader::Outside), Some(0));
        assert_eq!(
            survival_crossing([&with, &with, &shrunk]),
            Some(MeasuredRepetition::Second)
        );
    }

    /// CR 704.5g + CR 702.12b + CR 120.6: under Zilortha, Strength Incarnate ("Trample\nLethal
    /// damage dealt to creatures you control is determined by their power rather than their
    /// toughness."), its controller's Ornithopter ("Flying") and Mosscoat Goriak ("Vigilance")
    /// cross where lethal damage by power, at least 1, is marked, Zilortha crosses nowhere below
    /// its power, and an opponent's Ornithopter crosses by toughness.
    #[test]
    fn a_survival_margin_reads_the_lethal_damage_threshold() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let zilortha = scenario.add_real_card(
            PlayerId(0),
            "Zilortha, Strength Incarnate",
            Zone::Battlefield,
            db,
        );
        let mine = scenario.add_real_card(PlayerId(0), "Ornithopter", Zone::Battlefield, db);
        let theirs = scenario.add_real_card(PlayerId(1), "Ornithopter", Zone::Battlefield, db);
        let goriak = scenario.add_real_card(PlayerId(0), "Mosscoat Goriak", Zone::Battlefield, db);
        let mut board = scenario.build().state().clone();
        layers::evaluate_layers(&mut board);

        for damage in 0..=3 {
            let state = marked(
                &marked(&board, &[mine, theirs, goriak], damage),
                &[zilortha],
                damage + 2,
            );
            for id in [zilortha, mine, theirs, goriak] {
                let obj = &state.objects[&id];
                assert_eq!(
                    survival_margin(&state, id).expect("a creature") <= 0,
                    lethal_damage::is_destroyed_by_lethal_damage(
                        &state,
                        obj,
                        obj.damage_marked(Reader::Outside),
                        false,
                        &[]
                    ),
                    "{} at {} damage",
                    obj.name,
                    obj.damage_marked(Reader::Outside)
                );
            }
        }

        let crossing = |ids: &[ObjectId], damage: [u32; 3]| {
            let frames = damage.map(|damage| marked(&board, ids, damage));
            survival_crossing(frames.each_ref())
        };
        assert_eq!(
            crossing(&[goriak], [0, 1, 2]),
            Some(MeasuredRepetition::Second)
        );
        assert_eq!(
            crossing(&[mine], [0, 0, 1]),
            Some(MeasuredRepetition::Second)
        );
        assert_eq!(crossing(&[theirs], [0, 0, 1]), None);
        assert_eq!(crossing(&[zilortha], [2, 3, 4]), None);
    }
}

#[cfg(test)]
mod grouped_tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::actions::GameAction;
    use crate::types::game_state::RandomDraw;
    use crate::types::mana::{ManaType, ManaUnit};
    use crate::types::phase::Phase;
    use rand::RngCore;

    fn mana(state: &mut GameState, kinds: &[ManaType]) {
        for &kind in kinds {
            let _ = state.add_mana_to_pool(P0, ManaUnit::new(kind, ObjectId(0), false, vec![]));
        }
    }

    /// The board before P0 casts Crazed Firecat ("When this creature enters, flip a coin until you
    /// lose a flip. Put a +1/+1 counter on this creature for each flip you won.") and the board
    /// after its enters trigger resolves.
    fn firecat_frames() -> (GameState, GameState) {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(2, 11);
        scenario.at_phase(Phase::PreCombatMain);
        let firecat = scenario.add_real_card(P0, "Crazed Firecat", Zone::Hand, db);
        let mut runner = scenario.build();
        mana(runner.state_mut(), &[ManaType::Red; 7]);
        let before = runner.state().clone();
        runner.cast(firecat).resolve();
        let after = runner.state().clone();
        assert!(after.stack.is_empty(), "the enters trigger resolved");
        (before, after)
    }

    fn has_receipt(slice: &RepetitionSlice) -> bool {
        receipts(slice).next().is_some()
    }

    fn predecessor_of(state: &GameState) -> Predecessor {
        Predecessor::of(Footprint::of(state, 0), state).expect("one turn")
    }

    /// CR 732.2a: a repetition's receipts chain over its generator span and are its every outcome
    /// draw, so the window feeds it; one more outcome draw without a receipt refuses it.
    #[test]
    fn receipts_that_chain_feed_the_window_and_an_unreceipted_draw_refuses() {
        let (before, after) = firecat_frames();
        let slice = slice_between(&before, &after).expect("one turn");
        assert!(has_receipt(&slice), "reach: the flips left receipts");
        assert!(chained_results(&slice, &before, &after).is_some());
        let mut groups = Groups::default();
        assert!(matches!(
            groups.measure([&before, &before, &after], 0, 0),
            GroupAnswer::Learning
        ));
        assert_eq!(groups.groups.len(), 1);

        let mut drew = after.clone();
        drew.rng.draw(RandomDraw::Outcome).next_u32();
        assert!(chained_results(&slice, &before, &drew).is_none());
        let mut groups = Groups::default();
        assert!(matches!(
            groups.measure([&before, &before, &drew], 0, 0),
            GroupAnswer::Refused
        ));
        assert!(groups.groups.is_empty());
    }

    /// CR 705.1 + CR 732.2a: the strided advance draws nothing, so it cannot represent a receipt.
    #[test]
    fn the_strided_advance_never_moves_a_receipt() {
        let (before, after) = firecat_frames();
        let mut slice = slice_between(&before, &after).expect("one turn");
        let strides = Strides::measure(&before, &after).expect("every mark moved forward");
        let rebase = Rebase::steady(&Marks::of(&before), &strides);
        assert_eq!(
            advance_identities(&slice, &rebase, &[], &[], &[], &after).map(drop),
            Err(BatchRefusal::Unrepresentable)
        );
        slice
            .entries
            .retain(|entry| !matches!(entry.command, Some(ResolvedRulesCommand::RandomDraw(_))));
        assert!(advance_identities(&slice, &rebase, &[], &[], &[], &after).is_ok());
    }

    fn with_objects(next_object_id: u64) -> GameState {
        let mut state = GameState::new_two_player(7);
        state.next_object_id = next_object_id;
        state
    }

    /// A grouped re-base's window starts at the template predecessor's mark, wider than its
    /// offset here, where the steady window is one stride wide.
    #[test]
    fn the_grouped_window_starts_at_the_predecessors_mark() {
        let (predecessor, start, live) = (with_objects(30), with_objects(40), with_objects(43));
        let grouped = Rebase::grouped(
            [&Marks::of(&predecessor), &Marks::of(&start)],
            &Marks::of(&live),
            BTreeMap::new(),
            Vec::new(),
        )
        .expect("no mark moved backwards");
        let steady = Rebase::steady(
            &Marks::of(&start),
            &Strides::measure(&start, &live).expect("every mark moved forward"),
        );
        let moved = |rebase: &Rebase, mut value: u64| {
            rebase
                .advance(Allocator::Object, &mut value)
                .expect("no overflow");
            value
        };
        for rebase in [&grouped, &steady] {
            assert_eq!(moved(rebase, 41), 44, "minted");
            assert_eq!(moved(rebase, 38), 41, "carried");
            assert_eq!(moved(rebase, 5), 5, "older");
        }
        assert_eq!(moved(&grouped, 35), 38);
        assert_eq!(moved(&steady, 35), 35);
        assert_eq!(
            Rebase::grouped(
                [&Marks::of(&predecessor), &Marks::of(&live)],
                &Marks::of(&start),
                BTreeMap::new(),
                Vec::new()
            ),
            None
        );
    }

    /// The carried cards are read from the predecessor's own start, not one stride back.
    #[test]
    fn the_carried_window_is_the_predecessors_own() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(2, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let divinations: Vec<ObjectId> = (0..2)
            .map(|_| scenario.add_real_card(P0, "Divination", Zone::Hand, db))
            .collect();
        let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        for _ in 0..6 {
            scenario.add_real_card(P0, "Island", Zone::Library, db);
        }
        let mut runner = scenario.build();
        let p0 = runner.state().clone();
        mana(runner.state_mut(), &[ManaType::Blue; 3]);
        runner.cast(divinations[0]).resolve();
        let card_id = runner.state().objects[&forest].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: forest,
                card_id,
            })
            .expect("P0 plays the Forest");
        mana(runner.state_mut(), &[ManaType::Green; 2]);
        runner.cast(bears).resolve();
        let s0 = runner.state().clone();
        mana(runner.state_mut(), &[ManaType::Blue; 3]);
        runner.cast(divinations[1]).resolve();
        let s1 = runner.state().clone();

        let member = slice_between(&s0, &s1).expect("one turn");
        let (cards, _) = positional_cards(&member, &s0);
        assert_eq!(
            cards.iter().map(|card| card.order).collect::<Vec<_>>(),
            [PositionOrder::Library, PositionOrder::Library],
            "reach: the member drew two library cards"
        );
        let carried = carried_cards(&s0, p0.zone_changes_this_turn.len(), &cards);
        let drawn: Vec<ObjectId> = s0
            .zone_changes_this_turn
            .iter()
            .skip(p0.zone_changes_this_turn.len())
            .filter(|record| record.from_zone == Some(Zone::Library))
            .map(|record| record.object_id)
            .collect();
        assert_eq!(drawn.len(), 2);
        assert_eq!(
            carried
                .iter()
                .map(|carried| carried.card.id)
                .collect::<Vec<_>>(),
            drawn
        );
        let (len0, len1) = (
            s0.zone_changes_this_turn.len(),
            s1.zone_changes_this_turn.len(),
        );
        assert!(carried_cards(&s0, len0 - (len1 - len0), &cards).is_empty());
    }

    /// CR 603.3b: a group measured under one order memory never answers under another.
    #[test]
    fn the_order_count_is_part_of_the_key() {
        let (before, after) = firecat_frames();
        let frames = [&before, &before, &after];
        let mut apart = Groups::default();
        apart.measure(frames, 0, 0);
        apart.measure(frames, 1, 0);
        assert_eq!(apart.groups.len(), 2);
        assert!(apart
            .groups
            .iter()
            .all(|group| matches!(group.stage, Stage::One(_))));

        let mut together = Groups::default();
        together.measure(frames, 0, 0);
        together.measure(frames, 0, 0);
        assert_eq!(together.groups.len(), 1);
    }

    /// CR 732.1b + CR 704.5a: a group whose second member does not certify answers `Refused` and
    /// keeps both members; only a member whose start fails the group's regime replaces it.
    #[test]
    fn a_refused_certification_keeps_the_group_and_only_a_failed_regime_replaces_it() {
        let (before, after) = firecat_frames();
        let mut raised = after.clone();
        raised.players[1].life += 1;
        let lookup = |groups: &mut Groups| groups.lookup(&before, 0, &predecessor_of(&before));

        let mut groups = Groups::default();
        groups.measure([&before, &before, &after], 0, 0);
        groups.measure([&before, &before, &after], 0, 0);
        assert!(matches!(lookup(&mut groups), GroupAnswer::Certified(_)));
        assert!(matches!(groups.groups[0].stage, Stage::Certified(_)));

        let mut groups = Groups::default();
        groups.measure([&before, &before, &after], 0, 0);
        groups.measure([&before, &before, &raised], 0, 0);
        assert!(matches!(lookup(&mut groups), GroupAnswer::Refused));
        let held = |groups: &Groups| {
            (
                groups.groups.len(),
                match &groups.groups[0].stage {
                    Stage::One(_) => 1,
                    Stage::Pair { .. } => 2,
                    Stage::Certified(_) => 0,
                },
            )
        };
        assert_eq!(held(&groups), (1, 2));

        groups.measure([&before, &before, &after], 0, 0);
        assert_eq!(held(&groups), (1, 2), "the regime holds: not stored");
        let mut losing = before.clone();
        losing.players[0].life = 0;
        assert!(crate::game::sba::has_pending_player_loss_sba(&losing, None));
        groups.measure([&losing, &losing, &after], 0, 0);
        assert_eq!(held(&groups), (1, 1));
        assert!(matches!(
            &groups.groups[0].stage,
            Stage::One(member) if member.start.players[0].life == 0
        ));
    }

    /// P0's board with Crazed Firecat's enters trigger on the stack.
    fn firecat_trigger_on_the_stack() -> GameState {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new_n_player(2, 11);
        scenario.at_phase(Phase::PreCombatMain);
        let firecat = scenario.add_real_card(P0, "Crazed Firecat", Zone::Hand, db);
        let mut runner = scenario.build();
        mana(runner.state_mut(), &[ManaType::Red; 7]);
        drop(runner.cast(firecat).commit());
        runner.pass_both_players();
        runner.state().clone()
    }

    /// CR 400.7 + CR 608.2h: the start frames' stacks pair entry by entry, one to one per
    /// allocator.
    #[test]
    fn the_start_correspondence_pairs_stacks_one_to_one() {
        let triggered = firecat_trigger_on_the_stack();
        let entry = triggered.stack.last().expect("the enters trigger").clone();
        let timestamps = |entry: &mut StackEntry, value: Option<u64>| {
            let mut count = 0;
            entry.operands(&mut |operand| {
                if let Operand::Id(Allocator::Timestamp, held) = operand {
                    count += 1;
                    if let Some(value) = value {
                        *held = value;
                    }
                }
            });
            count
        };
        assert!(
            timestamps(&mut entry.clone(), None) > 0,
            "reach: the trigger carries a timestamp"
        );
        let with = |values: &[u64]| {
            let mut state = triggered.clone();
            state.stack = values
                .iter()
                .map(|&value| {
                    let mut entry = entry.clone();
                    timestamps(&mut entry, Some(value));
                    entry
                })
                .collect();
            state
        };
        let paired = start_correspondence(&with(&[3, 4]), &with(&[7, 8])).expect("pairs");
        assert_eq!(
            (
                paired[&(Allocator::Timestamp, 3)],
                paired[&(Allocator::Timestamp, 4)]
            ),
            (7, 8)
        );
        let refused = Err(BatchRefusal::Unrepresentable);
        assert_eq!(
            start_correspondence(&with(&[3, 4]), &with(&[7, 7])),
            refused
        );
        assert_eq!(
            start_correspondence(&with(&[3, 3]), &with(&[7, 8])),
            refused
        );
        assert_eq!(start_correspondence(&with(&[3]), &with(&[7, 8])), refused);
    }
}
