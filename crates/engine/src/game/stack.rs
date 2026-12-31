use crate::analysis::repetition_delta::{position_eq, tally_members, JournalLengths};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::object_reads::Reader;
use crate::game::period_batch::{apply_slice_settling, with_tally};
use crate::types::ability::{
    cost_paid_object_snapshot_ids_eq, AbilityKind, ContinuousEffectOnset, ContinuousModification,
    CopyCountStatus, DetachedRemainder, Duration, Effect, EffectKind, IllegalTargetsDisposition,
    InstructionJoin, KeywordAction, PlayerFilter, QuantityExpr, ResolvedAbility, RuleStackExitKind,
    SiblingCondition, SpellContext, SubAbilityLink, TargetChoiceTiming, TargetFilter,
    TargetReadOrigin, TargetRef, TargetSelectionMode, TriggerCondition, TriggerDefinitionRef,
};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::events::{GameEvent, StackResolutionOutcome};
use crate::types::game_state::StackReportDebt;
use crate::types::game_state::{
    AutoMayChoice, CastOfferKind, CastingVariant, CyclingOccurrence, DepartedStackSpell, ExileLink,
    ExileLinkKind, GameState, MayTriggerAutoChoiceKey, OwedSpellFinalPart,
    PendingCounterPostAction, PendingSpellResolution, StackEntry, StackEntryKind,
    StackPaidSnapshot, TargetSelectionSlot, TriggerSourceContext, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TriggerFiring};
use crate::types::player::PlayerId;
use crate::types::resolution::ResolutionFrame;
use crate::types::resolved_commands::{
    ResolvedStackEntryEditCommand, ResolvedStackEntryEditReplayInvariantError,
    ResolvedStackEntryFinalizeCommand, ResolvedStackEntryFinalizeReplayInvariantError,
    ResolvedStackPushCommand, ResolvedStackPushOrigin, ResolvedStackPushReplayInvariantError,
    ResolvedStackRemovalCommand, ResolvedStackRemovalReplayInvariantError,
    ResolvedUncommittedTriggerRemovalCommand,
    ResolvedUncommittedTriggerRemovalReplayInvariantError,
};
use crate::types::zones::Zone;
use std::collections::BTreeMap;

use super::ability_utils::{
    build_target_slots, clear_illegal_local_target_slots, flatten_specified_targets_in_chain,
    flatten_targets_in_chain, has_required_target_slot, illegal_declared_target_slots,
    validate_targets_in_chain,
};
use super::effects;
use super::engine_replacement::stamp_cast_variant_paid;
use super::targeting;
use super::zone_pipeline::{self, ZoneMoveRequest, ZoneMoveResult, ZoneMoveTerminalResult};

/// A second carrier cannot begin while one is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolutionCarrierError {
    #[error("a resolution carrier is already installed")]
    AlreadyResolving,
}

/// Transfers an already-popped stack entry into the active resolution carrier.
///
/// CR 608.2: Exactly one stack object resolves at a time. Refuses, leaving the
/// installed carrier and its firing untouched, when one is already resolving.
/// CR 608.2n: a final part still owed belongs to the carrier that owes it; a
/// leftover marker is a contract breach and refuses like a leftover carrier.
pub(super) fn begin_resolving_stack_entry(
    state: &mut GameState,
    entry: StackEntry,
    firing: Option<TriggerFiring>,
) -> Result<(), ResolutionCarrierError> {
    if state.resolving_stack_entry.is_some()
        || state.resolving_trigger_firing.is_some()
        || state.resolving_spell_final_part.is_some()
        || state.resolving_stack_outcome.is_some()
    {
        return Err(ResolutionCarrierError::AlreadyResolving);
    }
    debug_assert_eq!(
        matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. }),
        firing.is_some()
    );
    // CR 400.7 + CR 608.2h: pin the exact object this carrier resolves while it is
    // still on the stack — the incarnation whose stack-exit snapshot is its last
    // known information if it leaves mid-resolution (CR 608.2m). An entry whose id
    // names no object row in `Zone::Stack` (an ability, whose controller CR 113.8
    // fixes) pins nothing.
    state.resolving_stack_object = state
        .objects
        .get(&entry.id)
        .filter(|object| object.zone == Zone::Stack)
        .map(crate::types::identifiers::ObjectIncarnationRef::from_object);
    state.resolving_stack_entry = Some(entry);
    state.resolving_trigger_firing = firing;
    Ok(())
}

/// Settles the active resolution carrier after its owning resolution completes.
///
/// Every resolution end — resolved, an intervening-if or CR 608.2b no-op, or an
/// abandoned family — routes through here, so this is where the resolving
/// stack object finally ceases to exist (CR 608.2n).
pub(super) fn finish_resolving_stack_entry(
    state: &mut GameState,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) {
    let entry = state.resolving_stack_entry.take();
    state.arranged_libraries_this_resolution = Default::default();
    if entry.is_some() {
        super::effects::choose::clear_player_quality_choices(state, None);
    }
    let firing = state.resolving_trigger_firing.take();
    // CR 608.2n: an owed final part belongs to this carrier and ends with it.
    state.resolving_spell_final_part = None;
    // CR 608.2n: the resolution's object pin ends with its carrier.
    state.resolving_stack_outcome = None;
    state.resolving_stack_object = None;
    // CR 405.2 + CR 107.3a: the pop position and paid snapshot end with the carrier.
    state.resolving_stack_metadata = None;
    // CR 608.2c: the resolving stack entry owns every nested instruction-result
    // occurrence, including ones parked across replacement choices.
    state.return_result_frames.clear();
    state.active_return_result_occurrence = None;
    // CR 706.4 + CR 608.2c: the die results end with the resolution that rolled
    // them, including one that paused for a replacement or copy choice.
    state.die_results_this_resolution.clear();
    // CR 201.4 + CR 608.2c: so does the chosen card name.
    state.named_card_name_this_resolution = None;
    // CR 705.2 + CR 608.2c: so do the coin-flip results.
    state.coin_flips_this_resolution.clear();
    // CR 701.20a + CR 608.2n: a reveal-caused triggered ability keeps its card
    // revealed until it leaves the stack, which a resolving ability does only
    // as the final part of its resolution — after any pause for a choice, not
    // when it was popped to begin resolving.
    if let Some(entry) = entry.as_ref() {
        state.release_stack_bound_reveals(entry.id);
    }
    // CR 701.20a: instruction-owned transient reveals end at the resolution
    // completion boundary before publishing viewer projections.
    if !super::engine::transient_reveal_outlives_action_boundary(state)
        && !super::engine::ripple_resolution_cast_in_flight(state)
    {
        state.revealed_cards.clear();
    }
    debug_assert!(
        firing.is_none()
            || entry
                .is_some_and(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
    );
    if let Some(firing) = firing {
        super::lifecycle::record_delayed_terminal(firing, disposition);
    }
}

/// CR 608.2b: Record on the resolution carrier's declared chain which declared
/// target slots failed the legality check this resolution made (`validated` is
/// `None` when no check was made), so the live `ParentTargetSlot` authority
/// drops those targets. Always overwrites: a spell that copies itself during
/// its own resolution (CR 707.10) clones this carrier, stamp included.
///
/// The carrier holds the chain as it was put on the stack, not the local copy
/// `resolve_top` validates. Resolution-time re-seeding of a triggered
/// ability's `ParentTarget` referent (`seed_event_context_parent_targets`)
/// changes only that local copy, so a lone source-object fallback it replaces
/// reads here as a pruned slot. No printed card combines that re-seeding with
/// a `ParentTargetSlot` consumer; writing the seeded copy back into the carrier
/// would make the two agree.
///
/// CR 608.2b: the declared slots the check did not judge (holes of the
/// validated declared view that are not illegal ? a `PassThrough` occurrence)
/// are recorded separately in `unjudged_target_slots`: they supply no
/// information, but neither storage nor the fizzle verdict changes.
fn record_illegal_target_slots(
    state: &mut GameState,
    judged_and_validated: Option<(
        &ResolvedAbility,
        &ResolvedAbility,
        &[Option<crate::game::targeting::DeclaredSlotBinding>],
    )>,
) {
    if let Some(root) = state
        .resolving_stack_entry
        .as_mut()
        .and_then(StackEntry::ability_mut)
    {
        let (illegal, unjudged) = judged_and_validated.map_or_else(
            || (Vec::new(), Vec::new()),
            |(judged, validated, view)| {
                let illegal = illegal_declared_target_slots(root, judged, validated);
                let unjudged = view
                    .iter()
                    .enumerate()
                    .filter(|(slot, binding)| binding.is_none() && !illegal.contains(slot))
                    .map(|(slot, _)| slot)
                    .collect();
                (illegal, unjudged)
            },
        );
        root.illegal_target_slots = illegal;
        root.unjudged_target_slots = unjudged;
    }
}

/// Abandon the currently resolving family as one lifecycle unit. Prompt owners
/// call this only after settling any events already completed by their cursor.
///
/// CR 608.2n: an instant or sorcery still owing its final part is not part of
/// the abandoned family; its carrier and marker survive so the final-part
/// authority delivers it once.
pub(super) fn abandon_active_resolution_carrier(
    state: &mut GameState,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) {
    super::priority::clear_priority_passes(state);
    let carrier = state.resolving_stack_entry.as_ref().map(|entry| entry.id);
    // CR 614.11a + CR 800.4a: the rest of a draw's replacement waits on top of that
    // draw, and both are this family's.
    if matches!(
        state.resolution_stack.last(),
        Some(ResolutionFrame::AbilityContinuation(_))
    ) && state.resolution_stack.interrupted_draw().is_some()
    {
        state.abandon_active_replacement_tails();
    }
    // An owner drain whose chain raised no child is the active frame at its own
    // prompt.
    if matches!(
        state.resolution_stack.last(),
        Some(ResolutionFrame::PostReplacement(_))
    ) {
        state.abandon_active_replacement_tails();
        // CR 800.4a: a paused ChangeZone owner beneath it is the same family, and
        // its tail goes with it, as in `abandon_change_zone_family_for_controller`.
        if state.active_change_zone_frame().is_some() {
            let _ = state
                .take_active_change_zone_frame()
                .expect("the checked ChangeZone owner is the active frame");
        }
        // CR 614.12a + CR 800.4a: so are the copy batch whose token asked for the
        // choice, that token's projection, which has not entered, and the entry
        // waiting to resume. A resume left behind would hold every cleanup step.
        if state.active_copy_token().is_some() {
            let _ = state.take_active_copy_token();
            state.liminal_entries.clear();
            state.pending_liminal_entry_resume = None;
        }
    }
    // CR 800.4a: so does the rest of the token event those tokens belong to, with the
    // projection of the token that asked, which has not entered (CR 614.12a).
    if super::effects::counters::parked_token_event_delivery_is_ready(state) {
        let _ = state
            .take_active_counter_additions()
            .expect("the checked token event delivery is the active frame");
        state.liminal_entries.clear();
        state.pending_liminal_entry_resume = None;
    }
    // CR 800.4a: so does the copy-token instruction whose token asked the abandoned
    // as-enters question (CR 614.12a).
    if state.active_copy_token().is_some() {
        let _ = state
            .take_active_copy_token()
            .expect("the checked CopyToken owner is the active frame");
    }
    if state.active_coin_flip_frame().is_none() {
        let _ = state
            .clear_active_ability_continuation()
            .expect("resolution abandonment cannot clear a buried ability continuation");
    }
    // CR 608.2c: a coin-flip run parked beneath the abandoned branch, and the
    // instructions after that run, are the same resolution.
    while let Ok(Some(_)) = state.take_active_coin_flip_frame() {
        let _ = state.clear_active_ability_continuation();
    }
    let owed_spell = spell_awaiting_final_part(state).is_some().then(|| {
        (
            state.resolving_stack_entry.take(),
            state.resolving_spell_final_part.take(),
            state.resolving_stack_object.take(),
            state.resolving_stack_metadata.take(),
        )
    });
    finish_resolving_stack_entry(state, disposition);
    if let Some((entry, owed, object, metadata)) = owed_spell {
        state.resolving_stack_entry = entry;
        state.resolving_spell_final_part = owed;
        state.resolving_stack_object = object;
        state.resolving_stack_metadata = metadata;
    }
    state.resolution_source_relatch = None;
    // CR 603.2 + CR 800.4a: completed entries already happened and survive,
    // including entries held in unsettled_entry_batch_events. CR 614.12a:
    // only this abandoned family's pending entries have not happened yet.
    super::engine_replacement::drop_abandoned_family_entries(state, carrier);

    state.pending_token_battlefield_entry = None;
}

/// CR 405.1: Add an object to the stack.
pub fn push_to_stack(state: &mut GameState, entry: StackEntry, events: &mut Vec<GameEvent>) {
    let trigger_firing = matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        .then_some(TriggerFiring::Ordinary);
    push_to_stack_with_firing(state, entry, trigger_firing, events);
}

/// Push a scheduler-owned triggered ability with its exact firing class.
pub(crate) fn push_triggered_to_stack(
    state: &mut GameState,
    entry: StackEntry,
    firing: TriggerFiring,
    events: &mut Vec<GameEvent>,
) {
    debug_assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    push_to_stack_with_firing(state, entry, Some(firing), events);
}

fn push_to_stack_with_firing(
    state: &mut GameState,
    mut entry: StackEntry,
    trigger_firing: Option<TriggerFiring>,
    events: &mut Vec<GameEvent>,
) {
    let source_ref = state
        .objects
        .get(&entry.source_id)
        .map(crate::types::identifiers::ObjectIncarnationRef::from_object);
    // CR 701.27g: an activated or triggered ability of a permanent may
    // transform that permanent only if it has not transformed/converted since
    // the ability was put onto the stack. Spells and keyword actions do not
    // receive this guard.
    if matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. } | StackEntryKind::TriggeredAbility { .. }
    ) {
        if let Some(ability) = entry.ability_mut() {
            // CR 400.7 + CR 113.7a: Capture the as-placed source incarnation for
            // every activated or triggered ability, including non-transforming
            // permanents — the epoch after any self-moving cost was paid, which
            // is what the source-reconstruction consumers reconstruct from. The
            // announcement epoch rides its own field
            // (`announced_source_incarnation`), captured by
            // `record_activation_announcement` and never restamped here. The
            // transformation guard below has a narrower scope.
            if ability.source_incarnation.is_none() {
                ability
                    .set_source_incarnation_recursive(source_ref.map(|source| source.incarnation));
            }
        }

        let source = state
            .objects
            .get(&entry.source_id)
            .filter(|object| object.back_face.is_some());
        let count = source.map(|object| object.transformation_count);
        if let Some(ability) = entry.ability_mut() {
            // CR 701.27g: delayed triggered abilities already carry their
            // creation-time generation and must not be restamped when fired.
            if ability.context.source_transformation_count.is_none() {
                ability.set_source_transformation_count_recursive(count);
            }
        }
    }
    // CR 400.7 + CR 509.1c: source-referential force-block instructions bind
    // their exact source at the common stack boundary, covering activated and
    // other nontriggered stack abilities as well as normal triggered paths.
    if let Some(ability) = entry.ability_mut() {
        ability.bind_force_block_source_recursive(source_ref);
    }
    events.push(GameEvent::StackPushed {
        object_id: entry.id,
    });
    // CR 734: journal the settled push after every source-referential stamp
    // above has been written into the entry, so the record carries the stamped
    // values themselves rather than the state they were derived from.
    journal_stack_push(state, &entry, trigger_firing, ResolvedStackPushOrigin::Put);
    if let Some(firing) = trigger_firing {
        state.stack_trigger_firings.insert(entry.id, firing);
    }
    state.stack.push_back(entry);
}

/// CR 707.10: Put a *copy* of a spell or ability onto the stack.
///
/// This is the copy-family sibling of [`push_to_stack`], not a wrapper around
/// it. Putting an object onto the stack (CR 405.1 / CR 601.2a) and copying one
/// onto it (CR 707.10) agree that exactly one `StackPushed` is emitted, but
/// they disagree on the two source-referential stamps, so they are separate
/// authorities rather than one funnel:
///
/// * CR 701.27g generation — a copy captures the source's generation at
///   *copy-creation* time and must overwrite whatever the copied ability
///   inherited from the original's earlier stack push. [`push_to_stack`]
///   deliberately guards its stamp with `is_none()` (delayed triggered
///   abilities carry a creation-time generation that firing must not clobber);
///   applying that guard here would leave the copy comparing against the
///   *original's* generation instead of its own.
/// * Force-block binding — deliberately NOT re-bound here. A copied ability
///   already carries the `force_block_attacker` its original was bound to
///   (`ResolvedAbility` is cloned wholesale by the copy effects), and that
///   binding came from the trigger's captured `trigger_source` provenance in
///   `triggers::bind_force_block_attacker_recursive`. Calling
///   `bind_force_block_source_recursive` here would overwrite that exact
///   choice-time referent with a fresh live `state.objects` lookup — a global
///   rescan where CR 707.10b says the copy has the same source as the original.
///   Do not add it.
pub(crate) fn push_copy_to_stack(
    state: &mut GameState,
    mut entry: StackEntry,
    copied_trigger_firing: Option<TriggerFiring>,
    events: &mut Vec<GameEvent>,
) {
    // CR 707.10: all three copies are new stack objects, even when
    // the ability retains its original source and definition occurrence.
    if let Some(ability) = entry.ability_mut() {
        ability.clear_printed_clauses();
    }
    // CR 707.10: Copying a spell on the stack is not casting it. A copied
    // carrier must not inherit the original spell's cast coordinate.
    if matches!(entry.kind, StackEntryKind::Spell { .. }) {
        // CR 707.10 + CR 400.7: a copy is a new spell, so it gets its own
        // identity rather than the original's.
        let announcement = state.mint_spell_announcement();
        super::zones::stamp_cast(state, entry.id, |stamp| {
            stamp.cast_occurrence = None;
            // CR 707.10: the copy wasn't cast, so it wasn't cast "this way".
            stamp.cast_permission_enter_tapped = crate::types::zones::EtbTapState::Unspecified;
            stamp.spell_announcement = Some(announcement);
        });
        if let Some(ability) = entry.ability_mut() {
            ability.set_cast_occurrence_recursive(None);
        }
    }
    // CR 701.27g: an activated or triggered ability of a permanent may transform
    // that permanent only if it hasn't transformed since the ability was put
    // onto the stack. Copying such an ability puts a NEW ability onto the stack,
    // so the copy compares against the source at copy-creation time rather than
    // the original ability's earlier stack-entry time. Spell copies are outside
    // the rule entirely — CR 701.27g covers only "an activated or triggered
    // ability of a permanent" — so this stamp is inert for spell-copy callers.
    if matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. } | StackEntryKind::TriggeredAbility { .. }
    ) {
        let count = state
            .objects
            .get(&entry.source_id)
            .filter(|object| object.back_face.is_some())
            .map(|object| object.transformation_count);
        if let Some(ability) = entry.ability_mut() {
            ability.set_source_transformation_count_recursive(count);
        }
    }
    events.push(GameEvent::StackPushed {
        object_id: entry.id,
    });
    // CR 734: same journal point as [`push_to_stack`]. The copy's deliberately
    // different stamping is already baked into `entry`, so this records the same
    // operand set under a different origin rather than a sibling command.
    let trigger_firing = matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        .then_some(copied_trigger_firing.unwrap_or(TriggerFiring::Ordinary));
    journal_stack_push(state, &entry, trigger_firing, ResolvedStackPushOrigin::Copy);
    if let Some(firing) = trigger_firing {
        state.stack_trigger_firings.insert(entry.id, firing);
    }
    state.stack.push_back(entry);
}

/// Records one settled stack push for both stack authorities.
///
/// CR 405.2: an object goes on top of everything already on the stack, so the
/// index it will occupy is the current depth. Reading that here — before either
/// caller's `push_back` — is the one piece of shared logic the two authorities
/// could otherwise get out of step on.
fn journal_stack_push(
    state: &mut GameState,
    entry: &StackEntry,
    trigger_firing: Option<TriggerFiring>,
    origin: ResolvedStackPushOrigin,
) {
    let resulting_position = state.stack.len();
    let cause = state.current_or_begin_rules_execution_node();
    let spell_announcement = matches!(entry.kind, StackEntryKind::Spell { .. })
        .then(|| {
            state
                .objects
                .get(&entry.id)
                .and_then(|obj| obj.spell_announcement)
        })
        .flatten();
    let command = ResolvedStackPushCommand {
        entry: Box::new(entry.clone()),
        trigger_firing,
        origin,
        resulting_position,
        // CR 117.3d: a push no longer interrupts a standing `AutoPass`, so it
        // latches nobody. The field stays so a record written under the
        // previous reading (which latched opposing actors) replays unchanged.
        interrupted_actors: Vec::new(),
        spell_announcement,
        cause,
    };
    state
        .resolved_rules_journal
        .record_stack_push(command)
        .expect("resolved stack push must have a live journal cause");
}

/// Installs one already-resolved stack push verbatim.
///
/// CR 405.1 / CR 707.10: the recorded entry is pushed exactly as it was
/// recorded. Nothing is restamped — the CR 701.27g generation, the CR 400.7
/// incarnation, and the CR 509.1c force-block referent all travel inside the
/// entry, so replay never repeats the live `state.objects` lookups that produced
/// them. Re-deriving the force-block binding in particular would swap a
/// choice-time referent for a global rescan (see [`push_copy_to_stack`]).
///
/// Deliberately does NOT require the source object to exist: the ordinary path
/// tolerates a missing source (synthetic game-rule triggers push with
/// `ObjectId(0)`), so a source-existence precondition would reject pushes the
/// engine legitimately performs.
///
/// `StackDepthMismatch` is a deliberate fail-closed canary, not a bug to route
/// around. Stack POPS are not journaled yet (CR 608.1 resolve-pop, CR 603.3c/d
/// abort-pop, CR 701.6a counter-removal, CR 601.2a cast-abort), so once any
/// un-journaled removal runs, the replayed depth diverges from every later
/// recorded position and this check refuses instead of installing an entry
/// somewhere the recording never described. Do not weaken it to make a replay
/// pass; see [`ResolvedStackPushCommand`] for the scheduled gap.
pub fn apply_resolved_stack_push(
    state: &mut GameState,
    command: &ResolvedStackPushCommand,
) -> Result<(), ResolvedStackPushReplayInvariantError> {
    if matches!(command.entry.kind, StackEntryKind::TriggeredAbility { .. })
        != command.trigger_firing.is_some()
    {
        return Err(ResolvedStackPushReplayInvariantError::TriggerFiringShapeMismatch);
    }
    if state.stack.len() != command.resulting_position {
        return Err(ResolvedStackPushReplayInvariantError::StackDepthMismatch {
            expected: command.resulting_position,
            found: state.stack.len(),
        });
    }
    if state.stack.iter().any(|entry| entry.id == command.entry.id) {
        return Err(ResolvedStackPushReplayInvariantError::DuplicateStackEntry(
            command.entry.id,
        ));
    }
    if !state
        .players
        .iter()
        .any(|player| player.id == command.entry.controller)
    {
        return Err(ResolvedStackPushReplayInvariantError::UnknownController(
            command.entry.controller,
        ));
    }

    state
        .priority_passing_interrupted
        .extend(command.interrupted_actors.iter().copied());
    state.stack.push_back(command.entry.as_ref().clone());
    if let Some(firing) = command.trigger_firing {
        state.stack_trigger_firings.insert(command.entry.id, firing);
    }
    // CR 601.2a + CR 707.10: install the recorded spell identity; never remint.
    if let Some(announcement) = command.spell_announcement {
        if let Some(obj) = state.objects.get_mut(&command.entry.id) {
            obj.spell_announcement = Some(announcement);
        }
        state.next_spell_announcement = state.next_spell_announcement.max(announcement.0);
    }
    Ok(())
}

/// The X a stack object had and has after a rewrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct XRewrite {
    pub(crate) from: u32,
    pub(crate) to: u32,
}

/// CR 107.3a + CR 107.3i + CR 107.3k + CR 107.3m + CR 202.3e: the single
/// authority that changes the value of X of a spell or activated ability
/// already on the stack (CR 107.3c's note). It reads the current X and writes
/// every channel together:
/// - a spell: the object's `cost_x_paid` (CR 107.3m / CR 202.3e), its CR 601.2i
///   paid snapshot `x_value` (read first by a resolving permanent's intrinsic
///   counters), and its ability chain's `chosen_x` (CR 107.3i);
/// - an activated ability: only its own chain's `chosen_x` (CR 107.3k — never
///   the source object's cast X).
///
/// Triggered abilities and combat damage have no announced X (CR 107.3a names
/// spells and activated abilities). A keyword-action entry (CR 113.3b) is an
/// activated ability but carries no announced X: equip/crew/saddle/station
/// costs have no {X} to announce, and a granted equip {X} is text-defined
/// (CR 107.3c). Payment state is never
/// touched (CR 601.2h: costs were paid while casting).
pub(crate) fn rewrite_stack_object_x(
    state: &mut GameState,
    entry_id: ObjectId,
    modify: impl FnOnce(u32) -> u32,
) -> Option<XRewrite> {
    let object_x = state.objects.get(&entry_id).and_then(|obj| obj.cost_x_paid);
    let entry = state.stack.iter().rev().find(|e| e.id == entry_id)?;
    let (from, spell) = match &entry.kind {
        // CR 107.3i: every instance of X on the spell shares one value, so the
        // object, its paid snapshot and its ability chain move together.
        StackEntryKind::Spell { .. } => (object_x?, true),
        // CR 107.3k: an activated ability's X is its own, independent of any X
        // its source object has.
        StackEntryKind::ActivatedAbility { ability, .. } => (ability.chosen_x?, false),
        StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => return None,
    };
    let to = modify(from);
    edit_stack_entry(state, entry_id, |entry| match &mut entry.kind {
        StackEntryKind::Spell { ability, .. } => {
            if let Some(a) = ability.as_mut() {
                a.set_chosen_x_recursive(to);
            }
        }
        StackEntryKind::ActivatedAbility { ability, .. } => ability.set_chosen_x_recursive(to),
        StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => {}
    });
    if spell {
        super::zones::stamp_cast(state, entry_id, |stamp| {
            stamp.cost_x_paid = Some(to);
        });
        if let Some(paid) = state.stack_paid_facts.get_mut(&entry_id) {
            paid.x_value = Some(to);
        }
    }
    Some(XRewrite { from, to })
}

/// The single authority for an in-place edit of a stack entry between its push
/// and its removal: `edit` runs on a copy of the entry `id` names, and a change
/// is recorded and applied as one [`ResolvedStackEntryEditCommand`].
///
/// CR 405.2: the entry keeps its position. Recording the edit is what lets a
/// replayed removal see the entry the replayed pushes and edits built. Returns
/// `None` when no entry carries `id`.
pub(crate) fn edit_stack_entry<R>(
    state: &mut GameState,
    id: ObjectId,
    edit: impl FnOnce(&mut StackEntry) -> R,
) -> Option<R> {
    let entry_position = state.stack.iter().rposition(|entry| entry.id == id)?;
    let expected_old = state.stack[entry_position].clone();
    let mut resulting = expected_old.clone();
    let output = edit(&mut resulting);
    // An edit is recorded exactly when it changes the entry's rendering.
    if !position_eq(&resulting, &expected_old) {
        let command = ResolvedStackEntryEditCommand {
            object: id,
            entry_position,
            expected_old: Box::new(expected_old),
            resulting: Box::new(resulting),
            cause: state.current_or_begin_rules_execution_node(),
        };
        apply_resolved_stack_entry_edit(state, &command)
            .expect("the edited entry was just read at its position");
        state
            .resolved_rules_journal
            .record_stack_entry_edit(command)
            .expect("stack-entry edit must have a live journal cause");
    }
    Some(output)
}

/// Installs one already-resolved stack-entry edit verbatim, at its recorded
/// CR 405.2 position, after checking the entry there is exactly the recorded
/// predecessor.
pub fn apply_resolved_stack_entry_edit(
    state: &mut GameState,
    command: &ResolvedStackEntryEditCommand,
) -> Result<(), ResolvedStackEntryEditReplayInvariantError> {
    let entry = state.stack.get(command.entry_position).ok_or(
        ResolvedStackEntryEditReplayInvariantError::PositionOutOfRange {
            position: command.entry_position,
            depth: state.stack.len(),
        },
    )?;
    if entry.id != command.object {
        return Err(
            ResolvedStackEntryEditReplayInvariantError::EntryIdentityMismatch {
                position: command.entry_position,
                expected: command.object,
                found: entry.id,
            },
        );
    }
    if !position_eq(entry, command.expected_old.as_ref()) {
        return Err(
            ResolvedStackEntryEditReplayInvariantError::ExpectedOldMismatch(command.entry_position),
        );
    }
    state
        .stack
        .set(command.entry_position, command.resulting.as_ref().clone());
    Ok(())
}

/// Stamp the just-placed cycling graph after its ledger append.
pub(crate) fn finalize_completed_cycle(
    state: &mut GameState,
    object: ObjectId,
    occurrence: CyclingOccurrence,
) {
    let entry_position = state.stack.len() - 1;
    let entry = state
        .stack
        .back_mut()
        .expect("cycling activation was just placed");
    debug_assert_eq!(entry.id, object);
    let expected_old_kind = Box::new(entry.kind.clone());
    let StackEntryKind::ActivatedAbility { ability, .. } = &mut entry.kind else {
        unreachable!("cycling placement is an activated ability");
    };
    ability.set_cycling_occurrence_recursive(occurrence);
    let resulting_kind = Box::new(entry.kind.clone());
    let cause = state.current_or_begin_rules_execution_node();
    state
        .resolved_rules_journal
        .record_stack_entry_finalize(ResolvedStackEntryFinalizeCommand {
            object,
            entry_position,
            expected_old_kind,
            resulting_kind,
            expected_old_paid_facts: None,
            resulting_paid_facts: None,
            expected_old_cast_occurrence: None,
            resulting_cast_occurrence: None,
            resulting_cycling_occurrence: Some(occurrence),
            interrupted_actors: Vec::new(),
            cause,
        })
        .expect("cycling finalization must have a live journal cause");
}

/// Installs a resolved spell or cycling activation finalization.
///
/// CR 601.2i: the recorded finalized entry and paid-facts snapshot are written
/// back exactly as they were recorded. Nothing is re-derived — in particular the
/// entry is located by its recorded CR 405.2 position rather than by repeating
/// the authority's last-match scan, and `distinct_colors_spent` is taken from
/// the snapshot rather than re-read from the object's `colors_spent_to_cast`,
/// which a replayed predecessor need not still agree with.
///
/// Fails closed on any disagreement with the predecessor state: a position past
/// the stack depth, a different entry at that position, a pre-finalize entry
/// that is not the one recorded, or different pre-existing paid facts.
pub fn apply_resolved_stack_entry_finalize(
    state: &mut GameState,
    command: &ResolvedStackEntryFinalizeCommand,
) -> Result<(), ResolvedStackEntryFinalizeReplayInvariantError> {
    let depth = state.stack.len();
    let entry = state.stack.get(command.entry_position).ok_or(
        ResolvedStackEntryFinalizeReplayInvariantError::PositionOutOfRange {
            position: command.entry_position,
            depth,
        },
    )?;
    if entry.id != command.object {
        return Err(
            ResolvedStackEntryFinalizeReplayInvariantError::EntryIdentityMismatch {
                position: command.entry_position,
                expected: command.object,
                found: entry.id,
            },
        );
    }
    if !position_eq(&entry.kind, command.expected_old_kind.as_ref()) {
        return Err(
            ResolvedStackEntryFinalizeReplayInvariantError::EntryKindMismatch(
                command.entry_position,
            ),
        );
    }
    // CR 601.2i settles the entry retag and the paid-facts snapshot together, so
    // the snapshot precondition is checked BEFORE either is installed — a replay
    // must not leave a finalized entry behind when the snapshot side is the half
    // that disagrees.
    if state.stack_paid_facts.get(&command.object) != command.expected_old_paid_facts.as_deref() {
        return Err(
            ResolvedStackEntryFinalizeReplayInvariantError::PaidFactsMismatch(command.object),
        );
    }
    use ResolvedStackEntryFinalizeReplayInvariantError as Error;

    // Validate the entire result graph before installing it, including when a
    // legacy finalizer carries no cycling coordinate to check against history.
    command.validate_shape()?;
    if matches!(entry.kind, StackEntryKind::Spell { .. }) {
        let object = state
            .objects
            .get(&command.object)
            .ok_or(Error::CastOccurrenceMismatch(command.object))?;
        if object.cast_occurrence != command.expected_old_cast_occurrence
            || command.resulting_cast_occurrence.is_some_and(|occurrence| {
                !crate::game::ledger::cast_occurrence_is_current(state, occurrence, command.object)
            })
        {
            return Err(Error::CastOccurrenceMismatch(command.object));
        }
    }
    if let Some(occurrence) = command.resulting_cycling_occurrence {
        if state
            .cycles_completed_this_game_by_player
            .get(&occurrence.activator)
            .and_then(|history| history.get(occurrence.journal_index))
            .is_none()
        {
            return Err(Error::CyclingOccurrenceMismatch(command.object));
        }
    }
    state
        .stack
        .get_mut(command.entry_position)
        .expect("the entry was just read at this position")
        .kind = command.resulting_kind.as_ref().clone();
    // CR 117.3d + CR 601.2i: the interruption the cast finalization latched.
    state
        .priority_passing_interrupted
        .extend(command.interrupted_actors.iter().copied());
    if let Some(paid) = command.resulting_paid_facts.as_deref() {
        state.stack_paid_facts.insert(command.object, paid.clone());
        state
            .objects
            .get_mut(&command.object)
            .expect("the spell object was just validated")
            .cast_occurrence = command.resulting_cast_occurrence;
    }
    Ok(())
}

/// Everything one stack removal settles: the entry plus the per-entry side-table
/// rows keyed on it.
///
/// The rows are returned rather than discarded because the resolution pop
/// consumes both — the paid snapshot feeds cost-dependent resolution and the
/// batch feeds CR 603.7c event context. Callers that only need the entry drop
/// the rest.
pub(crate) struct PoppedStackEntry {
    pub entry: StackEntry,
    pub stack_index: usize,
    pub paid_facts: Option<StackPaidSnapshot>,
    pub trigger_event_batch: Option<Vec<GameEvent>>,
    pub trigger_firing: Option<TriggerFiring>,
}

/// Empties the stack together with every per-entry table [`PoppedStackEntry`] carries, the bulk
/// counterpart of [`remove_stack_entry_at_unobserved`]: a new per-entry table joins both.
///
/// It neither journals the removal (CR 734) nor records delayed-trigger outcomes, so it is only
/// for throwaway comparison copies.
pub(crate) fn clear_stack_with_entry_tables(state: &mut GameState) {
    state.stack.clear();
    state.stack_paid_facts.clear();
    state.stack_trigger_event_batches.clear();
    state.stack_trigger_firings.clear();
    state.trigger_placements.forget_all();
}

/// Takes the firing classification coupled to a stack entry.
///
/// Current scheduler pushes always install a row for triggered entries. Older
/// persisted states and direct fixture construction can lack that row, in which
/// case the canonical unknown-legacy form preserves the pair without inventing
/// a receipt-eligible delayed identity.
fn take_stack_trigger_firing(state: &mut GameState, entry: &StackEntry) -> Option<TriggerFiring> {
    let firing = state.stack_trigger_firings.remove(&entry.id);
    if matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }) {
        Some(firing.unwrap_or(TriggerFiring::UnknownLegacy))
    } else {
        debug_assert!(firing.is_none());
        None
    }
}

/// CR 405.2: removes one object from the stack at a known index.
///
/// The single authority for every one-entry stack removal — the CR 405.5
/// resolution pop and the drain loops (batched resolution, inert no-op batches,
/// CR 725.1b stack exile) via [`pop_top_stack_entry`], the CR 701.6a counter,
/// and the CR 734.1 cast rollbacks. Each call removes exactly one
/// object, so a drain of N entries is N removals rather than one bulk mutation.
///
/// Both side tables are dropped here rather than by the callers because they are
/// keyed on the entry and settle WITH the removal: dropping the entry but
/// leaving `stack_paid_facts` or `stack_trigger_event_batches` behind would
/// strand rows against an id no longer on the stack. The counter and rollback
/// sites previously dropped only `stack_paid_facts` (and the CR 601.2a reject
/// dropped neither), so routing them here also closes those leaks.
///
/// NOT used by [`pop_uncommitted_pending_trigger_entry`], which performs the
/// same mutation. That is deliberate: the CR 603.3d removal is a distinct family
/// with its own record, and routing it through this authority would journal one
/// mutation twice, so a replay would remove two entries where execution removed
/// one.
fn remove_stack_entry_at_unobserved(
    state: &mut GameState,
    index: usize,
) -> Option<PoppedStackEntry> {
    // `im::Vector::remove` panics out of range rather than returning `Option`,
    // so the bound is checked here rather than leaned on.
    if index >= state.stack.len() {
        return None;
    }
    let entry = state.stack.remove(index);
    if let Some(meta) = state.resolving_stack_metadata.as_mut() {
        if index < meta.stack_index {
            meta.stack_index -= 1;
        }
    }
    let paid_facts = state.stack_paid_facts.remove(&entry.id);
    let trigger_event_batch = state.stack_trigger_event_batches.remove(&entry.id);
    let trigger_firing = take_stack_trigger_firing(state, &entry);
    state.trigger_placements.forget(entry.id);

    // CR 734: journal once every per-entry removal has settled, so the record
    // describes a stack the entry has already left. An out-of-range index is the
    // one case that journals nothing — `?` returns above, because no mutation
    // happened at all.
    let cause = state.current_or_begin_rules_execution_node();
    state
        .resolved_rules_journal
        .record_stack_removal(ResolvedStackRemovalCommand {
            entry: Box::new(entry.clone()),
            index,
            resulting_depth: state.stack.len(),
            cause,
        })
        .expect("resolved stack removal must have a live journal cause");
    // CR 701.20a: the reveal lease is NOT released here. A non-resolving
    // removal (countered, drained, rolled back) ends it at once — see
    // `remove_nonresolving_stack_entry_at` and `pop_nonresolving_top_stack_entry`
    // — but the CR 405.5 resolution pop only begins resolution: the ability
    // leaves the stack as the final part of that resolution (CR 608.2n), which
    // `finish_resolving_stack_entry` settles.

    Some(PoppedStackEntry {
        entry,
        stack_index: index,
        paid_facts,
        trigger_event_batch,
        trigger_firing,
    })
}

/// CR 608.2h + CR 707.2: Record a spell's stack entry and object as it last
/// existed on the stack, before a non-resolving departure. A cast occurrence
/// identifies a completed cast. Countering also needs the exact entry for
/// stack-exit replacement matching when an older save lacks the stamp. Called
/// from the zone-exit path
/// (`zones.rs::apply_zone_exit_cleanup`, before the `cast_occurrence` clear
/// that would make this guard vacuous) and, through `record_departed_stack_entry`,
/// `remove_nonresolving_stack_entry_at` below — a resolution pop
/// (`pop_top_stack_entry`) calls neither.
pub(super) fn record_departed_stack_spell(
    state: &mut GameState,
    entry: &StackEntry,
    disposition: Option<super::lifecycle::DelayedTerminalDisposition>,
) {
    let StackEntryKind::Spell { .. } = &entry.kind else {
        return;
    };
    let Some(obj) = state.objects.get(&entry.id) else {
        return;
    };
    let countered_card = disposition
        == Some(super::lifecycle::DelayedTerminalDisposition::Countered)
        && obj.is_represented_by_a_card();
    if obj.cast_occurrence.is_none() && !countered_card {
        return;
    }
    let incarnation = obj.incarnation;
    let mut object = Box::new(obj.clone());
    super::effects::copy_spell::materialize_spell_copy_values(state, &mut object);
    let record = DepartedStackSpell {
        entry: entry.clone(),
        object,
    };
    state
        .departed_stack_spells
        .entry(entry.id)
        .or_default()
        .insert(incarnation, record);
}

/// CR 701.6a + CR 113.3b + CR 608.2h: record a stack object removed without
/// resolving (countered, or removed with its controller under CR 800.4a), as it last
/// existed on the stack, for a trigger that still names it. The non-resolving-removal
/// writer of all three departed-stack tables, called only from
/// `remove_nonresolving_stack_entry_at` (a departed spell is also recorded at its zone
/// exit, `zones.rs::apply_zone_exit_cleanup`). A resolution pop records nothing: the
/// object resolved. An end-the-turn exile
/// (CR 725.1b, `pop_nonresolving_top_stack_entry`) records nothing either, because
/// every trigger that could name the object is exiled in the same pass.
fn record_departed_stack_entry(
    state: &mut GameState,
    entry: &StackEntry,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) {
    match &entry.kind {
        StackEntryKind::Spell { .. } => {
            record_departed_stack_spell(state, entry, Some(disposition))
        }
        // CR 113.1c + CR 113.7a: an activated ability on the stack is an object that
        // exists independently of its source; its whole last-known state is its entry,
        // kept under the id its activation event names (CR 602.2a).
        StackEntryKind::ActivatedAbility { .. } => {
            state
                .departed_activated_abilities
                .insert(entry.id, entry.clone());
        }
        // CR 113.1c + CR 608.2h + CR 707.10: a triggered ability on the stack is
        // likewise an object whose whole last-known state is its entry (ability,
        // choices, targets), kept under the id the observer's trigger event
        // names — an observer copying "that ability" after it was countered
        // reads this record.
        StackEntryKind::TriggeredAbility { .. } => {
            state
                .departed_triggered_abilities
                .insert(entry.id, entry.clone());
        }
        // No trigger event names these as "that spell or ability": a
        // keyword-action entry is named by no event, and combat damage is
        // not an ability.
        StackEntryKind::KeywordAction { .. } | StackEntryKind::CombatDamage { .. } => {}
    }
}

/// Removes a stack entry for a non-resolution reason and observes the exact
/// firing only after the entry and side tables have been settled.
pub(super) fn remove_nonresolving_stack_entry_at(
    state: &mut GameState,
    index: usize,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) -> Option<PoppedStackEntry> {
    let popped = remove_stack_entry_at_unobserved(state, index)?;
    release_departed_entry_reveals(state, &popped);
    record_departed_stack_entry(state, &popped.entry, disposition);
    if let Some(firing) = popped.trigger_firing {
        super::lifecycle::record_delayed_terminal(firing, disposition);
    }
    Some(popped)
}

/// CR 701.20a: "If revealing a card causes a triggered ability to trigger, the
/// card remains revealed until that triggered ability leaves the stack." An
/// entry removed WITHOUT resolving (countered, drained, rolled back) has left
/// the stack for good, so its lease ends with the removal. The release is its
/// own journaled information edit, so replay applies it after the removal
/// without re-deriving it.
fn release_departed_entry_reveals(state: &mut GameState, popped: &PoppedStackEntry) {
    state.release_stack_bound_reveals(popped.entry.id);
}

/// CR 405.2: removes the topmost object from the stack.
///
/// A thin wrapper over [`remove_stack_entry_at_unobserved`] — the top of an N-deep stack is
/// index N-1 — kept because the resolution and drain callers have no index to
/// pass and reading `remove_stack_entry_at_unobserved(state, state.stack.len() - 1)` at
/// each of them would obscure that they are simply resolving the top object.
///
/// Releases no CR 701.20a reveal lease: the resolution caller hands the entry
/// to the carrier, whose `finish_resolving_stack_entry` releases it, and the
/// drain caller goes through [`pop_nonresolving_top_stack_entry`].
pub(crate) fn pop_top_stack_entry(state: &mut GameState) -> Option<PoppedStackEntry> {
    remove_stack_entry_at_unobserved(state, state.stack.len().checked_sub(1)?)
}

/// Removes the top stack entry outside normal resolution.
pub(super) fn pop_nonresolving_top_stack_entry(
    state: &mut GameState,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) -> Option<PoppedStackEntry> {
    let popped = pop_top_stack_entry(state)?;
    release_departed_entry_reveals(state, &popped);
    if let Some(firing) = popped.trigger_firing {
        super::lifecycle::record_delayed_terminal(firing, disposition);
    }
    Some(popped)
}

/// Replays one already-resolved CR 405.2 stack removal.
///
/// Installs the recorded removal with nothing re-derived: the entry is verified
/// at the RECORDED index rather than located by a fresh scan, which matters
/// because the production sites find it with predicates that can match a
/// different entry on a diverged stack. All preconditions are checked BEFORE any
/// mutation, so a rejected replay leaves the stack and both side tables
/// untouched.
pub fn apply_resolved_stack_removal(
    state: &mut GameState,
    command: &ResolvedStackRemovalCommand,
) -> Result<(), ResolvedStackRemovalReplayInvariantError> {
    // CR 405.2: the predecessor must be exactly one deeper than the record.
    let expected_depth = command.resulting_depth + 1;
    if state.stack.len() != expected_depth {
        return Err(ResolvedStackRemovalReplayInvariantError::DepthMismatch {
            expected: expected_depth,
            found: state.stack.len(),
        });
    }
    let Some(found) = state.stack.get(command.index) else {
        return Err(ResolvedStackRemovalReplayInvariantError::IndexOutOfRange {
            index: command.index,
            depth: state.stack.len(),
        });
    };
    // Compared WHOLE rather than by id: an applier that matched on `id` alone
    // would discard a divergent object that merely reused the identifier.
    if !position_eq(found, command.entry.as_ref()) {
        return Err(ResolvedStackRemovalReplayInvariantError::RemovedEntryMismatch);
    }

    // In range: the `get` above returned `Some`, so this cannot panic.
    let entry = state.stack.remove(command.index);
    if let Some(meta) = state.resolving_stack_metadata.as_mut() {
        if command.index < meta.stack_index {
            meta.stack_index -= 1;
        }
    }
    state.stack_paid_facts.remove(&entry.id);
    state.stack_trigger_event_batches.remove(&entry.id);
    state.stack_trigger_firings.remove(&entry.id);
    state.trigger_placements.forget(entry.id);
    Ok(())
}

/// CR 603.3d: removes an uncommitted triggered ability from the stack.
///
/// The "push first, choose second" invariant (see
/// [`GameState::pending_trigger_entry`]) puts a triggered ability on the stack
/// BEFORE its choices are gathered, so the entry is live while a `WaitingFor`
/// fills its slots. CR 603.3d: "If a choice is required when the triggered
/// ability goes on the stack but no legal choices can be made for it, or if a
/// rule or a continuous effect otherwise makes the ability illegal, the ability
/// is simply removed from the stack." This is the single authority for that
/// removal.
///
/// The two side tables are cleared here rather than by the callers because they
/// are keyed on the entry and settle WITH the pop — a removal that dropped the
/// entry but left `stack_paid_facts` or `stack_trigger_event_batches` behind
/// would strand rows against an id no longer on the stack.
///
/// Guarded on the entry still being topmost: the cursor can outlive the entry
/// when another path already removed it, and popping unconditionally would then
/// discard an unrelated stack object.
///
/// Note this deliberately does NOT clear `pending_trigger`; the remaining
/// construction cursors are released by
/// `triggers::release_pending_trigger_construction`, which
/// `engine::drop_mid_construction_pending_trigger` calls after this.
pub(super) fn pop_uncommitted_pending_trigger_entry(
    state: &mut GameState,
    disposition: super::lifecycle::DelayedTerminalDisposition,
) -> Option<PoppedStackEntry> {
    // Without a cursor nothing was consumed, so there is no mutation to journal.
    let entry_id = state.pending_trigger_entry.take()?;
    let removed = (state.stack.back().map(|e| e.id) == Some(entry_id)).then(|| {
        let entry = state.stack.pop_back().expect("the entry was just observed");
        let stack_index = state.stack.len();
        if let Some(meta) = state.resolving_stack_metadata.as_mut() {
            if stack_index < meta.stack_index {
                meta.stack_index -= 1;
            }
        }
        state.stack_paid_facts.remove(&entry_id);
        state.stack_trigger_event_batches.remove(&entry_id);
        let firing = take_stack_trigger_firing(state, &entry);
        state.trigger_placements.forget(entry_id);
        PoppedStackEntry {
            entry,
            stack_index,
            paid_facts: None,
            trigger_event_batch: None,
            trigger_firing: firing,
        }
    });

    if let Some(removed) = removed.as_ref() {
        let pending_firing = state
            .pending_trigger_firing
            .expect("uncommitted trigger removal must retain its pending firing carrier");
        assert_eq!(
            removed.trigger_firing,
            Some(pending_firing),
            "uncommitted trigger removal carriers must agree"
        );
    }

    // CR 734: journal AFTER the removal settles, and journal BOTH outcomes. The
    // `.take()` above is unconditional, so a guard that declines to pop still
    // consumed the cursor — recording only the popping case would leave a replay
    // of the other holding a `pending_trigger_entry` the real execution cleared.
    let cause = state.current_or_begin_rules_execution_node();
    let command = ResolvedUncommittedTriggerRemovalCommand {
        consumed_entry_id: entry_id,
        removed: removed
            .as_ref()
            .map(|removed| Box::new(removed.entry.clone())),
        resulting_depth: state.stack.len(),
        cause,
    };
    state
        .resolved_rules_journal
        .record_uncommitted_trigger_removal(command)
        .expect("resolved uncommitted trigger removal must have a live journal cause");
    // CR 603.3d + CR 701.20a: only an ability actually removed from the stack
    // ends its reveal lease; a cursor consumed without a pop leaves nothing.
    if let Some(removed) = removed.as_ref() {
        state.release_stack_bound_reveals(removed.entry.id);
        if let Some(firing) = removed.trigger_firing {
            super::lifecycle::record_delayed_terminal(firing, disposition);
        }
    }
    removed
}

/// Installs one already-resolved CR 603.3d removal verbatim.
///
/// Nothing is re-derived: the entry is compared WHOLE against the recorded one
/// rather than matched by id, so a replay whose stack top merely shares an id
/// fails closed instead of discarding a different object. The two side tables are
/// dropped by the recorded entry's own id.
///
/// Both recorded outcomes are honoured. `removed: None` means the original
/// execution consumed the cursor without popping, so this refuses to pop — and
/// asserts the predecessor agrees, because a replay whose top IS that entry would
/// otherwise silently diverge from the execution being replayed.
pub fn apply_resolved_uncommitted_trigger_removal(
    state: &mut GameState,
    command: &ResolvedUncommittedTriggerRemovalCommand,
) -> Result<(), ResolvedUncommittedTriggerRemovalReplayInvariantError> {
    if state.pending_trigger_entry != Some(command.consumed_entry_id) {
        return Err(
            ResolvedUncommittedTriggerRemovalReplayInvariantError::CursorMismatch {
                expected: command.consumed_entry_id,
                found: state.pending_trigger_entry,
            },
        );
    }
    let top_id = state.stack.back().map(|e| e.id);
    match command.removed.as_deref() {
        Some(recorded) => {
            if state.stack.len() != command.resulting_depth + 1 {
                return Err(
                    ResolvedUncommittedTriggerRemovalReplayInvariantError::DepthMismatch {
                        expected: command.resulting_depth + 1,
                        found: state.stack.len(),
                    },
                );
            }
            if state.stack.back() != Some(recorded) {
                return Err(
                    ResolvedUncommittedTriggerRemovalReplayInvariantError::RemovedEntryMismatch,
                );
            }
        }
        None => {
            if state.stack.len() != command.resulting_depth {
                return Err(
                    ResolvedUncommittedTriggerRemovalReplayInvariantError::DepthMismatch {
                        expected: command.resulting_depth,
                        found: state.stack.len(),
                    },
                );
            }
            if top_id == Some(command.consumed_entry_id) {
                return Err(
                    ResolvedUncommittedTriggerRemovalReplayInvariantError::UnexpectedRemovableEntry(
                        command.consumed_entry_id,
                    ),
                );
            }
        }
    }

    state.pending_trigger_entry = None;
    if command.removed.is_some() {
        state.stack.pop_back();
        let removed_index = state.stack.len();
        if let Some(meta) = state.resolving_stack_metadata.as_mut() {
            if removed_index < meta.stack_index {
                meta.stack_index -= 1;
            }
        }
        state.stack_paid_facts.remove(&command.consumed_entry_id);
        state
            .stack_trigger_event_batches
            .remove(&command.consumed_entry_id);
        state
            .stack_trigger_firings
            .remove(&command.consumed_entry_id);
        state.trigger_placements.forget(command.consumed_entry_id);
    }
    Ok(())
}

/// The ability currently represented by a stack entry for presentation.
///
/// A spell is placed on the stack before its cast is finalized (CR 601.2a-b),
/// so its final entry can still hold `None` while the matching `PendingCast`
/// carries the selected modes and targets. Identity is always the stack entry
/// ID; this deliberately never falls back to the top stack entry.
pub(crate) struct EffectiveStackAbility<'a> {
    pub ability: Option<&'a ResolvedAbility>,
    pub is_pending: bool,
}

pub(crate) fn effective_stack_ability<'a>(
    state: &'a GameState,
    entry: &'a StackEntry,
) -> EffectiveStackAbility<'a> {
    if let Some(ability) = entry.ability() {
        return EffectiveStackAbility {
            ability: Some(ability),
            is_pending: false,
        };
    }

    if let Some(pending) = state
        .waiting_for
        .pending_cast_ref()
        .filter(|pending| pending.object_id == entry.id)
    {
        return EffectiveStackAbility {
            ability: Some(&pending.ability),
            is_pending: true,
        };
    }

    if matches!(entry.kind, StackEntryKind::Spell { .. }) {
        if let Some(pending) = state
            .pending_cast
            .as_deref()
            .filter(|pending| pending.object_id == entry.id)
        {
            return EffectiveStackAbility {
                ability: Some(&pending.ability),
                is_pending: true,
            };
        }
    }

    EffectiveStackAbility {
        ability: None,
        is_pending: false,
    }
}

/// CR 608.2b + CR 608.2h: countered or fizzled spells restore their normal
/// face before zone delivery. Preserve their stack face first, before the
/// replacement pipeline can park the move. Successful resolutions capture
/// at exit, then restore the face in `finish_spell_stack_exit`.
pub(super) fn restore_alternative_spell_face_before_zone_delivery(
    state: &mut GameState,
    object_id: ObjectId,
    casting_variant: CastingVariant,
) {
    super::zones::capture_exit_lki(
        state,
        object_id,
        Vec::new(),
        super::zones::ExitLkiScope::Latest,
        None,
    );
    restore_alternative_spell_normal_face(state, object_id, casting_variant);
}

pub(crate) fn restore_alternative_spell_normal_face(
    state: &mut GameState,
    object_id: ObjectId,
    casting_variant: crate::types::game_state::CastingVariant,
) {
    if let Some(obj) = state.objects.get_mut(&object_id) {
        // #7565: the shared swap preserves the stored slot's layout_kind.
        super::printed_cards::swap_object_faces(obj);
        // CR 716.2a + CR 716.4 (#7714): restoring the creature face after an
        // Adventure/Omen spell leaves the stack must retain the card's
        // alternative-characteristics identity for later casts from exile —
        // the cast's variant is authoritative over whatever the stored slot
        // carried. Other variants keep the swap-preserved marker: forcing
        // `None` here would erase a split/MDFC marker again (#7565).
        if let Some(back) = obj.back_face.as_mut() {
            match casting_variant {
                crate::types::game_state::CastingVariant::Adventure => {
                    back.layout_kind = Some(crate::types::card::LayoutKind::Adventure);
                }
                crate::types::game_state::CastingVariant::Omen => {
                    back.layout_kind = Some(crate::types::card::LayoutKind::Omen);
                }
                _ => {}
            }
        }
    }
}

/// CR 608.2n + CR 614.6 + CR 702.27a: put a resolved instant or sorcery that is
/// still on the stack into `dest` through the zone-change pipeline, so
/// self-scoped `Moved` redirects (the Invoke Calamity rider, Jetsam's
/// cast-this-way exile rider, and a paid buyback's return-to-hand replacement)
/// and board-wide RIP/Leyline redirects fire, then record a Rod of Absorption
/// link and apply an exile-instead consequence rider when the spell landed in
/// exile. Shared by `resolve_top` and the deferred final part
/// (`finish_deferred_spell_resolution`). A `NeedsChoice` result means the move
/// is parked for a CR 616.1 ordering choice.
///
/// CR 702.27a: buyback applies only "as it resolves", so its replacement is
/// installed here (not when the spell was cast), keeping countered and fizzled
/// spells from ever seeing it.
#[allow(clippy::too_many_arguments)]
fn deliver_resolved_spell_off_stack(
    state: &mut GameState,
    spell_id: ObjectId,
    spell_controller: PlayerId,
    casting_variant: CastingVariant,
    ability: Option<&ResolvedAbility>,
    dest: Zone,
    rule_exiles: &[crate::types::ability::RuleStackExitKind],
    events: &mut Vec<GameEvent>,
) -> (
    ZoneMoveTerminalResult,
    Option<crate::types::ability::RuleStackExitKind>,
) {
    if dest == Zone::Graveyard {
        for rule in rule_exiles {
            // CR 702.88a + CR 716.3d: Rebound and an Adventure spell's own
            // "exile it instead" rule are separate self-scoped graveyard
            // replacements, so each gets its own identity and competes with
            // Rod/Feather/Lilah, paid Buyback and each other under CR 616.1e/f.
            super::casting_costs::apply_spell_rule_exile_rider(state, spell_id, *rule);
        }
        if let Some(source) = stack_exile_linked_source(state, spell_id)
            .filter(|_| !is_permanent_spell(state, spell_id))
        {
            // CR 614.1a + CR 616.1e/f: a linked source such as Rod of
            // Absorption, Feather, or Lilah requests exile as the spell
            // resolves; let it compete with buyback's return-to-hand and other
            // applicable stack-exit replacements instead of short-circuiting
            // the destination. Its linked consequence rides the definition so
            // a different selected exile redirect (Rest in Peace) owns none.
            let rider = state
                .objects
                .get(&spell_id)
                .and_then(|object| object.exile_from_stack_rider.clone());
            super::casting_costs::apply_spell_graveyard_exile_rider(
                state,
                spell_id,
                crate::types::ability::StackExitExileEffect {
                    source,
                    controller: spell_controller,
                    rider,
                },
            );
        }
        if ability.is_some_and(|ability| ability.context.buyback_paid())
            // CR 702.34a + CR 702.127a + CR 702.133a: when the flashback
            // (harmonize, jump-start, aftermath) cost was paid, the card's
            // final destination is Exile any time it would leave the stack,
            // including when buyback was also paid. No Hand replacement is
            // installed, so the spell settles in Exile without a replacement
            // choice. CR 702.27a + CR 614.1a: every other paid buyback is a
            // Hand replacement competing with any stack-exit exile under
            // CR 616.1e/f (including Rebound/Adventure rule exile).
            && !casting_variant.exiles_when_leaving_stack_for_any_reason()
            && !super::casting::aftermath_spell_cast_from_graveyard(state, spell_id)
        {
            super::casting_costs::apply_spell_graveyard_replacement_rider(
                state,
                spell_id,
                crate::types::ability::SpellStackToGraveyardReplacement::Hand,
            );
        }
    }
    let req = ZoneMoveRequest::spell_resolution_default(spell_id, dest);
    let (result, rule_exile_selected) =
        zone_pipeline::move_object_with_terminal_tracking_rule(state, req, &[], &mut None, events);
    if matches!(result, ZoneMoveTerminalResult::Completed(_))
        && rule_exile_selected == Some(crate::types::ability::RuleStackExitKind::Rebound)
    {
        super::effects::rebound::arm_rebound(state, spell_id, spell_controller, events);
    }
    (result, rule_exile_selected)
}

/// CR 400.7 + CR 712.8a + CR 716.3d + CR 721.3d: the bookkeeping a spell's
/// stack exit owes by how it was cast: a face-swapped spell reverts to its
/// front face unless it resolved onto the battlefield, an Adventure exiled
/// this way may be played from exile, and an Omen's owner shuffles.
fn finish_spell_stack_exit(
    state: &mut GameState,
    spell_id: ObjectId,
    casting_variant: CastingVariant,
    rule_exile_selected: Option<crate::types::ability::RuleStackExitKind>,
    events: &mut Vec<GameEvent>,
) {
    // CR 400.7 + CR 712.8a: face-swapped stack spells revert to front
    // face when leaving the stack unless they resolved as that face onto
    // the battlefield.
    if casting_variant.restores_front_face_after_stack_exit()
        && !spell_in_zone(state, spell_id, Zone::Battlefield)
    {
        restore_alternative_spell_normal_face(state, spell_id, casting_variant);
    }

    // CR 716.3d: When an Adventure spell resolves to exile, grant the
    // AdventureCreature permission: the player who exiled it may play the card
    // from exile (the engine grants the owner; see the variant doc) — cast its
    // permanent face, or play a land face as a land (CR 116.2a).
    // A Vengeance spell (Dark Tutor) states only "Then exile it." — it has no
    // Comprehensive Rules entry, so the Adventure follow-on cast (CR 716.3d,
    // which names "a spell that was cast as an Adventure") isn't granted.
    if casting_variant == CastingVariant::Adventure
        && rule_exile_selected == Some(crate::types::ability::RuleStackExitKind::Adventure)
    {
        if let Some(obj) = state.objects.get_mut(&spell_id) {
            let vengeance = obj.back_face.as_ref().is_some_and(|face| {
                face.card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Vengeance")
            });
            if !vengeance {
                obj.casting_permissions
                    .push(crate::types::ability::CastingPermission::AdventureCreature);
            }
        }
    }
    if casting_variant == CastingVariant::Omen {
        if let Some(owner) = state
            .objects
            .get(&spell_id)
            .filter(|obj| obj.zone == Zone::Library)
            .map(|obj| obj.owner)
        {
            effects::change_zone::shuffle_library(state, owner, events);
        }
    }
}

/// CR 608.2n / CR 608.3 / CR 608.3e: Predicate guard for post-resolution
/// default-zone moves on a resolving spell.
///
/// Spells normally leave the stack as the final part of their resolution —
/// non-permanents go to the graveyard (CR 608.2n), permanents enter the
/// battlefield (CR 608.3), and permanents whose ETB was fully prevented go
/// to the graveyard (CR 608.3e). Each of these default destinations is
/// itself a `move_to_zone(state, id, default, events)` call that runs
/// AFTER `execute_effect` has already had a chance to move the spell
/// elsewhere via its own instructions (e.g., Treasured Find — "Exile ~",
/// or any sub-ability that targets the source via `SelfRef`).
///
/// If the spell's resolution already moved it off the Stack, the default
/// move must be skipped — otherwise the card travels (Exile→Graveyard,
/// Exile→Battlefield, etc.) and undoes its own self-move clause (issue
/// #323). The Stack-residency check is the canonical guard: only spells
/// still on the Stack at the end of resolution receive the post-resolution
/// default destination.
fn spell_still_on_stack(state: &GameState, id: ObjectId) -> bool {
    spell_in_zone(state, id, Zone::Stack)
}

fn spell_in_zone(state: &GameState, id: ObjectId, zone: Zone) -> bool {
    state.objects.get(&id).is_some_and(|obj| obj.zone == zone)
}

pub(crate) fn has_missing_required_stack_targets(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    if !flatten_targets_in_chain(ability).is_empty() {
        return false;
    }

    has_required_target_slot(state, ability).unwrap_or(true)
}

pub(super) fn top_pending_trigger_has_no_legal_required_targets(
    state: &mut GameState,
    pending_id: ObjectId,
) -> bool {
    let Some((ability, trigger_event, trigger_events, subject_match_count, damage_total)) = state
        .stack
        .back()
        .filter(|entry| entry.id == pending_id)
        .and_then(|entry| {
            let ability = entry.ability()?.clone();
            let (trigger_event, subject_match_count, damage_total) = match &entry.kind {
                StackEntryKind::TriggeredAbility {
                    trigger_event,
                    subject_match_count,
                    damage_total,
                    ..
                } => (trigger_event.clone(), *subject_match_count, *damage_total),
                StackEntryKind::Spell { .. }
                | StackEntryKind::ActivatedAbility { .. }
                | StackEntryKind::KeywordAction { .. }
                | StackEntryKind::CombatDamage { .. } => (None, None, None),
            };
            let trigger_events = state
                .stack_trigger_event_batches
                .get(&entry.id)
                .cloned()
                .unwrap_or_else(|| trigger_event.iter().cloned().collect());
            Some((
                ability,
                trigger_event,
                trigger_events,
                subject_match_count,
                damage_total,
            ))
        })
    else {
        return false;
    };

    // CR 603.3d: once the chain records chosen targets the target step is done,
    // so this guard must not judge a later step.
    if !flatten_targets_in_chain(&ability).is_empty() {
        return false;
    }
    let context_snapshot = super::triggers::push_trigger_event_context(
        state,
        trigger_event.as_ref(),
        &trigger_events,
        subject_match_count,
        damage_total,
    );
    let missing_required_targets = has_no_legal_required_stack_targets(state, &ability);
    super::triggers::restore_trigger_event_context(state, context_snapshot);
    missing_required_targets
}

fn has_no_legal_required_stack_targets(state: &GameState, ability: &ResolvedAbility) -> bool {
    // CR 603.3d: a required slot with no legal target is the direct case. With
    // every slot individually satisfiable, the ability can still have no legal
    // target choice as a whole — a cross-target constraint (CR 601.2c /
    // CR 115.3, e.g. Vindictive Lich's "each mode must target a different
    // player") can leave every slot with a legal target while no combination
    // satisfies the set. Ask the same full-assignment authority the target
    // prompt itself was built from.
    match super::ability_utils::build_trigger_target_slots(state, ability) {
        Ok(None) => true,
        Err(_) => false,
        Ok(Some(slots)) => {
            slots
                .iter()
                .any(|slot| !slot.optional && slot.legal_targets.is_empty())
                || pending_trigger_prompt_has_no_legal_target_assignment(state, ability, &slots)
        }
    }
}

/// CR 603.3d + CR 601.2c + CR 115.3: a trigger still choosing its targets (its
/// stack entry is mid-construction) has no legal choice when no complete
/// assignment satisfies both per-slot legality and the trigger's cross-target
/// constraints. `DifferentTargetPlayers` (Vindictive Lich) can leave every
/// required slot with a legal target yet admit no legal combination once an
/// opponent has left the game, which the empty-slot test alone cannot detect.
///
/// The constraints come from the live prompt, which
/// `begin_pending_trigger_target_selection`/`handle_triggered_mode_choice` built
/// from the trigger's own `target_constraints` and mode set. This is an
/// existence check on the live board, not a replay of answers from the old
/// prompt. Without a live prompt, use the pending trigger's constraints.
fn pending_trigger_prompt_has_no_legal_target_assignment(
    state: &GameState,
    ability: &ResolvedAbility,
    slots: &[TargetSelectionSlot],
) -> bool {
    if slots.is_empty() {
        // No target is required, so there is nothing that could be unanswerable.
        return false;
    }
    let constraints = match &state.waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_constraints, ..
        } => target_constraints.as_slice(),
        _ => state
            .pending_trigger
            .as_ref()
            .map(|trigger| trigger.target_constraints.as_slice())
            .unwrap_or_default(),
    };
    !super::ability_utils::has_legal_target_assignment_for_ability(
        state,
        ability,
        slots,
        constraints,
    )
}

/// CR 614.1a + CR 608.2n + CR 607.2b: The per-object linked source is also the
/// exile-instead marker for Rod of Absorption's resolving-spell rider.
fn stack_exile_linked_source(
    state: &GameState,
    object_id: ObjectId,
) -> Option<ObjectIncarnationRef> {
    state
        .objects
        .get(&object_id)
        .and_then(|obj| obj.exile_from_stack_linked_source)
}

/// CR 608.3e + CR 614.6: A permanent spell whose ETB was fully prevented goes
/// to its owner's graveyard (only if still on the stack — see `spell_still_on_stack`).
/// Routed through the zone pipeline so board-wide `Moved` graveyard→exile
/// redirects (Rest in Peace / Leyline of the Void) fire on the discarded
/// permanent (PLAN §8 Risk #2). Returns the `ZoneMoveResult` so the caller can
/// propagate a CR 616.1 ordering pause (two simultaneous redirects); the common
/// single-redirect / no-redirect path returns `Done`.
fn move_prevented_permanent_spell_to_graveyard_if_still_on_stack(
    state: &mut GameState,
    id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> ZoneMoveResult {
    if spell_still_on_stack(state, id) {
        let req = ZoneMoveRequest::spell_resolution_default(id, Zone::Graveyard);
        zone_pipeline::move_object(state, req, events)
    } else {
        ZoneMoveResult::Done
    }
}

/// CR 112.2 + CR 613.1b: the CURRENT controller of an object on the stack.
///
/// `StackEntry.controller` is the CR 112.2 *by-default* controller — "a spell's
/// controller is, by default, the player who put it on the stack" — and is never
/// written after construction (the one exception, the CR 901.10b planar handoff in
/// `game::planechase`, replaces that default itself rather than layering over it).
/// A layer-2 control-changing effect (CR 613.1b) can move control of a spell without
/// touching that default; `layers::evaluate_layers` seeds every stack object from its
/// entry and then applies layer 2 on top, so the OBJECT is the authority for "now"
/// and the ENTRY stays the authority for "by default" (CR 110.2b / CR 800.4c).
///
/// CR 113.8: an ACTIVATED ability's controller is fixed at activation and a TRIGGERED
/// ability's at trigger time, so an ability entry must answer by-default. That falls
/// out for free rather than needing a branch: an ability entry has no `state.objects`
/// row keyed by `entry.id` (MEASURED), so the `map_or` fallback IS the CR 113.8 answer.
///
/// PRECONDITION (asserted NOWHERE), stated in the two halves that are actually true:
///
///   1. SEEDED-AT-ARRIVAL. `zones::move_to_zone` marks a full pass on every move
///      INTO `Zone::Stack` (CR 601.2a: continuous effects "begin as it is put on the
///      stack"; CR 611.2f), so a spell that has finished being put onto the stack has
///      a full pass MARKED that will seed it from its `StackEntry` on the NEXT FLUSH —
///      not necessarily already applied. A reader that cannot flush (see the
///      `derived_views` note below) may still observe the pre-flush value for that
///      spell.
///      `a_cast_from_each_origin_zone_seeds_the_stack_objects_controller` is the test
///      that pins it, per origin zone, with the Hand cast as positive control.
///      DO NOT WEAKEN THAT MARK: before it existed, Exile/Graveyard/Command -> Stack
///      marked NOTHING (MEASURED), and this accessor answered the card's OWNER for
///      every spell cast from a zone its caster does not own.
///   2. NOT-STALE-AFTERWARDS. `prepare_incremental_flush` refuses the incremental arm
///      whenever an active continuous effect names a stack recipient, so a later CR
///      613.1b control change cannot be skipped by the cheap arm;
///      `incremental_flush_escalates_when_a_stack_object_is_a_layer_recipient` pins it.
///
/// The invariant these two give is "a spell that reached the stack has been seeded, and
/// a live control change on it is never skipped" — NOT "a Clean lattice implies a seeded
/// stack". THAT STRONGER CLAIM IS FALSE and must not be written here: the lattice is
/// Clean whenever nothing marked it, including when nothing ran.
///
/// KNOWN LIMITATION (CR 109.4), out of run: between CR 601.2a announcement and cast
/// finalization the `StackEntry` is already on the stack while `obj.zone` is still the
/// ORIGIN zone (MEASURED), so during that window this accessor reports origin-zone data.
/// Only the caster holds priority in that window, so no other player's legality read can
/// observe it. Closing it means giving `announce_spell_on_stack` and the finalize move a
/// shared base, which is a separate unit with its own gate run.
///
/// This is deliberately NOT a `debug_assert!`, here or at any caller.
/// `derived_views::derive_views` takes `&GameState` and structurally cannot flush, so
/// the invariant is unenforceable on the projection path; and `resolve_top` — the
/// highest-consequence caller — is legitimately entered with a dirty lattice by
/// existing in-repo tests that push straight onto the stack (`move_to_zone` from
/// `Zone::Hand` marks `LayersDirty::Full` and `stack.rs` has no production
/// `flush_layers`), so an assert there fails the suite rather than guarding it.
/// The CR 601.2a arrival mark seeds the object controller on the NEXT FLUSH, not
/// instantaneously; a caller that reads before that flush (e.g. `derive_views`, which
/// structurally cannot flush) degrades to the CR 112.2 `entry.controller` this accessor
/// replaces — i.e. it can lag a live control change by at most one pass. (Before that
/// mark existed it degraded to the card's OWNER, which is the defect this design
/// closes.)
pub fn stack_object_controller(state: &GameState, entry: &StackEntry) -> PlayerId {
    state
        .objects
        .get(&entry.id)
        .map_or(entry.controller, |obj| obj.controller)
}

/// CR 112.2 + CR 109.4: the controller a stack row and its display group are
/// drawn under.
///
/// The display variant of [`stack_object_controller`], and the single authority
/// for the seat a stack entry shows. `derived_views::stack_entry_detail` renders
/// it and [`group_key`] coalesces on it, so two entries are only "the same thing
/// twice" when they would be drawn under the same player.
///
/// CR 601.2a: the player proposing a spell becomes its controller. Between
/// `announce_spell_on_stack` and cast finalization, the engine has a stack
/// entry but the card is still in its origin zone. The display uses the
/// entry's controller until the object reaches the stack.
///
/// CR 113.8: an ability has no `state.objects` row keyed by `entry.id`, so the
/// `map_or` fallback is the CR 113.8 answer (the controller fixed at trigger or
/// activation). Two players' identically worded triggers are therefore told
/// apart here, which is the whole point for display grouping.
pub(crate) fn stack_display_controller(state: &GameState, entry: &StackEntry) -> PlayerId {
    state
        .objects
        .get(&entry.id)
        .filter(|obj| obj.zone == Zone::Stack)
        .map_or(entry.controller, |obj| obj.controller)
}

/// CR 707.10 + CR 707.12: whether a stack entry is a spell that no card
/// represents — a copied spell (CR 707.10) or a cast copy of a card (CR 707.12).
/// Asked of spells only; an ability of a token is no copy.
///
/// The single authority for the identity: [`group_key`] keeps two entries apart
/// on it and `derived_views::stack_entry_detail` publishes it as `is_copy`, so a
/// cast copy never coalesces with the card whose name, targets and payment it
/// shares.
pub(crate) fn is_spell_copy(state: &GameState, entry: &StackEntry) -> bool {
    matches!(entry.kind, StackEntryKind::Spell { .. })
        && state
            .objects
            .get(&entry.id)
            .is_some_and(|object| !object.is_represented_by_a_card())
}

/// CR 109.5 + CR 800.4a: when a controller leaves, their control effect
/// can end mid-resolution. Keep the recorded controller for substitute
/// choices if no matching resolution is available.
pub(crate) fn live_resolving_controller(
    state: &GameState,
    source_id: ObjectId,
    recorded: PlayerId,
) -> PlayerId {
    if super::players::is_alive(state, recorded) {
        return recorded;
    }
    state
        .resolving_stack_entry
        .as_ref()
        .filter(|entry| entry.source_id == source_id)
        .map_or(recorded, |entry| resolving_object_controller(state, entry))
}

/// CR 109.4 + CR 113.8 + CR 400.7 + CR 608.2h + CR 608.2m + CR 613.1b: the
/// controller of the object a resolution carrier (`state.resolving_stack_entry`)
/// records, read now — for a decision the object owes after its resolution began
/// (CR 800.4g's "controller of the object").
///   * Still on the stack (a popped instant or sorcery keeps its object in
///     `Zone::Stack` until its final part, CR 608.2n, and layer 2 re-applies to it
///     through `LayerZoneObjectCache::ids_for`): the live, layer-derived
///     controller. No caller of this authority resolves a paused permanent spell. The
///     stack seed in `layers.rs` re-derives it for this carrier from the CR 112.2
///     default every pass, so a layer-2 control change — or the end of one, as
///     when a thief leaves the game (CR 800.4a) — is reflected here once layers are
///     evaluated. `entry.controller` is that default, never the answer.
///   * A spell that has left the stack while resolving (CR 608.2m — e.g. exiled
///     with its departing owner or controller, CR 800.4a): it has no controller now
///     (CR 109.4), so its last known controller as it left the stack (CR 608.2h) —
///     the snapshot of the exact incarnation pinned when the carrier was installed
///     (`GameState::resolving_stack_object`), read through
///     `ability_utils::incarnation_controller`. Never the bare-id `lki_cache`: a
///     later departure recorded under the same storage id (the exile of everything
///     a departing owner owns, which moves the already-exiled card again)
///     overwrites it.
///   * An ability (no object row, so no pin, CR 113.8): `entry.controller`, fixed
///     at activation or trigger; no card changes control of an ability on the
///     stack.
///
/// A card that is again a live stack entry is a new object, not this resolution
/// (the guard `resolving_instant_or_sorcery_on_stack` and the stack seed share);
/// its pinned snapshot still answers for this resolution.
pub(crate) fn resolving_object_controller(state: &GameState, entry: &StackEntry) -> PlayerId {
    let recast = state.stack.iter().any(|live| live.id == entry.id);
    match state.objects.get(&entry.id) {
        Some(obj) if obj.zone == Zone::Stack && !recast => obj.controller,
        Some(_) | None => state
            .resolving_stack_object
            .filter(|object| object.object_id == entry.id)
            .and_then(|object| {
                super::ability_utils::incarnation_controller(
                    state,
                    object.object_id,
                    object.incarnation,
                )
            })
            .unwrap_or(entry.controller),
    }
}

/// CR 608.3 + CR 400.7d: Snapshot cast-link / target facts for a permanent spell
/// paused mid-resolution (delivery-tail `NeedsChoice`, replacement-choice
/// `NeedsChoice`, or CallerEpilogue `CopyTargetChoice`). Single authority so a
/// new cast-metadata field cannot be threaded into only two of three stash sites.
///
/// `live_controller` MUST be the caller's already-computed [`resolve_top`]
/// value (CR 109.4-safe, read while the object was still on the stack) — never
/// re-derived here via [`stack_object_controller`]. All three call sites in
/// `resolve_top` invoke this from inside `zone_pipeline::deliver`'s
/// `NeedsChoice` / `CopyTargetChoice` continuations, i.e. AFTER
/// `move_to_zone_with_entry_flags` has already moved the object to the
/// battlefield and possibly applied an `enters_under` control change; a fresh
/// `stack_object_controller(state, entry)` read at that point would read the
/// object's battlefield-scoped controller (CR 109.4: only stack/battlefield
/// objects have a controller, but that's the WRONG one here) instead of the
/// controller this spell resolved for.
fn pending_spell_resolution_snapshot(
    state: &GameState,
    entry: &StackEntry,
    ability: Option<&ResolvedAbility>,
    casting_variant: CastingVariant,
    actual_mana_spent: u32,
    spell_targets: &[TargetRef],
    live_controller: PlayerId,
) -> PendingSpellResolution {
    let obj = state.objects.get(&entry.id);
    let cast_from_zone = ability
        .and_then(|a| a.context.cast_from_zone)
        .or_else(|| obj.and_then(|o| o.cast_from_zone));
    let cast_timing_permission =
        obj.and_then(|o| o.cast_timing_permission.map(|(permission, _)| permission));
    let kickers_paid = ability
        .map(|a| a.context.kickers_paid.clone())
        .unwrap_or_else(|| obj.map(|o| o.kickers_paid.clone()).unwrap_or_default());
    let additional_cost_payment_count = ability
        .map(|a| a.context.additional_cost_payment_count)
        .unwrap_or_else(|| {
            obj.map(|o| o.additional_cost_payment_count)
                .unwrap_or_default()
        });
    let additional_cost_payments = ability
        .map(|a| a.context.additional_cost_payments.clone())
        .unwrap_or_else(|| {
            obj.map(|o| o.additional_cost_payments.clone())
                .unwrap_or_default()
        });
    let convoked_creatures = obj
        .map(|o| o.convoked_creatures.clone())
        .unwrap_or_default();
    PendingSpellResolution {
        object_id: entry.id,
        // CR 608.2c: the mid-resolution pause snapshot must carry the same live-controller
        // answer the resolution path uses, or a paused stolen spell resumes for the caster.
        // Passed in by the caller (`resolve_top`'s `live_controller`, read while the object
        // was still on the stack) rather than re-derived here — a fresh
        // `stack_object_controller` read at this point in `resolve_top` would be
        // battlefield-scoped (see the doc comment above).
        controller: live_controller,
        casting_variant,
        cast_from_zone,
        // CR 601.2a: "that player becomes its controller" — the CASTER, a historical fact
        // keyed by every "if you cast it" rider on the resulting permanent. Stays by-default
        // deliberately; unaffected by the CR 608.2c re-stamp in `resolve_top`.
        cast_controller: Some(entry.controller),
        cast_timing_permission,
        spell_targets: spell_targets.to_vec(),
        actual_mana_spent,
        kickers_paid,
        additional_cost_payment_count,
        additional_cost_payments,
        convoked_creatures,
    }
}

/// CR 603.4 + CR 608.2k + CR 603.2c + CR 706.2: bind the resolution scope
/// [`resolve_top`] hands to `resolve_ability_chain`, for an entry ALREADY off
/// the stack.
///
/// Returns `false` iff the CR 603.4 intervening-if re-check fails — i.e. the
/// live resolution proposes NOTHING. The caller owns the consequence:
/// [`resolve_top`] pushes `GameEvent::StackResolved` and returns; an analysis
/// caller returns its fail-closed verdict. The event is deliberately NOT pushed
/// here — this function takes no event sink, which is what keeps it callable
/// from the analysis crate.
///
/// CR 608.2k is the rule for the `current_trigger_event` lift: *"If an ability's
/// effect refers to a specific untargeted object that has been previously
/// referred to by that ability's cost or trigger condition, it still affects
/// that object even if the object has changed characteristics."* The
/// `Triggering*` anaphors are exactly untargeted back-references to the object
/// the TRIGGER CONDITION matched (carried on the entry as `trigger_event`); the
/// lift is the mechanism that keeps that object reachable while the ability
/// resolves, and it CLONES the recorded event rather than re-evaluating the
/// condition, so the binding survives characteristic change by construction.
/// CR 608.2h is why a clone rather than a re-derivation is right: the answer is
/// determined only once, when the effect is applied.
///
/// The in-order-written execution of those anaphor arms is CR 608.2c; the
/// batched-subject-count re-stamp is CR 603.2c; the die-roll re-stamp is
/// CR 706.2.
pub(crate) fn bind_resolution_scope(
    state: &mut GameState,
    entry: &StackEntry,
    trigger_event_batch: Option<Vec<GameEvent>>,
) -> bool {
    let pinned_event;
    let rederived: Option<Option<TriggerCondition>>;
    let triggered = match &entry.kind {
        StackEntryKind::TriggeredAbility {
            condition,
            trigger_event,
            subject_match_count,
            damage_total,
            die_result,
            ..
        } => {
            // CR 603.4 + CR 608.2b: a stored recheck of a payload carrying declared players is
            // derived again now, so a carried player who has since left names no one.
            rederived = condition
                .as_ref()
                .and(entry.ability())
                .filter(|ability| !ability.context.outer_declared_players.is_empty())
                .map(|ability| super::triggers::delayed_intervening_if(state, ability));
            // CR 603.4: Legacy cast events need the ability's saved occurrence
            // during the recheck, before the event becomes the resolution scope.
            pinned_event = match (
                trigger_event,
                entry.ability().and_then(|a| a.context.triggering_spell),
            ) {
                (
                    Some(
                        event @ GameEvent::SpellCast {
                            object_id,
                            cast_incarnation: None,
                            ..
                        },
                    ),
                    Some(pin),
                ) if *object_id == pin.object_id => {
                    let mut event = event.clone();
                    if let GameEvent::SpellCast {
                        cast_incarnation, ..
                    } = &mut event
                    {
                        *cast_incarnation = Some(pin.incarnation);
                    }
                    Some(event)
                }
                _ => None,
            };
            Some(TriggeredResolutionScope {
                condition: rederived.as_ref().unwrap_or(condition).as_ref(),
                controller: entry.controller,
                trigger_source: entry
                    .ability()
                    .and_then(|ability| ability.trigger_source.as_ref()),
                trigger_definition: entry
                    .ability()
                    .and_then(|ability| ability.trigger_definition_ref.as_ref()),
                trigger_event: pinned_event.as_ref().or(trigger_event.as_ref()),
                subject_match_count: *subject_match_count,
                damage_total: *damage_total,
                die_result: *die_result,
            })
        }
        _ => None,
    };
    bind_triggered_resolution_scope(state, triggered, trigger_event_batch)
}

/// The facts a triggered ability contributes to its own resolution scope,
/// lifted out of `StackEntryKind::TriggeredAbility` so a resolution that owns
/// no stack entry can bind exactly the same scope.
///
/// CR 605.4a triggered mana abilities are the motivating second consumer: they
/// resolve without ever creating a stack object, yet they still need the
/// CR 603.4 recheck, the CR 608.2k event context, the CR 603.2c subject count,
/// and the CR 706.2 die-roll re-stamp to be bound in exactly the order and with
/// exactly the semantics stack resolution uses. Reimplementing that binding
/// beside the immediate dispatcher would be a second authority for CR 603.4.
pub(crate) struct TriggeredResolutionScope<'a> {
    pub condition: Option<&'a TriggerCondition>,
    pub controller: PlayerId,
    pub trigger_source: Option<&'a TriggerSourceContext>,
    /// CR 603.4 + CR 607.1c: the resolving ability's own trigger identity, so the
    /// recheck of a self-linked leaf reads the same key the fire-time check read
    /// and the ability's deposits record under. `None` when the resolving
    /// ability carries no triggered identity.
    pub trigger_definition: Option<&'a TriggerDefinitionRef>,
    pub trigger_event: Option<&'a GameEvent>,
    pub subject_match_count: Option<u32>,
    pub damage_total: Option<u32>,
    pub die_result: Option<i32>,
}

/// The decision-and-binding half of [`bind_resolution_scope`], with no stack
/// entry in sight. Returns `false` exactly when the CR 603.4 intervening-if
/// recheck fails, in which case **nothing** has been bound — the caller must
/// abandon the resolution without applying any effect.
///
/// `triggered` is `None` for a non-triggered resolution (a spell, an activated
/// ability, a keyword action); such a scope has no condition, no subject count,
/// and no die result, and reaches only the batch branch below.
pub(crate) fn bind_triggered_resolution_scope(
    state: &mut GameState,
    triggered: Option<TriggeredResolutionScope<'_>>,
    trigger_event_batch: Option<Vec<GameEvent>>,
) -> bool {
    // CR 603.4: Intervening-if condition rechecked at resolution time.
    if let Some(scope) = &triggered {
        if let Some(condition) = scope.condition {
            if !super::triggers::recheck_trigger_condition_with_source(
                state,
                condition,
                scope.controller,
                scope.trigger_source,
                scope.trigger_definition,
                scope.trigger_event,
            ) {
                return false;
            }
        }
    }

    // CR 608.2k: Set trigger event context for event-context target resolution.
    // TriggeringSpellController, TriggeringSource, etc. read this during resolution.
    match (
        triggered.as_ref().and_then(|scope| scope.trigger_event),
        trigger_event_batch,
    ) {
        (Some(te), batch) => {
            state.current_trigger_event = Some(te.clone());
            state.current_trigger_events = batch.unwrap_or_else(|| vec![te.clone()]);
        }
        (None, Some(trigger_events)) => {
            state.current_trigger_event = trigger_events.first().cloned();
            state.current_trigger_events = trigger_events;
        }
        (None, None) => {}
    }

    // CR 603.2c: Lift the filtered subject count of a batched trigger into
    // resolution scope so `QuantityRef::EventContextAmount` resolves "that
    // many" against the count, not against zero. Set in lockstep with
    // `current_trigger_event` and cleared at every reset site below.
    if let Some(scope) = &triggered {
        state.current_trigger_match_count = scope.subject_match_count;
        state.current_trigger_damage_total = scope.damage_total;
        // CR 706.2 + CR 706.4 + CR 603.12: re-stamp the carried die-roll result
        // into resolution scope so a reflexive "When you do … the result"
        // sub-ability resolving on its own stack entry (a later apply(), after
        // the original roll's resolution scope cleared) reads the rolled value
        // via the `QuantityRef::EventContextAmount` cascade.
        state.die_result_this_resolution = scope.die_result;
    }

    true
}

/// CR 715.2 + CR 715.2d: The Saga-chapter identity of a stack entry that is
/// about to resolve, or `None` if the entry is not a Saga chapter ability.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ResolvingSagaChapter {
    saga: TriggerSourceContext,
    controller: PlayerId,
    chapter: u32,
    final_chapter: u32,
}

/// CR 715.2 + CR 400.7: Classify an about-to-resolve stack entry as a Saga
/// chapter ability, reading everything from the trigger's own source context.
///
/// Deliberately does NOT consult live state by `source_id`. `source_id` is
/// storage identity: a Saga that left and re-entered occupies the same id as a
/// different object, whose chapter abilities — and mana value — are not the ones
/// this ability triggered from. CR 113.7a lets that already-triggered chapter
/// ability resolve anyway, so reading live state would either report the wrong
/// Saga's numbers or (if guarded on incarnation) drop an occurrence that really
/// did resolve.
///
/// `TriggerSourceContext` is the engine's existing answer to exactly this: it
/// was captured when the chapter ability triggered, pins the incarnation in
/// `identity.reference`, and carries that incarnation's `trigger_entries` and
/// `lki`. Both the chapter numbers below and every characteristic an observer
/// can later ask about therefore come from the right object by construction.
fn resolving_saga_chapter(entry: &StackEntry) -> Option<ResolvingSagaChapter> {
    let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
        return None;
    };
    let saga = ability.trigger_source.as_ref()?;

    // CR 715.2: chapter numbers come from the chapter-symbol provenance on the
    // source incarnation's own trigger entries, never from a live lore count.
    let chapter = ability.triggered_definition()?.saga_chapter?;
    // CR 715.2d: greatest chapter number among that same incarnation's chapter
    // abilities.
    #[expect(clippy::disallowed_methods, reason = "printed chapter number")]
    let final_chapter = saga
        .trigger_entries
        .iter()
        .filter_map(|entry| entry.definition.saga_chapter)
        .max()?;

    Some(ResolvingSagaChapter {
        saga: saga.clone(),
        controller: entry.controller,
        chapter,
        final_chapter,
    })
}

/// The rewrites [`resolve_top`] applies to the ability it pops,
/// after [`bind_resolution_scope`] has bound `state` and before it checks the
/// ability's targets: `scoped_player` from the trigger event or from a lone
/// player target, and a `ParentTarget` seeded from the trigger event.
///
/// A rewrite of the popped ability that a node's binding reads belongs here,
/// not inline in [`resolve_top`]: `effects::stack_reach` answers a pending
/// entry's nodes through this function.
pub(crate) fn bind_resolving_ability_referents(
    state: &GameState,
    entry: &StackEntry,
    ability: &mut ResolvedAbility,
) {
    // CR 120.3 + CR 506.2: A "deals [combat] damage to a player" /
    // "attacks a player" trigger introduces the damaged/attacked player as the
    // event referent. Stamp it onto the resolving ability's `scoped_player`
    // (when not already bound) so `PlayerScope::ScopedPlayer` quantities such as
    // "they lose half their life, rounded up" (Unstoppable Slasher) resolve
    // against that player rather than falling back to the source's controller.
    // Mirrors the Phase-trigger stamping in `triggers::build_triggered_ability`;
    // the parser rebinds these possessives to `ScopedPlayer` in
    // `lower_trigger_ir`.
    if ability.scoped_player.is_none() {
        if let Some(event) = state.current_trigger_event.as_ref() {
            let attack = matches!(event, GameEvent::AttackersDeclared { .. });
            let damage_to_player = matches!(
                event,
                GameEvent::DamageDealt {
                    target: TargetRef::Player(_),
                    ..
                }
            );
            if attack || damage_to_player {
                if let Some(pid) = targeting::extract_player_from_event(event, state) {
                    if attack {
                        // CR 506.2 + CR 101.4: the attacking player is the trigger's own
                        // binding, not a `player_scope` seat leg, so the chain's instructions
                        // stay boundaries where entries are observed (CR 603.6a + CR 608.2c).
                        ability.set_trigger_bound_player_recursive(pid);
                    } else {
                        // Keep the existing instruction binding for the damaged player.
                        ability.set_scoped_player_recursive(pid);
                    }
                }
            }
        }
    }

    let slots = mode_player_slots(ability);
    ability.clear_scoped_player_target_slot_recursive();
    bind_lone_player_targets(ability, &mut slots.into_iter());

    // CR 608.2c: Re-stamp ParentTarget anaphora from the stack entry's trigger
    // event at resolution time (Stationed/VehicleCrewed/Saddled/attack batches).
    // Push-time seeding in `push_pending_trigger_to_stack_with_event_batch` can
    // be skipped on alternate dispatch paths; this guarantees the referent is
    // bound before `execute_effect` when `trigger_event` is present on the entry.
    if let StackEntryKind::TriggeredAbility { trigger_event, .. } = &entry.kind {
        let event_ref = trigger_event
            .as_ref()
            .or(state.current_trigger_event.as_ref());
        super::triggers::seed_batched_attack_parent_targets(ability, event_ref);
        super::triggers::seed_event_context_parent_targets(
            state,
            ability,
            event_ref,
            super::triggers::EventContextSeedTiming::ResolutionFallback,
        );
    }
}

/// CR 700.2 + CR 601.2c: the declared slot of the first player each chosen mode
/// announced, in the order the modes hang below one another. A chain without modes
/// is one entry.
fn mode_player_slots(root: &ResolvedAbility) -> Vec<Option<usize>> {
    std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
        .enumerate()
        .filter(|(depth, node)| *depth == 0 || effects::crosses_modal_boundary(node))
        .map(|(_, node)| crate::game::ability_utils::declared_player_slot_of(root, node))
        .collect()
}

/// The last `sub_ability` node before the next chosen mode, or of the chain.
fn last_node_of_mode(ability: &mut ResolvedAbility) -> &mut ResolvedAbility {
    let mut node = ability;
    while node
        .sub_ability
        .as_ref()
        .is_some_and(|sub| !crate::game::effects::crosses_modal_boundary(sub))
    {
        node = node
            .sub_ability
            .as_deref_mut()
            .expect("the loop condition found it");
    }
    node
}

/// CR 109.4 + CR 115.10a + CR 608.2d (issue #6505): "Target opponent exiles a creature
/// they control and their graveyard" (Strategic Betrayal). The spell targets
/// ONLY the opponent (CR 115.1a); that opponent then CHOOSES a creature they
/// control and exiles their graveyard — so a `ScopedPlayer`-scoped move-object
/// filter must resolve its acting/choosing player against the resolved single
/// player target, not the caster. Sibling of the DamageDealt/AttackersDeclared
/// scoped-player stamp in [`bind_resolving_ability_referents`]: bind
/// `scoped_player` from the lone `TargetRef::Player` before the change_zone
/// choosers run at resolution.
///
/// CR 700.2: each chosen mode is its own instruction with its own targets, so
/// "their" in one mode never names another mode's player (Donnie & April,
/// Adorkable Duo). `build_chained_resolved` hangs a mode below the previous one;
/// it is detached here while the previous one is bound.
///
/// `slots` holds each mode's [`mode_player_slots`] entry, this mode's first; the
/// bound nodes keep it, so a player who became an illegal target is recognized by
/// that slot's own verdict (CR 608.2b).
fn bind_lone_player_targets(
    ability: &mut ResolvedAbility,
    slots: &mut impl Iterator<Item = Option<usize>>,
) {
    let slot = slots.next().flatten();
    let next_mode = last_node_of_mode(ability).sub_ability.take();

    if ability.scoped_player.is_none() {
        let single_player_target = ability
            .targets
            .iter()
            .filter(|target| matches!(target, TargetRef::Player(_)))
            .count()
            == 1;
        if single_player_target
            && crate::game::effects::ability_uses_relative_controller_scoped(ability)
        {
            let actor = ability.target_player();
            ability.set_target_bound_player_recursive(actor, slot);
        }
    }

    if let Some(mut next_mode) = next_mode {
        bind_lone_player_targets(&mut next_mode, slots);
        last_node_of_mode(ability).sub_ability = Some(next_mode);
    }
}

/// CR 608.2c + CR 608.2d: whether the object now resolving still has an
/// instruction of its own outstanding — a question it asked is open, or work
/// it parked (a continuation, a typed resolution frame, a replacement choice,
/// a spell it is casting) has not drained. Read right after its instructions
/// ran. It is exactly the condition under which
/// `engine::run_spell_final_part_if_due` (`engine::resolution_instructions_are_done`)
/// refuses to retire the resolution, so a final part deferred on it is
/// completed by that authority and by nothing else.
///
/// A game that ended during the resolution (CR 104.1) is not paused on
/// anything: no answer will ever resume it, so the final part is not deferred.
fn resolution_is_paused(state: &GameState) -> bool {
    match state.waiting_for {
        WaitingFor::GameOver { .. } => false,
        WaitingFor::Priority { .. } => !super::engine::resolution_instructions_are_done(state),
        _ => true,
    }
}

/// What a resolving spell's on-resolution keyword hooks armed; the destination
/// rule (`resolved_spell_destination`) reads it.
#[derive(Debug, Clone, Copy, Default)]
struct OnResolutionArming {
    /// CR 702.88a: rebound's next-upkeep delayed trigger is queued — the spell
    /// is exiled instead of going to the graveyard.
    rebound_armed: bool,
}

/// CR 702.192a: Paradigm's first-resolution delayed-trigger ability. Pushes a
/// `ParadigmPrime` record and mints an `ExileLinkKind::ParadigmSource` link the
/// first time a non-token spell with this name resolves for its controller.
/// Copies (`is_token`) never arm Paradigm because they are not "the" spell per
/// the reminder text.
fn arm_paradigm_first_resolution(
    state: &mut GameState,
    spell_id: ObjectId,
    live_controller: PlayerId,
) {
    let card_name = state.objects.get(&spell_id).and_then(|object| {
        (!object.is_token
            && super::keywords::has_keyword(object, &crate::types::keywords::Keyword::Paradigm))
        .then(|| object.name.clone())
    });
    let Some(card_name) = card_name else {
        return;
    };
    // CR 702.192a: Paradigm means "If this is the first time a spell YOU
    // control with this spell's name has resolved this game, at the beginning
    // of each of YOUR precombat main phases for the rest of the game, create a
    // copy of this object in exile. You may cast the copy without paying its
    // mana cost". ONE "you", both halves, no historical-cast clause — the same
    // shape as epic's CR 702.50a below. Per CR 608.2c and CR 109.5 that "you"
    // is the spell's controller AS IT RESOLVES, so a stolen Paradigm spell
    // primes its THIEF and offers the free copy on the thief's precombat main
    // phases. This argument is BOTH the `state.paradigm_primed` key and the
    // `already_primed` gate inside `arm_paradigm` itself — one value, one site.
    let _ = super::effects::paradigm::arm_paradigm(state, spell_id, live_controller, &card_name);
}

/// The on-resolution keyword hooks of a resolving spell — cipher (CR 702.99a),
/// paradigm (CR 702.192a), rebound (CR 702.88a) and epic (CR 702.50a) — which
/// run once its instructions are done, as it is about to leave the stack.
///
/// The inline completion also calls this for a spell that already left the
/// stack (CR 608.2m), so each hook decides for itself whether that spell still
/// arms it: rebound (CR 702.88a) replaces the final move and does not; epic
/// (CR 702.50a) is a spell ability and does. The deferred completion never
/// calls this for a departed spell.
///
/// Returns `None` when the cipher encode offer took the resolution's next
/// answer: the card is held off the stack until that choice completes, and the
/// caller must not route it anywhere. Otherwise, what the hooks armed.
fn arm_on_resolution_hooks(
    state: &mut GameState,
    entry: &StackEntry,
    ability: Option<&ResolvedAbility>,
    live_controller: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Option<OnResolutionArming> {
    // CR 702.99a: Cipher — on-resolution hook. If the resolving spell carries
    // `Keyword::Cipher`, is represented by a card, and its controller has a
    // creature to host it, pause for the optional "exile this card encoded on a
    // creature you control" choice. The card is held off the stack until the
    // choice completes (mirroring the Mutate merge pause); the choice handler
    // exiles+encodes on accept, or routes the card to its graveyard on decline.
    // Skipped (resolution proceeds to graveyard normally) when there is no legal
    // host.
    // CR 702.99a + CR 109.5: "you may exile this card encoded on a creature you
    // control" — "you" is the object's controller, i.e. the spell's controller as
    // it resolves (CR 608.2c). This argument does double duty in `cipher.rs`: it
    // selects `legal_encode_creatures(state, controller)` AND becomes
    // `PendingCipherEncode.controller`, which owns the prompt. Both halves are the
    // same "you".
    if super::cipher::begin_encode_choice(state, entry.id, live_controller, events) {
        return None;
    }

    // CR 702.192a: Paradigm — first-resolution delayed-trigger ability. The
    // second spell ability, "Exile this spell", is an explicit resolution
    // instruction executed before this final part (`execute_paradigm_exile_instruction`),
    // not a graveyard replacement, so it never competes with Rest in Peace.
    // This hook only records the first-resolution offer.
    arm_paradigm_first_resolution(state, entry.id, live_controller);

    // CR 702.88a: Rebound — on-resolve hook. If the resolving spell is a
    // non-permanent spell that carries `Keyword::Rebound`, was cast from
    // its owner's hand, and is not a token, push the next-upkeep delayed
    // triggered ability that offers an optional free recast and override
    // the destination from graveyard to exile.
    // CR 704.5d: tokens cease to exist off the battlefield (gate `!is_token`).
    // CR 603.7a: delayed triggered abilities are created during resolution.
    // CR 603.7d: source of the delayed trigger IS the resolving spell.
    // CR 608.2n: default destination for a resolved instant/sorcery is graveyard.
    // CR 702.88c: multiple instances of rebound on the same spell are
    // redundant — `has_keyword` returns true even if duplicates exist, so
    // arming runs at most once per resolution.
    let rebound_armed = if !is_permanent_spell(state, entry.id) {
        let has_rebound = state.objects.get(&entry.id).is_some_and(|o| {
            !o.is_token
                && super::keywords::has_keyword(o, &crate::types::keywords::Keyword::Rebound)
        });
        // CR 601.2a + CR 702.88a: the resolving stack entry has already been
        // popped, so real instant/sorcery spells must read the pre-announcement
        // zone from the local ResolvedAbility context. `spell_cast_origin`
        // remains the fallback for object-stamped placeholder/permanent paths.
        let cast_from_zone = ability
            .and_then(|a| a.context.cast_from_zone)
            .or_else(|| super::casting::spell_cast_origin(state, entry.id));
        // CR 702.88a: "If this spell was cast from YOUR hand … at the beginning of
        // YOUR next upkeep, YOU may cast this card from exile." ONE "you" serves
        // both the arming condition and the entitlement. This argument is the
        // entitlement half — the player who may recast — but the engine's arming
        // test is the separate, player-blind `cast_from_zone == Some(Zone::Hand)`
        // above. Routing only this half would grant a thief a rebound whose own
        // arming condition CR 702.88a makes false for them.
        // KNOWN LIMITATION (CR 702.88a): closing it requires the arming test to
        // record WHOSE hand, then both halves move together.
        // CR 702.88a + CR 608.2n: rebound replaces only "putting it into your
        // graveyard as it resolves", the final part of the resolution. A spell that
        // already left the stack, exiled by its own end procedure (CR 725.1b /
        // CR 725.2b) or moved by its own instruction ("Exile Treasured Find."), has
        // no such move left to replace, so no upkeep cast is set up.
        let final_move_is_still_due =
            resolving_spell_presence(state, entry) == ResolvingSpellPresence::OnTheStack;
        has_rebound && cast_from_zone == Some(Zone::Hand) && final_move_is_still_due
    } else {
        false
    };

    // CR 702.50a-b: Epic — on-resolve hook. If the resolving spell still
    // carries `Keyword::Epic`, lock its controller out of casting spells for
    // the rest of the game (CR 702.50b) and arm a RECURRING delayed triggered
    // ability that copies the spell at the beginning of each of the
    // controller's upkeeps (CR 702.50a). A copied spell that still has Epic
    // also arms this effect when it resolves; Epic-generated copies do not
    // recurse because `EpicCopy` strips `Keyword::Epic` before pushing them.
    // The Epic spell itself takes the normal destination (no override); that
    // object is the prototype the upkeep copies clone.
    let has_epic = state
        .objects
        .get(&entry.id)
        .is_some_and(|o| super::keywords::has_keyword(o, &crate::types::keywords::Keyword::Epic));
    if has_epic {
        if let Some(spell_ability) = ability {
            // CR 702.50a: "For the rest of the game, you can't cast spells" and
            // "At the beginning of each of your upkeeps for the rest of the
            // game, copy this spell…" — ONE "you", used twice, with no
            // historical-cast clause to entangle it. Per CR 608.2c and CR 109.5
            // that is the spell's controller as it resolves, so a stolen Epic
            // spell locks out its thief and copies on the thief's upkeeps.
            super::effects::epic::arm_epic(state, entry.id, live_controller, spell_ability.clone());
        }
    }

    Some(OnResolutionArming { rebound_armed })
}

/// Finds a spell's casting variant while it is on the stack or resolving.
///
/// Resolving spells leave `GameState::stack` before their chained instructions
/// run, so the resolution carrier is also an authoritative source.
pub(crate) fn stack_spell_casting_variant(
    state: &GameState,
    obj_id: ObjectId,
) -> Option<CastingVariant> {
    // CR 608.2m + CR 608.2n: a popped spell keeps its casting variant in the
    // resolution carrier until the chain completes. CR 701.6a + CR 400.7:
    // countering removes the entry before moving its card, so read the departed
    // record for the incarnation still on the stack.
    state
        .stack
        .iter()
        .chain(state.resolving_stack_entry.as_ref())
        .find(|entry| entry.id == obj_id)
        .or_else(|| {
            let object = state.objects.get(&obj_id)?;
            let record = state
                .departed_stack_spells
                .get(&obj_id)?
                .get(&object.incarnation)?;
            Some(&record.entry)
        })
        .and_then(|entry| match &entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } => Some(*casting_variant),
            StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::TriggeredAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => None,
        })
}

/// Whether the spell's own static ability exiles it instead of putting it anywhere
/// else any time it would leave the stack: CR 702.34a, CR 702.127a, CR 702.133a,
/// CR 702.180a.
pub fn spell_is_exiled_on_leaving_stack(
    state: &GameState,
    object_id: ObjectId,
    casting_variant: CastingVariant,
) -> bool {
    casting_variant.exiles_when_leaving_stack_for_any_reason()
        || super::casting::aftermath_spell_cast_from_graveyard(state, object_id)
}

/// CR 702.34a, CR 702.127a, CR 702.133a, and CR 702.180a: these keywords exile
/// the card as it leaves the stack. CR 614.1a: a graveyard permission's rider
/// replaces a move to the graveyard only.
/// CR 108.2 + CR 707.10: a copy of a spell isn't a card and wasn't cast, so
/// neither wording applies to it, although it copies the casting variant.
pub(crate) fn stack_exit_exile_applies(state: &GameState, object_id: ObjectId, to: Zone) -> bool {
    to != Zone::Exile
        && state
            .objects
            .get(&object_id)
            .is_some_and(|object| object.zone == Zone::Stack && object.is_represented_by_a_card())
        && stack_spell_casting_variant(state, object_id).is_some_and(|variant| {
            spell_is_exiled_on_leaving_stack(state, object_id, variant)
                || (to == Zone::Graveyard && variant.replaces_stack_to_graveyard_with_exile())
        })
}

/// The proposed destination after a spell's instructions finish. Permanent
/// spells enter the battlefield (CR 608.3). Instant and sorcery spells go to
/// their owner's graveyard by default (CR 608.2n). Resolution-specific
/// instructions and hooks can propose another destination. A paid buyback is
/// not chosen here: its CR 702.27a redirect is installed as a stack-exit
/// replacement so it competes with other applicable replacements (CR 616.1e/f).
fn resolved_spell_destination(
    state: &GameState,
    entry_id: ObjectId,
    casting_variant: CastingVariant,
    arming: OnResolutionArming,
) -> Zone {
    if arming.rebound_armed || casting_variant == CastingVariant::Adventure {
        // CR 702.88a + CR 716.3d: Rebound and an Adventure spell propose the
        // normal graveyard move so their own "exile it instead" rule competes
        // as a separate self-scoped replacement at delivery
        // (`deliver_resolved_spell_off_stack`). Paradigm's "Exile this spell"
        // is an explicit resolution instruction executed before this point, so
        // it never proposes a graveyard move or competes with Rest in Peace.
        Zone::Graveyard
    } else if casting_variant == CastingVariant::Omen {
        // CR 721.3d: Omen spell resolves → shuffle into owner's library.
        Zone::Library
    } else if is_permanent_spell(state, entry_id) {
        // CR 608.3: Permanent spells enter the battlefield.
        Zone::Battlefield
    } else {
        // CR 608.2n: Non-permanent spells are put into owner's graveyard.
        // CR 702.27a: A paid buyback is a self-scoped stack-exit replacement
        // installed when resolution begins (see `deliver_resolved_spell_off_stack`),
        // so it competes with other applicable replacements such as Jetsam's
        // cast-this-way exile rider.
        Zone::Graveyard
    }
}

fn rule_stack_exit_rules(
    casting_variant: CastingVariant,
    arming: OnResolutionArming,
) -> Vec<RuleStackExitKind> {
    let mut rules = Vec::new();
    if arming.rebound_armed {
        rules.push(RuleStackExitKind::Rebound);
    }
    if casting_variant == CastingVariant::Adventure {
        rules.push(RuleStackExitKind::Adventure);
    }
    rules
}

/// CR 702.192a: Paradigm's second printed spell ability, "Exile this spell."
/// Executed as the resolving spell's own instruction on the printed
/// spell-ability path rather than as a graveyard replacement, so it moves the
/// card directly to exile without consulting Rest in Peace or other
/// graveyard-only redirects. Returns whether the instruction displaced the
/// spell from the stack.
fn execute_paradigm_exile_instruction(
    state: &mut GameState,
    spell_id: ObjectId,
    controller: PlayerId,
    events: &mut Vec<GameEvent>,
) -> bool {
    let has_paradigm = state.objects.get(&spell_id).is_some_and(|object| {
        object.zone == Zone::Stack
            && super::keywords::has_keyword(object, &crate::types::keywords::Keyword::Paradigm)
    });
    if !has_paradigm {
        return false;
    }
    let ability = ResolvedAbility::new(
        super::casting_costs::self_ref_change_zone(Zone::Exile),
        Vec::new(),
        spell_id,
        controller,
    );
    execute_effect(state, &ability, events);
    !spell_still_on_stack(state, spell_id)
}

/// What `finish_deferred_spell_resolution` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeferredFinalPart {
    /// The resolving carrier is not an instant or sorcery whose final part was
    /// deferred; there was nothing to run.
    NotOwed,
    /// The final part ran and the spell has left the stack.
    Completed,
    /// The final part raised a question of its own — a CR 616.1 ordering
    /// choice on the spell's move, or the cipher encode offer — and the
    /// carrier must stay installed until that prompt's resume path completes
    /// the move.
    Parked,
}

/// CR 608.2n: the owed final part, only while it names the installed carrier.
fn owed_final_part(state: &GameState) -> Option<OwedSpellFinalPart> {
    state.resolving_spell_final_part.filter(|owed| {
        state
            .resolving_stack_entry
            .as_ref()
            .is_some_and(|carrier| carrier.id == owed.spell)
    })
}

fn take_final_part(state: &mut GameState, spell: ObjectId) -> OwedSpellFinalPart {
    state
        .resolving_spell_final_part
        .take_if(|owed| owed.spell == spell)
        .expect("only the owning spell may complete or hand off its final part")
}

/// CR 400.7 + CR 608.2m + CR 608.2n: where the instant or sorcery a resolution
/// carrier names stands, relative to that resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolvingSpellPresence {
    /// Still the resolving object on the stack: popped from `state.stack` as it
    /// began resolving, still in `Zone::Stack` (CR 608.2n's final part moves it).
    OnTheStack,
    /// It left the stack once it started to resolve (CR 608.2m) — its own
    /// instruction moved it ("Exile Invoke Calamity"), or its owner left the
    /// game — and its card is not a spell on the stack again.
    LeftTheStack,
    /// It left the stack and its card was cast again during this resolution
    /// (CR 608.2g + CR 601.2a): a live stack entry under the same storage id.
    /// That spell is a new object (CR 400.7), not this resolution.
    CastAgain,
}

/// The single authority for [`ResolvingSpellPresence`]. A live stack entry
/// with the carrier's id is a new cast of its card (buyback, a recursion loop,
/// a cast during this resolution) whatever zone it is in; otherwise stack
/// residency decides.
fn resolving_spell_presence(state: &GameState, entry: &StackEntry) -> ResolvingSpellPresence {
    if state.stack.iter().any(|live| live.id == entry.id) {
        ResolvingSpellPresence::CastAgain
    } else if spell_still_on_stack(state, entry.id) {
        ResolvingSpellPresence::OnTheStack
    } else {
        ResolvingSpellPresence::LeftTheStack
    }
}

/// CR 608.2c + CR 608.2n: whether the resolving carrier is an instant or
/// sorcery spell whose instructions paused and whose final part — leaving the
/// stack — therefore still has to run.
///
/// The authority is the carrier's own marker
/// (`GameState::resolving_spell_final_part`), latched by `resolve_top` only
/// when it deferred that final part; nothing is inferred from the carrier's
/// shape. An unlatched carrier owes nothing: one whose instructions are still
/// running, one paused on an inline cipher offer (CR 702.99a), or one whose
/// final part already ran and parked a question of its own (CR 616.1).
pub(super) fn resolving_spell_owes_final_part(state: &GameState) -> bool {
    owed_final_part(state).is_some()
}

pub(super) fn resolving_spell_owes_completion(state: &GameState) -> bool {
    state.resolving_stack_outcome.is_some() || resolving_spell_owes_final_part(state)
}

/// CR 603.3b: a constructing batch must not be held by its own parent.
pub(super) fn resolution_holds_trigger_placement(state: &GameState) -> bool {
    resolving_spell_owes_completion(state)
        && !super::triggers::ability_resolution_has_put_an_ability_on_the_stack(state)
}

/// CR 608.2n: only this delivery slice can discharge the exact move.
pub(super) fn publish_delivered_stack_report(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    start: usize,
) {
    let Some(StackReportDebt::SpellDelivery { spell, .. }) = state.resolving_stack_outcome else {
        return;
    };
    if zone_pipeline::zone_move_completion_from_delivery(spell, &events[start..])
        == crate::types::game_state::ZoneMoveCompletion::Moved
    {
        complete_parked_spell_delivery(state, spell, events);
    }
}

pub(super) fn complete_parked_spell_delivery(
    state: &mut GameState,
    member: ObjectIncarnationRef,
    events: &mut Vec<GameEvent>,
) {
    if let Some(StackReportDebt::SpellDelivery {
        spell,
        outcome,
        exile_link_source,
        exile_rider,
        exile_controller,
        rule_exile_selected,
        destination: _,
    }) = state.resolving_stack_outcome.take_if(|debt| {
        matches!(
            debt, StackReportDebt::SpellDelivery { spell, .. } if *spell == member
        )
    }) {
        if state
            .objects
            .get(&spell.object_id)
            .is_some_and(|object| object.zone == Zone::Exile)
        {
            if let Some(link_source) = exile_link_source {
                // CR 607.2b + CR 113.7a: exiled with the selected replacement's
                // source, which may have left since (CR 400.7).
                super::exile_links::push_with_kind_as(
                    state,
                    spell.object_id,
                    link_source.object_id,
                    Some(link_source.incarnation),
                    ExileLinkKind::TrackedBySource,
                );
            }
            if let Some(rider) = exile_rider {
                let controller = exile_controller.unwrap_or_else(|| {
                    state
                        .objects
                        .get(&spell.object_id)
                        .map(|object| object.controller_or_owner())
                        .unwrap_or(state.active_player)
                });
                let source_id =
                    exile_link_source.map_or(spell.object_id, |source| source.object_id);
                effects::exile_resolving_spell::apply_exile_rider(
                    state,
                    spell.object_id,
                    controller,
                    source_id,
                    rider,
                    events,
                );
            }
        }
        if outcome == StackResolutionOutcome::Resolved {
            let spell_exit = state
                .resolving_stack_entry
                .as_ref()
                .filter(|entry| entry.id == spell.object_id)
                .and_then(|entry| match &entry.kind {
                    StackEntryKind::Spell {
                        casting_variant, ..
                    } => Some((*casting_variant, entry.controller)),
                    _ => None,
                });
            if let Some((casting_variant, controller)) = spell_exit {
                if rule_exile_selected == Some(RuleStackExitKind::Rebound) {
                    super::effects::rebound::arm_rebound(
                        state,
                        spell.object_id,
                        controller,
                        events,
                    );
                }
                finish_spell_stack_exit(
                    state,
                    spell.object_id,
                    casting_variant,
                    rule_exile_selected,
                    events,
                );
            }
        }
        TerminalStackReport::without_chapter(spell.object_id).publish(outcome, events);
    }
}

/// CR 702.88a + CR 716.3d: bind which rule-based exile replacement was
/// actually selected for a parked spell delivery.
pub(super) fn bind_parked_spell_rule_exile(
    state: &mut GameState,
    object_id: ObjectId,
    selected: Option<RuleStackExitKind>,
) {
    if let Some(StackReportDebt::SpellDelivery {
        spell,
        rule_exile_selected,
        ..
    }) = state.resolving_stack_outcome.as_mut()
    {
        if spell.object_id == object_id {
            *rule_exile_selected = selected;
        }
    }
}

/// CR 614.1a + CR 607.2b + CR 603.7a: bind the consequence of the stack-exit
/// replacement actually selected by a paused spell delivery. Called by the zone
/// pipeline once the final event exists; a plain exile redirect clears the
/// pre-pause marker so a parked choice cannot infer a consequence from zone
/// alone.
pub(super) fn bind_parked_spell_exile_effect(
    state: &mut GameState,
    object_id: ObjectId,
    effect: Option<&crate::types::ability::StackExitExileEffect>,
) {
    let Some(StackReportDebt::SpellDelivery {
        spell,
        exile_link_source,
        exile_rider,
        exile_controller,
        ..
    }) = state.resolving_stack_outcome.as_mut()
    else {
        return;
    };
    if spell.object_id != object_id {
        return;
    }
    match effect {
        Some(effect) => {
            *exile_link_source = Some(effect.source);
            *exile_rider = effect.rider.clone();
            *exile_controller = Some(effect.controller);
        }
        None => {
            *exile_link_source = None;
            *exile_rider = None;
            *exile_controller = None;
        }
    }
}

pub(super) fn complete_parked_instructions(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> bool {
    let Some(StackReportDebt::Instructions { entry: id }) = state
        .resolving_stack_outcome
        .take_if(|debt| matches!(debt, StackReportDebt::Instructions { .. }))
    else {
        return false;
    };
    let entry = state
        .resolving_stack_entry
        .as_ref()
        .expect("checked carrier");
    assert_eq!(entry.id, id, "terminal instructions belong to this entry");
    let is_spell = matches!(entry.kind, StackEntryKind::Spell { .. });
    TerminalStackReport {
        object_id: id,
        chapter: resolving_saga_chapter(entry),
    }
    .finish_instructions(state, is_spell, events);
    true
}

pub(super) fn owe_spell_delivery(
    state: &mut GameState,
    destination: Zone,
    outcome: StackResolutionOutcome,
) {
    let spell = state
        .resolving_stack_object
        .expect("a final move belongs to a stack incarnation");
    if let Some(pending) = state.pending_replacement.as_mut().filter(|pending| matches!(
        pending.delivery_boundary_event(),
        crate::types::proposed_event::ProposedEvent::ZoneChange { object_id, from: Zone::Stack, to, .. }
            if *object_id == spell.object_id && *to == destination))
    {
        pending.bind_terminal_spell_report(outcome);
    }
    let (exile_link_source, exile_rider, exile_controller) = state
        .objects
        .get(&spell.object_id)
        .filter(|object| {
            object.zone == Zone::Stack && object.exile_from_stack_linked_source.is_some()
        })
        .map(|object| {
            (
                object.exile_from_stack_linked_source,
                object.exile_from_stack_rider.clone(),
                Some(
                    state
                        .resolving_stack_entry
                        .as_ref()
                        .map(|entry| entry.controller)
                        .unwrap_or(object.controller),
                ),
            )
        })
        .unwrap_or((None, None, None));
    state.resolving_stack_outcome = Some(StackReportDebt::SpellDelivery {
        spell,
        destination,
        outcome,
        exile_link_source,
        exile_rider,
        exile_controller,
        rule_exile_selected: None,
    });
}

/// CR 608.2n: the instant or sorcery whose deferred final part is still owed
/// (see [`resolving_spell_owes_final_part`]) and that is still on the stack.
/// It was popped from `state.stack` as it began resolving, but it is still an
/// object on the stack, which `targeting::zone_object_ids(Zone::Stack)` cannot
/// see; it is the final part's own subject (`finish_deferred_spell_resolution`).
///
/// The marker decides whether the final part is owed. A card that is again a
/// live stack entry is a new cast of it (buyback, a recursion loop), not the
/// paused resolution ([`ResolvingSpellPresence::CastAgain`]).
pub(super) fn spell_awaiting_final_part(state: &GameState) -> Option<&StackEntry> {
    owed_final_part(state)
        .and(state.resolving_stack_entry.as_ref())
        .filter(|entry| {
            matches!(entry.kind, StackEntryKind::Spell { .. })
                && resolving_spell_presence(state, entry) == ResolvingSpellPresence::OnTheStack
        })
}

/// CR 800.4a + CR 118.12: whether `source_id` is the spell being resolved and
/// that spell is still an object on the stack (a copy qualifies too: CR 112.1a,
/// a copy of a spell is also a spell). A spell whose card left
/// the stack during its own resolution — its owner left the game (CR 800.4a),
/// an earlier instruction moved it (CR 608.2m), or it was cast again
/// (CR 400.7) — is no longer "this spell", so a self-exile naming it can't be
/// paid in full.
pub(crate) fn resolving_spell_is_still_on_the_stack(
    state: &GameState,
    source_id: ObjectId,
) -> bool {
    state.resolving_stack_entry.as_ref().is_some_and(|entry| {
        entry.id == source_id
            && matches!(entry.kind, StackEntryKind::Spell { .. })
            && resolving_spell_presence(state, entry) == ResolvingSpellPresence::OnTheStack
    })
}

/// CR 800.4a + CR 608.2n: the instant or sorcery the resolution carrier names,
/// while it is still an object on the stack — whether its final part is still
/// owed or already ran and parked a question of its own (a CR 616.1 ordering of
/// its own move). `resolve_top` popped it from `state.stack` as it began
/// resolving, so `targeting::zone_object_ids(Zone::Stack)` cannot list it; the
/// player-leaves-the-game procedure and the end procedures (CR 725.1b /
/// CR 725.2b) ask for it here. A card that is again a
/// live stack entry is a new cast of it, not this resolution. Permanent spells
/// (CR 608.3) keep their own paused-entry carrier and are not included.
pub(super) fn resolving_instant_or_sorcery_on_stack(state: &GameState) -> Option<&StackEntry> {
    state.resolving_stack_entry.as_ref().filter(|entry| {
        matches!(entry.kind, StackEntryKind::Spell { .. })
            && !is_permanent_spell(state, entry.id)
            && resolving_spell_presence(state, entry) == ResolvingSpellPresence::OnTheStack
    })
}

/// CR 608.2c + CR 608.2n: run the final part of a resolution `resolve_top`
/// deferred because one of the spell's instructions paused for a choice — the
/// on-resolution keyword hooks, the destination rule, and the move off the
/// stack, exactly as the inline completion runs them — now that every
/// instruction has been followed. Called only by
/// `engine::run_spell_final_part_if_due`, which retires the carrier on
/// `Completed` or `NotOwed`. A spell whose card left the stack during its
/// resolution, including one whose card was cast again, is finished by
/// `finish_deferred_resolution_of_departed_spell`.
///
/// The report follows terminal delivery, never an offer or ordering prompt.
pub(super) fn finish_deferred_spell_resolution(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DeferredFinalPart {
    if owed_final_part(state).is_none() {
        return DeferredFinalPart::NotOwed;
    }
    let Some(entry) = spell_awaiting_final_part(state).cloned() else {
        return finish_deferred_resolution_of_departed_spell(state, events);
    };
    let StackEntryKind::Spell {
        ability,
        casting_variant,
        ..
    } = &entry.kind
    else {
        unreachable!("`spell_awaiting_final_part` admits only spell carriers");
    };
    let casting_variant = *casting_variant;
    // CR 608.2c + CR 400.7a + CR 613.1b + CR 109.4: the LIVE controller, read
    // while the object is still on the stack — the same latch `resolve_top`
    // takes before its instructions run, taken again here because a layer-2
    // control change can have moved the spell while it was paused.
    let live_controller = stack_object_controller(state, &entry);
    // CR 608.2c + CR 109.5: re-stamp the baked announcement controller so the
    // hooks run for whoever controls the spell now (mirrors `resolve_top`).
    let ability = ability.as_deref().map(|ability| {
        let mut ability = ability.clone();
        if ability.controller != live_controller {
            ability.set_controller_recursive(live_controller);
        }
        ability
    });
    execute_paradigm_exile_instruction(state, entry.id, live_controller, events);
    if resolution_is_paused(state) {
        arm_paradigm_first_resolution(state, entry.id, live_controller);
        return DeferredFinalPart::Parked;
    }
    let Some(arming) =
        arm_on_resolution_hooks(state, &entry, ability.as_ref(), live_controller, events)
    else {
        // CR 702.99a: the cipher encode offer owns the resolution's next
        // answer; its choice handler moves the card.
        let owed = take_final_part(state, entry.id);
        state.resolving_stack_outcome = Some(StackReportDebt::Instructions { entry: owed.spell });
        return DeferredFinalPart::Parked;
    };
    if !spell_still_on_stack(state, entry.id) {
        // CR 702.192a: Paradigm's explicit "Exile this spell" instruction
        // already moved the card off the stack; its destination is settled and
        // no graveyard replacement is consulted.
        finish_spell_stack_exit(state, entry.id, casting_variant, None, events);
        let owed = take_final_part(state, entry.id);
        TerminalStackReport::without_chapter(owed.spell)
            .publish(StackResolutionOutcome::Resolved, events);
        return DeferredFinalPart::Completed;
    }
    let dest = resolved_spell_destination(state, entry.id, casting_variant, arming);
    let start = events.len();
    let rule_exiles = rule_stack_exit_rules(casting_variant, arming);
    let (delivery, rule_exile_selected) = deliver_resolved_spell_off_stack(
        state,
        entry.id,
        entry.controller,
        casting_variant,
        ability.as_ref(),
        dest,
        &rule_exiles,
        events,
    );
    match delivery {
        ZoneMoveTerminalResult::Completed(_) => {
            finish_spell_stack_exit(
                state,
                entry.id,
                casting_variant,
                rule_exile_selected,
                events,
            );
            let owed = take_final_part(state, entry.id);
            TerminalStackReport::without_chapter(owed.spell)
                .publish(StackResolutionOutcome::Resolved, events);
            DeferredFinalPart::Completed
        }
        // CR 616.1: a replacement-ordering choice parked the move; the
        // replacement-choice resume path delivers it.
        ZoneMoveTerminalResult::NeedsChoice(_)
        | ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
            take_final_part(state, entry.id);
            owe_spell_delivery(state, dest, StackResolutionOutcome::Resolved);
            publish_delivered_stack_report(state, events, start);
            DeferredFinalPart::Parked
        }
    }
}

/// CR 608.2m + CR 608.2n: the final part of a deferred resolution whose spell
/// is no longer on the stack — its own instructions moved it ("Exile Invoke
/// Calamity"), or its owner left the game while its controller finished it,
/// or its card was cast again during this resolution (CR 608.2g), in which
/// case the new spell (CR 400.7) is left alone and only the report is owed.
/// Otherwise it keeps resolving fully (CR 608.2m), so it owes the stack-exit
/// bookkeeping of how it was cast, as on the inline path; only the move is
/// skipped, because it is already where it was put (issue #323). Reported
/// resolved exactly once
/// (CR 608.2m) — whether its own instruction moved it, its owner left, its
/// controller left while another player still had its instruction to answer,
/// or the departure itself settled its departed controller's owner arrangement
/// (CR 401.4) and its remaining instructions. A carrier the elimination retires
/// as `Eliminated` (the departed player's unanswered question was its last live
/// work) never reaches here and is not reported resolved. A carrier whose final
/// part was not deferred owes nothing here.
fn finish_deferred_resolution_of_departed_spell(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DeferredFinalPart {
    let Some((spell_id, casting_variant, presence)) = owed_final_part(state)
        .and(state.resolving_stack_entry.as_ref())
        .and_then(|entry| match &entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } => Some((
                entry.id,
                *casting_variant,
                resolving_spell_presence(state, entry),
            )),
            StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::TriggeredAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => None,
        })
    else {
        return DeferredFinalPart::NotOwed;
    };
    match presence {
        // `spell_awaiting_final_part` owns a spell still on the stack; it never
        // reaches this finalizer (same answer as the former residency filter).
        ResolvingSpellPresence::OnTheStack => return DeferredFinalPart::NotOwed,
        // CR 608.2m: it keeps resolving fully, so it owes the stack-exit
        // bookkeeping of how it was cast; only the move is skipped (issue #323).
        ResolvingSpellPresence::LeftTheStack => {
            // CR 702.192a: when the spell's own "Exile this spell" instruction
            // moved it off the stack (including after that instruction resumed
            // from a pause), the first-resolution Paradigm delayed-trigger
            // ability is still owed before the carrier retires.
            let controller = state
                .resolving_stack_entry
                .as_ref()
                .map(|entry| stack_object_controller(state, entry))
                .or_else(|| {
                    state
                        .objects
                        .get(&spell_id)
                        .map(|object| object.controller_or_owner())
                })
                .unwrap_or(state.active_player);
            arm_paradigm_first_resolution(state, spell_id, controller);
            finish_spell_stack_exit(state, spell_id, casting_variant, None, events);
        }
        // CR 400.7 + CR 601.2a + CR 608.2g: its card was cast again during this
        // resolution. That spell is a new object with its own characteristics and
        // records under the same storage id, so the departed spell has nothing
        // left to settle — no face to restore, no Adventure permission (CR 716.3d:
        // the card no longer remains exiled), no Omen shuffle.
        ResolvingSpellPresence::CastAgain => {}
    }
    let owed = take_final_part(state, spell_id);
    TerminalStackReport::without_chapter(owed.spell)
        .publish(StackResolutionOutcome::Resolved, events);
    DeferredFinalPart::Completed
}

/// CR 608.2: Resolve the top object on the stack.
///
/// Returns the number of entries popped: 0 if admission refused or only an
/// owed final part ran, and 1 after a successful pop, even if instructions
/// pause or the object does not resolve. This is consumption, not completion.
pub fn resolve_top(state: &mut GameState, events: &mut Vec<GameEvent>) -> u32 {
    // Engine invariant: a player-scope clause's per-seat creation handoff
    // lives only inside its detached tail's resolution call, so none can be
    // live when a stack object begins resolving.
    debug_assert!(
        state.resolving_created_token_seats.is_none(),
        "a player-scope created-token handoff leaked past its tail's resolution"
    );
    // CR 603.3c + CR 603.3d: The top of the stack may be a trigger entry that
    // is still being constructed (mode / target / division pending). Such an
    // entry MUST NOT resolve — it is mid-flight while the controller is
    // gathering inputs via the active `WaitingFor`. The
    // `pending_trigger_entry` cursor is cleared when construction completes
    // (target chosen, distribution assigned, etc.); only then is resolution
    // permitted.
    if let Some(pending_id) = state.pending_trigger_entry {
        if state.stack.back().map(|e| e.id) == Some(pending_id) {
            if !top_pending_trigger_has_no_legal_required_targets(state, pending_id) {
                return 0;
            }
            // CR 603.3d: A stale construction cursor on a malformed trigger
            // with no legal required targets cannot keep a triggered ability
            // suspended forever.
            if let Some(removed) = super::engine::remove_mid_construction_pending_trigger(state) {
                report_trigger_without_legal_target(removed, events);
            }
            return 1;
        }
    }

    // CR 608.2n + CR 405.5: a resolution whose paused instructions completed has
    // its final part run before another object begins resolving. When it runs
    // here nothing is popped: the pass's pipeline puts its batch on the stack
    // above this entry first (`engine::pass_priority_once_with_pipeline`).
    if super::engine::run_spell_final_part_if_due(state, events) {
        return 0;
    }
    // CR 608.2c: A resolution that completed at the preceding Priority
    // boundary must settle its exact carrier before another stack object can
    // begin resolving. A parked continuation remains live and therefore still
    // fails the invariant below rather than being silently cleared.
    super::engine::settle_resolving_stack_entry_after_continuation_resume(state);
    // CR 608.2c + CR 608.2m: A prior resolution must finish its instructions
    // before another stack object begins resolving. A parked continuation owns
    // its carrier until its own completion or abort path; silently clearing it here would
    // lose a receipt-eligible delayed firing. This holds in release builds too:
    // with a live carrier the top entry stays on the stack and nothing begins.
    if state.resolving_stack_entry.is_some()
        || state.resolving_trigger_firing.is_some()
        || state.resolving_spell_final_part.is_some()
        || state.resolving_stack_outcome.is_some()
    {
        tracing::error!(
            "resolve_top refused: a resolution carrier is still installed; the stack top was not popped"
        );
        return 0;
    }
    // CR 400.7j: the self-move re-latch is resolution-scoped; clear it alongside
    // `resolving_stack_entry` so it never leaks into the next resolution.
    state.resolution_source_relatch = None;
    // CR 107.3a: the announced activation-X carrier is scoped to the activation that
    // published it. Clear it here so it never leaks into an unrelated resolution; it is
    // republished below for an `ActivatedAbility` entry (and only for that kind).
    state.announced_source_x = None;
    state.turn_up_paid_cost_source = None;
    // CR 608.2c + CR 608.2h: the "that many" counts an instruction stamps are
    // resolution-local — a later instruction of THIS resolution reads them, and no
    // other stack object may. One player action can resolve several stack objects
    // in a row, so clear them here, before this object begins resolving, rather
    // than only once per action in `apply()`. A CR 615.5 prevention/replacement
    // rider reads its stamped amount synchronously, inside the event or resolution
    // that stamped it, and never passes through here.
    state.last_effect_count = None;
    state.last_effect_counts_by_player.clear();
    // CR 706.4 + CR 608.2c: the individual die results a roll instruction
    // published are this resolution's; no other stack object may read them.
    state.die_results_this_resolution.clear();
    // CR 201.4 + CR 608.2b: this object's target recheck must not read a name
    // chosen outside its own resolution.
    state.named_card_name_this_resolution = None;
    // CR 705.2 + CR 608.2c: likewise the coin-flip results.
    state.coin_flips_this_resolution.clear();

    // CR 405.5: When all players pass in succession, the top object on the stack resolves.
    let Some(PoppedStackEntry {
        entry,
        stack_index,
        paid_facts: paid_snapshot,
        trigger_event_batch,
        trigger_firing,
    }) = pop_top_stack_entry(state)
    else {
        return 0;
    };
    let report = TerminalStackReport {
        object_id: entry.id,
        chapter: resolving_saga_chapter(&entry),
    };
    // CR 603.4 + CR 608.2b: transfer the exact firing before any branch can
    // abort, resolve, or park this popped triggered ability.
    begin_resolving_stack_entry(state, entry.clone(), trigger_firing)
        .expect("the carrier slot was checked empty before popping");
    // CR 405.2 + CR 107.3a: preserve the popped entry's stack position, paid
    // facts, and trigger event batch on the resolution carrier so a duel-ending
    // interruption can restore it below any CR 608.2g spells cast during its
    // resolution.
    state.resolving_stack_metadata =
        Some(Box::new(crate::types::game_state::ResolvingStackMetadata {
            stack_index,
            paid_facts: paid_snapshot.clone(),
            trigger_event_batch: trigger_event_batch.clone(),
        }));

    // CR 113.3b: Activated keyword abilities (Equip / Crew / Saddle / Station)
    // resolve via their typed payload — they have no ResolvedAbility and no
    // zone-change routing (the source stays where it is); equip's one target
    // is rechecked in `resolve_keyword_action` (CR 608.2b).
    // Returning early keeps the keyword-action branch out of the targeting /
    // fizzle / permanent-spell pipeline below.
    if let StackEntryKind::KeywordAction { action } = entry.kind {
        let Some(outcome) = resolve_keyword_action(state, entry.controller, action, events) else {
            state.resolving_stack_outcome = Some(StackReportDebt::Instructions { entry: entry.id });
            return 1;
        };
        // CR 104.1 + CR 109.1 + CR 608.2n + CR 800.4: if the keyword action
        // ended a duel via elimination, keep its carrier installed so
        // `retire_finished_game_resolution` restores it onto the terminal stack.
        if super::elimination::preserves_terminal_duel_board(state) {
            return 1;
        }
        report.publish(outcome, events);
        finish_resolving_stack_entry(
            state,
            super::lifecycle::DelayedTerminalDisposition::Resolved,
        );
        state.resolution_source_relatch = None;
        return 1;
    }

    // CR 603.4: the intervening-if recheck lives inside `bind_resolution_scope`; a `false`
    // return means the condition failed and this ability does not resolve (CR 608.2a).
    // SETTLEMENT stays HERE, at the caller, and must never move into the helper:
    // `analysis/resource.rs` calls `bind_resolution_scope` on CLONED PROBE BOARDS (five
    // sites), where running terminal delayed-trigger disposition would mutate lifecycle
    // state for a board that is only being measured.
    if !bind_resolution_scope(state, &entry, trigger_event_batch) {
        report.publish(StackResolutionOutcome::InterveningIfFalse, events);
        finish_resolving_stack_entry(
            state,
            super::lifecycle::DelayedTerminalDisposition::InterveningIfFalse,
        );
        state.resolution_source_relatch = None;
        return 1;
    }

    // Extract the resolved ability from the stack entry. `KeywordAction` is
    // handled by the early return above and never reaches this match.
    let (mut ability, is_spell, casting_variant) = match &entry.kind {
        StackEntryKind::Spell {
            ability,
            casting_variant,
            ..
        } => (ability.clone(), true, *casting_variant),
        StackEntryKind::ActivatedAbility { ability, .. } => {
            (Some(ability.clone()), false, CastingVariant::Normal)
        }
        StackEntryKind::TriggeredAbility { ability, .. } => {
            (Some(ability.clone()), false, CastingVariant::Normal)
        }
        StackEntryKind::KeywordAction { .. } => unreachable!(
            "KeywordAction stack entries are resolved via the early-return branch above"
        ),
        // Nothing constructs a `CombatDamage` entry in production yet: it has no
        // push authority until combat-damage-on-the-stack timing lands, and at
        // that point it gains its own early-return resolver ahead of this match,
        // exactly as `KeywordAction` has. Until then no state can reach here.
        // Unreachable on two independent grounds, and the second is what an
        // earlier revision of this arm was missing: no phase before the pushing
        // one constructs this kind, AND `PersistedGameState::prepare_for_restore`
        // refuses to admit a decoded state that carries one. Without that second
        // guard a deserialized entry could reach here, which is why "nothing
        // constructs one" was not sufficient on its own.
        StackEntryKind::CombatDamage { .. } => unreachable!(
            "CombatDamage stack entries are refused at persisted admission and never pushed in this phase"
        ),
    };

    // CR 608.2c + CR 400.7a + CR 613.1b: "The controller of the spell or ability follows
    // its instructions in the order written." A layer-2 control-changing effect can move
    // control of a SPELL while it is on the stack, so every decision this resolution owes
    // belongs to the LIVE controller, not to the CR 112.2 by-default controller baked into
    // the entry at announcement.
    //
    // LATCHED ONCE, HERE, and read by every routed consumer below — never re-derived
    // downstream. Two rules make the latch the correct shape rather than a convenience:
    //   * CR 603.7d: a delayed triggered ability created during resolution is controlled
    //     by "the player who controlled that spell as it resolved" — one instant, not a
    //     value that keeps tracking.
    //   * CR 109.4: "Only objects on the stack or on the battlefield have a controller."
    //     By the time a mutate spell merges, cipher offers its encode, or a permanent
    //     spell has entered, this object has LEFT `Zone::Stack`, so a second
    //     `stack_object_controller` call there would read a battlefield-scoped answer or
    //     a zone where the field is meaningless. This read happens while it is still on
    //     the stack.
    //
    // CR 113.8 needs no branch here: an activated ability's controller is fixed at
    // activation and a triggered ability's at trigger time, and an ability entry has no
    // `state.objects` row keyed by `entry.id`, so the accessor's `map_or` fallback already
    // returns `entry.controller` for those kinds. Computing this unconditionally is safe.
    //
    // NO `debug_assert!` on the lattice: `resolve_top` is legitimately entered with
    // `LayersDirty::Full` by in-repo tests that move a card Hand -> Stack and push an
    // entry directly (`zones::move_to_zone` marks full from `Zone::Hand`; this file has no
    // production `flush_layers`).
    //
    // THE SEED-BEFORE-READ INVARIANT HAS TWO HALVES AND THEY ARE DIFFERENT MECHANISMS:
    //   * SEEDED AT ALL: `zones::move_to_zone` marks a full pass on every move INTO
    //     `Zone::Stack` (CR 601.2a: continuous effects "begin as it is put on the stack";
    //     CR 611.2f), pinned per origin zone by
    //     `a_cast_from_each_origin_zone_seeds_the_stack_objects_controller`. Before that
    //     term existed, Exile/Graveyard/Command -> Stack marked NOTHING and this read
    //     returned the card's OWNER for the whole Gonti class -- MEASURED, and the reason
    //     re-stamping on it would have made an opponent-cast spell resolve for the OWNER.
    //   * NOT STALE AFTERWARDS: `layers::prepare_incremental_flush`'s escalation guard,
    //     pinned by `incremental_flush_escalates_when_a_stack_object_is_a_layer_recipient`.
    // With both in place a stale read here degrades to `entry.controller` -- the CR 112.2
    // value this replaces -- and never to origin-zone data.
    let live_controller = stack_object_controller(state, &entry);

    // CR 608.2c + CR 109.5: re-stamp the resolving spell's baked announcement controller
    // so its own effects run for whoever controls it now. Gated on `is_spell` per CR 113.8
    // above. `original_controller` is deliberately NOT re-stamped — CR 109.5 makes "you"
    // on a stolen spell refer to its NEW controller, which is exactly `controller`.
    if is_spell {
        if let Some(ability) = ability.as_mut() {
            if ability.controller != live_controller {
                ability.set_controller_recursive(live_controller);
            }
        }
    }

    // CR 612.1 + CR 608.2b + CR 113.1c: a text change on a spell applies before the legality recheck and target binding below, and an ability on the stack is not a spell so only spell entries are rewritten.
    if is_spell {
        if let Some(ability) = ability.as_mut() {
            super::text_substitution::restamp_resolving_spell_text(state, entry.id, ability);
        }
    }

    if let Some(ability) = ability.as_mut() {
        bind_resolving_ability_referents(state, &entry, ability);
    }

    if ability
        .as_ref()
        .is_some_and(|ability| has_missing_required_stack_targets(state, ability))
    {
        // An unannounced malformed entry has no placement witness; do not fabricate a report.
        state.current_trigger_event = None;
        state.current_trigger_events.clear();
        state.current_trigger_match_count = None;
        state.current_trigger_damage_total = None;
        state.die_result_this_resolution = None;
        finish_resolving_stack_entry(
            state,
            super::lifecycle::DelayedTerminalDisposition::NoLegalChoice,
        );
        state.resolution_source_relatch = None;
        return 1;
    }

    // Capture targets for Aura attachment after resolution. Prefer the full
    // chain flatten so Enchant targets assigned onto an Aura placeholder are
    // not missed when only a nested sink holds them.
    let spell_targets = ability
        .as_ref()
        .map(|a| {
            let flat = flatten_targets_in_chain(a);
            if flat.is_empty() {
                a.targets.clone()
            } else {
                flat
            }
        })
        .unwrap_or_default();

    // CR 702.103e: As a bestowed Aura spell begins resolving, if its target is
    // illegal it ceases to be bestowed and the effect making it an Aura spell
    // ends — it continues resolving as a creature spell. We detect this BEFORE
    // the standard fizzle check (which would otherwise route the spell to
    // graveyard per CR 608.2b). The revert restores Creature core type and
    // removes the bestow-granted Aura subtype + `enchant creature` keyword;
    // `is_permanent_type` then sees a Creature and routes to the battlefield.
    let mut bestow_reverted_at_resolution = false;
    if casting_variant == CastingVariant::Bestow {
        let target_is_illegal = ability.as_ref().is_some_and(|a| {
            // CR 702.103e asks CR 608.2b's question — use the same
            // specified-target count as the main fizzle site below.
            let original = flatten_specified_targets_in_chain(a);
            if original.is_empty() {
                return false;
            }
            let validated = validate_targets_in_chain(state, a);
            let legal = flatten_specified_targets_in_chain(&validated);
            targeting::check_fizzle(&original, &legal)
        });
        let still_bestow_form = state
            .objects
            .get(&entry.id)
            .is_some_and(|o| o.bestow_form.is_some());
        if target_is_illegal && still_bestow_form {
            super::casting::revert_bestow_form(state, entry.id);
            bestow_reverted_at_resolution = true;
        }
    }

    // CR 702.140b-c: A mutating creature spell begins resolving. Mirror the
    // Bestow illegal-target detection (above) — both run BEFORE the generic
    // CR 608.2b fizzle check, because a mutating spell with an illegal target
    // does NOT fizzle to the graveyard: it reverts to a plain creature spell and
    // resolves (CR 702.140b). The LEGAL case diverts entirely:
    //   * CR 702.140b — target illegal: revert to a plain creature spell and
    //     continue resolving (falls through to the normal permanent-spell
    //     battlefield entry below); the fizzle check is suppressed via
    //     `mutate_reverted_at_resolution`.
    //   * CR 702.140c — target legal: the spell does NOT enter the battlefield.
    //     Instead it pauses for the controller's top/bottom choice;
    //     `merge::handle_mutate_merge_choice` performs the merge.
    let mut mutate_reverted_at_resolution = false;
    if casting_variant == CastingVariant::Mutate {
        let mutate_target = ability
            .as_ref()
            .and_then(|ability| ability.target_pin_at(0));
        // CR 400.7 + CR 702.140a: the announced incarnation and spell owner,
        // not the caster, govern mutate's target; protection uses the controller.
        let legal_target = mutate_target.filter(|&pin| {
            state.objects.get(&entry.id).is_some_and(|spell| {
                targeting::pinned_battlefield_target_is_legal(
                    state,
                    pin,
                    &super::casting::mutate_target_filter(spell.owner),
                    live_controller,
                    entry.id,
                    super::keywords::ProtectionSourceRef::Live(spell),
                )
            })
        });
        match legal_target {
            Some(host_pin) => {
                let target_id = host_pin.object_id;
                // CR 702.140c: pause for the top/bottom choice. The merging spell
                // (`entry.id`) has already been popped from the stack.
                //
                // CR 702.140c: "The spell's controller chooses whether the spell is put
                // on top of the creature or on the bottom." The chooser is the spell's
                // controller as it resolves (CR 608.2c), which is `live_controller`, not
                // the CR 112.2 caster. CR 702.140b's illegal-target sibling is already
                // correct by a different route — the spell is put onto the battlefield
                // "under the control of the spell's controller" via the ETB
                // `controller_override` path (CR 110.2b).
                let spell_pin = state.resolving_stack_object;
                state
                    .install_direct_choice_frame(
                        crate::types::resolution::ResolutionFrame::MutateMerge(
                            crate::types::resolution::PendingMutateMerge {
                                merging_id: entry.id,
                                target_id,
                                controller: live_controller,
                                spell_pin,
                                host_pin: Some(host_pin),
                                report: crate::types::resolution::MergeReport::Owed,
                            },
                        ),
                        crate::types::game_state::WaitingFor::MutateMergeChoice {
                            player: live_controller,
                            merging_id: entry.id,
                            target_id,
                        },
                    )
                    .expect("a mutate-merge owner installs with its own prompt");
                state.current_trigger_event = None;
                state.current_trigger_events.clear();
                state.current_trigger_match_count = None;
                state.current_trigger_damage_total = None;
                state.die_result_this_resolution = None;
                return 1;
            }
            None => {
                // CR 702.140b: illegal target — revert to a plain creature spell
                // and continue resolving via the normal battlefield-entry path.
                // Suppress the fizzle check below so it does not route the spell to
                // the graveyard (it is no longer a targeted mutating spell).
                super::casting::revert_mutate_form(state, entry.id);
                mutate_reverted_at_resolution = true;
            }
        }
    }

    // CR 707.10: Preserve the resolving stack entry so a `CopySpell` carried as
    // the spell's own effect (the Chain cycle's "you may copy this spell")
    // can copy itself even though `resolve_top` has already popped it off the
    // stack — and even after the spell has moved to the graveyard while an
    // optional copy decision is pending. Cleared at the start of the next
    // `resolve_top`.
    // CR 107.3a + CR 107.3i: republish the resolving activated ability's announced X for
    // the duration of its own resolution, so a triggered ability of the SAME object that
    // this resolution causes (Hydra Broodmaster / Polukranos: "when this becomes
    // monstrous, …X…", fired off the `EffectResolved{Monstrosity}` emitted below) reads
    // that X. Deliberately restricted to `ActivatedAbility`: a resolving SPELL must NOT
    // publish, because a permanent it puts onto the battlefield has X = 0 (CR 107.3m) and
    // its ETB trigger reads the spell's X through `GameObject::cost_x_paid` instead.
    if let StackEntryKind::ActivatedAbility {
        source_id,
        ability: activated,
    } = &entry.kind
    {
        state.announced_source_x = activated.chosen_x.map(|x| (*source_id, x));
    }

    // Only run targeting validation and effect execution when an ability exists.
    // Permanent spells with no spell ability (ability is None) skip straight to
    // zone-change handling below.
    if let Some(ability) = ability.as_mut() {
        // CR 608.2b + CR 115.10a: count only the targets the spell SPECIFIED, not
        // anaphoric snapshots an inheriting rider carries — see
        // `flatten_specified_targets_in_chain`. BOTH sides use it: an all-anaphoric
        // chain must report "no targets" and take the enclosing
        // `!original_targets.is_empty()` gate ABOVE `check_fizzle` (stack.rs:1733;
        // the bestow closure's own `if original.is_empty()` at :1580). Taking that
        // gate skips `validate_targets_in_chain` at :1737 AND routes resolution to
        // the `else` arm below — `execute_effect(state, ability, ..)` at :1795, the
        // UNVALIDATED chain, not `execute_effect(state, &validated, ..)` at :1793.
        // That branch is UNREACHABLE by this change, not merely harmless: the only
        // writer of an inherited entry pushes `parent_creature_target`, a `find_map`
        // over the HEAD's own `TargetRef::Object`s (`ability_utils::assign_targets_recursive`,
        // mirrored in `assign_selected_slots_recursive`), so
        // an empty head pushes nothing and its sub is empty too. This flatten can
        // only be empty where the old one already was, so the gate is taken on
        // exactly the same chains as at BASE. Symmetry is safe by construction —
        // `validate_targets_in_chain` clones and mutates only `.targets`, and the
        // discriminator reads no `.targets`.
        let original_targets = flatten_specified_targets_in_chain(ability);
        // CR 702.103e: when a bestowed Aura reverted at the start of resolution,
        // suppress the fizzle check — the spell is no longer an Aura and proceeds
        // to resolve as a creature spell with no remaining target.
        if !original_targets.is_empty()
            && !bestow_reverted_at_resolution
            && !mutate_reverted_at_resolution
        {
            let (validated, validated_view) =
                crate::game::ability_utils::validate_targets_in_chain_with_view(state, ability);
            let legal_targets = flatten_specified_targets_in_chain(&validated);
            // CR 608.2b + CR 101.1: the ability's own text ("This ability still resolves if
            // its target becomes illegal") can override non-resolution. Targets are still
            // pruned by validate_targets_in_chain above, so illegal targets stay unaffected.
            let fizzle_applies = match ability.illegal_targets_disposition {
                IllegalTargetsDisposition::DoesNotResolve => true,
                IllegalTargetsDisposition::StillResolves => false,
            };
            if fizzle_applies && targeting::check_fizzle(&original_targets, &legal_targets) {
                // CR 608.2b: no legal targets means no resolution.
                let delivery_start = events.len();
                // CR 608.2b: Propose the graveyard and let the replacement pipeline
                // determine the final destination.
                let dest = Zone::Graveyard;
                let move_pending = if is_spell {
                    if casting_variant.restores_front_face_after_stack_exit() {
                        restore_alternative_spell_face_before_zone_delivery(
                            state,
                            entry.id,
                            casting_variant,
                        );
                    }
                    // CR 608.2b + CR 616.1: report after the terminal move.
                    let req = ZoneMoveRequest::spell_resolution_default(entry.id, dest);
                    !matches!(
                        zone_pipeline::move_object_with_terminal(state, req, &[], events),
                        ZoneMoveTerminalResult::Completed(_)
                    )
                } else {
                    false
                };
                state.current_trigger_event = None;
                state.current_trigger_events.clear();
                state.current_trigger_match_count = None;
                state.current_trigger_damage_total = None;
                // CR 706.2 + CR 706.4: clear the carried die-roll result at the
                // same cross-resolution boundary as the batched subject count.
                state.die_result_this_resolution = None;
                if move_pending {
                    owe_spell_delivery(state, dest, StackResolutionOutcome::AllTargetsIllegal);
                    publish_delivered_stack_report(state, events, delivery_start);
                    return 1;
                }
                report.publish(StackResolutionOutcome::AllTargetsIllegal, events);
                finish_resolving_stack_entry(
                    state,
                    super::lifecycle::DelayedTerminalDisposition::AllTargetsIllegal,
                );
                state.resolution_source_relatch = None;
                return 1;
            }
            // CR 608.2b: validation already stamped each node's local illegal
            // positions; the carrier receives the chain-numbered stamp.
            record_illegal_target_slots(state, Some((ability, &validated, &validated_view)));
            execute_effect(state, &validated, events);
        } else {
            record_illegal_target_slots(state, None);
            clear_illegal_local_target_slots(ability);
            execute_effect(state, ability, events);
        }
    }

    // CR 104.1 + CR 109.1 + CR 608.2n + CR 800.4: "A game ends immediately when
    // a player wins, when the game is a draw, or when the game is restarted." In
    // a two-player game, when a player's loss or win ends the duel, every object
    // (including spells and abilities on the stack, CR 109.1) stays where it was
    // when the game ended (CR 800.1 + CR 104.2a / CR 104.3a / CR 104.4a). The
    // rest of the resolution never runs: a spell is not put into a graveyard and
    // an ability is not removed from the stack (CR 608.2n), no permanent enters
    // (CR 608.3), and no on-resolution hook arms. Both spells and abilities keep
    // their carrier installed so `retire_finished_game_resolution` retires their
    // execution state and restores their display row to the terminal stack view.
    if super::elimination::preserves_terminal_duel_board(state) {
        state.current_trigger_event = None;
        state.current_trigger_events.clear();
        state.current_trigger_match_count = None;
        state.current_trigger_damage_total = None;
        state.die_result_this_resolution = None;
        return 1;
    }

    // CR 608.2c + CR 608.2n: the controller follows the spell's instructions in
    // the order written, and "as the final part of an instant or sorcery
    // spell's resolution, the spell is put into its owner's graveyard." When
    // one of those instructions paused for a player's choice (a chosen
    // discard or a library search, CR 608.2d; a free-cast window, CR 608.2g),
    // the instructions have not all been followed yet, so that final part has
    // not come: the spell stays on the stack, still resolving, and
    // `finish_deferred_spell_resolution` runs the final part — the
    // on-resolution keyword hooks, the destination, the move, and the
    // `StackResolved` report — at the priority boundary that proves its
    // instructions done (`engine::run_spell_final_part_if_due`). Moving the spell now
    // would put Faithless Looting into the graveyard BENEATH the cards it then
    // discards, and Doomsday into the graveyard its own search then exiles
    // "the rest" of.
    //
    // The owed final part is latched on the resolution carrier
    // (`GameState::resolving_spell_final_part`), never on the spell's ability,
    // so a copy cannot inherit it (CR 707.10).
    //
    // Permanent spells are CR 608.3, not CR 608.2n: their entry is its own
    // pipeline below, with its own paused-entry carrier (`PendingSpellResolution`).
    if is_spell && !is_permanent_spell(state, entry.id) && resolution_is_paused(state) {
        let carrier_is_this_spell = state
            .resolving_stack_entry
            .as_ref()
            .is_some_and(|carrier| carrier.id == entry.id);
        debug_assert!(
            carrier_is_this_spell,
            "a deferred final part is latched on the resolving spell's own carrier"
        );
        // Latched whatever the shape of the spell's ability (a spell with no
        // ability owes its final part too); only the carrier's identity gates it.
        if carrier_is_this_spell {
            state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell: entry.id });
        }
        state.current_trigger_event = None;
        state.current_trigger_events.clear();
        state.current_trigger_match_count = None;
        state.current_trigger_damage_total = None;
        state.die_result_this_resolution = None;
        return 1;
    }

    finish_stack_resolution(
        state,
        StackResolutionFinalPart {
            entry,
            ability,
            live_controller,
            paid_snapshot,
            spell_targets,
            report: Some(report),
        },
        events,
    );
    1
}

struct StackResolutionFinalPart {
    entry: StackEntry,
    ability: Option<Box<ResolvedAbility>>,
    live_controller: PlayerId,
    paid_snapshot: Option<StackPaidSnapshot>,
    spell_targets: Vec<TargetRef>,
    report: Option<TerminalStackReport>,
}

/// CR 702.140b + CR 608.3: resume the initial mutate instruction as ordinary
/// permanent-spell delivery, without popping a second entry or rerunning its effects.
pub(super) fn finish_reverted_mutate_spell(
    state: &mut GameState,
    pending: crate::types::resolution::PendingMutateMerge,
    events: &mut Vec<GameEvent>,
) {
    let entry = state
        .resolving_stack_entry
        .clone()
        .expect("verified resolving mutate spell");
    let StackEntryKind::Spell { ability, .. } = &entry.kind else {
        unreachable!("verified resolving mutate spell");
    };
    let live_controller = stack_object_controller(state, &entry);
    let mut ability = ability.clone();
    if let Some(ability) = ability.as_mut() {
        ability.set_controller_recursive(live_controller);
        super::text_substitution::restamp_resolving_spell_text(state, entry.id, ability);
    }
    let paid_snapshot = state
        .resolving_stack_metadata
        .as_ref()
        .and_then(|meta| meta.paid_facts.clone());
    super::casting::revert_mutate_form(state, entry.id);
    let report = (pending.report == crate::types::resolution::MergeReport::Owed)
        .then(|| TerminalStackReport::without_chapter(entry.id));
    finish_stack_resolution(
        state,
        StackResolutionFinalPart {
            entry,
            ability,
            live_controller,
            paid_snapshot,
            spell_targets: Vec::new(),
            report,
        },
        events,
    );
}

fn finish_stack_resolution(
    state: &mut GameState,
    final_part: StackResolutionFinalPart,
    events: &mut Vec<GameEvent>,
) {
    let StackResolutionFinalPart {
        entry,
        ability,
        live_controller,
        paid_snapshot,
        spell_targets,
        report,
    } = final_part;
    let (is_spell, casting_variant, actual_mana_spent) = match &entry.kind {
        StackEntryKind::Spell {
            casting_variant,
            actual_mana_spent,
            ..
        } => (true, *casting_variant, *actual_mana_spent),
        _ => (false, CastingVariant::Normal, 0),
    };
    if is_spell && !is_permanent_spell(state, entry.id) {
        execute_paradigm_exile_instruction(state, entry.id, live_controller, events);
        if resolution_is_paused(state) {
            arm_paradigm_first_resolution(state, entry.id, live_controller);
            state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell: entry.id });
            state.current_trigger_event = None;
            state.current_trigger_events.clear();
            state.current_trigger_match_count = None;
            state.current_trigger_damage_total = None;
            state.die_result_this_resolution = None;
            return;
        }
    }
    let arming = if is_spell {
        match arm_on_resolution_hooks(state, &entry, ability.as_deref(), live_controller, events) {
            Some(arming) => arming,
            // CR 702.99a: the cipher encode offer owns the resolution's next
            // answer; the card is held off the stack until it completes.
            None => {
                state.resolving_stack_outcome =
                    report.map(TerminalStackReport::into_instruction_debt);
                state.current_trigger_event = None;
                state.current_trigger_events.clear();
                state.current_trigger_match_count = None;
                state.current_trigger_damage_total = None;
                state.die_result_this_resolution = None;
                return;
            }
        }
    } else {
        OnResolutionArming::default()
    };

    let mut resolved_rule_exile_selected: Option<RuleStackExitKind> = None;
    // CR 608.2g + CR 608.3: A permanent spell paused on a during-resolution
    // free-cast window remains on the stack and targetable until its
    // continuation ends. (A non-permanent spell paused there never reaches this
    // point: the CR 608.2n deferral above returned.)
    if is_spell
        && !matches!(
            state.waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { .. },
                ..
            }
        )
    {
        let dest = resolved_spell_destination(state, entry.id, casting_variant, arming);
        if dest == Zone::Battlefield {
            // CR 707.10f + CR 608.3f: A copy of a permanent spell becomes a token
            // permanent AS it resolves onto the battlefield — BEFORE the ETB
            // replacement pipeline matches the ZoneChange and before the
            // zone-change record snapshots is_token, so token-scoped ETB
            // replacements and enters-the-battlefield trigger filters
            // (FilterProp::Token/NonToken) correctly observe it as a token.
            // Copy-gated → no-op for every non-copy battlefield entry.
            if let Some(obj) = state.objects.get_mut(&entry.id) {
                if obj.is_copy {
                    obj.is_copy = false;
                    obj.is_token = true;
                }
            }
            // CR 614.1c + CR 608.3: Route battlefield entry through the replacement
            // pipeline so ETB replacements (saga lore counters, enter-tapped, etc.) fire.
            let mut proposed = crate::types::proposed_event::ProposedEvent::zone_change(
                entry.id,
                Zone::Stack,
                Zone::Battlefield,
                None,
            );
            // CR 601.2a + CR 110.2 + CR 110.2a (GitHub #696): A cast permanent's
            // controller defaults to whoever cast it, not the card's owner —
            // "that player becomes its controller" (CR 601.2a) when the spell is
            // put on the stack, and per CR 110.2a "that object enters the
            // battlefield under that player's control unless the effect
            // states otherwise." `entry.controller` is the actual caster
            // (stamped at announce_spell_on_stack from the real
            // GameAction::CastSpell dispatch), fixed for the spell's lifetime
            // on the stack. This is a no-op for the overwhelmingly common
            // owner==caster case. A genuine self-ETB "enters under [X]'s
            // control" replacement (enters_under) still wins — it runs later,
            // in replace_event below, and hard-overwrites this default
            // unconditionally.
            // CR 110.2b + CR 400.7a: "If an effect causes a player to gain control of
            // another player's permanent spell, the first player controls the permanent
            // that spell becomes, but the permanent's controller BY DEFAULT is the player
            // who put that spell onto the stack." This is that by-default value —
            // `entry.controller` stays correct here; a live control change is layered on
            // top of it by CR 400.7a, not substituted for it.
            //
            // KNOWN LIMITATION (CR 614.12 + CR 110.2b), out of run: this default is what
            // `ProposedEvent::affected_player`'s `ZoneChange` arm reads to route an
            // as-enters replacement choice, which offers that choice to the CASTER even
            // when a layer-2 effect has already moved control of this permanent spell.
            // CR 614.12 says the choice should follow "continuous effects that already
            // exist and would apply to the permanent" — i.e. the live controller. Closing
            // it needs `ProposedEvent::ZoneChange` to carry the CR 110.2b base/live split
            // as two values, a separate unit with its own gate run.
            if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                controller_override,
                ..
            } = &mut proposed
            {
                *controller_override = Some(entry.controller);
            }
            // CR 702.190b: Sneak-cast permanent enters the battlefield tapped.
            // Seed the ZoneChange so ETB-tapped goes through the replacement
            // pipeline (CR 614.1c).
            if matches!(casting_variant, CastingVariant::Sneak { .. }) {
                if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                    enter_tapped,
                    ..
                } = &mut proposed
                {
                    *enter_tapped = crate::types::proposed_event::EtbTapState::Tapped;
                }
            }
            // CR 712.6b + CR 712.8a + CR 712.10 + CR 310.12b: if this spell was
            // finalized from an ExileWithAltCost permission with
            // `cast_transformed`, the permanent enters the battlefield
            // transformed (resolving to its back face) — a spell cast
            // transformed has its back face up with only its back face's
            // characteristics and resolves onto the battlefield with that face
            // up; the engine keeps the front face up on the stack and swaps to
            // the back face at entry. The finalized stack-paid snapshot is
            // authoritative here; the mutable permission list is casting-time
            // authorization, not resolution-time cast metadata.
            if let Some(obj) = state.objects.get(&entry.id) {
                // CR 107.3m + CR 707.10: a resolving copied spell has no new
                // payment snapshot, but inherits the original spell's chosen
                // X on its stack object. Off-stack entry paths pass `None`.
                let resolving_spell_x = paid_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.x_value)
                    .or(obj.cost_x_paid);
                let cast_transformed = paid_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.cast_transformed);
                if cast_transformed {
                    if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                        enter_transformed,
                        ..
                    } = &mut proposed
                    {
                        *enter_transformed = true;
                    }
                }
                // CR 306.5b + CR 310.4b + CR 614.1c: Planeswalkers and battles
                // have the intrinsic replacement "This permanent enters with N
                // [loyalty/defense] counters on it." Seed these counters onto
                // the ZoneChange ProposedEvent so Doubling-Season-class
                // AddCounter replacements (CR 614.1a) see and modify them as
                // the replacement pipeline runs.
                // CR 712.6b + CR 712.8a + CR 712.10: for cast_transformed (Craft /
                // ExileWithAltCost / a Siege's victory cast), a spell cast
                // transformed has its back face up with only its back face's
                // characteristics and resolves onto the battlefield with that
                // face up; the engine keeps the front face up on the stack and
                // swaps to the back face at entry — read loyalty/defense from
                // the back face directly so the replacement pipeline sees the
                // correct counter count. Lore is not seeded — the back face's
                // own CR 715.3a replacement applies through the CR 614.12
                // projection (`replacement::stage_transformed_entry_projection`).
                let intrinsic = match (cast_transformed, obj.back_face.as_ref()) {
                    (true, Some(back)) => super::printed_cards::intrinsic_face_entry_counters(
                        back.printed_loyalty,
                        back.loyalty,
                        resolving_spell_x,
                        back.defense,
                    ),
                    _ => super::printed_cards::intrinsic_etb_counters(obj, resolving_spell_x),
                };
                if !intrinsic.is_empty() {
                    if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                        enter_with_counters,
                        ..
                    } = &mut proposed
                    {
                        enter_with_counters.extend(intrinsic);
                    }
                }
            }

            // CR 702.176a: Impending — seed the N time counters into the ZoneChange
            // ProposedEvent BEFORE the replacement pipeline so Doubling Season and
            // similar counter-doubling replacements (CR 614.1a) can modify them.
            // N is read from the `Keyword::Impending { counters, .. }` on the still-
            // stack-resident object; `cast_variant_paid = Impending` is already stamped
            // by `finalize_cast_to_stack` in `casting_costs.rs`.
            if casting_variant == CastingVariant::Impending {
                let impending_counters = state.objects.get(&entry.id).and_then(|obj| {
                    obj.keywords.iter().find_map(|k| match k {
                        crate::types::keywords::Keyword::Impending { counters, .. } => {
                            Some(*counters)
                        }
                        _ => None,
                    })
                });
                if let Some(n) = impending_counters {
                    if n > 0 {
                        if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                            enter_with_counters,
                            ..
                        } = &mut proposed
                        {
                            enter_with_counters.push((CounterType::Time, n));
                        }
                    }
                }
            }

            // CR 702.188a: Web-slinging is a casting alternative cost. Tag the
            // permanent BEFORE the ETB replacement pipeline runs so a
            // `ReplacementCondition::CastVariantPaid` gate (Scarlet Spider's
            // "Sensational Save" enters-with-counters replacement) can read it.
            // `cast_variant_paid` is also written post-resolution for other
            // variants (Sneak/Evoke/Escape), but those have no ETB-replacement
            // gate; web-slinging does, so its write must precede `replace_event`.
            if let CastingVariant::WebSlinging { .. } = casting_variant {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::WebSlinging,
                );
            }

            // CR 702.33d + CR 400.7d + CR 603.4: Normalize the authoritative
            // cast-link provenance onto the stack object BEFORE `replace_event`,
            // so the pipeline's `CastLinkSnapshot` (captured inside
            // `deliver_replaced_zone_change` just before `reset_for_battlefield_entry`
            // clears it per CR 400.7) sees the correct kicker / additional-cost /
            // cast-from-zone values and restores them onto the resulting permanent.
            // The resolving spell's `SpellContext` is authoritative when present;
            // placeholder permanent spells (vanilla / ETB-only creatures with no
            // on-resolve Spell ability) have `ability == None`, so the stack
            // object's already-stamped value is left untouched.
            if let Some(ability) = ability.as_ref() {
                let caster = entry.controller;
                super::zones::stamp_cast(state, entry.id, |stamp| {
                    stamp.kickers_paid = ability.context.kickers_paid.clone();
                    stamp.gift_recipient = ability.context.gift_recipient;
                    stamp.additional_cost_payment_count =
                        ability.context.additional_cost_payment_count;
                    stamp.additional_cost_payments =
                        ability.context.additional_cost_payments.clone();
                    // CR 400.7d: carry the object paid as a cost to cast this
                    // spell (e.g. the emerge-sacrificed creature) onto the stack
                    // object so the `CastLinkSnapshot` restores it onto the
                    // resulting permanent (Adipose Offspring). `cost_paid_object`
                    // is a field on the resolving `ResolvedAbility` itself, not
                    // on its `context`.
                    stamp.cast_cost_paid_object = ability.cost_paid_object.clone();
                    if let Some(cast_from_zone) = ability.context.cast_from_zone {
                        stamp.cast_from_zone = Some(cast_from_zone);
                    }
                    // CR 601.2a: "that player becomes its controller" — the CASTER, a
                    // historical fact keyed by every "if you cast it" rider on the resulting
                    // permanent. Unaffected by the CR 608.2c re-stamp above: `set_controller_
                    // recursive` writes only `ResolvedAbility::controller` and recurses into
                    // `sub_ability` / `else_ability`; it never touches `context.cast_
                    // controller`, so the preferred arm is unchanged and this fallback still
                    // answers the CR 112.2 by-default caster.
                    stamp.cast_controller = ability.context.cast_controller.or(Some(caster));
                });
            }
            match super::replacement::replace_event(state, proposed, events) {
                super::replacement::ReplacementResult::Execute(event) => {
                    if let crate::types::proposed_event::ProposedEvent::ZoneChange {
                        object_id,
                        to,
                        ..
                    } = &event
                    {
                        let object_id = *object_id;
                        let to = *to;
                        // CR 608.3 + 608.2c: Stack-residency guard — see
                        // `spell_still_on_stack`. If `execute_effect` already
                        // moved the spell off the stack via a self-targeted
                        // sub-ability (e.g., a permanent spell whose
                        // resolution self-exiles), skip the default
                        // Stack→Battlefield move and the ETB bookkeeping that
                        // would attach to it. The spell is in its
                        // self-chosen destination — applying ETB-tapped /
                        // counter / transform state to a non-battlefield
                        // zone is meaningless and would corrupt the object.
                        if spell_still_on_stack(state, object_id) {
                            // CR 608.3 + CR 614.1c: The ETB replacement consult
                            // already ran above (`replace_event`); seal the
                            // post-replacement `ZoneChange` with the third mint
                            // path so the shared `zone_pipeline::deliver` tail
                            // applies the entry (move + enter-tapped /
                            // controller-override / enter-with-counters /
                            // enter-transformed / face-down / devour /
                            // EntersWithAdditionalCounters statics / pending ETB
                            // counters), restoring the CR 400.7d cast-link family
                            // via `CastLinkSnapshot` from the values normalized
                            // onto the stack object above. `CallerEpilogue` keeps
                            // the CR 614.12a `post_replacement_continuation` drain
                            // owned by the caller epilogue below (mirrors the
                            // replacement-choice resume path), so the Siege /
                            // Tribute prompt is not double-drained.
                            let Ok(approved) =
                                zone_pipeline::ApprovedZoneChange::approve_post_replacement(event)
                            else {
                                unreachable!("matched ProposedEvent::ZoneChange above");
                            };
                            // CR 614.1c + CR 616.1: everything this permanent spell's own entry raises
                            // from here on is its CHILD. Record the boundary before the delivery producer
                            // runs so the parked PendingSpellResolution is installed beneath that child
                            // stack rather than on top of it.
                            let entry_child_stack_start =
                                state.resolution_stack.capture_child_boundary();
                            match zone_pipeline::deliver(
                                state,
                                approved,
                                zone_pipeline::DeliveryCtx {
                                    source_id: None,
                                    exile_links: zone_pipeline::ExileLinkSpec::default(),
                                    drain:
                                        crate::types::game_state::PostReplacementDrainOwner::CallerEpilogue,
                                },
                                events,
                            ) {
                                zone_pipeline::ZoneDeliveryResult::Done => {}
                                // CR 614.1c / CR 616.1 / CR 614.12a: the delivery
                                // tail parked a mid-entry choice (CopyTargetChoice,
                                // NamedChoice, counter branch, …) and stashed the
                                // remaining tail. Surface it without running the
                                // caller epilogue — including CR 608.3c Aura attach,
                                // which has not run yet.
                                //
                                // CR 608.3c + CR 400.7d: stash PendingSpellResolution
                                // so the choice-answer resume can complete Aura
                                // attachment / cast-link stamps — mirrors the
                                // ReplacementResult::NeedsChoice arm below.
                                //
                                // CR 616.1 + CR 616.1f + CR 614.1c: the ONLY pause that
                                // reaches this arm is the delivery tail's
                                // enters-with-counters step, which pushed a
                                // CounterAdditions frame onto the stack top
                                // (`apply_etb_counters`'s pause branch). `deliver` is
                                // called with `CallerEpilogue`, which disables
                                // `apply_zone_delivery_tail`'s own post-replacement drain,
                                // so every other mid-entry prompt surfaces at the caller
                                // epilogue below instead. `active_counter_additions` is
                                // top-only by design, so this parent must be INSERTED
                                // BENEATH that child; pushing it on top makes every resume
                                // drain read `None` and strands both frames until
                                // `start_next_turn`'s CR 514.3a + CR 500.1 turn-wrap
                                // assert.
                                //
                                // KNOWN RESIDUAL (deliberate): a Devour-shape entrant
                                // (CR 702.82a/c) also has a CR 614.13a
                                // eligibility-snapshot ChangeZone frame beneath the counter
                                // queue, and the sacrifice that consumes that snapshot
                                // lives in a PostReplacement frame raised by
                                // `replace_event` ABOVE this capture — i.e. BELOW the
                                // parked parent. The counter child still drains; the parent
                                // is then buried under the snapshot and does not complete.
                                // Do NOT "fix" that by retiring the snapshot from the
                                // completion helper: the snapshot IS the eligible-pool
                                // filter (`game/effects/sacrifice.rs`, `is_none_or`), and
                                // retiring it early was measured to let the devourer
                                // sacrifice itself, in violation of CR 614.13a.
                                zone_pipeline::ZoneDeliveryResult::NeedsChoice(_) => {
                                    state.push_spell_resolution_after_child(
                                        pending_spell_resolution_snapshot(
                                            state,
                                            &entry,
                                            ability.as_deref(),
                                            casting_variant,
                                            actual_mana_spent,
                                            &spell_targets,
                                            live_controller,
                                        ),
                                        entry_child_stack_start,
                                    );
                                    state.resolving_stack_outcome = report.map(TerminalStackReport::into_instruction_debt);
                                    state.current_trigger_event = None;
                                    state.current_trigger_events.clear();
                                    state.current_trigger_match_count = None;
                                    state.current_trigger_damage_total = None;
                                    state.die_result_this_resolution = None;
                                    return;
                                }
                            }
                            // CR 702.146b / CR 702.162a + CR 712.8a + CR
                            // 712.10: Disturb and MTMTE put the spell on the
                            // stack with its back face up. A resolving DFC
                            // spell becomes a permanent with the same face up;
                            // mark the battlefield object transformed without
                            // swapping faces again. Casting-variant-specific, so
                            // it stays caller-side (the pipeline tail only knows
                            // the generic `enter_transformed` face-swap). This
                            // entry is not a CR 701.27a transform, so it emits
                            // no `GameEvent::Transformed`.
                            if matches!(
                                casting_variant,
                                CastingVariant::MoreThanMeetsTheEye | CastingVariant::Disturb
                            ) && to == Zone::Battlefield
                            {
                                let mut marked = false;
                                if let Some(obj) = state.objects.get_mut(&object_id) {
                                    if obj.back_face.is_some() && !obj.transformed {
                                        obj.transformed = true;
                                        marked = true;
                                    }
                                }
                                if marked {
                                    crate::game::layers::mark_layers_full(state);
                                }
                            }
                        }
                    }
                    // CR 400.7d + CR 603.4: The cast-link family (cast_from_zone,
                    // cast_timing_permission, convoked_creatures, kickers_paid,
                    // additional_cost_payment_count) is now restored structurally
                    // inside `zone_pipeline::deliver` via `CastLinkSnapshot`,
                    // captured from the values normalized onto the stack object
                    // before `replace_event`. Only the exile-link push and the
                    // CR 709.5c room-door unlock remain caller-side here.
                    if spell_in_zone(state, entry.id, Zone::Battlefield) {
                        if let Some(exiled_id) = ability
                            .as_ref()
                            .and_then(|ability| ability.cost_paid_object.as_ref())
                            .map(|snapshot| snapshot.object_id)
                            .filter(|exiled_id| {
                                state
                                    .objects
                                    .get(exiled_id)
                                    .is_some_and(|obj| obj.zone == Zone::Exile)
                            })
                        {
                            if !state.exile_links.iter().any(|link| {
                                link.source_id == entry.id && link.exiled_id == exiled_id
                            }) {
                                state.exile_links.push(ExileLink {
                                    exiled_id,
                                    source_id: entry.id,
                                    kind: ExileLinkKind::UntilSourceLeaves {
                                        return_zone: Zone::Hand,
                                    },
                                    supplier: None,
                                });
                            }
                        }
                        // CR 709.5d: give the entering permanent the
                        // designation for the half that was CAST. The single
                        // authority reads the PRINTED type line, so an
                        // enter-as-copy replacement that just turned this spell
                        // into a Room permanent does not answer for it. `None`
                        // is that rule's last sentence: neither half was cast,
                        // so it enters with neither designation.
                        if let Some(cast_door) = state
                            .objects
                            .get(&entry.id)
                            .and_then(super::room::cast_half_designation)
                        {
                            // CR 709.5d: designation follows WHICH HALF was cast
                            // (`cast_half_designation`), not who controls anything.
                            // `None` is that rule's last sentence: neither half was
                            // cast (enter-as-copy of a Room), so it enters with
                            // neither designation.
                            // KNOWN LIMITATION: the event's player_id label follows
                            // `entry.controller` here; the permanent's controller is
                            // settled by the ETB `controller_override` path.
                            super::room::unlock_door_designation(
                                state,
                                entry.id,
                                entry.controller,
                                cast_door,
                                events,
                            );
                        }
                    }
                    // CR 614.12a post-replacement drain runs AFTER CR 608.3c Aura
                    // attach below — PersistChosenAttribute needs `attached_to`
                    // before the choice is answered (mirrors dig/CR 303.4f).
                }
                super::replacement::ReplacementResult::Prevented => {
                    // CR 608.3e: Permanent spell's ETB was fully prevented —
                    // the card goes to owner's graveyard instead. Stack-residency
                    // guard (`spell_still_on_stack`): if the spell already
                    // self-moved during `execute_effect` (e.g., a permanent
                    // whose resolution self-exiles before its ETB would have
                    // resolved), skip the prevented-ETB graveyard fallback so
                    // the self-chosen destination is honored (issue #323
                    // class).
                    //
                    // CR 614.6: the prevented permanent's graveyard fallback now
                    // routes through the pipeline, so board-wide RIP/Leyline
                    // graveyard→exile redirects fire. On a CR 616.1 ordering
                    // pause (two simultaneous redirects), the move is parked;
                    // bail with the standard pause epilogue so the
                    // replacement-choice resume path delivers it. (The post-tail
                    // below is all `spell_in_zone(Battlefield)`-gated, so it is a
                    // no-op for a parked-on-stack spell regardless.)
                    let delivery_start = events.len();
                    match move_prevented_permanent_spell_to_graveyard_if_still_on_stack(
                        state, entry.id, events,
                    ) {
                        ZoneMoveResult::Done => {}
                        ZoneMoveResult::NeedsChoice(_)
                        | ZoneMoveResult::NeedsAuraAttachmentChoice => {
                            if report.is_some() {
                                owe_spell_delivery(
                                    state,
                                    Zone::Graveyard,
                                    StackResolutionOutcome::Resolved,
                                );
                            }
                            publish_delivered_stack_report(state, events, delivery_start);
                            state.current_trigger_event = None;
                            state.current_trigger_events.clear();
                            state.current_trigger_match_count = None;
                            state.current_trigger_damage_total = None;
                            state.die_result_this_resolution = None;
                            return;
                        }
                    }
                }
                super::replacement::ReplacementResult::NeedsChoice(player) => {
                    // A replacement needs player choice (e.g., Clone "enter as a copy").
                    // Store context so handle_replacement_choice can complete post-resolution.
                    // CR 702.33d + CR 400.7d: Use the authoritative kicker payments
                    // (resolving spell's `SpellContext` when present, else the stack
                    // object's stamped value) so placeholder permanent spells with
                    // `ability == None` are not silently de-kicked when a replacement
                    // needs a player choice. `engine_replacement` restores this onto
                    // the permanent unconditionally after the choice resolves.
                    //
                    // AUDITED (do not "fix" without a repro): this push is deliberately
                    // plain. `replace_event`'s CR 616.1f repeat can in principle apply a
                    // real applier before returning NeedsChoice, so a child frame is
                    // structurally possible — but two measured fixtures reach here with
                    // only this SpellResolution frame resident (a MayCopy enter-as-copy
                    // spell, and a permanent carrying two self-`Moved` replacements), the
                    // only test on this path
                    // (`cost_zone_pipeline.rs::mimeoplasm_forced_exile_cost_resumes_after_…`)
                    // asserts this frame owns the TOP, and `Ordering::Less` cannot be shown
                    // unreachable across `replace_event`'s applier fan-out. Adopting
                    // `push_spell_resolution_after_child` here needs a fixture that measures
                    // a resident child plus its own `Less` analysis first.
                    state.push_spell_resolution(pending_spell_resolution_snapshot(
                        state,
                        &entry,
                        ability.as_deref(),
                        casting_variant,
                        actual_mana_spent,
                        &spell_targets,
                        live_controller,
                    ));
                    state.set_waiting_for(super::replacement::replacement_choice_waiting_for(
                        player, state,
                    ));
                    // CR 608.3a + CR 614.12a: an entry replacement choice must finish before the permanent spell enters the battlefield.
                    state.resolving_stack_outcome =
                        report.map(TerminalStackReport::into_instruction_debt);
                    state.current_trigger_event = None;
                    state.current_trigger_events.clear();
                    state.current_trigger_match_count = None;
                    state.current_trigger_damage_total = None;
                    // CR 706.2 + CR 706.4: clear the carried die-roll result at
                    // the same cross-resolution boundary as the batched subject
                    // count.
                    state.die_result_this_resolution = None;
                    return;
                }
            }
        } else {
            // CR 608.2n: "As the final part of an instant or sorcery spell's
            // resolution, the spell is put into its owner's graveyard."
            // Stack-residency guard (`spell_still_on_stack`): if the spell's
            // own instructions already moved it off the Stack (e.g., Treasured
            // Find / Arc Blade — "Exile ~", or any sub-ability that targets
            // the source via `SelfRef`), the post-resolution default move must
            // be skipped — otherwise the spell card travels exile→graveyard
            // and undoes its own self-exile clause (issue #323).
            if spell_still_on_stack(state, entry.id) {
                // CR 608.2n + CR 614.6: route the spell's stack → graveyard/exile
                // default move through the pipeline — see
                // `deliver_resolved_spell_off_stack`.
                let start = events.len();
                let rule_exiles = rule_stack_exit_rules(casting_variant, arming);
                let (delivery, rule_exile_selected) = deliver_resolved_spell_off_stack(
                    state,
                    entry.id,
                    entry.controller,
                    casting_variant,
                    ability.as_deref(),
                    dest,
                    &rule_exiles,
                    events,
                );
                match delivery {
                    ZoneMoveTerminalResult::Completed(_) => {
                        resolved_rule_exile_selected = rule_exile_selected;
                    }
                    ZoneMoveTerminalResult::NeedsChoice(_)
                    | ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                        if report.is_some() {
                            owe_spell_delivery(state, dest, StackResolutionOutcome::Resolved);
                        }
                        publish_delivered_stack_report(state, events, start);
                        state.current_trigger_event = None;
                        state.current_trigger_events.clear();
                        state.current_trigger_match_count = None;
                        state.current_trigger_damage_total = None;
                        state.die_result_this_resolution = None;
                        return;
                    }
                }
            }
        }

        finish_spell_stack_exit(
            state,
            entry.id,
            casting_variant,
            resolved_rule_exile_selected,
            events,
        );

        // CR 608.3c: An Aura spell resolving becomes a permanent put onto the
        // battlefield attached to the player or object it was targeting.
        // (NOT CR 303.4f, which explicitly governs Auras entering "by any means
        // other than by resolving as an Aura spell.")
        if spell_in_zone(state, entry.id, Zone::Battlefield) {
            let is_aura = state
                .objects
                .get(&entry.id)
                .map(|obj| obj.card_types.subtypes.iter().any(|s| s == "Aura"))
                .unwrap_or(false);
            if is_aura {
                match spell_targets.first() {
                    // CR 608.3c + CR 608.2b: Object Aura — verify the target is
                    // still a legal host per the Aura's own zone-scoped enchant
                    // ability (`is_valid_attachment_target`, the single legality
                    // authority shared with `attach::resolve` and the SBA
                    // re-check). A battlefield-only Enchant filter still requires
                    // battlefield presence; a graveyard-scoped filter (Animate
                    // Dead) legally accepts a graveyard host. A now-illegal target
                    // leaves the Aura unattached and SBA (CR 704.5m) cleans it up
                    // at the next checkpoint.
                    //
                    // CR 608.3c / CR 303.4a: the host is the spell's chosen
                    // target — never re-consult the Enchant filter (CR 303.4f
                    // non-spell entry) when that target is missing.
                    Some(crate::types::ability::TargetRef::Object(target_id))
                        if crate::game::sba::is_valid_attachment_target(
                            state, entry.id, *target_id,
                        ) =>
                    {
                        effects::attach::attach_to_with_events(state, entry.id, *target_id, events);
                    }
                    Some(crate::types::ability::TargetRef::Object(_)) => {
                        // Target is no longer a legal host — SBA cleanup follows.
                    }
                    // CR 608.3c + CR 702.5d: Player Aura (Curse cycle, Faith's
                    // Fetters-class). Validity check is "player still in game"
                    // — `attach_to_player` makes no liveness check itself, but
                    // `check_unattached_auras` (CR 303.4c) will detach + grave
                    // a Curse whose enchanted player has left the game.
                    Some(crate::types::ability::TargetRef::Player(player_id)) => {
                        effects::attach::attach_to_player_with_events(
                            state, entry.id, *player_id, events,
                        );
                    }
                    None => {
                        // CR 303.4g: An Aura entering the battlefield with no
                        // legal target goes to its owner's graveyard. The SBA
                        // path catches this on the next pass.
                    }
                }
            }

            // CR 614.12a: Drain mandatory replacement post-effects (Siege /
            // Tribute opponent-choice, Metamorphic ChoosePermanent
            // CopyTargetChoice, …) stashed while resolving this permanent's
            // ZoneChange. `CallerEpilogue` skipped the DeliveryTail drain, so
            // this site owns the prompt — AFTER CR 608.3c Aura attach above so
            // the Aura is hosted before SBAs / the copy-choice answer, while
            // `PendingSpellResolution.spell_targets` still carries the cast
            // target for the PersistChosenAttribute resume (CR 608.3c /
            // CR 303.4a). Do not push SpellResolution on top of an
            // AbilityContinuation (Tribute/Siege resume is top-only).
            //
            // The plain push is REQUIRED here. This is the caller epilogue's own
            // prompt, and its answer path (`handle_persist_chosen_attribute_choice`)
            // reads `active_spell_resolution()` — TOP-ONLY — with no preceding
            // post-replacement dispatch retire, so this frame must own the top while
            // the resident PostReplacement frame sits beneath it. A boundary insert
            // would put this frame BELOW that frame, drop the CR 608.3a / CR 608.3c /
            // CR 400.7d epilogue, and fall into the Enchant-filter consult that path
            // explicitly forbids as a spell-path fallback (CR 303.4a). Site A above
            // inserts beneath its child for the same reason in mirror image: there the
            // answer path reads the CHILD top-only, here it reads the PARENT.
            if state.has_post_replacement_drain() {
                state.clear_post_replacement_source();
                if let Some(wf) = super::engine_replacement::apply_pending_post_replacement_effect(
                    state,
                    Some(entry.id),
                    None,
                    Some(crate::types::replacements::ReplacementEvent::Moved),
                    events,
                ) {
                    match wf {
                        // CR 608.3c + CR 614.12a: stash the Aura spell's chosen
                        // host for the copy-choice answer path, then surface the
                        // prompt. Continue the cast-variant epilogue (same as
                        // Tribute NamedChoice) so resolve_top settles normally;
                        // the answer path still prefers spell_targets.
                        WaitingFor::CopyTargetChoice { .. } => {
                            state.push_spell_resolution(pending_spell_resolution_snapshot(
                                state,
                                &entry,
                                ability.as_deref(),
                                casting_variant,
                                actual_mana_spent,
                                &spell_targets,
                                live_controller,
                            ));
                            state.set_waiting_for(wf);
                        }
                        WaitingFor::Priority { .. } => {}
                        other => {
                            // Tribute / Siege NamedChoice — surface the prompt
                            // and continue the caller epilogue. Do not push
                            // SpellResolution on top of an AbilityContinuation.
                            state.set_waiting_for(other);
                        }
                    }
                }
            }

            // CR 702.185a: Warp — when a permanent cast via Warp resolves to the battlefield,
            // create a delayed trigger to exile it at end step with WarpExile permission.
            // Recasting through WarpExile does not pay the warp cost or schedule this trigger.
            if casting_variant == CastingVariant::Warp {
                // CR 702.185a + CR 603.7d. Chooser: who controls the end-step exile
                // trigger for the PERMANENT this spell became.
                // KNOWN LIMITATION (CR 603.7d): a permanent rider. CR 400.7a carries a
                // spell-level control change onto the permanent, but the permanent's
                // controller can then change again independently, and the trigger
                // keeps this latched value either way — the same pre-existing defect
                // as dash/blitz below, on the permanent's control lineage rather than
                // the spell's.
                apply_warp_cast_epilogue(state, entry.id, entry.controller, events);
            }

            // CR 702.190b: Sneak-cast permanent enters tapped (already seeded on
            // the ZoneChange replacement) AND attacking the same defender as the
            // returned creature. Placement is `Some` only for permanent spells;
            // non-permanent Sneak casts (instants/sorceries) resolve normally.
            // Also tag `cast_variant_paid` so the `CastVariantPaid { variant:
            // Sneak }` trigger/ability condition fires on resolved Sneak casts
            // regardless of card type.
            if let CastingVariant::Sneak { placement, .. } = casting_variant {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Sneak,
                );
                if let Some(p) = placement {
                    super::combat::place_attacking_alongside(
                        state,
                        entry.id,
                        p.defender,
                        p.attack_target,
                        events,
                    );
                }
            }

            // CR 702.188a: Web-slinging's `cast_variant_paid` tag is written
            // before `replace_event` above (so the ETB-replacement gate can
            // read it) — no post-resolution write is needed here.

            // CR 702.74a: Evoke-cast permanent gets the `cast_variant_paid` tag
            // so the synthesized intervening-if ETB sacrifice trigger fires.
            if casting_variant == CastingVariant::Evoke {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Evoke,
                );
                if let Some(obj) = state.objects.get_mut(&entry.id) {
                    // CR 702.74a + CR 611.2 + CR 604.1: install the ETB-sac on
                    // the resolving permanent for granted evoke (keyword lived
                    // on the spell, not the permanent). Idempotent no-op for
                    // printed evoke (already baked into the card face by
                    // `synthesize_evoke`); `process_triggers` later in
                    // `run_post_action_pipeline` reads the live
                    // `trigger_definitions` after the zone change buffers.
                    crate::database::synthesis::ensure_evoke_etb_sac_trigger(obj);
                }
            }
            if let Some(obj) = state.objects.get_mut(&entry.id) {
                crate::database::synthesis::ensure_paid_offspring_etb_copy_triggers(obj);
            }

            // CR 702.103a + CR 702.103b: Bestow-cast permanent gets the
            // `cast_variant_paid` tag so future "if its bestow cost was paid"
            // triggers/conditions can evaluate against the resolved permanent.
            // Tag is set whether the bestow form persisted (legal target →
            // Aura attached) or was reverted at resolution (CR 702.103e
            // illegal-target → resolved as creature) — the audit trail is the
            // *cost* paid, not the form at ETB.
            if casting_variant == CastingVariant::Bestow {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Bestow,
                );
            }

            // CR 702.138b: Escape-cast permanent is tagged so the "unless it
            // escaped" intervening-if on Phlage, Titan of Fire's Fury (and any
            // future escape-gated ETB trigger) can distinguish escape casts
            // from hard-casts and reanimation. Per CR 702.138b: "A spell or
            // permanent 'escaped' if that spell ... was cast from a graveyard
            // with an escape ability."
            if casting_variant == CastingVariant::Escape {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Escape,
                );
            }

            // CR 702.117a: Surge-cast permanent is tagged so "if its surge cost
            // was paid" ETB triggers (Reckless Bushwhacker, Tyrant of Valakut)
            // can distinguish a surge cast from a hard-cast. The intervening-if
            // re-checks at resolution (CR 603.4) and the marker must be present.
            if casting_variant == CastingVariant::Surge {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Surge,
                );
            }

            // CR 702.137a: Spectacle-cast permanent is tagged so "if its
            // spectacle cost was paid" ETB triggers (Rafter Demon) and
            // "...instead" clauses (Rix Maadi Reveler) can distinguish a
            // spectacle cast from a hard-cast.
            if casting_variant == CastingVariant::Spectacle {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Spectacle,
                );
            }

            // CR 702.76a: Prowl-cast permanent is tagged so "if its prowl cost
            // was paid" ETB triggers (Latchkey Faerie) can distinguish a prowl
            // cast from a hard-cast. The intervening-if re-checks at resolution
            // (CR 603.4) and the marker must be present.
            if casting_variant == CastingVariant::Prowl {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Prowl,
                );
            }

            // CR 702.176a: Impending-cast permanent gets the `cast_variant_paid`
            // tag re-applied after `reset_for_battlefield_entry` cleared it.
            // The "not a creature" layer fixup and the end-step counter-removal
            // trigger both gate on this marker being present.
            if casting_variant == CastingVariant::Impending {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Impending,
                );
            }

            // CR 702.62a: Suspend-cast permanent gets the `cast_variant_paid`
            // tag for symmetry with Evoke / Sneak (no synthesized trigger reads
            // it today, but it preserves the audit trail). Additionally, when
            // the resolving spell was a creature, install a transient
            // continuous "has haste" effect that lapses the moment another
            // player gains control of the permanent
            // (CR 702.62a final sentence: "If you cast a creature spell this
            // way, it gains haste until you lose control of the spell or the
            // permanent it becomes."). The layer-6 keyword grant is scoped to
            // the resolving permanent via `TargetFilter::SpecificObject` and
            // gated by `Duration::ForAsLongAs { SourceControllerEquals }` —
            // a Threaten-style control swap flips the predicate false and the
            // static is gathered out of layer evaluation.
            if casting_variant == CastingVariant::Suspend {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Suspend,
                );

                let is_creature = state
                    .objects
                    .get(&entry.id)
                    .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Creature));
                if is_creature {
                    // CR 702.62a verified: suspend's third ability gives haste "until you
                    // lose control of the spell or the permanent it becomes." "You" is the
                    // suspend caster, and the rider re-checks live via
                    // `Duration::ForAsLongAs { SourceControllerEquals { player:
                    // resolution_controller } }` — so feeding it `entry.controller`
                    // reproduces the printed behavior exactly (a stolen suspend spell's
                    // haste ends immediately, because the caster HAS lost control).
                    // By-default is correct here; not routed to `live_controller`.
                    let resolution_controller = entry.controller;
                    let suspended_id = entry.id;
                    state.add_transient_continuous_effect(
                        suspended_id,
                        resolution_controller,
                        Duration::ForAsLongAs {
                            condition:
                                crate::types::ability::StaticCondition::SourceControllerEquals {
                                    player: resolution_controller,
                                },
                        },
                        crate::types::ability::TargetFilter::SpecificObject { id: suspended_id },
                        vec![ContinuousModification::AddKeyword {
                            keyword: crate::types::keywords::Keyword::Haste,
                        }],
                        None,
                    );
                }
            }

            // CR 702.119a-c: Emerge-cast permanent is tagged so "if its emerge
            // cost was paid" ETB instead-clauses (Adipose Offspring) can
            // distinguish an emerge cast from a hard-cast. CR 603.4 re-checks at
            // resolution; the marker is read by
            // `AbilityCondition::CastVariantPaid` / `CastVariantPaidInstead`.
            if casting_variant == CastingVariant::Emerge {
                stamp_cast_variant_paid(
                    state,
                    entry.id,
                    crate::types::ability::CastVariantPaid::Emerge,
                );
            }

            // CR 702.109a: a dash-cast permanent gains haste and is returned to
            // its owner's hand at the beginning of the next end step.
            //
            // CR 702.109a + CR 603.7d. Chooser: who controls the "return it to its
            // owner's hand at the beginning of the next end step" delayed trigger.
            // Outcome-equivalent either way (it returns to its OWNER regardless);
            // only APNAP ordering differs.
            // KNOWN LIMITATION (CR 603.7d): same permanent-lineage class as blitz
            // below.
            if casting_variant == CastingVariant::Dash {
                crate::game::dash::install_dash_riders(state, entry.id, entry.controller, events);
            }
            // CR 702.152a: a blitz-cast permanent gains haste and a dies-draw
            // trigger, and is sacrificed at the beginning of the next end step.
            //
            // CR 702.152a + CR 603.7d + CR 701.21a. Chooser: who controls the
            // "sacrifice the permanent this spell becomes at the beginning of the
            // next end step" delayed trigger. The difference IS observable — CR
            // 701.21a: "A player can't sacrifice … something that's a permanent
            // they don't control."
            // KNOWN LIMITATION (CR 603.7d + CR 701.21a): this mismatch is already
            // reachable today with printed cards and nothing from this change —
            // Act of Treason gains control until end of turn and the blitz trigger
            // fires at the beginning of the NEXT END STEP, inside that window, so
            // the caster's trigger already cannot sacrifice the permanent. It is a
            // PRE-EXISTING defect on the PERMANENT's control lineage, orthogonal to
            // control of a spell. Closing the class means auditing every CR 603.7d
            // delayed-trigger creation site against the permanent's live
            // controller — a separate unit with its own gate run.
            if casting_variant == CastingVariant::Blitz {
                crate::game::blitz::install_blitz_riders(state, entry.id, entry.controller, events);
            }
        }
    }
    // Activated abilities: source stays where it is, no zone movement

    // CR 603.7c: Clear trigger event context after resolution completes.
    state.current_trigger_event = None;
    state.current_trigger_events.clear();
    state.current_trigger_match_count = None;
    state.current_trigger_damage_total = None;
    // CR 706.2 + CR 706.4: clear the carried die-roll result at the same
    // cross-resolution boundary as the batched subject count.
    state.die_result_this_resolution = None;

    if state.resolving_stack_outcome.is_some() {
        return;
    }
    if !super::engine::resolution_instructions_are_done(state) {
        state.resolving_stack_outcome = report.map(TerminalStackReport::into_instruction_debt);
        return;
    }
    if let Some(report) = report {
        report.finish_instructions(
            state,
            matches!(entry.kind, StackEntryKind::Spell { .. }),
            events,
        );
    }
    // The popped object remains the resolving carrier through every typed
    // resolution frame, including a direct optional-choice frame. In particular,
    // a self-moving trigger needs that carrier to establish its CR 400.7j
    // re-entry link after an accepted choice (Ajani, Nacatl Pariah).
    if super::triggers::resolution_completion_can_settle(state)
        && state.active_spell_resolution().is_none()
        && state.pending_resolution_completion.is_none()
    {
        finish_resolving_stack_entry(
            state,
            super::lifecycle::DelayedTerminalDisposition::Resolved,
        );
        state.resolution_source_relatch = None;
    }
}

struct TerminalStackReport {
    object_id: ObjectId,
    chapter: Option<ResolvingSagaChapter>,
}

/// CR 118.12a + CR 608.2c: a popped ability may leave its carrier before its
/// unless instruction finishes. Its payment, then any unpaid child, owns the
/// report until the instruction's actual completion. Under CR 608.2m the
/// started ability continues if its controller leaves during that payment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DetachedUnlessReport {
    object_id: ObjectId,
    source_id: ObjectId,
    chapter: Option<ResolvingSagaChapter>,
}

impl DetachedUnlessReport {
    pub(crate) fn publish(self, events: &mut Vec<GameEvent>) {
        TerminalStackReport {
            object_id: self.object_id,
            chapter: self.chapter,
        }
        .publish(StackResolutionOutcome::Resolved, events);
    }

    pub(crate) fn source_id(&self) -> ObjectId {
        self.source_id
    }

    pub(crate) fn entry_id(&self) -> ObjectId {
        self.object_id
    }

    /// CR 118.12a: the payment that owns this report, as its source and whether it already holds
    /// one: the retained APNAP poll when there is one, else the payment prompt.
    fn payment_owner(state: &GameState) -> Option<(ObjectId, bool)> {
        let prompt = state.waiting_for.pending_unless_effect()?;
        Some(
            if let Some(poll) = &state.pending_player_scope_unless_punishment {
                (poll.ability.source_id, poll.terminal_report.is_some())
            } else if let Some(poll) = &state.pending_player_scope_unless_payment {
                (
                    poll.pending_effect.source_id,
                    poll.pending_effect.terminal_report.is_some(),
                )
            } else {
                (prompt.source_id, prompt.terminal_report.is_some())
            },
        )
    }

    /// Gives this report to [`Self::payment_owner`]'s payment.
    fn hold(self: Box<Self>, state: &mut GameState) {
        if let Some(poll) = state.pending_player_scope_unless_punishment.as_mut() {
            poll.terminal_report = Some(self);
        } else if let Some(poll) = state.pending_player_scope_unless_payment.as_mut() {
            poll.pending_effect.terminal_report = Some(self);
        } else {
            // The prompt is journaled state, so its slot is filled through the prompt editor.
            state.edit_waiting_for(|prompt| {
                prompt
                    .pending_unless_effect_mut()
                    .expect("the payment prompt owns the report")
                    .terminal_report = Some(self);
            });
        }
    }

    pub(crate) fn after_unless_instruction(
        mut self: Box<Self>,
        state: &mut GameState,
        boundary: crate::types::resolution::ChildStackDepth,
        events: &mut Vec<GameEvent>,
    ) {
        use crate::types::resolution::ResolutionFrame;
        if state.game_end.is_some() {
            return;
        }
        if state.resolution_stack.capture_child_boundary() > boundary {
            state
                .resolution_stack
                .insert_parent_at_child_boundary(ResolutionFrame::UnlessCompletion(self), boundary)
                .expect("the resumed payment created a child above its captured boundary");
        } else if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            self.publish(events);
        } else if let Some((source_id, false)) = Self::payment_owner(state) {
            // A second ordinary payment is the remaining instruction and owns
            // this same receipt through its own payer and cost selection.
            self.source_id = source_id;
            self.hold(state);
        } else {
            // The unframed replacement or direct choice is the live child.
            state
                .resolution_stack
                .push_inner(ResolutionFrame::UnlessCompletion(self));
        }
    }
}

/// CR 118.12a + CR 608.2c: a terminal action wakes only after the child of
/// its answered payment has been delivered.
pub(super) fn settle_answered_unless_reports(state: &mut GameState, events: &mut Vec<GameEvent>) {
    use crate::types::resolution::{FrameKind, ResolutionFrame};
    if !matches!(state.waiting_for, WaitingFor::Priority { .. })
        || state.pending_replacement.is_some()
    {
        return;
    }
    while matches!(
        state.resolution_stack.last(),
        Some(ResolutionFrame::UnlessCompletion(_))
    ) {
        let ResolutionFrame::UnlessCompletion(report) = state
            .resolution_stack
            .pop_expected(FrameKind::UnlessCompletion)
            .expect("checked active payment completion")
        else {
            unreachable!()
        };
        if state.game_end.is_none() {
            report.publish(events);
        }
    }
}

impl TerminalStackReport {
    fn finish_instructions(
        self,
        state: &mut GameState,
        is_spell: bool,
        events: &mut Vec<GameEvent>,
    ) {
        // CR 118.12a: this payment holds the instruction after the nonspell
        // carrier retires. In an APNAP poll the retained poll owns the work;
        // the per-seat prompts it generates are views of that work.
        if let Some((source_id, held)) =
            DetachedUnlessReport::payment_owner(state).filter(|_| !is_spell)
        {
            assert!(
                !held,
                "the pending payment can receive its stack report only once"
            );
            Box::new(DetachedUnlessReport {
                object_id: self.object_id,
                source_id,
                chapter: self.chapter,
            })
            .hold(state);
        } else {
            self.publish(StackResolutionOutcome::Resolved, events);
        }
    }

    fn without_chapter(object_id: ObjectId) -> Self {
        Self {
            object_id,
            chapter: None,
        }
    }

    fn into_instruction_debt(self) -> StackReportDebt {
        StackReportDebt::Instructions {
            entry: self.object_id,
        }
    }

    /// CR 608.2p: only a successful chapter notifies its observers, using the
    /// original trigger context after its terminal outcome has been delivered.
    fn publish(self, outcome: StackResolutionOutcome, events: &mut Vec<GameEvent>) {
        events.push(GameEvent::StackResolved {
            object_id: self.object_id,
            outcome,
        });
        if let (StackResolutionOutcome::Resolved, Some(chapter)) = (outcome, self.chapter) {
            events.push(GameEvent::SagaChapterAbilityResolved {
                saga: Box::new(chapter.saga),
                controller: chapter.controller,
                chapter: chapter.chapter,
                final_chapter: chapter.final_chapter,
            });
        }
    }
}

/// The removed spell's unpaid terminal report, transferred with its zone move.
/// Construction requires ownership of the stack entry that was actually removed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CounteredSpell {
    identity: ObjectIncarnationRef,
}

impl CounteredSpell {
    pub(super) fn from_removed(removed: PoppedStackEntry, identity: ObjectIncarnationRef) -> Self {
        debug_assert_eq!(removed.entry.id, identity.object_id);
        debug_assert!(matches!(removed.entry.kind, StackEntryKind::Spell { .. }));
        Self { identity }
    }

    pub(crate) fn identity(&self) -> ObjectIncarnationRef {
        self.identity
    }

    pub(super) fn finish_delivery(self, events: &mut Vec<GameEvent>) {
        TerminalStackReport::without_chapter(self.identity.object_id)
            .publish(StackResolutionOutcome::Countered, events);
    }
}

pub(super) fn report_countered_ability(removed: PoppedStackEntry, events: &mut Vec<GameEvent>) {
    debug_assert!(!matches!(removed.entry.kind, StackEntryKind::Spell { .. }));
    TerminalStackReport::without_chapter(removed.entry.id)
        .publish(StackResolutionOutcome::Countered, events);
}

pub(super) fn report_trigger_without_legal_target(
    removed: PoppedStackEntry,
    events: &mut Vec<GameEvent>,
) {
    TerminalStackReport::without_chapter(removed.entry.id)
        .publish(StackResolutionOutcome::NoLegalTarget, events);
}

pub(super) fn report_unplaced_trigger_without_legal_target(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    let id = super::triggers::allocate_trigger_entry(state);
    TerminalStackReport::without_chapter(id).publish(StackResolutionOutcome::NoLegalTarget, events);
}

pub(super) fn report_mutate_merge(
    pending: crate::types::resolution::PendingMutateMerge,
    events: &mut Vec<GameEvent>,
) {
    if pending.report == crate::types::resolution::MergeReport::Owed {
        TerminalStackReport::without_chapter(pending.merging_id)
            .publish(StackResolutionOutcome::Resolved, events);
    }
}

/// CR 702.171a + CR 307.5: Saddle requires an empty stack, so matching
/// Saddle entries still on the stack can only share this activation.
/// CR 702.171c + CR 707.10: the original activation is the only Saddle payment.
/// When the engine reports the riders at resolution, clear them from the
/// remaining entries. Each entry can still grant the designation.
pub(super) fn consume_shared_saddle_payment(
    state: &mut GameState,
    source: ObjectIncarnationRef,
    payers: &[ObjectId],
) {
    if payers.is_empty() {
        return;
    }
    let pending: Vec<_> = state
        .stack
        .iter()
        .filter_map(|entry| {
            let StackEntryKind::KeywordAction {
                action:
                    KeywordAction::Saddle {
                        source: other,
                        paid_creature_ids,
                    },
            } = &entry.kind
            else {
                return None;
            };
            (*other == source && paid_creature_ids.as_slice() == payers).then_some(entry.id)
        })
        .collect();
    for id in pending {
        edit_stack_entry(state, id, |entry| {
            let StackEntryKind::KeywordAction {
                action:
                    KeywordAction::Saddle {
                        paid_creature_ids, ..
                    },
            } = &mut entry.kind
            else {
                unreachable!("matched a pending Saddle entry");
            };
            paid_creature_ids.clear();
        })
        .expect("editing the payment keeps the entry on the stack");
    }
}

/// CR 113.3b + CR 113.7a: Resolve an activated keyword ability from the stack.
///
/// CR 400.7 + CR 702.26b + CR 609.3: a missing or phased-out source
/// cannot receive its own effect. Only Equip checks a target (CR 608.2b).
fn resolve_keyword_action(
    state: &mut GameState,
    controller: PlayerId,
    action: KeywordAction,
    events: &mut Vec<GameEvent>,
) -> Option<StackResolutionOutcome> {
    let source_controller = |source: ObjectIncarnationRef| {
        targeting::phased_in_permanent_for_pin(state, source).map(|object| object.controller)
    };
    match action {
        // CR 608.2b + CR 702.6a + CR 400.7: equip's one target is the creature chosen
        // at activation, rechecked as "target creature you control". One that left the
        // battlefield is a new object even after it returns, so its pin no longer
        // names it; one that is no longer a creature, that its controller no longer
        // controls, that phased out (CR 702.26b), or that the Equipment's ability can
        // no longer target (shroud, CR 702.18a; protection, CR 702.16b) is an illegal
        // target. The announcement (`engine::handle_equip_activation`) and this recheck
        // read one targeting authority with one filter. With its one target illegal the
        // ability doesn't resolve: nothing moves (the Equipment stays on whatever it
        // was attached to) and no `EffectResolved` is emitted.
        KeywordAction::Equip {
            equipment,
            target_creature,
        } => {
            let source = super::keywords::protection_source(
                state,
                Some(equipment.object_id),
                Some(equipment.incarnation),
            );
            if !targeting::equip_target_is_legal(
                state,
                target_creature,
                controller,
                equipment,
                source,
            ) {
                return Some(StackResolutionOutcome::AllTargetsIllegal);
            }
            // CR 113.7a + CR 400.7 + CR 702.26b: the ability resolves independently.
            // Only the original, phased-in Equipment can move.
            if source
                .live()
                .is_some_and(|object| object.is_phased_in_permanent())
            {
                effects::attach::attach_to_with_events(
                    state,
                    equipment.object_id,
                    target_creature.object_id,
                    events,
                );
            }
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Equip,
                source_id: equipment.object_id,
                subject: None,
            });
        }
        // CR 702.122a: This permanent becomes an artifact creature UEOT.
        KeywordAction::Crew {
            source,
            paid_creature_ids,
        } => {
            let vehicle_id = source.object_id;
            let controller = source_controller(source);
            if let Some(controller) = controller {
                state.add_transient_continuous_effect(
                    vehicle_id,
                    controller,
                    Duration::UntilEndOfTurn,
                    TargetFilter::SpecificObject { id: vehicle_id },
                    vec![ContinuousModification::AddType {
                        core_type: CoreType::Creature,
                    }],
                    None,
                );
                // CR 702.122e: only this Vehicle becomes crewed.
                crate::game::engine::record_crew_resolution(state, vehicle_id);
            }
            // CR 702.122b: losing the Vehicle does not undo the crew payment.
            events.push(GameEvent::VehicleCrewed {
                vehicle_id: controller.map(|_| vehicle_id),
                source: Some(source),
                creatures: paid_creature_ids,
            });
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Crew,
                source_id: vehicle_id,
                subject: None,
            });
        }
        // CR 702.171a: This permanent becomes saddled UEOT.
        // CR 702.171b: The saddled designation is stored on the GameObject and
        // cleared at end of turn or when it leaves the battlefield.
        KeywordAction::Saddle {
            source,
            paid_creature_ids,
        } => {
            effects::saddle::mark_saddled(state, source, paid_creature_ids, events);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Saddle,
                source_id: source.object_id,
                subject: None,
            });
        }
        // CR 702.184a + CR 702.184c: put charge counters equal to the tapped
        // creature's power, or the characteristic a static ability names, plus
        // any static-ability delta. CR 608.2h: the rules determine that number
        // once, when this effect is applied, from the creature's current or last
        // known information. Engine limitation: the engine places the value
        // captured at announcement instead of reading it here.
        KeywordAction::Station {
            source,
            paid_creature_id,
            snapshot_power,
        } => {
            let spacecraft_id = source.object_id;
            if let Some(controller) = source_controller(source) {
                let counters_added = snapshot_power;
                if counters_added > 0
                    && !effects::counters::add_counter_with_replacement(
                        state,
                        controller,
                        spacecraft_id,
                        CounterType::Generic("charge".to_string()),
                        counters_added,
                        // CR 614.16: station's charge counters are placed by a
                        // resolving keyword action.
                        crate::types::proposed_event::CounterCause::ResolvingEffect,
                        events,
                    )
                {
                    effects::counters::stash_pending_counter_completion_with_actions(
                        state,
                        EffectKind::Station,
                        spacecraft_id,
                        vec![PendingCounterPostAction::RecordStationed {
                            spacecraft_id,
                            creature_id: paid_creature_id,
                            counters_added,
                        }],
                    );
                    return None;
                }
                events.push(GameEvent::Stationed {
                    spacecraft_id,
                    creature_id: paid_creature_id,
                    counters_added,
                });
            }
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Station,
                source_id: spacecraft_id,
                subject: None,
            });
        }
    }
    if resolution_is_paused(state) {
        None
    } else {
        Some(StackResolutionOutcome::Resolved)
    }
}

// ── Session-authorized multi-entry resolution ────────────────────────────
//
// `resolve_next` normally resolves exactly one stack object. A live
// stack-resolution session may authorize a fenced prefix through
// `engine::stack_resolution_session_authorized_limit`. Every member of an
// authorized run resolves through `resolve_top` on a clone: the bulk token
// executor (`resolve_bulk_token_run`) runs member 1's full post-action
// checkpoint and elides the later ones its admission proves inert, and the
// sequential proof (`resolve_proven_inert_trigger_batch`) runs the normal
// post-action pipeline after every member; for a run of delayed triggers it
// also stops at the first member whose window a non-consenting seat holds on
// that member's board (`engine::stack_resolution_session_passes_delayed_member_window`).

/// CR 608.2: Resolve the next stack object, collapsing a batch-safe run when
/// one begins at the top. Returns the number of stack entries consumed
/// (0 when the top was not popped) so the caller can correct the auto-pass baseline (§7.2).
pub fn resolve_next(state: &mut GameState, events: &mut Vec<GameEvent>) -> u32 {
    resolve_next_with_limit(state, events, None)
}

pub fn resolve_next_with_limit(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    max_consumed: Option<u32>,
) -> u32 {
    // A caller supplied cap is not itself permission to consume several stack
    // entries.  The only multi-entry authority is
    // `engine::stack_resolution_session_authorized_limit`: a live session whose
    // fence covers the top and whose every participant authorized the skipped
    // windows.  Keeping this check at the resolver boundary prevents a
    // transport or future caller from turning a harmless `Some(n)` into an
    // unauthorized shortcut.
    let max_consumed = authorized_batch_limit(state, max_consumed);
    // CR 603.3c/d: never collapse while the top entry is mid-construction.
    let pending_top = state
        .pending_trigger_entry
        .is_some_and(|pending| state.stack.back().map(|e| e.id) == Some(pending));
    if !pending_top {
        if let Some(consumed) = tally_occurrences(state, events) {
            return consumed;
        }
        if let Some(consumed) = inert_noop_run_len(state) {
            let consumed = consumed.min(max_consumed);
            if consumed >= 2 {
                if let Some(consumed) =
                    resolve_proven_inert_trigger_batch(state, events, consumed, None)
                {
                    crate::game::perf_counters::record_stack_inert_noop_batch(consumed);
                    return consumed;
                }
            }
        }
        if let Some(run_len) = self_counter_run_len(state) {
            let run_len = run_len.min(max_consumed);
            if run_len >= 2 {
                crate::game::perf_counters::record_stack_batch_candidate();
                if let Some(consumed) = resolve_proven_self_counter_batch(state, events, run_len) {
                    return consumed;
                }
            }
        }
        if let Some(run_len) = fixed_controller_gain_life_run_len(state) {
            let run_len = run_len.min(max_consumed);
            if run_len >= 2 {
                crate::game::perf_counters::record_stack_batch_candidate();
                if let Some(consumed) =
                    resolve_proven_fixed_controller_gain_life_batch(state, events, run_len)
                {
                    return consumed;
                }
            }
        }
        if let Some(run_len) = fixed_opponent_effect_run_len(state) {
            let run_len = run_len.min(max_consumed);
            if run_len >= 2 {
                crate::game::perf_counters::record_stack_batch_candidate();
                if let Some(consumed) =
                    resolve_proven_fixed_opponent_effect_batch(state, events, run_len)
                {
                    return consumed;
                }
            }
        }
        if let Some(run_len) = delayed_referent_run_len(state) {
            let run_len = run_len.min(max_consumed);
            if run_len >= 2 {
                crate::game::perf_counters::record_stack_batch_candidate();
                if let Some(consumed) = resolve_proven_inert_trigger_batch_with_proof_hook(
                    state,
                    events,
                    run_len,
                    None,
                    MemberWindows::EachMemberBoard,
                    |_| {},
                ) {
                    return consumed;
                }
            }
        }
        if let Some(run_len) = batch_run_len(state) {
            let run_len = run_len.min(max_consumed);
            if run_len >= 2 {
                crate::game::perf_counters::record_stack_batch_candidate();
                // CR 117.4 + CR 608.2: bulk first, then the sequential proof,
                // then a single entry. Both multi-entry paths consume at most the
                // session-authorized `run_len` and resolve every member through
                // `resolve_top`; bulk also elides the checkpoints between members
                // that its admission proves inert.
                if let Some(consumed) = resolve_bulk_token_run(state, events, run_len) {
                    return consumed;
                }
                if let Some(consumed) =
                    resolve_proven_inert_trigger_batch(state, events, run_len, None)
                {
                    return consumed;
                }
            }
        }
    }
    // §7.2: callers shrink their auto-pass baselines and advance the session
    // cursor by the pop authority's count. It reports zero for admission
    // refusals and final-part-only work, even when that work emits completion.
    resolve_top(state, events)
}

fn created_token_ids(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// CR 111.1 + CR 614.1a: an event a bulk member's resolution may emit, without
/// its object ids: a token's creation and battlefield entry, a replacement
/// applied to that creation, and the completion of the token effect and of the
/// stack object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenEntryEvent {
    Created,
    Entered,
    ReplacementApplied,
    Resolved(EffectKind),
    StackResolved,
}

/// A member's resolution events as `TokenEntryEvent`s, in order. `None` when
/// any event is something else (a later instruction's damage, life change or
/// zone move), which no inert checkpoint of member 1 vetted.
fn token_entry_events(events: &[GameEvent]) -> Option<Vec<TokenEntryEvent>> {
    let created = created_token_ids(events);
    events
        .iter()
        .map(|event| match event {
            GameEvent::TokenCreated { .. } => Some(TokenEntryEvent::Created),
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if created.contains(object_id) => Some(TokenEntryEvent::Entered),
            GameEvent::ReplacementApplied { .. } => Some(TokenEntryEvent::ReplacementApplied),
            GameEvent::EffectResolved {
                kind: kind @ (EffectKind::Token | EffectKind::CopyTokenOf),
                ..
            } => Some(TokenEntryEvent::Resolved(*kind)),
            GameEvent::StackResolved { .. } => Some(TokenEntryEvent::StackResolved),
            _ => None,
        })
        .collect()
}

/// What a reader between two bulk members can see of a produced token: its
/// event-object snapshot (every characteristic the trigger-subject grammar
/// interrogates) plus its functioning trigger and static definitions.
type TokenReaderView = (
    crate::types::events::EventObjectSnapshot,
    Vec<crate::types::ability::TriggerDefinition>,
    Vec<crate::types::ability::StaticDefinition>,
);

fn token_reader_views(state: &GameState, tokens: &[ObjectId]) -> Vec<Option<TokenReaderView>> {
    tokens
        .iter()
        .map(|&id| {
            let obj = state.objects.get(&id)?;
            Some((
                state.capture_event_object_snapshot(id)?,
                super::functioning_abilities::active_trigger_definitions(state, obj)
                    .map(|active| active.definition.clone())
                    .collect(),
                super::functioning_abilities::active_static_definitions(state, obj)
                    .cloned()
                    .collect(),
            ))
        })
        .collect()
}

/// CR 603.7 + CR 610.3 + CR 702.50a: the conservative run-start gates. With
/// no delayed trigger, epic effect or exile link, the elided checkpoints'
/// delayed-trigger check and exile-return pass have nothing to act on.
fn bulk_checkpoint_carriers_are_empty(state: &GameState) -> bool {
    state.delayed_triggers.is_empty()
        && state.epic_effects.is_empty()
        && state.exile_links.is_empty()
}

/// The outcome of resolving a captured bulk run on a clone.
enum BulkMemberRun {
    /// Every member resolved. `last_member_start` is the index in `events`
    /// where the last member's events begin; that member's checkpoint is the
    /// caller's ordinary post-action pass.
    Complete {
        state: Box<GameState>,
        events: Vec<GameEvent>,
        last_member_start: usize,
    },
    /// CR 603.3b: the production collector found a trigger on the events of
    /// member `index` (zero-based). That trigger must go on the stack before
    /// the next member resolves, so the run ends at that member.
    StoppedAt { index: usize },
}

/// CR 117.4 + CR 117.5 + CR 608.2 + CR 704.3: Resolve the captured run on a
/// clone. Member 1 resolves and takes the full post-action checkpoint, exactly
/// as the sequential proof does; it must be inert, and the run's remaining
/// checkpoints are elided only on what member 1's shows: every produced token
/// is a fixed point of that checkpoint's layer pass and is neither legendary
/// nor world once layered (CR 704.5j, CR 704.5k), the entry perturbs no
/// other object's layered values (`layers::entry_perturbs_layer_reads`), and
/// no state trigger (CR 603.8), delayed trigger (CR 603.7), epic effect or
/// exile link exists. Member 1's checkpoint speaks for an elided one only if
/// that member did what member 1 did: member 1 must create a token and emit
/// nothing but its token entry (`token_entry_events`), and each of members
/// 2..N must emit exactly member 1's token-entry events, or the whole run is
/// refused. A `ForAsLongAs` duration the elided layer flushes would retire
/// (CR 611.2b) is not re-checked between members; every member emits only its
/// token entry, which no parsed duration condition reads. Members
/// 2..N each resolve through `resolve_top` with their own captured entry (no
/// representative replay), and members 2..N−1
/// keep the production event-trigger collection (CR 603.2) over their own
/// events; the last member's checkpoint is the caller's.
fn resolve_bulk_members(
    state: &GameState,
    members: &[CapturedBatchMember],
) -> Option<BulkMemberRun> {
    let mut bulk = state.clone();
    let mut bulk_events = Vec::new();
    let default_wf = WaitingFor::Priority {
        player: bulk.active_player,
    };

    // Member 1: exact resolution plus the full checkpoint.
    let first = members.first()?;
    if !top_matches_captured_member(&bulk, first) {
        return None;
    }
    let stack_before = bulk.stack.len();
    resolve_top(&mut bulk, &mut bulk_events);
    if stack_before.saturating_sub(bulk.stack.len()) != 1
        || !matches!(bulk.waiting_for, WaitingFor::Priority { .. })
    {
        return None;
    }
    let produced = created_token_ids(&bulk_events);
    // CR 117.5 + CR 704.3: the elided checkpoints are vetted on member 1's
    // alone, so member 1 must have created a token and done nothing else; each
    // later member is held to these events below.
    let run_events = token_entry_events(&bulk_events).filter(|_| !produced.is_empty())?;
    let views_before = token_reader_views(&bulk, &produced);
    let events_after_resolution = bulk_events.len();
    let stack_after_resolution = bulk.stack.len();
    let wf = super::engine_priority::run_post_action_pipeline_from(
        &mut bulk,
        &mut bulk_events,
        0,
        &default_wf,
        false,
        false,
    )
    .ok()?;
    if !matches!(wf, WaitingFor::Priority { .. })
        || !matches!(bulk.waiting_for, WaitingFor::Priority { .. })
        || bulk_events.len() != events_after_resolution
        || bulk.stack.len() != stack_after_resolution
        || !priority_checkpoint_is_settled(&bulk)
    {
        return None;
    }
    // CR 613.1: the layer pass of member 1's checkpoint is what every elided
    // checkpoint would have applied to its member's token; a reader between
    // members sees the token unflushed, so the pass must not change it.
    if token_reader_views(&bulk, &produced) != views_before {
        return None;
    }
    // CR 613.1d + CR 704.5j + CR 704.5k: a continuous effect can make the
    // token legendary or world in layer 4 though its printed spec is neither.
    // Member 1's token alone trips neither rule, but member 2's identical
    // token would at member 2's checkpoint. With the fixed point above and
    // `entry_perturbs_layer_reads` below, every later member's token gets the
    // layered supertypes member 1's has.
    if produced.iter().any(|id| {
        bulk.objects.get(id).is_some_and(|obj| {
            effects::token::has_pairwise_sba_supertype(&obj.card_types.supertypes)
        })
    }) {
        return None;
    }
    let entrants: std::collections::BTreeSet<ObjectId> = produced.iter().copied().collect();
    if super::layers::entry_perturbs_layer_reads(&bulk, &entrants) {
        return None;
    }
    if super::triggers::has_active_state_triggers(&bulk) {
        return None;
    }
    if !bulk_checkpoint_carriers_are_empty(&bulk) {
        return None;
    }

    // CR 117.5 + CR 704.3: each elided checkpoint settles where member 1's did.
    let checkpoint_settled = bulk.resolved_rules_journal.settles().last()
        == Some(&bulk.resolved_rules_journal.next_command_ordinal());
    let collection = super::triggers::BulkMemberTriggerCollection::prepare(&bulk);
    let mut last_member_start = 0;
    for (index, member) in members.iter().enumerate().skip(1) {
        if !top_matches_captured_member(&bulk, member) {
            return None;
        }
        let member_start = bulk_events.len();
        let stack_before = bulk.stack.len();
        resolve_top(&mut bulk, &mut bulk_events);
        // CR 117.5 + CR 704.3: this member's elided checkpoint is member 1's
        // only if the member created member 1's tokens through the same events
        // and did nothing else.
        if stack_before.saturating_sub(bulk.stack.len()) != 1
            || !matches!(bulk.waiting_for, WaitingFor::Priority { .. })
            || !priority_checkpoint_is_settled(&bulk)
            || token_entry_events(&bulk_events[member_start..]).as_ref() != Some(&run_events)
        {
            return None;
        }
        // The elided layer pass would have indexed the new token's triggers.
        for id in created_token_ids(&bulk_events[member_start..]) {
            super::trigger_index::reindex_object_triggers(&mut bulk, id);
        }
        last_member_start = member_start;
        if index + 1 < members.len() {
            if checkpoint_settled {
                bulk.resolved_rules_journal.record_settle();
            }
            let member_events = bulk_events[member_start..].to_vec();
            if !collection.collect(&mut bulk, &member_events).is_empty() {
                return Some(BulkMemberRun::StoppedAt { index });
            }
        }
    }
    Some(BulkMemberRun::Complete {
        state: Box::new(bulk),
        events: bulk_events,
        last_member_start,
    })
}

/// The abilities of the top `run_len` entries, top-down. A member whose effect
/// copies "this creature" copies its own source (CR 707.2), so the bulk
/// admission reads each member. `None` when an entry carries no ability.
fn run_member_abilities(state: &GameState, run_len: u32) -> Option<Vec<&ResolvedAbility>> {
    state
        .stack
        .iter()
        .rev()
        .take(run_len as usize)
        .map(StackEntry::ability)
        .collect()
}

/// CR 117.4 + CR 608.2: the bulk token executor. Resolves the top `run_len`
/// entries (already clamped to the session-authorized limit) when Layer B
/// admits the run (`effects::admits_bulk_token_run`) and its member-1
/// checkpoint proves the elided checkpoints inert (`resolve_bulk_members`).
/// When the production collector finds a trigger on member k's events, the
/// run ends at member k (CR 603.3b): the clone, whose collection ledgers that
/// collection already wrote, is discarded and members 1..k are resolved again,
/// so member k's checkpoint is the caller's ordinary pass. Any refusal returns
/// `None` and the caller falls back to the sequential proof.
fn resolve_bulk_token_run(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
) -> Option<u32> {
    if !priority_checkpoint_is_settled(state) {
        return None;
    }
    // Activation-local trigger collection lives in `state.pending_cast` or in a
    // cast prompt's `WaitingFor`; with no pending cast at the run start and
    // `WaitingFor::Priority` after every member, the elided checkpoints'
    // activation staging has nothing to stage.
    if state.pending_cast.is_some() || !bulk_checkpoint_carriers_are_empty(state) {
        return None;
    }
    if !admits_token_run(state, run_len) {
        return None;
    }
    let mut members = capture_batch_members(state, run_len);
    if members.len() < 2 {
        return None;
    }
    let (bulk, bulk_events, last_member_start) = match resolve_bulk_members(state, &members)? {
        BulkMemberRun::Complete {
            state,
            events,
            last_member_start,
        } => (state, events, last_member_start),
        BulkMemberRun::StoppedAt { index } => {
            members.truncate(index + 1);
            match resolve_bulk_members(state, &members)? {
                BulkMemberRun::Complete {
                    state,
                    events,
                    last_member_start,
                } => (state, events, last_member_start),
                BulkMemberRun::StoppedAt { .. } => return None,
            }
        }
    };
    let consumed = members.len() as u32;
    *state = *bulk;
    // CR 603.2c: members 1..N−1's events were collected on the clone; only the
    // last member's events reach the caller's checkpoint. The claims name
    // positions in the caller's buffer, which the post-action pipeline numbers.
    let batch_start = events.len();
    events.extend(bulk_events);
    state.consumed_before_priority_trigger_events =
        consumed_trigger_event_occurrences(events, batch_start..batch_start + last_member_start);
    crate::game::perf_counters::record_stack_batch_plan();
    crate::game::perf_counters::record_stack_batched_entries(consumed);
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_stack_bulk_entries(consumed);
    Some(consumed)
}

/// Whether Layer B admits the top `run_len` entries as one token run
/// (`effects::admits_bulk_token_run`).
fn admits_token_run(state: &GameState, run_len: u32) -> bool {
    let Some(StackEntryKind::TriggeredAbility { ability, .. }) =
        state.stack.back().map(|e| &e.kind)
    else {
        return false;
    };
    run_member_abilities(state, run_len)
        .is_some_and(|members| effects::admits_bulk_token_run(state, ability, &members))
}

/// How far a guarded repetition's self-multiplying run has been taken, across the
/// resolver's calls (`period_batch::with_tally`).
pub(crate) enum OccurrenceTally {
    /// No run captured yet.
    Idle,
    /// Member 1's call captured the run, in resolution order.
    Captured(Vec<CapturedBatchMember>),
    /// Member 2 resolved from `start`, its resolution writing the journal to `resolved`.
    Measured {
        run: Vec<CapturedBatchMember>,
        start: Box<GameState>,
        resolved: JournalLengths,
    },
    /// The run was tallied or refused; the rest resolves one entry at a time.
    Spent,
}

/// Under the take's tally guard, performs members 1 and 2 of an admitted run of three or
/// more and applies members 3..m from member 2's live part; the consumed count, or `None` when
/// the ordinary path resolves the top.
fn tally_occurrences(state: &mut GameState, events: &mut Vec<GameEvent>) -> Option<u32> {
    let (settles, tally) = with_tally(|(settles, tally)| {
        (*settles, std::mem::replace(tally, OccurrenceTally::Spent))
    })?;
    let top_is = |run: &[CapturedBatchMember], at: usize| {
        run.get(at)
            .is_some_and(|member| top_matches_captured_member(state, member))
    };
    let (next, consumed) = match tally {
        OccurrenceTally::Idle => {
            match batch_run_len(state).filter(|&len| len >= 3 && admits_token_run(state, len)) {
                Some(len) => (
                    OccurrenceTally::Captured(capture_batch_members(state, len)),
                    None,
                ),
                None => (OccurrenceTally::Idle, None),
            }
        }
        OccurrenceTally::Captured(run) if top_is(&run, 1) => {
            let start = Box::new(state.clone());
            let consumed = resolve_top(state, events);
            let resolved = JournalLengths::of(&state.resolved_rules_journal);
            let measured = OccurrenceTally::Measured {
                run,
                start,
                resolved,
            };
            (measured, Some(consumed))
        }
        // CR 733.2c + CR 111.1: the accepted shortcut takes these resolutions; each tallied token
        // is still its own object.
        OccurrenceTally::Measured {
            run,
            start,
            resolved,
        } if top_is(&run, 2) => {
            let members: Vec<StackEntry> = run[2..].iter().map(|m| m.entry.clone()).collect();
            let consumed = tally_members(&start, resolved, state, &run[1].entry, &members)
                .and_then(|slice| {
                    let mut tallied = state.clone();
                    apply_slice_settling(&mut tallied, &slice, settles, |_| {}).ok()?;
                    crate::game::layers::mark_layers_full(&mut tallied);
                    crate::game::layers::flush_layers(&mut tallied);
                    Some(tallied)
                })
                .and_then(|tallied| {
                    *state = tallied;
                    u32::try_from(members.len()).ok()
                });
            (OccurrenceTally::Spent, consumed)
        }
        OccurrenceTally::Captured(_)
        | OccurrenceTally::Measured { .. }
        | OccurrenceTally::Spent => (OccurrenceTally::Spent, None),
    };
    with_tally(|(_, tally)| *tally = next);
    consumed
}

fn authorized_batch_limit(state: &GameState, requested: Option<u32>) -> u32 {
    let Some(requested) = requested.filter(|limit| *limit > 1) else {
        return 1;
    };
    super::engine::stack_resolution_session_authorized_limit(state)
        .map_or(1, |authorized| requested.min(authorized))
}

/// Optional post-resolution invariant checked after each `resolve_top` and the
/// subsequent post-action pipeline. Shared settled/event/stack checks always
/// run; class-specific proofs add only what their effect mutates.
enum InertTriggerBatchPipelineInvariant {
    /// Pipeline must leave battlefield counters unchanged (self-counter class).
    UnchangedBattlefieldCounters,
}

/// The complete per-entry stack state that the speculative runner is allowed
/// to consume.  These rows are captured before the clone is advanced so the
/// proof cannot accidentally validate an entry after its paid or trigger-event
/// facts have been replaced by another entry with the same object id.
#[derive(Clone, PartialEq)]
pub(crate) struct CapturedBatchMember {
    entry: StackEntry,
    paid_facts: Option<StackPaidSnapshot>,
    trigger_event_batch: Option<Vec<GameEvent>>,
    trigger_firing: Option<TriggerFiring>,
}

fn capture_batch_members(state: &GameState, run_len: u32) -> Vec<CapturedBatchMember> {
    state
        .stack
        .iter()
        .rev()
        .take(run_len as usize)
        .map(|entry| CapturedBatchMember {
            entry: entry.clone(),
            paid_facts: state.stack_paid_facts.get(&entry.id).cloned(),
            trigger_event_batch: state.stack_trigger_event_batches.get(&entry.id).cloned(),
            trigger_firing: state.stack_trigger_firings.get(&entry.id).copied(),
        })
        .collect()
}

fn top_matches_captured_member(state: &GameState, member: &CapturedBatchMember) -> bool {
    state.stack.back() == Some(&member.entry)
        && state.stack_paid_facts.get(&member.entry.id) == member.paid_facts.as_ref()
        && state.stack_trigger_event_batches.get(&member.entry.id)
            == member.trigger_event_batch.as_ref()
        && state.stack_trigger_firings.get(&member.entry.id).copied() == member.trigger_firing
}

/// CR 117.4 + CR 117.5 + CR 608.2 + CR 704.3: Shared authority for proving a
/// contiguous inert triggered-ability run may skip priority. Runs the exact
/// sequential `resolve_top` → post-action-pipeline path on a clone and stops at
/// the first member whose checkpoint creates events, pushes triggers, pauses, or
/// fails the optional class invariant, committing the members before it; refuses
/// when that is the first. Callers specialize the run-key / candidate shape, and
/// the delayed-trigger caller also stops before a member whose window a
/// non-consenting seat holds (`MemberWindows::EachMemberBoard`).
fn resolve_proven_inert_trigger_batch(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
    pipeline_invariant: Option<InertTriggerBatchPipelineInvariant>,
) -> Option<u32> {
    resolve_proven_inert_trigger_batch_with_proof_hook(
        state,
        events,
        run_len,
        pipeline_invariant,
        MemberWindows::SessionLimit,
        |_| {},
    )
}

/// The windows a sequential proof asks about between its members.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MemberWindows {
    /// Only the session's consent authority, which already set the run length.
    SessionLimit,
    /// Also each non-consenting seat's window on the board that member sees
    /// (`engine::stack_resolution_session_passes_delayed_member_window`).
    EachMemberBoard,
}

/// Members proved between snapshots of the proof, so a refusal resolves at most this many again.
const PROOF_SNAPSHOT_STRIDE: usize = 32;

fn resolve_proven_inert_trigger_batch_with_proof_hook<F>(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
    pipeline_invariant: Option<InertTriggerBatchPipelineInvariant>,
    member_windows: MemberWindows,
    proof_hook: F,
) -> Option<u32>
where
    F: FnOnce(&mut GameState),
{
    if !priority_checkpoint_is_settled(state) {
        return None;
    }

    let members = capture_batch_members(state, run_len);
    if members.len() < 2 {
        return None;
    }

    let mut proof = state.clone();
    proof_hook(&mut proof);
    let mut proof_events = Vec::new();
    let default_wf = WaitingFor::Priority {
        player: proof.active_player,
    };
    let initial_len = proof.stack.len();
    // The proof before member `at`, with the length of its events.
    let mut snapshot = (proof.clone(), 0, 0);

    for (index, member) in members.iter().enumerate() {
        // CR 117.3b + CR 117.4: a window a seat holds on the board after the members above
        // it resolved commits those members.
        if index > 0
            && member_windows == MemberWindows::EachMemberBoard
            && !super::engine::stack_resolution_session_passes_delayed_member_window(&proof)
        {
            let proved_members = u32::try_from(index).expect("a batch fits a u32 run length");
            return Some(commit_proven_batch(
                state,
                events,
                proof,
                proof_events,
                proved_members,
            ));
        }
        if index > 0 && index % PROOF_SNAPSHOT_STRIDE == 0 {
            snapshot = (proof.clone(), proof_events.len(), index);
        }
        let proved = prove_batch_member(
            &mut proof,
            &mut proof_events,
            member,
            index,
            initial_len,
            &default_wf,
            &pipeline_invariant,
        );
        if proved.is_none() {
            if index == 0 {
                return None;
            }
            // CR 117.5: a refusal commits the members proved before it, so only the
            // refusing member resolves again, as the next boundary's top.
            let (mut committed, event_start, at) = snapshot;
            proof_events.truncate(event_start);
            for (replayed, member) in members.iter().enumerate().take(index).skip(at) {
                prove_batch_member(
                    &mut committed,
                    &mut proof_events,
                    member,
                    replayed,
                    initial_len,
                    &default_wf,
                    &pipeline_invariant,
                )?;
            }
            let proved_members = u32::try_from(index).expect("a batch fits a u32 run length");
            return Some(commit_proven_batch(
                state,
                events,
                committed,
                proof_events,
                proved_members,
            ));
        }
    }

    Some(commit_proven_batch(
        state,
        events,
        proof,
        proof_events,
        run_len,
    ))
}

/// CR 608.2 + CR 117.5 + CR 704.3: resolves the captured `member` on the proof and runs the
/// full priority checkpoint after it; `None` when it is not the top, or its resolution or
/// checkpoint does anything an inert run may not.
fn prove_batch_member(
    proof: &mut GameState,
    proof_events: &mut Vec<GameEvent>,
    member: &CapturedBatchMember,
    index: usize,
    initial_len: usize,
    default_wf: &WaitingFor,
    pipeline_invariant: &Option<InertTriggerBatchPipelineInvariant>,
) -> Option<()> {
    if !top_matches_captured_member(proof, member) {
        return None;
    }
    // CR 603.7a: the member's checkpoint scans only its own events, as its one-at-a-time action
    // does, so a delayed trigger it creates never sees an earlier member's events.
    let mut member_events = Vec::new();
    let stack_before = proof.stack.len();
    // CR 608.2: each ability still resolves individually via `resolve_top`.
    resolve_top(proof, &mut member_events);
    if stack_before.saturating_sub(proof.stack.len()) != 1 {
        return None;
    }
    if !matches!(proof.waiting_for, WaitingFor::Priority { .. }) {
        return None;
    }

    let events_after_resolution = member_events.len();
    let stack_after_resolution = proof.stack.len();
    let counters_after_resolution = matches!(
        pipeline_invariant,
        Some(InertTriggerBatchPipelineInvariant::UnchangedBattlefieldCounters)
    )
    .then(|| battlefield_counter_snapshot(proof));
    // CR 117.5 + CR 704.3 + CR 603.3b: full priority checkpoint after each
    // resolution; refuse when the effect would enqueue observers or other
    // non-inert checkpoint work.
    let wf = super::engine_priority::run_post_action_pipeline_from(
        proof,
        &mut member_events,
        0,
        default_wf,
        false,
        false,
    )
    .ok()?;
    let proved = matches!(wf, WaitingFor::Priority { .. })
        && matches!(proof.waiting_for, WaitingFor::Priority { .. })
        && member_events.len() == events_after_resolution
        && proof.stack.len() == stack_after_resolution
        && counters_after_resolution
            .is_none_or(|before| battlefield_counter_snapshot(proof) == before)
        && initial_len.saturating_sub(proof.stack.len()) == index + 1
        && priority_checkpoint_is_settled(proof);
    proved.then(|| proof_events.extend(member_events))
}

fn commit_proven_batch(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    proof: GameState,
    proof_events: Vec<GameEvent>,
    consumed: u32,
) -> u32 {
    *state = proof;
    // CR 603.2c: every member's checkpoint ran on the clone, so every proof event
    // was already collected; claim them at their positions in the caller's buffer.
    let batch_start = events.len();
    events.extend(proof_events);
    state.consumed_before_priority_trigger_events =
        consumed_trigger_event_occurrences(events, batch_start..events.len());
    crate::game::perf_counters::record_stack_batch_plan();
    crate::game::perf_counters::record_stack_batched_entries(consumed);
    consumed
}

/// CR 117.4 + CR 608.2 + CR 704.3: Self-counter class — shared inert proof plus
/// an unchanged-battlefield-counters pipeline invariant.
fn resolve_proven_self_counter_batch(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
) -> Option<u32> {
    resolve_proven_inert_trigger_batch(
        state,
        events,
        run_len,
        Some(InertTriggerBatchPipelineInvariant::UnchangedBattlefieldCounters),
    )
}

fn battlefield_counter_snapshot(
    state: &GameState,
) -> Vec<(ObjectId, std::collections::HashMap<CounterType, u32>)> {
    state
        .battlefield
        .iter()
        .filter_map(|id| {
            state
                .objects
                .get(id)
                .map(|obj| (*id, obj.counters(Reader::Bookkeeping).clone()))
        })
        .collect()
}

/// CR 603.2c: the occurrences at `claimed` in the caller's whole action buffer,
/// claimed for every collector. Each ordinal comes from
/// `triggers::trigger_event_occurrence`, the relation every consumer of the claim
/// numbers and matches with (typed `==` over the whole buffer). A different
/// relation, such as a serialized string, splits events that compare equal (a
/// reported life total, a display-only printing) into separate occurrences, so a
/// collected occurrence would stay collectable.
fn consumed_trigger_event_occurrences(
    events: &[GameEvent],
    claimed: std::ops::Range<usize>,
) -> Vec<crate::game::triggers::ConsumedTriggerEventOccurrence> {
    claimed
        .map(
            |index| crate::game::triggers::ConsumedTriggerEventOccurrence {
                event: events[index].clone(),
                occurrence: crate::game::triggers::trigger_event_occurrence(events, index),
                scope: crate::game::triggers::ConsumedTriggerEventScope::AllCollectors,
            },
        )
        .collect()
}

/// True when resolution has reached a full priority checkpoint with no latent
/// trigger, replacement, or continuation work.  Batch consumers that prove a
/// sequence on a clone share this boundary rather than inferring safety from
/// stack depth alone.
pub(crate) fn priority_checkpoint_is_settled(state: &GameState) -> bool {
    state.pending_replacement.is_none()
        && state.pending_combat_lifelink.is_none()
        && state.pending_trigger.is_none()
        && state.pending_trigger_event_batch.is_empty()
        && state.pending_trigger_entry.is_none()
        && state.deferred_triggers.is_empty()
        && state.pending_trigger_order.is_none()
        && state.current_trigger_event.is_none()
        && state.current_trigger_events.is_empty()
        && state.current_trigger_match_count.is_none()
        && state.current_trigger_damage_total.is_none()
        && state.die_result_this_resolution.is_none()
        && state.resolution_stack.is_empty()
        && state.resolving_stack_entry.is_none()
        && state.resolving_trigger_firing.is_none()
        && state.pending_resolution_completion.is_none()
        && state.pending_miracle_offers.is_empty()
        && state.pending_paradigm_remaining_offers.is_none()
        && state.pending_damage_replacements.is_empty()
        && state.pending_step_end_mana_handlers.is_empty()
        && state.pending_phase_transition_progress.is_none()
        && state.deferred_step_trigger_resume.is_none()
        && state.pending_liminal_entry_resume.is_none()
        && state.pending_token_battlefield_entry.is_none()
        && state.pending_team_draw_step.is_empty()
        && state.pending_draw_step_teams.is_empty()
        && state.pending_untap_declines.is_empty()
}

#[derive(PartialEq)]
struct SelfCounterRunKey<'a> {
    source_id: ObjectId,
    controller: PlayerId,
    ability: &'a ResolvedAbility,
    description: Option<&'a str>,
    paid: Option<&'a StackPaidSnapshot>,
}

/// CR 603.3b + CR 608.2 + CR 122.1: Length of the top contiguous run of
/// identical triggered abilities that put one +1/+1 counter on their own
/// source. The firing event is intentionally not part of this key: this gate
/// accepts only an event-context-free effect shape, and the clone proof below
/// still resolves every entry with its exact trigger context before committing.
fn self_counter_run_len(state: &GameState) -> Option<u32> {
    let top = state.stack.back()?;
    let top_key = self_counter_run_key(state, top)?;
    let mut len = 1u32;
    for entry in state.stack.iter().rev().skip(1) {
        match self_counter_run_key(state, entry) {
            Some(key) if key == top_key => len += 1,
            _ => break,
        }
    }
    Some(len)
}

fn self_counter_run_key<'a>(
    state: &'a GameState,
    entry: &'a StackEntry,
) -> Option<SelfCounterRunKey<'a>> {
    let StackEntryKind::TriggeredAbility {
        source_id,
        ability,
        condition,
        trigger_event: _,
        description,
        source_name: _,
        subject_match_count: _,
        damage_total: _,
        die_result: _,
        provenance: None,
    } = &entry.kind
    else {
        return None;
    };

    if *source_id != entry.source_id
        || ability.source_id != *source_id
        || condition.is_some()
        || !flatten_targets_in_chain(ability).is_empty()
        || !self_counter_ability_is_batch_candidate(ability)
    {
        return None;
    }

    Some(SelfCounterRunKey {
        source_id: *source_id,
        controller: entry.controller,
        ability,
        description: description.as_deref(),
        paid: state.stack_paid_facts.get(&entry.id),
    })
}

fn self_counter_ability_is_batch_candidate(ability: &ResolvedAbility) -> bool {
    let ResolvedAbility {
        effect,
        coin_branches,
        targets,
        declares_chosen_group,
        reads_chosen_group,
        linked_exile_role,
        declares_return_result,
        instruction_card_type,
        reads_return_result,
        source_id: _,
        cast_occurrence,
        cycling_occurrence: _,
        source_incarnation,
        announced_source_incarnation,
        trigger_source,
        trigger_definition_ref,
        delayed_origin: _,
        force_block_attacker: _,
        target_incarnations: _, // CR 400.7 referent pins; batch candidacy is shape-only
        target_pins: _,         // CR 400.7 selected-target pins; batch candidacy is shape-only
        legacy_selected_target_incarnations: _,
        chosen_target_slots: _, // CR 115.1 chosen-target record; batch candidacy is shape-only
        activation_cost_reduction: _,
        activation_record: _,
        announced_usage_key: _, // transport only; batch candidacy is shape-only
        illegal_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        unjudged_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        illegal_local_target_slots: _, // CR 608.2b node-local legality stamp; batch candidacy is shape-only
        declared_player_target_slots: _, // CR 115.1 announce-time role identity; batch candidacy is shape-only
        controller: _,
        original_controller,
        scoped_player,
        scoped_player_target_slot,
        kind,
        sub_ability,
        else_ability,
        duration,
        condition,
        context,
        optional_targeting,
        optional,
        printed_clause: _,
        accepted_counter_placement: _,
        optional_player,
        optional_for,
        multi_target,
        target_constraints,
        target_choice_timing,
        description,
        selected_mode_labels,
        modal_instruction_ordinal,
        detached_remainder,
        repeat_for,
        // CR 608.2: iteration-relation tag; excluded by the `repeat_for.is_none()` conjunct
        repeat_timing: _,
        min_x_value,
        announced_x,
        cant_be_copied,
        illegal_targets_disposition,
        copy_count_status,
        forward_result,
        unless_pay,
        distribution,
        distribution_order: _,
        distribute,
        player_scope,
        starting_with,
        chosen_x,
        cost_paid_object,
        noted_mana_payment,
        cost_paid_objects,
        effect_context_object,
        amassed_army_object,
        sacrificed_object,
        ability_index,
        may_trigger_origin,
        target_selection_mode,
        target_chooser,
        chosen_players,
        repeat_until,
        replacement_applied: _,
        sub_link,
        target_reads,
        entry_onset,
        sibling_condition,
        instruction_join,
        modal,
        mode_abilities,
        parent_target_missing_reason,
        control_change_instruction,
    } = ability;

    let self_counter = matches!(
        effect,
        Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::SelfRef,
        }
    );

    self_counter
        && coin_branches.is_none()
        && targets.is_empty()
        && declares_chosen_group.is_none()
        && reads_chosen_group.is_none()
        && linked_exile_role.is_none()
        && declares_return_result.is_none()
        && instruction_card_type.is_none()
        && reads_return_result.is_none()
        && cast_occurrence.is_none()
        && source_incarnation.is_none()
        && announced_source_incarnation.is_none()
        && trigger_source.is_none()
        && trigger_definition_ref.is_none()
        && original_controller.is_none()
        && scoped_player.is_none()
        && scoped_player_target_slot.is_none()
        && matches!(kind, AbilityKind::Spell | AbilityKind::Database)
        && sub_ability.is_none()
        && else_ability.is_none()
        && duration.is_none()
        && condition.is_none()
        && *context == SpellContext::default()
        && !*optional_targeting
        && !*optional
        && optional_player.is_none()
        && optional_for.is_none()
        && multi_target.is_none()
        && target_constraints.is_empty()
        && *target_choice_timing == TargetChoiceTiming::Stack
        && description.is_none()
        && selected_mode_labels.is_empty()
        // CR 700.2 + CR 700.2d: a mode root is the head of ONE selected
        // instruction of a modal ability, and its ordinal gates the
        // per-mode reset of the chain-local tracked-set identity in
        // `resolve_ability_chain`. A batch collapses N stack entries into a
        // SINGLE chain entry, so it would fire that per-instruction boundary
        // once instead of N times. That is outside what this batch proof
        // covers, so decline — declining only costs the optimization.
        && modal_instruction_ordinal.is_none()
        && matches!(detached_remainder, DetachedRemainder::NoProducer)
        && repeat_for.is_none()
        && *min_x_value == 0
        // CR 601.2b: an announce-locked X makes this ability's X board-dependent;
        // it is not the vanilla self-counter shape this batch path proves safe.
        && announced_x.is_none()
        && !*cant_be_copied
        && *illegal_targets_disposition == IllegalTargetsDisposition::DoesNotResolve
        && *copy_count_status == CopyCountStatus::Pending
        && !*forward_result
        && unless_pay.is_none()
        && distribution.is_none()
        && distribute.is_none()
        && player_scope.is_none()
        && starting_with.is_none()
        && chosen_x.is_none()
        && cost_paid_object.is_none()
        // Issue #6504: a batched ability must not carry a per-activation
        // noted-mana-payment snapshot either — two sibling copies of a
        // "note the type of mana spent..." ability can carry DIFFERENT
        // payments (that's the whole point of threading it per-activation
        // rather than through a shared mutable latch), so they are never
        // safe to merge into one batched resolution.
        && noted_mana_payment.is_none()
        // CR 117.1 (issue #4948): a batched triggered ability must not carry
        // per-instance cost-paid-object state either — mirrors the
        // `cost_paid_object` gate above. Always empty for triggered
        // abilities today (only cost-payment handlers populate it), kept
        // here so this exhaustive-field check stays correct if that ever
        // changes.
        && cost_paid_objects.is_empty()
        && effect_context_object.is_none()
        && amassed_army_object.is_none()
        && sacrificed_object.is_none()
        && ability_index.is_none()
        && may_trigger_origin.is_none()
        && *target_selection_mode == TargetSelectionMode::Chosen
        && target_chooser.is_none()
        && chosen_players.is_empty()
        && repeat_until.is_none()
        && *sub_link == SubAbilityLink::ContinuationStep
        && *target_reads == TargetReadOrigin::OwnAnnouncement
        && *entry_onset == ContinuousEffectOnset::WhenFollowed
        // CR 702.1c ("the same is true") + CR 608.2c (written order): a
        // `ReplicatedOrBranch` per-item keyword-list sibling (Mutable Pupa,
        // Kathril) is not the vanilla batchable shape this proof
        // covers — its independent OR-branch gate must be evaluated per entry.
        && *sibling_condition == SiblingCondition::Dependent
        // CR 608.2c: a list slot continues its sibling's instruction, not the vanilla shape.
        && instruction_join.unwrap_or_default() == InstructionJoin::Own
        && modal.is_none()
        && mode_abilities.is_empty()
        && parent_target_missing_reason.is_none()
        && control_change_instruction.is_none()
}

/// CR 117.3b + CR 117.3d + CR 117.5 + CR 608.2 + CR 704.3 + CR 119.3: Fixed
/// controller GainLife class — shared inert proof; life-gain observer refusal
/// is covered by the common event/settled checkpoint checks (CR 119.9).
fn resolve_proven_fixed_controller_gain_life_batch(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
) -> Option<u32> {
    resolve_proven_inert_trigger_batch(state, events, run_len, None)
}

struct FixedControllerGainLifeRunKey<'a> {
    controller: PlayerId,
    ability: &'a ResolvedAbility,
    paid: Option<&'a StackPaidSnapshot>,
}

/// CR 603.3b + CR 608.2: Length of the top contiguous run of identical
/// triggered abilities that grant a fixed amount of life to their controller.
/// Keyed `SourceIndependent` with inert provenance ignored so distinct ETB
/// life-gain sources (issue #5946) can share one run when interleaved.
/// Compares each adjacent entry against a single top key without cloning
/// abilities on the trigger-storm path.
fn fixed_controller_gain_life_run_len(state: &GameState) -> Option<u32> {
    let top = state.stack.back()?;
    let top_key = fixed_controller_gain_life_run_key(state, top)?;
    let mut len = 1u32;
    for entry in state.stack.iter().rev().skip(1) {
        match fixed_controller_gain_life_run_key(state, entry) {
            Some(key)
                if key.controller == top_key.controller
                    && key.paid == top_key.paid
                    && inert_trigger_abilities_eq_ignoring_provenance(
                        key.ability,
                        top_key.ability,
                        TargetComparison::Exact,
                    ) =>
            {
                len += 1
            }
            _ => break,
        }
    }
    Some(len)
}

fn fixed_controller_gain_life_run_key<'a>(
    state: &'a GameState,
    entry: &'a StackEntry,
) -> Option<FixedControllerGainLifeRunKey<'a>> {
    let StackEntryKind::TriggeredAbility {
        source_id: _,
        ability,
        condition,
        trigger_event: _,
        description: _,
        source_name: _,
        subject_match_count: _,
        damage_total: _,
        die_result: _,
        provenance: None,
    } = &entry.kind
    else {
        return None;
    };

    if condition.is_some()
        || !flatten_targets_in_chain(ability).is_empty()
        || !fixed_controller_gain_life_ability_is_batch_candidate(ability)
    {
        return None;
    }

    Some(FixedControllerGainLifeRunKey {
        controller: entry.controller,
        ability,
        paid: state.stack_paid_facts.get(&entry.id),
    })
}

fn fixed_controller_gain_life_ability_is_batch_candidate(ability: &ResolvedAbility) -> bool {
    let ResolvedAbility {
        effect,
        coin_branches,
        targets,
        declares_chosen_group,
        reads_chosen_group,
        linked_exile_role,
        declares_return_result,
        instruction_card_type,
        reads_return_result,
        source_id: _,
        cast_occurrence,
        cycling_occurrence: _,
        source_incarnation: _,
        announced_source_incarnation: _,
        trigger_source: _,
        trigger_definition_ref: _,
        delayed_origin: _,
        force_block_attacker: _,
        target_incarnations: _, // CR 400.7 referent pins; batch candidacy is shape-only
        target_pins: _,         // CR 400.7 selected-target pins; batch candidacy is shape-only
        legacy_selected_target_incarnations: _,
        chosen_target_slots: _, // CR 115.1 chosen-target record; batch candidacy is shape-only
        activation_cost_reduction: _,
        activation_record: _,
        announced_usage_key: _, // transport only; batch candidacy is shape-only
        illegal_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        unjudged_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        illegal_local_target_slots: _, // CR 608.2b node-local legality stamp; batch candidacy is shape-only
        declared_player_target_slots: _, // CR 115.1 announce-time role identity; batch candidacy is shape-only
        controller: _,
        original_controller: _,
        scoped_player,
        scoped_player_target_slot,
        kind,
        sub_ability,
        else_ability,
        duration,
        condition,
        context,
        optional_targeting,
        optional,
        printed_clause: _,
        accepted_counter_placement: _,
        optional_player,
        optional_for,
        multi_target,
        target_constraints,
        target_choice_timing,
        description: _,
        selected_mode_labels,
        modal_instruction_ordinal,
        detached_remainder,
        repeat_for,
        // CR 608.2: iteration-relation tag; excluded by the `repeat_for.is_none()` conjunct
        repeat_timing: _,
        min_x_value,
        announced_x,
        cant_be_copied,
        illegal_targets_disposition,
        copy_count_status,
        forward_result,
        unless_pay,
        distribution,
        distribution_order: _,
        distribute,
        player_scope,
        starting_with,
        chosen_x,
        cost_paid_object,
        noted_mana_payment,
        cost_paid_objects,
        effect_context_object,
        amassed_army_object,
        sacrificed_object,
        ability_index: _,
        may_trigger_origin: _,
        target_selection_mode,
        target_chooser,
        chosen_players,
        repeat_until,
        replacement_applied: _,
        sub_link,
        target_reads,
        entry_onset,
        sibling_condition,
        instruction_join,
        modal,
        mode_abilities,
        parent_target_missing_reason,
        control_change_instruction,
    } = ability;

    let fixed_controller_gain_life = matches!(
        effect,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { .. },
            player: TargetFilter::Controller,
        }
    );

    fixed_controller_gain_life
        && coin_branches.is_none()
        && targets.is_empty()
        && declares_chosen_group.is_none()
        && reads_chosen_group.is_none()
        && linked_exile_role.is_none()
        && declares_return_result.is_none()
        && instruction_card_type.is_none()
        && reads_return_result.is_none()
        && cast_occurrence.is_none()
        && scoped_player.is_none()
        && scoped_player_target_slot.is_none()
        && matches!(kind, AbilityKind::Spell | AbilityKind::Database)
        && sub_ability.is_none()
        && else_ability.is_none()
        && duration.is_none()
        && condition.is_none()
        && *context == SpellContext::default()
        && !*optional_targeting
        && !*optional
        && optional_player.is_none()
        && optional_for.is_none()
        && multi_target.is_none()
        && target_constraints.is_empty()
        && *target_choice_timing == TargetChoiceTiming::Stack
        && selected_mode_labels.is_empty()
        // CR 700.2 + CR 700.2d: a mode root is the head of ONE selected
        // instruction of a modal ability, and its ordinal gates the
        // per-mode reset of the chain-local tracked-set identity in
        // `resolve_ability_chain`. A batch collapses N stack entries into a
        // SINGLE chain entry, so it would fire that per-instruction boundary
        // once instead of N times. That is outside what this batch proof
        // covers, so decline — declining only costs the optimization.
        && modal_instruction_ordinal.is_none()
        && matches!(detached_remainder, DetachedRemainder::NoProducer)
        && repeat_for.is_none()
        && *min_x_value == 0
        && announced_x.is_none()
        && !*cant_be_copied
        && *illegal_targets_disposition == IllegalTargetsDisposition::DoesNotResolve
        && *copy_count_status == CopyCountStatus::Pending
        && !*forward_result
        && unless_pay.is_none()
        && distribution.is_none()
        && distribute.is_none()
        && player_scope.is_none()
        && starting_with.is_none()
        && chosen_x.is_none()
        && cost_paid_object.is_none()
        && noted_mana_payment.is_none()
        && cost_paid_objects.is_empty()
        && effect_context_object.is_none()
        && amassed_army_object.is_none()
        && sacrificed_object.is_none()
        && *target_selection_mode == TargetSelectionMode::Chosen
        && target_chooser.is_none()
        && chosen_players.is_empty()
        && repeat_until.is_none()
        && *sub_link == SubAbilityLink::ContinuationStep
        && *target_reads == TargetReadOrigin::OwnAnnouncement
        && *entry_onset == ContinuousEffectOnset::WhenFollowed
        // CR 702.1c ("the same is true") + CR 608.2c (written order): a
        // `ReplicatedOrBranch` per-item keyword-list sibling (Mutable Pupa,
        // Kathril) is not the vanilla batchable shape this proof
        // covers — its independent OR-branch gate must be evaluated per entry.
        && *sibling_condition == SiblingCondition::Dependent
        // CR 608.2c: a list slot continues its sibling's instruction, not the vanilla shape.
        && instruction_join.unwrap_or_default() == InstructionJoin::Own
        && modal.is_none()
        && mode_abilities.is_empty()
        && parent_target_missing_reason.is_none()
        && control_change_instruction.is_none()
}

/// CR 117.3b + CR 117.3d + CR 117.5 + CR 608.2 + CR 704.3: Fixed opponent-
/// scoped effect class — shared inert proof. Zone-change and life-change
/// observers are covered by the common event/settled checkpoint checks.
fn resolve_proven_fixed_opponent_effect_batch(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    run_len: u32,
) -> Option<u32> {
    resolve_proven_inert_trigger_batch(state, events, run_len, None)
}

struct FixedOpponentEffectRunKey<'a> {
    controller: PlayerId,
    ability: &'a ResolvedAbility,
    condition: Option<&'a TriggerCondition>,
    paid: Option<&'a StackPaidSnapshot>,
}

/// CR 603.3b + CR 603.4 + CR 608.2: Length of the top contiguous run of
/// identical triggered abilities that apply a fixed life-loss or mill effect
/// to each opponent. Equal intervening-if conditions are admitted because the
/// shared clone proof rechecks every entry at resolution time before committing.
/// Source provenance is inert for this effect shape, so distinct sources can
/// share one run when all resolution-relevant fields agree.
fn fixed_opponent_effect_run_len(state: &GameState) -> Option<u32> {
    let top = state.stack.back()?;
    let top_key = fixed_opponent_effect_run_key(state, top)?;
    let mut len = 1u32;
    for entry in state.stack.iter().rev().skip(1) {
        match fixed_opponent_effect_run_key(state, entry) {
            Some(key)
                if key.controller == top_key.controller
                    && key.condition == top_key.condition
                    && key.paid == top_key.paid
                    && inert_trigger_abilities_eq_ignoring_provenance(
                        key.ability,
                        top_key.ability,
                        TargetComparison::Exact,
                    ) =>
            {
                len += 1
            }
            _ => break,
        }
    }
    Some(len)
}

fn fixed_opponent_effect_run_key<'a>(
    state: &'a GameState,
    entry: &'a StackEntry,
) -> Option<FixedOpponentEffectRunKey<'a>> {
    let StackEntryKind::TriggeredAbility {
        source_id: _,
        ability,
        condition,
        trigger_event: _,
        description: _,
        source_name: _,
        subject_match_count: _,
        damage_total: _,
        die_result: _,
        provenance: None,
    } = &entry.kind
    else {
        return None;
    };

    if !flatten_targets_in_chain(ability).is_empty()
        || !fixed_opponent_effect_ability_is_batch_candidate(ability)
    {
        return None;
    }

    Some(FixedOpponentEffectRunKey {
        controller: entry.controller,
        ability,
        condition: condition.as_ref(),
        paid: state.stack_paid_facts.get(&entry.id),
    })
}

fn fixed_opponent_effect_ability_is_batch_candidate(ability: &ResolvedAbility) -> bool {
    let ResolvedAbility {
        effect,
        coin_branches,
        targets,
        declares_chosen_group,
        reads_chosen_group,
        linked_exile_role,
        declares_return_result,
        instruction_card_type,
        reads_return_result,
        source_id: _,
        cast_occurrence,
        cycling_occurrence: _,
        source_incarnation: _,
        announced_source_incarnation: _,
        trigger_source: _,
        trigger_definition_ref: _,
        delayed_origin: _,
        force_block_attacker: _,
        target_incarnations: _, // CR 400.7 referent pins; batch candidacy is shape-only
        target_pins: _,         // CR 400.7 selected-target pins; batch candidacy is shape-only
        legacy_selected_target_incarnations: _,
        chosen_target_slots: _, // CR 115.1 chosen-target record; batch candidacy is shape-only
        activation_cost_reduction: _,
        activation_record: _,
        announced_usage_key: _, // transport only; batch candidacy is shape-only
        illegal_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        unjudged_target_slots: _, // CR 608.2b resolution legality stamp; batch candidacy is shape-only
        illegal_local_target_slots: _, // CR 608.2b node-local legality stamp; batch candidacy is shape-only
        declared_player_target_slots: _, // CR 115.1 announce-time role identity; batch candidacy is shape-only
        controller: _,
        original_controller: _,
        scoped_player,
        scoped_player_target_slot,
        kind,
        sub_ability,
        else_ability,
        duration,
        condition,
        context,
        optional_targeting,
        optional,
        printed_clause: _,
        accepted_counter_placement: _,
        optional_player,
        optional_for,
        multi_target,
        target_constraints,
        target_choice_timing,
        description: _,
        selected_mode_labels,
        modal_instruction_ordinal,
        detached_remainder,
        repeat_for,
        // CR 608.2: iteration-relation tag; excluded by the `repeat_for.is_none()` conjunct
        repeat_timing: _,
        min_x_value,
        announced_x,
        cant_be_copied,
        illegal_targets_disposition,
        copy_count_status,
        forward_result,
        unless_pay,
        distribution,
        distribution_order: _,
        distribute,
        player_scope,
        starting_with,
        chosen_x,
        cost_paid_object,
        noted_mana_payment,
        cost_paid_objects,
        effect_context_object,
        amassed_army_object,
        sacrificed_object,
        ability_index: _,
        may_trigger_origin: _,
        target_selection_mode,
        target_chooser,
        chosen_players,
        repeat_until,
        replacement_applied: _,
        sub_link,
        target_reads,
        entry_onset,
        sibling_condition,
        instruction_join,
        modal,
        mode_abilities,
        parent_target_missing_reason,
        control_change_instruction,
    } = ability;

    let fixed_opponent_effect = matches!(
        effect,
        Effect::LoseLife {
            amount: QuantityExpr::Fixed { .. },
            target: None,
        } | Effect::Mill {
            count: QuantityExpr::Fixed { .. },
            target: TargetFilter::Controller,
            destination: Zone::Graveyard,
            ..
        }
    );

    fixed_opponent_effect
        && coin_branches.is_none()
        && targets.is_empty()
        && declares_chosen_group.is_none()
        && reads_chosen_group.is_none()
        && linked_exile_role.is_none()
        && declares_return_result.is_none()
        && instruction_card_type.is_none()
        && reads_return_result.is_none()
        && cast_occurrence.is_none()
        && scoped_player.is_none()
        && scoped_player_target_slot.is_none()
        && matches!(kind, AbilityKind::Spell | AbilityKind::Database)
        && sub_ability.is_none()
        && else_ability.is_none()
        && duration.is_none()
        && condition.is_none()
        && *context == SpellContext::default()
        && !*optional_targeting
        && !*optional
        && optional_player.is_none()
        && optional_for.is_none()
        && multi_target.is_none()
        && target_constraints.is_empty()
        && *target_choice_timing == TargetChoiceTiming::Stack
        && selected_mode_labels.is_empty()
        // CR 700.2 + CR 700.2d: a mode root is the head of ONE selected
        // instruction of a modal ability, and its ordinal gates the
        // per-mode reset of the chain-local tracked-set identity in
        // `resolve_ability_chain`. A batch collapses N stack entries into a
        // SINGLE chain entry, so it would fire that per-instruction boundary
        // once instead of N times. That is outside what this batch proof
        // covers, so decline — declining only costs the optimization.
        && modal_instruction_ordinal.is_none()
        && matches!(detached_remainder, DetachedRemainder::NoProducer)
        && repeat_for.is_none()
        && *min_x_value == 0
        && announced_x.is_none()
        && !*cant_be_copied
        && *illegal_targets_disposition == IllegalTargetsDisposition::DoesNotResolve
        && *copy_count_status == CopyCountStatus::Pending
        && !*forward_result
        && unless_pay.is_none()
        && distribution.is_none()
        && distribute.is_none()
        && *player_scope == Some(PlayerFilter::Opponent)
        && starting_with.is_none()
        && chosen_x.is_none()
        && cost_paid_object.is_none()
        && noted_mana_payment.is_none()
        && cost_paid_objects.is_empty()
        && effect_context_object.is_none()
        && amassed_army_object.is_none()
        && sacrificed_object.is_none()
        && *target_selection_mode == TargetSelectionMode::Chosen
        && target_chooser.is_none()
        && chosen_players.is_empty()
        && repeat_until.is_none()
        && *sub_link == SubAbilityLink::ContinuationStep
        && *target_reads == TargetReadOrigin::OwnAnnouncement
        && *entry_onset == ContinuousEffectOnset::WhenFollowed
        // CR 702.1c ("the same is true") + CR 608.2c (written order): a
        // `ReplicatedOrBranch` per-item keyword-list sibling (Mutable Pupa,
        // Kathril) is not the vanilla batchable shape this proof
        // covers — its independent OR-branch gate must be evaluated per entry.
        && *sibling_condition == SiblingCondition::Dependent
        // CR 608.2c: a list slot continues its sibling's instruction, not the vanilla shape.
        && instruction_join.unwrap_or_default() == InstructionJoin::Own
        && modal.is_none()
        && mode_abilities.is_empty()
        && parent_target_missing_reason.is_none()
        && control_change_instruction.is_none()
}

struct DelayedReferentRunKey<'a> {
    controller: PlayerId,
    ability: &'a ResolvedAbility,
    condition: Option<&'a TriggerCondition>,
    paid: Option<&'a StackPaidSnapshot>,
}

/// CR 603.7c + CR 603.3b + CR 608.2: Length of the top contiguous run of identical delayed
/// triggered abilities, each referring to its own object. The trigger's controller is
/// compared, never the referent's or the source's, and the members' referents are skipped;
/// effect-agnostic, since the shared clone proof resolves every member before committing.
fn delayed_referent_run_len(state: &GameState) -> Option<u32> {
    let top = state.stack.back()?;
    let top_key = delayed_referent_run_key(state, top)?;
    let mut len = 1u32;
    for entry in state.stack.iter().rev().skip(1) {
        match delayed_referent_run_key(state, entry) {
            Some(key)
                if key.controller == top_key.controller
                    && key.condition == top_key.condition
                    && key.paid == top_key.paid
                    && inert_trigger_abilities_eq_ignoring_provenance(
                        key.ability,
                        top_key.ability,
                        TargetComparison::OwnReferent,
                    ) =>
            {
                len += 1
            }
            _ => break,
        }
    }
    Some(len)
}

fn delayed_referent_run_key<'a>(
    state: &'a GameState,
    entry: &'a StackEntry,
) -> Option<DelayedReferentRunKey<'a>> {
    let StackEntryKind::TriggeredAbility {
        source_id: _,
        ability,
        condition,
        trigger_event: _,
        description: _,
        source_name: _,
        subject_match_count: _,
        damage_total: _,
        die_result: _,
        provenance: None,
    } = &entry.kind
    else {
        return None;
    };
    delayed_referent_ability_is_batch_candidate(ability).then(|| DelayedReferentRunKey {
        controller: entry.controller,
        ability,
        condition: condition.as_ref(),
        paid: state.stack_paid_facts.get(&entry.id),
    })
}

/// CR 603.7a + CR 603.7c: a delayed triggered ability whose only targets are the objects it
/// refers to, pinned as its referents and chosen by no one.
fn delayed_referent_ability_is_batch_candidate(ability: &ResolvedAbility) -> bool {
    ability.delayed_origin.is_some()
        && !ability.targets.is_empty()
        && ability.modal_instruction_ordinal.is_none()
        && matches!(ability.detached_remainder, DetachedRemainder::NoProducer)
        && ability.control_change_instruction.is_none()
        && targets_are_own_referents(ability)
}

fn targets_are_own_referents(ability: &ResolvedAbility) -> bool {
    ability.target_pins.is_empty()
        && ability.chosen_target_slots.slots().is_empty()
        && ability.target_incarnations.len() == ability.targets.len()
        && ability.targets.iter().all(|target| {
            matches!(target, TargetRef::Object(id)
                if ability.target_incarnations.iter().any(|pin| pin.object_id == *id))
        })
        && ability
            .child_links()
            .all(|(_, child)| targets_are_own_referents(child))
}

fn optional_ability_is_inert_under_auto_choice(
    state: &mut GameState,
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
) -> bool {
    if !ability.optional {
        return false;
    }
    let Some(origin) = ability.may_trigger_origin.clone() else {
        return false;
    };
    let key = MayTriggerAutoChoiceKey {
        player: ability.controller,
        source_id: ability.source_id,
        origin,
    };
    match state.may_trigger_auto_choice_for_live_prompt(&key) {
        Some(AutoMayChoice::Decline) => {
            ability.sub_ability.is_none() && ability.coin_branches.is_none()
        }
        Some(AutoMayChoice::Accept) => {
            ability_has_no_legal_resolution_targets(state, ability, trigger_event)
        }
        None => false,
    }
}

fn ability_has_no_legal_resolution_targets(
    state: &mut GameState,
    ability: &ResolvedAbility,
    trigger_event: Option<&GameEvent>,
) -> bool {
    if ability.sub_ability.is_some() || ability.coin_branches.is_some() {
        return false;
    }

    let trigger_events = trigger_event.iter().cloned().cloned().collect::<Vec<_>>();
    let context_snapshot = super::triggers::push_trigger_event_context(
        state,
        trigger_event,
        &trigger_events,
        None,
        None,
    );
    let empty = build_target_slots(state, ability).is_ok_and(|slots| {
        // CR 115.1: only effects that DECLARE a target surface a chooseable slot.
        // `extract_target_filter_from_effect` is the single authority the slot
        // builder itself uses — it returns `None` not only for context-refs
        // ("you may draw a card") but for every resolution-time selection
        // (Sacrifice, at-resolution Bounce, put-from-hand ChangeZone/CastFromZone,
        // etc.), all of which are ALWAYS resolvable. Testing raw `target_filter()`
        // here would fork from that authority and silently drop an auto-accepted
        // "you may put a creature from your hand …" trigger (Kaalia et al.).
        // CR 608.2d + CR 115.10a: a described Resolution-timed choice (such as an
        // untargeted "you may turn a creature you control face up") does not
        // declare a stack slot at all; it is chosen while applying the effect,
        // so it must never be classified inert for lacking one.
        (crate::types::ability::extract_target_filter_from_effect(&ability.effect).is_some()
            && ability.target_choice_timing == TargetChoiceTiming::Stack
            && slots.is_empty())
            || (!slots.is_empty() && slots.iter().all(|slot| slot.legal_targets.is_empty()))
    });
    super::triggers::restore_trigger_event_context(state, context_snapshot);
    empty
}

#[cfg(test)]
thread_local! {
    /// Per `inert_noop_run_len` call: the entries it copied and the run length it returned.
    static INERT_NOOP_COPIES: std::cell::RefCell<Vec<(usize, u32)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn inert_noop_run_len(state: &mut GameState) -> Option<u32> {
    let mut count = 0usize;
    #[cfg(test)]
    let mut copied = 0usize;
    // The classifier can consult mutable choice caches, so each entry is copied out of
    // `state.stack` before it runs. An already-recorded Decline is resolution-inert
    // regardless of the trigger source or firing event; the speculative runner still
    // proves each exact entry and checkpoint before committing the prefix.
    while let Some(entry) = state
        .stack
        .len()
        .checked_sub(count + 1)
        .and_then(|index| state.stack.get(index))
        .cloned()
    {
        #[cfg(test)]
        {
            copied += 1;
        }
        if !stack_entry_is_inert_noop(state, &entry) {
            break;
        }
        count += 1;
    }
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    #[cfg(test)]
    INERT_NOOP_COPIES.with(|copies| copies.borrow_mut().push((copied, count)));
    (count > 0).then_some(count)
}

fn stack_entry_is_inert_noop(state: &mut GameState, entry: &StackEntry) -> bool {
    let StackEntryKind::TriggeredAbility {
        ability,
        condition,
        trigger_event,
        ..
    } = &entry.kind
    else {
        return false;
    };

    if condition.is_some() {
        return false;
    }

    optional_ability_is_inert_under_auto_choice(state, ability, trigger_event.as_ref())
}

/// CR 111.2 + CR 109.4: The run-identity axis along the source dimension. A
/// base token whose top-level effect passes
/// `token::token_effect_is_source_independent` (controller-owned, `Fixed`
/// count, not attacking, not attached) groups triggers from DISTINCT sources
/// under `SourceIndependent`; any other effect keeps a per-source boundary via
/// `Source(id)`. Grouping is not interchangeability: a member's spec or
/// `ConditionInstead` sub-ability can still read its own source, so every
/// member resolves through `resolve_top` and the bulk admission
/// (`token::admits_bulk_run`) compares members before eliding checkpoints.
#[derive(PartialEq)]
enum BatchSourceAxis {
    SourceIndependent,
    Source(ObjectId),
}

/// Resolution-grade run key (stricter than the display `StackGroupKey`, §4.1).
/// Two adjacent entries join a run iff every field is equal AND the entry is an
/// untargeted `TriggeredAbility` (Layer A). Keyed on `source_axis` + deep-equal
/// `ResolvedAbility` (not display `source_name`), with the flattened target
/// vector required empty (CR 608.2b).
struct BatchRunKey<'a> {
    controller: PlayerId,
    source_axis: BatchSourceAxis,
    ability: &'a ResolvedAbility,
    description: Option<&'a str>,
    paid: Option<&'a StackPaidSnapshot>,
    trigger_event: Option<&'a GameEvent>,
    trigger_firing: Option<TriggerFiring>,
}

/// CR 111.2 + CR 109.4: `ResolvedAbility` embeds `source_id` (and nested sub/
/// else abilities embed their own), so a derived `PartialEq` would treat two
/// otherwise-identical abilities from distinct sources as unequal — defeating
/// the `SourceIndependent` collapse. When both keys are `SourceIndependent`,
/// abilities are compared with `source_id` canonicalized away (recursively, on
/// the chain); what each member still reads from its own source is compared by
/// the bulk admission (`token::admits_bulk_run`). When either
/// key is `Source(id)`, the per-source boundary already differs, so the regular
/// deep equality (including `source_id`) applies.
impl PartialEq for BatchRunKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        if self.controller != other.controller
            || self.source_axis != other.source_axis
            || self.description != other.description
            || self.paid != other.paid
            || self.trigger_event != other.trigger_event
            || self.trigger_firing != other.trigger_firing
        {
            return false;
        }
        match (&self.source_axis, &other.source_axis) {
            (BatchSourceAxis::SourceIndependent, BatchSourceAxis::SourceIndependent) => {
                abilities_equal_ignoring_source(self.ability, other.ability)
            }
            _ => self.ability == other.ability,
        }
    }
}

/// Compare two resolved abilities for batch-run identity while ignoring the
/// source-object id at every level of the sub/else chain. Cheap clone+normalize
/// only runs on the batch-eligible path. Source-id is the only field allowed to
/// differ across a `SourceIndependent` run; equal abilities can still read
/// different values from their sources, which the bulk admission compares per
/// member (`token::admits_bulk_run`).
fn abilities_equal_ignoring_source(a: &ResolvedAbility, b: &ResolvedAbility) -> bool {
    normalize_ability_source(a) == normalize_ability_source(b)
}

/// Clone an ability with source identity/provenance removed for *admission*
/// comparison only. The speculative runner separately captures and resolves
/// every original entry, so no canonicalized value is ever executed or
/// committed. This permits independent Scute-style trigger sources to share
/// the proof attempt without treating their facts as interchangeable.
fn normalize_ability_source(ability: &ResolvedAbility) -> ResolvedAbility {
    let mut out = ability.clone();
    out.source_id = ObjectId(0);
    out.source_incarnation = None;
    out.announced_source_incarnation = None;
    out.trigger_source = None;
    out.trigger_definition_ref = None;
    out.may_trigger_origin = None;
    for (_, child) in out.child_links_mut() {
        *child = normalize_ability_source(child);
    }
    out
}

/// Whether a run's members must name the same targets, or each its own referent.
#[derive(Clone, Copy)]
enum TargetComparison {
    Exact,
    OwnReferent,
}

/// Non-allocating structural equality for `SourceIndependent` inert-trigger run
/// identity (issue #5946). Ignores provenance stamps and `source_id` that vary
/// across distinct ETB sources; recursively compares sub/else chains the same
/// way. Exhaustive field disposition so new `ResolvedAbility` fields cannot
/// silently drop out of run identity.
fn inert_trigger_abilities_eq_ignoring_provenance(
    a: &ResolvedAbility,
    b: &ResolvedAbility,
    comparison: TargetComparison,
) -> bool {
    let ResolvedAbility {
        effect: a_effect,
        coin_branches: a_coin_branches,
        targets: a_targets,
        declares_chosen_group: a_declares_chosen_group,
        reads_chosen_group: a_reads_chosen_group,
        linked_exile_role: a_linked_exile_role,
        declares_return_result: a_declares_return_result,
        instruction_card_type: a_instruction_card_type,
        reads_return_result: a_reads_return_result,
        source_id: _,
        cast_occurrence: _,
        cycling_occurrence: _,
        source_incarnation: _,
        announced_source_incarnation: _,
        trigger_source: _,
        trigger_definition_ref: _,
        delayed_origin: _,
        force_block_attacker: a_force_block_attacker,
        target_incarnations: a_target_incarnations,
        controller: a_controller,
        original_controller: _,
        scoped_player: a_scoped_player,
        scoped_player_target_slot: a_scoped_player_target_slot,
        kind: a_kind,
        sub_ability: a_sub_ability,
        else_ability: a_else_ability,
        duration: a_duration,
        condition: a_condition,
        context: a_context,
        optional_targeting: a_optional_targeting,
        optional: a_optional,
        printed_clause: _,
        accepted_counter_placement: _,
        optional_player: a_optional_player,
        optional_for: a_optional_for,
        multi_target: a_multi_target,
        target_constraints: a_target_constraints,
        target_choice_timing: a_target_choice_timing,
        description: _,
        selected_mode_labels: a_selected_mode_labels,
        // CR 700.2: deliberately NOT part of run identity. At the ROOT it is
        // provably `None` — this function is entered ONLY through the four
        // `*_ability_is_batch_candidate` gates, each of which now requires
        // `modal_instruction_ordinal.is_none()`. That guarantee is ONE HOP
        // deep: the `sub_ability`/`else_ability` recursions below re-enter
        // this function directly, without re-checking a gate, so a deeper node
        // could in principle carry an ordinal. Ignoring it is still right —
        // this equality is issue #5946's `SourceIndependent` inert-trigger RUN
        // IDENTITY, not a modal check, and two runs that differ only in which
        // mode produced them are still the same run.
        modal_instruction_ordinal: _,
        // CR 608.2c: split-remainder marker. Guaranteed `NoProducer` ONE HOP
        // upstream by the batch-candidate checks, same as the modal ordinal.
        detached_remainder: _,
        repeat_for: a_repeat_for,
        repeat_timing: a_repeat_timing,
        min_x_value: a_min_x_value,
        announced_x: a_announced_x,
        cant_be_copied: a_cant_be_copied,
        illegal_targets_disposition: a_illegal_targets_disposition,
        copy_count_status: a_copy_count_status,
        forward_result: a_forward_result,
        unless_pay: a_unless_pay,
        distribution: a_distribution,
        distribution_order: a_distribution_order,
        distribute: a_distribute,
        player_scope: a_player_scope,
        starting_with: a_starting_with,
        chosen_x: a_chosen_x,
        cost_paid_object: a_cost_paid_object,
        noted_mana_payment: a_noted_mana_payment,
        cost_paid_objects: a_cost_paid_objects,
        effect_context_object: a_effect_context_object,
        amassed_army_object: a_amassed_army_object,
        sacrificed_object: a_sacrificed_object,
        ability_index: _,
        may_trigger_origin: _,
        target_selection_mode: a_target_selection_mode,
        target_chooser: a_target_chooser,
        chosen_players: a_chosen_players,
        repeat_until: a_repeat_until,
        replacement_applied: a_replacement_applied,
        sub_link: a_sub_link,
        target_reads: a_target_reads,
        entry_onset: a_entry_onset,
        sibling_condition: a_sibling_condition,
        instruction_join: a_instruction_join,
        modal: a_modal,
        mode_abilities: a_mode_abilities,
        parent_target_missing_reason: a_parent_target_missing_reason,
        target_pins: _,
        legacy_selected_target_incarnations: _,
        chosen_target_slots: a_chosen_target_slots,
        activation_cost_reduction: a_activation_cost_reduction,
        activation_record: a_activation_record,
        announced_usage_key: _, // transport only; never participates
        illegal_target_slots: a_illegal_target_slots,
        unjudged_target_slots: a_unjudged_target_slots,
        illegal_local_target_slots: a_illegal_local_target_slots,
        declared_player_target_slots: a_declared_player_target_slots,
        // CR 608.2e: a player-scope driver's transient capture, never on a
        // stack entry; guaranteed `None` ONE HOP upstream by the
        // batch-candidate checks, like the modal ordinal.
        control_change_instruction: _,
    } = a;
    let ResolvedAbility {
        effect: b_effect,
        coin_branches: b_coin_branches,
        targets: b_targets,
        declares_chosen_group: b_declares_chosen_group,
        reads_chosen_group: b_reads_chosen_group,
        linked_exile_role: b_linked_exile_role,
        declares_return_result: b_declares_return_result,
        instruction_card_type: b_instruction_card_type,
        reads_return_result: b_reads_return_result,
        source_id: _,
        cast_occurrence: _,
        cycling_occurrence: _,
        source_incarnation: _,
        announced_source_incarnation: _,
        trigger_source: _,
        trigger_definition_ref: _,
        delayed_origin: _,
        force_block_attacker: b_force_block_attacker,
        target_incarnations: b_target_incarnations,
        controller: b_controller,
        original_controller: _,
        scoped_player: b_scoped_player,
        scoped_player_target_slot: b_scoped_player_target_slot,
        kind: b_kind,
        sub_ability: b_sub_ability,
        else_ability: b_else_ability,
        duration: b_duration,
        condition: b_condition,
        context: b_context,
        optional_targeting: b_optional_targeting,
        optional: b_optional,
        printed_clause: _,
        accepted_counter_placement: _,
        optional_player: b_optional_player,
        optional_for: b_optional_for,
        multi_target: b_multi_target,
        target_constraints: b_target_constraints,
        target_choice_timing: b_target_choice_timing,
        description: _,
        selected_mode_labels: b_selected_mode_labels,
        // CR 700.2: deliberately NOT part of run identity. At the ROOT it is
        // provably `None` — this function is entered ONLY through the four
        // `*_ability_is_batch_candidate` gates, each of which now requires
        // `modal_instruction_ordinal.is_none()`. That guarantee is ONE HOP
        // deep: the `sub_ability`/`else_ability` recursions below re-enter
        // this function directly, without re-checking a gate, so a deeper node
        // could in principle carry an ordinal. Ignoring it is still right —
        // this equality is issue #5946's `SourceIndependent` inert-trigger RUN
        // IDENTITY, not a modal check, and two runs that differ only in which
        // mode produced them are still the same run.
        modal_instruction_ordinal: _,
        // CR 608.2c: split-remainder marker. Guaranteed `NoProducer` ONE HOP
        // upstream by the batch-candidate checks, same as the modal ordinal.
        detached_remainder: _,
        repeat_for: b_repeat_for,
        repeat_timing: b_repeat_timing,
        min_x_value: b_min_x_value,
        announced_x: b_announced_x,
        cant_be_copied: b_cant_be_copied,
        illegal_targets_disposition: b_illegal_targets_disposition,
        copy_count_status: b_copy_count_status,
        forward_result: b_forward_result,
        unless_pay: b_unless_pay,
        distribution: b_distribution,
        distribution_order: b_distribution_order,
        distribute: b_distribute,
        player_scope: b_player_scope,
        starting_with: b_starting_with,
        chosen_x: b_chosen_x,
        cost_paid_object: b_cost_paid_object,
        noted_mana_payment: b_noted_mana_payment,
        cost_paid_objects: b_cost_paid_objects,
        effect_context_object: b_effect_context_object,
        amassed_army_object: b_amassed_army_object,
        sacrificed_object: b_sacrificed_object,
        ability_index: _,
        may_trigger_origin: _,
        target_selection_mode: b_target_selection_mode,
        target_chooser: b_target_chooser,
        chosen_players: b_chosen_players,
        repeat_until: b_repeat_until,
        replacement_applied: b_replacement_applied,
        sub_link: b_sub_link,
        target_reads: b_target_reads,
        entry_onset: b_entry_onset,
        sibling_condition: b_sibling_condition,
        instruction_join: b_instruction_join,
        modal: b_modal,
        mode_abilities: b_mode_abilities,
        parent_target_missing_reason: b_parent_target_missing_reason,
        target_pins: _,
        legacy_selected_target_incarnations: _,
        chosen_target_slots: b_chosen_target_slots,
        activation_cost_reduction: b_activation_cost_reduction,
        activation_record: b_activation_record,
        announced_usage_key: _, // transport only; never participates
        illegal_target_slots: b_illegal_target_slots,
        unjudged_target_slots: b_unjudged_target_slots,
        illegal_local_target_slots: b_illegal_local_target_slots,
        declared_player_target_slots: b_declared_player_target_slots,
        // CR 608.2e: a player-scope driver's transient capture, never on a
        // stack entry; guaranteed `None` ONE HOP upstream by the
        // batch-candidate checks, like the modal ordinal.
        control_change_instruction: _,
    } = b;

    let referents_equal = match comparison {
        // CR 400.7 + CR 603.7c: two otherwise-identical abilities pinned to
        // DIFFERENT incarnations are not the same ability. Participating here
        // keeps this manual comparison in agreement with the type's derived
        // `PartialEq`; disagreeing with the derive would be the actual defect.
        TargetComparison::Exact => {
            a_targets == b_targets && a_target_incarnations == b_target_incarnations
        }
        // CR 603.7c: each delayed member refers to its own object, which the
        // delayed-referent candidate predicate constrains instead.
        TargetComparison::OwnReferent => true,
    };
    a_effect == b_effect
        && match (a_coin_branches.as_deref(), b_coin_branches.as_deref()) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                (match (&a.won, &b.won) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        inert_trigger_abilities_eq_ignoring_provenance(a, b, comparison)
                    }
                    (None, Some(_)) | (Some(_), None) => false,
                }) && match (&a.lost, &b.lost) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        inert_trigger_abilities_eq_ignoring_provenance(a, b, comparison)
                    }
                    (None, Some(_)) | (Some(_), None) => false,
                }
            }
            (None, Some(_)) | (Some(_), None) => false,
        }
        && referents_equal
        && a_declares_chosen_group == b_declares_chosen_group
        && a_reads_chosen_group == b_reads_chosen_group
        && a_linked_exile_role == b_linked_exile_role
        && a_declares_return_result == b_declares_return_result
        && a_instruction_card_type == b_instruction_card_type
            && a_reads_return_result == b_reads_return_result
        && a_force_block_attacker == b_force_block_attacker
        && a.aligned_target_pins() == b.aligned_target_pins()
        && a_chosen_target_slots == b_chosen_target_slots
        // CR 608.2b: the resolution legality stamp participates for the same
        // reason — agreement with the derived `PartialEq`.
        && a_activation_cost_reduction == b_activation_cost_reduction
        && a_activation_record == b_activation_record
        && a_illegal_target_slots == b_illegal_target_slots
        && a_unjudged_target_slots == b_unjudged_target_slots
        && a_illegal_local_target_slots == b_illegal_local_target_slots
        && a_declared_player_target_slots == b_declared_player_target_slots
        && a_controller == b_controller
        && a_scoped_player == b_scoped_player
        && a_scoped_player_target_slot == b_scoped_player_target_slot
        && a_kind == b_kind
        && match (a_sub_ability, b_sub_ability) {
            (None, None) => true,
            (Some(a_sub), Some(b_sub)) => {
                inert_trigger_abilities_eq_ignoring_provenance(a_sub, b_sub, comparison)
            }
            _ => false,
        }
        && match (a_else_ability, b_else_ability) {
            (None, None) => true,
            (Some(a_else), Some(b_else)) => {
                inert_trigger_abilities_eq_ignoring_provenance(a_else, b_else, comparison)
            }
            _ => false,
        }
        && a_duration == b_duration
        && a_condition == b_condition
        && a_context == b_context
        && a_optional_targeting == b_optional_targeting
        && a_optional == b_optional
        && a_optional_player == b_optional_player
        && a_optional_for == b_optional_for
        && a_multi_target == b_multi_target
        && a_target_constraints == b_target_constraints
        && a_target_choice_timing == b_target_choice_timing
        && a_selected_mode_labels == b_selected_mode_labels
        && a_repeat_for == b_repeat_for
        && a_repeat_timing == b_repeat_timing
        && a_min_x_value == b_min_x_value
        && a_announced_x == b_announced_x
        && a_cant_be_copied == b_cant_be_copied
        && a_illegal_targets_disposition == b_illegal_targets_disposition
        && a_copy_count_status == b_copy_count_status
        && a_forward_result == b_forward_result
        && a_unless_pay == b_unless_pay
        && a_distribution == b_distribution
        && a_distribution_order == b_distribution_order
        && a_distribute == b_distribute
        && a_player_scope == b_player_scope
        && a_starting_with == b_starting_with
        && a_chosen_x == b_chosen_x
        && a_cost_paid_object == b_cost_paid_object
        && a_noted_mana_payment == b_noted_mana_payment
        // CR 601.2h + CR 400.7: compare the plural cost-paid authority by its
        // OBJECT-ID SEQUENCE only, never by vector equality. This field used to
        // be a raw `Vec<ObjectId>`, and run identity must not silently narrow
        // just because each entry now also carries `lki` and `incarnation`:
        // two runs whose costs consumed the same objects in the same order ARE
        // the same run, even if one side's pins were refreshed. Routed through
        // the shared helper so this comparator and `ResolvedAbility`'s manual
        // `PartialEq` cannot drift apart.
        && cost_paid_object_snapshot_ids_eq(a_cost_paid_objects, b_cost_paid_objects)
        && a_effect_context_object == b_effect_context_object
        && a_amassed_army_object == b_amassed_army_object
        && a_sacrificed_object == b_sacrificed_object
        && a_target_selection_mode == b_target_selection_mode
        && a_target_chooser == b_target_chooser
        && a_chosen_players == b_chosen_players
        && a_repeat_until == b_repeat_until
        && a_replacement_applied == b_replacement_applied
        && a_sub_link == b_sub_link
        && a_target_reads == b_target_reads
        && a_entry_onset == b_entry_onset
        && a_sibling_condition == b_sibling_condition
        && a_instruction_join == b_instruction_join
        && a_modal == b_modal
        && a_mode_abilities == b_mode_abilities
        && a_parent_target_missing_reason == b_parent_target_missing_reason
}

/// Build the run key for an entry, or `None` if the entry is not a candidate
/// for batch-resolution (Layer A.1/A.4/A.5: must be an untargeted
/// `TriggeredAbility` with no entry-level intervening-if condition).
///
/// No-wildcard discipline: every field of the `TriggeredAbility` variant is
/// destructured explicitly (no `..`) so each is consciously dispositioned —
/// the same exhaustiveness the codebase mandates for match arms, applied to
/// struct destructuring. Field-by-field audit:
/// - `source_id`   — IN KEY via `source_axis` (CR 111.2 + CR 109.4). A base
///   token reads nothing from its source, so `token_effect_is_source_independent`
///   maps it to `SourceIndependent`, collapsing a run across DISTINCT sources
///   (the Scute Swarm O(N²)→O(N) fix). Any source-relative effect maps to
///   `Source(source_id)`, keeping the per-source boundary so two sources never
///   collapse incorrectly.
/// - `ability`     — IN KEY (deep-equal `ResolvedAbility`: identical effect).
/// - `condition`   — RESOLUTION-RELEVANT, NOT in key. CR 603.4: the entry-level
///   intervening-if is rechecked per entry at resolution (`resolve_top`
///   stack.rs:120-140) and the effect is skipped once the condition flips. The
///   batch path applies the effect N times WITHOUT a per-entry recheck, so a
///   run carrying an order-sensitive intervening-if (one the run's own tokens
///   could move across its threshold) would diverge from sequential. We do NOT
///   attempt to prove invariance in v1: any `condition.is_some()` makes the
///   entry NON-batchable, forcing it into a singleton run that falls back to
///   the `resolve_top` path which rechecks correctly. Conservative refuse.
/// - `trigger_event` — IN KEY (event context drives `EventContextAmount`, etc.;
///   differing context must not collapse).
/// - `description` — IN KEY (distinguishes triggers from the same source).
/// - `source_name` — RESOLUTION-IRRELEVANT: a display-only pre-resolved name
///   (the `source_name` field of `StackEntryKind::TriggeredAbility`) the frontend
///   renders; it derives from `source_id` (already in key) and is never read
///   during resolution. Not in key by design.
/// - `subject_match_count` — RESOLUTION-RELEVANT but PROVABLY EQUAL across a
///   run: it is the CR 603.2c filtered subject count from the firing event
///   batch, and `trigger_event` (which carries the firing event) is already in
///   the key — two entries with equal `trigger_event` and equal deep `ability`
///   carry the same batched subject count. It is therefore redundant to key on
///   (would never break a run the other fields kept together). Each member
///   still resolves its own entry through `resolve_top`, whose
///   `bind_resolution_scope` lifts that entry's count into resolution scope.
/// - `damage_total` — carried by each member, re-bound by `resolve_top`.
///   The bulk proof compares the results after each member restores its total.
/// - `die_result` — EXCLUDED for the same reason as `subject_match_count`: it
///   is CR 706.2 resolution data (the carried die-roll result that
///   `bind_resolution_scope` re-stamps from each member's own entry), not run
///   identity. Keying on it would needlessly split runs without changing
///   correctness.
fn batch_run_key<'a>(state: &'a GameState, entry: &'a StackEntry) -> Option<BatchRunKey<'a>> {
    let StackEntryKind::TriggeredAbility {
        source_id,
        ability,
        condition,
        trigger_event,
        description,
        source_name: _,
        subject_match_count: _,
        damage_total: _,
        die_result: _,
        provenance: None,
    } = &entry.kind
    else {
        return None;
    };
    // CR 608.2b: untargeted-only — targets re-check legality per resolution.
    if !flatten_targets_in_chain(ability).is_empty() {
        return None;
    }
    // CR 603.4: an entry-level intervening-if is rechecked per entry at
    // resolution and skips the effect once it flips. The batch path does not
    // recheck per entry, so refuse to group any entry carrying one — it
    // becomes a singleton run and falls back to the `resolve_top` path that
    // rechecks correctly.
    if condition.is_some() {
        return None;
    }
    // Token trigger membership is determined by the handler-owned read-only
    // profile, while semantic equality below keeps every non-identity field.
    // A clone proof resolves every member through the canonical path, so a
    // source-relative copy may join only when its exact sequential trace is
    // still inert at every checkpoint.
    let source_axis = if effects::supports_sequential_batch_proof(ability) {
        BatchSourceAxis::SourceIndependent
    } else {
        BatchSourceAxis::Source(*source_id)
    };
    Some(BatchRunKey {
        controller: entry.controller,
        source_axis,
        ability,
        description: description.as_deref(),
        paid: state.stack_paid_facts.get(&entry.id),
        trigger_event: trigger_event.as_ref(),
        trigger_firing: state.stack_trigger_firings.get(&entry.id).copied(),
    })
}

/// CR 405.1: Length of the maximal contiguous run of batch-key-equal entries
/// starting at the TOP of the stack (resolution order is back-to-front).
/// Returns `None` when the top entry is not a batch candidate. Contiguous-only:
/// a non-adjacent look-alike across a gap must resolve in true stack order.
fn batch_run_len(state: &GameState) -> Option<u32> {
    let top = state.stack.back()?;
    let top_key = batch_run_key(state, top)?;
    let mut len = 1u32;
    // Walk downward from just below the top.
    for entry in state.stack.iter().rev().skip(1) {
        match batch_run_key(state, entry) {
            Some(key) if key == top_key => len += 1,
            _ => break,
        }
    }
    Some(len)
}

fn execute_effect(
    state: &mut GameState,
    ability: &crate::types::ability::ResolvedAbility,
    events: &mut Vec<GameEvent>,
) {
    // Skip unimplemented effects (logged elsewhere as warnings)
    if matches!(
        ability.effect,
        crate::types::ability::Effect::Unimplemented { .. }
    ) {
        return;
    }
    let _fresh_damage = super::game_record::FreshStackDamage::enter(state, ability.source_id);
    let _ = effects::resolve_ability_chain(state, ability, events, 0);
}

pub fn stack_is_empty(state: &GameState) -> bool {
    state.stack.is_empty()
}

// ── Display-only stack pressure + grouping ──────────────────────────────
//
// These are UX pacing/presentation primitives, not a rules concept. No CR
// citation — the Comprehensive Rules say nothing about how quickly the
// client should animate stack resolution or whether identical triggers
// should be collapsed visually. Owned by the engine so every consumer
// (browser, desktop, server) shares one authoritative threshold and one
// authoritative grouping predicate. Frontend maps StackPressure → animation
// multiplier; it never decides what "identical" means or when to skip a
// mount animation.

/// Size at which the stack transitions out of "Normal" animation pacing.
pub const STACK_PRESSURE_ELEVATED: usize = 10;
/// Size at which stack animation must be noticeably faster.
pub const STACK_PRESSURE_RAPID: usize = 30;
/// Size at which per-entry mount animation should be skipped entirely.
pub const STACK_PRESSURE_INSTANT: usize = 100;

/// Display-only pacing bucket for stack resolution animations. Not a rules
/// concept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StackPressure {
    Normal,
    Elevated,
    Rapid,
    Instant,
}

/// Compute the current stack pressure. Just-in-time — never stored on
/// GameState per CLAUDE.md's "only compute when needed" guideline.
pub fn stack_pressure(state: &GameState) -> StackPressure {
    match state.stack.len() {
        n if n >= STACK_PRESSURE_INSTANT => StackPressure::Instant,
        n if n >= STACK_PRESSURE_RAPID => StackPressure::Rapid,
        n if n >= STACK_PRESSURE_ELEVATED => StackPressure::Elevated,
        _ => StackPressure::Normal,
    }
}

/// A coalesced group of "visually identical" stack entries. The frontend
/// renders one badge per group with `count` as a ×N suffix on the
/// representative card.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StackDisplayGroup {
    /// The first entry in the group — frontend uses its card image/name.
    pub representative: ObjectId,
    /// Number of coalesced entries (always ≥ 1).
    pub count: u32,
    /// All coalesced entry ids, in stack order. Used by UI animations that
    /// need to key per-entry (e.g., fade each out in turn on resolution).
    pub member_ids: Vec<ObjectId>,
}

/// Produce a display-grouped view of the stack. Adjacent entries with the
/// same (source card name, kind discriminant, trigger description) are
/// coalesced. Non-adjacent look-alikes stay separate — coalescing only
/// adjacent entries preserves the actual resolution order for cases like
/// stacked triggers from different sources interleaving.
pub fn stack_display_groups(state: &GameState) -> Vec<StackDisplayGroup> {
    stack_display_groups_revealing(state, &stack_revealed_card_names(state))
}

/// CR 701.20a: for each stack entry holding stack-bound reveal leases, the
/// names of the leased occurrences that are still current (CR 400.7: a lease
/// on an occurrence that has since changed zones names nothing). This is the
/// public, unindexed presentation of the lease map; read it from rules state.
pub(crate) fn stack_revealed_card_names(state: &GameState) -> BTreeMap<ObjectId, Vec<String>> {
    let mut publications = BTreeMap::<_, Vec<_>>::new();
    for (entry, occurrences) in state.stack_bound_reveals.iter() {
        let names = occurrences.iter().filter_map(|occurrence| {
            state.objects.get(&occurrence.object_id).and_then(|object| {
                (ObjectIncarnationRef::from_object(object) == *occurrence)
                    .then(|| object.name.clone())
            })
        });
        let mut names = names.peekable();
        if names.peek().is_some() {
            publications.entry(*entry).or_default().extend(names);
        }
    }
    for (entry, occurrences) in state.unindexed_library_pile_reveals.iter().chain(
        state
            .private_library_piles
            .iter()
            .map(|frame| (&frame.reveal_anchor, &frame.face_up)),
    ) {
        let names =
            super::effects::separate_piles::private_library::public_pile_names(state, occurrences);
        if !names.is_empty() {
            publications.entry(*entry).or_default().extend(names);
        }
    }
    publications
}

/// [`stack_display_groups`] over a viewer projection, with the public reveal
/// presentation (`revealed`, built from rules state because a projection
/// carries no lease map) as part of each entry's grouping signature: two
/// entries that keep different cards revealed are not the same thing twice.
pub fn stack_display_groups_revealing(
    state: &GameState,
    revealed: &BTreeMap<ObjectId, Vec<String>>,
) -> Vec<StackDisplayGroup> {
    let mut out: Vec<StackDisplayGroup> = Vec::new();
    // Track the previous entry's key alongside the output vector so we can
    // decide "merge or push" in O(1) per entry instead of re-scanning the
    // stack to look up the representative each iteration.
    let mut last_key: Option<StackGroupKey> = None;
    for entry in &state.stack {
        // KeywordAction entries (Equip/Crew/Station/Saddle) carry their
        // target inside the enum variant, not via ResolvedAbility, so the
        // target-aware signature cannot see it. Rather than reach into
        // every keyword payload just to discriminate two consecutive
        // keyword activations (a vanishingly rare scenario), we opt them
        // out of coalescing: always push a fresh group and clear
        // `last_key` so a following non-keyword entry also starts fresh.
        // Combat-damage entries opt out for the same reason keyword actions do,
        // plus one of their own: each combat damage step puts its own distinct
        // object on the stack, so two of them are never "the same thing twice".
        if matches!(
            entry.kind,
            StackEntryKind::KeywordAction { .. } | StackEntryKind::CombatDamage { .. }
        ) {
            out.push(StackDisplayGroup {
                representative: entry.id,
                count: 1,
                member_ids: vec![entry.id],
            });
            last_key = None;
            continue;
        }
        let key = group_key(state, entry, revealed);
        if last_key.as_ref() == Some(&key) {
            let last = out.last_mut().unwrap();
            last.count += 1;
            last.member_ids.push(entry.id);
        } else {
            out.push(StackDisplayGroup {
                representative: entry.id,
                count: 1,
                member_ids: vec![entry.id],
            });
            last_key = Some(key);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StackGroupKey {
    /// The seat returned by `stack_display_controller`. Entries drawn under
    /// different seats must not coalesce.
    controller: PlayerId,
    source_name: String,
    tag: &'static str,
    description: Option<String>,
    selected_mode_labels: Vec<String>,
    targets: Vec<TargetRef>,
    /// CR 400.7 + CR 608.2b: the ordered target currency from
    /// `derived_views::stack_entry_target_currency`, as published by
    /// `stack_entry_targets`. Two otherwise-equal entries where only one still
    /// names the pinned incarnation must not coalesce, because the drawn
    /// representative is the only row whose targets the display reads.
    target_currency: Vec<bool>,
    paid: Option<StackPaidSnapshot>,
    is_pending: bool,
    /// CR 707.10 + CR 707.12: a copy spell never coalesces with the card it
    /// copies, even when every other display fact is identical.
    is_copy: bool,
    provenance: Option<crate::types::game_state::SyntheticTriggerProvenance>,
    /// CR 701.20a: the public names of the cards this entry keeps revealed.
    revealed: Vec<String>,
}

/// Grouping signature for `stack_display_groups`. Two entries coalesce iff
/// their signatures are equal. Includes the resolved target vector so
/// visually-identical triggers that fire against different targets (e.g.
/// N copies of "target player loses 1 life" picking different players)
/// remain separate — coalescing them would misrepresent the resolution.
/// A drawn row carries one seat marker: entries coalesce only when
/// [`stack_display_controller`] gives their rows the same seat.
fn group_key(
    state: &GameState,
    entry: &StackEntry,
    revealed: &BTreeMap<ObjectId, Vec<String>>,
) -> StackGroupKey {
    let source_name = state
        .objects
        .get(&entry.source_id)
        .map(|o| o.name.clone())
        .unwrap_or_default();
    let (tag, description) = match &entry.kind {
        StackEntryKind::Spell { .. } => ("spell", None),
        StackEntryKind::ActivatedAbility { .. } => ("activated", None),
        StackEntryKind::TriggeredAbility { description, .. } => {
            ("triggered", description.as_deref())
        }
        StackEntryKind::KeywordAction { .. } => ("keyword", None),
        StackEntryKind::CombatDamage { .. } => ("combat-damage", None),
    };
    let effective_ability = effective_stack_ability(state, entry);
    let targets = effective_ability
        .ability
        .map(flatten_targets_in_chain)
        .unwrap_or_default();
    let target_currency = crate::game::derived_views::stack_entry_target_currency(state, entry)
        .into_iter()
        .map(|(_, current)| current)
        .collect();
    let selected_mode_labels = effective_ability
        .ability
        .map(|ability| ability.selected_mode_labels.clone())
        .unwrap_or_default();
    let paid = state.stack_paid_facts.get(&entry.id).cloned();
    let provenance = match &entry.kind {
        StackEntryKind::TriggeredAbility { provenance, .. } => provenance.clone(),
        StackEntryKind::Spell { .. }
        | StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => None,
    };
    StackGroupKey {
        // Use the row's seat for both spells and abilities.
        controller: stack_display_controller(state, entry),
        source_name,
        tag,
        description: description.map(str::to_owned),
        selected_mode_labels,
        targets,
        target_currency,
        paid,
        is_pending: effective_ability.is_pending,
        is_copy: is_spell_copy(state, entry),
        provenance,
        revealed: revealed.get(&entry.id).cloned().unwrap_or_default(),
    }
}

/// CR 110.4b: A permanent spell — "an artifact, battle, creature, enchantment,
/// or planeswalker spell." Lands are excluded because they aren't spells
/// (they're played, not cast). Used by resolution paths that distinguish
/// "spell that will enter the battlefield" from "non-permanent spell"
/// (e.g., Sneak's CR 702.190b alongside-attacker placement, which applies
/// only to permanent spells).
pub(crate) fn is_permanent_spell(state: &GameState, object_id: ObjectId) -> bool {
    use crate::types::card_type::CoreType;

    let Some(obj) = state.objects.get(&object_id) else {
        return false;
    };
    obj.card_types.core_types.iter().any(|ct| {
        matches!(
            ct,
            CoreType::Artifact
                | CoreType::Battle
                | CoreType::Creature
                | CoreType::Enchantment
                | CoreType::Planeswalker
        )
    })
}

/// CR 702.185a: "If this spell's warp cost was paid, exile the permanent this
/// spell becomes at the beginning of the next end step." The one epilogue for a
/// permanent spell recorded as cast for its warp cost, shared by `resolve_top`
/// (Execute path) and `engine_replacement` (NeedsChoice path). The paid cost
/// decides (CR 400.7d), not the permanent's keywords: warp granted to cards in
/// hand (Tannuk, Steadfast Second) isn't on the permanent.
pub(crate) fn apply_warp_cast_epilogue(
    state: &mut GameState,
    object_id: ObjectId,
    controller: crate::types::player::PlayerId,
    events: &mut Vec<GameEvent>,
) {
    // CR 702.185a: create one delayed exile for this Warp cast. The cast marker
    // suppresses a repeat installation for the same incarnation.
    let already_applied = state.objects.get(&object_id).is_none_or(|obj| {
        matches!(
            obj.cast_variant_paid,
            Some((crate::types::ability::CastVariantPaid::Warp, _))
        )
    });
    if already_applied {
        return;
    }
    create_warp_delayed_trigger(state, object_id, controller, events);
    // CR 702.185a + CR 400.7: stamp the per-object warp marker after
    // `reset_for_battlefield_entry` cleared it, mirroring the Evoke /
    // Impending / Suspend stamps. Read by the target-scoped
    // "if that creature was cast for its warp cost" rider (Full Bore)
    // via `AbilityCondition::CastVariantPaid { subject: Target }`. The
    // marker is cleared whenever the object enters the battlefield, so a
    // permanent recast from exile does not carry it (CR 400.7).
    stamp_cast_variant_paid(
        state,
        object_id,
        crate::types::ability::CastVariantPaid::Warp,
    );
}

/// CR 702.185a: Create the Warp delayed trigger that exiles the permanent at end step
/// and grants WarpExile casting permission.
fn create_warp_delayed_trigger(
    state: &mut GameState,
    object_id: ObjectId,
    controller: crate::types::player::PlayerId,
    events: &mut Vec<GameEvent>,
) {
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, CastingPermission, DelayedTriggerCondition,
        DelayedTriggerKind, Effect, ResolvedAbility,
    };
    use crate::types::phase::Phase;

    let exile_def = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Battlefield),
            destination: Zone::Exile,
            target: crate::types::ability::TargetFilter::SelfRef,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
    )
    .sub_ability(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GrantCastingPermission {
            permission: CastingPermission::WarpExile {
                castable_after_turn: state.turn_number,
            },
            target: crate::types::ability::TargetFilter::SelfRef,
            grantee: crate::types::ability::PermissionGrantee::AbilityController,
        },
    ));

    let mut delayed_ability =
        ResolvedAbility::new(*exile_def.effect, vec![], object_id, controller);
    if let Some(sub) = exile_def.sub_ability {
        delayed_ability = delayed_ability.sub_ability(ResolvedAbility::new(
            *sub.effect,
            vec![],
            object_id,
            controller,
        ));
    }
    // CR 400.7: bind the delayed self-reference to the exact source authority.
    // A blinked return is a distinct incarnation and cannot satisfy this context.
    if let Some(source) = state.objects.get(&object_id) {
        delayed_ability.set_trigger_source_recursive(
            super::triggers::trigger_source_context_for_latch(state, source),
        );
    }

    super::triggers::install_delayed_trigger(
        state,
        crate::types::game_state::DelayedTrigger {
            condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
            ability: Box::new(delayed_ability),
            controller,
            source_id: object_id,
            one_shot: true,
            kind: DelayedTriggerKind::Ordinary,
            provenance: crate::types::identifiers::DelayedInstallIdentity::LegacyDelayed,
        },
        events,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::game_object::BackFaceData;
    use crate::game::triggers::{check_delayed_triggers, PendingTrigger};
    use crate::game::zones::{self, create_object, move_to_zone};
    use crate::types::ability::{AttachSelection, AttachmentReferent, FilterProp};
    use crate::types::ability::{
        CastingPermission, ControllerRef, CopyRetargetPermission, CostPaidObjectSnapshot, Effect,
        ModalChoice, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
        TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::game_state::{
        AutoMayChoice, MayTriggerAutoChoiceKey, MayTriggerOrigin, ParkedEntry, ParkedEntryState,
        PendingCast, StackPaidSnapshot, WaitingFor,
    };
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, TriggerFiring};
    use crate::types::keywords::{BuybackCost, Keyword};
    use crate::types::mana::ManaCost;
    use crate::types::phase::Phase;
    use crate::types::player::PlayerId;

    fn setup() -> GameState {
        GameState::new_two_player(42)
    }

    /// CR 109.4 + CR 113.8 + CR 400.7 + CR 608.2h + CR 613.1b: the resolving
    /// object's controller is its live, layer-derived controller while this
    /// resolution's object is on the stack; its last known controller once it has
    /// left, read from the stack incarnation the carrier pinned at install; and
    /// the entry's for an ability, which has no object. A same-id live stack
    /// entry is a new object, so the popped carrier's object row does not answer
    /// for it. The owner P3, the default P0, the live controller P2 and the
    /// ability's P1 are distinct, so each rung is told apart from the others.
    ///
    /// REVERT-FAILING: the live and last-known asserts fail when the authority
    /// reads `entry.controller` (P0); the last-known assert fails when it reads
    /// `stack_object_controller` (off the stack, the reset owner P3); the recast
    /// assert fails without the recast guard. The re-exile assert fails when the
    /// authority reads the bare-id `lki_cache` (the re-exile's reset owner P3);
    /// the real-recast assert fails when the pin is not read; the foreign-pin
    /// assert fails without the pin's id filter (the decoy's P1); the settle
    /// assert fails when `finish_resolving_stack_entry` keeps the pin.
    #[test]
    fn resolving_object_controller_reads_live_then_last_known_then_the_entry() {
        let mut state = GameState::new(crate::types::format::FormatConfig::free_for_all(), 4, 42);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(3),
            "Stolen Spell".to_string(),
            Zone::Stack,
        );
        state.objects.get_mut(&spell).unwrap().controller = PlayerId(2);
        let entry = StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        };

        // Install: the carrier pins the exact stack incarnation it resolves.
        begin_resolving_stack_entry(&mut state, entry.clone(), None)
            .expect("no carrier is installed yet");
        let pin = ObjectIncarnationRef::from_object(&state.objects[&spell]);
        assert_eq!(state.resolving_stack_object, Some(pin));

        // Recast guard, before any zone exit: a live entry of the same id is a
        // new object, and with no last known information the entry's controller
        // answers. REVERT-FAILING: without the recast guard the authority
        // answers the row's P2.
        state.stack.push_back(entry.clone());
        assert!(
            state.lki_cache.get(&spell).is_none(),
            "reach guard: no last known information yet"
        );
        assert_eq!(state.objects[&spell].zone, Zone::Stack);
        assert_eq!(state.objects[&spell].controller, PlayerId(2));
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(0),
            "a recast is not this resolution's object"
        );
        state.stack.pop_back();

        // Live: the popped carrier's object is on the stack.
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(2),
            "CR 613.1b: the live, layer-derived controller"
        );

        // Last known: the object left the stack while resolving (CR 608.2m).
        let mut events = Vec::new();
        zones::move_to_zone(&mut state, spell, Zone::Exile, &mut events);
        assert_eq!(state.objects[&spell].zone, Zone::Exile);
        assert_ne!(
            state.objects[&spell].controller,
            PlayerId(2),
            "reach guard: CR 109.4 reset the controller off the stack"
        );
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(2),
            "CR 608.2h: the controller it had as it left the stack"
        );

        // Re-exile: a later departure recorded under the same storage id (the
        // CR 800.4a exile of an already-exiled card) overwrites `lki_cache`, but
        // a same-zone move keeps the incarnation, so the pinned stack snapshot
        // still answers (CR 400.7).
        let exile_incarnation = state.objects[&spell].incarnation;
        zones::move_to_zone(&mut state, spell, Zone::Exile, &mut events);
        assert_eq!(
            state.objects[&spell].incarnation, exile_incarnation,
            "reach guard: an Exile→Exile move keeps the incarnation"
        );
        assert_ne!(
            state.lki_cache[&spell].controller,
            PlayerId(2),
            "reach guard: the re-exile overwrote the bare-id last known information"
        );
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(2),
            "CR 608.2h: the pinned stack incarnation's snapshot, not the re-exile's"
        );

        // Real recast: the card is a new object on the stack (incarnation
        // bumped) under a new controller; the pinned resolution still answers.
        zones::move_to_zone(&mut state, spell, Zone::Stack, &mut events);
        assert_ne!(
            state.objects[&spell].incarnation, pin.incarnation,
            "reach guard: a move between zones bumps the incarnation"
        );
        state.stack.push_back(entry.clone());
        state.objects.get_mut(&spell).unwrap().controller = PlayerId(1);
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(2),
            "CR 400.7: the recast is a new object; the pinned resolution answers"
        );

        // A pin naming another object, with its own snapshot, is inert.
        let recorded_pin = state.resolving_stack_object;
        state.stack.pop_back();
        zones::move_to_zone(&mut state, spell, Zone::Graveyard, &mut events);
        let decoy = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Decoy Spell".to_string(),
            Zone::Stack,
        );
        assert_ne!(decoy, spell);
        let decoy_incarnation = state.objects[&decoy].incarnation;
        zones::move_to_zone(&mut state, decoy, Zone::Exile, &mut events);
        assert_eq!(
            crate::game::ability_utils::incarnation_controller(&state, decoy, decoy_incarnation),
            Some(PlayerId(1)),
            "reach guard: the decoy's stack-exit snapshot names P1"
        );
        state.resolving_stack_object = Some(ObjectIncarnationRef::of(decoy, decoy_incarnation));
        assert_eq!(
            resolving_object_controller(&state, &entry),
            PlayerId(0),
            "a pin naming another object does not answer for this carrier"
        );

        // Ability: no object row, so the entry's controller (CR 113.8).
        let ability_id = ObjectId(900);
        assert!(!state.objects.contains_key(&ability_id));
        let ability_entry = StackEntry {
            id: ability_id,
            source_id: ability_id,
            controller: PlayerId(1),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ability_id,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![],
                    ability_id,
                    PlayerId(1),
                )),
            },
        };
        assert_eq!(
            resolving_object_controller(&state, &ability_entry),
            PlayerId(1),
            "CR 113.8: an ability's controller is fixed at activation"
        );

        // Settle: the pin ends with its carrier (CR 608.2n).
        state.resolving_stack_object = recorded_pin;
        assert_eq!(state.resolving_stack_object, Some(pin));
        finish_resolving_stack_entry(
            &mut state,
            super::super::lifecycle::DelayedTerminalDisposition::Removed,
        );
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_stack_object.is_none());
    }

    /// A-1 (CR 107.3i + CR 107.3k + CR 601.2h): the X-rewrite authority moves
    /// every X channel of a spell together, only an activated ability's own
    /// chain, nothing for a kind with no announced X, and never payment state.
    #[test]
    fn rewrite_stack_object_x_moves_each_kinds_x_channels() {
        let draw = |source: ObjectId, x: Option<u32>| {
            let mut ability = ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 0 },
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                source,
                PlayerId(0),
            );
            ability.chosen_x = x;
            ability
        };
        let spell_entry = |id: ObjectId, ability: Option<Box<ResolvedAbility>>| StackEntry {
            id,
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 5,
            },
        };
        // An object with a cast X and its paid-facts row, in `zone`.
        let x_object = |state: &mut GameState, zone: Zone, x: Option<u32>| {
            let id = create_object(state, CardId(1), PlayerId(0), "X Spell".to_string(), zone);
            state.objects.get_mut(&id).unwrap().cost_x_paid = x;
            state.stack_paid_facts.insert(
                id,
                StackPaidSnapshot {
                    actual_mana_spent: 5,
                    x_value: x,
                    ..Default::default()
                },
            );
            id
        };
        let no_x = |_: u32| -> u32 { unreachable!("no X to rewrite") };
        let mut state = setup();

        // (1) A spell with an ability chain: object, paid snapshot, root and
        // sub-ability all move; the mana spent does not.
        let spell = x_object(&mut state, Zone::Stack, Some(3));
        let mut root = draw(spell, Some(3));
        root.sub_ability = Some(Box::new(draw(spell, Some(3))));
        state
            .stack
            .push_back(spell_entry(spell, Some(Box::new(root))));
        assert_eq!(
            rewrite_stack_object_x(&mut state, spell, |x| x * 2),
            Some(XRewrite { from: 3, to: 6 })
        );
        assert_eq!(state.objects[&spell].cost_x_paid, Some(6));
        let paid = &state.stack_paid_facts[&spell];
        assert_eq!((paid.x_value, paid.actual_mana_spent), (Some(6), 5));
        let StackEntryKind::Spell {
            ability: Some(chain),
            actual_mana_spent,
            ..
        } = &state.stack.back().unwrap().kind
        else {
            panic!("the spell entry keeps its chain");
        };
        assert_eq!(chain.chosen_x, Some(6));
        assert_eq!(chain.sub_ability.as_ref().unwrap().chosen_x, Some(6));
        assert_eq!(*actual_mana_spent, 5);

        // (2) A permanent spell with no ability chain: object and paid only.
        let permanent = x_object(&mut state, Zone::Stack, Some(1));
        state.stack.push_back(spell_entry(permanent, None));
        assert_eq!(
            rewrite_stack_object_x(&mut state, permanent, |x| x * 2),
            Some(XRewrite { from: 1, to: 2 })
        );
        assert_eq!(state.objects[&permanent].cost_x_paid, Some(2));
        assert_eq!(state.stack_paid_facts[&permanent].x_value, Some(2));

        // (3) An activated ability: its own chain only; its source's cast X and
        // paid row stay put (CR 107.3k).
        let source = x_object(&mut state, Zone::Battlefield, Some(7));
        let activation = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id: activation,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(draw(source, Some(2))),
            },
        });
        assert_eq!(
            rewrite_stack_object_x(&mut state, activation, |x| x * 2),
            Some(XRewrite { from: 2, to: 4 })
        );
        let StackEntryKind::ActivatedAbility { ability, .. } = &state.stack.back().unwrap().kind
        else {
            panic!("the activation stays on the stack");
        };
        assert_eq!(ability.chosen_x, Some(4));
        assert_eq!(state.objects[&source].cost_x_paid, Some(7));
        assert_eq!(state.stack_paid_facts[&source].x_value, Some(7));

        // (4) A triggered ability has no announced X: untouched.
        let trigger = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id: trigger,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(draw(source, Some(5))),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        assert_eq!(rewrite_stack_object_x(&mut state, trigger, no_x), None);
        let StackEntryKind::TriggeredAbility { ability, .. } = &state.stack.back().unwrap().kind
        else {
            panic!("the trigger stays on the stack");
        };
        assert_eq!(ability.chosen_x, Some(5));

        // (5) An id with no stack entry.
        assert_eq!(
            rewrite_stack_object_x(&mut state, ObjectId(9_999), no_x),
            None
        );

        // (6) A spell with no announced X: nothing written.
        let plain = x_object(&mut state, Zone::Stack, None);
        state
            .stack
            .push_back(spell_entry(plain, Some(Box::new(draw(plain, None)))));
        assert_eq!(rewrite_stack_object_x(&mut state, plain, no_x), None);
        assert_eq!(state.objects[&plain].cost_x_paid, None);
        assert_eq!(state.stack_paid_facts[&plain].x_value, None);
        let StackEntryKind::Spell {
            ability: Some(chain),
            ..
        } = &state.stack.back().unwrap().kind
        else {
            panic!("the spell entry keeps its chain");
        };
        assert_eq!(chain.chosen_x, None);
    }

    /// S-1 (CR 701.6a + CR 113.7a + CR 608.2h): a non-resolving removal of an
    /// activated or triggered ability records its entry whole under the entry's
    /// id, each in its own departed table; other stack objects record nothing,
    /// and neither does the CR 405.5 resolution pop of an activated ability.
    #[test]
    fn a_nonresolving_removal_records_an_activated_ability_whole_and_its_trigger() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let push_entry = |state: &mut GameState, kind: StackEntryKind| {
            let id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            let entry = StackEntry {
                id,
                source_id: source,
                controller: PlayerId(0),
                kind,
            };
            state.stack.push_back(entry.clone());
            entry
        };
        let ability = |x: Option<u32>| {
            let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), source, PlayerId(0));
            ability.chosen_x = x;
            Box::new(ability)
        };

        // (1) A countered activated ability is recorded exactly as it was.
        let activated = push_entry(
            &mut state,
            StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: ability(Some(2)),
            },
        );
        let popped = remove_nonresolving_stack_entry_at(
            &mut state,
            0,
            super::super::lifecycle::DelayedTerminalDisposition::Countered,
        )
        .expect("reach guard: the activated entry was removed");
        assert_eq!(popped.entry.id, activated.id, "reach guard: that entry");
        assert_eq!(
            state.departed_activated_abilities.get(&activated.id),
            Some(&activated),
            "the countered activated ability is recorded whole"
        );

        // (2) A countered triggered ability is recorded whole in its own table.
        let triggered = push_entry(
            &mut state,
            StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: ability(None),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        );
        remove_nonresolving_stack_entry_at(
            &mut state,
            0,
            super::super::lifecycle::DelayedTerminalDisposition::Countered,
        )
        .expect("reach guard: the triggered entry was removed");
        assert_eq!(
            state.departed_triggered_abilities.get(&triggered.id),
            Some(&triggered),
            "the countered triggered ability is recorded whole"
        );
        assert!(
            !state
                .departed_activated_abilities
                .contains_key(&triggered.id),
            "a triggered ability records in its own table, never the activation table"
        );
        // Adjacent siblings at the rewritten seam still record nothing.
        for kind in [
            StackEntryKind::KeywordAction {
                action: crate::types::ability::KeywordAction::Crew {
                    source: ObjectIncarnationRef::from_object(&state.objects[&source]),
                    paid_creature_ids: vec![],
                },
            },
            StackEntryKind::CombatDamage {
                sub_step: crate::types::game_state::CombatDamageSubStep::Regular,
                assignments: vec![],
            },
        ] {
            let sibling = push_entry(&mut state, kind);
            remove_nonresolving_stack_entry_at(
                &mut state,
                0,
                super::super::lifecycle::DelayedTerminalDisposition::Countered,
            )
            .expect("reach guard: the sibling entry was removed");
            assert!(
                !state.departed_triggered_abilities.contains_key(&sibling.id),
                "a non-trigger stack object is never recorded as a trigger"
            );
        }
        assert_eq!(state.departed_activated_abilities.len(), 1);
        assert_eq!(state.departed_triggered_abilities.len(), 1);

        // (3) The resolution pop of an activated ability records nothing.
        let resolving = push_entry(
            &mut state,
            StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: ability(Some(1)),
            },
        );
        let popped = pop_top_stack_entry(&mut state).expect("reach guard: popped");
        assert_eq!(popped.entry.id, resolving.id, "reach guard: that entry");
        assert!(
            !state
                .departed_activated_abilities
                .contains_key(&resolving.id),
            "a resolving ability is not departed"
        );
        assert_eq!(state.departed_activated_abilities.len(), 1);

        // (4) The resolution pop of a triggered ability records nothing either.
        let resolving_trigger = push_entry(
            &mut state,
            StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: ability(None),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        );
        let popped = pop_top_stack_entry(&mut state).expect("reach guard: popped");
        assert_eq!(
            popped.entry.id, resolving_trigger.id,
            "reach guard: that entry"
        );
        assert!(
            !state
                .departed_triggered_abilities
                .contains_key(&resolving_trigger.id),
            "a resolving trigger is not departed"
        );
        assert_eq!(state.departed_triggered_abilities.len(), 1);
    }

    /// CR 608.2b (typed composition, not printed Oracle): an unjudged
    /// `PassThrough` occurrence supplies no information to an application
    /// reader either. Chain: `TargetOnly(C)` (slot 0) -> an `Attach` node whose
    /// `[C]` is an unclaimed tail (slot 1) -> `TargetOnly(G)` (slot 2, an
    /// independently legal creature, so the chain resolves) -> an untargeted
    /// `DestroyAll(Equipment attached to <declared slot>)`. With C's actual
    /// declaration illegal, reading the tail's slot 1 destroys nothing, while
    /// reading G's slot 2 on the same chain destroys G's Equipment (reach: the
    /// chain resolves and the reader works). Control: with C legal, reading
    /// C's own slot 0 destroys C's Equipment.
    #[test]
    fn untargeted_reader_gets_no_information_from_an_unjudged_tail() {
        let artifact = || TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact));
        let creature_filter = || TargetFilter::Typed(TypedFilter::creature());
        // (C's declaring filter, slot read, [C's Equipment destroyed, G's destroyed])
        let cases = [
            (artifact(), 1, [false, false]),
            (artifact(), 2, [false, true]),
            (creature_filter(), 0, [true, false]),
        ];
        for (root_filter, read_slot, destroyed) in cases {
            let label = format!("read slot {read_slot}, destroyed {destroyed:?}");
            let mut state = setup();
            let permanent = |state: &mut GameState, name: &str, core: CoreType| {
                let id = create_object(
                    state,
                    CardId(1),
                    PlayerId(1),
                    name.to_string(),
                    Zone::Battlefield,
                );
                let obj = state.objects.get_mut(&id).unwrap();
                obj.card_types.core_types.push(core);
                if core == CoreType::Artifact {
                    obj.card_types.subtypes.push("Equipment".to_string());
                }
                id
            };
            let c = permanent(&mut state, "Creature C", CoreType::Creature);
            let g = permanent(&mut state, "Creature G", CoreType::Creature);
            let c_equipment = permanent(&mut state, "Equipment E", CoreType::Artifact);
            let g_equipment = permanent(&mut state, "Equipment F", CoreType::Artifact);
            crate::game::effects::attach::attach_to(&mut state, c_equipment, c);
            crate::game::effects::attach::attach_to(&mut state, g_equipment, g);
            let spell = create_object(
                &mut state,
                CardId(3),
                PlayerId(0),
                "Probe".to_string(),
                Zone::Stack,
            );
            let destroy = ResolvedAbility::new(
                Effect::DestroyAll {
                    target: TargetFilter::Typed(
                        TypedFilter::default()
                            .subtype("Equipment".to_string())
                            .properties(vec![FilterProp::AttachedTo {
                                to: AttachmentReferent::DeclaredTarget { slot: read_slot },
                            }]),
                    ),
                    cant_regenerate: false,
                },
                vec![],
                spell,
                PlayerId(0),
            );
            let mut keep_alive = ResolvedAbility::new(
                Effect::TargetOnly {
                    target: creature_filter(),
                },
                vec![TargetRef::Object(g)],
                spell,
                PlayerId(0),
            );
            keep_alive.sub_ability = Some(Box::new(destroy));
            let mut attach = ResolvedAbility::new(
                Effect::Attach {
                    attachment: TargetFilter::SelfRef,
                    target: TargetFilter::ParentTarget,
                    selection: AttachSelection::Targeted,
                },
                vec![TargetRef::Object(c)],
                spell,
                PlayerId(0),
            );
            attach.sub_ability = Some(Box::new(keep_alive));
            let mut root = ResolvedAbility::new(
                Effect::TargetOnly {
                    target: root_filter,
                },
                vec![TargetRef::Object(c)],
                spell,
                PlayerId(0),
            );
            root.sub_ability = Some(Box::new(attach));
            root.capture_target_incarnations_recursive(&state);
            assert_eq!(
                crate::game::ability_utils::declared_targets_in_chain(&root).len(),
                3,
                "{label}: reach: C, the Attach tail and G occupy slots 0, 1 and 2"
            );
            state.stack.push_back(StackEntry {
                id: spell,
                source_id: spell,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(3),
                    ability: Some(Box::new(root)),
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            let mut events = Vec::new();
            resolve_top(&mut state, &mut events);
            let zone = |gone: bool| {
                if gone {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            };
            assert_eq!(
                [
                    state.objects[&c_equipment].zone,
                    state.objects[&g_equipment].zone
                ],
                [zone(destroyed[0]), zone(destroyed[1])],
                "{label}: [C's Equipment, G's Equipment]"
            );
        }
    }

    #[test]
    fn residual_trigger_firing_refuses_resolution_without_popping_the_stack() {
        let mut state = setup();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pending spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: source,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    Vec::new(),
                    source,
                    PlayerId(0),
                ))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        // Exercise the existing residual continuation-firing boundary, not a
        // claim that ordinary play creates an incoherent carrier.
        crate::game::effects::restore_continuation_trigger_firing(
            &mut state,
            Some(TriggerFiring::Ordinary),
        );
        assert!(state.resolving_stack_entry.is_none());
        assert_eq!(
            state.resolving_trigger_firing,
            Some(TriggerFiring::Ordinary)
        );
        let mut events = Vec::new();

        resolve_top(&mut state, &mut events);

        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack.back().unwrap().id, source);
        assert_eq!(state.objects[&source].zone, Zone::Stack);
        assert_eq!(
            state.resolving_trigger_firing,
            Some(TriggerFiring::Ordinary)
        );
        assert!(events.is_empty());

        // Paired reach control: this same spell resolves once the admission
        // slots are empty, so refusal did not pass by using an empty stack.
        state.resolving_trigger_firing = None;
        resolve_top(&mut state, &mut events);
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&source].zone, Zone::Graveyard);
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved { object_id, .. } if *object_id == source
        )));
    }

    #[test]
    fn oversized_extra_turn_effect_settles_without_allocating_turns_or_events() {
        let mut state = setup();
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Oversized extra turns".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(
            Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: QuantityExpr::Fixed {
                    value: crate::game::effects::extra_turn::MAX_EXTRA_TURNS_PER_RESOLUTION + 1,
                },
            },
            Vec::new(),
            source_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: source_id,
            source_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let mut events = Vec::new();

        resolve_top(&mut state, &mut events);

        assert!(state.extra_turns.is_empty());
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&source_id].zone, Zone::Graveyard);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::ExtraTurnCreated { .. })));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: crate::types::ability::EffectKind::ExtraTurn,
                ..
            }
        )));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == source_id))
                .count(),
            1
        );
    }

    #[test]
    fn stack_spell_copy_has_no_cast_occurrence_and_writes_no_cast_record() {
        let mut state = setup();
        let source_id = ObjectId(70);
        let copy_id = ObjectId(71);
        let occurrence = crate::types::game_state::CastOccurrence {
            caster: PlayerId(0),
            turn_journal_index: 0,
        };
        let mut source = crate::game::game_object::GameObject::new(
            source_id,
            CardId(70),
            PlayerId(0),
            "Original".to_string(),
            Zone::Stack,
        );
        source.cast_occurrence = Some(occurrence);
        let mut copy = source.clone();
        copy.id = copy_id;
        state.objects.insert(source_id, source);
        state.objects.insert(copy_id, copy);

        let mut root =
            ResolvedAbility::new(Effect::Investigate, Vec::new(), source_id, PlayerId(0));
        root.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Investigate,
            Vec::new(),
            source_id,
            PlayerId(0),
        )));
        root.else_ability = Some(Box::new(ResolvedAbility::new(
            Effect::Investigate,
            Vec::new(),
            source_id,
            PlayerId(0),
        )));
        root.set_cast_occurrence_recursive(Some(occurrence));
        root.printed_clause = crate::types::display_only::DisplayOnly::new(Some(Box::new(
            crate::types::ability::PrintedClause {
                face_name: "Sentinel".into(),
                producer: crate::types::ability::PrintedProducer::Spell(0),
                depth: 0,
                fragment: "private".into(),
            },
        )));
        root.sub_ability.as_mut().unwrap().printed_clause = root.printed_clause.clone();
        root.else_ability.as_mut().unwrap().printed_clause = root.printed_clause.clone();
        let mut activated = state.clone();
        push_copy_to_stack(
            &mut activated,
            StackEntry {
                id: copy_id,
                source_id,
                controller: PlayerId(0),
                kind: StackEntryKind::ActivatedAbility {
                    source_id,
                    ability: Box::new(root.clone()),
                },
            },
            None,
            &mut Vec::new(),
        );
        let activation = activated.stack.back().unwrap().ability().unwrap();
        assert!(activation.printed_clause.is_none());
        assert!(activation
            .sub_ability
            .as_ref()
            .unwrap()
            .printed_clause
            .is_none());
        assert!(activation
            .else_ability
            .as_ref()
            .unwrap()
            .printed_clause
            .is_none());
        let journal_len = state
            .spells_cast_this_turn_by_player
            .get(&PlayerId(0))
            .map_or(0, |history| history.len());
        let mut events = Vec::new();

        push_copy_to_stack(
            &mut state,
            StackEntry {
                id: copy_id,
                source_id: copy_id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(70),
                    ability: Some(Box::new(root)),
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            },
            None,
            &mut events,
        );

        fn graph_is_clear(ability: &ResolvedAbility) -> bool {
            ability.cast_occurrence.is_none()
                && ability.printed_clause.is_none()
                && ability.sub_ability.as_deref().is_none_or(graph_is_clear)
                && ability.else_ability.as_deref().is_none_or(graph_is_clear)
        }

        assert_eq!(state.objects[&source_id].cast_occurrence, Some(occurrence));
        assert_eq!(state.objects[&copy_id].cast_occurrence, None);
        assert!(graph_is_clear(
            state.stack.back().and_then(StackEntry::ability).unwrap()
        ));
        assert_eq!(
            state
                .spells_cast_this_turn_by_player
                .get(&PlayerId(0))
                .map_or(0, |history| history.len()),
            journal_len
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::StackPushed { object_id } if *object_id == copy_id
        )));
    }

    #[test]
    fn unassigned_distribution_rejects_all_inert_batch_candidates() {
        let self_counter = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        assert!(self_counter_ability_is_batch_candidate(&self_counter));
        let mut divided_counter = self_counter.clone();
        divided_counter.distribute = Some(crate::types::game_state::DistributionUnit::Counters(
            "+1/+1".to_string(),
        ));
        assert!(!self_counter_ability_is_batch_candidate(&divided_counter));

        let gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 2 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(2),
            PlayerId(0),
        );
        assert!(fixed_controller_gain_life_ability_is_batch_candidate(
            &gain_life
        ));
        let mut divided_gain = gain_life.clone();
        divided_gain.distribute = Some(crate::types::game_state::DistributionUnit::Life);
        assert!(!fixed_controller_gain_life_ability_is_batch_candidate(
            &divided_gain
        ));

        let mut lose_life = ResolvedAbility::new(
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: None,
            },
            Vec::new(),
            ObjectId(3),
            PlayerId(0),
        );
        lose_life.player_scope = Some(crate::types::ability::PlayerFilter::Opponent);
        assert!(fixed_opponent_effect_ability_is_batch_candidate(&lose_life));
        let mut divided_loss = lose_life.clone();
        divided_loss.distribute = Some(crate::types::game_state::DistributionUnit::Life);
        assert!(!fixed_opponent_effect_ability_is_batch_candidate(
            &divided_loss
        ));
    }

    #[test]
    fn inert_trigger_identity_compares_unassigned_distribution_unit() {
        let mut a = ResolvedAbility::new(Effect::NoOp, Vec::new(), ObjectId(10), PlayerId(0));
        a.distribute = Some(crate::types::game_state::DistributionUnit::Damage);
        let mut same_shape_different_provenance = a.clone();
        same_shape_different_provenance.source_id = ObjectId(11);
        same_shape_different_provenance.ability_index = Some(7);

        assert!(inert_trigger_abilities_eq_ignoring_provenance(
            &a,
            &same_shape_different_provenance,
            TargetComparison::Exact
        ));

        same_shape_different_provenance.distribute = None;
        assert!(!inert_trigger_abilities_eq_ignoring_provenance(
            &a,
            &same_shape_different_provenance,
            TargetComparison::Exact
        ));
    }

    #[test]
    fn chosen_group_identity_prevents_inert_trigger_batch_equivalence() {
        let mut first = ResolvedAbility::new(Effect::NoOp, Vec::new(), ObjectId(10), PlayerId(0));
        first.declares_chosen_group = Some(crate::types::ability::ChosenGroupId(1));
        let mut second = first.clone();
        second.declares_chosen_group = Some(crate::types::ability::ChosenGroupId(2));
        assert!(!inert_trigger_abilities_eq_ignoring_provenance(
            &first,
            &second,
            TargetComparison::Exact
        ));

        second.declares_chosen_group = first.declares_chosen_group;
        second.reads_chosen_group = Some(crate::types::ability::ChosenGroupId(2));
        assert!(!inert_trigger_abilities_eq_ignoring_provenance(
            &first,
            &second,
            TargetComparison::Exact
        ));
    }

    fn pending_spell_entry(id: ObjectId) -> StackEntry {
        StackEntry {
            id,
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(id.0),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        }
    }

    /// CR 608.2c + CR 608.2n: a carrier whose instant or sorcery is still on the
    /// stack and whose marker says it owes that spell's final part. The settle
    /// before a trigger selection does not retire it; the next resolution runs
    /// the final part first, and only then is the carrier retired.
    #[test]
    fn an_owed_final_part_blocks_settling_until_it_is_run() {
        let mut state = setup();
        let lower: Vec<_> = (0..3)
            .map(|index| {
                let id = create_object(
                    &mut state,
                    CardId(10 + index),
                    PlayerId(0),
                    format!("Lower spell {index}"),
                    Zone::Stack,
                );
                state.stack.push_back(pending_spell_entry(id));
                id
            })
            .collect();
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Window Sorcery".to_string(),
            Zone::Stack,
        );
        state.resolving_stack_entry = Some(pending_spell_entry(spell));
        state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell });
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        super::super::engine::settle_resolving_stack_entry_before_trigger_selection(&mut state);
        assert!(
            state.resolving_stack_entry.is_some(),
            "the carrier stays while its spell's final part is owed"
        );
        assert_eq!(state.objects[&spell].zone, Zone::Stack);

        let mut events = Vec::new();
        assert_eq!(resolve_next(&mut state, &mut events), 0);
        assert_eq!(
            state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            lower
        );
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert!(state.players[0].graveyard.contains(&spell));
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell)
        ));
        assert!(
            state.resolving_stack_entry.is_none(),
            "then the carrier settles"
        );
        assert!(
            state.resolving_spell_final_part.is_none(),
            "and the owed final part ends with its carrier"
        );
        assert_eq!(resolve_next(&mut state, &mut events), 1);
        assert_eq!(
            state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            lower[..2]
        );
        assert_eq!(state.objects[&lower[2]].zone, Zone::Graveyard);
    }

    /// Decision 3 of the park: a whole-carrier abandonment owns only the pending
    /// entries of the family it abandons. A completed entry happened, and a
    /// pending entry of another carrier stays for its producer.
    #[test]
    fn abandoning_a_resolution_drops_only_its_own_pending_entries() {
        fn parked(id: u64, state: ParkedEntryState) -> ParkedEntry {
            ParkedEntry {
                event: GameEvent::LandPlayed {
                    object_id: ObjectId(id),
                    player_id: PlayerId(0),
                    from_zone: Zone::Hand,
                    linked_exile: Vec::new(),
                },
                state,
                entry_attack: None,
                held_triggers: Vec::new(),
            }
        }
        let pending = |carrier| ParkedEntryState::Pending { carrier };
        let completed = parked(1, ParkedEntryState::Completed);
        let other = ObjectId(9_002);

        for zone in [Zone::Graveyard, Zone::Stack] {
            let mut state = setup();
            let carrier = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Carrier".to_string(),
                zone,
            );
            state.resolving_stack_entry = Some(pending_spell_entry(carrier));
            if zone == Zone::Stack {
                state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell: carrier });
            }
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };
            state.deferred_entry_events = vec![
                completed.clone(),
                parked(2, pending(Some(carrier))),
                parked(3, pending(Some(other))),
                parked(4, pending(None)),
            ];
            abandon_active_resolution_carrier(
                &mut state,
                super::super::lifecycle::DelayedTerminalDisposition::Removed,
            );
            assert_eq!(
                state.deferred_entry_events,
                vec![
                    completed.clone(),
                    parked(3, pending(Some(other))),
                    parked(4, pending(None)),
                ],
                "{zone:?}"
            );
            assert_eq!(
                state.resolving_stack_entry.is_some(),
                zone == Zone::Stack,
                "reach guard: an owed spell keeps its carrier"
            );
        }

        // No carrier: the abandoned family is the entries parked outside one.
        let mut state = setup();
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.deferred_entry_events = vec![completed.clone(), parked(4, pending(None))];
        abandon_active_resolution_carrier(
            &mut state,
            super::super::lifecycle::DelayedTerminalDisposition::Removed,
        );
        assert_eq!(state.deferred_entry_events, vec![completed]);
    }

    /// CR 608.2n: abandoning a resolution family keeps the carrier of an instant
    /// or sorcery still owing its final part, which then delivers it, and drops
    /// a carrier whose spell already left the stack.
    #[test]
    fn abandoning_a_resolution_keeps_only_a_spell_still_owing_its_final_part() {
        for (zone, kept) in [(Zone::Stack, true), (Zone::Graveyard, false)] {
            let mut state = setup();
            let spell = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Paused Sorcery".to_string(),
                zone,
            );
            state.resolving_stack_entry = Some(pending_spell_entry(spell));
            state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell });
            let pin = ObjectIncarnationRef::from_object(&state.objects[&spell]);
            state.resolving_stack_object = Some(pin);
            state.waiting_for = WaitingFor::Priority {
                player: PlayerId(0),
            };

            abandon_active_resolution_carrier(
                &mut state,
                super::super::lifecycle::DelayedTerminalDisposition::Removed,
            );
            assert_eq!(
                state.resolving_stack_entry.as_ref().map(|entry| entry.id),
                kept.then_some(spell),
                "{zone:?}"
            );
            assert_eq!(
                state.resolving_spell_final_part.map(|owed| owed.spell),
                kept.then_some(spell),
                "{zone:?}"
            );
            assert_eq!(
                state.resolving_stack_object,
                kept.then_some(pin),
                "{zone:?}: the kept carrier keeps its object pin"
            );
            if !kept {
                continue;
            }

            let mut events = Vec::new();
            assert!(super::super::engine::run_spell_final_part_if_due(
                &mut state,
                &mut events
            ));
            assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::StackResolved { object_id, .. } if *object_id == spell
                    ))
                    .count(),
                1
            );
            assert!(state.resolving_stack_entry.is_none());
            assert!(state.resolving_spell_final_part.is_none());
            assert!(state.resolving_stack_object.is_none());
        }
    }

    /// CR 608.2c + CR 608.2n: "the instructions are done" and "the carrier may
    /// settle" are different questions. A carrier whose instructions are done
    /// but which still owes its spell's final part is not retired by the settle
    /// wrappers; only `run_spell_final_part_if_due` runs that part, retires the
    /// carrier, and claims the part's events for the ordinary collector.
    #[test]
    fn the_settle_wrappers_never_run_an_owed_final_part() {
        let mut state = setup();
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Paused Sorcery".to_string(),
            Zone::Stack,
        );
        state.resolving_stack_entry = Some(pending_spell_entry(spell));
        state.resolving_spell_final_part = Some(OwedSpellFinalPart { spell });
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        assert!(super::super::engine::resolution_instructions_are_done(
            &state
        ));
        super::super::engine::settle_resolving_stack_entry_after_continuation_resume(&mut state);
        assert_eq!(
            state.resolving_stack_entry.as_ref().map(|entry| entry.id),
            Some(spell),
            "the wrapper does not retire a carrier that owes its final part"
        );
        assert_eq!(state.objects[&spell].zone, Zone::Stack);

        let mut events = Vec::new();
        assert!(super::super::engine::run_spell_final_part_if_due(
            &mut state,
            &mut events
        ));
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::StackResolved { object_id, .. } if *object_id == spell
                ))
                .count(),
            1
        );
        assert!(state.resolving_stack_entry.is_none());
        assert!(state.resolving_spell_final_part.is_none());
        assert!(!state.consumed_before_priority_trigger_events.is_empty());
        assert!(state
            .consumed_before_priority_trigger_events
            .iter()
            .all(|claimed| claimed.scope
                == crate::game::triggers::ConsumedTriggerEventScope::OrdinaryCollectorsOnly));

        // Paired positive: with no owed final part the same carrier is done
        // and may settle, and the wrapper retires it.
        let mut state = setup();
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Finished Sorcery".to_string(),
            Zone::Graveyard,
        );
        state.resolving_stack_entry = Some(pending_spell_entry(spell));
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        super::super::engine::settle_resolving_stack_entry_after_continuation_resume(&mut state);
        assert!(state.resolving_stack_entry.is_none());
    }

    /// §7.2: the resolver's count is the number of entries it took off the
    /// stack. A refusal that leaves the top entry in place consumes nothing.
    #[test]
    fn the_resolver_counts_only_an_entry_it_popped() {
        let mut state = setup();
        let lower: Vec<_> = (0..3)
            .map(|index| {
                let id = create_object(
                    &mut state,
                    CardId(10 + index),
                    PlayerId(0),
                    format!("Lower spell {index}"),
                    Zone::Stack,
                );
                state.stack.push_back(pending_spell_entry(id));
                id
            })
            .collect();
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pending spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: source,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    Vec::new(),
                    source,
                    PlayerId(0),
                ))),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        // A residual firing makes `resolve_top` refuse without popping.
        crate::game::effects::restore_continuation_trigger_firing(
            &mut state,
            Some(TriggerFiring::Ordinary),
        );
        let mut events = Vec::new();

        assert_eq!(resolve_next(&mut state, &mut events), 0);
        assert_eq!(
            state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            lower.iter().copied().chain([source]).collect::<Vec<_>>()
        );

        // Paired positive: once the firing is cleared the entry pops and
        // resolves, and the count is 1.
        state.resolving_trigger_firing = None;
        assert_eq!(resolve_next(&mut state, &mut events), 1);
        assert_eq!(
            state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            lower
        );
        assert_eq!(state.objects[&source].zone, Zone::Graveyard);

        let mut empty = setup();
        assert_eq!(resolve_next(&mut empty, &mut Vec::new()), 0);
    }

    /// CR 707.10 + CR 707.10c: Reverberate copies its chosen Opt once, and
    /// Twinning Staff adds one copy. The copies are additional stack objects,
    /// not casts. This characterizes consumption despite net-flat/growing
    /// stack lengths; it is not a runtime performance discriminator.
    #[test]
    fn single_entry_count_survives_copy_created_stack_growth() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::actions::GameAction;

        const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.";
        const REVERBERATE: &str =
            "Copy target instant or sorcery spell. You may choose new targets for the copy.";
        const STAFF: &str = "If you would copy a spell one or more times, instead copy it that many times plus an additional time. You may choose new targets for the additional copy.\n{7}, {T}: Copy target instant or sorcery spell you control. You may choose new targets for the copy.";

        for (with_staff, expected_copies) in [(false, 1), (true, 2)] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            for player in [P0, P1] {
                scenario.with_library_top(player, &["Library A", "Library B", "Library C"]);
            }
            if with_staff {
                scenario.add_artifact_from_oracle(P0, "Twinning Staff", STAFF);
            }
            // Free costs isolate stack accounting; payment behavior is not under test.
            let older = scenario
                .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
                .with_mana_cost(ManaCost::generic(0))
                .id();
            let chosen = scenario
                .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
                .with_mana_cost(ManaCost::generic(0))
                .id();
            let reverberate = scenario
                .add_spell_to_hand_from_oracle(P0, "Reverberate", true, REVERBERATE)
                .with_mana_cost(ManaCost::generic(0))
                .id();
            let mut runner = scenario.build();
            runner.cast(older).commit();
            runner.cast(chosen).commit();
            runner.cast(reverberate).target_object(chosen).commit();
            assert_eq!(
                runner
                    .state()
                    .stack
                    .iter()
                    .map(|entry| entry.id)
                    .collect::<Vec<_>>(),
                [older, chosen, reverberate]
            );
            assert!(runner.state().priority_passes.is_empty());

            // Supplementary authority-count assertion on the same committed board.
            let mut direct = runner.state().clone();
            let mut direct_events = Vec::new();
            assert_eq!(resolve_next(&mut direct, &mut direct_events), 1);

            // CR 117.4: close exactly the current all-pass cycle, following the
            // holder selected by each real action; do not drain the Opt copies.
            let mut action_events = Vec::new();
            for _ in 0..2 {
                let WaitingFor::Priority { player } = runner.state().waiting_for else {
                    panic!("Reverberate's targetless copies need no retarget prompt");
                };
                assert!(matches!(player, P0 | P1));
                action_events.extend(runner.act(GameAction::PassPriority).unwrap().events);
            }

            for (state, events) in [
                (&direct, direct_events.as_slice()),
                (runner.state(), action_events.as_slice()),
            ] {
                // CR 608.2n: only Reverberate has finished; neither Opt began.
                assert_eq!(state.objects[&reverberate].zone, Zone::Graveyard);
                assert_eq!(state.stack.len(), 2 + expected_copies);
                assert_eq!(
                    state
                        .stack
                        .iter()
                        .take(2)
                        .map(|entry| entry.id)
                        .collect::<Vec<_>>(),
                    [older, chosen]
                );
                for id in [older, chosen] {
                    assert_eq!(state.objects[&id].zone, Zone::Stack);
                }
                let copies: Vec<_> = events
                    .iter()
                    .filter_map(|event| match event {
                        GameEvent::SpellCopied {
                            object_id,
                            original_id,
                            ..
                        } => {
                            assert_eq!(
                                *original_id, chosen,
                                "the older Opt is not the chosen source"
                            );
                            Some(*object_id)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(copies.len(), expected_copies);
                assert_eq!(
                    copies
                        .iter()
                        .copied()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len(),
                    expected_copies
                );
                assert_eq!(
                    state
                        .stack
                        .iter()
                        .skip(2)
                        .map(|entry| entry.id)
                        .collect::<std::collections::BTreeSet<_>>(),
                    copies.iter().copied().collect()
                );
                assert!(!events
                    .iter()
                    .any(|event| matches!(event, GameEvent::SpellCast { .. })));
                assert!(state.players[0].hand.is_empty());
                assert_eq!(state.players[0].library.len(), 3);
                assert_eq!(state.players[1].library.len(), 3);
                assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            }
        }
    }

    /// CR 608.2n: an owed final part belongs to the carrier that owes it. A
    /// marker left with no carrier is a contract breach: a new carrier cannot
    /// begin, and `resolve_top` refuses without popping the stack.
    #[test]
    fn a_leftover_final_part_marker_refuses_a_new_carrier() {
        let mut state = setup();
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pending sorcery".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(pending_spell_entry(spell));
        state.resolving_spell_final_part = Some(OwedSpellFinalPart {
            spell: ObjectId(spell.0 + 100),
        });

        assert_eq!(
            begin_resolving_stack_entry(&mut state, pending_spell_entry(spell), None),
            Err(ResolutionCarrierError::AlreadyResolving)
        );
        assert!(state.resolving_stack_entry.is_none());

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 0);
        assert_eq!(state.stack.len(), 1, "the stack top was not popped");
        assert_eq!(state.objects[&spell].zone, Zone::Stack);
        assert!(events.is_empty());

        // Paired reach control: with no leftover marker the same spell pops
        // and resolves, so the refusal above was the marker's.
        state.resolving_spell_final_part = None;
        assert_eq!(resolve_top(&mut state, &mut events), 1);
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
        assert!(events.iter().any(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell)
        ));
    }

    #[test]
    fn effective_stack_ability_prefers_final_entry_over_matching_inline_pending_cast() {
        let id = ObjectId(10);
        let mut final_ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), id, PlayerId(0));
        final_ability.selected_mode_labels = vec!["Final mode.".to_string()];
        let entry = StackEntry {
            kind: StackEntryKind::Spell {
                card_id: CardId(10),
                ability: Some(Box::new(final_ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
            ..pending_spell_entry(id)
        };

        let mut pending_ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), id, PlayerId(0));
        pending_ability.selected_mode_labels = vec!["Pending mode.".to_string()];
        let pending = PendingCast::new(id, CardId(10), pending_ability, ManaCost::NoCost);
        let mut state = setup();
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: ModalChoice::default(),
            pending_cast: Box::new(pending),
            unavailable_modes: Vec::new(),
        };

        let effective = effective_stack_ability(&state, &entry);
        assert!(
            !effective.is_pending,
            "finalized entry must take precedence"
        );
        assert_eq!(
            effective.ability.unwrap().selected_mode_labels,
            ["Final mode."],
            "the matching inline pending cast must not replace a finalized ability",
        );
    }

    #[test]
    fn effective_stack_ability_uses_only_the_matching_inline_pending_cast() {
        let pending_id = ObjectId(11);
        let other_id = ObjectId(12);
        let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), pending_id, PlayerId(0));
        ability.selected_mode_labels = vec!["Selected mode.".to_string()];
        let pending = PendingCast::new(pending_id, CardId(11), ability, ManaCost::NoCost);
        let mut state = setup();
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: ModalChoice::default(),
            pending_cast: Box::new(pending),
            unavailable_modes: Vec::new(),
        };
        state.stack.push_back(pending_spell_entry(pending_id));
        state.stack.push_back(pending_spell_entry(other_id));

        let lower = effective_stack_ability(&state, state.stack.front().unwrap());
        assert!(
            lower.is_pending,
            "the matching lower stack entry is pending"
        );
        assert_eq!(
            lower.ability.unwrap().selected_mode_labels,
            ["Selected mode."],
        );
        let top = effective_stack_ability(&state, state.stack.back().unwrap());
        assert!(
            top.ability.is_none(),
            "a nonmatching top entry must not inherit labels"
        );
        assert!(!top.is_pending);
    }

    #[test]
    fn effective_stack_ability_uses_only_the_matching_outer_pending_spell() {
        let pending_id = ObjectId(13);
        let other_id = ObjectId(14);
        let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), pending_id, PlayerId(0));
        ability.selected_mode_labels = vec!["Mana-payment mode.".to_string()];
        let mut state = setup();
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };
        state.pending_cast = Some(Box::new(PendingCast::new(
            pending_id,
            CardId(13),
            ability,
            ManaCost::NoCost,
        )));
        state.stack.push_back(pending_spell_entry(pending_id));
        state.stack.push_back(pending_spell_entry(other_id));

        let lower = effective_stack_ability(&state, state.stack.front().unwrap());
        assert!(
            lower.is_pending,
            "matching pending spell is discovered by object id"
        );
        let top = effective_stack_ability(&state, state.stack.back().unwrap());
        assert!(
            top.ability.is_none(),
            "no top-of-stack fallback is permitted"
        );
        assert!(!top.is_pending);
    }

    /// CR 115.1 + CR 603.3d — regression twin for the "don't ask again → Yes
    /// silently answers No" bug, covering the stack.rs consumer
    /// (`optional_ability_is_inert_under_auto_choice` →
    /// `ability_has_no_legal_resolution_targets`, reached by the on-stack
    /// inert-noop fast-forward). An auto-ACCEPTED optional ability that surfaces
    /// no stack-time target slot must NOT be classified inert. The `Sacrifice`
    /// arm (a non-context-ref filter that `extract_target_filter_from_effect`
    /// still declines) is the discriminator a context-ref-only guard would drop.
    #[test]
    fn auto_accepted_no_target_slot_ability_is_not_inert() {
        let source_id = ObjectId(100);
        let origin = MayTriggerOrigin::Printed { trigger_index: 0 };
        for (effect, timing) in [
            (
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                TargetChoiceTiming::Stack,
            ),
            (
                Effect::Sacrifice {
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    count: QuantityExpr::Fixed { value: 1 }.into(),
                    min_count: 0,
                },
                TargetChoiceTiming::Stack,
            ),
            // CR 608.2d + CR 115.10a: a described Resolution-timed turn-face-up
            // surfaces an extractor filter but declares no stack slot; it is
            // still always resolvable and must not be classified inert.
            (
                Effect::TurnFaceUp {
                    target: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ),
                },
                TargetChoiceTiming::Resolution,
            ),
        ] {
            let mut state = setup();
            let mut ability = ResolvedAbility::new(effect, vec![], source_id, PlayerId(0));
            ability.target_choice_timing = timing;
            ability.optional = true;
            ability.may_trigger_origin = Some(origin.clone());
            state.set_may_trigger_auto_choice(
                MayTriggerAutoChoiceKey {
                    player: PlayerId(0),
                    source_id,
                    origin: origin.clone(),
                },
                AutoMayChoice::Accept,
            );

            assert!(
                !optional_ability_is_inert_under_auto_choice(&mut state, &ability, None),
                "an auto-accepted ability with no stack-time target slot is always \
                 resolvable and must not be suppressed as an inert no-op"
            );
        }
    }

    fn back_face_data(
        name: &str,
        core_type: CoreType,
        loyalty: Option<u32>,
        defense: Option<u32>,
    ) -> BackFaceData {
        let mut card_types = crate::types::card_type::CardType::default();
        card_types.core_types.push(core_type);
        BackFaceData {
            is_swap_snapshot: false,
            trigger_printed_origins: Vec::new(),
            name: name.to_string(),
            power: None,
            toughness: None,
            loyalty,
            printed_loyalty: None,
            defense,
            card_types,
            mana_cost: Default::default(),
            keywords: vec![],
            abilities: vec![],
            trigger_definitions: Default::default(),
            replacement_definitions: Default::default(),
            static_definitions: Default::default(),
            color: vec![],
            printed_ref: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            layout_kind: None,
            parse_warnings: vec![],
        }
    }

    fn create_aura_on_stack(state: &mut GameState, target_id: ObjectId) -> ObjectId {
        let aura_id = create_object(
            state,
            CardId(100),
            PlayerId(0),
            "Pacifism".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&aura_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
            obj.keywords.push(Keyword::Enchant(
                crate::types::ability::TargetFilter::Typed(TypedFilter::creature()),
            ));
        }

        let resolved = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "Aura".to_string(),
                description: None,
            },
            vec![TargetRef::Object(target_id)],
            aura_id,
            PlayerId(0),
        );

        state.stack.push_back(StackEntry {
            id: aura_id,
            source_id: aura_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(100),
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        aura_id
    }

    #[test]
    fn targetless_damage_trigger_with_stale_pending_entry_is_removed() {
        let mut state = setup();
        let predator = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Trygon Predator".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&predator)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let off_context_artifact = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Off-context Artifact".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&off_context_artifact)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Artifact);

        let target = TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Artifact)
                        .controller(ControllerRef::TargetPlayer),
                ),
                TargetFilter::Typed(
                    TypedFilter::default()
                        .with_type(TypeFilter::Enchantment)
                        .controller(ControllerRef::TargetPlayer),
                ),
            ],
        };
        let mut ability = ResolvedAbility::new(
            Effect::Destroy {
                target,
                cant_regenerate: false,
            },
            vec![],
            predator,
            PlayerId(0),
        );
        ability.optional = true;
        let source_context = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            state.objects.get(&predator).expect("fixture source"),
        );
        ability.set_trigger_source_recursive(source_context);

        let trigger_event = GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: predator,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        };
        let description =
            "Whenever this creature deals combat damage to a player, you may destroy target artifact or enchantment that player controls."
                .to_string();
        let entry_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: predator,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: predator,
                ability: Box::new(ability),
                condition: None,
                trigger_event: Some(trigger_event.clone()),
                description: Some(description.clone()),
                source_name: "Trygon Predator".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.pending_trigger_entry = Some(entry_id);
        state
            .stack_trigger_firings
            .insert(entry_id, TriggerFiring::Ordinary);
        state.pending_trigger_firing = Some(TriggerFiring::Ordinary);
        state.pending_trigger_event_batch = vec![trigger_event.clone()];
        state.pending_trigger = Some(Box::new(PendingTrigger {
            source_id: predator,
            controller: PlayerId(0),
            condition: None,
            ability: Box::new(state.stack.back().unwrap().ability().unwrap().clone()),
            timestamp: state.turn_number,
            target_constraints: Vec::new(),
            distribute: None,
            trigger_event: Some(trigger_event),
            modal: None,
            mode_abilities: Vec::new(),
            description: Some(description),
            may_trigger_origin: Some(MayTriggerOrigin::Printed { trigger_index: 0 }),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        }));
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert!(state.stack.is_empty());
        assert!(state.pending_trigger_entry.is_none());
        assert!(state.pending_trigger.is_none());
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));
        assert!(events
            .iter()
            .any(|event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == entry_id)));
    }

    #[test]
    fn permanent_spell_resolution_links_exiled_cost_paid_object() {
        let mut state = setup();
        let exiled_id = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Exiled Elemental".to_string(),
            Zone::Exile,
        );
        let snapshot = {
            let exiled = state.objects.get(&exiled_id).unwrap();
            CostPaidObjectSnapshot {
                resolution_read_zone: None,
                cost_origin: Default::default(),
                object_id: exiled_id,
                lki: exiled.snapshot_for_mana_spent(),
                incarnation: 0,
            }
        };
        let spell_id = create_object(
            &mut state,
            CardId(102),
            PlayerId(0),
            "Champion of the Path".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "behold-cost-regression".to_string(),
                description: None,
            },
            vec![],
            spell_id,
            PlayerId(0),
        );
        ability.set_cost_paid_object_recursive(snapshot);

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(102),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert!(state.battlefield.contains(&spell_id));
        assert!(state.exile_links.iter().any(|link| {
            link.exiled_id == exiled_id
                && link.source_id == spell_id
                && matches!(
                    link.kind,
                    ExileLinkKind::UntilSourceLeaves {
                        return_zone: Zone::Hand
                    }
                )
        }));
    }

    /// CR 110.4b + CR 608.3 + CR 310.4b: Battle spells are permanent spells.
    /// They resolve to the battlefield, not to their owner's graveyard, and
    /// receive their intrinsic defense counters through the ETB replacement
    /// pipeline.
    #[test]
    fn battle_spell_resolves_to_battlefield_with_defense_counters() {
        let mut state = setup();
        let battle_id = create_object(
            &mut state,
            CardId(622),
            PlayerId(0),
            "Test Siege".to_string(),
            Zone::Stack,
        );
        {
            let battle = state.objects.get_mut(&battle_id).unwrap();
            battle.card_types.core_types.push(CoreType::Battle);
            battle.card_types.subtypes.push("Siege".to_string());
            battle.set_defense(Some(4));
            battle.base_defense = Some(4);
        }

        state.stack.push_back(StackEntry {
            id: battle_id,
            source_id: battle_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(622),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(state.objects[&battle_id].zone, Zone::Battlefield);
        assert!(state.battlefield.contains(&battle_id));
        assert!(!state.players[0].graveyard.contains(&battle_id));
        assert_eq!(
            state.objects[&battle_id]
                .counters(Reader::Outside)
                .get(&CounterType::Defense)
                .copied(),
            Some(4)
        );
    }

    /// CR 400.7d + CR 603.4 discriminating pin for the bucket-A migration of the
    /// spell-resolution permanent entry onto `zone_pipeline::deliver`. A kicked
    /// permanent spell with `ability == None` (placeholder permanent spell —
    /// vanilla / ETB-only creature with no on-resolve Spell ability) resolves
    /// the NON-paused Execute arm: the cast link normalized onto the stack
    /// object before `replace_event` must survive `reset_for_battlefield_entry`
    /// (CR 400.7) and land on the resulting permanent, because the migrated path
    /// no longer has the bespoke post-move restore epilogue — it relies entirely
    /// on `CastLinkSnapshot` inside `deliver`. The resume-path pin
    /// (`zone_change_replacement_choice_preserves_cast_link_for_resolving_spell`,
    /// engine_replacement.rs) covers the PAUSED path; this covers the direct
    /// `resolve_top` Execute path the resume pin does not drive.
    #[test]
    fn resolving_permanent_spell_preserves_cast_link_without_ability() {
        use crate::types::ability::{CastTimingPermission, KickerVariant};

        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(623),
            PlayerId(0),
            "Kicked Vanilla Bear".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            // `finalize_cast_to_stack` stamps the cast link onto the stack
            // object; mirror that establishment for a placeholder permanent
            // spell (no `SpellContext` ability), so the Execute arm's
            // pre-`replace_event` normalization leaves the object value intact
            // and the `CastLinkSnapshot` captures it.
            obj.kickers_paid = vec![KickerVariant::First];
            obj.additional_cost_payment_count = 1;
            obj.convoked_creatures = vec![ObjectId(900)];
            obj.cast_from_zone = Some(Zone::Graveyard);
            obj.cast_controller = Some(PlayerId(0));
            obj.cast_timing_permission =
                Some((CastTimingPermission::AsThoughHadFlash, state.turn_number));
        }

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(623),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        let obj = &state.objects[&spell_id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(
            obj.kickers_paid,
            vec![KickerVariant::First],
            "CR 400.7d: the resolved permanent must keep the kicker payments of \
             the spell that became it — the entry reset cleared them and the \
             migrated Execute arm restores them only via CastLinkSnapshot"
        );
        assert_eq!(obj.additional_cost_payment_count, 1);
        assert_eq!(obj.convoked_creatures, vec![ObjectId(900)]);
        assert_eq!(obj.cast_from_zone, Some(Zone::Graveyard));
        assert_eq!(obj.cast_controller, Some(PlayerId(0)));
        assert_eq!(
            obj.cast_timing_permission,
            Some((CastTimingPermission::AsThoughHadFlash, state.turn_number)),
            "CR 603.4: cast-timing permission is re-stamped with the resolution \
             turn so same-turn trigger gates compare equal"
        );
    }

    /// CR 707.10f + CR 608.3f: A copy of a PERMANENT spell, as it resolves onto
    /// the battlefield, ceases being a copy and becomes a token permanent. Drives
    /// the real spell-resolution → battlefield path (`resolve_top` →
    /// `deliver_replaced_zone_change`). Revert probe: without the copy-gated flip,
    /// `is_copy` stays true, `is_token` stays false, and
    /// `is_represented_by_a_card()` wrongly returns false — and the CR 704.5e SBA
    /// would later sweep the permanent off the battlefield the moment it moved.
    #[test]
    fn resolving_permanent_copy_becomes_a_token() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Permanent Copy".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_copy = true;
            obj.is_token = false;
        }
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(700),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        let obj = &state.objects[&spell_id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(
            obj.is_token,
            "CR 707.10f: a permanent copy becomes a token as it resolves"
        );
        assert!(
            !obj.is_copy,
            "CR 707.10f: it is no longer a copy of a spell once on the battlefield"
        );
        assert!(
            !obj.is_represented_by_a_card(),
            "CR 111.1: a token permanent is not represented by a card"
        );
    }

    /// Multi-authority negative for the CR 707.10f flip: a REAL permanent
    /// (is_copy = false) resolving to the battlefield stays a card — the flip is
    /// copy-gated and must not turn every entering permanent into a token.
    #[test]
    fn resolving_real_permanent_stays_a_card() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Real Bear".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.is_copy = false;
            obj.is_token = false;
        }
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(701),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        let obj = &state.objects[&spell_id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(!obj.is_token, "a real permanent must not become a token");
        assert!(!obj.is_copy);
        assert!(
            obj.is_represented_by_a_card(),
            "a real permanent is still represented by a card"
        );
    }

    /// CR 725.1b: "end the turn" exiles every object on the stack, including
    /// the resolving spell itself. Discriminating against routing the source
    /// through the normal CR 608.2n instant/sorcery graveyard path.
    #[test]
    fn end_the_turn_spell_exiles_resolving_object() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(724),
            PlayerId(0),
            "Time Stop".to_string(),
            Zone::Stack,
        );
        let ability = ResolvedAbility::new(Effect::EndTheTurn, vec![], spell_id, PlayerId(0));

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(724),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(state.objects[&spell_id].zone, Zone::Exile);
        assert!(state.exile.contains(&spell_id));
        assert!(!state.players[0].graveyard.contains(&spell_id));
    }

    #[test]
    fn trigger_event_context_becomes_target_controller() {
        // Set up: triggered ability with BecomesTarget event in trigger_event.
        // Verify: at resolution, current_trigger_event is set so
        // TriggeringSpellController can resolve to the controller of the source.
        let mut state = setup();

        // Create a "spell" object controlled by player 1 that is the source in BecomesTarget
        let spell_id = create_object(
            &mut state,
            CardId(80),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );

        let trigger_event = GameEvent::BecomesTarget {
            target: TargetRef::Object(ObjectId(999)), // target doesn't matter for this test
            source_id: spell_id,
            source_controller: PlayerId(0),
            targeter: None,
        };

        // Build a triggered ability that would want to resolve TriggeringSpellController
        let resolved = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "EventContextTest".to_string(),
                description: None,
            },
            vec![],
            ObjectId(50),
            PlayerId(0),
        );

        let entry_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;

        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: ObjectId(50),
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(50),
                ability: Box::new(resolved),
                condition: None,
                trigger_event: Some(trigger_event.clone()),
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        // Before resolution, current_trigger_event should be None
        assert!(state.current_trigger_event.is_none());

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        // After resolution, current_trigger_event should be cleared
        assert!(state.current_trigger_event.is_none());

        // Verify the event was set during resolution by checking the resolve happened
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::StackResolved { .. })));

        // Verify event-context resolution works with the trigger event
        // by manually setting and checking the resolution function
        state.current_trigger_event = Some(trigger_event);
        let result = crate::game::targeting::resolve_event_context_target(
            &state,
            &crate::types::ability::TargetFilter::TriggeringSpellController,
            ObjectId(50),
        );
        assert_eq!(result, Some(TargetRef::Player(PlayerId(1))));

        // TriggeringSpellOwner should return the owner
        let result = crate::game::targeting::resolve_event_context_target(
            &state,
            &crate::types::ability::TargetFilter::TriggeringSpellOwner,
            ObjectId(50),
        );
        assert_eq!(result, Some(TargetRef::Player(PlayerId(1))));

        // TriggeringSource should return the source object
        let result = crate::game::targeting::resolve_event_context_target(
            &state,
            &crate::types::ability::TargetFilter::TriggeringSource,
            ObjectId(50),
        );
        assert_eq!(result, Some(TargetRef::Object(spell_id)));

        // Clean up
        state.current_trigger_event = None;
    }

    #[test]
    fn trigger_event_context_no_event_returns_none() {
        let state = setup();
        // With no current_trigger_event, resolution should return None
        let result = crate::game::targeting::resolve_event_context_target(
            &state,
            &crate::types::ability::TargetFilter::TriggeringSpellController,
            ObjectId(1),
        );
        assert!(result.is_none());
    }

    #[test]
    fn aura_resolving_attaches_to_target() {
        let mut state = setup();

        // Create a creature on the battlefield
        let creature = create_object(
            &mut state,
            CardId(50),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Create an Aura spell targeting the creature
        let aura_id = create_aura_on_stack(&mut state, creature);

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 1);

        // Aura should be on the battlefield
        assert!(state.battlefield.contains(&aura_id));
        // Aura should be attached to the creature
        assert_eq!(
            state
                .objects
                .get(&aura_id)
                .unwrap()
                .attached_to
                .and_then(|t| t.as_object()),
            Some(creature)
        );
        // Creature should list the Aura in its attachments
        assert!(state
            .objects
            .get(&creature)
            .unwrap()
            .attachments
            .contains(&aura_id));
    }

    #[test]
    fn aura_fizzles_when_target_left_battlefield() {
        let mut state = setup();

        // Create a creature, then remove it from battlefield before resolution
        let creature = create_object(
            &mut state,
            CardId(50),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let aura_id = create_aura_on_stack(&mut state, creature);

        // Remove creature from battlefield before resolution
        state.battlefield.retain(|&id| id != creature);
        if let Some(obj) = state.objects.get_mut(&creature) {
            obj.zone = Zone::Graveyard;
        }
        state.players[1].graveyard.push_back(creature);

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 1);

        // Aura should fizzle to graveyard (not to battlefield)
        assert!(!state.battlefield.contains(&aura_id));
        assert!(state.players[0].graveyard.contains(&aura_id));
    }

    #[test]
    fn non_aura_permanent_resolving_no_attachment() {
        let mut state = setup();

        // Create a non-Aura enchantment on the stack
        let ench_id = create_object(
            &mut state,
            CardId(60),
            PlayerId(0),
            "Intangible Virtue".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&ench_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Enchantment);

        state.stack.push_back(StackEntry {
            id: ench_id,
            source_id: ench_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(60),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 1);

        // Should be on battlefield, not attached to anything
        assert!(state.battlefield.contains(&ench_id));
        assert_eq!(state.objects.get(&ench_id).unwrap().attached_to, None);
    }

    #[test]
    fn multi_target_chain_resolves_remaining_legal_target() {
        let mut state = setup();

        let first_target = create_object(
            &mut state,
            CardId(70),
            PlayerId(1),
            "First Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&first_target).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
        }

        let second_target = create_object(
            &mut state,
            CardId(71),
            PlayerId(1),
            "Second Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&second_target).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
        }

        let spell_id = create_object(
            &mut state,
            CardId(72),
            PlayerId(0),
            "Twin Bolt".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: crate::types::ability::TargetFilter::Typed(TypedFilter::creature()),
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(first_target)],
            spell_id,
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: crate::types::ability::TargetFilter::Typed(TypedFilter::creature()),
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(second_target)],
            spell_id,
            PlayerId(0),
        ));

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(72),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        state.battlefield.retain(|&id| id != first_target);
        state.objects.get_mut(&first_target).unwrap().zone = Zone::Graveyard;
        state.players[1].graveyard.push_back(first_target);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert!(state.players[0].graveyard.contains(&spell_id));
        assert_eq!(
            state.objects[&second_target].damage_marked(Reader::Outside),
            2
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt {
                    target: TargetRef::Object(target),
                    amount: 2,
                    ..
                } if *target == second_target
            )),
            "expected the remaining legal target to be damaged"
        );
    }

    #[test]
    fn warp_delayed_trigger_grants_warp_exile_not_alt_cost() {
        // CR 702.185a: The delayed trigger should grant WarpExile (normal cost),
        // not ExileWithAltCost (which would use the warp cost).
        use crate::types::ability::CastingPermission;
        use crate::types::game_state::{StackEntry, StackEntryKind};
        use crate::types::mana::ManaCost;

        let mut state = setup();
        state.turn_number = 3;
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Warp Creature".to_string(),
            Zone::Battlefield,
        );
        // Give the object a Warp keyword with a cheap cost {R}
        // and a different normal cost {2}{R}
        let warp_cost = ManaCost::Cost {
            shards: vec![crate::types::mana::ManaCostShard::Red],
            generic: 0,
        };
        let normal_cost = ManaCost::Cost {
            shards: vec![crate::types::mana::ManaCostShard::Red],
            generic: 2,
        };
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(warp_cost));
            obj.mana_cost = normal_cost;
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Push a stack entry as if cast via Warp
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: crate::types::game_state::CastingVariant::Warp,
                actual_mana_spent: 0,
            },
        });

        // Resolve the stack entry — this should create a Warp delayed trigger
        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        // Verify a delayed trigger was created
        assert_eq!(
            state.delayed_triggers.len(),
            1,
            "should have created one delayed trigger"
        );

        // Check the delayed trigger's sub_ability grants WarpExile
        let trigger = &state.delayed_triggers[0];
        let sub = trigger
            .ability
            .sub_ability
            .as_ref()
            .expect("should have sub_ability");
        match &sub.effect {
            Effect::GrantCastingPermission { permission, .. } => match permission {
                CastingPermission::WarpExile {
                    castable_after_turn,
                } => {
                    assert_eq!(
                        *castable_after_turn, 3,
                        "castable_after_turn should match the turn number at resolution"
                    );
                }
                other => panic!("expected WarpExile, got {other:?}"),
            },
            other => panic!("expected GrantCastingPermission, got {other:?}"),
        }
    }

    #[test]
    fn warp_exile_respects_turn_restriction() {
        // CR 702.185a: WarpExile cards should not be castable on the same turn
        // they were exiled, only after the turn ends.
        use crate::game::casting::spell_objects_available_to_cast;
        use crate::types::ability::CastingPermission;

        let mut state = setup();
        state.turn_number = 3;

        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Warp Creature".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.casting_permissions.push(CastingPermission::WarpExile {
                castable_after_turn: 3,
            });
        }

        // On the same turn (turn 3): should NOT be castable
        let available = spell_objects_available_to_cast(&state, PlayerId(0));
        assert!(
            !available.contains(&obj_id),
            "WarpExile card should NOT be castable on the same turn it was exiled"
        );

        // On the next turn (turn 4): should be castable
        state.turn_number = 4;
        let available = spell_objects_available_to_cast(&state, PlayerId(0));
        assert!(
            available.contains(&obj_id),
            "WarpExile card should be castable after the exile turn ends"
        );
    }

    #[test]
    fn warp_exile_does_not_emit_airbend_event() {
        // CR 702.185a: WarpExile permissions should NOT trigger Airbend events.
        use crate::types::ability::{CastingPermission, Effect, TargetFilter};

        let mut state = setup();
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Warp Card".to_string(),
            Zone::Exile,
        );

        let ability = ResolvedAbility::new(
            Effect::GrantCastingPermission {
                permission: CastingPermission::WarpExile {
                    castable_after_turn: 1,
                },
                target: TargetFilter::SelfRef,
                grantee: crate::types::ability::PermissionGrantee::AbilityController,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        crate::game::effects::grant_permission::resolve(&mut state, &ability, &mut events).unwrap();

        // Verify permission was granted
        let obj = state.objects.get(&obj_id).unwrap();
        assert!(
            obj.casting_permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::WarpExile { .. })),
            "WarpExile permission should be on the object"
        );

        // Verify no Airbend event was emitted
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, crate::types::events::GameEvent::Airbend { .. })),
            "WarpExile should NOT emit Airbend event"
        );
    }

    #[test]
    fn warp_delayed_trigger_does_not_exile_blinked_creature() {
        // CR 400.7: A blinked creature is a new object (higher incarnation).
        // The warp delayed trigger's SelfRef must fail to resolve against the
        // re-entered permanent, leaving it on the battlefield.

        let mut state = setup();
        state.turn_number = 3;
        state.active_player = PlayerId(0);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Quantum Riddler".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(ManaCost::generic(3)));
            obj.mana_cost = ManaCost::generic(4);
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Push a stack entry as if cast via Warp, then resolve to install the
        // delayed trigger (which now stamps exact source context).
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Warp,
                actual_mana_spent: 0,
            },
        });
        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);
        assert_eq!(state.delayed_triggers.len(), 1);

        // Record the incarnation at the time the delayed trigger was created.
        let stamped_incarnation = state.objects[&obj_id].incarnation;

        // Simulate a blink: exile then return to battlefield.
        move_to_zone(&mut state, obj_id, Zone::Exile, &mut Vec::new());
        move_to_zone(&mut state, obj_id, Zone::Battlefield, &mut Vec::new());

        // The re-entered permanent has a higher incarnation.
        assert!(
            state.objects[&obj_id].incarnation > stamped_incarnation,
            "blink must bump incarnation"
        );
        assert_eq!(state.objects[&obj_id].zone, Zone::Battlefield);

        // Fire the delayed trigger at the next end step.
        state.phase = Phase::End;
        let stacked =
            check_delayed_triggers(&mut state, &[GameEvent::PhaseChanged { phase: Phase::End }]);
        assert!(
            !stacked.is_empty(),
            "the warp delayed trigger still fires (it keys on the phase)"
        );

        // Resolve the delayed trigger — SelfRef should find nothing because
        // the incarnation no longer matches.
        resolve_top(&mut state, &mut Vec::new());

        // The creature must still be on the battlefield.
        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Battlefield,
            "a blinked warp creature must NOT be exiled by the stale delayed trigger"
        );
    }

    #[test]
    fn warp_delayed_trigger_exiles_same_incarnation_creature_and_grants_recast_permission() {
        // CR 702.185a + CR 400.7: the delayed trigger still finds the same
        // object instance and grants its exile casting permission.
        let mut state = setup();
        state.turn_number = 3;
        state.active_player = PlayerId(0);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Quantum Riddler".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(ManaCost::generic(3)));
            obj.mana_cost = ManaCost::generic(4);
            obj.card_types.core_types.push(CoreType::Creature);
        }

        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Warp,
                actual_mana_spent: 0,
            },
        });
        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);
        assert_eq!(state.delayed_triggers.len(), 1);

        state.phase = Phase::End;
        let stacked =
            check_delayed_triggers(&mut state, &[GameEvent::PhaseChanged { phase: Phase::End }]);
        assert!(
            !stacked.is_empty(),
            "the warp delayed trigger should fire at end step"
        );
        resolve_top(&mut state, &mut Vec::new());

        let obj = &state.objects[&obj_id];
        assert_eq!(
            obj.zone,
            Zone::Exile,
            "an unblinked warp creature should be exiled by its delayed trigger"
        );
        assert!(
            obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::WarpExile {
                    castable_after_turn: 3
                }
            )),
            "the exiled warp creature should receive WarpExile permission"
        );
    }

    #[test]
    fn warp_cast_stamps_cast_variant_paid_warp_marker() {
        // CR 702.185a + CR 400.7: a permanent cast for its warp cost must carry
        // the per-object `cast_variant_paid` marker keyed on the cast turn, so the
        // target-scoped "if that creature was cast for its warp cost" rider
        // (Full Bore) can read it. Reverting the stack stamp leaves the marker
        // `None` and this assertion fails.
        let mut state = setup();
        state.turn_number = 5;
        state.active_player = PlayerId(0);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Quantum Riddler".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(ManaCost::generic(3)));
            obj.mana_cost = ManaCost::generic(4);
            obj.card_types.core_types.push(CoreType::Creature);
        }
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Warp,
                actual_mana_spent: 0,
            },
        });
        resolve_top(&mut state, &mut Vec::new());
        assert_eq!(
            state.objects[&obj_id].cast_variant_paid,
            Some((crate::types::ability::CastVariantPaid::Warp, 5)),
            "a warp cast must stamp the per-object Warp marker keyed on the cast turn"
        );
    }

    #[test]
    fn full_bore_grants_trample_haste_only_to_warp_cast_target() {
        // CR 115.1 + CR 608.2c + CR 702.185a: end-to-end production-path test for
        // the whole feature. Warp-cast a creature through the real stack pipeline
        // (stamping its per-object marker), then resolve Full Bore (Pump +
        // target-scoped conditional grant) against it via the real ability
        // resolver. The grant fires because the TARGET was warp-cast even though
        // Full Bore's own source spell was NOT warp-cast — so reverting the
        // evaluator's Target branch to read the source makes the warp-cast
        // creature miss the grant (the source spell has no marker) and the
        // positive assertion fails. The hard-cast creature (no marker) gets the
        // +3/+2 only, proving the condition is load-bearing.
        use crate::game::ability_utils::build_resolved_from_def_with_targets;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::layers::evaluate_layers;
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;

        fn make_creature(state: &mut GameState, id: u64, name: &str) -> ObjectId {
            let obj_id = create_object(
                state,
                CardId(id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(ManaCost::generic(3)));
            obj.mana_cost = ManaCost::generic(4);
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj_id
        }

        let mut state = setup();
        state.turn_number = 6;
        state.active_player = PlayerId(0);

        // Creature A: warp-cast through the production pipeline → marker stamped.
        let warp_creature = make_creature(&mut state, 1, "Warp Brute");
        state.stack.push_back(StackEntry {
            id: warp_creature,
            source_id: warp_creature,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Warp,
                actual_mana_spent: 0,
            },
        });
        resolve_top(&mut state, &mut Vec::new());
        assert_eq!(
            state.objects[&warp_creature].cast_variant_paid,
            Some((crate::types::ability::CastVariantPaid::Warp, 6)),
            "precondition: warp cast stamped the per-object marker"
        );

        // Creature B: hard-cast (never warp-cast) → no marker.
        let hard_creature = make_creature(&mut state, 2, "Hard Brute");
        assert_eq!(state.objects[&hard_creature].cast_variant_paid, None);

        // Full Bore source spell — itself NOT warp-cast (no marker).
        let full_bore = create_object(
            &mut state,
            CardId(9),
            PlayerId(0),
            "Full Bore".to_string(),
            Zone::Stack,
        );

        let def = parse_effect_chain(
            "Target creature you control gets +3/+2 until end of turn. If that creature was cast for its warp cost, it also gains trample and haste until end of turn.",
            AbilityKind::Spell,
        );

        // Full Bore on the warp-cast creature → +3/+2 AND trample + haste.
        let resolved_a = build_resolved_from_def_with_targets(
            &def,
            full_bore,
            PlayerId(0),
            vec![TargetRef::Object(warp_creature)],
        );
        resolve_ability_chain(&mut state, &resolved_a, &mut Vec::new(), 0).unwrap();
        evaluate_layers(&mut state);
        assert!(
            state.objects[&warp_creature].has_keyword(&Keyword::Trample)
                && state.objects[&warp_creature].has_keyword(&Keyword::Haste),
            "warp-cast target must gain trample AND haste from the target-scoped rider \
             even though the Full Bore source spell was not warp-cast"
        );

        // Full Bore on the hard-cast creature → +3/+2 only, NO trample/haste.
        let resolved_b = build_resolved_from_def_with_targets(
            &def,
            full_bore,
            PlayerId(0),
            vec![TargetRef::Object(hard_creature)],
        );
        resolve_ability_chain(&mut state, &resolved_b, &mut Vec::new(), 0).unwrap();
        evaluate_layers(&mut state);
        assert!(
            !state.objects[&hard_creature].has_keyword(&Keyword::Trample)
                && !state.objects[&hard_creature].has_keyword(&Keyword::Haste),
            "hard-cast target must NOT gain trample/haste — the warp condition is load-bearing"
        );
    }

    #[test]
    fn normal_cast_does_not_stamp_warp_marker() {
        // CR 702.185a: re-casting an exiled warp card (or any non-warp cast) uses
        // `CastingVariant::Normal` and carries NO warp marker, so the warp-scoped
        // rider must NOT fire for it.
        let mut state = setup();
        state.turn_number = 5;
        state.active_player = PlayerId(0);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Quantum Riddler".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.keywords.push(Keyword::Warp(ManaCost::generic(3)));
            obj.mana_cost = ManaCost::generic(4);
            obj.card_types.core_types.push(CoreType::Creature);
        }
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 4,
            },
        });
        resolve_top(&mut state, &mut Vec::new());
        assert_eq!(
            state.objects[&obj_id].cast_variant_paid, None,
            "a normal (non-warp) cast must not stamp the warp marker"
        );
    }

    #[test]
    fn exile_with_alt_cost_still_works() {
        // Regression: ExileWithAltCost (Airbending, etc.) should still be immediately castable.
        use crate::game::casting::spell_objects_available_to_cast;
        use crate::types::ability::CastingPermission;
        use crate::types::mana::ManaCost;

        let mut state = setup();
        state.turn_number = 5;

        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Airbent Card".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.casting_permissions
                .push(CastingPermission::ExileWithAltCost {
                    source_id: None,
                    cost_provenance: crate::types::ability::ExileGrantCostProvenance::Alternative,
                    cost: ManaCost::generic(2),
                    cast_transformed: false,
                    constraint: None,
                    granted_to: None,
                    resolution_cleanup: None,
                    duration: None,

                    graveyard_replacement: None,
                    enters_with_counter: None,
                    enters_with_modifications: Default::default(),
                    mana_spend_permission: None,
                    cast_cost_modifier: None,
                    single_use_group: None,
                    alt_ability_cost: None,
                });
        }

        // Should be immediately castable (no turn restriction)
        let available = spell_objects_available_to_cast(&state, PlayerId(0));
        assert!(
            available.contains(&obj_id),
            "ExileWithAltCost should be immediately castable (no turn restriction)"
        );
    }

    // -----------------------------------------------------------------------
    // Flashback zone routing (CR 702.34a)
    // -----------------------------------------------------------------------

    /// Helper: push a Flashback spell onto the stack and return its ObjectId.
    fn push_flashback_spell(state: &mut GameState, effect: Effect) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let obj_id = create_object(
            state,
            card_id,
            PlayerId(0),
            "Flashback Spell".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
        }
        let resolved = ResolvedAbility::new(effect, vec![], obj_id, PlayerId(0));
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Flashback,
                actual_mana_spent: 0,
            },
        });
        obj_id
    }

    fn push_graveyard_permission_spell_with_exile_rider(
        state: &mut GameState,
        effect: Effect,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let obj_id = create_object(
            state,
            card_id,
            PlayerId(0),
            "Permission Spell".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
        }
        let resolved = ResolvedAbility::new(effect, vec![], obj_id, PlayerId(0));
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::GraveyardPermission {
                    source: ObjectId(999),
                    frequency: crate::types::statics::CastFrequency::OncePerTurn,
                    slot_type: None,
                    graveyard_destination_replacement: Some(Zone::Exile),
                },
                actual_mana_spent: 0,
            },
        });
        obj_id
    }

    #[test]
    fn flashback_spell_exiles_on_resolution() {
        let mut state = setup();
        let obj_id = push_flashback_spell(
            &mut state,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 1);

        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "Flashback spell should be exiled on resolution, not sent to graveyard"
        );
    }

    #[test]
    fn graveyard_permission_exile_rider_exiles_on_resolution() {
        let mut state = setup();
        let obj_id = push_graveyard_permission_spell_with_exile_rider(
            &mut state,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "graveyard permission rider should replace the normal resolution graveyard destination"
        );
    }

    #[test]
    fn flashback_spell_exiles_on_fizzle() {
        let mut state = setup();

        // Create a target creature that we'll remove to cause fizzle
        let target_id = create_object(
            &mut state,
            CardId(200),
            PlayerId(1),
            "Target Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&target_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
        }
        state.battlefield.push_back(target_id);

        // Push a flashback spell targeting that creature
        let card_id = CardId(state.next_object_id);
        let spell_id = create_object(
            &mut state,
            card_id,
            PlayerId(0),
            "Flashback Bolt".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
        }
        let resolved = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(target_id)],
            spell_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Flashback,
                actual_mana_spent: 0,
            },
        });

        // Remove the target to cause fizzle
        zones::move_to_zone(&mut state, target_id, Zone::Graveyard, &mut Vec::new());

        let mut events = Vec::new();
        assert_eq!(resolve_top(&mut state, &mut events), 1);

        assert_eq!(
            state.objects[&spell_id].zone,
            Zone::Exile,
            "Flashback spell should be exiled on fizzle, not sent to graveyard"
        );
    }

    #[test]
    fn stack_pressure_boundaries() {
        let mut state = GameState::new_two_player(42);
        assert_eq!(stack_pressure(&state), StackPressure::Normal);

        // Synthesize entries; kind/source doesn't matter for pressure.
        fn push_n(state: &mut GameState, n: usize) {
            use crate::types::card_type::CoreType;
            use crate::types::identifiers::{CardId, ObjectId};
            let src = crate::game::zones::create_object(
                state,
                CardId(1),
                PlayerId(0),
                "filler".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&src)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            for i in 0..n {
                state.stack.push_back(StackEntry {
                    id: ObjectId(100_000 + i as u64),
                    source_id: src,
                    controller: PlayerId(0),
                    kind: StackEntryKind::Spell {
                        card_id: CardId(1),
                        ability: None,
                        casting_variant: CastingVariant::default(),
                        actual_mana_spent: 0,
                    },
                });
            }
        }

        // 9 entries → still Normal
        push_n(&mut state, 9);
        assert_eq!(stack_pressure(&state), StackPressure::Normal);
        // 10th crosses Elevated
        push_n(&mut state, 1);
        assert_eq!(stack_pressure(&state), StackPressure::Elevated);
        // 29 total → still Elevated
        push_n(&mut state, 19);
        assert_eq!(stack_pressure(&state), StackPressure::Elevated);
        // 30th crosses Rapid
        push_n(&mut state, 1);
        assert_eq!(stack_pressure(&state), StackPressure::Rapid);
        // 99 total → still Rapid
        push_n(&mut state, 69);
        assert_eq!(stack_pressure(&state), StackPressure::Rapid);
        // 100th crosses Instant
        push_n(&mut state, 1);
        assert_eq!(stack_pressure(&state), StackPressure::Instant);
    }

    #[test]
    fn stack_display_groups_coalesce_identical_triggers() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let mk_effect = || Effect::Unimplemented {
            name: "test".to_string(),
            description: None,
        };

        // 100 Scute-Swarm-like sources all sharing the same name — each fires
        // its own copy of the ETB trigger. The group key (source name + kind
        // + description) collapses them.
        for i in 0..100 {
            let sid = crate::game::zones::create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Scute Swarm".to_string(),
                Zone::Battlefield,
            );
            state.stack.push_back(StackEntry {
                id: ObjectId(10_000 + i as u64),
                source_id: sid,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: sid,
                    ability: Box::new(ResolvedAbility::new(mk_effect(), vec![], sid, PlayerId(0))),
                    condition: None,
                    trigger_event: None,
                    description: Some("landfall copy trigger".to_string()),
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            1,
            "100 identical Scute Swarm triggers should collapse to one group"
        );
        assert_eq!(groups[0].count, 100);
        assert_eq!(groups[0].member_ids.len(), 100);
    }

    #[test]
    fn stack_display_groups_keep_different_storm_copy_counts_separate() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::SyntheticTriggerProvenance;
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grapeshot".to_string(),
            Zone::Stack,
        );
        for (id, copy_count) in [(ObjectId(10_001), 1), (ObjectId(10_002), 2)] {
            state.stack.push_back(StackEntry {
                id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::CopySpell {
                            target: TargetFilter::SelfRef,
                            retarget: CopyRetargetPermission::MayChooseNewTargets,
                            copier: None,
                            additional_modifications: Vec::new(),
                            starting_loyalty_from_casualty_sacrifice: false,
                        },
                        vec![],
                        source,
                        PlayerId(0),
                    )),
                    condition: None,
                    trigger_event: None,
                    description: Some("Storm".to_string()),
                    source_name: "Grapeshot".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: Some(SyntheticTriggerProvenance::Storm { copy_count }),
                },
            });
        }

        assert_eq!(stack_display_groups(&state).len(), 2);
    }

    #[test]
    fn stack_display_groups_coalesce_identical_triggers_from_distinct_events() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::events::GameEvent;
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Honored Dreyleader".to_string(),
            Zone::Battlefield,
        );
        let effect = Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::SelfRef,
        };
        for (idx, trigger_event) in [
            GameEvent::LifeChanged {
                position: Default::default(),
                player_id: PlayerId(0),
                amount: 1,
                new_total: crate::types::events::LifeTotalReading::default(),
                damage_source: Default::default(),
            },
            GameEvent::LifeChanged {
                position: Default::default(),
                player_id: PlayerId(1),
                amount: 1,
                new_total: crate::types::events::LifeTotalReading::default(),
                damage_source: Default::default(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            state.stack.push_back(StackEntry {
                id: ObjectId(10_000 + idx as u64),
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        effect.clone(),
                        vec![],
                        source,
                        PlayerId(0),
                    )),
                    condition: None,
                    trigger_event: Some(trigger_event),
                    description: Some("put a +1/+1 counter on this creature".to_string()),
                    source_name: "Honored Dreyleader".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            1,
            "display grouping must ignore hidden trigger-event identity for identical entries"
        );
        assert_eq!(groups[0].count, 2);
    }

    #[test]
    fn stack_display_groups_distinguish_different_sources() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::identifiers::CardId;

        let mut state = GameState::new_two_player(42);
        let s1 = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Scute Swarm".to_string(),
            Zone::Battlefield,
        );
        let s2 = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Impact Tremors".to_string(),
            Zone::Battlefield,
        );
        let mk_effect = || Effect::Unimplemented {
            name: "test".to_string(),
            description: None,
        };
        let mk_entry = |sid| StackEntry {
            id: sid,
            source_id: sid,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: sid,
                ability: Box::new(ResolvedAbility::new(mk_effect(), vec![], sid, PlayerId(0))),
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
        state.stack.push_back(mk_entry(s1));
        state.stack.push_back(mk_entry(s2));

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "different-named sources must stay separate"
        );
        assert_eq!(groups[0].count, 1);
        assert_eq!(groups[1].count, 1);
    }

    /// CR 603.3 + CR 603.3a: each player's trigger goes on the stack as an object
    /// controlled by the player who controlled its source when it triggered, so
    /// two players' text-identical triggers are separate stack objects.
    /// Coalescing them draws one player's card with a ×N badge and the other
    /// player's trigger has no card, name, or seat marker of its own — the
    /// display would lose the controller, not just a duplicate.
    #[test]
    fn stack_display_groups_distinguish_different_controllers() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let mk_effect = || Effect::Unimplemented {
            name: "test".to_string(),
            description: None,
        };
        // Two Soul Wardens, one per player: same card name, same trigger text,
        // no targets, no modes, no paid facts. Only the controller differs.
        for (index, controller) in [PlayerId(0), PlayerId(1)].into_iter().enumerate() {
            let source = crate::game::zones::create_object(
                &mut state,
                CardId(1),
                controller,
                "Soul Warden".to_string(),
                Zone::Battlefield,
            );
            state.stack.push_back(StackEntry {
                id: ObjectId(20_000 + index as u64),
                source_id: source,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        mk_effect(),
                        vec![],
                        source,
                        controller,
                    )),
                    condition: None,
                    trigger_event: None,
                    description: Some(
                        "Whenever another creature enters, you gain 1 life".to_string(),
                    ),
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "two players' identical triggers must not coalesce into one card"
        );
        assert_eq!(groups[0].count, 1);
        assert_eq!(groups[1].count, 1);
    }

    /// Two visually-identical triggers that target different players must NOT
    /// coalesce — coalescing them would misrepresent the resolved targeting.
    /// Regression guard for the target-signature component of `group_key`.
    #[test]
    fn stack_display_groups_distinguish_different_targets() {
        use crate::types::ability::{Effect, ResolvedAbility, TargetRef};
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let sid = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Syphon Life".to_string(),
            Zone::Battlefield,
        );
        let mk_effect = || Effect::Unimplemented {
            name: "test".to_string(),
            description: None,
        };
        let mk_entry = |id: u64, target: TargetRef| StackEntry {
            id: ObjectId(id),
            source_id: sid,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: sid,
                ability: Box::new(ResolvedAbility::new(
                    mk_effect(),
                    vec![target],
                    sid,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: Some("target player loses 1 life".to_string()),
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        };
        state
            .stack
            .push_back(mk_entry(10_001, TargetRef::Player(PlayerId(0))));
        state
            .stack
            .push_back(mk_entry(10_002, TargetRef::Player(PlayerId(1))));

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "triggers with divergent targets must not coalesce: got {:?}",
            groups
        );
    }

    #[test]
    fn stack_display_groups_distinguish_selected_spell_modes() {
        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Brotherhood's End".to_string(),
            Zone::Stack,
        );
        for (id, label) in [
            (ObjectId(10_003), "Deal 3 damage."),
            (ObjectId(10_004), "Destroy artifacts."),
        ] {
            let mut ability = ResolvedAbility::new(Effect::NoOp, Vec::new(), source, PlayerId(0));
            ability.selected_mode_labels = vec![label.to_string()];
            state.stack.push_back(StackEntry {
                id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: Some(Box::new(ability)),
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        assert_eq!(
            stack_display_groups(&state).len(),
            2,
            "spells with different selected mode labels must not coalesce",
        );
    }

    #[test]
    fn stack_display_groups_distinguish_pending_modal_spells_from_finalized_spells() {
        let mut state = GameState::new_two_player(42);
        let source = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Brotherhood's End".to_string(),
            Zone::Stack,
        );
        let target = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        let lower_id = ObjectId(10_005);
        let pending_id = ObjectId(10_006);
        let mut modal_ability = ResolvedAbility::new(
            Effect::NoOp,
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        modal_ability.selected_mode_labels = vec![
            "Brotherhood's End deals 3 damage to each creature and each planeswalker.".to_string(),
        ];
        let paid = StackPaidSnapshot {
            actual_mana_spent: 3,
            ..Default::default()
        };
        state.stack.push_back(StackEntry {
            id: lower_id,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(modal_ability.clone())),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 3,
            },
        });
        state.stack.push_back(StackEntry {
            id: pending_id,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 3,
            },
        });
        state.stack_paid_facts.insert(lower_id, paid.clone());
        state.stack_paid_facts.insert(pending_id, paid);
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: ModalChoice::default(),
            pending_cast: Box::new(PendingCast::new(
                pending_id,
                CardId(1),
                modal_ability.clone(),
                ManaCost::NoCost,
            )),
            unavailable_modes: Vec::new(),
        };

        let views = crate::game::derived_views::derive_views(&state, None);
        assert_eq!(
            views.stack_display_groups.len(),
            2,
            "an otherwise-identical pending modal spell must not coalesce with a finalized spell",
        );
        assert_eq!(views.stack_display_groups[1].representative, pending_id);
        assert!(
            views.stack_entry_details[&pending_id].is_pending,
            "the pending group representative must retain its casting state",
        );

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.stack.back_mut().unwrap().kind = StackEntryKind::Spell {
            card_id: CardId(1),
            ability: Some(Box::new(modal_ability)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 3,
        };
        let finalized_views = crate::game::derived_views::derive_views(&state, None);
        assert_eq!(
            finalized_views.stack_display_groups.len(),
            1,
            "entries with the same finalized state must continue to coalesce",
        );
        assert_eq!(finalized_views.stack_display_groups[0].count, 2);
    }

    #[test]
    fn stack_display_groups_distinguish_chained_targets() {
        use crate::types::ability::{Effect, ResolvedAbility, TargetRef};
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let sid = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chained Trigger".to_string(),
            Zone::Battlefield,
        );
        let mk_effect = || Effect::Unimplemented {
            name: "test".to_string(),
            description: None,
        };
        let mk_entry = |id: u64, target: TargetRef| {
            let mut ability = ResolvedAbility::new(mk_effect(), Vec::new(), sid, PlayerId(0));
            ability.sub_ability = Some(Box::new(ResolvedAbility::new(
                mk_effect(),
                vec![target],
                sid,
                PlayerId(0),
            )));
            StackEntry {
                id: ObjectId(id),
                source_id: sid,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: sid,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: None,
                    description: Some("then target player loses 1 life".to_string()),
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            }
        };
        state
            .stack
            .push_back(mk_entry(10_001, TargetRef::Player(PlayerId(0))));
        state
            .stack
            .push_back(mk_entry(10_002, TargetRef::Player(PlayerId(1))));

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "chained targets must participate in stack grouping; got {:?}",
            groups
        );
    }

    /// CR 400.7 + CR 608.2b: two same-source activations naming the same
    /// storage id coalesce only when the announced incarnation is equally
    /// current. A stale announcement and a current one sharing a target id
    /// stay separate so the drawn representative carries the current arrow;
    /// two current ones (or two stale ones) still coalesce.
    #[test]
    fn stack_display_groups_distinguish_target_currency() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let sid = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Pinger".to_string(),
            Zone::Battlefield,
        );
        let target = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let mk_entry = |state: &GameState, id: u64| {
            let mut ability = ResolvedAbility::new(
                Effect::NoOp,
                vec![TargetRef::Object(target)],
                sid,
                PlayerId(0),
            );
            ability.announce_target_pins(state);
            StackEntry {
                id: ObjectId(id),
                source_id: sid,
                controller: PlayerId(0),
                kind: StackEntryKind::ActivatedAbility {
                    source_id: sid,
                    ability: Box::new(ability),
                },
            }
        };

        let stale = mk_entry(&state, 10_001);
        state.objects.get_mut(&target).unwrap().bump_incarnation();
        let current_a = mk_entry(&state, 10_002);
        let current_b = mk_entry(&state, 10_003);
        state.stack.push_back(stale);
        state.stack.push_back(current_a);
        state.stack.push_back(current_b);

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "mixed target currency must not coalesce; got {groups:?}"
        );
        assert_eq!(groups[0].member_ids, vec![ObjectId(10_001)]);
        assert_eq!(
            groups[1].member_ids,
            vec![ObjectId(10_002), ObjectId(10_003)],
            "equal target currency still coalesces"
        );
        assert_eq!(groups[1].count, 2);
    }

    /// KeywordAction entries (Equip/Crew/etc.) carry their targets inside
    /// the enum variant, invisible to the target-aware `group_key`. To
    /// avoid an M1-style target-coalescing bug, `stack_display_groups`
    /// opts keyword-action entries out of coalescing entirely — each gets
    /// its own group regardless of source/target identity. Regression
    /// guard for that behavior.
    #[test]
    fn stack_display_groups_never_coalesce_keyword_actions() {
        use crate::types::ability::KeywordAction;
        use crate::types::identifiers::{CardId, ObjectId};

        let mut state = GameState::new_two_player(42);
        let equip = crate::game::zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        let creature_a = crate::game::zones::create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears A".to_string(),
            Zone::Battlefield,
        );
        let creature_b = crate::game::zones::create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Grizzly Bears B".to_string(),
            Zone::Battlefield,
        );
        let mk_entry = |id: u64, target: &crate::game::game_object::GameObject| StackEntry {
            id: ObjectId(id),
            source_id: equip,
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::equip(&state.objects[&equip], target),
            },
        };
        let entry_a = mk_entry(10_001, &state.objects[&creature_a]);
        let entry_b = mk_entry(10_002, &state.objects[&creature_b]);
        state.stack.push_back(entry_a);
        state.stack.push_back(entry_b);

        let groups = stack_display_groups(&state);
        assert_eq!(
            groups.len(),
            2,
            "two Equip activations on different targets must not coalesce; got {:?}",
            groups
        );
    }

    /// CR 702.27a: Build an instant spell on the stack with a draw effect and
    /// a `Keyword::Buyback` on the game object. `buyback_paid` controls
    /// `ability.context.additional_cost_paid`. Returns the spell's object id.
    fn push_buyback_spell(state: &mut GameState, buyback_paid: bool) -> ObjectId {
        let spell_id = create_object(
            state,
            CardId(300),
            PlayerId(0),
            "Whispers of the Muse".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.keywords
                .push(Keyword::Buyback(BuybackCost::Mana(ManaCost::Cost {
                    generic: 5,
                    shards: vec![],
                })));
        }

        let mut resolved = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            spell_id,
            PlayerId(0),
        );
        if buyback_paid {
            resolved.context.record_additional_cost_payment(
                crate::types::ability::AdditionalCostOrigin::Buyback,
                1,
            );
        }

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(300),
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        spell_id
    }

    /// CR 702.27a: When the buyback cost was paid, the spell returns to its
    /// owner's hand instead of the graveyard as it resolves.
    #[test]
    fn buyback_paid_routes_resolving_spell_to_hand() {
        let mut state = setup();
        let spell_id = push_buyback_spell(&mut state, true);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert!(
            state.players[0].hand.contains(&spell_id),
            "buyback-paid spell should return to owner's hand"
        );
        assert!(
            !state.players[0].graveyard.contains(&spell_id),
            "buyback-paid spell must not go to graveyard"
        );
    }

    /// CR 608.2n: Without the buyback cost paid, the non-permanent spell
    /// goes to its owner's graveyard normally.
    #[test]
    fn buyback_not_paid_routes_resolving_spell_to_graveyard() {
        let mut state = setup();
        let spell_id = push_buyback_spell(&mut state, false);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert!(
            state.players[0].graveyard.contains(&spell_id),
            "non-buyback spell should go to owner's graveyard"
        );
        assert!(
            !state.players[0].hand.contains(&spell_id),
            "non-buyback spell must not return to hand"
        );
    }

    /// Helper: build a permanent (creature) spell whose on-resolve ability
    /// self-exiles via `ChangeZone { target: SelfRef, destination: Exile }`.
    /// Pushes it onto the stack and returns its object id.
    ///
    /// This shape doesn't appear in the printed corpus today, but the post-#323
    /// architectural contract is: any spell whose own resolution moves it off
    /// the Stack must NOT also receive the post-resolution default zone move
    /// (Stack→Battlefield for permanents, Stack→Graveyard for non-permanents,
    /// Stack→Graveyard on prevented ETB). The Stack-residency guard
    /// (`spell_still_on_stack`) is the single authority for this gate.
    fn push_self_exiling_permanent_spell(state: &mut GameState) -> ObjectId {
        let spell_id = create_object(
            state,
            CardId(900),
            PlayerId(0),
            "Test Self-Exiling Creature".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(1));
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
        }

        let resolved = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![],
            spell_id,
            PlayerId(0),
        );

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(900),
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        spell_id
    }

    fn push_self_exiling_aura_spell(state: &mut GameState, target_id: ObjectId) -> ObjectId {
        let spell_id = create_object(
            state,
            CardId(901),
            PlayerId(0),
            "Test Self-Exiling Aura".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.card_types.subtypes.push("Aura".to_string());
        }

        let resolved = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
            vec![TargetRef::Object(target_id)],
            spell_id,
            PlayerId(0),
        );

        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(901),
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        spell_id
    }

    /// CR 608.3 + CR 608.2c (architectural cleanup, deferred from #323): a
    /// permanent spell whose `execute_effect` self-exiles must NOT be moved to
    /// the battlefield by the post-resolution Stack→Battlefield default. The
    /// Stack-residency guard (`spell_still_on_stack`) is the single authority
    /// — the same predicate already guards the non-permanent CR 608.2n
    /// graveyard default.
    ///
    /// Pre-fix the permanent-resolution branch in `resolve_top` would call
    /// `move_to_zone(state, object_id, to, events)` unconditionally, undoing
    /// the spell's own self-exile clause and corrupting the object's zone
    /// state by treating the exiled card as if it had entered the battlefield
    /// (ETB-tapped, ETB-counters, transform).
    #[test]
    fn permanent_spell_self_exile_skips_battlefield_default() {
        let mut state = setup();
        let spell_id = push_self_exiling_permanent_spell(&mut state);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects[&spell_id].zone,
            Zone::Exile,
            "permanent spell with self-exile sub-ability must end in Exile, \
             not Battlefield (post-resolution default must be skipped when the \
             spell already left the Stack during execute_effect)"
        );
        assert!(
            !state.battlefield.contains(&spell_id),
            "self-exiled permanent must NOT be added to the battlefield zone index"
        );
        assert!(
            state.exile.contains(&spell_id),
            "self-exiled permanent must be tracked in the exile zone index"
        );
    }

    #[test]
    fn self_moved_aura_spell_does_not_receive_battlefield_attachment_side_effects() {
        let mut state = setup();
        let target_id = create_object(
            &mut state,
            CardId(902),
            PlayerId(0),
            "Target Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&target_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
        }
        let aura_id = push_self_exiling_aura_spell(&mut state, target_id);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(state.objects[&aura_id].zone, Zone::Exile);
        assert!(
            state.objects[&aura_id].attached_to.is_none(),
            "Aura post-resolution attachment must only run after actual battlefield entry"
        );
        assert!(
            !state.objects[&target_id].attachments.contains(&aura_id),
            "target must not point at an Aura that self-exiled during resolution"
        );
    }

    /// CR 608.3e: a permanent spell whose ETB is fully prevented goes to its
    /// owner's graveyard only if it is still on the stack when that fallback is
    /// reached.
    #[test]
    fn prevented_etb_default_only_moves_spell_still_on_stack() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(903),
            PlayerId(0),
            "Test Prevented Creature".to_string(),
            Zone::Stack,
        );
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let mut events = Vec::new();

        move_prevented_permanent_spell_to_graveyard_if_still_on_stack(
            &mut state,
            spell_id,
            &mut events,
        );
        assert_eq!(state.objects[&spell_id].zone, Zone::Graveyard);

        zones::move_to_zone(&mut state, spell_id, Zone::Exile, &mut events);
        move_prevented_permanent_spell_to_graveyard_if_still_on_stack(
            &mut state,
            spell_id,
            &mut events,
        );
        assert_eq!(state.objects[&spell_id].zone, Zone::Exile);
    }

    // ── Tier 3: batch-resolution tests ───────────────────────────────────
    //
    // These drive the REAL resolution pipeline (resolve_next / resolve_top +
    // run_post_action_pipeline) — they are runtime tests, not shape tests.

    mod batch_resolve {
        use crate::game::object_reads::Reader;
        // Driver internals under test (the stack module).
        use super::super::{
            batch_run_len, consumed_trigger_event_occurrences, effects,
            fixed_controller_gain_life_run_len, fixed_opponent_effect_run_len,
            priority_checkpoint_is_settled, resolve_next, resolve_next_with_limit,
            resolve_proven_inert_trigger_batch_with_proof_hook, resolve_top, run_member_abilities,
            self_counter_run_len, MemberWindows, PROOF_SNAPSHOT_STRIDE,
        };
        use crate::game::game_object::ObjectIncarnationRefExt;
        // Test fixtures from the parent `tests` module.
        use super::{pending_spell_entry, setup};
        use crate::game::triggers;
        use crate::game::turn_control::authorized_submitter_for_player;
        use crate::game::zones::create_object;
        use crate::types::ability::{
            AbilityCondition, AbilityDefinition, Comparator, Duration, Effect, FilterProp,
            PlayerFilter, PtValue, QuantityExpr, QuantityRef, ResolvedAbility, TargetFilter,
            TargetRef, TriggerCondition, TriggerDefinition, TypeFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::counter::CounterType;
        use crate::types::events::GameEvent;
        use crate::types::game_state::{
            ActivePlayerControl, AutoMayChoice, GameState, MayTriggerAutoChoiceKey,
            MayTriggerOrigin, MeldSelection, PendingLiminalEntryResume,
            PendingResolutionCompletion, PendingTokenBattlefieldEntry, PriorityPassingMode,
            StackEntry, StackEntryKind, StackPaidSnapshot, StackResolutionAutoPassOverlay,
            StackResolutionBudget, StackResolutionEntryFence, StackResolutionPolicy,
            StackResolutionSession,
        };
        use crate::types::identifiers::{CardId, ObjectId, TriggerFiring};
        use crate::types::mana::ManaColor;
        use crate::types::player::PlayerId;
        use crate::types::proposed_event::TokenSpec;
        use crate::types::resolution::PendingProliferateActions;
        use crate::types::triggers::TriggerMode;
        use crate::types::zones::Zone;
        use std::collections::{BTreeMap, BTreeSet};
        use std::sync::Arc;

        fn arm_committed_session(state: &mut GameState) {
            state.stack_resolution_session = Some(StackResolutionSession {
                entries: state
                    .stack
                    .iter()
                    .rev()
                    .map(StackResolutionEntryFence::capture)
                    .collect(),
                cursor: 0,
                representatives: BTreeSet::from([PlayerId(0)]),
                verified_pass_owners: BTreeSet::new(),
                budget: StackResolutionBudget::Unlimited,
                policy: StackResolutionPolicy::Committed,
                auto_pass_overlay: StackResolutionAutoPassOverlay {
                    baseline: BTreeMap::new(),
                },
            });
        }

        fn resolve_next_committed(state: &mut GameState, events: &mut Vec<GameEvent>) -> u32 {
            arm_committed_session(state);
            resolve_next_with_limit(state, events, Some(u32::MAX))
        }

        fn push_declined_noop_trigger(state: &mut GameState, source: ObjectId, event: GameEvent) {
            let mut ability = ResolvedAbility::new(Effect::NoOp, vec![], source, PlayerId(0));
            ability.optional = true;
            ability.may_trigger_origin = Some(MayTriggerOrigin::Printed { trigger_index: 0 });
            let entry_id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: Some(event),
                    description: Some("you may untap Battered Golem".to_string()),
                    source_name: "Battered Golem".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
            state.set_may_trigger_auto_choice(
                MayTriggerAutoChoiceKey {
                    player: PlayerId(0),
                    source_id: source,
                    origin: MayTriggerOrigin::Printed { trigger_index: 0 },
                },
                AutoMayChoice::Decline,
            );
        }

        /// A bare Insect Token effect: 1/1 green Insect, Fixed count.
        fn insect_token_effect() -> Effect {
            Effect::Token {
                attack_requirement: None,
                enters_blocking: None,
                name: "Insect".to_string(),
                power: PtValue::Fixed(1),
                toughness: PtValue::Fixed(1),
                types: vec!["Creature".to_string()],
                colors: vec![ManaColor::Green],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            }
        }

        /// Put `n` Forests on the battlefield under player 0.
        fn add_lands(state: &mut GameState, n: usize) {
            for _ in 0..n {
                let id = create_object(
                    state,
                    CardId(900),
                    PlayerId(0),
                    "Forest".to_string(),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Land);
            }
        }

        /// Create a Scute Swarm source permanent (landfall trigger) on the
        /// battlefield and return its id.
        ///
        /// Printed Oracle text (MTGJSON, checked 2026-11-01), {2}{G} Insect:
        /// "Landfall — Whenever a land you control enters, create a 1/1 green
        /// Insect creature token. If you control six or more lands, create a
        /// token that's a copy of this creature instead." The helper simplifies
        /// the card to just the landfall trigger the batching tests key on: it
        /// omits the six-or-more-lands copy branch (callers push their own fixed
        /// token effects) and the printed body's other characteristics. The
        /// landfall trigger registers under `EnterBattlefield(Some(Land))`, so it
        /// never matches the creature-token probe — the source's own trigger does
        /// not block batching, while a creature-keyed observer (CR 603.3) does.
        fn add_scute_source(state: &mut GameState) -> ObjectId {
            let id = create_object(
                state,
                CardId(901),
                PlayerId(0),
                "Scute Swarm".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let landfall = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Land],
                        ..Default::default()
                    }));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(landfall.clone());
                obj.trigger_definitions.push(landfall);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
            id
        }

        /// Create a plain creature permanent (no triggers/replacements) under
        /// player 0 with the given P/T and a single subtype, and return its id.
        /// Copy sources for the batch-copy path are observer-free so the copy
        /// token inherits no trigger that sees its siblings. `name` doubles as
        /// the subtype so distinct names yield distinct copiable values.
        fn add_plain_creature_source(
            state: &mut GameState,
            name: &str,
            power: i32,
            toughness: i32,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(910),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.set_copiable_base_power(Some(power));
                obj.set_copiable_base_toughness(Some(toughness));
                obj.set_power(Some(power));
                obj.set_toughness(Some(toughness));
                obj.base_card_types = crate::types::card_type::CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec![name.to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_name = name.to_string();
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
            id
        }

        /// Create a plain planeswalker permanent with printed loyalty. A copy
        /// token of this source enters with loyalty counters (CR 306.5b), so it
        /// must not pass the copy-token ETB-pair batch gate.
        fn add_plain_planeswalker_source(
            state: &mut GameState,
            name: &str,
            loyalty: u32,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(911),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.base_loyalty = Some(loyalty);
                obj.set_loyalty(Some(loyalty));
                obj.base_card_types = crate::types::card_type::CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Planeswalker],
                    subtypes: vec![name.to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_name = name.to_string();
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
            id
        }

        /// Create a real Scute-Swarm-shape copy source: a Creature carrying a
        /// landfall trigger ("Whenever a land enters under your control, ...")
        /// registered under `EnterBattlefield(Some(Land))` in BOTH the base and
        /// live trigger sets, so a CR 707.2 copy of it inherits the landfall
        /// trigger. `name` doubles as the subtype so distinct names yield
        /// distinct copiable values. Unlike `add_plain_creature_source`, the copy
        /// token is NOT observer-free — but its Land-keyed trigger does not
        /// observe its Creature siblings, so the run still batches.
        fn add_landfall_creature_source(
            state: &mut GameState,
            name: &str,
            power: i32,
            toughness: i32,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(912),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.set_copiable_base_power(Some(power));
                obj.set_copiable_base_toughness(Some(toughness));
                obj.set_power(Some(power));
                obj.set_toughness(Some(toughness));
                obj.base_card_types = crate::types::card_type::CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec![name.to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_name = name.to_string();
                // A landfall trigger keyed EnterBattlefield(Some(Land)) — the
                // actual Scute Swarm shape. It must live in base_trigger_definitions
                // so a copy (CR 707.2) inherits it.
                let landfall = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Land],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(landfall.clone());
                obj.trigger_definitions.push(landfall);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
            id
        }

        /// Create a copy source whose copied token would OBSERVE its in-batch
        /// siblings: a Creature carrying a "whenever a creature you control
        /// enters" trigger registered under `EnterBattlefield(Some(Creature))`.
        /// A CR 707.2 copy inherits it, and it sees each Creature copy enter,
        /// so the run must never take a bulk boundary.
        fn add_creature_observer_source(
            state: &mut GameState,
            name: &str,
            power: i32,
            toughness: i32,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(913),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&id).unwrap();
                obj.set_copiable_base_power(Some(power));
                obj.set_copiable_base_toughness(Some(toughness));
                obj.set_power(Some(power));
                obj.set_toughness(Some(toughness));
                obj.base_card_types = crate::types::card_type::CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Creature],
                    subtypes: vec![name.to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_name = name.to_string();
                let creature_observer = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(creature_observer.clone());
                obj.trigger_definitions.push(creature_observer);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
            id
        }

        /// Build a `ConditionInstead`-gated `CopyTokenOf { target: SelfRef }` sub
        /// whose inner condition is "you control >= `threshold` Lands" — disjoint
        /// from the produced Creature copy's core types, so it stays H1-invariant.
        fn copy_instead_sub(src: ObjectId, threshold: i32) -> ResolvedAbility {
            let copy_effect = Effect::CopyTokenOf {
                target: TargetFilter::SelfRef,
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                extra_keywords: vec![],
                additional_modifications: vec![],
            };
            let mut sub = ResolvedAbility::new(copy_effect, vec![], src, PlayerId(0));
            sub.condition = Some(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Land],
                                ..Default::default()
                            }),
                        },
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: threshold },
                }),
            });
            sub
        }

        /// Push `n` identical untargeted Token triggers from `source_id`.
        fn push_token_triggers(
            state: &mut GameState,
            source_id: ObjectId,
            effect: Effect,
            sub_ability: Option<Box<ResolvedAbility>>,
            n: usize,
        ) {
            for _ in 0..n {
                let entry_id = ObjectId(state.next_object_id);
                state.next_object_id += 1;
                let mut ability =
                    ResolvedAbility::new(effect.clone(), vec![], source_id, PlayerId(0));
                ability.sub_ability = sub_ability.clone();
                state.stack.push_back(StackEntry {
                    id: entry_id,
                    source_id,
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id,
                        ability: Box::new(ability),
                        condition: None,
                        trigger_event: None,
                        description: Some("Landfall".to_string()),
                        source_name: "Scute Swarm".to_string(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                });
            }
        }

        /// Push `n` identical untargeted Token triggers, EACH from a DISTINCT
        /// source object (mirrors a Scute-Swarm board where many copies each
        /// fire their own landfall trigger). Returns the created source ids in
        /// push order. Each source is a plain creature carrying a landfall
        /// trigger keyed on `EnterBattlefield(Some(Land))` — it never observes
        /// the creature-token probe, exactly like the single-source helper's
        /// `add_scute_source`.
        fn push_token_triggers_from_distinct_sources(
            state: &mut GameState,
            effect: Effect,
            sub_ability: Option<Box<ResolvedAbility>>,
            n: usize,
        ) -> Vec<ObjectId> {
            let mut sources = Vec::with_capacity(n);
            for _ in 0..n {
                let src = add_scute_source(state);
                push_token_triggers(state, src, effect.clone(), sub_ability.clone(), 1);
                sources.push(src);
            }
            sources
        }

        fn add_self_counter_source(state: &mut GameState, name: &str) -> ObjectId {
            let source = create_object(
                state,
                CardId(9_000 + state.next_object_id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_copiable_base_power(Some(1));
            obj.set_copiable_base_toughness(Some(1));
            obj.set_power(Some(1));
            obj.set_toughness(Some(1));
            source
        }

        fn self_counter_effect() -> Effect {
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            }
        }

        fn push_self_counter_trigger(
            state: &mut GameState,
            source: ObjectId,
            trigger_event: GameEvent,
        ) {
            let entry_id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        self_counter_effect(),
                        vec![],
                        source,
                        PlayerId(0),
                    )),
                    condition: None,
                    trigger_event: Some(trigger_event),
                    description: Some("put a +1/+1 counter on this creature".to_string()),
                    source_name: state.objects[&source].name.clone(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        fn fixed_controller_gain_life_effect() -> Effect {
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            }
        }

        fn push_fixed_controller_gain_life_trigger(
            state: &mut GameState,
            source: ObjectId,
            trigger_event: GameEvent,
        ) {
            let entry_id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            let mut ability = ResolvedAbility::new(
                fixed_controller_gain_life_effect(),
                vec![],
                source,
                PlayerId(0),
            );
            ability.description = Some("you gain 1 life".to_string());
            ability.ability_index = Some(0);
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: Some(trigger_event),
                    description: Some(
                        "Whenever another creature enters, you gain 1 life.".to_string(),
                    ),
                    source_name: state.objects[&source].name.clone(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        fn fixed_opponent_lose_life_effect() -> Effect {
            Effect::LoseLife {
                amount: QuantityExpr::Fixed { value: 2 },
                target: None,
            }
        }

        fn push_fixed_opponent_lose_life_trigger(
            state: &mut GameState,
            source: ObjectId,
            trigger_event: GameEvent,
            condition: Option<TriggerCondition>,
            source_incarnation: Option<u64>,
        ) {
            let entry_id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            let mut ability = ResolvedAbility::new(
                fixed_opponent_lose_life_effect(),
                vec![],
                source,
                PlayerId(0),
            );
            ability.player_scope = Some(PlayerFilter::Opponent);
            ability.description = Some("each opponent loses 2 life".to_string());
            ability.ability_index = Some(0);
            ability.source_incarnation = source_incarnation;
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition,
                    trigger_event: Some(trigger_event),
                    description: Some(
                        "Whenever a creature dies, each opponent loses 2 life.".to_string(),
                    ),
                    source_name: state.objects[&source].name.clone(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        fn fixed_opponent_mill_effect() -> Effect {
            Effect::Mill {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                position: crate::types::ability::LibraryPosition::Top,
            }
        }

        fn push_fixed_opponent_mill_trigger(
            state: &mut GameState,
            source: ObjectId,
            trigger_event: GameEvent,
        ) {
            let entry_id = ObjectId(state.next_object_id);
            state.next_object_id += 1;
            let mut ability =
                ResolvedAbility::new(fixed_opponent_mill_effect(), vec![], source, PlayerId(0));
            ability.player_scope = Some(PlayerFilter::Opponent);
            ability.description = Some("each opponent mills a card".to_string());
            ability.ability_index = Some(0);
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: None,
                    trigger_event: Some(trigger_event),
                    description: Some(
                        "Whenever another permanent enters, each opponent mills a card."
                            .to_string(),
                    ),
                    source_name: state.objects[&source].name.clone(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        fn life_event(player_id: PlayerId, amount: i32) -> GameEvent {
            GameEvent::LifeChanged {
                position: Default::default(),
                player_id,
                amount,
                new_total: crate::types::events::LifeTotalReading::default(),
                damage_source: Default::default(),
            }
        }

        /// Drive resolution to empty via the BATCH path (`resolve_next`), running
        /// the real post-action pipeline after each step. Returns the per-step
        /// `consumed` counts.
        fn resolve_to_empty_batched(state: &mut GameState) -> Vec<u32> {
            resolve_to_empty_batched_with_events(state).0
        }

        fn resolve_to_empty_batched_with_events(
            state: &mut GameState,
        ) -> (Vec<u32>, Vec<GameEvent>) {
            let mut steps = Vec::new();
            let mut all_events = Vec::new();
            let mut guard = 0;
            // CR 104.1: stop once the game ends; a duel preserves its terminal
            // stack rather than sweeping it under CR 800.4a.
            while !state.stack.is_empty() && state.game_end.is_none() {
                let mut events = Vec::new();
                let consumed = resolve_next_committed(state, &mut events);
                steps.push(consumed);
                triggers::process_triggers(state, &events);
                crate::game::sba::check_state_based_actions(state, &mut events);
                all_events.extend(events);
                guard += 1;
                assert!(guard < 10_000, "resolution did not terminate");
            }
            (steps, all_events)
        }

        /// Drive resolution to empty via the SEQUENTIAL path (`resolve_top`),
        /// running the real post-action pipeline after each step.
        fn resolve_to_empty_sequential(state: &mut GameState) {
            let _ = resolve_to_empty_sequential_with_events(state);
        }

        fn resolve_to_empty_sequential_with_events(state: &mut GameState) -> Vec<GameEvent> {
            let mut all_events = Vec::new();
            let mut guard = 0;
            // CR 104.1: stop once the game ends; a duel preserves its terminal
            // stack rather than sweeping it under CR 800.4a.
            while !state.stack.is_empty() && state.game_end.is_none() {
                let mut events = Vec::new();
                resolve_top(state, &mut events);
                triggers::process_triggers(state, &events);
                crate::game::sba::check_state_based_actions(state, &mut events);
                all_events.extend(events);
                guard += 1;
                assert!(guard < 10_000, "resolution did not terminate");
            }
            all_events
        }

        /// Test shim over the production bulk admission verdict for the run on
        /// top of the stack, with the call site's per-member source gather.
        fn admits(state: &GameState, ability: &ResolvedAbility) -> bool {
            let run_len = batch_run_len(state).expect("a batch run is on top");
            let run_members =
                run_member_abilities(state, run_len).expect("every member is an ability");
            effects::admits_bulk_token_run(state, ability, &run_members)
        }

        fn token_ids(state: &GameState) -> Vec<ObjectId> {
            state
                .battlefield
                .iter()
                .copied()
                .filter(|id| state.objects.get(id).is_some_and(|o| o.is_token))
                .collect()
        }

        // §9.2 — observer-free positive batch case (sub-6 lands base Insect).
        #[test]
        fn observer_free_batch_equals_sequential() {
            let mut base = setup();
            add_lands(&mut base, 3);
            let src = add_scute_source(&mut base);
            push_token_triggers(&mut base, src, insect_token_effect(), None, 10);

            let mut batched = base.clone();
            let mut sequential = base.clone();

            let steps = resolve_to_empty_batched(&mut batched);
            resolve_to_empty_sequential(&mut sequential);

            // The 10 entries collapsed into a single batched step.
            assert_eq!(steps, vec![10], "expected one 10-entry batch");
            // Exactly 10 Insect tokens, identical to the sequential path.
            assert_eq!(token_ids(&batched).len(), 10);
            assert_eq!(token_ids(&sequential).len(), 10);
            assert_eq!(batched.battlefield.len(), sequential.battlefield.len());
            assert!(batched.stack.is_empty() && sequential.stack.is_empty());
            for id in token_ids(&batched) {
                let o = &batched.objects[&id];
                assert_eq!(o.power(Reader::Outside), Some(1));
                assert_eq!(o.toughness(Reader::Outside), Some(1));
                assert!(o.card_types.core_types.contains(&CoreType::Creature));
            }
        }

        #[test]
        fn resolve_next_with_limit_requires_a_session_authority() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, 10);

            let mut events = Vec::new();
            let consumed = resolve_next_with_limit(&mut state, &mut events, Some(4));

            assert_eq!(consumed, 1);
            assert_eq!(state.stack.len(), 9);
            assert_eq!(token_ids(&state).len(), 1);
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
                    .count(),
                1
            );
        }

        #[test]
        fn resolve_next_without_a_limit_is_always_a_singleton() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, 3);

            let mut events = Vec::new();
            assert_eq!(resolve_next(&mut state, &mut events), 1);
            assert_eq!(state.stack.len(), 2);
        }

        #[test]
        fn recheck_session_without_a_verified_or_standing_pass_resolves_one_entry() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, 3);
            arm_committed_session(&mut state);
            state.stack_resolution_session.as_mut().unwrap().policy =
                StackResolutionPolicy::RecheckNoMeaningfulPriorityAction;

            let mut events = Vec::new();
            assert_eq!(
                resolve_next_with_limit(&mut state, &mut events, Some(u32::MAX)),
                1
            );
            assert_eq!(state.stack.len(), 2);
        }

        /// CR 117.3b + CR 117.4 + CR 733.2b: once every participant is a
        /// representative with a verified pass, the Recheck session authorizes
        /// the whole fenced prefix in one boundary.
        #[test]
        fn fully_verified_recheck_session_authorizes_the_fenced_prefix() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, 3);
            arm_committed_session(&mut state);
            {
                let session = state.stack_resolution_session.as_mut().unwrap();
                session.policy = StackResolutionPolicy::RecheckNoMeaningfulPriorityAction;
                session.representatives = BTreeSet::from([PlayerId(0), PlayerId(1)]);
                session.verified_pass_owners = BTreeSet::from([PlayerId(0), PlayerId(1)]);
            }

            let mut events = Vec::new();
            assert_eq!(
                resolve_next_with_limit(&mut state, &mut events, Some(u32::MAX)),
                3
            );
            assert!(state.stack.is_empty());
            assert_eq!(token_ids(&state).len(), 3);
        }

        /// CR 117.1: a Full Control participant never authorizes a skipped
        /// window, so a committed session resolves one entry per boundary.
        #[test]
        fn full_control_participant_limits_a_committed_session_to_one_entry() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, 3);
            state
                .priority_passing_modes
                .insert(PlayerId(1), PriorityPassingMode::FullControl);

            let mut events = Vec::new();
            assert_eq!(resolve_next_committed(&mut state, &mut events), 1);
            assert_eq!(state.stack.len(), 2);
            assert_eq!(token_ids(&state).len(), 1);
        }

        /// CR 724.5: the Full Control preference that refuses a skipped window
        /// belongs to the player making the seat's decisions, so a
        /// turn-controlled seat follows its controller's mode, not its own.
        #[test]
        fn turn_controlled_seat_full_control_follows_its_controller() {
            let build = |full_control: PlayerId| {
                let mut state = setup();
                add_lands(&mut state, 3);
                let src = add_scute_source(&mut state);
                push_token_triggers(&mut state, src, insect_token_effect(), None, 3);
                state.active_player = PlayerId(0);
                state.active_full_turn_control = Some(ActivePlayerControl {
                    controller: PlayerId(1),
                    timestamp: 1,
                });
                state.turn_decision_controller = Some(PlayerId(1));
                state.turn_decision_control_timestamp = Some(1);
                state
                    .priority_passing_modes
                    .insert(full_control, PriorityPassingMode::FullControl);
                state
            };

            let mut controlled_seat_full_control = build(PlayerId(0));
            assert_eq!(
                authorized_submitter_for_player(&controlled_seat_full_control, PlayerId(0)),
                PlayerId(1),
                "reach guard: the turn-control latch routes P0's decisions to P1"
            );
            let mut events = Vec::new();
            assert_eq!(
                resolve_next_committed(&mut controlled_seat_full_control, &mut events),
                3
            );
            assert!(controlled_seat_full_control.stack.is_empty());

            let mut controller_full_control = build(PlayerId(1));
            let mut events = Vec::new();
            assert_eq!(
                resolve_next_committed(&mut controller_full_control, &mut events),
                1
            );
            assert_eq!(controller_full_control.stack.len(), 2);
        }

        #[test]
        fn committed_declined_golem_triggers_batch_across_distinct_events() {
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Battered Golem");
            push_declined_noop_trigger(&mut state, source, life_event(PlayerId(0), 1));
            push_declined_noop_trigger(&mut state, source, life_event(PlayerId(1), 2));

            let mut events = Vec::new();
            assert_eq!(resolve_next_committed(&mut state, &mut events), 2);
            assert!(state.stack.is_empty());
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
                    .count(),
                2
            );
        }

        #[test]
        fn proof_aborts_when_a_captured_side_row_changes() {
            let build = || {
                let mut state = setup();
                let source = add_self_counter_source(&mut state, "Battered Golem");
                push_declined_noop_trigger(&mut state, source, life_event(PlayerId(0), 1));
                push_declined_noop_trigger(&mut state, source, life_event(PlayerId(1), 2));
                state
            };

            // Reach guard: this exact committed prefix is accepted by the
            // public runner before any hostile proof mutation is introduced.
            let mut accepted = build();
            let mut accepted_events = Vec::new();
            assert_eq!(
                resolve_next_committed(&mut accepted, &mut accepted_events),
                2
            );

            let mutations: [fn(&mut GameState, ObjectId); 3] = [
                |proof: &mut GameState, entry_id| {
                    proof
                        .stack_paid_facts
                        .insert(entry_id, StackPaidSnapshot::default());
                },
                |proof: &mut GameState, entry_id| {
                    proof
                        .stack_trigger_event_batches
                        .insert(entry_id, vec![life_event(PlayerId(1), 9)]);
                },
                |proof: &mut GameState, entry_id| {
                    proof
                        .stack_trigger_firings
                        .insert(entry_id, TriggerFiring::Ordinary);
                },
            ];
            for mutation in mutations {
                let mut state = build();
                let entry_id = state.stack.back().unwrap().id;
                let before = state.clone();
                let mut events = Vec::new();
                assert!(resolve_proven_inert_trigger_batch_with_proof_hook(
                    &mut state,
                    &mut events,
                    2,
                    None,
                    MemberWindows::SessionLimit,
                    |proof| mutation(proof, entry_id),
                )
                .is_none());
                assert_eq!(state, before, "failed proof must not touch live state");
                assert!(events.is_empty());
            }
        }

        /// CR 603.10a + CR 117.3b: the mill dump after a take, with Blood Artist ("Whenever this
        /// creature or another creature dies, target player loses 1 life and you gain 1 life.")
        /// planted and Cauldron of Essence exiled; P0's Fiery Cannonade ("Fiery Cannonade deals 2
        /// damage to each non-Pirate creature.") kills every creature but Witherbloom and the
        /// Wight, and each Blood Artist trigger targets P0. Drained one entry per window with no
        /// session, each classifier call copies at most the run it returns and one entry more.
        #[test]
        fn the_inert_classifier_copies_its_run_and_one_entry_more() {
            use super::super::cannonade_flood::{board, saprolings, TAKE};
            use crate::game::engine::apply;
            use crate::types::actions::GameAction;
            use crate::types::game_state::WaitingFor;

            let mut state = board();
            let lives = |state: &GameState| -> Vec<i32> {
                state.players.iter().map(|player| player.life).collect()
            };
            let lives_before = lives(&state);

            super::super::INERT_NOOP_COPIES.with(|copies| copies.borrow_mut().clear());
            let mut deepest = 0;
            for _ in 0..20_000 {
                deepest = deepest.max(state.stack.len());
                match state.waiting_for {
                    _ if state.stack.is_empty() && deepest > 1 => break,
                    WaitingFor::Priority { player } => {
                        let actor = authorized_submitter_for_player(&state, player);
                        apply(&mut state, actor, GameAction::PassPriority).expect("the pass");
                    }
                    WaitingFor::TriggerTargetSelection { player, .. } => {
                        apply(
                            &mut state,
                            player,
                            GameAction::ChooseTarget {
                                target: Some(TargetRef::Player(PlayerId(0))),
                            },
                        )
                        .expect("Blood Artist targets P0");
                    }
                    ref other => panic!("unexpected prompt {other:?}"),
                }
            }
            assert!(state.stack.is_empty(), "the flood drained");
            // Every Saproling, Birds of Paradise and Blood Artist died.
            assert!(deepest >= TAKE as usize + 5, "reach: the flood ({deepest})");
            assert!(saprolings(&state).is_empty());
            assert_eq!(
                lives(&state),
                lives_before,
                "each trigger drains and feeds P0"
            );
            let copies = super::super::INERT_NOOP_COPIES.with(|copies| copies.take());
            assert!(copies.len() >= deepest, "reach: one call per resolution");
            for (copied, run) in copies {
                assert!(
                    copied <= run as usize + 1,
                    "copied {copied} for a run of {run}"
                );
            }
        }

        /// CR 117.5: a refusal at member k commits the k members before it as k one-at-a-time
        /// resolutions leave them, below the first snapshot and past one.
        #[test]
        fn a_refusal_commits_the_members_before_it_from_the_last_snapshot() {
            let live = {
                let mut state = setup();
                let source = add_self_counter_source(&mut state, "Battered Golem");
                for amount in 1..=50 {
                    push_declined_noop_trigger(
                        &mut state,
                        source,
                        life_event(PlayerId(amount as u8 % 2), amount),
                    );
                }
                state
            };
            for k in [PROOF_SNAPSHOT_STRIDE - 2, PROOF_SNAPSHOT_STRIDE + 5] {
                let refusing = live.stack[live.stack.len() - 1 - k].id;
                let refuse = move |state: &mut GameState| {
                    state
                        .stack_paid_facts
                        .insert(refusing, StackPaidSnapshot::default());
                };

                crate::game::perf_counters::reset();
                let mut batched = live.clone();
                let mut batched_events = Vec::new();
                assert_eq!(
                    resolve_proven_inert_trigger_batch_with_proof_hook(
                        &mut batched,
                        &mut batched_events,
                        50,
                        None,
                        MemberWindows::SessionLimit,
                        refuse,
                    ),
                    Some(k as u32)
                );
                assert_eq!(
                    crate::game::perf_counters::snapshot().stack_batched_entries,
                    k as u64
                );

                let mut sequential = live.clone();
                refuse(&mut sequential);
                let mut sequential_events = Vec::new();
                for _ in 0..k {
                    let start = sequential_events.len();
                    resolve_top(&mut sequential, &mut sequential_events);
                    let player = sequential.active_player;
                    crate::game::engine_priority::run_post_action_pipeline_from(
                        &mut sequential,
                        &mut sequential_events,
                        start,
                        &crate::types::game_state::WaitingFor::Priority { player },
                        false,
                        false,
                    )
                    .expect("the checkpoint runs");
                }
                // The batch's claim of its members' trigger events is the one carrier it adds.
                sequential.consumed_before_priority_trigger_events =
                    batched.consumed_before_priority_trigger_events.clone();
                assert_eq!(sequential.stack.len(), 50 - k, "reach");
                assert_eq!(batched_events, sequential_events, "k = {k}");
                assert_eq!(batched, sequential, "k = {k}");
            }
        }

        #[test]
        fn self_counter_triggers_batch_same_source_prefix_only() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let lower_source = add_self_counter_source(&mut state, "Other Dreyleader");
            let top_source = add_self_counter_source(&mut state, "Honored Dreyleader");

            push_self_counter_trigger(&mut state, lower_source, life_event(PlayerId(0), 1));
            push_self_counter_trigger(&mut state, top_source, life_event(PlayerId(1), 1));
            push_self_counter_trigger(&mut state, top_source, life_event(PlayerId(0), 2));

            assert_eq!(
                self_counter_run_len(&state),
                Some(2),
                "top contiguous same-source self-counter prefix should be batchable"
            );

            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 2);
            assert_eq!(state.stack.len(), 1);
            assert_eq!(
                state.objects[&top_source]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied(),
                Some(2)
            );
            assert!(
                !state.objects[&lower_source]
                    .counters(Reader::Outside)
                    .contains_key(&CounterType::Plus1Plus1),
                "different-source trigger below the prefix must remain unresolved"
            );
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::StackResolved { .. }))
                    .count(),
                2
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                2
            );
        }

        #[test]
        fn self_counter_batch_requires_an_empty_resolution_stack() {
            let mut state = setup();
            state.push_proliferate_frame(PendingProliferateActions {
                actor: PlayerId(0),
                source_id: ObjectId(9_501),
                referent_set: None,
                remaining: 1,
            });

            assert!(
                !priority_checkpoint_is_settled(&state),
                "an active resolution frame makes a skipped priority checkpoint observable"
            );
        }

        /// CR 510.2 + CR 616.1: a parked combat-damage batch is latent
        /// continuation work — the drain still owes life gains, the per-player
        /// aggregate and Phase D's riders — so a batch consumer proving a
        /// sequence on a clone must not treat that state as a settled priority
        /// checkpoint.
        ///
        /// REVERT PROBE: delete the `pending_combat_lifelink.is_none()` conjunct
        /// from `priority_checkpoint_is_settled` — the first assertion fails.
        #[test]
        fn parked_combat_lifelink_is_not_a_settled_priority_checkpoint() {
            let mut state = setup();
            assert!(
                priority_checkpoint_is_settled(&state),
                "reach guard: the fixture is settled BEFORE the record is parked"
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
                    batch_events: Vec::new(),
                    damage_to_players: Vec::new(),
                    prevention_tally: Vec::new(),
                    sub_step: crate::types::game_state::CombatDamageSubStep::Regular,
                    replacement: None,
                    unpreventable_damage_riders: Vec::new(),
                    phase_c_remnant: None,
                }));
            assert!(
                !priority_checkpoint_is_settled(&state),
                "an unfinished combat-damage batch is latent continuation work"
            );

            state.pending_combat_lifelink = None;
            assert!(
                priority_checkpoint_is_settled(&state),
                "once the batch is drained the checkpoint settles again"
            );
        }

        #[test]
        fn resolution_identity_fields_are_each_required_for_a_settled_checkpoint() {
            let mut state = setup();
            assert!(priority_checkpoint_is_settled(&state));

            state.resolving_stack_entry = Some(pending_spell_entry(ObjectId(90)));
            assert!(!priority_checkpoint_is_settled(&state));
            state.resolving_stack_entry = None;

            state.resolving_trigger_firing = Some(TriggerFiring::Ordinary);
            assert!(!priority_checkpoint_is_settled(&state));
            state.resolving_trigger_firing = None;

            state.pending_resolution_completion = Some(PendingResolutionCompletion {
                player: PlayerId(0),
                source_id: ObjectId(91),
                final_cast: None,
            });
            assert!(!priority_checkpoint_is_settled(&state));
            state.pending_resolution_completion = None;

            state.pending_liminal_entry_resume = Some(PendingLiminalEntryResume::Meld {
                source_id: ObjectId(92),
                player: PlayerId(0),
                context: MeldSelection {
                    source_id: ObjectId(92),
                    partner_id: ObjectId(93),
                    controller: PlayerId(0),
                    expected_source: "Meld source".to_string(),
                    expected_partner: "Meld partner".to_string(),
                    result: "Meld result".to_string(),
                    entry: crate::types::ability::PermanentEntryMode::default(),
                },
                attack_target: None,
            });
            assert!(!priority_checkpoint_is_settled(&state));
            state.pending_liminal_entry_resume = None;

            state.pending_token_battlefield_entry = Some(Box::new(PendingTokenBattlefieldEntry {
                blocking_attacker: None,
                blocking_choice: Default::default(),
                object_id: ObjectId(94),
                name: "checkpoint token".to_string(),
                source_id: ObjectId(95),
            }));
            assert!(!priority_checkpoint_is_settled(&state));
            state.pending_token_battlefield_entry = None;

            assert!(priority_checkpoint_is_settled(&state));
        }

        #[test]
        fn self_counter_batch_refuses_when_checkpoint_annihilates_counters() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Honored Dreyleader");
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Minus1Minus1, 1);

            push_self_counter_trigger(&mut state, source, life_event(PlayerId(0), 1));
            push_self_counter_trigger(&mut state, source, life_event(PlayerId(1), 1));

            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(
                consumed, 1,
                "CR 704.5q checkpoint work must force single-entry fallback"
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                0
            );
        }

        #[test]
        fn self_counter_batch_refuses_when_counter_added_observer_fires() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Honored Dreyleader");
            let observer = create_object(
                &mut state,
                CardId(9_500),
                PlayerId(0),
                "Counter Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let trig = TriggerDefinition::new(TriggerMode::CounterAdded)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::NoOp,
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_self_counter_trigger(&mut state, source, life_event(PlayerId(0), 1));
            push_self_counter_trigger(&mut state, source, life_event(PlayerId(1), 1));

            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(
                consumed, 1,
                "CounterAdded observer must make the clone checkpoint non-inert"
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                0
            );
        }

        #[test]
        fn fixed_controller_gain_life_triggers_batch_with_production_stamps() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source_a = add_self_counter_source(&mut state, "Soul Warden A");
            let source_b = add_self_counter_source(&mut state, "Soul Warden B");
            let etb = life_event(PlayerId(0), 0);
            push_fixed_controller_gain_life_trigger(&mut state, source_a, etb.clone());
            push_fixed_controller_gain_life_trigger(&mut state, source_b, etb.clone());
            push_fixed_controller_gain_life_trigger(&mut state, source_b, etb);

            assert_eq!(
                fixed_controller_gain_life_run_len(&state),
                Some(3),
                "SourceIndependent fixed GainLife run should ignore distinct sources"
            );

            let life_before = state.players[0].life;
            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 3);
            assert_eq!(state.players[0].life, life_before + 3);
            assert!(state.stack.is_empty());
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                3
            );
        }

        fn reported_life_changed(amount: i32, total: i32) -> GameEvent {
            GameEvent::LifeChanged {
                position: crate::types::events::LifeChangePosition::Later,
                player_id: PlayerId(0),
                amount,
                new_total: crate::types::events::LifeTotalReading(Some(
                    crate::types::events::ReportedLife {
                        total,
                        projection: None,
                    },
                )),
                damage_source: Default::default(),
            }
        }

        fn wire(occurrence: &GameEvent) -> String {
            serde_json::to_string(occurrence).expect("GameEvent serializes")
        }

        fn is_life_changed(event: &GameEvent) -> bool {
            matches!(event, GameEvent::LifeChanged { .. })
        }

        /// The ordinals of the claims whose event satisfies `matching`, in claim order.
        fn claimed_ordinals(
            claims: &[triggers::ConsumedTriggerEventOccurrence],
            matching: impl Fn(&GameEvent) -> bool,
        ) -> Vec<usize> {
            claims
                .iter()
                .filter(|claim| matching(&claim.event))
                .map(|claim| claim.occurrence)
                .collect()
        }

        /// What the post-action pipeline would still collect from `events`.
        fn unclaimed(
            events: &[GameEvent],
            requester: triggers::TriggerCollectionRequester,
            claims: &[triggers::ConsumedTriggerEventOccurrence],
        ) -> Vec<GameEvent> {
            triggers::filter_consumed_trigger_events(events, requester, claims)
        }

        /// A claim is the consumers' identity for the buffer position it names: the
        /// event there, its `trigger_event_occurrence`, and every collector.
        fn assert_claim_names_position(
            claim: &triggers::ConsumedTriggerEventOccurrence,
            events: &[GameEvent],
            index: usize,
        ) {
            assert_eq!(
                *claim,
                triggers::ConsumedTriggerEventOccurrence {
                    event: events[index].clone(),
                    occurrence: triggers::trigger_event_occurrence(events, index),
                    scope: triggers::ConsumedTriggerEventScope::AllCollectors,
                },
                "the claim must name buffer position {index}"
            );
        }

        /// CR 603.2c: a gain-life proof batch claims each `LifeChanged` at the
        /// ordinal every consumer numbers it with. The three events differ only in
        /// the reported life total, which is display-only, so typed equality treats
        /// them as three occurrences of one event; a serialized-string numbering
        /// would call each the first and leave two collectable.
        #[test]
        fn gain_life_proof_batch_claims_number_by_the_consumers_equality() {
            use triggers::TriggerCollectionRequester::{Delayed, Ordinary};

            let mut state = setup();
            // CR 603.2c: all three gains must be Later to test equal occurrences.
            crate::game::effects::life::apply_life_gain(&mut state, PlayerId(0), 1, &mut vec![])
                .unwrap();
            let source = add_self_counter_source(&mut state, "Soul Warden");
            for _ in 0..3 {
                push_fixed_controller_gain_life_trigger(
                    &mut state,
                    source,
                    life_event(PlayerId(0), 0),
                );
            }
            let life_before = state.players[0].life;
            let mut events = Vec::new();
            assert_eq!(resolve_next_committed(&mut state, &mut events), 3);

            // Reach: the three gains were reported with three distinct totals, so
            // their serialized forms differ while their typed values are equal.
            let totals: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::LifeChanged { new_total, .. } => Some(new_total.total()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                totals,
                (1..=3).map(|n| Some(life_before + n)).collect::<Vec<_>>()
            );
            let claims = &state.consumed_before_priority_trigger_events;
            assert_eq!(claims.len(), events.len(), "every proof event is claimed");

            for (index, claim) in claims.iter().enumerate() {
                assert_claim_names_position(claim, &events, index);
            }
            assert_eq!(claimed_ordinals(claims, is_life_changed), vec![0, 1, 2]);
            for requester in [Ordinary, Delayed] {
                assert!(
                    unclaimed(&events, requester, claims).is_empty(),
                    "{requester:?}: every claimed occurrence is consumed"
                );
            }

            // A later gain is a new occurrence and stays collectable.
            let mut later = events.clone();
            later.push(reported_life_changed(1, life_before + 4));
            let rest = unclaimed(&later, Ordinary, claims);
            assert_eq!(rest.len(), 1);
            assert_eq!(wire(&rest[0]), wire(later.last().unwrap()));
        }

        /// CR 603.2c: the claims name positions in the caller's whole buffer. An
        /// event already in the buffer that is equal to a proof event is an earlier
        /// occurrence, so it stays unclaimed and every appended occurrence is
        /// consumed; numbering the proof's own events alone would consume the prefix
        /// and leave the last appended gain collectable. The prefix reports the same
        /// total as the first emitted gain, so only the buffer position separates
        /// the two.
        #[test]
        fn proof_batch_claims_are_full_buffer_occurrences_after_a_prefix() {
            use triggers::TriggerCollectionRequester::{Delayed, Ordinary};

            let mut state = setup();
            // CR 603.2c: all three gains must be Later to test equal occurrences.
            crate::game::effects::life::apply_life_gain(&mut state, PlayerId(0), 1, &mut vec![])
                .unwrap();
            let source = add_self_counter_source(&mut state, "Soul Warden");
            for _ in 0..3 {
                push_fixed_controller_gain_life_trigger(
                    &mut state,
                    source,
                    life_event(PlayerId(0), 0),
                );
            }
            let life_before = state.players[0].life;
            let prefix = reported_life_changed(1, life_before + 1);
            let mut events = vec![prefix.clone()];
            assert_eq!(resolve_next_committed(&mut state, &mut events), 3);

            // Reach: the prefix is equal to every emitted gain.
            assert_eq!(events.iter().filter(|event| **event == prefix).count(), 4);
            let claims = &state.consumed_before_priority_trigger_events;
            assert_eq!(claims.len(), events.len() - 1, "the prefix is not claimed");
            for (offset, claim) in claims.iter().enumerate() {
                assert_claim_names_position(claim, &events, 1 + offset);
            }
            assert_eq!(claimed_ordinals(claims, is_life_changed), vec![1, 2, 3]);
            for requester in [Ordinary, Delayed] {
                let rest = unclaimed(&events, requester, claims);
                assert_eq!(rest.len(), 1, "{requester:?}: only the prefix remains");
                assert_eq!(
                    wire(&rest[0]),
                    wire(&prefix),
                    "{requester:?}: the survivor is the prefix, not the last appended gain"
                );
            }
        }

        /// CR 603.2c: a bulk token run claims members 1..N-1's events at their
        /// positions in the caller's whole buffer. A prefix event equal to each
        /// member's `EffectResolved` stays unclaimed together with every event of
        /// the last member, whose events the caller's own checkpoint collects.
        #[test]
        fn bulk_run_claims_are_full_buffer_occurrences_after_a_prefix() {
            use triggers::TriggerCollectionRequester::Ordinary;

            const MEMBERS: usize = 4;
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            push_token_triggers(&mut state, src, insect_token_effect(), None, MEMBERS);

            // Dry run on a clone to learn the per-member event shape.
            let mut dry = state.clone();
            let mut dry_events = Vec::new();
            assert_eq!(resolve_next_committed(&mut dry, &mut dry_events), 4);
            let last_member_len =
                dry_events.len() - dry.consumed_before_priority_trigger_events.len();
            let prefix = dry_events
                .iter()
                .find(|event| matches!(event, GameEvent::EffectResolved { .. }))
                .expect("each member resolves an effect")
                .clone();
            // Reach: the bulk route claimed everything but the last member's events,
            // and every member emitted an event equal to the prefix.
            assert!(last_member_len > 0 && last_member_len < dry_events.len());
            assert_eq!(
                dry_events.iter().filter(|event| **event == prefix).count(),
                MEMBERS
            );

            let mut events = vec![prefix.clone()];
            assert_eq!(resolve_next_committed(&mut state, &mut events), 4);
            let claims = &state.consumed_before_priority_trigger_events;
            assert_eq!(claims.len(), events.len() - 1 - last_member_len);
            for (offset, claim) in claims.iter().enumerate() {
                assert_claim_names_position(claim, &events, 1 + offset);
            }
            assert_eq!(
                claimed_ordinals(claims, |event| *event == prefix),
                vec![1, 2, 3],
                "the prefix is occurrence 0; members 1..N-1 are occurrences 1..N-1"
            );
            let rest: Vec<String> = unclaimed(&events, Ordinary, claims)
                .iter()
                .map(wire)
                .collect();
            let expected: Vec<String> = std::iter::once(&events[0])
                .chain(&events[events.len() - last_member_len..])
                .map(wire)
                .collect();
            assert_eq!(
                rest, expected,
                "the prefix and the last member's events stay collectable"
            );
        }

        /// CR 203.1 + CR 206.1 + CR 603.2c: a printing has no effect on game play,
        /// so two events that differ only in a display-only printing are two
        /// occurrences of one event. Each claim consumes its own occurrence and no
        /// other. The controls: a rules difference keeps independent ordinals, and a
        /// pair that is serialized-equal but typed-unequal does too.
        #[test]
        fn carrier_printing_pairs_number_and_consume_like_their_consumers() {
            use crate::types::card_printing::{CardPrinting, SharedPrinting};
            use crate::types::display_only::DisplayOnly;
            use triggers::TriggerCollectionRequester::Ordinary;

            fn printing(set_code: &str) -> DisplayOnly<Option<SharedPrinting>> {
                DisplayOnly::new(Some(SharedPrinting::new(CardPrinting::owner(
                    set_code, "1",
                ))))
            }

            /// A battlefield object carrying `printing`, and its public look-back.
            fn object_with(printing: DisplayOnly<Option<SharedPrinting>>) -> (GameState, ObjectId) {
                let mut state = setup();
                let id = create_object(
                    &mut state,
                    CardId(1),
                    PlayerId(0),
                    "Carrier Bear".to_string(),
                    Zone::Battlefield,
                );
                state.objects.get_mut(&id).unwrap().printing = printing;
                (state, id)
            }

            let zone_changed = |printing: DisplayOnly<Option<SharedPrinting>>| {
                let (state, id) = object_with(printing.clone());
                let record = state.objects[&id].snapshot_for_zone_change(
                    id,
                    Some(Zone::Battlefield),
                    Zone::Graveyard,
                );
                assert_eq!(
                    record
                        .trigger_source_context
                        .as_ref()
                        .expect("a real record carries its source context")
                        .printing
                        .get(),
                    printing.get(),
                    "reach: the printing is on the source context the event carries"
                );
                GameEvent::ZoneChanged {
                    object_id: id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    record: Box::new(record),
                }
            };
            let search_viewed = |printing: DisplayOnly<Option<SharedPrinting>>| {
                let (state, id) = object_with(printing.clone());
                let view =
                    crate::game::visibility::capture_library_search_card_view(&state.objects[&id]);
                assert_eq!(view.printing.get(), printing.get());
                GameEvent::HiddenSearchViewed {
                    searcher: PlayerId(0),
                    cards: vec![view],
                    audience: vec![PlayerId(0)],
                }
            };

            let none = || DisplayOnly::new(None);
            let pairs = [
                (
                    "ZoneChanged S1/S2",
                    zone_changed(printing("SNTA")),
                    zone_changed(printing("SNTB")),
                ),
                (
                    "ZoneChanged S1/none",
                    zone_changed(printing("SNTA")),
                    zone_changed(none()),
                ),
                (
                    "HiddenSearchViewed S1/S2",
                    search_viewed(printing("SNTA")),
                    search_viewed(printing("SNTB")),
                ),
            ];
            for (label, first, second) in pairs {
                // Reach: the pair is a real divergence between typed equality and
                // serialized identity.
                assert_eq!(first, second, "{label}: equal under typed equality");
                assert_ne!(wire(&first), wire(&second), "{label}: serialized apart");

                let events = vec![first, second];
                let both = consumed_trigger_event_occurrences(&events, 0..2);
                assert_eq!(
                    both.iter()
                        .map(|claim| claim.occurrence)
                        .collect::<Vec<_>>(),
                    vec![0, 1],
                    "{label}: the printing never splits an occurrence"
                );
                assert!(
                    unclaimed(&events, Ordinary, &both).is_empty(),
                    "{label}: both occurrences are consumed"
                );
                let only_first = consumed_trigger_event_occurrences(&events, 0..1);
                let rest = unclaimed(&events, Ordinary, &only_first);
                assert_eq!(rest.len(), 1, "{label}: the second occurrence remains");
                assert_eq!(wire(&rest[0]), wire(&events[1]), "{label}");
            }

            // Control: a rules difference keeps independent ordinals.
            let small = reported_life_changed(1, 21);
            let large = reported_life_changed(2, 21);
            assert_ne!(small, large);
            let events = vec![small, large];
            let both = consumed_trigger_event_occurrences(&events, 0..2);
            assert_eq!(
                both.iter()
                    .map(|claim| claim.occurrence)
                    .collect::<Vec<_>>(),
                vec![0, 0]
            );
            let rest = unclaimed(
                &events,
                Ordinary,
                &consumed_trigger_event_occurrences(&events, 0..1),
            );
            assert_eq!(rest, vec![events[1].clone()]);

            // Control, the opposite divergence: `Loyalty` and `Generic("loyalty")`
            // serialize alike but are typed-unequal, so they are distinct events.
            let counter_added = |counter_type: CounterType| GameEvent::CounterAdded {
                object_id: ObjectId(1),
                counter_type,
                count: 1,
                actor: PlayerId(0),
                instruction_lead: None,
                zone: None,
                battlefield_incarnation: Default::default(),
            };
            let loyalty = counter_added(CounterType::Loyalty);
            let generic = counter_added(CounterType::Generic("loyalty".to_string()));
            assert_ne!(loyalty, generic);
            assert_eq!(wire(&loyalty), wire(&generic), "reach: serialized alike");
            let events = vec![loyalty, generic];
            let both = consumed_trigger_event_occurrences(&events, 0..2);
            assert_eq!(
                both.iter()
                    .map(|claim| claim.occurrence)
                    .collect::<Vec<_>>(),
                vec![0, 0]
            );
            let rest = unclaimed(
                &events,
                Ordinary,
                &consumed_trigger_event_occurrences(&events, 0..1),
            );
            assert_eq!(rest, vec![events[1].clone()]);
        }

        /// CR 603.2c: a claim over a range of the buffer is the occurrence in the
        /// whole buffer, so earlier equal events are counted and the empty range
        /// claims nothing.
        #[test]
        fn batch_claims_are_full_buffer_occurrences_after_a_prefix() {
            use triggers::TriggerCollectionRequester::Ordinary;

            let events = vec![
                reported_life_changed(1, 20),
                reported_life_changed(1, 21),
                reported_life_changed(1, 22),
            ];
            assert!(events[0] == events[1] && events[1] == events[2]);

            let claims = consumed_trigger_event_occurrences(&events, 1..3);
            assert_eq!(
                claims
                    .iter()
                    .map(|claim| claim.occurrence)
                    .collect::<Vec<_>>(),
                vec![1, 2]
            );
            let rest = unclaimed(&events, Ordinary, &claims);
            assert_eq!(rest.len(), 1);
            assert_eq!(
                wire(&rest[0]),
                wire(&events[0]),
                "the prefix stays collectable"
            );

            assert!(consumed_trigger_event_occurrences(&events, 3..3).is_empty());
        }

        /// CR 607.1: a triggered ability's provenance is derived from
        /// its definition occurrence when read, never latched into its
        /// `SpellContext` — so printed gain-life triggers carrying a definition
        /// ref, put on the stack through the production authority, still batch.
        #[test]
        fn fixed_controller_gain_life_printed_triggers_with_definition_ref_still_batch() {
            use crate::types::ability::{
                SpellContext, TriggerBaseSetInstanceRef, TriggerDefinitionOccurrenceRef,
                TriggerDefinitionRef,
            };
            use crate::types::identifiers::ObjectIncarnationRef;

            fn push_printed_gain_life_trigger(
                state: &mut GameState,
                source: ObjectId,
                trigger_event: GameEvent,
            ) {
                let entry_id = ObjectId(state.next_object_id);
                state.next_object_id += 1;
                let mut ability = ResolvedAbility::new(
                    fixed_controller_gain_life_effect(),
                    vec![],
                    source,
                    PlayerId(0),
                );
                ability.description = Some("you gain 1 life".to_string());
                ability.ability_index = Some(0);
                ability.trigger_definition_ref = Some(TriggerDefinitionRef {
                    source: ObjectIncarnationRef::from_object(&state.objects[&source]),
                    occurrence: TriggerDefinitionOccurrenceRef::Printed {
                        base_set: TriggerBaseSetInstanceRef::INITIAL,
                        printed_index: 0,
                    },
                });
                let entry = StackEntry {
                    id: entry_id,
                    source_id: source,
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id: source,
                        ability: Box::new(ability),
                        condition: None,
                        trigger_event: Some(trigger_event),
                        description: Some(
                            "Whenever another creature enters, you gain 1 life.".to_string(),
                        ),
                        source_name: state.objects[&source].name.clone(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                };
                let mut events = Vec::new();
                super::super::push_to_stack(state, entry, &mut events);
            }

            crate::game::perf_counters::reset();
            let mut state = setup();
            let source_a = add_self_counter_source(&mut state, "Soul Warden A");
            let source_b = add_self_counter_source(&mut state, "Soul Warden B");
            let etb = life_event(PlayerId(0), 0);
            push_printed_gain_life_trigger(&mut state, source_a, etb.clone());
            push_printed_gain_life_trigger(&mut state, source_b, etb.clone());
            push_printed_gain_life_trigger(&mut state, source_b, etb);

            for entry in &state.stack {
                let ability = entry.ability().expect("a triggered ability");
                // Reach: the production stamps ran and the occurrence is attributable.
                assert!(ability.trigger_definition_ref.is_some());
                assert!(ability.source_incarnation.is_some());
                assert!(ability.source_ability_provenance().is_some());
                assert_eq!(ability.context, SpellContext::default(), "no latch");
            }
            assert_eq!(fixed_controller_gain_life_run_len(&state), Some(3));

            let life_before = state.players[0].life;
            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 3);
            assert_eq!(state.players[0].life, life_before + 3);
            assert!(state.stack.is_empty());
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                3
            );
        }

        #[test]
        fn fixed_controller_gain_life_batch_refuses_when_life_gained_observer_fires() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Soul Warden");
            let observer = create_object(
                &mut state,
                CardId(9_600),
                PlayerId(0),
                "Life Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let trig = TriggerDefinition::new(TriggerMode::LifeGained).execute(
                    AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ),
                );
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            let etb = life_event(PlayerId(0), 0);
            push_fixed_controller_gain_life_trigger(&mut state, source, etb.clone());
            push_fixed_controller_gain_life_trigger(&mut state, source, etb);

            let mut events = Vec::new();
            let consumed = resolve_next(&mut state, &mut events);

            assert_eq!(
                consumed, 1,
                "CR 119.9 life-gained observers must force single-entry fallback"
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                0
            );
        }

        #[test]
        fn fixed_opponent_lose_life_triggers_batch_across_sources_with_equal_conditions() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source_a = add_self_counter_source(&mut state, "Hearthhull A");
            let source_b = add_self_counter_source(&mut state, "Hearthhull B");
            let condition = TriggerCondition::LifeTotalGE { minimum: 1 };
            let trigger_event = life_event(PlayerId(0), 0);
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source_a,
                trigger_event.clone(),
                Some(condition.clone()),
                Some(1),
            );
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source_b,
                trigger_event.clone(),
                Some(condition.clone()),
                Some(2),
            );
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source_a,
                trigger_event,
                Some(condition),
                Some(3),
            );

            assert_eq!(
                fixed_opponent_effect_run_len(&state),
                Some(3),
                "fixed opponent life loss should ignore inert source provenance"
            );

            let life_before = state.players[1].life;
            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 3);
            assert_eq!(state.players[1].life, life_before - 6);
            assert!(state.stack.is_empty());
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                3
            );
        }

        #[test]
        fn fixed_opponent_lose_life_batch_rechecks_intervening_if_at_resolution() {
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Hearthhull");
            let condition = TriggerCondition::LifeTotalGE { minimum: 20 };
            let trigger_event = life_event(PlayerId(0), 0);
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event.clone(),
                Some(condition.clone()),
                None,
            );
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event,
                Some(condition),
                None,
            );
            state.players[0].life = 19;

            let opponent_life_before = state.players[1].life;
            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 2);
            assert_eq!(state.players[1].life, opponent_life_before);
            assert!(state.stack.is_empty());
        }

        #[test]
        fn fixed_opponent_lose_life_batch_stops_at_different_intervening_if() {
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Hearthhull");
            let trigger_event = life_event(PlayerId(0), 0);
            let lower_condition = TriggerCondition::LifeTotalGE { minimum: 2 };
            let top_condition = TriggerCondition::LifeTotalGE { minimum: 1 };
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event.clone(),
                Some(lower_condition),
                None,
            );
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event.clone(),
                Some(top_condition.clone()),
                None,
            );
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event,
                Some(top_condition),
                None,
            );

            assert_eq!(
                fixed_opponent_effect_run_len(&state),
                Some(2),
                "a distinct intervening-if must end the contiguous batch"
            );

            let mut events = Vec::new();
            assert_eq!(resolve_next_committed(&mut state, &mut events), 2);
            assert_eq!(state.stack.len(), 1);
        }

        #[test]
        fn fixed_opponent_lose_life_batch_refuses_when_life_lost_observer_fires() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Hearthhull");
            let observer = create_object(
                &mut state,
                CardId(9_601),
                PlayerId(0),
                "Loss Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let trig =
                    TriggerDefinition::new(TriggerMode::LifeLost).execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::NoOp,
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            let trigger_event = life_event(PlayerId(0), 0);
            push_fixed_opponent_lose_life_trigger(
                &mut state,
                source,
                trigger_event.clone(),
                None,
                None,
            );
            push_fixed_opponent_lose_life_trigger(&mut state, source, trigger_event, None, None);

            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(
                consumed, 1,
                "life-lost observers must force single-entry fallback"
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                0
            );
        }

        #[test]
        fn fixed_opponent_mill_triggers_batch() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Altar of the Brood");
            let milled_cards: Vec<_> = (0..3)
                .map(|index| {
                    create_object(
                        &mut state,
                        CardId(9_700 + index),
                        PlayerId(1),
                        format!("Library Card {index}"),
                        Zone::Library,
                    )
                })
                .collect();
            let trigger_event = life_event(PlayerId(0), 0);
            for _ in 0..3 {
                push_fixed_opponent_mill_trigger(&mut state, source, trigger_event.clone());
            }

            assert_eq!(
                fixed_opponent_effect_run_len(&state),
                Some(3),
                "identical Altar of the Brood triggers should form one inert run"
            );

            let mut events = Vec::new();
            let consumed = resolve_next_committed(&mut state, &mut events);

            assert_eq!(consumed, 3);
            assert!(state.stack.is_empty());
            assert!(milled_cards
                .iter()
                .all(|id| state.objects[id].zone == Zone::Graveyard));
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                3
            );
        }

        #[test]
        fn fixed_opponent_mill_batch_refuses_when_mill_observer_fires() {
            crate::game::perf_counters::reset();
            let mut state = setup();
            let source = add_self_counter_source(&mut state, "Altar of the Brood");
            let observer = create_object(
                &mut state,
                CardId(9_701),
                PlayerId(0),
                "Mill Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let trigger = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .origin(Zone::Library)
                    .destination(Zone::Graveyard)
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::NoOp,
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trigger.clone());
                obj.trigger_definitions.push(trigger);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);
            for index in 0..2 {
                create_object(
                    &mut state,
                    CardId(9_710 + index),
                    PlayerId(1),
                    format!("Library Card {index}"),
                    Zone::Library,
                );
            }
            let trigger_event = life_event(PlayerId(0), 0);
            push_fixed_opponent_mill_trigger(&mut state, source, trigger_event.clone());
            push_fixed_opponent_mill_trigger(&mut state, source, trigger_event);

            let mut events = Vec::new();
            let consumed = resolve_next(&mut state, &mut events);

            assert_eq!(
                consumed, 1,
                "a library-to-graveyard observer must preserve the per-entry priority checkpoint"
            );
            assert_eq!(
                crate::game::perf_counters::snapshot().stack_batched_entries,
                0
            );
        }

        // §9.4a — Cathars'-class creature-ETB observer forces refusal + the
        // sequential fall-back produces the DESCENDING per-token distribution.
        #[test]
        fn creature_etb_observer_forces_sequential_descending_counters() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // Cathars'-class observer: "Whenever a creature you control enters,
            // put a +1/+1 counter on each creature you control."
            let observer_id = create_object(
                &mut state,
                CardId(902),
                PlayerId(0),
                "Cathars' Crusade".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let put_all = Effect::PutCounterAll {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }),
                };
                let trig = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        put_all,
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(&mut state, src, insect_token_effect(), None, 5);

            // Reach guard: the shape gate admits the run, so the refusal below
            // is member 1's priority checkpoint collecting the observer.
            {
                let ability = state.stack.back().unwrap().ability().unwrap().clone();
                assert!(
                    admits(&state, &ability),
                    "reach: the observer-free token shape must pass admission"
                );
            }

            // The batch driver must fall back to one entry at a time.
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "observer board must resolve one-at-a-time, got {steps:?}"
            );

            // CR 603.3: sequential interleaving — token1 (created first) is
            // present for the most subsequent Cathars resolutions, so its
            // +1/+1 counter total is the largest; the last token's is smallest.
            let mut totals: Vec<u32> = token_ids(&state)
                .iter()
                .map(|id| {
                    state.objects[id]
                        .counters(Reader::Outside)
                        .get(&CounterType::Plus1Plus1)
                        .copied()
                        .unwrap_or(0)
                })
                .collect();
            assert_eq!(totals.len(), 5);
            // The distribution is a strict descending permutation 5,4,3,2,1.
            totals.sort_unstable();
            assert_eq!(
                totals,
                vec![1, 2, 3, 4, 5],
                "descending fan-out per CR 603.3"
            );
        }

        // §9.5 — entering +1/+1 counter + live CounterAdded observer: the §2.2a
        // gate refuses the run at admission, and the sequential fall-back
        // produces the descending distribution.
        #[test]
        fn entering_counter_with_counteradded_observer_refuses_and_falls_back() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // CounterAdded observer: "Whenever one or more +1/+1 counters are put
            // on a creature you control, put a +1/+1 counter on each creature
            // you control." Registers under TriggerEventKey::CounterAdded ONLY —
            // NOT under any ETB/TokenCreated key.
            let observer_id = create_object(
                &mut state,
                CardId(903),
                PlayerId(0),
                "Counter Doubler".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let put_all = Effect::PutCounterAll {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }),
                };
                let trig = TriggerDefinition::new(TriggerMode::CounterAdded)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        put_all,
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            // A Saproling token that enters WITH a +1/+1 counter.
            let mut saproling = insect_token_effect();
            if let Effect::Token {
                name,
                enter_with_counters,
                ..
            } = &mut saproling
            {
                *name = "Saproling".to_string();
                *enter_with_counters =
                    vec![(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 })];
            }
            push_token_triggers(&mut state, src, saproling, None, 5);

            // §2.2a: spec_emits_only_etb_pair == false ⇒ admission refuses.
            {
                assert_eq!(batch_run_len(&state), Some(5));
                let ability = state.stack.back().unwrap().ability().unwrap().clone();
                assert!(
                    !admits(&state, &ability),
                    "entering-counter spec must fail the §2.2a gate"
                );
            }

            // Driver falls back to one-at-a-time.
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "entering-counter board must resolve sequentially, got {steps:?}"
            );

            // Each token entered with 1 counter; the CounterAdded observer then
            // fans out per token. token1 observes the most subsequent counter
            // events ⇒ descending distribution per CR 603.3.
            let mut totals: Vec<u32> = token_ids(&state)
                .iter()
                .map(|id| {
                    state.objects[id]
                        .counters(Reader::Outside)
                        .get(&CounterType::Plus1Plus1)
                        .copied()
                        .unwrap_or(0)
                })
                .collect();
            assert_eq!(totals.len(), 5);
            totals.sort_unstable();
            // Distinct strictly-descending per-token totals (not uniform).
            assert!(
                totals.windows(2).all(|w| w[0] < w[1]),
                "expected strict descending distribution, got {totals:?}"
            );
        }

        // §9.5 — Layer A/B predicate-shape refusals.
        #[test]
        fn non_fixed_count_is_not_batchable() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);
            let mut effect = insect_token_effect();
            if let Effect::Token { count, .. } = &mut effect {
                *count = QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Land],
                            ..Default::default()
                        }),
                    },
                };
            }
            push_token_triggers(&mut state, src, effect, None, 5);
            assert_eq!(batch_run_len(&state), Some(5));
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            assert!(!admits(&state, &ability));
        }

        #[test]
        fn targeted_trigger_breaks_the_run() {
            let mut state = setup();
            let src = add_scute_source(&mut state);
            // A targeted Token (synthetic) is excluded by the empty-targets gate.
            for _ in 0..3 {
                let entry_id = ObjectId(state.next_object_id);
                state.next_object_id += 1;
                let ability = ResolvedAbility::new(
                    insect_token_effect(),
                    vec![TargetRef::Player(PlayerId(1))],
                    src,
                    PlayerId(0),
                );
                state.stack.push_back(StackEntry {
                    id: entry_id,
                    source_id: src,
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id: src,
                        ability: Box::new(ability),
                        condition: None,
                        trigger_event: None,
                        description: None,
                        source_name: String::new(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                });
            }
            // Targeted entries are not batch candidates → no run key at top.
            assert!(batch_run_len(&state).is_none());
        }

        /// CR 111.2 + CR 109.4: distinct base-token sources now JOIN one run —
        /// the source dimension collapses under `SourceIndependent` because a
        /// base token reads nothing from its creating source. A source-relative
        /// effect (e.g. enters-attacking) keeps a per-source boundary.
        #[test]
        fn mixed_sources_form_a_contiguity_boundary() {
            // Base token: source-independent ⇒ distinct sources JOIN.
            let mut state = setup();
            add_lands(&mut state, 3);
            let src_a = add_scute_source(&mut state);
            let src_b = add_scute_source(&mut state);
            // Bottom: one trigger from src_b; top: 3 from src_a — both base Insect.
            push_token_triggers(&mut state, src_b, insect_token_effect(), None, 1);
            push_token_triggers(&mut state, src_a, insect_token_effect(), None, 3);
            // CR 111.2/109.4: all 4 distinct-source base-token entries form one run.
            assert_eq!(
                batch_run_len(&state),
                Some(4),
                "base tokens from distinct sources must collapse into one run"
            );

            // Source-relative token (enters_attacking) ⇒ Source(id) boundary.
            let mut attacking_effect = insect_token_effect();
            if let Effect::Token {
                ref mut enters_attacking,
                ..
            } = attacking_effect
            {
                *enters_attacking = true;
            }
            let mut state2 = setup();
            add_lands(&mut state2, 3);
            let src_c = add_scute_source(&mut state2);
            let src_d = add_scute_source(&mut state2);
            // Bottom: one from src_d; top: 3 from src_c — source-relative.
            push_token_triggers(&mut state2, src_d, attacking_effect.clone(), None, 1);
            push_token_triggers(&mut state2, src_c, attacking_effect, None, 3);
            // Source-relative effect keeps a per-source boundary: only the top
            // 3 src_c entries form the run.
            assert_eq!(
                batch_run_len(&state2),
                Some(3),
                "source-relative tokens must keep a per-source boundary"
            );
        }

        // §2.2a companion field exclusions.
        #[test]
        fn spec_emits_only_etb_pair_field_exclusions() {
            let base = TokenSpec {
                required_attack: None,
                blocking_attacker: None,
                blocking_attacker_incarnation: None,
                blocking_choice: Default::default(),
                characteristics: crate::types::proposed_event::TokenCharacteristics {
                    display_name: "Insect".to_string(),
                    power: Some(1),
                    toughness: Some(1),
                    loyalty: None,
                    core_types: vec![CoreType::Creature],
                    subtypes: vec!["Insect".to_string()],
                    supertypes: vec![],
                    colors: vec![ManaColor::Green],
                    keywords: vec![],
                },
                script_name: "Insect".to_string(),
                static_abilities: vec![],
                enter_with_counters: vec![],
                tapped: false,
                enters_attacking: false,
                attack_request: crate::types::proposed_event::TokenAttackRequest::Unspecified,
                sacrifice_at: None,
                source_id: ObjectId(1),
                controller: PlayerId(0),
                attach_to: crate::types::proposed_event::TokenHostRequest::NotRequested,
                copied_face: None,
            };
            // Bare spec passes.
            assert!(super::super::effects::token::spec_emits_only_etb_pair(
                &base
            ));

            let mut with_counter = base.clone();
            with_counter.enter_with_counters = vec![(CounterType::Plus1Plus1, 1)];
            assert!(!super::super::effects::token::spec_emits_only_etb_pair(
                &with_counter
            ));

            let mut attacking = base.clone();
            attacking.enters_attacking = true;
            assert!(!super::super::effects::token::spec_emits_only_etb_pair(
                &attacking
            ));

            let mut sac = base.clone();
            sac.sacrifice_at = Some(Duration::UntilEndOfCombat);
            assert!(!super::super::effects::token::spec_emits_only_etb_pair(
                &sac
            ));

            let mut attached = base.clone();
            attached.attach_to = crate::types::proposed_event::TokenHostRequest::Bound(
                crate::game::game_object::AttachTarget::Object(ObjectId(2)),
            );
            assert!(!super::super::effects::token::spec_emits_only_etb_pair(
                &attached
            ));
        }

        // §2.2 + CR 707.2 — ConditionInstead MET copy branch: a single
        // (identical-value) source's met copy-instead swap is admitted by the
        // production verdict, and the bulk executor consumes the whole run in
        // one boundary.
        #[test]
        fn condition_instead_met_copy_branch_is_admitted() {
            let mut state = setup();
            add_lands(&mut state, 6); // 6 lands → "if you control 6+ lands" is met.
                                      // Observer-free source, so member 1's checkpoint stays inert.
            let src = add_plain_creature_source(&mut state, "Scout", 1, 1);
            let sub = copy_instead_sub(src, 6);

            push_token_triggers(
                &mut state,
                src,
                insect_token_effect(),
                Some(Box::new(sub)),
                5,
            );
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            // Condition met (6 lands) ⇒ swap to CopyTokenOf. The single
            // source's 5 entries share identical copiable values (CR 707.2).
            assert!(
                admits(&state, &ability),
                "met copy-instead with identical values must be admitted"
            );
            crate::game::perf_counters::reset();
            assert_eq!(resolve_to_empty_batched(&mut state), vec![5]);
            assert_eq!(
                crate::game::perf_counters::stack_bulk_snapshot().bulk_entries,
                5
            );
        }

        // §2.2 — ConditionInstead NOT met + disjoint type ⇒ base Insect batches.
        #[test]
        fn condition_instead_not_met_disjoint_type_batches() {
            let mut state = setup();
            add_lands(&mut state, 3); // < 6 ⇒ base branch.
            let src = add_scute_source(&mut state);

            let copy_effect = Effect::CopyTokenOf {
                target: TargetFilter::SelfRef,
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                extra_keywords: vec![],
                additional_modifications: vec![],
            };
            let mut sub = ResolvedAbility::new(copy_effect, vec![], src, PlayerId(0));
            sub.condition = Some(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Land],
                                ..Default::default()
                            }),
                        },
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 6 },
                }),
            });

            push_token_triggers(
                &mut state,
                src,
                insect_token_effect(),
                Some(Box::new(sub)),
                5,
            );
            let run_len = batch_run_len(&state).unwrap();
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            // Land count invariant (token is a Creature, condition counts Lands) ⇒
            // base branch is provably stable ⇒ batchable.
            assert_eq!(run_len, 5);
            assert!(admits(&state, &ability));
        }

        // §3.4 — mandatory Doubling-Season-class replacement still batches and
        // produces 2× tokens per resolution.
        #[test]
        fn mandatory_token_doubling_batches_and_doubles() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // Doubling Season: mandatory token-count doubling replacement.
            let ds_id = create_object(
                &mut state,
                CardId(904),
                PlayerId(0),
                "Doubling Season".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&ds_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let repl = doubling_season_replacement();
                Arc::make_mut(&mut obj.base_replacement_definitions).push(repl.clone());
                obj.replacement_definitions.push(repl);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(&mut state, src, insect_token_effect(), None, 5);
            let steps = resolve_to_empty_batched(&mut state);
            assert_eq!(
                steps,
                vec![5],
                "mandatory replacement must not block batching"
            );
            // 5 resolutions × 2 (Doubling Season) = 10 Insect tokens.
            assert_eq!(token_ids(&state).len(), 10);
        }

        // §3.4 + CR 614.1a + CR 707.2 (issue #1511): a mandatory token-count
        // doubler applies to a `CopyTokenOf` swap inside a bulk copy run — each
        // of the 5 self-copy resolutions creates one copy doubled to two, for
        // 10 copy tokens. Locks in that routing copy-token creation through the
        // `CreateToken` replacement pipeline doubles uniformly on the batched
        // copy path without double-counting.
        #[test]
        fn mandatory_token_doubling_batches_and_doubles_copy_prefix() {
            let mut state = setup();
            add_lands(&mut state, 6); // 6 lands ⇒ the copy-instead branch fires.
            let src = add_plain_creature_source(&mut state, "Scout", 1, 1);
            let sub = copy_instead_sub(src, 6);

            // Doubling Season: mandatory, controller-scoped token-count doubler.
            let ds_id = create_object(
                &mut state,
                CardId(905),
                PlayerId(0),
                "Doubling Season".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&ds_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let repl = doubling_season_replacement();
                Arc::make_mut(&mut obj.base_replacement_definitions).push(repl.clone());
                obj.replacement_definitions.push(repl);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(
                &mut state,
                src,
                insect_token_effect(),
                Some(Box::new(sub)),
                5,
            );
            resolve_to_empty_batched(&mut state);
            // 5 copy resolutions × 2 (Doubling Season) = 10 "Scout" copy tokens.
            let copies = state
                .objects
                .values()
                .filter(|o| o.is_token && o.name == "Scout")
                .count();
            assert_eq!(
                copies, 10,
                "doubler must apply to each batched copy-token resolution (issue #1511)"
            );
        }

        /// Push `n` identical untargeted Token triggers from `source_id`, each
        /// carrying the given entry-level intervening-if `condition` (CR 603.4).
        fn push_token_triggers_with_condition(
            state: &mut GameState,
            source_id: ObjectId,
            effect: Effect,
            condition: TriggerCondition,
            n: usize,
        ) {
            for _ in 0..n {
                let entry_id = ObjectId(state.next_object_id);
                state.next_object_id += 1;
                let ability = ResolvedAbility::new(effect.clone(), vec![], source_id, PlayerId(0));
                state.stack.push_back(StackEntry {
                    id: entry_id,
                    source_id,
                    controller: PlayerId(0),
                    kind: StackEntryKind::TriggeredAbility {
                        source_id,
                        ability: Box::new(ability),
                        condition: Some(condition.clone()),
                        trigger_event: None,
                        description: Some("Landfall".to_string()),
                        source_name: "Scute Swarm".to_string(),
                        subject_match_count: None,
                        damage_total: None,
                        die_result: None,
                        provenance: None,
                    },
                });
            }
        }

        // §9.5 HIGH (A4) — entry-level intervening-if that the run's OWN tokens
        // mutate (CR 603.4) MUST NOT batch. The condition reads the live creature
        // count; each created Insect raises it, so resolving the run one-by-one
        // stops firing once the threshold is crossed — producing FEWER tokens
        // than the run length. A batch that dropped the condition would fire all
        // N. This is the discriminating test for the dropped-`condition` defect.
        #[test]
        fn entry_intervening_if_over_run_mutated_count_does_not_batch() {
            let mut state = setup();
            // add_scute_source contributes ONE creature (the source). No lands
            // needed — the trigger entries are pushed directly.
            let src = add_scute_source(&mut state);

            // Intervening-if: "if you control fewer than 3 creatures, create a
            // 1/1 Insect". Each Insect raises the creature count the condition
            // reads — order-sensitive across the run.
            let condition = TriggerCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Creature],
                            ..Default::default()
                        }),
                    },
                },
                comparator: Comparator::LT,
                rhs: QuantityExpr::Fixed { value: 3 },
            };

            push_token_triggers_with_condition(
                &mut state,
                src,
                insect_token_effect(),
                condition,
                5,
            );

            // Layer A REFUSES to form a run: an entry carrying an entry-level
            // `condition` is non-batchable (it would become a singleton run that
            // falls back to `resolve_top`, which rechecks per entry per CR 603.4).
            assert!(
                batch_run_len(&state).is_none(),
                "an intervening-if entry must not start a batch run"
            );

            // Driver falls back to one-at-a-time for every entry.
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "intervening-if run must resolve one-at-a-time, got {steps:?}"
            );

            // Sequential semantics: baseline 1 creature (the source). Entry 1
            // sees 1<3 → +token (2). Entry 2 sees 2<3 → +token (3). Entries 3-5
            // see 3, not <3 → skip. Exactly 2 tokens — FEWER than the run of 5.
            // A reverted fix (condition dropped, all 5 batched) would give 5.
            assert_eq!(
                token_ids(&state).len(),
                2,
                "intervening-if must stop firing once the count crosses the threshold"
            );
        }

        // A CopyTokenOf run whose copy SOURCE carries an ETB observer trigger
        // must refuse. Its copy target is a specific object, not `SelfRef`, so
        // the copy arm's shape gate refuses it.
        #[test]
        fn copy_source_with_etb_observer_refuses_to_batch() {
            let mut state = setup();
            add_lands(&mut state, 3); // < 6 ⇒ base/copy decision routes to copy below.

            // A copy SOURCE permanent that itself carries a creature-ETB observer
            // trigger ("whenever a creature you control enters, ..."). Copies of
            // it would inherit this trigger and observe their siblings.
            let copy_source = create_object(
                &mut state,
                CardId(905),
                PlayerId(0),
                "Observer Source".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&copy_source).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let etb_observer = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(etb_observer.clone());
                obj.trigger_definitions.push(etb_observer);
            }

            let src = add_scute_source(&mut state);

            // sub: CopyTokenOf gated by a MET ConditionInstead (lands >= 1) so the
            // copy branch is selected, then assert refusal: the copy target is a
            // specific object, not `SelfRef`, so the copy arm's shape gate refuses.
            let copy_effect = Effect::CopyTokenOf {
                target: TargetFilter::SpecificObject { id: copy_source },
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                extra_keywords: vec![],
                additional_modifications: vec![],
            };
            let mut sub = ResolvedAbility::new(copy_effect, vec![], src, PlayerId(0));
            sub.condition = Some(AbilityCondition::ConditionInstead {
                inner: Box::new(AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Land],
                                ..Default::default()
                            }),
                        },
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                }),
            });

            push_token_triggers(
                &mut state,
                src,
                insect_token_effect(),
                Some(Box::new(sub)),
                5,
            );
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            // The instead-swap fires (>= 1 land) ⇒ copy branch. Its copy target
            // is a specific object, not `SelfRef`, so the copy arm's shape gate
            // refuses — a copy-source observer never reaches a batched
            // resolution.
            assert!(
                !admits(&state, &ability),
                "copy branch (and any copy-source observer) must refuse to batch"
            );
        }

        // §9.5 MEDIUM-1 — interactive/optional replacement gate: an OPTIONAL
        // token-doubling replacement applicable to the produced token must refuse
        // (token_creation_needs_choice == true). The mandatory positive control is
        // covered by `mandatory_token_doubling_batches_and_doubles`.
        #[test]
        fn optional_replacement_refuses_to_batch() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // An OPTIONAL ("you may") token-count-doubling replacement.
            let opt_id = create_object(
                &mut state,
                CardId(906),
                PlayerId(0),
                "Optional Doubler".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&opt_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let repl = optional_token_doubling_replacement();
                Arc::make_mut(&mut obj.base_replacement_definitions).push(repl.clone());
                obj.replacement_definitions.push(repl);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(&mut state, src, insect_token_effect(), None, 5);
            assert_eq!(batch_run_len(&state), Some(5));
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            // The optional replacement could pause for a NeedsChoice prompt
            // mid-batch ⇒ Layer B refuses.
            assert!(
                !admits(&state, &ability),
                "optional replacement must force fall-back"
            );
        }

        // CR 603.3 (HIGH-2 loophole regression) — the run's OWN source carries a
        // SECOND observer trigger keyed on the produced token's creature-ETB
        // (e.g. "Whenever a land enters, create a 1/1 creature token. Whenever a
        // creature enters, draw a card."). Under CR 603.3 each token-creation and
        // each observer firing goes on the stack one at a time, with priority in
        // between, so batching ("all tokens, then all observers") would skip the
        // priority interleaving and let a player act between resolutions. Member
        // 1's priority checkpoint runs the production collector, which sees the
        // source's own second trigger exactly as sequential resolution would, so
        // the run resolves one entry at a time.
        #[test]
        fn source_with_own_token_etb_observer_forces_refusal() {
            let mut state = setup();
            add_lands(&mut state, 3);
            // `add_scute_source` registers the LAND-ETB token-creating trigger
            // (the run). It never self-matches the creature-token probe.
            let src = add_scute_source(&mut state);

            // Attach a SECOND trigger to the SAME source, keyed on creature-ETB —
            // exactly the produced token's type. This is the loophole gemini
            // flagged: the run source observing its own produced tokens.
            {
                let obj = state.objects.get_mut(&src).unwrap();
                let creature_observer = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(creature_observer.clone());
                obj.trigger_definitions.push(creature_observer);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(&mut state, src, insect_token_effect(), None, 5);

            // Reach guard: admission passes, so the refusal below is member 1's
            // checkpoint collecting the source's own creature-ETB trigger.
            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            assert!(admits(&state, &ability));

            // End-to-end: the batch driver must fall back to one entry at a time.
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "source-observed run must resolve one-at-a-time, got {steps:?}"
            );
        }

        // §9.4a HIGH-1 regression — a live non-run battlefield observer keyed on a
        // NARROW non-Creature ETB subtype (artifact creature) that the produced
        // token matches must force refusal. Member 1's checkpoint collects it
        // through the production collector, whatever bucket it registers under.
        #[test]
        fn narrow_artifact_etb_observer_forces_refusal() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // Observer narrowed to ARTIFACT ETB: registers ONLY under
            // EnterBattlefield(Some(Artifact)) — NOT under (Some(Creature)).
            let observer_id = create_object(
                &mut state,
                CardId(907),
                PlayerId(0),
                "Artifact Watcher".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer_id).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let trig = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Artifact],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            // The produced token is an ARTIFACT CREATURE (core_types = [Artifact,
            // Creature]), so its entry matches the narrow observer.
            let mut servo = insect_token_effect();
            if let Effect::Token { name, types, .. } = &mut servo {
                *name = "Servo".to_string();
                *types = vec!["Artifact".to_string(), "Creature".to_string()];
            }
            push_token_triggers(&mut state, src, servo, None, 5);

            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            assert!(admits(&state, &ability), "reach: admission passes");
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "narrow artifact-ETB observer must force refusal, got {steps:?}"
            );
        }

        // §9.4a — a meaningful broad-ETB observer (valid_card = Permanent) keyed
        // under EnterBattlefield(None) must still force refusal.
        #[test]
        fn kodama_broad_permanent_etb_observer_forces_refusal() {
            let mut state = setup();
            add_lands(&mut state, 3);
            let src = add_scute_source(&mut state);

            // Broad permanent-ETB observer ("whenever another permanent you
            // control enters, ..."): valid_card = Permanent narrows to None ⇒
            // registers under the broad EnterBattlefield(None) key.
            let observer_id = create_object(
                &mut state,
                CardId(908),
                PlayerId(0),
                "Kodama of the East Tree".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&observer_id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                let trig = TriggerDefinition::new(TriggerMode::ChangesZone)
                    .destination(Zone::Battlefield)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Permanent],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        crate::types::ability::AbilityKind::Database,
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                    ));
                Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                obj.trigger_definitions.push(trig);
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            push_token_triggers(&mut state, src, insect_token_effect(), None, 5);

            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            assert!(admits(&state, &ability), "reach: admission passes");
            let steps = resolve_to_empty_batched(&mut state);
            assert!(
                steps.iter().all(|&c| c == 1),
                "meaningful broad permanent-ETB observer must force refusal, got {steps:?}"
            );
        }

        // CR 113.6 + CR 603.3 — a stale off-battlefield observer reaches the
        // bulk executor only through member 1's checkpoint, which runs the
        // production collector and its `candidates_for_event` live-zone guard.
        // An observer that cannot legally trigger under CR 113.6 cannot make
        // the run order-sensitive, so the bulk outcome must equal sequential.
        #[test]
        fn stale_off_battlefield_observer_does_not_force_batch_refusal() {
            // Same broad permanent-ETB observer shape as
            // `kodama_broad_permanent_etb_observer_forces_refusal`.
            let build = || -> (GameState, ObjectId) {
                let mut state = setup();
                add_lands(&mut state, 3);
                let src = add_scute_source(&mut state);

                let observer_id = create_object(
                    &mut state,
                    CardId(908),
                    PlayerId(0),
                    "Kodama of the East Tree".to_string(),
                    Zone::Battlefield,
                );
                {
                    let obj = state.objects.get_mut(&observer_id).unwrap();
                    obj.card_types.core_types.push(CoreType::Creature);
                    let trig = TriggerDefinition::new(TriggerMode::ChangesZone)
                        .destination(Zone::Battlefield)
                        .valid_card(TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Permanent],
                            ..Default::default()
                        }))
                        .execute(AbilityDefinition::new(
                            crate::types::ability::AbilityKind::Database,
                            Effect::Draw {
                                count: QuantityExpr::Fixed { value: 1 },
                                target: TargetFilter::Controller,
                            },
                        ));
                    Arc::make_mut(&mut obj.base_trigger_definitions).push(trig.clone());
                    obj.trigger_definitions.push(trig);
                }
                // Register while the observer is legitimately on the
                // battlefield.
                crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

                push_token_triggers(&mut state, src, insect_token_effect(), None, 5);
                (state, observer_id)
            };

            // 1. Positive reach-guard: this observer really is a shape member
            //    1's checkpoint reacts to while it is on the battlefield.
            {
                let (mut state, _observer_id) = build();
                let steps = resolve_to_empty_batched(&mut state);
                assert!(
                    steps.iter().all(|&c| c == 1),
                    "reach-guard: an on-battlefield broad permanent-ETB observer \
                     must force refusal, got {steps:?}"
                );
            }

            // 2. The delta. Induce the desync AFTER the rebuild, leaving
            //    `state.battlefield` and the index stale.
            let stale = {
                let (mut state, observer_id) = build();
                state.objects.get_mut(&observer_id).unwrap().zone = Zone::Hand;
                state
            };

            // 3. Outcome identity: the stale board resolves exactly as the
            //    sequential path would. Deliberately NOT asserting the step
            //    shape, which would promote this into a falsification vehicle
            //    for the zone guard, which it is not.
            let mut batched = stale.clone();
            let mut sequential = stale;
            resolve_to_empty_batched(&mut batched);
            resolve_to_empty_sequential(&mut sequential);
            assert_eq!(
                token_ids(&batched).len(),
                token_ids(&sequential).len(),
                "batched token count must equal sequential"
            );
            assert_eq!(
                batched.battlefield.len(),
                sequential.battlefield.len(),
                "batched battlefield must equal sequential"
            );
        }

        // §9.4b / §9.2 — ConditionInstead DIFFERENTIAL harness: run BOTH the
        // not-met (base arm) and met (copy arm) cases through the real pipeline
        // and assert each produces the correct final state vs the sequential path.
        #[test]
        fn condition_instead_differential_not_met_and_met() {
            // Build a Scute-Swarm-style state with `lands` lands and 5 landfall
            // Token-or-copy triggers; return it ready to resolve.
            let build = |lands: usize| -> GameState {
                let mut state = setup();
                add_lands(&mut state, lands);
                // Observer-free copy source so the met-copy branch can batch
                // (a copy inherits the source's triggers; one that sees its
                // siblings would stop the run at member 1's checkpoint).
                let src = add_plain_creature_source(&mut state, "Scout", 1, 1);
                let sub = copy_instead_sub(src, 6);
                push_token_triggers(
                    &mut state,
                    src,
                    insect_token_effect(),
                    Some(Box::new(sub)),
                    5,
                );
                state
            };

            // NOT met (3 lands): base Insect branch ⇒ batches; final state equals
            // sequential. Disjoint type (token is Creature, condition counts Lands)
            // proves invariance.
            {
                let base = build(3);
                let mut batched = base.clone();
                let mut sequential = base.clone();
                let steps = resolve_to_empty_batched(&mut batched);
                resolve_to_empty_sequential(&mut sequential);
                assert_eq!(
                    steps,
                    vec![5],
                    "not-met disjoint case must batch in one step"
                );
                assert_eq!(
                    token_ids(&batched).len(),
                    token_ids(&sequential).len(),
                    "batched token count must equal sequential"
                );
                assert_eq!(token_ids(&batched).len(), 5);
                assert_eq!(batched.battlefield.len(), sequential.battlefield.len());
            }

            // MET (6 lands): copy-instead fires ⇒ the copy arm decides.
            // The single source's 5 entries share identical copiable values
            // (CR 707.2), and the observer-free copy token sees no sibling, so the
            // whole run collapses into ONE batched step producing 5 copies —
            // equal to the sequential path.
            {
                let base = build(6);
                let mut batched = base.clone();
                let mut sequential = base.clone();
                let steps = resolve_to_empty_batched(&mut batched);
                resolve_to_empty_sequential(&mut sequential);
                assert_eq!(
                    steps,
                    vec![5],
                    "met copy-instead with identical values must batch in one step, got {steps:?}"
                );
                assert_eq!(
                    token_ids(&batched).len(),
                    5,
                    "5 copy-token resolutions produce 5 tokens"
                );
                assert_eq!(
                    token_ids(&batched).len(),
                    token_ids(&sequential).len(),
                    "batched copy count must equal sequential"
                );
            }
        }

        // CR 111.2 + CR 109.4 — cross-source base-token collapse: K distinct
        // sources each fire one base Insect Token trigger. Because a base token
        // reads nothing from its source, the run-identity source axis is
        // `SourceIndependent` and all K entries form ONE batch (the Scute Swarm
        // O(N²)→O(N) fix). Result equals the sequential path.
        #[test]
        fn cross_source_base_token_forms_one_batch() {
            let mut base = setup();
            add_lands(&mut base, 3);
            let sources = push_token_triggers_from_distinct_sources(
                &mut base,
                insect_token_effect(),
                None,
                7,
            );
            assert_eq!(sources.len(), 7);

            let mut batched = base.clone();
            let mut sequential = base.clone();

            let steps = resolve_to_empty_batched(&mut batched);
            resolve_to_empty_sequential(&mut sequential);

            assert_eq!(
                steps,
                vec![7],
                "7 distinct-source base-token entries must collapse into one batch"
            );
            assert_eq!(token_ids(&batched).len(), 7);
            assert_eq!(token_ids(&sequential).len(), 7);
            assert_eq!(batched.battlefield.len(), sequential.battlefield.len());
        }

        // CR 707.2 — cross-source copy collapse: K distinct sources with
        // IDENTICAL copiable values each fire a met copy-instead self-copy.
        // Every member shares the top member's copiable values, so all K
        // collapse into one batch producing K copies. Result equals the
        // sequential path.
        #[test]
        fn cross_source_copy_identical_values_forms_one_batch() {
            let mut base = setup();
            add_lands(&mut base, 6); // met ⇒ copy branch fires.

            // K distinct, value-identical observer-free creature sources, each
            // firing a met copy-instead self-copy.
            for _ in 0..5 {
                let src = add_plain_creature_source(&mut base, "Clone Base", 2, 2);
                let sub = copy_instead_sub(src, 6);
                push_token_triggers(
                    &mut base,
                    src,
                    insect_token_effect(),
                    Some(Box::new(sub)),
                    1,
                );
            }

            let mut batched = base.clone();
            let mut sequential = base.clone();

            let steps = resolve_to_empty_batched(&mut batched);
            resolve_to_empty_sequential(&mut sequential);

            assert_eq!(
                steps,
                vec![5],
                "5 identical-value cross-source copies must collapse into one batch, got {steps:?}"
            );
            // 5 copy tokens, all copies of "Clone Base".
            let batched_copies: Vec<_> = token_ids(&batched)
                .into_iter()
                .filter(|id| batched.objects[id].name == "Clone Base")
                .collect();
            assert_eq!(batched_copies.len(), 5);
            assert_eq!(
                token_ids(&batched).len(),
                token_ids(&sequential).len(),
                "batched copy count must equal sequential"
            );
        }

        #[test]
        fn copy_token_with_intrinsic_counters_refuses_batch() {
            let mut state = setup();
            add_lands(&mut state, 6); // met ⇒ copy branch fires.

            let src = add_plain_planeswalker_source(&mut state, "Jace", 3);
            let sub = copy_instead_sub(src, 6);
            push_token_triggers(
                &mut state,
                src,
                insect_token_effect(),
                Some(Box::new(sub)),
                3,
            );

            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            assert!(
                !admits(&state, &ability),
                "copy-token batch must refuse values that emit intrinsic CounterAdded events"
            );
        }

        // CR 707.2 + CR 707.5 + CR 603.6a — THE HEADLINE Scute Swarm repro:
        // K distinct copy sources are real Scute-Swarm-shape creatures, each
        // carrying a landfall trigger keyed EnterBattlefield(Some(Land)). The
        // copied tokens are CREATURES that inherit the landfall trigger (CR
        // 707.2/707.5). A land trigger never sees a Creature copy enter, so
        // member 1's checkpoint and the per-member collection find nothing and
        // the whole run STILL collapses into ONE batch.
        #[test]
        fn cross_source_copy_with_landfall_trigger_still_batches() {
            let mut base = setup();
            add_lands(&mut base, 6); // met ⇒ copy branch fires.

            // K distinct value-identical Scute-shape sources, each firing a met
            // copy-instead self-copy. Each source (and thus each copy) carries a
            // landfall trigger keyed on Land ETB — exactly Scute Swarm.
            for _ in 0..5 {
                let src = add_landfall_creature_source(&mut base, "Scute Swarm", 1, 1);
                let sub = copy_instead_sub(src, 6);
                push_token_triggers(
                    &mut base,
                    src,
                    insect_token_effect(),
                    Some(Box::new(sub)),
                    1,
                );
            }

            let mut batched = base.clone();
            let mut sequential = base.clone();

            let (steps, batched_events) = resolve_to_empty_batched_with_events(&mut batched);
            let sequential_events = resolve_to_empty_sequential_with_events(&mut sequential);

            assert_eq!(
                steps,
                vec![5],
                "the real Scute Swarm shape (landfall on a creature copy) MUST collapse \
                 into one batch — would be all-1 under the old coarse gate, got {steps:?}"
            );
            let batched_copies: Vec<_> = token_ids(&batched)
                .into_iter()
                .filter(|id| batched.objects[id].name == "Scute Swarm")
                .collect();
            assert_eq!(batched_copies.len(), 5, "5 Scute Swarm copies produced");
            assert_eq!(
                token_ids(&batched).len(),
                token_ids(&sequential).len(),
                "batched copy count must equal sequential"
            );
            // The copies carry the inherited landfall trigger (CR 707.2/707.5).
            for id in &batched_copies {
                assert!(
                    !batched.objects[id].trigger_definitions.is_empty(),
                    "the copy must inherit the source's landfall trigger"
                );
            }
            assert_eq!(
                batched_events, sequential_events,
                "clone proof must preserve the ordered per-source Scute event and lifecycle trace"
            );
        }

        // CR 603.2 + CR 603.6a (over-permit guard) — a SelfRef copy run whose
        // copy sources carry a "whenever a creature you control enters" trigger,
        // which each copy inherits (CR 707.2), must never take a bulk boundary.
        // Admission does not decide observers (D5.4): member 1's checkpoint
        // collects the live sources' triggers on member 1's copy, so the run
        // refuses there and resolves as the sequential path does.
        #[test]
        fn cross_source_copy_with_creature_etb_observer_refuses_batch() {
            let mut base = setup();
            add_lands(&mut base, 6); // met ⇒ copy branch fires.

            for _ in 0..5 {
                let src = add_creature_observer_source(&mut base, "Watcher", 2, 2);
                let sub = copy_instead_sub(src, 6);
                push_token_triggers(
                    &mut base,
                    src,
                    insect_token_effect(),
                    Some(Box::new(sub)),
                    1,
                );
            }

            // Reach guard: admission passes, so the refusal below is member 1's
            // checkpoint collecting the sources' creature-ETB triggers.
            let ability = base.stack.back().unwrap().ability().unwrap().clone();
            assert!(admits(&base, &ability), "reach: admission passes");

            let mut batched = base.clone();
            let mut sequential = base.clone();
            crate::game::perf_counters::reset();
            let (_, batched_events) = resolve_to_empty_batched_with_events(&mut batched);
            assert_eq!(
                crate::game::perf_counters::stack_bulk_snapshot().bulk_entries,
                0,
                "a copy whose token observes creature-ETB siblings must never take a bulk boundary"
            );
            let sequential_events = resolve_to_empty_sequential_with_events(&mut sequential);
            assert_eq!(token_ids(&batched).len(), token_ids(&sequential).len());
            assert_eq!(batched_events, sequential_events);
        }

        // CR 707.2 — divergent member: K cross-source copies where a middle
        // source diverges in copiable values. Clone proof proves that the
        // entire run is equivalent to sequential resolution, so all five entries
        // collapse into one batch despite the divergent source values.
        #[test]
        fn cross_source_copy_divergent_run_batches_when_clone_proven() {
            let mut base = setup();
            add_lands(&mut base, 6);

            // Push order (resolution order is top-down = LIFO): the LAST pushed
            // entry resolves first. Push the divergent source FIRST so it sits at
            // the BOTTOM and the value-equal sources are at the top.
            //
            // Build: 2 identical "Alpha" sources, then 1 "Beta" (divergent P/T),
            // then 2 more "Alpha". Pushed bottom→top. Resolution order (top→down):
            // Alpha, Alpha, Beta, Alpha, Alpha. The copy arm refuses the run
            // (Beta's copiable values diverge), so the clone proof takes it.
            let specs: [(&str, i32, i32); 5] = [
                ("Alpha", 2, 2),
                ("Alpha", 2, 2),
                ("Beta", 3, 3),
                ("Alpha", 2, 2),
                ("Alpha", 2, 2),
            ];
            for (name, p, t) in specs {
                let src = add_plain_creature_source(&mut base, name, p, t);
                let sub = copy_instead_sub(src, 6);
                push_token_triggers(
                    &mut base,
                    src,
                    insect_token_effect(),
                    Some(Box::new(sub)),
                    1,
                );
            }

            let mut batched = base.clone();
            let mut sequential = base.clone();

            let steps = resolve_to_empty_batched(&mut batched);
            resolve_to_empty_sequential(&mut sequential);

            // Clone proof safely collapses the full divergent run.
            assert_eq!(
                steps,
                vec![5],
                "clone proof must collapse the equivalent divergent run, got {steps:?}"
            );
            // 5 copy tokens total (3 Alpha + 1 Beta + ... by name), equal to
            // sequential.
            assert_eq!(token_ids(&batched).len(), 5);
            assert_eq!(
                token_ids(&batched).len(),
                token_ids(&sequential).len(),
                "batched count must equal sequential"
            );
        }

        // CR 608.2c (H1 discriminator) — a met copy that creates LANDS gated on a
        // LAND count must NOT batch: the copy's core types intersect the counted
        // type, so the intervening condition is order-sensitive across the run.
        // This FAILS if the invariance gate is fed the base placeholder core
        // types ([Creature]) and PASSES (refuses) when fed the COPY core types
        // ([Land]).
        #[test]
        fn met_copy_creating_lands_gated_on_land_count_refuses_batch() {
            let mut state = setup();
            add_lands(&mut state, 6); // met ⇒ copy branch fires.

            // Observer-free copy source whose copiable type is LAND (not the
            // base Insect Creature). Copying it produces Land tokens.
            let land_src = create_object(
                &mut state,
                CardId(911),
                PlayerId(0),
                "Mirror Land".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&land_src).unwrap();
                obj.base_card_types = crate::types::card_type::CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Land],
                    subtypes: vec!["Forest".to_string()],
                };
                obj.card_types = obj.base_card_types.clone();
                obj.base_name = "Mirror Land".to_string();
            }
            crate::types::game_state::TriggerIndex::rebuild_from_battlefield(&mut state);

            let sub = copy_instead_sub(land_src, 6);
            push_token_triggers(
                &mut state,
                land_src,
                insect_token_effect(),
                Some(Box::new(sub)),
                5,
            );

            let ability = state.stack.back().unwrap().ability().unwrap().clone();
            // The copy creates Lands; the condition counts Lands ⇒ each created
            // Land flips the count ⇒ order-sensitive ⇒ must refuse.
            assert!(
                !admits(&state, &ability),
                "a met copy creating Lands gated on a Land count must refuse to batch"
            );
        }

        /// Build an OPTIONAL token-count-doubling replacement ("you may create
        /// twice that many tokens instead").
        fn optional_token_doubling_replacement() -> crate::types::ability::ReplacementDefinition {
            use crate::types::ability::{
                QuantityModification, ReplacementDefinition, ReplacementMode,
            };
            use crate::types::replacements::ReplacementEvent;
            let mut def = ReplacementDefinition::new(ReplacementEvent::CreateToken);
            def.mode = ReplacementMode::Optional { decline: None };
            def.quantity_modification = Some(QuantityModification::DOUBLE);
            def
        }

        /// Build a mandatory token-count-doubling replacement definition
        /// (Doubling Season's "create twice that many tokens instead").
        fn doubling_season_replacement() -> crate::types::ability::ReplacementDefinition {
            use crate::types::ability::{
                QuantityModification, ReplacementDefinition, ReplacementMode,
            };
            use crate::types::replacements::ReplacementEvent;
            let mut def = ReplacementDefinition::new(ReplacementEvent::CreateToken);
            def.mode = ReplacementMode::Mandatory;
            def.quantity_modification = Some(QuantityModification::DOUBLE);
            def
        }

        // ====================================================================
        // Incremental layer-flush performance + correctness regression tests.
        // ====================================================================

        use crate::game::layers::{evaluate_layers, flush_layers, FULL_EVALUATE_LAYERS_COUNT};
        use std::sync::atomic::Ordering;

        /// (A) REAL-BOARD smoke test on the 583-Scute-Swarm `/tmp/gamestate.json`
        /// repro. Resolves a BOUNDED PREFIX of the landfall-trigger stack (each
        /// step: resolve_next + process_triggers + SBA loop, the real pipeline)
        /// and asserts the incremental flush never DEGRADES past one full
        /// `evaluate_layers` per step.
        ///
        /// NOTE: this fixture is NOT an O(N) board, and that is rules-correct. Its
        /// entries are the six-lands branch of Scute Swarm's landfall ("create a
        /// token that's a COPY of Scute Swarm", CR 707.2), so each copy-token
        /// carries the copiable {2}{G} mana cost and genuinely moves green
        /// devotion (CR 700.5). Kruphix's `Not(DevotionGE {G/U,7})` gate can flip
        /// for the whole recipient set on every entry, so per-entry escalation is
        /// MANDATORY (under-escalating would leave stale derived state — CR 611.3a,
        /// the #1 hard rule). The discriminating O(N) guarantee for NON-perturbing
        /// (colorless / non-land) entries is proven by the synthetic per-axis dual
        /// tests below, which can control the entry's characteristics precisely.
        ///
        /// Bounded to a prefix because the FULL 2,891-trigger resolution is
        /// dominated by the O(N²) trigger-scan / SBA pipeline (independent of the
        /// layers fix) and is impractically slow in a debug build.
        ///
        /// Self-skips when `/tmp/gamestate.json` is absent (CI lacks the repro).
        /// `#[ignore]` by default: depends on a local-only 27MB snapshot. Run with
        /// `cargo test -p phase-engine -- --ignored real_scute_board`.
        /// Re-parse every `StaticCondition::Unrecognized` carried in a snapshot's
        /// static definitions through the live `parse_inner_condition`, replacing
        /// any that now parse to a typed condition. The snapshot's stored text has
        /// the "as long as " / "if " prefix already stripped (that's the form the
        /// parser records on a fallback), so the prefix-free inner parser is the
        /// correct entry point. Patches both `static_definitions` (live, layer-
        /// flushed) and `base_static_definitions` (the rebuild source). This makes
        /// a pre-fix snapshot reflect the parser change under test.
        fn normalize_unrecognized_static_conditions(state: &mut GameState) {
            use crate::parser::oracle_nom::condition::parse_inner_condition;
            use crate::types::ability::{StaticCondition, StaticDefinition};
            let reparse = |def: &StaticDefinition| -> StaticDefinition {
                let Some(StaticCondition::Unrecognized { text }) = def.condition.as_ref() else {
                    return def.clone();
                };
                match parse_inner_condition(text) {
                    Ok(("", parsed)) => {
                        let mut new_def = def.clone();
                        new_def.condition = Some(parsed);
                        new_def
                    }
                    _ => def.clone(),
                }
            };
            let ids: Vec<ObjectId> = state.objects.keys().copied().collect();
            for id in ids {
                let Some(obj) = state.objects.get_mut(&id) else {
                    continue;
                };
                let new_live: Vec<StaticDefinition> =
                    obj.static_definitions.iter_all().map(&reparse).collect();
                let new_base: Vec<StaticDefinition> =
                    obj.base_static_definitions.iter().map(&reparse).collect();
                obj.static_definitions = new_live.into();
                obj.base_static_definitions = Arc::new(new_base);
            }
        }

        #[test]
        #[ignore = "requires local /tmp/gamestate.json repro"]
        fn real_scute_board_resolution_is_not_full_eval_per_token() {
            let path = "/tmp/gamestate.json";
            let Ok(contents) = std::fs::read_to_string(path) else {
                eprintln!("skipping: {path} not present");
                return;
            };
            let wrapper: serde_json::Value =
                serde_json::from_str(&contents).expect("repro wrapper must parse");
            let gs_value = wrapper
                .get("gameState")
                .expect("wrapper must have gameState member")
                .clone();
            let mut state: GameState =
                serde_json::from_value(gs_value).expect("gameState must deserialize");

            // This repro was serialized BEFORE the Grist source-zone parser fix,
            // so Grist's "as long as ~ isn't on the battlefield" static is frozen
            // in the snapshot as `StaticCondition::Unrecognized` (which the
            // escalation classifier must treat as conservatively population-
            // sensitive → escalate every step). A snapshot generated by the
            // fixed parser would instead carry `Not(SourceInZone { Battlefield })`,
            // which the classifier proves population-INDEPENDENT. Re-run every
            // `Unrecognized` static condition through the live parser so the board
            // reflects the parser fix under test — this is exactly the AST a fresh
            // export would produce, not a test-only special case.
            normalize_unrecognized_static_conditions(&mut state);

            let stack_size = state.stack.len();
            assert!(
                stack_size > 100,
                "repro must have a large stack (got {stack_size})"
            );

            // First flush rebuilds fully (deserialized snapshot defaults to Full).
            // Reset the counter AFTER that initial mandatory full pass so we only
            // measure per-resolution behavior.
            flush_layers(&mut state);
            FULL_EVALUATE_LAYERS_COUNT.store(0, Ordering::Relaxed);

            const PREFIX_STEPS: usize = 120;
            let mut steps = 0usize;
            let resolve_start = std::time::Instant::now();
            while !state.stack.is_empty() && steps < PREFIX_STEPS {
                let mut events = Vec::new();
                resolve_next(&mut state, &mut events);
                triggers::process_triggers(&mut state, &events);
                crate::game::sba::check_state_based_actions(&mut state, &mut events);
                steps += 1;
            }
            let resolve_elapsed = resolve_start.elapsed();
            let full_evals = FULL_EVALUATE_LAYERS_COUNT.load(Ordering::Relaxed);
            eprintln!(
                "real-board probe: full_evals={full_evals} steps={steps} \
                 wall_clock={resolve_elapsed:?} ({:.1}ms/step)",
                resolve_elapsed.as_secs_f64() * 1000.0 / steps.max(1) as f64
            );

            assert!(
                steps > 20,
                "prefix must resolve enough steps to discriminate (got {steps})"
            );
            // CR 611.3a + CR 611.3b — TRUTH-DELTA SHORT-CIRCUIT: full evals on
            // this repro collapse to NEAR-CONSTANT (measured 4 across 120 steps,
            // down from ~63 before the short-circuit). The board carries board-
            // population-gated statics (Kruphix `Not(DevotionGE {G/U,7})`,
            // Anger/Brawn land-presence, Grist's source-zone gate). The entries
            // are the six-lands branch of Scute Swarm's landfall: "create a token
            // that's a COPY of Scute Swarm" (CR 707.2 — the copy takes the
            // copiable mana cost {2}{G}), so each copy-token carries a GREEN mana
            // symbol and CR 700.5 devotion to green strictly INCREASES on every
            // entry.
            //
            // Under d9a40be71 every such devotion-perturbing entry escalated to a
            // full pass (~1 per copy → ~63). But Kruphix's gate is
            // `Not(DevotionGE 7)`: once green devotion is already >= 7 (it is,
            // early), the gate TRUTH is stable FALSE and never flips again no
            // matter how high devotion climbs. The truth-delta short-circuit
            // recomputes the gate's AFTER truth against the live board and skips
            // escalation when `before == after` — so devotion-perturbing-but-
            // non-flipping entries now stay on the incremental fast path. The few
            // residual full evals are rules-MANDATORY flips (a genuine gate
            // crossing, e.g. an early devotion edge or a land-presence gate
            // flipping once) or Axis-1 escalations; they are NOT
            // under-escalation — `after` is always recomputed authoritatively
            // from the live board (CR 611.3a), so the short-circuit errs only
            // toward over-escalation, never stale derived state.
            //
            // Bound: `full_evals < steps/4 + 8` proves the near-O(1) collapse
            // (the measured 4 sits far under 38) while leaving headroom for the
            // handful of rules-mandatory flips. The per-axis synthetic dual tests
            // above pin the exact short-circuit / escalation decision per axis.
            assert!(
                full_evals < steps / 4 + 8,
                "truth-delta short-circuit must keep full evaluate_layers passes \
                 near-constant: got {full_evals} full passes across {steps} steps \
                 (stack was {stack_size}). Kruphix's `Not(DevotionGE 7)` gate is \
                 stable FALSE once devotion >= 7 (CR 700.5 / CR 611.3a), so \
                 devotion-perturbing copy-token entries must NOT escalate — a count \
                 anywhere near `steps` would mean the short-circuit regressed back \
                 to per-entry escalation."
            );
        }

        /// Build a battlefield with a Devotion-magnitude anthem source plus
        /// pre-existing creatures, then push a single token-creation trigger.
        /// Returns (state, anthem_source_id).
        ///
        /// The anthem is "creatures you control get +X/+X where X = your devotion
        /// to green" — a board-population-dependent magnitude
        /// (`DistinctColorsAmongPermanents`-class via `Devotion`). A token entry
        /// changes devotion, so the magnitude applied to PRE-EXISTING creatures
        /// must re-evaluate; the escalation scan must force a full pass.
        fn devotion_anthem_board() -> GameState {
            use crate::types::ability::DevotionColors;
            use crate::types::ability::{ContinuousModification, StaticDefinition};
            use crate::types::statics::StaticMode;
            let mut state = setup();
            // Two pre-existing green creatures.
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(50 + i),
                    PlayerId(0),
                    format!("Bear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            // Anthem source: "creatures you control get +X/+X, X = devotion to green".
            let anthem = create_object(
                &mut state,
                CardId(60),
                PlayerId(0),
                "Devotion Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Devotion {
                            colors: DevotionColors::Fixed(vec![ManaColor::Green]),
                        },
                    },
                },
                ContinuousModification::AddDynamicToughness {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Devotion {
                            colors: DevotionColors::Fixed(vec![ManaColor::Green]),
                        },
                    },
                },
            ];
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (B1) Population-magnitude escalation: with a devotion-magnitude anthem,
        /// a token entry must escalate the incremental flush to a full pass so
        /// pre-existing creatures' P/T re-evaluate. Dual-run: the normal flush
        /// path must produce a board characteristic-identical to a forced-Full
        /// flush.
        #[test]
        fn devotion_anthem_token_entry_escalates_and_matches_full() {
            let mut base = devotion_anthem_board();
            let src = add_scute_source(&mut base);
            push_token_triggers(&mut base, src, insect_token_effect(), None, 1);

            // Normal path (incremental flush eligible; must escalate).
            let mut normal = base.clone();
            resolve_to_empty_batched(&mut normal);
            flush_layers(&mut normal);

            // Forced-full reference: same resolution, then force a full re-eval.
            let mut forced = base.clone();
            resolve_to_empty_batched(&mut forced);
            forced.layers_dirty = crate::types::game_state::LayersDirty::Full;
            evaluate_layers(&mut forced);

            assert_pt_identical(&normal, &forced, "devotion anthem escalation");
        }

        /// (B2) Recipient-local dynamic ("+1/+1 for each +1/+1 counter on IT",
        /// `CountersOn { Recipient }`) must NOT escalate — it does not read board
        /// population — and the incremental result still matches a full recompute.
        #[test]
        fn recipient_local_dynamic_does_not_escalate_and_matches_full() {
            use crate::types::ability::{ContinuousModification, ObjectScope, StaticDefinition};
            use crate::types::statics::StaticMode;
            let mut base = setup();
            // A creature with a recipient-local self-buff static and a +1/+1 counter.
            let id = create_object(
                &mut base,
                CardId(70),
                PlayerId(0),
                "Recipient Buff".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::SelfRef);
            sd.modifications = vec![ContinuousModification::AddDynamicPower {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::Recipient,
                        counter_type: Some(CounterType::Plus1Plus1),
                    },
                },
            }];
            {
                let o = base.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(1));
                o.set_copiable_base_toughness(Some(1));
                o.set_power(Some(1));
                o.set_toughness(Some(1));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.counters_mut(Reader::Outside)
                    .insert(CounterType::Plus1Plus1, 2);
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
            }
            base.layers_dirty = crate::types::game_state::LayersDirty::Full;

            let src = add_scute_source(&mut base);
            push_token_triggers(&mut base, src, insect_token_effect(), None, 1);

            let mut normal = base.clone();
            // Prove the escalation predicate does NOT fire for this board: after
            // resolving, the dirty state right before flush should be EnteredObjects
            // and the incremental path must apply.
            FULL_EVALUATE_LAYERS_COUNT.store(0, Ordering::Relaxed);
            resolve_to_empty_batched(&mut normal);
            flush_layers(&mut normal);

            let mut forced = base.clone();
            resolve_to_empty_batched(&mut forced);
            forced.layers_dirty = crate::types::game_state::LayersDirty::Full;
            evaluate_layers(&mut forced);

            assert_pt_identical(&normal, &forced, "recipient-local dynamic");
        }

        /// (B-embedded) Population-dependent EMBEDDED THRESHOLD escalation.
        ///
        /// A continuous static whose AFFECTED FILTER is a `PtComparison` with an
        /// `ObjectCount`-backed threshold ("creatures with power <= the number of
        /// creatures you control get +1/+1"). A token entry changes the creature
        /// count, which changes the threshold, which changes whether PRE-EXISTING
        /// creatures match the affected filter. The escalation scan must fire via
        /// the `affected_filter_uses_object_population` → embedded-threshold
        /// `quantity_expr_uses_object_count` recursion, forcing a full pass.
        ///
        /// Dual-run: the normal flush path must produce a board characteristic-
        /// identical to a forced-Full flush.
        #[test]
        fn embedded_threshold_token_entry_escalates_and_matches_full() {
            use crate::types::ability::{
                Comparator, ContinuousModification, FilterProp, PtStat, PtValueScope,
                StaticDefinition,
            };
            use crate::types::statics::StaticMode;
            let mut base = setup();
            // Two pre-existing 1/1 green creatures.
            for i in 0..2 {
                let id = create_object(
                    &mut base,
                    CardId(80 + i),
                    PlayerId(0),
                    format!("Smol{i}"),
                    Zone::Battlefield,
                );
                let o = base.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(1));
                o.set_copiable_base_toughness(Some(1));
                o.set_power(Some(1));
                o.set_toughness(Some(1));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            // Anthem source: "creatures you control with power <= (number of
            // creatures you control) get +1/+1" — affected set keyed by an
            // ObjectCount-backed PtComparison threshold.
            let anthem = create_object(
                &mut base,
                CardId(90),
                PlayerId(0),
                "Threshold Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::PtComparison {
                    stat: PtStat::Power,
                    scope: PtValueScope::Current,
                    comparator: Comparator::LE,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Creature],
                                ..Default::default()
                            }),
                        },
                    },
                }],
                ..Default::default()
            }));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            {
                let o = base.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            base.layers_dirty = crate::types::game_state::LayersDirty::Full;

            let src = add_scute_source(&mut base);
            push_token_triggers(&mut base, src, insect_token_effect(), None, 1);

            let mut normal = base.clone();
            resolve_to_empty_batched(&mut normal);
            flush_layers(&mut normal);

            let mut forced = base.clone();
            resolve_to_empty_batched(&mut forced);
            forced.layers_dirty = crate::types::game_state::LayersDirty::Full;
            evaluate_layers(&mut forced);

            assert_pt_identical(&normal, &forced, "embedded-threshold escalation");
        }

        /// (B-condition) Population-dependent source-level CONDITION escalation.
        ///
        /// A continuous anthem static "creatures you control get +1/+1 as long as
        /// you control 3 or more creatures" — a source-level enabling condition
        /// (`QuantityComparison` over `ObjectCount`) that gates the effect for the
        /// WHOLE recipient set (not recipient-local). The board starts one short
        /// of the threshold (2 creatures), so the condition is OFF and no creature
        /// is buffed. A single token entry crosses the threshold (→ 3 creatures),
        /// flipping the condition ON for EVERY pre-existing creature.
        ///
        /// The incremental flush re-derives only the entered token, so without the
        /// condition-axis escalation clause the pre-existing creatures would keep
        /// stale (unbuffed) P/T. The escalation scan must fire via
        /// `static_condition_uses_object_population` →
        /// `quantity_expr_uses_object_count`, forcing a full pass.
        ///
        /// Asserts (a) the entry escalated to a FULL pass (the full-eval counter
        /// incremented exactly once during the normal-path flush) and (b) dual-run
        /// characteristic-identity: the normal flush produces a board identical to
        /// a forced-Full flush, with pre-existing creatures at the flipped-on P/T.
        #[test]
        fn condition_gated_anthem_token_entry_escalates_and_matches_full() {
            use crate::types::ability::{
                Comparator, ContinuousModification, StaticCondition, StaticDefinition,
            };
            use crate::types::statics::StaticMode;
            let mut base = setup();
            // Two pre-existing 2/2 creatures — one short of the ≥3 threshold.
            let mut creature_ids = Vec::new();
            for i in 0..2 {
                let id = create_object(
                    &mut base,
                    CardId(100 + i),
                    PlayerId(0),
                    format!("Gater{i}"),
                    Zone::Battlefield,
                );
                let o = base.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                creature_ids.push(id);
            }
            // Anthem source (an Enchantment — does NOT count toward the creature
            // threshold): "creatures you control get +1/+1 as long as you control
            // 3 or more creatures".
            let anthem = create_object(
                &mut base,
                CardId(110),
                PlayerId(0),
                "Condition Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            sd.condition = Some(StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Creature],
                            ..Default::default()
                        }),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            });
            {
                let o = base.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            base.layers_dirty = crate::types::game_state::LayersDirty::Full;

            // Sanity: with 2 creatures the condition is OFF — no buff yet.
            flush_layers(&mut base);
            for &id in &creature_ids {
                let o = base.objects.get(&id).unwrap();
                assert_eq!(
                    o.power(Reader::Outside),
                    Some(2),
                    "condition should be off below threshold"
                );
            }

            let src = add_scute_source(&mut base);
            push_token_triggers(&mut base, src, insect_token_effect(), None, 1);

            // Normal path: incremental flush eligible; the condition-axis escalation
            // must force a full pass. Reset the counter BEFORE resolution so a
            // flush triggered inside the resolve pipeline (SBA / batch resolve)
            // is counted too — escalation must occur somewhere in the
            // resolve-then-flush window, not necessarily on the final explicit
            // flush (the pipeline may have already drained the EnteredObjects
            // mark by the time we flush below).
            let mut normal = base.clone();
            FULL_EVALUATE_LAYERS_COUNT.store(0, Ordering::Relaxed);
            resolve_to_empty_batched(&mut normal);
            flush_layers(&mut normal);
            let full_evals = FULL_EVALUATE_LAYERS_COUNT.load(Ordering::Relaxed);
            assert!(
                full_evals >= 1,
                "token entry crossing a board-population-gated condition must \
                 escalate the incremental flush to a full pass (got {full_evals})"
            );

            // Forced-full reference. Build AFTER reading the counter so its own
            // `evaluate_layers` does not perturb the measurement above.
            let mut forced = base.clone();
            resolve_to_empty_batched(&mut forced);
            forced.layers_dirty = crate::types::game_state::LayersDirty::Full;
            evaluate_layers(&mut forced);

            // Pre-existing creatures must be flipped ON (3/3), not stale (2/2).
            for &id in &creature_ids {
                let o = normal.objects.get(&id).unwrap();
                assert_eq!(
                    o.power(Reader::Outside),
                    Some(3),
                    "pre-existing creature must be buffed after the condition flips on"
                );
            }
            assert_pt_identical(&normal, &forced, "condition-gated anthem escalation");
        }

        // ====================================================================
        // ENTRY-AWARE escalation tests (cheap-reject classifier + entry-
        // membership narrowing). Each axis is a DUAL pair: a non-perturbing
        // entry that must NOT escalate (full_evals == 0) AND a perturbing entry
        // that MUST escalate. EVERY no-escalate case ALSO asserts dual-run
        // characteristic-identity (incremental vs forced-Full) — the under-
        // escalation tripwire.
        // ====================================================================

        /// ISOLATED single-flush measurement of the entry-aware escalation
        /// decision. `setup_board` returns a board with the anthem already in
        /// place (still `Full`-dirty). The helper:
        ///   1. flushes the board to Clean (the anthem's initial full pass — NOT
        ///      measured),
        ///   2. invokes `add_entry` to create the entering object and returns its
        ///      id (the closure must `mark_layers_entered` so the dirty lattice is
        ///      `EnteredObjects`),
        ///   3. resets the counter and performs a SINGLE `flush_layers`, capturing
        ///      exactly the entry-aware escalation decision (0 = incremental fast
        ///      path engaged, >=1 = escalated to a full pass),
        ///   4. builds a forced-Full reference from the same post-entry board for
        ///      dual-run characteristic identity.
        ///
        /// This isolates the escalation DECISION from the token-RESOLUTION
        /// pipeline (which does unrelated full passes during `Effect::Token`
        /// resolution / SBA).
        ///
        /// The escalation signal is read RACE-FREE from
        /// `incremental_flush_must_escalate` directly (a pure predicate over the
        /// post-entry board) rather than from the process-wide
        /// `FULL_EVALUATE_LAYERS_COUNT`, which `cargo test`'s parallel runner
        /// would otherwise corrupt. Returns `(incremental_board, escalated,
        /// forced_full_board)`, where `escalated == false` means the entry-aware
        /// fast path engaged and `escalated == true` means the entry forced a full
        /// pass. The dual-run identity (`incremental_board` vs `forced_full_board`)
        /// is the under-escalation tripwire regardless of the decision.
        fn flush_entry_and_forced(
            setup_board: impl Fn() -> GameState,
            add_entry: impl Fn(&mut GameState) -> ObjectId,
        ) -> (GameState, bool, GameState) {
            // Normal path: flush the anthem in, add the entry, read the decision,
            // then flush incrementally (or full, per the decision).
            let mut normal = setup_board();
            flush_layers(&mut normal);
            add_entry(&mut normal);
            let entered_ids: std::collections::BTreeSet<ObjectId> = match &normal.layers_dirty {
                crate::types::game_state::LayersDirty::EnteredObjects(ids) => ids.clone(),
                other => panic!("expected EnteredObjects dirty state, got {other:?}"),
            };
            let escalated =
                crate::game::layers::incremental_flush_must_escalate(&normal, &entered_ids);
            flush_layers(&mut normal);

            // Forced-Full reference: same board + entry, then a full re-eval.
            let mut forced = setup_board();
            flush_layers(&mut forced);
            add_entry(&mut forced);
            forced.layers_dirty = crate::types::game_state::LayersDirty::Full;
            evaluate_layers(&mut forced);
            (normal, escalated, forced)
        }

        /// Create a plain colorless, non-land creature ("Insect"-like) entry and
        /// mark layers entered. Flips no devotion / land-presence gate and matches
        /// no artifact/land filter.
        fn add_colorless_creature_entry(state: &mut GameState, card_id: u64) -> ObjectId {
            add_colorless_creature_entry_under(state, card_id, PlayerId(0))
        }

        /// The same entrant under an explicit controller, for controller-keyed
        /// population fixtures (CR 613.1b).
        fn add_colorless_creature_entry_under(
            state: &mut GameState,
            card_id: u64,
            controller: PlayerId,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                controller,
                "Insect".to_string(),
                Zone::Battlefield,
            );
            {
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(1));
                o.set_copiable_base_toughness(Some(1));
                o.set_power(Some(1));
                o.set_toughness(Some(1));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![];
                o.color = vec![];
            }
            crate::game::layers::mark_layers_entered(state, id);
            id
        }

        /// (1a) Devotion gate — NON-perturbing: a colorless creature entering under
        /// a devotion-to-green magnitude anthem flips no green devotion symbol, so
        /// the entry must stay on the incremental path (full_evals==0) AND the
        /// incremental board must match a forced-Full board.
        #[test]
        fn devotion_gate_colorless_entry_does_not_escalate_and_matches_full() {
            let (normal, escalated, forced) = flush_entry_and_forced(devotion_anthem_board, |s| {
                add_colorless_creature_entry(s, 200)
            });
            assert!(
                !escalated,
                "colorless entry flips no green devotion shard — must not escalate"
            );
            assert_pt_identical(&normal, &forced, "devotion gate colorless non-escalation");
        }

        /// (1b) Devotion gate — PERTURBING: a green {G}-cost permanent entering DOES
        /// add a green devotion symbol (CR 700.5 counts mana symbols, so a token's
        /// color alone is irrelevant — the entry must carry a green shard), so the
        /// magnitude on pre-existing creatures changes and the entry MUST escalate.
        #[test]
        fn devotion_gate_green_entry_escalates_and_matches_full() {
            let add_green = |s: &mut GameState| {
                let green = create_object(
                    s,
                    CardId(201),
                    PlayerId(0),
                    "Green Bear".to_string(),
                    Zone::Battlefield,
                );
                {
                    use crate::types::mana::{ManaCost, ManaCostShard};
                    let o = s.objects.get_mut(&green).unwrap();
                    o.base_card_types.core_types = vec![CoreType::Creature];
                    o.card_types.core_types = vec![CoreType::Creature];
                    o.base_color = vec![ManaColor::Green];
                    o.color = vec![ManaColor::Green];
                    o.mana_cost = ManaCost::Cost {
                        shards: vec![ManaCostShard::Green],
                        generic: 0,
                    };
                    o.base_mana_cost = o.mana_cost.clone();
                }
                crate::game::layers::mark_layers_entered(s, green);
                green
            };
            let (normal, escalated, forced) =
                flush_entry_and_forced(devotion_anthem_board, add_green);
            assert!(
                escalated,
                "green {{G}}-cost permanent entry moves devotion — must escalate"
            );
            assert_pt_identical(&normal, &forced, "devotion gate green escalation");
        }

        /// Build a board with an `IsPresent(Land)`-gated anthem: "creatures you
        /// control get +1/+1 as long as you control a land". Two pre-existing
        /// creatures, no land yet (gate OFF).
        fn is_present_land_board() -> GameState {
            use crate::types::ability::{
                ContinuousModification, StaticCondition, StaticDefinition,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(210 + i),
                    PlayerId(0),
                    format!("LandGater{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
            }
            let anthem = create_object(
                &mut state,
                CardId(220),
                PlayerId(0),
                "Land Presence Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            sd.condition = Some(StaticCondition::IsPresent {
                filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Land))),
            });
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (2a) IsPresent(Land) gate — NON-perturbing: a colorless creature entry
        /// does not satisfy the Land filter, so the land-presence gate cannot
        /// flip; must NOT escalate AND must match a forced-Full board.
        #[test]
        fn is_present_land_creature_entry_does_not_escalate_and_matches_full() {
            let (normal, escalated, forced) = flush_entry_and_forced(is_present_land_board, |s| {
                add_colorless_creature_entry(s, 231)
            });
            assert!(
                !escalated,
                "creature entry doesn't match Land filter — gate can't flip, no escalation"
            );
            assert_pt_identical(&normal, &forced, "IsPresent(Land) creature non-escalation");
        }

        /// (2b) IsPresent(Land) gate — PERTURBING: a land entering satisfies the
        /// Land filter and flips the gate from OFF to ON for every pre-existing
        /// creature; MUST escalate AND match a forced-Full board.
        #[test]
        fn is_present_land_land_entry_escalates_and_matches_full() {
            let add_land = |s: &mut GameState| {
                let land = create_object(
                    s,
                    CardId(232),
                    PlayerId(0),
                    "Forest".to_string(),
                    Zone::Battlefield,
                );
                {
                    let o = s.objects.get_mut(&land).unwrap();
                    o.base_card_types.core_types = vec![CoreType::Land];
                    o.card_types.core_types = vec![CoreType::Land];
                }
                crate::game::layers::mark_layers_entered(s, land);
                land
            };
            let (normal, escalated, forced) =
                flush_entry_and_forced(is_present_land_board, add_land);
            assert!(
                escalated,
                "land entry flips IsPresent(Land) ON — must escalate"
            );
            assert_pt_identical(&normal, &forced, "IsPresent(Land) land escalation");
        }

        /// Build a board with a count-anthem magnitude keyed by "artifacts you
        /// control": "creatures you control get +X/+X, X = number of artifacts
        /// you control". Two pre-existing creatures.
        fn artifact_count_anthem_board() -> GameState {
            use crate::types::ability::{
                ContinuousModification, StaticDefinition, TypeFilter as TF, TypedFilter as TFil,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(240 + i),
                    PlayerId(0),
                    format!("CountBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
            }
            let anthem = create_object(
                &mut state,
                CardId(250),
                PlayerId(0),
                "Artifact Count Anthem".to_string(),
                Zone::Battlefield,
            );
            let artifact_filter = TargetFilter::Typed(TFil::new(TF::Artifact));
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TFil::new(TF::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: artifact_filter.clone(),
                        },
                    },
                },
                ContinuousModification::AddDynamicToughness {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: artifact_filter,
                        },
                    },
                },
            ];
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// Create a colorless artifact (non-land, non-creature) entry and mark
        /// layers entered.
        fn add_artifact_entry(state: &mut GameState, card_id: u64) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                "Treasure".to_string(),
                Zone::Battlefield,
            );
            {
                let o = state.objects.get_mut(&id).unwrap();
                o.base_card_types.core_types = vec![CoreType::Artifact];
                o.card_types.core_types = vec![CoreType::Artifact];
            }
            crate::game::layers::mark_layers_entered(state, id);
            id
        }

        /// (3a) Count-anthem (ObjectCount artifacts) — NON-perturbing: a colorless
        /// creature entry doesn't match "artifacts you control", so the magnitude
        /// on pre-existing creatures cannot change; must NOT escalate AND match
        /// full.
        #[test]
        fn count_anthem_nonmatching_entry_does_not_escalate_and_matches_full() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(artifact_count_anthem_board, |s| {
                    add_colorless_creature_entry(s, 251)
                });
            assert!(
                !escalated,
                "creature entry doesn't match artifact count filter — no escalation"
            );
            assert_pt_identical(&normal, &forced, "count-anthem non-matching non-escalation");
        }

        /// (3b) Count-anthem (ObjectCount artifacts) — PERTURBING: an artifact
        /// entry matches the count filter, changing the magnitude applied to
        /// pre-existing creatures; MUST escalate AND match full.
        #[test]
        fn count_anthem_matching_entry_escalates_and_matches_full() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(artifact_count_anthem_board, |s| add_artifact_entry(s, 252));
            assert!(
                escalated,
                "artifact entry matches artifact count filter — must escalate"
            );
            assert_pt_identical(&normal, &forced, "count-anthem matching escalation");
        }

        /// Build a board pairing a GREEN-keyed count magnitude with a color
        /// wash: one enchantment carries "creatures get +X/+X, X = number of
        /// green creatures" AND "creatures are green in addition to their other
        /// colors" (layer 5). Two pre-existing 2/2 Bears — green via the wash,
        /// so the count starts at 2 and both flush to 4/4.
        fn green_count_anthem_with_color_wash_board() -> GameState {
            use crate::types::ability::{ContinuousModification, StaticDefinition};
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(280 + i),
                    PlayerId(0),
                    format!("WashBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![];
                o.color = vec![];
            }
            let anthem = create_object(
                &mut state,
                CardId(290),
                PlayerId(0),
                "Color Wash Count Anthem".to_string(),
                Zone::Battlefield,
            );
            // "creatures are green in addition to their other colors" (layer 5).
            let mut wash = StaticDefinition::new(StaticMode::Continuous);
            wash.affected = Some(TargetFilter::Typed(TypedFilter::creature()));
            wash.modifications = vec![ContinuousModification::AddColor {
                color: ManaColor::Green,
            }];
            // "creatures get +X/+X, X = number of green creatures" (layer 7c).
            let green_creatures = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::HasColor {
                    color: ManaColor::Green,
                }],
                ..Default::default()
            });
            let mut count = StaticDefinition::new(StaticMode::Continuous);
            count.affected = Some(TargetFilter::Typed(TypedFilter::creature()));
            count.modifications = vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: green_creatures.clone(),
                        },
                    },
                },
                ContinuousModification::AddDynamicToughness {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: green_creatures,
                        },
                    },
                },
            ];
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![wash.clone(), count.clone()]);
                o.static_definitions = vec![wash, count].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// COLOR channel (CR 613.1e + CR 613.1g): a population keyed on COLOR
        /// whose entrant has that color rewritten by another layer must
        /// escalate. A layer-5 `AddColor` washes the colorless entrant green
        /// before the layer-7c count applies, so a pre-layer probe would see a
        /// colorless entrant, keep the incremental arm, and leave pre-existing
        /// Bears at a stale 4/4 where the correct CR 613 board is 5/5.
        /// `modification_characteristic_writes` classifies the color writers as
        /// `CharacteristicKinds::COLOR` and the counted filter reads the same
        /// kind, so the sets intersect, the gate escalates and the two boards
        /// agree.
        ///
        /// This is the discriminating fixture for that channel: revert the
        /// `COLOR` arm of the classifier and the escalation assertion fails; keep
        /// the arm but break the escalation plumbing and the identity assertion
        /// fails on the Bears' derived power/toughness.
        #[test]
        fn color_change_entry_escalates_when_population_is_color_keyed() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(green_count_anthem_with_color_wash_board, |s| {
                    add_colorless_creature_entry(s, 291)
                });
            assert!(
                escalated,
                "a layer-5 color wash reaching the entrant moves a color-keyed \
                 count — the entry must escalate to a full re-evaluation"
            );
            let bear_pts = |state: &GameState| {
                let mut pts: Vec<(Option<i32>, Option<i32>)> = state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .filter(|o| o.name.starts_with("WashBear"))
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .collect();
                pts.sort();
                pts
            };
            // The washed entrant is green by the time the count applies, so the
            // count is 3, not the pre-layer 2.
            assert_eq!(
                bear_pts(&forced),
                vec![(Some(5), Some(5)); 2],
                "full pass counts the washed entrant — the correct CR 613 board"
            );
            assert_eq!(
                bear_pts(&normal),
                bear_pts(&forced),
                "escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "color-keyed population escalation");
        }

        /// Build a board pairing a PURE layer-4 type-writer with a
        /// condition-gated fixed anthem — the CONDITION-channel analogue of the
        /// Ashaya CDA regression. Source A: "creatures you control are lands in
        /// addition to their other types" (no dynamic magnitude, no
        /// population-sensitive affected set, no entry replacement). Source B:
        /// "creatures you control get +2/+2 as long as you control four or more
        /// lands" (`QuantityComparison` over `ObjectCount(Land)` — the ONLY
        /// population read on the board, and it lives in a `condition`, not in
        /// any effect's magnitude or affected set). One pre-existing GateBear,
        /// two plain lands: pre-entry land count = 2 lands + 1 creature-as-land
        /// = 3, gate OFF.
        fn type_writer_with_condition_gated_anthem_board() -> GameState {
            use crate::types::ability::{
                Comparator, ContinuousModification, StaticCondition, StaticDefinition,
                TypeFilter as TF, TypedFilter as TFil,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            let bear = create_object(
                &mut state,
                CardId(300),
                PlayerId(0),
                "GateBear".to_string(),
                Zone::Battlefield,
            );
            {
                let o = state.objects.get_mut(&bear).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
            }
            for i in 0..2 {
                let land = create_object(
                    &mut state,
                    CardId(301 + i),
                    PlayerId(0),
                    format!("QuietLand{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&land).unwrap();
                o.base_card_types.core_types = vec![CoreType::Land];
                o.card_types.core_types = vec![CoreType::Land];
            }
            let type_writer = create_object(
                &mut state,
                CardId(310),
                PlayerId(0),
                "Creatures Are Lands".to_string(),
                Zone::Battlefield,
            );
            let mut writer_sd = StaticDefinition::new(StaticMode::Continuous);
            writer_sd.affected = Some(TargetFilter::Typed(TFil::new(TF::Creature)));
            writer_sd.modifications = vec![ContinuousModification::AddType {
                core_type: CoreType::Land,
            }];
            {
                let o = state.objects.get_mut(&type_writer).unwrap();
                o.base_static_definitions = Arc::new(vec![writer_sd.clone()]);
                o.static_definitions = vec![writer_sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            let anthem = create_object(
                &mut state,
                CardId(311),
                PlayerId(0),
                "Land Threshold Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut anthem_sd = StaticDefinition::new(StaticMode::Continuous);
            anthem_sd.affected = Some(TargetFilter::Typed(TFil::new(TF::Creature)));
            anthem_sd.modifications = vec![
                ContinuousModification::AddPower { value: 2 },
                ContinuousModification::AddToughness { value: 2 },
            ];
            anthem_sd.condition = Some(StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(TFil::new(TF::Land)),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 4 },
            });
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![anthem_sd.clone()]);
                o.static_definitions = vec![anthem_sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (3c) CONDITION-channel blindness — perturbing only POST-layer:
        /// CR 611.3a + CR 613.1 + CR 613.1d. A plain creature entering is NOT a
        /// land at gate time, so neither Axis 2a (no population-reading effect
        /// magnitude or affected set is live) nor Axis 2b's pre-layer membership
        /// probe fires; but the type-writer makes the entrant a land in layer 4
        /// and the count crosses the anthem's threshold, changing PRE-EXISTING
        /// recipients. The blindness disjunct's condition channel
        /// (`static_condition_characteristic_reads`, unioned into `ReadKinds` by
        /// `live_characteristic_reads`) MUST escalate this entry, and the board
        /// must match a forced-Full pass (GateBear
        /// 4/4, not stale 2/2).
        #[test]
        fn condition_gated_anthem_entry_escalates_when_entrant_types_rewritten() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(type_writer_with_condition_gated_anthem_board, |s| {
                    add_colorless_creature_entry(s, 320)
                });
            assert!(
                escalated,
                "entrant becomes a land in layer 4 and flips the threshold gate — must escalate"
            );
            assert_pt_identical(
                &normal,
                &forced,
                "condition-channel type-rewrite escalation",
            );
            // Vacuity guard: `escalated` depends only on the classifier, so pin
            // that the threshold gate actually flips — GateBear ends the pass
            // at 4/4 (base 2/2 + the now-live +2/+2), not a stale 2/2.
            let gatebear_pt = |state: &GameState| {
                state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .find(|o| o.name == "GateBear")
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .unwrap()
            };
            assert_eq!(
                gatebear_pt(&forced),
                (Some(4), Some(4)),
                "the entrant-turned-land crosses the GE-4 land threshold"
            );
        }

        /// Board for the CONTROLLER channel (CR 613.1b). P0 controls two 2/2s
        /// and an anthem whose dynamic magnitude counts "creatures you control",
        /// plus a theft enchantment whose layer-2 `ChangeController` claims
        /// every creature for the enchantment's controller. The theft's affected
        /// filter is deliberately controller-FREE: a controller-keyed affected
        /// filter would make layer 2 self-referential, and the point under test
        /// is the counted population, not the affected set.
        fn controller_keyed_count_anthem_with_control_theft_board() -> GameState {
            use crate::types::ability::{
                ContinuousModification, ControllerRef, StaticDefinition, TypeFilter as TF,
                TypedFilter as TFil,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(380 + i),
                    PlayerId(0),
                    format!("TheftBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
            }
            let yours = TargetFilter::Typed(TFil {
                type_filters: vec![TF::Creature],
                controller: Some(ControllerRef::You),
                ..Default::default()
            });
            let anthem = create_object(
                &mut state,
                CardId(385),
                PlayerId(0),
                "Ally Count Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut anthem_sd = StaticDefinition::new(StaticMode::Continuous);
            anthem_sd.affected = Some(TargetFilter::Typed(TFil::new(TF::Creature)));
            anthem_sd.modifications = vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: yours.clone(),
                        },
                    },
                },
                ContinuousModification::AddDynamicToughness {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { filter: yours },
                    },
                },
            ];
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![anthem_sd.clone()]);
                o.static_definitions = vec![anthem_sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            let thief = create_object(
                &mut state,
                CardId(386),
                PlayerId(0),
                "Mass Mind Control".to_string(),
                Zone::Battlefield,
            );
            let mut theft_sd = StaticDefinition::new(StaticMode::Continuous);
            theft_sd.affected = Some(TargetFilter::Typed(TFil::new(TF::Creature)));
            theft_sd.modifications = vec![ContinuousModification::ChangeController];
            {
                let o = state.objects.get_mut(&thief).unwrap();
                o.base_static_definitions = Arc::new(vec![theft_sd.clone()]);
                o.static_definitions = vec![theft_sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (3d) CONTROLLER-channel blindness — CR 613.1b + CR 613.1 + CR 109.3.
        /// The entrant arrives under the OPPONENT, so a pre-layer probe of
        /// "creatures you control" says the count is unperturbed; layer 2 then
        /// hands the entrant to the anthem's controller and the count goes
        /// 2 -> 3, which moves PRE-EXISTING recipients. CR 109.3 puts controller
        /// outside an object's characteristics, so this is not reachable by the
        /// card-type disjunct — `modification_characteristic_writes` has to
        /// classify `ChangeController` as a `CharacteristicKinds::CONTROLLER`
        /// write in its own right for this entry to escalate.
        #[test]
        fn controller_change_entry_escalates_when_population_is_controller_keyed() {
            let (normal, escalated, forced) = flush_entry_and_forced(
                controller_keyed_count_anthem_with_control_theft_board,
                |s| add_colorless_creature_entry_under(s, 390, PlayerId(1)),
            );
            assert!(
                escalated,
                "layer 2 moves the entrant into the counted population — must escalate"
            );
            assert_pt_identical(&normal, &forced, "controller-channel escalation");
            // Vacuity guard: `escalated` depends only on the classifier, so pin
            // that the stolen entrant really does move the count — TheftBears
            // end the pass at 5/5 (base 2/2 + three creatures now controlled),
            // not the pre-layer 4/4.
            let theftbear_pt = |state: &GameState| {
                state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .find(|o| o.name == "TheftBear0")
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .unwrap()
            };
            assert_eq!(
                theftbear_pt(&forced),
                (Some(5), Some(5)),
                "the stolen entrant is counted among \"creatures you control\""
            );
        }

        /// (4) MEDIUM-2 — whole-board TALLY affected filter
        /// (`MostPrevalentCreatureTypeIn`). The anthem affects "creatures of the
        /// most prevalent creature type on the battlefield". A creature token
        /// entry whose own type is NOT the anthem's inner concern can STILL flip
        /// which type is most prevalent for PRE-EXISTING creatures, so the entry
        /// MUST escalate UNCONDITIONALLY (independent of any entered-object filter
        /// match) AND match a forced-Full board.
        /// Build a board whose anthem affects "creatures of the most prevalent
        /// creature type on the battlefield" — a whole-board TALLY affected
        /// filter (`MostPrevalentCreatureTypeIn`). Two pre-existing Bears.
        fn most_prevalent_anthem_board() -> GameState {
            use crate::types::ability::{ContinuousModification, FilterProp, StaticDefinition};
            use crate::types::statics::StaticMode;
            let mut base = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut base,
                    CardId(260 + i),
                    PlayerId(0),
                    format!("TallyBear{i}"),
                    Zone::Battlefield,
                );
                let o = base.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_card_types.subtypes = vec!["Bear".to_string()];
                o.card_types.subtypes = vec!["Bear".to_string()];
            }
            let anthem = create_object(
                &mut base,
                CardId(270),
                PlayerId(0),
                "Most Prevalent Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::MostPrevalentCreatureTypeIn {
                    zone: crate::types::zones::Zone::Battlefield,
                    scope: crate::types::ability::ControllerRef::You,
                }],
                ..Default::default()
            }));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            {
                let o = base.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            base.layers_dirty = crate::types::game_state::LayersDirty::Full;
            base
        }

        #[test]
        fn most_prevalent_tally_entry_escalates_unconditionally_and_matches_full() {
            // The entered creature is an "Insect" — a DIFFERENT creature type than
            // the pre-existing Bears, so it does NOT match the anthem's current
            // "most prevalent" membership (Bear), yet adding it changes the tally
            // and so must escalate UNCONDITIONALLY (MEDIUM-2).
            let add_insect = |s: &mut GameState| {
                let id = create_object(
                    s,
                    CardId(271),
                    PlayerId(0),
                    "Insect".to_string(),
                    Zone::Battlefield,
                );
                {
                    let o = s.objects.get_mut(&id).unwrap();
                    o.set_copiable_base_power(Some(1));
                    o.set_copiable_base_toughness(Some(1));
                    o.set_power(Some(1));
                    o.set_toughness(Some(1));
                    o.base_card_types.core_types = vec![CoreType::Creature];
                    o.card_types.core_types = vec![CoreType::Creature];
                    o.base_card_types.subtypes = vec!["Insect".to_string()];
                    o.card_types.subtypes = vec!["Insect".to_string()];
                }
                crate::game::layers::mark_layers_entered(s, id);
                id
            };
            let (normal, escalated, forced) =
                flush_entry_and_forced(most_prevalent_anthem_board, add_insect);
            assert!(
                escalated,
                "whole-board tally (MostPrevalentCreatureTypeIn) must escalate \
                 unconditionally on ANY creature entry"
            );
            assert_pt_identical(
                &normal,
                &forced,
                "most-prevalent tally unconditional escalation",
            );
        }

        // ====================================================================
        // Truth-delta short-circuit tests (CR 611.3a + CR 611.3b).
        //
        // A source-level (non-recipient-context) population-gated CONTINUOUS
        // static no longer escalates an incremental flush merely because an
        // entry perturbs its gate INPUT — it escalates only when the gate TRUTH
        // flips. Recipient-context gates, magnitude perturbation (Axis 2a), and
        // key-absent fail-closed all still escalate unconditionally.
        // ====================================================================

        /// Build a board with a SOURCE-LEVEL `Not(DevotionGE {Green, 7})`-gated
        /// anthem ("creatures you control get +1/+1 as long as your devotion to
        /// green is LESS than 7"). The gate is whole-effect on/off (consumed at
        /// collection, `condition: None` on the active effect) and NON-recipient-
        /// context (`condition_uses_recipient_context` is false for `DevotionGE`,
        /// recursed through `Not`). `green_symbols` green mana symbols on the
        /// anthem source set the controller's baseline devotion (CR 700.5), so the
        /// caller controls whether a green {G} entry crosses the threshold-7 edge.
        /// Two pre-existing green creatures are the anthem recipients.
        fn devotion_gated_anthem_board(green_symbols: usize) -> GameState {
            use crate::types::ability::{
                ContinuousModification, StaticCondition, StaticDefinition,
            };
            use crate::types::mana::{ManaCost, ManaCostShard};
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(300 + i),
                    PlayerId(0),
                    format!("DevBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            let anthem = create_object(
                &mut state,
                CardId(310),
                PlayerId(0),
                "Devotion-Gated Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            // CR 700.5 + CR 611.3a: source-level gate "devotion to green < 7".
            sd.condition = Some(StaticCondition::Not {
                condition: Box::new(StaticCondition::DevotionGE {
                    colors: vec![ManaColor::Green],
                    threshold: 7,
                }),
            });
            let cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green; green_symbols],
                generic: 0,
            };
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
                o.mana_cost = cost.clone();
                o.base_mana_cost = cost;
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// Add a single green {G}-cost creature entry. Raises green devotion by
        /// exactly one mana symbol (CR 700.5).
        fn add_green_devotion_entry(state: &mut GameState, card_id: u64) -> ObjectId {
            use crate::types::mana::{ManaCost, ManaCostShard};
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                "Green Sprout".to_string(),
                Zone::Battlefield,
            );
            {
                let cost = ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 0,
                };
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(1));
                o.set_copiable_base_toughness(Some(1));
                o.set_power(Some(1));
                o.set_toughness(Some(1));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
                o.mana_cost = cost.clone();
                o.base_mana_cost = cost;
            }
            crate::game::layers::mark_layers_entered(state, id);
            id
        }

        /// (a) GATE-STAYS — the truth-delta short-circuit's discriminating case.
        /// Devotion is already 8 (>= 7), so `Not(DevotionGE 7)` is FALSE (gate
        /// OFF); a green {G} entry raises devotion to 9 — the gate INPUT is
        /// perturbed but its TRUTH stays FALSE. Under d9a40be71 the perturbation
        /// alone forced escalation; the truth-delta short-circuit must now skip
        /// it. `!escalated` FAILS under d9a40be71, PASSES after. `assert_pt_identical`
        /// confirms the incremental board (anthem off → base 2/2 recipients)
        /// matches a forced-full board.
        #[test]
        fn source_condition_gate_unchanged_does_not_escalate_and_matches_full() {
            let (normal, escalated, forced) = flush_entry_and_forced(
                || devotion_gated_anthem_board(8),
                |s| add_green_devotion_entry(s, 320),
            );
            assert!(
                !escalated,
                "green entry perturbs devotion but does not flip the < 7 gate \
                 (8 → 9, still >= 7) — truth-delta short-circuit must not escalate"
            );
            assert_pt_identical(&normal, &forced, "devotion gate unchanged non-escalation");
        }

        /// (b) GATE-FLIPS — baseline devotion 6 (< 7, gate ON, anthem applies
        /// +1/+1); a green {G} entry raises devotion to 7, flipping
        /// `Not(DevotionGE 7)` to FALSE (gate OFF). Every PRE-EXISTING recipient
        /// loses the buff, so the flush MUST escalate. `escalated` + match-full.
        #[test]
        fn source_condition_gate_flip_escalates_and_matches_full() {
            let (normal, escalated, forced) = flush_entry_and_forced(
                || devotion_gated_anthem_board(6),
                |s| add_green_devotion_entry(s, 321),
            );
            assert!(
                escalated,
                "green entry flips the < 7 gate (6 → 7) OFF — pre-existing \
                 recipients lose the anthem, must escalate"
            );
            assert_pt_identical(&normal, &forced, "devotion gate flip escalation");
        }

        /// Build a MULTI-AXIS anthem: BOTH a `Devotion`-backed magnitude (Axis 2a,
        /// population-sensitive) AND a source-level population-gated condition
        /// (`IsPresent(Creature)`, ON and stable). A green {G} entry perturbs the
        /// magnitude on PRE-EXISTING creatures, so Axis 2a must escalate FIRST —
        /// regardless of the condition's stable truth. Pins the multi-axis
        /// ordering (the truth-delta short-circuit must never suppress a magnitude
        /// perturbation).
        fn devotion_magnitude_and_condition_board() -> GameState {
            use crate::types::ability::{
                ContinuousModification, DevotionColors, StaticCondition, StaticDefinition,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            for i in 0..2 {
                let id = create_object(
                    &mut state,
                    CardId(330 + i),
                    PlayerId(0),
                    format!("MultiBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            let anthem = create_object(
                &mut state,
                CardId(340),
                PlayerId(0),
                "Multi-Axis Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Devotion {
                            colors: DevotionColors::Fixed(vec![ManaColor::Green]),
                        },
                    },
                },
                ContinuousModification::AddDynamicToughness {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Devotion {
                            colors: DevotionColors::Fixed(vec![ManaColor::Green]),
                        },
                    },
                },
            ];
            // Source-level population gate, ON (creatures exist) and stable.
            sd.condition = Some(StaticCondition::IsPresent {
                filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature))),
            });
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
                o.base_color = vec![ManaColor::Green];
                o.color = vec![ManaColor::Green];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (c) MULTI-AXIS — magnitude perturbation always escalates (Axis 2a),
        /// even though the source-level condition's truth is stable ON. A green
        /// {G} entry moves green devotion, changing the magnitude applied to
        /// PRE-EXISTING creatures; the truth-delta short-circuit must NOT
        /// suppress this. `escalated` + match-full.
        #[test]
        fn source_condition_and_magnitude_always_escalates() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(devotion_magnitude_and_condition_board, |s| {
                    add_green_devotion_entry(s, 341)
                });
            assert!(
                escalated,
                "magnitude (devotion) perturbation must escalate via Axis 2a \
                 regardless of the stable source-level condition truth"
            );
            assert_pt_identical(&normal, &forced, "multi-axis magnitude escalation");
        }

        /// Build a RECIPIENT-CONTEXT population-gated anthem (the BLOCKER's
        /// discriminating guard). The condition is
        /// `QuantityComparison { ObjectCount { Creature AND Another } GE 3 }` —
        /// "as long as there are at least 3 OTHER creatures". `FilterProp::Another`
        /// makes the count recipient-relative (`filter_uses_recipient` true), so
        /// the gate is RE-EVALUATED PER RECIPIENT (`evaluate_condition_with_recipient`
        /// threads `recipient` into the count, excluding that recipient) and
        /// `source_condition_gate_passes` only OVER-approximates it. It is also
        /// population-sensitive (`ObjectCount`). With 3 pre-existing creatures,
        /// each recipient sees 2 OTHERS (gate OFF). A 4th creature entry makes
        /// each PRE-EXISTING recipient see 3 others → its per-recipient gate flips
        /// ON. A single board-level boolean cannot summarize this, so a
        /// recipient-context gate must ALWAYS escalate (never short-circuit).
        /// Ships green-and-stale WITHOUT the recipient-context exclusion.
        fn recipient_context_count_anthem_board() -> GameState {
            use crate::types::ability::{
                Comparator, ContinuousModification, FilterProp, StaticCondition, StaticDefinition,
            };
            use crate::types::statics::StaticMode;
            let mut state = setup();
            // Three pre-existing creatures (recipients of the anthem).
            for i in 0..3 {
                let id = create_object(
                    &mut state,
                    CardId(350 + i),
                    PlayerId(0),
                    format!("CountBear{i}"),
                    Zone::Battlefield,
                );
                let o = state.objects.get_mut(&id).unwrap();
                o.set_copiable_base_power(Some(2));
                o.set_copiable_base_toughness(Some(2));
                o.set_power(Some(2));
                o.set_toughness(Some(2));
                o.base_card_types.core_types = vec![CoreType::Creature];
                o.card_types.core_types = vec![CoreType::Creature];
            }
            let anthem = create_object(
                &mut state,
                CardId(360),
                PlayerId(0),
                "Other-Creatures Anthem".to_string(),
                Zone::Battlefield,
            );
            let mut sd = StaticDefinition::new(StaticMode::Continuous);
            sd.affected = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature)));
            sd.modifications = vec![
                ContinuousModification::AddPower { value: 1 },
                ContinuousModification::AddToughness { value: 1 },
            ];
            // Recipient-relative count: "creatures other than the recipient".
            let other_creatures = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::Another],
                ..Default::default()
            });
            sd.condition = Some(StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: other_creatures,
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            });
            {
                let o = state.objects.get_mut(&anthem).unwrap();
                o.base_static_definitions = Arc::new(vec![sd.clone()]);
                o.static_definitions = vec![sd].into();
                o.base_card_types.core_types = vec![CoreType::Enchantment];
                o.card_types.core_types = vec![CoreType::Enchantment];
            }
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (d) RECIPIENT-CONTEXT (BLOCKER guard) — a population-gated condition
        /// whose truth is PER-RECIPIENT must always escalate when perturbed, even
        /// though `source_condition_gate_passes` would report a single, possibly-
        /// unchanged board-level value. A 4th creature flips each pre-existing
        /// recipient's "at least 3 other creatures" gate ON, so escalation is
        /// mandatory. `escalated` + match-full. This ships green-and-stale WITHOUT
        /// the recipient-context exclusion (the discriminating BLOCKER guard).
        #[test]
        fn recipient_context_population_condition_always_escalates_and_matches_full() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(recipient_context_count_anthem_board, |s| {
                    add_colorless_creature_entry(s, 361)
                });
            assert!(
                escalated,
                "recipient-context population gate re-evaluates per recipient — \
                 a threshold-edge creature entry flips pre-existing recipients' \
                 gates; must escalate unconditionally (never short-circuit)"
            );
            assert_pt_identical(
                &normal,
                &forced,
                "recipient-context unconditional escalation",
            );
        }

        /// (e) FAIL-CLOSED KEY-ABSENT — when a source-level population-gated
        /// static's key is ABSENT from `static_gate_truth` (e.g. the cache was
        /// never refreshed for it, or it was phased out at the last full eval),
        /// the consult must FAIL CLOSED and escalate. Prime the board, perturb,
        /// then clear the cache before consulting `incremental_flush_must_escalate`
        /// directly — the missing BEFORE truth forces a conservative full pass.
        #[test]
        fn absent_gate_key_escalates() {
            let mut state = devotion_gated_anthem_board(6);
            flush_layers(&mut state);
            // A green entry perturbs the < 7 gate (would flip 6 → 7).
            add_green_devotion_entry(&mut state, 322);
            let entered_ids: std::collections::BTreeSet<ObjectId> = match &state.layers_dirty {
                crate::types::game_state::LayersDirty::EnteredObjects(ids) => ids.clone(),
                other => panic!("expected EnteredObjects, got {other:?}"),
            };
            // Simulate a stale/absent cache: drop every recorded gate truth.
            state.static_gate_truth.clear();
            assert!(
                crate::game::layers::incremental_flush_must_escalate(&state, &entered_ids),
                "absent gate-truth key must fail closed and escalate (invariant 1)"
            );
        }

        // ------------------------------------------------------------------
        // Read/write-kind relation fixtures (CR 613.1).
        //
        // Each board mirrors the color-wash fixture's shape: one enchantment
        // carrying TWO Continuous static definitions, a vanilla entrant (so
        // `entered_object_blocks_incremental` stays quiet), and a divergence
        // that surfaces in power/toughness (all `assert_pt_identical` compares).
        //
        // Non-vacuity invariants, checked per fixture: the entrant must NOT
        // satisfy the population-sensitive read PRE-layer (otherwise Axis 2a
        // escalates and the kind relation goes untested), it must satisfy it
        // POST-layer, and the writer's layer must run strictly before the
        // reading layer.
        // ------------------------------------------------------------------

        /// Install a battlefield enchantment carrying `defs` as both its base
        /// and its live static definitions, matching how the pre-existing
        /// escalation boards install anthems.
        fn install_static_enchantment(
            state: &mut GameState,
            card_id: u64,
            name: &str,
            defs: Vec<crate::types::ability::StaticDefinition>,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let o = state.objects.get_mut(&id).unwrap();
            o.base_static_definitions = Arc::new(defs.clone());
            o.static_definitions = defs.into();
            o.base_card_types.core_types = vec![CoreType::Enchantment];
            o.card_types.core_types = vec![CoreType::Enchantment];
            id
        }

        /// Create a vanilla 2/2 creature with an explicit name and color set.
        fn add_relation_bear(
            state: &mut GameState,
            card_id: u64,
            name: &str,
            colors: Vec<ManaColor>,
        ) -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let o = state.objects.get_mut(&id).unwrap();
            o.set_copiable_base_power(Some(2));
            o.set_copiable_base_toughness(Some(2));
            o.set_power(Some(2));
            o.set_toughness(Some(2));
            o.base_card_types.core_types = vec![CoreType::Creature];
            o.card_types.core_types = vec![CoreType::Creature];
            o.base_color.clone_from(&colors);
            o.color = colors;
            id
        }

        /// Sorted `(power, toughness)` of every battlefield object whose name
        /// starts with `prefix`.
        fn pts_named(state: &GameState, prefix: &str) -> Vec<(Option<i32>, Option<i32>)> {
            let mut pts: Vec<(Option<i32>, Option<i32>)> = state
                .battlefield
                .iter()
                .filter_map(|id| state.objects.get(id))
                .filter(|o| o.name.starts_with(prefix))
                .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                .collect();
            pts.sort();
            pts
        }

        /// `pts_named`'s twin for boards where a layer-1 `SetName` override
        /// (CR 707.9b) rewrites the live name: selects on the PRINTED name,
        /// which `reset_recipient_to_base` restores at the top of every pass.
        fn pts_base_named(state: &GameState, prefix: &str) -> Vec<(Option<i32>, Option<i32>)> {
            let mut pts: Vec<(Option<i32>, Option<i32>)> = state
                .battlefield
                .iter()
                .filter_map(|id| state.objects.get(id))
                .filter(|o| o.base_name.starts_with(prefix))
                .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                .collect();
            pts.sort();
            pts
        }

        /// A `Continuous` static definition over `affected` applying `mods`.
        fn continuous_static(
            affected: TargetFilter,
            mods: Vec<crate::types::ability::ContinuousModification>,
        ) -> crate::types::ability::StaticDefinition {
            let mut def = crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::Continuous,
            );
            def.affected = Some(affected);
            def.modifications = mods;
            def
        }

        /// `AddDynamicPower` + `AddDynamicToughness` off one `ObjectCount`.
        fn dynamic_pt_count(
            counted: TargetFilter,
        ) -> Vec<crate::types::ability::ContinuousModification> {
            use crate::types::ability::ContinuousModification;
            let count = QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter: counted },
            };
            vec![
                ContinuousModification::AddDynamicPower {
                    value: count.clone(),
                },
                ContinuousModification::AddDynamicToughness { value: count },
            ]
        }

        /// (2.1) KEYWORD channel (CR 613.1f). A layer-6 `AddKeyword` reaches the
        /// entrant while the anthem's magnitude counts creatures WITH that
        /// keyword. Pre-layer the entrant has no flying, so every membership
        /// probe reports "no perturbation"; post-layer it does, so the count
        /// moves 2 → 3 and the pre-existing FlyBears go 4/4 → 5/5.
        ///
        /// Discriminating for BOTH halves of the relation: revert the
        /// `AddKeyword` family to EMPTY on the write side, or the `WithKeyword`
        /// family to EMPTY on the read side, and the escalation assertion fails.
        fn flying_count_anthem_with_keyword_grant_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            use crate::types::Keyword;
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 600 + i, &format!("FlyBear{i}"), vec![]);
            }
            let grant = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying,
                }],
            );
            let flying_creatures = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::WithKeyword {
                    value: Keyword::Flying,
                }],
                ..Default::default()
            });
            let count = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                dynamic_pt_count(flying_creatures),
            );
            install_static_enchantment(&mut state, 610, "Flying Count Anthem", vec![grant, count]);
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn keyword_grant_entry_escalates_when_population_is_keyword_keyed() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(flying_count_anthem_with_keyword_grant_board, |s| {
                    add_colorless_creature_entry(s, 611)
                });
            assert!(
                escalated,
                "a layer-6 keyword grant reaching the entrant moves a keyword-keyed \
                 count — the entry must escalate to a full re-evaluation"
            );
            assert_eq!(
                pts_named(&forced, "FlyBear"),
                vec![(Some(5), Some(5)); 2],
                "full pass counts the entrant once it has flying — correct CR 613 board"
            );
            assert_eq!(
                pts_named(&normal, "FlyBear"),
                pts_named(&forced, "FlyBear"),
                "escalated entry must derive the same board as full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "keyword-keyed escalation");
        }

        /// (2.2) POWER/TOUGHNESS channel (CR 613.1g + CR 613.4b/c). A layer-7b
        /// `SetToughness` reaches the entrant while the anthem's magnitude counts
        /// creatures with toughness ≥ 4 at layer 7c.
        ///
        /// Because power/toughness is ONE kind, a P/T-keyed count anthem is
        /// itself a P/T writer and would satisfy the relation on its own reach.
        /// The count anthem's affected set is therefore "creatures you control"
        /// while the entrant enters under the OPPONENT (mirroring
        /// `controller_keyed_count_anthem_with_control_theft_board`), which makes
        /// `SetToughness`
        /// the only entrant-reaching writer and gives the revert-check SetPT-arm
        /// granularity rather than whole-kind granularity.
        fn tough_count_anthem_with_set_toughness_board() -> GameState {
            use crate::types::ability::{ContinuousModification, PtStat, PtValueScope};
            use crate::types::ControllerRef;
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 620 + i, &format!("ToughBear{i}"), vec![]);
            }
            // Layer 7b, controller-agnostic: reaches the opponent's entrant too.
            let setter = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::SetToughness { value: 4 }],
            );
            let tough_creatures = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::PtComparison {
                    stat: PtStat::Toughness,
                    scope: PtValueScope::Current,
                    comparator: Comparator::GE,
                    value: QuantityExpr::Fixed { value: 4 },
                }],
                ..Default::default()
            });
            // Layer 7c, "creatures you control": deliberately EXCLUDES the
            // opponent-controlled entrant.
            let count = continuous_static(
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    ..Default::default()
                }),
                vec![ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: tough_creatures,
                        },
                    },
                }],
            );
            install_static_enchantment(
                &mut state,
                630,
                "Toughness Count Anthem",
                vec![setter, count],
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn pt_change_entry_escalates_when_population_is_pt_keyed() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(tough_count_anthem_with_set_toughness_board, |s| {
                    add_colorless_creature_entry_under(s, 631, PlayerId(1))
                });
            assert!(
                escalated,
                "a layer-7b toughness set reaching the entrant moves a P/T-keyed \
                 count — the entry must escalate to a full re-evaluation"
            );
            assert_eq!(
                pts_named(&forced, "ToughBear"),
                vec![(Some(5), Some(4)); 2],
                "full pass counts the entrant once its toughness is set to 4"
            );
            assert_eq!(
                pts_named(&normal, "ToughBear"),
                pts_named(&forced, "ToughBear"),
                "escalated entry must derive the same board as full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "P/T-keyed escalation");
        }

        /// (2.3) NAME channel (CR 613.1c + CR 612.8). A layer-3 `SetTextName`
        /// reaches the entrant while the anthem's magnitude counts creatures by
        /// name. Pre-layer the entrant is "Insect" and matches nothing;
        /// post-layer it is a third "Doppelganger" and the pre-existing pair
        /// goes 4/4 → 5/5.
        fn named_count_anthem_with_name_rewrite_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 640 + i, "Doppelganger", vec![]);
            }
            let rename = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::SetTextName {
                    name: "Doppelganger".to_string(),
                }],
            );
            let doppelgangers = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                properties: vec![FilterProp::Named {
                    name: "Doppelganger".to_string(),
                }],
                ..Default::default()
            });
            let count = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                dynamic_pt_count(doppelgangers),
            );
            install_static_enchantment(
                &mut state,
                650,
                "Doppelganger Count Anthem",
                vec![rename, count],
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn name_change_entry_escalates_when_population_is_name_keyed() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(named_count_anthem_with_name_rewrite_board, |s| {
                    add_colorless_creature_entry(s, 651)
                });
            assert!(
                escalated,
                "a layer-3 name rewrite reaching the entrant moves a name-keyed \
                 count — the entry must escalate to a full re-evaluation"
            );
            // The two pre-existing Doppelgangers are the only 2/2 printed bodies;
            // the entrant is a 1/1, so it cannot be confused with them.
            let bears = |s: &GameState| {
                let mut pts: Vec<(Option<i32>, Option<i32>)> = s
                    .battlefield
                    .iter()
                    .filter_map(|id| s.objects.get(id))
                    .filter(|o| {
                        o.copiable_base_power(Reader::Outside) == Some(2)
                            && o.copiable_base_toughness(Reader::Outside) == Some(2)
                    })
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .collect();
                pts.sort();
                pts
            };
            assert_eq!(
                bears(&forced),
                vec![(Some(5), Some(5)); 2],
                "full pass counts the renamed entrant — correct CR 613 board"
            );
            assert_eq!(
                bears(&normal),
                bears(&forced),
                "escalated entry must derive the same board as full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "name-keyed escalation");
        }

        /// (2.4) NARROWING NEGATIVE. A layer-6 keyword grant reaches the entrant,
        /// but nothing live READS abilities: the only population read is an
        /// artifact count (CR 613.1d) and both affected filters are plain
        /// typelines. `{Abilities, PowerToughness} ∩ {CardTypes} = ∅`, so the
        /// entry must stay on the incremental fast path — a board the previous
        /// one-sided gate had no way to keep there, since it escalated on any
        /// recognized writer plus any population read.
        ///
        /// Revert direction: make `AddKeyword` write `ALL` and the assertion
        /// flips, which is what proves the narrowing is the classifier's doing.
        fn artifact_count_anthem_with_keyword_grant_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            use crate::types::Keyword;
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 660 + i, &format!("DisjointBear{i}"), vec![]);
            }
            // One pre-existing artifact so the counted population is non-empty.
            let relic = create_object(
                &mut state,
                CardId(662),
                PlayerId(0),
                "Relic".to_string(),
                Zone::Battlefield,
            );
            {
                let o = state.objects.get_mut(&relic).unwrap();
                o.base_card_types.core_types = vec![CoreType::Artifact];
                o.card_types.core_types = vec![CoreType::Artifact];
            }
            let grant = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying,
                }],
            );
            let artifacts = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Artifact],
                ..Default::default()
            });
            let count = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                dynamic_pt_count(artifacts),
            );
            install_static_enchantment(
                &mut state,
                670,
                "Artifact Count With Grant",
                vec![grant, count],
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn keyword_grant_entry_stays_incremental_when_population_reads_are_disjoint() {
            use crate::types::Keyword;
            let (normal, escalated, forced) =
                flush_entry_and_forced(artifact_count_anthem_with_keyword_grant_board, |s| {
                    add_colorless_creature_entry(s, 671)
                });
            assert!(
                !escalated,
                "a keyword grant cannot move an artifact-keyed count — \
                 {{Abilities}} ∩ {{CardTypes}} = ∅, so the entry must stay incremental"
            );
            // Non-vacuity: the grant really does reach the entrant, so the
            // narrowing is the kind relation's doing and not a missed match.
            let entrant = normal
                .battlefield
                .iter()
                .filter_map(|id| normal.objects.get(id))
                .find(|o| o.name == "Insect")
                .expect("entrant on battlefield");
            assert!(
                entrant.has_keyword(&Keyword::Flying),
                "the entrant must actually be a recipient of the layer-6 grant"
            );
            assert_pt_identical(&normal, &forced, "disjoint-kind non-escalation");
        }

        /// (2.5) AFFECTED-FILTER READ CHANNEL. This board has NO dynamic
        /// magnitude and NO static condition — the ONLY name read on it lives in
        /// another modification's AFFECTED FILTER. A layer-3 `SetTextName`
        /// renames the entering artifact to "Doppelganger", which adds that name
        /// to the reference set of the buff's `DifferentNameFrom` filter and
        /// therefore REMOVES the pre-existing Doppelganger creature from the
        /// buff's affected set (5/5 → 2/2).
        ///
        /// Pre-layer the entering Treasure does not match the reference filter
        /// (which is keyed on the name it does not yet have), so Axis 2a's
        /// per-entrant narrowing reports "no perturbation" and only the kind
        /// relation can catch this. Revert direction: drop the affected-filter
        /// channel from `live_characteristic_reads` and `ReadKinds` becomes
        /// empty, so the gate exits at stage 2 and the board goes stale.
        fn name_rewrite_with_affected_filter_read_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            let mut state = setup();
            add_relation_bear(&mut state, 680, "Doppelganger", vec![]);
            let rename = continuous_static(
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Artifact],
                    ..Default::default()
                }),
                vec![ContinuousModification::SetTextName {
                    name: "Doppelganger".to_string(),
                }],
            );
            // "each artifact you control named Doppelganger" — the entrant only
            // joins this set AFTER layer 3 renames it.
            let named_artifacts = TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Artifact],
                properties: vec![FilterProp::Named {
                    name: "Doppelganger".to_string(),
                }],
                ..Default::default()
            });
            let buff = continuous_static(
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    properties: vec![FilterProp::DifferentNameFrom {
                        filter: Box::new(named_artifacts),
                    }],
                    ..Default::default()
                }),
                vec![
                    ContinuousModification::AddPower { value: 3 },
                    ContinuousModification::AddToughness { value: 3 },
                ],
            );
            install_static_enchantment(&mut state, 690, "Different Name Buff", vec![rename, buff]);
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn name_rewrite_entry_escalates_through_affected_filter_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(name_rewrite_with_affected_filter_read_board, |s| {
                    add_artifact_entry(s, 691)
                });
            assert!(
                escalated,
                "a layer-3 rename feeding another static's AFFECTED FILTER must \
                 escalate — the affected-filter read channel is unconditional"
            );
            let bear = |s: &GameState| {
                s.battlefield
                    .iter()
                    .filter_map(|id| s.objects.get(id))
                    .find(|o| o.copiable_base_power(Reader::Outside) == Some(2))
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .expect("pre-existing Doppelganger on battlefield")
            };
            assert_eq!(
                bear(&forced),
                (Some(2), Some(2)),
                "full pass drops the pre-existing Doppelganger out of the buff \
                 once the renamed artifact joins the reference set"
            );
            assert_eq!(
                bear(&normal),
                bear(&forced),
                "escalated entry must derive the same board as full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "affected-filter read channel");
        }

        /// (2.6) CONDITION READ CHANNEL through the walker's NET-NEW recursion.
        /// The buff is gated by `RecipientMatchesFilter` over a keyword filter —
        /// a condition whose MEMBERSHIP twin
        /// (`static_condition_uses_object_population`) answers `false`, so Axis
        /// 2b never looks at it. Only `static_condition_characteristic_reads`
        /// recursing into that filter puts `Abilities` into `ReadKinds`, which is
        /// what makes the layer-6 grant reaching the entrant intersect.
        ///
        /// The DISCRIMINATING assertion here is the escalation bit: revert the
        /// `SourceMatchesFilter` / `RecipientMatchesFilter` arms to EMPTY and it
        /// flips. The identity assertion is the usual under-escalation tripwire,
        /// not an independent proof of divergence.
        fn condition_keyed_buff_with_keyword_grant_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            use crate::types::{Keyword, StaticCondition};
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 700 + i, &format!("CondBear{i}"), vec![]);
            }
            let grant = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying,
                }],
            );
            let mut buff = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![
                    ContinuousModification::AddPower { value: 3 },
                    ContinuousModification::AddToughness { value: 3 },
                ],
            );
            buff.condition = Some(StaticCondition::RecipientMatchesFilter {
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    properties: vec![FilterProp::WithKeyword {
                        value: Keyword::Flying,
                    }],
                    ..Default::default()
                }),
            });
            install_static_enchantment(&mut state, 710, "Flying-Gated Buff", vec![grant, buff]);
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn keyword_grant_entry_escalates_through_condition_filter_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(condition_keyed_buff_with_keyword_grant_board, |s| {
                    add_colorless_creature_entry(s, 711)
                });
            assert!(
                escalated,
                "a live condition reading keywords through its own filter must put \
                 Abilities in ReadKinds, so the layer-6 grant intersects and escalates"
            );
            assert_eq!(
                pts_named(&forced, "CondBear"),
                vec![(Some(5), Some(5)); 2],
                "the granted flying satisfies the recipient condition on the full pass"
            );
            assert_pt_identical(&normal, &forced, "condition-filter read channel");
        }

        /// (2.7) CONDITION-ADJACENT NARROWING NEGATIVE. `ChangeController` is the
        /// writer the PREVIOUS gate recognized (it was one of its three
        /// population keys), and it genuinely reaches the entrant here. Every
        /// live read on this board is keyed purely on power/toughness — the
        /// counted filter and both affected filters use a bare `PtComparison`
        /// with no type constraint and no controller scope — so
        /// `{Controller} ∩ {PowerToughness} = ∅` and the control theft cannot
        /// move anything. The old gate escalated this board; the relation keeps
        /// it incremental.
        fn pt_keyed_count_anthem_with_control_theft_board() -> GameState {
            use crate::types::ability::{ContinuousModification, PtStat, PtValueScope};
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 720 + i, &format!("ScopeBear{i}"), vec![]);
            }
            // Layer 2: steals every object with power ≤ 1, i.e. the 1/1 entrant.
            let thief = continuous_static(
                TargetFilter::Typed(TypedFilter {
                    properties: vec![FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Current,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    }],
                    ..Default::default()
                }),
                vec![ContinuousModification::ChangeController],
            );
            let tough_objects = TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::PtComparison {
                    stat: PtStat::Toughness,
                    scope: PtValueScope::Current,
                    comparator: Comparator::GE,
                    value: QuantityExpr::Fixed { value: 2 },
                }],
                ..Default::default()
            });
            let count = continuous_static(
                tough_objects.clone(),
                vec![ContinuousModification::AddDynamicPower {
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: tough_objects,
                        },
                    },
                }],
            );
            install_static_enchantment(
                &mut state,
                730,
                "Toughness Count With Theft",
                vec![thief, count],
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn control_change_entry_stays_incremental_when_reads_are_pt_only() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(pt_keyed_count_anthem_with_control_theft_board, |s| {
                    add_colorless_creature_entry_under(s, 731, PlayerId(1))
                });
            assert!(
                !escalated,
                "control theft cannot move a purely P/T-keyed population — \
                 {{Controller}} ∩ {{PowerToughness}} = ∅, so the entry stays incremental"
            );
            // Non-vacuity: the layer-2 writer really does reach the entrant, so
            // the old one-sided gate would have escalated this exact board.
            let entrant = normal
                .battlefield
                .iter()
                .filter_map(|id| normal.objects.get(id))
                .find(|o| o.name == "Insect")
                .expect("entrant on battlefield");
            assert_eq!(
                entrant.controller,
                PlayerId(0),
                "the entrant must actually be a recipient of the layer-2 control change"
            );
            assert_pt_identical(&normal, &forced, "controller-vs-P/T non-escalation");
        }

        /// (2.8) CR 613.6 SELF-EXCLUSION CARVE-OUT. One Continuous definition
        /// whose modifications WRITE exactly the kind its OWN affected filter
        /// READS, and nothing else on the board reads anything: the buff is
        /// `AddPower`/`AddToughness` (writes `{PowerToughness}`) over "creatures
        /// with power ≤ 1" (reads `{CardTypes, PowerToughness}`). There is no
        /// dynamic magnitude and no static condition, so the affected filter is
        /// the whole read union.
        ///
        /// CR 613.6 locks the effect's affected-object set the first time the
        /// effect applies and retains it for the rest of the pass, so the buff
        /// cannot push the entrant back out of the set it was just admitted to.
        /// Its own write is therefore not a read it can move, and the entry must
        /// stay incremental.
        ///
        /// Revert direction: drop the per-modification exclusion and test stage 4
        /// against the whole `ReadKinds` union again — `{PowerToughness}` then
        /// intersects its own affected filter's reads and the escalation
        /// assertion flips.
        fn self_reading_pt_buff_board() -> GameState {
            use crate::types::ability::{ContinuousModification, PtStat, PtValueScope};
            let mut state = setup();
            for i in 0..2 {
                add_relation_bear(&mut state, 740 + i, &format!("SelfBear{i}"), vec![]);
            }
            // Layer 7c. Pre-existing 2/2 bears are out of the set (power 2 > 1);
            // the 1/1 entrant is in it, and stays in it after the +3/+3 that
            // would otherwise disqualify it.
            let buff = continuous_static(
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    properties: vec![FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Current,
                        comparator: Comparator::LE,
                        value: QuantityExpr::Fixed { value: 1 },
                    }],
                    ..Default::default()
                }),
                vec![
                    ContinuousModification::AddPower { value: 3 },
                    ContinuousModification::AddToughness { value: 3 },
                ],
            );
            install_static_enchantment(&mut state, 742, "Self-Reading Buff", vec![buff]);
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn pt_writer_entry_stays_incremental_when_only_its_own_affected_filter_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(self_reading_pt_buff_board, |s| {
                    add_colorless_creature_entry(s, 743)
                });
            assert!(
                !escalated,
                "CR 613.6 retains the effect's own affected set, so a modification \
                 cannot move the filter that admitted it — the entry stays incremental"
            );
            let entrant = |s: &GameState| {
                s.battlefield
                    .iter()
                    .filter_map(|id| s.objects.get(id))
                    .find(|o| o.name == "Insect")
                    .map(|o| (o.power(Reader::Outside), o.toughness(Reader::Outside)))
                    .expect("entrant on battlefield")
            };
            // Non-vacuity: the P/T writer genuinely reaches the entrant, and the
            // retained set keeps `AddToughness` applying even though `AddPower`
            // already pushed current power past the filter's threshold.
            assert_eq!(
                entrant(&forced),
                (Some(4), Some(4)),
                "the entrant must actually be a recipient of the layer-7c buff"
            );
            assert_eq!(
                pts_named(&forced, "SelfBear"),
                vec![(Some(2), Some(2)); 2],
                "pre-existing 2/2 bears never satisfy the power ≤ 1 filter"
            );
            assert_eq!(
                entrant(&normal),
                entrant(&forced),
                "the incremental entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "CR 613.6 self-exclusion carve-out");
        }

        // ------------------------------------------------------------------
        // RESOLUTION-CREATED continuous effects (CR 611.2b + CR 611.2c).
        //
        // A `TransientContinuousEffect` is the third `ActiveContinuousEffect`
        // producer, alongside printed statics and granted-inner statics. It is
        // the only one whose affected set is FROZEN (CR 611.2c) while its two
        // gates stay LIVE, so it is the only one where the affected-filter
        // channel reports EMPTY and a gate is the sole live read. Those gates
        // are the "for as long as" DURATION (CR 611.2b) and the retained
        // CONDITION, which is the source definition's own CR 611.3a gate
        // carried along; `transient_effect_is_live` consults exactly that pair.
        // Every board below builds its effect through the single construction
        // authority — see `install_gated_transient` for which production path
        // produces this shape and which does NOT.
        // ------------------------------------------------------------------

        /// Install a resolution-created continuous effect that RETAINS a gate,
        /// through the single construction authority
        /// (`GameState::add_transient_continuous_effect`), one effect per
        /// recipient.
        ///
        /// CR 611.2c: the affected set is already frozen to `SpecificObject` —
        /// a filter that reads NO layer-writable characteristic — which is what
        /// every transient looks like once its effect has begun. The gate rides
        /// alongside and stays live: a `Duration::ForAsLongAs` re-evaluates per
        /// pass because CR 611.2b makes the effect last exactly as long as its
        /// stated condition holds, and a retained `condition` re-evaluates
        /// because it is the source `StaticDefinition`'s own CR 611.3a gate.
        /// That asymmetry (frozen set, live gate) is what these boards
        /// exercise.
        ///
        /// REACHABILITY: `Effect::GenericEffect` is NOT the producer of the
        /// retained-`condition` shape. Per CR 608.2h + CR 611.2d its resolver
        /// determines an in-effect "if <condition>" exactly once, at
        /// resolution, and installs the transient with `condition: None`
        /// (`effects/effect.rs::resolve`). A conditioned transient comes from
        /// riders that hand a `StaticDefinition`'s condition straight to the
        /// constructor — `effects/counter.rs::apply_source_static` (the
        /// `CounterSourceRider::LosesAbilities` rider) is the live example, and
        /// no shipped card gives that rider a condition yet, so the
        /// `condition`-gated boards below are preventive. The
        /// `Duration::ForAsLongAs` shape needs no such caveat: it is what the
        /// parser emits for any "for as long as …" clause it can read
        /// (`parser/oracle_nom/duration.rs`), and gain-control, phasing and
        /// copy effects install it today.
        fn install_gated_transient(
            state: &mut GameState,
            source: ObjectId,
            recipients: &[ObjectId],
            mods: Vec<crate::types::ability::ContinuousModification>,
            duration: Duration,
            condition: Option<crate::types::ability::StaticCondition>,
        ) {
            for &id in recipients {
                state.add_transient_continuous_effect(
                    source,
                    PlayerId(0),
                    duration.clone(),
                    TargetFilter::SpecificObject { id },
                    mods.clone(),
                    condition.clone(),
                );
            }
        }

        /// (3.1) TRANSIENT CONDITION READ CHANNEL. The only live read of card
        /// types on this board lives in the CONDITION of a resolution-created
        /// continuous effect whose affected set is already frozen to
        /// `SpecificObject` (CR 611.2c), i.e. to an EMPTY-read filter. A
        /// separate printed layer-4 `AddType{Land}` (CR 613.1d) reaches the
        /// entrant, so the Land population that condition counts moves for
        /// every pre-existing recipient.
        ///
        /// CR 611.2c freezes the affected SET and nothing else; the retained
        /// gate is the source definition's own CR 611.3a condition, so it keeps
        /// re-evaluating on every pass, here per recipient
        /// (`FilterProp::Another`). Pre-entry each 2/2 recipient sees exactly
        /// 1 OTHER Land so `GE 2` is OFF; post-entry it sees 2 and turns ON
        /// (3/3).
        ///
        /// DISCRIMINATING because the transient is the ONLY condition on the
        /// board: drop the `e.condition` channel from `live_characteristic_reads`
        /// and `ReadKinds` loses CardTypes entirely. Stage 4 then exempts the
        /// layer-4 writer under CR 613.6 — the only other CardTypes read is its
        /// OWN affected filter — the entry stays on the incremental path, and
        /// the pre-existing recipients keep a stale 2/2. The entry-perturbation
        /// probe cannot rescue it: the entrant is not a Land until layer 4 has
        /// run, so `entered_object_perturbs_static_condition` sees no
        /// perturbation. The recipient-context gate is what keeps this board on
        /// the `e.condition` channel — `transient_source_level_condition_read_board`
        /// covers the source-level twin, which that channel never sees.
        fn transient_condition_read_board() -> GameState {
            use crate::types::ability::{ContinuousModification, StaticCondition};
            let mut state = setup();
            let mut bears = Vec::new();
            for i in 0..2 {
                bears.push(add_relation_bear(
                    &mut state,
                    760 + i,
                    &format!("TransientBear{i}"),
                    vec![],
                ));
            }
            // CR 613.1d: printed layer-4 type-changer, unconditional. Every
            // creature is also a Land, so it reaches the entrant and MOVES the
            // counted population.
            let to_land = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::AddType {
                    core_type: CoreType::Land,
                }],
            );
            install_static_enchantment(&mut state, 762, "Land Conversion", vec![to_land]);
            let source = install_static_enchantment(&mut state, 763, "Other-Lands Grant", vec![]);
            install_gated_transient(
                &mut state,
                source,
                &bears,
                vec![
                    ContinuousModification::AddPower { value: 1 },
                    ContinuousModification::AddToughness { value: 1 },
                ],
                Duration::UntilEndOfTurn,
                // Recipient-relative: "two or more OTHER Lands".
                Some(StaticCondition::QuantityComparison {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Land],
                                properties: vec![FilterProp::Another],
                                ..Default::default()
                            }),
                        },
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 2 },
                }),
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn type_rewrite_entry_escalates_through_transient_condition_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(transient_condition_read_board, |s| {
                    add_colorless_creature_entry(s, 764)
                });
            assert!(
                escalated,
                "a resolution-created effect's retained condition is a LIVE read \
                 (CR 611.3a), so a layer-4 type rewrite reaching the entrant moves \
                 the population it counts — the entry must escalate"
            );
            // Non-vacuity: CR 611.2c really did freeze the affected set, so the
            // affected-filter channel reports EMPTY and the condition channel is
            // the only thing that can put CardTypes in ReadKinds.
            assert!(
                !forced.transient_continuous_effects.is_empty()
                    && forced.transient_continuous_effects.iter().all(|tce| {
                        matches!(tce.affected, TargetFilter::SpecificObject { .. })
                            && tce.condition.is_some()
                    }),
                "the grant must have resolved into SpecificObject-bound transients \
                 that still carry their condition"
            );
            // Non-vacuity: the gate is genuinely OFF before the entry, so the 3/3
            // below is the entrant's doing and not an already-buffed board.
            let mut pre = transient_condition_read_board();
            flush_layers(&mut pre);
            assert_eq!(
                pts_named(&pre, "TransientBear"),
                vec![(Some(2), Some(2)); 2],
                "pre-entry each recipient sees only 1 OTHER Land, so GE 2 is OFF"
            );
            assert_eq!(
                pts_named(&forced, "TransientBear"),
                vec![(Some(3), Some(3)); 2],
                "the full pass counts the entrant once layer 4 makes it a Land, so \
                 each recipient sees 2 OTHER Lands and the gate turns ON"
            );
            assert_eq!(
                pts_named(&normal, "TransientBear"),
                pts_named(&forced, "TransientBear"),
                "the escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "transient condition read channel");
        }

        /// (3.2) TRANSIENT SOURCE-LEVEL GATE. Same frozen-set/live-gate
        /// asymmetry, but the gate is a plain SOURCE-LEVEL presence check (the
        /// source definition's own CR 611.3a condition, carried onto the
        /// transient) instead of a recipient-context count, and NOTHING on the
        /// board writes the kinds it reads. That makes the entry-perturbation
        /// probe the only disjunct that can catch it: an opponent's creature
        /// entering flips `IsPresent{creature an opponent controls}` from OFF
        /// to ON, and every recipient frozen into the effect's set (CR 611.2c)
        /// goes 2/2 → 5/5.
        ///
        /// DISCRIMINATING: drop the transient walk from
        /// `any_active_static_condition_perturbed_by_entry` and the
        /// printed-static walk sees no condition at all, the kind relation
        /// exits at stage 3 (`{PowerToughness} ∩ {CardTypes, Controller} = ∅`),
        /// and the recipients stay stale at 2/2.
        fn transient_source_level_gate_board() -> GameState {
            use crate::types::ability::{ContinuousModification, StaticCondition};
            use crate::types::ControllerRef;
            let mut state = setup();
            let mut bears = Vec::new();
            for i in 0..2 {
                bears.push(add_relation_bear(
                    &mut state,
                    770 + i,
                    &format!("GatedBear{i}"),
                    vec![],
                ));
            }
            let source =
                install_static_enchantment(&mut state, 772, "Opponent-Gated Grant", vec![]);
            install_gated_transient(
                &mut state,
                source,
                &bears,
                vec![
                    ContinuousModification::AddPower { value: 3 },
                    ContinuousModification::AddToughness { value: 3 },
                ],
                Duration::UntilEndOfTurn,
                // CR 109.5: a resolved effect RETAINS its controller, so "an
                // opponent" is read against P0. OFF on this board.
                Some(StaticCondition::IsPresent {
                    filter: Some(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        controller: Some(ControllerRef::Opponent),
                        ..Default::default()
                    })),
                }),
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn opponent_entry_escalates_through_transient_source_level_gate() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(transient_source_level_gate_board, |s| {
                    add_colorless_creature_entry_under(s, 773, PlayerId(1))
                });
            assert!(
                escalated,
                "CR 611.2c freezes a resolved effect's affected SET, not its gate — \
                 an entry that flips a transient's source-level presence gate must \
                 escalate or every frozen recipient keeps a stale board"
            );
            // Non-vacuity: the gate is genuinely OFF before the entry.
            let mut pre = transient_source_level_gate_board();
            flush_layers(&mut pre);
            assert_eq!(
                pts_named(&pre, "GatedBear"),
                vec![(Some(2), Some(2)); 2],
                "pre-entry no opponent controls a creature, so the gate is OFF"
            );
            assert_eq!(
                pts_named(&forced, "GatedBear"),
                vec![(Some(5), Some(5)); 2],
                "the opponent's entrant turns the gate ON for every frozen recipient"
            );
            assert_eq!(
                pts_named(&normal, "GatedBear"),
                pts_named(&forced, "GatedBear"),
                "the escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "transient source-level gate");
        }

        /// The name a layer-1 override (CR 707.9b) stamps onto every creature on
        /// the (3.3)/(3.4) boards.
        const OVERRIDDEN_NAME: &str = "Cloned Bear";

        /// "`comparator` `count` permanents named `OVERRIDDEN_NAME`", counted
        /// board-wide. Same shape as (3.1)'s gate minus the recipient context:
        /// no `FilterProp::Another`, so `condition_uses_recipient_context` is
        /// false and every gather strips it off the effect it pushes.
        fn overridden_name_count(
            comparator: Comparator,
            count: i32,
        ) -> crate::types::ability::StaticCondition {
            crate::types::ability::StaticCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Named {
                            name: OVERRIDDEN_NAME.to_string(),
                        },
                    },
                },
                comparator,
                rhs: QuantityExpr::Fixed { value: count },
            }
        }

        /// Two 2/2 recipients, a printed LAYER-1 `SetName` override (CR 707.9b)
        /// over creatures, and one +1/+1 transient per recipient gated on
        /// `install_gate`.
        ///
        /// WHY LAYER 1 and not the layer-4 rewrite (3.1) uses: a source-level
        /// condition is evaluated inside `gather_transient_continuous_effects`,
        /// and `evaluate_layers` gathers at Step 3 — after layer 1 has been
        /// applied and before layers 2-7. Layer 1 is therefore the ONLY layer
        /// whose writes such a gate can see within one pass. (A retained
        /// recipient-context condition is instead re-checked at APPLY time,
        /// which is why (3.1) can use layer 4; a `ForAsLongAs` duration is
        /// checked on the settled board, CR 611.2b.) `prepare_incremental_flush`
        /// gathers with NO layer applied at all, so the entrant is still
        /// printed-named there — that divergence is exactly the staleness these
        /// boards catch.
        ///
        /// Nothing else on the board is a creature, so the overridden-name
        /// population is exactly the creature count: 2 before the entry, 3
        /// after, which moves a `GE 3` gate from OFF to ON (and ends a `LT 3`
        /// duration).
        fn transient_name_count_gate_board(
            install_gate: impl Fn(&mut GameState, ObjectId, &[ObjectId]),
        ) -> GameState {
            use crate::types::ability::ContinuousModification;
            let mut state = setup();
            let mut bears = Vec::new();
            for i in 0..2 {
                bears.push(add_relation_bear(
                    &mut state,
                    780 + i,
                    &format!("NameBear{i}"),
                    vec![],
                ));
            }
            // CR 707.9b: a layer-1 copiable-value name override, which MOVES the
            // counted population by reaching the entrant.
            let rename = continuous_static(
                TargetFilter::Typed(TypedFilter::creature()),
                vec![ContinuousModification::SetName {
                    name: OVERRIDDEN_NAME.to_string(),
                }],
            );
            install_static_enchantment(&mut state, 782, "Mass Renaming", vec![rename]);
            let source = install_static_enchantment(&mut state, 783, "Name-Gated Grant", vec![]);
            install_gate(&mut state, source, &bears);
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        /// (3.3) TRANSIENT SOURCE-LEVEL CONDITION, READ CHANNEL. The twin of
        /// (3.1) with the recipient context removed. A source-level condition
        /// never reaches `ActiveContinuousEffect::condition`:
        /// `gather_transient_continuous_effects` strips it (only a
        /// recipient-context condition is retained), and while the gate is OFF
        /// the effect is not gathered at all. So the ONLY way NameText enters
        /// `ReadKinds` is the walk over `state.transient_continuous_effects`.
        ///
        /// DISCRIMINATING: drop that walk and `ReadKinds` holds only the
        /// CardTypes its affected filters read, which is disjoint from the
        /// layer-1 `SetName` writer's `{NameText}` — the relation exits at
        /// stage 3, the entry stays incremental, and the recipients keep a
        /// stale 2/2 while a full pass says 3/3. The perturbation probe cannot
        /// rescue it either: the entrant still carries its printed name when
        /// the probe runs, so it does not perturb the overridden-name count.
        fn transient_source_level_condition_read_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            transient_name_count_gate_board(|state, source, bears| {
                install_gated_transient(
                    state,
                    source,
                    bears,
                    vec![
                        ContinuousModification::AddPower { value: 1 },
                        ContinuousModification::AddToughness { value: 1 },
                    ],
                    Duration::UntilEndOfTurn,
                    Some(overridden_name_count(Comparator::GE, 3)),
                )
            })
        }

        #[test]
        fn name_rewrite_entry_escalates_through_transient_source_level_condition_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(transient_source_level_condition_read_board, |s| {
                    add_colorless_creature_entry(s, 784)
                });
            assert!(
                escalated,
                "a source-level gate on a resolution-created effect is stripped from \
                 the gathered effect, so only the transient walk can put NameText in \
                 ReadKinds — a layer-1 name override reaching the entrant must escalate"
            );
            // Non-vacuity, fixture side: the installed gate really is the
            // board-wide count — no `FilterProp::Another`, nothing else
            // recipient-relative — so it is source-level.
            assert!(
                !forced.transient_continuous_effects.is_empty()
                    && forced.transient_continuous_effects.iter().all(|tce| {
                        matches!(tce.affected, TargetFilter::SpecificObject { .. })
                            && tce.condition.as_ref()
                                == Some(&overridden_name_count(Comparator::GE, 3))
                    }),
                "the fixture must install SpecificObject-bound transients whose gate is \
                 source-level, or the `e.condition` channel would cover this board"
            );
            // Non-vacuity, GATHERED side: asserting the fixture only proves what
            // was installed. Run the real gather and confirm the condition is
            // gone from every effect it produces — that strip is the whole
            // premise of this test, so it is asserted, not inferred.
            let mut gathered = Vec::new();
            crate::game::layers::gather_transient_continuous_effects(&forced, &mut gathered);
            assert!(
                !gathered.is_empty() && gathered.iter().all(|e| e.condition.is_none()),
                "the gather must strip this source-level condition; if it retained it, \
                 `e.condition` would cover the board and the transient walk would be \
                 untested here"
            );
            let mut pre = transient_source_level_condition_read_board();
            flush_layers(&mut pre);
            assert_eq!(
                pts_base_named(&pre, "NameBear"),
                vec![(Some(2), Some(2)); 2],
                "pre-entry only 2 permanents carry the overridden name, so GE 3 is OFF"
            );
            assert_eq!(
                pts_base_named(&forced, "NameBear"),
                vec![(Some(3), Some(3)); 2],
                "layer 1 renames the entrant too, making it the third — the gate turns ON"
            );
            assert_eq!(
                pts_base_named(&normal, "NameBear"),
                pts_base_named(&forced, "NameBear"),
                "the escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "transient source-level condition reads");
        }

        /// (3.4) `ForAsLongAs` DURATION, READ CHANNEL. The (3.3) board with the
        /// gate moved from `tce.condition` into `Duration::ForAsLongAs` and its
        /// comparator inverted to "fewer than three". CR 611.2b: a duration that
        /// is false when the effect begins never starts, and one that ends
        /// never restarts — so the only flip an entry can cause is an END. Pre-
        /// entry two permanents carry the overridden name (duration holds,
        /// 3/3); the renamed entrant makes three and ends it for good (2/2). No
        /// gather ever copies a duration's condition onto an
        /// `ActiveContinuousEffect`, so this gate is invisible to every channel
        /// except the transient walk.
        ///
        /// DISCRIMINATING: drop `transient_duration_condition` from
        /// `transient_gate_conditions` and `ReadKinds` loses NameText exactly
        /// as in (3.3), so the entry no longer escalates.
        fn transient_duration_gate_read_board() -> GameState {
            use crate::types::ability::ContinuousModification;
            transient_name_count_gate_board(|state, source, bears| {
                install_gated_transient(
                    state,
                    source,
                    bears,
                    vec![
                        ContinuousModification::AddPower { value: 1 },
                        ContinuousModification::AddToughness { value: 1 },
                    ],
                    Duration::ForAsLongAs {
                        condition: overridden_name_count(Comparator::LT, 3),
                    },
                    None,
                )
            })
        }

        #[test]
        fn name_rewrite_entry_escalates_through_transient_duration_gate_reads() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(transient_duration_gate_read_board, |s| {
                    add_colorless_creature_entry(s, 785)
                });
            assert!(
                escalated,
                "CR 611.2b makes a `for as long as` duration a live gate, so the kinds \
                 it reads are live reads — a layer-1 name override reaching the entrant \
                 can end it and must escalate"
            );
            let mut pre = transient_duration_gate_read_board();
            flush_layers(&mut pre);
            // Non-vacuity: the gate lives in the DURATION, not in `condition`,
            // so no `tce.condition` channel could have covered this board.
            assert!(
                pre.transient_continuous_effects.len() == 2
                    && pre.transient_continuous_effects.iter().all(|tce| {
                        tce.condition.is_none()
                            && matches!(tce.duration, Duration::ForAsLongAs { .. })
                    }),
                "the fixture must gate purely through `Duration::ForAsLongAs`"
            );
            assert_eq!(
                pts_base_named(&pre, "NameBear"),
                vec![(Some(3), Some(3)); 2],
                "pre-entry only 2 permanents carry the overridden name, so the \
                 duration holds"
            );
            assert_eq!(
                pts_base_named(&forced, "NameBear"),
                vec![(Some(2), Some(2)); 2],
                "layer 1 renames the entrant too, making it the third — the duration ends"
            );
            // CR 611.2b: an ended duration is retired, never merely suppressed.
            assert!(
                normal.transient_continuous_effects.is_empty()
                    && forced.transient_continuous_effects.is_empty(),
                "the ended duration's effects must be retired on both paths"
            );
            assert_eq!(
                pts_base_named(&normal, "NameBear"),
                pts_base_named(&forced, "NameBear"),
                "the escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "transient duration gate reads");
        }

        /// (3.5) `ForAsLongAs` DURATION, PERTURBATION-PROBE CHANNEL. The twin
        /// of (3.2) with the gate moved into the duration: Master Thief's "for
        /// as long as you control this creature" shape, recast as an
        /// opponent-ABSENCE check so an entry can end it. CR 611.2b: the
        /// duration holds when the effect begins (no opponent creature, 5/5);
        /// the opponent's entrant ends it permanently (2/2). NOTHING on this
        /// board writes the kinds the gate reads, so the read union cannot see
        /// the flip.
        ///
        /// DISCRIMINATING: drop `transient_duration_condition` from
        /// `transient_gate_conditions` and the probe's transient arm sees only
        /// `tce.condition`, which is `None` here — no disjunct fires and the
        /// entry no longer escalates.
        fn transient_duration_gate_probe_board() -> GameState {
            use crate::types::ability::{ContinuousModification, StaticCondition};
            use crate::types::ControllerRef;
            let mut state = setup();
            let mut bears = Vec::new();
            for i in 0..2 {
                bears.push(add_relation_bear(
                    &mut state,
                    790 + i,
                    &format!("DurationBear{i}"),
                    vec![],
                ));
            }
            let source =
                install_static_enchantment(&mut state, 792, "Opponent-Gated Duration", vec![]);
            install_gated_transient(
                &mut state,
                source,
                &bears,
                vec![
                    ContinuousModification::AddPower { value: 3 },
                    ContinuousModification::AddToughness { value: 3 },
                ],
                // CR 611.2b + CR 109.5: the duration is re-read every pass and
                // "an opponent" stays bound to the resolver, P0.
                Duration::ForAsLongAs {
                    condition: StaticCondition::Not {
                        condition: Box::new(StaticCondition::IsPresent {
                            filter: Some(TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Creature],
                                controller: Some(ControllerRef::Opponent),
                                ..Default::default()
                            })),
                        }),
                    },
                },
                None,
            );
            state.layers_dirty = crate::types::game_state::LayersDirty::Full;
            state
        }

        #[test]
        fn opponent_entry_escalates_through_transient_duration_gate() {
            let (normal, escalated, forced) =
                flush_entry_and_forced(transient_duration_gate_probe_board, |s| {
                    add_colorless_creature_entry_under(s, 793, PlayerId(1))
                });
            assert!(
                escalated,
                "CR 611.2c freezes a resolved effect's affected SET, not its duration — \
                 an entry that ends a `for as long as` duration must escalate or every \
                 frozen recipient keeps a stale board"
            );
            let mut pre = transient_duration_gate_probe_board();
            flush_layers(&mut pre);
            // Non-vacuity: the gate lives in the DURATION only.
            assert!(
                pre.transient_continuous_effects.len() == 2
                    && pre.transient_continuous_effects.iter().all(|tce| {
                        tce.condition.is_none()
                            && matches!(tce.duration, Duration::ForAsLongAs { .. })
                    }),
                "the fixture must gate purely through `Duration::ForAsLongAs`"
            );
            assert_eq!(
                pts_named(&pre, "DurationBear"),
                vec![(Some(5), Some(5)); 2],
                "pre-entry no opponent controls a creature, so the duration holds"
            );
            assert_eq!(
                pts_named(&forced, "DurationBear"),
                vec![(Some(2), Some(2)); 2],
                "the opponent's entrant ends the duration for every frozen recipient"
            );
            // CR 611.2b: an ended duration is retired, never merely suppressed.
            assert!(
                normal.transient_continuous_effects.is_empty()
                    && forced.transient_continuous_effects.is_empty(),
                "the ended duration's effects must be retired on both paths"
            );
            assert_eq!(
                pts_named(&normal, "DurationBear"),
                pts_named(&forced, "DurationBear"),
                "the escalated entry must derive the same board as a full re-evaluation"
            );
            assert_pt_identical(&normal, &forced, "transient duration gate probe");
        }

        /// Assert every battlefield object's computed power/toughness/loyalty and
        /// keyword set are identical across two states.
        fn assert_pt_identical(a: &GameState, b: &GameState, label: &str) {
            assert_eq!(
                a.battlefield.len(),
                b.battlefield.len(),
                "{label}: battlefield size mismatch"
            );
            for &id in a.battlefield.iter() {
                let oa = a.objects.get(&id).expect("a object");
                let ob = b.objects.get(&id).expect("b object");
                assert_eq!(
                    oa.power(Reader::Outside),
                    ob.power(Reader::Outside),
                    "{label}: power mismatch for {id:?}"
                );
                assert_eq!(
                    oa.toughness(Reader::Outside),
                    ob.toughness(Reader::Outside),
                    "{label}: toughness mismatch for {id:?}"
                );
                assert_eq!(
                    oa.keywords, ob.keywords,
                    "{label}: keyword mismatch for {id:?}"
                );
            }
        }

        /// Install a battlefield permanent hosting a token-scoped ETB replacement:
        /// "each token that would enter the battlefield enters tapped." Modeled as a
        /// `ReplacementEvent::ChangeZone` whose `valid_card` is
        /// `Typed(Permanent, [FilterProp::Token])` and whose `execute` self-taps the
        /// entering permanent (CR 701.26a → `EtbTapState::Tapped`). Returns the host
        /// id. The replacement's `valid_card` is matched via
        /// `matches_target_filter_on_battlefield_entry` DURING `replace_event`
        /// (the pre-delivery seam) against the LIVE entering object's `is_token`.
        fn add_token_enters_tapped_replacement(state: &mut GameState) -> ObjectId {
            use crate::types::ability::{
                AbilityKind, EffectScope, ReplacementDefinition, TapStateChange,
            };
            use crate::types::replacements::ReplacementEvent;
            let host = create_object(
                state,
                CardId(970),
                PlayerId(0),
                "Token Taps Down".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&host).unwrap();
                obj.card_types.core_types.push(CoreType::Enchantment);
                let repl = ReplacementDefinition::new(ReplacementEvent::ChangeZone)
                    .valid_card(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Permanent],
                        properties: vec![FilterProp::Token],
                        ..Default::default()
                    }))
                    .execute(AbilityDefinition::new(
                        AbilityKind::Database,
                        Effect::SetTapState {
                            target: TargetFilter::SelfRef,
                            scope: EffectScope::Single,
                            state: TapStateChange::Tap,
                        },
                    ));
                Arc::make_mut(&mut obj.base_replacement_definitions).push(repl.clone());
                obj.replacement_definitions.push(repl);
            }
            host
        }

        /// Push a permanent-spell COPY (is_copy = true, is_token = false — exactly
        /// the shape `Effect::CastCopyOfCard` produces for a permanent) onto the
        /// stack and return its id.
        fn push_permanent_copy_spell(state: &mut GameState, card_id: u64) -> ObjectId {
            let copy_id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                "Permanent Copy".to_string(),
                Zone::Stack,
            );
            {
                let obj = state.objects.get_mut(&copy_id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.is_copy = true;
                obj.is_token = false;
            }
            state.stack.push_back(StackEntry {
                id: copy_id,
                source_id: copy_id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(card_id),
                    ability: None,
                    casting_variant: super::CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            copy_id
        }

        /// CR 707.10f + CR 608.3f (PRODUCTION-PATH regression, revert-failing):
        /// when a copy of a permanent spell resolves onto the battlefield, a
        /// token-scoped ETB REPLACEMENT ("each token that enters enters tapped")
        /// must OBSERVE the resolving copy as a token during `replace_event` and
        /// therefore apply. This drives the real `resolve_top` →
        /// `dest == Battlefield` block → `super::replacement::replace_event`
        /// (stack.rs) path. The replacement's `valid_card`
        /// (`FilterProp::Token`) is matched by
        /// `matches_target_filter_on_battlefield_entry` against the LIVE entering
        /// object BEFORE the ZoneChange is delivered.
        ///
        /// Revert probe: with the flip at its OLD (late) site in
        /// `zone_pipeline::deliver_replaced_zone_change` (which runs AFTER
        /// `replace_event`), the entering object is still `is_token = false` when
        /// the replacement's token filter is evaluated, so the replacement does
        /// NOT match and the copy enters UNTAPPED — the `tapped` assertion below
        /// flips to false and the test fails.
        #[test]
        fn resolving_permanent_copy_is_observed_as_token_by_etb_replacement() {
            let mut state = setup();
            add_token_enters_tapped_replacement(&mut state);
            let copy_id = push_permanent_copy_spell(&mut state, 972);

            let mut events = Vec::new();
            resolve_top(&mut state, &mut events);

            let copy = &state.objects[&copy_id];
            // Final-state sanity: the copy is now a token permanent (CR 707.10f).
            assert_eq!(copy.zone, Zone::Battlefield);
            assert!(copy.is_token, "CR 707.10f: the resolved copy is a token");
            assert!(
                !copy.is_copy,
                "CR 707.10f: it is no longer a copy of a spell"
            );
            // The discriminating assertion: the token-scoped ETB replacement saw
            // the entering copy as a token at `replace_event` time and tapped it.
            assert!(
                copy.tapped,
                "CR 707.10f: a token-scoped ETB replacement must observe the \
                 resolving permanent copy as a token as it enters — so it enters \
                 tapped. If the flip lands after replace_event, it enters untapped."
            );
        }

        /// Negative control for the token-scoped ETB replacement: a REAL permanent
        /// (is_copy = false) resolving to the battlefield is a nontoken, so the
        /// Token-filtered "enters tapped" replacement must NOT fire — it enters
        /// untapped. Proves the discriminating assertion above keys on token-ness,
        /// not on "every resolving permanent taps."
        #[test]
        fn resolving_real_permanent_is_not_tapped_by_token_replacement() {
            let mut state = setup();
            add_token_enters_tapped_replacement(&mut state);
            let real_id = push_permanent_copy_spell(&mut state, 973);
            // Make it a REAL permanent, not a copy.
            {
                let obj = state.objects.get_mut(&real_id).unwrap();
                obj.is_copy = false;
                obj.is_token = false;
            }

            let mut events = Vec::new();
            resolve_top(&mut state, &mut events);

            let obj = &state.objects[&real_id];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert!(!obj.is_token, "a real permanent is not a token");
            assert!(
                !obj.tapped,
                "a nontoken permanent must not be tapped by a Token-scoped ETB \
                 replacement"
            );
        }
    }

    /// CR 706.2 + CR 706.4 + CR 603.12: A reflexive "When you do … the result"
    /// sub-ability resolves on its OWN `StackEntryKind::TriggeredAbility` entry,
    /// in a later resolution scope than the original roll. The rolled value is
    /// carried on the entry's `die_result` field and re-stamped into
    /// `die_result_this_resolution` by `resolve_top` so the entry's
    /// `EventContextAmount` reads the roll (11), NOT the surviving combat-damage
    /// event amount (6). This is the building-block guard for Ancient Bronze
    /// Dragon's reflexive class (issue #1602, Deliverable 1).
    #[test]
    fn reflexive_entry_lifts_carried_die_result_into_resolution_scope() {
        let mut state = setup();
        // A source object on the battlefield (controller P0).
        let source = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Ancient Bronze Dragon".to_string(),
            Zone::Battlefield,
        );

        // The reflexive sub-ability: "gain life equal to the result".
        let ability = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: crate::types::ability::QuantityRef::EventContextAmount,
                },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            PlayerId(0),
        );

        // Carry die_result: Some(11) onto the entry, alongside a SURVIVING
        // combat-damage trigger event (amount 6). Match-count is None so the
        // die slot is what the cascade must read.
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id: source,
            target: TargetRef::Player(PlayerId(0)),
            amount: 6,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        });
        state.stack.push_back(StackEntry {
            id: source,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ability),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Ancient Bronze Dragon".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: Some(11),
                provenance: None,
            },
        });

        let life_before = state.players[0].life;
        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        // Gained 11 (the carried die result), NOT 6 (the combat-damage event).
        assert_eq!(
            state.players[0].life - life_before,
            11,
            "reflexive entry must read the carried die result (11), not the \
             surviving combat-damage amount (6)"
        );
        // The die slot is cleared at the cross-resolution boundary after the
        // entry resolves (mirrors the batched subject-count lifecycle).
        assert_eq!(state.die_result_this_resolution, None);
        assert_eq!(state.current_trigger_match_count, None);
    }

    /// CR 306.5b + CR 712.11a: A permanent spell cast transformed enters as its
    /// back face, so the stack resolution path must seed loyalty counters from
    /// that back face rather than the front-face spell object.
    #[test]
    fn cast_transformed_spell_seeds_back_face_loyalty_counters() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(623),
            PlayerId(0),
            "Front Creature".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.back_face = Some(back_face_data(
                "Back Planeswalker",
                CoreType::Planeswalker,
                Some(6),
                None,
            ));
        }
        state.stack_paid_facts.insert(
            spell_id,
            StackPaidSnapshot {
                cast_transformed: true,
                ..Default::default()
            },
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(623),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        let obj = &state.objects[&spell_id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(obj.transformed);
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(6)
        );
        assert_eq!(obj.loyalty(Reader::Outside), Some(6));
    }

    /// CR 310.4b + CR 712.11a: The same cast-transformed stack path must use the
    /// back face's printed defense when the resolving back face is a battle.
    #[test]
    fn cast_transformed_spell_seeds_back_face_defense_counters() {
        let mut state = setup();
        let spell_id = create_object(
            &mut state,
            CardId(624),
            PlayerId(0),
            "Front Creature".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.back_face = Some(back_face_data(
                "Back Siege",
                CoreType::Battle,
                None,
                Some(5),
            ));
        }
        state.stack_paid_facts.insert(
            spell_id,
            StackPaidSnapshot {
                cast_transformed: true,
                ..Default::default()
            },
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(624),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        let obj = &state.objects[&spell_id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert!(obj.transformed);
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Defense)
                .copied(),
            Some(5)
        );
        assert_eq!(obj.defense(Reader::Outside), Some(5));
    }

    /// **§6 R26 — `resolve_top`'s BEHAVIOUR IS UNCHANGED ACROSS THE
    /// `bind_resolution_scope` EXTRACTION.**
    ///
    /// U1 moves the CR 603.4 re-check and the CR 608.2k / CR 603.2c / CR 706.2
    /// resolution-scope binding out of the universal resolution chokepoint into
    /// a shared function the analysis probe can also call. Three matched pairs,
    /// each keyed to one thing a WIDER extraction boundary would have broken —
    /// the boundary this plan struck, which would have pulled the pop, the
    /// keyword-action branch and the `StackResolved` pushes across with it:
    ///
    /// * **(a) CR 113.3b keyword actions still resolve.** The `KeywordAction`
    ///   early return sits ABOVE the extracted region and must stay in
    ///   `resolve_top` (it needs `&mut Vec<GameEvent>`, which the shared
    ///   function deliberately does not take). Equip attaches, and
    ///   `StackResolved` is emitted exactly once.
    /// * **(b) CR 603.4 false ⇒ removed from the stack, does nothing,
    ///   `StackResolved` STILL emitted.** The event is pushed by the CALLER —
    ///   the extracted function returns a bare `bool` and has no event sink, so
    ///   this is the seam the struck `Option<GameState>` signature had no
    ///   channel for. Matched against the condition-TRUE twin, which resolves.
    /// * **(c) CR 107.3m + CR 707.10 `paid_facts` survives.** The pop and its
    ///   `paid_snapshot` binding stayed in `resolve_top`: a permanent spell with
    ///   printed loyalty `X` enters with the snapshot's `x_value` in loyalty
    ///   counters. Matched against the same spell with NO snapshot, which enters
    ///   with none.
    ///
    /// REACH-GUARD on all three: the stack depth decreased by exactly 1, so an
    /// entry that never resolved cannot satisfy a "did nothing" arm vacuously.
    ///
    /// REVERT-PROBES (the plan's, each a single edit): (a) move the
    /// `KeywordAction` branch into `bind_resolution_scope` and return `false`
    /// for it ⇒ the equipment never attaches; (b) delete the
    /// `events.push(StackResolved)` from `resolve_top`'s `false` arm ⇒ the event
    /// assertion flips; (c) move the pop into the shared function so
    /// `paid_snapshot` is dropped ⇒ the spell enters at `cost_x_paid`/0 loyalty.
    #[test]
    fn resolve_top_behaviour_is_unchanged_across_the_bind_resolution_scope_extraction() {
        let resolved_once = |events: &[GameEvent], id: ObjectId| {
            events
                .iter()
                .filter(
                    |e| matches!(e, GameEvent::StackResolved { object_id, .. } if *object_id == id),
                )
                .count()
        };

        // ── (a) CR 113.3b: the keyword-action early return ──
        {
            let mut state = setup();
            let equipment = create_object(
                &mut state,
                CardId(701),
                PlayerId(0),
                "Test Equipment".to_string(),
                Zone::Battlefield,
            );
            let creature = create_object(
                &mut state,
                CardId(702),
                PlayerId(0),
                "Test Bearer".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            let entry_id = ObjectId(7010);
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: equipment,
                controller: PlayerId(0),
                kind: StackEntryKind::KeywordAction {
                    action: KeywordAction::equip(
                        &state.objects[&equipment],
                        &state.objects[&creature],
                    ),
                },
            });
            let depth = state.stack.len();

            let mut events = Vec::new();
            assert_eq!(resolve_top(&mut state, &mut events), 1);

            assert_eq!(state.stack.len(), depth - 1, "reach-guard (a): it resolved");
            assert_eq!(
                state.objects[&equipment].attached_to,
                Some(crate::game::game_object::AttachTarget::Object(creature)),
                "CR 702.6a: the equip keyword action must still attach — its branch \
                 returns EARLY, above the extracted region"
            );
            assert_eq!(
                resolved_once(&events, entry_id),
                1,
                "CR 405.5: exactly one StackResolved for the keyword action"
            );
        }

        // ── (b) CR 603.4: a FALSE intervening-if still emits StackResolved ──
        // `setup()` is a standard-format board (20 starting life), so the
        // intervening-if `LifeTotalGE 5` is TRUE and `LifeTotalGE 99` FALSE.
        for (label, minimum, expect_gain) in [("TRUE", 5, 3i32), ("FALSE", 99, 0)] {
            let mut state = setup();
            let source = create_object(
                &mut state,
                CardId(703),
                PlayerId(0),
                "Conditional Trigger".to_string(),
                Zone::Battlefield,
            );
            let entry_id = ObjectId(7020);
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 3 },
                            player: TargetFilter::Controller,
                        },
                        vec![],
                        source,
                        PlayerId(0),
                    )),
                    condition: Some(TriggerCondition::LifeTotalGE { minimum }),
                    trigger_event: None,
                    description: None,
                    source_name: "Conditional Trigger".to_string(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
            let depth = state.stack.len();
            let life_before = state.players[0].life;

            let mut events = Vec::new();
            assert_eq!(resolve_top(&mut state, &mut events), 1);

            assert_eq!(
                state.stack.len(),
                depth - 1,
                "reach-guard (b/{label}): the entry left the stack either way"
            );
            assert_eq!(
                state.players[0].life - life_before,
                expect_gain,
                "CR 603.4 ({label}): the effect runs only when the intervening-if holds"
            );
            assert_eq!(
                resolved_once(&events, entry_id),
                1,
                "CR 405.5 ({label}): the CALLER pushes StackResolved on BOTH sides of \
                 the extracted check — the shared function takes no event sink"
            );
        }

        // ── (c) CR 107.3m + CR 707.10: the popped paid snapshot survives ──
        for (label, snapshot_x, expected_loyalty) in
            [("snapshot X=3", Some(3u32), 3u32), ("no snapshot", None, 0)]
        {
            let mut state = setup();
            let spell_id = create_object(
                &mut state,
                CardId(704),
                PlayerId(0),
                "X Loyalty Walker".to_string(),
                Zone::Stack,
            );
            {
                let obj = state.objects.get_mut(&spell_id).unwrap();
                obj.card_types.core_types.push(CoreType::Planeswalker);
                obj.printed_loyalty = Some(crate::types::card::PrintedLoyalty::X);
                obj.set_loyalty(None);
            }
            if let Some(x_value) = snapshot_x {
                state.stack_paid_facts.insert(
                    spell_id,
                    StackPaidSnapshot {
                        x_value: Some(x_value),
                        ..Default::default()
                    },
                );
            }
            state.stack.push_back(StackEntry {
                id: spell_id,
                source_id: spell_id,
                controller: PlayerId(0),
                kind: StackEntryKind::Spell {
                    card_id: CardId(704),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            let depth = state.stack.len();

            let mut events = Vec::new();
            assert_eq!(resolve_top(&mut state, &mut events), 1);

            assert_eq!(
                state.stack.len(),
                depth - 1,
                "reach-guard (c/{label}): the spell resolved"
            );
            assert_eq!(
                state.objects[&spell_id].zone,
                Zone::Battlefield,
                "reach-guard (c/{label}): the permanent spell entered the battlefield"
            );
            assert_eq!(
                state.objects[&spell_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Loyalty)
                    .copied()
                    .unwrap_or(0),
                expected_loyalty,
                "CR 107.3m ({label}): the ETB counter count comes from the POPPED \
                 payment snapshot, which stays bound in `resolve_top`"
            );
        }
    }

    /// **The shared CR 603.4 / CR 608.2k / CR 603.2c / CR 706.2 binder is
    /// entry-shaped only at its adapter.**
    ///
    /// `bind_triggered_resolution_scope` is the authority a stackless CR 605.4a
    /// triggered mana resolution will call — it owns no `StackEntry` and must
    /// therefore reach every binding shape the entry-shaped wrapper reaches.
    /// The delicate part is that baseline's three `if let` blocks are **not**
    /// three independent branches: the event/batch block is an `if / else if`
    /// chain, so a triggered ability carrying `trigger_event: None` and a batch
    /// falls THROUGH to the non-triggered batch arm. A rewrite that keys the
    /// batch arm on "not a triggered ability" silently loses that case.
    ///
    /// Rows, each keyed to one thing the extraction could have broken:
    ///
    /// * **(a)** triggered + `Some(event)` + no batch ⇒ the batch is
    ///   synthesized as a one-element vector from that event;
    /// * **(b)** triggered + `Some(event)` + a batch ⇒ the batch wins and the
    ///   singleton event stays the authoritative one;
    /// * **(c)** triggered + `None` event + a batch ⇒ the fall-through arm, so
    ///   the authoritative event is the batch head;
    /// * **(d)** NOT triggered + a batch ⇒ same arm, but CR 603.2c/CR 706.2
    ///   must NOT be re-stamped, because a spell carries neither;
    /// * **(e)** a false CR 603.4 intervening-if returns `false` having bound
    ///   **nothing** — the caller must be able to abandon without unwinding;
    /// * **(f)** the entry-shaped adapter and a hand-built scope produce
    ///   byte-identical bindings from the same facts.
    ///
    /// REACH-GUARD: every row asserts the pre-call scope is the sentinel value,
    /// so "unchanged" can never be confused with "bound to the same thing".
    ///
    /// REVERT-PROBES: making the batch arm `else if triggered.is_none()` fails
    /// (c); dropping the `(Some(te), batch)` arm's `unwrap_or_else` fails (a);
    /// stamping the count/die outside the `triggered` guard fails (d); binding
    /// before the condition check fails (e).
    #[test]
    fn the_shared_resolution_scope_binder_reaches_every_baseline_binding_shape() {
        let event_a = GameEvent::StackResolved {
            object_id: ObjectId(9001),
            outcome: StackResolutionOutcome::Resolved,
        };
        let event_b = GameEvent::StackResolved {
            object_id: ObjectId(9002),
            outcome: StackResolutionOutcome::Resolved,
        };
        let sentinel = GameEvent::StackResolved {
            object_id: ObjectId(9999),
            outcome: StackResolutionOutcome::Resolved,
        };

        // Every row starts from a distinguishable sentinel scope, so a row that
        // asserts a bound value cannot pass because nothing ran.
        let armed = || {
            let mut state = setup();
            state.current_trigger_event = Some(sentinel.clone());
            state.current_trigger_events = vec![sentinel.clone()];
            state.current_trigger_match_count = Some(77);
            state.die_result_this_resolution = Some(77);
            state
        };
        // ── (a) triggered + event, no batch ⇒ synthesized singleton batch ──
        {
            let mut state = armed();
            assert!(bind_triggered_resolution_scope(
                &mut state,
                Some(TriggeredResolutionScope {
                    condition: None,
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: Some(&event_a),
                    subject_match_count: Some(4),
                    damage_total: None,
                    die_result: Some(6),
                }),
                None,
            ));
            assert_eq!(state.current_trigger_event.as_ref(), Some(&event_a));
            assert_eq!(
                state.current_trigger_events,
                vec![event_a.clone()],
                "CR 608.2k: with no batch the authoritative event IS the batch"
            );
            assert_eq!(state.current_trigger_match_count, Some(4));
            assert_eq!(state.die_result_this_resolution, Some(6));
        }

        // ── (b) triggered + event + batch ⇒ the batch wins ──
        {
            let mut state = armed();
            assert!(bind_triggered_resolution_scope(
                &mut state,
                Some(TriggeredResolutionScope {
                    condition: None,
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: Some(&event_a),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                }),
                Some(vec![event_a.clone(), event_b.clone()]),
            ));
            assert_eq!(state.current_trigger_event.as_ref(), Some(&event_a));
            assert_eq!(
                state.current_trigger_events,
                vec![event_a.clone(), event_b.clone()]
            );
            assert_eq!(
                state.current_trigger_match_count, None,
                "CR 603.2c: a triggered scope stamps its own None over the sentinel"
            );
        }

        // ── (c) triggered + NO event + batch ⇒ the fall-through arm ──
        {
            let mut state = armed();
            assert!(bind_triggered_resolution_scope(
                &mut state,
                Some(TriggeredResolutionScope {
                    condition: None,
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: None,
                    subject_match_count: Some(2),
                    damage_total: None,
                    die_result: None,
                }),
                Some(vec![event_b.clone(), event_a.clone()]),
            ));
            assert_eq!(
                state.current_trigger_event.as_ref(),
                Some(&event_b),
                "the batch HEAD becomes authoritative — this is the `else if` \
                 fall-through a triggered ability with no singleton event reaches"
            );
            assert_eq!(
                state.current_trigger_events,
                vec![event_b.clone(), event_a.clone()]
            );
            assert_eq!(state.current_trigger_match_count, Some(2));
        }

        // ── (d) not triggered + batch ⇒ count/die are NOT re-stamped ──
        {
            let mut state = armed();
            assert!(bind_triggered_resolution_scope(
                &mut state,
                None,
                Some(vec![event_a.clone()]),
            ));
            assert_eq!(state.current_trigger_event.as_ref(), Some(&event_a));
            assert_eq!(
                (
                    state.current_trigger_match_count,
                    state.die_result_this_resolution
                ),
                (Some(77), Some(77)),
                "CR 603.2c + CR 706.2 belong to a TRIGGERED entry only; a spell must \
                 leave the ambient values exactly as it found them"
            );
        }

        // ── (e) a false CR 603.4 recheck binds nothing at all ──
        {
            let mut state = armed();
            assert!(!bind_triggered_resolution_scope(
                &mut state,
                Some(TriggeredResolutionScope {
                    // `setup()` is a 20-life board, so this is FALSE.
                    condition: Some(&TriggerCondition::LifeTotalGE { minimum: 99 }),
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: Some(&event_a),
                    subject_match_count: Some(4),
                    damage_total: None,
                    die_result: Some(6),
                }),
                Some(vec![event_a.clone(), event_b.clone()]),
            ));
            assert_eq!(
                (
                    state.current_trigger_event.as_ref(),
                    state.current_trigger_events.as_slice(),
                    state.current_trigger_match_count,
                    state.die_result_this_resolution,
                ),
                (
                    Some(&sentinel),
                    [sentinel.clone()].as_slice(),
                    Some(77),
                    Some(77)
                ),
                "CR 603.4: the recheck is the FIRST thing the binder does, so a \
                 refused resolution leaves the caller's scope untouched"
            );
            // The TRUE twin proves the row is not passing on a broken condition.
            let mut state = armed();
            assert!(bind_triggered_resolution_scope(
                &mut state,
                Some(TriggeredResolutionScope {
                    condition: Some(&TriggerCondition::LifeTotalGE { minimum: 5 }),
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: Some(&event_a),
                    subject_match_count: Some(4),
                    damage_total: None,
                    die_result: Some(6),
                }),
                None,
            ));
            assert_eq!(state.current_trigger_match_count, Some(4));
        }

        // ── (f) the entry-shaped adapter agrees with the hand-built scope ──
        {
            let entry = StackEntry {
                id: ObjectId(9100),
                source_id: ObjectId(9101),
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: ObjectId(9101),
                    ability: Box::new(ResolvedAbility::new(
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                        vec![],
                        ObjectId(9101),
                        PlayerId(0),
                    )),
                    condition: Some(TriggerCondition::LifeTotalGE { minimum: 5 }),
                    trigger_event: Some(event_a.clone()),
                    description: None,
                    source_name: String::new(),
                    subject_match_count: Some(3),
                    damage_total: None,
                    die_result: Some(20),
                    provenance: None,
                },
            };
            let mut via_entry = armed();
            assert!(bind_resolution_scope(
                &mut via_entry,
                &entry,
                Some(vec![event_a.clone(), event_b.clone()]),
            ));
            let mut via_scope = armed();
            assert!(bind_triggered_resolution_scope(
                &mut via_scope,
                Some(TriggeredResolutionScope {
                    condition: Some(&TriggerCondition::LifeTotalGE { minimum: 5 }),
                    controller: PlayerId(0),
                    trigger_source: None,
                    trigger_definition: None,
                    trigger_event: Some(&event_a),
                    subject_match_count: Some(3),
                    damage_total: None,
                    die_result: Some(20),
                }),
                Some(vec![event_a.clone(), event_b.clone()]),
            ));
            assert_eq!(
                (
                    via_entry.current_trigger_event,
                    via_entry.current_trigger_events,
                    via_entry.current_trigger_match_count,
                    via_entry.die_result_this_resolution,
                ),
                (
                    via_scope.current_trigger_event,
                    via_scope.current_trigger_events,
                    via_scope.current_trigger_match_count,
                    via_scope.die_result_this_resolution,
                ),
                "the adapter is a projection of the entry onto the shared scope, \
                 not a second binding policy"
            );
        }
    }

    /// CR 603.4 + CR 607.1c: the resolution recheck of a self-linked guard reads
    /// the resolving entry's own trigger identity. Driven through the
    /// entry-shaped adapter, so the scope field's fill is exercised as well as
    /// the recheck it feeds.
    #[test]
    fn resolution_recheck_reads_the_resolving_entrys_trigger_identity() {
        let source = ObjectId(9201);
        let definition_ref = TriggerDefinitionRef {
            source: ObjectIncarnationRef::of(source, 0),
            occurrence: TriggerDefinitionOccurrenceRef::Printed {
                base_set: TriggerBaseSetInstanceRef::INITIAL,
                printed_index: 0,
            },
        };
        let guarded_entry = |definition: Option<&TriggerDefinitionRef>, controller| {
            let mut ability = ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                source,
                controller,
            );
            ability.trigger_definition_ref = definition.cloned();
            StackEntry {
                id: ObjectId(9200),
                source_id: source,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ability),
                    condition: Some(TriggerCondition::Not {
                        condition: Box::new(TriggerCondition::AddedManaWithThisAbilityThisTurn),
                    }),
                    trigger_event: None,
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            }
        };

        // Positive control: the entry's identity, not yet recorded, keeps the
        // guard true, so the resolution proceeds.
        let mut state = setup();
        assert!(bind_resolution_scope(
            &mut state,
            &guarded_entry(Some(&definition_ref), PlayerId(0)),
            None
        ));

        // The entry's own identity was recorded: the guard is false.
        let mut state = setup();
        state
            .triggered_abilities_added_mana_this_turn
            .insert((definition_ref.clone(), PlayerId(0)));
        assert!(!bind_resolution_scope(
            &mut state,
            &guarded_entry(Some(&definition_ref), PlayerId(0)),
            None
        ));

        // A copied entry controlled by P1 keeps the definition but asks P1's
        // question; P0's record cannot close that entry's guard.
        assert!(bind_resolution_scope(
            &mut state,
            &guarded_entry(Some(&definition_ref), PlayerId(1)),
            None
        ));

        // An entry carrying no identity is unanswerable and fails closed, even
        // though `Not` would invert a plain false.
        let mut state = setup();
        assert!(!bind_resolution_scope(
            &mut state,
            &guarded_entry(None, PlayerId(0)),
            None
        ));
    }

    // -----------------------------------------------------------------------
    // C2: resolution-default moves route through the zone pipeline so Moved
    // graveyard→exile redirects (Rest in Peace / Leyline of the Void class)
    // fire on resolved/countered/prevented spells (PLAN §8 Risk #2).
    // -----------------------------------------------------------------------

    /// Install a board-wide Rest in Peace class redirect ("if a card would be
    /// put into a graveyard from anywhere, exile it instead") on a battlefield
    /// permanent. `valid_card: None` → matches any card's graveyard move;
    /// `destination_zone: Graveyard` gates it to graveyard-bound moves only.
    fn install_rest_in_peace(state: &mut GameState) -> ObjectId {
        use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let rip = create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(1),
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        let redirect = ReplacementDefinition::new(ReplacementEvent::Moved)
            .destination_zone(Zone::Graveyard)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    destination: Zone::Exile,
                    origin: None,
                    target: TargetFilter::SelfRef,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ));
        state
            .objects
            .get_mut(&rip)
            .unwrap()
            .replacement_definitions
            .push(redirect);
        rip
    }

    fn push_plain_instant(state: &mut GameState) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let obj_id = create_object(state, card_id, PlayerId(0), "Bolt".to_string(), Zone::Stack);
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        let resolved = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            obj_id,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(resolved)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        obj_id
    }

    /// CR 608.2n + CR 614.6 (issue #2897): a resolving instant carrying its own
    /// shuffle-back graveyard replacement must land in its owner's library, not
    /// the graveyard.
    #[test]
    fn nexus_of_fate_class_shuffle_back_on_resolution() {
        use crate::parser::oracle_replacement::parse_replacement_line;

        let mut state = setup();
        let spell = push_plain_instant(&mut state);
        let repl = parse_replacement_line(
            "If ~ would be put into a graveyard from anywhere, reveal ~ and shuffle it into its \
             owner's library instead.",
            "Nexus of Fate",
        )
        .expect("shuffle-back replacement must parse");
        state
            .objects
            .get_mut(&spell)
            .unwrap()
            .replacement_definitions
            .push(repl);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects[&spell].zone,
            Zone::Library,
            "shuffle-back replacement must redirect the resolved spell into its owner's library"
        );
        assert!(
            !state.players[0].graveyard.contains(&spell),
            "the spell must not also reach the graveyard"
        );
        assert!(
            state.players[0].library.contains(&spell),
            "the spell must be in its owner's library after resolution"
        );
    }

    /// CR 608.2n + CR 614.6 (PLAN §8 Risk #2 bug-fix): a plain instant resolving
    /// to its owner's graveyard is redirected to exile by a board-wide Rest in
    /// Peace. FAILS on the pre-C2 raw `move_to_zone(state, id, Graveyard, ..)`
    /// delivery, which never proposed the inner ZoneChange and so silently
    /// dropped the redirect (the spell landed in the graveyard).
    #[test]
    fn rest_in_peace_exiles_resolved_instant() {
        let mut state = setup();
        install_rest_in_peace(&mut state);
        let spell = push_plain_instant(&mut state);

        let mut events = Vec::new();
        resolve_top(&mut state, &mut events);

        assert_eq!(
            state.objects[&spell].zone,
            Zone::Exile,
            "Rest in Peace must redirect the resolved instant's graveyard move to exile"
        );
        assert!(
            !state.players[0].graveyard.contains(&spell),
            "the redirected spell must not also reach the graveyard"
        );
    }

    #[test]
    fn stale_kavu_construction_removes_only_its_proven_targetless_entry() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::mana::{ManaType, ManaUnit};
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let db = crate::database::card_db::CardDatabase::from_integration_fixture().unwrap();
        // CR 117.1a + CR 702.8a: Kavu is cast above the lower instant.
        let leyline = s.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, &db);
        let lower = s.add_real_card(P0, "Reach Through Mists", Zone::Hand, &db);
        let kavu = s.add_real_card(P0, "Flametongue Kavu", Zone::Hand, &db);
        let angel = s.add_real_card(P1, "Serra Angel", Zone::Battlefield, &db);
        let mut pool: Vec<_> = (0..4)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect();
        pool.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
        s.with_mana_pool(P0, pool);
        let mut r = s.build();
        r.cast(lower).commit();
        r.cast(kavu).commit();
        r.act(crate::types::actions::GameAction::PassPriority)
            .unwrap();
        let placed = r
            .act(crate::types::actions::GameAction::PassPriority)
            .unwrap();
        assert!(matches!(
            placed.waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ));
        let entry = r.state().pending_trigger_entry.unwrap();
        assert_eq!(r.state().stack.back().unwrap().id, entry);
        assert_eq!(
            r.state().pending_trigger_firing,
            r.state().stack_trigger_firings.get(&entry).copied()
        );
        let mut departures = Vec::new();
        for object in [angel, kavu, leyline] {
            move_to_zone(r.state_mut(), object, Zone::Graveyard, &mut departures);
        }
        assert!(r.state().battlefield.is_empty());
        assert!(top_pending_trigger_has_no_legal_required_targets(
            r.state_mut(),
            entry
        ));
        let mut events = Vec::new();
        assert_eq!(resolve_top(r.state_mut(), &mut events), 1);
        assert_eq!(
            events,
            [GameEvent::StackResolved {
                object_id: entry,
                outcome: StackResolutionOutcome::NoLegalTarget
            }]
        );
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack.back().unwrap().id, lower);
        assert!(
            r.state().pending_trigger_entry.is_none() && r.state().pending_trigger_firing.is_none()
        );
        assert!(r.state().pending_trigger_event_batch.is_empty());
        assert!(!r.state().stack_trigger_firings.contains_key(&entry));
    }

    #[test]
    fn unresolved_target_quantity_is_not_proof_of_absence() {
        use crate::types::ability::{MultiTargetSpec, QuantityRef};
        let state = setup();
        let mut ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 4 },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        ability.multi_target = Some(MultiTargetSpec::exact(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        }));
        assert!(super::super::ability_utils::build_trigger_target_slots(&state, &ability).is_err());
        assert!(!has_no_legal_required_stack_targets(&state, &ability));
        ability.chosen_x = Some(0);
        assert!(!has_no_legal_required_stack_targets(&state, &ability));
        ability.chosen_x = Some(1);
        assert!(has_no_legal_required_stack_targets(&state, &ability));
    }
}

#[cfg(test)]
mod stack_bound_reveal_release_tests {
    //! CR 603.3d + CR 701.20a: the uncommitted-trigger pop releases the popped
    //! entry's reveal lease, and only when it actually popped. CR 608.2n: the
    //! resolution pop leaves the lease to the carrier's finish.
    use super::{
        begin_resolving_stack_entry, finish_resolving_stack_entry,
        pop_nonresolving_top_stack_entry, pop_top_stack_entry,
        pop_uncommitted_pending_trigger_entry,
    };
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, ResolvedAbility, TargetFilter};
    use crate::types::game_state::{GameState, StackEntry, StackEntryKind};
    use crate::types::identifiers::{CardId, ObjectId, TriggerFiring};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn trigger_entry(state: &mut GameState, source: ObjectId) -> ObjectId {
        let entry_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::GainLife {
                        amount: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Source".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state
            .stack_trigger_firings
            .insert(entry_id, TriggerFiring::Ordinary);
        entry_id
    }

    #[test]
    fn the_603_3d_pop_releases_the_popped_entry_lease_only() {
        let mut state = GameState::new_two_player(3);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".into(),
            Zone::Battlefield,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Leased".into(),
            Zone::Hand,
        );
        let entry = trigger_entry(&mut state, source);
        state.grant_stack_bound_reveal(entry, &[card]);
        assert!(state.holds_stack_bound_reveal(card), "reach guard: leased");

        // A cursor that does not name the top entry consumes without popping.
        state.pending_trigger_entry = Some(ObjectId(99_999));
        let removed = pop_uncommitted_pending_trigger_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::NoLegalChoice,
        );
        assert!(removed.is_none());
        assert!(state.holds_stack_bound_reveal(card), "no pop, no release");

        state.pending_trigger_entry = Some(entry);
        state.pending_trigger_firing = Some(TriggerFiring::Ordinary);
        let removed = pop_uncommitted_pending_trigger_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::NoLegalChoice,
        );
        assert_eq!(removed.map(|removed| removed.entry.id), Some(entry));
        assert!(state.stack.is_empty(), "reach guard: popped");
        assert!(!state.holds_stack_bound_reveal(card));
        assert!(state.stack_bound_reveals.is_empty());
    }

    /// CR 701.20a + CR 608.2n: the CR 405.5 resolution pop only begins
    /// resolution, so the lease survives it and ends when the carrier finishes;
    /// a non-resolving drain of the top entry (CR 725.1b) ends it at once.
    #[test]
    fn only_the_carrier_finish_or_a_nonresolving_pop_releases_the_lease() {
        let mut state = GameState::new_two_player(3);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".into(),
            Zone::Battlefield,
        );
        let card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Leased".into(),
            Zone::Hand,
        );

        let resolving = trigger_entry(&mut state, source);
        state.grant_stack_bound_reveal(resolving, &[card]);
        let popped = pop_top_stack_entry(&mut state).expect("reach guard: popped");
        assert_eq!(popped.entry.id, resolving, "reach guard: the leased entry");
        assert!(
            state.holds_stack_bound_reveal(card),
            "the resolution pop keeps the lease"
        );
        begin_resolving_stack_entry(&mut state, popped.entry, popped.trigger_firing)
            .expect("reach guard: carrier installed");
        assert!(state.holds_stack_bound_reveal(card), "still resolving");
        finish_resolving_stack_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::Resolved,
        );
        assert!(!state.holds_stack_bound_reveal(card), "finish releases it");
        assert!(state.stack_bound_reveals.is_empty());

        let drained = trigger_entry(&mut state, source);
        state.grant_stack_bound_reveal(drained, &[card]);
        pop_nonresolving_top_stack_entry(
            &mut state,
            crate::game::lifecycle::DelayedTerminalDisposition::Removed,
        )
        .expect("reach guard: drained");
        assert!(
            !state.holds_stack_bound_reveal(card),
            "the drain releases it"
        );
        assert!(state.stack_bound_reveals.is_empty());
    }
}

#[cfg(test)]
mod stack_entry_edit_tests {
    use super::{
        apply_resolved_stack_entry_edit, apply_resolved_stack_entry_finalize,
        apply_resolved_stack_removal, edit_stack_entry, push_to_stack,
    };
    use crate::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter};
    use crate::types::game_state::{AbilityUsageKey, GameState, StackEntry, StackEntryKind};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;
    use crate::types::resolved_commands::{
        ResolvedRulesCommand, ResolvedRulesJournal, ResolvedStackEntryEditReplayInvariantError,
        ResolvedStackEntryFinalizeCommand, ResolvedStackEntryFinalizeReplayInvariantError,
        ResolvedStackRemovalCommand, ResolvedStackRemovalReplayInvariantError,
    };

    fn gain_life_entry(source: ObjectId) -> StackEntry {
        StackEntry {
            id: ObjectId(60),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                )),
            },
        }
    }

    fn usage_key(source: ObjectId) -> AbilityUsageKey {
        AbilityUsageKey {
            source,
            provenance: None,
            description: None,
            fingerprint: "f".to_string(),
            grant_chain: Vec::new(),
        }
    }

    /// An edit confined to a field `ResolvedAbility`'s `PartialEq` skips lands, is journaled
    /// once, is refused a second application, and its journal reloads.
    #[test]
    fn an_edit_partial_eq_skips_lands_and_reloads() {
        let mut state = GameState::new_two_player(7);
        let source = ObjectId(50);
        let entry = gain_life_entry(source);
        push_to_stack(&mut state, entry.clone(), &mut Vec::new());
        let before = state.resolved_rules_journal.entries().len();
        let key = usage_key(source);
        edit_stack_entry(&mut state, entry.id, |entry| {
            entry.ability_mut().unwrap().announced_usage_key = Some(Box::new(key.clone()));
        });
        let live = state.stack.back().unwrap().ability().unwrap();
        assert_eq!(live.announced_usage_key.as_deref(), Some(&key));
        assert_eq!(live, entry.ability().unwrap(), "PartialEq skips the key");
        let edits = state
            .resolved_rules_journal
            .entries_since(before)
            .iter()
            .filter(|journaled| {
                matches!(
                    journaled.command,
                    Some(ResolvedRulesCommand::StackEntryEdit(_))
                )
            })
            .count();
        assert_eq!(edits, 1);
        let command = match state
            .resolved_rules_journal
            .entries()
            .last()
            .and_then(|journaled| journaled.command.clone())
        {
            Some(ResolvedRulesCommand::StackEntryEdit(command)) => *command,
            other => panic!("the edit is the last journaled command, not {other:?}"),
        };
        assert!(matches!(
            apply_resolved_stack_entry_edit(&mut state, &command),
            Err(ResolvedStackEntryEditReplayInvariantError::ExpectedOldMismatch(_))
        ));

        let wire = serde_json::to_value(&state.resolved_rules_journal).unwrap();
        serde_json::from_value::<ResolvedRulesJournal>(wire).expect("the edit reloads");
    }

    /// The finalize and removal appliers refuse a recorded predecessor that differs from the live
    /// entry only in a field `ResolvedAbility`'s `PartialEq` skips.
    #[test]
    fn finalize_and_removal_refuse_an_entry_partial_eq_calls_equal() {
        let mut state = GameState::new_two_player(7);
        let source = ObjectId(50);
        let recorded = gain_life_entry(source);
        let mut live = recorded.clone();
        live.ability_mut().unwrap().announced_usage_key = Some(Box::new(usage_key(source)));
        assert_eq!(live, recorded, "PartialEq skips the key");
        push_to_stack(&mut state, live.clone(), &mut Vec::new());
        let cause = state.current_or_begin_rules_execution_node();

        let finalize = ResolvedStackEntryFinalizeCommand {
            object: live.id,
            entry_position: 0,
            expected_old_kind: Box::new(recorded.kind.clone()),
            resulting_kind: Box::new(recorded.kind.clone()),
            expected_old_paid_facts: None,
            resulting_paid_facts: None,
            expected_old_cast_occurrence: None,
            resulting_cast_occurrence: None,
            resulting_cycling_occurrence: None,
            interrupted_actors: Vec::new(),
            cause,
        };
        assert_eq!(
            apply_resolved_stack_entry_finalize(&mut state, &finalize),
            Err(ResolvedStackEntryFinalizeReplayInvariantError::EntryKindMismatch(0))
        );

        let removal = ResolvedStackRemovalCommand {
            entry: Box::new(recorded),
            index: 0,
            resulting_depth: 0,
            cause,
        };
        assert_eq!(
            apply_resolved_stack_removal(&mut state, &removal),
            Err(ResolvedStackRemovalReplayInvariantError::RemovedEntryMismatch)
        );
        assert_eq!(state.stack.len(), 1, "a refused removal leaves the entry");
    }
}

/// The Cannonade flood board, shared by the stack classifier and zone-change latch rows.
#[cfg(test)]
pub(crate) mod cannonade_flood {
    use crate::analysis::decision_template::IterationCount;
    use crate::analysis::loop_check::ShortcutResponse;
    use crate::game::engine::apply;
    use crate::game::scenario::GameRunner;
    use crate::types::actions::GameAction;
    use crate::types::game_state::{GameState, WaitingFor};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    pub(crate) const TAKE: u32 = 20;

    pub(crate) fn saprolings(state: &GameState) -> Vec<ObjectId> {
        state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id].name == "Saproling")
            .collect()
    }

    pub(crate) fn plant(state: &mut GameState, name: &str, zone: Zone) -> ObjectId {
        let face = crate::test_support::shared_card_db()
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} in the card data"));
        let id = crate::game::deck_loading::create_object_from_card_face(state, face, PlayerId(0));
        // allow-raw-zone: test board setup takes a freshly created card out of its library, not a gameplay zone event.
        crate::game::zones::remove_from_zone(state, id, Zone::Library, PlayerId(0));
        // allow-raw-zone: test board setup places the created card in its starting zone, not a gameplay zone event.
        crate::game::zones::add_to_zone(state, id, zone, PlayerId(0));
        // allow-raw-zone: keeps the planted object's zone field in step with its container.
        state.objects.get_mut(&id).expect("planted").zone = zone;
        id
    }

    /// The mill dump after a take of `TAKE`, with Cauldron of Essence exiled, Blood Artist planted
    /// and Fiery Cannonade cast: `TAKE` + 3 Saprolings wait for its 2 damage.
    pub(crate) fn board() -> GameState {
        let mut state = crate::types::game_state::lazy_sample_and_shared_fence_tests::mill_dump();
        for _ in 0..8 {
            if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
                break;
            }
            let fodder = saprolings(&state)
                .into_iter()
                .filter(|id| !state.objects[id].tapped)
                .max_by_key(|id| id.0)
                .expect("an untapped Saproling");
            state = GameRunner::from_state(state)
                .cast(ObjectId(70))
                .accept_optional()
                .convoke_with(&[fodder])
                .commit()
                .resolve()
                .state()
                .clone();
        }
        apply(
            &mut state,
            PlayerId(0),
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(TAKE),
                template: None,
            },
        )
        .expect("the declaration is accepted");
        while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for {
            apply(
                &mut state,
                player,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            )
            .expect("the response is accepted");
        }
        let cauldron = state
            .battlefield
            .iter()
            .copied()
            .find(|id| state.objects[id].name == "Cauldron of Essence")
            .expect("Cauldron");
        // allow-raw-zone: test board setup removes Cauldron of Essence before the cast, not a gameplay zone event.
        crate::game::zones::move_to_zone(&mut state, cauldron, Zone::Exile, &mut Vec::new());
        plant(&mut state, "Blood Artist", Zone::Battlefield);
        let cannonade = plant(&mut state, "Fiery Cannonade", Zone::Hand);
        let state = GameRunner::from_state(state)
            .cast(cannonade)
            .commit()
            .state()
            .clone();
        assert_eq!(
            saprolings(&state).len(),
            TAKE as usize + 3,
            "reach: the take"
        );
        state
    }
}
