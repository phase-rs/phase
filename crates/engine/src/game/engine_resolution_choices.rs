// engine-citation-gate: symbol anchors only
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::game_state::RandomDraw;
use std::collections::{HashMap, HashSet};

use rand::seq::SliceRandom;

use crate::types::ability::{
    AbilityCost, ChoiceType, ChosenAttribute, CoinFlipResult, CostPaidObjectSnapshot, DigRestOrder,
    DigRestSplitScope, Effect, EffectKind, ForwardedResultContext, GuessOutcome, LibraryPosition,
    ObjectSelectionCardinality, ParentTargetMissingReason, PendingDamageRiderChoices, QuantityExpr,
    QuantityRef, ReciprocalZoneChoiceRole, ResolvedAbility, TapCreaturesSelectionMode, TargetRef,
};
use crate::types::actions::{GameAction, LearnOption, OutsideGameSelection};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    ActionResult, AuctionRound, BatchCompletion, CastOfferKind, ChangeZoneCountPolicy,
    ChosenDamageSource, ContinuationXAnnouncement, CopyChosenSelection, CostResume,
    EntryWithheldKeep, EntryWithheldPick, GameState, HighBid, LibraryPlacementContinuation,
    ManaAmountComposition, OutsideGameChoiceSource, PayCostKind, PayableResource,
    PendingContinuation, PendingPlayerScopeSacrificeCompletion, VoteRoundState, WaitingFor,
    ZoneOpponentChooserPurpose,
};
use crate::types::identifiers::{ObjectId, TrackedSetId};
use crate::types::resolved_commands::{
    ResolvedInformationAudience, ResolvedInformationEdit, ResolvedInformationLifetime,
    ResolvedLibraryArrangementReplayInvariantError,
};
use crate::types::zones::Zone;

use super::ability_utils::node_has_stack_target_declaration;
use super::effects;
use super::effects::choose::PlayerChoiceHolder;
use super::elimination::DepartureTriggers;
use super::engine::EngineError;
use super::triggers::{self, ConsumedTriggerEventScope, EntryOccurrenceCollector};
use super::turns;
use super::zones;
use super::{
    casting, casting_costs, engine_priority, mana_abilities, payment_transaction, public_state,
    zone_pipeline,
};

/// CR 514.3a: advance only an uneventful, fully settled cleanup.
pub(super) fn advance_after_cleanup_settlement(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    settled: &WaitingFor,
) {
    public_state::sync_waiting_for(state, settled);
    super::engine::settle_resolving_stack_entry_after_continuation_resume(state);
    if matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.stack.is_empty()
        && !turns::phase_transition_requires_settlement(state)
        && matches!(
            turns::advance_phase_once(state, events),
            turns::AdvancePhaseOnce::Entry(_)
        )
    {
        let advanced = super::engine::auto_advance_settling_deferral(state, events);
        public_state::sync_waiting_for(state, &advanced);
    }
}

/// CR 608.2c: does the parked zone-choice continuation `chain` treat
/// the objects NOT picked as "the rest" for its next instruction (a
/// `ChooseFromZone` partition)?
///
/// It does not for counter-placement continuations (Bolster, Gluntch: their
/// `sub_ability` is an independent trailing clause), nor for a parked
/// untargeted `TargetOnly` chooser, whose pick is the whole choice (CR 115.10a).
/// A `Stack`-timed `TargetOnly` is an ordinary wrapper and keeps the forward.
fn continuation_forwards_unchosen_complement(chain: &ResolvedAbility) -> bool {
    use crate::types::ability::{CopyTargetReferent, Effect, TargetChoiceTiming};
    if chain.effect.specified_copy_target() == Some(CopyTargetReferent::LastCreated) {
        return false;
    }
    !matches!(
        chain.effect,
        Effect::PutCounter { .. }
            | Effect::ChooseCounterKind { .. }
            | Effect::Bolster { .. }
            // CR 115.10a + CR 608.2d: a resolution-chosen turn-up picks the whole
            // object; unchosen candidates are not "the rest".
            | Effect::TurnFaceUp { .. }
            // CR 707.12a + CR 608.2c: unchosen card copies cease to exist rather
            // than becoming "the rest" for a trailing sibling clause (e.g.,
            // "Exile Mizzix's Mastery").
            | Effect::CastCopyOfCard { .. }
            // CR 608.2c + CR 701.20b: a reveal moves nothing, so the cards not
            // picked are not "the rest"; what follows reads the revealed card.
            | Effect::Reveal { .. }
    ) && !(matches!(chain.effect, Effect::TargetOnly { .. })
        && chain.target_choice_timing == TargetChoiceTiming::Resolution)
}

/// CR 115.1a + CR 601.2c + CR 702.47d: Dig's selected result cannot replace
/// an instruction's announced targets. Result-dependent instructions bind the
/// settled selection, including clearing a previous result on an empty choice.
fn bind_dig_continuation_targets(chain: &mut ResolvedAbility, selected: &[ObjectId]) {
    if !node_has_stack_target_declaration(chain) {
        chain.set_unpinned_targets(selected.iter().copied().map(TargetRef::Object).collect());
    }
}

/// A fresh mass library-order prompt is valid only for
/// the exact member identities and origins frozen by its producer. Prompt cards
/// and snapshot members remain lockstep so an arbitrary eligible id cannot be
/// substituted into a persisted choice. The answering player must be the
/// batch's arranger (CR 401.4 + CR 101.1: its owner unless the instruction
/// names one); member currency stays bound to the batch's owner.
fn mass_library_order_batch_is_current(
    state: &GameState,
    player: crate::types::player::PlayerId,
    cards: &[ObjectId],
    batch: &crate::types::game_state::MassLibraryOrderBatch,
) -> bool {
    let unique_cards: HashSet<_> = cards.iter().copied().collect();
    batch.chooser() == player
        && batch.members.len() == cards.len()
        && unique_cards.len() == cards.len()
        && batch.members.iter().zip(cards).all(|(member, card_id)| {
            member.identity.object_id == *card_id
                && effects::change_zone::mass_library_order_member_is_current(
                    state,
                    batch.owner,
                    member,
                )
        })
}

/// Admit only the old serialized shape emitted by the
/// former `ChangeZoneAll` mass-order producer. This narrow migration gate is
/// intentionally not a general origin exception: fresh prompts carry
/// `mass_library_order`, and ordinary `PutAtLibraryPosition` choices
/// retain their advertised-zone validation.
#[allow(clippy::too_many_arguments)]
fn legacy_mass_library_order_prompt_is_current(
    state: &GameState,
    player: crate::types::player::PlayerId,
    cards: &[ObjectId],
    count: usize,
    min_count: usize,
    up_to: bool,
    source_id: ObjectId,
    effect_kind: EffectKind,
    zone: Zone,
    destination: Option<Zone>,
    enter_tapped: crate::types::zones::EtbTapState,
    enter_transformed: bool,
    enters_under_player: Option<crate::types::player::PlayerId>,
    enters_attacking: bool,
    owner_library: bool,
    face_down_profile: Option<&crate::types::ability::FaceDownProfile>,
    enter_with_counters: &[(crate::types::counter::CounterType, u32)],
    conditional_enter_with_counters: &[(
        crate::types::ability::TargetFilter,
        crate::types::counter::CounterType,
        QuantityExpr,
    )],
    count_param: u32,
    library_position: Option<&LibraryPosition>,
    is_cost_payment: bool,
    enters_modified_if: Option<&crate::types::ability::TargetFilter>,
    track_exiled_by_source: bool,
    duration: Option<&crate::types::ability::Duration>,
) -> bool {
    if !matches!(effect_kind, EffectKind::PutAtLibraryPosition)
        || zone != Zone::Library
        || destination.is_some()
        || library_position.is_none()
        || count != cards.len()
        || min_count != cards.len()
        || up_to
        || enter_tapped != crate::types::zones::EtbTapState::Unspecified
        || enter_transformed
        || enters_under_player.is_some()
        || enters_attacking
        || owner_library
        || face_down_profile.is_some()
        || !enter_with_counters.is_empty()
        || !conditional_enter_with_counters.is_empty()
        || count_param != 0
        || is_cost_payment
        || enters_modified_if.is_some()
    {
        return false;
    }

    let Some(entry) = state.resolving_stack_entry.as_ref() else {
        return false;
    };
    let Some(ability) = entry.ability() else {
        return false;
    };
    let Effect::ChangeZoneAll {
        destination: Zone::Library,
        origin,
        library_position: Some(position),
        library_shuffle: _,
        random_order: false,
        target,
        ..
    } = &ability.effect
    else {
        return false;
    };
    if entry.source_id != source_id
        || ability.source_id != source_id
        || position != library_position.expect("checked above")
    {
        return false;
    }

    let permitted_origins =
        effects::change_zone::change_zone_all_origin_zones(state, *origin, target);
    let player_scope = effects::change_zone::change_zone_all_player_scope(state, ability, target);
    let filter_context = super::filter::FilterContext::from_ability_with_controller(
        ability,
        effects::controller_for_relative_filter(state, ability, target),
    );
    let member_is_current = |card_id: ObjectId, expected_owner| {
        state.objects.get(&card_id).is_some_and(|object| {
            permitted_origins.contains(&object.zone)
                && object.owner == expected_owner
                && match player_scope {
                    Some(scope) => {
                        effects::change_zone::change_zone_all_player_scope_member_matches(
                            object,
                            scope,
                            &permitted_origins,
                        )
                    }
                    None => super::filter::matches_target_filter(
                        state,
                        card_id,
                        target,
                        &filter_context,
                    ),
                }
        })
    };
    let mut all_members = std::collections::HashSet::new();
    let current_batch_is_valid = cards
        .iter()
        .all(|card_id| all_members.insert(*card_id) && member_is_current(*card_id, player));
    if !current_batch_is_valid {
        return false;
    }

    match state.pending_mass_library_order_choice.as_ref() {
        Some(pending) => {
            effects::change_zone::owner_arrangement_carrier_binds(
                state,
                pending,
                &effects::change_zone::OwnerArrangementInstruction {
                    source_id,
                    library_position: library_position.expect("checked above"),
                    track_exiled_by_source,
                    duration,
                },
            ) && matches!(
                &pending.remaining_batches,
                crate::types::game_state::PendingMassLibraryOrderBatches::Legacy(batches)
                    if !batches.is_empty() && batches.iter().all(|(owner, batch)| {
                    !batch.is_empty()
                        && batch.iter().all(|card_id| {
                            all_members.insert(*card_id) && member_is_current(*card_id, *owner)
                        })
                    })
            )
        }
        // The old producer did not write a continuation carrier when a single
        // owner had multiple cards to order. The exact resolving producer and
        // the mandatory current producer-origin owner/membership check above are
        // the only authority for that archived shape.
        None => cards.len() > 1,
    }
}

/// CR 608.2c: whether a departure settled an open resolution choice (an owner
/// library arrangement, a player-scope sacrifice or a player-scope return)
/// through its handler (`settle_owner_library_arrangement_after_departure`,
/// `settle_player_scope_sacrifice_after_departure`,
/// `settle_player_scope_choice_after_departure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DepartureSettlement {
    /// Nothing was settled: no choice was open, its prompt still stands or
    /// passed to the next chooser, or its carrier was retired without
    /// completion.
    NotSettled,
    /// The departure settled the choice through its handler — the collected
    /// choices were carried out, or the instruction completed with nothing
    /// left to do — and the resolution went on to its remaining instructions
    /// (CR 608.2m).
    Settled,
}

/// CR 800.4a + CR 101.4 + CR 401.4: after a player leaves, continue an open
/// owner library arrangement with the players and objects still in the game:
/// republish or advance its prompt, or settle the last recorded order, or the
/// instruction's empty completion when nothing is left (its last chooser may
/// have left), through this handler so the collected arrangement moves as one
/// event with one completion. Reports whether it settled the arrangement, so
/// the elimination leaves a departed controller's instant or sorcery that the
/// settlement finished to the action boundary's final-part convergence
/// (CR 608.2n) instead of retiring it.
pub(crate) fn settle_owner_library_arrangement_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    match effects::change_zone::reconcile_owner_library_arrangement(state) {
        effects::change_zone::OwnerLibraryArrangementReconciliation::Unchanged
        | effects::change_zone::OwnerLibraryArrangementReconciliation::Retired => {
            Ok(DepartureSettlement::NotSettled)
        }
        effects::change_zone::OwnerLibraryArrangementReconciliation::Prompted(chooser) => {
            state.priority_player = chooser;
            Ok(DepartureSettlement::NotSettled)
        }
        effects::change_zone::OwnerLibraryArrangementReconciliation::Settle { chooser, cards } => {
            answer_prompt_for_departure(state, events, departure_triggers, chooser, cards)
        }
    }
}

/// CR 608.2c: the departure answers the open prompt with `cards` for `chooser`,
/// the player it asks, through the prompt's own arm, which carries out the
/// instruction and the resolution's remaining instructions. `chooser` holds
/// priority while answering, as when they submit the answer themselves.
fn answer_prompt_for_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
    chooser: crate::types::player::PlayerId,
    cards: Vec<ObjectId>,
) -> Result<DepartureSettlement, EngineError> {
    state.priority_player = chooser;
    let waiting_for = state.waiting_for.clone();
    let event_start = events.len();
    let outcome = handle_resolution_choice(
        state,
        waiting_for,
        GameAction::SelectCards { cards },
        events,
    )?;
    adopt_answer_after_departure(state, events, departure_triggers, event_start, outcome);
    Ok(DepartureSettlement::Settled)
}

/// CR 603.2c + CR 603.10a: a concession has already collected its own
/// departures. Collect only unclaimed events from the resumed instruction.
fn adopt_answer_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
    event_start: usize,
    outcome: ResolutionChoiceOutcome,
) {
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(
            &outcome,
            ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority { .. })
        )
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    }
    adopt_departure_choice_outcome(state, events, outcome, event_start);
}

/// CR 800.4a + CR 400.7: after a player leaves, an open `DigChoice` whose
/// looked-at cards left their library with their owner names new objects, not
/// the cards that were looked at, so the prompt keeps only the cards still in a
/// library and re-judges its selectable and entry-withheld cards for the
/// battlefield (CR 608.2d), its keep count following the selectable cards. When none remains, putting back
/// or keeping zero cards does only what is possible (CR 609.3): the departure
/// answers the emptied prompt and the resolution goes on (CR 608.2c). A prompt
/// whose actor left is the generic dead-actor repoint's, except an explore's
/// prompt: its resolution goes on (CR 608.2m), so it is answered as emptied and
/// the explore completes (CR 701.44b).
///
/// A `DigBottomOrder` is pruned the same way, and answered once one card or none is
/// left to order, so the resolution finishes even when its chooser left (CR 608.2m).
pub(crate) fn settle_dig_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<(), EngineError> {
    let in_library = |id: &ObjectId| {
        state
            .objects
            .get(id)
            .is_some_and(|object| object.zone == Zone::Library)
    };
    if let WaitingFor::DigBottomOrder {
        player,
        source_id,
        cards,
    } = &state.waiting_for
    {
        if cards.iter().all(in_library) {
            return Ok(());
        }
        let chooser = *player;
        let live: Vec<_> = cards.iter().copied().filter(in_library).collect();
        effects::dig::pause_bottom_order(state, chooser, *source_id, live.clone());
        if live.len() <= 1 {
            answer_prompt_for_departure(state, events, departure_triggers, chooser, live)?;
        }
        return Ok(());
    }
    let WaitingFor::DigChoice {
        player,
        cards,
        keep_count,
        selectable_cards,
        kept_destination,
        explore_completion,
        entry_withheld,
        ..
    } = &state.waiting_for
    else {
        return Ok(());
    };
    let chooser = *player;
    // CR 608.2m + CR 800.4a: an explore whose resolution has started keeps
    // resolving after any player leaves. Its prompt is put to the explorer's
    // controller about the top card of their own library (CR 701.44a), so a
    // departed chooser's card left the game with them (CR 800.4a) and no choice
    // remains for a substitute (CR 800.4g, CR 800.4h): the prompt is answered
    // below as emptied (CR 609.3) and the explore completes (CR 701.44b).
    let resolving_explore = explore_completion.is_some();
    if !super::players::is_alive(state, chooser) && !resolving_explore {
        return Ok(());
    }
    let old_withheld = entry_withheld
        .as_ref()
        .map_or(&[][..], |w| w.cards.as_slice());
    // CR 608.2d: the departure may have taken the only host of a selectable Aura,
    // or the source of the entry ban that withheld a card.
    let candidates = selectable_cards
        .iter()
        .chain(old_withheld)
        .copied()
        .filter(in_library);
    let (live_selectable, live_withheld) = if *kept_destination == Some(Zone::Battlefield) {
        crate::game::zone_pipeline::BattlefieldPickGate::new(state, None, false, None)
            .partition(candidates)
    } else {
        (candidates.collect(), Vec::new())
    };
    if cards.iter().all(in_library)
        && live_selectable == *selectable_cards
        && live_withheld == old_withheld
    {
        return Ok(());
    }
    // CR 609.3: the keep is bounded by what it would be with every withheld card selectable.
    let keep_bound = entry_withheld
        .as_ref()
        .map_or(*keep_count, |w| w.keep_count);
    let live_cards: Vec<ObjectId> = cards.iter().copied().filter(in_library).collect();
    let emptied = live_cards.is_empty();
    // CR 800.4a: the pile or its options changed, so the recorded look no longer matches the
    // prompt.
    if let Some(frame) = state.active_ability_continuation_frame_mut() {
        frame.pending.pending_look = Default::default();
    }
    state.edit_waiting_for(|waiting| {
        if let WaitingFor::DigChoice {
            cards,
            selectable_cards,
            keep_count,
            entry_withheld,
            ..
        } = waiting
        {
            *keep_count = keep_bound.min(live_selectable.len());
            *cards = live_cards;
            *selectable_cards = live_selectable;
            *entry_withheld = (!live_withheld.is_empty()).then_some(EntryWithheldKeep {
                cards: live_withheld,
                keep_count: keep_bound,
            });
        }
    });
    if !emptied {
        return Ok(());
    }
    answer_prompt_for_departure(state, events, departure_triggers, chooser, Vec::new()).map(drop)
}

/// Is this node free of independent execution owners? The effect and the
/// edges are checked separately; an ordinary trigger condition on the saved
/// head has already been evaluated and is not run again on a decline.
pub(super) fn has_direct_execution(node: &ResolvedAbility) -> bool {
    has_direct_execution_with_trigger(node, node.triggered_definition())
}

pub(super) fn has_direct_execution_with_trigger(
    node: &ResolvedAbility,
    trigger: Option<&crate::types::ability::TriggerDefinition>,
) -> bool {
    use crate::types::ability::DetachedRemainder;

    node.repeat_for.is_none()
        && node.repeat_until.is_none()
        && node.player_scope.is_none()
        && node.optional_for.is_none()
        && node.unless_pay.is_none()
        && node.else_ability.is_none()
        && node.coin_branches.is_none()
        && node.modal.is_none()
        && node.mode_abilities.is_empty()
        && node.selected_mode_labels.is_empty()
        && node.modal_instruction_ordinal.is_none()
        && node.detached_remainder == DetachedRemainder::NoProducer
        && node.declares_chosen_group.is_none()
        && node.reads_chosen_group.is_none()
        && node.declares_return_result.is_none()
        && node.reads_return_result.is_none()
        && !trigger.is_some_and(super::triggers::has_indicated_action_limit)
}

/// CR 608.2h: the saved stack root predates resolution-time referent binding.
/// Admit only reads the root can satisfy without re-running that binder:
/// fixed amounts, the controller, and the first rider's announced player.
fn saved_optional_decline_bindings_are_complete(
    root: &ResolvedAbility,
    decline: &ResolvedAbility,
) -> bool {
    use crate::types::ability::{effect_refs_parent_target, TargetChoiceTiming, TargetFilter};
    use crate::types::game_state::ChainStep;

    if effects::ability_uses_relative_controller_scoped(root) {
        return false;
    }
    let mut node = decline;
    loop {
        let first = std::ptr::eq(node, decline);
        if !has_direct_execution(node)
            || node.source_id != root.source_id
            || node.controller != root.controller
            || node.optional
            || node.optional_player.is_some()
            || !node.targets.is_empty()
            || node_has_stack_target_declaration(node)
            || node.target_choice_timing == TargetChoiceTiming::Resolution
            || (!first && node.condition.is_some())
        {
            return false;
        }
        let target = match &node.effect {
            Effect::Draw {
                count: QuantityExpr::Fixed { .. },
                target,
            }
            | Effect::LoseLife {
                amount: QuantityExpr::Fixed { .. },
                target: Some(target),
            } => target,
            _ => return false,
        };
        match target {
            TargetFilter::Controller => {}
            TargetFilter::ParentTarget
                if first
                    && effects::should_propagate_parent_targets(root, node)
                    && effect_refs_parent_target(&node.effect) => {}
            _ => return false,
        }

        let mut children = node.child_links();
        match (children.next(), children.next()) {
            (None, None) => return true,
            (Some((ChainStep::SubAbility, child)), None) => node = child,
            _ => return false,
        }
    }
}

/// The saved tail projects to the parked tail by first-node target mirroring
/// and the recursive accepted stamp. Do not compare unrelated context fields.
fn parked_optional_sacrifice_tail_matches(
    root: &ResolvedAbility,
    mut saved: &ResolvedAbility,
    mut parked: &ResolvedAbility,
) -> bool {
    let inherited = effects::should_propagate_parent_targets(root, saved)
        .then(|| effects::inherited_parent_occurrences(root, saved));
    let mut inherited = inherited.as_deref();
    loop {
        let same_targets = match inherited.take() {
            Some(occurrences) => {
                parked.targets.len() == occurrences.len()
                    && parked.targets.iter().zip(occurrences).enumerate().all(
                        |(index, (target, (expected, pin)))| {
                            target == expected && parked.target_pin_at(index) == *pin
                        },
                    )
            }
            None => {
                parked.targets == saved.targets
                    && (0..saved.targets.len())
                        .all(|index| parked.target_pin_at(index) == saved.target_pin_at(index))
            }
        };
        if !same_targets
            || parked.effect != saved.effect
            || parked.condition != saved.condition
            || parked.sub_link != saved.sub_link
            || parked.source_id != saved.source_id
            || parked.controller != saved.controller
            || parked.optional
            || !has_direct_execution(parked)
            || !parked.context.optional_effect_performed
        {
            return false;
        }
        match (saved.sub_ability.as_deref(), parked.sub_ability.as_deref()) {
            (None, None) => return true,
            (Some(next_saved), Some(next_parked)) => {
                saved = next_saved;
                parked = next_parked;
            }
            _ => return false,
        }
    }
}

fn admitted_direct_optional_sacrifice_root(state: &GameState) -> Option<&ResolvedAbility> {
    use std::borrow::Cow;

    use crate::types::ability::SubAbilityLink;
    use crate::types::events::PlayerActionKind;
    use crate::types::game_state::StackEntryKind;

    let entry = state.resolving_stack_entry.as_ref()?;
    let StackEntryKind::TriggeredAbility {
        ability: root,
        die_result: None,
        ..
    } = &entry.kind
    else {
        return None;
    };
    if !effects::sacrifice::direct_optional_sacrifice_is_admitted(state, root)
        || root.source_id != entry.source_id
        || root.controller != entry.controller
        || !has_direct_execution(root)
        || !state
            .player_actions_this_way
            .contains(&(root.controller, PlayerActionKind::AcceptedOptionalEffect))
        || state.resolution_stack.len() != 1
        || state.die_result_this_resolution.is_some()
        || state.payment_transaction.is_some()
        || state.payment_transaction_replay
        || !state.resolving_head_payment_origin.is_fresh_choice()
        || state.resolving_spell_final_part.is_some()
        || !state.return_result_frames.is_empty()
        || state.pending_cost_move_resume.is_some()
        || state.pending_deferred_life_cost_resume.is_some()
        || state.pending_cast.is_some()
        || state.pending_replacement.is_some()
        || state.pending_liminal_entry_resume.is_some()
        || !state.liminal_entries.is_empty()
        || state.entering_aura_authority.is_some()
        || state.pending_token_battlefield_entry.is_some()
        || state.replacement_may_cost_paused
        || state.resolving_continuation_attach_host.is_some()
        || state.resolving_player_scope_tail.is_some()
        || state.pending_player_scope_choice.is_some()
        || state.pending_player_scope_unless_payment.is_some()
        || state.pending_player_scope_unless_punishment.is_some()
        || state.pending_scoped_library_search.is_some()
        || state.pending_triggered_mana_resume.is_some()
        || state.resolving_begin_game_abilities
        || super::triggers::is_pending_trigger_construction_active(state)
    {
        return None;
    }

    let frame = state.active_ability_continuation_frame()?;
    let pending = &frame.pending;
    if pending.parent_kind.is_some()
        || pending.search_attach_host.is_some()
        || pending.attachment_choice.is_some()
        || pending.attachment_remainder.is_some()
        || pending.player_scope_tail.is_some()
        || pending.player_scope_queue_end
        || pending.x_announcement.is_some()
        || !pending.head_payment_origin.is_fresh_choice()
        || pending.replacement_action.is_some()
        || pending.pending_return_result_producer.is_some()
        || pending
            .trigger_context
            .as_ref()
            .is_some_and(|context| context.die_result.is_some())
        || frame.choose_zone_trigger_context != pending.trigger_context
    {
        return None;
    }

    let saved = root.sub_ability.as_deref()?;
    if saved.sub_link != SubAbilityLink::SequentialSibling
        || !saved
            .condition
            .as_ref()
            .is_some_and(crate::types::ability::AbilityCondition::is_not_optional_effect_performed)
        || !matches!(
            effects::optional_decline_branch(state, root),
            Some(Cow::Borrowed(decline)) if std::ptr::eq(decline, saved)
        )
        || !saved_optional_decline_bindings_are_complete(root, saved)
        || !parked_optional_sacrifice_tail_matches(root, saved, &pending.chain)
    {
        return None;
    }

    Some(root)
}

fn reconcile_direct_optional_sacrifice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    use crate::types::events::PlayerActionKind;
    use crate::types::game_state::ResolvingTriggerContext;
    use crate::types::resolution::OptionalEffectFrame;

    let (Some(root), WaitingFor::EffectZoneChoice { player, .. }) = (
        admitted_direct_optional_sacrifice_root(state),
        &state.waiting_for,
    ) else {
        return Ok(DepartureSettlement::NotSettled);
    };
    // CR 800.4f: a departed chooser cannot pay, irrespective of the pool.
    // CR 800.4a + CR 608.2d: for a living chooser, departure can both remove
    // and restore legal options. Refresh a payable offer, not the decision:
    // even a pool of exactly the required size needs an answer.
    if super::players::is_alive(state, *player)
        && !effects::sacrifice::optional_sacrifice_is_infeasible(state, root)
    {
        if let Some(live) = refreshed_direct_optional_sacrifice_cards(state, root) {
            let chooser = state.edit_waiting_for(|waiting_for| match waiting_for {
                WaitingFor::EffectZoneChoice { player, cards, .. } => {
                    *cards = live;
                    Some(*player)
                }
                _ => None,
            });
            if let Some(chooser) = chooser {
                state.priority_player = chooser;
            }
        }
        return Ok(DepartureSettlement::NotSettled);
    }

    // CR 118.3 + CR 118.12: a cost that cannot be paid in full takes the
    // ordinary decline.
    let ability = Box::new(root.clone());
    let Some(frame) = state
        .take_active_ability_continuation()
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let PendingContinuation {
        trigger_context,
        trigger_firing,
        return_result_occurrence,
        replacement_action,
        ..
    } = frame.pending;
    let (trigger_event, trigger_events, trigger_match_count, damage_total) = match trigger_context {
        Some(ResolvingTriggerContext {
            event,
            events,
            match_count,
            damage_total,
            die_result: _,
        }) => (event, events, match_count, damage_total),
        None => (None, Vec::new(), None, None),
    };
    effects::restore_continuation_trigger_firing(state, trigger_firing);
    effects::edit_player_actions_this_way(state, |actions| {
        actions.remove(&(ability.controller, PlayerActionKind::AcceptedOptionalEffect))
    });
    super::engine_payment_choices::set_active_priority(state);
    state.push_optional_effect_frame(OptionalEffectFrame {
        ability,
        trigger_event,
        trigger_events,
        trigger_match_count,
        damage_total,
        return_result_occurrence,
        replacement_action,
        completed_look: Default::default(),
        parked_poll: None,
        prompt_owner: crate::types::OptionalEffectPromptOwner::Frame,
    });

    // CR 608.2n + CR 117.5: the ordinary boundary still owns finalization
    // and placement. Collect only the answer span that concession won't scan.
    let answer_start = events.len();
    let mut answer_events = Vec::new();
    let waiting = super::engine_payment_choices::handle_optional_effect_choice(
        state,
        false,
        &mut answer_events,
    )?;
    events.extend(answer_events);
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(waiting, WaitingFor::Priority { .. })
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(
            state,
            events,
            answer_start,
            None,
        );
    }
    Ok(DepartureSettlement::Settled)
}

fn refreshed_direct_optional_sacrifice_cards(
    state: &GameState,
    root: &ResolvedAbility,
) -> Option<Vec<ObjectId>> {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &state.waiting_for else {
        return None;
    };
    let Effect::Sacrifice { target, .. } = &root.effect else {
        return None;
    };
    // Admission binds the original chooser and a typed population, so
    // neither a tracked-set sentinel nor a scoped-player rebind can apply.
    let live: Vec<_> =
        effects::sacrifice::sacrifice_candidates(state, root, target, *player).collect();
    if *cards == live {
        return None;
    }
    if cards.len() == live.len() {
        let mut members: HashSet<_> = live.iter().copied().collect();
        if cards.iter().all(|id| members.remove(id)) {
            return None;
        }
    }
    Some(live)
}

/// CR 800.4a + CR 101.4 + CR 608.2m: after a player leaves, continue an open
/// player-scope sacrifice with the players and objects still in the game:
/// republish the current chooser's prompt, settle it through this handler, or
/// resume a batch whose CR 616.1 chooser left. Reports whether it settled, so
/// a departed controller's spell the settlement continued is not retired.
pub(crate) fn settle_player_scope_sacrifice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    if state.pending_player_scope_sacrifice_choice.is_none() {
        if matches!(
            state.waiting_for,
            WaitingFor::EffectZoneChoice {
                effect_kind: EffectKind::Sacrifice,
                zone: Zone::Battlefield,
                is_cost_payment: false,
                ..
            }
        ) {
            if let Some(mut pending) = take_pending_damage_rider_choices(state)? {
                effects::deal_damage::reconcile_damage_rider_choices(state, &mut pending);
                if let Some(prompt) = effects::deal_damage::damage_rider_prompt(&pending) {
                    park_damage_rider_prompt(state, pending, prompt);
                    return Ok(DepartureSettlement::NotSettled);
                }
                let event_start = events.len();
                let outcome = finish_damage_rider_choices(state, pending, events)?;
                adopt_answer_after_departure(
                    state,
                    events,
                    departure_triggers,
                    event_start,
                    outcome,
                );
                return Ok(DepartureSettlement::Settled);
            }
        }
        return reconcile_direct_optional_sacrifice_after_departure(
            state,
            events,
            departure_triggers,
        );
    }
    match effects::reconcile_player_scope_sacrifice(state) {
        effects::PlayerScopeSacrificeReconciliation::Unchanged
        | effects::PlayerScopeSacrificeReconciliation::Retired => {
            Ok(DepartureSettlement::NotSettled)
        }
        effects::PlayerScopeSacrificeReconciliation::Prompted(chooser) => {
            // The republished prompt always names a living chooser.
            state.priority_player = chooser;
            Ok(DepartureSettlement::NotSettled)
        }
        effects::PlayerScopeSacrificeReconciliation::Settle { chooser, cards } => {
            // CR 800.4a: priority never names a player who has left the game.
            if super::players::is_alive(state, chooser) {
                state.priority_player = chooser;
            }
            let waiting_for = state.waiting_for.clone();
            let event_start = events.len();
            let outcome = handle_resolution_choice(
                state,
                waiting_for,
                GameAction::SelectCards { cards },
                events,
            )?;
            adopt_answer_after_departure(state, events, departure_triggers, event_start, outcome);
            Ok(DepartureSettlement::Settled)
        }
        effects::PlayerScopeSacrificeReconciliation::Resume { departed_chooser } => {
            // CR 800.4a: priority passes to the next player still in the game;
            // `drain_pending_continuation` runs only under a priority wait.
            set_priority(state, super::players::next_player(state, departed_chooser));
            // CR 603.10a: the departure's own zone changes are not part of the
            // sacrifice batch's event span (a resumed batch's span starts at the
            // beginning of the buffer it is handed).
            let base = events.len();
            let mut resumed = Vec::new();
            let resume = super::engine_replacement::resume_paused_player_scope_sacrifice(
                state,
                &mut resumed,
            )?;
            events.extend(resumed);
            // CR 608.2c + CR 117.3b + CR 800.4j: the common priority boundary the
            // answered routes end in: it finishes the resolution's remaining
            // frames and settles a finished ability's carrier, giving priority to
            // the active player (or the next living seat). Inert under a prompt;
            // an instant or sorcery still owing its final part is left to the
            // action boundary's final-part convergence (CR 608.2n).
            resume_with_error_propagation(state, events)?;
            let tail_end = events.len();
            // CR 603.2 + CR 603.10a: a concession is not scanned by the post-action
            // pipeline, so the resumed batch's observers ("whenever a creature
            // dies", "whenever a player sacrifices") are collected here, through
            // the authority the answered sacrifice uses for its own batch.
            if matches!(
                resume,
                super::engine_replacement::PausedPlayerScopeSacrificeResume::Completed { .. }
            ) {
                if let Some(outcome) = finish_sacrifice_answer(state, events, base) {
                    // No reducer adopts a departure's wait; adopt it here.
                    adopt_departure_choice_outcome(state, events, outcome, base);
                }
                if departure_triggers == DepartureTriggers::CollectedByDeparture {
                    // CR 603.2c + CR 603.7: the completed sacrifice batch
                    // above owns only its span, not its later instruction tail.
                    if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                        super::triggers::collect_unclaimed_triggers_into_deferred(
                            state,
                            &events[..tail_end],
                            base,
                            None,
                        );
                    } else {
                        super::triggers::park_observer_triggers_if_paused(state, events, base);
                    }
                }
            }
            // The resume's wait is deliberately not adopted: it is a clone of
            // `state.waiting_for` taken inside the helper, and the boundary and
            // collection above may since have replaced that wait.
            Ok(DepartureSettlement::Settled)
        }
    }
}

/// CR 800.4a + CR 101.4 + CR 608.2m: after a player leaves, continue an open
/// player-scope return ("each player returns a permanent they control…") or
/// discard ("each opponent discards a card") with the players and objects still
/// in the game: republish the current chooser's prompt, or settle it through
/// this handler so the collected choices are delivered as one batch. Reports
/// whether it settled, so a departed controller's spell the settlement
/// continued is not retired.
pub(crate) fn settle_player_scope_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    // CR 800.4a + CR 805.6: keep surviving choices and selections.
    turns::reconcile_cleanup_order(state);
    if let WaitingFor::DiscardToHandSize { player, .. } = state.waiting_for {
        if state.pending_cleanup_discards.is_some() && !super::players::is_alive(state, player) {
            if departure_triggers != DepartureTriggers::CollectedByDeparture {
                // CR 704.3 + CR 514.3a: the enclosing SBA pass must finish and
                // collect its whole batch before any trigger can be placed.
                let batch = state
                    .pending_cleanup_discards
                    .take()
                    .expect("departed cleanup chooser retains collection authority");
                let start = events.len();
                turns::deliver_cleanup_discards_before_sba(state, *batch, start, events);
                return Ok(DepartureSettlement::Settled);
            }
            let event_start = events.len();
            let outcome = handle_resolution_choice(
                state,
                WaitingFor::DiscardToHandSize {
                    player,
                    count: 0,
                    cards: Vec::new(),
                },
                GameAction::SelectCards { cards: Vec::new() },
                events,
            )?;
            adopt_departure_choice_outcome(state, events, outcome, event_start);
            return Ok(DepartureSettlement::Settled);
        }
    }
    match effects::scoped_discard::reconcile_player_scope_discard(state) {
        effects::scoped_discard::PlayerScopeDiscardReconciliation::Unchanged
        | effects::scoped_discard::PlayerScopeDiscardReconciliation::Retired => {}
        effects::scoped_discard::PlayerScopeDiscardReconciliation::Settle => {
            // CR 800.4a: the departed chooser's prompt admits only the empty
            // answer; answering it continues the walk for the players left.
            let waiting_for = state.waiting_for.clone();
            let event_start = events.len();
            let outcome = handle_resolution_choice(
                state,
                waiting_for,
                GameAction::SelectCards { cards: Vec::new() },
                events,
            )?;
            adopt_departure_choice_outcome(state, events, outcome, event_start);
            return Ok(DepartureSettlement::Settled);
        }
    }
    match effects::bounce::reconcile_player_scope_bounce(state) {
        effects::bounce::PlayerScopeBounceReconciliation::Unchanged
        | effects::bounce::PlayerScopeBounceReconciliation::Retired => {
            Ok(DepartureSettlement::NotSettled)
        }
        effects::bounce::PlayerScopeBounceReconciliation::Prompted(chooser) => {
            state.priority_player = chooser;
            Ok(DepartureSettlement::NotSettled)
        }
        effects::bounce::PlayerScopeBounceReconciliation::Settle { chooser, cards } => {
            // CR 800.4a: priority never names a player who has left the game.
            if super::players::is_alive(state, chooser) {
                state.priority_player = chooser;
            }
            let waiting_for = state.waiting_for.clone();
            let event_start = events.len();
            let outcome = handle_resolution_choice(
                state,
                waiting_for,
                GameAction::SelectCards { cards },
                events,
            )?;
            adopt_departure_choice_outcome(state, events, outcome, event_start);
            Ok(DepartureSettlement::Settled)
        }
    }
}

/// CR 800.4a + CR 800.4f + CR 101.4: after a player leaves, bring an open
/// choose-all-then-act unless poll in line with the players still in the game.
/// A departed seat pays nothing; a departed controller's resolving ability
/// ceases to exist. When the departure completes collection, the poll is
/// delivered here and the resolution's remaining tail is left to the
/// departure's caller (`DepartureResume::ResolutionTail`), which resumes it and
/// runs the action's one post-action pipeline.
pub(crate) fn settle_simultaneous_unless_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<super::elimination::DepartureResume, EngineError> {
    use super::elimination::DepartureResume;
    use effects::simultaneous_unless::{DeliveryOutcome, SimultaneousUnlessReconciliation};

    match effects::simultaneous_unless::reconcile_after_departure(state, events) {
        SimultaneousUnlessReconciliation::Unchanged | SimultaneousUnlessReconciliation::Retired => {
            Ok(DepartureResume::Settled)
        }
        // CR 800.4f: the paused step's prompt names a living chooser; its answer
        // resumes the delivery through the continuation drain.
        SimultaneousUnlessReconciliation::DeliveryParked => Ok(DepartureResume::Settled),
        // CR 800.4a + CR 603.2 + CR 603.2c: the delivery's held events happened;
        // they are collected once, since they were never in a buffer while held.
        // A paused step whose chooser is still in the game keeps its prompt
        // (CR 616.1 + CR 614.1: the event is already under way).
        SimultaneousUnlessReconciliation::DeliveryRetired { released_from } => {
            super::triggers::collect_departure_triggers_into_deferred(
                state,
                events,
                released_from,
                None,
            );
            Ok(DepartureResume::Settled)
        }
        SimultaneousUnlessReconciliation::Prompted(chooser) => {
            // CR 117.2e: the republished prompt is the wait; it names a living
            // chooser.
            state.priority_player = chooser;
            Ok(DepartureResume::Settled)
        }
        SimultaneousUnlessReconciliation::Settle => {
            // Taking the carrier releases the poll's hold on its resolution, so
            // no priority wait ever coexists with a live carrier (CR 117.2e).
            let carrier = state
                .pending_simultaneous_unless
                .take()
                .expect("a settled poll keeps its carrier");
            // CR 117.2e + CR 117.3b + CR 800.4j: provisional. No player has
            // priority while the ability is still resolving, but the caller's
            // resume runs only under a priority wait; this names the seat the
            // completed resolution's own grant gives priority to.
            set_priority(state, super::engine::living_priority_seat(state));
            // The delivery appends into the action's buffer from its current end:
            // a pause moves only the delivery's own events (from that end) into its
            // held set or the sacrifice batch's deferred span (CR 603.10), so the
            // concession's earlier events stay in this buffer.
            let outcome = effects::simultaneous_unless::deliver(state, *carrier, events, 0)
                .map_err(|error| EngineError::InvalidAction(format!("{error:?}")))?;
            match outcome {
                DeliveryOutcome::Delivered { span } => {
                    // CR 603.2 + CR 603.2c: the delivery's triggered abilities are
                    // collected once and every occurrence scanned is claimed, so
                    // the caller's pipeline places them without collecting them
                    // again (CR 603.3b).
                    super::triggers::collect_departure_triggers_into_deferred(
                        state, events, span.start, None,
                    );
                    if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                        // CR 117.2e + CR 608.2c: the resolution is still under
                        // way and owes its tail.
                        Ok(DepartureResume::ResolutionTail)
                    } else {
                        // A delivery primitive's prompt is the wait; its answer
                        // settles the resolution.
                        Ok(DepartureResume::Settled)
                    }
                }
                // CR 616.1: the replacement choice is the wait; its resume runs
                // the parked remainder and its own pipeline.
                DeliveryOutcome::Paused => Ok(DepartureResume::Settled),
            }
        }
    }
}

/// CR 800.4a + CR 608.2d + CR 608.2m: after a player leaves, bring an open
/// resolution-time object choice ("choose a creature you control") back in line
/// with the game. The candidates stored on the prompt were scanned when it was
/// raised; the leaving player's objects are gone and their control effects have
/// ended, and a player can't choose an illegal or impossible option.
///
/// - The chooser is still in the game and two or more objects are eligible: the
///   prompt is re-offered with the current set.
/// - The chooser is still in the game and one or no object is eligible: the
///   parked instruction runs again, binding the only candidate or recording that
///   the choice named nothing, exactly as when it is first reached.
/// - The chooser left and still controls the resolving object as last known:
///   the parked instruction runs again for them; they control nothing now, so
///   it records that the choice named nothing.
/// - The chooser left and the resolving spell reverted to another controller
///   (CR 109.5: "you" is that player now): the parked instruction runs again
///   for that controller, prompting them among the objects they control.
/// - An accepted optional counter placement with no eligible recipient or a
///   different chooser returns to its ordinary optional gate.
///
/// When the parked instruction runs again and does not prompt, the resolution's
/// remaining instructions run here, and the events they emit are collected for
/// triggers (a concession is not scanned by the post-action pipeline). If those
/// instructions pause again, this retains the triggers of the events already
/// produced and nothing more: finishing the paused instruction belongs to its
/// own handler, and `DestroyAll` does not resume the objects after the one a
/// replacement-order prompt interrupted (`effects/destroy.rs`). Reports whether
/// it settled, so a departed controller's spell this continued is not retired
/// as eliminated.
pub(crate) fn settle_resolution_object_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<DepartureSettlement, EngineError> {
    // CR 109.5 + CR 800.4a: when the departure ended a control effect over the
    // resolving spell (the player who took it with Commandeer left), the spell is
    // its previous controller's again and "you" is that player. The parked
    // instruction runs again for them: it prompts them among the objects they
    // control, binds their only candidate, or records that the choice named
    // nothing. CR 800.4g does not apply: the instruction asks its controller,
    // who is still in the game.
    let reverted_to = effects::rebind_open_resolution_object_choice_to_live_controller(state);
    let Some(current) = effects::open_resolution_object_choice_candidates(state)
        .map_err(|error| EngineError::InvalidAction(error.to_string()))?
    else {
        return settle_copy_chosen_selection_after_departure(state, events);
    };
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &state.waiting_for else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let chooser = *player;
    if let Some(controller) = reverted_to {
        // CR 800.4a: priority never names a player who has left the game.
        let holder = if super::players::is_alive(state, controller) {
            controller
        } else {
            super::players::next_player(state, controller)
        };
        set_priority(state, holder);
    } else if super::players::is_alive(state, chooser) {
        if cards.len() == current.len() && current.iter().all(|id| cards.contains(id)) {
            return Ok(DepartureSettlement::NotSettled);
        }
        if current.len() >= 2 {
            state.edit_waiting_for(|waiting| {
                if let WaitingFor::ChooseFromZoneChoice { cards, .. } = waiting {
                    *cards = current;
                }
            });
            return Ok(DepartureSettlement::NotSettled);
        }
        set_priority(state, chooser);
    } else {
        // CR 800.4a: priority never names a player who has left the game.
        set_priority(state, super::players::next_player(state, chooser));
    }
    // CR 608.2d + CR 118.12: accepting the offer provisionally cannot pay for
    // the rider when no recipient can be chosen. CR 109.5 + CR 800.4a: a
    // returning controller makes their own decision about the optional step.
    if current.is_empty() || reverted_to.is_some() {
        let accepted = state
            .active_ability_continuation_frame_mut()
            .map(|frame| &mut frame.pending.chain)
            .filter(|chain| chain.accepted_counter_placement.is_some());
        if let Some(chain) = accepted {
            chain.accepted_counter_placement = None;
            chain.optional = true;
            chain.set_optional_effect_performed_recursive(false);
            effects::edit_player_actions_this_way(state, |actions| {
                actions.remove(&(
                    chooser,
                    crate::types::events::PlayerActionKind::AcceptedOptionalEffect,
                ))
            });
        }
    }
    resume_instructions_after_departure(state, events)?;
    Ok(DepartureSettlement::Settled)
}

/// CR 508.4 + CR 608.2d + CR 609.3 + CR 800.4a: recompute the entering
/// attacker's destinations after a departure removes defenders or changes
/// control of their permanents. A sole destination is forced, several need
/// a fresh choice, and an entrant with no legal destination stays out of combat.
pub(crate) fn settle_entry_attack_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::EntryAttackTargetChoice {
        player,
        object_id,
        purpose,
        ..
    } = state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    match purpose {
        crate::types::game_state::AttackTargetChoicePurpose::Reselect => {
            return Ok(DepartureSettlement::NotSettled)
        }
        crate::types::game_state::AttackTargetChoicePurpose::MustAttack => {
            // CR 800.4a + CR 608.2d + CR 608.2m: the spell still finishes, even if
            // it left with its owner. The cursor skips vanished tokens and rechecks
            // each remaining token's controller and defenders.
            set_priority(state, super::engine::living_priority_seat(state));
            resume_instructions_after_departure(state, events)?;
            return Ok(match state.waiting_for {
                WaitingFor::EntryAttackTargetChoice {
                    purpose: crate::types::game_state::AttackTargetChoicePurpose::MustAttack,
                    ..
                } => DepartureSettlement::NotSettled,
                _ => DepartureSettlement::Settled,
            });
        }
        crate::types::game_state::AttackTargetChoicePurpose::EnterAttacking => {}
    }

    if !super::players::is_alive(state, player) {
        return Ok(DepartureSettlement::NotSettled);
    }
    let controller = state
        .objects
        .get(&object_id)
        .filter(|object| object.zone == Zone::Battlefield)
        .map(|object| object.controller);
    if controller.is_some_and(|controller| {
        super::combat::choose_entry_attack_target_or_enter(state, object_id, controller).is_some()
    }) {
        return Ok(DepartureSettlement::NotSettled);
    }

    set_priority(state, player);
    resume_instructions_after_departure(state, events)?;
    Ok(DepartureSettlement::Settled)
}

/// CR 509.4 + CR 506.3e + CR 800.4a: recompute an entering blocker's live
/// legal attackers after a departure removes attackers or changes their
/// control. A sole attacker is forced, several re-offer the prompt, and none
/// settles the token unblocking (CR 609.3). A vanished entrant's parked work
/// is retired by resuming under a living priority seat; its departed creator's
/// remaining tokens are not made (CR 800.4b).
pub(crate) fn settle_entry_blocking_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::EntryBlockingAttackerChoice {
        player, object_id, ..
    } = state.waiting_for.clone()
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let Some(controller) = state
        .objects
        .get(&object_id)
        .filter(|object| object.zone == Zone::Battlefield)
        .map(|object| object.controller)
        .filter(|controller| super::players::is_alive(state, *controller))
    else {
        // The unrecorded entrant ceased with its owner or controller (CR 800.4a): retire
        // every queued finalizer/continuation for that object explicitly
        // (CR 800.4b: its departed creator's remaining tokens are not made)
        // instead of resuming work against a missing object. Then resume the
        // surviving continuation for a living priority seat.
        super::effects::token::retire_vanished_token_entry_continuation(state, object_id);
        set_priority(state, super::engine::living_priority_seat(state));
        resume_instructions_after_departure(state, events)?;
        return Ok(DepartureSettlement::Settled);
    };
    // The entrant's current controller chooses (CR 109.5); if it survives,
    // recompute live candidates and either force/clear or re-offer the prompt.
    if super::combat::choose_entry_blocking_attacker_or_enter(state, object_id, controller, events)
        .is_some()
    {
        return Ok(DepartureSettlement::NotSettled);
    }
    let holder = if super::players::is_alive(state, player) && player == controller {
        player
    } else {
        controller
    };
    set_priority(state, holder);
    resume_instructions_after_departure(state, events)?;
    Ok(DepartureSettlement::Settled)
}

/// CR 800.4a + CR 608.2d: refresh the copy-source options after the
/// departure removes objects or ends control effects. Revisit the current
/// chooser through the normal walk so an impossible choice is skipped
/// (CR 101.3) and a forced single is recorded exactly as on first entry.
fn settle_copy_chosen_selection_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::EachPlayerCopyChosenSelection {
        player,
        eligible,
        min,
        max,
        choose_filter,
        copy_modifications,
        scale,
        choose_scope,
        source_id,
        source_controller,
        remaining_players,
        all_choices,
        scoped_players,
        trigger_event,
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let player = *player;
    if !super::players::is_alive(state, player) {
        return Ok(DepartureSettlement::NotSettled);
    }
    let params = effects::each_player_copy_chosen::CopyChosenParams {
        choose_filter: choose_filter.clone(),
        min: *min,
        max: *max,
        copy_modifications: copy_modifications.clone(),
        scale: scale.clone(),
        choose_scope: *choose_scope,
        source_id: *source_id,
        source_controller: *source_controller,
        scoped_players: scoped_players.clone(),
        trigger_event: trigger_event.clone(),
    };
    let previous_trigger_event = std::mem::replace(
        &mut state.current_trigger_event,
        params.trigger_event.clone(),
    );
    let current = params.eligible_objects(state, player);
    state.current_trigger_event = previous_trigger_event;
    if current.len() == eligible.len()
        && current
            .iter()
            .all(|id| eligible.contains(&TargetRef::Object(*id)))
    {
        return Ok(DepartureSettlement::NotSettled);
    }

    let players_left = std::iter::once(player)
        .chain(remaining_players.iter().copied())
        .collect();
    let all_choices = all_choices.clone();
    let base = events.len();
    advance_copy_chosen_selection(state, player, players_left, all_choices, &params, events)?;
    // The walk re-offered the live pool, prompted the next chooser, or paused the
    // copy on a replacement choice: that prompt still stands.
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        super::triggers::park_observer_triggers_if_paused(state, events, base);
        return Ok(DepartureSettlement::NotSettled);
    }
    resume_departure_instructions_and_collect_span(state, events, base)?;
    Ok(DepartureSettlement::Settled)
}

fn advance_copy_chosen_selection(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    players_left: Vec<crate::types::player::PlayerId>,
    all_choices: Vec<CopyChosenSelection>,
    params: &effects::each_player_copy_chosen::CopyChosenParams,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    // Priority sentinel: `advance_to_next_player` writes `waiting_for` only when
    // it prompts the next chooser or the action phase pauses.
    set_priority(state, player);
    // Restore the original trigger context while the choice walk continues.
    let previous_trigger_event = std::mem::replace(
        &mut state.current_trigger_event,
        params.trigger_event.clone(),
    );
    let result = effects::each_player_copy_chosen::advance_to_next_player(
        state,
        players_left,
        all_choices,
        params,
        events,
    );
    state.current_trigger_event = previous_trigger_event;
    result.map_err(|error| EngineError::InvalidAction(format!("{error:?}")))
}

/// CR 800.4a + CR 608.2c + CR 609.3: after a player leaves, an open
/// resolution-time player choice ("choose an opponent", "choose a different
/// opponent") is brought back in line with the game, exactly as an object
/// choice is ([`settle_resolution_object_choice_after_departure`]). The
/// options stored on the prompt were enumerated when it was raised; the
/// leaving player is no longer a player who can be chosen (CR 608.2d: a player
/// can't choose an option that's illegal or impossible), so a later answer
/// naming them must not be accepted or recorded.
///
/// - Every stored option is still choosable: nothing changes.
/// - Some option remains: the prompt is re-offered with those options only, so
///   a stale selection of the departed player is rejected like any non-option.
/// - No option remains: the choice is impossible and does nothing (CR 609.3),
///   exactly as when the instruction is first reached with nothing to choose
///   from (`choose::resolve`'s empty-options path). It records no answer, and
///   the resolution's remaining instructions run here: a per-object
///   repetition's later members find no option the same way, and the
///   instruction that follows the repetition (Dack Fayden's "each opponent
///   gains control of the permanent for which they were chosen") performs only
///   the assignments already made.
///
/// A chooser who left is settled by the departure's own prompt teardown
/// (`abandon_source_bound_resolution_prompt`), and an as-enters choice
/// answers its parked entry (CR 614.12a), which the departure tears down with
/// that entry; neither is reconciled here. Reports whether it settled, so a
/// departed controller's spell this continued is not retired as eliminated.
pub(crate) fn settle_player_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::NamedChoice {
        player: chooser,
        choice_type,
        options,
        source,
        persist_player,
        free_entry: None,
        ..
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    // CR 805.6 + CR 800.4g: the team orders outstanding decisions, including
    // those answered on behalf of departed seats.
    let table_quality_team_order = source.is_none()
        && persist_player.is_none()
        && effects::choose::awaits_table_quality_team_order(state);
    if !choice_type.chooses_player()
        || table_quality_team_order
        || (source.is_none() && effects::scoped_library_search::awaits_team_order(state))
        || source.as_ref().is_some_and(|source| {
            source.binding == crate::types::game_state::NamedChoiceSourceBinding::PendingEntry
        })
        || !super::players::is_alive(state, *chooser)
    {
        return Ok(DepartureSettlement::NotSettled);
    }
    let chooser = *chooser;
    // The one choosable-seat predicate every option enumeration routes through
    // (`players::player_exists_for_choice`): a seat that left is not offered.
    let eligible: Vec<String> = options
        .iter()
        .filter(|option| {
            option.parse::<u8>().is_ok_and(|id| {
                super::players::player_exists_for_choice(state, crate::types::player::PlayerId(id))
            })
        })
        .cloned()
        .collect();
    if eligible.len() == options.len() {
        return Ok(DepartureSettlement::NotSettled);
    }
    if !eligible.is_empty() {
        state.edit_waiting_for(|waiting| {
            if let WaitingFor::NamedChoice { options, .. } = waiting {
                *options = eligible;
            }
        });
        return Ok(DepartureSettlement::NotSettled);
    }
    // CR 609.3: an impossible choice does nothing; dependents of its missing
    // value are skipped and independent instructions proceed, as on the
    // empty-options path of `choose::resolve`.
    state.cost_payment_failed_flag = true;
    set_priority(state, chooser);
    resume_instructions_after_departure(state, events)?;
    Ok(DepartureSettlement::Settled)
}

fn build_outside_game_subset_opponent_chooser(
    owner: crate::types::player::PlayerId,
    candidates: Vec<crate::types::player::PlayerId>,
    subset: crate::types::game_state::PendingOutsideGameSubset,
) -> WaitingFor {
    WaitingFor::ChooseFromZoneOpponentChooser {
        prior_choices: Default::default(),
        player: owner,
        candidates,
        ability: Box::new(ResolvedAbility::new(
            Effect::SearchOutsideGame {
                filter: crate::types::ability::TargetFilter::Any,
                count: crate::types::ability::QuantityExpr::Fixed {
                    value: subset.count as i32,
                },
                reveal: false,
                destination: subset.destination,
                source_pool: crate::types::ability::OutsideGameSourcePool::Sideboard,
                selection_constraint: crate::types::ability::SearchSelectionConstraint::None,
                opponent_choice: None,
            },
            vec![],
            subset.source_id,
            owner,
        )),
        purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
        outside_game_subset: Some(Box::new(subset)),
        suspended_vote: None,
        suspended_auction: None,
    }
}

/// CR 800.4a + CR 800.4d + CR 800.4g: after a player leaves the game, reconcile
/// an open outside-game search or subset-choice prompt (`Stage 1`, `Stage 1.5`
/// `ChooseFromZoneOpponentChooser { purpose: OutsideGameSubset }`, or `Stage 2`
/// `OutsideGameChoice { stage: ChooseRevealedSubset { owner } }`).
///
/// - If the pool owner has left the game (CR 800.4a + CR 800.4d), drop the
///   prompt and clear any active ability continuation without bringing cards
///   into the game for them, handing priority to `living_priority_seat(state)`.
/// - If a `Stage 1.5` candidate opponent left while `owner` is alive, prune
///   `candidates` to living players; collapse directly to `Stage 2` when one
///   candidate remains, or finish the continuation when none remains.
/// - If the `Stage 2` choosing opponent left while `owner` is alive (CR 800.4g),
///   re-offer the revealed subset to `owner`'s surviving choosable opponents
///   (directly to the sole opponent, via `Stage 1.5` when 2+ survive, or finish
///   the continuation when none survives).
pub(crate) fn settle_outside_game_subset_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DepartureSettlement {
    match state.waiting_for.clone() {
        WaitingFor::ChooseFromZoneOpponentChooser {
            player,
            candidates,
            purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
            outside_game_subset,
            suspended_vote: _,
            suspended_auction: _,
            prior_choices,
            ability,
        } => {
            let owner = outside_game_subset
                .as_ref()
                .map(|subset| subset.owner)
                .unwrap_or(player);
            // CR 800.4a + CR 800.4d: if the spell/pool owner left the game, no
            // card may be created for them; drop the prompt and continuation.
            if !super::players::is_alive(state, owner) || !super::players::is_alive(state, player) {
                let _ = state.clear_active_ability_continuation();
                state.set_waiting_for(WaitingFor::Priority {
                    player: super::engine::living_priority_seat(state),
                });
                return DepartureSettlement::NotSettled;
            }
            let Some(subset) = outside_game_subset else {
                finish_with_continuation(state, owner, events);
                return DepartureSettlement::Settled;
            };
            let orig_len = candidates.len();
            let surviving: Vec<crate::types::player::PlayerId> = candidates
                .into_iter()
                .filter(|&p| super::players::is_alive(state, p))
                .collect();
            match surviving.as_slice() {
                [] => {
                    finish_with_continuation(state, owner, events);
                    DepartureSettlement::Settled
                }
                [sole_opponent] => {
                    state.set_waiting_for(WaitingFor::OutsideGameChoice {
                        player: *sole_opponent,
                        source_id: subset.source_id,
                        choices: subset.choices,
                        count: subset.count,
                        reveal: false,
                        up_to: false,
                        destination: subset.destination,
                        constraint: crate::types::ability::SearchSelectionConstraint::None,
                        stage:
                            crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset {
                                owner: subset.owner,
                            },
                        selection_mode:
                            crate::types::game_state::OutsideGameSelectionMode::Standard,
                    });
                    DepartureSettlement::NotSettled
                }
                _ => {
                    if surviving.len() != orig_len {
                        state.set_waiting_for(WaitingFor::ChooseFromZoneOpponentChooser {
                            prior_choices,
                            player,
                            candidates: surviving,
                            ability,
                            purpose: ZoneOpponentChooserPurpose::OutsideGameSubset,
                            outside_game_subset: Some(subset),
                            suspended_vote: None,
                            suspended_auction: None,
                        });
                    }
                    DepartureSettlement::NotSettled
                }
            }
        }
        WaitingFor::OutsideGameChoice {
            player,
            source_id,
            choices,
            count,
            destination,
            stage: crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset { owner },
            ..
        } => {
            // CR 800.4a + CR 800.4d: if the spell/pool owner has left the game,
            // do not allow any opponent to bring cards into the departed
            // owner's zone; drop the prompt and active continuation.
            if !super::players::is_alive(state, owner) {
                let _ = state.clear_active_ability_continuation();
                state.set_waiting_for(WaitingFor::Priority {
                    player: super::engine::living_priority_seat(state),
                });
                return DepartureSettlement::NotSettled;
            }
            if super::players::is_alive(state, player) {
                return DepartureSettlement::NotSettled;
            }
            // CR 800.4g: the choosing opponent left the game while the owner
            // survives; the controller chooses another opponent if possible.
            let surviving_opponents: Vec<crate::types::player::PlayerId> =
                super::players::choosable_opponents(state, owner)
                    .into_iter()
                    .filter(|&p| super::players::is_alive(state, p))
                    .collect();
            match surviving_opponents.as_slice() {
                [] => {
                    finish_with_continuation(state, owner, events);
                    DepartureSettlement::Settled
                }
                [sole_opponent] => {
                    state.set_waiting_for(WaitingFor::OutsideGameChoice {
                        player: *sole_opponent,
                        source_id,
                        choices,
                        count,
                        reveal: false,
                        up_to: false,
                        destination,
                        constraint: crate::types::ability::SearchSelectionConstraint::None,
                        stage:
                            crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset {
                                owner,
                            },
                        selection_mode:
                            crate::types::game_state::OutsideGameSelectionMode::Standard,
                    });
                    DepartureSettlement::NotSettled
                }
                _ => {
                    let subset = crate::types::game_state::PendingOutsideGameSubset {
                        owner,
                        source_id,
                        choices,
                        count,
                        destination,
                    };
                    state.set_waiting_for(build_outside_game_subset_opponent_chooser(
                        owner,
                        surviving_opponents,
                        subset,
                    ));
                    DepartureSettlement::NotSettled
                }
            }
        }
        WaitingFor::OutsideGameChoice { player, .. } => {
            // CR 800.4a + CR 800.4d: Stage 1 (`RevealForSubsetChoice`) or
            // `Direct` owner left the game; drop any parked continuation so
            // resolution does not strand behind priority.
            if !super::players::is_alive(state, player) {
                let _ = state.clear_active_ability_continuation();
                state.set_waiting_for(WaitingFor::Priority {
                    player: super::engine::living_priority_seat(state),
                });
            }
            DepartureSettlement::NotSettled
        }
        _ => DepartureSettlement::NotSettled,
    }
}

/// CR 800.4a + CR 101.4 + CR 608.2m + CR 102.1: after a player leaves, settle
/// the open "may" offer that player held as the ability's bound
/// `scoped_player`: a seat leg of an "each player/opponent" instruction (Sail
/// into the West's "each player may discard their hand and draw seven cards";
/// Kwain, Itinerant Meddler's "Each player may draw a card") or a single bound
/// player (Braids, Conjurer Adept's "that player may put an artifact, creature,
/// or land card from their hand onto the battlefield"; a damaged or lone target
/// player). A player who left is no longer in the game, so they make no choice:
/// the offer resolves as declined, and the instruction goes on for the players
/// still in the game, offering the next seat or finishing it.
///
/// CR 109.5: a resolving spell's "you may cast" passes to its controller now when the
/// player it was offered to had only taken control of it
/// ([`effects::rebind_departed_controllers_cast_offer`]).
///
/// Reports whether it settled, so a departed controller's spell the walk continued is
/// not retired as eliminated.
pub(crate) fn settle_departed_seat_optional_offer_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    // CR 800.4f + CR 605.3a + CR 605.4a: an offer whose payer left while a mana
    // ability they activated at it was unfinished returns to that payer first.
    super::engine_payment_choices::return_departed_payer_to_optional_offer(state);
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let player = *player;
    if super::players::is_alive(state, player) {
        return Ok(DepartureSettlement::NotSettled);
    }
    let passed_to = effects::rebind_departed_controllers_cast_offer(state);
    if let Some(controller) = passed_to {
        state.edit_waiting_for(|waiting| {
            if let WaitingFor::OptionalEffectChoice { player, .. } = waiting {
                *player = controller;
            }
        });
        let offered: Vec<ObjectId> = state
            .active_optional_effect_frame()
            .into_iter()
            .flat_map(|frame| &frame.ability.targets)
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .collect();
        show_offered_library_cards(state, controller, &offered);
    }
    let nobody_can_accept = state.active_optional_effect_frame().is_some_and(|frame| {
        if passed_to.is_some() {
            // CR 608.2d: a player can't choose an impossible option.
            effects::optional_instruction_is_infeasible(
                state,
                &frame.ability,
                state.resolving_stack_entry.as_ref(),
            )
        } else {
            frame.ability.scoped_player == Some(player)
        }
    });
    if !nobody_can_accept {
        return Ok(DepartureSettlement::NotSettled);
    }
    let event_start = events.len();
    // CR 608.2d: the departed seat's "may" is answered as declined; the handler
    // drains the rest of the walk for the living seats. Its temporary priority
    // state is internal: no player has priority while the spell is still
    // resolving (CR 117.2e).
    super::engine_payment_choices::handle_optional_effect_choice(state, false, events)?;
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    }
    // CR 603.2 + CR 603.3: when the walk pauses on the next seat's choice, its
    // observers wait for the next time a player would receive priority.
    super::triggers::park_observer_triggers_if_paused(state, events, event_start);
    Ok(DepartureSettlement::Settled)
}

/// CR 608.2g: a cast that a resolving spell or ability offers, read before players
/// leave: an open free-cast window (Villainous Wealth), or the face, form, targets
/// or payment of one card (The Caretaker casting an opponent's prototype card).
pub(crate) struct ResolutionCastOffer {
    player: crate::types::player::PlayerId,
    /// The card being cast; `None` while the window itself is open.
    hit_card: Option<ObjectId>,
    /// How the resolution goes on if the card isn't cast. Kept in a permission on the
    /// card, which the departure can take away.
    cleanup: crate::types::ability::ResolutionCastCleanup,
    /// The same offer as a window, for another player to answer.
    window: Option<FreeCastWindowResume>,
    /// CR 109.5: whether the offer is the resolving spell's own "you may cast", so it
    /// belongs to whoever controls that spell.
    belongs_to_spell: bool,
}

/// CR 109.5: the controller of the resolving instant or sorcery spell `source_id`.
/// `None` for an ability, whose controller is fixed.
fn resolving_spell_controller(
    state: &GameState,
    source_id: ObjectId,
) -> Option<crate::types::player::PlayerId> {
    let entry = state.resolving_stack_entry.as_ref().filter(|entry| {
        entry.source_id == source_id
            && matches!(
                entry.kind,
                crate::types::game_state::StackEntryKind::Spell { .. }
            )
    })?;
    Some(super::stack::resolving_object_controller(state, entry))
}

/// The zone the resolving spell's pick reads, and the cards in it when that zone is a
/// graveyard, which can be any player's ([`effects::cast_from_zone::resolution_pick_zone`]).
/// A hand is the caster's own, so a window reads it again for whoever that is.
fn resolving_spell_pick_pool(state: &GameState) -> Option<(Zone, Vec<ObjectId>)> {
    let spell = state.resolving_stack_entry.as_ref()?.ability()?;
    let zone = effects::cast_from_zone::resolution_pick_zone(spell)?;
    let pool = if zone == Zone::Graveyard {
        state
            .players
            .iter()
            .flat_map(|player| player.graveyard.iter().copied())
            .collect()
    } else {
        Vec::new()
    };
    Some((zone, pool))
}

/// The [`ResolutionCastOffer`] that is open now, if any.
pub(crate) fn capture_resolution_cast_offer(state: &GameState) -> Option<ResolutionCastOffer> {
    if let Some(window) = FreeCastWindowResume::from_open_window(&state.waiting_for) {
        let cleanup = window.resolution_request().cleanup;
        return Some(ResolutionCastOffer {
            player: window.controller,
            hit_card: None,
            belongs_to_spell: resolving_spell_controller(state, cleanup.source_id)
                == Some(window.controller),
            cleanup,
            window: Some(window),
        });
    }
    let (player, hit_card, permission_index) = if let Some((hit_card, permission_index)) =
        casting::resolution_owned_election_permission(state, &state.waiting_for)
    {
        (
            state.waiting_for.acting_player()?,
            hit_card,
            permission_index,
        )
    } else {
        let owner = *state.live_pending_cast_owners().first()?;
        let pending = state
            .pending_cast_at(owner)
            .filter(|pending| pending.activation_ability_index.is_none())?;
        (
            pending.ability.controller,
            pending.object_id,
            pending.casting_permission_index?,
        )
    };
    let card = state.objects.get(&hit_card)?;
    let cleanup =
        casting::resolution_cast_cleanup(state, player, hit_card, card.card_id, permission_index)
            .ok()??
            .clone();
    Some(ResolutionCastOffer {
        player,
        hit_card: Some(hit_card),
        belongs_to_spell: resolving_spell_controller(state, cleanup.source_id) == Some(player),
        window: FreeCastWindowResume::from_permission(
            card,
            card.casting_permissions.get(permission_index.0)?,
            resolving_spell_pick_pool(state),
        ),
        cleanup,
    })
}

/// CR 608.2c + CR 800.4a: after players leave, bring a [`ResolutionCastOffer`] back in
/// line with the players and cards still in the game:
///
/// - Its player left, having only taken control of the resolving spell
///   (Commandeer on Villainous Wealth). "You may cast" means the spell's controller
///   now (CR 109.5), so the window opens again for that player, with the casts and
///   mana value the departed player left. A cast they had not finished is undone: its
///   permission and choices went with them (`retire_resolution_cast_permissions` and
///   `abandon_pending_casts` in `elimination.rs`), and the card is offered again. An
///   offer of one specific card (Knowledge Exploitation) becomes a window over that
///   card, and a card picked before its cast (Baral's Expertise, Sorcerous Squall) a
///   window over every card the spell's controller can pick now. Only a free cast is
///   offered again; one with a cost, or of a transformed card, is given up. The
///   spell's other instructions are its controller's too. A "may" or a pick that is
///   still open is handed on by [`settle_departed_seat_optional_offer_after_departure`]
///   or [`settle_cast_pick_after_departure`].
/// - Its player left with the resolving object: the offer ends with them.
/// - Its player is still here, but the card left with its owner. It can't be cast, so
///   the offer is settled as if its player had declined, and the resolution goes on.
/// - Its player is still here and the window is open: a card that can no longer be cast
///   is no longer listed. Without any, the window ends.
///
/// An offer whose player and card are still there is left alone. `departure_sweep` is
/// the span of `events` that the departure's own object sweep produced.
pub(crate) fn settle_resolution_cast_offer_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    offer: Option<ResolutionCastOffer>,
    departure_sweep: std::ops::Range<usize>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    let Some(ResolutionCastOffer {
        player,
        hit_card,
        cleanup,
        window,
        belongs_to_spell,
    }) = offer
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let departed = moved_by_departure(&events[departure_sweep]);
    let event_start = events.len();
    let waiting_for = if !super::players::is_alive(state, player) {
        let Some(controller) = belongs_to_spell
            .then(|| resolving_spell_controller(state, cleanup.source_id))
            .flatten()
            .filter(|&controller| super::players::is_alive(state, controller))
        else {
            return Ok(DepartureSettlement::NotSettled);
        };
        effects::rebind_departed_controllers_instructions(state);
        match window.and_then(|window| window.after_departure(controller, &departed)) {
            Some(window) => window.reoffer_or_finish(state, events),
            None => finish_with_continuation(state, controller, events),
        }
    } else if let Some(hit_card) = hit_card {
        let still_open = matches!(
            &state.waiting_for,
            WaitingFor::ModalFaceChoice { object_id, .. }
                | WaitingFor::AlternativeCastChoice { object_id, .. } if *object_id == hit_card
        );
        let card_is_here = state
            .objects
            .get(&hit_card)
            .is_some_and(|card| super::players::is_alive(state, card.owner));
        let cast_was_abandoned = matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.live_pending_cast_owners().is_empty();
        if card_is_here || !(still_open || cast_was_abandoned) {
            return Ok(DepartureSettlement::NotSettled);
        }
        abort_resolution_cast(state, player, hit_card, cleanup, events)?
    } else {
        let Some(window) = FreeCastWindowResume::from_open_window(&state.waiting_for) else {
            return Ok(DepartureSettlement::NotSettled);
        };
        if let Some(offer) = window
            .after_departure(player, &departed)
            .and_then(|window| window.reoffer(state))
        {
            if offer != state.waiting_for {
                state.set_waiting_for(offer);
            }
            return Ok(DepartureSettlement::NotSettled);
        }
        finish_with_continuation(state, player, events)
    };
    state.set_waiting_for(waiting_for);
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    }
    super::triggers::park_observer_triggers_if_paused(state, events, event_start);
    Ok(DepartureSettlement::Settled)
}

/// CR 800.4a + CR 101.4 + CR 608.2m + CR 609.3 + CR 102.1: after a player leaves,
/// settle the open choice that player held among cards that all left the game
/// with them:
///
/// - the "up to" zone choice of an "each player" seat (Sail into the West's
///   "each player returns up to two cards from their graveyard to their hand");
/// - the choice of which cards to reveal from their hand (Blackmail's "target
///   player reveals three cards from their hand").
///
/// Only the empty answer remains; answering it continues the resolution for the
/// players still in the game. Reports whether it settled, so a departed
/// controller's spell the walk continued is not retired as eliminated.
pub(crate) fn settle_departed_seat_zone_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    match &state.waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            min_count: 0,
            up_to: true,
            effect_kind: EffectKind::ChangeZone,
            is_cost_payment: false,
            mass_library_order: None,
            zone,
            ..
        } => {
            if super::players::is_alive(state, *player)
                || cards.iter().any(|card| {
                    state
                        .objects
                        .get(card)
                        .is_some_and(|object| object.zone == *zone)
                })
            {
                return Ok(DepartureSettlement::NotSettled);
            }
        }
        WaitingFor::RevealChoice {
            player,
            cardinality,
            purpose,
            pending_mana_ability: None,
            ..
        } if purpose.selection_is_the_reveal(*cardinality) => {
            let revealer = *player;
            // CR 109.5 + CR 800.4a: when the departed player had only taken control
            // of the spell, "you choose one of them" is its controller's now.
            effects::rebind_departed_controllers_instructions(state);
            if super::players::is_alive(state, revealer) {
                return Ok(DepartureSettlement::NotSettled);
            }
            state.edit_waiting_for(|waiting| {
                if let WaitingFor::RevealChoice {
                    cards, cardinality, ..
                } = waiting
                {
                    cards.clear();
                    if let ObjectSelectionCardinality::Exactly { count } = cardinality {
                        *count = 0;
                    }
                }
            });
        }
        _ => return Ok(DepartureSettlement::NotSettled),
    }
    let waiting_for = state.waiting_for.clone();
    let event_start = events.len();
    let outcome = handle_resolution_choice(
        state,
        waiting_for,
        GameAction::SelectCards { cards: Vec::new() },
        events,
    )?;
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(
            &outcome,
            ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority { .. })
        )
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    }
    adopt_departure_choice_outcome(state, events, outcome, event_start);
    Ok(DepartureSettlement::Settled)
}

/// How a departure brings an open zone choice back in line with the game, by
/// the continuation that consumes the answer. Only these continuations do as
/// much as possible with a shorter or empty pick; every other prompt is left
/// as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoneChoiceDepartureRefresh {
    /// The stored candidates are the choice: drop the ones the departure moved.
    /// Expropriate's money ballot ("choose a permanent owned by the voter and
    /// gain control of it": `GainControl` of the pick) gains control of
    /// nothing when nothing is chosen (CR 609.3). Plargg and Nassari's cast
    /// window over "the other cards exiled this way" (`FreeCastFromZones`)
    /// receives its batch even when it is empty, so it offers nothing rather
    /// than reading an unrestricted exile scan. An instruction that acts on the
    /// pick (Godsend's "you may exile one of those creatures", Blackmail's "that
    /// player discards that card", Wingbright Thief's "that card perpetually
    /// gains") is told that nothing was chosen, so it does nothing.
    StoredCandidates,
    /// CR 701.39a: Bolster's tie-break. Its candidates are the creatures tied
    /// for least toughness, a fact of the live battlefield, so they are
    /// recomputed rather than filtered.
    BolsterTie,
}

/// The departure refresh for the open zone choice of `chooser` among `offered`
/// whose answer `chain` consumes, or `None` when the prompt is left as it is.
fn zone_choice_departure_refresh(
    state: &GameState,
    chain: &ResolvedAbility,
    chooser: crate::types::player::PlayerId,
    offered: &[ObjectId],
) -> Option<ZoneChoiceDepartureRefresh> {
    match &chain.effect {
        Effect::GainControl {
            target: crate::types::ability::TargetFilter::ParentTarget,
        }
        | Effect::FreeCastFromZones { .. } => Some(ZoneChoiceDepartureRefresh::StoredCandidates),
        Effect::Bolster { .. } if effects::bolster::awaits_tie_break(chain) => {
            Some(ZoneChoiceDepartureRefresh::BolsterTie)
        }
        // CR 800.4a + CR 608.2d: one of them is chosen, then acted on, by the
        // controller or by a substitute for a departed one (Blackmail). When another
        // player chooses among the controller's cards (Steam Augury), only the
        // controller's own departure takes candidates away, and the resolving object
        // goes with them; that prompt is left as it is.
        effect
            if effects::choose_from_zone::acts_on_the_pick(effect)
                && (chain.controller == chooser
                    || !offered.iter().all(|id| {
                        state
                            .objects
                            .get(id)
                            .is_some_and(|card| card.owner == chain.controller)
                    })) =>
        {
            Some(ZoneChoiceDepartureRefresh::StoredCandidates)
        }
        _ => None,
    }
}

/// CR 800.4a + CR 400.7 + CR 608.2d + CR 609.3: after a player leaves, bring
/// an open zone choice (`ChooseFromZoneChoice`) back in line with the players
/// and objects still in the game. It covers exactly the
/// continuations in [`ZoneChoiceDepartureRefresh`]:
///
/// - Expropriate's money ballot ("For each money vote, choose a permanent
///   owned by the voter and gain control of it"), Plargg and Nassari's
///   choice of a nonland card exiled this way, and the choice by the controller,
///   or by a substitute for a departed one, of an object the next instruction
///   acts on (Godsend's "one of those creatures", Blackmail's "one of them").
///   Their candidates were stored when the prompt was raised; every one this
///   departure moved out of its zone (an object its departed owner took out of the game, or one the
///   departed player still controlled and that was exiled) is a new object
///   and can't be chosen. With some left, the prompt is re-offered with them,
///   asking for no more than remain (CR 609.3). With none left, the choice is
///   impossible, so nothing is chosen: the prompt is answered with no
///   selection through its own handler, and the resolution goes on exactly as
///   after an answer (the next ballot of the vote; a cast window over an empty
///   batch that offers nothing; a move of nothing).
/// - Bolster's tie-break (CR 701.39a). The creatures tied for least toughness
///   are recomputed from the live battlefield. Two or more are re-offered; a
///   single one gets the counters as with an untied bolster; with none, the
///   bolster does nothing.
///
/// An open `ChangeZone` `EffectZoneChoice` is refreshed by
/// [`settle_zone_pick_candidates_after_departure`], a pick of a card to cast by
/// [`settle_cast_pick_after_departure`], and an open election of who
/// makes such a choice by [`settle_substitute_election_after_departure`].
///
/// CR 109.5 + CR 800.4a: a chooser who left having only taken control of the
/// resolving spell passes the choice to its controller now, in the cases
/// [`rebind_departed_controllers_pick`] covers (Blackmail, Memory Leak).
///
/// CR 800.4g + CR 800.4h + CR 608.2m: when the chooser of an object the next
/// instruction acts on left, and the resolving object's controller is gone too (they
/// were the chooser, or an earlier chooser's substitute was), another player makes
/// the choice among what is left (Blackmail). An opponent named to choose who leaves
/// a controller still in the game is not covered (Steam Augury).
///
/// Every other `ChooseFromZoneChoice` is left alone. A per-player iteration and an untargeted
/// `TargetOnly` object choice have their own departure handling (see
/// [`effects::choose_from_zone::reconcile_per_player_choice_after_departure`]
/// and [`settle_resolution_object_choice_after_departure`]). A per-category
/// iteration, a reciprocal pair, a resolution-time choice of a counter
/// recipient, counter kind or sticker recipient, and a producer that parks its
/// own single-pick finalizer (Heist, augment hosts, a chosen player's object
/// choice) have none. Reports whether it settled, so a departed controller's
/// spell it continued is not retired as eliminated. `departure_sweep` is the
/// span of `events` the departure's own CR 800.4a object sweep produced, so an
/// object an earlier settlement moved and then offered in a new prompt stays
/// choosable.
pub(crate) fn settle_zone_choice_candidates_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_sweep: std::ops::Range<usize>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    if matches!(
        state.waiting_for,
        WaitingFor::EffectZoneChoice {
            effect_kind: EffectKind::CastFromZone,
            ..
        }
    ) {
        return settle_cast_pick_after_departure(
            state,
            events,
            departure_sweep,
            departure_triggers,
        );
    }
    if matches!(state.waiting_for, WaitingFor::EffectZoneChoice { .. }) {
        return settle_zone_pick_candidates_after_departure(
            state,
            events,
            departure_sweep,
            departure_triggers,
        );
    }
    if matches!(
        state.waiting_for,
        WaitingFor::ChooseFromZoneOpponentChooser { .. }
    ) {
        return settle_substitute_election_after_departure(state, events, departure_sweep);
    }
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        reciprocal_role: None,
        ..
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    if state.active_per_player_zone_choice().is_some()
        || state.active_per_category_zone_choice().is_some()
    {
        return Ok(DepartureSettlement::NotSettled);
    }
    let cards = cards.clone();
    let mut player = *player;
    let mut substitute_for = None;
    if !super::players::is_alive(state, player) {
        if let Some(live) = rebind_departed_controllers_pick(state, player) {
            state.edit_waiting_for(|waiting| {
                if let WaitingFor::ChooseFromZoneChoice { player, .. } = waiting {
                    *player = live;
                }
            });
            player = live;
        } else {
            substitute_for = departed_controller_of_open_pick(state);
            if substitute_for.is_none() {
                return Ok(DepartureSettlement::NotSettled);
            }
        }
    }
    let Some(refresh) = state
        .active_ability_continuation()
        .and_then(|continuation| {
            zone_choice_departure_refresh(state, &continuation.chain, player, &cards)
        })
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let live: Vec<ObjectId> = match refresh {
        ZoneChoiceDepartureRefresh::StoredCandidates => {
            let departed = moved_by_departure(&events[departure_sweep]);
            cards
                .iter()
                .copied()
                .filter(|id| !departed.contains(id))
                .collect()
        }
        // CR 701.39a: the bolster's controller is the chooser.
        ZoneChoiceDepartureRefresh::BolsterTie => {
            effects::bolster::least_toughness_creatures(state, player)
        }
    };
    if live == cards && substitute_for.is_none() {
        return Ok(DepartureSettlement::NotSettled);
    }
    // A Bolster with one creature left gets it without a prompt, as an untied
    // bolster does (CR 701.39a); a stored-candidate choice re-offers what is left.
    let answer = match (refresh, live.as_slice()) {
        (_, []) => Some(Vec::new()),
        (ZoneChoiceDepartureRefresh::BolsterTie, [only]) => Some(vec![*only]),
        _ => None,
    };
    state.edit_waiting_for(|waiting| {
        if let WaitingFor::ChooseFromZoneChoice { cards, count, .. } = waiting {
            // CR 609.3: the choice asks for no more than remains to choose.
            *count = (*count).min(live.len());
            *cards = live;
        }
    });
    let Some(answer) = answer else {
        if let Some(controller) = substitute_for {
            effects::choose_from_zone::seat_substitute_for_open_choice(state, controller);
        }
        return Ok(DepartureSettlement::NotSettled);
    };
    if answer.is_empty() {
        record_impossible_pick(state);
    }
    // CR 608.2d + CR 609.3: the choice is settled with what is left to choose
    // (nothing, or Bolster's one creature); the answer continues the resolution.
    let waiting_for = state.waiting_for.clone();
    let event_start = events.len();
    let outcome = handle_resolution_choice(
        state,
        waiting_for,
        GameAction::SelectCards { cards: answer },
        events,
    )?;
    if departure_triggers == DepartureTriggers::CollectedByDeparture
        && matches!(
            &outcome,
            ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority { .. })
        )
    {
        super::triggers::collect_unclaimed_triggers_into_deferred(state, events, event_start, None);
    }
    adopt_departure_choice_outcome(state, events, outcome, event_start);
    Ok(DepartureSettlement::Settled)
}

/// CR 109.5 + CR 800.4a: `departed` left with a pick open. When they had only taken
/// control of the resolving spell, and an earlier instruction of it published the
/// objects it affected, the pick and the instructions after it belong to the spell's
/// controller now, who is returned: Blackmail's revealed cards, or Memory Leak's
/// "from that player's graveyard or hand" after the reveal. Candidates that left with
/// the departed player (Cauldron's Gift picks from their own graveyard) are then
/// dropped by the refresh; the pool is not gathered again for the new controller. A
/// spell that published nothing before the pick (Eerie Ultimatum's "from your
/// graveyard") is not covered.
fn rebind_departed_controllers_pick(
    state: &mut GameState,
    departed: crate::types::player::PlayerId,
) -> Option<crate::types::player::PlayerId> {
    let chain = &state.active_ability_continuation()?.chain;
    if chain.controller != departed
        || state.chain_tracked_set_id.is_none()
        || !effects::choose_from_zone::acts_on_the_pick(&chain.effect)
    {
        return None;
    }
    effects::rebind_departed_controllers_instructions(state)
}

/// CR 800.4g + CR 800.4h: the controller of the open pick's instructions, when they
/// have left the game and the next of those instructions acts on the pick.
fn departed_controller_of_open_pick(state: &GameState) -> Option<crate::types::player::PlayerId> {
    let chain = &state.active_ability_continuation()?.chain;
    (effects::choose_from_zone::acts_on_the_pick(&chain.effect)
        && !super::players::is_alive(state, chain.controller))
    .then_some(chain.controller)
}

/// CR 608.2c + CR 609.3: an instruction that acts on a pick nobody could make
/// names no object, not the trigger's event or the ability's source.
fn record_impossible_pick(state: &mut GameState) {
    if let Some(frame) = state.active_ability_continuation_frame_mut() {
        let chain = &mut frame.pending.chain;
        if effects::choose_from_zone::acts_on_the_pick(&chain.effect) {
            chain.parent_target_missing_reason = Some(ParentTargetMissingReason::ChooseFromZone);
        }
    }
}

/// CR 800.4a + CR 800.4g + CR 800.4h + CR 608.2d + CR 609.3: after a player
/// leaves, bring an open election of who makes a departed controller's single zone
/// choice (Blackmail's "you choose one of them") back in line with the game. With
/// nothing left to choose from, nothing is chosen and the resolution goes on. When
/// the player naming the substitute, or one who could be named, left, the
/// substitute is elected anew among the players still in the game.
fn settle_substitute_election_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_sweep: std::ops::Range<usize>,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::ChooseFromZoneOpponentChooser {
        player,
        candidates,
        ability,
        purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
        suspended_vote: None,
        ..
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    if state.active_per_player_zone_choice().is_some()
        || !matches!(
            ability.effect,
            Effect::ChooseFromZone {
                chooser: crate::types::ability::ZoneChoiceChooser::Controller,
                reciprocal_role: None,
                ..
            }
        )
    {
        return Ok(DepartureSettlement::NotSettled);
    }
    let election_stands = std::iter::once(player)
        .chain(candidates)
        .all(|&player| super::players::is_alive(state, player));
    let ability = ability.clone();
    let departed = moved_by_departure(&events[departure_sweep]);
    if effects::choose_from_zone::zone_choice_candidates(state, &ability)
        .iter()
        .all(|id| departed.contains(id))
    {
        record_impossible_pick(state);
        set_priority(state, super::engine::living_priority_seat(state));
        resume_instructions_after_departure(state, events)?;
        return Ok(DepartureSettlement::Settled);
    }
    if !election_stands {
        set_priority(state, super::engine::living_priority_seat(state));
        if let Some(only) =
            effects::choose_from_zone::seat_living_chooser(state, &ability, ability.controller)
        {
            effects::choose_from_zone::resolve_with_choosing_player(state, &ability, only, events)
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
        }
    }
    Ok(DepartureSettlement::NotSettled)
}

/// CR 800.4a + CR 400.7: Object IDs in the departure sweep's zone-change records are stale for
/// the pending choice.
fn moved_by_departure(events: &[GameEvent]) -> HashSet<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// CR 800.4a + CR 400.7 + CR 608.2d + CR 609.3: re-judge an open `ChangeZone` `EffectZoneChoice`'s offered and entry-withheld candidates the departure did not move, offering those that can now be put onto the battlefield within the pick's bounds and answering it with nothing when none remain.
fn settle_zone_pick_candidates_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_sweep: std::ops::Range<usize>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        source_id,
        destination,
        enter_transformed,
        enters_under_player,
        count,
        min_count,
        effect_kind: EffectKind::ChangeZone,
        is_cost_payment: false,
        mass_library_order: None,
        entry_withheld,
        ..
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let chooser = *player;
    if !super::players::is_alive(state, chooser)
        || state.active_per_player_zone_choice().is_some()
        || state.active_per_category_zone_choice().is_some()
    {
        return Ok(DepartureSettlement::NotSettled);
    }
    let departed = moved_by_departure(&events[departure_sweep]);
    let old_withheld = entry_withheld
        .as_ref()
        .map_or(&[][..], |w| w.cards.as_slice());
    let candidates = cards
        .iter()
        .chain(old_withheld)
        .copied()
        .filter(|id| !departed.contains(id));
    // CR 608.2d: the departure may have taken the only host of an offered Aura,
    // or the source of the entry ban that withheld a candidate.
    let (live, live_withheld) = if *destination == Some(Zone::Battlefield) {
        crate::game::zone_pipeline::BattlefieldPickGate::new(
            state,
            *enters_under_player,
            *enter_transformed,
            effects::change_zone::paused_pick_attach_host(state, *source_id),
        )
        .partition(candidates)
    } else {
        (candidates.collect(), Vec::new())
    };
    if live == *cards && live_withheld == old_withheld {
        return Ok(DepartureSettlement::NotSettled);
    }
    // CR 609.3: the pick is bounded by its bounds with every withheld candidate offered.
    let (count_bound, min_bound) = entry_withheld
        .as_ref()
        .map_or((*count, *min_count), |w| (w.count, w.min_count));
    let emptied = live.is_empty();
    state.edit_waiting_for(|waiting| {
        if let WaitingFor::EffectZoneChoice {
            cards,
            count,
            min_count,
            entry_withheld,
            ..
        } = waiting
        {
            *count = count_bound.min(live.len());
            *min_count = min_bound.min(live.len());
            *cards = live;
            *entry_withheld = (!live_withheld.is_empty()).then_some(EntryWithheldPick {
                cards: live_withheld,
                count: count_bound,
                min_count: min_bound,
            });
        }
    });
    if !emptied {
        return Ok(DepartureSettlement::NotSettled);
    }
    answer_prompt_for_departure(state, events, departure_triggers, chooser, Vec::new())
}

/// CR 109.5 + CR 608.2d + CR 800.4a: bring an open pick of the card to cast ("you may
/// cast a spell from your hand", Baral's Expertise; "from that player's graveyard",
/// Sorcerous Squall) back in line with the game. Cards that left can't be picked. When
/// the player picking had only taken control of the resolving spell, its controller now
/// picks instead: from their own hand or graveyard for "your", or from the same
/// player's graveyard. A pick from among other cards (looked at, exiled) keeps those
/// that are left. With nothing to pick, nothing is cast and the resolution goes on.
fn settle_cast_pick_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_sweep: std::ops::Range<usize>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        zone,
        ..
    } = &state.waiting_for
    else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let (picker, offered, zone) = (*player, cards.clone(), *zone);
    let (mut chooser, mut cards) = (picker, offered.clone());
    let departed = moved_by_departure(&events[departure_sweep]);
    if !super::players::is_alive(state, chooser) {
        let Some(controller) = effects::rebind_departed_controllers_instructions(state) else {
            return Ok(DepartureSettlement::NotSettled);
        };
        chooser = controller;
        if matches!(zone, Zone::Hand | Zone::Graveyard) {
            cards = state
                .active_ability_continuation()
                .map(|pick| {
                    effects::cast_from_zone::current_pick_candidates(state, &pick.chain, zone)
                })
                .unwrap_or_default();
        }
    }
    cards.retain(|id| !departed.contains(id));
    if (chooser, &cards) == (picker, &offered) {
        return Ok(DepartureSettlement::NotSettled);
    }
    let nothing_to_pick = cards.is_empty();
    state.edit_waiting_for(|waiting| {
        if let WaitingFor::EffectZoneChoice {
            player,
            cards: offered,
            ..
        } = waiting
        {
            *player = chooser;
            *offered = cards;
        }
    });
    if nothing_to_pick {
        return answer_prompt_for_departure(state, events, departure_triggers, chooser, Vec::new());
    }
    Ok(DepartureSettlement::NotSettled)
}

/// CR 800.4a: run the instructions a departure's settlement resumed, and
/// collect the triggers their events produce (a concession is not scanned by
/// the post-action pipeline).
fn resume_instructions_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    let base = events.len();
    resume_departure_instructions_and_collect_span(state, events, base)
}

/// CR 603.10a: collect from the resumed choice's first event, after the
/// departure's own zone changes.
fn resume_departure_instructions_and_collect_span(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    base: usize,
) -> Result<(), EngineError> {
    resume_with_error_propagation(state, events)?;
    if let Some(outcome) = collect_resumed_span_observer_triggers(state, events, base) {
        adopt_departure_choice_outcome(state, events, outcome, base);
        // CR 603.7: A concession has no post-action delayed scan.
        retain_delayed_triggers_of_resumed_span(state, events, base);
    }
    Ok(())
}

/// CR 603.2 + CR 603.2c: collect the ordinary observers of `events[start..]`,
/// the span the instructions resumed by a departure produced. The span is a
/// whole continuation drain, not one owner's completion slice: a `ChangeZone`
/// in it has already queued its own observers, so the shared ownership
/// authority drops the occurrences already collected. Returns the outcome to
/// adopt when the resolution settled, `None` when it paused again.
fn collect_resumed_span_observer_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    start: usize,
) -> Option<ResolutionChoiceOutcome> {
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        super::triggers::park_observer_triggers_if_paused(state, events, start);
        return None;
    }
    // CR 601.2h + CR 603.3: a live announcement takes custody of the span it owns.
    let owned = super::announcement_triggers::take_inline_trigger_span(state, events, start);
    let announced = owned.is_empty() && owned.end < events.len();
    let candidates = super::triggers::filter_already_collected_trigger_events_from(
        state,
        &events[..owned.end],
        start,
        &state.consumed_before_priority_trigger_events,
    );
    // CR 603.2c: the same ownership rule the paused route applies. A spell copy's
    // observers are collected by `copy_spell`, and a parked entry event by its
    // replay site.
    let trigger_events = super::triggers::paused_observer_trigger_events(state, candidates);
    super::triggers::collect_action_end_triggers_into_deferred(state, &trigger_events, events);
    if announced {
        return Some(ResolutionChoiceOutcome::WaitingFor(
            state.waiting_for.clone(),
        ));
    }
    Some(ResolutionChoiceOutcome::WaitingForWithInlineTriggers(
        state.waiting_for.clone(),
    ))
}

/// CR 603.7: a settled departure's delayed scan, through
/// the occurrence-aware delayed collector, so an occurrence another collector
/// claims is not collected twice (CR 603.2c).
fn retain_delayed_triggers_of_resumed_span(
    state: &mut GameState,
    events: &[GameEvent],
    start: usize,
) {
    let mut consumed = Vec::new();
    let delayed_input = super::engine_priority::unclaimed_delayed_trigger_input(
        state,
        events,
        start,
        &mut consumed,
        None,
    );
    super::triggers::collect_unclaimed_delayed_triggers_into_deferred(
        state,
        events,
        &delayed_input,
    );
}

/// CR 800.4a + CR 603.3d + CR 601.2c: a departure answers or settles an open
/// resolution choice inside the concession, whose reducer adopts no handler
/// outcome. Adopt the outcome exactly as the resolution-choice arm of
/// `apply_action` adopts it on the answered route, so a prompt the handler
/// returned without writing it (a drained trigger's target selection) reaches
/// its player.
fn adopt_departure_choice_outcome(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    outcome: ResolutionChoiceOutcome,
    event_start: usize,
) {
    match outcome {
        // `WaitingForWithInlineTriggers` only tells the answered route's
        // post-action pipeline not to rescan; a departure runs no pipeline.
        ResolutionChoiceOutcome::WaitingFor(waiting_for)
        | ResolutionChoiceOutcome::WaitingForWithInlineTriggers(waiting_for) => {
            state.set_waiting_for(waiting_for);
        }
        // `ActionResult::applied(std::mem::take(events), ..)` took the whole
        // buffer; hand it back with the wait the action ended on.
        ResolutionChoiceOutcome::ActionResult(result) => {
            state.set_waiting_for(result.waiting_for);
            if !result.disposition.is_applied() {
                return;
            }
            events.extend(result.events);
        }
    }
    super::triggers::park_observer_triggers_if_paused(state, events, event_start);
}

/// CR 701.23a + CR 614.1: offer every found card as its own replaceable event.
/// Original survivors remain in the printed search continuation; modified cards
/// are delivered independently and therefore cannot be consumed by that
/// continuation's destination or found-card riders.
pub(crate) fn apply_search_found_replacements(
    state: &mut GameState,
    searcher: crate::types::player::PlayerId,
    library_owner: Option<crate::types::player::PlayerId>,
    chosen: &[ObjectId],
    continuation: crate::types::game_state::PendingSearchFoundContinuation,
    reveal: bool,
    events: &mut Vec<GameEvent>,
) -> Result<Vec<ObjectId>, Box<WaitingFor>> {
    // A SearchFound ordering pause must not expose the pre-replacement choice
    // through stale reveal memory. The terminal survivor set repopulates this
    // only after every original-disposition event has finished.
    state.last_revealed_ids.clear();
    let batch = crate::types::game_state::PendingSearchFoundBatch {
        searcher,
        library_owner,
        remaining: chosen
            .iter()
            .filter_map(|id| state.objects.get(id))
            .map(crate::types::identifiers::ObjectIncarnationRef::from_object)
            .collect(),
        survivors: Vec::with_capacity(chosen.len()),
        current: None,
        continuation,
        visibility: reveal.into(),
    };
    let batch = process_search_found_batch(state, batch, events)?;
    if matches!(
        batch.continuation,
        crate::types::game_state::PendingSearchFoundContinuation::Standard { .. }
    ) {
        reveal_search_found_survivors(state, &batch, events);
    }
    Ok(live_search_found_ids(state, &batch.survivors))
}

fn live_search_found_ids(
    state: &GameState,
    identities: &[crate::types::identifiers::ObjectIncarnationRef],
) -> Vec<ObjectId> {
    identities
        .iter()
        .filter(|identity| {
            state
                .objects
                .get(&identity.object_id)
                .is_some_and(|object| object.incarnation == identity.incarnation)
        })
        .map(|identity| identity.object_id)
        .collect()
}

/// CR 701.20a + CR 701.20e + CR 401.2: a reveal lasts only as long as the
/// instruction that caused it. A Dig looks at its window (a `reveal: true` dig
/// makes those cards public) and a silent remainder (CR 701.20e) never moves the
/// unchosen ones: they stay in the library. Leaving their `revealed_cards`
/// markers in place would publish the POSITIONS they hold after the same
/// instruction's own shuffle, disclosing the library order CR 401.2 keeps from
/// every player. The reveal therefore ends here, at the boundary where the
/// instruction stops needing those cards — without moving them.
pub(crate) fn end_reveal_for_cards_left_in_library(state: &mut GameState, cards: &[ObjectId]) {
    for card_id in cards {
        state.revealed_cards.remove(card_id);
    }
}

/// CR 614.6 + CR 701.23a: reveal only cards whose original found event still
/// occurs. A replacement-modified card is delivered independently and never
/// becomes part of the printed search instruction's reveal event or public
/// reveal memory.
fn reveal_search_found_survivors(
    state: &mut GameState,
    batch: &crate::types::game_state::PendingSearchFoundBatch,
    events: &mut Vec<GameEvent>,
) {
    if !batch.visibility.is_public() {
        state.last_revealed_ids.clear();
        return;
    }

    let card_ids = live_search_found_ids(state, &batch.survivors);
    state.last_revealed_ids = card_ids.clone();
    for &card_id in &card_ids {
        state.revealed_cards.insert(card_id);
    }
    if !card_ids.is_empty() {
        let card_names = card_ids
            .iter()
            .filter_map(|id| state.objects.get(id).map(|object| object.name.clone()))
            .collect();
        events.push(GameEvent::CardsRevealed {
            player: batch.searcher,
            occurrences: state.disclosed_occurrences(&card_ids),
            card_ids,
            card_names,
        });
    }
}

/// CR 616.1 + CR 701.23a: Process the exact unhandled suffix of a found-card
/// batch. Both the SearchFound replacement choice and the modified card's
/// resulting zone move can pause independently; in either case the serialized
/// batch owns every card that has not completed this stage.
fn process_search_found_batch(
    state: &mut GameState,
    mut batch: crate::types::game_state::PendingSearchFoundBatch,
    events: &mut Vec<GameEvent>,
) -> Result<crate::types::game_state::PendingSearchFoundBatch, Box<WaitingFor>> {
    let remaining = std::mem::take(&mut batch.remaining);
    for (index, identity) in remaining.iter().copied().enumerate() {
        if !state
            .objects
            .get(&identity.object_id)
            .is_some_and(|object| object.incarnation == identity.incarnation)
        {
            continue;
        }
        let proposed = crate::types::proposed_event::ProposedEvent::SearchFound {
            searcher: batch.searcher,
            library_owner: batch.library_owner,
            object_id: identity.object_id,
            disposition: crate::types::proposed_event::SearchFoundDisposition::Original,
            applied: Default::default(),
        };
        match super::replacement::replace_event(state, proposed, events) {
            super::replacement::ReplacementResult::Execute(event) => {
                if matches!(
                    batch.continuation,
                    crate::types::game_state::PendingSearchFoundContinuation::Scoped
                ) {
                    freeze_scoped_search_found_event(state, identity, &event, &mut batch.survivors);
                } else if deliver_search_found_event(
                    state,
                    identity,
                    event,
                    &mut batch.survivors,
                    events,
                ) {
                    batch.remaining = remaining[index + 1..].to_vec();
                    state.pending_search_found_batch = Some(Box::new(batch));
                    return Err(Box::new(state.waiting_for.clone()));
                }
            }
            super::replacement::ReplacementResult::NeedsChoice(player) => {
                batch.remaining = remaining[index + 1..].to_vec();
                batch.current = Some(identity);
                state.pending_search_found_batch = Some(Box::new(batch));
                let waiting = super::replacement::replacement_choice_waiting_for(player, state);
                state.set_waiting_for(waiting.clone());
                return Err(Box::new(waiting));
            }
            super::replacement::ReplacementResult::Prevented => {}
        }
    }
    Ok(batch)
}

/// CR 101.4 + CR 701.23i: freeze one terminal found-card disposition without
/// moving the object. The shared scoped delivery materializes every frozen
/// request only after all APNAP choices have completed.
fn freeze_scoped_search_found_event(
    state: &mut GameState,
    identity: crate::types::identifiers::ObjectIncarnationRef,
    event: &crate::types::proposed_event::ProposedEvent,
    survivors: &mut Vec<crate::types::identifiers::ObjectIncarnationRef>,
) {
    let crate::types::proposed_event::ProposedEvent::SearchFound {
        searcher,
        object_id,
        disposition,
        ..
    } = event
    else {
        return;
    };
    if identity.object_id != *object_id
        || !state
            .objects
            .get(object_id)
            .is_some_and(|object| object.incarnation == identity.incarnation)
    {
        return;
    }
    let frozen = crate::types::game_state::FrozenScopedSearchFoundDisposition {
        searcher: *searcher,
        identity,
        disposition: disposition.clone(),
    };
    let Some(pending) = state.pending_scoped_library_search.as_mut() else {
        if matches!(
            disposition,
            crate::types::proposed_event::SearchFoundDisposition::Original
        ) {
            survivors.push(identity);
        }
        return;
    };
    let crate::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
        frozen_dispositions,
        ..
    } = &mut pending.phase
    else {
        return;
    };
    frozen_dispositions.push(frozen);
    if matches!(
        disposition,
        crate::types::proposed_event::SearchFoundDisposition::Original
    ) {
        survivors.push(identity);
    }
}

/// Deliver one terminal SearchFound disposition. Returns `true` when the
/// resulting zone move or snapshotted suffix parked an inner choice.
fn deliver_search_found_event(
    state: &mut GameState,
    identity: crate::types::identifiers::ObjectIncarnationRef,
    event: crate::types::proposed_event::ProposedEvent,
    survivors: &mut Vec<crate::types::identifiers::ObjectIncarnationRef>,
    events: &mut Vec<GameEvent>,
) -> bool {
    let crate::types::proposed_event::ProposedEvent::SearchFound {
        object_id,
        searcher,
        disposition,
        ..
    } = event
    else {
        return false;
    };
    let crate::types::proposed_event::SearchFoundDisposition::Modified(disposition) = disposition
    else {
        if identity.object_id == object_id
            && state
                .objects
                .get(&object_id)
                .is_some_and(|object| object.incarnation == identity.incarnation)
        {
            survivors.push(identity);
        }
        return false;
    };
    let move_result = super::zone_pipeline::move_object(
        state,
        // CR 608.2c: the searcher's exile records the searcher. No ownership
        // input, as before: `performer` names nobody off Exile, and an exile
        // never rebinds entry ownership.
        super::zone_pipeline::ZoneMoveRequest::effect(
            object_id,
            disposition.destination,
            disposition.source.object_id,
        )
        .actors(super::zone_pipeline::MoveActors {
            performed_by: disposition.performer(searcher),
            ownership_actor: None,
        }),
        events,
    );
    match move_result {
        super::zone_pipeline::ZoneMoveResult::Done => {
            grant_search_found_permission_after_delivery(
                state,
                object_id,
                disposition.grant,
                events,
            );
            false
        }
        super::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
        | super::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
            super::zone_pipeline::defer_completion_on_pause(
                state,
                crate::types::game_state::BatchCompletion::SearchFoundZoneDelivery {
                    object_id,
                    grant: disposition.grant,
                },
            );
            true
        }
    }
}

/// CR 611.2b + CR 601.3: A one-shot effect may create a permission that lasts
/// after resolution. Install the bound rider only when the replacement-selected
/// move actually delivered this card to exile; a later zone-change replacement
/// may have redirected that move elsewhere.
pub(crate) fn grant_search_found_permission_after_delivery(
    state: &mut GameState,
    object_id: ObjectId,
    grant: Option<crate::types::proposed_event::BoundSearchFoundGrant>,
    events: &mut Vec<GameEvent>,
) {
    let Some(grant) = grant else {
        return;
    };
    if !state
        .objects
        .get(&object_id)
        .is_some_and(|object| object.zone == Zone::Exile)
    {
        return;
    }

    let mut ability = ResolvedAbility::new(
        Effect::GrantCastingPermission {
            permission: crate::types::ability::CastingPermission::PlayFromExile {
                graveyard_replacement: None,
                provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                mode: crate::types::ability::CardPlayMode::Play,
                duration: crate::types::ability::Duration::Permanent,
                granted_to: grant.grantee,
                frequency: crate::types::statics::CastFrequency::Unlimited,
                source_id: None,
                source_name: None,
                exiled_by_ability_controller: None,
                mana_spend_permission: grant.mana_spend_permission,
                card_filter: None,
                single_use_group: None,
                single_use: false,
                cast_cost_modifier: None,
                alt_ability_cost: None,
                without_paying_mana_cost: false,
                land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                invalidation: None,
                play_window: None,
            },
            target: crate::types::ability::TargetFilter::ParentTarget,
            grantee: crate::types::ability::PermissionGrantee::ParentTargetController,
        },
        vec![
            TargetRef::Object(object_id),
            TargetRef::Player(grant.grantee),
        ],
        grant.source.object_id,
        grant.controller,
    );
    if let Some(source) = state
        .objects
        .get(&grant.source.object_id)
        .filter(|source| source.incarnation == grant.source.incarnation)
    {
        ability.set_trigger_source_recursive(super::triggers::trigger_source_context_for_latch(
            state, source,
        ));
    } else {
        // CR 400.7: the recorded source left; keep its identity so the
        // grant isn't attributed to a new object reusing the id.
        ability.set_departure_pin_recursive(grant.source.object_id, grant.source.incarnation);
    }
    // The canonical grant resolver is the single authority for stamping
    // source/controller/grantee provenance and permission replacement.
    effects::grant_permission::resolve(state, &ability, events)
        .expect("validated SearchFound permission grant must resolve");
}

/// CR 616.1 + CR 701.23a: Resume a parked per-card found-event batch from the
/// exact serialized suffix. The accepted event is already fully bound by the
/// replacement pipeline; it is delivered without a new candidate scan.
pub(crate) fn resume_search_found_after_replacement(
    state: &mut GameState,
    event: crate::types::proposed_event::ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let Some(mut batch) = state.pending_search_found_batch.take().map(|batch| *batch) else {
        return Err(EngineError::InvalidAction(
            "missing SearchFound batch resume".to_string(),
        ));
    };
    let current = batch.current.take();
    let event_object = match &event {
        crate::types::proposed_event::ProposedEvent::SearchFound { object_id, .. } => {
            Some(*object_id)
        }
        _ => None,
    };
    if let Some(identity) = current.filter(|identity| {
        event_object == Some(identity.object_id)
            && state
                .objects
                .get(&identity.object_id)
                .is_some_and(|object| object.incarnation == identity.incarnation)
    }) {
        if matches!(
            batch.continuation,
            crate::types::game_state::PendingSearchFoundContinuation::Scoped
        ) {
            freeze_scoped_search_found_event(state, identity, &event, &mut batch.survivors);
        } else if deliver_search_found_event(state, identity, event, &mut batch.survivors, events) {
            state.pending_search_found_batch = Some(Box::new(batch));
            return Ok(state.waiting_for.clone());
        }
    }

    let Ok(batch) = process_search_found_batch(state, batch, events) else {
        return Ok(state.waiting_for.clone());
    };
    finish_search_found_batch(state, batch, events)
}

/// CR 616.1 + CR 701.23a: Complete a modified found card's inner zone move,
/// then continue the exact saved found-card suffix. Called from the generic
/// zone-batch completion drain after the replacement-selected move delivers.
fn resume_search_found_after_zone_delivery(
    state: &mut GameState,
    object_id: ObjectId,
    grant: Option<crate::types::proposed_event::BoundSearchFoundGrant>,
    events: &mut Vec<GameEvent>,
) {
    grant_search_found_permission_after_delivery(state, object_id, grant, events);
    let Some(batch) = state.pending_search_found_batch.take().map(|batch| *batch) else {
        return;
    };
    if let Ok(batch) = process_search_found_batch(state, batch, events) {
        finish_search_found_batch(state, batch, events)
            .expect("SearchFound batch completion must resolve");
    }
}

fn finish_search_found_batch(
    state: &mut GameState,
    batch: crate::types::game_state::PendingSearchFoundBatch,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if matches!(
        &batch.continuation,
        crate::types::game_state::PendingSearchFoundContinuation::Scoped
    ) && state.pending_scoped_library_search.is_none()
    {
        state.pending_search_found_batch = Some(Box::new(batch));
        return Err(EngineError::InvalidAction(
            "scoped SearchFound resume: missing scoped search resume".to_string(),
        ));
    }
    let player = batch.searcher;
    match &batch.continuation {
        crate::types::game_state::PendingSearchFoundContinuation::Scoped => {
            state.active_search_decision_controls.remove(&player);
            let retry_batch = batch.clone();
            if let Err(error) = effects::scoped_library_search::complete_replaced_selection(
                state,
                batch.searcher,
                batch.survivors,
                events,
            ) {
                state.pending_search_found_batch = Some(Box::new(retry_batch));
                return Err(EngineError::InvalidAction(format!(
                    "scoped SearchFound resume: {error}"
                )));
            }
            return Ok(state.waiting_for.clone());
        }
        crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None } => {
            reveal_search_found_survivors(state, &batch, events);
        }
        crate::types::game_state::PendingSearchFoundContinuation::Standard {
            split: Some(split),
        } => {
            state.active_search_decision_controls.remove(&player);
            reveal_search_found_survivors(state, &batch, events);
            let split = split.clone();
            let survivors = live_search_found_ids(state, &batch.survivors);
            let source_id = state
                .active_ability_continuation()
                .map(|continuation| continuation.chain.source_id)
                .or_else(|| survivors.first().copied())
                .unwrap_or(ObjectId(0));
            if survivors.len() > split.primary_count as usize {
                set_priority(state, player);
                state.set_waiting_for(WaitingFor::SearchPartitionChoice {
                    player,
                    cards: survivors,
                    primary_destination: split.primary_destination,
                    primary_count: split.primary_count,
                    primary_enter_tapped: split.primary_enter_tapped,
                    rest_destination: split.rest_destination,
                    source_id,
                });
                return Ok(state.waiting_for.clone());
            }
            match apply_search_partition(state, &survivors, &[], &split, source_id, player, events)?
            {
                crate::game::zone_pipeline::BatchMoveResult::Done => {}
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    return Ok(state.waiting_for.clone());
                }
            }
            set_priority(state, player);
            // CR 605.3b + CR 616.1: resume-aware — a parked mana-cost cursor
            // settles before (and instead of stranding) the ordinary rider.
            super::engine::resume_pending_continuation_if_priority(state, events)?;
            return Ok(state.waiting_for.clone());
        }
    }

    Ok(
        match finalize_standard_search_selection(
            state,
            player,
            &live_search_found_ids(state, &batch.survivors),
            events,
        ) {
            ResolutionChoiceOutcome::WaitingFor(waiting)
            | ResolutionChoiceOutcome::WaitingForWithInlineTriggers(waiting) => waiting,
            ResolutionChoiceOutcome::ActionResult(result) => result.waiting_for,
        },
    )
}

pub(super) enum ResolutionChoiceOutcome {
    WaitingFor(WaitingFor),
    WaitingForWithInlineTriggers(WaitingFor),
    ActionResult(ActionResult),
}

/// CR 603.2 + CR 603.3b + CR 608.2g: A spell cast while an effect is
/// resolving can finish its announcement at another resolution prompt (for
/// example, Ripple's next revealed-card offer) rather than at Priority. Its
/// `SpellCast` event nevertheless happened and must be collected exactly once;
/// it merely cannot be put onto the stack until the parent resolution finishes.
///
/// This is the single paused cast-during-resolution settlement seam. It covers
/// free casts, casts that pause for targets or payment, and continuation offers
/// uniformly because the final reducer calls it after every successful action.
pub(super) fn park_cast_during_resolution_cast_observers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    waiting_for: &WaitingFor,
) -> Result<Option<WaitingFor>, EngineError> {
    if !paused_resolution_cast_needs_pipeline(state, events, event_start, waiting_for) {
        return Ok(None);
    }

    state.set_waiting_for(waiting_for.clone());
    let settled = engine_priority::run_post_action_pipeline_for_paused_resolution_cast(
        state,
        events,
        event_start,
        waiting_for,
    )?;
    Ok(Some(settled))
}

fn paused_resolution_cast_needs_pipeline(
    state: &GameState,
    events: &[GameEvent],
    event_start: usize,
    waiting_for: &WaitingFor,
) -> bool {
    state.resolving_stack_entry.is_some()
        && (handles(waiting_for) || matches!(waiting_for, WaitingFor::CopyRetarget { .. }))
        && events.get(event_start..).is_some_and(|suffix| {
            suffix
                .iter()
                .any(|event| matches!(event, GameEvent::SpellCast { .. }))
        })
}

/// CR 603.2 + CR 603.3b: After a resolution-choice handler has moved objects
/// (sacrifice, change-zone, bounce, discard) and resolved any reflexive
/// continuation, dispatch the observer triggers (dies-, discarded-, etc.)
/// produced by that move across a possible continuation pause.
///
/// `event_slice_start` is never below the answer's own first event: it is the
/// moved instruction's first event, or the answer's first event for
/// `finish_sacrifice_answer`. A departure that settles a prompt leaves its own
/// events below it, and departure collection owns them: a concession collects
/// them before the answer runs, and a caller-owned departure collects them at
/// its own boundary (CR 603.2c).
///
/// `event_slice_start..event_slice_end` bounds the owner's completion slice,
/// inside which `zone_changes_are_logically_owned` may blanket-drop
/// `ZoneChanged`.
///
/// Events from `event_slice_end` to the announcement custody end (the
/// continuation drain) are collected through the shared ownership authority, as
/// `DiscardChoice` (#4245) and `collect_search_observer_triggers` do
/// (CR 603.2 + CR 608.2c).
///
/// Returns `Some` in the B1 settled case; the post-action pipeline places the
/// collected triggers with that boundary's one batch (CR 603.3b).
fn batch_or_drain_observer_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    event_slice_start: usize,
    event_slice_end: usize,
    // CR 603.2c: `true` declares that `events[event_slice_start..event_slice_end]`
    // is exactly one completed logical zone-change owner's completion slice.
    // `LogicalZoneChangeGroup::append_delivery_events` retains EVERY `ZoneChanged`
    // in the slice it is handed, so within such a slice a blanket drop is
    // equivalent to per-occurrence suppression. A collector whose slice is not
    // owner-bounded must use
    // `triggers::filter_already_collected_trigger_events_from` instead.
    zone_changes_are_logically_owned: bool,
) -> Option<ResolutionChoiceOutcome> {
    // CR 601.2h + CR 602.2b + CR 603.3: under a live announcement (a child of a
    // parked cost root, or a resolution-time step under a cast's payment) these
    // events wait in the announcement's carrier; only the span it does not own is
    // collected here.
    let owned =
        super::announcement_triggers::take_inline_trigger_span(state, events, event_slice_start);
    let announced = owned.is_empty() && owned.end < events.len();
    super::triggers::collect_answer_ordinary_observers_matching(
        state,
        events,
        owned,
        |position, event| {
            if position < event_slice_end {
                !zone_changes_are_logically_owned || !matches!(event, GameEvent::ZoneChanged { .. })
            } else {
                // CR 603.2 + CR 603.2c + CR 608.2c: everything the continuation
                // emitted after the owner's move (a later "You gain 2 life", a
                // typed player-action completion, a token, a draw) is a trigger
                // event like any other. The collector's shared ownership authority
                // drops each occurrence an earlier collector claimed, and each
                // `ZoneChanged` whose trigger is already queued, so the owner's
                // blanket `ZoneChanged` drop above never widens past its own slice.
                true
            }
        },
    );
    if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        return None;
    }
    if announced {
        return Some(ResolutionChoiceOutcome::WaitingFor(
            state.waiting_for.clone(),
        ));
    }
    Some(ResolutionChoiceOutcome::WaitingForWithInlineTriggers(
        state.waiting_for.clone(),
    ))
}

/// CR 603.2 + CR 608.2c: the sacrifice already claimed its own occurrences when
/// it was produced (`collect_sacrifice_answer_observers`). A continuation may
/// re-park or splice output at positions it captured itself, so the sacrifice
/// span's positions are not reused here (#11771).
///
/// `answer_start` is the answer's first event. A continuation's buffer rewrites
/// act at positions their own work captured (`simultaneous_unless.rs`
/// `deliver`'s `span_start`, `zone_pipeline.rs`'s parked delivery,
/// `casting_costs.rs`'s cast-event insert); a resumed parked delivery
/// (`resume_parked_delivery`) rewrites from the buffer's start, which on an
/// answered action is this answer's first event. Output below `answer_start`
/// (a departure's events when a departure settles this answer) belongs to
/// departure collection: a concession has already collected it, and a
/// caller-owned departure collects it at its own boundary.
///
/// So the scan collects exactly the answer's unclaimed occurrences
/// (CR 603.2c + CR 608.2c).
fn finish_sacrifice_answer(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    answer_start: usize,
) -> Option<ResolutionChoiceOutcome> {
    batch_or_drain_observer_triggers(state, events, answer_start, answer_start, false)
}

/// CR 603.2 + CR 603.3b + CR 701.23: after a search tutor's put/shuffle
/// continuation drains, collect ETB/dies/discards observers before this
/// `SelectCards` action reaches its priority checkpoint. The ordinary
/// post-action drain then puts them on the stack before priority is returned.
///
/// CR 603.2c: this slice spans the whole continuation drain, so it holds both
/// the delivery's logical zone-change owner's occurrences (already collected by
/// `change_zone::resolve` / `zone_pipeline::move_objects_simultaneously_then`)
/// AND zone changes no owner allocated a group for. It is therefore NOT
/// owner-bounded and cannot blanket-drop `ZoneChanged` the way
/// `batch_or_drain_observer_triggers` does; it consults the shared ownership
/// authority instead. That authority's ledger half applies to every event kind,
/// matching the generic priority scan. Without it a fetched land's landfall/ETB
/// observers fire twice.
fn collect_search_observer_triggers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    events_before_drain: usize,
) -> ResolutionChoiceOutcome {
    // CR 601.2h + CR 603.3: a live announcement takes custody of the span it owns.
    let owned =
        super::announcement_triggers::take_inline_trigger_span(state, events, events_before_drain);
    let announced = owned.is_empty() && owned.end < events.len();
    // CR 603.3 + CR 603.3b: a settled, un-owned as-enters entry is released into
    // the same queue this collector fills, so the pipeline's drain places both
    // together. Released first, so the queued-witness filter below sees it.
    crate::game::engine_replacement::collect_settled_entry_continuation_triggers(state);
    super::triggers::collect_answer_ordinary_observers_matching(state, events, owned, |_, _| true);
    // A search continuation can park another typed resolution frame. Let the
    // shared carrier authority prove that every such frame has drained before
    // retiring the parent and releasing its CR 400.7j self-move link.
    super::engine::settle_resolving_stack_entry_after_continuation_resume(state);
    if announced {
        return ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone());
    }
    ResolutionChoiceOutcome::WaitingForWithInlineTriggers(state.waiting_for.clone())
}

pub(super) fn handles(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::ResolutionOptionalPaymentChoice { .. }
            | WaitingFor::MeldPairChoice { .. }
            | WaitingFor::MeldAttackTargetChoice { .. }
            | WaitingFor::EntryAttackTargetChoice { .. }
            | WaitingFor::EntryBlockingAttackerChoice { .. }
            | WaitingFor::ScryChoice { .. }
            | WaitingFor::LibraryTopArrangement { .. }
            | WaitingFor::ArrangePlanarDeckTopChoice { .. }
            | WaitingFor::RedistributeLifeTotals { .. }
            | WaitingFor::CoinFlipKeepChoice { .. }
            | WaitingFor::DieKeepChoice { .. }
            | WaitingFor::ManifestDreadChoice { .. }
            | WaitingFor::CastOffer {
                kind: CastOfferKind::Discover { .. },
                ..
            }
            | WaitingFor::CastOffer {
                kind: CastOfferKind::GraveyardPaidCast { .. },
                ..
            }
            | WaitingFor::RevealUntilKeptChoice { .. }
            | WaitingFor::RepeatDecision { .. }
            | WaitingFor::CastOffer {
                kind: CastOfferKind::Cascade { .. },
                ..
            }
            | WaitingFor::CastOffer {
                kind: CastOfferKind::Ripple { .. },
                ..
            }
            | WaitingFor::RippleRevealChoice { .. }
            | WaitingFor::RippleBottomOrder { .. }
            | WaitingFor::RevealUntilBottomOrder { .. }
            | WaitingFor::DigBottomOrder { .. }
            | WaitingFor::CastOffer {
                kind: CastOfferKind::FreeCastWindow { .. },
                ..
            }
            | WaitingFor::LearnChoice { .. }
            | WaitingFor::TopOrBottomChoice { .. }
            | WaitingFor::PopulateChoice { .. }
            | WaitingFor::ClashChooseOpponent { .. }
            | WaitingFor::ChooseFromZoneOpponentChooser { .. }
            | WaitingFor::ClashCardPlacement { .. }
            | WaitingFor::AuctionBid { .. }
            | WaitingFor::VoteChoice { .. }
            | WaitingFor::SeparatePilesChooseOpponent { .. }
            | WaitingFor::SeparatePilesPartition { .. }
            | WaitingFor::SeparatePilesChoice { .. }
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
            | WaitingFor::DiscardToHandSize { .. }
            | WaitingFor::ConniveDiscard { .. }
            | WaitingFor::DiscardChoice { .. }
            | WaitingFor::HeroEventChoice { .. }
            | WaitingFor::EffectZoneChoice { .. }
            | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
            | WaitingFor::NamedChoice { .. }
            | WaitingFor::OpponentGuess { .. }
            | WaitingFor::SpellbookDraft { .. }
            | WaitingFor::DamageSourceChoice { .. }
            | WaitingFor::ChooseRingBearer { .. }
            | WaitingFor::ChooseRoomDoor { .. }
            | WaitingFor::ChooseDungeon { .. }
            | WaitingFor::ChooseDungeonRoom { .. }
            | WaitingFor::SpecializeColor { .. }
            | WaitingFor::ChooseLegend { .. }
            | WaitingFor::ReplacementDecisionOrder { .. }
            | WaitingFor::MutateMergeChoice { .. }
            | WaitingFor::CipherEncodeChoice { .. }
            | WaitingFor::CommanderZoneChoice { .. }
            | WaitingFor::BattleProtectorChoice { .. }
            | WaitingFor::CategoryChoice { .. }
            | WaitingFor::EachPlayerCopyChosenSelection { .. }
            | WaitingFor::KeepWithinTotalPowerChoice { .. }
            | WaitingFor::KeepExactPermanentsChoice { .. }
            | WaitingFor::PayAmountChoice { .. }
    )
}

/// CR 608.2c: Expressive Iteration-style dig tails chain a
/// `PutAtLibraryPosition { TrackedSet }` step before exiling from the same
/// looked-at pile. Those continuations publish and route via the **unkept**
/// looked-at cards; generic reveal/keep continuations (Zimone land split)
/// bind only the kept/revealed subset.
fn dig_continuation_needs_full_looked_at_tracked_set(ability: &ResolvedAbility) -> bool {
    let mut current = Some(ability);
    while let Some(sub) = current {
        if matches!(
            &sub.effect,
            Effect::PutAtLibraryPosition {
                target: crate::types::ability::TargetFilter::TrackedSet { .. },
                ..
            }
        ) {
            return true;
        }
        current = sub.sub_ability.as_deref();
    }
    false
}

/// CR 608.2c + CR 400.7: Dihada, Binder of Wills-style dig tails COUNT (rather
/// than target) the non-selected "rest" partition via a downstream
/// `QuantityRef::FilteredTrackedSetSize { caused_by: Some(PutIntoGraveyard), .. }`
/// ("Create a Treasure token for each card put into your graveyard this
/// way"). That cause is emitted by the parser (`oracle_effect::token`) ONLY
/// when the Oracle text named the dig's own rest-destination zone directly
/// before "this way", so — unlike `dig_continuation_needs_full_looked_at_tracked_set`'s
/// downstream-move SHAPE check above — this signal is unambiguous even though
/// the identical effect shape (`Effect::Token { count: Ref(TrackedSetSize) }`)
/// correctly means "count the KEPT pile" for a sibling card (Search for Blex:
/// "you lose 3 life for each card you put into your HAND this way"), which
/// must keep reading the unchanged default kept-pile publish.
fn dig_continuation_wants_rest_pile_for_count(ability: &ResolvedAbility) -> bool {
    let mut wants_rest = false;
    let mut current = Some(ability);
    while let Some(sub) = current {
        sub.effect.for_each_quantity_expr(&mut |expr| {
            if matches!(
                expr,
                QuantityExpr::Ref {
                    qty: QuantityRef::FilteredTrackedSetSize {
                        caused_by: Some(crate::types::ability::ThisWayCause::PutIntoGraveyard),
                        ..
                    },
                }
            ) {
                wants_rest = true;
            }
        });
        current = sub.sub_ability.as_deref();
    }
    wants_rest
}

/// CR 701.20a + CR 701.20d + CR 401.2: a card revealed by an instruction stays
/// revealed only as long as that instruction needs it (CR 701.20a), and revealed
/// cards that are shuffled or otherwise reordered inside a library stop being
/// revealed and become new objects (CR 701.20d). Once a reveal-dig's keep
/// decision has committed a reordered pile back into the library, no card in
/// that pile may keep a reveal marker — the rest pile that went to the bottom
/// AND the card the player kept on top. Leaving any of them marked is issue
/// #8059: the caster (and every other player) kept seeing cards that the
/// instruction had already put away.
///
/// Callers pass exactly the cards the instruction reordered. A card that leaves
/// the library loses its marker with the zone change itself (CR 400.7), never
/// from here, and a card a private "look at" dig never publicly revealed has no
/// marker to drop — those occurrences are filtered out so this cleanup only ever
/// hides a reveal that is actually active.
///
/// This is the same cleanup the shared `BatchCompletion::RevealRestPile` tail
/// runs for the delivery shapes that have a completion to ride; the in-place
/// library-commit branch answers the `DigChoice` without one, so it calls the
/// authority directly.
fn hide_dig_reveal_markers(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    cards: &[ObjectId],
) {
    let still_revealed: Vec<ObjectId> = cards
        .iter()
        .copied()
        .filter(|card_id| state.revealed_cards.contains(card_id))
        .collect();
    if still_revealed.is_empty() {
        return;
    }
    state
        .resolve_and_apply_information(
            &still_revealed,
            ResolvedInformationAudience::Controller(player),
            ResolvedInformationLifetime::UntilActionBoundary,
            ResolvedInformationEdit::Hide,
        )
        .expect("reveal cleanup must reference live card occurrences");
}

/// CR 701.20e / CR 701.23a + CR 401.4: Move the "rest" partition of an
/// interactive selection (Dig's unkept cards, a search-split's non-primary
/// cards) to a concrete destination zone. `Library` routes to the bottom of the
/// owner's library (CR 401.4); every other zone uses the standard cross-zone
/// mover. Extracted from the Dig rest-move block so the search-partition handler
/// reuses the exact same routing.
pub(crate) fn route_rest_partition(
    state: &mut GameState,
    rest_ids: &[ObjectId],
    rest_zone: Zone,
    rest_order: DigRestOrder,
    source_id: Option<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let mut ordered_ids = rest_ids.to_vec();
    if rest_zone == Zone::Library && rest_order == DigRestOrder::Random {
        // CR 400.5 + CR 608.2c: Exact Oracle text requires a randomized
        // remainder; only this rest pile, not the remainder of the library,
        // consumes entropy.
        ordered_ids.shuffle(state.rng.draw(RandomDraw::Placement));
    }
    route_rest_partition_then(state, &ordered_ids, rest_zone, source_id, None, events)
}

pub(crate) fn route_rest_partition_then(
    state: &mut GameState,
    rest_ids: &[ObjectId],
    rest_zone: Zone,
    source_id: Option<ObjectId>,
    completion: Option<crate::types::game_state::BatchCompletion>,
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let requests = rest_ids
        .iter()
        .map(|&obj_id| {
            let request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                obj_id,
                rest_zone,
                source_id.unwrap_or(obj_id),
            );
            if rest_zone == Zone::Library {
                request.at_library_position(LibraryPosition::Bottom)
            } else {
                request
            }
        })
        .collect();
    crate::game::zone_pipeline::move_objects_simultaneously_then(
        state, requests, completion, events,
    )
}

/// CR 401.2 + CR 401.4 + CR 701.20d: Route a Telling Time-class remainder
/// split — `top_ids` to the top of the library, `bottom_ids` to its bottom — as
/// ONE simultaneous batch, so the deferred dig tail behind `completion` runs
/// exactly once no matter how the two piles settle.
///
/// This is `route_rest_partition_then` with the `LibraryPosition` lifted from a
/// constant to a per-card value; it deliberately reuses the identical
/// `ZoneMoveRequest::effect(..).at_library_position(..)` primitive rather than
/// introducing a second way to reach the library. Every card here is already IN
/// the library — a dig looks at cards without moving them (CR 701.20b/e) — so
/// each request takes `move_to_library_at_index`'s `from == Zone::Library`
/// early return into `reorder_within_library`, which advances the library
/// knowledge epoch (CR 701.20d: reordered revealed cards stop being revealed and
/// become new objects) and re-marks top-of-library statics on its own. No
/// manual epoch bookkeeping belongs here.
///
/// `top_ids` is submitted back-to-front so the caller's first-listed card ends
/// up topmost, matching CR 401.4's "the owner may arrange them in any order".
pub(crate) fn route_rest_split_then(
    state: &mut GameState,
    top_ids: &[ObjectId],
    bottom_ids: &[ObjectId],
    source_id: Option<ObjectId>,
    completion: Option<crate::types::game_state::BatchCompletion>,
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let requests = top_ids
        .iter()
        .rev()
        .map(|&id| (id, LibraryPosition::Top))
        .chain(bottom_ids.iter().map(|&id| (id, LibraryPosition::Bottom)))
        .map(|(obj_id, position)| {
            crate::game::zone_pipeline::ZoneMoveRequest::effect(
                obj_id,
                Zone::Library,
                source_id.unwrap_or(obj_id),
            )
            .at_library_position(position)
        })
        .collect();
    crate::game::zone_pipeline::move_objects_simultaneously_then(
        state, requests, completion, events,
    )
}

/// CR 401.2 + CR 701.20e + CR 608.2c: Hand a Telling Time-class remainder pile
/// to the player who looked at it, to split between the top and the bottom of
/// the library it came from. `top_count` is already resolved (CR 608.2c fixes
/// it as the effect is applied) and is clamped to the pile size here, since a
/// short library can leave fewer remainder cards than the text names.
///
/// The library owner is derived from the pile rather than passed in: the cards
/// never left the library they were looked at in (CR 701.20b/e), so their
/// owner IS that library's owner, and deriving it here keeps the one source of
/// that fact next to the move that depends on it.
///
/// CR 401.4 governs the prompt condition, and it is about ARRANGEMENT, not
/// partition: "if an effect puts two or more cards in a specific position in a
/// library at the same time, the owner of those cards may arrange them in any
/// order." A unique partition is therefore NOT a unique arrangement. A
/// degenerate split (`top_count == 0`, or `top_count == pile.len()`) sends the
/// whole pile to ONE position, and the moment that pile holds two or more
/// cards CR 401.4 hands its order to the owner — exactly the choice
/// `ripple::open_bottom_order_or_place` raises for its own all-to-the-bottom
/// pile at `cards.len() >= 2`.
///
/// So the single gate is `pile.len() >= 2`, which subsumes both decisions:
///
/// * `pile.len() < 2` — one position, one card (or none). Neither a partition
///   nor an order exists; route immediately with no prompt.
/// * `pile.len() >= 2` — at least one real decision exists. Either the
///   partition is genuine (`0 < top_count < pile.len()`), or it is degenerate
///   and the single destination position now holds 2+ cards whose order is the
///   owner's under CR 401.4. Both are answered by the same submission.
///
/// The response is a full permutation of `pile` (see
/// [`validate_dig_rest_split_selection`]), the same contract
/// `WaitingFor::RippleBottomOrder` already uses for its own "in any order"
/// pile — one prompt carries both the partition and both piles' orders, rather
/// than chaining a second and third prompt for the same instruction.
///
/// WHO answers it depends on whether the two decisions have the same owner:
///
/// * `player == library_owner` (every printed card today — a dig of "your
///   library") — one [`DigRestSplitScope::PartitionAndOrder`] prompt, exactly
///   as before.
/// * `player != library_owner` (a dig of "target player's library") — the two
///   decisions belong to two different players and must be asked separately.
///   CR 608.2d gives the partition to the chooser and CR 401.4 gives each 2+
///   card pile's arrangement to the LIBRARY'S OWNER, so a genuine partition
///   parks [`DigRestSplitScope::PartitionOnly`] for the chooser first, and a
///   degenerate one (`top_count == 0` or `== pile.len()`, where the partition
///   was never a decision) skips straight to the owner's
///   [`DigRestSplitScope::OrderOnly`] prompt.
fn split_rest_pile_or_park(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    pile: &[ObjectId],
    top_count: usize,
    source_id: Option<ObjectId>,
    completion: crate::types::game_state::BatchCompletion,
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let top_count = top_count.min(pile.len());
    if pile.len() < 2 {
        // CR 401.4 does not apply below two cards, and a 0-or-1-card pile has
        // exactly one legal arrangement. `split_at` is total here because
        // `top_count` was just clamped to `pile.len()`.
        let (top, bottom) = pile.split_at(top_count);
        return route_rest_split_then(state, top, bottom, source_id, Some(completion), events);
    }
    let library_owner = pile
        .first()
        .and_then(|id| state.objects.get(id))
        .map_or(player, |obj| obj.owner);
    // CR 608.2d + CR 401.4: one prompt only while one player owns both
    // decisions. Otherwise the partition is the chooser's and the arrangement
    // is the owner's, and a degenerate partition is no decision at all — so
    // there is nothing to ask the chooser and the owner is asked directly.
    let scope = if player == library_owner {
        DigRestSplitScope::PartitionAndOrder
    } else if top_count == 0 || top_count == pile.len() {
        DigRestSplitScope::OrderOnly
    } else {
        DigRestSplitScope::PartitionOnly
    };
    state.set_waiting_for(WaitingFor::new_dig_rest_split(
        player,
        library_owner,
        pile.to_vec(),
        top_count,
        scope,
        source_id,
        Some(Box::new(completion)),
    ));
    crate::game::zone_pipeline::BatchMoveResult::Done
}

/// CR 701.20e + CR 608.2c: raise a Dig's second keep as a fresh `DigChoice`
/// over the REMAINDER the first keep left. The remainder pile is fixed (the
/// kept cards finished leaving before the completion ran); the second
/// keep's precomputed selectables are intersected with it, and the rest
/// parameters ride along unchanged so the second prompt's own completion
/// routes the final rest pile, clears markers, publishes the keep UNION,
/// and drains the continuation. Its `second_keep` is consumed (`None`),
/// so the prompts terminate.
#[allow(clippy::too_many_arguments)]
fn raise_second_dig_keep_choice(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    source_id: Option<ObjectId>,
    remainder: Vec<ObjectId>,
    rest_destination: Zone,
    rest_remainder: crate::types::ability::DigRestRemainder,
    rest_order: DigRestOrder,
    rest_split_top_count: Option<usize>,
    pending: crate::types::game_state::DigSecondKeepPrompt,
) -> crate::game::zone_pipeline::BatchMoveResult {
    let remaining = pending
        .selectable_cards
        .iter()
        .filter(|id| remainder.contains(id))
        .copied();
    // CR 608.2c + CR 608.2d: the second keep's options are judged when it is applied,
    // after the first keep.
    let (selectable, withheld) = if pending.destination == Some(Zone::Battlefield) {
        crate::game::zone_pipeline::BattlefieldPickGate::new(state, None, false, None)
            .partition(remaining)
    } else {
        (remaining.collect(), Vec::new())
    };
    // CR 609.3 + CR 101.3: clamp like the first prompt — a short remainder
    // keeps as many as possible (the unbounded `u32::MAX` sentinel keeps
    // all), never softlocking on an unsatisfiable count.
    let keep_count_over = |selectable: usize| {
        if pending.keep_count == u32::MAX as usize {
            selectable
        } else {
            pending.keep_count.min(selectable)
        }
    };
    let keep_count = keep_count_over(selectable.len());
    let entry_withheld =
        effects::dig::entry_withheld_keep(withheld, selectable.len(), keep_count_over);
    // CR 701.20e + CR 608.2h: the count viewers without private access see —
    // the printed pending count clamped by the public remainder size; the
    // remainder size for the unbounded sentinel, which keeps everything
    // rather than naming a number.
    let public_keep_count = if pending.keep_count == u32::MAX as usize {
        Some(remainder.len())
    } else {
        Some(pending.keep_count.min(remainder.len()))
    };
    state.set_waiting_for(WaitingFor::DigChoice {
        mode: crate::types::game_state::DigChoiceMode::Select,
        player,
        library_owner: pending.library_owner,
        cards: remainder,
        keep_count,
        public_keep_count,
        up_to: pending.up_to,
        selectable_cards: selectable,
        kept_destination: pending.destination,
        rest_destination: Some(rest_destination),
        rest_remainder,
        rest_split_top_count,
        rest_order,
        source_id,
        enter_tapped: pending.enter_tapped,
        enters_attacking: pending.enters_attacking,
        enter_with_counters: pending.enter_with_counters,
        second_keep: None,
        prior_kept: pending.prior_kept,
        constraint: None,
        explore_completion: None,
        entry_withheld,
    });
    crate::game::zone_pipeline::BatchMoveResult::Done
}

/// CR 401.2 + CR 401.4 + CR 608.2c: Validate a `DigRestSplitChoice` response.
///
/// The pile is fixed and every card in it is going back into the SAME library,
/// so the player submits one thing: the full arrangement. The response is a
/// permutation of `pile` whose first `top_count` entries go on top (topmost
/// first) and whose remaining entries go to the bottom. That single payload
/// answers both questions CR asks here — which cards take which position
/// (CR 608.2d, the effect's own choice) and in what order each position's
/// cards are arranged (CR 401.4) — and is the same full-permutation contract
/// `WaitingFor::RippleBottomOrder` uses for its own "in any order" pile.
///
/// Requiring the whole pile is also what makes the check total: equal length
/// plus no duplicates plus full membership IS a permutation, so no card can be
/// silently stranded or placed twice. Mirrors `validate_dig_selection`'s
/// duplicate / membership checks — this state is one of the freeform
/// selections the multiplayer server forwards unvalidated, so `apply` is the
/// sole legality boundary.
fn validate_dig_rest_split_selection(
    arrangement: &[ObjectId],
    pile: &[ObjectId],
    top_count: usize,
    scope: DigRestSplitScope,
) -> Result<(), EngineError> {
    if arrangement.len() != pile.len() {
        return Err(EngineError::InvalidAction(format!(
            "rest-split arrangement must list exactly all {} card(s) of the rest pile, got {}",
            pile.len(),
            arrangement.len()
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for id in arrangement {
        if !seen.insert(*id) {
            return Err(EngineError::InvalidAction(
                "rest-split selection contains a duplicate card".to_string(),
            ));
        }
        if !pile.contains(id) {
            return Err(EngineError::InvalidAction(
                "rest-split selection contains a card that is not in the rest pile".to_string(),
            ));
        }
    }
    // CR 401.4 only: the partition was already settled by the chooser, so this
    // prompt's acting player (the library's owner) may reorder WITHIN each pile
    // but may not move a card across the top/bottom boundary — that was never
    // their decision to make. `pile` is stored top-pile-first, so the leading
    // `top_count` entries of both lists must name the same SET.
    if !scope.partition_is_open() {
        let settled_top: std::collections::HashSet<_> =
            pile[..top_count.min(pile.len())].iter().copied().collect();
        let submitted_top: std::collections::HashSet<_> = arrangement
            [..top_count.min(arrangement.len())]
            .iter()
            .copied()
            .collect();
        if settled_top != submitted_top {
            return Err(EngineError::InvalidAction(
                "rest-split arrangement may reorder each pile but may not change which cards \
                 are on top; the partition was already chosen by another player"
                    .to_string(),
            ));
        }
    }
    Ok(())
}

fn validate_exact_keep_on_top_selection(
    selection: &[ObjectId],
    looked_at: &[ObjectId],
    keep_on_top: usize,
) -> Result<(), EngineError> {
    validate_keep_on_top_selection(selection, looked_at)?;
    if selection.len() != keep_on_top {
        return Err(EngineError::InvalidAction(format!(
            "keep-on-top selection must contain exactly {keep_on_top} cards"
        )));
    }
    Ok(())
}

/// CR 701.22a / CR 701.25a: Scry and surveil put the kept cards on top of the
/// library "in any order", so a legal keep-on-top selection is any duplicate-free
/// subset of the looked-at cards (order is the player's free choice). `apply()` is
/// the validation boundary: a foreign id or a duplicate would corrupt the
/// library `retain`+`insert` (relocating or duplicating a card), so reject both
/// here. Mirrors the order-agnostic subset semantics of `selection_mismatch`.
fn validate_keep_on_top_selection(
    selection: &[ObjectId],
    looked_at: &[ObjectId],
) -> Result<(), EngineError> {
    let mut seen = std::collections::HashSet::new();
    for id in selection {
        if !looked_at.contains(id) {
            return Err(EngineError::InvalidAction(
                "keep-on-top selection contains a card that was not looked at".to_string(),
            ));
        }
        if !seen.insert(*id) {
            return Err(EngineError::InvalidAction(
                "keep-on-top selection contains a duplicate card".to_string(),
            ));
        }
    }
    Ok(())
}

/// Validate the complete answer before applying any one library's arrangement.
pub(crate) fn validate_library_top_arrangement(
    state: &GameState,
    sets: &[crate::types::game_state::LibraryTopSet],
    arrangements: &[crate::types::actions::LibraryTopArrangement],
) -> Result<(), EngineError> {
    let invalid = || EngineError::InvalidAction("invalid or stale library arrangement".to_string());
    if sets.len() != arrangements.len() {
        return Err(invalid());
    }
    let mut holders = std::collections::HashSet::new();
    for arrangement in arrangements {
        if !holders.insert(arrangement.holder) {
            return Err(invalid());
        }
        let set = sets
            .iter()
            .find(|set| set.holder == arrangement.holder)
            .ok_or_else(invalid)?;
        if !state
            .library_of(set.holder)
            .iter()
            .take(set.cards.len())
            .eq(set.cards.iter())
        {
            return Err(invalid());
        }
        let ids: Vec<_> = arrangement
            .top
            .iter()
            .chain(&arrangement.bottom)
            .copied()
            .collect();
        if ids.len() != set.cards.len() {
            return Err(invalid());
        }
        validate_keep_on_top_selection(&ids, &set.cards)?;
    }
    Ok(())
}

/// CR 401.2 + CR 608.2c: Validate a `DigChoice` keep-selection. A dig
/// ("look at the top N, put [some] into your hand/elsewhere") may only act on
/// the cards it actually looked at, and only on those matching the effect's
/// filter. Mirrors `validate_keep_on_top_selection` (used by scry/surveil) but
/// additionally enforces the filter, since `DigChoice` is one of the freeform
/// card-selection states the multiplayer server forwards unvalidated — so
/// `apply` is the sole legality boundary.
///
/// `looked_at` is the full revealed set; `selectable` is the subset matching the
/// effect's filter (equal to `looked_at` when the effect has no filter, and
/// empty when a filter matched nothing — in which case the only legal selection
/// is empty). Previously the filter check was skipped whenever `selectable` was
/// empty, which let a filtered dig that matched zero cards accept arbitrary
/// object ids — moving cards the effect never looked at into the chooser's hand,
/// or inserting foreign ids into the library and corrupting its order.
fn validate_dig_selection(
    kept: &[ObjectId],
    looked_at: &[ObjectId],
    selectable: &[ObjectId],
) -> Result<(), EngineError> {
    let mut seen = std::collections::HashSet::new();
    for id in kept {
        if !seen.insert(*id) {
            return Err(EngineError::InvalidAction(
                "dig selection contains a duplicate card".to_string(),
            ));
        }
        if !looked_at.contains(id) {
            return Err(EngineError::InvalidAction(
                "dig selection contains a card that was not looked at".to_string(),
            ));
        }
        if !selectable.contains(id) {
            return Err(EngineError::InvalidAction(
                "dig selection contains a card that does not match the effect's filter".to_string(),
            ));
        }
    }
    Ok(())
}

/// CR 701.23a + CR 614.1 / CR 110.5b: Apply a cultivate-class search-destination
/// split. `primary_ids` are routed to `primary_destination` through the full
/// CR 400.7 + CR 608.2c: True when a search continuation's chain relocates the
/// found set to exile (a `ChangeZone { destination: Exile }` anywhere in the
/// chain). Distinguishes name-hate exile searches (whose hand-origin members
/// feed the `ExiledFromHandThisResolution` draw rider) from tutors that put the
/// found card into a hand or onto the battlefield.
fn continuation_exiles_found_set(chain: &ResolvedAbility) -> bool {
    let mut cursor = Some(chain);
    while let Some(def) = cursor {
        if matches!(
            &def.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        ) {
            return true;
        }
        cursor = def.sub_ability.as_deref();
    }
    false
}

fn hidden_search_audiences_for_search(
    state: &GameState,
    searcher: crate::types::player::PlayerId,
) -> Vec<crate::types::game_state::HiddenSearchAudience> {
    state
        .active_library_searches
        .get(&searcher)
        .map(|search| {
            search
                .looked_at()
                .iter()
                .map(
                    |(_, _, identity)| crate::types::game_state::HiddenSearchAudience {
                        identity: *identity,
                        audience: search.learned_audience().to_vec(),
                    },
                )
                .collect()
        })
        .unwrap_or_default()
}

/// Finalize the ordinary (non-partitioned) SearchChoice continuation. This is
/// the single authority for both the synchronous selection path and a
/// SearchFound batch resumed after one or more nested replacement pauses.
/// It ends the search's decision control and binds the continuation's
/// searched-player readers from it (CR 701.23a).
fn finalize_standard_search_selection(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    chosen: &[ObjectId],
    events: &mut Vec<GameEvent>,
) -> ResolutionChoiceOutcome {
    // CR 701.23a: the search's decision ends here; its searched player binds the tail below.
    let searched_zone_owner = state
        .active_search_decision_controls
        .remove(&player)
        .map(|decision| decision.searched_zone_owner);
    set_priority(state, player);
    let events_before_drain = events.len();
    // CR 608.2c: Count cards still in hand immediately before a
    // found-set exile continuation. SearchFound replacements removed from the
    // survivor set are intentionally excluded.
    let continuation_exiles_set = state
        .active_ability_continuation()
        .or_else(|| {
            state
                .outer_ability_continuation_of_active_post_replacement_draw()
                .map(|continuation| &continuation.pending)
        })
        .is_some_and(|cont| continuation_exiles_found_set(&cont.chain));
    if continuation_exiles_set {
        let hand_exiles = chosen
            .iter()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Hand)
            })
            .count() as u32;
        state.exiled_from_hand_this_resolution = state
            .exiled_from_hand_this_resolution
            .saturating_add(hand_exiles);
    }
    // CR 608.2c + CR 701.23a: A search choice produces the selected set for
    // any continuation that consumes "the chosen cards" or excludes them from
    // a searched-zone remainder. Publish it before the continuation resolves
    // so a typed `Not(InTrackedSet)` excludes every selected card. CR 706.3b:
    // a later die roll's results-table rows are part of the same ability, so
    // their "those cards" reads the selection too.
    let continuation_consumes_tracked_set = state
        .active_ability_continuation()
        .or_else(|| {
            state
                .outer_ability_continuation_of_active_post_replacement_draw()
                .map(|continuation| &continuation.pending)
        })
        .is_some_and(|continuation| {
            effects::search_continuation_reads_found_set(&continuation.chain)
        });
    if continuation_consumes_tracked_set {
        effects::publish_fresh_tracked_set(state, chosen.to_vec());
    }
    let mut has_delivery = false;
    if state.active_ability_continuation().is_some() {
        let mut frame = state
            .take_active_ability_continuation()
            .expect("checked active continuation must be consumable")
            .expect("checked active continuation must exist");
        has_delivery = matches!(frame.pending.chain.effect, Effect::ChangeZone { .. });
        frame.pending.search_attach_host =
            effects::change_zone::resolve_search_continuation_attach_host(
                state,
                &frame.pending.chain,
            );
        state.resolving_continuation_attach_host = frame.pending.search_attach_host;
        bind_standard_search_selection(
            &mut frame.pending.chain,
            player,
            searched_zone_owner,
            chosen,
        );
        // CR 701.23a + CR 701.23b + CR 614.6 + CR 608.2c: Only delivered
        // survivors bind the search referent; success clears an older reason.
        frame.pending.chain.parent_target_missing_reason = chosen
            .is_empty()
            .then_some(ParentTargetMissingReason::SearchLibrary);
        state.push_ability_continuation(frame);
    } else if let Some(continuation) =
        state.outer_ability_continuation_of_active_post_replacement_draw()
    {
        has_delivery = matches!(continuation.pending.chain.effect, Effect::ChangeZone { .. });
        let search_attach_host = effects::change_zone::resolve_search_continuation_attach_host(
            state,
            &continuation.pending.chain,
        );
        let continuation = state
            .outer_ability_continuation_of_active_post_replacement_draw_mut()
            .expect("checked paired continuation must remain resident while the draw is active");
        continuation.pending.search_attach_host = search_attach_host;
        bind_standard_search_selection(
            &mut continuation.pending.chain,
            player,
            searched_zone_owner,
            chosen,
        );
        // CR 701.23a + CR 701.23b + CR 614.6 + CR 608.2c: Only delivered
        // survivors bind the search referent; success clears an older reason.
        continuation.pending.chain.parent_target_missing_reason = chosen
            .is_empty()
            .then_some(ParentTargetMissingReason::SearchLibrary);
    }
    if has_delivery {
        let hidden_search_audiences = hidden_search_audiences_for_search(state, player);
        state.pending_library_search_delivery = Some(Box::new(
            crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                searcher: player,
                hidden_search_audiences,
            },
        ));
    } else {
        // CR 701.23a + CR 701.24a: no leading found-card movement belongs to
        // this protocol (fail-to-find or a leading Shuffle), so the zero-move
        // delivery settles before any shuffle/arbitrary tail begins.
        state.active_library_searches.remove(&player);
    }
    // CR 605.3b + CR 616.1: resume-aware — a parked mana-cost cursor settles
    // before (and instead of stranding) the ordinary rider.
    super::engine::resume_pending_continuation_if_priority(state, events)
        .expect("a settled search choice must resume its continuation");
    // CR 608.2c: a delivery settles with its ChangeZone. If every move in the
    // tail was gated off (Transmute Artifact finding nothing), none resolved.
    if matches!(state.waiting_for, WaitingFor::Priority { .. })
        && state.active_ability_continuation().is_none()
        && state.active_change_zone_frame().is_none()
    {
        settle_pending_library_search_delivery(state, events);
    }
    collect_search_observer_triggers(state, events, events_before_drain)
}

/// CR 800.4a + CR 701.23a: If the exact hidden zone backing an ordinary
/// SearchChoice leaves the game, that search finds nothing. Settle the existing
/// protocol through its normal delivery/shuffle continuation without proposing
/// SearchFound events for stale candidate ids.
pub(crate) fn settle_search_after_zone_owner_elimination(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    split: Option<crate::types::ability::SearchDestinationSplit>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if let Some(split) = split {
        state.active_search_decision_controls.remove(&player);
        let source_id = state
            .active_ability_continuation()
            .map(|continuation| continuation.chain.source_id)
            .unwrap_or(ObjectId(0));
        match apply_search_partition(state, &[], &[], &split, source_id, player, events)? {
            crate::game::zone_pipeline::BatchMoveResult::Done => {
                set_priority(state, player);
                super::engine::resume_pending_continuation_if_priority(state, events)?;
            }
            crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                unreachable!("an empty search partition cannot require a replacement choice")
            }
        }
    } else {
        let _ = finalize_standard_search_selection(state, player, &[], events);
    }
    Ok(())
}

/// `change_zone::resolve` ETB pipeline (carrying `enter_tapped` so ETB-tapped
/// REPLACEMENT effects can intercept — "lands you control enter untapped
/// instead"); `rest_ids` are routed to `rest_destination` via the shared rest
/// mover. The `Shuffle` continuation drain is the caller's responsibility.
fn apply_search_partition(
    state: &mut GameState,
    primary_ids: &[ObjectId],
    rest_ids: &[ObjectId],
    split: &crate::types::ability::SearchDestinationSplit,
    source_id: ObjectId,
    controller: crate::types::player::PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<crate::game::zone_pipeline::BatchMoveResult, EngineError> {
    let mut requests = Vec::with_capacity(primary_ids.len());
    for object_id in primary_ids {
        let mut request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
            *object_id,
            split.primary_destination,
            source_id,
        );
        request.mods.enter_tapped = split.primary_enter_tapped;
        requests.push(request);
    }
    Ok(
        crate::game::zone_pipeline::move_objects_simultaneously_then(
            state,
            requests,
            Some(
                crate::types::game_state::BatchCompletion::SearchPartitionPrimaryDelivered {
                    rest_ids: rest_ids.to_vec(),
                    rest_destination: split.rest_destination,
                    source_id,
                    resume: crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                        searcher: controller,
                        hidden_search_audiences: hidden_search_audiences_for_search(
                            state, controller,
                        ),
                    },
                },
            ),
            events,
        ),
    )
}

impl VoteRoundState {
    /// The round an open vote carries: on its `WaitingFor::VoteChoice` prompt, or
    /// held by the election of a substitute for its departed labeling controller.
    /// `None` for any other wait.
    fn from_waiting_for(waiting_for: WaitingFor) -> Option<Self> {
        if let WaitingFor::ChooseFromZoneOpponentChooser { suspended_vote, .. } = waiting_for {
            return suspended_vote.map(|round| *round);
        }
        let WaitingFor::VoteChoice {
            player,
            remaining_votes,
            options,
            option_labels,
            remaining_voters,
            tallies,
            ballots,
            per_choice_effect,
            controller,
            source_id,
            actor,
            tally_mode,
            candidate_objects,
            outcome_template,
            visibility,
            chain_root_targets,
            voter_scope,
            candidate_filter,
            withdrawn_candidates,
        } = waiting_for
        else {
            return None;
        };
        Some(Self {
            player,
            remaining_votes,
            options,
            option_labels,
            remaining_voters,
            tallies,
            ballots,
            per_choice_effect,
            controller,
            source_id,
            actor,
            tally_mode,
            candidate_objects,
            outcome_template,
            visibility,
            chain_root_targets,
            voter_scope,
            candidate_filter,
            withdrawn_candidates,
        })
    }

    /// Publish this round as the current voter's prompt.
    fn into_waiting_for(self) -> WaitingFor {
        let Self {
            player,
            remaining_votes,
            options,
            option_labels,
            remaining_voters,
            tallies,
            ballots,
            per_choice_effect,
            controller,
            source_id,
            actor,
            tally_mode,
            candidate_objects,
            outcome_template,
            visibility,
            chain_root_targets,
            voter_scope,
            candidate_filter,
            withdrawn_candidates,
        } = self;
        WaitingFor::VoteChoice {
            player,
            remaining_votes,
            options,
            option_labels,
            remaining_voters,
            tallies,
            ballots,
            per_choice_effect,
            controller,
            source_id,
            actor,
            tally_mode,
            candidate_objects,
            outcome_template,
            visibility,
            chain_root_targets,
            voter_scope,
            candidate_filter,
            withdrawn_candidates,
        }
    }

    /// CR 701.38d: whether the current voter has already cast a ballot in this
    /// round. All of a player's votes happen at the same time, so once they have
    /// cast one, neither their remaining vote count nor their offered candidate
    /// pool changes while they finish voting.
    fn current_voter_has_voted(&self) -> bool {
        self.ballots.iter().any(|(voter, _)| *voter == self.player)
    }

    /// CR 608.2d + CR 701.38b: bring an object-pool vote's offered candidates
    /// back in line with the board and current controller. A permanent that left,
    /// or that the controller has come to control, is withdrawn in place, and one
    /// that has become eligible is added at the end. No index changes meaning, so
    /// every ballot already cast still names the object it was cast for.
    fn refresh_candidates(&mut self, state: &GameState) {
        let Some(filter) = self.candidate_filter.as_deref() else {
            return;
        };
        let eligible =
            effects::vote::vote_candidates(state, self.source_id, self.controller, filter);
        let listed: HashSet<ObjectId> = self.candidate_objects.iter().copied().collect();
        for id in eligible.iter().copied().filter(|id| !listed.contains(id)) {
            let label = effects::vote::candidate_label(state, id);
            self.options.push(label.to_lowercase());
            self.option_labels.push(label);
            self.tallies.push(0);
            self.candidate_objects.push_back(id);
        }
        let eligible: HashSet<ObjectId> = eligible.into_iter().collect();
        self.withdrawn_candidates = (0u32..)
            .zip(self.candidate_objects.iter())
            .filter(|(_, id)| !eligible.contains(id))
            .map(|(index, _)| index)
            .collect();
    }

    /// CR 109.5 + CR 608.2d + CR 701.38d + CR 800.4a: bring the round back in
    /// line with the game after a player left it. Everything the round read from
    /// the board when it opened, and still has to act on, is read again here;
    /// ballots already cast are left alone.
    ///
    /// * Its controller is the resolving object's controller now.
    /// * Who has not started voting yet, and for how many votes, is counted again
    ///   (`effects::vote::votes_due`). A player who left, or who is no longer an
    ///   opponent of the controller, is not asked, and an extra vote lasts only as
    ///   long as the permanent granting it (CR 611.3b). Once the current voter has
    ///   cast their first vote in this round, all of their votes happen at the
    ///   same time (CR 701.38d), so both their remaining votes and their offered
    ///   candidate pool are left alone unless they themselves left the game
    ///   (CR 800.4a); [`advance_vote_round`] refreshes the pool for the next voter
    ///   who starts after them.
    /// * For a voter who has not started voting yet, an object-pool vote refreshes
    ///   its candidates immediately ([`Self::refresh_candidates`]).
    fn reconcile_after_departure(&mut self, state: &GameState) {
        self.controller =
            super::stack::live_resolving_controller(state, self.source_id, self.controller);
        let (scope, controller) = (self.voter_scope, self.controller);
        let votes_due = |voter| effects::vote::votes_due(state, scope, controller, voter);
        self.remaining_voters.retain_mut(|(voter, votes)| {
            *votes = votes_due(*voter);
            *votes > 0
        });
        if !super::players::is_alive(state, self.player) {
            // CR 800.4a: a departed voter cannot be prompted for further votes.
            self.remaining_votes = 0;
        } else if !self.current_voter_has_voted() {
            // CR 701.38d: reconcile the current voter's vote count and candidate
            // pool only before their first vote in this round; once they have
            // cast one, all of their votes happen together.
            self.remaining_votes = votes_due(self.player);
            if self.remaining_votes > 0 {
                self.refresh_candidates(state);
            }
        }
    }

    /// CR 608.2d: whether a voter still has something to vote for.
    fn offers_a_choice(&self) -> bool {
        self.candidate_objects.is_empty()
            || self.withdrawn_candidates.len() < self.candidate_objects.len()
    }

    /// CR 800.4g + CR 800.4h: put the remaining labels of a friend-or-foe
    /// instruction to a player still in the game. "Choose friend or foe" asks
    /// the spell's controller; if that role passed to a player still in the
    /// game they label (CR 109.5), and otherwise a substitute does: the only
    /// player left, or whoever the election this returns names. The remaining
    /// labels are one instruction's choice, so one substitute makes them all.
    fn seat_labeler(&mut self, state: &GameState) -> Option<WaitingFor> {
        use crate::types::game_state::VoteActor;
        let VoteActor::Delegated(labeler) = self.actor else {
            return None;
        };
        if super::players::is_alive(state, labeler) {
            return None;
        }
        if super::players::is_alive(state, self.controller) {
            self.actor = VoteActor::Delegated(self.controller);
            return None;
        }
        let election = super::players::substitute_chooser_election_for_controller(
            state,
            self.controller,
            super::players::SubstituteChooserPreference::Unrestricted,
            super::players::is_alive,
        );
        let ability = state
            .resolving_stack_entry
            .as_ref()
            .and_then(|entry| entry.ability());
        // With one player left, or no resolving object to show the election for,
        // there is nothing to elect.
        let (Some(ability), true) = (ability, election.candidates.len() > 1) else {
            self.actor = VoteActor::Delegated(election.elector);
            return None;
        };
        Some(WaitingFor::ChooseFromZoneOpponentChooser {
            prior_choices: Default::default(),
            player: election.elector,
            candidates: election.candidates,
            ability: Box::new(ability.clone()),
            purpose: ZoneOpponentChooserPurpose::SubstituteChooser,
            outside_game_subset: None,
            suspended_vote: Some(Box::new(self.clone())),
            suspended_auction: None,
        })
    }
}

/// CR 701.38 + CR 608.2c: The single ballot-tally authority. Records one
/// validated ballot at `idx` for `round.player`, then hands the round to
/// [`advance_vote_round`], which either advances to the same voter's next vote
/// (CR 701.38d), the next voter still in the game (CR 101.4), or — once every
/// voter has voted — fans out the per-choice sub-effects via
/// `vote::resolve_tally_step` ([`finalize_vote`]). A waiting per-vote outcome
/// parks the remaining tally behind its choice. Otherwise priority is granted
/// and the post-vote continuation drains. On either arm the tally action's
/// observer triggers are parked once when the action does not end at priority.
///
/// `idx` is the ballot index: for named votes it indexes `options`; for object
/// votes it indexes `candidate_objects`. Validation (membership / range) is the
/// caller's responsibility — this function trusts `idx` to be in range for the
/// active tallies vector.
///
/// Secret ballots (`VoteVisibility::Secret`) suppress the per-ballot public
/// `VoteCast` event; the single `VoteResolved` emitted when the queue empties is
/// the simultaneous reveal.
fn append_vote_ballot_and_advance(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    idx: u32,
    mut round: VoteRoundState,
) -> ResolutionChoiceOutcome {
    round.tallies[idx as usize] += 1;
    round.ballots.push_back((round.player, idx));

    // CR 701.38: Emit the public ballot event unless this is a secret vote —
    // secret ballots are revealed simultaneously at `VoteResolved`, so the
    // per-ballot `VoteCast` is withheld to avoid leaking the choice early.
    // CR 701.38c: a choice that is not a vote reports no vote at all.
    if round.voter_scope.is_vote()
        && round.visibility != crate::types::ability::VoteVisibility::Secret
    {
        let choice_label = round.options.get(idx as usize).cloned().unwrap_or_default();
        events.push(GameEvent::VoteCast {
            voter: round.player,
            choice: choice_label,
            source_id: round.source_id,
        });
    }

    // CR 701.38d: this ballot was one of the voter's votes.
    round.remaining_votes = round.remaining_votes.saturating_sub(1);
    advance_vote_round(state, events, round)
}

/// CR 701.38a + CR 701.38d + CR 101.4 + CR 800.4a: The single vote-advance
/// authority, shared by a cast ballot ([`append_vote_ballot_and_advance`]) and
/// a departure ([`settle_vote_choice_after_departure`]). The current voter casts
/// any votes they still have (CR 701.38d); otherwise the next voter in turn
/// order is asked (CR 101.4). A departure has already brought the round's voters
/// and vote counts up to date ([`VoteRoundState::reconcile_after_departure`]), so
/// voters who have left the game cast no ballot (CR 800.4a): no prompt is ever put
/// to them, and no choice is made in their place. A departed friend-or-foe
/// labeler is different: the players still to be labeled are in the game, so a
/// substitute labels them ([`VoteRoundState::seat_labeler`]). Once no voter is
/// left, or nothing is left to vote for (CR 608.2d), the vote is finalized from
/// the ballots already cast.
fn advance_vote_round(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    mut round: VoteRoundState,
) -> ResolutionChoiceOutcome {
    // CR 701.38d: the same player goes on while they still have votes to cast.
    if round.remaining_votes == 0 {
        if round.remaining_voters.is_empty() {
            return finalize_vote(state, events, round);
        }
        // CR 101.4: Advance to the next voter in turn order.
        (round.player, round.remaining_votes) = round.remaining_voters.remove(0);
        // CR 608.2d: refresh the candidate pool as the next voter starts voting,
        // picking up any departure that happened while the previous voter was
        // casting simultaneous votes (CR 701.38d).
        round.refresh_candidates(state);
    }
    if !round.offers_a_choice() {
        return finalize_vote(state, events, round);
    }
    let prompt = match round.seat_labeler(state) {
        Some(election) => election,
        None => round.into_waiting_for(),
    };
    if state.waiting_for != prompt {
        state.set_waiting_for(prompt);
    }
    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
}

/// CR 701.38: The voting is over — emit the final tally (the reveal step for
/// secret ballots) if anyone voted, and fan out per-choice sub-effects from the
/// ballots in the ledger. The post-Vote continuation drains here only when no
/// outcome parked a choice; otherwise it drains when that choice is answered.
fn finalize_vote(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    round: VoteRoundState,
) -> ResolutionChoiceOutcome {
    let VoteRoundState {
        options,
        tallies,
        ballots,
        per_choice_effect,
        controller,
        source_id,
        tally_mode,
        candidate_objects,
        outcome_template,
        chain_root_targets,
        voter_scope,
        ..
    } = round;
    let tally_events_start = events.len();
    // CR 701.38a + CR 701.38c: "whenever players finish voting" refers only to an
    // actual vote, and nobody voted if a departure left nothing to vote for before
    // the first ballot. The spell goes on either way.
    if voter_scope.is_vote() && !ballots.is_empty() {
        events.push(GameEvent::VoteResolved {
            source_id,
            tallies: options
                .iter()
                .cloned()
                .zip(tallies.iter().copied())
                .collect(),
        });
    }
    let candidate_object_ids: Vec<ObjectId> = candidate_objects.iter().copied().collect();
    let tally = effects::vote::resolve_tally_step(
        state,
        source_id,
        controller,
        &options,
        &per_choice_effect,
        &tallies,
        &ballots,
        tally_mode,
        &candidate_object_ids,
        outcome_template.as_deref(),
        &chain_root_targets,
        events,
    );
    // CR 117.2e: no player has priority while a spell or ability is
    // resolving — a tally whose outcome parked a choice returns that choice
    // (mirrors the roll-die resume arm).
    let waiting_for = match tally {
        Ok(effects::ResolutionProgress::Waiting) => state.waiting_for.clone(),
        Ok(effects::ResolutionProgress::Complete | effects::ResolutionProgress::Queued)
        | Err(_) => {
            // CR 800.4a: a controller who left the game holds no priority; the
            // continuation resumes under a seat still in the game.
            let seat = if super::players::is_alive(state, controller) {
                controller
            } else {
                super::engine::living_priority_seat(state)
            };
            finish_with_continuation(state, seat, events)
        }
    };
    // CR 603.2 + CR 603.3: abilities that triggered on this vote ("whenever
    // players finish voting") wait for the next time a player would receive
    // priority. An action that ends on a choice reaches no post-action
    // pipeline, so park them; at Priority this is a no-op and the pipeline
    // collects them (mirrors the ScryChoice arm).
    super::triggers::park_observer_triggers_if_paused(state, events, tally_events_start);
    ResolutionChoiceOutcome::WaitingFor(waiting_for)
}

/// CR 800.4a + CR 701.38a + CR 101.4 + CR 800.4g: after players leave the game
/// during a vote, reconcile it with the players still in the game, before the
/// generic dead-actor repoint can discard the unresolved tally, ballot ledger and
/// voter queue the open prompt carries.
///
/// * Departed voters still queued are pruned, and a departed current voter's
///   ballot is skipped: no vote is recorded for it and the tallies are
///   unchanged. The next live voter is asked, or, when none remains, the vote is
///   finalized from the ballots already cast and the post-Vote continuation
///   resumes.
/// * The round's controller, vote counts and candidates are read again
///   ([`VoteRoundState::reconcile_after_departure`]), and a departed
///   friend-or-foe labeler is replaced ([`VoteRoundState::seat_labeler`]).
/// * Once the voting is over, the ballots being carried out keep going under a
///   player still in the game ([`settle_ballot_choice_after_departure`]).
///
/// Ballots cast before a voter left stay in the tally (CR 800.4i: an effect
/// can find actions taken by a player who has since left the game). Reports
/// `Settled` only when the departure finalized the vote or answered its open
/// election, so a departed controller's spell it finished is left to the
/// final-part convergence.
pub(crate) fn settle_vote_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    if !has_open_vote(&state.waiting_for) {
        return settle_ballot_choice_after_departure(state, events, departure_triggers);
    }
    let mut round = VoteRoundState::from_waiting_for(state.waiting_for.clone())
        .expect("the open wait carries a vote round");
    round.reconcile_after_departure(state);
    let event_start = events.len();
    let outcome = advance_vote_round(state, events, round);
    if has_open_vote(&state.waiting_for) {
        return Ok(DepartureSettlement::NotSettled);
    }
    adopt_answer_after_departure(state, events, departure_triggers, event_start, outcome);
    Ok(DepartureSettlement::Settled)
}

/// Whether `waiting_for` carries an open vote round (see
/// [`VoteRoundState::from_waiting_for`]).
fn has_open_vote(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::VoteChoice { .. }
            | WaitingFor::ChooseFromZoneOpponentChooser {
                suspended_vote: Some(_),
                ..
            }
    )
}

/// CR 109.5 + CR 800.4g: the vote is over and its ballots are being carried out.
/// Reseat them after a departure
/// (`effects::vote::reseat_ballot_choice_after_departure`), and answer an
/// election that leaves nothing to decide through its own handler.
fn settle_ballot_choice_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    let Some(opponent) = effects::vote::reseat_ballot_choice_after_departure(state) else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let waiting_for = state.waiting_for.clone();
    let event_start = events.len();
    let outcome = handle_resolution_choice(
        state,
        waiting_for,
        GameAction::ChooseZoneOpponentChooser { opponent },
        events,
    )?;
    adopt_answer_after_departure(state, events, departure_triggers, event_start, outcome);
    Ok(DepartureSettlement::Settled)
}

/// CR 101.4 + CR 614.6: both a submitted answer and a departure may
/// advance only the walk that published the exact current prompt.
fn take_pending_damage_rider_choices(
    state: &mut GameState,
) -> Result<Option<Box<PendingDamageRiderChoices>>, EngineError> {
    let Some(frame) = state.ability_continuation_at_top_or_parent() else {
        return Ok(None);
    };
    let chain = &frame.pending.chain;
    let Some(pending) = chain
        .context
        .parked_damage_batch
        .as_ref()
        .and_then(|parked| parked.pending_rider_choices.as_deref())
    else {
        return Ok(None);
    };
    // CR 614.6: a result replacement can pause delivery after every
    // sacrifice is selected. Its own choices belong to the nested effect.
    let Some(prompt) = effects::deal_damage::damage_rider_prompt(pending) else {
        return Ok(None);
    };
    if prompt != state.waiting_for
        || !effects::deal_damage::damage_rider_choices_bind(state, chain, pending)
    {
        return Err(EngineError::InvalidAction(
            "stale or mismatched damage rider choice".to_string(),
        ));
    }
    Ok(parked_damage_rider_choices_mut(state).take())
}

fn parked_damage_rider_choices_mut(
    state: &mut GameState,
) -> &mut Option<Box<PendingDamageRiderChoices>> {
    &mut state
        .ability_continuation_at_top_or_parent_mut()
        .expect("the validated damage continuation remains active")
        .pending
        .chain
        .context
        .parked_damage_batch
        .as_mut()
        .expect("the validated damage batch remains parked")
        .pending_rider_choices
}

/// CR 101.4: republish the next unanswered choice without moving a permanent.
fn park_damage_rider_prompt(
    state: &mut GameState,
    pending: Box<PendingDamageRiderChoices>,
    prompt: WaitingFor,
) {
    *parked_damage_rider_choices_mut(state) = Some(pending);
    public_state::sync_waiting_for(state, &prompt);
}

/// CR 614.6 + CR 608.2c: return the selections to the damage instruction
/// so its delivery and the sacrifices share one observer window.
fn finish_damage_rider_choices(
    state: &mut GameState,
    pending: Box<PendingDamageRiderChoices>,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionChoiceOutcome, EngineError> {
    *parked_damage_rider_choices_mut(state) = Some(pending);
    // CR 117.3b + CR 800.4j: resume under a living priority seat.
    set_priority(state, super::engine::living_priority_seat(state));
    resume_with_error_propagation(state, events)?;
    Ok(ResolutionChoiceOutcome::WaitingFor(
        state.waiting_for.clone(),
    ))
}

fn advance_auction(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    round: AuctionRound,
) -> Result<ResolutionChoiceOutcome, EngineError> {
    let start = events.len();
    let progress = effects::auction::reconcile_auction(state, round, events)
        .map_err(|err| EngineError::InvalidAction(err.to_string()))?;
    if progress != effects::ResolutionProgress::Waiting {
        // CR 117.2e + CR 608.2c: resume once. A paused draw owns its new prompt.
        set_priority(state, super::engine::living_priority_seat(state));
        resume_with_error_propagation(state, events)?;
        triggers::park_observer_triggers_if_paused(state, events, start);
    }
    Ok(ResolutionChoiceOutcome::WaitingFor(
        state.waiting_for.clone(),
    ))
}

/// The game after `bid` wins the open auction: its bidder has lost the life and the prize
/// has resolved, or stopped at a choice. State-based actions haven't been checked yet
/// (CR 704.3).
pub(crate) fn preview_winning_bid(state: &GameState, bid: HighBid) -> Option<GameState> {
    let mut round = AuctionRound::from_prompt(&state.waiting_for)?;
    round.high = Some(bid);
    round.outstanding.clear();
    let mut after = state.clone();
    advance_auction(&mut after, &mut Vec::new(), round).ok()?;
    super::layers::flush_layers(&mut after);
    Some(after)
}

pub(crate) fn settle_auction_after_departure(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    departure_triggers: DepartureTriggers,
) -> Result<DepartureSettlement, EngineError> {
    let Some(round) = AuctionRound::from_prompt(&state.waiting_for) else {
        return Ok(DepartureSettlement::NotSettled);
    };
    let start = events.len();
    let outcome = advance_auction(state, events, round)?;
    if AuctionRound::from_prompt(&state.waiting_for).is_some() {
        return Ok(DepartureSettlement::NotSettled);
    }
    adopt_answer_after_departure(state, events, departure_triggers, start, outcome);
    Ok(DepartureSettlement::Settled)
}

pub(super) fn handle_resolution_choice(
    state: &mut GameState,
    waiting_for: WaitingFor,
    action: GameAction,
    events: &mut Vec<GameEvent>,
) -> Result<ResolutionChoiceOutcome, EngineError> {
    // CR 601.2h + CR 608.2c: callers that already sit inside the resolution
    // choice reducer (including legacy/internal tests) must use the same
    // staged-payment action owner as the public engine boundary. The public
    // boundary normally intercepts earlier; this guard is the single fallback
    // for direct resolution-choice dispatch and cannot double-apply because the
    // descriptor is cleared or extended by `apply_pending_action` itself.
    if payment_transaction::owns_action(state, &action) {
        let semantic_owner = waiting_for
            .acting_players()
            .first()
            .copied()
            .or_else(|| state.payment_transaction.as_ref().map(|tx| tx.owner))
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "staged payment choice has no semantic owner".to_string(),
                )
            })?;
        let actor = super::turn_control::authorized_submitter_for_player(state, semantic_owner);
        let mut result = payment_transaction::apply_pending_action(state, actor, action)?;
        events.append(&mut result.events);
        result.events = std::mem::take(events);
        return Ok(ResolutionChoiceOutcome::ActionResult(result));
    }
    if effects::separate_piles::private_library::handle_choice(
        state,
        &waiting_for,
        &action,
        events,
    )? {
        return Ok(ResolutionChoiceOutcome::WaitingFor(
            state.waiting_for.clone(),
        ));
    }
    let outcome = match (waiting_for, action) {
        // CR 608.2d: the resolving effect offers only its legal optional payment choices; CR 118.12: choosing a payable branch continues the payment whose success governs the reflexive "If you do" result.
        (
            WaitingFor::ResolutionOptionalPaymentChoice {
                player,
                source_id,
                costs,
            },
            GameAction::ChooseResolutionOptionalPaymentBranch { choice },
        ) => ResolutionChoiceOutcome::WaitingFor(
            super::engine_payment_choices::handle_resolution_optional_payment_choice(
                state, player, source_id, costs, choice, events,
            )?,
        ),
        (
            WaitingFor::MeldPairChoice { player, choices },
            GameAction::ChooseMeldPair {
                source_id,
                partner_id,
            },
        ) => {
            let context = choices
                .into_iter()
                .find(|choice| choice.source_id == source_id && choice.partner_id == partner_id)
                .ok_or_else(|| {
                    EngineError::InvalidAction(
                        "meld selection is not one of the offered pairs".to_string(),
                    )
                })?;
            state.set_waiting_for(WaitingFor::Priority { player });
            crate::game::meld::begin_selected_meld(state, context, events);
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::MeldAttackTargetChoice {
                player,
                context,
                valid_targets,
            },
            GameAction::ChooseEntryAttackTarget { target },
        ) => {
            // CR 508.4: the entering creature's controller chooses one of the
            // engine-issued defending players, planeswalkers, or battles.
            // `entry_attack_target_defender` applies CR 508.4a if it went stale.
            if !valid_targets.contains(&target) {
                return Err(EngineError::InvalidAction(
                    "entry attack target is not one of the offered destinations".to_string(),
                ));
            }
            state.set_waiting_for(WaitingFor::Priority { player });
            crate::game::meld::finish_meld_attack_choice(state, context, target, events);
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::EntryBlockingAttackerChoice {
                player,
                object_id,
                valid_attackers,
            },
            GameAction::ChooseTarget {
                target: Some(crate::types::ability::TargetRef::Object(attacker_id)),
            },
        ) => {
            // CR 509.4 + CR 506.3e: choose one offered, currently legal
            // attacker for the entering token to block. This is a choice, not
            // a targeting action, so no targeting restriction applies.
            if !valid_attackers.contains(&attacker_id) {
                return Err(EngineError::InvalidAction(
                    "blocking attacker is not one of the offered attackers".to_string(),
                ));
            }
            let controller = state
                .objects
                .get(&object_id)
                .filter(|object| object.zone == crate::types::zones::Zone::Battlefield)
                .map(|object| object.controller)
                .ok_or_else(|| {
                    EngineError::InvalidAction(
                        "the entering token is no longer on the battlefield".to_string(),
                    )
                })?;
            let live = crate::game::combat::valid_entry_blocking_attackers(state, controller);
            if !live.contains(&attacker_id) {
                // A stale offered attacker is never accepted as a block:
                // recompute through the shared entry authority, which seats a
                // sole survivor or refreshes the prompt for several. With none
                // left the token enters unblocking (CR 609.3).
                if crate::game::combat::choose_entry_blocking_attacker_or_enter(
                    state, object_id, controller, events,
                )
                .is_some()
                {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                state.set_waiting_for(WaitingFor::Priority { player });
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    finish_with_continuation(state, player, events),
                ));
            }
            crate::game::combat::place_blocking(state, object_id, attacker_id, events);
            state.set_waiting_for(WaitingFor::Priority { player });
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (WaitingFor::EntryBlockingAttackerChoice { .. }, GameAction::ChooseTarget { .. }) => {
            return Err(EngineError::InvalidAction(
                "choose one offered attacking creature for the entering token to block".to_string(),
            ));
        }
        (
            WaitingFor::EntryAttackTargetChoice {
                player,
                object_id,
                valid_targets,
                purpose,
            },
            GameAction::ChooseEntryAttackTarget { target },
        ) => {
            // CR 508.4: the entering creature's controller chooses one of the
            // engine-issued defending players, planeswalkers, or battles.
            // `entry_attack_target_defender` applies CR 508.4a if it went stale.
            if !valid_targets.contains(&target) {
                return Err(EngineError::InvalidAction(
                    "entry attack target is not one of the offered destinations".to_string(),
                ));
            }
            state.set_waiting_for(WaitingFor::Priority { player });
            let reprompted = match purpose {
                crate::types::game_state::AttackTargetChoicePurpose::MustAttack => {
                    let crate::game::combat::AttackTarget::Player(defender) = target else {
                        return Err(EngineError::InvalidAction(
                            "expected a named player".to_string(),
                        ));
                    };
                    effects::token::answer_required_attack(state, object_id, defender);
                    false
                }
                crate::types::game_state::AttackTargetChoicePurpose::EnterAttacking => {
                    if let Some(defending_player) =
                        crate::game::combat::entry_attack_target_defender(state, player, target)
                    {
                        crate::game::combat::enter_attacking_at_target(
                            state,
                            object_id,
                            defending_player,
                            target,
                        );
                    }
                    false
                }
                // CR 508.7: the chooser reselects; legality is the attacking
                // creature's controller's (CR 508.7c), re-validated by the writer.
                crate::types::game_state::AttackTargetChoicePurpose::Reselect => {
                    match crate::game::combat::reselect_attack_target(state, object_id, target) {
                        crate::game::combat::ReselectOutcome::Reselected
                        | crate::game::combat::ReselectOutcome::Unchanged => false,
                        // CR 608.2d + CR 508.7c: the offered destination stopped
                        // being legal while the choice was pending (its player left
                        // the game, CR 104.3a / CR 800.4a, or the permanent left or
                        // changed). The player can't choose an illegal option, so
                        // the choice is made again among the destinations that are
                        // still legal: none leaves the creature as it is, one is
                        // forced, several are offered again.
                        crate::game::combat::ReselectOutcome::Refused => {
                            debug_assert!(
                                !crate::game::combat::valid_reselect_attack_targets(
                                    state, object_id
                                )
                                .contains(&target),
                                "the writer refuses only a destination that is no longer listed"
                            );
                            crate::game::combat::choose_reselected_attack_target_or_apply(
                                state, object_id, player,
                            )
                            .is_some()
                        }
                    }
                }
            };
            if reprompted {
                // The continuation stays pending until the re-offered choice is
                // settled (the `MeldPairChoice` precedent above).
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
            }
        }
        (
            WaitingFor::LibraryTopArrangement { chooser, sets },
            GameAction::ArrangeLibraryTop { arrangements },
        ) => {
            validate_library_top_arrangement(state, &sets, &arrangements)?;
            let audience = super::turn_control::decision_audience_for_player(state, chooser);
            for arrangement in arrangements {
                let looked_at: Vec<_> = arrangement
                    .top
                    .iter()
                    .chain(&arrangement.bottom)
                    .copied()
                    .collect();
                let desired: Vec<_> = arrangement
                    .top
                    .iter()
                    .chain(
                        state
                            .library_of(arrangement.holder)
                            .iter()
                            .skip(looked_at.len()),
                    )
                    .chain(&arrangement.bottom)
                    .copied()
                    .collect();
                // CR 401.4 + CR 101.1: The instruction's "in any order" wording
                // gives the looking player both pile orders, overriding the owner choice.
                // CR 701.20d: Settle both ordered piles as one in-library placement.
                zones::settle_library_arrangement(state, arrangement.holder, &desired, &looked_at);
                state.remember_card_identities(audience.iter().copied(), &looked_at);
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, chooser, events))
        }
        (
            WaitingFor::ScryChoice { player, cards },
            GameAction::SelectCards { cards: top_cards },
        ) => {
            let all_cards = cards;
            // CR 701.22a: the keep-on-top set must be a duplicate-free subset of
            // the looked-at cards (any order is legal).
            validate_keep_on_top_selection(&top_cards, &all_cards)?;
            let bottom_cards: Vec<_> = all_cards
                .iter()
                .filter(|id| !top_cards.contains(id))
                .copied()
                .collect();
            let holder = state.zone_storage_seat(Zone::Library, player);
            // CR 701.22a: the kept cards on top in the chosen order, the rest on the bottom.
            let arrangement: Vec<ObjectId> = top_cards
                .iter()
                .copied()
                .chain(
                    state
                        .library_of(holder)
                        .iter()
                        .copied()
                        .filter(|id| !all_cards.contains(id)),
                )
                .chain(bottom_cards.iter().copied())
                .collect();
            state.advance_library_knowledge_epoch(player);
            zones::resolve_and_apply_library_arrangement(state, holder, arrangement, &[])
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            // CR 701.22a + CR 701.22d: a scry event occurs only after the
            // controller has completed its top/bottom choices. Keep both the
            // clamped look count and an explicit `Some(0)` bottom count on the
            // event that observers preserve into their eventual trigger.
            events.push(GameEvent::PlayerPerformedAction {
                player_id: player,
                action: crate::types::events::PlayerActionKind::Scry,
                look_count: Some(all_cards.len() as u32),
                scry_bottom_count: Some(bottom_cards.len() as u32),
                scry_top_count: Some(all_cards.len() as u32 - bottom_cards.len() as u32),
            });
            // CR 701.22a + CR 701.22d: the scry is complete only once the choice is
            // made; it is published here, outside any chain window, so record it here.
            crate::game::effects::record_player_action_this_turn(
                state,
                player,
                crate::types::events::PlayerActionKind::Scry,
            );
            // CR 401.5 + CR 611.3a: Scry reorders the library top directly (not
            // through the zone-move seam), so a continuous `TopOfLibraryMatches`
            // static must be re-evaluated — self-gated so it's a no-op otherwise.
            crate::game::layers::mark_layers_full_if_dimension_read_live(
                state,
                crate::game::layers::LayerInvalidationDimension::TopOfLibrary,
            );
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::ArrangePlanarDeckTopChoice {
                player,
                cards,
                keep_on_top,
            },
            GameAction::SelectCards { cards: top_cards },
        ) => {
            validate_exact_keep_on_top_selection(&top_cards, &cards, keep_on_top)?;
            let bottom_cards: Vec<_> = cards
                .iter()
                .filter(|id| !top_cards.contains(id))
                .copied()
                .collect();
            state.planar_deck.retain(|id| !cards.contains(id));
            for (index, &card_id) in top_cards.iter().enumerate() {
                state.planar_deck.insert(index, card_id);
            }
            for card_id in bottom_cards {
                state.planar_deck.push_back(card_id);
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::RedistributeLifeTotals { player, options },
            GameAction::SubmitLifeRedistribution { option_index },
        ) => {
            // CR 119.7 + CR 119.8: apply the chosen assignment. Every enumerated
            // option is already legal because the resolver filtered each receiver.
            let option = options.get(option_index).ok_or_else(|| {
                EngineError::InvalidAction(format!(
                    "Life redistribution option {option_index} out of range"
                ))
            })?;
            let assignment = option.assignment.clone();
            match effects::life::apply_life_totals_assignment(
                state,
                &assignment,
                player,
                None,
                events,
            )
            .map_err(|err| EngineError::InvalidAction(err.to_string()))?
            {
                // CR 616.1: a competing replacement installed a choice WaitingFor;
                // the resume path completes the assignment and continuation.
                effects::life::LifeAssignmentOutcome::Deferred => {
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                effects::life::LifeAssignmentOutcome::Applied => {
                    ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(
                        state, player, events,
                    ))
                }
            }
        }
        (
            WaitingFor::CoinFlipKeepChoice { player, sets, call },
            GameAction::SelectCoinFlips { keep_indices },
        ) => {
            // CR 614.1a + CR 705.1: the player keeps exactly one coin of each set and
            // ignores the rest of it.
            if keep_indices.len() != sets.len() {
                return Err(EngineError::InvalidAction(format!(
                    "Must keep one coin of each of {} flip(s), got {}",
                    sets.len(),
                    keep_indices.len()
                )));
            }
            let kept: Vec<CoinFlipResult> = sets
                .iter()
                .zip(&keep_indices)
                .enumerate()
                .map(|(set, (coins, &index))| {
                    coins.get(index).copied().ok_or_else(|| {
                        EngineError::InvalidAction(format!(
                            "Coin {index} of flip {set} is out of range"
                        ))
                    })
                })
                .collect::<Result<_, _>>()?;
            let pending = state
                .take_active_coin_flip_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                .ok_or_else(|| {
                    EngineError::InvalidAction("No active coin-flip frame to resume".to_string())
                })?;
            let entry_die = state.die_result_this_resolution;
            let entry_publication = state.die_result_publication;
            // CR 608.2c + CR 400.7e: replay this owner's scope, including an
            // explicit empty scope, throughout its branch and continuation drain.
            let trigger_snapshot = pending.trigger_context.as_ref().map(|context| {
                crate::game::triggers::push_resolving_trigger_context(state, context)
            });
            let next = crate::game::effects::flip_coin::resume_after_keep(
                state, pending, call, kept, events,
            );
            // CR 608.2c: resume the parent only after the coin run completes.
            let result = next.map(|next| match next {
                Some(wf) => wf,
                None => finish_with_continuation(state, player, events),
            });
            // A successful coin is a pass-through for a child's published die
            // value. Errors restore the caller instead of leaking branch input.
            let exit_die = if result.is_ok() {
                state.die_result_this_resolution
            } else {
                state.die_result_publication = entry_publication;
                entry_die
            };
            if let Some(snapshot) = trigger_snapshot {
                crate::game::triggers::restore_trigger_event_context(state, snapshot);
            }
            state.die_result_this_resolution = exit_die;
            let wf = result.map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            ResolutionChoiceOutcome::WaitingFor(wf)
        }
        (
            WaitingFor::DieKeepChoice {
                player,
                results,
                ignorable_indices,
                ignore_count,
            },
            GameAction::SelectDieRolls { ignore_indices },
        ) => {
            // CR 706.6: the roller must ignore exactly `ignore_count` distinct
            // rolls, and only rolls the engine offered — for "ignore the lowest"
            // that is the set tied for the lowest natural result. Validating
            // against `ignorable_indices` (not merely against the range) is what
            // stops a submission that ignores a non-lowest roll.
            if ignore_indices.len() != ignore_count {
                return Err(EngineError::InvalidAction(format!(
                    "Must ignore exactly {ignore_count} die roll(s), got {}",
                    ignore_indices.len()
                )));
            }
            let mut seen = std::collections::HashSet::new();
            for &index in &ignore_indices {
                if !ignorable_indices.contains(&index) {
                    return Err(EngineError::InvalidAction(format!(
                        "Die roll index {index} is not among the rolls that may be ignored"
                    )));
                }
                if !seen.insert(index) {
                    return Err(EngineError::InvalidAction(format!(
                        "Duplicate die roll index {index}"
                    )));
                }
            }
            debug_assert!(
                ignorable_indices.iter().all(|index| *index < results.len()),
                "ignorable_indices must index into results",
            );

            let pending = state
                .take_active_die_roll_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                .ok_or_else(|| {
                    EngineError::InvalidAction("No active die-roll frame to resume".to_string())
                })?;

            // CR 706.4 + CR 608.2: `apply()` clears `die_result_this_resolution`
            // on every action boundary, and `stack.rs` clears it at further
            // reset points, so the context the roll was made in is gone by the
            // time this handler runs. Restore it from the frame BEFORE
            // `resume_after_ignore` (which then overwrites it per-survivor and
            // finally with the survivors' aggregate), and restore `prev` only
            // AFTER the continuation drain so a chained sub_ability reads the
            // aggregate. Save/restore rather than a bare clear keeps this
            // re-entrant, mirroring the `ChooseFromZone` trigger-context
            // round-trip.
            //
            // SCOPE: this covers the `QuantityRef::EventContextAmount` cascade
            // in `game/quantity.rs`. It does NOT cover
            // `snapshot_resolution_context_quantity`
            // (`game/effects/effect.rs`), which reads the events slice and never
            // consults this field — that path is carried by emission ordering.
            let prev_die_result = state.die_result_this_resolution;
            let entry_publication = state.die_result_publication;
            // CR 608.2c + CR 400.7e: restore the owning event channels before
            // any selected table row or dependent continuation executes.
            let trigger_snapshot = pending.trigger_context.as_ref().map(|context| {
                crate::game::triggers::push_resolving_trigger_context(state, context)
            });
            state.die_result_this_resolution = pending.die_result;
            // CR 706.6: the roller only ever chose among the TIED rolls. Any
            // roll the rules determined must go (a stacked "ignore the lowest"
            // run over `[4, 7, 7]` forces the 4) was never offered, so union it
            // back in here — the roller cannot keep a forced roll by picking
            // around it.
            let mut ignore_indices = ignore_indices;
            ignore_indices.extend_from_slice(&pending.forced_ignored);
            ignore_indices.sort_unstable();
            ignore_indices.dedup();
            let next = crate::game::effects::roll_die::resume_after_ignore(
                state,
                pending,
                ignore_indices,
                events,
                // CR 608.2c: suspension-resume paths have no ability in
                // scope; the parked frame's targets feed the modifier read
                // through the parked-targets channel.
                None,
            );
            // CR 608.2c: drain under the owner before restoring the caller.
            let result = next.map(|next| match next {
                // Re-suspended on yet another branch choice: the frame re-parked
                // itself with the cursor advanced, so leave the restored context
                // in place for that continuation to read. Restoring `prev` here
                // would wipe the surviving-dice aggregate out from under the
                // re-parked frame. Matches `drain_active_die_roll`.
                effects::ResolutionProgress::Waiting => state.waiting_for.clone(),
                effects::ResolutionProgress::Queued => {
                    finish_with_continuation(state, player, events)
                }
                effects::ResolutionProgress::Complete => {
                    effects::roll_die::publish_completed_result_to_parent(state);
                    let wf = finish_with_continuation(state, player, events);
                    state.die_result_this_resolution = prev_die_result;
                    wf
                }
            });
            let exit_die = if result.is_ok() {
                state.die_result_this_resolution
            } else {
                state.die_result_publication = entry_publication;
                prev_die_result
            };
            if let Some(snapshot) = trigger_snapshot {
                crate::game::triggers::restore_trigger_event_context(state, snapshot);
            }
            state.die_result_this_resolution = exit_die;
            let wf = result.map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            ResolutionChoiceOutcome::WaitingFor(wf)
        }
        (
            WaitingFor::ManifestDreadChoice {
                player,
                cards,
                source_id,
            },
            GameAction::SelectCards {
                cards: selected_cards,
            },
        ) => {
            if selected_cards.len() != 1 || !cards.contains(&selected_cards[0]) {
                return Err(EngineError::InvalidAction(
                    "Must select exactly 1 card from the manifest dread choices".to_string(),
                ));
            }

            let manifest_id = selected_cards[0];
            let graveyard_cards: Vec<_> = cards
                .iter()
                .filter(|&&id| id != manifest_id)
                .copied()
                .collect();

            let face_down = crate::types::ability::FaceDownProfile::vanilla_2_2();
            match crate::game::zone_pipeline::move_object(
                state,
                crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    manifest_id,
                    Zone::Battlefield,
                    source_id,
                )
                // CR 608.2c + CR 701.62a: the same producer as `manifest_card`,
                // reached through the two-card choice instead of synchronously.
                .face_down(face_down)
                .publishing_chain_referent(),
                events,
            ) {
                crate::game::zone_pipeline::ZoneMoveResult::Done => {}
                // CR 303.4f / CR 616.1 + CR 701.62a: the chosen card's manifest
                // entry paused (aura host pick or a replacement-ordering prompt).
                // Defer the non-manifested card's graveyard move + reveal-marker
                // cleanup until the manifest finishes entering — otherwise the
                // other card is graved while the chosen card is still in the
                // library (issue #3245).
                crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
                | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    crate::game::zone_pipeline::defer_completion_on_pause(
                        state,
                        crate::types::game_state::BatchCompletion::RevealRestPile {
                            delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                            player,
                            source_id: Some(source_id),
                            rest_cards: graveyard_cards,
                            rest_destination: Zone::Graveyard,
                            rest_remainder: crate::types::ability::DigRestRemainder::Route,
                            rest_order: DigRestOrder::Preserve,
                            rest_split_top_count: None,
                            clear_markers: cards.clone(),
                            publish_tracked_set: None,
                            publish_tracked_set_cause: None,
                            emit_reveal_until_resolved: None,
                            reveal_until_hit_snapshot: None,
                            // The entry paused, so the publish below never
                            // runs — the completion drain publishes instead,
                            // once the entry has completed.
                            manifested_for_continuation: Some(manifest_id),
                            kept_delivery: Default::default(),
                            continuation_targets: Vec::new(),
                            rest_delivery: Default::default(),
                            second_keep: None,
                        },
                    );
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
            }

            // CR 608.2c + CR 701.62a: the manifested creature enters
            // from THIS continuation, so its `ZoneChanged` never reaches the
            // resolver-side harvest — the chain's tracked set was published
            // EMPTY when the head parked. Re-publish it here so a chained
            // consumer ("Manifest dread X times, then put X +1/+1 counters on
            // each of those creatures" — Valgavoth's Onslaught) binds the
            // creature, the same seam as the search-choice publish above.
            effects::publish_battlefield_object_for_pending_continuation(state, manifest_id);

            // CR 614.6 + CR 701.62a class: route the non-manifested cards to the
            // graveyard through the simultaneous-move batch so each card's own
            // `Moved` redirects (Rest in Peace / Leyline of the Void: "would be
            // put into a graveyard from anywhere → exile instead") fire — a raw
            // `move_to_zone` proposed no per-card ZoneChange and silently skipped
            // them. The reveal-marker cleanup is the post-loop work; it must run
            // exactly once after the whole pile lands, so on a mid-pile CR 616.1
            // pause it is deferred onto the parked batch tail and the drain runs
            // it. The common single-redirect path never pauses and runs cleanup
            // inline below.
            let reqs: Vec<_> = graveyard_cards
                .iter()
                .map(|&card_id| {
                    crate::game::zone_pipeline::ZoneMoveRequest::effect(
                        card_id,
                        Zone::Graveyard,
                        card_id,
                    )
                })
                .collect();
            // The reveal-marker cleanup + continuation drain (the post-loop work)
            // is carried as the batch completion so it runs exactly once whether
            // the pile lands synchronously or across a CR 616.1 pause.
            let completion = crate::types::game_state::BatchCompletion::ManifestDreadCleanup {
                player,
                revealed: cards,
            };
            match crate::game::zone_pipeline::move_objects_simultaneously_then(
                state,
                reqs,
                Some(completion),
                events,
            ) {
                crate::game::zone_pipeline::BatchMoveResult::Done => {
                    // `move_objects_simultaneously_then` already ran the
                    // completion (reveal-marker cleanup + `finish_with_continuation`).
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
            }
        }
        (
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::Discover {
                        hit_card,
                        exiled_misses,
                        source_id,
                        discover_value,
                    },
            },
            GameAction::DiscoverChoice { choice },
        ) => {
            let cast = matches!(choice, crate::types::actions::CastChoice::Cast);
            if cast {
                // CR 701.57a + CR 608.2g: cast the hit DURING resolution, gated
                // by "resulting spell's mana value is less than or equal to N".
                // The MV check is re-evaluated at finalization (after X), and on
                // rejection the hit goes to the discovering player's hand
                // (`ToHand`) while the misses go to the library bottom.
                let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
                    crate::types::ability::TargetFilter::Any,
                    source_id,
                    player,
                    Some(crate::types::ability::CastPermissionConstraint::ManaValue {
                        comparator: crate::types::ability::Comparator::LE,
                        value: QuantityExpr::Fixed {
                            value: discover_value as i32,
                        },
                    }),
                );
                let cleanup = crate::types::ability::ResolutionCastCleanup {
                    source_id,
                    offer_id: None,
                    face_policy: face_policy.clone(),
                    exiled_misses,
                    reject_action: crate::types::ability::ResolutionMvRejectAction::ToHand,
                    success_action:
                        crate::types::ability::ResolutionCastSuccessAction::BottomMisses,
                    delayed_trigger_receipts: Vec::new(),
                    // CR 603.2h: Discover's indicated action is the discover — spent on
                    // acceptance (Pantlaza ruling), never by this cast.
                    indicated_action: None,
                };
                let result = match casting::initiate_cast_during_resolution(
                    state,
                    player,
                    hit_card,
                    casting::ResolutionCastRequest {
                        face_policy,
                        cast_transformed: false,
                        cleanup,
                        graveyard_replacement: None,
                        enters_with_modifications: Default::default(),
                        cost: crate::types::ability::ResolutionCastCost::Free,
                    },
                    events,
                )? {
                    casting::ResolutionCastInitiation::WaitingFor(result) => *result,
                    casting::ResolutionCastInitiation::Rejected(cleanup) => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                            state, player, hit_card, *cleanup, events,
                        )?));
                    }
                };
                state.set_waiting_for(result);
                // CR 608.2g + CR 701.57c: casting the discovered card happens
                // DURING this discover's resolution and no player gets priority
                // for it yet, so the discover spell must FINISH resolving now —
                // running any stashed follow-up (Hit the Mother Lode's tapped
                // Treasure creation) before the freshly-cast hit sits on the stack
                // awaiting priority. The to-hand branch reaches the same drain via
                // `finish_with_continuation`; the free-cast branch has no such
                // completion batch, so drain the parked continuation explicitly.
                super::engine::resume_pending_continuation_if_priority(state, events)?;
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                // CR 701.57a: decline — hit goes to the discovering player's
                // hand; the misses go to the library bottom in a random order.
                // The raw hit-to-hand move remains outside tranche L1, but its
                // printed tail waits on the replacement-aware bottom batch.
                crate::game::effects::discover::shuffle_to_bottom(
                    state,
                    &exiled_misses,
                    source_id,
                    Some(
                        crate::types::game_state::BatchCompletion::DiscoverDeclined {
                            player,
                            hit_card,
                            source_id,
                        },
                    ),
                    events,
                );
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            }
        }
        // CR 608.2g + CR 609.4b: Paid during-resolution graveyard cast (Quistis
        // Trepe, Tinybones the Pickpocket with the any-type concession; Ogre
        // Battlecaster, Helmut Zemo, Toshiro Umezawa at normal mana — issue
        // #8775). Accept → cast the card at its real printed cost, plus any
        // `additional_cost` the grant attached (CR 601.2b), through
        // `initiate_cast_during_resolution` with `ResolutionCastCost::FullCost`,
        // which opens a manual mana-payment window and rides the any-type
        // concession onto the grant. Decline → the card stays in the graveyard
        // and resolution continues.
        (
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::GraveyardPaidCast {
                        hit_card,
                        mana_spend_permission,
                        graveyard_replacement,
                        enters_with_modifications,
                        cast_transformed,
                        additional_cost,
                        alternative_cost,
                        cleanup,
                    },
            },
            GameAction::GraveyardPaidCastChoice { choice },
        ) => {
            if matches!(choice, crate::types::actions::CastChoice::Cast) {
                // Validate the exact delayed-tail receipt before the cast path
                // mutates an object or installs a temporary permission.
                validate_resolution_cast_cleanup_authority(player, &cleanup)?;
                validate_resolution_cast_delayed_trigger_receipts(state, &cleanup)?;
                let face_policy = cleanup.face_policy.clone();
                let result = match casting::initiate_cast_during_resolution(
                    state,
                    player,
                    hit_card,
                    casting::ResolutionCastRequest {
                        face_policy,
                        cast_transformed,
                        cleanup,
                        graveyard_replacement,
                        // CR 608.2c + CR 611.2c: the offer's gains-modifications
                        // rider threads into the elected permission, whose
                        // finalize application is its only application point.
                        enters_with_modifications,
                        // CR 118.9: an alternative cost replaces the printed cost.
                        cost: match alternative_cost {
                            Some(cost) => {
                                crate::types::ability::ResolutionCastCost::Alternative { cost }
                            }
                            None => crate::types::ability::ResolutionCastCost::FullCost {
                                mana_spend_permission,
                                additional_cost,
                            },
                        },
                    },
                    events,
                )? {
                    casting::ResolutionCastInitiation::WaitingFor(result) => *result,
                    casting::ResolutionCastInitiation::Rejected(cleanup) => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                            state, player, hit_card, *cleanup, events,
                        )?));
                    }
                };
                ResolutionChoiceOutcome::WaitingFor(result)
            } else {
                ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                    state, player, hit_card, cleanup, events,
                )?)
            }
        }
        // CR 701.20a + CR 608.2c: "You may put that card onto the battlefield" —
        // the controller routes the kept card after RevealUntil found a hit.
        // Accept → `accept_zone`; decline → `decline_zone`. On decline, when the
        // decline zone IS the rest pile, the hit card joins the misses so the
        // random-order placement covers it in one shuffle (CR 701.20a).
        (
            WaitingFor::RevealUntilKeptChoice {
                player,
                hit_card,
                source_id,
                accept_zone,
                decline_zone,
                enter_tapped,
                enters_attacking,
                revealed_misses,
                rest_destination,
                rest_order,
            },
            GameAction::DecideOptionalEffect { accept },
        ) => {
            let mut misses = revealed_misses;
            if accept {
                if accept_zone == Zone::Battlefield {
                    // CR 614.1c + CR 306.5b / CR 310.4b: route the battlefield
                    // entry through the zone-change pipeline so the delivery tail
                    // seeds intrinsic enters-with counters (a kept planeswalker /
                    // battle must enter with its loyalty / defense or it dies to
                    // CR 704.5i) and applies the CR 614.1 tap-state. Mirrors the
                    // synchronous `reveal_until::resolve` battlefield path. The
                    // previous manual `obj.tapped = true` is dropped (the tail does
                    // it from the seeded `EntryMods`).
                    let mut req = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                        hit_card,
                        Zone::Battlefield,
                        source_id,
                    );
                    req.mods.enter_tapped = enter_tapped;
                    req.mods.enters_attacking = enters_attacking;
                    let move_owner = crate::game::zone_pipeline::PausedMoveOwner::single(state);
                    match crate::game::zone_pipeline::move_object(state, req, events) {
                        crate::game::zone_pipeline::ZoneMoveResult::Done => {}
                        // CR 303.4f / CR 616.1: the accepted card's battlefield
                        // entry paused on an as-enters choice. The pause is parked
                        // centrally; defer the rest-pile move + reveal-marker
                        // cleanup onto the batch tail so the drain runs it once the
                        // entry resolves — otherwise the misses strand (the
                        // early-`return` bug). `EffectResolved` was already emitted
                        // before this prompt, so the completion does not re-emit it.
                        // CR 706.6 + CR 614.12a: a tied as-enters roll's ignore
                        // choice is owned by the card's own frame, so the record
                        // waits beneath the card's frames.
                        crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
                        | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                            let mut clear_markers = misses.clone();
                            clear_markers.push(hit_card);
                            crate::game::zone_pipeline::defer_completion_on_paused_move(
                                state,
                                move_owner,
                                crate::types::game_state::BatchCompletion::RevealRestPile {
                                    delivery_stage:
                                        crate::types::game_state::DigDeliveryStage::Rest,
                                    player,
                                    source_id: Some(source_id),
                                    rest_cards: misses,
                                    rest_destination,
                                    rest_order,
                                    rest_split_top_count: None,
                                    clear_markers,
                                    publish_tracked_set: None,
                                    publish_tracked_set_cause: None,
                                    emit_reveal_until_resolved: None,
                                    reveal_until_hit_snapshot: None,
                                    manifested_for_continuation: None,
                                    kept_delivery: Default::default(),
                                    continuation_targets: Vec::new(),
                                    rest_delivery: Default::default(),
                                    rest_remainder: crate::types::ability::DigRestRemainder::Route,
                                    second_keep: None,
                                },
                            );
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                } else {
                    // CR 614.6: a kept card accepted to a non-battlefield zone
                    // (graveyard — Mind Funeral-style "put it into your graveyard"
                    // kept cards, 4 cards — or exile) routes through the pipeline
                    // so a `Moved` graveyard→exile redirect fires. On a CR 616.1
                    // pause, defer the rest-pile move + marker clear onto a
                    // `RevealRestPile` completion (EffectResolved already emitted
                    // before this prompt) and surface the parked prompt.
                    if let Some(outcome) = route_kept_card_or_defer(
                        state,
                        RouteKeptCardContext {
                            hit_card,
                            destination: accept_zone,
                            source_id,
                            misses: &misses,
                            rest_destination,
                            rest_order,
                        },
                        events,
                    ) {
                        return Ok(outcome);
                    }
                }
            } else if decline_zone == rest_destination {
                misses.push(hit_card);
            } else {
                // CR 614.6: same redirect-consult for a declined kept card sent to
                // a non-rest graveyard/exile destination.
                if let Some(outcome) = route_kept_card_or_defer(
                    state,
                    RouteKeptCardContext {
                        hit_card,
                        destination: decline_zone,
                        source_id,
                        misses: &misses,
                        rest_destination,
                        rest_order,
                    },
                    events,
                ) {
                    return Ok(outcome);
                }
            }
            // CR 701.20a + CR 608.2d: If the rest cards are being placed on the bottom
            // of the library in any order (PlayerChoice) and there are 2 or more cards,
            // pause for the controller to announce their permutation.
            let mut clear_markers = misses.clone();
            clear_markers.push(hit_card);
            if rest_destination == Zone::Library
                && rest_order == DigRestOrder::PlayerChoice
                && misses.len() >= 2
            {
                state.set_waiting_for(WaitingFor::RevealUntilBottomOrder {
                    player,
                    source_id,
                    cards: misses,
                    clear_markers,
                    emit_reveal_until_resolved: None,
                    reveal_until_hit_snapshot: None,
                });
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 701.20a + CR 614.6: move the rest pile (RIP redirects fire) and
            // run the marker clear + continuation drain as the completion. On a
            // synchronous landing the completion runs inline; on a CR 616.1 pause
            // it defers and the drain runs it once the pile lands. `clear_markers`
            // is the misses plus the kept card (already placed above).
            match effects::reveal_until::move_rest_then(
                state,
                &misses,
                rest_destination,
                rest_order,
                Some(crate::types::game_state::BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id: Some(source_id),
                    rest_cards: Vec::new(),
                    rest_destination,
                    rest_order,
                    rest_split_top_count: None,
                    clear_markers,
                    publish_tracked_set: None,
                    publish_tracked_set_cause: None,
                    emit_reveal_until_resolved: None,
                    reveal_until_hit_snapshot: None,
                    manifested_for_continuation: None,
                    kept_delivery: Default::default(),
                    continuation_targets: Vec::new(),
                    rest_delivery: Default::default(),
                    rest_remainder: crate::types::ability::DigRestRemainder::Route,
                    second_keep: None,
                }),
                events,
            ) {
                crate::game::zone_pipeline::BatchMoveResult::Done => {
                    // The completion ran inline (`finish_with_continuation`), so
                    // `state.waiting_for` is the post-drain priority/continuation
                    // state.
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
            }
        }
        // CR 107.1c + CR 608.2c: "you may repeat this process any number of
        // times" — after one iteration resolved, the controller decides
        // whether to run the process again.
        (
            WaitingFor::RepeatDecision { player, ability },
            GameAction::DecideOptionalEffect { accept },
        ) => {
            if accept {
                // CR 608.2c + CR 107.1c (issue #1032): reset to `Priority`
                // BEFORE re-entering the chain, mirroring the `decline`
                // branch's `finish_with_continuation` reset below and
                // `handle_optional_effect_choice`'s `set_active_priority`
                // reset (engine_payment_choices.rs). Without this,
                // `state.waiting_for` is still the just-answered
                // `RepeatDecision`, which `waits_for_resolution_choice`
                // (effects/mod.rs) matches — the ChangeZone/LoseLife
                // sub-chain following this iteration's RevealTop is then
                // wrongly deferred into `pending_continuation` (accumulating
                // there via `append_to_sub_chain`) instead of resolving
                // immediately, and only drains in one batch when the
                // controller eventually declines.
                set_priority(state, player);
                // Re-resolve one more process pass. `ability` retains
                // `repeat_until: Some(ControllerChoice)`, so this hits the
                // `repeat_until` dispatch, runs `resolve_chain_body` once, and
                // re-sets `WaitingFor::RepeatDecision` (or, on an inner choice,
                // pauses and parks its repeat-until frame). depth = 1: each
                // accept is a fresh top-level `apply()`, so depth never
                // accumulates across prompts and the `depth > 20` guard never
                // applies — CR 107.1c permits looping a whole library.
                let progress = effects::resolve_ability_chain_step(state, &ability, events, 1)
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                match progress {
                    effects::ResolutionProgress::Waiting => {}
                    effects::ResolutionProgress::Complete | effects::ResolutionProgress::Queued => {
                        super::engine::resume_pending_continuation_if_priority(state, events)
                            .expect("a ready repeat decision must resume its continuation");
                    }
                }
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                // CR 107.1c: declining ends the loop; drain any trailing chain.
                ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
            }
        }
        (
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::Cascade {
                        hit_card,
                        exiled_misses,
                        source_mv,
                        source_id,
                    },
            },
            GameAction::CascadeChoice { choice },
        ) => {
            let cast = matches!(choice, crate::types::actions::CastChoice::Cast);
            if cast {
                // CR 702.85a + CR 608.2g: cast the hit DURING resolution, gated
                // by "resulting spell's mana value is less than this spell's
                // mana value". The MV check is re-evaluated at finalization
                // (after X), and on rejection the hit joins the misses on the
                // library bottom (`BottomWithMisses`).
                let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
                    crate::types::ability::TargetFilter::Any,
                    source_id,
                    player,
                    Some(crate::types::ability::CastPermissionConstraint::ManaValue {
                        comparator: crate::types::ability::Comparator::LT,
                        value: QuantityExpr::Fixed {
                            value: source_mv as i32,
                        },
                    }),
                );
                let cleanup = crate::types::ability::ResolutionCastCleanup {
                    source_id,
                    offer_id: None,
                    face_policy: face_policy.clone(),
                    exiled_misses,
                    reject_action:
                        crate::types::ability::ResolutionMvRejectAction::BottomWithMisses,
                    success_action:
                        crate::types::ability::ResolutionCastSuccessAction::BottomMisses,
                    delayed_trigger_receipts: Vec::new(),
                    // CR 603.2h + CR 702.85a: a cascade cast is part of the cascade, never
                    // a CR 603.2h indicated action of its own.
                    indicated_action: None,
                };
                let result = match casting::initiate_cast_during_resolution(
                    state,
                    player,
                    hit_card,
                    casting::ResolutionCastRequest {
                        face_policy,
                        cast_transformed: false,
                        cleanup,
                        graveyard_replacement: None,
                        enters_with_modifications: Default::default(),
                        cost: crate::types::ability::ResolutionCastCost::Free,
                    },
                    events,
                )? {
                    casting::ResolutionCastInitiation::WaitingFor(result) => *result,
                    casting::ResolutionCastInitiation::Rejected(cleanup) => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                            state, player, hit_card, *cleanup, events,
                        )?));
                    }
                };
                ResolutionChoiceOutcome::WaitingFor(result)
            } else {
                // CR 702.85a: Caster declines — hit and misses all go to the
                // bottom of the library in a random order together.
                let mut all_to_bottom = exiled_misses;
                all_to_bottom.push(hit_card);
                match crate::game::effects::cascade::shuffle_to_bottom(
                    state,
                    &all_to_bottom,
                    source_id,
                    None,
                    events,
                ) {
                    crate::game::zone_pipeline::BatchMoveResult::Done => {
                        ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(
                            state, player, events,
                        ))
                    }
                    crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                        ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                    }
                }
            }
        }
        (
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::Ripple {
                        hit_card,
                        remaining_hits,
                        revealed_misses,
                        source_id,
                    },
            },
            GameAction::RippleChoice { choice },
        ) => {
            let cast = matches!(choice, crate::types::actions::CastChoice::Cast);
            if cast {
                // CR 702.60a + CR 608.2g: cast the same-named revealed card for
                // free during resolution. No mana-value gate (unlike Cascade); on
                // decline/rollback the hit joins the rest on the library bottom.
                let face_policy = crate::types::ability::ResolutionCastFacePolicy::new(
                    crate::types::ability::TargetFilter::Any,
                    source_id,
                    player,
                    None,
                );
                let cleanup = crate::types::ability::ResolutionCastCleanup {
                    source_id,
                    offer_id: None,
                    face_policy: face_policy.clone(),
                    exiled_misses: revealed_misses,
                    reject_action:
                        crate::types::ability::ResolutionMvRejectAction::BottomWithMisses,
                    success_action:
                        crate::types::ability::ResolutionCastSuccessAction::RippleOfferRemaining {
                            remaining_hits,
                        },
                    delayed_trigger_receipts: Vec::new(),
                    // CR 603.2h + CR 702.60a: a ripple cast is part of the ripple, never a
                    // CR 603.2h indicated action of its own.
                    indicated_action: None,
                };
                let result = match casting::initiate_cast_during_resolution(
                    state,
                    player,
                    hit_card,
                    casting::ResolutionCastRequest {
                        face_policy,
                        cast_transformed: false,
                        cleanup,
                        graveyard_replacement: None,
                        enters_with_modifications: Default::default(),
                        cost: crate::types::ability::ResolutionCastCost::Free,
                    },
                    events,
                )? {
                    casting::ResolutionCastInitiation::WaitingFor(result) => *result,
                    casting::ResolutionCastInitiation::Rejected(cleanup) => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                            state, player, hit_card, *cleanup, events,
                        )?));
                    }
                };
                ResolutionChoiceOutcome::WaitingFor(result)
            } else {
                // CR 702.60a: the free cast is declined — the hit and every
                // still-offered card join the misses and all go on the bottom
                // "in any order". Nothing was cast, so `final_cast` is `None`.
                let mut all_uncast = revealed_misses;
                all_uncast.extend(remaining_hits);
                all_uncast.push(hit_card);
                effects::ripple::open_bottom_order_or_place(
                    state, source_id, player, all_uncast, None, events,
                );
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            }
        }
        // CR 702.60a: "you **may** reveal the top N cards of your library." On
        // `Decline` nothing is revealed — the library is untouched and no
        // reveal is published. On `Cast` the reveal is published and the
        // same-named free-cast offers begin.
        (
            WaitingFor::RippleRevealChoice {
                player,
                source_id,
                count,
            },
            GameAction::RippleChoice { choice },
        ) => {
            if matches!(choice, crate::types::actions::CastChoice::Cast) {
                effects::ripple::perform_reveal_and_offer(state, source_id, player, count, events);
            } else {
                // CR 702.60a: declined. An empty terminal batch still fires
                // `RippleTerminalComplete`, which un-pauses the resolving Ripple
                // trigger (nothing was revealed, so there is nothing to bottom).
                effects::ripple::place_on_library_bottom(
                    state,
                    source_id,
                    player,
                    &[],
                    None,
                    events,
                );
            }
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 702.60a + CR 608.2d: the controller announces the bottom-placement
        // order for the uncast revealed cards. `order` must be a permutation of
        // the offered pile.
        (
            WaitingFor::RippleBottomOrder {
                player,
                source_id,
                cards,
                final_cast,
            },
            GameAction::SelectCards { cards: order },
        ) => {
            if order.len() != cards.len()
                || order.iter().collect::<std::collections::HashSet<_>>().len() != order.len()
                || !order.iter().all(|id| cards.contains(id))
            {
                return Err(EngineError::InvalidAction(
                    "Ripple bottom order must be a permutation of the revealed cards".to_string(),
                ));
            }
            effects::ripple::place_on_library_bottom(
                state, source_id, player, &order, final_cast, events,
            );
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 701.20a + CR 608.2d: the controller announces the bottom-placement
        // order for cards put on the bottom of the library in any order.
        // `order` must be a permutation of the offered pile.
        (
            WaitingFor::RevealUntilBottomOrder {
                player,
                source_id,
                cards,
                clear_markers,
                emit_reveal_until_resolved,
                reveal_until_hit_snapshot,
            },
            GameAction::SelectCards { cards: order },
        ) => {
            let _ = player;
            if order.len() != cards.len()
                || order.iter().collect::<std::collections::HashSet<_>>().len() != order.len()
                || !order.iter().all(|id| cards.contains(id))
            {
                return Err(EngineError::InvalidAction(
                    "RevealUntil bottom order must be a permutation of the revealed cards"
                        .to_string(),
                ));
            }
            let completion = BatchCompletion::RevealRestPile {
                delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                player,
                source_id: Some(source_id),
                rest_cards: Vec::new(),
                rest_destination: Zone::Library,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_order: DigRestOrder::Preserve,
                rest_split_top_count: None,
                clear_markers,
                publish_tracked_set: None,
                publish_tracked_set_cause: None,
                emit_reveal_until_resolved,
                reveal_until_hit_snapshot,
                manifested_for_continuation: None,
                kept_delivery: Default::default(),
                continuation_targets: Vec::new(),
                rest_delivery: Default::default(),
                second_keep: None,
            };
            effects::reveal_until::move_rest_then(
                state,
                &order,
                Zone::Library,
                DigRestOrder::Preserve,
                Some(completion),
                events,
            );
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 401.4: the owner submits a permutation of the bottom pile.
        (
            WaitingFor::DigBottomOrder { player, cards, .. },
            GameAction::SelectCards { cards: order },
        ) => {
            if order.len() != cards.len()
                || order.iter().collect::<std::collections::HashSet<_>>().len() != order.len()
                || !order.iter().all(|id| cards.contains(id))
            {
                return Err(EngineError::InvalidAction(
                    "Dig bottom order must be a permutation of the looked-at cards".to_string(),
                ));
            }
            // CR 401.4: the pile goes back into its own library, whoever looked at it.
            let owner = order.first().and_then(|id| state.objects.get(id));
            if let Some(owner) = owner.map(|card| card.owner) {
                zones::place_ordered_library_bottom(state, owner, &order);
            }
            state.private_look_ids.clear();
            state.private_look_player = None;
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        // CR 608.2g + CR 601.2 + CR 202.3: Invoke Calamity's free-cast window —
        // the controller either picks one candidate to cast for free or declines
        // (`selection: None`) to finish the window. A chosen candidate is cast
        // during resolution via `initiate_cast_during_resolution`; after it
        // resolves, `ResolutionCastSuccessAction::FreeCastOfferRemaining` reduces
        // the budget and re-opens the window. Declining drains the continuation
        // (the "Exile ~" sub-ability).
        (
            WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        remaining_mv_budget,
                        face_policy,
                        zones,
                        graveyard_replacement,
                        enters_with_modifications,
                        member_pool,
                    },
            },
            GameAction::FreeCastWindowChoice { selection },
        ) => {
            let Some(chosen) = selection else {
                // CR 601.2: "Up to N" — the controller may stop early. Finish the
                // window and run the continuation (Exile ~).
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    finish_with_continuation(state, player, events),
                ));
            };
            // CR 608.2c: Validate the choice against the offered candidate set.
            if !candidates.contains(&chosen) {
                return Err(EngineError::InvalidAction(
                    "Selected card is not an eligible free-cast candidate".to_string(),
                ));
            }
            // CR 608.2g: Cast the chosen spell during this resolution. The
            // success action re-opens the window with the count decremented and
            // the budget reduced by the spell's resulting mana value; there are
            // no dig misses. The election judges the per-spell limit and the
            // remaining total again (CR 202.3): a listed card that no longer
            // fits either is rejected below, stays where it is, and the window
            // opens again without it.
            let window = FreeCastWindowResume {
                controller: player,
                remaining_casts,
                remaining_mv_budget,
                face_policy,
                zones,
                graveyard_replacement,
                enters_with_modifications,
                member_pool,
            };
            // CR 701.18b + CR 305.1: under a Play policy a land card that has no
            // face to elect is played as a land as this ability resolves
            // (CR 305.2a; refused under CR 305.2b / CR 305.3), never cast; the
            // window then re-opens. A modal card (spell//land or land//land,
            // CR 712.9) goes through the face election below.
            if window.face_policy.play_mode.is_play()
                && state.objects.get(&chosen).is_some_and(|object| {
                    object
                        .card_types
                        .core_types
                        .contains(&crate::types::card_type::CoreType::Land)
                        && !super::engine::modal_land_face_election_available(object)
                })
            {
                let commit =
                    super::engine::play_land_during_resolution(state, player, chosen, events);
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    resume_free_cast_window_after_land_play(state, window, commit, events),
                ));
            }
            let request = window.resolution_request();
            // CR 701.18b + CR 712.9: a Play policy may elect a modal card's
            // land face, which `initiate_cast_during_resolution` refuses as a
            // mis-built Cast request; route Play windows through the shared
            // election so a land face is played as a land.
            let initiation = if window.face_policy.play_mode.is_play() {
                match casting::initiate_resolution_election(state, player, chosen, request, events)?
                {
                    casting::ResolutionElectionInitiation::Cast(initiation) => initiation,
                    casting::ResolutionElectionInitiation::PlayLandFace { cleanup, face } => {
                        let commit = play_resolution_land_face(
                            state, player, chosen, *cleanup, face, events,
                        )?;
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            resume_free_cast_window_after_land_play(state, window, commit, events),
                        ));
                    }
                }
            } else {
                casting::initiate_cast_during_resolution(state, player, chosen, request, events)?
            };
            let result = match initiation {
                casting::ResolutionCastInitiation::WaitingFor(result) => *result,
                casting::ResolutionCastInitiation::Rejected(cleanup) => {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(abort_resolution_cast(
                        state, player, chosen, *cleanup, events,
                    )?));
                }
            };
            // CR 608.2g: when the final free cast is announced, finish the
            // parent spell (including Invoke's self-exile) before priority.
            if matches!(result, WaitingFor::Priority { .. }) {
                ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
            } else {
                ResolutionChoiceOutcome::WaitingFor(result)
            }
        }
        (WaitingFor::LearnChoice { player, hand_cards }, GameAction::LearnDecision { choice }) => {
            match choice {
                LearnOption::Rummage { card_id } => {
                    if !hand_cards.contains(&card_id) {
                        return Err(EngineError::InvalidAction(
                            "Selected card not in hand".to_string(),
                        ));
                    }
                    if let effects::discard::DiscardOutcome::NeedsReplacementChoice(choice_player) =
                        effects::discard::discard_caused_by_effect_with_source(
                            state, card_id, player, None, events,
                        )
                    {
                        let draw = ResolvedAbility::new(
                            crate::types::ability::Effect::Draw {
                                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                                target: crate::types::ability::TargetFilter::Controller,
                            },
                            vec![],
                            ObjectId(0),
                            player,
                        );
                        debug_assert!(
                            state.active_ability_continuation().is_none(),
                            "Learn rummage overwriting active ability continuation"
                        );
                        state.park_ability_continuation(PendingContinuation::new(
                            Box::new(draw),
                            state,
                        ));
                        events.push(GameEvent::EffectResolved {
                            kind: EffectKind::Learn,
                            source_id: ObjectId(0),
                            subject: None,
                        });
                        state.set_waiting_for(super::replacement::replacement_choice_waiting_for(
                            choice_player,
                            state,
                        ));
                        return Ok(action_result_outcome(events, state.waiting_for.clone()));
                    }
                    let draw_ability = ResolvedAbility::new(
                        crate::types::ability::Effect::Draw {
                            count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                            target: crate::types::ability::TargetFilter::Controller,
                        },
                        vec![],
                        ObjectId(0),
                        player,
                    );
                    let _ = effects::resolve_ability_chain(state, &draw_ability, events, 0);
                }
                LearnOption::Skip => {
                    // CR 701.48a: "if you didn't discard a card" — offer the
                    // Lesson search from outside the game.
                    let lesson_search = effects::learn::lesson_search_ability(ObjectId(0), player);
                    let _ = effects::resolve_ability_chain(state, &lesson_search, events, 0);
                    if matches!(state.waiting_for, WaitingFor::OutsideGameChoice { .. }) {
                        events.push(GameEvent::EffectResolved {
                            kind: EffectKind::Learn,
                            source_id: ObjectId(0),
                            subject: None,
                        });
                        return Ok(action_result_outcome(events, state.waiting_for.clone()));
                    }
                }
            }

            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Learn,
                source_id: ObjectId(0),
                subject: None,
            });
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::TopOrBottomChoice {
                player,
                object_id,
                top_position,
            },
            GameAction::ChooseTopOrBottom { top },
        ) => {
            // CR 614.1 + CR 616.1: The chosen object's Library delivery is
            // an effect-owned zone event, so a `Moved` replacement must settle
            // before its chained resolution tail drains. This legacy waiter does
            // not retain the original ability source; preserve its prior
            // self-anchored attribution for the pipeline request.
            // CR 401.7 + CR 608.2d: the "top" branch is the effect's `top_position`
            // (`Top`, or `NthFromTop` for "second from the top or on the bottom").
            let position = if top {
                top_position
            } else {
                LibraryPosition::Bottom
            };
            let request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                object_id,
                Zone::Library,
                object_id,
            )
            .at_library_position(position);
            crate::game::zone_pipeline::move_objects_simultaneously_then(
                state,
                vec![request],
                Some(crate::types::game_state::BatchCompletion::TopOrBottomComplete { player }),
                events,
            );
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 107.1c + CR 107.14: Commit the chosen amount for a "pay any amount
        // of X" prompt. Deducts the resource, emits the matching resource event,
        // and stamps `last_effect_count` so the next chain step's
        // `QuantityRef::EventContextAmount` resolves to the paid amount.
        (
            WaitingFor::PayAmountChoice {
                player,
                resource,
                min,
                max,
                accumulated,
                source_id,
                pending_mana_ability,
            },
            GameAction::SubmitPayAmount { amount },
        ) => {
            if amount < min || amount > max {
                return Err(EngineError::InvalidAction(format!(
                    "Submitted pay amount {} outside legal range [{}, {}]",
                    amount, min, max
                )));
            }
            // CR 107.3d + CR 400.7: the answer commits the special action,
            // not an effect payment. Recheck the permanent and pay exactly once.
            if let PayableResource::Mana {
                turn_face_up: Some(source),
                ..
            } = &resource
            {
                if source.object_id != source_id || !source.is_current(state) {
                    return Err(EngineError::InvalidAction(
                        "The face-down permanent has changed".to_string(),
                    ));
                }
                let waiting_for =
                    super::morph::handle_turn_face_up(state, player, source_id, amount, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            if let Some(pending_mana_ability) = pending_mana_ability {
                // CR 107.1c / CR 107.3a: bind the announced amount to the
                // correct mana-ability cost axis — a removed-counter count
                // (CR 122.1) or an announced X for `Pay X speed` (CR 702.179f)
                // or an `{X}` mana leg.
                let waiting_for = mana_abilities::handle_mana_ability_pay_amount(
                    state,
                    &pending_mana_ability,
                    &resource,
                    amount,
                    events,
                )?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            // CR 614.12a: a pre-entry as-enters life payment answers the parked
            // battlefield entry, not a resolving ability — no `last_effect_count`
            // stamp, no continuation. Mirrors the `PendingEntry` branch of the
            // `NamedChoice` arm; range validation is inherited from the shared
            // guard above, so an over-cap submission fails closed there.
            if super::replacement::pending_entry_payment_is_live(state) {
                let waiting_for =
                    super::engine_replacement::handle_entry_payment(state, amount, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            match resource {
                PayableResource::Energy => {
                    // CR 107.14: Remove N energy counters from the player. The bound is the
                    // SHARED representable-payment maximum the prompt mint publishes, so a
                    // restored or stale prompt can never submit an amount its checked
                    // settlement would refuse (the same edit also advances the per-turn
                    // paid-or-lost tally and casts the delta to `i32`).
                    if let Some(candidate) = state
                        .players
                        .iter()
                        .find(|candidate| candidate.id == player)
                    {
                        if candidate.energy < amount {
                            return Err(EngineError::InvalidAction(format!(
                                "Player {:?} has {} energy, cannot pay {}",
                                player, candidate.energy, amount
                            )));
                        }
                        // Beyond the reserve, the shared maximum accounts for the per-turn
                        // tally and the `i32` delta; an amount past it is the same
                        // engine-capacity refusal the checked edit reports, not an
                        // out-of-range choice (the prompt already publishes this bound).
                        if amount
                            > crate::game::effects::life::max_representable_energy_spend(candidate)
                        {
                            return Err(EngineError::LifeChangeUnrepresentable { player });
                        }
                        if amount > 0 {
                            crate::game::effects::life::apply_final_player_resource_edit(
                                state,
                                player,
                                crate::types::resolved_commands::ResolvedPlayerEdit::Energy {
                                    delta: -(amount as i32),
                                },
                            )?;
                        }
                        events.push(GameEvent::EnergyChanged {
                            player,
                            delta: -(amount as i32),
                        });
                    }
                }
                PayableResource::Mana {
                    base_cost,
                    composition,
                    ..
                } => {
                    let cost = match composition {
                        // CR 107.3f + CR 118.1 + CR 118.12: concretize the chosen
                        // X into the ORIGINAL cost — any colored/generic pips
                        // alongside the X shard (e.g. Elenda and Azor's
                        // `{X}{W}{U}{B}`) survive concretization and are paid
                        // here too. Paying a synthetic all-generic `{N}` cost
                        // instead would silently drop the colored requirements
                        // (#6410).
                        ManaAmountComposition::ConcretizeX => {
                            let mut cost = base_cost.clone();
                            cost.concretize_x(amount);
                            cost
                        }
                        // CR 107.1c + CR 118.1: "pay any amount of {R}" — the
                        // one-unit base cost repeated `amount` times (Leyline
                        // Tyrant). `concretize_x` would be a no-op here (the
                        // unit carries no X shard) and pay the unit once.
                        ManaAmountComposition::PerUnit => base_cost.scaled(amount),
                    };
                    // CR 605.3b + CR 616.1: `pay_unless_cost` below has no resume
                    // root, so a mana source that would pause for a replacement
                    // choice cannot fund this payment.
                    if !casting::can_pay_effect_mana_cost_after_auto_tap(
                        state,
                        player,
                        source_id,
                        &cost,
                        casting::PausedManaPayment::Unresumable,
                    ) {
                        return Err(EngineError::InvalidAction(format!(
                            "Player {:?} cannot pay {}",
                            player,
                            cost.mana_value()
                        )));
                    }
                    let _ = casting::pay_unless_cost(state, player, &cost, events);
                }
                PayableResource::Counters => {
                    return Err(EngineError::InvalidAction(
                        "Counter amount choices require a pending mana ability".to_string(),
                    ));
                }
                PayableResource::Speed | PayableResource::TapCountX => {
                    // CR 702.179e: `Pay X speed` only ever arises as a mana-ability
                    // activation cost, which carries a `pending_mana_ability` and
                    // is handled above. Reaching the standalone branch is a bug.
                    return Err(EngineError::InvalidAction(
                        "Speed amount choices require a pending mana ability".to_string(),
                    ));
                }
                PayableResource::Life => {
                    // CR 119.4: pay N life via the life-loss-as-cost authority
                    // (replacement pipeline + CantLoseLife) — NOT inline life
                    // subtraction.
                    let resume_at_resolution_depth = state.resolution_stack.len();
                    match crate::game::life_costs::pay_life_as_cost(state, player, amount, events) {
                        crate::game::life_costs::PayLifeCostResult::Paid { .. } => {}
                        crate::game::life_costs::PayLifeCostResult::PaidWithDeferredSubstitution {
                            ..
                        }
                        | crate::game::life_costs::PayLifeCostResult::DeferredReplacementChoice {
                            ..
                        } => {
                            state.pending_deferred_life_cost_resume = Some(
                                crate::types::game_state::DeferredLifeCostResume::PayAmount {
                                    player,
                                    total: accumulated.saturating_add(amount),
                                    resume_at_resolution_depth,
                                    // Resolution-time prompt: no parked entry.
                                    pending_entry: None,
                                },
                            );
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                        crate::game::life_costs::PayLifeCostResult::InsufficientLife
                        | crate::game::life_costs::PayLifeCostResult::Prohibited => {
                            return Err(EngineError::InvalidAction(format!(
                                "Player {player:?} cannot pay {amount} life"
                            )))
                        }
                    }
                }
            }
            // CR 603.7c: Bind the paid amount for downstream chain steps that
            // read `QuantityRef::EventContextAmount` (e.g. "deals that much
            // damage"). `last_effect_count` is the documented fallback slot.
            let total = accumulated.saturating_add(amount);
            let waiting_for = finish_pay_amount_choice(state, player, total, events);
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        (
            WaitingFor::PopulateChoice {
                player,
                valid_tokens,
                source_id,
            },
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(token_id)),
            },
        ) => {
            if !valid_tokens.contains(&token_id) {
                return Err(EngineError::ActionNotAllowed(
                    "Selected token not in valid populate choices".into(),
                ));
            }
            let dummy_ability = ResolvedAbility::new(
                crate::types::ability::Effect::Populate,
                vec![],
                source_id,
                player,
            );
            let _ = effects::populate::create_token_copy(state, token_id, &dummy_ability, events);
            // CR 701.36a + CR 614.1a: creating the copy runs the token creation
            // replacement pipeline, which may pause on a replacement choice
            // (e.g. Jinnie Fay) — that prompt must survive. When no choice
            // pauses it, the copy finished inline and the spell still owes its
            // remaining instructions and CR 608.2n put-to-graveyard
            // (CR 608.2c): the non-liminal path leaves `PopulateChoice` in
            // place while the liminal path writes `Priority` itself. Finish on
            // either, but only with no CopyToken owner still parked — the
            // liminal terminal sets `Priority` before draining one.
            let finished_inline = matches!(
                state.waiting_for,
                WaitingFor::PopulateChoice { .. } | WaitingFor::Priority { .. }
            ) && state.active_copy_token().is_none();
            let waiting_for = if finished_inline {
                finish_with_continuation(state, player, events)
            } else {
                state.waiting_for.clone()
            };
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        (
            WaitingFor::BeholdChoice { player, choices },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 701.4a + CR 608.2d: behold selects exactly ONE object from the
            // mixed-zone candidate set (battlefield-you-control ∪ hand).
            if chosen.len() != 1 {
                return Err(EngineError::InvalidAction(format!(
                    "Behold requires exactly one object, got {}",
                    chosen.len()
                )));
            }
            let chosen_id = chosen[0];
            if !choices.contains(&chosen_id) {
                return Err(EngineError::InvalidAction(
                    "Selected object is not a beholdable candidate".to_string(),
                ));
            }
            // CR 701.4a: reveal the beheld card only if it is a hand card (a
            // controlled battlefield permanent is already public). The non-chosen
            // candidates are never revealed — they stay hidden.
            effects::behold::reveal_if_from_hand(state, player, chosen_id, events);
            // CR 614.12a: a Behold choice can pay a parked as-enters MayCost;
            // resume that replacement instead of the ordinary effect continuation.
            if state
                .pending_replacement
                .as_ref()
                .is_some_and(|pending| pending.may_cost_paid)
            {
                let waiting_for =
                    super::engine_replacement::handle_replacement_choice(state, 0, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            // CR 608.2c: the behold was performed → the "if you do, [rider]" gate
            // fires. On the optional Sarkhan path this re-affirms the accept-time
            // clobber (`resolve_optional_effect_decision`); for a mandatory
            // behold-class card it is the sole hook that fires the rider.
            if let Some(frame) = state.active_ability_continuation_frame_mut() {
                frame.pending.record_effect_completion(true);
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::MemberOrderChoice {
                player, choices, ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 608.2f + CR 405.3: the chosen member supplies the loop's next
            // iteration — the next copy for a spell-copy batch, or the next
            // per-member instruction.
            let [member] = chosen.as_slice() else {
                return Err(EngineError::InvalidAction(format!(
                    "Choose exactly one member to process next, got {}",
                    chosen.len()
                )));
            };
            if !choices.contains(member) || !effects::order_next_member(state, *member) {
                return Err(EngineError::InvalidAction(
                    "That member has no iteration left to run".to_string(),
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::EmpowerJaceChoice {
                player,
                source_id,
                choices,
                count,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 701.71a + CR 608.2d: choose exactly ONE Jace planeswalker token
            // you control from the offered candidates.
            if chosen.len() != 1 {
                return Err(EngineError::InvalidAction(format!(
                    "Empower Jace requires exactly one Jace token, got {}",
                    chosen.len()
                )));
            }
            // CR 704.4: no state-based action check occurs mid-resolution, so
            // the stored candidates are still the legal set.
            if !choices.contains(&chosen[0]) {
                return Err(EngineError::InvalidAction(
                    "Selected object is not a Jace token you control".to_string(),
                ));
            }
            // CR 614.1 + CR 616.1: a counter-replacement choice (an optional
            // replacement's accept/decline, or an ordering choice among several)
            // can interrupt placement; leave it open and let the counter drain
            // finish the instruction.
            if !effects::empower_jace::place_loyalty_counters(
                state, player, source_id, chosen[0], count, events,
            ) {
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::ClashChooseOpponent {
                player,
                candidates,
                ability,
            },
            GameAction::ChooseClashOpponent { opponent },
        ) => {
            // CR 701.30b: The chosen opponent must be one of the offered
            // candidates (a non-eliminated opponent of the clashing player).
            if !candidates.contains(&opponent) {
                return Err(EngineError::InvalidAction(format!(
                    "Chosen clash opponent {opponent:?} is not a legal opponent"
                )));
            }
            set_priority(state, player);
            let clash = effects::clash::perform_clash(state, &ability, opponent, events)
                .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
            match effects::finish_clash_resolution(state, &ability, clash).progress {
                effects::ResolutionProgress::Waiting => {}
                effects::ResolutionProgress::Complete | effects::ResolutionProgress::Queued => {
                    super::engine::resume_pending_continuation_if_priority(state, events)
                        .expect("a settled clash choice must resume its continuation");
                }
            }
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::ChooseFromZoneOpponentChooser {
                player,
                candidates,
                ability,
                purpose,
                outside_game_subset,
                suspended_vote,
                suspended_auction,
                ..
            },
            GameAction::ChooseZoneOpponentChooser { opponent },
        ) => {
            // CR 608.2d: The picked player must be one of the offered
            // candidates.
            if !candidates.contains(&opponent) {
                return Err(EngineError::InvalidAction(format!(
                    "Chosen zone-choice player {opponent:?} is not a legal candidate"
                )));
            }
            match purpose {
                ZoneOpponentChooserPurpose::PerPlayerChoiceOrder => {
                    // CR 101.4c: the chooser picked whose selection to make next.
                    // Candidates may include the chooser themself (each player).
                    effects::choose_from_zone::answer_per_player_order(
                        state, &ability, opponent, events,
                    )
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    // A pool that emptied since the prompt re-advanced instead; if
                    // that disposed the whole iteration, its continuation resumes.
                    if state.active_per_player_zone_choice().is_none() {
                        effects::choose_from_zone::settle_finished_per_player_iteration(
                            state, &ability, events,
                        )
                        .expect("a settled per-player iteration must resume its continuation");
                    }
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                ZoneOpponentChooserPurpose::SubstituteChooser if suspended_auction.is_some() => {
                    let mut round = *suspended_auction.expect("the guard saw a suspended auction");
                    round.player = opponent;
                    advance_auction(state, events, round)?
                }
                // CR 800.4g: the elected player makes the labels still to be made.
                ZoneOpponentChooserPurpose::SubstituteChooser if suspended_vote.is_some() => {
                    let mut round = *suspended_vote.expect("the guard saw a suspended vote");
                    round.actor = crate::types::game_state::VoteActor::Delegated(opponent);
                    advance_vote_round(state, events, round)
                }
                ZoneOpponentChooserPurpose::SubstituteChooser
                    if state.active_per_player_zone_choice().is_some() =>
                {
                    // CR 800.4g: the elected player makes the pending pick only.
                    effects::choose_from_zone::answer_substitute_chooser(
                        state, &ability, opponent, events,
                    )
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    if state.active_per_player_zone_choice().is_none() {
                        effects::choose_from_zone::settle_finished_per_player_iteration(
                            state, &ability, events,
                        )
                        .expect("a settled per-player iteration must resume its continuation");
                    }
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                // CR 800.4g: the elected player arranges the batch whose named arranger left.
                ZoneOpponentChooserPurpose::SubstituteArranger => {
                    let chooser =
                        effects::change_zone::answer_substitute_arranger(state, &ability, opponent)
                            .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    state.priority_player = chooser;
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                ZoneOpponentChooserPurpose::BindReciprocalConsume => {
                    effects::bind_reciprocal_consumer_from_picker(state, opponent)
                        .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    let consumer = state
                        .active_ability_continuation()
                        .ok_or_else(|| {
                            EngineError::InvalidAction(
                                "bound reciprocal consumer disappeared".to_string(),
                            )
                        })?
                        .chain
                        .as_ref()
                        .clone();
                    effects::choose_from_zone::resolve_with_choosing_player(
                        state, &consumer, opponent, events,
                    )
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                // CR 800.4g: outside a per-player iteration a substitute makes one
                // zone choice, which resumes exactly like a picked opponent's.
                ZoneOpponentChooserPurpose::Ordinary
                | ZoneOpponentChooserPurpose::SubstituteChooser => {
                    // CR 608.2d: Present the parked zone selection to the picked
                    // opponent. This re-enters the standard `ChooseFromZoneChoice`
                    // pause (or completes with no choice if the pool emptied), so the
                    // already-parked continuation frame is untouched — exactly as if
                    // the opponent had been the chooser from the start.
                    effects::choose_from_zone::resolve_with_choosing_player(
                        state, &ability, opponent, events,
                    )
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                    // With an empty pool the choose completed without a new pause —
                    // hand priority back to the controller (mirroring the settled-clash
                    // arm above) so the parked continuation can actually drain: the
                    // drain helper is gated on `WaitingFor::Priority`, and without
                    // `set_priority` the stale opponent-chooser pause would wedge the
                    // resolution (CR 608.2d — the choice is skipped, not the rest of
                    // the ability).
                    if !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }) {
                        set_priority(state, player);
                        super::engine::resume_pending_continuation_if_priority(state, events)
                            .expect("a settled opponent-chooser pick must resume its continuation");
                    }
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
                ZoneOpponentChooserPurpose::OutsideGameSubset => {
                    // CR 400.11b + CR 608.2d: Present the Stage 1 revealed
                    // outside-game cards to the elected opponent to pick the
                    // subset that enters `subset.owner`'s destination zone.
                    let subset = outside_game_subset.ok_or_else(|| {
                        EngineError::InvalidAction(
                            "missing pending outside-game subset for opponent chooser".to_string(),
                        )
                    })?;
                    state.set_waiting_for(WaitingFor::OutsideGameChoice {
                        player: opponent,
                        source_id: subset.source_id,
                        choices: subset.choices,
                        count: subset.count,
                        reveal: false,
                        up_to: false,
                        destination: subset.destination,
                        constraint: crate::types::ability::SearchSelectionConstraint::None,
                        stage:
                            crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset {
                                owner: subset.owner,
                            },
                        selection_mode:
                            crate::types::game_state::OutsideGameSelectionMode::Standard,
                    });
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
            }
        }
        (
            WaitingFor::ClashCardPlacement {
                player,
                card,
                remaining,
                mut bottom_cards,
            },
            GameAction::ChooseTopOrBottom { top },
        ) => {
            // CR 701.30c: record the decision before moving any revealed card.
            if !top {
                bottom_cards.push(card);
            }
            if let Some(((next_player, next_card), rest)) = remaining.split_first() {
                state.set_waiting_for(WaitingFor::ClashCardPlacement {
                    player: *next_player,
                    card: *next_card,
                    remaining: rest.to_vec(),
                    bottom_cards,
                });
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                // CR 701.30c: all placements happen together after the last choice;
                // no priority, trigger collection or state-based actions intervene.
                for card in bottom_cards {
                    // allow-raw-zone: Clash keeps each revealed card in its library.
                    zones::move_to_library_position(state, card, false, events);
                }
                ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
            }
        }
        (waiting @ WaitingFor::AuctionBid { .. }, GameAction::SubmitBid { amount }) => {
            let mut round = AuctionRound::from_prompt(&waiting).expect("matched an auction");
            round
                .submit(amount)
                .map_err(|err| EngineError::InvalidAction(err.to_string()))?;
            advance_auction(state, events, round)?
        }
        // CR 701.38: Tally a vote, then either advance to the same voter's
        // next vote (CR 701.38d), the next voter (CR 101.4), or — if every
        // voter has voted — fan out the per-choice sub-effects via
        // `vote::resolve_tally_step` and drain the post-vote continuation unless an outcome parked a choice.
        (waiting @ WaitingFor::VoteChoice { .. }, GameAction::ChooseOption { choice }) => {
            let round =
                VoteRoundState::from_waiting_for(waiting).expect("the arm matched a VoteChoice");
            // CR 701.38a: Validate the cast vote. Named votes match the choice
            // word against the canonical options list. Object votes (where
            // `candidate_objects` is non-empty) reject the string path — their
            // candidates are not canonical option words and same-named
            // candidates can't be disambiguated by string; those go through
            // `SubmitVoteCandidate`.
            if !round.candidate_objects.is_empty() {
                return Err(EngineError::InvalidAction(
                    "Object-pool votes require SubmitVoteCandidate, not ChooseOption".into(),
                ));
            }
            let lower = choice.to_lowercase();
            let Some(idx) = round.options.iter().position(|o| o == &lower) else {
                return Err(EngineError::InvalidAction(format!(
                    "Invalid vote '{}'; valid choices are {:?}",
                    choice, round.options
                )));
            };
            // CR 608.2c + CR 701.38: Named vote options are a small bounded set
            // (parse_vote_block yields at most a few choices per Oracle text).
            append_vote_ballot_and_advance(state, events, idx as u32, round)
        }
        // CR 701.38b: Object-pool vote ballot — the player picks one candidate
        // object by index. Index-based submission disambiguates same-named
        // candidates that `ChooseOption`'s string match cannot. Named votes
        // (empty `candidate_objects`) reject this path.
        (
            waiting @ WaitingFor::VoteChoice { .. },
            GameAction::SubmitVoteCandidate { candidate_index },
        ) => {
            let round =
                VoteRoundState::from_waiting_for(waiting).expect("the arm matched a VoteChoice");
            if (candidate_index as usize) >= round.candidate_objects.len() {
                return Err(EngineError::InvalidAction(format!(
                    "Invalid vote candidate index {}; {} candidates available",
                    candidate_index,
                    round.candidate_objects.len()
                )));
            }
            // CR 608.2d: a player can't choose an option that's illegal.
            if round.withdrawn_candidates.contains(&candidate_index) {
                return Err(EngineError::InvalidAction(format!(
                    "Vote candidate {candidate_index} can no longer be voted for"
                )));
            }
            append_vote_ballot_and_advance(state, events, candidate_index, round)
        }
        // CR 608.2d + CR 700.3: Controller chose which opponent performs the
        // partition. Validate the choice and transition to SeparatePilesPartition.
        (
            WaitingFor::SeparatePilesChooseOpponent {
                player: _,
                purpose: _,
                candidates,
                eligible,
                chooser,
                chosen_pile_effect,
                unchosen_pile_effect,
                source_id,
                pile_source,
            },
            GameAction::ChoosePileOpponent { opponent },
        ) => {
            if !candidates.contains(&opponent) {
                return Err(EngineError::InvalidAction(format!(
                    "Chosen pile opponent {opponent:?} is not a legal opponent"
                )));
            }
            state.set_waiting_for(WaitingFor::SeparatePilesPartition {
                player: opponent,
                eligible,
                remaining_subjects: crate::im::Vector::new(),
                completed: crate::im::Vector::new(),
                chooser: crate::types::game_state::PileChooserRole::Seat(chooser),
                chosen_pile_effect,
                unchosen_pile_effect,
                source_id,
                pile_source,
            });
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 700.3 + CR 700.3a + CR 101.4: Subject submits their partition;
        // pile B is derived as `eligible \ pile_a`. Advance the subject queue
        // (CR 800.4g — eliminated players were filtered out at resolver
        // entry; if the next subject has been eliminated since, the
        // `apnap_order_from` pass at resolution time guarantees they were
        // never queued). When the queue empties, transition to the choice
        // phase.
        (
            WaitingFor::SeparatePilesPartition {
                player,
                eligible,
                mut remaining_subjects,
                mut completed,
                chooser,
                chosen_pile_effect,
                unchosen_pile_effect,
                source_id,
                pile_source,
            },
            GameAction::SubmitPilePartition { pile_a },
        ) => {
            let crate::types::game_state::PileChooserRole::Seat(chooser_seat) = chooser else {
                return Err(EngineError::InvalidAction(
                    "An opponent election requires private pile resolution".into(),
                ));
            };
            // CR 700.3a: Validate the partition is a subset of `eligible`
            // (no duplicates, no foreign ids). Empty `pile_a` is legal per
            // CR 700.3d.
            use std::collections::HashSet;
            let eligible_set: HashSet<ObjectId> = eligible.iter().copied().collect();
            let mut seen: HashSet<ObjectId> = HashSet::with_capacity(pile_a.len());
            for id in &pile_a {
                if !eligible_set.contains(id) {
                    return Err(EngineError::InvalidAction(format!(
                        "pile A contains object {id:?} not in eligible set"
                    )));
                }
                if !seen.insert(*id) {
                    return Err(EngineError::InvalidAction(format!(
                        "pile A contains duplicate object {id:?}"
                    )));
                }
            }
            let pile_a_vec: crate::im::Vector<ObjectId> = pile_a.iter().copied().collect();
            let pile_b_vec: crate::im::Vector<ObjectId> = eligible
                .iter()
                .copied()
                .filter(|id| !seen.contains(id))
                .collect();
            completed.push_back(crate::types::game_state::PileResult {
                subject: player,
                pile_a: pile_a_vec,
                pile_b: pile_b_vec,
            });
            if let Some((next_pid, next_pool)) = remaining_subjects.pop_front() {
                state.set_waiting_for(WaitingFor::SeparatePilesPartition {
                    player: next_pid,
                    eligible: next_pool,
                    remaining_subjects,
                    completed,
                    chooser,
                    chosen_pile_effect,
                    unchosen_pile_effect: unchosen_pile_effect.clone(),
                    source_id,
                    pile_source,
                });
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                // All subjects partitioned. Transition to chooser phase.
                let (current, pending) = pop_first_pile_result(completed);
                state.set_waiting_for(WaitingFor::SeparatePilesChoice {
                    player: chooser_seat,
                    pending,
                    current,
                    chosen_pile_effect,
                    unchosen_pile_effect,
                    source_id,
                    pile_source,
                });
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            }
        }
        // CR 700.3 + CR 101.4c: Chooser picks pile A or B for the current
        // subject. The chooser may resolve multiple subjects "in any order"
        // (CR 101.4c) — the engine drains `pending` in completion order and
        // each `ChoosePile` advances one step. When `pending` empties, the
        // sub-effect (sacrifice for Make an Example) fans out over every
        // chosen pile, scoped per subject as controller.
        (
            WaitingFor::SeparatePilesChoice {
                player,
                mut pending,
                current,
                chosen_pile_effect,
                unchosen_pile_effect,
                source_id,
                pile_source,
            },
            GameAction::ChoosePile { pile },
        ) => {
            // CR 101.4c: Resolve this subject's chosen pile NOW (one
            // `Sacrifice` per object), then either park for the next
            // subject's choice or finish. Per-decision resolution matches
            // CR 101.4c ("in any order they choose") — the chooser's
            // submission order IS that order.
            effects::separate_piles::apply_pile_effect(
                state,
                source_id,
                &chosen_pile_effect,
                &[(current.clone(), pile)],
                events,
            )
            .map_err(|e| EngineError::InvalidAction(format!("pile sub-effect: {e:?}")))?;
            // CR 608.2c: Apply unchosen pile sub-effect if present.
            if let Some(ref unchosen_def) = unchosen_pile_effect {
                effects::separate_piles::apply_unchosen_pile_effect(
                    state,
                    source_id,
                    unchosen_def,
                    &[(current, pile)],
                    events,
                )
                .map_err(|e| {
                    EngineError::InvalidAction(format!("unchosen pile sub-effect: {e:?}"))
                })?;
            }
            if let Some(next) = pending.pop_front() {
                state.set_waiting_for(WaitingFor::SeparatePilesChoice {
                    player,
                    pending,
                    current: next,
                    chosen_pile_effect,
                    unchosen_pile_effect,
                    source_id,
                    pile_source,
                });
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
            }
        }
        // CR 401.2 + CR 401.4 + CR 608.2d + CR 701.20e: The looking player
        // arranges a Telling Time-class remainder across the top and the
        // bottom of one library. `arrangement` is a full permutation of the
        // pile: its first `top_count` entries go on top (topmost first, per
        // CR 608.2d's effect-level choice) and the remainder goes to the
        // bottom, each pile in exactly the submitted order (CR 401.4).
        (
            WaitingFor::DigRestSplitChoice {
                player: split_player,
                library_owner,
                cards,
                top_count,
                bottom_count: _,
                scope,
                source_id: split_source_id,
                completion,
            },
            GameAction::SelectCards { cards: arrangement },
        ) => {
            validate_dig_rest_split_selection(&arrangement, &cards, top_count, scope)?;
            // VALIDATE BEFORE MUTATING. `completion` carries the dig's entire
            // deferred tail — `BatchCompletion::RevealRestPile`'s reveal-marker
            // cleanup, tracked-set publication, continuation wiring and
            // priority drain. Running the move without it would place the
            // cards correctly and then silently drop that whole tail, leaving
            // stale reveal markers and an unpublished tracked set behind a
            // dig that looked like it completed.
            //
            // `None` is reachable and is never legitimate: `game/visibility.rs`
            // STRIPS `completion` to `None` in every per-player client
            // projection, so a `None` here is a redacted client view being
            // echoed back (or a hand-built/corrupt state), not a real pending
            // dig. Reject it before a single card moves rather than finishing
            // the split against bookkeeping that is not there.
            let Some(continuation) = completion else {
                return Err(EngineError::InvalidAction(
                    "rest-split state has no pending dig completion to finish; \
                     refusing to move cards against missing bookkeeping"
                        .to_string(),
                ));
            };
            // CR 401.4 + CR 101.4: a batch-owned arrangement prompt names the
            // exact staged batch that owns the completion. Its submission is
            // validated against that batch and stored privately; the dig route
            // (`Requests`) keeps its existing deferred tail.
            let completion = match continuation {
                LibraryPlacementContinuation::ApprovedBatch { logical_group_id } => {
                    crate::game::zone_pipeline::submit_staged_batch_arrangement(
                        state,
                        logical_group_id,
                        library_owner,
                        &cards,
                        top_count,
                        scope,
                        &arrangement,
                        events,
                    )
                    .map_err(EngineError::InvalidAction)?;
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                LibraryPlacementContinuation::Requests(completion) => completion,
            };
            // Total: `top_count` was clamped to `cards.len()` at park time and
            // `arrangement` was just proven to be a permutation of `cards`.
            let split_at = top_count.min(arrangement.len());
            // CR 401.4: the chooser has now fixed WHICH cards take each
            // position, but they are not the owner of these cards, so the
            // order within any 2+ card pile is still the owner's to choose.
            // Hand the same pile straight on as an owner-addressed
            // arrangement prompt, carrying the dig's deferred tail verbatim —
            // the identical `completion` hand-off `split_rest_pile_or_park`
            // performs, one prompt later.
            if scope == DigRestSplitScope::PartitionOnly
                && (split_at >= 2 || arrangement.len() - split_at >= 2)
            {
                debug_assert_ne!(
                    split_player, library_owner,
                    "PartitionOnly is only parked when the chooser is not the owner"
                );
                state.set_waiting_for(WaitingFor::new_dig_rest_split(
                    split_player,
                    library_owner,
                    arrangement,
                    split_at,
                    DigRestSplitScope::OrderOnly,
                    split_source_id,
                    Some(completion),
                ));
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            let (top_cards, bottom_cards) = arrangement.split_at(split_at);
            route_rest_split_then(
                state,
                top_cards,
                bottom_cards,
                split_source_id,
                Some(*completion),
                events,
            );
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::DigChoice {
                player,
                library_owner,
                cards,
                keep_count,
                up_to,
                selectable_cards,
                kept_destination,
                rest_destination,
                rest_remainder,
                rest_split_top_count,
                rest_order,
                enter_tapped,
                enters_attacking,
                enter_with_counters,
                second_keep,
                prior_kept,
                source_id: dig_source_id,
                constraint,
                explore_completion,
                ..
            },
            GameAction::SelectCards { cards: kept },
        ) => {
            if up_to {
                if kept.len() > keep_count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must select at most {} cards, got {}",
                        keep_count,
                        kept.len()
                    )));
                }
            } else {
                // CR 609.3 + CR 101.3: a dig whose filter (or a short library)
                // leaves fewer selectable cards than `keep_count` must keep as
                // many as possible, not reject every selection. Without the
                // clamp no legal action exists in that state —
                // `validate_dig_selection` below requires every kept id to be in
                // `selectable_cards` while this gate demands more ids than it
                // holds — softlocking every controller. Matches the clamp the
                // candidate enumerator (`ai_support/candidates.rs`'s
                // `WaitingFor::DigChoice` arm) and `cheap_reject_candidate`'s own
                // `WaitingFor::DigChoice` arm already apply.
                let required = keep_count.min(selectable_cards.len());
                if kept.len() != required {
                    return Err(EngineError::InvalidAction(format!(
                        "Must select exactly {} cards, got {}",
                        required,
                        kept.len()
                    )));
                }
            }

            // CR 401.2 + CR 608.2c: the keep-selection must be unique, drawn from
            // the cards actually looked at, and (when the dig has a filter) from
            // the filter-matching subset. The previous check skipped filter/look-
            // at validation entirely whenever `selectable_cards` was empty, so a
            // filtered dig that matched nothing accepted arbitrary object ids.
            validate_dig_selection(&kept, &cards, &selectable_cards)?;
            // CR 608.2d + CR 202.3: the player can't choose an illegal set. A
            // whole-set constraint (a total mana value budget; X is 0 in the library,
            // CR 202.3e) is checked against the whole selection before any card moves.
            if !effects::choose_from_zone::selection_satisfies_constraint(
                state,
                &kept,
                constraint.as_ref(),
            ) {
                return Err(EngineError::InvalidAction(
                    "dig selection does not satisfy the kept set's constraint".to_string(),
                ));
            }

            let mut unkept: Vec<_> = cards
                .iter()
                .filter(|id| !kept.contains(id))
                .copied()
                .collect();
            if kept_destination == Some(Zone::Library) {
                let order_source = dig_source_id.filter(|_| {
                    player == library_owner
                        && rest_remainder.is_route()
                        && rest_destination == Some(Zone::Library)
                        && rest_order == DigRestOrder::PlayerChoice
                        && unkept.len() > 1
                });
                let holder = state.zone_storage_seat(Zone::Library, library_owner);
                // CR 401.2: `rest_split_top_count` is deliberately not
                // consulted on this branch. It only exists for a remainder
                // whose position within the library is still open, and
                // this branch is the reorder form (`kept_destination ==
                // Some(Library)`) whose text has ALREADY named both
                // positions — the kept cards go on top and the remainder
                // to the bottom in the same instruction, leaving nothing
                // to split. The parser never emits both together.
                let move_unkept_to = match rest_destination {
                    Some(Zone::Library) => {
                        if rest_order == DigRestOrder::Random {
                            // CR 400.5 + CR 608.2c: Randomize exactly the
                            // unchosen pile immediately before bottom placement.
                            // The arrangement replays without this draw, so a
                            // replay fails closed on the stream it left behind.
                            unkept.shuffle(state.rng.draw(RandomDraw::Placement));
                        }
                        None
                    }
                    Some(zone) => Some(zone),
                    // CR 701.20e: a silent remainder is never moved, so the
                    // graveyard default does not apply to it.
                    None if !rest_remainder.is_route() => None,
                    None => Some(Zone::Graveyard),
                };
                // CR 701.20e: the kept cards go on top. A remainder bound for the
                // bottom goes there; one bound for another zone stays just below
                // the kept cards until its own zone change delivers it, and a
                // SILENT remainder keeps the positions it already had relative to
                // every card the instruction never touched.
                // CR 401.4: leave the rest in place until its order is known.
                let route_now = rest_remainder.is_route() && order_source.is_none();
                let rest_of_library = state
                    .library_of(holder)
                    .iter()
                    .copied()
                    .filter(|id| !kept.contains(id) && !(route_now && unkept.contains(id)));
                let arrangement: Vec<ObjectId> = match (route_now, move_unkept_to) {
                    (false, _) => kept.iter().copied().chain(rest_of_library).collect(),
                    (true, None) => kept
                        .iter()
                        .copied()
                        .chain(rest_of_library)
                        .chain(unkept.iter().copied())
                        .collect(),
                    (true, Some(_)) => kept
                        .iter()
                        .copied()
                        .chain(unkept.iter().copied())
                        .chain(rest_of_library)
                        .collect(),
                };
                if order_source.is_none() || !kept.is_empty() {
                    zones::resolve_and_apply_library_arrangement(state, holder, arrangement, &[])
                        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                }
                // Invalidate viewer knowledge before opening a private bottom-order
                // prompt, including when no cards were kept.
                state.advance_library_knowledge_epoch(library_owner);
                if kept.len() >= 2 {
                    state.arranged_libraries_this_resolution.insert(holder);
                }
                if !rest_remainder.is_route() {
                    // CR 701.20a + CR 701.20e: the unchosen looked-at cards stay
                    // in the library, so their reveal ends with the instruction
                    // that caused it rather than publishing whatever positions a
                    // later shuffle gives them (CR 401.2).
                    end_reveal_for_cards_left_in_library(state, &unkept);
                }
                // CR 401.5 + CR 611.3a: Dig kept cards on top by editing the
                // library directly, so a `TopOfLibraryMatches` static must be
                // re-evaluated (self-gated on liveness).
                crate::game::layers::mark_layers_full_if_dimension_read_live(
                    state,
                    crate::game::layers::LayerInvalidationDimension::TopOfLibrary,
                );
                if let Some(zone) = move_unkept_to {
                    // CR 614.6 + CR 603.10a: route the unkept pile through the
                    // zone-change pipeline so a per-card `Moved` graveyard→exile
                    // redirect (Rest in Peace / Leyline of the Void) fires on each
                    // — the raw `move_to_zone` never proposed the inner ZoneChange,
                    // silently dropping those redirects for dig's "the rest into
                    // your graveyard" class. `zone` here is never Library (the
                    // Library case pushed back above and yielded `None`), so the
                    // batch always has a `Moved`-redirect-eligible destination.
                    // CR 400.7: each unkept card anchors its own attribution.
                    //
                    // On a mid-pile CR 616.1 ordering pause, defer the
                    // priority/continuation drain (a cleanup-only `RevealRestPile`
                    // completion: empty pile, no markers/publish, just
                    // `finish_with_continuation`) so it runs once the pile lands,
                    // and surface the parked prompt instead of draining over it.
                    let reqs: Vec<_> = unkept
                        .iter()
                        .map(|&obj_id| {
                            crate::game::zone_pipeline::ZoneMoveRequest::effect(
                                obj_id, zone, obj_id,
                            )
                        })
                        .collect();
                    match crate::game::zone_pipeline::move_objects_simultaneously(
                        state, reqs, events,
                    ) {
                        crate::game::zone_pipeline::SimultaneousMoveResult::Done => {}
                        crate::game::zone_pipeline::SimultaneousMoveResult::NeedsChoice(owner) => {
                            let cleanup =
                                crate::types::game_state::BatchCompletion::RevealRestPile {
                                    delivery_stage:
                                        crate::types::game_state::DigDeliveryStage::Rest,
                                    player,
                                    source_id: dig_source_id,
                                    rest_cards: Vec::new(),
                                    rest_destination: zone,
                                    rest_remainder: crate::types::ability::DigRestRemainder::Route,
                                    rest_order: DigRestOrder::Preserve,
                                    rest_split_top_count: None,
                                    // CR 701.20d: the whole looked-at pile was
                                    // reordered into the library (the kept cards
                                    // to the top, the rest to the bottom), so
                                    // none of those cards is still revealed —
                                    // drop the markers for every card this dig
                                    // revealed once the pile has landed.
                                    clear_markers: cards.clone(),
                                    publish_tracked_set: None,
                                    publish_tracked_set_cause: None,
                                    emit_reveal_until_resolved: None,
                                    reveal_until_hit_snapshot: None,
                                    manifested_for_continuation: None,
                                    kept_delivery: Default::default(),
                                    continuation_targets: Vec::new(),
                                    rest_delivery: Default::default(),
                                    second_keep: None,
                                };
                            crate::game::zone_pipeline::defer_completion_on_paused_move(
                                state,
                                crate::game::zone_pipeline::PausedMoveOwner::Batch(owner),
                                match explore_completion {
                                    // CR 701.44b + CR 616.1: the explore completes
                                    // when its paused graveyard move settles.
                                    Some(explored) => {
                                        crate::types::game_state::BatchCompletion::ExploreSettled {
                                            explored,
                                            then: Some(Box::new(cleanup)),
                                        }
                                    }
                                    None => cleanup,
                                },
                            );
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                }
                // CR 701.20a + CR 701.20d + CR 401.2: this branch reordered the
                // whole looked-at pile inside the library — the kept cards to
                // the top, the rest to the bottom — so the pick no longer needs
                // ANY of it revealed, not the rest pile and not the kept card
                // either (a revealed card that is reordered in a library stops
                // being revealed). Close the window for the whole pile before
                // the continuation resumes or the rest is ordered.
                //
                // CR 701.44a + CR 701.44b: the revealed card was put back or put into the
                // graveyard, so the explore is complete — publish it before the reveal
                // window closes and before the resolution continues (a replacement chain's
                // next explore must follow this one, CR 608.2c).
                if let Some(explored) = explore_completion {
                    effects::explore::publish_explored(state, explored, events);
                }
                hide_dig_reveal_markers(state, player, &cards);
                // CR 701.20e + CR 608.2c: only returning the entire original
                // private pile to the top completes this simple look and reorder.
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    let look = std::mem::take(&mut frame.pending.pending_look).into_inner();
                    frame.pending.predecessor_look =
                        crate::types::display_only::DisplayOnly::new(look.filter(|look| {
                            look.library == library_owner
                                && look.count as usize == cards.len()
                                && kept.len() == cards.len()
                        }));
                }
                if let Some(source_id) = order_source {
                    effects::dig::pause_bottom_order(state, player, source_id, unkept);
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    finish_with_continuation(state, player, events),
                ));
            }
            if let Some(kept_zone) = kept_destination {
                // Every kept-card delivery,
                // including battlefield entry, shares one logical batch. Its
                // completion receives only the settled ZoneChanged occurrences,
                // so redirected/prevented selections cannot leak into "this
                // way" continuations after a pause.
                // CR 608.2c: checked ahead of the `kept.is_empty()` default below —
                // Dihada's "any number ... into your hand" can legally choose zero,
                // in which case the REST partition (not an empty publish) is exactly
                // what a downstream "put into your graveyard this way" count needs.
                let (publish_set, publish_cause) =
                    if state.active_ability_continuation().is_some_and(|cont| {
                        dig_continuation_needs_full_looked_at_tracked_set(&cont.chain)
                    }) {
                        (unkept.clone(), None)
                    } else if state
                        .active_ability_continuation()
                        .is_some_and(|cont| dig_continuation_wants_rest_pile_for_count(&cont.chain))
                    {
                        (
                            unkept.clone(),
                            Some(crate::types::ability::ThisWayCause::PutIntoGraveyard),
                        )
                    } else if kept.is_empty() {
                        // CR 608.2c: on a second prompt (`prior_kept` non-empty)
                        // an all-declined selection still publishes the first
                        // keep — the effect kept those cards.
                        (prior_kept.clone(), None)
                    } else {
                        // CR 608.2c: on a second prompt the kept tracked set is
                        // the UNION of both keeps (disjoint by construction:
                        // the second prompt selects from the remainder).
                        // CR 701.20e + CR 608.2c: a single keep names its
                        // producer action by the kept destination, so "the
                        // exiled card" (Feral Encounter) finds a card this
                        // keep exiled. A union of two keeps stays unstamped:
                        // its keeps may name different destinations.
                        let cause = prior_kept
                            .is_empty()
                            .then(|| effects::this_way_cause_for_zone(kept_zone))
                            .flatten();
                        let mut set = prior_kept.clone();
                        set.extend(kept.iter().copied());
                        (set, cause)
                    };
                let defer_rest_routing = state.active_ability_continuation().is_some_and(|cont| {
                    dig_continuation_needs_full_looked_at_tracked_set(&cont.chain)
                });
                // CR 701.20a + CR 701.20d + CR 701.20e + CR 401.2: the keep
                // decision ends the reveal window for the cards it did NOT
                // keep. They are about to be put away inside the library (or
                // another rest zone), and a silent remainder stays in the
                // library — in both shapes the instruction no longer needs
                // them revealed. Hand those cards to the completion's marker
                // cleanup, which runs once the kept delivery has settled and
                // survives any replacement re-park in between. The kept cards
                // leave the looked-at pile for a concrete zone, so their
                // markers fall with the zone change itself (CR 400.7) — only
                // the rest pile needs an explicit close here.
                let rest_marker_cleanup = unkept.clone();
                let reqs = kept
                    .iter()
                    .map(|&obj_id| {
                        let mut request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                            obj_id,
                            kept_zone,
                            dig_source_id.unwrap_or(obj_id),
                        )
                        .hand_taker(player);
                        if kept_zone == Zone::Battlefield {
                            request.mods.enter_tapped =
                                crate::types::zones::EtbTapState::from_legacy_bool(enter_tapped);
                            request.mods.enters_attacking = enters_attacking;
                            // CR 122.6 + CR 614.1c: entry counters ride the
                            // battlefield entry only — a keep routed elsewhere
                            // never carries them (the parser only reads the
                            // tail on battlefield keeps).
                            request.mods.enter_with_counters = enter_with_counters.clone();
                        }
                        request
                    })
                    .collect();
                // CR 701.20e + CR 608.2c: a pending second keep rides the kept
                // delivery into the completion, stamped with this prompt's
                // settled selection so the second prompt's completion can
                // publish the UNION of both keeps as this effect's kept set.
                let carried_second_keep = second_keep.clone().map(|mut pending| {
                    pending.prior_kept = kept.clone();
                    pending
                });
                crate::game::zone_pipeline::move_objects_simultaneously_then(
                    state,
                    reqs,
                    Some(crate::types::game_state::BatchCompletion::RevealRestPile {
                        delivery_stage: crate::types::game_state::DigDeliveryStage::Kept,
                        player,
                        source_id: dig_source_id,
                        rest_cards: if defer_rest_routing {
                            Vec::new()
                        } else {
                            // CR 701.20e: the fixed remainder rides along even
                            // when silent — the completion needs it for a
                            // second keep; silent piles still route nothing
                            // (`routes_rest` stays false via `rest_remainder`).
                            unkept
                        },
                        rest_destination: rest_destination.unwrap_or(Zone::Graveyard),
                        rest_remainder,
                        rest_order,
                        // CR 401.2 + CR 701.20e: carry the Telling Time-class
                        // remainder split onto the kept delivery. The split
                        // prompt can only be raised once the kept cards have
                        // finished leaving (the remainder is not fixed until
                        // then), and this completion is the only carrier that
                        // survives an arbitrary number of replacement re-parks
                        // in between.
                        rest_split_top_count,
                        // CR 701.20a + CR 701.20d + CR 701.20e + CR 401.2: the
                        // rest pile's reveal markers are dropped once it has
                        // landed, routed or left silent in the library (see
                        // `rest_marker_cleanup` above).
                        clear_markers: rest_marker_cleanup,
                        publish_tracked_set: Some(publish_set),
                        publish_tracked_set_cause: publish_cause,
                        emit_reveal_until_resolved: None,
                        reveal_until_hit_snapshot: None,
                        manifested_for_continuation: None,
                        kept_delivery: crate::types::game_state::DigKeptDeliveryOutcome::pending(
                            state,
                            kept.clone(),
                            kept_zone,
                        ),
                        continuation_targets: kept.clone(),
                        rest_delivery: Default::default(),
                        second_keep: carried_second_keep,
                    }),
                    events,
                );
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 701.20b + CR 608.2c: Publish a tracked set for downstream
            // sub_abilities. Reveal/keep continuations (Zimone land split) bind
            // the kept subset; Expressive Iteration's bottom/exile tail binds the
            // unkept looked-at pile when its continuation chains
            // `PutAtLibraryPosition { TrackedSet }`; a Dihada-style "for each card
            // put into your graveyard this way" count also binds the unkept pile
            // (tagged `PutIntoGraveyard`) — checked ahead of the `kept.is_empty()`
            // default so an all-declined kept selection still publishes the
            // (non-empty) rest pile that count needs.
            let (publish_set, publish_cause) = if state
                .active_ability_continuation()
                .is_some_and(|cont| dig_continuation_needs_full_looked_at_tracked_set(&cont.chain))
            {
                // Expressive Iteration-style bottom/exile tail: downstream
                // `TrackedSet` steps address the unkept looked-at pile only.
                (unkept.clone(), None)
            } else if state
                .active_ability_continuation()
                .is_some_and(|cont| dig_continuation_wants_rest_pile_for_count(&cont.chain))
            {
                (
                    unkept.clone(),
                    Some(crate::types::ability::ThisWayCause::PutIntoGraveyard),
                )
            } else if kept.is_empty() {
                // CR 608.2c: union with the first keep on a second prompt
                // (see the kept-destination path above).
                (prior_kept.clone(), None)
            } else {
                let mut set = prior_kept.clone();
                set.extend(kept.iter().copied());
                (set, None)
            };
            // None => Graveyard; map to a concrete zone so the rest mover
            // (shared with the search-split partition) has a single Zone.
            // When a continuation owns the unkept pile (Expressive Iteration
            // bottom/exile tail), do not pre-route here. A `Moved` replacement
            // can pause this batch, so the tracked-set publication and
            // continuation wiring stay below the result match: neither may see
            // a pre-redirect rest pile.
            // CR 701.20e: a silent remainder is never moved, so the rest mover
            // below is not reached and the tail (tracked-set publication +
            // continuation) runs immediately.
            let defer_rest_routing = !rest_remainder.is_route()
                || state.active_ability_continuation().is_some_and(|cont| {
                    dig_continuation_needs_full_looked_at_tracked_set(&cont.chain)
                });
            if !defer_rest_routing {
                let rest_destination = rest_destination.unwrap_or(Zone::Graveyard);
                let mut ordered_unkept = unkept.clone();
                if rest_destination == Zone::Library && rest_order == DigRestOrder::Random {
                    ordered_unkept.shuffle(state.rng.draw(RandomDraw::Placement));
                }
                let completion = crate::types::game_state::BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id: dig_source_id,
                    rest_cards: Vec::new(),
                    rest_destination,
                    rest_order,
                    rest_split_top_count: None,
                    // CR 701.20a + CR 701.20d + CR 401.2: same rest-pile
                    // reveal-window close for the reveal-only form whose kept
                    // cards never move (`kept_destination: None`); the kept
                    // cards stay revealed for the downstream sub-ability.
                    clear_markers: unkept.clone(),
                    publish_tracked_set: Some(publish_set),
                    publish_tracked_set_cause: publish_cause,
                    emit_reveal_until_resolved: None,
                    reveal_until_hit_snapshot: None,
                    manifested_for_continuation: None,
                    kept_delivery: Default::default(),
                    continuation_targets: Vec::new(),
                    rest_delivery: crate::types::game_state::DigRestDeliveryOutcome::pending(
                        state,
                        ordered_unkept.clone(),
                        rest_destination,
                    ),
                    rest_remainder,
                    second_keep: None,
                };
                // CR 401.2 + CR 701.20e: the same Telling Time-class split the
                // kept-delivery completion applies, for the reveal-only dig
                // form whose kept cards never move (`kept_destination: None`)
                // and so has no kept batch to ride. Same gate, same helper,
                // same tail.
                if let Some(top_count) =
                    rest_split_top_count.filter(|_| rest_destination == Zone::Library)
                {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        match split_rest_pile_or_park(
                            state,
                            player,
                            &ordered_unkept,
                            top_count,
                            dig_source_id,
                            completion,
                            events,
                        ) {
                            crate::game::zone_pipeline::BatchMoveResult::Done
                            | crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                                state.waiting_for.clone()
                            }
                        },
                    ));
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    match route_rest_partition_then(
                        state,
                        &ordered_unkept,
                        rest_destination,
                        dig_source_id,
                        Some(completion),
                        events,
                    ) {
                        crate::game::zone_pipeline::BatchMoveResult::Done
                        | crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                            state.waiting_for.clone()
                        }
                    },
                ));
            }
            if !rest_remainder.is_route() {
                // CR 701.20a + CR 701.20e: this arm keeps the unchosen looked-at
                // cards in the library, so end their reveal before any later
                // step of the same resolution shuffles the library — the markers
                // would otherwise pair each name with its new position (CR 401.2).
                end_reveal_for_cards_left_in_library(state, &unkept);
            }
            effects::publish_fresh_tracked_set(state, publish_set);
            // CR 608.2c: For Demonstrative scope ("that card", "this way"),
            // stamp the kept card as the effect context object so downstream
            // sub_abilities (e.g., GainLife with ObjectManaValue scope) can
            // resolve it. Only the first kept card is relevant for Reviving
            // Vapors-style "put one of them into your hand" effects.
            let effect_context_snapshot = kept.first().and_then(|first_kept| {
                state.entering_or_live_object(*first_kept).map(|obj| {
                    let lki = obj.snapshot_public_characteristics();
                    CostPaidObjectSnapshot::capture(obj, lki)
                })
            });
            if let Some(frame) = state.active_ability_continuation_frame_mut() {
                // CR 608.2c: ParentTarget continuations (Hideaway conceal, dig
                // conditionals on the kept card) bind to the kept selection.
                // Hand/bottom/exile tails route via TrackedSetFiltered instead.
                bind_dig_continuation_targets(&mut frame.pending.chain, &kept);
                // CR 608.2c + CR 609.3: a reveal-only Dig choice that kept nothing
                // leaves no kept card for a later "it"/"that card" to name; the
                // missing-referent reason makes a dependent ParentTarget instruction
                // infeasible instead of falling back to the event or source. Keeping a
                // card clears an older reason.
                frame.pending.chain.parent_target_missing_reason =
                    kept.is_empty().then_some(ParentTargetMissingReason::Dig);
                if let Some(snapshot) = effect_context_snapshot {
                    frame
                        .pending
                        .chain
                        .set_effect_context_object_recursive(snapshot);
                }
                frame.pending.chain.context.optional_effect_performed = !kept.is_empty();
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::SurveilChoice { player, cards },
            GameAction::SelectCards { cards: top_cards },
        ) => {
            // CR 701.25a: To surveil N, put any number of the looked-at cards into
            // your graveyard and the rest on top of your library in any order. The
            // action payload mirrors scry — it is the ordered keep-on-top set;
            // every looked-at card not in it is put into the graveyard.
            let all_cards = cards;
            // CR 701.25a: the keep-on-top set must be a duplicate-free subset of
            // the looked-at cards (any order is legal).
            validate_keep_on_top_selection(&top_cards, &all_cards)?;
            // CR 701.25a: the kept cards go back on top of the library in a batch
            // completion that cannot refuse, so a kept card outside it is refused here.
            if top_cards
                .iter()
                .any(|id| !state.library_of(player).contains(id))
            {
                return Err(EngineError::InvalidAction(
                    ResolvedLibraryArrangementReplayInvariantError::NotAPermutation.to_string(),
                ));
            }
            let to_graveyard: Vec<_> = all_cards
                .iter()
                .filter(|id| !top_cards.contains(id))
                .copied()
                .collect();
            // CR 701.25a + CR 614.6: every looked-at card not kept on top is put
            // into the graveyard through the simultaneous-move batch so each
            // card's own `Moved` redirects (Rest in Peace / Leyline of the Void:
            // "would be put into a graveyard from anywhere → exile instead") fire.
            // A raw `move_to_zone` proposed no per-card ZoneChange and silently
            // skipped them. The kept-on-top library placement is the post-loop
            // work; it must run exactly once after the whole pile lands, so on a
            // mid-pile CR 616.1 pause it is deferred onto the parked batch tail
            // and the drain runs it. The common single-redirect path never pauses
            // and runs the placement inline below.
            let reqs: Vec<_> = to_graveyard
                .iter()
                .map(|&obj_id| {
                    crate::game::zone_pipeline::ZoneMoveRequest::effect(
                        obj_id,
                        Zone::Graveyard,
                        obj_id,
                    )
                })
                .collect();
            // The kept-on-top library placement + continuation drain (the
            // post-loop work) is carried as the batch completion so it runs
            // exactly once whether the pile lands synchronously or across a CR
            // 616.1 pause.
            let completion = crate::types::game_state::BatchCompletion::SurveilKeepOnTop {
                player,
                top_cards,
                graveyard_bound: to_graveyard,
            };
            crate::game::zone_pipeline::move_objects_simultaneously_then(
                state,
                reqs,
                Some(completion),
                events,
            );
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::RevealChoice {
                player,
                cards,
                filter: _,
                optional,
                decline_runs_continuation,
                cardinality,
                purpose,
                pending_mana_ability,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 605.3b: a reveal inside an activated mana ability's immediate
            // resolution (Metalworker) completes that activation.
            if let Some(pending) = pending_mana_ability {
                return super::mana_abilities::handle_reveal_choice_for_mana_ability(
                    state,
                    *pending,
                    &cards,
                    cardinality,
                    chosen,
                    events,
                )
                .map(ResolutionChoiceOutcome::WaitingFor);
            }
            // CR 107.1c + CR 701.20a: "reveal any number of [filter] cards" and
            // "reveals three cards from their hand" — the selection is the
            // reveal. The chosen cards are revealed and become the set the
            // continuation reads ("for each card revealed this way", "one of
            // them").
            if purpose.selection_is_the_reveal(cardinality) {
                effects::reveal_hand::validate_reveal_selection(&cards, cardinality, &chosen)?;
                if effects::record_player_scope_reveal(state, player, chosen.clone(), events)
                    .is_none()
                {
                    effects::reveal_hand::reveal_selected_hand_cards(
                        state, player, &chosen, events,
                    );
                    match cardinality {
                        ObjectSelectionCardinality::AnyNumber => {
                            effects::publish_scoped_reveal(state, player, chosen);
                        }
                        ObjectSelectionCardinality::Exactly { .. } => {
                            effects::publish_reveal_result(state, chosen);
                        }
                    }
                }
                set_priority(state, player);
                super::engine::resume_pending_continuation_if_priority(state, events)
                    .expect("a settled reveal choice must resume its continuation");
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            // CR 701.20a: Optional reveal prompts (e.g., reveal-lands like Port Town)
            // accept an empty selection to signal "I decline to reveal." The source
            // replacement's decline ability runs via `pending_continuation`, which the
            // effect's resolver populated with the decline branch before the prompt.
            if optional && chosen.is_empty() {
                state
                    .resolve_and_apply_information(
                        &cards,
                        ResolvedInformationAudience::Controller(player),
                        ResolvedInformationLifetime::UntilActionBoundary,
                        ResolvedInformationEdit::Hide,
                    )
                    .expect("reveal-choice cleanup must reference live card occurrences");
                state.private_look_ids.clear();
                state.private_look_player = None;
                set_priority(state, player);
                if !decline_runs_continuation {
                    let _ = state
                        .clear_active_ability_continuation_or_batch_delivery_child()
                        .expect("declined reveal cannot clear a buried continuation");
                }
                // CR 117.3b: finish the resolution before granting priority,
                // including when declining skips the optional continuation.
                super::engine::resume_pending_continuation_if_priority(state, events)
                    .expect("a settled reveal choice must resume its continuation");
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 608.2d: a post-reveal choice takes exactly the published
            // number of distinct eligible cards (one, historically).
            effects::reveal_hand::validate_reveal_selection(&cards, cardinality, &chosen)?;

            state
                .resolve_and_apply_information(
                    &cards,
                    ResolvedInformationAudience::Controller(player),
                    ResolvedInformationLifetime::UntilActionBoundary,
                    ResolvedInformationEdit::Hide,
                )
                .expect("reveal-choice cleanup must reference live card occurrences");
            state.private_look_ids.clear();
            state.private_look_player = None;

            set_priority(state, player);
            // CR 701.20a: For an optional reveal, the stashed continuation is the
            // decline branch (e.g., Tap SelfRef for reveal-lands). The player picked,
            // so decline must NOT run — drop the continuation. Non-optional reveals
            // chain targets into the continuation so the follow-up effect operates
            // on the revealed card (e.g., Thoughtseize's exile).
            if optional && decline_runs_continuation {
                let _ = state
                    .clear_active_ability_continuation_or_batch_delivery_child()
                    .expect("accepted reveal cannot clear a buried continuation");
            } else if let Some(frame) = state.active_ability_continuation_frame_mut() {
                frame
                    .pending
                    .chain
                    .set_unpinned_targets(chosen.iter().copied().map(TargetRef::Object).collect());
                if optional {
                    frame.pending.chain.context.optional_effect_performed = true;
                }
            }
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled reveal choice must resume its continuation");
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::SearchChoice {
                player,
                library_owner,
                cards,
                count,
                reveal,
                up_to,
                allows_partial_find,
                constraint,
                split,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            if effects::scoped_library_search::submit_selection(
                state,
                player,
                library_owner,
                &cards,
                count,
                reveal,
                up_to,
                allows_partial_find,
                &constraint,
                &chosen,
                events,
            )
            .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?
            {
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 701.23b/d: "up to N", hidden-zone stated-quality searches, or
            // explicit stated-quality selection constraints accept a short/empty
            // pick. A pure quantity search needs exactly `count`.
            let lower_bounded = up_to || allows_partial_find || constraint.permits_partial_find();
            let valid = if lower_bounded {
                chosen.len() <= count
            } else {
                chosen.len() == count
            };
            if !valid {
                return Err(EngineError::InvalidAction(format!(
                    "Must select {}{} card(s), got {}",
                    if lower_bounded { "up to " } else { "exactly " },
                    count,
                    chosen.len()
                )));
            }
            if !effects::search_library::selection_is_distinct_subset(&chosen, &cards) {
                return Err(EngineError::InvalidAction(
                    "Selected search cards must be distinct and in the offered pool".to_string(),
                ));
            }

            // CR 608.2c: Enforce the printed-text selection restriction at the
            // submission boundary so the AI candidate filter and the engine
            // resolver agree on legality.
            if !effects::search_library::selection_satisfies_constraint(state, &chosen, &constraint)
            {
                return Err(EngineError::InvalidAction(
                    "Selected cards do not satisfy the search-selection constraint".to_string(),
                ));
            }

            let chosen = match apply_search_found_replacements(
                state,
                player,
                library_owner,
                &chosen,
                crate::types::game_state::PendingSearchFoundContinuation::Standard {
                    split: split.clone(),
                },
                reveal,
                events,
            ) {
                Ok(chosen) => chosen,
                Err(waiting) => {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(*waiting));
                }
            };
            // CR 701.23a + CR 608.2c: Cultivate-class split destination. The
            // found set was just chosen; now partition it. Up to two prompts
            // total (CR 609.3): SearchChoice (done) then SearchPartitionChoice
            // (only when more than primary_count were found).
            if let Some(split) = split {
                // Search-specific control ends before the partition prompt;
                // learned visibility remains until both destination piles land.
                state.active_search_decision_controls.remove(&player);
                // The Shuffle continuation always exists for cultivate-class
                // splits; its `source_id` is the search card. Falls back to the
                // first chosen card's id only in the degenerate no-continuation
                // case (used solely as an event source label).
                let source_id = state
                    .active_ability_continuation()
                    .map(|cont| cont.chain.source_id)
                    .or_else(|| chosen.first().copied())
                    .unwrap_or(ObjectId(0));
                let primary_count = split.primary_count as usize;
                if chosen.len() > primary_count {
                    // CR 608.2d: Genuine choice — the searcher picks which
                    // primary_count cards go to the primary destination.
                    set_priority(state, player);
                    state.set_waiting_for(WaitingFor::SearchPartitionChoice {
                        player,
                        cards: chosen.clone(),
                        primary_destination: split.primary_destination,
                        primary_count: split.primary_count,
                        primary_enter_tapped: split.primary_enter_tapped,
                        rest_destination: split.rest_destination,
                        source_id,
                    });
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                // CR 609.3 fast-path: found <= primary_count, so ALL chosen go to
                // the primary destination and the rest is empty. No second prompt.
                let events_before_drain = events.len();
                match apply_search_partition(
                    state,
                    &chosen,
                    &[],
                    &split,
                    source_id,
                    player,
                    events,
                )? {
                    crate::game::zone_pipeline::BatchMoveResult::Done => {}
                    crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                }
                set_priority(state, player);
                super::engine::resume_pending_continuation_if_priority(state, events)
                    .expect("a settled search choice must resume its continuation");
                return Ok(collect_search_observer_triggers(
                    state,
                    events,
                    events_before_drain,
                ));
            }

            finalize_standard_search_selection(state, player, &chosen, events)
        }
        (
            WaitingFor::SearchPartitionChoice {
                player,
                cards,
                primary_destination,
                primary_count,
                primary_enter_tapped,
                rest_destination,
                source_id,
            },
            GameAction::SelectCards {
                cards: primary_chosen,
            },
        ) => {
            // CR 608.2d: The searcher must choose exactly primary_count cards for
            // the primary destination; this branch is only parked when more than
            // primary_count cards were found.
            if primary_chosen.len() != primary_count as usize {
                return Err(EngineError::InvalidAction(format!(
                    "Must select exactly {} card(s) for the battlefield, got {}",
                    primary_count,
                    primary_chosen.len()
                )));
            }
            for card_id in &primary_chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not in the found set".to_string(),
                    ));
                }
            }
            let rest_ids: Vec<ObjectId> = cards
                .iter()
                .filter(|id| !primary_chosen.contains(id))
                .copied()
                .collect();
            let split = crate::types::ability::SearchDestinationSplit {
                primary_destination,
                primary_count,
                primary_enter_tapped,
                rest_destination,
            };
            state.set_waiting_for(WaitingFor::Priority { player });
            let events_before_partition = events.len();
            match apply_search_partition(
                state,
                &primary_chosen,
                &rest_ids,
                &split,
                source_id,
                player,
                events,
            )? {
                crate::game::zone_pipeline::BatchMoveResult::Done => {}
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
            }
            set_priority(state, player);
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled search choice must resume its continuation");
            collect_search_observer_triggers(state, events, events_before_partition)
        }
        (
            WaitingFor::OutsideGameChoice {
                player,
                source_id,
                choices,
                count,
                reveal,
                up_to,
                destination,
                constraint,
                stage,
                selection_mode: _,
            },
            GameAction::ChooseOutsideGameCards { selections },
        ) => {
            let valid = if up_to {
                selections.len() <= count
            } else {
                selections.len() == count
            };
            if !valid {
                return Err(EngineError::InvalidAction(format!(
                    "Must select {}{} outside-game card(s), got {}",
                    if up_to { "up to " } else { "exactly " },
                    count,
                    selections.len()
                )));
            }
            // CR 724.4: Defense-in-depth — a player controlling another player
            // cannot choose cards from outside the game (sideboard, Limited
            // basic-land supply, or companion). Public in-game face-up exile
            // (CR 406.3) and already-revealed booster packs remain legal.
            if !stage.choices_are_public()
                && super::turn_control::is_controlled_by_another_player(state, player)
            {
                for selection in &selections {
                    let forbidden = match selection {
                        OutsideGameSelection::Sideboard { .. }
                        | OutsideGameSelection::LimitedBasicLand { .. }
                        | OutsideGameSelection::Companion => true,
                        OutsideGameSelection::FaceUpExile { .. }
                        | OutsideGameSelection::BoosterPack { .. } => false,
                    };
                    if forbidden {
                        return Err(EngineError::InvalidAction(
                            "A player controlling another player can't choose cards from outside the game (CR 724.4)".to_string(),
                        ));
                    }
                }
            }
            // CR 400.11 + CR 406.3: Each selection must match an offered choice
            // and (for sideboard / Limited basic land supply) not exceed the
            // remaining copies. Face-up exile selections are single-object so
            // duplicates of the same object_id are illegal.
            let mut sideboard_counts: HashMap<usize, usize> = HashMap::new();
            let mut limited_basic_counts: HashMap<crate::types::ability::BasicLandType, usize> =
                HashMap::new();
            let mut exile_seen: std::collections::HashSet<ObjectId> =
                std::collections::HashSet::new();
            let mut pack_slots_seen: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            let mut companion_selections = 0usize;
            for selection in &selections {
                match selection {
                    OutsideGameSelection::Sideboard { sideboard_index } => {
                        *sideboard_counts.entry(*sideboard_index).or_insert(0) += 1;
                    }
                    OutsideGameSelection::LimitedBasicLand { land_type } => {
                        *limited_basic_counts.entry(*land_type).or_insert(0) += 1;
                    }
                    OutsideGameSelection::FaceUpExile { object_id } => {
                        if !exile_seen.insert(*object_id) {
                            return Err(EngineError::InvalidAction(
                                "Same face-up exile card selected more than once".to_string(),
                            ));
                        }
                    }
                    // CR 400.11b: each slot of an opened pack is one physical
                    // card, so a slot can be taken at most once.
                    OutsideGameSelection::BoosterPack { pack_slot } => {
                        if !pack_slots_seen.insert(*pack_slot) {
                            return Err(EngineError::InvalidAction(
                                "Same booster pack card selected more than once".to_string(),
                            ));
                        }
                    }
                    // CR 702.139a: one revealed companion per player, one card.
                    OutsideGameSelection::Companion => {
                        companion_selections += 1;
                        if companion_selections > 1 {
                            return Err(EngineError::InvalidAction(
                                "Companion selected more than once".to_string(),
                            ));
                        }
                    }
                }
            }
            if companion_selections > 0
                && !choices.iter().any(|choice| {
                    matches!(choice.source, OutsideGameChoiceSource::Companion { .. })
                })
            {
                return Err(EngineError::InvalidAction(
                    "Selected companion not in outside-game choices".to_string(),
                ));
            }
            for (land_type, requested_count) in &limited_basic_counts {
                let Some(choice) = choices.iter().find(|choice| match &choice.source {
                    OutsideGameChoiceSource::LimitedBasicLand { land_type: lt, .. } => {
                        lt == land_type
                    }
                    _ => false,
                }) else {
                    return Err(EngineError::InvalidAction(
                        "Selected basic land not in outside-game choices".to_string(),
                    ));
                };
                if *requested_count > choice.count as usize {
                    return Err(EngineError::InvalidAction(
                        "Selected more copies than are available outside the game".to_string(),
                    ));
                }
            }
            for (sideboard_index, requested_count) in &sideboard_counts {
                let Some(choice) = choices.iter().find(|choice| match &choice.source {
                    OutsideGameChoiceSource::Sideboard {
                        sideboard_index: idx,
                        ..
                    } => idx == sideboard_index,
                    _ => false,
                }) else {
                    return Err(EngineError::InvalidAction(
                        "Selected sideboard slot not in outside-game choices".to_string(),
                    ));
                };
                if *requested_count > choice.count as usize {
                    return Err(EngineError::InvalidAction(
                        "Selected more copies than are available outside the game".to_string(),
                    ));
                }
            }
            for object_id in &exile_seen {
                if !choices.iter().any(|choice| match &choice.source {
                    OutsideGameChoiceSource::FaceUpExile { object_id: oid } => oid == object_id,
                    _ => false,
                }) {
                    return Err(EngineError::InvalidAction(
                        "Selected face-up exile card not in outside-game choices".to_string(),
                    ));
                }
            }
            for pack_slot in &pack_slots_seen {
                if !choices.iter().any(|choice| match &choice.source {
                    OutsideGameChoiceSource::BoosterPack {
                        pack_slot: slot, ..
                    } => slot == pack_slot,
                    _ => false,
                }) {
                    return Err(EngineError::InvalidAction(
                        "Selected booster pack card not in outside-game choices".to_string(),
                    ));
                }
            }
            if !effects::search_outside_game::selection_satisfies_constraint(
                state,
                &choices,
                &selections,
                &constraint,
            ) {
                return Err(EngineError::InvalidAction(
                    "Selected outside-game cards do not satisfy the selection constraint"
                        .to_string(),
                ));
            }

            // CR 400.11b + CR 701.20b + CR 608.2d: Stage 1 reveals the selected
            // outside-game cards without bringing them into the game, then
            // hands the revealed subset to `chooser` (directly when 1 opponent
            // or controller, or via `ChooseFromZoneOpponentChooser` when 2+
            // opponents exist in multiplayer).
            if let crate::types::game_state::OutsideGameChoiceStage::RevealForSubsetChoice {
                chooser,
                choose_count,
            } = stage
            {
                // CR 701.20a: Defense-in-depth — Stage 1 reveals the chosen
                // cards before Stage 2 exposes them publicly.
                if !reveal {
                    return Err(EngineError::InvalidAction(
                        "RevealForSubsetChoice requires reveal: true (CR 701.20a)".to_string(),
                    ));
                }
                let mut revealed_entries: Vec<crate::types::game_state::OutsideGameChoiceEntry> =
                    Vec::with_capacity(selections.len());
                let mut card_names: Vec<String> = Vec::with_capacity(selections.len());
                for selection in &selections {
                    let Some(entry) =
                        effects::search_outside_game::find_choice_entry(&choices, selection)
                    else {
                        return Err(EngineError::InvalidAction(
                            "Selected outside-game card missing from offered choices".to_string(),
                        ));
                    };
                    card_names.push(entry.name.clone());
                    if let OutsideGameChoiceSource::Sideboard {
                        sideboard_index, ..
                    } = entry.source
                    {
                        if let Some(existing) = revealed_entries.iter_mut().find(|existing| {
                            matches!(
                                existing.source,
                                OutsideGameChoiceSource::Sideboard {
                                    sideboard_index: idx,
                                    ..
                                } if idx == sideboard_index
                            )
                        }) {
                            existing.count += 1;
                            continue;
                        }
                    }
                    if let OutsideGameChoiceSource::LimitedBasicLand { land_type, .. } =
                        entry.source
                    {
                        if let Some(existing) = revealed_entries.iter_mut().find(|existing| {
                            matches!(
                                existing.source,
                                OutsideGameChoiceSource::LimitedBasicLand { land_type: lt, .. }
                                    if lt == land_type
                            )
                        }) {
                            existing.count += 1;
                            continue;
                        }
                    }
                    revealed_entries.push(crate::types::game_state::OutsideGameChoiceEntry {
                        source: entry.source.clone(),
                        count: 1,
                        name: entry.name.clone(),
                        max_selectable: None,
                        conflict_keys: Vec::new(),
                    });
                }

                // CR 701.20a + CR 400.11: Reveal outside-game cards by name
                // (empty `card_ids` for sideboard/companion/Limited basic land,
                // matching `open_booster_pack`, plus object IDs for any pre-M10
                // face-up exile cards). Cards remain outside the game (CR 701.20b).
                // Guard non-empty so declining an `up_to` Stage 1 emits no
                // spurious empty `CardsRevealed` event (CR 701.20a).
                if reveal && !revealed_entries.is_empty() {
                    let revealed_ids: Vec<ObjectId> = revealed_entries
                        .iter()
                        .filter_map(|entry| match entry.source {
                            OutsideGameChoiceSource::FaceUpExile { object_id } => Some(object_id),
                            OutsideGameChoiceSource::Sideboard { .. }
                            | OutsideGameChoiceSource::LimitedBasicLand { .. }
                            | OutsideGameChoiceSource::Companion { .. }
                            | OutsideGameChoiceSource::BoosterPack { .. } => None,
                        })
                        .collect();
                    state.last_revealed_ids = revealed_ids.clone();
                    for &card_id in &revealed_ids {
                        state.revealed_cards.insert(card_id);
                    }
                    let occurrences = state.disclosed_occurrences(&revealed_ids);
                    events.push(GameEvent::CardsRevealed {
                        player,
                        occurrences,
                        card_ids: revealed_ids,
                        card_names,
                    });
                } else {
                    state.last_revealed_ids.clear();
                }

                let effective_choose = choose_count.min(selections.len());
                if effective_choose == 0 {
                    let wf = finish_with_continuation(state, player, events);
                    return Ok(action_result_outcome(events, wf));
                }

                match chooser {
                    crate::types::ability::Chooser::Controller
                    | crate::types::ability::Chooser::OwningPlayer => {
                        state.set_waiting_for(WaitingFor::OutsideGameChoice {
                            player,
                            source_id,
                            choices: revealed_entries,
                            count: effective_choose,
                            reveal: false,
                            up_to: false,
                            destination,
                            constraint: crate::types::ability::SearchSelectionConstraint::None,
                            stage: crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset {
                                owner: player,
                            },
                            selection_mode:
                                crate::types::game_state::OutsideGameSelectionMode::Standard,
                        });
                    }
                    crate::types::ability::Chooser::Opponent => {
                        let candidates: Vec<crate::types::player::PlayerId> =
                            super::players::choosable_opponents(state, player)
                                .into_iter()
                                .filter(|&p| super::players::is_alive(state, p))
                                .collect();
                        match candidates.as_slice() {
                            [] => {
                                let wf = finish_with_continuation(state, player, events);
                                return Ok(action_result_outcome(events, wf));
                            }
                            [opponent] => {
                                state.set_waiting_for(WaitingFor::OutsideGameChoice {
                                    player: *opponent,
                                    source_id,
                                    choices: revealed_entries,
                                    count: effective_choose,
                                    reveal: false,
                                    up_to: false,
                                    destination,
                                    constraint:
                                        crate::types::ability::SearchSelectionConstraint::None,
                                    stage: crate::types::game_state::OutsideGameChoiceStage::ChooseRevealedSubset {
                                        owner: player,
                                    },
                                    selection_mode:
                                        crate::types::game_state::OutsideGameSelectionMode::Standard,
                                });
                            }
                            _ => {
                                let subset = crate::types::game_state::PendingOutsideGameSubset {
                                    owner: player,
                                    source_id,
                                    choices: revealed_entries,
                                    count: effective_choose,
                                    destination,
                                };
                                state.set_waiting_for(build_outside_game_subset_opponent_chooser(
                                    player, candidates, subset,
                                ));
                            }
                        }
                    }
                }
                return Ok(action_result_outcome(events, state.waiting_for.clone()));
            }

            // CR 400.11b + CR 108.3b: Materialize chosen cards into the pool
            // owner's destination zone (`delivery_owner` differs from `player`
            // during Stage 2 `ChooseRevealedSubset`).
            let delivery_owner = stage.delivery_owner(player);

            let mut chosen_ids = Vec::new();
            for selection in selections {
                match selection {
                    OutsideGameSelection::Sideboard { sideboard_index } => {
                        let object_id =
                            effects::search_outside_game::put_sideboard_entry_into_game(
                                state,
                                delivery_owner,
                                sideboard_index,
                                destination,
                            )
                            .map_err(|error| EngineError::InvalidAction(format!("{error:?}")))?;
                        chosen_ids.push(object_id);
                    }
                    // CR 400.11b: the pack's card is not in any zone, so it is
                    // materialized from the `CardFace` the choice entry carries
                    // — the same path the sideboard pool uses — rather than
                    // moved through the `ChangeZone` replacement pipeline.
                    OutsideGameSelection::BoosterPack { pack_slot } => {
                        let card = choices
                            .iter()
                            .find_map(|choice| match &choice.source {
                                OutsideGameChoiceSource::BoosterPack {
                                    pack_slot: slot,
                                    card,
                                    ..
                                } if *slot == pack_slot => Some(card.clone()),
                                _ => None,
                            })
                            .ok_or_else(|| {
                                EngineError::InvalidAction(
                                    "Selected booster pack card not in outside-game choices"
                                        .to_string(),
                                )
                            })?;
                        // CR 407.3: the offer already excluded the ante class,
                        // so a refusal here means the selection named a card
                        // that was never selectable — an invalid action, not a
                        // silently dropped card.
                        let object_id = effects::search_outside_game::put_outside_game_face_into(
                            state,
                            delivery_owner,
                            &card,
                            destination,
                        )
                        .ok_or_else(|| {
                            EngineError::InvalidAction(format!(
                                "{} can't be brought into the game from outside the game while \
                                 not playing for ante (CR 407.3)",
                                card.name
                            ))
                        })?;
                        chosen_ids.push(object_id);
                    }
                    // CR 702.139a + CR 400.11b: the revealed companion is brought
                    // into the game from outside it, and is then used up.
                    OutsideGameSelection::Companion => {
                        let object_id = super::companion::bring_revealed_companion_into_game(
                            state,
                            delivery_owner,
                            destination,
                        )?;
                        chosen_ids.push(object_id);
                    }
                    // MTR 7.2 + CR 305.6 + CR 400.11b: materialize a basic
                    // land from the Limited basic-land supply without touching
                    // `deck_pools` or `outside_game_cards_brought_in`.
                    OutsideGameSelection::LimitedBasicLand { land_type } => {
                        let card = choices
                            .iter()
                            .find_map(|choice| match &choice.source {
                                OutsideGameChoiceSource::LimitedBasicLand {
                                    land_type: lt,
                                    card,
                                } if *lt == land_type => Some(card.clone()),
                                _ => None,
                            })
                            .ok_or_else(|| {
                                EngineError::InvalidAction(
                                    "Selected basic land not in outside-game choices".to_string(),
                                )
                            })?;
                        let object_id = effects::search_outside_game::put_outside_game_face_into(
                            state,
                            delivery_owner,
                            &card,
                            destination,
                        )
                        .ok_or_else(|| {
                            EngineError::InvalidAction(format!(
                                "{} can't be brought into the game from outside the game (CR 407.3)",
                                card.name
                            ))
                        })?;
                        chosen_ids.push(object_id);
                    }
                    OutsideGameSelection::FaceUpExile { object_id } => {
                        match effects::search_outside_game::put_face_up_exile_into(
                            state,
                            object_id,
                            destination,
                            source_id,
                            delivery_owner,
                            events,
                        )
                        .map_err(|error| EngineError::InvalidAction(format!("{error:?}")))?
                        {
                            effects::change_zone::ZoneMoveResult::Done => {
                                chosen_ids.push(object_id);
                            }
                            effects::change_zone::ZoneMoveResult::NeedsChoice(choice_player) => {
                                state.set_waiting_for(
                                    super::replacement::replacement_choice_waiting_for(
                                        choice_player,
                                        state,
                                    ),
                                );
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            effects::change_zone::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                        }
                    }
                }
            }

            if reveal {
                state.last_revealed_ids = chosen_ids.clone();
                for &card_id in &chosen_ids {
                    state.revealed_cards.insert(card_id);
                }
                let card_names: Vec<String> = chosen_ids
                    .iter()
                    .filter_map(|id| {
                        state
                            .objects
                            .get(id)
                            .map(effects::search_outside_game::outside_game_object_display_name)
                    })
                    .collect();
                events.push(GameEvent::CardsRevealed {
                    player: delivery_owner,
                    occurrences: state.disclosed_occurrences(&chosen_ids),
                    card_ids: chosen_ids.clone(),
                    card_names,
                });
            } else if stage.choices_are_public() && !chosen_ids.is_empty() {
                // Stage 1 publicly revealed these cards (CR 701.20a). On delivery,
                // the engine records the chosen card's public identity until its
                // next zone change, for every player and unseated spectator,
                // without emitting a duplicate `CardsRevealed` event.
                state.last_revealed_ids = chosen_ids.clone();
                for &card_id in &chosen_ids {
                    state.revealed_cards.insert(card_id);
                }
                state
                    .resolve_and_apply_information(
                        &chosen_ids,
                        ResolvedInformationAudience::Public,
                        ResolvedInformationLifetime::UntilZoneChange,
                        ResolvedInformationEdit::Reveal,
                    )
                    .expect("chosen revealed outside-game cards must be live and distinct");
                let audience: Vec<_> = state.players.iter().map(|player| player.id).collect();
                state.remember_card_identities(audience, &chosen_ids);
            } else {
                state.last_revealed_ids.clear();
            }

            if let Some(frame) = state.active_ability_continuation_frame_mut() {
                frame.pending.chain.set_unpinned_targets(
                    chosen_ids.iter().map(|&id| TargetRef::Object(id)).collect(),
                );
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(
                state,
                delivery_owner,
                events,
            ))
        }
        (
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                up_to,
                constraint,
                reciprocal_role,
                ..
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let valid_count = if up_to {
                chosen.len() <= count
            } else {
                chosen.len() == count
            };
            if !valid_count {
                return Err(EngineError::InvalidAction(format!(
                    "Must select {}{} card(s), got {}",
                    if up_to { "up to " } else { "exactly " },
                    count,
                    chosen.len(),
                )));
            }
            for card_id in &chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not in available set".to_string(),
                    ));
                }
            }
            if chosen.len() != chosen.iter().copied().collect::<HashSet<_>>().len() {
                return Err(EngineError::InvalidAction(
                    "A zone-choice card may be selected only once".to_string(),
                ));
            }
            effects::choose_from_zone::validate_public_answer(state, player, &chosen)
                .map_err(|error| EngineError::InvalidAction(format!("{error:?}")))?;
            // CR 608.2d: a resolution-time object choice is validated against the
            // objects eligible now, not only the candidates stored when the
            // prompt was raised (a player can't choose an illegal option).
            if let Some(current) = effects::open_resolution_object_choice_candidates(state)
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
            {
                if chosen.iter().any(|id| !current.contains(id)) {
                    return Err(EngineError::InvalidAction(
                        "Selected object is no longer eligible for this choice".to_string(),
                    ));
                }
            }
            let mv_reading = effects::choose_from_zone::choose_from_zone_total_mv_reading(state);
            if !effects::choose_from_zone::selection_satisfies_constraint_with_mv_reading(
                state,
                &chosen,
                constraint.as_ref(),
                mv_reading,
            ) {
                return Err(EngineError::InvalidAction(
                    "Selected cards do not satisfy the tracked-set choice constraint".to_string(),
                ));
            }

            if matches!(reciprocal_role, Some(ReciprocalZoneChoiceRole::Produce)) {
                let first = *chosen.first().ok_or_else(|| {
                    EngineError::InvalidAction(
                        "reciprocal producer requires one selected card".to_string(),
                    )
                })?;
                let owner = state
                    .objects
                    .get(&first)
                    .map(|object| object.owner)
                    .ok_or_else(|| {
                        EngineError::InvalidAction(
                            "reciprocal producer selected a missing card".to_string(),
                        )
                    })?;
                effects::bind_reciprocal_consumer_from_producer(state, owner, first)
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                let consumer = state
                    .active_ability_continuation()
                    .ok_or_else(|| {
                        EngineError::InvalidAction(
                            "bound reciprocal consumer disappeared".to_string(),
                        )
                    })?
                    .chain
                    .as_ref()
                    .clone();
                effects::choose_from_zone::resolve_with_choosing_player(
                    state, &consumer, owner, events,
                )
                .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            if matches!(reciprocal_role, Some(ReciprocalZoneChoiceRole::Consume)) {
                effects::complete_reciprocal_consume_selection(state, player, chosen, events)
                    .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            let unchosen: Vec<_> = cards
                .iter()
                .filter(|id| !chosen.contains(id))
                .copied()
                .collect();
            let priority_player = state
                .active_ability_continuation()
                .map(|cont| cont.chain.controller)
                .unwrap_or(player);
            set_priority(state, priority_player);
            // CR 101.4 + CR 608.2c: A per-player `ChooseFromZone { EachPlayer }`
            // iteration does NOT partition this player's pick into the
            // continuation's target slots — each pick is accumulated into the
            // chain's tracked set by `drain_active_per_player_zone_choice`, and
            // the continuation ("put those cards onto the battlefield") reads
            // that tracked set. Hand the choice straight to the drain so it can
            // accumulate and prompt the next player (Breach the Multiverse).
            if state.active_per_player_zone_choice().is_some() {
                let ability = state
                    .active_per_player_zone_choice()
                    .map(|frame| frame.ability.as_ref().clone())
                    .expect("the active per-player frame was just read");
                effects::choose_from_zone::drain_active_per_player_zone_choice(
                    state,
                    Some((player, &chosen)),
                    events,
                );
                // Only after every player has been chosen for (the drain leaves
                // no pending iteration and is no longer waiting on a choice)
                // does the parked continuation run — with priority on a player
                // still in the game (CR 800.4j).
                if state.active_per_player_zone_choice().is_none() {
                    effects::choose_from_zone::settle_finished_per_player_iteration(
                        state, &ability, events,
                    )
                    .expect("a settled zone choice must resume its continuation");
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 608.2c + CR 105.1 / CR 205.2a: A per-category-member
            // `Effect::ForEachCategoryExile` iteration accumulates each pick into
            // the chain's tracked set and prompts the next member, exactly like
            // the per-player path (Sanar, Portent of Calamity). The continuation
            // ("from among them" / "put the rest …") reads that tracked set.
            if state.active_per_category_zone_choice().is_some() {
                match effects::choose_from_zone::drain_active_per_category_zone_choice(
                    state, &chosen, events,
                ) {
                    crate::game::zone_pipeline::BatchMoveResult::Done => {}
                    crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                }
                super::engine::resume_pending_continuation_if_priority(state, events)
                    .expect("a settled zone choice must resume its continuation");
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            // CR 115.10a + CR 608.2d: this answer selects only a sticker
            // recipient. It is neither a partition nor a completed placement.
            let sticker_recipient = state
                .active_ability_continuation()
                .filter(|cont| {
                    matches!(cont.chain.effect, Effect::PutSticker { .. })
                        && effects::awaits_resolution_object_choice(&cont.chain)
                })
                .and_then(|_| chosen.first())
                .and_then(|id| {
                    state.objects.get(id).map(|object| {
                        (
                            *id,
                            crate::types::identifiers::ObjectIncarnationRef::of(
                                *id,
                                object.incarnation,
                            ),
                        )
                    })
                });
            // CR 608.2c: When the parked continuation consumes the chain's
            // tracked set (a `GrantCastingPermission { target: TrackedSet }` /
            // any `TrackedSet`-referencing downstream effect — e.g. End-Blaze
            // Epiphany's "choose a card exiled this way … you may play that
            // card"), the interactive choose is the producer of that set, so the
            // chosen cards must be published as the fresh tracked set the
            // continuation reads. This mirrors the per-player drain
            // (`publish_fresh_tracked_set`) and the random-choose path
            // (`apply_parent_chain_context`); without it the grant's
            // `TrackedSet(0)` sentinel binds to a stale/empty set and the
            // permission lands nowhere. Gated on the continuation actually
            // referencing a tracked set so non-consuming continuations
            // (partition sub-abilities reading `ParentTarget`) are unaffected.
            // A head that resumes with this pick as its own object publishes its
            // result itself (`resolution_choice_head_publishes_on_resume`), so
            // the answer leaves the chain's set to it.
            let continuation_consumes_tracked_set =
                state.active_ability_continuation().is_some_and(|cont| {
                    effects::chain_references_tracked_set(&cont.chain)
                        && !effects::resolution_choice_head_publishes_on_resume(&cont.chain)
                        && sticker_recipient.is_none()
                        // CR 608.2c: when the continuation ALSO takes the pick
                        // by target, its set reference names an earlier
                        // population (Marionette's sweep reads the reveal
                        // set), so the pick must not be fresh-published over
                        // it — the pick travels by target regardless.
                        && !effects::chain_takes_pick_by_target(&cont.chain)
                });
            if continuation_consumes_tracked_set {
                // CR 608.2d + CR 608.2c: stamp the pick with the choice cause
                // so a cause-bound reader sees the chosen members and nothing
                // a producing-head postlude unions into the chain set later
                // (Stinging Study's drawn cards). Invisible to every existing
                // consumer: `None` readers admit stamped members exactly as
                // today, every `Some(C)` reader still excludes them, and only
                // the commander gate's rewrite reads `Some(Chosen)`.
                effects::publish_fresh_tracked_set_with_causes(
                    state,
                    chosen.clone(),
                    Some(crate::types::ability::ThisWayCause::Chosen),
                );
            }
            // CR 608.2c + CR 608.2d: A counter-kind choice first selects the
            // object whose counters define the legal kinds. Preserve that
            // object's exact public snapshot on the continuation so later
            // "each other ..." text can exclude it without conflating it with
            // the spell's source or a separately declared downstream target.
            let counter_kind_choice = state
                .active_ability_continuation()
                .filter(|cont| {
                    matches!(
                        cont.chain.effect,
                        crate::types::ability::Effect::ChooseCounterKind { .. }
                    )
                })
                .and_then(|_| chosen.first())
                .and_then(|id| {
                    state.objects.get(id).map(|object| {
                        crate::types::ability::CostPaidObjectSnapshot::capture(
                            object,
                            object.snapshot_for_mana_spent(),
                        )
                    })
                });
            // CR 608.2c + CR 609.3 + CR 700.2: The zone-partition complement is
            // an authoritative, completed result — including when it is EMPTY.
            // An empty `Vec<TargetRef>` cannot say that: it reads identically to
            // "no targets assigned yet", which every downstream inheritance seam
            // treats as an invitation to fall back to the CHOSEN half. Record the
            // empty complement in the same vocabulary the forward-result seam
            // uses (`SpellContext::forwarded_result_context`, where `None` means
            // "no producer ran in this resolution" and `Some([])` means "a
            // producer ran and produced nothing"), so a continuation instruction
            // that needs the complement does as much as possible — nothing —
            // instead of naming the chosen card. Only the empty case is
            // recorded: a non-empty complement already states its own binding
            // through `targets`.
            let empty_complement_binding = unchosen
                .is_empty()
                .then(|| Box::new(ForwardedResultContext::from_object_ids(state, &unchosen)));
            // CR 608.2c + CR 609.3: the same vocabulary keeps a cast window's
            // EMPTY batch (every card exiled this way left the game with a
            // departed player before the choice was made) apart from a window
            // with no batch restriction, which an empty member pool also reads as.
            let empty_batch_binding = cards
                .is_empty()
                .then(|| Box::new(ForwardedResultContext::from_object_ids(state, &cards)));
            if let Some(frame) = state.active_ability_continuation_frame_mut() {
                let cont = &mut frame.pending;
                if cont.chain.effect.specified_copy_target()
                    == Some(crate::types::ability::CopyTargetReferent::LastCreated)
                {
                    let [id] = chosen.as_slice() else {
                        return Err(EngineError::InvalidAction(
                            "Expected one copy destination".into(),
                        ));
                    };
                    effects::bind_copy_destination(&mut cont.chain, *id);
                } else if let Some((id, pin)) = sticker_recipient {
                    effects::stickers::bind_recipient(&mut cont.chain, id, pin);
                } else if let Some(snapshot) = counter_kind_choice {
                    if let crate::types::ability::Effect::ChooseCounterKind { target, .. } =
                        &mut cont.chain.effect
                    {
                        *target = crate::types::ability::TargetFilter::SpecificObject {
                            id: snapshot.object_id,
                        };
                    }
                    cont.chain.set_effect_context_object_recursive(snapshot);
                } else {
                    cont.chain.set_unpinned_targets(
                        chosen.iter().map(|&id| TargetRef::Object(id)).collect(),
                    );
                }
                // CR 607.2a + CR 608.2g: A `FreeCastFromZones` continuation
                // over "the other cards exiled this way" (Plargg and Nassari)
                // must confine its offer to THIS resolution's exile batch. The
                // choose's offered pool (`cards`) IS that typed, concrete
                // batch — it was derived from the chain's tracked set the
                // exile clause published within this resolution — so forward
                // the FULL pool (not just `chosen`) as the window head's
                // object targets; the resolver reads them as its member pool
                // and intersects the exile-zone scan with it BEFORE the
                // filter's `Not(InTrackedSet)` chosen-card exclusion. Without
                // this, `ExiledBySource` alone reads the source's complete
                // live linked-exile ledger and a linked nonland card left in
                // exile by a PREVIOUS resolution would be wrongly offered. The
                // window never reads `ParentTarget`, so overriding the generic
                // `targets = chosen` forward is safe for this head.
                if matches!(
                    cont.chain.effect,
                    crate::types::ability::Effect::FreeCastFromZones { .. }
                ) {
                    cont.chain.set_unpinned_targets(
                        cards.iter().map(|&id| TargetRef::Object(id)).collect(),
                    );
                    if let Some(binding) = empty_batch_binding {
                        cont.chain.context.forwarded_result_context = Some(binding);
                    }
                }
                // CR 700.2 + CR 608.2c: The "unchosen" partition is forwarded
                // to the sub-ability ONLY for the zone-partition pattern
                // (`ChooseFromZone`: chosen cards go one place, the rest go
                // another). A counter-placement continuation (Bolster keyword
                // action; Gluntch's "they put counters on a creature they
                // control") is NOT a partition — its `sub_ability` is an
                // independent trailing clause (e.g. the next `Choose`) and
                // must not have the non-picked objects forced into its target
                // list. Neither is a parked untargeted `TargetOnly` chooser
                // ("choose a creature you control", CR 115.10a): the pick is
                // the whole choice, and the unchosen candidates are not "the
                // rest". A sticker-recipient answer selects only that
                // recipient, so it forwards nothing either. Gate the forward
                // on the continuation's own effect.
                // CR 608.2c: a head that forwards its result
                // (`forward_result`) hands its sub the objects IT moved — the
                // sub is a further step of that instruction acting on the pick
                // (assimilate's "It's a Borg artifact creature" after the move,
                // Gift of Perfection), not the other half of a partition, so
                // the unchosen complement must not be forced onto it.
                let is_partition = continuation_forwards_unchosen_complement(&cont.chain)
                    && !cont.chain.forward_result
                    && sticker_recipient.is_none();
                if is_partition {
                    if let Some(ref mut next_sub) = cont.chain.sub_ability {
                        // CR 707.12a: A `CastCopyOfCard` continuation casts the
                        // copies the player selected ("may cast" is decided
                        // individually per copy), never the ones declined. It is
                        // the buried consumer of a copy-cast choice whose
                        // continuation head is an unrelated prepended sibling
                        // (Mizzix's Mastery's "Exile Mizzix's Mastery"
                        // self-exile), so forcing the un-selected copies onto it
                        // as a partition would cast exactly the copies the player
                        // declined — declining every copy (empty selection) would
                        // otherwise re-derive and cast the whole exiled set. The
                        // chosen copies still reach it by inheriting the head's
                        // `targets` (set to `chosen` above) down the chain.
                        // CR 608.2c: a sub that reads a tracked set computes its
                        // own population (Dance, Pathetic Marionette's sweep
                        // reads the reveal set minus the pick via
                        // `DistinctFrom`) — forcing the offered-pool
                        // complement onto its targets would bind the wrong
                        // population (a filtered pool's complement omits
                        // un-offered members) AND clobber the pick
                        // inheritance its exclusion reads. Skip the forward;
                        // the sub keeps the inherited pick targets. A sub whose
                        // own target IS the bare set ("exile the other" — Karn,
                        // Scion of Urza) computes nothing: the complement is
                        // exactly its referent, so it still takes the forward.
                        let sub_computes_own_population =
                            effects::ability_node_references_tracked_set(next_sub)
                                && !matches!(
                                    next_sub.effect.target_filter(),
                                    Some(crate::types::ability::TargetFilter::TrackedSet { .. })
                                );
                        if !matches!(
                            next_sub.effect,
                            crate::types::ability::Effect::CastCopyOfCard { .. }
                        ) && !sub_computes_own_population
                        {
                            next_sub.set_unpinned_targets(
                                unchosen.iter().map(|&id| TargetRef::Object(id)).collect(),
                            );
                            // CR 608.2c + CR 609.3: hand the sub the completed
                            // empty complement so it is bound to nothing rather
                            // than left unbound. `resolve_chain_body` reads this
                            // marker before any inheritance seam can substitute
                            // the chosen half (or the ability source) for the
                            // complement that does not exist.
                            if let Some(binding) = empty_complement_binding {
                                next_sub.context.forwarded_result_context = Some(binding);
                            }
                        }
                    }
                }
            }
            // CR 608.2: Restore the paused resolution's trigger context (captured
            // at the `ChooseFromZone` raise) so an `EventContextAmount` ("that
            // many") sub_ability reads the triggering event's amount — Amy Pond:
            // "choose a suspended card you own and remove that many time counters
            // from it". Save/restore (not a bare clear) keeps this re-entrant: a
            // nested `ChooseFromZone` in the drained continuation re-captures, and
            // the `prev` values are restored after the inner drain, leaving no
            // stale leak past the action boundary. Mirrors
            // `WaitingFor::ChooseObjectsSelection` and the
            // optional-effect frame trigger-context round-trip.
            let prev_trigger_event = state.current_trigger_event.clone();
            let prev_trigger_match_count = state.current_trigger_match_count;
            let prev_damage_total = state.current_trigger_damage_total;
            let prev_die_result = state.die_result_this_resolution;
            if let Some(ctx) = state
                .active_ability_continuation_frame_mut()
                .and_then(|frame| frame.choose_zone_trigger_context.take())
            {
                state.current_trigger_event = ctx.event;
                state.current_trigger_match_count = ctx.match_count;
                state.current_trigger_damage_total = ctx.damage_total;
                state.die_result_this_resolution = ctx.die_result;
            }
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled zone choice must resume its continuation");
            state.current_trigger_event = prev_trigger_event;
            state.current_trigger_match_count = prev_trigger_match_count;
            state.current_trigger_damage_total = prev_damage_total;
            state.die_result_this_resolution = prev_die_result;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::ChooseOneOfBranch {
                player,
                controller,
                source_id,
                branches,
                branch_descriptions: _,
                parent_occurrences,
                context,
                continuation,
                replacement_applied,
                remaining_players,
                trigger_context,
            },
            GameAction::ChooseBranch { index },
        ) => {
            // CR 614.6 + CR 616.1: a branch answer to a parked token substitute
            // applies the substitute to its decider's part of the event; any
            // other branch choice resolves as before.
            if super::replacement::parked_token_substitute(
                state,
                source_id,
                crate::types::game_state::TokenSubstituteChoice::Branch,
            ) {
                if index >= branches.len() {
                    return Err(EngineError::InvalidAction(format!(
                        "branch index {index} is outside 0..{}",
                        branches.len()
                    )));
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    super::engine_replacement::resume_token_substitute(
                        state,
                        super::replacement::TokenSubstituteAnswer::Branch(index),
                        events,
                    )?,
                ));
            }
            set_priority(state, player);
            // Computed before `branches` moves into the selection: the exact
            // predicate the enters-counter capture keys on.
            let replays_enters_counter_capture =
                crate::game::engine_replacement::is_enters_counter_choice(&branches);
            effects::choose_one_of::resolve_branch(
                state,
                effects::choose_one_of::BranchSelection {
                    player,
                    controller,
                    source_id,
                    branches,
                    parent_occurrences,
                    context,
                    continuation,
                    replacement_applied,
                    remaining_players,
                    trigger_context,
                    index,
                },
                events,
            )
            .map_err(|err| EngineError::InvalidAction(err.to_string()))?;
            // CR 614.12a: For an "enters with your choice of counter" replacement
            // (Denry Klin), the entering permanent's battlefield-entry ZoneChanged
            // event was deferred into `state.deferred_entry_events` by the ETB-
            // replacement capture in `engine_replacement.rs` so observers don't
            // fire before the choice is made. Now that `resolve_branch` has folded
            // the chosen counter onto the still-entering permanent, replay the
            // deferred entry into the next priority's batch so ETB observers see
            // the counter as the permanent enters (pre-entry per CR 614.12a, not
            // a post-entry counter add).
            //
            // CR 614.12a: replay only the enters-with-your-choice-of-counter
            // capture's park (`is_enters_counter_choice`, Denry Klin).
            // `deferred_entry_events` is also written by the as-enters
            // continuation bracket (`EntryContinuationParking`, CR 603.6d). A
            // park for any other `ChooseOneOf` continuation is collected by its
            // logical owner's resume or by the settled-entry release, not here,
            // and so is another entrant's park, which this replay leaves alone.
            if replays_enters_counter_capture {
                crate::game::engine_replacement::collect_deferred_entry_replay(state, source_id);
            }
            // CR 608.2c + CR 122.1: advance any paused resolution chain after the
            // branch resolves. This is the standard post-resolution step every
            // sibling choice handler runs. It no-ops when no `pending_continuation`
            // / a repeat-for frame exists (each drain block is guarded by
            // `if let Some(..) = ..take()`), so it is safe for existing `ChooseOneOf`
            // consumers and for the deferred-entry replay above (mutually exclusive
            // slots). Required so a `repeat_for: DistinctCounterKindsAmong` loop
            // paused on `ChooseOneOfBranch` advances past the first counter kind to
            // prompt for each remaining kind (Bribe Taker).
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled branch choice must resume its continuation");
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::DiscardToHandSize {
                player,
                count,
                cards,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            if count == 0
                && (super::players::is_alive(state, player)
                    || state.pending_cleanup_discards.is_none())
            {
                return Err(EngineError::InvalidAction(
                    "No external zero-count cleanup answer".into(),
                ));
            }
            if chosen.len() != count {
                return Err(EngineError::InvalidAction(format!(
                    "Must discard exactly {} card(s), got {}",
                    count,
                    chosen.len()
                )));
            }
            for (index, card_id) in chosen.iter().enumerate() {
                if !cards.contains(card_id)
                    || chosen[..index].contains(card_id)
                    || !state
                        .players
                        .iter()
                        .any(|p| p.id == player && p.hand.contains(card_id))
                    || !state
                        .objects
                        .get(card_id)
                        .is_some_and(|o| o.owner == player && o.zone == Zone::Hand)
                {
                    return Err(EngineError::InvalidAction(
                        "Select distinct cards from the current owner hand".to_string(),
                    ));
                }
            }

            let event_start = events.len();
            if turns::finish_cleanup_discard(state, player, &chosen, events) {
                return Ok(action_result_outcome(events, state.waiting_for.clone()));
            }

            // CR 514.3a + CR 603.3 + CR 117.5: cleanup-discard events must pass
            // through the ordinary SBA/trigger settlement before cleanup can end.
            // Synchronize the provisional priority first: this is the authority
            // that normalizes legacy waiting states and derives the authorized
            // priority submitter under turn control.
            let provisional_cleanup_priority = WaitingFor::Priority {
                player: super::engine::living_priority_seat(state),
            };
            public_state::sync_waiting_for(state, &provisional_cleanup_priority);
            let settled = engine_priority::run_post_action_pipeline_from(
                state,
                events,
                event_start,
                &provisional_cleanup_priority,
                false, // skip_trigger_scan
                false, // skip_deferred_trigger_drain
            )?;
            advance_after_cleanup_settlement(state, events, &settled);

            // The suffix pipeline above already processed this action's discard
            // events, including persistent delayed triggers. Return the completed
            // action rather than entering apply_action's outer full-buffer pipeline,
            // which would otherwise scan those discard events a second time.
            return Ok(action_result_outcome(events, state.waiting_for.clone()));
        }
        (
            WaitingFor::ConniveDiscard {
                player,
                conniver,
                source_id: _,
                cards,
                count,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            if chosen.len() != count {
                return Err(EngineError::InvalidAction(format!(
                    "Must discard exactly {} card(s), got {}",
                    count,
                    chosen.len()
                )));
            }

            let current_hand: std::collections::HashSet<ObjectId> = state
                .players
                .iter()
                .find(|candidate| candidate.id == player)
                .map(|candidate| candidate.hand.iter().copied().collect())
                .unwrap_or_default();

            for card_id in &chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not from connive draw".to_string(),
                    ));
                }
                if !current_hand.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Card no longer in hand".to_string(),
                    ));
                }
            }

            let Some(nonland_count) =
                effects::connive::discard_all_and_count_nonlands(state, &chosen, player, events)
            else {
                return Ok(action_result_outcome(events, state.waiting_for.clone()));
            };

            effects::connive::add_connive_counters(state, &conniver, nonland_count, events);
            // CR 701.50f + CR 701.50b: the EffectResolved carries the CONNIVER's
            // id (LKI if it left the battlefield) so "whenever a creature you
            // control connives" matches the conniving permanent, not the source.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Connive,
                source_id: conniver.object_id(),
                subject: Some(Box::new(conniver.snapshot)),
            });
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                source_id,
                effect_kind,
                up_to,
                min_count,
                unless_filter,
                discard_frame,
                occurrence_owner,
                noun,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            let unless_satisfied = unless_filter.as_ref().is_some_and(|filter| {
                chosen.len() == 1
                    && chosen.iter().all(|&card_id| {
                        crate::game::filter::matches_target_filter(
                            state,
                            card_id,
                            filter,
                            &crate::game::filter::FilterContext::from_source(state, source_id),
                        )
                    })
            });

            if !unless_satisfied {
                if up_to && chosen.len() > count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must discard at most {} card(s), got {}",
                        count,
                        chosen.len()
                    )));
                }
                // "Discard one or more" (card text) requires at least
                // `min_count` cards. A floor is only emitted by the quantifier
                // arm, which never carries an `unless_filter`, so the two never
                // co-occur.
                if up_to && chosen.len() < min_count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must discard at least {} card(s), got {}",
                        min_count,
                        chosen.len()
                    )));
                }
                if !up_to && chosen.len() != count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must discard exactly {} card(s), got {}",
                        count,
                        chosen.len()
                    )));
                }
            }

            // CR 608.2d: A resolving player can't choose one eligible card
            // more than once to satisfy a multi-card discard selection.
            let unique_chosen: HashSet<ObjectId> = chosen.iter().copied().collect();
            if unique_chosen.len() != chosen.len() {
                return Err(EngineError::InvalidAction(
                    "Selected cards must be distinct".to_string(),
                ));
            }
            let current_hand: std::collections::HashSet<ObjectId> = state
                .players
                .iter()
                .find(|candidate| candidate.id == player)
                .map(|candidate| candidate.hand.iter().copied().collect())
                .unwrap_or_default();

            for card_id in &chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not in eligible set".to_string(),
                    ));
                }
                if !current_hand.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Card no longer in hand".to_string(),
                    ));
                }
            }

            // CR 101.4 + CR 101.4a: when several players discard for one
            // instruction, each chooses (the pick staying in hand, unrevealed)
            // before any chosen card is discarded. CR 608.2c: only the carrier
            // of this prompt's own instruction collects the answer.
            if effects::scoped_discard::carrier_collects_discard(state, source_id) {
                match effects::scoped_discard::advance_pending_player_scope_discard_choice(
                    state, player, &chosen, events,
                )
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                {
                    effects::scoped_discard::PendingPlayerScopeDiscardOutcome::WaitingForNextChoice
                    | effects::scoped_discard::PendingPlayerScopeDiscardOutcome::PausedForReplacement => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    effects::scoped_discard::PendingPlayerScopeDiscardOutcome::Completed {
                        events_before,
                        events_after,
                    } => {
                        // CR 117.3b: the resolution finished; the active player
                        // receives priority once the continuation has drained.
                        set_priority(state, state.active_player);
                        resume_with_error_propagation(state, events)?;
                        if let Some(outcome) = batch_or_drain_observer_triggers(
                            state,
                            events,
                            events_before,
                            events_after,
                            false,
                        ) {
                            return Ok(outcome);
                        }
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                }
            }

            let chosen_refs = chosen
                .iter()
                .filter_map(|id| state.objects.get(id))
                .map(crate::types::identifiers::ObjectIncarnationRef::from_object)
                .collect::<Vec<_>>();

            let events_before_effect = events.len();
            for (index, &card_id) in chosen.iter().enumerate() {
                if let effects::discard::DiscardOutcome::NeedsReplacementChoice(choice_player) =
                    effects::discard::discard_caused_by_effect_with_source_and_frame(
                        state,
                        card_id,
                        player,
                        Some(source_id),
                        discard_frame,
                        events,
                    )
                {
                    state.set_waiting_for(super::replacement::replacement_choice_waiting_for(
                        choice_player,
                        state,
                    ));
                    state.pending_discard_batch = Some(Box::new(
                        crate::types::game_state::PendingDiscardBatch {
                            player,
                            cursor: crate::types::game_state::DiscardBatchCursor::Ordered {
                                remaining: chosen_refs[index + 1..].to_vec(),
                            },
                            completion:
                                crate::types::game_state::PendingDiscardBatchCompletion::DiscardChoice {
                                    chosen: chosen_refs,
                                },
                            source_id,
                            effect_kind,
                            paused_card: crate::types::identifiers::ObjectIncarnationRef::of(
                                card_id,
                                state.objects[&card_id].incarnation,
                            ),
                            discard_frame,
                            // CR 701.9a: a resolving effect's discard choice.
                            cause: crate::types::game_state::DiscardCause::Effect,
                            fan_out: None,
                            preceding_events: events[events_before_effect..].to_vec(),
                            // CR 608.2f + CR 603.2c: the owner latched when
                            // the prompt was raised. A standalone instruction
                            // holds the cards already discarded through this
                            // and any later pause, and its completion queues
                            // every selected card as one occurrence.
                            occurrence_owner,
                            // CR 701.9c: the noun latched when the prompt
                            // was raised; the batch's completion counts by it.
                            noun,
                        },
                    ));
                    super::triggers::defer_observer_triggers_for_paused_choice(
                        state,
                        events,
                        events_before_effect,
                    );
                    return Ok(action_result_outcome(events, state.waiting_for.clone()));
                }
            }
            let events_after_move = events.len();

            let is_may_cost_discard = state
                .pending_replacement
                .as_ref()
                .is_some_and(|pending| pending.may_cost_paid);
            if effects::is_discard_effect_kind(effect_kind) && !is_may_cost_discard {
                if matches!(
                    occurrence_owner,
                    Some(crate::types::game_state::DiscardOccurrenceOwner::EnclosingAction)
                ) {
                    effects::settle_discard_result_for_player_scope_seat(
                        state,
                        source_id,
                        player,
                        &events[events_before_effect..],
                    );
                } else {
                    effects::settle_discard_result(
                        state,
                        source_id,
                        &events[events_before_effect..],
                    );
                }
            } else {
                state.supersede_discard_zone_change_ledger();
            }
            let completion =
                crate::types::game_state::PendingDiscardBatchCompletion::DiscardChoice {
                    chosen: chosen_refs,
                };
            // The synchronous answer has no later count install, so the
            // completion's own count write stands; its return is only for the
            // parked drain (`drain_pending_discard_batch`).
            let _ = effects::finalize_discard_choice_completion(
                state,
                &completion,
                noun.as_ref(),
                source_id,
                discard_frame,
                &events[events_before_effect..],
            );
            events.push(GameEvent::EffectResolved {
                kind: effect_kind,
                source_id,
                subject: None,
            });

            // CR 614.12a: this `DiscardChoice` was the interactive payment of an
            // optional `MayCost` replacement's accept (e.g. Mox Diamond's
            // "discard a land card" with multiple eligible lands). The cost is
            // now paid, so resume the parked replacement with the accept index —
            // `continue_replacement` sees `may_cost_paid: true`, pays any
            // `may_cost_remaining`, and finishes entering the permanent. This
            // runs instead of the ordinary continuation drain (there is no
            // `Effect::PayCost` chain behind a replacement-originated discard).
            if is_may_cost_discard {
                let waiting_for =
                    super::engine_replacement::handle_replacement_choice(state, 0, events)?;
                if let Some(outcome) = batch_or_drain_observer_triggers(
                    state,
                    events,
                    events_before_effect,
                    events_after_move,
                    false,
                ) {
                    return Ok(outcome);
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }

            let waiting_for = finish_with_continuation(state, player, events);

            // CR 603.2c: each opponent's discard is a separate occurrence of a
            // `Discarded`-mode trigger event. The resolution-choice dispatch
            // path does not call `run_post_action_pipeline` for a non-settled
            // action, so batch this discard's observer triggers (Waste Not,
            // Megrim, Bone Miser) across the `DiscardChoice` pause — exactly
            // as the `Sacrifice` branch does for dies-triggers.
            //
            // CR 608.2c: A sequential continuation stashed behind this interactive
            // discard (e.g. Shorikai's "then create a Pilot creature token")
            // emits ZoneChanged/TokenCreated during `finish_with_continuation`.
            // Collect BOTH the discard slice and the continuation slice into
            // `deferred_triggers` before the pipeline's one placement — the discard
            // slice must stay bounded to the move itself, but an early drain after only the
            // discard slice would return `WaitingForWithInlineTriggers` and skip
            // the continuation slice entirely (issue #4245).
            // CR 601.2h + CR 603.3: a live announcement takes custody of the span
            // it owns; only the rest is collected here.
            let owned = super::announcement_triggers::take_inline_trigger_span(
                state,
                events,
                events_before_effect,
            );
            let announced = owned.is_empty() && owned.end < events.len();
            for (start, end) in [
                (events_before_effect, events_after_move.min(owned.end)),
                (events_after_move, owned.end),
            ] {
                super::triggers::collect_answer_ordinary_observers_matching(
                    state,
                    events,
                    start..end,
                    |_, _| true,
                );
            }

            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                if announced {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
                }
                return Ok(ResolutionChoiceOutcome::WaitingForWithInlineTriggers(
                    waiting_for,
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        (
            WaitingFor::HeroEventChoice {
                player,
                event: kind,
                event_id,
                cards,
                count,
                up_to,
                min,
                remaining_heroes,
                answers,
                copies_pending,
                fired_baxters,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // Turtle Team-Up hero-choice answer: count + distinctness + offer
            // membership, mirroring DiscardChoice. No zone-freshness check —
            // answers don't apply until the queue drains, so nothing moves
            // between the prompt and the answer; membership in the frozen
            // offer suffices.
            if up_to && chosen.len() > count {
                return Err(EngineError::InvalidAction(format!(
                    "Must choose at most {} card(s), got {}",
                    count,
                    chosen.len()
                )));
            }
            if up_to && chosen.len() < min {
                return Err(EngineError::InvalidAction(format!(
                    "Must choose at least {} card(s), got {}",
                    min,
                    chosen.len()
                )));
            }
            if !up_to && chosen.len() != count {
                return Err(EngineError::InvalidAction(format!(
                    "Must choose exactly {} card(s), got {}",
                    count,
                    chosen.len()
                )));
            }
            let unique_chosen: HashSet<ObjectId> = chosen.iter().copied().collect();
            if unique_chosen.len() != chosen.len() {
                return Err(EngineError::InvalidAction(
                    "Selected cards must be distinct".to_string(),
                ));
            }
            for card_id in &chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not in eligible set".to_string(),
                    ));
                }
            }

            // The Boss seat owns the resolving Event (Events are never owned
            // by a hero), so ownership re-derives the seat for application.
            let Some(horde) = state.objects.get(&event_id).map(|o| o.owner) else {
                return Err(EngineError::InvalidAction(
                    "Hero-event source left the game".to_string(),
                ));
            };

            let events_before_effect = events.len();
            let progress = super::boss::answer_hero_event_choice(
                state,
                horde,
                event_id,
                kind,
                player,
                chosen,
                remaining_heroes,
                answers,
                fired_baxters,
                copies_pending,
                events,
            );
            if matches!(progress, super::boss::HeroEventProgress::Prompted) {
                return Ok(action_result_outcome(events, state.waiting_for.clone()));
            }
            let events_after_move = events.len();

            // The Event was the Horde's action, so priority returns to the
            // active player (not the answering hero) — the post-spell shape —
            // and any parked chain behind the prompt (Savanti's trigger rest)
            // resumes through the continuation drain.
            let active = state.active_player;
            let waiting_for = finish_with_continuation(state, active, events);

            let owned = super::announcement_triggers::take_inline_trigger_span(
                state,
                events,
                events_before_effect,
            );
            for span in [
                owned.start..events_after_move.min(owned.end),
                events_after_move..owned.end,
            ] {
                super::triggers::collect_answer_ordinary_observers_matching(
                    state,
                    events,
                    span,
                    |_, _| true,
                );
            }

            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                if let Some(wf) = super::triggers::drain_deferred_trigger_queue(state, events) {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(wf));
                }
                return Ok(ResolutionChoiceOutcome::WaitingForWithInlineTriggers(
                    waiting_for,
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        (
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                prior_choices: _,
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
                face_down_profile,
                with_entry_effect,
                enter_with_counters,
                conditional_enter_with_counters,
                count_param,
                library_position,
                library_shuffle,
                mass_library_order,
                is_cost_payment,
                enters_modified_if,
                duration,
                performed_by,
                // The prompt-owned scope is retired by replacing
                // `waiting_for`; the answer path does not read it.
                privacy_zones: _,
                entry_withheld: _,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            // CR 603.2c + CR 608.2c: the first event this answer produces. A departure
            // that settles this prompt (`settle_player_scope_sacrifice_after_departure`)
            // hands in a buffer that already holds its own events. Departure collection
            // owns them: a concession collects them before this answer, and a
            // caller-owned departure collects them at its own boundary.
            let answer_events_start = events.len();
            let legacy_optional_attach_empty = chosen.is_empty()
                && matches!(effect_kind, EffectKind::Attach)
                && !up_to
                && min_count == 1
                && count == 1
                && state.active_ability_continuation().is_some_and(|cont| {
                    cont.chain.targeting_is_optional()
                        && matches!(&cont.chain.effect, Effect::Attach { .. })
                });

            if up_to {
                if chosen.len() < min_count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must select at least {} card(s), got {}",
                        min_count,
                        chosen.len()
                    )));
                }
                if chosen.len() > count {
                    return Err(EngineError::InvalidAction(format!(
                        "Must select at most {} card(s), got {}",
                        count,
                        chosen.len()
                    )));
                }
            } else if !legacy_optional_attach_empty && chosen.len() != count {
                return Err(EngineError::InvalidAction(format!(
                    "Must select exactly {} card(s), got {}",
                    count,
                    chosen.len()
                )));
            }

            // CR 608.2d: A resolving player can't choose an illegal option.
            // Choosing one eligible card more than once is not a legal
            // selection of distinct cards for this effect.
            let unique_chosen: HashSet<ObjectId> = chosen.iter().copied().collect();
            if unique_chosen.len() != chosen.len() {
                return Err(EngineError::InvalidAction(
                    "Selected cards must be distinct".to_string(),
                ));
            }

            let typed_mass_library_order_is_current =
                mass_library_order.as_ref().is_some_and(|batch| {
                    mass_library_order_batch_is_current(state, player, &cards, batch)
                });
            let legacy_mass_library_order_is_current = mass_library_order.is_none()
                && legacy_mass_library_order_prompt_is_current(
                    state,
                    player,
                    &cards,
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
                    face_down_profile.as_ref(),
                    &enter_with_counters,
                    &conditional_enter_with_counters,
                    count_param,
                    library_position.as_ref(),
                    is_cost_payment,
                    enters_modified_if.as_ref(),
                    track_exiled_by_source,
                    duration.as_ref(),
                );
            if mass_library_order.is_some() && !typed_mass_library_order_is_current {
                return Err(EngineError::InvalidAction(
                    "Mass library-order prompt no longer names its exact members".to_string(),
                ));
            }
            let resolving_mass_library_order = state
                .resolving_stack_entry
                .as_ref()
                .and_then(|entry| entry.ability())
                .is_some_and(|ability| {
                    ability.source_id == source_id
                        && matches!(
                            &ability.effect,
                            Effect::ChangeZoneAll {
                                destination: Zone::Library,
                                library_position: Some(position),
                                library_shuffle: _,
                                random_order: false,
                                ..
                            } if library_position.as_ref() == Some(position)
                        )
                });

            for card_id in &chosen {
                if !cards.contains(card_id) {
                    return Err(EngineError::InvalidAction(
                        "Selected card not in eligible set".to_string(),
                    ));
                }
                // CR 400.7: a multi-origin ChangeZone choice freezes its
                // eligible IDs when the prompt is created; the cards can be
                // in different zones, so there is no single zone to recheck.
                let current_zone = state.objects.get(card_id).map(|obj| obj.zone);
                // `PutAtLibraryPosition` also freezes eligible IDs. Its prompt
                // may advertise Library while relocating a card from another
                // non-battlefield zone, such as Codie's linked Exile set.
                let is_library_relocation = matches!(effect_kind, EffectKind::PutAtLibraryPosition)
                    && current_zone.is_some_and(Zone::is_library_relocation_origin)
                    && !resolving_mass_library_order;
                if !matches!(effect_kind, EffectKind::ChangeZone)
                    && current_zone != Some(zone)
                    && !typed_mass_library_order_is_current
                    && !legacy_mass_library_order_is_current
                    && !is_library_relocation
                {
                    return Err(EngineError::InvalidAction(format!(
                        "Selected card is no longer in {:?}",
                        zone
                    )));
                }
                // CR 608.2d: a resolving player can't choose an illegal
                // option. The pool excluded barred permanents when the
                // prompt was issued, but a bar granted in the window — or a
                // stale client submission — must reject here, before the
                // performer, not evade via its mid-resolution skip.
                if matches!(effect_kind, EffectKind::Sacrifice)
                    && crate::game::static_abilities::object_cant_be_sacrificed_by(
                        state, player, *card_id,
                    )
                {
                    return Err(EngineError::InvalidAction(
                        "Selected permanent can't be sacrificed by this player".to_string(),
                    ));
                }
            }

            // CR 101.4 + CR 614.6: a parked joined damage batch owns the
            // complete APNAP sacrifice walk.  Consume this answer before the
            // ordinary single-rider branch can move the selected permanents.
            if matches!(effect_kind, EffectKind::Sacrifice) {
                if let Some(mut pending) = take_pending_damage_rider_choices(state)? {
                    let entry = pending
                        .entries
                        .iter_mut()
                        .find(|entry| entry.selected.is_none())
                        .expect("the validated prompt has an unanswered rider");
                    pending
                        .prior_choices
                        .extend(effects::public_zone_choices_for_selection(
                            state, player, &chosen,
                        ));
                    entry.selected = Some(chosen);
                    effects::deal_damage::reconcile_damage_rider_choices(state, &mut pending);
                    if let Some(prompt) = effects::deal_damage::damage_rider_prompt(&pending) {
                        park_damage_rider_prompt(state, pending, prompt);
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    return finish_damage_rider_choices(state, pending, events);
                }
            }

            // CR 608.2c: For an up-to choice ("You may put a card from among
            // them into your hand. If you don't, ..."), the validated selection
            // is whether the instruction was performed. Stamp it on the stashed
            // continuation so its "if you do" / "if you don't" gates read this
            // choice rather than the default or an earlier accept-time latch.
            // CastFromZone is performed by the cast, not the pick (its cast and
            // decline paths own the flag). Sacrifice is left out: its
            // player-scope collection re-enters this arm once per player, and
            // Devour's as-enters pick can sit under a non-continuation frame.
            // An empty Attach pick discards the continuation; PayCost is a cost.
            if up_to
                && matches!(
                    effect_kind,
                    EffectKind::ChangeZone
                        | EffectKind::BounceAll
                        | EffectKind::Tap
                        | EffectKind::Untap
                        | EffectKind::PutAtLibraryPosition
                )
            {
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    frame.pending.record_effect_completion(!chosen.is_empty());
                }
            }

            // CR 701.24c-e + CR 400.3: once the choice is validated, publish
            // its prospective owner population before any selected member enters
            // the replacement pipeline. The prompt seam already retained an
            // empty typed participant when necessary; this extends that set.
            if matches!(effect_kind, EffectKind::ChangeZone) {
                if let Some(continuation) = state
                    .active_ability_continuation()
                    .map(|continuation| (*continuation.chain).clone())
                {
                    if matches!(
                        effects::tracked_set_publication_mode(&continuation),
                        effects::TrackedSetPublicationMode::Prospective { .. }
                    ) {
                        let participants = effects::prospective_subject_participants(
                            state,
                            &continuation,
                            &chosen,
                        );
                        effects::publish_tracked_set_for_resolution(
                            state,
                            &continuation,
                            effects::TrackedSetPublicationInput::FinalizedSubjects {
                                objects: &chosen,
                                participants: &participants,
                            },
                        );
                    }
                }
            }

            // CR 614.13a (snapshot lifetime): a save made while a lone `ChangeZone`
            // devour entry was paused on its as-enters sacrifice, before that entry
            // joined the shared member loop, holds the pre-entry snapshot with no
            // pending iteration. The entry's event is over once this sacrifice
            // resolves, so the snapshot's lifetime ends here. It only gated the
            // (already-built, already-chosen) eligible pool, so clearing it now
            // cannot unconstrain this devourer's own pool. When an iteration IS
            // pending, the snapshot is still needed by the remaining members and is
            // cleared by `drain_pending_change_zone_iteration` instead — so this
            // never over-clears a live mass snapshot. No-op when no Devour is in
            // flight (`snapshot == None`).
            if matches!(effect_kind, EffectKind::Sacrifice)
                && state.active_devour_eligible_snapshot().is_some()
                && state
                    .active_change_zone_frame()
                    .is_some_and(|frame| frame.pending.is_none() && frame.awaiting_batch.is_none())
            {
                let _ = state
                    .take_active_change_zone_frame()
                    .expect("completed single Devour entry owns the active ChangeZone frame");
            }

            if matches!(effect_kind, EffectKind::Sacrifice) {
                // CR 101.4: If multiple players make choices for one
                // instruction, collect those choices before the simultaneous
                // sacrifice action happens. CR 608.2c: only a carrier of this
                // prompt's own instruction and resolution collects the answer.
                if let Some(outcome) = effects::advance_pending_player_scope_sacrifice_choice(
                    state, player, source_id, &chosen, events,
                )
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                {
                    match outcome {
                        effects::PendingPlayerScopeSacrificeOutcome::WaitingForNextChoice => {
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                        effects::PendingPlayerScopeSacrificeOutcome::PausedForReplacement => {
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                        effects::PendingPlayerScopeSacrificeOutcome::Completed {
                            events_before_sacrifice,
                            events_after_sacrifice,
                            sacrificed_count,
                        } => {
                            super::triggers::collect_sacrifice_answer_observers(
                                state,
                                events,
                                source_id,
                                events_before_sacrifice..events_after_sacrifice,
                            );
                            effects::stamp_active_player_action_completion(
                                state,
                                source_id,
                                crate::types::ability::EffectResolutionResult {
                                    cause: crate::types::ability::ThisWayCause::Sacrificed,
                                    count: sacrificed_count,
                                },
                            );
                            // CR 614.12a + CR 614.13a: a direct sacrifice selection can be the
                            // complete body of a paused post-replacement dispatch
                            // (Devour). Retire that exact resident before its outer
                            // ChangeZone iteration resumes; a chained ability
                            // continuation remains its owner.
                            if state.active_ability_continuation().is_none() {
                                state.finish_active_paused_post_replacement_dispatch();
                            }
                            set_priority(state, player);
                            resume_with_error_propagation(state, events)?;
                            if let Some(outcome) =
                                finish_sacrifice_answer(state, events, answer_events_start)
                            {
                                return Ok(outcome);
                            }
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                }
            }

            if matches!(effect_kind, EffectKind::Bounce)
                && state
                    .pending_player_scope_choice
                    .as_ref()
                    .is_some_and(|pending| pending.ability.source_id == source_id)
            {
                // CR 101.4: collect every player's return choice before the
                // chosen permanents move as one simultaneous batch. Only the
                // carrier of this prompt's own instruction collects the answer.
                match effects::bounce::advance_pending_player_scope_bounce_choice(
                    state, player, &chosen, events,
                ) {
                    effects::bounce::PendingPlayerScopeBounceOutcome::WaitingForNextChoice
                    | effects::bounce::PendingPlayerScopeBounceOutcome::PausedForReplacement => {
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    effects::bounce::PendingPlayerScopeBounceOutcome::Completed {
                        events_before,
                        events_after,
                    } => {
                        // CR 117.3b: the resolution finished; the active player
                        // receives priority once the continuation has drained.
                        set_priority(state, state.active_player);
                        resume_with_error_propagation(state, events)?;
                        if let Some(outcome) = batch_or_drain_observer_triggers(
                            state,
                            events,
                            events_before,
                            events_after,
                            false,
                        ) {
                            return Ok(outcome);
                        }
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                }
            }

            // CR 101.4 + CR 401.4: owners arrange in APNAP order, then the
            // arrangement happens as one simultaneous action. Collect this owner's
            // order; only the last owner's submission moves cards, and it moves every
            // owner's cards. The answered batch is keyed by its owner and the
            // arranger the instruction named (CR 101.1); a legacy prompt carries no
            // batch and was answered by its owner.
            let mut owner_arranged_batches = None;
            let chosen = if matches!(effect_kind, EffectKind::PutAtLibraryPosition)
                && (typed_mass_library_order_is_current || legacy_mass_library_order_is_current)
            {
                let (batch_owner, batch_arranger) = mass_library_order
                    .as_ref()
                    .map_or((player, None), |batch| (batch.owner, batch.arranger));
                let instruction = effects::change_zone::OwnerArrangementInstruction {
                    source_id,
                    library_position: library_position
                        .as_ref()
                        .expect("an owner arrangement prompt names its library position"),
                    track_exiled_by_source,
                    duration: duration.as_ref(),
                };
                match effects::change_zone::submit_owner_library_order(
                    state,
                    batch_owner,
                    batch_arranger,
                    &instruction,
                    &chosen,
                ) {
                    effects::change_zone::OwnerLibraryOrderProgress::NextOwner(next_chooser) => {
                        state.priority_player = next_chooser;
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    effects::change_zone::OwnerLibraryOrderProgress::Complete(arranged) => {
                        let physical = arranged
                            .iter()
                            .flat_map(|batch| &batch.members)
                            .map(|member| member.identity.object_id)
                            .collect();
                        owner_arranged_batches = Some(arranged);
                        physical
                    }
                }
            } else {
                chosen
            };

            if chosen.is_empty() && matches!(effect_kind, EffectKind::CastFromZone) {
                // CR 608.2c: An empty selection at a hand-pick cast's
                // `EffectZoneChoice` means the player did not cast ("you may cast
                // a permanent spell … from your hand"). A Kellan-class ability
                // carries a `Not(OptionalEffectPerformed)` decline fallback ("If
                // you don't, put a land onto the battlefield"): re-stash it with
                // the performed flag reset and drain it via resume, rather than
                // discarding the continuation (issue #5945).
                // The typed accessor consumes only the active continuation frame;
                // `stash_declined_cast_fallback` parks its fallback through the
                // same typed continuation authority. A subless Electrodominance-
                // style decline (helper returns false) falls through to the
                // consume-and-no-op path below.
                if let Some(frame) = state
                    .take_active_ability_continuation()
                    .expect("declined cast cannot consume a buried continuation")
                {
                    let ability = *frame.pending.chain;
                    if effects::cast_from_zone::stash_declined_cast_fallback(state, &ability) {
                        state.last_effect_count = Some(0);
                        events.push(GameEvent::EffectResolved {
                            kind: effect_kind,
                            source_id,
                            subject: None,
                        });
                        set_priority(state, player);
                        // CR 608.2c: drain the re-stashed land-drop fallback.
                        // `resume_with_error_propagation` only drains under
                        // `WaitingFor::Priority` (set just above), so ordering
                        // `set_priority` before resume is required and correct.
                        resume_with_error_propagation(state, events)?;
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    // No decline fallback: the taken continuation is discarded —
                    // the subless decline consumes it without granting a
                    // permission (below).
                    if zone == Zone::Library {
                        // CR 401.4: declining the one-shot self-library peek
                        // cast bottoms every looked-at card in a random order.
                        // `library_position: None` is guaranteed by the sole
                        // `open_private_zone_cast_selection` producer.
                        let looked_at = effects::cast_from_zone::looked_at_controller_library_cards(
                            state,
                            ability.controller,
                        );
                        if matches!(
                            effects::cascade::shuffle_to_bottom(
                                state, &looked_at, source_id, None, events,
                            ),
                            crate::game::zone_pipeline::BatchMoveResult::NeedsChoice
                        ) {
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                }
                // CR 609.1 / CR 601.2a: Declining an optional Electrodominance-
                // style hand cast consumes the stashed CastFromZone continuation
                // without granting a permission. Do not call the generic resume
                // path here; the pending ability would re-open the same optional
                // prompt.
                state.last_effect_count = Some(0);
                events.push(GameEvent::EffectResolved {
                    kind: effect_kind,
                    source_id,
                    subject: None,
                });
                set_priority(state, player);
                super::engine::settle_resolving_stack_entry_after_continuation_resume(state);
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            if chosen.is_empty() && matches!(effect_kind, EffectKind::Attach) {
                let _ = state
                    .clear_active_ability_continuation()
                    .expect("empty attach choice cannot clear a buried continuation");
                state.last_effect_count = Some(0);
                set_priority(state, player);
                resume_with_error_propagation(state, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            // CR 608.2c: The selected BounceAll is still the producer of the
            // delayed reader parked directly behind this validated prompt.
            // Transfer its exact key before a replacement can install a child
            // frame; a further pause gives the key to that zone iteration.
            let pending_return_result_producer = state
                .active_ability_continuation()
                .and_then(|pending| pending.pending_return_result_producer);
            if let Some((occurrence_id, result_id)) = pending_return_result_producer {
                let current = state.active_ability_continuation().is_some_and(|pending| {
                    matches!(effect_kind, EffectKind::BounceAll)
                        && pending.chain.source_id == source_id
                        && pending.return_result_occurrence == Some(occurrence_id)
                        && crate::types::game_state::reads_return_result_id(
                            &pending.chain,
                            result_id,
                        )
                });
                if !current {
                    return Err(EngineError::InvalidAction(
                        "Return-result producer does not own this zone choice".to_string(),
                    ));
                }
                if !chosen.is_empty() {
                    state
                        .active_ability_continuation_frame_mut()
                        .expect("validated return-result continuation remains active")
                        .pending
                        .pending_return_result_producer = None;
                }
            }

            if chosen.is_empty() {
                if let Some((occurrence_id, result_id)) = pending_return_result_producer {
                    effects::publish_return_result(state, occurrence_id, result_id, Vec::new())
                        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                    state
                        .active_ability_continuation_frame_mut()
                        .expect("validated return-result continuation remains active")
                        .pending
                        .pending_return_result_producer = None;
                }
                if matches!(effect_kind, EffectKind::ChangeZone)
                    && destination == Some(Zone::Battlefield)
                {
                    effects::settle_empty_forwarded_zone_result(state, source_id);
                }
                // Issue #423 audit: no cards chosen — this branch moves no
                // objects and emits no battlefield-exit events, so no
                // dies-trigger collection is needed.
                //
                // CR 608.2c: Terminal empty `up_to` must still rebind a fresh
                // empty chain tracked set before the continuation drains, or a
                // following `TargetFilter::TrackedSet` can observe a prior
                // non-empty set. Mid-pause empty publishes stay skipped at the
                // NeedsAura / NeedsChoice call sites (`mid_pause: true`).
                if matches!(
                    effect_kind,
                    EffectKind::Sacrifice
                        | EffectKind::ChangeZone
                        | EffectKind::BounceAll
                        | EffectKind::Tap
                        | EffectKind::Untap
                        | EffectKind::PutAtLibraryPosition
                        | EffectKind::CastFromZone
                ) && state.active_ability_continuation().is_some()
                {
                    publish_effect_zone_choice_tracked_set(
                        state,
                        effect_kind,
                        destination,
                        &[],
                        library_position,
                        false,
                    );
                }
                state.last_effect_count = Some(0);
                events.push(GameEvent::EffectResolved {
                    kind: effect_kind,
                    source_id,
                    subject: None,
                });
                let result = match effect_kind {
                    EffectKind::Sacrifice => Some(crate::types::ability::EffectResolutionResult {
                        cause: crate::types::ability::ThisWayCause::Sacrificed,
                        count: 0,
                    }),
                    EffectKind::ChangeZone => destination
                        .and_then(effects::this_way_cause_for_zone)
                        .map(|cause| crate::types::ability::EffectResolutionResult {
                            cause,
                            count: 0,
                        }),
                    _ => None,
                };
                if let Some(result) = result {
                    effects::stamp_active_player_action_completion(state, source_id, result);
                }
                set_priority(state, player);
                resume_with_error_propagation(state, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            let events_before_effect = events.len();
            match effect_kind {
                EffectKind::Sacrifice => {
                    let completion = PendingPlayerScopeSacrificeCompletion {
                        effect_kind: Some(EffectKind::Sacrifice),
                        publish_tracked_set: state.active_ability_continuation().is_some(),
                        propagate_parent_context: true,
                        ..Default::default()
                    };
                    match effects::perform_collected_player_scope_sacrifices_with_completion(
                        state,
                        source_id,
                        player,
                        vec![(player, chosen.clone())],
                        completion,
                        events,
                    )
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?
                    {
                        effects::PendingPlayerScopeSacrificeOutcome::WaitingForNextChoice => {
                            unreachable!(
                                "collected effect-zone sacrifices never prompt a new player"
                            )
                        }
                        effects::PendingPlayerScopeSacrificeOutcome::PausedForReplacement => {
                            return Ok(action_result_outcome(events, state.waiting_for.clone()));
                        }
                        effects::PendingPlayerScopeSacrificeOutcome::Completed {
                            events_before_sacrifice,
                            events_after_sacrifice,
                            sacrificed_count,
                        } => {
                            super::triggers::collect_sacrifice_answer_observers(
                                state,
                                events,
                                source_id,
                                events_before_sacrifice..events_after_sacrifice,
                            );
                            effects::stamp_active_player_action_completion(
                                state,
                                source_id,
                                crate::types::ability::EffectResolutionResult {
                                    cause: crate::types::ability::ThisWayCause::Sacrificed,
                                    count: sacrificed_count,
                                },
                            );
                            // CR 614.12a + CR 614.13a: see the matching player-scope
                            // sacrifice completion above. This EffectZoneChoice
                            // path can complete a Devour drain without an
                            // ability continuation.
                            if state.active_ability_continuation().is_none() {
                                state.finish_active_paused_post_replacement_dispatch();
                            }
                            // CR 608.2c + CR 701.21a: Singular sacrificed referent
                            // for a chained Demonstrative / CostPaidObject consumer
                            // is stamped once at the sacrifice-completion seam
                            // (`perform_player_scope_sacrifices` when
                            // `propagate_parent_context` is set). Do not re-scan
                            // here — a second authority drifts when the snapshot
                            // ladder changes (issue #5925).
                            set_priority(state, player);
                            resume_with_error_propagation(state, events)?;
                            if let Some(outcome) =
                                finish_sacrifice_answer(state, events, answer_events_start)
                            {
                                return Ok(outcome);
                            }
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                }
                EffectKind::ChangeZone | EffectKind::BounceAll => {
                    let dest_zone = destination.ok_or_else(|| {
                        EngineError::InvalidAction(
                            "EffectZoneChoice missing destination for zone move".to_string(),
                        )
                    })?;
                    // CR 303.4i + CR 608.2c: the attach host the paused
                    // untargeted pick parked on its own continuation frame
                    // (taken once, so the tail's drain cannot reinstall it).
                    // Every chosen card's entry below carries it, on the
                    // staged batch and on the member loop alike.
                    let enter_attached_to =
                        effects::change_zone::take_paused_pick_attach_host(state, source_id);
                    // CR 608.2c + CR 603.2c: "you may exile this spell and four
                    // cards named …" is ONE simultaneous action (CR 608.2f). The
                    // counted pick owns the instruction; its committed
                    // source-exile continuation joins this replacement-aware
                    // batch so both halves settle as one logical zone-change
                    // event (one batched trigger occurrence, not two), and the
                    // consumed continuation is skipped on resume.
                    let mut chosen_ids: Vec<_> = chosen.to_vec();
                    let absorbed_source = state.active_ability_continuation().and_then(|pending| {
                        effects::change_zone::absorbed_self_move_member(&pending.chain)
                    });
                    if let Some(source) = absorbed_source {
                        if !chosen_ids.contains(&source) {
                            chosen_ids.push(source);
                        }
                        // The source-exile instruction is consumed into this
                        // batch; resume the chain at the instruction after it.
                        if let Some(frame) = state.active_ability_continuation_frame_mut() {
                            if let Some(next) = frame.pending.chain.sub_ability.clone() {
                                frame.pending.chain = next;
                            }
                        }
                    }
                    if dest_zone == Zone::Battlefield {
                        let selected = chosen_ids
                            .iter()
                            .filter_map(|id| {
                                state.objects.get(id).map(
                                    crate::types::identifiers::ObjectIncarnationRef::from_object,
                                )
                            })
                            .collect();
                        if let Some(marker) = state
                            .active_ability_continuation_frame_mut()
                            .and_then(|frame| {
                                frame
                                    .pending
                                    .chain
                                    .context
                                    .pending_forwarded_zone_result
                                    .as_mut()
                            })
                        {
                            if marker.producer == source_id {
                                marker.selected = Some(selected);
                            }
                        }
                    }
                    let completion_cause = effects::this_way_cause_for_zone(dest_zone);
                    let tracks_player_action_completion = completion_cause.is_some_and(|cause| {
                        effects::active_player_action_completion_requires(state, source_id, cause)
                    });
                    let mut logical_zone_change_group =
                        crate::game::triggers::allocate_logical_zone_change_group(
                            state,
                            &crate::types::game_state::ZoneChangeAnnouncement::all(
                                &chosen_ids,
                                dest_zone,
                            ),
                        );
                    if let Some(marker) =
                        state
                            .active_ability_continuation_frame_mut()
                            .and_then(|frame| {
                                frame
                                    .pending
                                    .chain
                                    .context
                                    .pending_forwarded_zone_result
                                    .as_mut()
                            })
                    {
                        if marker.producer == source_id && marker.selected.is_some() {
                            marker.group = Some(logical_zone_change_group.logical_group_id);
                        }
                    }
                    // CR 603.6a + CR 614.12: one event — every member's gates
                    // read the board before any member moves. The resolving
                    // stack ability may be a root whose effect is not this move
                    // (the move can be any sub-ability), so it binds only the
                    // gate filters and counter quantities; the move's own
                    // descriptor is the entry context.
                    let binding =
                        effects::change_zone::resolving_stack_ability_for_source(state, source_id);
                    let entry_spec = effects::change_zone::ChangeZoneEntrySpec {
                        entry: effects::change_zone::EntryGateContext {
                            destination: dest_zone,
                            controller_override: enters_under_player,
                            enter_transformed,
                        },
                        source_id,
                        enter_with_counters: &enter_with_counters,
                        conditional_enter_with_counters: &conditional_enter_with_counters,
                        enter_tapped,
                        enters_attacking,
                        enters_modified_if: enters_modified_if.as_ref(),
                    };
                    let members = effects::change_zone::resolve_change_zone_member_entries(
                        state,
                        binding.as_ref(),
                        &entry_spec,
                        &chosen_ids,
                    );
                    // CR 608.2c: two or more chosen cards are one
                    // announced simultaneous ChangeZone population. The
                    // selection is published before the family entry can park.
                    let staged_settled = if effect_kind == EffectKind::ChangeZone
                        && chosen_ids.len() >= 2
                        && !effects::change_zone::population_reorders_the_library(
                            state,
                            chosen_ids.iter().copied(),
                            dest_zone,
                        ) {
                        publish_effect_zone_choice_tracked_set(
                            state,
                            effect_kind,
                            destination,
                            &chosen_ids,
                            library_position.clone(),
                            true,
                        );
                        let ctx = effects::change_zone::ChangeZoneIterationCtx {
                            source_id,
                            controller: player,
                            performed_by: performed_by.unwrap_or(player),
                            // The request is the delivery authority; the
                            // selected cards may span zones.
                            origin: None,
                            destination: dest_zone,
                            enter_transformed,
                            enters_under_player,
                            duration: duration.clone(),
                            track_exiled_by_source,
                            face_down_in_exile,
                            face_down_profile: face_down_profile.clone(),
                            library_placement: library_position.clone(),
                            library_shuffle,
                            enter_attached_to,
                            with_entry_effect: with_entry_effect.clone(),
                            // CR 303.4f: no restricted instruction raises a card choice.
                            host_restriction: None,
                        };
                        let requests =
                            effects::change_zone::change_zone_member_requests(&ctx, &members);
                        let staged_event_start = events.len();
                        let entry_collector = effects::entry_occurrence_collector(state, None);
                        let tail = crate::types::game_state::ChangeZoneBatchTail {
                            group_id: logical_zone_change_group.logical_group_id,
                            effect_kind,
                            source_id,
                            controller: player,
                            destination: dest_zone,
                            arrangement:
                                crate::types::game_state::ChangeZoneArrangementPlan::OrdinaryDelivery,
                            count:
                                crate::types::game_state::ChangeZoneCountPolicy::ChoiceSelected {
                                    chosen: chosen_ids.clone(),
                                },
                            pending_return_result_producer,
                            own_exile_links:
                                crate::types::game_state::OwnExileLinkSettlement::Retain,
                            // CR 603.10 + CR 611.2e: the resumed instruction is not in hand, so a
                            // parked later instruction is read conservatively, as on the legacy resume.
                            entry_collector,
                        };
                        match crate::game::zone_pipeline::deliver_staged_change_zone_batch(
                            state,
                            requests,
                            logical_zone_change_group,
                            tail,
                            ctx.origin,
                            events,
                        ) {
                            crate::game::zone_pipeline::StagedChangeZoneOutcome::Paused => {
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            crate::game::zone_pipeline::StagedChangeZoneOutcome::Settled {
                                group,
                                ..
                            } => {
                                let collector = entry_collector
                                    .for_group(&group, &events[staged_event_start..]);
                                triggers::mark_logical_zone_events_consumed_before_priority_from(
                                    state,
                                    &group,
                                    events,
                                    staged_event_start,
                                    collector,
                                    ConsumedTriggerEventScope::OrdinaryCollectorsOnly,
                                    triggers::DelayedDepartureHandoff::AllButEntries,
                                );
                                logical_zone_change_group = group;
                                true
                            }
                        }
                    } else {
                        false
                    };
                    let mut entrants = None;
                    let logical_group_event_start = events.len();
                    let legacy_members: &[crate::types::game_state::ChangeZoneMemberEntry] =
                        if staged_settled { &[] } else { &members };
                    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
                        state,
                        legacy_members.iter().map(|member| member.object_id),
                    );
                    for (i, member) in legacy_members.iter().enumerate() {
                        let entrants = entrants.get_or_insert_with(|| {
                            crate::game::zone_pipeline::SimultaneousEntrants::of(
                                &logical_zone_change_group,
                            )
                        });
                        let card_id = &member.object_id;
                        let origin = state
                            .objects
                            .get(card_id)
                            .map(|object| object.zone)
                            .unwrap_or(zone);
                        let ctx = effects::change_zone::ChangeZoneIterationCtx {
                            source_id,
                            controller: player,
                            // CR 608.2c: the performer resolved before the
                            // pause; a save without it credits the chooser.
                            performed_by: performed_by.unwrap_or(player),
                            origin: Some(origin),
                            destination: dest_zone,
                            enter_transformed,
                            enters_under_player,
                            // CR 611.2a + CR 610.3: the duration carried across
                            // the `EffectZoneChoice` round-trip — an
                            // "exile ... until ~ leaves the battlefield" move
                            // must keep its bound on the interactive
                            // multi-candidate path, not just the
                            // lone pick (issue #4235 review).
                            duration: duration.clone(),
                            track_exiled_by_source,
                            face_down_in_exile,
                            // CR 708.2a + CR 708.3: thread the face-down profile that
                            // was carried across the `EffectZoneChoice` round-trip into
                            // the move ctx, so a selected face-down `ChangeZone` card
                            // (Yedora-style return paused for selection) enters FACE
                            // DOWN with the specified characteristics instead of
                            // resuming face up and exposing the real object.
                            face_down_profile: face_down_profile.clone(),
                            // CR 611.2e + CR 614.12: the with-entry effect derived at the
                            // instruction's resolver entry, carried across the round-trip;
                            // never re-derived here.
                            with_entry_effect: with_entry_effect.clone(),
                            // CR 303.4f: no restricted instruction raises a card choice.
                            host_restriction: None,
                            library_placement: library_position.clone(),
                            // CR 701.24a + CR 731.3: the parked choice carries
                            // whether its position is a terminal shuffle's.
                            library_shuffle,
                            enter_attached_to,
                        };
                        let anticipated_pause =
                            effects::change_zone::anticipated_zone_change_delivery(
                                state,
                                *card_id,
                                ctx.destination,
                                ctx.source_id,
                                ctx.face_down_in_exile,
                            );
                        let delivery_start = events.len();
                        let answered_choice = state.waiting_for.clone();
                        let member_child_boundary = state.resolution_stack.capture_child_boundary();
                        let owner = effects::change_zone::change_zone_member_owner(
                            logical_zone_change_group.logical_group_id,
                            anticipated_pause.as_ref(),
                        );
                        match effects::change_zone::process_one_zone_move_with_terminal(
                            state,
                            entrants,
                            &ctx,
                            member,
                            owner,
                            crate::game::layers::ExitLayersFlush::GroupAlreadyFlushed,
                            logical_zone_change_group.announced_members(),
                            events,
                        ) {
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(completion) => {
                                logical_zone_change_group
                                    .record_delivery_completion(*card_id, completion)
                                    .expect("EffectZoneChoice member records its exact terminal outcome");
                                // CR 118.3: When this is a cost-payment exile (e.g., Mimeoplasm),
                                // populate the exile-link index map so the continuation can
                                // reference exiled cards by position (ExiledCardByIndex, ExiledCardPower).
                                if is_cost_payment && dest_zone == Zone::Exile {
                                    super::exile_links::push_exiled_with_source_this_turn(
                                        state, *card_id, source_id,
                                    );
                                }
                            }
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                                // CR 608.2c + CR 303.4f: Publish the
                                // selection before pausing for Aura host choice —
                                // this early return skips the terminal publish
                                // below (Storm Herald "Exile those Auras").
                                publish_effect_zone_choice_tracked_set(
                                    state,
                                    effect_kind,
                                    destination,
                                    &chosen_ids,
                                    library_position,
                                    true,
                                );
                                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                                    state,
                                    &mut logical_zone_change_group,
                                    &events[logical_group_event_start..],
                                )
                                .expect("paused EffectZoneChoice retains its explicit delivery prefix");
                                state.push_change_zone_iteration_after_child(
                                    crate::types::game_state::PendingChangeZoneIteration {
                                        library_reorder: None,
                                        pending_return_result_producer,
                                        logical_zone_change_group,
                                        paused_current: anticipated_pause.map(|mut boundary| {
                                            boundary
                                                .append_delivery_events(&events[delivery_start..]);
                                            boundary.mark_counted();
                                            boundary
                                        }),
                                        remaining: legacy_members[i + 1..].to_vec(),
                                        source_id: ctx.source_id,
                                        controller: ctx.controller,
                                        performed_by: ctx.performed_by,
                                        // EffectZoneChoice can select across multiple
                                        // origins (for example, hand and graveyard).
                                        // The paused object's origin must not become
                                        // a gate for the remaining selected cards.
                                        origin: None,
                                        destination: ctx.destination,
                                        enter_transformed: ctx.enter_transformed,
                                        enters_under_player: ctx.enters_under_player,
                                        duration: ctx.duration.clone(),
                                        track_exiled_by_source: ctx.track_exiled_by_source,
                                        face_down_in_exile: ctx.face_down_in_exile,
                                        moved_count: tracks_player_action_completion.then(|| {
                                                i32::try_from(
                                                    effects::change_zone::count_selected_zone_arrivals(
                                                        &events[events_before_effect..],
                                                        &chosen_ids,
                                                        dest_zone,
                                                    ),
                                                )
                                                .expect("selected zone arrivals fit in i32")
                                            }),
                                        // CR 708.2a + CR 708.3: preserve the
                                        // face-down profile across a further pause.
                                        face_down_profile: ctx.face_down_profile.clone(),
                                        with_entry_effect: ctx.with_entry_effect.clone(),
                                        host_restriction: ctx.host_restriction.clone(),
                                        library_placement: ctx.library_placement.clone(),
                                        library_shuffle: ctx.library_shuffle,
                                        enter_attached_to: ctx.enter_attached_to,
                                        effect_kind,
                                    },
                                    member_child_boundary,
                                );
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsChoice(choice_player) => {
                                // CR 614.12b + CR 614.1c + CR 614.13: stash the
                                // unprocessed cards so the drain in
                                // `effects/mod.rs::drain_pending_change_zone_iteration`
                                // resumes the loop after this replacement
                                // choice resolves (issue #535).
                                // CR 608.2c: Publish selection before
                                // the replacement pause — same early-return gap
                                // as NeedsAuraAttachmentChoice above.
                                publish_effect_zone_choice_tracked_set(
                                    state,
                                    effect_kind,
                                    destination,
                                    &chosen_ids,
                                    library_position,
                                    true,
                                );
                                let paused_current =
                                    crate::game::zone_pipeline::parked_member_boundary(
                                        state,
                                        logical_zone_change_group.logical_group_id,
                                        anticipated_pause,
                                        &events[delivery_start..],
                                    )
                                    .expect("zone-change pause must retain its exact boundary");
                                // CR 603.2c: a move made before the pause is the
                                // paused member's, collected once by the drain.
                                let prefix_end = if paused_current.delivery_events.is_empty() {
                                    events.len()
                                } else {
                                    delivery_start
                                };
                                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                                    state,
                                    &mut logical_zone_change_group,
                                    &events[logical_group_event_start..prefix_end],
                                )
                                .expect("paused EffectZoneChoice retains its explicit delivery prefix");
                                state.push_change_zone_iteration_after_child(
                                    crate::types::game_state::PendingChangeZoneIteration {
                                        library_reorder: None,
                                        pending_return_result_producer,
                                        logical_zone_change_group,
                                        paused_current: Some(paused_current),
                                        remaining: legacy_members[i + 1..].to_vec(),
                                        source_id: ctx.source_id,
                                        controller: ctx.controller,
                                        performed_by: ctx.performed_by,
                                        // EffectZoneChoice can select across multiple
                                        // origins (for example, hand and graveyard).
                                        // The paused object's origin must not become
                                        // a gate for the remaining selected cards.
                                        origin: None,
                                        destination: ctx.destination,
                                        enter_transformed: ctx.enter_transformed,
                                        enters_under_player: ctx.enters_under_player,
                                        duration: ctx.duration.clone(),
                                        track_exiled_by_source: ctx.track_exiled_by_source,
                                        face_down_in_exile: ctx.face_down_in_exile,
                                        moved_count: tracks_player_action_completion.then(|| {
                                                i32::try_from(
                                                    effects::change_zone::count_selected_zone_arrivals(
                                                        &events[events_before_effect..],
                                                        &chosen_ids,
                                                        dest_zone,
                                                    ),
                                                )
                                                .expect("selected zone arrivals fit in i32")
                                            }),
                                        // CR 708.2a + CR 708.3: preserve the
                                        // face-down profile across a further pause.
                                        face_down_profile: ctx.face_down_profile.clone(),
                                        with_entry_effect: ctx.with_entry_effect.clone(),
                                        host_restriction: ctx.host_restriction.clone(),
                                        library_placement: ctx.library_placement.clone(),
                                        library_shuffle: ctx.library_shuffle,
                                        enter_attached_to: ctx.enter_attached_to,
                                        effect_kind,
                                    },
                                    member_child_boundary,
                                );
                                // CR 706.6 + CR 614.12a: the selected member's
                                // roll owns its keep/order prompt; its zone owner
                                // waits below the complete child stack.
                                let roll_owns_wait =
                                    (matches!(state.waiting_for, WaitingFor::DieKeepChoice { .. })
                                        && state.resolution_stack.active_die_roll().is_some())
                                    || (state.pending_die_roll_instruction.is_some()
                                        && matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }));
                                // CR 508.4 + CR 614.12a: a question the entry itself
                                // asks (what it attacks) stays the live one.
                                let entry_asked = state.pending_replacement.is_none()
                                    && state.waiting_for != answered_choice
                                    && !matches!(state.waiting_for, WaitingFor::Priority { .. });
                                if !roll_owns_wait && !entry_asked {
                                    state.set_waiting_for(
                                        super::replacement::replacement_choice_waiting_for(
                                            choice_player,
                                            state,
                                        ));
                                }
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                        }
                    }
                    if !staged_settled {
                        crate::game::triggers::complete_logical_zone_trigger_collection(
                            state,
                            &mut logical_zone_change_group,
                            &mut events[logical_group_event_start..],
                        )
                        .expect("completed EffectZoneChoice owns every terminal member outcome");
                        triggers::mark_logical_zone_events_consumed_before_priority_from(
                            state,
                            &logical_zone_change_group,
                            events,
                            logical_group_event_start,
                            EntryOccurrenceCollector::Owner,
                            ConsumedTriggerEventScope::OrdinaryCollectorsOnly,
                            triggers::DelayedDepartureHandoff::AllButEntries,
                        );
                    }
                    if let Some((occurrence_id, result_id)) = pending_return_result_producer {
                        effects::publish_return_result(
                            state,
                            occurrence_id,
                            result_id,
                            crate::types::game_state::settled_logical_zone_change_records(
                                &logical_zone_change_group,
                            ),
                        )
                        .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                    }
                    effects::settle_forwarded_zone_result(state, &logical_zone_change_group, None);
                }
                EffectKind::Tap => {
                    for &card_id in &chosen {
                        match effects::tap_untap::process_one_tap(
                            state, player, card_id, source_id, events,
                        ) {
                            Ok(effects::tap_untap::TapUntapOutcome::Complete) => {}
                            Ok(effects::tap_untap::TapUntapOutcome::NeedsChoice(choice_player)) => {
                                state.set_waiting_for(
                                    super::replacement::replacement_choice_waiting_for(
                                        choice_player,
                                        state,
                                    ),
                                );
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            Err(error) => {
                                return Err(EngineError::InvalidAction(error.to_string()));
                            }
                        }
                    }
                }
                EffectKind::Untap => {
                    for &card_id in &chosen {
                        match effects::tap_untap::process_one_untap(state, card_id, events) {
                            Ok(effects::tap_untap::TapUntapOutcome::Complete) => {}
                            Ok(effects::tap_untap::TapUntapOutcome::NeedsChoice(choice_player)) => {
                                state.set_waiting_for(
                                    super::replacement::replacement_choice_waiting_for(
                                        choice_player,
                                        state,
                                    ),
                                );
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            Err(error) => {
                                return Err(EngineError::InvalidAction(error.to_string()));
                            }
                        }
                    }
                }
                // CR 115.1: Resolution-time selection for PutAtLibraryPosition
                // from a private zone (e.g. Brainstorm's "put two cards from
                // your hand on top of your library"). Cards are placed in
                // selection order (first chosen = top). Expressive Iteration's
                // tracked-set bottom step chains an exile `ParentTarget` tail —
                // detect that continuation shape to honor bottom placement.
                // CR 401.4 + CR 101.4: for an owner arrangement, `chosen` is the
                // whole collected multi-owner arrangement, moved here at once.
                EffectKind::PutAtLibraryPosition => {
                    // CR 731.3a: every owner batch folds physical cards to one
                    // permanent departure, even outside the seeded position domain.
                    let departures = owner_arranged_batches.as_ref().map(|batches| {
                        effects::change_zone::fold_physical_order_to_departures(batches)
                    });
                    let seeds = owner_arranged_batches
                        .filter(|batches| {
                            effects::change_zone::submitted_owner_order_is_physical(state, batches)
                        })
                        .map_or_else(Vec::new, |batches| {
                            library_position.as_ref().map_or_else(Vec::new, |position| {
                                effects::change_zone::submitted_owner_arrangements(
                                    batches, position,
                                )
                            })
                        });
                    let library_position = match library_position {
                        Some(LibraryPosition::Bottom) => LibraryPosition::Bottom,
                        Some(LibraryPosition::NthFromTop { n }) => {
                            LibraryPosition::NthFromTop { n }
                        }
                        _ => LibraryPosition::Top,
                    };
                    // The selected EffectZoneChoice is now consumed. Clear it
                    // before the pipeline may park a CR 616.1 prompt; otherwise
                    // `park_waiting_for` intentionally preserves the stale
                    // choice for Devour's nested-choice path.
                    state.set_waiting_for(WaitingFor::Priority { player });
                    // CR 401.4 + CR 701.20b + CR 701.20d: the owner's arrangement is
                    // ONE batch through the delivery pipeline. Selected cards already
                    // sitting in the library are reordered within the library through
                    // the library authority without constructing a zone-change proposal
                    // or consulting zone-change replacements, while cards entering from
                    // other zones consult replacements.
                    let requests = effect_zone_library_placement_order(
                        departures.as_deref().unwrap_or(&chosen),
                        &library_position,
                    )
                    .into_iter()
                    .map(|card_id| {
                        crate::game::zone_pipeline::ZoneMoveRequest::effect(
                            card_id,
                            Zone::Library,
                            source_id,
                        )
                        .at_library_position(library_position.clone())
                    })
                    .collect();
                    // CR 701.20d: the arrangement is one reorder of each affected
                    // library; the delivery authority settles it before the tail's
                    // reveal cleanup and carries it across a CR 616.1 pause.
                    let library_reorder = zones::LibraryReorderOperation::begin(state, &chosen);
                    let completion =
                        crate::types::game_state::BatchCompletion::EffectZonePutAtLibraryPositionComplete {
                            player,
                            source_id,
                            chosen: chosen.clone(),
                            // CR 401.4: this batch delivers every selected member,
                            // library-origin included, so there is no legacy
                            // reposition subset. A restored non-empty set belongs
                            // to a completion parked by a build that queued only
                            // the non-library moves.
                            library_origin: Vec::new(),
                            library_position,
                        };
                    crate::game::zone_pipeline::move_owner_arranged_batch_then(
                        state,
                        requests,
                        seeds,
                        Some(library_reorder),
                        Some(completion),
                        events,
                    );
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                // CR 608.2d + CR 301.5b: Resolution-time Equipment pick for
                // deferred optional attach (Nahiri, the Lithomancer +2).
                EffectKind::Attach => {
                    let Some(frame) = state
                        .active_ability_continuation_frame()
                        .filter(|frame| frame.pending.attachment_choice.is_some())
                        .cloned()
                    else {
                        return Err(EngineError::InvalidAction(
                            "Attach EffectZoneChoice missing stashed ability".to_string(),
                        ));
                    };
                    let trigger_context = frame.pending.trigger_context.clone();
                    let trigger_firing = frame.pending.trigger_firing;
                    effects::restore_continuation_trigger_firing(state, trigger_firing);
                    let trigger_snapshot = trigger_context.as_ref().map(|context| {
                        crate::game::triggers::push_resolving_trigger_context(state, context)
                    });
                    set_priority(state, player);
                    let resolve_result = effects::attach::resolve_selected_attachment_choice(
                        &mut *state,
                        &chosen,
                        events,
                    );
                    if let Some(snapshot) = trigger_snapshot {
                        crate::game::triggers::restore_trigger_event_context(state, snapshot);
                    }
                    let completed =
                        resolve_result.map_err(|e| EngineError::InvalidAction(e.to_string()))?;
                    if !completed {
                        // CR 608.2c + CR 616.1: A host answer can replace its
                        // marker with the following Equipment-choice child,
                        // and an Attached replacement parks above that same
                        // marker. In either case it remains the next prompt's
                        // exact owner until the resolution reaches priority.
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                    set_priority(state, player);
                    resume_with_error_propagation(state, events)?;
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
                // CR 601.2c + CR 115.1: Resolution-time hand pick for
                // `CastFromZone` (Electrodominance, Baral's Expertise).
                EffectKind::CastFromZone => {
                    let Some(frame) = state
                        .take_active_ability_continuation()
                        .expect("cast choice cannot consume a buried continuation")
                    else {
                        return Err(EngineError::InvalidAction(
                            "CastFromZone EffectZoneChoice missing stashed ability".to_string(),
                        ));
                    };
                    let ability = *frame.pending.chain;
                    if chosen.len() == 1 {
                        // CR 118.12 + CR 608.2c + CR 608.2g: the ability's "If you
                        // do" instruction follows the cast as the ability
                        // continues to resolve, before the cast spell does. It is
                        // parked unperformed before the cast starts; the cast's
                        // commit point marks it performed (CR 601.2i), so a cast
                        // that is undone (CR 734.1) leaves it declined.
                        let if_you_do =
                            effects::cast_from_zone::stash_accepted_cast_if_you_do(state, &ability);
                        let used_during_resolution =
                            effects::cast_from_zone::complete_hand_pick_cast_from_zone(
                                &mut *state,
                                &ability,
                                chosen[0],
                                events,
                            )
                            .map_err(|e| EngineError::InvalidAction(e.to_string()))?;
                        if used_during_resolution {
                            if if_you_do {
                                resume_with_error_propagation(state, events)?;
                            }
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    } else {
                        let permission_grant =
                            effects::cast_from_zone::grant_lingering_permissions(
                                &mut *state,
                                &ability,
                                &chosen,
                                events,
                            )
                            .map_err(|e| EngineError::InvalidAction(e.to_string()))?;
                        if matches!(
                            permission_grant,
                            effects::cast_from_zone::LingeringPermissionGrantResult::NeedsChoice
                        ) {
                            return Ok(ResolutionChoiceOutcome::WaitingFor(
                                state.waiting_for.clone(),
                            ));
                        }
                    }
                }
                // CR 701.68a: Place `count_param` -1/-1 counters on the creature
                // the controller chose. The choice is non-targeted; the pool was
                // restricted to the controller's creatures in `blight::resolve`,
                // with `count = 1`, `min_count = 1`, `up_to = false` — so `chosen`
                // holds exactly one creature.
                // CR 614.1 / CR 614.1a: route through `add_counter_with_replacement`
                // so counter-doubling/modifying replacement effects apply.
                EffectKind::BlightEffect => {
                    let blighted = chosen[0];
                    // CR 701.68c: Snapshot the chosen creature before the
                    // counter-placement replacement pipeline can pause, so
                    // "the creature you blighted" remains available when the
                    // continuation resumes.
                    if let Some(obj) = state.objects.get(&blighted) {
                        let snapshot = crate::types::ability::CostPaidObjectSnapshot::capture(
                            obj,
                            obj.snapshot_for_mana_spent(),
                        );
                        if let Some(frame) = state.active_ability_continuation_frame_mut() {
                            frame
                                .pending
                                .chain
                                .set_effect_context_object_recursive(snapshot);
                        }
                    }
                    if count_param > 0
                        && !effects::counters::add_counter_with_replacement(
                            state,
                            player,
                            blighted,
                            crate::types::counter::CounterType::Minus1Minus1,
                            count_param,
                            // CR 614.16: blight's counters are placed by a
                            // resolving effect.
                            crate::types::proposed_event::CounterCause::ResolvingEffect,
                            events,
                        )
                    {
                        effects::counters::stash_pending_counter_completion(
                            state,
                            effect_kind,
                            source_id,
                        );
                        return Ok(ResolutionChoiceOutcome::WaitingFor(
                            state.waiting_for.clone(),
                        ));
                    }
                }
                // CR 118.3: Cost-payment exile (e.g., Mimeoplasm) uses the same
                // zone-move logic as ChangeZone, but with is_cost_payment always true.
                EffectKind::PayCost => {
                    let dest_zone = destination.ok_or_else(|| {
                        EngineError::InvalidAction(
                            "EffectZoneChoice missing destination for cost payment".to_string(),
                        )
                    })?;
                    let ctx = effects::change_zone::ChangeZoneIterationCtx {
                        source_id,
                        controller: player,
                        performed_by: player,
                        origin: Some(zone),
                        destination: dest_zone,
                        enter_transformed,
                        enters_under_player,
                        // CR 118.3: cost-payment exile is unbounded — no
                        // "until ..." duration idiom pays a cost, so the
                        // round-trip `duration` (always `None` for `PayCost`
                        // producers) is deliberately not threaded here.
                        duration: None,
                        track_exiled_by_source,
                        face_down_in_exile,
                        face_down_profile: face_down_profile.clone(),
                        // CR 611.2e + CR 614.12: carried across the round-trip, never re-derived.
                        with_entry_effect: with_entry_effect.clone(),
                        // CR 303.4f: no restricted instruction raises a card choice.
                        host_restriction: None,
                        library_placement: None,
                        library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                        // CR 118.1: a cost-payment exile is paid, not a forwarded Aura put;
                        // no cost carries a host, so this ctx and the member iterations
                        // below it never attach.
                        enter_attached_to: None,
                    };
                    let events_before_effect = events.len();
                    let chosen_ids: Vec<_> = chosen.to_vec();
                    // CR 118.3 + CR 614.12: cost-payment exile carries no entry
                    // counters; thread the round-trip rider values (always
                    // unconditional for `PayCost` producers) through the same
                    // pre-event member resolution as every other ChangeZone loop.
                    let entry_spec = effects::change_zone::ChangeZoneEntrySpec {
                        entry: effects::change_zone::EntryGateContext {
                            destination: dest_zone,
                            controller_override: enters_under_player,
                            enter_transformed,
                        },
                        source_id,
                        enter_with_counters: &[],
                        conditional_enter_with_counters: &[],
                        enter_tapped,
                        enters_attacking,
                        enters_modified_if: enters_modified_if.as_ref(),
                    };
                    let members = effects::change_zone::resolve_change_zone_member_entries(
                        state,
                        None,
                        &entry_spec,
                        &chosen_ids,
                    );
                    let mut logical_zone_change_group =
                        crate::game::triggers::allocate_logical_zone_change_group(
                            state,
                            &crate::types::game_state::ZoneChangeAnnouncement::all(
                                &chosen_ids,
                                dest_zone,
                            ),
                        );
                    let mut entrants = crate::game::zone_pipeline::SimultaneousEntrants::of(
                        &logical_zone_change_group,
                    );
                    let logical_group_event_start = events.len();
                    crate::game::layers::flush_remote_ability_recipients_before_zone_exit(
                        state,
                        members.iter().map(|member| member.object_id),
                    );
                    for (i, member) in members.iter().enumerate() {
                        let card_id = &member.object_id;
                        let anticipated_pause =
                            effects::change_zone::anticipated_zone_change_delivery(
                                state,
                                *card_id,
                                ctx.destination,
                                ctx.source_id,
                                ctx.face_down_in_exile,
                            );
                        let delivery_start = events.len();
                        let stack_depth_before_zone_move =
                            state.resolution_stack.capture_child_boundary();
                        let owner = effects::change_zone::change_zone_member_owner(
                            logical_zone_change_group.logical_group_id,
                            anticipated_pause.as_ref(),
                        );
                        match effects::change_zone::process_one_zone_move_with_terminal(
                            state,
                            &mut entrants,
                            &ctx,
                            member,
                            owner,
                            crate::game::layers::ExitLayersFlush::GroupAlreadyFlushed,
                            logical_zone_change_group.announced_members(),
                            events,
                        ) {
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::Completed(completion) => {
                                logical_zone_change_group
                                    .record_delivery_completion(*card_id, completion)
                                    .expect("cost-payment zone move records its exact terminal outcome");
                                // CR 118.3: Populate the exile-link index map for cost-payment exile
                                if dest_zone == Zone::Exile {
                                    super::exile_links::push_exiled_with_source_this_turn(
                                        state, *card_id, source_id,
                                    );
                                }
                            }
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsAuraAttachmentChoice => {
                                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                                    state,
                                    &mut logical_zone_change_group,
                                    &events[logical_group_event_start..],
                                )
                                .expect("paused cost-payment zone move retains its explicit delivery prefix");
                                state.push_change_zone_iteration(
                                    crate::types::game_state::PendingChangeZoneIteration {
                                        library_reorder: None,
                                        pending_return_result_producer: None,
                                        logical_zone_change_group,
                                        paused_current: anticipated_pause.map(|mut boundary| {
                                            boundary
                                                .append_delivery_events(&events[delivery_start..]);
                                            boundary.mark_counted();
                                            boundary
                                        }),
                                        remaining: members[i + 1..].to_vec(),
                                        source_id: ctx.source_id,
                                        controller: ctx.controller,
                                        performed_by: ctx.performed_by,
                                        origin: ctx.origin,
                                        destination: ctx.destination,
                                        enter_transformed: ctx.enter_transformed,
                                        enters_under_player: ctx.enters_under_player,
                                        duration: ctx.duration.clone(),
                                        track_exiled_by_source: ctx.track_exiled_by_source,
                                        face_down_in_exile: ctx.face_down_in_exile,
                                        moved_count: None,
                                        face_down_profile: ctx.face_down_profile.clone(),
                                        with_entry_effect: ctx.with_entry_effect.clone(),
                                        host_restriction: ctx.host_restriction.clone(),
                                        library_placement: ctx.library_placement.clone(),
                                        library_shuffle: ctx.library_shuffle,
                                        enter_attached_to: None,
                                        effect_kind,
                                    },
                                );
                                state.set_waiting_for(
                                    super::replacement::replacement_choice_waiting_for(
                                        player, state,
                                    ));
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                            crate::game::zone_pipeline::ZoneMoveTerminalResult::NeedsChoice(choice_player) => {
                                crate::game::triggers::append_and_collect_logical_zone_trigger_segment(
                                    state,
                                    &mut logical_zone_change_group,
                                    &events[logical_group_event_start..],
                                )
                                .expect("paused cost-payment zone move retains its explicit delivery prefix");
                                let paused_current =
                                    crate::game::zone_pipeline::parked_member_boundary(
                                        state,
                                        logical_zone_change_group.logical_group_id,
                                        anticipated_pause,
                                        &events[delivery_start..],
                                    )
                                    .expect("zone-change pause must retain its exact boundary");
                                state.push_change_zone_iteration_after_child(
                                    crate::types::game_state::PendingChangeZoneIteration {
                                        library_reorder: None,
                                        pending_return_result_producer: None,
                                        logical_zone_change_group,
                                        paused_current: Some(paused_current),
                                        remaining: members[i + 1..].to_vec(),
                                        source_id: ctx.source_id,
                                        controller: ctx.controller,
                                        performed_by: ctx.performed_by,
                                        origin: ctx.origin,
                                        destination: ctx.destination,
                                        enter_transformed: ctx.enter_transformed,
                                        enters_under_player: ctx.enters_under_player,
                                        duration: ctx.duration.clone(),
                                        track_exiled_by_source: ctx.track_exiled_by_source,
                                        face_down_in_exile: ctx.face_down_in_exile,
                                        moved_count: None,
                                        face_down_profile: ctx.face_down_profile.clone(),
                                        with_entry_effect: ctx.with_entry_effect.clone(),
                                        host_restriction: ctx.host_restriction.clone(),
                                        library_placement: ctx.library_placement.clone(),
                                        library_shuffle: ctx.library_shuffle,
                                        enter_attached_to: None,
                                        effect_kind,
                                    },
                                    stack_depth_before_zone_move,
                                );
                                state.set_waiting_for(
                                    super::replacement::replacement_choice_waiting_for(
                                        choice_player,
                                        state,
                                    ));
                                return Ok(action_result_outcome(
                                    events,
                                    state.waiting_for.clone(),
                                ));
                            }
                        }
                    }
                    crate::game::triggers::complete_logical_zone_trigger_collection(
                        state,
                        &mut logical_zone_change_group,
                        &mut events[logical_group_event_start..],
                    )
                    .expect("completed cost-payment zone move owns every terminal member outcome");
                    triggers::mark_logical_zone_events_consumed_before_priority_from(
                        state,
                        &logical_zone_change_group,
                        events,
                        logical_group_event_start,
                        EntryOccurrenceCollector::Owner,
                        ConsumedTriggerEventScope::OrdinaryCollectorsOnly,
                        triggers::DelayedDepartureHandoff::AllButEntries,
                    );
                    let events_after_move = events.len();
                    // CR 614.12a: this `EffectZoneChoice` was the interactive payment of an
                    // optional `MayCost` replacement's accept (e.g. Mimeoplasm's
                    // "exile two creature cards from graveyards"). The cost is
                    // now paid, so resume the parked replacement with the accept index —
                    // `continue_replacement` sees `may_cost_paid: true`, pays any
                    // `may_cost_remaining`, and finishes entering the permanent.
                    if state
                        .pending_replacement
                        .as_ref()
                        .is_some_and(|pending| pending.may_cost_paid)
                    {
                        let waiting_for =
                            super::engine_replacement::handle_replacement_choice(state, 0, events)?;
                        if let Some(outcome) = batch_or_drain_observer_triggers(
                            state,
                            events,
                            events_before_effect,
                            events_after_move,
                            true,
                        ) {
                            return Ok(outcome);
                        }
                        return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
                    }
                }
                other => {
                    return Err(EngineError::InvalidAction(format!(
                        "EffectZoneChoice unsupported for {other:?}"
                    )));
                }
            }

            if let Some(snapshot) = effects::parent_referent_context_from_events(
                state,
                &events[events_before_effect..],
                true,
            ) {
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    if matches!(effect_kind, EffectKind::ChangeZone) {
                        effects::become_copy::bind_moved_pick(
                            &mut frame.pending.chain,
                            source_id,
                            &snapshot,
                        );
                    }
                    frame
                        .pending
                        .chain
                        .set_effect_context_object_recursive(snapshot);
                }
            }
            if matches!(
                effect_kind,
                EffectKind::Sacrifice
                    | EffectKind::ChangeZone
                    | EffectKind::BounceAll
                    | EffectKind::Tap
                    | EffectKind::Untap
                    | EffectKind::PutAtLibraryPosition
                    | EffectKind::CastFromZone
            ) && state.active_ability_continuation().is_some()
            {
                let tracked = if matches!(effect_kind, EffectKind::Sacrifice) {
                    events[events_before_effect..]
                        .iter()
                        .filter_map(|event| match event {
                            GameEvent::PermanentSacrificed { object_id, .. } => Some(*object_id),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                } else {
                    chosen.clone()
                };
                publish_effect_zone_choice_tracked_set(
                    state,
                    effect_kind,
                    destination,
                    &tracked,
                    library_position,
                    false,
                );
            }
            if matches!(effect_kind, EffectKind::ChangeZone) {
                if let Some(cause) = destination.and_then(effects::this_way_cause_for_zone) {
                    let count = effects::change_zone::count_selected_zone_arrivals(
                        &events[events_before_effect..],
                        &chosen,
                        destination.expect("ChangeZone destination checked above"),
                    );
                    effects::stamp_active_player_action_completion(
                        state,
                        source_id,
                        crate::types::ability::EffectResolutionResult { cause, count },
                    );
                }
            }
            state.last_effect_count = Some(chosen.len() as i32);
            events.push(GameEvent::EffectResolved {
                kind: effect_kind,
                source_id,
                subject: None,
            });
            // Mark the end of the battlefield-exit events produced by this
            // handler (Sacrifice / ChangeZone / BounceAll) — the slice
            // `events[events_before_effect..events_after_move]` is the exact
            // set of dies-events whose triggers issue #423 must not lose. The
            // continuation drained below emits after `events_after_move`;
            // `batch_or_drain_observer_triggers` collects that suffix too
            // (issue #11931).
            let events_after_move = events.len();

            // CR 608.2c + CR 400.7: republish the resolution-local "moved this
            // way" ledger from the moves THIS selection performed, mirroring
            // the synchronous publish `resolve_ability_chain` runs after an
            // effect that completes without pausing. A parent effect that
            // paused for this prompt already stamped `last_zone_changed_ids`
            // from its own event slice, which was still EMPTY — so a
            // `ZoneChangedThisWay` rider (Town Greeter's "If you put a Town
            // card into your hand this way, you gain 2 life", issue #8455)
            // deferred onto the continuation would be re-evaluated by the
            // drain below against that empty set and silently dropped, while
            // its negated twin ("If you didn't put a card onto the battlefield
            // this way", Rulik Mons) would fire unconditionally. The sibling
            // interactive paths already republish here — `DiscardChoice` in
            // `finalize_discard_choice_completion`, surveil in
            // `BatchCompletion::SurveilKeepOnTop`, dig in `RevealRestPile`.
            //
            // Unconditional, exactly like that synchronous publish: `Sacrifice`
            // never reaches here (every arm of its completion match diverges),
            // and a kind that moved nothing republishes the empty set the
            // synchronous path would have written anyway.
            state.last_zone_changed_ids = events[events_before_effect..events_after_move]
                .iter()
                .filter_map(|event| match event {
                    GameEvent::ZoneChanged { object_id, .. } => Some(*object_id),
                    _ => None,
                })
                .collect();
            state.supersede_discard_zone_change_ledger();

            // Step B: resolve the reflexive `WhenYouDo` continuation (Grist's
            // `[-2]`). `waiting_for` is still `Priority` here, so
            // `resume_with_error_propagation`'s guard passes and
            // `drain_pending_continuation` runs.
            set_priority(state, player);
            resume_with_error_propagation(state, events)?;

            // CR 603.2 + CR 603.3b: Issue #423 — dispatch the dies-triggers
            // produced by this handler's permanent move (Undying CR 702.93a,
            // Blood Artist-class observers). `PutAtLibraryPosition` moves cards
            // within library/hand and emits no battlefield-exit events.
            let moves_permanents = matches!(
                effect_kind,
                EffectKind::Sacrifice | EffectKind::ChangeZone | EffectKind::BounceAll
            );
            if moves_permanents {
                if matches!(effect_kind, EffectKind::Sacrifice) {
                    // CR 603.10a: the chosen permanents left the battlefield together
                    // in this single resolution event, so co-departing
                    // leaves-the-battlefield observers among them (Blood Artist among
                    // the sacrificed group) observe each other. Stamp only the
                    // sub-slice this handler produced — never the whole events vector —
                    // so earlier sequential departures in this resolution aren't grouped
                    // with these.
                    super::zones::mark_simultaneous_departures(
                        &mut events[events_before_effect..events_after_move],
                        &super::zones::departed_subset(state, &chosen),
                    );
                }
                if let Some(outcome) = batch_or_drain_observer_triggers(
                    state,
                    events,
                    events_before_effect,
                    events_after_move,
                    true,
                ) {
                    return Ok(outcome);
                }
            }
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::DrawnThisTurnTopdeckChoice {
                player,
                cards,
                count,
                min_count,
                life_payment,
                source_id,
            },
            GameAction::SelectCards { cards: chosen },
        ) => {
            match effects::drawn_this_turn_choice::handle_topdeck_choice(
                state,
                effects::drawn_this_turn_choice::TopdeckChoice {
                    player,
                    eligible: &cards,
                    count,
                    min_count,
                    life_payment,
                    source_id,
                    chosen_to_topdeck: &chosen,
                },
                events,
            )
            .map_err(|error| EngineError::InvalidAction(error.to_string()))?
            {
                crate::game::zone_pipeline::BatchMoveResult::Done => {}
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(
                        state.waiting_for.clone(),
                    ));
                }
            }
            // Issue #423 audit: `handle_topdeck_choice` moves cards between the
            // hand and the top of the library — never off the battlefield — so
            // it produces no dies-triggers and needs no collection here.
            set_priority(state, player);
            resume_with_error_propagation(state, events)?;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Player { .. },
                source: None,
                persist_player: None,
                player,
                options,
                ..
            },
            GameAction::ChooseOption { choice },
        ) if effects::choose::awaits_table_quality_team_order(state)
            || effects::scoped_discard::awaits_team_order(state)
            || effects::scoped_library_search::awaits_team_order(state)
            || state
                .pending_cleanup_discards
                .as_ref()
                .is_some_and(|batch| !batch.choices.is_empty())
            || zone_pipeline::staged_discard_replacement_order_pending(state) =>
        {
            let seat = choice
                .parse::<u8>()
                .ok()
                .filter(|_| options.contains(&choice))
                .map(crate::types::player::PlayerId)
                .ok_or_else(|| {
                    EngineError::InvalidAction(
                        "Choose a player with an outstanding decision".into(),
                    )
                })?;
            if effects::choose::awaits_table_quality_team_order(state) {
                effects::choose::choose_table_quality_team_order(state, seat).ok_or_else(|| {
                    EngineError::InvalidAction("No quality decision for that player".into())
                })?;
                set_priority(state, player);
                resume_with_error_propagation(state, events)?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            if effects::scoped_discard::awaits_team_order(state) {
                effects::scoped_discard::choose_team_order(state, seat)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            if effects::scoped_library_search::awaits_team_order(state) {
                effects::scoped_library_search::choose_team_order(state, seat)
                    .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            let next = turns::choose_cleanup_discarder(state, seat)
                .or_else(|| {
                    zone_pipeline::choose_staged_discard_replacement_player(state, seat, events)
                })
                .ok_or_else(|| {
                    EngineError::InvalidAction("No discard decision for that player".into())
                })?;
            public_state::sync_waiting_for(state, &next);
            ResolutionChoiceOutcome::WaitingFor(next)
        }
        (
            WaitingFor::NamedChoice {
                purpose: _,
                substituted_quality,
                prior_quality_choices,
                decision_subject_id,
                player,
                options,
                choice_type,
                mut source,
                persist_player,
                // MUST stay a wildcard. The published contract is a projection of
                // `choice_type`, and validation below consults that single
                // authority directly (`accepts_free_entry_answer`) — so a client
                // cannot widen its own domain by echoing back a different one.
                // Binding this to a literal instead would make the arm miss every
                // prompt that HAS a contract, i.e. every free-entry answer would
                // fall through to "action not allowed".
                free_entry: _,
            },
            GameAction::ChooseOption { choice },
        ) => {
            // CR 201.4: the OPEN card-name prompt has no option list, so every name
            // in the Oracle card reference is its domain and `all_card_names` is the
            // only membership test there is. A CLOSED, Oracle-listed domain (Garth
            // One-Eye) is the opposite: the legal answers are the ones the prompt
            // published, and CR 608.2d has already removed from that list every name this source
            // committed before ("a card name that hasn't been chosen"). Validating
            // a closed domain against the global card list would accept both a
            // seventh name and a name already used — the option list is the
            // authority here, and this is the seam that enforces it (the client's
            // `allow_arbitrary` projection is a hint, not a check).
            if let ChoiceType::CardName {
                options: domain, ..
            } = &choice_type
            {
                if domain.is_empty() {
                    let lower = choice.to_lowercase();
                    if !state
                        .all_card_names
                        .iter()
                        .any(|name| name.to_lowercase() == lower)
                    {
                        return Err(EngineError::InvalidAction(format!(
                            "Invalid card name '{}'",
                            choice
                        )));
                    }
                } else if !options.contains(&choice) {
                    return Err(EngineError::InvalidAction(format!(
                        "Invalid card name '{}', must be one of: {:?}",
                        choice, options
                    )));
                }
            } else if let Some(accepted) = choice_type.accepts_free_entry_answer(&choice) {
                // CR 107.1a/b + CR 608.2d: a free-entry choice has no option list
                // to check membership against, so it is validated by RULE instead
                // — "a number 0 or greater" accepts any nonnegative integer the
                // engine's `i32` quantity domain can represent. Routed through the
                // shared authority on `ChoiceType` so the AI's legal-action
                // enumeration cannot disagree with this seam about what is legal.
                if !accepted {
                    return Err(EngineError::InvalidAction(format!(
                        "Invalid number '{choice}' for this choice"
                    )));
                }
            } else if !options.contains(&choice) {
                return Err(EngineError::InvalidAction(format!(
                    "Invalid choice '{}', must be one of: {:?}",
                    choice, options
                )));
            }
            if let Some(original) = substituted_quality {
                let substitute = choice
                    .parse::<u8>()
                    .map(crate::types::player::PlayerId)
                    .map_err(|_| EngineError::InvalidAction("Invalid substitute chooser".into()))?;
                if !crate::game::players::is_alive(state, substitute) {
                    return Err(EngineError::InvalidAction(
                        "The substitute chooser has left the game".into(),
                    ));
                }
                let waiting_for = WaitingFor::NamedChoice {
                    purpose: None,
                    player: substitute,
                    choice_type: original.choice_type,
                    options: original.options,
                    source,
                    persist_player,
                    free_entry: None,
                    decision_subject_id,
                    prior_quality_choices,
                    substituted_quality: None,
                };
                public_state::sync_waiting_for(state, &waiting_for);
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            if source
                .as_ref()
                .is_some_and(|source| !source.has_matching_context())
            {
                return Err(EngineError::InvalidAction(
                    "NamedChoice has incoherent source authority".to_string(),
                ));
            }

            if let Some(pending) = source
                .as_mut()
                .and_then(|source| source.pending_mana_ability.take())
            {
                let recipient = choice
                    .parse::<u8>()
                    .map(crate::types::player::PlayerId)
                    .map_err(|_| EngineError::InvalidAction("Invalid mana recipient".into()))?;
                let waiting_for = mana_abilities::handle_choose_mana_recipient(
                    state, &pending, recipient, events,
                )?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }

            // CR 608.2d: a chosen card name is public information; surface it for
            // every naming (resolving instruction or as-enters choice) so the log
            // shows what was named.
            if matches!(choice_type, ChoiceType::CardName { .. }) {
                events.push(GameEvent::CardNamed {
                    player_id: player,
                    source_id: source
                        .as_ref()
                        .and_then(|source| naming_source(state, source)),
                    name: choice.clone(),
                });
            }

            // CR 614.12a: a pre-entry as-enters choice answers the parked
            // battlefield entry, not a resolving ability — no object binding and
            // no continuation.
            if source.as_ref().is_some_and(|source| {
                source.binding == crate::types::game_state::NamedChoiceSourceBinding::PendingEntry
            }) {
                let waiting_for = crate::game::engine_replacement::handle_entry_named_choice(
                    state,
                    &choice_type,
                    &choice,
                    events,
                )?;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }

            // CR 607.2d + CR 613.1: Persist the chosen attribute on the source
            // (Morophon buffs, Pithing Needle prohibitions, Serra's Emissary
            // protection, Sewer Nemesis CDA, …), recompute layers for the
            // layer-affecting choice kinds, and record `last_named_choice`.
            // Single authority shared with the random `Effect::Choose` resolver.
            let source_id = source
                .as_ref()
                .map(|source| source.prompt.identity.reference.object_id);
            let updated_context = effects::choose::bind_named_choice(
                state,
                &choice_type,
                &choice,
                source.as_mut(),
                persist_player,
                None,
            );
            // CR 101.4 + CR 608.2d: additionally record a chosen NUMBER on the
            // player who chose it, so a later clause can read every player's
            // answer back ("the highest number", "each player who didn't choose
            // the lowest number"). Additive to the source binding above.
            effects::choose::record_player_chosen_number(state, player, &choice_type, &choice);
            if let Some(seat) = persist_player {
                effects::choose::record_player_quality_choice(state, seat, &choice_type, &choice);
            }
            if let Some(context) = updated_context {
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    if matches!(choice_type, ChoiceType::CardName { .. }) {
                        frame
                            .pending
                            .chain
                            .update_trigger_source_context_through_chain(context);
                    } else {
                        frame
                            .pending
                            .chain
                            .update_trigger_source_context_in_resolution_segment(context);
                    }
                }
            }
            if choice_type.is_card_predicate_guess() {
                events.push(GameEvent::CardPredicateGuessMade {
                    player_id: player,
                    source_id,
                    choice: choice.clone(),
                });
            }

            if choice_type.chooses_player() {
                if let Ok(pid) = choice.parse::<u8>() {
                    record_own_player_choice(
                        state,
                        source.as_ref(),
                        crate::types::player::PlayerId(pid),
                    );
                }
            }

            let waiting_for = finish_with_continuation(state, player, events);
            if !matches!(waiting_for, WaitingFor::Priority { .. }) {
                state.last_named_choice = None;
                return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
            }
            if let Some(pending) = state.pending_cast.take() {
                if pending.activation_ability_index.is_some() {
                    let next = casting_costs::finish_activated_ability_at_payment_boundary(
                        state, player, *pending, events,
                    )?;
                    state.set_waiting_for(next);
                } else {
                    // CR 601.2c + CR 601.2f (mirrors the identical fix for
                    // GameAction::DistributeAmong in engine.rs): a NamedChoice
                    // pause can occur after targets are already known, so the
                    // total cost — including any target-dependent surcharge
                    // (Strive, CR 207.2c) — must be re-derived through the
                    // single cost-determination authority
                    // (`finish_pending_cast_cost_or_pay`) rather than paying
                    // the cost that was locked in earlier in the casting
                    // sequence, before this resumption point. The
                    // clone-and-restore-on-Err mirrors
                    // `finalize_mana_payment`'s `pending_for_restore` pattern
                    // (CR 601.2h, "unpayable costs can't be paid") since
                    // `state.pending_cast` is already taken (`None`) here and
                    // `finish_pending_cast_cost_or_pay`'s downstream chain has
                    // no restore-on-error wrapper of its own.
                    let pending_for_restore = pending.clone();
                    let ability = pending.ability.clone();
                    let cost = pending.cost.clone();
                    let next = match casting_costs::finish_pending_cast_cost_or_pay(
                        state, player, *pending, *ability, cost, events,
                    ) {
                        Ok(waiting_for) => waiting_for,
                        Err(err) => {
                            state.pending_cast = Some(pending_for_restore);
                            return Err(err);
                        }
                    };
                    state.set_waiting_for(next);
                }
            } else if let Some(source) = source
                .as_ref()
                .filter(|source| {
                    source.is_exact_object_and_resolution()
                        && source.prompt.identity.expected_zone == Zone::Battlefield
                        // CR 614.12a: a copied choice may still owe entry counters.
                        // Its witnessed tail owns replay after those settle.
                        && !effects::counters::copy_entry_completion_is_ready(state)
                        && !state.deferred_entry_events.is_empty()
                })
                .map(|source| source.prompt.identity.reference.object_id)
            {
                // CR 603.2 + CR 614.12a (#830): an "As it enters, choose …"
                // replacement (Valgavoth's Lair, the Thriving lands) paused this
                // permanent's battlefield entry on a persisted `NamedChoice`, so
                // the entry's `ZoneChanged` never reached the priority-time
                // trigger collection (`run_post_action_pipeline`). The capture in
                // `engine_replacement::capture_deferred_entry_events_if_mid_entry_choice`
                // stashed that event into `state.deferred_entry_events`; now that
                // the chosen attribute is folded onto the entering permanent,
                // replay it through the shared deferred-entry authority so every
                // ETB observer (constellation like Doomwake Giant, Soul Warden, …)
                // fires against the realized post-choice object. The helper drains
                // the pending continuation (so this arm fully replaces the plain
                // `drain_pending_continuation` below) and surfaces any interactive
                // trigger pause (OrderTriggers / DistributeAmong / target
                // selection) that drain raised.
                //
                // Gated on the park holding this permanent's entry so a non-entry
                // persisted `NamedChoice` (Pithing Needle naming, Morophon type
                // choice) takes the unchanged `else` path below, whatever another
                // entrant has parked — the disambiguator that keeps the working
                // path byte-for-byte intact.
                // `last_named_choice` is left set across the helper's continuation
                // drain (cleared after, mirroring the plain path) so any dependent
                // continuation reads the answer.
                let replay = crate::game::engine_replacement::replay_deferred_entry_events(
                    state, source, events,
                )?;
                state.last_named_choice = None;
                if let Some(waiting_for) = replay {
                    return Ok(ResolutionChoiceOutcome::WaitingFor(waiting_for));
                }
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            state.last_named_choice = None;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 608.2d + CR 608.2e: an opponent / the defending player answered the
        // guess. Compute correctness against the UNFILTERED state, record the
        // guessed value for downstream reads, stamp the outcome onto the stashed
        // branch chain, then drain it synchronously under the source controller.
        (
            WaitingFor::OpponentGuess {
                player: guesser,
                options,
                choice_type,
                source,
                owner,
                proposition_truth,
            },
            GameAction::ChooseOption { choice },
        ) => {
            // (a) Validate the guess is a legal option.
            if !options.contains(&choice) {
                return Err(EngineError::InvalidAction(format!(
                    "Invalid guess '{}', must be one of: {:?}",
                    choice, options
                )));
            }

            // (b) Correctness, resolved against the unfiltered GameState.
            let owner = owner.as_ref().ok_or_else(|| {
                EngineError::InvalidAction(
                    "OpponentGuess is missing its private answer-time authority".to_string(),
                )
            })?;
            if !source.matches_owner(owner) {
                return Err(EngineError::InvalidAction(
                    "OpponentGuess has incoherent source authority".to_string(),
                ));
            }
            let outcome = if effects::opponent_guess::guess_is_correct(
                &options,
                &choice,
                proposition_truth,
                owner.committed_choice.as_ref(),
            ) {
                GuessOutcome::Correct
            } else {
                GuessOutcome::Incorrect
            };

            // (c) Record the guessed value WITHOUT persisting it to the source.
            // "they lose life equal to the number they guessed" reads the
            // guesser's value via `QuantityRef::Variable` -> `last_named_choice`.
            // Supplying no source binding records that value without pushing a
            // `ChosenAttribute::Number` (only an exact-object binding can push),
            // keeping the source's committed-number history
            // (which drives BOTH the DistinctFromSourceHistory exclusion AND the
            // last-committed read) guesser-free. Only meaningful for a committed
            // number guess; propositions carry no downstream guessed-value read.
            if proposition_truth.is_none() {
                effects::choose::bind_named_choice(state, &choice_type, &choice, None, None, None);
            }

            // (d) Stamp the outcome across the stashed continuation chain so each
            // branch head re-evaluates `Guessed { outcome }` against it on drain.
            // Also expose the guesser as a front player target so a "they lose
            // life ..." `ParentTarget` anaphor in a branch resolves to them
            // (CR 608.2d — the guesser is the player the branch acts on).
            if let Some(frame) = state.active_ability_continuation_frame_mut() {
                frame
                    .pending
                    .chain
                    .set_guess_outcome_recursive(Some(outcome));
                frame
                    .pending
                    .chain
                    .push_front_player_target_recursive(guesser);
            }

            // (e) Priority to the source CONTROLLER (the player resolving this
            // ability), not the guesser — the guesser only answered a sub-prompt;
            // the resolution continues under the controller (e.g. Seventh
            // Doctor's "you may cast it" CastOffer is to the controller). This
            // also clears the OpponentGuess wait so the drain's guard passes.
            let controller = source.prompt.controller;
            set_priority(state, controller);
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled guess choice must resume its continuation");
            // Cleared ONLY after the synchronous drain (mirrors NamedChoice), so
            // the wrong/right branch's "number they guessed" read sees it.
            state.last_named_choice = None;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // Alchemy spellbook draft: the player chose a card from the source's
        // spellbook — conjure it, then resume the rest of the ability chain.
        (
            WaitingFor::SpellbookDraft {
                player,
                source_id,
                options,
                destination,
                tapped,
            },
            GameAction::SubmitSpellbookDraft { card },
        ) => {
            crate::game::effects::spellbook::complete_draft(
                state,
                player,
                source_id,
                &options,
                &card,
                destination,
                tapped,
                events,
            )
            .map_err(|e| EngineError::InvalidAction(format!("spellbook draft: {e:?}")))?;
            ResolutionChoiceOutcome::WaitingFor(
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    finish_with_continuation(state, player, events)
                } else {
                    state.waiting_for.clone()
                },
            )
        }
        (
            WaitingFor::DamageSourceChoice {
                player,
                source_filter,
                options,
            },
            GameAction::ChooseDamageSource { source },
        ) => {
            if !options.contains(&source) {
                return Err(EngineError::InvalidAction(
                    "Invalid damage source choice".to_string(),
                ));
            }

            state.last_chosen_damage_source = Some(ChosenDamageSource {
                source_id: source,
                source_filter,
            });
            set_priority(state, player);
            super::engine::resume_pending_continuation_if_priority(state, events)
                .expect("a settled damage-source choice must resume its continuation");
            state.last_chosen_damage_source = None;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (
            WaitingFor::ChooseRingBearer { player, candidates },
            GameAction::ChooseRingBearer { target },
        ) => {
            if !candidates.contains(&target) {
                return Err(EngineError::InvalidAction(
                    "Invalid ring-bearer choice".to_string(),
                ));
            }
            let event_start = events.len();
            super::effects::ring::complete_temptation(state, player, Some(target), events);
            let waiting_for = finish_with_continuation(state, player, events);
            // CR 603.2 + CR 701.54: RingTemptsYou observer triggers are batched
            // while ChooseRingBearer pauses spell resolution (issue #1017).
            if let Some(outcome) =
                batch_or_drain_observer_triggers(state, events, event_start, events.len(), false)
            {
                return Ok(outcome);
            }
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        // CR 709.5f-g: the controller picked which door (half) of the targeted
        // Room to lock/unlock. Validate the (op, door) pair is one the prompt
        // offered, apply the primitive (unlocking emits `RoomDoorUnlocked` so
        // CR 709.5h-i triggers fire), then drain the parked continuation.
        (
            WaitingFor::ChooseRoomDoor {
                player,
                object_id,
                options,
            },
            GameAction::ChooseRoomDoor {
                object_id: chosen_object,
                op,
                door,
            },
        ) => {
            if chosen_object != object_id || !options.contains(&(op, door)) {
                return Err(EngineError::InvalidAction(
                    "Invalid room-door choice — not an offered (operation, door)".to_string(),
                ));
            }
            let events_before = events.len();
            effects::set_room_door_lock::apply_door_op(state, object_id, player, op, door, events);
            let waiting_for = finish_with_continuation(state, player, events);
            // CR 603.2 + CR 709.5h-i: an effect-driven unlock can trigger
            // "when you unlock"/"when you fully unlock" abilities; batch or
            // dispatch them now that the choice has resolved.
            if let Some(outcome) =
                batch_or_drain_observer_triggers(state, events, events_before, events.len(), false)
            {
                return Ok(outcome);
            }
            ResolutionChoiceOutcome::WaitingFor(waiting_for)
        }
        (WaitingFor::ChooseDungeon { player, options }, GameAction::ChooseDungeon { dungeon }) => {
            if !options.iter().any(|o| o.dungeon == dungeon) {
                return Err(EngineError::InvalidAction(
                    "Invalid dungeon choice".to_string(),
                ));
            }
            let events_before_venture = events.len();
            effects::venture::handle_choose_dungeon(state, player, dungeon, events);
            if let Some(waiting_for) =
                super::engine::begin_pending_trigger_target_selection(state, events)?
            {
                state.set_waiting_for(waiting_for.clone());
            }
            // CR 603.2 + CR 309.4c: RoomEntered from the chosen dungeon must dispatch
            // card triggers such as "Whenever you venture into the dungeon" (issue #1297).
            // The resolution-choice path does not run `run_post_action_pipeline`.
            if let Some(outcome) = batch_or_drain_observer_triggers(
                state,
                events,
                events_before_venture,
                events.len(),
                false,
            ) {
                return Ok(outcome);
            }
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::ChooseDungeonRoom {
                player,
                dungeon,
                options,
                ..
            },
            GameAction::ChooseDungeonRoom { room_index },
        ) => {
            if !options.iter().any(|o| o.index == room_index) {
                return Err(EngineError::InvalidAction(
                    "Invalid dungeon room choice".to_string(),
                ));
            }
            let events_before_venture = events.len();
            effects::venture::handle_choose_room(state, player, dungeon, room_index, events);
            if let Some(waiting_for) =
                super::engine::begin_pending_trigger_target_selection(state, events)?
            {
                state.set_waiting_for(waiting_for.clone());
            }
            if let Some(outcome) = batch_or_drain_observer_triggers(
                state,
                events,
                events_before_venture,
                events.len(),
                false,
            ) {
                return Ok(outcome);
            }
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        (
            WaitingFor::SpecializeColor {
                player,
                object_id,
                options,
            },
            GameAction::ChooseSpecializeColor { color },
        ) => {
            if !options.contains(&color) {
                return Err(EngineError::InvalidAction(
                    "Invalid specialize color choice".to_string(),
                ));
            }
            effects::specialize::handle_choose_specialize_color(
                state, player, object_id, &options, color, events,
            )?;
            ResolutionChoiceOutcome::WaitingFor(finish_with_continuation(state, player, events))
        }
        // CR 101.4c + CR 616.1: the chooser picks which of their held
        // decisions to make first; that decision is then asked.
        (
            WaitingFor::ReplacementDecisionOrder { objects, .. },
            GameAction::SelectCards { cards },
        ) => {
            let [object] = cards.as_slice() else {
                return Err(EngineError::InvalidAction(
                    "Choose exactly one replacement decision to make first".to_string(),
                ));
            };
            if !objects.contains(object) {
                return Err(EngineError::InvalidAction(
                    "That object has no replacement decision to make".to_string(),
                ));
            }
            let waiting = crate::game::zone_pipeline::publish_selected_staged_decision(
                state, *object, events,
            )
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "No staged replacement decision is held for that object".to_string(),
                )
            })?;
            ResolutionChoiceOutcome::WaitingFor(waiting)
        }
        (WaitingFor::ChooseLegend { candidates, .. }, GameAction::ChooseLegend { keep }) => {
            if !candidates.contains(&keep) {
                return Err(EngineError::InvalidAction(
                    "Invalid legend choice — not a candidate".to_string(),
                ));
            }
            let to_remove: Vec<_> = candidates
                .iter()
                .filter(|&&id| id != keep)
                .copied()
                .collect();
            // CR 704.5j + CR 614.6 + CR 603.10a: the losing legends are put into
            // their owners' graveyards simultaneously as a single state-based
            // action. Route them through the zone-change pipeline so a `Moved`
            // graveyard→exile redirect (Rest in Peace / Leyline of the Void)
            // fires on each — the raw `move_to_zone` never proposed the inner
            // ZoneChange, silently dropping those redirects. `move_objects_
            // simultaneously` co-stamps the departures so leaves-the-battlefield
            // observers see each other (CR 603.10a). The legends move themselves
            // as an SBA (no external source), so each anchors its own
            // attribution. A CR 616.1 ordering choice mid-batch parks the prompt
            // and stashes the undelivered tail; surface the parked prompt instead
            // of clobbering it with `Priority`.
            let reqs: Vec<_> = to_remove
                .into_iter()
                .map(|id| {
                    crate::game::zone_pipeline::ZoneMoveRequest::effect(id, Zone::Graveyard, id)
                })
                .collect();
            match crate::game::zone_pipeline::move_objects_simultaneously(state, reqs, events) {
                crate::game::zone_pipeline::SimultaneousMoveResult::Done => {
                    ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority {
                        // CR 704.3 + CR 800.4j: the check that raised this choice can also have removed the active player.
                        player: super::engine::living_priority_seat(state),
                    })
                }
                crate::game::zone_pipeline::SimultaneousMoveResult::NeedsChoice(_) => {
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
            }
        }
        // CR 702.140c + CR 731.2a: The mutate spell's controller chose whether the
        // spell merges on top of or under the target creature. `merge::handle_mutate_
        // merge_choice` validates the actor, performs the merge (CR 731.2), and
        // returns to priority so the `Mutated` event's triggers/SBAs are processed.
        (
            WaitingFor::MutateMergeChoice { player, .. },
            GameAction::ChooseMutateMergeSide { side },
        ) => {
            let waiting =
                crate::game::merge::handle_mutate_merge_choice(state, player, side, events)?;
            ResolutionChoiceOutcome::WaitingFor(waiting)
        }
        // CR 702.99a: The resolving Cipher spell's controller chose a creature to
        // encode the card on (or declined). `cipher::handle_encode_choice`
        // exiles+links on accept or routes the card to its graveyard on decline,
        // then resolution is complete — return to priority so the resulting zone
        // change's triggers/SBAs are processed.
        (WaitingFor::CipherEncodeChoice { card_id, .. }, GameAction::CipherEncode { creature }) => {
            // CR 616.1: a declined cipher card hitting a graveyard→exile redirect
            // can surface a replacement-ordering choice, which `handle_encode_choice`
            // parks centrally via `move_object`. Surface the parked prompt instead
            // of clobbering it with `Priority`; otherwise resolution is complete,
            // so return to priority and let the resulting zone change's triggers /
            // SBAs process.
            // CR 702.99a: the offer's own frame owns this prompt (issue #7470),
            // so consume it BEFORE the card moves — the encode's zone change can
            // park frames of its own, and a stale owner underneath them would
            // fail `validate` at the next prompt. This holds for BOTH answers:
            // a decline (`creature: None`) ends the offer just as an acceptance
            // does, so it must consume the owner just as an acceptance does.
            //
            // The error is surfaced rather than swallowed: it means some other
            // frame is sitting on top of this prompt's owner, which is the exact
            // corruption this frame was introduced to make impossible. `Ok(None)`
            // is not that — it is an empty stack, i.e. no owner to leave stale,
            // which is what a game saved before this frame existed restores as.
            state
                .take_active_cipher_encode_frame()
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            match crate::game::cipher::handle_encode_choice(state, card_id, creature, events) {
                crate::game::zone_pipeline::ZoneMoveResult::Done => {
                    ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority {
                        player: state.active_player,
                    })
                }
                crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
                | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                    ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                }
            }
        }
        // CR 903.9a: Owner decides whether to return their commander to the command zone.
        // Decline leaves it in its current zone and marks that stay so the SBA
        // loop does not re-ask; a settled zone change clears that mark for a
        // fresh arrival.
        (
            WaitingFor::CommanderZoneChoice { commander_id, .. },
            GameAction::DecideOptionalEffect { accept },
        ) => {
            if accept {
                // CR 614.1 + CR 616.1: The owner-elected return is a replaceable
                // zone change. Preserve a centrally parked replacement prompt
                // rather than clobbering it with Priority; its generic resume
                // boundary finishes delivery and returns to priority.
                let mut request = crate::game::zone_pipeline::ZoneMoveRequest::state_based_action(
                    commander_id,
                    Zone::Command,
                );
                request.cause = crate::game::zone_pipeline::ZoneChangeCause::CommanderRuleReturn;
                match crate::game::zone_pipeline::move_object(state, request, events) {
                    crate::game::zone_pipeline::ZoneMoveResult::Done => {
                        ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority {
                            // CR 903.9a + CR 704.3 + CR 800.4j: the check that raised this choice can also have removed the active player.
                            player: super::engine::living_priority_seat(state),
                        })
                    }
                    crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
                    | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
                        ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
                    }
                }
            } else {
                // CR 903.9a: the owner leaves the commander where it is.
                let commander = crate::types::identifiers::ObjectIncarnationRef::from_object(
                    &state.objects[&commander_id],
                );
                crate::game::ledger::resolve_and_apply_ledger_edit(
                    state,
                    crate::types::resolved_commands::ResolvedLedgerEdit::CommanderZoneReturnDeclined {
                        commander,
                    },
                )
                .expect("the offered commander awaits its return");
                ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority {
                    player: super::engine::living_priority_seat(state),
                })
            }
        }
        // CR 310.11 + CR 704.5x: controller assigns the battle's new
        // protector. Re-running the SBA fixpoint (via the Priority resumption) will
        // find any remaining battles still needing reassignment.
        (
            WaitingFor::BattleProtectorChoice {
                battle_id,
                candidates,
                ..
            },
            GameAction::ChooseBattleProtector { protector },
        ) => {
            if !candidates.contains(&protector) {
                return Err(EngineError::InvalidAction(
                    "Invalid battle protector choice — not a candidate".to_string(),
                ));
            }
            if let Some(obj) = state.objects.get_mut(&battle_id) {
                obj.chosen_attributes
                    .retain(|a| !matches!(a, ChosenAttribute::Player(_)));
                obj.chosen_attributes
                    .push(ChosenAttribute::Player(protector));
            }
            ResolutionChoiceOutcome::WaitingFor(WaitingFor::Priority {
                // CR 704.5x + CR 704.3 + CR 800.4j: the check that raised this choice can also have removed the active player.
                player: super::engine::living_priority_seat(state),
            })
        }
        // CR 101.4 + CR 701.21a: Player selected one permanent per type category.
        (
            WaitingFor::CategoryChoice {
                player,
                target_player: _,
                categories,
                chooser_scope,
                choose_filter,
                sacrifice_filter,
                source_controller,
                eligible_per_category,
                source_id,
                remaining_players,
                mut all_kept,
                scoped_players,
            },
            GameAction::SelectCategoryPermanents { choices },
        ) => {
            // Validate: choices length must match categories length.
            if choices.len() != categories.len() {
                return Err(EngineError::InvalidAction(format!(
                    "Must provide exactly {} choices, got {}",
                    categories.len(),
                    choices.len()
                )));
            }

            // Validate each choice is eligible for its category. A permanent can
            // legally satisfy multiple category slots (artifact creature, etc.);
            // dedupe only when building the final protected set.
            let mut chosen_this_round = Vec::new();
            for (i, choice) in choices.iter().enumerate() {
                let Some(obj_id) = choice else {
                    if !eligible_per_category[i].is_empty() {
                        return Err(EngineError::InvalidAction(format!(
                            "Must choose a permanent for category {:?}",
                            categories[i]
                        )));
                    }
                    continue;
                };
                if !eligible_per_category[i].contains(obj_id) {
                    return Err(EngineError::InvalidAction(format!(
                        "Object {:?} is not eligible for category {:?}",
                        obj_id, categories[i]
                    )));
                }
                if !chosen_this_round.contains(obj_id) {
                    chosen_this_round.push(*obj_id);
                }
            }

            // Accumulate kept permanents.
            all_kept.extend(chosen_this_round);

            // Issue #423 (Correction 1): `sacrifice_unchosen` moves permanents
            // to the graveyard via `sacrifice_permanent`. Mark where those
            // dies-events begin so the B2 branch below can batch their triggers.
            let events_before_sacrifice = events.len();
            // Clear `state.waiting_for` to a sentinel before advancing.
            // `advance_to_next_player` / `sacrifice_unchosen` only WRITE
            // `state.waiting_for` when they pause (a fresh `CategoryChoice` for
            // the next chooser, or a replacement choice). When they auto-resolve
            // and sacrifice, they leave `state.waiting_for` untouched — so
            // without this reset the stale `CategoryChoice` of the chooser we
            // just handled would still be present, and the `CategoryChoice`
            // check below would wrongly treat a completed sacrifice as a pause.
            set_priority(state, player);
            // Advance to next player or sacrifice.
            if remaining_players.is_empty() {
                // All players have chosen — sacrifice everything not kept.
                effects::choose_and_sacrifice_rest::sacrifice_unchosen_from_handler(
                    state,
                    &all_kept,
                    &scoped_players,
                    &sacrifice_filter,
                    source_id,
                    source_controller,
                    events,
                )
                .map_err(|error| EngineError::InvalidAction(error.to_string()))?;
            } else if let Err(e) = effects::choose_and_sacrifice_rest::advance_to_next_player(
                state,
                &categories,
                chooser_scope,
                source_controller,
                source_id,
                &remaining_players,
                all_kept,
                &choose_filter,
                &sacrifice_filter,
                &scoped_players,
                events,
            ) {
                return Err(EngineError::InvalidAction(format!("{:?}", e)));
            }
            // If a sacrifice round set a fresh `CategoryChoice`, the run paused
            // before any sacrifice — return directly.
            if matches!(state.waiting_for, WaitingFor::CategoryChoice { .. }) {
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                // The sacrifice (if any) is complete. Mark its event slice.
                let events_after_sacrifice = events.len();
                // CR 603.10a + CR 608.2f + CR 701.21a: the permanents sacrificed by
                // `sacrifice_unchosen` (keep-one-sacrifice-rest: Cataclysm,
                // Tragic Arrogance) left the battlefield together in this single
                // resolution event, so a co-departing leaves-the-battlefield
                // observer among them (Blood Artist) observes the rest. Stamp the
                // sacrifice sub-slice before the B1/B2 trigger dispatch reads it.
                super::zones::stamp_simultaneous_from_slice(
                    state,
                    &mut events[events_before_sacrifice..events_after_sacrifice],
                );
                // Step B: if the sacrifice did not itself pause (no replacement
                // choice was raised by `sacrifice_unchosen`), resolve any
                // reflexive continuation. `state.waiting_for` is the `Priority`
                // sentinel set before the advance unless a replacement choice
                // was raised — in which case the continuation stays parked.
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    resume_with_error_propagation(state, events)?;
                }
                // CR 603.2 + CR 603.3b: Issue #423 (Correction 1) — dispatch the
                // dies-triggers from `sacrifice_unchosen` (Undying CR 702.93a,
                // Blood Artist-class observers). Mirrors the `EffectZoneChoice`
                // Sacrifice arm: B1 (`Priority`) leaves this action's events and
                // the parked queue to `run_post_action_pipeline`'s one batch;
                // B2 (paused) batches this action's sacrifice events for a
                // later drain.
                if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    let owned = super::announcement_triggers::take_inline_trigger_span(
                        state,
                        events,
                        events_before_sacrifice,
                    );
                    super::triggers::collect_answer_ordinary_observers_matching(
                        state,
                        events,
                        owned.start..events_after_sacrifice.min(owned.end),
                        |_, _| true,
                    );
                }
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            }
        }
        // CR 101.4 + CR 707.2 + CR 122.1: One player submitted their ordered
        // 1..=max selection for `EachPlayerCopyChosen`. Collect APNAP choices
        // first; copy/counter actions run only after the complete set is known.
        (
            WaitingFor::EachPlayerCopyChosenSelection {
                player,
                eligible,
                min,
                max,
                choose_filter,
                copy_modifications,
                scale,
                choose_scope,
                source_id,
                source_controller,
                remaining_players,
                mut all_choices,
                scoped_players,
                trigger_event,
            },
            GameAction::SelectTargets { targets },
        ) => {
            // CR 707.2: validate an ordered, distinct, in-eligible selection of
            // size `min..=max`. Order is load-bearing (index 0 copied, index 1
            // scales).
            if targets.len() < min as usize || targets.len() > max as usize {
                return Err(EngineError::InvalidAction(format!(
                    "EachPlayerCopyChosen: must choose between {min} and {max} objects, got {}",
                    targets.len()
                )));
            }
            let mut chosen: Vec<ObjectId> = Vec::with_capacity(targets.len());
            for t in &targets {
                if !eligible.contains(t) {
                    return Err(EngineError::InvalidAction(
                        "EachPlayerCopyChosen: selected object not eligible".to_string(),
                    ));
                }
                let TargetRef::Object(id) = t else {
                    return Err(EngineError::InvalidAction(
                        "EachPlayerCopyChosen: selection must be objects".to_string(),
                    ));
                };
                if chosen.contains(id) {
                    return Err(EngineError::InvalidAction(
                        "EachPlayerCopyChosen: duplicate object in selection".to_string(),
                    ));
                }
                if !effects::each_player_copy_chosen::is_live_eligible_choice(
                    state,
                    player,
                    *id,
                    &choose_filter,
                    choose_scope,
                    source_id,
                    source_controller,
                ) {
                    return Err(EngineError::InvalidAction(
                        "EachPlayerCopyChosen: selected object no longer eligible".to_string(),
                    ));
                }
                chosen.push(*id);
            }
            all_choices.push(CopyChosenSelection { player, chosen });
            let params = effects::each_player_copy_chosen::CopyChosenParams {
                choose_filter,
                min,
                max,
                copy_modifications,
                scale,
                choose_scope,
                source_id,
                source_controller,
                scoped_players,
                trigger_event,
            };
            advance_copy_chosen_selection(
                state,
                player,
                remaining_players,
                all_choices,
                &params,
                events,
            )?;
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        // CR 107.1c + CR 701.21a (Slaughter the Strong): player kept a subset of
        // their creatures within the total-power cap; sacrifice the rest.
        (
            WaitingFor::KeepWithinTotalPowerChoice {
                player,
                target_player: _,
                eligible,
                cap,
                choose_filter,
                sacrifice_filter,
                chooser_scope,
                source_id,
                source_controller,
                remaining_players,
                mut all_kept,
                scoped_players,
            },
            GameAction::ChooseKeptCreatures { kept },
        ) => {
            // Validate: every kept creature is eligible, and the combined power of
            // the (deduped) kept set is within the cap.
            let mut chosen = Vec::new();
            for id in &kept {
                if !eligible.contains(id) {
                    return Err(EngineError::InvalidAction(format!(
                        "Creature {id:?} is not eligible to keep"
                    )));
                }
                if !chosen.contains(id) {
                    chosen.push(*id);
                }
            }
            let kept_power = effects::choose_and_sacrifice_rest::total_power(state, &chosen);
            if kept_power > cap {
                return Err(EngineError::InvalidAction(format!(
                    "Kept creatures' total power {kept_power} exceeds {cap}"
                )));
            }
            all_kept.extend(chosen);

            // `step_total_power` either pauses for the next chooser or, when no
            // players remain, sacrifices the unchosen (stamping that slice itself).
            let events_before_sacrifice = events.len();
            set_priority(state, player);
            effects::choose_and_sacrifice_rest::step_total_power(
                state,
                source_id,
                source_controller,
                chooser_scope,
                &remaining_players,
                all_kept,
                &choose_filter,
                &sacrifice_filter,
                cap,
                &scoped_players,
                events,
            )
            .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;

            if matches!(
                state.waiting_for,
                WaitingFor::KeepWithinTotalPowerChoice { .. }
            ) {
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            } else {
                let events_after_sacrifice = events.len();
                if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    resume_with_error_propagation(state, events)?;
                }
                if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                    let owned = super::announcement_triggers::take_inline_trigger_span(
                        state,
                        events,
                        events_before_sacrifice,
                    );
                    super::triggers::collect_answer_ordinary_observers_matching(
                        state,
                        events,
                        owned.start..events_after_sacrifice.min(owned.end),
                        |_, _| true,
                    );
                }
                ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
            }
        }
        // CR 101.4 + CR 701.21a: An exact or up-to keeper choice. The
        // collected protected sets are handed to the shared scope-sacrifice
        // queue only once every scoped player has chosen, so replacement
        // choices cannot bypass later sacrifices or the parked continuation.
        (
            WaitingFor::KeepExactPermanentsChoice {
                player,
                target_player: _,
                eligible,
                required_count,
                minimum_count,
                keeper_counter,
                choose_filter,
                sacrifice_filter,
                chooser_scope,
                source_id,
                source_controller,
                remaining_players,
                mut all_kept,
                scoped_players,
            },
            GameAction::ChooseKeptPermanents { kept },
        ) => {
            // CR 101.4 + CR 701.21a: keep between the published bounds; `None` is exact.
            let minimum = minimum_count.unwrap_or(required_count);
            if !(minimum..=required_count).contains(&kept.len()) {
                return Err(EngineError::InvalidAction(format!(
                    "Must keep between {minimum} and {required_count} permanent(s), got {}",
                    kept.len()
                )));
            }
            let mut chosen = Vec::with_capacity(kept.len());
            for id in &kept {
                if !eligible.contains(id) {
                    return Err(EngineError::InvalidAction(format!(
                        "Permanent {id:?} is not eligible to keep"
                    )));
                }
                if chosen.contains(id) {
                    return Err(EngineError::InvalidAction(
                        "Cannot keep the same permanent more than once".to_string(),
                    ));
                }
                chosen.push(*id);
            }
            all_kept.extend(chosen);

            let events_before_sacrifice = events.len();
            set_priority(state, player);
            effects::choose_and_sacrifice_rest::step_keeper_count(
                state,
                source_id,
                source_controller,
                chooser_scope,
                &remaining_players,
                all_kept,
                &choose_filter,
                &sacrifice_filter,
                required_count,
                minimum_count,
                keeper_counter.as_ref(),
                &scoped_players,
                events,
            )
            .map_err(|e| EngineError::InvalidAction(format!("{e:?}")))?;

            if matches!(
                state.waiting_for,
                WaitingFor::KeepExactPermanentsChoice { .. }
            ) {
                return Ok(ResolutionChoiceOutcome::WaitingFor(
                    state.waiting_for.clone(),
                ));
            }

            let events_after_sacrifice = events.len();
            if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                resume_with_error_propagation(state, events)?;
            }
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                let owned = super::announcement_triggers::take_inline_trigger_span(
                    state,
                    events,
                    events_before_sacrifice,
                );
                super::triggers::collect_answer_ordinary_observers_matching(
                    state,
                    events,
                    owned.start..events_after_sacrifice.min(owned.end),
                    |_, _| true,
                );
            }
            ResolutionChoiceOutcome::WaitingFor(state.waiting_for.clone())
        }
        (waiting_for, action) => {
            return Err(EngineError::ActionNotAllowed(format!(
                "Cannot perform {:?} while waiting for {:?}",
                action, waiting_for
            )));
        }
    };

    Ok(outcome)
}

fn action_result_outcome(
    events: &mut Vec<GameEvent>,
    waiting_for: WaitingFor,
) -> ResolutionChoiceOutcome {
    ResolutionChoiceOutcome::ActionResult(ActionResult::applied(
        std::mem::take(events),
        waiting_for,
    ))
}

/// CR 608.2c: Publish the EffectZoneChoice selection as the chain
/// tracked set when a continuation will consume it ("those Auras", plotted
/// cards, etc.).
///
/// Must also run on mid-delivery pauses (`NeedsAuraAttachmentChoice` /
/// replacement `NeedsChoice`): those early-return before the terminal publish
/// at the end of the EffectZoneChoice arm, and Storm Herald's delayed exile
/// would otherwise bind `TrackedSet` against an unbound sentinel.
///
/// `mid_pause`: when true, an empty selection is not published yet (Aura host
/// choice / replacement ordering still open). When false (terminal completion),
/// an empty `up_to` selection must rebind a fresh empty chain set so a following
/// `TargetFilter::TrackedSet` cannot reuse a prior non-empty set.
///
/// CR 608.2c + CR 608.2h: the choice IS the producing instruction here, so its
/// own `(effect_kind, destination)` names the action each member carries. A
/// later count bound to that action ("for each permanent exiled this way")
/// therefore reads exactly the members this choice produced, by last known
/// information once they have left the zone.
fn publish_effect_zone_choice_tracked_set(
    state: &mut GameState,
    effect_kind: EffectKind,
    destination: Option<Zone>,
    chosen: &[ObjectId],
    library_position: Option<LibraryPosition>,
    mid_pause: bool,
) {
    if !matches!(
        effect_kind,
        EffectKind::Sacrifice
            | EffectKind::ChangeZone
            | EffectKind::BounceAll
            | EffectKind::Tap
            | EffectKind::Untap
            | EffectKind::PutAtLibraryPosition
            | EffectKind::CastFromZone
    ) || state.active_ability_continuation().is_none()
    {
        return;
    }
    let active_continuation = state
        .active_ability_continuation()
        .map(|continuation| (*continuation.chain).clone());
    if let Some(continuation) = active_continuation {
        if matches!(
            effects::tracked_set_publication_mode(&continuation),
            effects::TrackedSetPublicationMode::Prospective { .. }
        ) {
            let participants =
                effects::prospective_subject_participants(state, &continuation, chosen);
            effects::publish_tracked_set_for_resolution(
                state,
                &continuation,
                effects::TrackedSetPublicationInput::FinalizedSubjects {
                    objects: chosen,
                    participants: &participants,
                },
            );
            return;
        }
    }
    // Distinguish mid-pause "nothing to publish yet" from a genuine empty
    // narrowed set (PutAtLibraryPosition Bottom). The latter must still rebind
    // `chain_tracked_set_id` so a chained TrackedSet exile cannot re-select
    // cards that just left the library (CR 608.2c).
    let mut narrowed = false;
    let tracked = if matches!(effect_kind, EffectKind::Sacrifice) {
        // Sacrifice publishes from PermanentSacrificed events at the completion
        // seam; callers pass the sacrificed ids already.
        chosen.to_vec()
    } else if matches!(effect_kind, EffectKind::PutAtLibraryPosition)
        && matches!(library_position, Some(LibraryPosition::Bottom))
    {
        narrowed = true;
        // CR 608.2c: Expressive Iteration's bottom pick narrows the tracked set
        // to the remaining looked-at library cards so the chained exile step
        // cannot re-select the bottomed card.
        state
            .chain_tracked_set_id
            .and_then(|id| state.tracked_object_sets.get(&id).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|id| !chosen.contains(id))
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|obj| obj.zone == Zone::Library)
            })
            .collect()
    } else {
        chosen.to_vec()
    };
    // Pause-only: skip empty until the selection is terminal. Terminal empty
    // (including narrowed-to-empty Bottom) must still rebind.
    if tracked.is_empty() && mid_pause && !narrowed {
        return;
    }
    // A narrowed set holds the cards this choice left BEHIND, which no action of
    // this choice produced; `PutAtLibraryPosition` names no verb, so the table
    // answers `None` for it either way.
    let cause = effects::this_way_cause_for_action(effect_kind, destination);
    effects::publish_fresh_tracked_set_with_causes(state, tracked, cause);
}

fn set_priority(state: &mut GameState, player: crate::types::player::PlayerId) {
    state.set_waiting_for(WaitingFor::Priority { player });
    state.priority_player = player;
}

struct RouteKeptCardContext<'a> {
    hit_card: ObjectId,
    destination: Zone,
    source_id: ObjectId,
    misses: &'a [ObjectId],
    rest_destination: Zone,
    rest_order: DigRestOrder,
}

/// CR 614.6 + CR 616.1: Move a reveal-until *kept* card to a non-battlefield
/// destination (`accept_zone` / `decline_zone`) through the zone-change pipeline
/// so a `Moved` graveyard→exile redirect (Rest in Peace / Leyline of the Void)
/// fires on it — the 4 `kept_destination: Graveyard` reveal-until cards (Mind
/// Funeral class) previously dropped that redirect via the raw mover.
///
/// Returns `Some(parked_outcome)` when the move pauses on a CR 616.1 ordering
/// choice: the rest-pile move + reveal-marker clear are deferred onto a
/// `RevealRestPile` completion (so the misses do not strand and the cleanup runs
/// once on resume), and the caller must return that outcome. Returns `None` when
/// the move completed synchronously and the caller should proceed to move the
/// rest pile inline. `emit_reveal_until_resolved` is `None` — the kept-choice
/// path already emitted `EffectResolved` before this prompt.
fn route_kept_card_or_defer(
    state: &mut GameState,
    cx: RouteKeptCardContext<'_>,
    events: &mut Vec<GameEvent>,
) -> Option<ResolutionChoiceOutcome> {
    let player = state
        .objects
        .get(&cx.hit_card)
        .map(|obj| obj.controller)
        .unwrap_or(state.active_player);
    let mut req = crate::game::zone_pipeline::ZoneMoveRequest::effect(
        cx.hit_card,
        cx.destination,
        cx.source_id,
    );
    if cx.destination == Zone::Library {
        req = req.at_library_position(LibraryPosition::Bottom);
    }
    let move_owner = crate::game::zone_pipeline::PausedMoveOwner::single(state);
    match crate::game::zone_pipeline::move_object(state, req, events) {
        crate::game::zone_pipeline::ZoneMoveResult::Done => None,
        crate::game::zone_pipeline::ZoneMoveResult::NeedsChoice(_)
        | crate::game::zone_pipeline::ZoneMoveResult::NeedsAuraAttachmentChoice => {
            let mut clear_markers = cx.misses.to_vec();
            clear_markers.push(cx.hit_card);
            crate::game::zone_pipeline::defer_completion_on_paused_move(
                state,
                move_owner,
                crate::types::game_state::BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id: Some(cx.source_id),
                    rest_cards: cx.misses.to_vec(),
                    rest_destination: cx.rest_destination,
                    rest_remainder: crate::types::ability::DigRestRemainder::Route,
                    rest_order: cx.rest_order,
                    rest_split_top_count: None,
                    clear_markers,
                    publish_tracked_set: None,
                    publish_tracked_set_cause: None,
                    emit_reveal_until_resolved: None,
                    reveal_until_hit_snapshot: None,
                    manifested_for_continuation: None,
                    kept_delivery: Default::default(),
                    continuation_targets: Vec::new(),
                    rest_delivery: Default::default(),
                    second_keep: None,
                },
            );
            Some(ResolutionChoiceOutcome::WaitingFor(
                state.waiting_for.clone(),
            ))
        }
    }
}

fn starts_with_pay_amount_prompt(ability: &ResolvedAbility) -> bool {
    match &ability.effect {
        Effect::PayCost {
            cost: AbilityCost::Mana { cost },
            scale: None,
            ..
        } => casting_costs::cost_has_x(cost),
        Effect::PayCost {
            cost: AbilityCost::PayEnergy { amount },
            ..
        } => matches!(
            amount,
            QuantityExpr::Ref {
                qty: QuantityRef::Variable { name },
            } if name == "X"
        ),
        _ => false,
    }
}

/// CR 700.3: Pop the first `PileResult` from a completed ledger, returning
/// it alongside the remaining queue. Helper for the partition→choice
/// transition.
fn pop_first_pile_result(
    mut completed: crate::im::Vector<crate::types::game_state::PileResult>,
) -> (
    crate::types::game_state::PileResult,
    crate::im::Vector<crate::types::game_state::PileResult>,
) {
    let first = completed
        .pop_front()
        .expect("at least one completed pile result");
    (first, completed)
}

/// CR 401.4: the order in which to move cards one at a time to `library_position`
/// so that the owner's arrangement `chosen` reads from the top down: the first
/// chosen card ends up nearest the top. Shared by resolution-time placements and
/// costs that put chosen cards into the library.
pub(super) fn effect_zone_library_placement_order(
    chosen: &[ObjectId],
    library_position: &LibraryPosition,
) -> Vec<ObjectId> {
    match library_position {
        LibraryPosition::Top => chosen.iter().rev().copied().collect(),
        LibraryPosition::Bottom | LibraryPosition::NthFromTop { .. } => chosen.to_vec(),
        LibraryPosition::BeneathTop { .. } | LibraryPosition::RandomWithinTop { .. } => {
            unreachable!("EffectZoneChoice normalizes unsupported library positions to Top")
        }
    }
}

/// CR 401.4 + CR 400.3 + CR 701.20d: Reposition the selected members that a legacy
/// `EffectZonePutAtLibraryPositionComplete` left in their library instead of
/// queuing as deliveries.
///
/// This is the base build's completion behavior, retained only to settle a
/// completion parked before the whole arrangement moved through the
/// replacement-consulting batch. A current save writes `library_origin` empty,
/// so a non-empty restored set is exactly an old mixed-origin arrangement.
/// Reconstruct each affected library with the newly delivered cards removed,
/// replay the original placement order using the selected members that actually
/// landed in a library, then settle that complete arrangement in one step at
/// the library placement authority. Replaying it as one-card moves instead lets
/// a later move shift an already-delivered member off its chosen slot. Those
/// in-library moves are reorders, not zone changes (CR 401.4 + CR 614.1), and
/// `settle_library_arrangement` retires the reordered reveals (CR 701.20d).
fn reposition_library_origins_after_batch_delivery(
    state: &mut GameState,
    chosen: &[ObjectId],
    library_origin: &[ObjectId],
    library_position: &LibraryPosition,
) {
    let library_placed: Vec<_> = chosen
        .iter()
        .copied()
        .filter(|card_id| {
            state
                .objects
                .get(card_id)
                .is_some_and(|object| object.zone == Zone::Library)
        })
        .collect();
    // CR 701.20d: the same whole-arrangement reorder the current batch path
    // settles, so a placement that leaves the library image unchanged still
    // reorders its library-origin members.
    let library_reorder = zones::LibraryReorderOperation::begin(state, library_origin);
    for holder in library_holders_of(state, library_origin) {
        let library = state
            .library_of(holder)
            .iter()
            .copied()
            .filter(|id| library_origin.contains(id) || !chosen.contains(id))
            .collect();
        let desired = replay_effect_zone_library_placement(
            state,
            holder,
            library,
            chosen,
            &library_placed,
            library_position,
        );
        let placed: Vec<ObjectId> = library_placed
            .iter()
            .copied()
            .filter(|card_id| {
                state.zone_storage_seat(Zone::Library, state.objects[card_id].owner) == holder
            })
            .collect();
        // allow-raw-zone: in-library reposition is not a zone-change event (CR 401.4 + CR 614.1).
        zones::settle_library_arrangement(state, holder, &desired, &placed);
    }
    let _ = library_reorder.finish(state);
}

/// Every library that holds one of `cards`, in first-seen order.
fn library_holders_of(
    state: &GameState,
    cards: &[ObjectId],
) -> Vec<crate::types::player::PlayerId> {
    let mut holders = Vec::new();
    for &card_id in cards {
        let holder = state.zone_storage_seat(Zone::Library, state.objects[&card_id].owner);
        if !holders.contains(&holder) {
            holders.push(holder);
        }
    }
    holders
}

/// Replay `chosen`'s placement order into one already-built library image,
/// inserting only members recorded in `placed`.
fn replay_effect_zone_library_placement(
    state: &GameState,
    holder: crate::types::player::PlayerId,
    mut library: Vec<ObjectId>,
    chosen: &[ObjectId],
    placed: &[ObjectId],
    library_position: &LibraryPosition,
) -> Vec<ObjectId> {
    for card_id in effect_zone_library_placement_order(chosen, library_position) {
        let card_holder = state.zone_storage_seat(Zone::Library, state.objects[&card_id].owner);
        if card_holder != holder || !placed.contains(&card_id) {
            continue;
        }
        library.retain(|id| *id != card_id);
        match library_position {
            LibraryPosition::Top => library.insert(0, card_id),
            LibraryPosition::Bottom => library.push(card_id),
            LibraryPosition::NthFromTop { n } => {
                let index = (n.saturating_sub(1) as usize).min(library.len());
                library.insert(index, card_id);
            }
            LibraryPosition::BeneathTop { .. } | LibraryPosition::RandomWithinTop { .. } => {
                unreachable!("EffectZoneChoice normalizes unsupported library positions to Top")
            }
        }
    }
    library
}

/// CR 608.2c: A later instruction reads only the looked-at cards of `pile`
/// that this bottom step did not place. Publish the empty remainder as its own scope.
fn publish_looked_at_bottom_remainder(
    state: &mut GameState,
    pile: Option<TrackedSetId>,
    chosen: &[ObjectId],
) {
    let remainder = pile
        .and_then(|id| state.tracked_object_sets.get(&id))
        .into_iter()
        .flatten()
        .copied()
        .filter(|id| !chosen.contains(id))
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| object.zone == Zone::Library)
        })
        .collect();
    effects::publish_fresh_tracked_set(state, remainder);
}

/// CR 401.4 + CR 101.4: the one completion of a (possibly multi-owner)
/// arrangement: tracked set, count and EffectResolved cover the whole moved set.
///
/// Every selected member — one that began in a library included — was delivered
/// by the replacement-consulting batch that carries this completion, and that
/// batch settled the arrangement's CR 701.20d reorder before this tail runs.
fn finish_effect_zone_put_at_library_position(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    source_id: ObjectId,
    chosen: Vec<ObjectId>,
    library_position: LibraryPosition,
    events: &mut Vec<GameEvent>,
) {
    // CR 608.2c + CR 614.6: save this placement's own settled library arrival
    // so a following clause reads the placement result, not a later
    // instruction's zone-change ledger.
    state.last_put_at_library_position_arrived = chosen.iter().any(|id| {
        state
            .objects
            .get(id)
            .is_some_and(|object| object.zone == Zone::Library)
    });
    if state.active_ability_continuation().is_some() {
        if matches!(library_position, LibraryPosition::Bottom) {
            publish_looked_at_bottom_remainder(state, state.chain_tracked_set_id, &chosen);
        } else {
            effects::publish_fresh_tracked_set(state, chosen.clone());
        }
    }
    state.last_effect_count = Some(chosen.len() as i32);
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::PutAtLibraryPosition,
        source_id,
        subject: None,
    });
    finish_with_continuation(state, player, events);
}

/// Settle an elected resolution cast that never reaches successful
/// announcement: no legal projected face, a pre-announcement modal cancel, or
/// `CancelCast` from a later casting substep.  The exact serialized cleanup
/// carrier selects the same disposition the surrounding offer would use for an
/// explicit decline; no caller may return raw priority and strand the parent
/// resolution or the temporary permission.
pub(crate) fn abort_resolution_cast(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    hit_card: ObjectId,
    cleanup: crate::types::ability::ResolutionCastCleanup,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    use crate::types::ability::{ResolutionCastSuccessAction, ResolutionMvRejectAction};

    validate_resolution_cast_cleanup_authority(player, &cleanup)?;
    withdraw_resolution_cast_delayed_triggers(state, &cleanup)?;
    crate::game::effects::prepare::cease_ephemeral_uncast_copy(state, hit_card);

    let crate::types::ability::ResolutionCastCleanup {
        source_id,
        offer_id: _,
        face_policy: _,
        exiled_misses,
        reject_action,
        success_action,
        delayed_trigger_receipts: _,
        // CR 734.1: an offered cast that is not cast was never taken — no CR 603.2h spend.
        indicated_action: _,
    } = cleanup;

    match success_action {
        ResolutionCastSuccessAction::BottomMisses => match reject_action {
            ResolutionMvRejectAction::BottomWithMisses => {
                let mut all_to_bottom = exiled_misses;
                all_to_bottom.push(hit_card);
                crate::game::effects::cascade::shuffle_to_bottom(
                    state,
                    &all_to_bottom,
                    source_id,
                    Some(crate::types::game_state::BatchCompletion::TopOrBottomComplete { player }),
                    events,
                );
                Ok(state.waiting_for.clone())
            }
            ResolutionMvRejectAction::ToHand => {
                // The rejection is observably identical to declining a
                // Discover hit: misses settle first, then the hit takes its
                // independently replaceable hand delivery and continuation.
                crate::game::effects::discover::shuffle_to_bottom(
                    state,
                    &exiled_misses,
                    source_id,
                    Some(
                        crate::types::game_state::BatchCompletion::DiscoverDeclined {
                            player,
                            hit_card,
                            source_id,
                        },
                    ),
                    events,
                );
                Ok(state.waiting_for.clone())
            }
            ResolutionMvRejectAction::RemainExiled => {
                Ok(finish_with_continuation(state, player, events))
            }
        },
        ResolutionCastSuccessAction::RippleOfferRemaining { remaining_hits } => {
            // A cancelled or rejected Ripple choice is a decline, not an
            // accepted cast: all later offered copies remain uncast and join
            // the reveal pile for the terminal bottom-order path.
            let mut all_uncast = exiled_misses;
            all_uncast.extend(remaining_hits);
            all_uncast.push(hit_card);
            effects::ripple::open_bottom_order_or_place(
                state, source_id, player, all_uncast, None, events,
            );
            Ok(state.waiting_for.clone())
        }
        window @ ResolutionCastSuccessAction::FreeCastOfferRemaining { .. } => {
            // No spell was committed, so neither the cast count nor the mana
            // value budget changes. Recompute through the exact Free request
            // rather than retaining a stale candidate list or a policy-only
            // approximation of the rejected cast.
            let window = FreeCastWindowResume::from_success_action(window)
                .expect("the success action is a free-cast window");
            Ok(window.reoffer_or_finish(state, events))
        }
    }
}

/// CR 701.18b + CR 712.9 + CR 305.2a: play the land face of a spell//land
/// modal double-faced card elected by a resolution-owned Play election. The
/// cleanup has already been taken from (or never installed as) the temporary
/// cast permission, so no residual permission remains. A land play is not the
/// offered cast, so any delayed trigger the offer installed is withdrawn; the
/// free Play route carries no receipts. Like the plain resolution land play
/// (`cast_from_zone::play_land_during_resolution_instruction`), the land
/// route gives `exiled_misses` no disposition: a single-card Play instruction
/// never has misses. `face` names the land face elected (CR 712.9): the
/// back face of a modal card, or the front face — a land card's, or a
/// land//land card's front. `Ok(None)` is CR 305.2b / CR 305.3's "ignore":
/// nothing was played or counted.
pub(crate) fn play_resolution_land_face(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    object_id: ObjectId,
    cleanup: crate::types::ability::ResolutionCastCleanup,
    face: casting::ModalCardFace,
    events: &mut Vec<GameEvent>,
) -> Result<Option<super::engine::LandPlayCommit>, EngineError> {
    validate_resolution_cast_cleanup_authority(player, &cleanup)?;
    withdraw_resolution_cast_delayed_triggers(state, &cleanup)?;
    Ok(match face {
        casting::ModalCardFace::Back => {
            super::engine::play_land_face_during_resolution(state, player, object_id, events)
        }
        casting::ModalCardFace::Front => {
            super::engine::play_land_during_resolution(state, player, object_id, events)
        }
    })
}

/// CR 712.9 + CR 701.18b: finish a `ModalFaceChoice` whose player elected a
/// land face under a Play election — `face` names which. The land face's
/// admission is re-checked against the exact indexed permission's policy
/// before anything changes, so a forged or stale choice is an error with no
/// mutation. The temporary permission is then consumed, and the land is
/// played during resolution. CR 614.12a: an entry choice pauses as the next
/// prompt and its resume path finishes the parked parent; otherwise the parent
/// resolution continues at once (CR 608.2c). An election offered from a
/// free-cast window resumes that window instead.
pub(crate) fn complete_resolution_land_face_choice(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    object_id: ObjectId,
    card_id: crate::types::identifiers::CardId,
    permission_index: crate::types::game_state::CastingPermissionIndex,
    face: casting::ModalCardFace,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let admitted = state
        .objects
        .get(&object_id)
        .filter(|object| object.card_id == card_id)
        .and_then(|object| object.casting_permissions.get(permission_index.0))
        .is_some_and(|permission| match permission {
            crate::types::ability::CastingPermission::ExileWithAltCost {
                granted_to: Some(grantee),
                resolution_cleanup: Some(cleanup),
                ..
            } if *grantee == player => casting::resolution_land_face_choice_admission(
                state,
                player,
                object_id,
                &cleanup.face_policy,
                face,
            ),
            _ => false,
        });
    if !admitted {
        return Err(EngineError::ActionNotAllowed(
            "The land face may not be played now (CR 712.9 + CR 305.2)".to_string(),
        ));
    }
    let cleanup =
        casting::take_resolution_cast_cleanup(state, player, object_id, card_id, permission_index)?
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "Resolution face choice permission provenance is stale or mismatched"
                        .to_string(),
                )
            })?;
    // CR 608.2g: an election offered from a free-cast window resumes that
    // window once the land face has been played.
    let window = match &cleanup.success_action {
        crate::types::ability::ResolutionCastSuccessAction::FreeCastOfferRemaining {
            controller,
            remaining_casts,
            remaining_mv_budget,
            face_policy,
            zones,
            graveyard_replacement,
            enters_with_modifications,
            member_pool,
        } => Some(FreeCastWindowResume {
            controller: *controller,
            remaining_casts: *remaining_casts,
            remaining_mv_budget: *remaining_mv_budget,
            face_policy: (**face_policy).clone(),
            zones: zones.clone(),
            graveyard_replacement: graveyard_replacement.clone(),
            enters_with_modifications: enters_with_modifications.clone(),
            member_pool: member_pool.clone(),
        }),
        crate::types::ability::ResolutionCastSuccessAction::BottomMisses
        | crate::types::ability::ResolutionCastSuccessAction::RippleOfferRemaining { .. } => None,
    };
    let commit = play_resolution_land_face(state, player, object_id, cleanup, face, events)?;
    if let Some(window) = window {
        return Ok(resume_free_cast_window_after_land_play(
            state, window, commit, events,
        ));
    }
    match commit {
        Some(super::engine::LandPlayCommit::AwaitingEntryChoice(waiting_for)) => {
            state.set_waiting_for(*waiting_for);
            Ok(state.waiting_for.clone())
        }
        None
        | Some(super::engine::LandPlayCommit::Entered)
        | Some(super::engine::LandPlayCommit::Prevented) => {
            Ok(finish_with_continuation(state, player, events))
        }
    }
}

/// The player and source on a persisted cleanup must remain the exact frozen
/// authority which opened the resolution-time offer.
pub(crate) fn validate_resolution_cast_cleanup_authority(
    player: crate::types::player::PlayerId,
    cleanup: &crate::types::ability::ResolutionCastCleanup,
) -> Result<(), EngineError> {
    if cleanup.face_policy.controller != player
        || cleanup.face_policy.source_id != cleanup.source_id
    {
        return Err(EngineError::InvalidAction(
            "resolution-cast cleanup authority is stale or mismatched".to_string(),
        ));
    }
    Ok(())
}

/// Check every delayed-tail receipt before a terminal resolution-cast action
/// changes state.  A malformed saved receipt is an action error, never a
/// partially withdrawn trigger set.
pub(crate) fn validate_resolution_cast_delayed_trigger_receipts(
    state: &GameState,
    cleanup: &crate::types::ability::ResolutionCastCleanup,
) -> Result<(), EngineError> {
    let mut seen = HashSet::new();
    for receipt in &cleanup.delayed_trigger_receipts {
        let identity = (
            receipt.offer_id,
            receipt.token,
            receipt.instance,
            receipt.source_id,
        );
        if cleanup.offer_id != Some(receipt.offer_id)
            || receipt.offer_id.0 == 0
            || receipt.token.0 == 0
            || receipt.instance.0 == 0
            || !seen.insert(identity)
        {
            return Err(EngineError::InvalidAction(
                "invalid resolution-cast delayed-trigger receipt".to_string(),
            ));
        }
        let matches = state
            .delayed_triggers
            .iter()
            .filter(|trigger| {
                trigger.source_id == receipt.source_id
                    && trigger.provenance.origin().is_some_and(|origin| {
                        origin.token == receipt.token
                            && origin.instance == receipt.instance
                            && origin.source_id == receipt.source_id
                            && origin.offer_id == Some(receipt.offer_id)
                    })
            })
            .count();
        let journal_matches = state
            .resolved_rules_journal
            .delayed_install_origins_sharing(receipt.token, receipt.instance)
            .into_iter()
            .filter(|origin| {
                origin.token == receipt.token
                    && origin.instance == receipt.instance
                    && origin.source_id == receipt.source_id
                    && origin.offer_id == Some(receipt.offer_id)
            })
            .count();
        if matches != 1 || journal_matches != 1 {
            return Err(EngineError::InvalidAction(
                "resolution-cast delayed-trigger receipt is stale".to_string(),
            ));
        }
    }
    Ok(())
}

/// Withdraw every delayed trigger named by a validated resolution-cast receipt.
/// Validation happens before `delayed_triggers` is taken, so malformed state
/// cannot leave a cancellation half-applied.
pub(crate) fn withdraw_resolution_cast_delayed_triggers(
    state: &mut GameState,
    cleanup: &crate::types::ability::ResolutionCastCleanup,
) -> Result<(), EngineError> {
    validate_resolution_cast_delayed_trigger_receipts(state, cleanup)?;
    let receipts: HashSet<_> = cleanup
        .delayed_trigger_receipts
        .iter()
        .map(|receipt| {
            (
                receipt.offer_id,
                receipt.token,
                receipt.instance,
                receipt.source_id,
            )
        })
        .collect();
    let withdrawn = super::triggers::withdraw_delayed(state, |_, trigger| {
        trigger.provenance.origin().is_some_and(|origin| {
            receipts.contains(&(
                origin.offer_id.unwrap_or_default(),
                origin.token,
                origin.instance,
                origin.source_id,
            )) && trigger.source_id == origin.source_id
        })
    });
    for (_, trigger) in withdrawn {
        super::lifecycle::record_delayed_terminal(
            trigger.provenance.firing(),
            super::lifecycle::DelayedTerminalDisposition::Removed,
        );
    }
    Ok(())
}

/// CR 608.2c + CR 608.2d: record an answered `Choose(Player | Opponent)` into
/// the holder of this ability's pending player answer, selected through the
/// one selection the repeat driver binds a per-object member through
/// (`effects::choose::player_choice_holder_mut`).
///
/// - A parked continuation: the answer binds a resolution-scoped chosen
///   player (CR 608.2c + CR 608.2d) — appended to the chain's `chosen_players`
///   so the dependent effect (`ControllerRef::ChosenPlayer { index }`) sees it
///   (a later `Choose(Player)` reads the reference set, not this list); the
///   chain carries the list because it is a `ResolvedAbility`, unlike
///   `last_named_choice`, a single GameState slot cleared after every drain —
///   and it joins the chain's player choice records.
/// - A parked repeat template: the answer joins the template's player choice
///   records only; the template keeps its pre-loop chosen-player list.
///
/// Either way the answer joins the reference set a later "different"/ordinal
/// choice of this ability excludes and, when it settles a per-object
/// repetition, the ability's object→player assignment. CR 614.12a +
/// CR 607.2d: only an answer to the holder's OWN instruction is recorded — an
/// entering permanent's "As ~ enters, choose a player" answered
/// mid-resolution is that object's linked choice and must not shift the
/// holder's `ChosenPlayer` index or join its records.
fn record_own_player_choice(
    state: &mut GameState,
    source: Option<&crate::types::game_state::NamedChoiceSource>,
    pid: crate::types::player::PlayerId,
) {
    match effects::choose::player_choice_holder_mut(state, |holder| {
        effects::choose::named_choice_answer_owned_by(source, holder)
    }) {
        Some(PlayerChoiceHolder::Continuation(chain)) => {
            let mut chosen = chain.chosen_players.clone();
            chosen.push(pid);
            chain.set_chosen_players_recursive(&chosen);
            chain.record_prior_player_choice(pid);
        }
        Some(PlayerChoiceHolder::RepeatTemplate(template)) => {
            template.record_prior_player_choice(pid);
        }
        None => {}
    }
}

/// CR 400.7: the object a card is named for, or `None` if it is now a new object under the same
/// id. The prompt of an activated ability records its source only as the ability resolves, and by
/// then the source may have left (CR 113.7a), so it must also be the object that was activated.
fn naming_source(
    state: &GameState,
    source: &crate::types::game_state::NamedChoiceSource,
) -> Option<ObjectId> {
    let prompted = source.prompt.identity.reference;
    let activated = state
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .filter(|ability| ability.source_id == prompted.object_id)
        .and_then(|ability| ability.announced_source_incarnation);
    (prompted.is_current(state)
        && activated.is_none_or(|incarnation| incarnation == prompted.incarnation))
    .then_some(prompted.object_id)
}

/// CR 400.2 + CR 701.20e: a library is a hidden zone, so `player` looks at those of the
/// `offered` cards that are in one (Knowledge Exploitation's find) while the offer to
/// cast them stands.
fn show_offered_library_cards(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    offered: &[ObjectId],
) {
    let hidden: Vec<ObjectId> = offered
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|card| card.zone == Zone::Library)
        })
        .collect();
    if !hidden.is_empty() {
        state.private_look_ids = hidden;
        state.private_look_player = Some(player);
    }
}

pub(crate) fn finish_with_continuation(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    set_priority(state, player);
    super::engine::resume_pending_continuation_if_priority(state, events)
        .expect("a settled resolution choice must resume its continuation");
    state.waiting_for.clone()
}

/// CR 608.2g + CR 608.2c: everything a resolution-scoped free-cast window
/// (`CastOfferKind::FreeCastWindow`) needs to offer itself again — the same
/// fields its serialized offer and its `FreeCastOfferRemaining` re-offer carrier
/// hold. `reoffer` is the single re-offer authority: both a cancelled cast
/// (`FreeCastOfferRemaining`) and a settled land play re-open the window through
/// it, each keeping its own continuation when nothing remains.
struct FreeCastWindowResume {
    controller: crate::types::player::PlayerId,
    remaining_casts: Option<u8>,
    remaining_mv_budget: Option<u32>,
    face_policy: crate::types::ability::ResolutionCastFacePolicy,
    zones: Vec<Zone>,
    graveyard_replacement: Option<crate::types::ability::SpellStackToGraveyardReplacement>,
    enters_with_modifications: crate::types::ability::PendingEntersModifications,
    member_pool: Vec<ObjectId>,
}

impl FreeCastWindowResume {
    /// The window `waiting_for` offers, if it is one.
    fn from_open_window(waiting_for: &WaitingFor) -> Option<Self> {
        let WaitingFor::CastOffer {
            player,
            kind:
                CastOfferKind::FreeCastWindow {
                    candidates: _,
                    remaining_casts,
                    remaining_mv_budget,
                    face_policy,
                    zones,
                    graveyard_replacement,
                    enters_with_modifications,
                    member_pool,
                },
        } = waiting_for
        else {
            return None;
        };
        Some(Self {
            controller: *player,
            remaining_casts: *remaining_casts,
            remaining_mv_budget: *remaining_mv_budget,
            face_policy: face_policy.clone(),
            zones: zones.clone(),
            graveyard_replacement: graveyard_replacement.clone(),
            enters_with_modifications: enters_with_modifications.clone(),
            member_pool: member_pool.clone(),
        })
    }

    /// The window a cast made from it opens again, if it was made from one.
    fn from_success_action(
        action: crate::types::ability::ResolutionCastSuccessAction,
    ) -> Option<Self> {
        use crate::types::ability::ResolutionCastSuccessAction;
        match action {
            ResolutionCastSuccessAction::FreeCastOfferRemaining {
                controller,
                remaining_casts,
                remaining_mv_budget,
                face_policy,
                zones,
                graveyard_replacement,
                enters_with_modifications,
                member_pool,
            } => Some(Self {
                controller,
                remaining_casts,
                remaining_mv_budget,
                face_policy: *face_policy,
                zones,
                graveyard_replacement,
                enters_with_modifications,
                member_pool,
            }),
            ResolutionCastSuccessAction::BottomMisses
            | ResolutionCastSuccessAction::RippleOfferRemaining { .. } => None,
        }
    }

    /// What `permission`, held by `card` while it is cast during a resolution, offers:
    /// the window the cast was made from, or for another free cast a window over what
    /// was offered: every card in `pick` the policy admits, or `card` alone for "you may
    /// cast that card". `None` for a cast with a cost, and for one whose refusal moves
    /// cards (cascade, discover, ripple); only abilities and a player's own library
    /// offer those.
    fn from_permission(
        card: &crate::game::game_object::GameObject,
        permission: &crate::types::ability::CastingPermission,
        pick: Option<(Zone, Vec<ObjectId>)>,
    ) -> Option<Self> {
        use crate::types::ability::{
            CastingPermission, ExileGrantCostProvenance, ResolutionCastSuccessAction,
            ResolutionMvRejectAction,
        };
        let CastingPermission::ExileWithAltCost {
            cost,
            cost_provenance: ExileGrantCostProvenance::Alternative,
            cast_transformed: false,
            resolution_cleanup: Some(cleanup),
            graveyard_replacement,
            enters_with_modifications,
            alt_ability_cost: None,
            ..
        } = permission
        else {
            return None;
        };
        if !matches!(
            cleanup.success_action,
            ResolutionCastSuccessAction::BottomMisses
        ) {
            return Self::from_success_action(cleanup.success_action.clone());
        }
        let free_and_nothing_else_to_move = *cost == crate::types::mana::ManaCost::zero()
            && cleanup.exiled_misses.is_empty()
            && cleanup.reject_action == ResolutionMvRejectAction::RemainExiled
            && cleanup.delayed_trigger_receipts.is_empty();
        let (zone, member_pool) = pick.unwrap_or_else(|| (card.zone, vec![card.id]));
        free_and_nothing_else_to_move.then(|| Self {
            controller: cleanup.face_policy.controller,
            remaining_casts: Some(1),
            remaining_mv_budget: None,
            face_policy: cleanup.face_policy.clone(),
            zones: vec![zone],
            graveyard_replacement: graveyard_replacement.clone(),
            enters_with_modifications: enters_with_modifications.clone(),
            member_pool,
        })
    }

    /// CR 109.5 + CR 400.7: the same window for `controller`, without the cards of its
    /// batch that a departure moved: a spell already cast this way that was exiled with
    /// its departed controller is a new object. `None` when that leaves no batch, since
    /// an empty `member_pool` means a window that never had one.
    fn after_departure(
        mut self,
        controller: crate::types::player::PlayerId,
        departed: &HashSet<ObjectId>,
    ) -> Option<Self> {
        self.controller = controller;
        self.face_policy.controller = controller;
        let had_batch = !self.member_pool.is_empty();
        self.member_pool.retain(|id| !departed.contains(id));
        (!had_batch || !self.member_pool.is_empty()).then_some(self)
    }

    /// Offer the window again, or, with no card left to cast, run the resolution's
    /// remaining instructions.
    fn reoffer_or_finish(self, state: &mut GameState, events: &mut Vec<GameEvent>) -> WaitingFor {
        let controller = self.controller;
        match self.reoffer(state) {
            Some(offer) => {
                if let WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { candidates, .. },
                    ..
                } = &offer
                {
                    show_offered_library_cards(state, controller, candidates);
                }
                state.set_waiting_for(offer);
                state.waiting_for.clone()
            }
            None => finish_with_continuation(state, controller, events),
        }
    }

    fn resolution_request(&self) -> casting::ResolutionCastRequest {
        effects::free_cast_from_zones::free_cast_window_resolution_request(
            self.controller,
            self.remaining_casts,
            self.remaining_mv_budget,
            self.face_policy.clone(),
            self.zones.clone(),
            self.graveyard_replacement.clone(),
            self.enters_with_modifications.clone(),
            self.member_pool.clone(),
        )
    }

    /// The window's offer over the candidates still eligible now, or `None`
    /// when none remain.
    fn reoffer(self, state: &GameState) -> Option<WaitingFor> {
        let candidates = effects::free_cast_from_zones::eligible_candidates(
            state,
            &self.zones,
            &self.member_pool,
            &self.resolution_request(),
        );
        if candidates.is_empty() {
            return None;
        }
        Some(WaitingFor::CastOffer {
            player: self.controller,
            kind: CastOfferKind::FreeCastWindow {
                candidates,
                remaining_casts: self.remaining_casts,
                remaining_mv_budget: self.remaining_mv_budget,
                face_policy: self.face_policy,
                zones: self.zones,
                graveyard_replacement: self.graveyard_replacement,
                enters_with_modifications: self.enters_with_modifications,
                member_pool: self.member_pool,
            },
        })
    }

    /// CR 608.2g: the window as a resolving instruction — the Play-mode batch
    /// `CastFromZone` that opened it, rebound to the remaining member pool. Its
    /// filter and constraint are the window's already-frozen policy (CR 608.2h),
    /// its bounds the remaining cast count and budget. Resolving it re-runs
    /// `open_resolution_cast_window`, which re-derives the zones from the
    /// surviving members. Play windows never carry a per-cast rider
    /// (`open_resolution_cast_window` keeps those windows on a Cast policy), so
    /// nothing the rebuilt instruction cannot express is lost.
    fn as_resolving_instruction(&self) -> ResolvedAbility {
        debug_assert!(
            self.graveyard_replacement.is_none() && self.enters_with_modifications.is_empty(),
            "a Play window never carries a per-cast rider"
        );
        let effect = Effect::CastFromZone {
            target: self.face_policy.filter.clone(),
            without_paying_mana_cost: true,
            mode: self.face_policy.play_mode,
            cast_transformed: false,
            alt_ability_cost: None,
            constraint: self.face_policy.constraint.clone(),
            duration: None,
            driver: crate::types::ability::CastFromZoneDriver::ResolutionWindow {
                bounds: crate::types::ability::ResolutionCastWindow {
                    pool: crate::types::ability::ResolutionCastPool::CurrentResolution,
                    max_casts: self.remaining_casts,
                    max_total_mv: self.remaining_mv_budget,
                },
            },
            mana_spend_permission: None,
            additional_cost: None,
            cast_cost_modifier: None,
        };
        let mut instruction = ResolvedAbility::new(
            effect,
            Vec::new(),
            self.face_policy.source_id,
            self.controller,
        );
        instruction.set_unpinned_targets(
            self.member_pool
                .iter()
                .copied()
                .map(crate::types::ability::TargetRef::Object)
                .collect(),
        );
        instruction
    }
}

/// CR 701.18b + CR 305.1 + CR 608.2g + CR 614.12a: continue a Play window
/// after one of its lands was played (or the play was ignored, CR 305.2b /
/// CR 305.3, or the entry was prevented, CR 614.1). A successful land play
/// consumes one bounded Play opportunity even though it is not a cast; an
/// ignored or prevented play leaves the bound unchanged.
///
/// When the land's entry paused on a choice (an entry replacement, a delivery
/// counter order, or an as-enters instruction), the window cannot be offered
/// until that entry settles. The window is then prepended to the pending
/// continuation as its resolving instruction — through
/// `effects::prepend_to_pending_continuation`, the same placement authority
/// `resolve_ability_chain` uses for a chain tail after a pausing effect (outside
/// a paired post-replacement draw, beneath a direct-choice child, or merged
/// ahead of the parked parent tail) — so the entry's resume re-opens the window
/// before the rest of the resolving ability runs.
fn resume_free_cast_window_after_land_play(
    state: &mut GameState,
    mut window: FreeCastWindowResume,
    commit: Option<super::engine::LandPlayCommit>,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    let controller = window.controller;
    let land_play_committed = matches!(
        &commit,
        Some(
            super::engine::LandPlayCommit::Entered
                | super::engine::LandPlayCommit::AwaitingEntryChoice(_)
        )
    );
    if land_play_committed {
        if let Some(remaining_casts) = &mut window.remaining_casts {
            *remaining_casts = remaining_casts.saturating_sub(1);
        }
    }
    match commit {
        Some(super::engine::LandPlayCommit::AwaitingEntryChoice(waiting_for)) => {
            if window.remaining_casts != Some(0) {
                effects::prepend_to_pending_continuation(state, window.as_resolving_instruction());
            }
            state.set_waiting_for(*waiting_for);
            state.waiting_for.clone()
        }
        None | Some(super::engine::LandPlayCommit::Prevented) => match window.reoffer(state) {
            Some(offer) => {
                state.set_waiting_for(offer);
                state.waiting_for.clone()
            }
            None => finish_with_continuation(state, controller, events),
        },
        Some(super::engine::LandPlayCommit::Entered) => {
            if window.remaining_casts == Some(0) {
                finish_with_continuation(state, controller, events)
            } else {
                match window.reoffer(state) {
                    Some(offer) => {
                        state.set_waiting_for(offer);
                        state.waiting_for.clone()
                    }
                    None => finish_with_continuation(state, controller, events),
                }
            }
        }
    }
}

/// CR 107.3f + CR 118.12: the X announcement a just-paused resolution-time payment makes for
/// the instructions that follow it, keyed by the prompt the payment opened:
/// * a "tap X untapped ..." payment (`TapCreaturesSelectionMode::VariableX`) announces the
///   count tapped; a fixed count or a power threshold (Crew/Saddle shape) announces nothing;
/// * a "pay any amount of energy / life" or mana payment (CR 107.14, CR 119.4) announces the
///   amount paid — for mana, both an unannounced-X cost (`ManaAmountComposition::ConcretizeX`)
///   and a per-unit "pay any amount of {R}" cost (`ManaAmountComposition::PerUnit`,
///   CR 107.1c). A mana ability's own amount prompt (`pending_mana_ability`) is not a
///   resolution-time payment of an effect.
pub(crate) fn paused_payment_x_announcement(
    paying: &ResolvedAbility,
    waiting_for: &WaitingFor,
) -> Option<ContinuationXAnnouncement> {
    if !matches!(paying.effect, Effect::PayCost { .. }) {
        return None;
    }
    match waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::TapCreatures { mode, .. },
            resume: CostResume::Resolution,
            ..
        } => match mode {
            TapCreaturesSelectionMode::VariableX => Some(ContinuationXAnnouncement::TappedCount),
            TapCreaturesSelectionMode::Fixed
            | TapCreaturesSelectionMode::AnyNumber
            | TapCreaturesSelectionMode::Aggregate(_) => None,
        },
        WaitingFor::PayAmountChoice {
            resource,
            pending_mana_ability: None,
            ..
        } => match resource {
            PayableResource::Energy
            | PayableResource::Life
            // Both mana compositions announce the amount paid.
            | PayableResource::Mana { .. } => Some(ContinuationXAnnouncement::PaidAmount),
            PayableResource::Counters
            | PayableResource::Speed
            | PayableResource::TapCountX => None,
        },
        _ => None,
    }
}

/// CR 107.3f + CR 107.3i + CR 608.2c: X announced by a resolution-time payment (a count of
/// permanents tapped, an amount paid) is X for the instructions after that payment, and for no
/// other chain. Finds the rider the paused payment parked (the frame marked with
/// `announcement`, see `PendingContinuation::x_announcement`, located by
/// `ResolutionStack::x_announcement_rider_mut` even when an unmarked chain was parked above
/// it), consumes the mark, and stamps `value` on that rider's chain and every sub/else branch.
/// No other frame is touched: a payment with no rider parked nothing, so an enclosing
/// continuation keeps its own X, and a chain parked above the rider keeps its own X.
///
/// A paid amount is not stamped onto a rider that opens with its own unannounced-X payment
/// prompt: that prompt asks for its X itself (the next `PayAmountChoice` accumulates).
pub(crate) fn stamp_paused_payment_rider_x(
    state: &mut GameState,
    announcement: ContinuationXAnnouncement,
    value: u32,
) {
    let Some(frame) = state
        .resolution_stack
        .x_announcement_rider_mut(announcement)
    else {
        return;
    };
    frame.pending.x_announcement = None;
    let asks_for_its_own_x = match announcement {
        ContinuationXAnnouncement::PaidAmount => {
            starts_with_pay_amount_prompt(&frame.pending.chain)
        }
        ContinuationXAnnouncement::TappedCount => false,
    };
    if !asks_for_its_own_x {
        frame.pending.chain.set_chosen_x_recursive(value);
    }
}

/// CR 118.12 + CR 119.4 + CR 616.1: Complete the outer pay-amount action only
/// after any interactive post-replacement child of the life payment has
/// settled. Shared by the direct submit path and the deferred-life resumer.
pub(crate) fn finish_pay_amount_choice(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    total: u32,
    events: &mut Vec<GameEvent>,
) -> WaitingFor {
    state.last_effect_count = Some(total as i32);
    stamp_paused_payment_rider_x(state, ContinuationXAnnouncement::PaidAmount, total);
    let mut waiting_for = finish_with_continuation(state, player, events);
    if let WaitingFor::PayAmountChoice {
        accumulated: next_accumulated,
        ..
    } = &mut waiting_for
    {
        // CR 614.12a: a nested pre-entry payment is a FRESH, independent
        // payment (Phyrexian Processor put onto the battlefield mid-chain) —
        // the outer total must not leak into its accumulator.
        if !super::replacement::pending_entry_payment_is_live(state) {
            *next_accumulated = total;
            state.set_waiting_for(waiting_for.clone());
        }
    }
    waiting_for
}

/// CR 701.25a / CR 616.1: Run the post-loop cleanup a rest-pile batch deferred
/// when it paused mid-pile. Called by
/// `zone_pipeline::drain_pending_batch_deliveries` the moment the batch tail
/// empties, so the kept-card placement / reveal-marker cleanup and the
/// continuation drain happen exactly once — the same effect the synchronous
/// (never-paused) path runs inline. The result reports whether this completion
/// itself parked another replacement-aware delivery, so the enclosing batch
/// caller cannot overwrite the CR 616.1 choice with a later tail.
pub(crate) fn run_batch_completion(
    state: &mut GameState,
    completion: crate::types::game_state::BatchCompletion,
    events: &mut Vec<GameEvent>,
) -> crate::game::zone_pipeline::BatchMoveResult {
    use crate::types::game_state::BatchCompletion;
    match completion {
        BatchCompletion::PrivateLibraryPiles => {
            effects::separate_piles::private_library::finish(state, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::RecordInstructionZoneResult {
            occurrence_id,
            result_id,
            settled_records,
        } => {
            let records = settled_records.expect("zone result completion must be settled");
            effects::publish_return_result(state, occurrence_id, result_id, records)
                .expect("zone result completion publishes once into a live occurrence");
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::PublishPausedZoneResult {
            publication,
            settled_records,
        } => {
            let records = settled_records.expect("paused zone result completion must be settled");
            effects::publish_paused_zone_change_outcome(state, publication, &records);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::MilledDeliveryComplete {
            player_id,
            cards,
            position,
            destination,
        } => effects::mill::complete_mill_delivery(
            state,
            player_id,
            cards,
            position,
            destination,
            events,
        ),
        BatchCompletion::HordeMillFromLossDeliveryComplete {
            player_id,
            milled,
            legendary_cohort,
        } => crate::game::horde::complete_advanced_mill_from_loss(
            state,
            player_id,
            milled,
            legendary_cohort,
            events,
        ),
        BatchCompletion::ReturnAsAuraNoTargetComplete { source_id } => {
            effects::return_as_aura::complete_no_target_delivery(source_id, events)
        }
        // CR 701.44a + CR 701.44b: an explore's last move settled — a revealed
        // land's hand delivery, or a nonland card's paused graveyard move (after
        // its CR 616.1 choice). Even a redirected move completes the explore, so
        // publish it exactly once, then run the disposition's deferred cleanup.
        BatchCompletion::ExploreSettled { explored, then } => {
            effects::explore::publish_explored(state, explored, events);
            match then {
                Some(next) => run_batch_completion(state, *next, events),
                None => crate::game::zone_pipeline::BatchMoveResult::Done,
            }
        }
        BatchCompletion::CloakExileDeliveryComplete {
            player,
            source_id,
            members,
            enters_under,
        } => effects::cloak::complete_tracked_set_exile_delivery(
            state,
            player,
            source_id,
            members,
            enters_under,
            events,
        ),
        BatchCompletion::ExileFaceDownPileDeliveryComplete {
            player,
            source_id,
            members,
            required_member_count,
        } => effects::exile_face_down_pile::complete_exile_face_down_pile_delivery(
            state,
            player,
            source_id,
            members,
            required_member_count,
            events,
        ),
        BatchCompletion::ExileFaceDownPileReturnComplete { source_id } => {
            effects::exile_face_down_pile::complete_exile_face_down_pile_return(source_id, events)
        }
        BatchCompletion::CastFromZoneExileDeliveryComplete {
            ability,
            in_place_ids,
            exile_delivery_ids,
        } => effects::cast_from_zone::complete_lingering_permissions_after_exile_delivery(
            state,
            &ability,
            &in_place_ids,
            &exile_delivery_ids,
            events,
        ),
        BatchCompletion::CascadeExileLoopComplete {
            controller,
            source_id,
            source_mv,
            exiled_misses,
            current_card,
        } => effects::cascade::complete_exile_loop_step(
            state,
            controller,
            source_id,
            source_mv,
            exiled_misses,
            current_card,
            events,
        ),
        BatchCompletion::TopCardContestRoundComplete { ability, round } => {
            effects::exile_top_card_contest::complete_round(state, ability, round, events)
        }
        BatchCompletion::CascadeBottomComplete {
            controller,
            source_id,
            exiled_count,
        } => {
            events.push(GameEvent::CascadeMissed {
                controller,
                source_id,
                exiled_count,
            });
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Cascade,
                source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::RippleTerminalComplete {
            player,
            source_id,
            final_cast,
        } => {
            // CR 702.60a + CR 603.3b: keep the resolver and parked triggers
            // until the post-action pipeline collects the final cast with
            // earlier hits, even when bottom ordering paused placement.
            let matches_resolving_ripple =
                state.resolving_stack_entry.as_ref().is_some_and(|entry| {
                    entry.source_id == source_id
                        && entry.controller == player
                        && matches!(
                            &entry.kind,
                            crate::types::game_state::StackEntryKind::TriggeredAbility {
                                ability, ..
                            } if matches!(ability.effect, Effect::Ripple { .. })
                        )
                });
            if matches_resolving_ripple {
                state.pending_resolution_completion =
                    Some(crate::types::game_state::PendingResolutionCompletion {
                        player,
                        source_id,
                        final_cast,
                    });
                // CR 608.2c: the terminal Ripple instruction is complete. The
                // post-action pipeline owns collecting and ordering the parked
                // cast observers; it will keep the marker through any final-cast
                // announcement or replacement tail.
                state.set_waiting_for(WaitingFor::Priority { player });
            }
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DiscoverBottomComplete { source_id } => {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Discover,
                source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DiscoverPlacementComplete { source_id } => {
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Discover,
                source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DiscoverDeclined {
            player,
            hit_card,
            source_id,
        } => {
            // CR 701.57a + CR 614.1: The hit's printed hand delivery is its own
            // replaceable resolution effect, after the misses reach the library
            // bottom. Carry only the tail through its batch so a CR 616.1 choice
            // pauses before the Discover completion/continuation run.
            crate::game::zone_pipeline::move_objects_simultaneously_then(
                state,
                vec![crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    hit_card,
                    Zone::Hand,
                    source_id,
                )],
                Some(BatchCompletion::DiscoverDeclinedComplete { player, source_id }),
                events,
            )
        }
        BatchCompletion::DiscoverDeclinedComplete { player, source_id } => {
            // CR 701.57a: the declined hit's hand delivery settled (including
            // any CR 616.1 redirect), so the Discover result and continuation
            // run exactly once.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Discover,
                source_id,
                subject: None,
            });
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::ResolutionCastRejectedToHand {
            player,
            hit_card,
            source_id,
        } => {
            // CR 608.2g + CR 701.57a + CR 614.1: A rejected Discover cast
            // returns the hit through the same replaceable effect-owned Hand
            // delivery. Its priority tail must wait for that delivery to settle.
            crate::game::zone_pipeline::move_objects_simultaneously_then(
                state,
                vec![crate::game::zone_pipeline::ZoneMoveRequest::effect(
                    hit_card,
                    Zone::Hand,
                    source_id,
                )],
                Some(BatchCompletion::ResolutionCastRejectionComplete { player, source_id }),
                events,
            )
        }
        BatchCompletion::ResolutionCastRejectionComplete { player, source_id } => {
            // CR 608.2g + CR 701.57a: the rejected hit's hand delivery settled
            // (including any CR 616.1 redirect), so the Discover result and
            // priority restoration run exactly once.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Discover,
                source_id,
                subject: None,
            });
            crate::game::priority::clear_priority_passes(state);
            state.set_waiting_for(WaitingFor::Priority { player });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::PutOnTopComplete {
            source_id,
            removed_exile_links,
            looked_at_bottom_selection,
            settled_zone_changed_ids,
        } => {
            if let Some((pile, chosen)) = looked_at_bottom_selection {
                publish_looked_at_bottom_remainder(state, Some(pile), &chosen);
            }
            state.exile_links.retain(|link| {
                link.source_id != source_id || !removed_exile_links.contains(&link.exiled_id)
            });
            // CR 608.2c + CR 614.6: republish the resolution-local "moved this
            // way" ledger from the moves THIS batch completed, mirroring the
            // synchronous publish `resolve_ability_chain` runs after a pause-free
            // PutAtLibraryPosition. A delivery that paused for a CR 616.1 / CR
            // 903.9b replacement choice stamped an empty ledger from its
            // pre-delivery event slice, so a following "didn't put the card on
            // top of their library" / "this way" head would otherwise read no
            // arrival even when the card settled into the library.
            let settled_zone_changed_ids =
                settled_zone_changed_ids.expect("PutAtLibraryPosition completion must be settled");
            // CR 608.2c + CR 614.6: save whether THIS placement's settled
            // delivery actually arrived in a library, before any later
            // instruction can move the card elsewhere or rewrite the ledger.
            state.last_put_at_library_position_arrived =
                settled_zone_changed_ids.iter().any(|id| {
                    state
                        .objects
                        .get(id)
                        .is_some_and(|object| object.zone == Zone::Library)
                });
            state.last_zone_changed_ids = settled_zone_changed_ids;
            state.supersede_discard_zone_change_ledger();
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::PutAtLibraryPosition,
                source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::TopOrBottomComplete { player } => {
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::EffectZonePutAtLibraryPositionComplete {
            player,
            source_id,
            chosen,
            library_origin,
            library_position,
        } => {
            // CR 401.4 + CR 400.3 + CR 608.2c: A completion parked by a build
            // that queued only the non-library moves carries those selected
            // members in `library_origin` for this tail to reposition. A current
            // completion writes it empty because the replacement-consulting batch
            // delivers every selected member. Settle the legacy shape here so a
            // restored save resumes to the complete chosen arrangement instead of
            // draining its non-library moves and leaving the library-origin
            // members in their old order.
            if !library_origin.is_empty() {
                reposition_library_origins_after_batch_delivery(
                    state,
                    &chosen,
                    &library_origin,
                    &library_position,
                );
            }
            finish_effect_zone_put_at_library_position(
                state,
                player,
                source_id,
                chosen,
                library_position,
                events,
            );
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::ForEachCategoryExileComplete {
            ability,
            pool,
            remaining_member_filters,
            chosen,
        } => {
            effects::choose_from_zone::complete_per_category_exile(
                state,
                ability,
                pool,
                remaining_member_filters,
                chosen,
                events,
            );
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DrawnThisTurnTopdeckComplete {
            player,
            life_payment,
            payment_count,
            topdecked_count,
            source_id,
        } => {
            effects::drawn_this_turn_choice::complete_topdeck_choice(
                state,
                player,
                life_payment,
                payment_count,
                topdecked_count,
                source_id,
                events,
            );
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::SurveilKeepOnTop {
            player,
            top_cards,
            graveyard_bound,
        } => {
            // CR 608.2c + CR 701.25a: publish the surveil's graveyard-bound
            // cards BEFORE resuming the paused ability chain below, mirroring
            // the sibling `BatchCompletion::RevealRestPile` completion's own
            // `state.last_zone_changed_ids = kept_completed` / `rest_completed`
            // publish elsewhere in this function — a `ZoneChangedThisWay
            // { destination: Some(Zone::Graveyard), .. }` rider (Chandra,
            // Chill of Compliance) reads this to check whether one of them
            // actually arrived there; the runtime evaluator itself re-checks
            // each object's CURRENT zone, so a redirected card (Rest in
            // Peace) correctly fails the gate without any extra bookkeeping
            // here.
            state.last_zone_changed_ids = graveyard_bound;
            state.supersede_discard_zone_change_ledger();
            surveil_keep_on_top(state, player, &top_cards);
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::ManifestDreadCleanup { player, revealed } => {
            for card_id in &revealed {
                state.revealed_cards.remove(card_id);
            }
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        // CR 701.20b: The kept card's battlefield entry paused (aura host pick /
        // replacement ordering). Now that it has resolved, move the unkept rest
        // pile, clear the reveal markers, run the dig tracked-set publish +
        // continuation wiring (if any), then drain the continuation — exactly the
        // tail the synchronous path runs inline.
        BatchCompletion::RevealRestPile {
            delivery_stage,
            player,
            source_id,
            rest_cards,
            rest_destination,
            rest_remainder,
            rest_order,
            rest_split_top_count,
            clear_markers,
            publish_tracked_set,
            publish_tracked_set_cause,
            emit_reveal_until_resolved,
            reveal_until_hit_snapshot,
            manifested_for_continuation,
            kept_delivery,
            continuation_targets,
            rest_delivery,
            second_keep,
        } => {
            // CR 701.20e + CR 608.2c: a pending second keep pauses for its own
            // selection over the REMAINDER the first keep left — before any
            // rest routing (or silence), mirroring how the rest-split prompt
            // parks here. The remainder pile is fixed now that the kept cards
            // finished leaving. The second prompt's own completion owns the
            // rest tail (routing, markers, publish, continuation); this
            // completion's tail is abandoned in favor of it — downstream
            // kept-delivery readers see the written-order-LAST selection,
            // while the tracked set publishes the UNION of both keeps.
            if delivery_stage == crate::types::game_state::DigDeliveryStage::Kept {
                if let Some(pending) = second_keep {
                    return raise_second_dig_keep_choice(
                        state,
                        player,
                        source_id,
                        rest_cards,
                        rest_destination,
                        rest_remainder,
                        rest_order,
                        rest_split_top_count,
                        *pending,
                    );
                }
            }
            // CR 701.20e: a silent remainder is never moved. The pile is still
            // reported so the drain knows what the instruction covered, but it
            // contributes no card to the rest mover and the arm falls straight
            // through to the reveal-marker cleanup, tracked-set publication, and
            // continuation below.
            let routes_rest = rest_remainder.is_route() && !rest_cards.is_empty();
            // CR 608.2c + CR 614.1 + CR 616.1: A kept Dig delivery can pause
            // before its rest pile starts. Keep its completion in the same
            // typed carrier, then advance it to the rest stage before routing
            // the unkept cards so replacement re-parks retain the full tail.
            if delivery_stage == crate::types::game_state::DigDeliveryStage::Kept && routes_rest {
                let mut ordered_rest_cards = rest_cards.clone();
                if rest_destination == Zone::Library && rest_order == DigRestOrder::Random {
                    ordered_rest_cards.shuffle(state.rng.draw(RandomDraw::Placement));
                }
                let completion = BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id,
                    rest_cards: Vec::new(),
                    rest_destination,
                    rest_order,
                    rest_split_top_count: None,
                    clear_markers,
                    publish_tracked_set,
                    publish_tracked_set_cause,
                    emit_reveal_until_resolved,
                    reveal_until_hit_snapshot: reveal_until_hit_snapshot.clone(),
                    manifested_for_continuation,
                    kept_delivery,
                    continuation_targets,
                    rest_delivery: crate::types::game_state::DigRestDeliveryOutcome::pending(
                        state,
                        ordered_rest_cards.clone(),
                        rest_destination,
                    ),
                    rest_remainder,
                    second_keep: None,
                };
                // CR 401.2 + CR 701.20e + CR 608.2c: Telling Time-class
                // remainder. The pile is fixed now that the kept cards have
                // finished leaving, so its owner partitions it between the top
                // and the bottom of their library instead of it going
                // uniformly to `rest_destination`. The Rest-stage completion
                // built just above IS the dig tail and is handed straight on,
                // so the split path and the uniform path converge on exactly
                // the same reveal-marker cleanup, tracked-set publish,
                // continuation wiring, and priority drain.
                //
                // Gated on a Library destination because the split names
                // positions WITHIN one library (CR 401.2's single face-down
                // pile has no third position to name); the parser only ever
                // pairs `rest_split_top_count` with `rest_destination:
                // Some(Zone::Library)`, and this gate keeps a hand-built or
                // deserialized state that violates that pairing on the
                // unchanged uniform route rather than silently relocating the
                // pile into a library it was not sent to.
                if let Some(top_count) =
                    rest_split_top_count.filter(|_| rest_destination == Zone::Library)
                {
                    return split_rest_pile_or_park(
                        state,
                        player,
                        &ordered_rest_cards,
                        top_count,
                        source_id,
                        completion,
                        events,
                    );
                }
                return route_rest_partition_then(
                    state,
                    &ordered_rest_cards,
                    rest_destination,
                    source_id,
                    Some(completion),
                    events,
                );
            }
            // The dig path (`publish_tracked_set.is_some()`) routes the rest pile
            // through `route_rest_partition` (ordered library bottom); the
            // reveal-until path routes through `move_rest_then`, including
            // Library-bottom placement and any CR 616.1 pause. Dispatch on the
            // dig-only payload so each site keeps its synchronous semantics.
            if publish_tracked_set.is_some() && routes_rest {
                let mut ordered_rest_cards = rest_cards.clone();
                if rest_destination == Zone::Library && rest_order == DigRestOrder::Random {
                    ordered_rest_cards.shuffle(state.rng.draw(RandomDraw::Placement));
                }
                let cleanup = BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id,
                    rest_cards: Vec::new(),
                    rest_destination,
                    rest_order,
                    rest_split_top_count: None,
                    clear_markers,
                    publish_tracked_set,
                    publish_tracked_set_cause,
                    emit_reveal_until_resolved,
                    reveal_until_hit_snapshot: reveal_until_hit_snapshot.clone(),
                    manifested_for_continuation,
                    kept_delivery,
                    continuation_targets,
                    rest_delivery: crate::types::game_state::DigRestDeliveryOutcome::pending(
                        state,
                        ordered_rest_cards.clone(),
                        rest_destination,
                    ),
                    rest_remainder,
                    second_keep: None,
                };
                return route_rest_partition_then(
                    state,
                    &ordered_rest_cards,
                    rest_destination,
                    source_id,
                    Some(cleanup),
                    events,
                );
            } else if routes_rest {
                // CR 701.20a + CR 608.2d: If the rest cards are being placed on the bottom
                // of the library in any order (PlayerChoice) and there are 2 or more cards,
                // pause for the controller to announce their permutation.
                if rest_destination == Zone::Library
                    && rest_order == DigRestOrder::PlayerChoice
                    && rest_cards.len() >= 2
                {
                    state.set_waiting_for(WaitingFor::RevealUntilBottomOrder {
                        player,
                        source_id: source_id.unwrap_or(ObjectId(0)),
                        cards: rest_cards,
                        clear_markers,
                        emit_reveal_until_resolved,
                        reveal_until_hit_snapshot,
                    });
                    return zone_pipeline::BatchMoveResult::NeedsChoice;
                }
                // CR 701.20a + CR 616.1: Reveal-until rest piles are fully
                // pipeline-owned, including Library-bottom placement. If a
                // Library-destination `Moved` replacement pauses here, re-stash
                // this completion as cleanup-only so reveal markers and
                // continuation drain run after the pile actually lands.
                let cleanup = BatchCompletion::RevealRestPile {
                    delivery_stage: crate::types::game_state::DigDeliveryStage::Rest,
                    player,
                    source_id,
                    rest_cards: Vec::new(),
                    rest_destination,
                    rest_order,
                    rest_split_top_count: None,
                    clear_markers,
                    publish_tracked_set: None,
                    publish_tracked_set_cause: None,
                    emit_reveal_until_resolved,
                    reveal_until_hit_snapshot: reveal_until_hit_snapshot.clone(),
                    manifested_for_continuation,
                    kept_delivery,
                    continuation_targets,
                    rest_delivery,
                    rest_remainder,
                    second_keep: None,
                };
                return effects::reveal_until::move_rest_then(
                    state,
                    &rest_cards,
                    rest_destination,
                    rest_order,
                    Some(cleanup),
                    events,
                );
            }
            state
                .resolve_and_apply_information(
                    &clear_markers,
                    ResolvedInformationAudience::Controller(player),
                    ResolvedInformationLifetime::UntilActionBoundary,
                    ResolvedInformationEdit::Hide,
                )
                .expect("reveal-rest cleanup must reference live card occurrences");
            // CR 608.2c + CR 614.1 + CR 616.1: The kept and rest deliveries can
            // settle in different replacement-choice groups; publish each from
            // its own completed outcome only after both tails have finished.
            let kept_completed = kept_delivery.completed_ids();
            let rest_completed = rest_delivery.completed_ids();
            // CR 608.2c: a later instruction that reads the card this Dig put
            // into its kept destination ("that card's mana value") names THAT
            // card. Bind the settled kept selection here, ahead of the
            // event-derived referent below: once the rest pile has also moved,
            // the batch's events can describe a single REST card instead, and an
            // event-derived snapshot would then hand the continuation the wrong
            // object (a three-card reveal with two cards moved would yield no
            // snapshot at all).
            let settled_kept_snapshot = kept_delivery
                .destination
                .is_some()
                .then(|| kept_delivery.completed_ids())
                .and_then(|ids| ids.first().copied())
                .and_then(|id| {
                    state.entering_or_live_object(id).map(|obj| {
                        CostPaidObjectSnapshot::capture(obj, obj.snapshot_public_characteristics())
                    })
                });
            if let Some(kept) = publish_tracked_set {
                let published = if !kept.is_empty()
                    && rest_delivery.destination.is_some()
                    && kept.iter().all(|id| {
                        rest_delivery
                            .selected
                            .iter()
                            .any(|selected| selected.object_id == *id)
                    }) {
                    rest_completed.clone()
                } else if !kept.is_empty()
                    && kept_delivery.destination.is_some()
                    && kept.iter().all(|id| {
                        kept_delivery
                            .selected
                            .iter()
                            .any(|selected| selected.object_id == *id)
                    })
                {
                    kept_completed.clone()
                } else {
                    kept
                };
                // CR 608.2c + CR 400.7: when this publish carries the REST
                // partition for a downstream count (Dihada, Binder of Wills
                // class — `dig_continuation_wants_rest_pile_for_count`), every
                // member carries the cause this completion was handed, so its
                // `QuantityRef::FilteredTrackedSetSize { caused_by: Some(_), .. }`
                // finds them. A single keep's kept pile carries the cause of
                // its kept destination (CR 701.20e); every other publish,
                // including a two-keep union, carries `None`.
                effects::publish_fresh_tracked_set_with_causes(
                    state,
                    published.clone(),
                    publish_tracked_set_cause,
                );
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    let continuation = if continuation_targets.is_empty() {
                        published
                    } else {
                        continuation_targets
                            .iter()
                            .filter(|id| kept_completed.contains(id))
                            .copied()
                            .collect()
                    };
                    bind_dig_continuation_targets(&mut frame.pending.chain, &continuation);
                    // CR 608.2c + CR 609.3: a Dig choice that kept nothing leaves no
                    // "exiled card"; the missing-referent reason makes the dependent
                    // "you may cast/play it" infeasible (CR 608.2d) instead of falling
                    // back to the event or source. Keeping a card clears an older reason.
                    frame.pending.chain.parent_target_missing_reason = continuation
                        .is_empty()
                        .then_some(ParentTargetMissingReason::Dig);
                    frame.pending.chain.context.optional_effect_performed =
                        !continuation.is_empty();
                }
            }
            if kept_delivery.destination.is_some() {
                // CR 608.2c + CR 614.1 + CR 616.1: A Dig's continuation reads
                // its kept delivery (for example, Equipment put onto the
                // battlefield), not the later rest-pile move. Replace the
                // ledger even when every kept move was prevented or redirected
                // so a `ZoneChangedThisWay` rider cannot read stale data.
                state.last_zone_changed_ids = kept_completed;
                state.supersede_discard_zone_change_ledger();
            } else if rest_delivery.destination.is_some() {
                // A non-Dig reveal-rest completion has no kept delivery, so its
                // settled rest pile remains the resolution's event population.
                state.last_zone_changed_ids = rest_completed;
                state.supersede_discard_zone_change_ledger();
            }
            if let Some(source_id) = emit_reveal_until_resolved {
                events.push(crate::types::events::GameEvent::EffectResolved {
                    kind: crate::types::ability::EffectKind::RevealUntil,
                    source_id,
                    subject: reveal_until_hit_snapshot,
                });
            }
            if let Some(snapshot) = settled_kept_snapshot
                .or_else(|| effects::parent_referent_context_from_events(state, events, true))
            {
                if let Some(frame) = state.active_ability_continuation_frame_mut() {
                    frame
                        .pending
                        .chain
                        .set_effect_context_object_recursive(snapshot);
                }
            }
            // CR 608.2c + CR 701.62a: the paused manifest entry has
            // completed by now — publish its object for the parked consumer,
            // the deferred mirror of the synchronous `ManifestDreadChoice`
            // publish (same gate, same battlefield filter).
            if let Some(manifested) = manifested_for_continuation {
                effects::publish_battlefield_object_for_pending_continuation(state, manifested);
            }
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DigMassPutAllRestComplete {
            player,
            source_id,
            selected,
            destination,
            enter_tapped,
            enters_attacking,
            enter_with_counters,
        } => {
            crate::game::effects::dig::move_mass_put_all_selected(
                state,
                player,
                source_id,
                selected,
                destination,
                enter_tapped,
                enters_attacking,
                enter_with_counters,
                events,
            );
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DigMassPutAllComplete {
            player: _,
            source_id,
            selected,
            destination,
        } => {
            // CR 608.2c + CR 614.1: A replacement can redirect an individual
            // selected card, so "those" refers only to cards that actually
            // reached the requested destination after the full batch settles.
            let delivered = selected
                .into_iter()
                .filter(|id| {
                    state
                        .objects
                        .get(id)
                        .is_some_and(|obj| obj.zone == destination)
                })
                .collect();
            // CR 608.2c: this completion's placement names its producer — the
            // members are exactly the cards this batch moved to `destination`,
            // so a count bound to that move's action reads them here. The
            // destination the completion already carries is the one the table
            // keys on, so the verb is not decided a second time.
            let cause =
                effects::this_way_cause_for_action(EffectKind::ChangeZone, Some(destination));
            effects::publish_fresh_tracked_set_with_causes(state, delivered, cause);
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Dig,
                source_id,
                subject: None,
            });
            // The synchronous resolver still owns its own sub-ability traversal;
            // on a paused path `engine_replacement` drains the already-stashed
            // continuation after this batch completion returns. Do not drain it
            // here, or a synchronous mass Dig could run an outer continuation
            // ahead of its own child instruction.
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DigPriorLookRestComplete { player, source_id } => {
            state.private_look_ids.clear();
            state.private_look_player = None;
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::Dig,
                source_id,
                subject: None,
            });
            finish_with_continuation(state, player, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        // CR 610.3: the exile-until-leaves return pile has fully landed (after a
        // returned creature's as-enters / aura-host pause resolved). Drop the
        // spent `UntilSourceLeaves` links now — deferred so it runs exactly once
        // after the paused card finished returning, not before. No priority /
        // continuation drain here: this completion rides an SBA-time return
        // (`check_exile_returns`), whose surrounding pipeline owns priority.
        BatchCompletion::RemoveExileLinks { returned_ids } => {
            state
                .exile_links
                .retain(|link| !returned_ids.contains(&link.exiled_id));
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        // CR 702.49 + CR 616.1: the ninja's parked battlefield entry resolved —
        // run the deferred post-entry ninjutsu work (cast-variant tag,
        // CR 702.49c combat placement, CR 702.49a trigger event) exactly once.
        // No priority/continuation drain: ninjutsu is a keyword activation
        // whose surrounding action pipeline owns priority.
        BatchCompletion::NinjutsuPlacement {
            player,
            ninjutsu_obj_id,
            cast_variant,
            defending_player,
            attack_target,
        } => {
            crate::game::keywords::finish_ninjutsu_entry(
                state,
                player,
                ninjutsu_obj_id,
                cast_variant,
                defending_player,
                attack_target,
                events,
            );
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        // CR 701.51 + CR 616.1: the paused Attraction's entry resolved — finish
        // its open bookkeeping, then run the remaining opens of the same
        // instruction (which may themselves pause and re-defer through this
        // same completion; `drain_pending_batch_deliveries` settles and pops
        // the old BatchDelivery frame before calling here, so a fresh park is
        // preserved).
        BatchCompletion::AttractionOpenRemainder {
            player,
            object_id,
            remaining,
        } => {
            crate::game::attractions::finish_attraction_open(state, player, object_id, events);
            if remaining > 0 {
                // CR 609.3 inside: opens as many as possible; never errors.
                let _ =
                    crate::game::attractions::open_attractions(state, player, remaining, events);
            }
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::ContraptionAssembleRemainder {
            player,
            source_id,
            object_id,
            sprocket,
            remaining_after,
        } => {
            crate::game::contraptions::finish_contraption_assembly(
                state, player, object_id, sprocket, events,
            );
            if remaining_after > 0 {
                crate::game::contraptions::continue_assemble_batch(
                    state,
                    player,
                    source_id,
                    remaining_after,
                    events,
                );
            }
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::LibrarySearchDeliverySettled { resume } => match resume {
            crate::types::game_state::LibrarySearchDeliveryResume::Standard {
                searcher,
                hidden_search_audiences,
            } => {
                state.record_completed_hidden_search_audiences_for_events(
                    &hidden_search_audiences,
                    events,
                );
                state.active_library_searches.remove(&searcher);
                state.active_search_decision_controls.remove(&searcher);
                crate::game::zone_pipeline::BatchMoveResult::Done
            }
            crate::types::game_state::LibrarySearchDeliveryResume::Scoped {
                player,
                source_id,
                search_keys,
                grants,
                after_scope,
            } => {
                // CR 101.4 + CR 701.23i + CR 616.1: The delivery batch has
                // settled. Complete any remaining library placement or run the
                // once-after-all-searches tail.
                for searcher in &search_keys {
                    state.active_library_searches.remove(searcher);
                    state.active_search_decision_controls.remove(searcher);
                }
                let phase = state
                    .pending_scoped_library_search
                    .take()
                    .map(|pending| pending.phase);
                for (identity, grant) in grants {
                    if state
                        .objects
                        .get(&identity.object_id)
                        .is_some_and(|object| {
                            object.zone == Zone::Exile
                                && object.incarnation == identity.incarnation.saturating_add(1)
                        })
                    {
                        grant_search_found_permission_after_delivery(
                            state,
                            identity.object_id,
                            Some(grant),
                            events,
                        );
                    }
                }
                let kind =
                    if let Some(crate::types::game_state::ScopedLibrarySearchPhase::Delivering {
                        search_keys,
                        placement: Some(placement),
                    }) = phase
                    {
                        effects::scoped_library_search::shuffle_then_place(
                            state,
                            &search_keys,
                            placement,
                            events,
                        )
                        .expect("scoped library search shuffle and placement must resolve");
                        EffectKind::PutAtLibraryPosition
                    } else {
                        EffectKind::ChangeZone
                    };
                effects::scoped_library_search::finish_delivery_tail(
                    state,
                    player,
                    source_id,
                    kind,
                    after_scope,
                    events,
                )
                .expect("scoped library search batch completion must resolve");
                crate::game::zone_pipeline::BatchMoveResult::Done
            }
        },
        BatchCompletion::SearchPartitionPrimaryDelivered {
            rest_ids,
            rest_destination,
            source_id,
            resume,
        } => route_rest_partition_then(
            state,
            &rest_ids,
            rest_destination,
            Some(source_id),
            Some(BatchCompletion::LibrarySearchDeliverySettled { resume }),
            events,
        ),
        BatchCompletion::SearchFoundZoneDelivery { object_id, grant } => {
            resume_search_found_after_zone_delivery(state, object_id, grant, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::MeldExile { context } => {
            crate::game::meld::finish_meld_exile(state, context, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::MeldEntry {
            context,
            attack_target,
        } => {
            crate::game::meld::finish_meld_delivery(state, context, attack_target, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::MeldRedirect { source_id } => {
            crate::game::meld::finish_deferred_meld_resolution(state, source_id, events);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::CounterDelivery {
            victims,
            population,
            ..
        } => effects::counter::resume_counter_delivery(state, victims, *population, events),
        BatchCompletion::DestroyPopulationSettled {
            ability,
            settled_destroyed,
            ..
        } => {
            let destroyed =
                settled_destroyed.expect("destroy population completion must be settled");
            effects::publish_tracked_set_with_causes(
                state,
                destroyed
                    .iter()
                    .map(|id| (*id, Some(crate::types::ability::ThisWayCause::Destroyed)))
                    .collect(),
            );
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::DestroyEventsOnlySettled => {
            // CR 701.8a + CR 608.2c: terminals report; the caller owns its result.
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::StateBasedDestroyPopulationSettled { settled_deaths } => {
            // CR 704.3 + CR 603.10a: align occurrences, claims and witnesses.
            let deaths =
                settled_deaths.expect("state-based destroy population completion must be settled");
            crate::game::sba::stamp_sba_departures(state, events, &deaths);
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
        BatchCompletion::ChangeZonePopulationSettled { tail, settled } => {
            let settled = settled.expect("ChangeZone population completion must be settled");
            // CR 608.2c + CR 400.7j: retire the structural parent first so the
            // resolving continuation is the stack top for the stamp below.
            let _ = state.take_change_zone_batch_marker(tail.group_id);
            match &tail.count {
                // CR 608.2c + CR 614.6: an in-leg or single-chain "that many" reads this
                // population's own arrivals per owner; a member put elsewhere instead never
                // arrived.
                ChangeZoneCountPolicy::MassAllMembers => {
                    effects::publish_paused_change_zone_all_counts(
                        state,
                        tail.destination,
                        &settled.records,
                    )
                }
                ChangeZoneCountPolicy::TargetedArrivals { .. }
                | ChangeZoneCountPolicy::ChoiceSelected { .. } => {
                    state.last_effect_count = Some(settled.policy_count)
                }
            }
            if let Some(cause) = effects::this_way_cause_for_zone(tail.destination) {
                effects::stamp_active_player_action_completion(
                    state,
                    tail.source_id,
                    crate::types::ability::EffectResolutionResult {
                        cause,
                        count: settled.arrival_count,
                    },
                );
            }
            // CR 608.2c + CR 400.7: the moved-object ledger is written from
            // the members that actually moved, never from the selection.
            state.last_zone_changed_ids = settled
                .records
                .iter()
                .map(|record| record.object_id)
                .collect();
            state.supersede_discard_zone_change_ledger();
            // CR 608.2c: a population that paused is completed outside the producer's chain
            // driver, which published from the events of its own slice. A following instruction
            // that names "those creatures" reads the chain's tracked set, so the arrivals in the
            // declared destination (a redirected move is not one) are published here, as the
            // driver does for a population that did not pause.
            let arrivals: Vec<_> = settled
                .records
                .iter()
                .filter(|record| {
                    state
                        .objects
                        .get(&record.object_id)
                        .is_some_and(|object| object.zone == tail.destination)
                })
                .map(|record| {
                    (
                        record.object_id,
                        effects::this_way_cause_for_zone(tail.destination),
                    )
                })
                .collect();
            if !arrivals.is_empty() {
                effects::publish_tracked_set_with_causes(state, arrivals);
            }
            if let Some((occurrence_id, result_id)) = tail.pending_return_result_producer {
                effects::publish_return_result(
                    state,
                    occurrence_id,
                    result_id,
                    settled.records.clone(),
                )
                .expect("settled selected return publishes its exact result once");
            }
            events.push(GameEvent::EffectResolved {
                kind: tail.effect_kind,
                source_id: tail.source_id,
                subject: None,
            });
            crate::game::zone_pipeline::BatchMoveResult::Done
        }
    }
}

pub(crate) fn settle_pending_library_search_delivery(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) {
    if let Some(resume) = state.pending_library_search_delivery.take() {
        let _ = run_batch_completion(
            state,
            crate::types::game_state::BatchCompletion::LibrarySearchDeliverySettled {
                resume: *resume,
            },
            events,
        );
    }
}

/// CR 701.25a: place the kept surveil cards on top of the player's library in
/// the chosen order (`top_cards[0]` becomes the topmost card). Shared by the
/// synchronous surveil handler and the deferred batch completion so the ordering
/// is identical on both paths.
fn surveil_keep_on_top(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    top_cards: &[ObjectId],
) {
    zones::reorder_within_library(state, player, top_cards, Some(0));
}

fn resume_with_error_propagation(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    super::engine::resume_pending_continuation_if_priority(state, events)
}

fn bind_standard_search_selection(
    chain: &mut ResolvedAbility,
    player: crate::types::player::PlayerId,
    searched_zone_owner: Option<crate::types::player::PlayerId>,
    chosen: &[ObjectId],
) {
    if !effects::bind_inherited_search_delivery(chain, player, chosen) {
        let targets = search_selection_targets(chain, player, chosen);
        chain.set_unpinned_targets(targets.clone());
        propagate_targets_through_search_shuffle(chain, &targets);
        // CR 608.2c + CR 701.23a: the found set replaced the object binding; the search's own run reads "that player" as the searched player.
        if let Some(owner) = searched_zone_owner {
            effects::latch_searched_player_readers(chain, owner);
        }
    }
}

/// CR 608.2c + CR 701.23a: A search selection replaces the continuation's
/// object targets with the found cards. Preserve the existing player target
/// only when a later node still resolves a parent reference: the found-card
/// delivery must see the chosen cards, while that tail must still see the
/// player named before the search (Head Games / Jester's Mask).
fn search_selection_targets(
    chain: &ResolvedAbility,
    player: crate::types::player::PlayerId,
    chosen: &[ObjectId],
) -> Vec<TargetRef> {
    let mut targets: Vec<_> = chosen.iter().copied().map(TargetRef::Object).collect();
    let consumes_parent_player = matches!(
        &chain.effect,
        Effect::Shuffle {
            target: crate::types::ability::TargetFilter::ParentTarget
        }
    ) || chain
        .sub_ability
        .as_deref()
        .is_some_and(effects::ability_refs_parent_target);
    if consumes_parent_player {
        if let Some(parent_player) = chain.targets.iter().find_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            TargetRef::Object(_) => None,
        }) {
            targets.push(TargetRef::Player(parent_player));
        }
    }
    // CR 701.23a + CR 701.24a: propagate the semantic searcher for
    // library-owner-sensitive shuffle and tail instructions.
    if player != chain.controller && !targets.contains(&TargetRef::Player(player)) {
        targets.push(TargetRef::Player(player));
    }
    targets
}

fn propagate_targets_through_search_shuffle(ability: &mut ResolvedAbility, targets: &[TargetRef]) {
    let mut cursor = ability;
    while matches!(cursor.effect, Effect::Shuffle { .. }) {
        let Some(next) = cursor.sub_ability.as_mut() else {
            return;
        };
        if next.targets.is_empty() {
            next.set_unpinned_targets(targets.to_vec());
        }
        cursor = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, AbilityDefinition, AbilityKind, AttachCardinality, AttachSelection,
        CastPermissionConstraint, CastingPermission, Comparator, ControllerRef, CopyRecipient,
        CounterMoveSelection, CounterTransferMode, Duration, FilterProp, ManaProduction,
        ManaSpendPermission, ManaTargetRole, MultiTargetSpec, PermissionGrantee, PreventionAmount,
        PreventionScope, QuantityExpr, ReplacementDefinition, ReplacementMode,
        ReplacementPlayerScope, ResolutionCastFacePolicy, SearchSelectionConstraint,
        StaticDefinition, SubAbilityLink, TargetChoiceTiming, TargetFilter, TypeFilter,
        TypedFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, TrackedSetId};
    use crate::types::player::PlayerId;
    use crate::types::proposed_event::ReplacementId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::statics::{ProhibitionScope, SearchProhibitionSubject, StaticMode};
    use crate::types::zones::EtbTapState;

    use crate::game::scenario::{GameScenario, P0};
    use crate::types::ability::PostReplacementContinuation;
    use crate::types::events::PlayerActionKind;
    use crate::types::game_state::{
        DrawSequenceStack, PostReplacementDrain, PostReplacementDrainStack, ResidentDrainPolicy,
    };
    use crate::types::mana::ManaCost;
    use crate::types::phase::Phase;
    use crate::types::resolution::{MultiDrawFrame, ResolutionFrame};

    #[test]
    fn direct_optional_sacrifice_departure_seam() {
        use crate::game::scenario::P1;
        use crate::types::ability::{EffectOutcomeSignal, PlayerFilter, SacrificeSelection};
        use crate::types::game_state::{ResolvingTriggerContext, StackEntry, StackEntryKind};
        use crate::types::identifiers::TriggerFiring;

        // Structural probes of the printed Braids III route. Mutations below
        // alter a saved/parked authority, not a fictional card's Oracle text.
        #[derive(Debug, Clone, Copy)]
        enum Leg {
            Live,
            DeadChooser,
            DeadController,
            ScopedRider,
            EventRider,
            WrongTail,
            ExtraFrame,
            NoDecline,
            ScopedHead,
            BoundSeat,
            Unannounced,
            Controller,
            SelfRef,
            Referent,
            NonTrigger,
            UpTo,
            Repeat,
            PayableSameSet,
            PayableChanged,
        }

        for leg in [
            Leg::Live,
            Leg::DeadChooser,
            Leg::DeadController,
            Leg::ScopedRider,
            Leg::EventRider,
            Leg::WrongTail,
            Leg::ExtraFrame,
            Leg::NoDecline,
            Leg::ScopedHead,
            Leg::BoundSeat,
            Leg::Unannounced,
            Leg::Controller,
            Leg::SelfRef,
            Leg::Referent,
            Leg::NonTrigger,
            Leg::UpTo,
            Leg::Repeat,
            Leg::PayableSameSet,
            Leg::PayableChanged,
        ] {
            let departed = PlayerId(2);
            let mut scenario = GameScenario::new_n_player(4, 42);
            scenario.at_phase(Phase::PreCombatMain);
            let drawn = scenario.add_spell_to_library_top(P0, "drawn", false).id();
            let first = scenario.add_creature(P1, "first picker object", 2, 2).id();
            let second = scenario.add_creature(P1, "second picker object", 2, 2).id();
            let mut state = scenario.build().state().clone();
            let absent_source = ObjectId(400);
            let accepted = (P0, PlayerActionKind::AcceptedOptionalEffect);
            let other_acceptance = (P1, PlayerActionKind::AcceptedOptionalEffect);
            let positive = AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::OptionalEffectPerformed,
            };
            let mut decline = ResolvedAbility::new(
                Effect::LoseLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                    target: Some(TargetFilter::ParentTarget),
                },
                vec![],
                absent_source,
                P0,
            );
            decline.condition = Some(AbilityCondition::Not {
                condition: Box::new(positive.clone()),
            });
            decline.sub_link = SubAbilityLink::SequentialSibling;
            decline.sub_ability = Some(Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                absent_source,
                P0,
            )));
            let mut root = ResolvedAbility::new(
                Effect::Sacrifice {
                    target: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![
                            TypeFilter::Permanent,
                            TypeFilter::Non(Box::new(TypeFilter::Land)),
                        ],
                        controller: Some(ControllerRef::TargetOpponent),
                        properties: vec![FilterProp::NonToken],
                    }),
                    count: SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 }),
                    min_count: 0,
                },
                vec![TargetRef::Player(P1)],
                absent_source,
                P0,
            );
            root.optional = true;
            root.optional_player = Some(TargetFilter::Opponent);
            let mut events = Vec::new();
            effects::sacrifice::resolve(&mut state, &root, &mut events)
                .expect("stage the ordinary exact sacrifice picker");
            assert!(matches!(
                &state.waiting_for,
                WaitingFor::EffectZoneChoice { player: P1, count: 1, cards, .. }
                    if cards.len() == 2 && cards.contains(&first) && cards.contains(&second)
            ));
            state.priority_player = P0;
            state.players[departed.0 as usize].is_eliminated = true;
            if matches!(leg, Leg::PayableSameSet) {
                let WaitingFor::EffectZoneChoice { cards, .. } = &mut state.waiting_for else {
                    unreachable!();
                };
                cards.reverse();
            } else {
                state.battlefield.retain(|&id| {
                    id != second && (matches!(leg, Leg::PayableChanged) || id != first)
                });
                state.objects.remove(&second);
                if !matches!(leg, Leg::PayableChanged) {
                    state.objects.remove(&first);
                }
            }
            state
                .player_actions_this_way
                .extend([accepted, other_acceptance]);

            let mut captured = None;
            match leg {
                Leg::DeadChooser => state.players[P1.0 as usize].is_eliminated = true,
                Leg::DeadController => state.players[P0.0 as usize].is_eliminated = true,
                Leg::ScopedRider | Leg::EventRider => {
                    let Effect::LoseLife { target, .. } = &mut decline.effect else {
                        unreachable!();
                    };
                    *target = Some(match leg {
                        Leg::ScopedRider => TargetFilter::ScopedPlayer,
                        _ => TargetFilter::EventTarget,
                    });
                    if matches!(leg, Leg::ScopedRider) {
                        let event = GameEvent::DamageDealt {
                            damage_batch_id: Default::default(),
                            source_id: absent_source,
                            target: TargetRef::Player(PlayerId(3)),
                            amount: 1,
                            is_combat: true,
                            excess: 0,
                            source_incarnation: None,
                            target_incarnation: None,
                        };
                        captured = Some(ResolvingTriggerContext {
                            event: Some(event.clone()),
                            events: vec![event],
                            match_count: Some(1),
                            damage_total: None,
                            die_result: None,
                        });
                    }
                }
                Leg::NoDecline => decline.condition = Some(positive),
                Leg::ScopedHead => root.player_scope = Some(PlayerFilter::Opponent),
                Leg::BoundSeat
                | Leg::Unannounced
                | Leg::Controller
                | Leg::SelfRef
                | Leg::Referent
                | Leg::UpTo => {
                    let Effect::Sacrifice { target, count, .. } = &mut root.effect else {
                        unreachable!();
                    };
                    match leg {
                        Leg::BoundSeat | Leg::Unannounced | Leg::Controller => {
                            let TargetFilter::Typed(typed) = target else {
                                unreachable!();
                            };
                            typed.controller = Some(match leg {
                                Leg::BoundSeat => ControllerRef::ScopedPlayer,
                                Leg::Unannounced => ControllerRef::Opponent,
                                _ => ControllerRef::You,
                            });
                            if matches!(leg, Leg::BoundSeat) {
                                root.scoped_player = Some(P1);
                            }
                        }
                        Leg::SelfRef => *target = TargetFilter::SelfRef,
                        Leg::Referent => *target = TargetFilter::ParentTarget,
                        Leg::UpTo => {
                            *count = SacrificeSelection::Count(QuantityExpr::UpTo {
                                max: Box::new(QuantityExpr::Fixed { value: 1 }),
                            });
                            let WaitingFor::EffectZoneChoice { up_to, .. } = &mut state.waiting_for
                            else {
                                unreachable!();
                            };
                            *up_to = true;
                        }
                        _ => unreachable!("matched sacrifice-shape legs"),
                    }
                }
                Leg::Repeat => root.repeat_for = Some(QuantityExpr::Fixed { value: 2 }),
                Leg::Live
                | Leg::WrongTail
                | Leg::ExtraFrame
                | Leg::NonTrigger
                | Leg::PayableSameSet
                | Leg::PayableChanged => {}
            }

            let mut parked = decline.clone();
            if effects::should_propagate_parent_targets(&root, &decline) {
                parked.replace_target_occurrences(effects::inherited_parent_occurrences(
                    &root, &decline,
                ));
            }
            parked.set_optional_effect_performed_recursive(true);
            root.sub_ability = Some(Box::new(decline));
            let kind = if matches!(leg, Leg::NonTrigger) {
                StackEntryKind::ActivatedAbility {
                    source_id: absent_source,
                    ability: Box::new(root),
                }
            } else {
                state.resolving_trigger_firing = Some(TriggerFiring::Ordinary);
                StackEntryKind::TriggeredAbility {
                    source_id: absent_source,
                    ability: Box::new(root),
                    condition: None,
                    trigger_event: captured.as_ref().and_then(|context| context.event.clone()),
                    description: None,
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                }
            };
            state.resolving_stack_entry = Some(StackEntry {
                id: ObjectId(401),
                source_id: absent_source,
                controller: P0,
                kind,
            });
            if matches!(leg, Leg::WrongTail) {
                let Effect::LoseLife { amount, .. } = &mut parked.effect else {
                    unreachable!();
                };
                *amount = QuantityExpr::Fixed { value: 3 };
            }
            let mut pending = PendingContinuation::new(Box::new(parked), &state);
            pending.trigger_context = captured;
            if matches!(leg, Leg::ExtraFrame) {
                state.park_ability_continuation(pending.clone());
            }
            state.park_ability_continuation(pending);
            events.push(GameEvent::StackResolved {
                object_id: ObjectId(999),
                outcome: crate::types::events::StackResolutionOutcome::Resolved,
            });

            let mut expected_wait = state.waiting_for.clone();
            let expected_priority = if matches!(leg, Leg::PayableChanged) {
                let WaitingFor::EffectZoneChoice { cards, .. } = &mut expected_wait else {
                    unreachable!();
                };
                *cards = vec![first];
                P1
            } else {
                state.priority_player
            };
            let before_ledger = state.player_actions_this_way.clone();
            let before_carrier = state.pending_player_scope_sacrifice_choice.clone();
            let before_frames = state.resolution_stack.clone();
            let before_entry = state.resolving_stack_entry.clone();
            let before_firing = state.resolving_trigger_firing;
            let before_events = events.clone();
            let settlement = settle_player_scope_sacrifice_after_departure(
                &mut state,
                &mut events,
                DepartureTriggers::CollectedByDeparture,
            )
            .unwrap_or_else(|error| panic!("{leg:?}: {error}"));
            if matches!(leg, Leg::Live | Leg::DeadChooser) {
                assert_eq!(settlement, DepartureSettlement::Settled);
                assert_eq!(state.players[0].life, 20);
                match leg {
                    Leg::Live => assert_eq!(state.players[1].life, 18),
                    Leg::DeadChooser => {
                        assert_eq!(state.players[1].life, 20);
                        assert!(!events.iter().any(|event| matches!(
                            event,
                            GameEvent::LifeChanged { player_id: P1, .. }
                        )));
                    }
                    _ => unreachable!("settled sacrifice legs"),
                }
                assert!(state.players[0].hand.iter().copied().eq([drawn]));
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
                        .count(),
                    1
                );
                assert!(!state.player_actions_this_way.contains(&accepted));
                assert!(state.player_actions_this_way.contains(&other_acceptance));
                assert!(state.resolution_stack.is_empty());
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
            } else {
                assert_eq!(settlement, DepartureSettlement::NotSettled, "{leg:?}");
                assert_eq!(state.waiting_for, expected_wait, "{leg:?}: prompt");
                assert_eq!(
                    state.priority_player, expected_priority,
                    "{leg:?}: priority"
                );
                assert_eq!(
                    state.player_actions_this_way, before_ledger,
                    "{leg:?}: acceptance ledger"
                );
                assert_eq!(
                    state.pending_player_scope_sacrifice_choice, before_carrier,
                    "{leg:?}: carrier"
                );
                assert_eq!(
                    state.resolution_stack, before_frames,
                    "{leg:?}: continuation"
                );
                assert_eq!(
                    state.resolving_stack_entry, before_entry,
                    "{leg:?}: trigger"
                );
                assert_eq!(
                    state.resolving_trigger_firing, before_firing,
                    "{leg:?}: firing"
                );
                assert_eq!(events, before_events, "{leg:?}: events");
            }
        }
    }

    fn inherited_delivery_frame() -> (GameState, ObjectId, PendingContinuation) {
        use crate::types::counter::CounterType;

        inherited_delivery_frame_entering(
            EtbTapState::Tapped,
            vec![(CounterType::Stun, QuantityExpr::Fixed { value: 1 })],
        )
    }

    fn inherited_delivery_frame_entering(
        entry_tap: EtbTapState,
        entry_counters: Vec<(crate::types::counter::CounterType, QuantityExpr)>,
    ) -> (GameState, ObjectId, PendingContinuation) {
        use crate::types::ability::LibraryInstructionActor;

        let (mut state, found) = standard_delivery_state();
        let mut pending = state
            .take_active_ability_continuation()
            .unwrap()
            .unwrap()
            .pending;
        let delivery = &mut pending.chain;
        delivery.context.face_down_in_exile = Default::default();
        let Effect::ChangeZone {
            actor,
            destination,
            target,
            enter_tapped,
            enter_with_counters,
            ..
        } = &mut delivery.effect
        else {
            panic!("standard search parks a delivery");
        };
        *actor = LibraryInstructionActor::Player {
            player: TargetFilter::ParentTarget,
        };
        *destination = Zone::Battlefield;
        *target = TargetFilter::Any;
        *enter_tapped = entry_tap;
        *enter_with_counters = entry_counters;
        let competing = TargetRef::Player(PlayerId(1));
        delivery.set_unpinned_targets(vec![competing.clone()]);
        delivery.parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
        let mut shuffle = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::ParentTargetController,
            },
            vec![competing],
            delivery.source_id,
            P0,
        );
        shuffle.sub_link = SubAbilityLink::SequentialSibling;
        delivery.sub_ability = Some(Box::new(shuffle));
        (state, found, pending)
    }

    #[test]
    fn inherited_search_delivery_rebinds_active_frame_for_survivor_and_empty_result() {
        use crate::types::counter::CounterType;

        // The binder keys on the delivery's actor and shuffle, not on how the
        // card enters: Hellkite's tapped single stun counter, and a counted
        // list without the tapped rider that no printed card has on this delivery.
        let entries = [
            (
                EtbTapState::Tapped,
                vec![(CounterType::Stun, QuantityExpr::Fixed { value: 1 })],
            ),
            (
                EtbTapState::Unspecified,
                vec![
                    (CounterType::Stun, QuantityExpr::Fixed { value: 2 }),
                    (CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 }),
                ],
            ),
        ];
        for ((entry_tap, entry_counters), choose) in entries
            .into_iter()
            .flat_map(|entry| [false, true].map(|choose| (entry.clone(), choose)))
        {
            let (mut state, found, pending) =
                inherited_delivery_frame_entering(entry_tap, entry_counters.clone());
            state.park_ability_continuation(pending);
            assert!(state.active_ability_continuation().is_some());
            let chosen = if choose {
                std::slice::from_ref(&found)
            } else {
                &[]
            };
            let mut events = Vec::new();
            finalize_standard_search_selection(&mut state, P0, chosen, &mut events);
            assert_eq!(
                state.objects[&found].zone,
                if choose {
                    Zone::Battlefield
                } else {
                    Zone::Library
                }
            );
            if choose {
                let entered = &state.objects[&found];
                assert_eq!(entered.tapped, entry_tap.is_tapped());
                for (counter, quantity) in &entry_counters {
                    let QuantityExpr::Fixed { value } = quantity else {
                        unreachable!("fixture counters are fixed");
                    };
                    assert_eq!(
                        entered.counters(Reader::Outside).get(counter).copied(),
                        Some(*value as u32)
                    );
                }
            }
            let shuffles: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::PlayerPerformedAction {
                        player_id,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    } => Some(*player_id),
                    _ => None,
                })
                .collect();
            assert_eq!(shuffles, [P0]);
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert!(state.resolution_stack.is_empty());
        }
    }

    #[test]
    fn inherited_search_delivery_rebinds_resident_frame_for_survivor_and_empty_result() {
        use crate::types::ability::{DrawReplacementScope, QuantityModification};

        for choose in [false, true] {
            let (mut state, found, pending) = inherited_delivery_frame();
            let source = pending.chain.source_id;
            for modification in [
                QuantityModification::Times { factor: 2 },
                QuantityModification::Plus { value: 1 },
            ] {
                let mut replacement = ReplacementDefinition::new(ReplacementEvent::Draw)
                    .draw_scope(DrawReplacementScope::IndividualDraw);
                replacement.valid_player = Some(ReplacementPlayerScope::You);
                replacement.quantity_modification = Some(modification);
                replacement.consume_on_apply = true;
                state.objects[&source]
                    .replacement_definitions
                    .push(replacement);
            }
            let mut drains = PostReplacementDrainStack::default();
            assert!(drains.install(
                PostReplacementDrain::ready(PostReplacementContinuation::Resolved(Box::new(
                    ResolvedAbility::new(
                        Effect::Draw {
                            count: QuantityExpr::Fixed { value: 0 },
                            target: TargetFilter::Controller
                        },
                        vec![],
                        source,
                        P0,
                    )
                ))),
                ResidentDrainPolicy::KeepResident,
            ));
            let (_, dispatch) = drains.begin_dispatch().unwrap();
            assert!(drains.pause_dispatch(dispatch));
            let mut draws = DrawSequenceStack::default();
            draws.push(P0, 1);
            state
                .resolution_stack
                .install_adjacent_post_replacement_draw(
                    ResolutionFrame::PostReplacement(drains),
                    ResolutionFrame::MultiDraw(MultiDrawFrame {
                        draw_sequences: draws,
                        connive_reentry: None,
                    }),
                )
                .unwrap();
            state
                .insert_ability_continuation_outside_active_post_replacement_draw(pending)
                .unwrap();
            assert!(state.active_ability_continuation().is_none());
            assert!(state
                .resolution_stack
                .has_active_post_replacement_draw_pair());
            let chosen = if choose {
                std::slice::from_ref(&found)
            } else {
                &[]
            };
            finalize_standard_search_selection(&mut state, P0, chosen, &mut Vec::new());
            assert!(matches!(
                state.waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ));
            let delivery = &state
                .outer_ability_continuation_of_active_post_replacement_draw()
                .expect("draw replacement keeps the exact outer delivery resident")
                .pending
                .chain;
            let expected: Vec<_> = chosen
                .iter()
                .copied()
                .map(TargetRef::Object)
                .chain(std::iter::once(TargetRef::Player(P0)))
                .collect();
            assert_eq!(delivery.targets, expected);
            assert_eq!(
                delivery.sub_ability.as_ref().unwrap().targets,
                [TargetRef::Player(P0)]
            );
            assert_eq!(
                delivery.parent_target_missing_reason,
                (!choose).then_some(ParentTargetMissingReason::SearchLibrary)
            );
        }
    }

    /// CR 608.2c + CR 614.6: Both standard-finalize writers replace old
    /// absence with the delivered survivor set. These are typed authority
    /// invariants; the outer paired-draw shape has no claimed printed reach.
    #[test]
    fn missing_referent_finalize_overwrites_active_and_exact_outer_continuations() {
        for outer in [false, true] {
            for found_card in [false, true] {
                let (mut state, found) = standard_delivery_state();
                let frame = state.take_active_ability_continuation().unwrap().unwrap();
                let source = frame.pending.chain.source_id;
                let mut head = ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    P0,
                )
                .sub_ability(*frame.pending.chain);
                head.optional = true;
                head.parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
                let old = effects::publish_fresh_tracked_set(&mut state, vec![source]);
                let mut progress = ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Ref {
                            qty: QuantityRef::TrackedSetSize,
                        },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    P0,
                );
                progress.sub_ability = Some(Box::new(ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 3 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    P0,
                )));
                head.sub_ability.as_mut().unwrap().sub_ability = Some(Box::new(progress));
                let pending = PendingContinuation::new(Box::new(head), &state);
                if outer {
                    let filler = create_object(
                        &mut state,
                        CardId(90_200),
                        P0,
                        "Independent paired draw".into(),
                        Zone::Library,
                    );
                    state.players[0].library = vec![filler, found].into();
                    let mut drains = PostReplacementDrainStack::default();
                    assert!(drains.install(
                        PostReplacementDrain::ready(PostReplacementContinuation::Resolved(
                            Box::new(ResolvedAbility::new(
                                Effect::Draw {
                                    count: QuantityExpr::Fixed { value: 0 },
                                    target: TargetFilter::Controller
                                },
                                vec![],
                                source,
                                P0,
                            ))
                        )),
                        ResidentDrainPolicy::KeepResident
                    ));
                    let (_, dispatch) = drains.begin_dispatch().unwrap();
                    assert!(drains.pause_dispatch(dispatch));
                    let mut draws = DrawSequenceStack::default();
                    draws.push(P0, 1);
                    state
                        .resolution_stack
                        .install_adjacent_post_replacement_draw(
                            ResolutionFrame::PostReplacement(drains),
                            ResolutionFrame::MultiDraw(MultiDrawFrame {
                                draw_sequences: draws,
                                connive_reentry: None,
                            }),
                        )
                        .unwrap();
                    state
                        .insert_ability_continuation_outside_active_post_replacement_draw(pending)
                        .unwrap();
                    assert!(state.active_ability_continuation().is_none());
                    assert_eq!(
                        state
                            .outer_ability_continuation_of_active_post_replacement_draw()
                            .unwrap()
                            .pending
                            .chain
                            .parent_target_missing_reason,
                        Some(ParentTargetMissingReason::Dig)
                    );
                    assert!(state
                        .resolution_stack
                        .has_active_post_replacement_draw_pair());
                } else {
                    state.park_ability_continuation(pending);
                    assert!(state.active_ability_continuation().is_some());
                    assert!(state
                        .outer_ability_continuation_of_active_post_replacement_draw()
                        .is_none());
                }
                let mut events = Vec::new();
                finalize_standard_search_selection(
                    &mut state,
                    P0,
                    if found_card {
                        std::slice::from_ref(&found)
                    } else {
                        &[]
                    },
                    &mut events,
                );
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P0, .. }
                ));
                let optional = state
                    .active_optional_effect_frame()
                    .expect("independent head is offerable");
                assert_eq!(
                    optional.ability.parent_target_missing_reason,
                    (!found_card).then_some(ParentTargetMissingReason::SearchLibrary)
                );
                assert_eq!(
                    optional.ability.targets,
                    if found_card {
                        vec![TargetRef::Object(found)]
                    } else {
                        vec![]
                    }
                );
                let fresh = state.chain_tracked_set_id.unwrap();
                assert_ne!(fresh, old);
                assert_eq!(
                    state.tracked_object_sets[&fresh],
                    if found_card { vec![found] } else { vec![] }
                );
                assert_eq!(state.tracked_object_sets[&old], vec![source]);
                events.extend(
                    super::super::engine::apply_as_current(
                        &mut state,
                        GameAction::DecideOptionalEffect { accept: true },
                    )
                    .unwrap()
                    .events,
                );
                assert_eq!(state.objects[&source].zone, Zone::Battlefield);
                assert_eq!(
                    state.objects[&found].zone,
                    if found_card {
                        Zone::Exile
                    } else {
                        Zone::Library
                    }
                );
                assert_eq!(state.players[0].life, if found_card { 25 } else { 24 });
                assert!(events.iter().any(|e| matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::ChangeZone,
                        ..
                    }
                )));
                assert!(state.active_optional_effect_frame().is_none());
                assert!(state.active_ability_continuation().is_none());
                assert!(state.resolution_stack.is_empty());
                assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            }
        }
    }

    /// CR 614.6 + CR 701.23a + CR 608.2c: Actual SearchChoice and replacement
    /// responses feed only surviving cards into the real Inventor continuation.
    #[test]
    fn missing_referent_public_inventor_search_uses_replacement_survivors() {
        let oracle = "Vigilance\nWhen this creature enters, you may search your library for an artifact card, reveal it, then shuffle. Put that card into your hand if you control an Assassin. Otherwise, put that card on top of your library.";
        for redirect in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let inventor = scenario
                .add_creature_to_hand_from_oracle(P0, "Loyal Inventor", 2, 3, oracle)
                .with_mana_cost(ManaCost::zero())
                .id();
            scenario
                .add_creature(P0, "Assassin fixture", 1, 1)
                .with_subtypes(vec!["Assassin"]);
            let artifact = scenario
                .add_spell_to_library_top(P0, "Found artifact", false)
                .as_artifact()
                .id();
            let cover = scenario.add_land_to_library_top(P0, "Covering Forest").id();
            let mut runner = scenario.build();
            let replacement =
                install_search_found_redirect(runner.state_mut(), P0, 90_300, Zone::Exile);
            runner
                .state_mut()
                .objects
                .get_mut(&replacement)
                .unwrap()
                .replacement_definitions[0]
                .mode = ReplacementMode::Optional { decline: None };
            runner.cast(inventor).commit();
            for _ in 0..8 {
                if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                    break;
                }
                runner.act(GameAction::PassPriority).unwrap();
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
            let WaitingFor::SearchChoice {
                player: P0,
                ref cards,
                ..
            } = runner.state().waiting_for
            else {
                panic!("real search must prompt");
            };
            assert_eq!(cards, &vec![artifact]);
            let mut events = runner
                .act(GameAction::SelectCards {
                    cards: vec![artifact],
                })
                .unwrap()
                .events;
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ));
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement {
                        index: if redirect { 0 } else { 1 },
                    })
                    .unwrap()
                    .events,
            );
            assert_eq!(runner.state().objects[&inventor].zone, Zone::Battlefield);
            assert_eq!(runner.state().objects[&cover].zone, Zone::Library);
            assert_eq!(
                runner.state().objects[&artifact].zone,
                if redirect { Zone::Exile } else { Zone::Hand }
            );
            let revealed: Vec<_> = events
                .iter()
                .filter_map(|e| {
                    if let GameEvent::CardsRevealed { card_ids, .. } = e {
                        Some(card_ids.clone())
                    } else {
                        None
                    }
                })
                .flatten()
                .collect();
            assert_eq!(revealed, if redirect { vec![] } else { vec![artifact] });
            assert!(events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, to, .. } if *object_id == artifact && *to == if redirect { Zone::Exile } else { Zone::Hand })));
            assert!(events.iter().any(|e| matches!(
                e,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )));
            assert!(events.iter().any(|e| matches!(e, GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. } if *source_id == inventor)));
            let set = runner.state().chain_tracked_set_id.unwrap();
            assert_eq!(
                runner.state().tracked_object_sets[&set],
                if redirect { vec![] } else { vec![artifact] }
            );
            assert!(runner.state().pending_search_found_batch.is_none());
            assert!(runner.state().active_library_searches.is_empty());
            assert!(runner.state().active_search_decision_controls.is_empty());
            assert!(runner.state().resolution_stack.is_empty());
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
    }

    #[test]
    fn dig_binding_preserves_declared_roles_and_forwards_context_results() {
        let mut state = GameState::new_two_player(42);
        let declared = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Declared".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&declared)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let selected = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Selected".into(),
            Zone::Library,
        );
        let creature = TargetFilter::Typed(TypedFilter::creature());
        let parent = TargetFilter::ParentTargetSlot { index: 0 };
        let tracked = TargetFilter::TrackedSet {
            id: TrackedSetId(0),
        };
        let mut cases = vec![
            (
                Effect::Fight {
                    subject: parent.clone(),
                    target: tracked.clone(),
                },
                false,
                None,
            ),
            (
                Effect::Fight {
                    subject: creature.clone(),
                    target: tracked.clone(),
                },
                true,
                None,
            ),
            (
                Effect::MoveCounters {
                    source: creature.clone(),
                    target: parent.clone(),
                    counter_type: None,
                    count: None,
                    mode: CounterTransferMode::Move,
                    selection: CounterMoveSelection::ResolutionDistributionAnyNumber,
                },
                true,
                None,
            ),
            (
                Effect::MoveCounters {
                    source: parent.clone(),
                    target: tracked,
                    counter_type: None,
                    count: None,
                    mode: CounterTransferMode::Move,
                    selection: CounterMoveSelection::ResolutionDistributionAnyNumber,
                },
                false,
                None,
            ),
            (
                Effect::EachDealsDamageEqualToPower {
                    sources: creature.clone(),
                    recipient: creature.clone(),
                    extra_source: None,
                },
                true,
                Some(MultiTargetSpec::fixed(0, 0)),
            ),
            (
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: creature.clone(),
                },
                true,
                None,
            ),
            (
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: parent.clone(),
                },
                false,
                None,
            ),
            (
                Effect::Attach {
                    attachment: creature.clone(),
                    target: parent.clone(),
                    selection: AttachSelection::Targeted,
                },
                true,
                None,
            ),
            (
                Effect::Attach {
                    attachment: creature.clone(),
                    target: parent,
                    selection: AttachSelection::AtResolution {
                        count: AttachCardinality::One,
                    },
                },
                false,
                None,
            ),
        ];
        cases.extend([
            (
                Effect::ExchangeControl {
                    target_a: TargetFilter::ParentTarget,
                    target_b: TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                },
                false,
                None,
            ),
            (
                Effect::ExchangeControl {
                    target_a: creature.clone(),
                    target_b: TargetFilter::ParentTarget,
                },
                true,
                None,
            ),
            (
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: Some(ManaTargetRole::Both {
                        recipient: TargetFilter::ScopedPlayer,
                        count_source: TargetFilter::Controller,
                    }),
                },
                false,
                None,
            ),
            (
                Effect::Mana {
                    produced: ManaProduction::Colorless {
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: Some(ManaTargetRole::Both {
                        recipient: TargetFilter::ScopedPlayer,
                        count_source: TargetFilter::Player,
                    }),
                },
                true,
                None,
            ),
            (
                Effect::BecomeCopy {
                    target: TargetFilter::ParentTarget,
                    recipient: CopyRecipient::Source,
                    duration: None,
                    mana_value_limit: None,
                    additional_modifications: vec![],
                },
                false,
                None,
            ),
            (
                Effect::BecomeCopy {
                    target: TargetFilter::ParentTarget,
                    recipient: CopyRecipient::Target(creature.clone()),
                    duration: None,
                    mana_value_limit: None,
                    additional_modifications: vec![],
                },
                true,
                None,
            ),
            (
                Effect::PreventDamage {
                    amount: PreventionAmount::All,
                    amount_dynamic: None,
                    target: TargetFilter::Any,
                    recipient_scope: crate::types::ability::EffectScope::Single,
                    scope: PreventionScope::AllDamage,
                    damage_source_filter: Some(TargetFilter::And {
                        filters: vec![
                            TargetFilter::ParentTargetSlot { index: 0 },
                            creature.clone(),
                        ],
                    }),
                    prevention_duration: None,
                    lifetime: crate::types::ability::RedirectionLifetime::Continuous,
                },
                true,
                None,
            ),
            (
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Typed(
                        TypedFilter::creature()
                            .controller(ControllerRef::ChosenPlayer { index: 0 }),
                    ),
                },
                false,
                None,
            ),
        ]);
        for (effect, owns, multi) in cases.drain(..) {
            let mut chain = ResolvedAbility::new(
                effect,
                vec![TargetRef::Object(declared)],
                declared,
                PlayerId(0),
            );
            chain.optional_targeting = true;
            chain.multi_target = multi;
            chain.capture_target_incarnations_recursive(&state);
            let slots = super::super::ability_utils::build_target_slots(&state, &chain).unwrap();
            assert_eq!(
                !slots.is_empty(),
                owns,
                "real announcement role reach guard"
            );
            let before = chain.clone();
            bind_dig_continuation_targets(&mut chain, &[selected]);
            assert_eq!(
                chain.targets,
                if owns {
                    before.targets.clone()
                } else {
                    vec![TargetRef::Object(selected)]
                }
            );
            // Each rebound occurrence carries the pin of the first prior
            // occurrence of its object (no pin invented).
            let expected_pins: Vec<_> = chain
                .targets
                .iter()
                .map(|target| {
                    before
                        .target_occurrences()
                        .into_iter()
                        .find(|(prior, _)| prior == target)
                        .and_then(|(_, pin)| pin)
                })
                .collect();
            assert_eq!(chain.aligned_target_pins(), expected_pins);
            assert_eq!(chain.target_incarnations, before.target_incarnations);
            assert_eq!(chain.source_id, before.source_id);
            assert_eq!(chain.controller, before.controller);
            bind_dig_continuation_targets(&mut chain, &[]);
            assert_eq!(chain.targets, if owns { before.targets } else { vec![] });
        }
    }

    #[test]
    fn dig_binding_keeps_multi_role_object_order_and_incarnation_pins() {
        let mut state = GameState::new_two_player(42);
        let objects: Vec<_> = (1..=4)
            .map(|card| {
                let object = create_object(
                    &mut state,
                    CardId(card),
                    PlayerId(0),
                    "Creature role".into(),
                    Zone::Battlefield,
                );
                state
                    .objects
                    .get_mut(&object)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Creature);
                object
            })
            .collect();
        let creature = TargetFilter::Typed(TypedFilter::creature());
        let mut each = ResolvedAbility::new(
            Effect::EachDealsDamageEqualToPower {
                sources: creature.clone(),
                recipient: creature.clone(),
                extra_source: Some(creature.clone()),
            },
            objects.iter().copied().map(TargetRef::Object).collect(),
            objects[0],
            PlayerId(0),
        );
        each.multi_target = Some(MultiTargetSpec::fixed(0, 2));
        assert_eq!(
            super::super::ability_utils::build_target_slots(&state, &each)
                .unwrap()
                .len(),
            4
        );
        for selection in [
            CounterMoveSelection::StackTarget,
            CounterMoveSelection::StackTargetAnyNumber,
        ] {
            let move_counters = ResolvedAbility::new(
                Effect::MoveCounters {
                    source: creature.clone(),
                    target: creature.clone(),
                    counter_type: None,
                    count: None,
                    mode: CounterTransferMode::Move,
                    selection,
                },
                objects[..2]
                    .iter()
                    .copied()
                    .map(TargetRef::Object)
                    .collect(),
                objects[0],
                PlayerId(0),
            );
            for mut chain in [each.clone(), move_counters] {
                chain.capture_target_incarnations_recursive(&state);
                let before = chain.clone();
                assert!(!chain.target_pins.is_empty());
                bind_dig_continuation_targets(&mut chain, &[objects[3]]);
                assert_eq!(chain, before);
                bind_dig_continuation_targets(&mut chain, &[]);
                assert_eq!(chain, before);
            }
        }
    }

    #[test]
    fn dig_binding_keeps_empty_optional_declarations_independent_of_legal_pool() {
        let mut state = GameState::new_two_player(42);
        let object = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Legal creature".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&object)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let creature = TargetFilter::Typed(TypedFilter::creature());
        for effect in [
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: creature.clone(),
            },
            Effect::Attach {
                attachment: creature.clone(),
                target: TargetFilter::ParentTarget,
                selection: AttachSelection::Targeted,
            },
            Effect::EachDealsDamageEqualToPower {
                sources: creature.clone(),
                recipient: creature.clone(),
                extra_source: None,
            },
        ] {
            let mut chain = ResolvedAbility::new(effect, vec![], object, PlayerId(0));
            chain.optional_targeting = true;
            assert!(
                !super::super::ability_utils::build_target_slots(&state, &chain)
                    .unwrap()
                    .is_empty()
            );
            bind_dig_continuation_targets(&mut chain, &[object]);
            assert!(
                chain.targets.is_empty(),
                "zero declared selections remain zero"
            );
            let mut empty_pool = state.clone();
            empty_pool
                .objects
                .get_mut(&object)
                .unwrap()
                .card_types
                .core_types
                .clear();
            let rebuilt = super::super::ability_utils::build_target_slots(&empty_pool, &chain);
            if matches!(chain.effect, Effect::EachDealsDamageEqualToPower { .. }) {
                assert!(
                    rebuilt.is_err(),
                    "the mandatory recipient has no legal option"
                );
            } else {
                assert!(rebuilt
                    .unwrap()
                    .iter()
                    .all(|slot| slot.legal_targets.is_empty()));
            }
            bind_dig_continuation_targets(&mut chain, &[object]);
            assert!(
                chain.targets.is_empty(),
                "ownership is not a fresh legality query"
            );
            assert!(!node_has_stack_target_declaration(&ResolvedAbility {
                target_choice_timing: TargetChoiceTiming::Resolution,
                ..chain.clone()
            }));
            chain.target_choice_timing = TargetChoiceTiming::Resolution;
            bind_dig_continuation_targets(&mut chain, &[object]);
            assert_eq!(
                chain.targets,
                vec![TargetRef::Object(object)],
                "resolution-owned sibling binds the current result"
            );
        }
    }

    #[test]
    fn dig_binding_is_node_local_and_paid_instead_head_is_not_an_extra_declaration() {
        let state = GameState::new_two_player(42);
        let mut child = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Player,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(3),
            PlayerId(1),
        );
        child.sub_link = SubAbilityLink::SequentialSibling;
        assert_eq!(
            super::super::ability_utils::build_target_slots(&state, &child)
                .unwrap()
                .len(),
            1
        );
        let mut head = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![TargetRef::Object(ObjectId(9))],
            ObjectId(2),
            PlayerId(0),
        )
        .sub_ability(child.clone());
        for result in [vec![ObjectId(10)], vec![]] {
            bind_dig_continuation_targets(&mut head, &result);
            assert_eq!(
                head.targets,
                result
                    .iter()
                    .copied()
                    .map(TargetRef::Object)
                    .collect::<Vec<_>>()
            );
            assert_eq!(head.sub_ability.as_deref(), Some(&child));
        }
        let result_child = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::ParentTarget,
            },
            vec![],
            ObjectId(3),
            PlayerId(1),
        );
        let mut owning_head = child.clone().sub_ability(result_child);
        let declared_chain = owning_head.clone();
        for result in [vec![ObjectId(10)], vec![]] {
            bind_dig_continuation_targets(&mut owning_head, &result);
            assert_eq!(owning_head, declared_chain);
        }
        let mut delegated = child.clone();
        delegated.condition = Some(AbilityCondition::AdditionalCostPaidInstead);
        head = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Player,
            },
            delegated.targets.clone(),
            ObjectId(2),
            PlayerId(0),
        )
        .sub_ability(delegated.clone());
        head.context.additional_cost_paid = true;
        assert_eq!(
            super::super::ability_utils::build_target_slots(&state, &head)
                .unwrap()
                .len(),
            1
        );
        bind_dig_continuation_targets(&mut head, &[ObjectId(10)]);
        assert_eq!(head.targets, vec![TargetRef::Object(ObjectId(10))]);
        assert_eq!(head.sub_ability.as_deref(), Some(&delegated));
        head.context.additional_cost_paid = false;
        let declared = head.targets.clone();
        bind_dig_continuation_targets(&mut head, &[]);
        assert_eq!(
            head.targets, declared,
            "unpaid own-role sibling remains protected"
        );
    }

    /// CR 701.23a + CR 701.24a: A search whose continuation begins with a
    /// parent-target shuffle must retain the player target after replacing the
    /// found-card object targets. A normal found-card delivery is a ChangeZone
    /// head, so this deliberately does not retain players for arbitrary heads.
    #[test]
    fn search_selection_targets_preserves_player_for_leading_parent_target_shuffle() {
        let chain = ResolvedAbility::new(
            Effect::Shuffle {
                target: TargetFilter::ParentTarget,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(90_100),
            PlayerId(0),
        );

        assert_eq!(
            search_selection_targets(&chain, PlayerId(0), &[ObjectId(90_101)]),
            vec![
                TargetRef::Object(ObjectId(90_101)),
                TargetRef::Player(PlayerId(1)),
            ]
        );
    }

    fn resolution_choice_source(
        state: &GameState,
        object_id: ObjectId,
    ) -> crate::types::game_state::NamedChoiceSource {
        let context = crate::game::triggers::trigger_source_context_for_latch(
            state,
            state.objects.get(&object_id).unwrap(),
        );
        crate::types::game_state::NamedChoiceSource::from_trigger_source(
            context,
            crate::types::game_state::NamedChoiceSourceBinding::ResolutionContext,
        )
    }

    fn policy_bridge_exiled_instant(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        mana_value: u32,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Exile);
        let object = state.objects.get_mut(&id).expect("created card exists");
        object.card_types.core_types.push(CoreType::Instant);
        object.mana_cost = crate::types::mana::ManaCost::generic(mana_value);
        id
    }

    /// The full free-window path must carry one already-normalized, non-neutral
    /// policy all the way through its temporary indexed permission and back to
    /// the re-offer.  The controls make every field observable: source chooses
    /// a linked exile batch, controller chooses whose instant survives, the
    /// normalized filter narrows that batch, and the fixed constraint removes
    /// the expensive member.  A pre-existing compatible permission has a
    /// different cleanup; only the newly appended indexed permission may reopen
    /// this window.
    #[test]
    fn free_cast_window_reoffer_preserves_exact_policy_and_elected_permission() {
        let mut state = GameState::new_two_player(44);
        let source = create_object(
            &mut state,
            CardId(90_100),
            PlayerId(0),
            "Exact policy source".to_string(),
            Zone::Battlefield,
        );
        let sibling_source = create_object(
            &mut state,
            CardId(90_101),
            PlayerId(0),
            "Sibling policy source".to_string(),
            Zone::Battlefield,
        );
        let chosen = policy_bridge_exiled_instant(&mut state, PlayerId(0), "Chosen", 0);
        let retained = policy_bridge_exiled_instant(&mut state, PlayerId(0), "Retained", 0);
        let wrong_source = policy_bridge_exiled_instant(&mut state, PlayerId(0), "Wrong source", 0);
        let wrong_controller =
            policy_bridge_exiled_instant(&mut state, PlayerId(1), "Wrong controller", 0);
        let over_constraint =
            policy_bridge_exiled_instant(&mut state, PlayerId(0), "Over constraint", 2);

        // `ExiledBySource` deliberately reads the persistent link ledger, not
        // the turn-local reporting cache.  Build both source batches through
        // the production ledger helper so this fixture exercises that lookup.
        for card in [chosen, retained, wrong_controller, over_constraint] {
            crate::game::exile_links::push_tracked_by_source(&mut state, card, source);
        }
        crate::game::exile_links::push_tracked_by_source(&mut state, wrong_source, sibling_source);

        let raw_filter = TargetFilter::And {
            filters: vec![
                TargetFilter::And {
                    filters: vec![
                        TargetFilter::ExiledBySource,
                        TargetFilter::Typed(
                            TypedFilter::new(TypeFilter::Instant).controller(ControllerRef::You),
                        ),
                    ],
                },
                TargetFilter::Any,
            ],
        };
        let constraint = Some(CastPermissionConstraint::ManaValue {
            comparator: Comparator::LE,
            value: QuantityExpr::Fixed { value: 0 },
        });
        let policy = ResolutionCastFacePolicy::new(
            raw_filter.clone(),
            source,
            PlayerId(0),
            constraint.clone(),
        );
        assert_eq!(policy.filter, raw_filter.clone().normalized());
        assert_ne!(
            policy.filter, raw_filter,
            "fixture must exercise normalization"
        );

        let sibling_policy =
            ResolutionCastFacePolicy::new(TargetFilter::Any, sibling_source, PlayerId(0), None);
        state
            .objects
            .get_mut(&chosen)
            .unwrap()
            .casting_permissions
            .push(CastingPermission::ExileWithAltCost {
                source_id: None,
                cost_provenance: crate::types::ability::ExileGrantCostProvenance::Alternative,
                cost: crate::types::mana::ManaCost::zero(),
                cast_transformed: false,
                constraint: None,
                granted_to: Some(PlayerId(0)),
                resolution_cleanup: Some(crate::types::ability::ResolutionCastCleanup {
                    source_id: sibling_source,
                    offer_id: None,
                    face_policy: sibling_policy,
                    exiled_misses: Vec::new(),
                    reject_action: crate::types::ability::ResolutionMvRejectAction::RemainExiled,
                    success_action:
                        crate::types::ability::ResolutionCastSuccessAction::BottomMisses,
                    delayed_trigger_receipts: Vec::new(),
                    indicated_action: None,
                }),
                duration: None,
                graveyard_replacement: None,
                enters_with_counter: None,
                enters_with_modifications: Default::default(),
                mana_spend_permission: None,
                cast_cost_modifier: None,
                single_use_group: None,
                alt_ability_cost: None,
            });

        let window = WaitingFor::CastOffer {
            player: PlayerId(0),
            kind: CastOfferKind::FreeCastWindow {
                candidates: vec![chosen, retained],
                remaining_casts: None,
                remaining_mv_budget: None,
                face_policy: policy.clone(),
                zones: vec![Zone::Exile],
                graveyard_replacement: None,
                enters_with_modifications: Default::default(),
                member_pool: Vec::new(),
            },
        };
        let outcome = handle_resolution_choice(
            &mut state,
            window,
            GameAction::FreeCastWindowChoice {
                selection: Some(chosen),
            },
            &mut Vec::new(),
        )
        .expect("the exact free-cast window must accept its chosen card");
        let ResolutionChoiceOutcome::WaitingFor(waiting_for) = outcome else {
            panic!("the free-cast choice must return a waiting state");
        };

        let WaitingFor::CastOffer {
            player: PlayerId(0),
            kind:
                CastOfferKind::FreeCastWindow {
                    candidates,
                    face_policy: reoffered_policy,
                    remaining_casts: None,
                    remaining_mv_budget: None,
                    ..
                },
        } = waiting_for
        else {
            panic!(
                "expected the elected permission to reopen the free-cast window, got {waiting_for:?}"
            );
        };

        assert_eq!(
            reoffered_policy, policy,
            "all policy fields must survive FreeCastWindow -> request -> selected permission -> re-offer"
        );
        assert_eq!(candidates, vec![retained]);
        assert!(
            !candidates.contains(&wrong_source),
            "the re-offer must retain the original source-relative exile link"
        );
        assert!(
            !candidates.contains(&wrong_controller),
            "the re-offer must retain the original controller context"
        );
        assert!(
            !candidates.contains(&over_constraint),
            "the re-offer must retain the original fixed constraint"
        );
    }

    /// A free-window candidate: an exiled creature with a zero cost and a body.
    fn window_rider_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        card_id: u64,
    ) -> ObjectId {
        let id = create_object(state, CardId(card_id), owner, name.to_string(), Zone::Exile);
        let object = state.objects.get_mut(&id).expect("created card exists");
        object.card_types.core_types.push(CoreType::Creature);
        object.base_card_types = object.card_types.clone();
        object.mana_cost = crate::types::mana::ManaCost::zero();
        object.set_power(Some(2));
        object.set_toughness(Some(2));
        object.set_copiable_base_power(object.power(Reader::Outside));
        object.set_copiable_base_toughness(object.toughness(Reader::Outside));
        id
    }

    fn window_with_rider(
        source: ObjectId,
        candidates: Vec<ObjectId>,
        rider: Vec<crate::types::ability::ContinuousModification>,
        cast_filter: Option<TargetFilter>,
    ) -> WaitingFor {
        WaitingFor::CastOffer {
            player: PlayerId(0),
            kind: CastOfferKind::FreeCastWindow {
                candidates: candidates.clone(),
                remaining_casts: Some(2),
                remaining_mv_budget: None,
                face_policy: ResolutionCastFacePolicy::new(
                    TargetFilter::Any,
                    source,
                    PlayerId(0),
                    None,
                ),
                zones: vec![Zone::Exile],
                graveyard_replacement: None,
                enters_with_modifications: crate::types::ability::PendingEntersModifications {
                    modifications: rider,
                    cast_filter,
                    duration: None,
                },
                member_pool: candidates,
            },
        }
    }

    /// CR 608.2c + CR 611.2a (row 6.6): EVERY cast of a multi-cast free-cast
    /// window receives the gains-modifications rider — the per-cast request
    /// carries it into the elected permission, and the success action carries
    /// it into the re-offer. Reverting the request leg loses cast #1's rider;
    /// reverting the re-offer carrier loses cast #2's.
    #[test]
    fn each_window_cast_carries_the_gains_rider() {
        use crate::types::ability::ContinuousModification;
        use crate::types::keywords::{Keyword, KeywordKind};

        let rider = vec![ContinuousModification::AddKeyword {
            keyword: Keyword::Haste,
        }];
        let mut state = GameState::new_two_player(44);
        let source = create_object(
            &mut state,
            CardId(90_200),
            PlayerId(0),
            "Rider window source".to_string(),
            Zone::Battlefield,
        );
        let first = window_rider_creature(&mut state, PlayerId(0), "First", 90_201);
        let second = window_rider_creature(&mut state, PlayerId(0), "Second", 90_202);
        let mut events = Vec::new();

        let outcome = handle_resolution_choice(
            &mut state,
            window_with_rider(source, vec![first, second], rider.clone(), None),
            GameAction::FreeCastWindowChoice {
                selection: Some(first),
            },
            &mut events,
        )
        .expect("the first window cast must be accepted");
        let ResolutionChoiceOutcome::WaitingFor(reoffered) = outcome else {
            panic!("the first window cast must return the re-offer");
        };
        assert_eq!(
            state.objects[&first].zone,
            Zone::Stack,
            "reach guard: the first cast reached the stack"
        );
        let applied: Vec<_> = state
            .transient_continuous_effects
            .iter()
            .filter(|effect| {
                effect.affected == TargetFilter::SpecificObject { id: first }
                    && effect.modifications == rider
            })
            .collect();
        assert_eq!(
            applied.len(),
            1,
            "cast #1 must receive the rider exactly once through its request"
        );
        let WaitingFor::CastOffer {
            kind:
                CastOfferKind::FreeCastWindow {
                    candidates,
                    enters_with_modifications,
                    ..
                },
            ..
        } = &reoffered
        else {
            panic!("expected the re-offered FreeCastWindow, got {reoffered:?}");
        };
        assert_eq!(
            candidates,
            &vec![second],
            "reach guard: the window re-offered the remaining cast"
        );
        assert_eq!(
            enters_with_modifications.modifications, rider,
            "the success re-offer must carry the gains rider to the remaining cast"
        );

        // Cast #2 goes through the re-offered window: its request leg reads the
        // re-offered carrier, so both threading sites are exercised.
        let outcome = handle_resolution_choice(
            &mut state,
            reoffered.clone(),
            GameAction::FreeCastWindowChoice {
                selection: Some(second),
            },
            &mut events,
        )
        .expect("the second window cast must be accepted");
        let ResolutionChoiceOutcome::WaitingFor(final_waiting) = outcome else {
            panic!("the second window cast must settle the window");
        };
        assert_eq!(
            state.objects[&second].zone,
            Zone::Stack,
            "reach guard: the second cast reached the stack"
        );
        assert!(
            !matches!(
                final_waiting,
                WaitingFor::CastOffer {
                    kind: CastOfferKind::FreeCastWindow { .. },
                    ..
                }
            ),
            "the second cast exhausts the window; got {final_waiting:?}"
        );
        let applied: Vec<_> = state
            .transient_continuous_effects
            .iter()
            .filter(|effect| {
                effect.affected == TargetFilter::SpecificObject { id: second }
                    && effect.modifications == rider
            })
            .collect();
        assert_eq!(
            applied.len(),
            1,
            "cast #2 must receive the re-offered rider exactly once"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider must never resolve standalone; events: {events:?}"
        );

        // Reach guard for the layer-level claim: both cast creatures have
        // effective haste after the layers flush.
        crate::game::layers::evaluate_layers(&mut state);
        for id in [first, second] {
            assert!(
                crate::game::keywords::object_has_effective_keyword_kind(
                    &state,
                    id,
                    KeywordKind::Haste,
                ),
                "cast creature {id:?} must have effective haste"
            );
        }

        // Paired negative — an empty-rider window applies nothing.
        let mut state = GameState::new_two_player(44);
        let source = create_object(
            &mut state,
            CardId(90_203),
            PlayerId(0),
            "Plain window source".to_string(),
            Zone::Battlefield,
        );
        let solo = window_rider_creature(&mut state, PlayerId(0), "Solo", 90_204);
        let mut events = Vec::new();
        handle_resolution_choice(
            &mut state,
            window_with_rider(source, vec![solo], Vec::new(), None),
            GameAction::FreeCastWindowChoice {
                selection: Some(solo),
            },
            &mut events,
        )
        .expect("the empty-rider window cast must be accepted");
        assert_eq!(
            state.objects[&solo].zone,
            Zone::Stack,
            "reach guard: the empty-rider cast happened"
        );
        assert!(
            state.transient_continuous_effects.iter().all(|effect| {
                !(effect.affected == TargetFilter::SpecificObject { id: solo }
                    && effect.modifications == rider)
            }),
            "an empty-rider window must apply no rider"
        );
    }

    /// CR 608.2c + CR 601.2a (review): the window rider's typed `cast_filter` is
    /// enforced per cast and survives the re-offer. A matching creature cast
    /// receives exactly one rider effect; a noncreature cast reaches the stack
    /// with no rider effect; the re-offered window keeps the filter.
    #[test]
    fn window_rider_quality_filter_gates_each_cast_and_survives_reoffer() {
        use crate::types::ability::{ContinuousModification, TypeFilter, TypedFilter};
        use crate::types::keywords::Keyword;

        let rider = vec![ContinuousModification::AddKeyword {
            keyword: Keyword::Haste,
        }];
        let creature_filter =
            TargetFilter::Typed(TypedFilter::default().with_type(TypeFilter::Creature));
        let mut state = GameState::new_two_player(44);
        let source = create_object(
            &mut state,
            CardId(90_220),
            PlayerId(0),
            "Filtered window source".to_string(),
            Zone::Battlefield,
        );
        let creature = window_rider_creature(&mut state, PlayerId(0), "Filtered Creature", 90_221);
        let instant = policy_bridge_exiled_instant(&mut state, PlayerId(0), "Filtered Instant", 0);
        let mut events = Vec::new();

        // Cast #1 — the matching creature receives exactly one rider effect.
        let outcome = handle_resolution_choice(
            &mut state,
            window_with_rider(
                source,
                vec![creature, instant],
                rider.clone(),
                Some(creature_filter.clone()),
            ),
            GameAction::FreeCastWindowChoice {
                selection: Some(creature),
            },
            &mut events,
        )
        .expect("the filtered window's creature cast must be accepted");
        let ResolutionChoiceOutcome::WaitingFor(reoffered) = outcome else {
            panic!("the first window cast must return the re-offer");
        };
        assert_eq!(
            state.objects[&creature].zone,
            Zone::Stack,
            "reach guard: the filtered creature cast reached the stack"
        );
        let applied: Vec<_> = state
            .transient_continuous_effects
            .iter()
            .filter(|effect| {
                effect.affected == TargetFilter::SpecificObject { id: creature }
                    && effect.modifications == rider
            })
            .collect();
        assert_eq!(
            applied.len(),
            1,
            "the matching creature cast must receive the rider exactly once"
        );

        // The re-offer retains the filter.
        let WaitingFor::CastOffer {
            kind:
                CastOfferKind::FreeCastWindow {
                    enters_with_modifications,
                    ..
                },
            ..
        } = &reoffered
        else {
            panic!("expected the re-offered FreeCastWindow, got {reoffered:?}");
        };
        assert_eq!(
            enters_with_modifications.cast_filter,
            Some(creature_filter),
            "the re-offered window must retain the cast-quality filter"
        );

        // Cast #2 — the noncreature reaches the stack with no rider effect.
        handle_resolution_choice(
            &mut state,
            reoffered.clone(),
            GameAction::FreeCastWindowChoice {
                selection: Some(instant),
            },
            &mut events,
        )
        .expect("the noncreature window cast must be accepted");
        assert_eq!(
            state.objects[&instant].zone,
            Zone::Stack,
            "reach guard: the noncreature cast reached the stack"
        );
        assert!(
            state.transient_continuous_effects.iter().all(|effect| {
                !(effect.affected == TargetFilter::SpecificObject { id: instant }
                    && effect.modifications == rider)
            }),
            "a noncreature cast under the creature filter must receive no rider effect"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider must never resolve standalone; events: {events:?}"
        );
    }

    /// CR 608.2c + CR 611.2a (row 6.6 rejected arm): a window election rejected
    /// at finalization re-offers through `abort_resolution_cast`, whose rebuilt
    /// window must still carry the gains rider. Reverting the abort arm's
    /// carrier loses it.
    #[test]
    fn rejected_window_cast_reoffers_with_the_rider() {
        use crate::types::ability::ContinuousModification;
        use crate::types::keywords::Keyword;

        let rider = vec![ContinuousModification::AddKeyword {
            keyword: Keyword::Haste,
        }];
        let mut state = GameState::new_two_player(44);
        let source = create_object(
            &mut state,
            CardId(90_210),
            PlayerId(0),
            "Reject window source".to_string(),
            Zone::Battlefield,
        );
        let chosen = window_rider_creature(&mut state, PlayerId(0), "Chosen", 90_211);
        let retained = window_rider_creature(&mut state, PlayerId(0), "Retained", 90_212);
        // Make the chosen card inadmissible at finalization so the election is
        // rejected and the abort path re-offers.
        state
            .objects
            .get_mut(&chosen)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let mut events = Vec::new();
        let outcome = handle_resolution_choice(
            &mut state,
            window_with_rider(source, vec![chosen, retained], rider.clone(), None),
            GameAction::FreeCastWindowChoice {
                selection: Some(chosen),
            },
            &mut events,
        )
        .expect("the rejected election must settle through the abort path");
        let ResolutionChoiceOutcome::WaitingFor(reoffered) = outcome else {
            panic!("the rejected election must re-offer");
        };
        let WaitingFor::CastOffer {
            kind:
                CastOfferKind::FreeCastWindow {
                    candidates,
                    enters_with_modifications,
                    ..
                },
            ..
        } = &reoffered
        else {
            panic!("expected the re-offered FreeCastWindow, got {reoffered:?}");
        };
        assert_eq!(
            candidates,
            &vec![retained],
            "reach guard: the rejected card is dropped and the window re-offers"
        );
        assert_eq!(
            enters_with_modifications.modifications, rider,
            "the rejected-cast re-offer must still carry the gains rider"
        );
        assert!(
            state.transient_continuous_effects.iter().all(|effect| {
                !(effect.affected == TargetFilter::SpecificObject { id: chosen }
                    && effect.modifications == rider)
            }),
            "a rejected election must apply no rider"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::AddPendingEntersModifications,
                    ..
                }
            )),
            "the rider must never resolve standalone; events: {events:?}"
        );
    }

    fn search_found_redirect(destination: Zone) -> ReplacementDefinition {
        let execute = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination,
                target: TargetFilter::ParentTarget,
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
        );
        let mut replacement =
            ReplacementDefinition::new(ReplacementEvent::SearchFound).execute(execute);
        replacement.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
        replacement
    }

    fn search_found_redirect_with_grant(
        mana_spend_permission: Option<ManaSpendPermission>,
    ) -> ReplacementDefinition {
        let mut replacement = search_found_redirect(Zone::Exile);
        let execute = replacement
            .execute
            .as_mut()
            .expect("redirect has execution");
        execute.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GrantCastingPermission {
                permission: CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: crate::types::ability::PlayFromExileProvenance::Impulse,
                    mode: crate::types::ability::CardPlayMode::Play,
                    duration: Duration::Permanent,
                    granted_to: PlayerId(0),
                    frequency: crate::types::statics::CastFrequency::Unlimited,
                    source_id: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    invalidation: None,
                    play_window: None,
                },
                target: TargetFilter::ParentTarget,
                grantee: PermissionGrantee::AbilityController,
            },
        )));
        replacement
    }

    fn install_search_found_redirect(
        state: &mut GameState,
        controller: PlayerId,
        card_id: u64,
        destination: Zone,
    ) -> ObjectId {
        let source = create_object(
            state,
            CardId(card_id),
            controller,
            format!("Found-card redirect {card_id}"),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .expect("replacement source exists")
            .replacement_definitions
            .push(search_found_redirect(destination));
        source
    }

    fn install_moved_exile_redirect(
        state: &mut GameState,
        destination: Zone,
        optional: bool,
    ) -> ObjectId {
        let source = create_object(
            state,
            CardId(90_090),
            PlayerId(0),
            "Exile move redirect".to_string(),
            Zone::Battlefield,
        );
        let mut replacement = ReplacementDefinition::new(ReplacementEvent::Moved)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination,
                    target: TargetFilter::Any,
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
            .destination_zone(Zone::Exile)
            .valid_card(TargetFilter::Any);
        if optional {
            replacement.mode = ReplacementMode::Optional { decline: None };
        }
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(replacement);
        source
    }

    fn partition_waiting_state() -> (GameState, ObjectId, ObjectId) {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_080),
            player,
            "Split search source".to_string(),
            Zone::Battlefield,
        );
        let primary = create_object(
            &mut state,
            CardId(90_081),
            player,
            "Primary found card".to_string(),
            Zone::Library,
        );
        let rest = create_object(
            &mut state,
            CardId(90_082),
            player,
            "Rest found card".to_string(),
            Zone::Library,
        );
        state.active_library_searches.insert(
            crate::types::game_state::ActiveLibrarySearch::try_new(
                player,
                player,
                Some(player),
                vec![player],
                vec![
                    (
                        player,
                        Zone::Library,
                        crate::types::identifiers::ObjectIncarnationRef::from_object(
                            &state.objects[&primary],
                        ),
                    ),
                    (
                        player,
                        Zone::Library,
                        crate::types::identifiers::ObjectIncarnationRef::from_object(
                            &state.objects[&rest],
                        ),
                    ),
                ],
            )
            .unwrap(),
        );
        state.waiting_for = WaitingFor::SearchPartitionChoice {
            player,
            cards: vec![primary, rest],
            primary_destination: Zone::Exile,
            primary_count: 1,
            primary_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            rest_destination: Zone::Hand,
            source_id: source,
        };
        (state, primary, rest)
    }

    fn standard_delivery_state() -> (GameState, ObjectId) {
        let player = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_083),
            player,
            "Standard search source".to_string(),
            Zone::Battlefield,
        );
        let found = create_object(
            &mut state,
            CardId(90_084),
            player,
            "Standard found card".to_string(),
            Zone::Library,
        );
        state.active_library_searches.insert(
            crate::types::game_state::ActiveLibrarySearch::try_new(
                player,
                player,
                Some(player),
                vec![player],
                vec![(
                    player,
                    Zone::Library,
                    crate::types::identifiers::ObjectIncarnationRef::from_object(
                        &state.objects[&found],
                    ),
                )],
            )
            .unwrap(),
        );
        state.active_search_decision_controls.insert(
            crate::types::game_state::ActiveSearchDecisionControl {
                searcher: player,
                searched_zone_owner: player,
                authority:
                    crate::types::game_state::ActiveSearchDecisionAuthority::SearcherFallback,
            },
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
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
            Vec::new(),
            source,
            player,
        );
        let mut delivery = delivery;
        delivery.context.face_down_in_exile = crate::types::ability::ExileConcealment::FaceDown;
        state.park_ability_continuation(PendingContinuation::new(Box::new(delivery), &state));
        (state, found)
    }

    fn multi_card_standard_delivery_state() -> (GameState, ObjectId, ObjectId) {
        let (mut state, first) = standard_delivery_state();
        let second = create_object(
            &mut state,
            CardId(90_085),
            PlayerId(0),
            "Second standard found card".to_string(),
            Zone::Library,
        );
        state.active_library_searches = Default::default();
        state.active_search_decision_controls = Default::default();
        let source = state
            .objects
            .values()
            .find(|object| object.name == "Standard search source")
            .expect("standard search source exists")
            .id;
        effects::search_library::resolve(
            &mut state,
            &ResolvedAbility::new(
                Effect::SearchLibrary {
                    filter: TargetFilter::Any,
                    count: QuantityExpr::Fixed { value: 2 },
                    reveal: false,
                    target_player: None,
                    selection_constraint: SearchSelectionConstraint::None,
                    split: None,
                    zone_selection: Default::default(),
                    source_zones: vec![Zone::Library],
                },
                Vec::new(),
                source,
                PlayerId(0),
            ),
            &mut Vec::new(),
        )
        .expect("ordinary two-card SearchLibrary enters its production choice state");
        (state, first, second)
    }

    #[test]
    fn synchronous_standard_delivery_clears_search_after_movement() {
        let (mut state, found) = standard_delivery_state();
        let mut events = Vec::new();

        finalize_standard_search_selection(&mut state, PlayerId(0), &[found], &mut events);

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(state.active_search_decision_controls.is_empty());
        assert!(state.active_library_searches.is_empty());
        assert!(state.pending_library_search_delivery.is_none());
    }

    #[test]
    fn paused_standard_delivery_retains_visibility_but_not_decision_control() {
        let (mut state, found) = standard_delivery_state();
        install_moved_exile_redirect(&mut state, Zone::Hand, true);
        let mut events = Vec::new();

        finalize_standard_search_selection(&mut state, PlayerId(0), &[found], &mut events);

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(state.active_search_decision_controls.is_empty());
        assert!(state.active_library_searches.get(&PlayerId(0)).is_some());
        assert!(state.pending_library_search_delivery.is_some());

        let resumed = super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .unwrap();

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(state.active_library_searches.is_empty());
        assert!(state.pending_library_search_delivery.is_none());
        let p0 =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(0));
        let p1 =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(1));
        let spectator =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(2));
        let is_hidden_delivery = |event: &GameEvent| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Library),
                    to: Zone::Exile,
                    record,
                } if *object_id == found
                    && record
                        .trigger_source_context
                        .as_ref()
                        .is_some_and(|context| context.face_down)
            )
        };
        assert!(
            p0.iter().any(is_hidden_delivery),
            "the search audience must retain the resumed private delivery"
        );
        assert!(!p1.iter().any(is_hidden_delivery));
        assert!(!spectator.iter().any(is_hidden_delivery));
    }

    #[test]
    fn paused_multi_card_standard_delivery_filters_each_identity_after_resume() {
        let (mut state, first, second) = multi_card_standard_delivery_state();
        let expected_identities = [
            crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&first]),
            crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&second]),
        ];
        let redirect = install_moved_exile_redirect(&mut state, Zone::Hand, true);
        state.objects[&redirect].replacement_definitions[0].valid_card =
            Some(TargetFilter::SpecificObject { id: first });

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![first, second],
            },
        )
        .expect("the two-card SearchChoice must pause for the first replacement");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        let resumed = super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("declining the first-card redirect must resume the complete batch");

        assert_eq!(state.objects[&first].zone, Zone::Exile);
        assert_eq!(state.objects[&second].zone, Zone::Exile);
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(state.active_library_searches.is_empty());
        assert!(state.pending_library_search_delivery.is_none());

        let p0 =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(0));
        let p1 =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(1));
        let spectator =
            crate::game::visibility::filter_events_for_viewer(&resumed.events, &state, PlayerId(2));
        let is_hidden_delivery =
            |event: &GameEvent, expected: crate::types::identifiers::ObjectIncarnationRef| {
                matches!(
                        event,
                        GameEvent::ZoneChanged {
                            object_id,
                            from: Some(Zone::Library),
                        to: Zone::Exile,
                        record,
                    } if *object_id == expected.object_id
                        && record.trigger_source_context().is_some_and(|context| {
                            context.face_down && context.identity.reference == expected
                        })
                )
            };

        for expected in expected_identities {
            assert!(
                resumed
                    .events
                    .iter()
                    .any(|event| is_hidden_delivery(event, expected)),
                "the resumed action must carry the hidden delivery for {expected:?}"
            );
            assert!(
                p0.iter().any(|event| is_hidden_delivery(event, expected)),
                "the search audience must retain the resumed private delivery for {expected:?}"
            );
            assert!(!p1.iter().any(|event| is_hidden_delivery(event, expected)));
            assert!(!spectator
                .iter()
                .any(|event| is_hidden_delivery(event, expected)));
        }
    }

    #[test]
    fn synchronous_split_delivery_clears_visibility_at_batch_settlement() {
        let (mut state, primary, rest) = partition_waiting_state();

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![primary],
            },
        )
        .unwrap();

        assert_eq!(state.objects[&primary].zone, Zone::Exile);
        assert_eq!(state.objects[&rest].zone, Zone::Hand);
        assert!(state.active_library_searches.is_empty());
        assert!(state.pending_library_search_delivery.is_none());
    }

    #[test]
    fn paused_split_delivery_retains_visibility_until_replacement_settles() {
        let (mut state, primary, rest) = partition_waiting_state();
        install_moved_exile_redirect(&mut state, Zone::Hand, true);

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![primary],
            },
        )
        .unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(state.active_library_searches.get(&PlayerId(0)).is_some());

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .unwrap();

        assert_eq!(state.objects[&primary].zone, Zone::Exile);
        assert_eq!(state.objects[&rest].zone, Zone::Hand);
        assert!(state.active_library_searches.is_empty());
        assert!(state.pending_library_search_delivery.is_none());
    }

    fn mixed_zone_search(controller: PlayerId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Named {
                        name: "Target".to_string(),
                    },
                ])),
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Graveyard, Zone::Library],
            },
            Vec::new(),
            ObjectId(90_099),
            controller,
        )
    }

    #[test]
    fn search_found_redirect_removes_card_from_printed_search_result() {
        let mut state = GameState::new_two_player(42);
        install_search_found_redirect(&mut state, PlayerId(0), 90_001, Zone::Exile);
        let found = create_object(
            &mut state,
            CardId(90_002),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("one mandatory redirect resolves synchronously");

        assert!(survivors.is_empty());
        assert_eq!(state.objects[&found].zone, Zone::Exile);
    }

    #[test]
    fn search_found_resume_omits_a_stale_current_incarnation() {
        let mut state = GameState::new_two_player(42);
        let found = create_object(
            &mut state,
            CardId(90_003),
            PlayerId(1),
            "Stale found card".to_string(),
            Zone::Library,
        );
        let identity =
            crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&found]);
        state.pending_search_found_batch = Some(Box::new(
            crate::types::game_state::PendingSearchFoundBatch {
                searcher: PlayerId(1),
                library_owner: Some(PlayerId(1)),
                remaining: Vec::new(),
                survivors: Vec::new(),
                current: Some(identity),
                continuation: crate::types::game_state::PendingSearchFoundContinuation::Standard {
                    split: None,
                },
                visibility: true.into(),
            },
        ));
        state.objects.get_mut(&found).unwrap().incarnation += 1;
        let event = crate::types::proposed_event::ProposedEvent::SearchFound {
            searcher: PlayerId(1),
            library_owner: Some(PlayerId(1)),
            object_id: found,
            disposition: crate::types::proposed_event::SearchFoundDisposition::Original,
            applied: Default::default(),
        };
        let mut events = Vec::new();

        resume_search_found_after_replacement(&mut state, event, &mut events).unwrap();

        assert!(state.pending_search_found_batch.is_none());
        assert!(state.last_revealed_ids.is_empty());
        assert!(!state.revealed_cards.contains(&found));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
    }

    #[test]
    fn search_found_exile_grant_uses_canonical_permission_resolver() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_100),
            PlayerId(0),
            "Found-card grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(Some(
                ManaSpendPermission::AnyColor,
            )));
        let found = create_object(
            &mut state,
            CardId(90_101),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Graveyard,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("mixed-zone search provenance makes the found card replaceable");

        assert!(survivors.is_empty());
        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(
            matches!(
                state.objects[&found].casting_permissions.as_slice(),
                [CastingPermission::PlayFromExile {
                    duration: Duration::Permanent,
                    granted_to: PlayerId(0),
                    source_id: Some(grant_source),
                    exiled_by_ability_controller: Some(PlayerId(0)),
                    mana_spend_permission: Some(ManaSpendPermission::AnyColor),
                    ..
                }] if *grant_source == source
            ),
            "unexpected permissions: {:?}",
            state.objects[&found].casting_permissions
        );
    }

    #[test]
    fn search_found_grant_rejects_stored_parent_target_controller_grantee() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_110),
            PlayerId(0),
            "Wrong stored grantee".to_string(),
            Zone::Battlefield,
        );
        let mut malformed = search_found_redirect_with_grant(None);
        let child = malformed
            .execute
            .as_mut()
            .unwrap()
            .sub_ability
            .as_mut()
            .unwrap();
        let Effect::GrantCastingPermission { grantee, .. } = child.effect.as_mut() else {
            unreachable!()
        };
        *grantee = PermissionGrantee::ParentTargetController;
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(malformed);
        let found = create_object(
            &mut state,
            CardId(90_111),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("noncanonical stored grantee is ignored");

        assert_eq!(survivors, vec![found]);
        assert!(state.objects[&found].casting_permissions.is_empty());
    }

    #[test]
    fn optional_search_found_grant_accepts_once_and_decline_grants_nothing() {
        fn setup() -> (GameState, ObjectId) {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(90_112),
                PlayerId(0),
                "Optional found grant".to_string(),
                Zone::Battlefield,
            );
            let mut replacement = search_found_redirect_with_grant(None);
            replacement.mode = ReplacementMode::Optional { decline: None };
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .replacement_definitions
                .push(replacement);
            let found = create_object(
                &mut state,
                CardId(90_113),
                PlayerId(1),
                "Found card".to_string(),
                Zone::Library,
            );
            (state, found)
        }

        let (mut accepted, accepted_card) = setup();
        apply_search_found_replacements(
            &mut accepted,
            PlayerId(1),
            Some(PlayerId(1)),
            &[accepted_card],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("optional replacement prompts");
        super::super::engine::apply_as_current(
            &mut accepted,
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("accept optional found-card grant");
        assert_eq!(accepted.objects[&accepted_card].zone, Zone::Exile);
        assert_eq!(
            accepted.objects[&accepted_card].casting_permissions.len(),
            1
        );

        let (mut declined, declined_card) = setup();
        apply_search_found_replacements(
            &mut declined,
            PlayerId(1),
            Some(PlayerId(1)),
            &[declined_card],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("optional replacement prompts");
        super::super::engine::apply_as_current(
            &mut declined,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("decline optional found-card grant");
        assert_eq!(declined.objects[&declined_card].zone, Zone::Library);
        assert!(declined.objects[&declined_card]
            .casting_permissions
            .is_empty());
    }

    #[test]
    fn mixed_zone_search_production_path_preserves_or_drops_library_provenance() {
        fn install_found_grant(state: &mut GameState) {
            let source = create_object(
                state,
                CardId(90_114),
                PlayerId(1),
                "Found-card grant".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .replacement_definitions
                .push(search_found_redirect_with_grant(None));
        }

        let mut active = GameState::new_two_player(42);
        install_found_grant(&mut active);
        let graveyard_card = create_object(
            &mut active,
            CardId(90_115),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );
        create_object(
            &mut active,
            CardId(90_116),
            PlayerId(0),
            "Target".to_string(),
            Zone::Library,
        );
        effects::search_library::resolve(
            &mut active,
            &mixed_zone_search(PlayerId(0)),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(
            active.waiting_for,
            WaitingFor::SearchChoice {
                library_owner: Some(PlayerId(0)),
                ..
            }
        ));
        super::super::engine::apply_as_current(
            &mut active,
            GameAction::SelectCards {
                cards: vec![graveyard_card],
            },
        )
        .expect("standard SearchChoice routes the nonlibrary card through SearchFound");
        assert_eq!(active.objects[&graveyard_card].zone, Zone::Exile);
        assert_eq!(active.objects[&graveyard_card].casting_permissions.len(), 1);

        let mut muzzled = GameState::new_two_player(42);
        install_found_grant(&mut muzzled);
        let prohibition = create_object(
            &mut muzzled,
            CardId(90_117),
            PlayerId(1),
            "Search prohibition".to_string(),
            Zone::Battlefield,
        );
        let prohibition_object = muzzled.objects.get_mut(&prohibition).unwrap();
        prohibition_object
            .card_types
            .core_types
            .push(CoreType::Enchantment);
        prohibition_object
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantSearchLibrary {
                cause: ProhibitionScope::Opponents,
                subject: SearchProhibitionSubject::Searcher,
            }));
        let graveyard_card = create_object(
            &mut muzzled,
            CardId(90_118),
            PlayerId(0),
            "Target".to_string(),
            Zone::Graveyard,
        );
        create_object(
            &mut muzzled,
            CardId(90_119),
            PlayerId(0),
            "Target".to_string(),
            Zone::Library,
        );
        effects::search_library::resolve(
            &mut muzzled,
            &mixed_zone_search(PlayerId(0)),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(
            muzzled.waiting_for,
            WaitingFor::SearchChoice {
                library_owner: None,
                ..
            }
        ));
        super::super::engine::apply_as_current(
            &mut muzzled,
            GameAction::SelectCards {
                cards: vec![graveyard_card],
            },
        )
        .expect("muzzled mixed search still resolves its graveyard component");
        assert_eq!(muzzled.objects[&graveyard_card].zone, Zone::Graveyard);
        assert!(muzzled.objects[&graveyard_card]
            .casting_permissions
            .is_empty());
    }

    #[test]
    fn scoped_search_production_path_threads_library_provenance_into_found_event() {
        let mut state = GameState::new_two_player(42);
        let replacement_source = create_object(
            &mut state,
            CardId(90_120),
            PlayerId(0),
            "Found-card grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(None));
        let found = create_object(
            &mut state,
            CardId(90_121),
            PlayerId(1),
            "Target".to_string(),
            Zone::Graveyard,
        );
        create_object(
            &mut state,
            CardId(90_123),
            PlayerId(1),
            "Library candidate".to_string(),
            Zone::Library,
        );
        let delivery = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Battlefield,
                target: TargetFilter::ParentTarget,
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
            Vec::new(),
            ObjectId(90_122),
            PlayerId(0),
        );
        let search = ResolvedAbility::new(
            Effect::SearchLibrary {
                filter: TargetFilter::Any,
                count: QuantityExpr::Fixed { value: 1 },
                reveal: false,
                target_player: None,
                selection_constraint: SearchSelectionConstraint::None,
                split: None,
                zone_selection: Default::default(),
                source_zones: vec![Zone::Graveyard, Zone::Library],
            },
            Vec::new(),
            ObjectId(90_122),
            PlayerId(0),
        )
        .sub_ability(delivery);

        let mut muzzled = state.clone();
        let prohibition = create_object(
            &mut muzzled,
            CardId(90_124),
            PlayerId(0),
            "Search prohibition".to_string(),
            Zone::Battlefield,
        );
        muzzled
            .objects
            .get_mut(&prohibition)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantSearchLibrary {
                cause: ProhibitionScope::Opponents,
                subject: SearchProhibitionSubject::Searcher,
            }));

        effects::scoped_library_search::start(
            &mut state,
            &search,
            &[PlayerId(1)],
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(1),
                library_owner: Some(PlayerId(1)),
                ..
            }
        ));
        super::super::engine::apply_as_current(
            &mut state,
            GameAction::SelectCards { cards: vec![found] },
        )
        .expect("scoped SearchChoice routes selection through SearchFound");

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert_eq!(state.objects[&found].casting_permissions.len(), 1);
        assert!(state.pending_scoped_library_search.is_none());
        assert!(state.pending_search_found_batch.is_none());

        effects::scoped_library_search::start(
            &mut muzzled,
            &search,
            &[PlayerId(1)],
            None,
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(
            muzzled.waiting_for,
            WaitingFor::SearchChoice {
                player: PlayerId(1),
                library_owner: None,
                ..
            }
        ));
        super::super::engine::apply_as_current(
            &mut muzzled,
            GameAction::SelectCards { cards: vec![found] },
        )
        .expect("muzzled scoped search reaches and completes its nonlibrary choice");
        assert_eq!(muzzled.objects[&found].zone, Zone::Battlefield);
        assert!(muzzled.objects[&found].casting_permissions.is_empty());
    }

    #[test]
    fn search_found_grant_is_not_installed_without_library_provenance() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_102),
            PlayerId(0),
            "Found-card grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(Some(
                ManaSpendPermission::AnyColor,
            )));
        let selected = create_object(
            &mut state,
            CardId(90_103),
            PlayerId(1),
            "Nonlibrary selection".to_string(),
            Zone::Graveyard,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            None,
            &[selected],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("nonlibrary-only search is not replaceable");

        assert_eq!(survivors, vec![selected]);
        assert_eq!(state.objects[&selected].zone, Zone::Graveyard);
        assert!(state.objects[&selected].casting_permissions.is_empty());
    }

    #[test]
    fn deferred_search_found_grant_waits_for_real_zone_pipeline_completion() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_104),
            PlayerId(0),
            "Found-card grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(None));
        install_moved_exile_redirect(&mut state, Zone::Graveyard, true);
        let found = create_object(
            &mut state,
            CardId(90_105),
            PlayerId(1),
            "Delivered card".to_string(),
            Zone::Library,
        );

        apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("optional Moved redirect pauses the SearchFound delivery");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(state.objects[&found].casting_permissions.is_empty());

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("declining the inner redirect completes the original exile move");

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(matches!(
            state.objects[&found].casting_permissions.as_slice(),
            [CastingPermission::PlayFromExile {
                granted_to: PlayerId(0),
                exiled_by_ability_controller: Some(PlayerId(0)),
                ..
            }]
        ));
    }

    #[test]
    fn real_zone_pipeline_redirect_does_not_install_search_found_grant() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_106),
            PlayerId(0),
            "Found-card grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(Some(
                ManaSpendPermission::AnyColor,
            )));
        install_moved_exile_redirect(&mut state, Zone::Graveyard, false);
        let found = create_object(
            &mut state,
            CardId(90_107),
            PlayerId(1),
            "Redirected card".to_string(),
            Zone::Library,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("mandatory inner redirect resolves synchronously");

        assert!(survivors.is_empty());
        assert_eq!(state.objects[&found].zone, Zone::Graveyard);
        assert!(state.objects[&found].casting_permissions.is_empty());
    }

    #[test]
    fn search_found_grant_rejects_noncanonical_permission_tree() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(90_108),
            PlayerId(0),
            "Malformed grant".to_string(),
            Zone::Battlefield,
        );
        let mut malformed = search_found_redirect_with_grant(None);
        malformed
            .execute
            .as_mut()
            .unwrap()
            .sub_ability
            .as_mut()
            .unwrap()
            .optional = true;
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions
            .push(malformed);
        let found = create_object(
            &mut state,
            CardId(90_109),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect("malformed definition is ignored");

        assert_eq!(survivors, vec![found]);
        assert_eq!(state.objects[&found].zone, Zone::Library);
    }

    #[test]
    fn search_choice_action_routes_found_card_through_replacement_before_printed_destination() {
        let mut state = GameState::new_two_player(42);
        let source = install_search_found_redirect(&mut state, PlayerId(0), 90_010, Zone::Exile);
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions[0]
            .mode = ReplacementMode::Optional { decline: None };
        let found = create_object(
            &mut state,
            CardId(90_011),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );
        let printed_destination = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Library),
                destination: Zone::Hand,
                target: TargetFilter::Any,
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
            Vec::new(),
            source,
            PlayerId(0),
        );
        state.park_ability_continuation(crate::types::game_state::PendingContinuation::new(
            Box::new(printed_destination),
            &state,
        ));
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(1),
            library_owner: Some(PlayerId(1)),
            cards: vec![found],
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: crate::types::ability::SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::SelectCards { cards: vec![found] },
        )
        .expect("the public SearchChoice boundary offers the optional replacement");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("accepting the redirect resumes the printed search continuation");

        assert_eq!(state.objects[&found].zone, Zone::Exile);
        assert!(state.active_ability_continuation().is_none());
        assert!(state.pending_search_found_batch.is_none());
    }

    #[test]
    fn search_found_redirect_ignores_cards_selected_outside_a_library() {
        let mut state = GameState::new_two_player(42);
        install_search_found_redirect(&mut state, PlayerId(0), 90_008, Zone::Exile);
        let selected = create_object(
            &mut state,
            CardId(90_009),
            PlayerId(1),
            "Selected graveyard card".to_string(),
            Zone::Graveyard,
        );

        let survivors = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            None,
            &[selected],
            crate::types::game_state::PendingSearchFoundContinuation::Scoped,
            false,
            &mut Vec::new(),
        )
        .expect("a nonlibrary selection has no found-card event");

        assert_eq!(survivors, vec![selected]);
        assert_eq!(state.objects[&selected].zone, Zone::Graveyard);
    }

    #[test]
    fn declining_optional_search_found_redirect_preserves_original_result() {
        let mut state = GameState::new_two_player(42);
        let source = install_search_found_redirect(&mut state, PlayerId(0), 90_003, Zone::Exile);
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .replacement_definitions[0]
            .mode = ReplacementMode::Optional { decline: None };
        let found = create_object(
            &mut state,
            CardId(90_004),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        let waiting = apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("an optional redirect prompts");
        assert!(matches!(*waiting, WaitingFor::ReplacementChoice { .. }));

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("decline resumes through the public action boundary");

        assert_eq!(state.objects[&found].zone, Zone::Library);
        assert!(state.pending_search_found_batch.is_none());
    }

    #[test]
    fn mixed_search_found_ordering_preserves_optional_decline() {
        let mut state = GameState::new_two_player(42);
        let optional_source =
            install_search_found_redirect(&mut state, PlayerId(0), 90_012, Zone::Exile);
        state
            .objects
            .get_mut(&optional_source)
            .unwrap()
            .replacement_definitions[0]
            .mode = ReplacementMode::Optional { decline: None };
        let mandatory_source =
            install_search_found_redirect(&mut state, PlayerId(0), 90_013, Zone::Graveyard);
        let found = create_object(
            &mut state,
            CardId(90_014),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("mixed redirects require CR 616 ordering");
        let optional_index = state
            .pending_replacement
            .as_ref()
            .unwrap()
            .search_found_candidates
            .iter()
            .position(|candidate| candidate.disposition.destination == Zone::Exile)
            .expect("optional exile candidate exists");

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement {
                index: optional_index,
            },
        )
        .expect("ordering an optional candidate opens its accept/decline prompt");
        let pending = state
            .pending_replacement
            .as_ref()
            .expect("optional candidate remains parked");
        assert!(pending.is_optional);
        assert_eq!(
            pending.candidates,
            vec![ReplacementId {
                source: optional_source,
                index: 0,
            }]
        );
        assert_eq!(
            pending.search_found_candidates.len(),
            2,
            "the mandatory frozen candidate must survive the nested optional prompt"
        );
        state.objects.remove(&mandatory_source);
        state
            .battlefield
            .retain(|object_id| *object_id != mandatory_source);

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("declining the optional redirect resumes the mandatory candidate");

        assert_eq!(state.objects[&found].zone, Zone::Graveyard);
        assert!(state.pending_search_found_batch.is_none());
    }

    #[test]
    fn multiple_optional_search_found_ordering_declines_one_before_accepting_another() {
        let mut state = GameState::new_two_player(42);
        let exile_source =
            install_search_found_redirect(&mut state, PlayerId(0), 90_015, Zone::Exile);
        let graveyard_source =
            install_search_found_redirect(&mut state, PlayerId(0), 90_016, Zone::Graveyard);
        for source in [exile_source, graveyard_source] {
            state
                .objects
                .get_mut(&source)
                .unwrap()
                .replacement_definitions[0]
                .mode = ReplacementMode::Optional { decline: None };
        }
        let found = create_object(
            &mut state,
            CardId(90_017),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("multiple optional redirects require CR 616 ordering");
        let exile_index = state
            .pending_replacement
            .as_ref()
            .unwrap()
            .search_found_candidates
            .iter()
            .position(|candidate| candidate.disposition.destination == Zone::Exile)
            .expect("optional exile candidate exists");

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: exile_index },
        )
        .expect("ordering the first optional candidate opens accept/decline");
        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 1 },
        )
        .expect("declining the first candidate exposes the remaining optional candidate");
        let pending = state
            .pending_replacement
            .as_ref()
            .expect("remaining optional candidate is parked");
        assert!(pending.is_optional);
        assert_eq!(pending.search_found_candidates.len(), 1);
        assert_eq!(
            pending.search_found_candidates[0].disposition.destination,
            Zone::Graveyard
        );

        super::super::engine::apply_as_current(
            &mut state,
            GameAction::ChooseReplacement { index: 0 },
        )
        .expect("accepting the remaining candidate resumes the search");

        assert_eq!(state.objects[&found].zone, Zone::Graveyard);
        assert!(state.pending_search_found_batch.is_none());
    }

    #[test]
    fn search_found_ordering_uses_serialized_grant_after_source_reincarnates() {
        let mut state = GameState::new_two_player(42);
        let grant_source = create_object(
            &mut state,
            CardId(90_005),
            PlayerId(0),
            "Snapshotted grant".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grant_source)
            .unwrap()
            .replacement_definitions
            .push(search_found_redirect_with_grant(Some(
                ManaSpendPermission::AnyColor,
            )));
        install_search_found_redirect(&mut state, PlayerId(0), 90_006, Zone::Graveyard);
        let found = create_object(
            &mut state,
            CardId(90_007),
            PlayerId(1),
            "Found card".to_string(),
            Zone::Library,
        );

        apply_search_found_replacements(
            &mut state,
            PlayerId(1),
            Some(PlayerId(1)),
            &[found],
            crate::types::game_state::PendingSearchFoundContinuation::Standard { split: None },
            false,
            &mut Vec::new(),
        )
        .expect_err("two redirects require CR 616 ordering");

        let bound = state
            .pending_replacement
            .as_ref()
            .unwrap()
            .search_found_candidates
            .iter()
            .find_map(|candidate| candidate.disposition.grant)
            .expect("grant-bearing candidate was snapshotted before serialization");
        assert_eq!(bound.source.object_id, grant_source);
        assert_eq!(bound.controller, PlayerId(0));
        assert_eq!(bound.grantee, PlayerId(0));
        assert_eq!(
            bound.mana_spend_permission,
            Some(ManaSpendPermission::AnyColor)
        );

        let json = serde_json::to_string(&state).expect("serialize parked ordering choice");
        let mut restored: GameState = serde_json::from_str(&json).expect("restore parked choice");
        let chosen_index = restored
            .pending_replacement
            .as_ref()
            .expect("replacement choice remains parked")
            .search_found_candidates
            .iter()
            .position(|candidate| candidate.disposition.grant.is_some())
            .expect("serialized grant candidate exists");
        let mut reincarnated = crate::game::game_object::GameObject::new(
            grant_source,
            CardId(90_500),
            PlayerId(1),
            "Same id, different source".to_string(),
            Zone::Battlefield,
        );
        reincarnated.incarnation = bound.source.incarnation + 1;
        reincarnated
            .replacement_definitions
            .push(search_found_redirect(Zone::Hand));
        restored.objects.insert(grant_source, reincarnated);

        super::super::engine::apply_as_current(
            &mut restored,
            GameAction::ChooseReplacement {
                index: chosen_index,
            },
        )
        .expect("serialized candidate resumes through the public action boundary");

        assert_eq!(restored.objects[&found].zone, Zone::Exile);
        assert!(matches!(
            restored.objects[&found].casting_permissions.as_slice(),
            [CastingPermission::PlayFromExile {
                granted_to: PlayerId(0),
                source_id: Some(source_id),
                source_name: None,
                exiled_by_ability_controller: Some(PlayerId(0)),
                mana_spend_permission: Some(ManaSpendPermission::AnyColor),
                ..
            }] if *source_id == grant_source
        ));
        assert!(restored.pending_search_found_batch.is_none());
    }

    /// CR 401.5 + CR 611.3a production-path harness: a battlefield permanent whose
    /// continuous static grants itself Flying as long as the top card of player
    /// 0's library is black (Vampire Nocturnus). Library starts black-on-top over
    /// white. Returns (state, permanent, black, white).
    fn top_gated_flying_library_scenario() -> (GameState, ObjectId, ObjectId, ObjectId) {
        use crate::types::ability::{
            ContinuousModification, FilterProp, StaticCondition, StaticDefinition, TargetFilter,
            TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::keywords::Keyword;
        use crate::types::mana::ManaColor;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let vampire = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Vampire Nocturnus".to_string(),
            Zone::Battlefield,
        );
        {
            let def = StaticDefinition::new(StaticMode::Continuous)
                .affected(TargetFilter::SelfRef)
                .modifications(vec![ContinuousModification::AddKeyword {
                    keyword: Keyword::Flying,
                }])
                .condition(StaticCondition::TopOfLibraryMatches {
                    filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                        FilterProp::HasColor {
                            color: ManaColor::Black,
                        },
                    ])),
                });
            let obj = state.objects.get_mut(&vampire).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.base_card_types = obj.card_types.clone();
            obj.static_definitions.push(def);
        }
        let black = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Black Card".to_string(),
            Zone::Library,
        );
        let white = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "White Card".to_string(),
            Zone::Library,
        );
        state.objects.get_mut(&black).unwrap().color = vec![ManaColor::Black];
        state.objects.get_mut(&white).unwrap().color = vec![ManaColor::White];
        {
            let p0 = state
                .players
                .iter_mut()
                .find(|p| p.id == PlayerId(0))
                .unwrap();
            p0.library.retain(|&id| id != black && id != white);
            p0.library.push_back(white);
            p0.library.push_front(black); // CR 401.1: front() == top.
        }
        (state, vampire, black, white)
    }

    fn has_flying(state: &GameState, id: ObjectId) -> bool {
        use crate::types::keywords::Keyword;
        state
            .objects
            .get(&id)
            .unwrap()
            .has_keyword(&Keyword::Flying)
    }

    // CR 401.5 + CR 611.3a: Scry reorders the library top by editing the library
    // directly (outside the zone-move seam); the top-gated static must recompute.
    #[test]
    fn scry_reorders_top_and_reevaluates_top_gated_static() {
        let (mut state, vampire, black, white) = top_gated_flying_library_scenario();
        crate::game::layers::flush_layers(&mut state);
        assert!(has_flying(&state, vampire), "black top → Flying granted");

        // Scry 2: keep white on top, black to the bottom.
        let mut events = vec![];
        handle_resolution_choice(
            &mut state,
            WaitingFor::ScryChoice {
                player: PlayerId(0),
                cards: vec![black, white],
            },
            GameAction::SelectCards { cards: vec![white] },
            &mut events,
        )
        .expect("scry resolves");
        crate::game::layers::flush_layers(&mut state);
        assert!(
            !has_flying(&state, vampire),
            "white scryed to top → Flying must be recomputed away"
        );
    }

    // CR 401.5 + CR 611.3a: the shared Surveil keep-on-top helper reorders the
    // library top directly; the top-gated static must recompute.
    #[test]
    fn surveil_keep_on_top_reevaluates_top_gated_static() {
        let (mut state, vampire, _black, white) = top_gated_flying_library_scenario();
        crate::game::layers::flush_layers(&mut state);
        assert!(has_flying(&state, vampire), "black top → Flying granted");

        surveil_keep_on_top(&mut state, PlayerId(0), &[white]);
        crate::game::layers::flush_layers(&mut state);
        assert!(
            !has_flying(&state, vampire),
            "surveil kept white on top → Flying must be recomputed away"
        );
    }

    // CR 401.5 + CR 611.3a: a Dig that keeps a card on top of the library edits the
    // library directly (kept_destination == Library); the static must recompute.
    #[test]
    fn dig_kept_to_library_top_reevaluates_top_gated_static() {
        let (mut state, vampire, black, white) = top_gated_flying_library_scenario();
        crate::game::layers::flush_layers(&mut state);
        assert!(has_flying(&state, vampire), "black top → Flying granted");

        // Dig looks at [black, white]; keep white on top, rest to bottom.
        let mut events = vec![];
        handle_resolution_choice(
            &mut state,
            WaitingFor::DigChoice {
                mode: crate::types::game_state::DigChoiceMode::Select,
                player: PlayerId(0),
                library_owner: PlayerId(0),
                cards: vec![black, white],
                keep_count: 1,
                public_keep_count: Some(1),
                up_to: false,
                selectable_cards: vec![black, white],
                kept_destination: Some(Zone::Library),
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                source_id: None,
                enter_tapped: false,
                enters_attacking: false,
                enter_with_counters: vec![],
                second_keep: None,
                prior_kept: vec![],
                constraint: None,
                explore_completion: None,
                entry_withheld: None,
            },
            GameAction::SelectCards { cards: vec![white] },
            &mut events,
        )
        .expect("dig resolves");
        crate::game::layers::flush_layers(&mut state);
        assert!(
            !has_flying(&state, vampire),
            "dig kept white on top → Flying must be recomputed away"
        );
    }

    /// CR 400.5 + CR 608.2c: a Dig's explicit random-bottom instruction draws
    /// exactly once from the game's seeded RNG immediately before the unkept
    /// cards are appended. Its Preserve sibling must retain the look order and
    /// leave the RNG untouched.
    #[test]
    fn dig_choice_library_rest_honors_random_and_preserve_order() {
        fn state_with_looked_at_cards() -> (GameState, [ObjectId; 3], ObjectId) {
            let mut state = GameState::new_two_player(0x6367);
            let _keep = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Keep".to_string(),
                Zone::Library,
            );
            let rest = [
                create_object(
                    &mut state,
                    CardId(2),
                    PlayerId(0),
                    "Rest One".to_string(),
                    Zone::Library,
                ),
                create_object(
                    &mut state,
                    CardId(3),
                    PlayerId(0),
                    "Rest Two".to_string(),
                    Zone::Library,
                ),
                create_object(
                    &mut state,
                    CardId(4),
                    PlayerId(0),
                    "Rest Three".to_string(),
                    Zone::Library,
                ),
            ];
            let below = create_object(
                &mut state,
                CardId(5),
                PlayerId(0),
                "Below Look Window".to_string(),
                Zone::Library,
            );
            // `create_object` appends to the library, making this exact
            // top-to-bottom window `[keep, rest..., below]`.
            (state, rest, below)
        }

        let (mut random_state, rest, below) = state_with_looked_at_cards();
        let keep = random_state.players[0].library[0];
        let mut expected_rest = rest.to_vec();
        let mut expected_rng = random_state.rng.clone();
        expected_rest.shuffle(expected_rng.draw(crate::types::game_state::RandomDraw::Placement));
        let mut events = Vec::new();
        handle_resolution_choice(
            &mut random_state,
            WaitingFor::DigChoice {
                mode: crate::types::game_state::DigChoiceMode::Select,
                player: PlayerId(0),
                library_owner: PlayerId(0),
                cards: vec![keep, rest[0], rest[1], rest[2]],
                keep_count: 1,
                public_keep_count: Some(1),
                up_to: false,
                selectable_cards: vec![keep, rest[0], rest[1], rest[2]],
                kept_destination: Some(Zone::Library),
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Random,
                source_id: None,
                enter_tapped: false,
                enters_attacking: false,
                enter_with_counters: vec![],
                second_keep: None,
                prior_kept: vec![],
                constraint: None,
                explore_completion: None,
                entry_withheld: None,
            },
            GameAction::SelectCards { cards: vec![keep] },
            &mut events,
        )
        .expect("random-bottom Dig choice resolves");

        assert_eq!(
            random_state.players[0]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [vec![keep, below], expected_rest].concat(),
            "random rest must occupy the bottom in the seeded permutation"
        );
        assert_eq!(
            random_state.rng.get_word_pos(),
            expected_rng.get_word_pos(),
            "random rest must consume exactly the seeded shuffle stream"
        );

        let (mut preserve_state, rest, below) = state_with_looked_at_cards();
        let keep = preserve_state.players[0].library[0];
        let before_rng = preserve_state.rng.get_word_pos();
        let mut events = Vec::new();
        handle_resolution_choice(
            &mut preserve_state,
            WaitingFor::DigChoice {
                mode: crate::types::game_state::DigChoiceMode::Select,
                player: PlayerId(0),
                library_owner: PlayerId(0),
                cards: vec![keep, rest[0], rest[1], rest[2]],
                keep_count: 1,
                public_keep_count: Some(1),
                up_to: false,
                selectable_cards: vec![keep, rest[0], rest[1], rest[2]],
                kept_destination: Some(Zone::Library),
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                source_id: None,
                enter_tapped: false,
                enters_attacking: false,
                enter_with_counters: vec![],
                second_keep: None,
                prior_kept: vec![],
                constraint: None,
                explore_completion: None,
                entry_withheld: None,
            },
            GameAction::SelectCards { cards: vec![keep] },
            &mut events,
        )
        .expect("preserve-bottom Dig choice resolves");

        assert_eq!(
            preserve_state.players[0]
                .library
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![keep, below, rest[0], rest[1], rest[2]],
            "legacy/non-random Dig rest must preserve the looked-at order"
        );
        assert_eq!(
            preserve_state.rng.get_word_pos(),
            before_rng,
            "preserved rest must not consume RNG"
        );
    }

    #[test]
    fn land_nonland_guess_logs_without_persisting_a_source_label() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Gollum, Scheming Guide".to_string(),
            Zone::Battlefield,
        );
        let waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(1),
            choice_type: ChoiceType::CardPredicateGuess {
                options: ChoiceType::land_or_nonland_card_predicate_options(),
            },
            options: ChoiceType::card_predicate_labels(
                &ChoiceType::land_or_nonland_card_predicate_options(),
            ),
            source: Some(resolution_choice_source(&state, source_id)),
            persist_player: None,
        };
        let mut events = Vec::new();

        let outcome = handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::ChooseOption {
                choice: "Nonland".to_string(),
            },
            &mut events,
        )
        .expect("choice resolves");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CardPredicateGuessMade {
                player_id,
                source_id: Some(event_source_id),
                choice,
            } if *player_id == PlayerId(1)
                && *event_source_id == source_id
                && choice == "Nonland"
        )));
        let source = state.objects.get(&source_id).expect("source exists");
        assert!(
            source.chosen_attributes.is_empty(),
            "opponent guess labels must not remain rendered on the source card"
        );
    }

    #[test]
    fn land_nonland_kind_choice_does_not_debug_log_or_persist_source_label() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Abundance".to_string(),
            Zone::Battlefield,
        );
        let waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: ChoiceType::CardPredicate {
                options: ChoiceType::land_or_nonland_card_predicate_options(),
            },
            options: ChoiceType::card_predicate_labels(
                &ChoiceType::land_or_nonland_card_predicate_options(),
            ),
            source: Some(resolution_choice_source(&state, source_id)),
            persist_player: None,
        };
        let mut events = Vec::new();

        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::ChooseOption {
                choice: "Land".to_string(),
            },
            &mut events,
        )
        .expect("choice resolves");

        assert!(
            !events
                .iter()
                .any(|event| matches!(event, GameEvent::CardPredicateGuessMade { .. })),
            "ordinary land/nonland kind choices should not produce debug guess logs"
        );
        assert!(
            state
                .objects
                .get(&source_id)
                .expect("source exists")
                .chosen_attributes
                .is_empty(),
            "transient land/nonland kind choices should not render source labels"
        );
    }

    fn insert_planar_deck_plane(
        state: &mut GameState,
        card_id: u32,
        name: &str,
        controller: PlayerId,
    ) -> ObjectId {
        use crate::game::game_object::GameObject;
        use crate::types::card_type::{CardType, CoreType};

        let id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        let mut obj = GameObject::new(
            id,
            CardId(u64::from(card_id)),
            controller,
            name.to_string(),
            Zone::Command,
        );
        let mut card_type = CardType::default();
        card_type.core_types.push(CoreType::Plane);
        obj.card_types = card_type;
        obj.face_down = true;
        state.objects.insert(id, obj);
        id
    }

    fn setup_planechase_two_deep(state: &mut GameState) -> (ObjectId, ObjectId, ObjectId) {
        use crate::types::format::FormatConfig;

        let controller = PlayerId(0);
        state.format_config = FormatConfig::planechase();
        let active = insert_planar_deck_plane(state, 1, "Active Plane", controller);
        if let Some(obj) = state.objects.get_mut(&active) {
            obj.face_down = false;
        }
        state.command_zone.push_back(active);
        let deck_top = insert_planar_deck_plane(state, 2, "Deck Top", controller);
        let deck_second = insert_planar_deck_plane(state, 3, "Deck Second", controller);
        state.planar_deck.push_back(deck_top);
        state.planar_deck.push_back(deck_second);
        state.planar_controller = Some(controller);
        (active, deck_top, deck_second)
    }

    #[test]
    fn arrange_planar_deck_top_choice_reorders_deck() {
        use crate::game::planechase::active_plane;

        let mut state = GameState::new_two_player(11);
        let (active, deck_top, deck_second) = setup_planechase_two_deep(&mut state);
        state.waiting_for = WaitingFor::ArrangePlanarDeckTopChoice {
            player: PlayerId(0),
            cards: vec![deck_top, deck_second],
            keep_on_top: 1,
        };

        let waiting_for = state.waiting_for.clone();
        let mut events = Vec::new();
        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SelectCards {
                cards: vec![deck_second],
            },
            &mut events,
        )
        .expect("arrange choice resolves");

        assert_eq!(state.planar_deck.front(), Some(&deck_second));
        assert_eq!(active_plane(&state), Some(active));
    }

    #[test]
    fn arrange_planar_deck_top_choice_drains_stashed_planeswalk() {
        use crate::game::ability_utils::build_resolved_from_def;
        use crate::game::effects::resolve_ability_chain;
        use crate::game::planechase::active_plane;

        let mut state = GameState::new_two_player(13);
        let (_active, deck_top, deck_second) = setup_planechase_two_deep(&mut state);

        let execute = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ArrangePlanarDeckTop {
                count: QuantityExpr::Fixed { value: 2 },
                keep_on_top: QuantityExpr::Fixed { value: 1 },
            },
        )
        .sub_ability(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Planeswalk,
        ));
        let resolved = build_resolved_from_def(&execute, ObjectId(100), PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &resolved, &mut events, 0).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ArrangePlanarDeckTopChoice { .. }
        ));
        assert!(matches!(
            state.active_ability_continuation().unwrap().chain.effect,
            Effect::Planeswalk
        ));

        let waiting_for = state.waiting_for.clone();
        handle_resolution_choice(
            &mut state,
            waiting_for,
            GameAction::SelectCards {
                cards: vec![deck_second],
            },
            &mut events,
        )
        .expect("arrange + planeswalk resolves");

        assert_eq!(active_plane(&state), Some(deck_second));
        assert!(state.planar_deck.contains(&deck_top));
    }

    /// CR 608.2c: Terminal `up_to` EffectZoneChoice with zero cards selected must
    /// rebind a fresh empty chain tracked set through the production
    /// `handle_resolution_choice` path so a following TrackedSet consumer cannot
    /// reuse a prior non-empty set. Mid-pause empty publishes stay skipped.
    #[test]
    fn terminal_empty_up_to_effect_zone_choice_rebinds_empty_tracked_set() {
        use crate::types::ability::{
            CastingPermission, Effect, PermissionGrantee, ResolvedAbility,
        };
        use crate::types::game_state::PendingContinuation;
        use crate::types::identifiers::TrackedSetId;
        use crate::types::zones::EtbTapState;

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let eligible = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Eligible Aura".to_string(),
            Zone::Graveyard,
        );
        let stale = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Stale".to_string(),
            Zone::Exile,
        );
        state
            .tracked_object_sets
            .insert(TrackedSetId(1), vec![stale]);
        state.next_tracked_set_id = 2;
        state.chain_tracked_set_id = Some(TrackedSetId(1));

        // Mid-pause empty must not rebind (Storm Herald Aura-host pause).
        publish_effect_zone_choice_tracked_set(
            &mut state,
            EffectKind::ChangeZone,
            Some(Zone::Battlefield),
            &[],
            None,
            true,
        );
        assert_eq!(state.chain_tracked_set_id, Some(TrackedSetId(1)));
        assert_eq!(
            state.tracked_object_sets.get(&TrackedSetId(1)),
            Some(&vec![stale])
        );

        // Continuation consumes the chain tracked set — must observe the fresh
        // empty set from terminal zero-choice, not the stale prior members.
        state.park_ability_continuation(PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::GrantCastingPermission {
                    permission: CastingPermission::Plotted { turn_plotted: 0 },
                    target: TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                    grantee: PermissionGrantee::ObjectOwner,
                },
                vec![],
                source,
                PlayerId(0),
            )),
            &state,
        ));

        let waiting = WaitingFor::EffectZoneChoice {
            prior_choices: Default::default(),
            performed_by: None,
            player: PlayerId(0),
            cards: vec![eligible],
            count: 1,
            min_count: 0,
            up_to: true,
            source_id: source,
            effect_kind: EffectKind::ChangeZone,
            zone: Zone::Graveyard,
            destination: Some(Zone::Battlefield),
            enter_tapped: EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            face_down_profile: None,
            with_entry_effect: None,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            count_param: 0,
            library_position: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            mass_library_order: None,
            is_cost_payment: false,
            enters_modified_if: None,
            duration: None,
            privacy_zones: None,
            entry_withheld: None,
        };
        state.waiting_for = waiting.clone();

        let mut events = Vec::new();
        handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: vec![] },
            &mut events,
        )
        .expect("terminal empty up_to EffectZoneChoice resolves");

        assert_eq!(
            state.chain_tracked_set_id,
            Some(TrackedSetId(2)),
            "production empty up_to path must rebind a fresh chain tracked set"
        );
        assert!(state
            .tracked_object_sets
            .get(&TrackedSetId(2))
            .is_some_and(|objects| objects.is_empty()));
        assert!(
            state
                .objects
                .get(&stale)
                .is_some_and(|obj| obj.casting_permissions.is_empty()),
            "TrackedSet continuation must not grant against the prior non-empty set"
        );
        assert_eq!(
            state.objects.get(&eligible).map(|obj| obj.zone),
            Some(Zone::Graveyard),
            "zero-choice must leave eligible cards unmoved"
        );
    }

    /// CR 608.2c: An up-to `EffectZoneChoice` records whether its instruction
    /// was performed on the stashed continuation, for every effect kind whose
    /// selection is the performance. An empty pick runs an "If you don't"
    /// rider even over an earlier accept-time `true` latch; a non-empty pick
    /// skips it even over the default `false`.
    #[test]
    fn up_to_effect_zone_choice_stamps_optional_effect_performed() {
        let kinds = [
            (EffectKind::ChangeZone, Zone::Graveyard, Some(Zone::Hand)),
            (EffectKind::BounceAll, Zone::Battlefield, Some(Zone::Hand)),
            (EffectKind::Tap, Zone::Battlefield, None),
            (EffectKind::Untap, Zone::Battlefield, None),
            (EffectKind::PutAtLibraryPosition, Zone::Hand, None),
        ];
        for (effect_kind, zone, destination) in kinds {
            for pick in [false, true] {
                let mut state = GameState::new_two_player(42);
                let source = create_object(
                    &mut state,
                    CardId(1),
                    PlayerId(0),
                    "Source".to_string(),
                    Zone::Battlefield,
                );
                let eligible = create_object(
                    &mut state,
                    CardId(2),
                    PlayerId(0),
                    "Eligible".to_string(),
                    zone,
                );
                if effect_kind == EffectKind::Untap {
                    state.objects.get_mut(&eligible).unwrap().tapped = true;
                }
                // "If you don't, gain 1 life." Latch the opposite of the pick
                // so the rider outcome can only come from the stamp.
                let mut rider = ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                )
                .condition(AbilityCondition::Not {
                    condition: Box::new(AbilityCondition::effect_performed()),
                });
                rider.set_optional_effect_performed_recursive(!pick);
                state.park_ability_continuation(PendingContinuation::new(Box::new(rider), &state));
                let waiting = WaitingFor::EffectZoneChoice {
                    prior_choices: Default::default(),
                    performed_by: None,
                    player: PlayerId(0),
                    cards: vec![eligible],
                    count: 1,
                    min_count: 0,
                    up_to: true,
                    source_id: source,
                    effect_kind,
                    zone,
                    destination,
                    enter_tapped: EtbTapState::Unspecified,
                    enter_transformed: false,
                    enters_under_player: None,
                    enters_attacking: false,
                    owner_library: false,
                    track_exiled_by_source: false,
                    face_down_in_exile: crate::types::ability::ExileConcealment::Public,
                    face_down_profile: None,
                    with_entry_effect: None,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    count_param: 0,
                    library_position: None,
                    library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
                    mass_library_order: None,
                    is_cost_payment: false,
                    enters_modified_if: None,
                    duration: None,
                    privacy_zones: None,
                    entry_withheld: None,
                };
                state.waiting_for = waiting.clone();
                let life_before = state.players[0].life;

                let chosen = if pick { vec![eligible] } else { vec![] };
                let mut events = Vec::new();
                handle_resolution_choice(
                    &mut state,
                    waiting,
                    GameAction::SelectCards { cards: chosen },
                    &mut events,
                )
                .unwrap_or_else(|e| panic!("{effect_kind:?} pick={pick}: {e:?}"));

                let expected_gain = if pick { 0 } else { 1 };
                assert_eq!(
                    state.players[0].life - life_before,
                    expected_gain,
                    "{effect_kind:?} pick={pick}: \"If you don't\" rider must read the choice"
                );
            }
        }
    }

    /// CR 608.2c + CR 614.6: the zone choice stamps the action its own
    /// `(effect_kind, destination)` names, and nothing else. A kind that names
    /// no "<verb>ed this way" verb, and a declared destination no such verb
    /// covers, publish membership without provenance; only a destination whose
    /// verb exists records one.
    #[test]
    fn effect_zone_choice_stamps_only_the_action_it_names() {
        use crate::types::ability::ThisWayCause;
        use crate::types::game_state::PendingContinuation;
        use crate::types::identifiers::TrackedSetId;

        /// Publish one selection through the production seam and report the
        /// chain set it bound plus the provenance recorded for that set.
        fn publish(
            effect_kind: EffectKind,
            destination: Option<Zone>,
        ) -> (Vec<ObjectId>, Vec<ThisWayCause>) {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            let member = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Member".to_string(),
                Zone::Battlefield,
            );
            // The publication returns early without a parked continuation, so
            // the membership leg below is the reach guard, not decoration.
            state.park_ability_continuation(PendingContinuation::new(
                Box::new(crate::types::ability::ResolvedAbility::new(
                    crate::types::ability::Effect::GrantCastingPermission {
                        permission: crate::types::ability::CastingPermission::Plotted {
                            turn_plotted: 0,
                        },
                        target: TargetFilter::TrackedSet {
                            id: TrackedSetId(0),
                        },
                        grantee: crate::types::ability::PermissionGrantee::ObjectOwner,
                    },
                    vec![],
                    source,
                    PlayerId(0),
                )),
                &state,
            ));

            publish_effect_zone_choice_tracked_set(
                &mut state,
                effect_kind,
                destination,
                &[member],
                None,
                false,
            );

            let chain = state
                .chain_tracked_set_id
                .expect("the publication binds a chain tracked set");
            let members = state
                .tracked_object_sets
                .get(&chain)
                .cloned()
                .unwrap_or_default();
            let causes = state
                .tracked_set_member_causes
                .get(&chain)
                .map(|by_object| by_object.values().copied().collect())
                .unwrap_or_default();
            (members, causes)
        }

        // A kind that names no "<verb>ed this way" action records nothing.
        for kind in [
            EffectKind::Untap,
            EffectKind::PutAtLibraryPosition,
            EffectKind::CastFromZone,
        ] {
            let (members, causes) = publish(kind, None);
            assert_eq!(members.len(), 1, "{kind:?} must publish its selection");
            assert!(causes.is_empty(), "{kind:?} names no producer action");
        }

        // A DECLARED destination whose zone names no such action records
        // nothing either — the leg the kind axis cannot see.
        let (members, causes) = publish(EffectKind::ChangeZone, Some(Zone::Library));
        assert_eq!(
            members.len(),
            1,
            "a library move must publish its selection"
        );
        assert!(
            causes.is_empty(),
            "a library destination names no \"this way\" action"
        );

        // CR 701.26a: a tap names its own action without a destination (Devout
        // Invocation's "for each creature tapped this way").
        let (members, causes) = publish(EffectKind::Tap, None);
        assert_eq!(members.len(), 1, "a tap must publish its selection");
        assert_eq!(causes, vec![ThisWayCause::Tapped]);

        // CR 701.13a: the same call with a destination whose action exists
        // records it — the live control, so no leg above can pass by the
        // recording path being dead.
        let (members, causes) = publish(EffectKind::ChangeZone, Some(Zone::Exile));
        assert_eq!(members.len(), 1, "an exile must publish its selection");
        assert_eq!(causes, vec![ThisWayCause::Exiled]);
    }

    /// CR 608.2c + CR 614.6: on one chain set fed by two producers carrying
    /// different actions, a count bound to the first producer's action counts
    /// only that producer's members, while a cause-unbound count counts every
    /// member. This refuses a repair that buys its counts by counting
    /// everything, and it reds under a stamper that writes one action for every
    /// member of the merged set.
    #[test]
    fn a_cause_bound_count_reads_only_its_own_producers_members() {
        use crate::types::ability::ThisWayCause;

        let mut state = GameState::new_two_player(42);
        let exiled = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exiled Member".to_string(),
            Zone::Exile,
        );
        let sacrificed = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Sacrificed Member".to_string(),
            Zone::Graveyard,
        );

        // Publish with one action, then extend the SAME chain set through the
        // existing multi-cause publication with a member carrying another.
        let set_id = effects::publish_fresh_tracked_set_with_causes(
            &mut state,
            vec![exiled],
            Some(ThisWayCause::Exiled),
        );
        effects::publish_tracked_set_with_causes(
            &mut state,
            vec![(sacrificed, Some(ThisWayCause::Sacrificed))],
        );
        assert_eq!(
            state.chain_tracked_set_id,
            Some(set_id),
            "the second producer extends the same chain set"
        );

        let members = state
            .tracked_object_sets
            .get(&set_id)
            .expect("the merged set exists");
        let causes = state
            .tracked_set_member_causes
            .get(&set_id)
            .expect("both producers recorded");

        let bound_to_exiled = members
            .iter()
            .filter(|id| causes.get(id) == Some(&ThisWayCause::Exiled))
            .count();

        assert_eq!(
            bound_to_exiled, 1,
            "a count bound to one action reads only that producer's members"
        );
        assert_eq!(
            members.len(),
            2,
            "a cause-unbound count reads every member of the merged set"
        );
    }

    /// CR 608.2c + CR 609.3: a Dig choice owns the missing-referent reason of
    /// the continuation it parks. Keeping a card binds it and clears an older
    /// reason (a stale `ExileTop` would make the "you may" infeasible); keeping
    /// nothing records `Dig`, so the dependent "you may" is not offered. Both
    /// Dig-choice sites are driven: a silent remainder (no kept destination,
    /// `StayInLibrary`) binds synchronously in the handler, and a routed
    /// remainder (no kept destination, or exile) binds in the batch completion.
    #[test]
    fn dig_choice_owns_the_parked_parent_target_missing_reason() {
        use crate::types::ability::DigRestRemainder;

        /// `(kept_destination, rest_destination, rest_remainder)`.
        type Site = (Option<Zone>, Option<Zone>, DigRestRemainder);

        /// With `independent_head`, the rider hangs under an always-feasible
        /// optional head, so the reason the Dig stamps is read off the offer.
        fn run(
            (kept_destination, rest_destination, rest_remainder): Site,
            keep_first: bool,
            prior_reason: Option<ParentTargetMissingReason>,
            independent_head: bool,
        ) -> (GameState, ObjectId) {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            let first = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "First".to_string(),
                Zone::Library,
            );
            let second = create_object(
                &mut state,
                CardId(3),
                PlayerId(0),
                "Second".to_string(),
                Zone::Library,
            );
            let mut rider = ResolvedAbility::new(
                Effect::ChangeZone {
                    actor: crate::types::ability::LibraryInstructionActor::Controller,
                    library_shuffle: Default::default(),
                    origin: None,
                    destination: Zone::Hand,
                    target: TargetFilter::ParentTarget,
                    owner_library: false,
                    enter_transformed: false,
                    enters_under: None,
                    enter_tapped: EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: Vec::new(),
                    conditional_enter_with_counters: Vec::new(),
                    face_down_profile: None,
                    enters_modified_if: None,
                },
                Vec::new(),
                source,
                PlayerId(0),
            );
            rider.optional = true;
            let mut chain = if independent_head {
                let mut head = ResolvedAbility::new(
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                        player: TargetFilter::Controller,
                    },
                    Vec::new(),
                    source,
                    PlayerId(0),
                )
                .sub_ability(rider);
                head.optional = true;
                head
            } else {
                rider
            };
            chain.parent_target_missing_reason = prior_reason;
            state.park_ability_continuation(PendingContinuation::new(Box::new(chain), &state));
            let mut events = Vec::new();
            handle_resolution_choice(
                &mut state,
                WaitingFor::DigChoice {
                    mode: crate::types::game_state::DigChoiceMode::Select,
                    player: PlayerId(0),
                    library_owner: PlayerId(0),
                    cards: vec![first, second],
                    keep_count: 1,
                    public_keep_count: Some(1),
                    up_to: true,
                    selectable_cards: vec![first, second],
                    kept_destination,
                    rest_destination,
                    rest_remainder,
                    rest_split_top_count: None,
                    rest_order: DigRestOrder::Preserve,
                    source_id: Some(source),
                    enter_tapped: false,
                    enters_attacking: false,
                    enter_with_counters: vec![],
                    second_keep: None,
                    prior_kept: vec![],
                    constraint: None,
                    explore_completion: None,
                    entry_withheld: None,
                },
                GameAction::SelectCards {
                    cards: if keep_first { vec![first] } else { Vec::new() },
                },
                &mut events,
            )
            .expect("the Dig choice resolves");
            (state, first)
        }

        for site in [
            // Routed remainder, no kept destination: batch-completion bind.
            (None, Some(Zone::Library), DigRestRemainder::Route),
            // Routed remainder, kept into exile: batch-completion bind.
            (
                Some(Zone::Exile),
                Some(Zone::Library),
                DigRestRemainder::Route,
            ),
            // Silent remainder, no kept destination: synchronous bind.
            (None, None, DigRestRemainder::StayInLibrary),
        ] {
            // A kept card binds and clears the older `ExileTop` reason, so the
            // "you may" on it is offered.
            let (state, first) = run(site, true, Some(ParentTargetMissingReason::ExileTop), false);
            assert!(
                matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. }),
                "{site:?}: the kept card's \"you may\" is offered, got {:?}",
                state.waiting_for
            );
            let frame = state
                .active_optional_effect_frame()
                .expect("the offered rider is parked as the optional-effect frame");
            assert_eq!(frame.ability.parent_target_missing_reason, None);
            assert_eq!(
                frame.ability.targets,
                vec![TargetRef::Object(first)],
                "the offer is about the kept card"
            );

            // Keeping nothing records the Dig reason: no offer is made.
            let (state, _) = run(site, false, None, false);
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { .. }),
                "{site:?}: an empty keep leaves no card to offer, got {:?}",
                state.waiting_for
            );
            assert!(state.active_optional_effect_frame().is_none());

            // The reason itself, read off an always-feasible head's offer.
            let (state, _) = run(site, false, None, true);
            let frame = state
                .active_optional_effect_frame()
                .expect("the independent head is offered");
            assert_eq!(
                frame.ability.parent_target_missing_reason,
                Some(ParentTargetMissingReason::Dig),
                "{site:?}: an empty keep parks the Dig reason"
            );
        }
    }

    /// CR 608.2c + CR 614.1: a mass Dig's batch completion publishes the cards
    /// that actually reached its destination, and stamps the action that move
    /// names. Reverting it to the cause-less publication leaves the side map
    /// absent and the first leg reads zero.
    #[test]
    fn dig_mass_put_all_completion_stamps_the_destination_it_delivered_to() {
        use crate::types::ability::ThisWayCause;
        use crate::types::game_state::BatchCompletion;

        /// Run the completion over one member already settled in `destination`
        /// and report the published membership plus what it recorded.
        fn complete(destination: Zone) -> (usize, Vec<ThisWayCause>) {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            let member = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Delivered".to_string(),
                destination,
            );
            let mut events = Vec::new();
            run_batch_completion(
                &mut state,
                BatchCompletion::DigMassPutAllComplete {
                    player: PlayerId(0),
                    source_id: source,
                    selected: vec![member],
                    destination,
                },
                &mut events,
            );
            let chain = state
                .chain_tracked_set_id
                .expect("the completion binds a chain tracked set");
            let members = state
                .tracked_object_sets
                .get(&chain)
                .map(Vec::len)
                .unwrap_or_default();
            let causes = state
                .tracked_set_member_causes
                .get(&chain)
                .map(|by_object| by_object.values().copied().collect())
                .unwrap_or_default();
            (members, causes)
        }

        // CR 701.13a: the delivered exile records the action that delivered it.
        let (members, causes) = complete(Zone::Exile);
        assert_eq!(members, 1, "the settled card is published");
        assert_eq!(causes, vec![ThisWayCause::Exiled]);

        // A destination whose zone names no such verb records nothing, so the
        // leg above cannot pass by the completion stamping indiscriminately;
        // its membership leg is the reach guard proving the arm ran.
        let (members, causes) = complete(Zone::Library);
        assert_eq!(members, 1, "the settled card is published");
        assert!(
            causes.is_empty(),
            "a library destination names no \"this way\" action"
        );
    }

    /// The symbol-anchor citation rule shipped false twice as prose, each time through a
    /// carve-out only a reviewer could apply. This is the executable form.
    ///
    /// MEASURED, not feared: at `BASE_SHA` this file already carried five line anchors, and four of
    /// them pointed at unrelated code. Each was accurate when it was written.
    /// That is the whole argument for symbol anchors, and it is why the rule needed a gate rather
    /// than a stricter sentence.
    ///
    /// POPULATION IS DISCOVERED, NOT LISTED. The guard walks the crate and enforces on every file
    /// carrying the opt-in marker comment, so a newly enrolling file is covered the moment it opts
    /// in, and a hardcoded list cannot drift out of sync with the class it names.
    /// A whole-crate sweep was measured and rejected as out of scope, not as unnecessary:
    /// `crates/engine/src` carries 216 such anchors across 61 files (`game/engine.rs` alone 29),
    /// ~20x this change. Regenerate that census with:
    ///
    /// ```text
    /// grep -rnoP '[A-Za-z0-9_./-]*[A-Za-z0-9_-]\.rs:[0-9]' crates/engine/src | wc -l
    /// ```
    ///
    /// THE RESIDUAL HOLE, NAMED: a file that adds line-anchored citations WITHOUT the marker is not
    /// covered — opting in is voluntary. This gate keeps the enrolled class honest; it does not
    /// claim the 61 files that never enrolled. Closing that hole means enrolling them, not widening
    /// this assertion.
    ///
    /// Two anchor forms are caught, because both shipped here: the named `<file>.rs:<line>` and the
    /// bare `:<line>` back-reference used once the file has been named earlier in the same block.
    /// A symbol-keyed sweep cannot see the bare form, which is exactly how the first pass
    /// undercounted; sweep by pattern, never from a previous census.
    ///
    /// Production text only, where a file has an inline test module: a test module necessarily
    /// writes such anchors into its own prose and messages.
    #[test]
    fn subsystem_citations_are_symbol_anchored() {
        const MARKER: &str = "engine-citation-gate: symbol anchors only";
        const TEST_MOD: &str = "#[cfg(test)]\nmod tests {";
        // Enrolment floor. Not a list — a non-vacuity guard, so a broken walk or a renamed marker
        // reds instead of passing on an empty population. Raise it when a file joins.
        const ENROLLED_FLOOR: usize = 7;

        // `CR 733.2a` has no colon; `std::vec` no digit; `field:1` and `{"Life":1}` have a name or
        // a quote before the colon. A bare back-reference is recognized only after whitespace, a
        // backtick or `(`, which is how every one of them was actually written.
        fn line_anchored(line: &str) -> bool {
            line.match_indices(':')
                .filter(|(at, _)| line[at + 1..].starts_with(|c: char| c.is_ascii_digit()))
                .any(|(at, _)| match line[..at].chars().next_back() {
                    Some(c) if c.is_alphanumeric() || c == '_' => line[..at]
                        .rsplit(|c: char| !(c.is_alphanumeric() || "._-/".contains(c)))
                        .next()
                        .is_some_and(|word| word.contains('.')),
                    Some(' ' | '\t' | '`' | '(') => true,
                    _ => false,
                })
        }

        fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    rs_files(&path, out);
                } else if path.extension().is_some_and(|x| x == "rs") {
                    out.push(path);
                }
            }
        }

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        rs_files(&root.join("src"), &mut files);
        rs_files(&root.join("tests"), &mut files);
        files.sort();

        let mut enrolled = 0usize;
        let mut offenders: Vec<String> = Vec::new();
        for path in &files {
            let Ok(src) = std::fs::read_to_string(path) else {
                continue;
            };
            if !src.contains(MARKER) {
                continue;
            }
            enrolled += 1;
            let production = src.find(TEST_MOD).map_or(src.as_str(), |at| &src[..at]);
            for (n, line) in production.lines().enumerate() {
                if line_anchored(line) {
                    offenders.push(format!(
                        "{} line {} — {}",
                        path.display(),
                        n + 1,
                        line.trim()
                    ));
                }
            }
        }

        assert!(
            enrolled >= ENROLLED_FLOOR,
            "the citation gate found only {enrolled} enrolled files; it must find at least \
             {ENROLLED_FLOOR}. A gate that discovers nothing passes vacuously — check the marker \
             comment and the crate walk before lowering this floor"
        );
        assert!(
            offenders.is_empty(),
            "an enrolled file cites by line, which the symbol-anchor citation rule forbids: an unrelated \
             edit above the target silently repoints the citation, and four such citations were \
             already stale when this gate was written. Name the symbol or a greppable heading \
             instead.\n{}",
            offenders.join("\n")
        );
    }

    /// A format with a shared library: ten pile cards owned alternately by P0
    /// and P1, all stored in the canonical seat's container.
    fn dandan_pile() -> (GameState, Vec<ObjectId>) {
        let mut state = GameState::new(crate::types::format::FormatConfig::dandan(), 2, 1);
        let pile: Vec<ObjectId> = (0..10u32)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(100 + u64::from(i)),
                    PlayerId((i % 2) as u8),
                    format!("Pile {i}"),
                    Zone::Library,
                )
            })
            .collect();
        assert_eq!(state.players[0].library.len(), 10, "reach: pile built");
        assert!(state.players[1].library.is_empty());
        (state, pile)
    }

    /// The same ten cards with each owner's five in the owner's own library.
    fn standard_libraries() -> (GameState, Vec<ObjectId>) {
        let mut state = GameState::new_two_player(1);
        let pile: Vec<ObjectId> = (0..10u32)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(100 + u64::from(i)),
                    PlayerId((i % 2) as u8),
                    format!("Pile {i}"),
                    Zone::Library,
                )
            })
            .collect();
        assert_eq!(state.players[1].library.len(), 5, "reach: own libraries");
        (state, pile)
    }

    /// CR 401.4: the placement sequence is one pass over the pile. Only Top
    /// placement is delivered in reverse so the first chosen card ends on top;
    /// Bottom and NthFromTop place each card at the requested slot in the chosen
    /// order.
    #[test]
    fn library_placement_sequence_reverses_only_top_placement() {
        let chosen = [ObjectId(11), ObjectId(12), ObjectId(13)];
        assert_eq!(
            effect_zone_library_placement_order(&chosen, &LibraryPosition::Top),
            vec![ObjectId(13), ObjectId(12), ObjectId(11)]
        );
        assert_eq!(
            effect_zone_library_placement_order(&chosen, &LibraryPosition::Bottom),
            chosen.to_vec()
        );
        assert_eq!(
            effect_zone_library_placement_order(&chosen, &LibraryPosition::NthFromTop { n: 3 }),
            chosen.to_vec()
        );
    }

    /// CR 401.4 + CR 400.3 + CR 701.20d: an owner-ordered arrangement is one
    /// replacement-consulting delivery batch. A P1-owned card placed third from
    /// the top of a shared pile lands in the single container, the same card in
    /// separate libraries lands in its owner's, and the within-library
    /// reposition creates no zone-change record.
    #[test]
    fn owner_ordered_batch_places_shared_and_separate_libraries() {
        for shared in [true, false] {
            let (mut state, pile) = if shared {
                dandan_pile()
            } else {
                standard_libraries()
            };
            let p1c = pile[7];
            // CR 400.3: the destination library is the owner's — one shared
            // container in a shared-library format, the owner's own otherwise.
            let holder = if shared { 0 } else { 1 };
            let before: Vec<ObjectId> = state.players[holder].library.iter().copied().collect();
            let mut expected: Vec<ObjectId> =
                before.iter().copied().filter(|id| *id != p1c).collect();
            expected.insert(2, p1c);
            let request =
                crate::game::zone_pipeline::ZoneMoveRequest::effect(p1c, Zone::Library, p1c)
                    .at_library_position(LibraryPosition::NthFromTop { n: 3 });
            let reorder = crate::game::zones::LibraryReorderOperation::begin(&state, &[p1c]);
            let mut events = Vec::new();
            let result = crate::game::zone_pipeline::move_objects_simultaneously_settling_then(
                &mut state,
                vec![request],
                Some(reorder),
                None,
                None,
                &mut events,
            );
            assert!(matches!(
                result,
                crate::game::zone_pipeline::BatchMoveResult::Done
            ));
            let placed: Vec<ObjectId> = state.players[holder].library.iter().copied().collect();
            assert_eq!(placed, expected, "shared={shared}");
            assert!(
                state.zone_changes_this_turn.is_empty(),
                "shared={shared}: a within-library reposition is not a zone change"
            );
        }
    }

    /// CR 115.10a: only a parked UNTARGETED (Resolution-timed)
    /// `TargetOnly` chooser, and the counter-placement continuations, decline the
    /// unchosen-complement forward; a Stack-timed `TargetOnly` wrapper after a
    /// `ChooseFromZone` and an ordinary partition head keep it.
    #[test]
    fn only_untargeted_choosers_and_counter_placements_skip_the_complement_forward() {
        use crate::types::ability::{Effect, QuantityExpr, TargetChoiceTiming, TargetFilter};
        let chain = |effect: Effect, timing: TargetChoiceTiming| {
            let mut chain = ResolvedAbility::new(effect, vec![], ObjectId(1), PlayerId(0));
            chain.target_choice_timing = timing;
            chain
        };
        let target_only = || Effect::TargetOnly {
            target: TargetFilter::Any,
        };

        assert!(
            !continuation_forwards_unchosen_complement(&chain(
                target_only(),
                TargetChoiceTiming::Resolution
            )),
            "the Resolution-timed chooser's pick is the whole choice"
        );
        assert!(
            continuation_forwards_unchosen_complement(&chain(
                target_only(),
                TargetChoiceTiming::Stack
            )),
            "reach: the same effect Stack-timed still forwards the complement"
        );
        assert!(
            continuation_forwards_unchosen_complement(&chain(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                TargetChoiceTiming::Resolution
            )),
            "an ordinary head keeps the forward"
        );
        assert!(!continuation_forwards_unchosen_complement(&chain(
            Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
            },
            TargetChoiceTiming::Resolution
        )));
        // CR 115.10a + CR 608.2d: a resolution-chosen turn-up picks the whole
        // object; unchosen candidates are not "the rest".
        assert!(!continuation_forwards_unchosen_complement(&chain(
            Effect::TurnFaceUp {
                target: TargetFilter::Any,
            },
            TargetChoiceTiming::Resolution
        )));
        // CR 701.20b: a reveal moves nothing, so the unpicked cards are not
        // "the rest".
        assert!(!continuation_forwards_unchosen_complement(&chain(
            Effect::Reveal {
                target: TargetFilter::ParentTarget,
            },
            TargetChoiceTiming::Resolution
        )));
    }
}

#[cfg(test)]
mod random_result_resolution_context_tests {
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0};
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, CoinFlipRun, DieResultBranch, EffectError, TargetFilter,
    };
    use crate::types::game_state::{
        GameRng, PersistedGameState, ResolvingTriggerContext, StackEntry, StackEntryKind,
    };
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;
    use crate::types::zones::EtbTapState;

    #[derive(Clone, Copy, Debug)]
    enum Boundary {
        Coin,
        DieKeep,
        DieDrain,
    }

    fn empty() -> ResolvingTriggerContext {
        ResolvingTriggerContext {
            event: None,
            events: vec![],
            match_count: None,
            damage_total: None,
            die_result: None,
        }
    }

    fn install(state: &mut GameState, context: &ResolvingTriggerContext) {
        state.current_trigger_event = context.event.clone();
        state.current_trigger_events = context.events.clone();
        state.current_trigger_match_count = context.match_count;
        state.die_result_this_resolution = context.die_result;
    }

    fn assert_scope(state: &GameState, context: &ResolvingTriggerContext) {
        assert_eq!(state.current_trigger_event, context.event);
        assert_eq!(state.current_trigger_events, context.events);
        assert_eq!(state.current_trigger_match_count, context.match_count);
    }

    fn move_between(origin: Zone, destination: Zone) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(origin),
                destination,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )
    }

    fn move_successor() -> AbilityDefinition {
        let mut branch = move_between(Zone::Graveyard, Zone::Battlefield);
        branch.sub_ability = Some(Box::new(move_between(Zone::Battlefield, Zone::Hand)));
        branch
    }

    fn gain(value: i32) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value },
                player: TargetFilter::Controller,
            },
        )
    }

    // Typed ownership-boundary fixtures, not organically delivered trigger
    // ancestry. Real resolvers create every prompt; the public Murder/Thumb
    // regressions separately prove producer capture and event delivery.
    fn fixture(
        boundary: Boundary,
        branch: AbilityDefinition,
    ) -> (
        GameState,
        ObjectId,
        ResolvingTriggerContext,
        ResolvingTriggerContext,
    ) {
        fixture_with_child(boundary, branch, None)
    }

    fn fixture_with_child(
        boundary: Boundary,
        branch: AbilityDefinition,
        first: Option<AbilityDefinition>,
    ) -> (
        GameState,
        ObjectId,
        ResolvingTriggerContext,
        ResolvingTriggerContext,
    ) {
        let coin_child = first.is_some();
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Context owner", 2, 2).id();
        scenario.with_cards_in_hand(P0, &["Discard", "Spare"]);
        if matches!(boundary, Boundary::Coin) || coin_child {
            scenario.add_artifact_from_oracle(
                P0,
                "Krark's Thumb",
                "If you would flip a coin, instead flip two coins and ignore one.",
            );
        }
        if matches!(boundary, Boundary::DieKeep) {
            scenario.add_enchantment_from_oracle(P0, "Barbarian Class", "If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.");
        }
        let mut state = scenario.build().state().clone();
        let mut events = vec![];
        zones::move_to_zone(&mut state, source, Zone::Exile, &mut events);
        let foreign = events.iter().find(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == source)).unwrap().clone();
        zones::move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
        let provenance = crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source],
        );
        events.clear();
        zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut events);
        let departure = events.iter().find(|event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == source)).unwrap().clone();
        let owned = ResolvingTriggerContext {
            event: Some(departure.clone()),
            events: vec![departure],
            match_count: Some(3),
            damage_total: None,
            die_result: None,
        };
        let ambient = ResolvingTriggerContext {
            event: Some(foreign.clone()),
            events: vec![foreign],
            match_count: Some(17),
            damage_total: None,
            die_result: Some(79),
        };
        let mut carrier = ResolvedAbility::new(Effect::NoOp, vec![], source, P0);
        carrier.set_trigger_source_recursive(provenance);
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(900),
            source_id: source,
            controller: P0,
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(carrier),
                condition: None,
                trigger_event: owned.event.clone(),
                description: None,
                source_name: String::new(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        state.resolving_trigger_firing = Some(crate::types::identifiers::TriggerFiring::Ordinary);
        install(&mut state, &owned);
        let sentinel = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1000 },
                player: TargetFilter::Controller,
            },
            vec![],
            source,
            P0,
        );
        state.park_ability_continuation(PendingContinuation::new(Box::new(sentinel), &state));
        let effect = match boundary {
            Boundary::Coin => Effect::FlipCoins {
                flips: CoinFlipRun::Exactly {
                    count: QuantityExpr::Fixed { value: 1 },
                    call: Default::default(),
                },
                win_effect: Some(Box::new(branch)),
                lose_effect: None,
                flipper: TargetFilter::Controller,
            },
            Boundary::DieKeep => Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 1,
                modifier: None,
                results: vec![DieResultBranch {
                    min: 1,
                    max: 1,
                    effect: Box::new(branch),
                }],
            },
            Boundary::DieDrain => Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 2,
                modifier: None,
                results: vec![
                    DieResultBranch {
                        min: 1,
                        max: 1,
                        effect: Box::new(first.unwrap_or_else(|| {
                            AbilityDefinition::new(
                                AbilityKind::Spell,
                                Effect::DiscardCard {
                                    count: 1,
                                    target: TargetFilter::Controller,
                                },
                            )
                        })),
                    },
                    DieResultBranch {
                        min: 2,
                        max: 2,
                        effect: Box::new(branch),
                    },
                ],
            },
        };
        if matches!(boundary, Boundary::DieDrain) {
            // First two natural d2s are 1,2; no pre-roll replacement pause.
            let seed = (0..1000)
                .find(|&seed| {
                    use rand::Rng;
                    let mut rng = GameRng::seed_from_u64(seed);
                    rng.draw(RandomDraw::Outcome).random_range(1..=2_u8) == 1
                        && rng.draw(RandomDraw::Outcome).random_range(1..=2_u8) == 2
                })
                .unwrap();
            state.rng = GameRng::seed_from_u64(seed);
        }
        let mut ability = ResolvedAbility::new(effect, vec![], source, P0);
        crate::game::ability_utils::materialize_coin_branches(&mut ability);
        match boundary {
            Boundary::Coin => {
                effects::flip_coin::resolve(&mut state, &ability, &mut vec![]).unwrap()
            }
            Boundary::DieKeep | Boundary::DieDrain => {
                effects::roll_die::resolve(&mut state, &ability, &mut vec![]).unwrap()
            }
        }
        match boundary {
            Boundary::Coin => assert!(matches!(
                state.waiting_for,
                WaitingFor::CoinFlipKeepChoice { player: P0, .. }
            )),
            Boundary::DieKeep => assert!(matches!(
                state.waiting_for,
                WaitingFor::DieKeepChoice { player: P0, .. }
            )),
            Boundary::DieDrain => {
                assert!(if coin_child {
                    matches!(
                        state.waiting_for,
                        WaitingFor::CoinFlipKeepChoice { player: P0, .. }
                    )
                } else {
                    matches!(
                        state.waiting_for,
                        WaitingFor::DiscardChoice { player: P0, .. }
                    )
                });
                if coin_child {
                    let child = state.take_active_coin_flip_frame().unwrap().unwrap();
                    assert_eq!(
                        state.resolution_stack.active_die_roll().unwrap().next_index,
                        1
                    );
                    state.push_coin_flip_frame(child);
                } else {
                    assert_eq!(
                        state.resolution_stack.active_die_roll().unwrap().next_index,
                        1
                    );
                }
            }
        }
        state.resolution_stack.validate(&state.waiting_for).unwrap();
        (state, source, owned, ambient)
    }

    fn set_owned(
        state: &mut GameState,
        boundary: Boundary,
        context: Option<ResolvingTriggerContext>,
    ) {
        match boundary {
            Boundary::Coin => state.active_coin_flip_frame_mut().unwrap().trigger_context = context,
            Boundary::DieKeep | Boundary::DieDrain => {
                let mut pending = state.take_active_die_roll_frame().unwrap().unwrap();
                pending.trigger_context = context;
                state.push_die_roll_frame(pending);
            }
        }
    }

    fn resume(
        state: &mut GameState,
        boundary: Boundary,
        events: &mut Vec<GameEvent>,
    ) -> Result<(), EngineError> {
        if matches!(boundary, Boundary::DieDrain) {
            state.waiting_for = WaitingFor::Priority { player: P0 };
            effects::roll_die::drain_active_die_roll(state, events);
            return Ok(());
        }
        let action = match boundary {
            Boundary::Coin => {
                // A fixture-local keep handler may select a win independently
                // of RNG: the public baseline tests require mixed real coins.
                let WaitingFor::CoinFlipKeepChoice { sets, .. } = &mut state.waiting_for else {
                    unreachable!()
                };
                sets[0][0] = CoinFlipResult::Won;
                GameAction::SelectCoinFlips {
                    keep_indices: vec![0],
                }
            }
            Boundary::DieKeep => GameAction::SelectDieRolls {
                ignore_indices: vec![0],
            },
            Boundary::DieDrain => unreachable!(),
        };
        handle_resolution_choice(state, state.waiting_for.clone(), action, events).map(|_| ())
    }

    #[test]
    fn owned_empty_nonempty_and_legacy_random_resolution_scopes() {
        for boundary in [Boundary::Coin, Boundary::DieKeep, Boundary::DieDrain] {
            for mode in ["empty", "own", "foreign", "legacy"] {
                for restore in [0, 1, 2] {
                    let (mut state, source, owned, foreign) = fixture(boundary, move_successor());
                    let context = match mode {
                        "empty" => Some(empty()),
                        "own" => Some(owned.clone()),
                        "foreign" => Some(foreign.clone()),
                        "legacy" => None,
                        _ => unreachable!(),
                    };
                    set_owned(&mut state, boundary, context.clone());
                    // Owned-empty faces a genuine matching departure temptation;
                    // owned-B faces an earlier, distinguishable same-source A.
                    let mut ambient = if mode == "own" {
                        foreign
                    } else {
                        owned.clone()
                    };
                    ambient.match_count = Some(41);
                    ambient.die_result = Some(79);
                    if restore == 1 {
                        state =
                            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
                    } else if restore == 2 {
                        state = serde_json::from_slice::<PersistedGameState>(
                            &serde_json::to_vec(&PersistedGameState::capture(state)).unwrap(),
                        )
                        .unwrap()
                        .into_game_state()
                        .unwrap();
                    }
                    state.resolution_stack.validate(&state.waiting_for).unwrap();
                    let retained = match boundary {
                        Boundary::Coin => &state.active_coin_flip_frame().unwrap().trigger_context,
                        Boundary::DieKeep | Boundary::DieDrain => {
                            &state
                                .resolution_stack
                                .active_die_roll()
                                .unwrap()
                                .trigger_context
                        }
                    };
                    assert_eq!(
                        retained, &context,
                        "{boundary:?}, {mode}, restore={restore}"
                    );
                    install(&mut state, &ambient);
                    assert!(state.current_trigger_event.is_some());
                    assert!(!state.current_trigger_events.is_empty());
                    assert_ne!(state.current_trigger_match_count, owned.match_count);
                    let mut events = vec![];
                    resume(&mut state, boundary, &mut events).unwrap();
                    assert_scope(&state, &ambient);
                    // CR 400.7e + CR 400.7j: the event-dependent second move
                    // distinguishes an owning scope from foreign/empty input.
                    // None deliberately retains historical no-push behavior.
                    assert_eq!(
                        state.objects[&source].zone,
                        if matches!(mode, "own" | "legacy") {
                            Zone::Hand
                        } else {
                            Zone::Battlefield
                        },
                        "{boundary:?}, {mode}, restore={restore}"
                    );
                    let destinations: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            GameEvent::ZoneChanged { object_id, to, .. }
                                if *object_id == source =>
                            {
                                Some(*to)
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        destinations,
                        if matches!(mode, "own" | "legacy") {
                            vec![Zone::Battlefield, Zone::Hand]
                        } else {
                            vec![Zone::Battlefield]
                        }
                    );
                    assert!(state.resolution_stack.is_empty());
                    let before = state.players[0].life;
                    state.die_result_this_resolution = None;
                    let consumer = ResolvedAbility::new(
                        Effect::GainLife {
                            amount: QuantityExpr::Ref {
                                qty: QuantityRef::EventContextAmount,
                            },
                            player: TargetFilter::Controller,
                        },
                        vec![],
                        source,
                        P0,
                    );
                    effects::resolve_ability_chain(&mut state, &consumer, &mut vec![], 0).unwrap();
                    assert_eq!(state.players[0].life, before + 41);
                }
            }
        }
    }

    #[test]
    fn nested_coin_answer_drains_the_outer_die_under_its_own_resolution_scope() {
        for outer in ["empty", "own", "legacy"] {
            for restore in [false, true] {
                let child = AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::FlipCoins {
                        flips: CoinFlipRun::Exactly {
                            count: QuantityExpr::Fixed { value: 1 },
                            call: Default::default(),
                        },
                        win_effect: Some(Box::new(gain(2))),
                        lose_effect: Some(Box::new(gain(2))),
                        flipper: TargetFilter::Controller,
                    },
                );
                let (mut state, source, own, foreign) =
                    fixture_with_child(Boundary::DieDrain, move_successor(), Some(child));
                // A genuine mid-loop AfterChild die beneath the one active coin
                // owner. Change only fixture authority, never nesting structure.
                let coin = state.take_active_coin_flip_frame().unwrap().unwrap();
                set_owned(
                    &mut state,
                    Boundary::DieDrain,
                    match outer {
                        "empty" => Some(empty()),
                        "own" => Some(own.clone()),
                        "legacy" => None,
                        _ => unreachable!(),
                    },
                );
                let mut coin = coin;
                coin.trigger_context = Some(if outer == "own" {
                    foreign.clone()
                } else {
                    own.clone()
                });
                state.push_coin_flip_frame(coin);
                state.resolution_stack.validate(&state.waiting_for).unwrap();
                if restore {
                    state = serde_json::from_slice::<PersistedGameState>(
                        &serde_json::to_vec(&PersistedGameState::capture(state)).unwrap(),
                    )
                    .unwrap()
                    .into_game_state()
                    .unwrap();
                }
                let ambient = ResolvingTriggerContext {
                    match_count: Some(53),
                    damage_total: None,
                    die_result: Some(79),
                    ..foreign
                };
                install(&mut state, &ambient);
                let before = state.players[0].life;
                resume(&mut state, Boundary::Coin, &mut vec![]).unwrap();
                assert_scope(&state, &ambient);
                assert_eq!(state.players[0].life, before + 1002);
                assert_eq!(
                    state.objects[&source].zone,
                    if outer == "empty" {
                        Zone::Battlefield
                    } else {
                        Zone::Hand
                    },
                    "outer={outer}, restored={restore}"
                );
                assert!(state.resolution_stack.is_empty());
                state.resolution_stack.validate(&state.waiting_for).unwrap();
            }
        }
    }

    #[test]
    fn coin_resolution_cleanup_preserves_a_direct_die_childs_scalar() {
        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 2 },
                sides: 1,
                modifier: None,
                results: vec![DieResultBranch {
                    min: 1,
                    max: 1,
                    effect: Box::new(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::DiscardCard {
                            count: 1,
                            target: TargetFilter::Controller,
                        },
                    )),
                }],
            },
        );
        let (mut state, _, _, ambient) = fixture(Boundary::Coin, branch);
        install(&mut state, &ambient);
        resume(&mut state, Boundary::Coin, &mut vec![]).unwrap();
        assert_scope(&state, &ambient);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DiscardChoice { .. }
        ));
        assert_eq!(state.die_result_this_resolution, Some(1));
        assert_eq!(
            state.resolution_stack.active_die_roll().unwrap().next_index,
            1
        );
        state.resolution_stack.validate(&state.waiting_for).unwrap();
    }

    /// Composed fixture: no printed card has this coin/continuation/context shape.
    /// Box of Free-Range Goblins and Boing! anchor the die payload; Krark's Thumb
    /// supplies the real keep prompt, answered through its production choice handler.
    #[test]
    fn coin_keep_continuation_drain_preserves_its_settled_die_result() {
        let (mut state, source, _, mut ambient) = fixture(Boundary::Coin, gain(2));
        let coin = state.take_active_coin_flip_frame().unwrap().unwrap();
        *state
            .active_ability_continuation_frame_mut()
            .unwrap()
            .pending
            .chain = ResolvedAbility::new(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 1,
                modifier: None,
                results: vec![DieResultBranch {
                    min: 1,
                    max: 1,
                    effect: Box::new(gain(1)),
                }],
            },
            vec![],
            source,
            P0,
        );
        state.push_coin_flip_frame(coin);
        ambient.die_result = Some(11);
        install(&mut state, &ambient);
        let before = state.players[0].life;
        let mut events = vec![];

        resume(&mut state, Boundary::Coin, &mut events).unwrap();

        assert_eq!(state.players[0].life, before + 3);
        // CR 706.2 + CR 608.2c: the post-modifier result of a die settled by the coin's
        // drain survives context restoration for the continuation.
        assert_eq!(state.die_result_this_resolution, Some(1));
        assert_scope(&state, &ambient);
        assert!(state.resolution_stack.is_empty());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        state.resolution_stack.validate(&state.waiting_for).unwrap();
    }

    /// Composed split-context control. Line Cutter/Command Performance anchor the
    /// Attraction tail; Krark's Thumb supplies the public keep prompt.
    #[test]
    fn public_coin_keep_attraction_tail_does_not_publish_a_die_result() {
        public_coin_keep_nonwriter_or_clear_tail(
            Effect::RollToVisitAttractions,
            EffectKind::RollToVisitAttractions,
        );
    }

    /// Composed engine fail-safe: no printed card rolls a zero-sided die.
    #[test]
    fn public_coin_keep_prevented_die_tail_publishes_an_explicit_clear() {
        public_coin_keep_nonwriter_or_clear_tail(
            Effect::RollDie {
                count: QuantityExpr::Fixed { value: 1 },
                sides: 0,
                modifier: None,
                results: vec![],
            },
            EffectKind::RollDie,
        );
    }

    fn public_coin_keep_nonwriter_or_clear_tail(effect: Effect, completion: EffectKind) {
        let (mut state, source, _, mut ambient) = fixture(Boundary::Coin, gain(2));
        if completion == EffectKind::RollToVisitAttractions {
            let attraction = zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(2),
                P0,
                "Context Attraction".into(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&attraction)
                .unwrap()
                .attraction_lights = vec![6];
        }
        let coin = state.take_active_coin_flip_frame().unwrap().unwrap();
        let frame = state.active_ability_continuation_frame_mut().unwrap();
        *frame.pending.chain = ResolvedAbility::new(effect, vec![], source, P0);
        frame.pending.trigger_context.as_mut().unwrap().die_result = Some(7);
        state.push_coin_flip_frame(coin);
        let WaitingFor::CoinFlipKeepChoice { player, sets, .. } = &mut state.waiting_for else {
            panic!("Krark's Thumb must create the keep prompt");
        };
        assert_eq!(*player, P0);
        assert_eq!(sets.iter().map(Vec::len).collect::<Vec<_>>(), [2]);
        sets[0][0] = CoinFlipResult::Won;
        ambient.die_result = Some(11);
        install(&mut state, &ambient);
        // Both the scalar and synchronous authority are cleared at public ingress.
        state.die_result_publication = Some(Some(89));
        let before = state.players[0].life;
        let mut runner = GameRunner::from_state(state);
        let result = runner
            .act(GameAction::SelectCoinFlips {
                keep_indices: vec![0],
            })
            .unwrap();
        let state = runner.state();

        assert_eq!(state.players[0].life, before + 2);
        if completion == EffectKind::RollDie {
            assert!(result.events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::RollDie, source_id, .. }
                    if *source_id == source
            )));
            assert!(!result.events.iter().any(|event| matches!(
                event,
                GameEvent::DieRolled {
                    result: Some(_),
                    ..
                }
            )));
            assert_eq!(state.die_result_publication, Some(None));
        } else {
            assert!(result.events.iter().any(|event| matches!(
                event,
                GameEvent::DieRolled {
                    result: Some(_),
                    ..
                }
            )));
            assert!(result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::AttractionsRolledToVisit { .. })));
            assert_eq!(state.die_result_publication, None);
        }
        // The honest public expectation is post-ingress None, not pre-action 11.
        assert_eq!(state.die_result_this_resolution, None);
        assert_scope(state, &ambient);
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        assert!(state.resolving_stack_entry.is_none());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(matches!(
            result.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        state.resolution_stack.validate(&state.waiting_for).unwrap();
    }

    #[test]
    fn random_resolution_repark_retains_empty_owned_and_legacy_authority() {
        for boundary in [Boundary::Coin, Boundary::DieKeep, Boundary::DieDrain] {
            for mode in ["empty", "own", "legacy"] {
                let branch = if matches!(boundary, Boundary::Coin) {
                    gain(1)
                } else {
                    AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::DiscardCard {
                            count: 1,
                            target: TargetFilter::Controller,
                        },
                    )
                };
                let (mut state, _, own, ambient) = fixture(boundary, branch);
                let context = match mode {
                    "empty" => Some(empty()),
                    "own" => Some(own),
                    "legacy" => None,
                    _ => unreachable!(),
                };
                set_owned(&mut state, boundary, context.clone());
                if matches!(boundary, Boundary::Coin) {
                    state.active_coin_flip_frame_mut().unwrap().kind =
                        crate::types::resolution::PendingCoinFlipKind::Exactly { remaining: 1 };
                }
                install(&mut state, &ambient);
                resume(&mut state, boundary, &mut vec![]).unwrap();
                assert_scope(&state, &ambient);
                let reparks = match boundary {
                    Boundary::Coin => &state.active_coin_flip_frame().unwrap().trigger_context,
                    Boundary::DieKeep | Boundary::DieDrain => {
                        &state
                            .resolution_stack
                            .active_die_roll()
                            .unwrap()
                            .trigger_context
                    }
                };
                assert_eq!(reparks, &context, "{boundary:?}, {mode}");
                state.resolution_stack.validate(&state.waiting_for).unwrap();
            }
        }
    }

    #[test]
    fn propagated_random_resolution_errors_restore_all_caller_channels() {
        std::thread::Builder::new().stack_size(256 * 1024 * 1024).spawn(|| {
            for boundary in [Boundary::Coin, Boundary::DieKeep, Boundary::DieDrain] {
                for owned_empty in [false, true] {
                    for links in [2, 22] {
                        for entry_publication in [None, Some(None), Some(Some(83))] {
                        let mut branch = gain(1);
                        for _ in 0..links {
                            let mut parent = gain(1);
                            parent.sub_ability = Some(Box::new(branch));
                            branch = parent;
                        }
                        // The coin itself does not publish: reach a real die writer
                        // before the fallible chain so rollback authority is observable.
                        if matches!(boundary, Boundary::Coin) {
                            branch = AbilityDefinition::new(AbilityKind::Spell, Effect::RollDie {
                                count: QuantityExpr::Fixed { value: 1 },
                                sides: 1,
                                modifier: None,
                                results: vec![DieResultBranch { min: 1, max: 1, effect: Box::new(branch) }],
                            });
                        }
                        let (mut state, source, owned, ambient) = fixture(boundary, branch);
                        set_owned(&mut state, boundary, Some(if owned_empty { empty() } else { owned }));
                        install(&mut state, &ambient);
                        state.die_result_publication = entry_publication;
                        assert_scope(&state, &ambient);
                        assert!(state.current_trigger_event.is_some());
                        let before = state.players[0].life;
                        if matches!(boundary, Boundary::DieDrain) && links == 22 {
                            let mut exact = state.clone();
                            let pending = exact.take_active_die_roll_frame().unwrap().unwrap();
                            let ignored = pending.forced_ignored.clone();
                            crate::game::triggers::push_resolving_trigger_context(&mut exact, pending.trigger_context.as_ref().unwrap());
                            assert_eq!(effects::roll_die::resume_after_ignore(&mut exact, pending, ignored, &mut vec![], None), Err(EffectError::ChainTooDeep));
                        }
                        let mut events = vec![];
                        let result = resume(&mut state, boundary, &mut events);
                        if links == 22 {
                            if !matches!(boundary, Boundary::DieDrain) {
                                assert!(matches!(&result, Err(EngineError::InvalidAction(message)) if message == &EffectError::ChainTooDeep.to_string()), "{result:?}");
                            }
                            assert!(state.players[0].life > before, "the error is reached inside the child chain");
                            assert!(state.players[0].life < before + 1000, "sentinel parent must not drain on error");
                            assert_eq!(state.die_result_this_resolution, Some(79));
                            assert_eq!(state.die_result_publication, entry_publication);
                            assert!(events.iter().any(|event| matches!(
                                event, GameEvent::DieRolled { result: Some(_), .. }
                            )), "the failed child published before reaching its error");
                            assert!(!events.iter().any(|event| matches!(event, GameEvent::EffectResolved { kind: EffectKind::RollDie, .. })));
                        } else {
                            result.unwrap();
                            assert_eq!(state.players[0].life, before + 1003);
                            let child_result = if matches!(boundary, Boundary::DieDrain) { 3 } else { 1 };
                            assert_eq!(state.die_result_publication, Some(Some(child_result)));
                            assert!(state.resolution_stack.is_empty());
                        }
                        assert_scope(&state, &ambient);
                        state.die_result_this_resolution = None;
                        let consumer = ResolvedAbility::new(Effect::GainLife {
                            amount: QuantityExpr::Ref { qty: QuantityRef::EventContextAmount },
                            player: TargetFilter::Controller,
                        }, vec![], source, P0);
                        let before_consumer = state.players[0].life;
                        effects::resolve_ability_chain(&mut state, &consumer, &mut vec![], 0).unwrap();
                        assert_eq!(state.players[0].life, before_consumer + 17);
                        }
                    }
                }
            }
        }).unwrap().join().unwrap();
    }

    /// The library cards `A`, `B`, `C` and the hand card `H` of a legacy restore.
    struct LegacyArrangementCards {
        a: ObjectId,
        b: ObjectId,
        c: ObjectId,
        hand: ObjectId,
        /// A's and B's incarnations as staged, before the restore.
        staged_incarnations: [u64; 2],
    }

    /// Stage the exact record the base build parked for a mixed-origin owner
    /// arrangement — its `move_objects_simultaneously_then` call queued only the
    /// non-library member and serialized the library-origin set on the
    /// completion, with no reorder carrier — round-trip it through a persisted
    /// save, and drain the restored batch.
    ///
    /// Library `[A, B, C]` (all three revealed), hand card `H`; `chosen(cards)`
    /// is the owner's submitted order over `{A, B, H}`.
    fn restore_and_drain_legacy_arrangement(
        library_position: LibraryPosition,
        chosen: impl Fn(&LegacyArrangementCards) -> Vec<ObjectId>,
    ) -> (GameState, Vec<GameEvent>, LegacyArrangementCards) {
        use crate::types::game_state::{
            BatchCompletion, PendingBatchDeliveries, PersistedGameState, ZoneDeliveryExileTracking,
        };

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Arrangement source".to_string(),
            Zone::Battlefield,
        );
        let library_card = |state: &mut GameState, card: u64, name: &str| {
            create_object(
                state,
                CardId(card),
                PlayerId(0),
                name.to_string(),
                Zone::Library,
            )
        };
        let a = library_card(&mut state, 2, "Library A");
        let b = library_card(&mut state, 3, "Library B");
        let cards = LegacyArrangementCards {
            a,
            b,
            c: library_card(&mut state, 4, "Library C"),
            hand: create_object(
                &mut state,
                CardId(5),
                PlayerId(0),
                "Hand Card".to_string(),
                Zone::Hand,
            ),
            staged_incarnations: [state.objects[&a].incarnation, state.objects[&b].incarnation],
        };
        state.library_of_mut(PlayerId(0)).clear();
        for card in [cards.a, cards.b, cards.c] {
            state.library_of_mut(PlayerId(0)).push_back(card);
            state.revealed_cards.insert(card);
        }
        let logical_zone_change_group = crate::game::triggers::allocate_logical_zone_change_group(
            &mut state,
            &crate::types::game_state::ZoneChangeAnnouncement::all(&[cards.hand], Zone::Library),
        );
        state.push_batch_delivery(PendingBatchDeliveries {
            component_delivery_parent: None,
            staged: None,
            logical_zone_change_group,
            paused_current: None,
            remaining: vec![cards.hand],
            destination: Zone::Library,
            source_id: Some(source),
            enter_tapped: EtbTapState::Unspecified,
            exile_tracking: ZoneDeliveryExileTracking::None,
            library_placement: Some(library_position.clone()),
            completion: Some(BatchCompletion::EffectZonePutAtLibraryPositionComplete {
                player: PlayerId(0),
                source_id: source,
                chosen: chosen(&cards),
                library_origin: vec![cards.a, cards.b],
                library_position,
            }),
            replacement_applied: Default::default(),
            requests: Vec::new(),
            attempted: vec![cards.hand],
            zone_change_record_start: 0,
            deferred_events: Vec::new(),
            library_reorder: None,
            pre_entry_battlefield: None,
        });

        let saved = serde_json::to_string(&PersistedGameState::capture(state))
            .expect("legacy pending arrangement saves");
        assert!(
            !saved.contains("library_reorder"),
            "the legacy shape predates the reorder carrier"
        );
        let mut restored = serde_json::from_str::<PersistedGameState>(&saved)
            .expect("legacy pending arrangement decodes")
            .into_game_state()
            .expect("legacy pending arrangement restores");

        let mut events = Vec::new();
        crate::game::zone_pipeline::drain_pending_batch_deliveries(&mut restored, &mut events);
        (restored, events, cards)
    }

    /// The outcome every restored legacy arrangement must reach: the exact
    /// chosen library, no shuffle, one completion, back to priority, and every
    /// library-origin member a new unrevealed object (CR 701.20d). `C` was not
    /// placed, so it stays revealed exactly when the arrangement left it in its
    /// slot.
    fn assert_legacy_arrangement_settled(
        state: &GameState,
        events: &[GameEvent],
        cards: &LegacyArrangementCards,
        expected_library: &[ObjectId],
        c_keeps_its_slot: bool,
    ) {
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            expected_library,
            "every selected member must occupy the complete chosen order"
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: crate::types::events::PlayerActionKind::ShuffledLibrary,
                    ..
                } | GameEvent::EffectResolved {
                    kind: EffectKind::Shuffle,
                    ..
                }
            )),
            "repositioning legacy library members must not shuffle"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::PutAtLibraryPosition,
                        ..
                    }
                ))
                .count(),
            1,
            "the restored completion must run exactly once"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player } if player == PlayerId(0)
        ));
        assert!(state.active_batch_delivery().is_none());
        for ((id, label), staged) in [(cards.a, "A"), (cards.b, "B")]
            .into_iter()
            .zip(cards.staged_incarnations)
        {
            assert_eq!(
                state.objects[&id].incarnation,
                staged + 1,
                "library-origin member {label} becomes exactly one new object"
            );
            assert!(
                !state.revealed_cards.contains(&id),
                "library-origin member {label} stops being revealed"
            );
        }
        assert_eq!(
            state.revealed_cards.contains(&cards.c),
            c_keeps_its_slot,
            "C was not placed: it is reordered only if the arrangement moved it"
        );
    }

    /// CR 401.4 + CR 400.3 + CR 608.2c: A completion parked by the base build
    /// queued only the selected non-library members and serialized the
    /// library-origin set for its tail to reposition. Restoring that shape must
    /// settle the complete chosen arrangement and run the completion once.
    ///
    /// Top is the counterexample to one-card replay: library `[A, B, C]`, top
    /// order `[A, B, H]`. The restored delivery puts H on top (`[H, A, B, C]`);
    /// moving B then A to their indices yields `[A, H, B, C]`, leaving H off its
    /// chosen slot. The settled arrangement is `[A, B, H, C]`.
    #[test]
    fn restored_legacy_top_arrangement_settles_the_exact_chosen_order() {
        let (state, events, cards) =
            restore_and_drain_legacy_arrangement(LibraryPosition::Top, |cards| {
                vec![cards.a, cards.b, cards.hand]
            });
        assert_legacy_arrangement_settled(
            &state,
            &events,
            &cards,
            &[cards.a, cards.b, cards.hand, cards.c],
            true,
        );
    }

    /// The bottom sibling: `[A, H, B]` on the bottom of `[A, B, C]` settles as
    /// `[C, A, H, B]`, which moves C as well.
    #[test]
    fn restored_legacy_bottom_arrangement_settles_the_exact_chosen_order() {
        let (state, events, cards) =
            restore_and_drain_legacy_arrangement(LibraryPosition::Bottom, |cards| {
                vec![cards.a, cards.hand, cards.b]
            });
        assert_legacy_arrangement_settled(
            &state,
            &events,
            &cards,
            &[cards.c, cards.a, cards.hand, cards.b],
            false,
        );
    }

    /// The Nth-from-top sibling: `[A, B, H]` second from the top of `[A, B, C]`
    /// settles as `[A, H, B, C]` — the same image the restored H delivery
    /// already produced. The arrangement still reorders A and B (CR 701.20d), so
    /// an unchanged image must not skip their retirement.
    #[test]
    fn restored_legacy_nth_from_top_arrangement_settles_the_exact_chosen_order() {
        let (state, events, cards) =
            restore_and_drain_legacy_arrangement(LibraryPosition::NthFromTop { n: 2 }, |cards| {
                vec![cards.a, cards.b, cards.hand]
            });
        assert_legacy_arrangement_settled(
            &state,
            &events,
            &cards,
            &[cards.a, cards.hand, cards.b, cards.c],
            true,
        );
    }
}
