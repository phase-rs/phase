use crate::game::object_reads::Reader;
use crate::types::ability::{InstructionResultDeclaration, ReturnResultId};
use crate::types::game_state::{InstructionResult, ReturnResultOccurrenceId};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::game::engine_replacement::CopyEntryResumption;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::GameObject;
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::play_trace::AnswerOptionality;
use crate::game::replacement::{self, ReplacementResult};
use crate::types::ability::{
    AbilityDefinition, AbilityKind, AbilityTag, ChooseOneOfKind, CounterMoveSelection,
    CounterRemovalScope, CounterTransferMode, DelayedTriggerCondition, DelayedTriggerKind,
    Duration, Effect, EffectError, EffectKind, EventCounterReproductionCount, PlayerFilter,
    QuantityExpr, ResolvedAbility, TargetChoiceTiming, TargetFilter, TargetRef,
};
#[cfg(test)]
use crate::types::counter::parse_counter_type;
use crate::types::counter::{CounterMatch, CounterType};
use crate::types::display_only::DisplayOnly;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    BattlefieldDepartureSourceContext, CounterAddedRecord, CounterCostChoice, CounterMoveChoice,
    CounterRemovalBudget, CounterRemovalResponse, DelayedTrigger, GameState,
    PendingCounterAddition, PendingCounterAdditionQueue, PendingCounterMove,
    PendingCounterMoveQueue, PendingCounterPostAction, PendingCounterRemoval,
    PendingCounterRemovalInFlight, PendingCounterRemovalQueue, PendingEffectResolutionEvent,
    PendingEffectResolved, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef, TrackedSetId};
use crate::types::player::{PlayerCounterKind, PlayerId};
use crate::types::proposed_event::{
    CounterCause, CounterMoveStage, CounterPlacement, LoyaltyCostRoot, ProposedEvent,
};
use crate::types::resolution::{ChildStackDepth, FrameGate, ResolutionFrame};
use crate::types::resolved_commands::{
    ResolvedObjectCounterCommand, ResolvedObjectCounterEdit,
    ResolvedObjectCounterReplayInvariantError,
};
use crate::types::zones::Zone;

/// CR 306.5c + CR 310.4c: After mutating the counter map, re-derive the
/// `obj.loyalty` / `obj.defense` field so the counter count and the cached
/// characteristic stay in lockstep. Either field is re-derived from the counter
/// map alone: this function consults no zone, while CR 306.5a / CR 310.4a give
/// the printed value off the battlefield — the half the `c` subrules do not
/// speak to.
///
/// Regenerate the sites deriving these fields from the counter map with
/// `grep -rnP '\.(loyalty|defense)\s*=\s*Some\((\s*$|\w*counters)' crates/engine/src`.
/// They include `apply_card_face_to_object`, which derives both on the
/// rehydration path and does consult the zone, battlefield-guarding its
/// re-derivation on the printed-value ground its own annotation gives.
///
/// Other counter types (P1P1, M1M1, Stun, Lore, Generic) don't project into
/// a dedicated field — their effects flow through layer 7c (P/T) or are
/// evaluated directly from the counter map at read time.
fn sync_derived_from_counters(obj: &mut GameObject, counter_type: &CounterType) {
    match counter_type {
        // CR 306.5c: A planeswalker's loyalty equals the number of loyalty counters on it.
        CounterType::Loyalty => {
            obj.set_loyalty(Some(
                obj.counters(Reader::Bookkeeping)
                    .get(&CounterType::Loyalty)
                    .copied()
                    .unwrap_or(0),
            ));
        }
        // CR 310.4c: A battle's defense equals the number of defense counters on it.
        CounterType::Defense => {
            obj.set_defense(Some(
                obj.counters(Reader::Bookkeeping)
                    .get(&CounterType::Defense)
                    .copied()
                    .unwrap_or(0),
            ));
        }
        // CR 702.62a + CR 702.63a: Time counters live only in the counter map
        // (read by the suspend upkeep / vanishing triggers) — no derived field.
        // CR 702.32a: Fade counters likewise live only in the counter map (read
        // by the Fading upkeep removal / sacrifice triggers) — no derived field.
        // CR 702.24a: Age counters likewise live only in the counter map (read
        // by the cumulative-upkeep trigger to scale the cost) — no derived field.
        CounterType::Plus1Plus1
        | CounterType::Minus1Minus1
        | CounterType::PowerToughness { .. }
        | CounterType::Stun
        | CounterType::Lore
        | CounterType::Time
        | CounterType::Fade
        | CounterType::Age
        | CounterType::Shield
        | CounterType::Finality
        | CounterType::Keyword(_)
        | CounterType::Generic(_) => {}
    }
}

/// The replacement-aware result of previewing a counter addition.
///
/// This is intentionally an engine-internal decision fact rather than wire
/// state: callers use it while evaluating a currently-bound action, so it must
/// not be serialized or retained across object-incarnation changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterAdditionPreview {
    /// The proposed count reaches the object unchanged.
    Applied { count: u32 },
    /// A replacement effect prevents the counter addition.
    Prevented,
    /// Replacement ordering or an optional replacement needs this player's choice.
    ChoiceRequired { player: PlayerId },
    /// Replacement effects change the proposed counter count.
    Transformed { count: u32 },
    /// A replacement rewrites the counter event into a different event class.
    ///
    /// The tactical preview cannot claim that the requested counter was added,
    /// so consumers must handle this explicitly rather than treating it as an
    /// absent preview.
    Unsupported,
}

impl CounterAdditionPreview {
    /// CR 614.17b: object-counter sibling of
    /// `PlayerCounterAdditionPreview::is_prohibited`, which owns the partition's
    /// prose. `ChoiceRequired` here means what this enum's own variant doc already
    /// says — "Replacement ordering or an optional replacement needs this player's
    /// choice" — and is deliberately NOT a prohibition.
    pub fn is_prohibited(self) -> bool {
        matches!(self, CounterAdditionPreview::Prevented)
    }
}

/// Preview an object-counter addition through the real replacement pipeline.
///
/// Returns `None` when `target` no longer identifies the same object
/// incarnation. The replacement pipeline operates only on an isolated clone,
/// so a tactical caller cannot add pending choices, events, or counters to the
/// live game state.
///
/// CR 122.1 + CR 614.1: Counter placement is subject to applicable
/// replacement effects before the event happens.
pub fn preview_counter_addition(
    state: &GameState,
    actor: PlayerId,
    target: ObjectIncarnationRef,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
) -> Option<CounterAdditionPreview> {
    let object = state.objects.get(&target.object_id)?;
    if ObjectIncarnationRef::from_object(object) != target {
        return None;
    }
    if count == 0 {
        return Some(CounterAdditionPreview::Applied { count });
    }

    let proposed = ProposedEvent::AddCounter {
        placement: CounterPlacement::Object {
            actor,
            object_id: target.object_id,
            counter_type,
            cause,
            ability_tag: None,
        },
        count,
        applied: HashSet::new(),
    };
    let mut preview_state = state.clone();
    let mut events = Vec::new();

    match replacement::replace_event(&mut preview_state, proposed, &mut events) {
        ReplacementResult::Execute(ProposedEvent::AddCounter {
            count: resulting_count,
            ..
        }) if resulting_count == count => Some(CounterAdditionPreview::Applied {
            count: resulting_count,
        }),
        ReplacementResult::Execute(ProposedEvent::AddCounter {
            count: resulting_count,
            ..
        }) => Some(CounterAdditionPreview::Transformed {
            count: resulting_count,
        }),
        // A replacement may redirect the event into a different event class.
        // The counter-placement fact is explicitly unsupported rather than
        // absent, so conservative tactical consumers cannot mistake it for a
        // non-matching ability shape or stale object reference.
        ReplacementResult::Execute(_) => Some(CounterAdditionPreview::Unsupported),
        ReplacementResult::Prevented => Some(CounterAdditionPreview::Prevented),
        ReplacementResult::NeedsChoice(player) => {
            Some(CounterAdditionPreview::ChoiceRequired { player })
        }
    }
}

/// CR 614.1: Add a counter to an object through the replacement pipeline.
///
/// Single authority for counter additions. Handles Vorinclex/Doubling-Season
/// class doubling (CR 614.1a), prevention, and replacement effects. Used by:
/// - effect resolution (resolve_add)
/// - turn-based actions (Saga lore counters at precombat main phase)
/// - CR 614.1c ETB counters (routed through `apply_etb_counters`)
/// - loyalty-ability cost payment (CR 606.4) for positive loyalty amounts
/// - damage redirection to battles (CR 120.3h) — reversed via the remove path
pub fn add_counter_with_replacement(
    state: &mut GameState,
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
    events: &mut Vec<GameEvent>,
) -> bool {
    !matches!(
        place_counter_addition(state, actor, object_id, counter_type, count, cause, events),
        CounterAdditionOutcome::Paused
    )
}

pub(crate) enum CounterAdditionOutcome {
    Settled,
    Prevented,
    Paused,
}

pub(crate) fn place_counter_addition(
    state: &mut GameState,
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
    events: &mut Vec<GameEvent>,
) -> CounterAdditionOutcome {
    place_counter_addition_with_receipt(
        state,
        actor,
        object_id,
        counter_type,
        count,
        cause,
        None,
        events,
    )
    .0
}

/// CR 118.3 + CR 122.1: put a cost's counters on the permanent they were chosen for.
pub(crate) fn place_cost_counters(
    state: &mut GameState,
    player: PlayerId,
    recipient: ObjectId,
    counter_type: CounterType,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> CounterAdditionOutcome {
    place_counter_addition(
        state,
        player,
        recipient,
        counter_type,
        count,
        // CR 614.16: paying a cost is neither a resolving effect nor a replacement.
        CounterCause::Other,
        events,
    )
}

/// CR 614.17b: whether `player` can put these counters on `recipient` to pay a
/// cost. A player can't choose to pay a cost that includes an event that can't
/// happen (Solemnity: "Counters can't be put on artifacts, creatures,
/// enchantments, or lands.").
pub(crate) fn cost_counters_can_be_put(
    state: &GameState,
    player: PlayerId,
    recipient: ObjectId,
    counter_type: CounterType,
    count: u32,
) -> bool {
    state.objects.get(&recipient).is_some_and(|object| {
        preview_counter_addition(
            state,
            player,
            ObjectIncarnationRef::from_object(object),
            counter_type,
            count,
            CounterCause::Other,
        )
        .is_some_and(|preview| !preview.is_prohibited())
    })
}

/// CR 118.3 + CR 122.1 + CR 702.26b: the permanents `player` can put `leg`'s
/// counters on: those they control that exist, match the cost, and can have the
/// counters put on them. Each candidate previews the placement on a copy of the
/// state, so they are found one at a time.
pub(crate) fn counter_cost_recipients<'a>(
    state: &'a GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    leg: crate::types::ability::CountersOnChosenPermanentCost<'a>,
) -> impl Iterator<Item = ObjectId> + 'a {
    let ctx = FilterContext::from_source_with_controller(source, player)
        .with_granting_object(granting_object);
    state.battlefield.iter().copied().filter(move |&id| {
        state
            .objects
            .get(&id)
            .is_some_and(|object| object.controller == player && object.is_phased_in_permanent())
            && matches_target_filter(state, id, leg.filter, &ctx)
            && cost_counters_can_be_put(state, player, id, leg.counter_type.clone(), leg.count)
    })
}

// Keep the receipt window strictly inside the replacement boundary. A
// replacement's own nested instructions may have added unrelated counters.
pub(crate) fn commit_counter_placement(
    state: &mut GameState,
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> Option<ObjectId> {
    let start = events.len();
    apply_counter_addition(state, actor, object_id, counter_type, count, events);
    events[start..].iter().find_map(super::counter_recipient)
}

#[allow(clippy::too_many_arguments)]
fn place_counter_addition_with_receipt(
    state: &mut GameState,
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
    ability_tag: Option<AbilityTag>,
    events: &mut Vec<GameEvent>,
) -> (CounterAdditionOutcome, Option<ObjectId>) {
    if count == 0 {
        return (CounterAdditionOutcome::Settled, None);
    }
    // CR 614.1c + CR 122.6a: an entrant whose entry has been decided but has not
    // yet committed is in `liminal_entries` and in no zone at all, so there is no
    // object here to put a counter on. Counters aimed at one belong to its ENTRY:
    // hand them to the entry so the commit places them as it enters, through the
    // entry's own CR 614.1a replacement pass. Placing them here instead would
    // silently drop them (`apply_counter_addition` finds no object), which is what
    // made a token copy of a CR 702.104a Tribute creature enter with no counters
    // even after its opponent paid.
    //
    // The redirect is safe against itself: the commit removes the liminal entry
    // BEFORE it inserts the object and re-enters this function for those counters,
    // so the second pass takes the ordinary live-object path below.
    //
    // CR 702.43a: the liminal-entry redirect drops the origin; unreachable for keyword-triggered placements, whose target is a battlefield artifact creature.
    if state.schedule_entry_counters(object_id, counter_type.clone(), count) {
        return (CounterAdditionOutcome::Settled, None);
    }
    let proposed = ProposedEvent::AddCounter {
        placement: CounterPlacement::Object {
            actor,
            object_id,
            counter_type,
            cause,
            ability_tag,
        },
        count,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if let ProposedEvent::AddCounter {
                placement:
                    CounterPlacement::Object {
                        actor,
                        object_id,
                        counter_type,
                        ..
                    },
                count,
                ..
            } = event
            {
                let receipt =
                    commit_counter_placement(state, actor, object_id, counter_type, count, events);
                return (CounterAdditionOutcome::Settled, receipt);
            }
            (CounterAdditionOutcome::Settled, None)
        }
        ReplacementResult::Prevented => (CounterAdditionOutcome::Prevented, None),
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            (CounterAdditionOutcome::Paused, None)
        }
    }
}

/// CR 122.1 + CR 614.1 + CR 616.1: place `count` `counter_type` counters on each
/// of `recipients`, then run `post_action`.
///
/// Returns `true` when the whole batch landed inline AND the post-action ran to
/// completion. Returns `false` when either paused: a replacement consult parks
/// the remaining additions and `post_action` on the counter-addition queue and
/// `drain_pending_counter_additions` runs the tail once the batch settles; or
/// the post-action itself parked its own continuation, in which case NOTHING is
/// re-parked here — the post-action owns its resumption (the same contract
/// `apply_object_counter_addition`'s `false` carries).
///
/// This is the generic "counter batch, then typed work" primitive; it exists
/// so callers outside this module compose it instead of reaching for the
/// private `object_counter_addition` / `apply_object_counter_addition` pair.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_object_counters_then(
    state: &mut GameState,
    actor: PlayerId,
    recipients: &[ObjectId],
    counter_type: &CounterType,
    count: u32,
    cause: CounterCause,
    kind: EffectKind,
    source_id: ObjectId,
    post_action: PendingCounterPostAction,
    events: &mut Vec<GameEvent>,
) -> bool {
    // CR 608.2c: the completion carries the SAME post-action so a pause mid-batch
    // resumes it once every addition has landed. `Suppress`: the sacrifice this
    // post-action runs already pushes its own terminal `EffectResolved` (see the
    // dispatch arm below and `V-F1h-E`); emitting a second one here would be an
    // observable duplicate on the paused path.
    let completion = PendingEffectResolved::with_post_actions_without_effect(
        kind,
        source_id,
        vec![post_action.clone()],
    );
    let additions: Vec<PendingCounterAddition> = recipients
        .iter()
        .map(|&object_id| {
            object_counter_addition(actor, object_id, counter_type.clone(), count, cause, None)
        })
        .collect();
    for (index, addition) in additions.iter().cloned().enumerate() {
        if !apply_object_counter_addition(state, addition, events) {
            stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
            return false;
        }
    }
    apply_pending_counter_post_action(state, post_action, events)
}

/// CR 701.34a + CR 608.2c: re-enter the producing instruction's set before
/// publishing a placement, even if another instruction published during a pause.
pub(crate) fn publish_proliferate_receipt(
    state: &mut GameState,
    referent_set: Option<TrackedSetId>,
    receipt: Option<ObjectId>,
) {
    if let (Some(set), Some(id)) = (referent_set, receipt) {
        state.chain_tracked_set_id = Some(set);
        super::publish_tracked_set(state, vec![id]);
    }
}

pub(super) fn apply_counter_addition_plan_item(
    state: &mut GameState,
    addition: PendingCounterAddition,
    referent_set: Option<TrackedSetId>,
    events: &mut Vec<GameEvent>,
) -> bool {
    match addition {
        PendingCounterAddition::Object {
            actor,
            object_id,
            counter_type,
            count,
            cause,
            ability_tag,
        } => {
            let (outcome, receipt) = place_counter_addition_with_receipt(
                state,
                actor,
                object_id,
                counter_type,
                count,
                cause,
                ability_tag,
                events,
            );
            publish_proliferate_receipt(state, referent_set, receipt);
            !matches!(outcome, CounterAdditionOutcome::Paused)
        }
        PendingCounterAddition::Player {
            actor,
            player_id,
            counter_kind,
            count,
            cause,
        } => {
            super::player_counter::add_player_counter_with_replacement(
                state,
                actor,
                player_id,
                counter_kind,
                count,
                cause,
                events,
            ) != super::player_counter::PlayerCounterAdditionOutcome::NeedsChoice
        }
        PendingCounterAddition::Energy {
            actor,
            player_id,
            count,
            cause,
        } => super::energy::add_energy_with_replacement(
            state, actor, player_id, count, cause, events,
        ),
    }
}

pub(crate) fn stash_pending_counter_additions(
    state: &mut GameState,
    remaining: Vec<PendingCounterAddition>,
    completion: PendingEffectResolved,
) {
    state.push_counter_additions(PendingCounterAdditionQueue {
        remaining,
        completion: Some(completion),
    });
}

pub(crate) fn stash_pending_counter_completion(
    state: &mut GameState,
    kind: EffectKind,
    source_id: ObjectId,
) {
    stash_pending_counter_additions(
        state,
        Vec::new(),
        PendingEffectResolved::new(kind, source_id),
    );
}

pub(crate) fn stash_pending_counter_completion_with_actions(
    state: &mut GameState,
    kind: EffectKind,
    source_id: ObjectId,
    post_actions: Vec<PendingCounterPostAction>,
) {
    stash_pending_counter_additions(
        state,
        Vec::new(),
        PendingEffectResolved::with_post_actions(kind, source_id, post_actions),
    );
}

pub(crate) fn stash_pending_counter_post_actions(
    state: &mut GameState,
    kind: EffectKind,
    source_id: ObjectId,
    post_actions: Vec<PendingCounterPostAction>,
) {
    stash_pending_counter_additions(
        state,
        Vec::new(),
        PendingEffectResolved::with_post_actions_without_effect(kind, source_id, post_actions),
    );
}

/// CR 608.2c: park `completion` as the parent of the complete child stack a
/// producer raised after recording `child_stack_start`, or as the active frame
/// when it raised none. Whatever the producer's pause installed — a
/// direct-choice owner, a post-replacement drain, a counter queue — keeps the
/// top and finishes first; the completion runs once that child stack drains.
pub(crate) fn park_pending_counter_completion_at_child_boundary(
    state: &mut GameState,
    completion: PendingEffectResolved,
    child_stack_start: ChildStackDepth,
) {
    let queue = PendingCounterAdditionQueue {
        remaining: Vec::new(),
        completion: Some(completion),
    };
    match state
        .resolution_stack
        .capture_child_boundary()
        .cmp(&child_stack_start)
    {
        std::cmp::Ordering::Less => {
            panic!("a paused producer removed a parent frame before its completion was parked")
        }
        std::cmp::Ordering::Equal => state.push_counter_additions(queue),
        std::cmp::Ordering::Greater => state
            .resolution_stack
            .insert_parent_at_child_boundary(
                ResolutionFrame::CounterAdditions(queue),
                child_stack_start,
            )
            .expect("a counter completion must be inserted below its complete child stack"),
    }
}

/// CR 608.2c + CR 614.12a: an entry continuation that re-paused can leave
/// an exhausted carrier over its copy-batch owner. Once that entry resumes,
/// retire only carriers with no remaining work before publishing or draining
/// the owner, whether the optional entry replacement was accepted or declined.
pub(crate) fn retire_exhausted_counter_additions(state: &mut GameState) {
    while state.active_counter_additions().is_some_and(|queue| {
        queue.remaining.is_empty()
            && queue
                .completion
                .as_ref()
                .is_some_and(|completion| completion.is_noop())
    }) {
        let _ = state
            .take_active_counter_additions()
            .expect("an exhausted entry carrier owns the active frame");
    }
}

/// CR 614.1a + CR 608.2c: The active counter frame holds the rest of a
/// compound CreateToken event behind one batch's pause.
pub(crate) fn parked_token_event_delivery_is_ready(state: &GameState) -> bool {
    state.active_counter_additions().is_some_and(|queue| {
        queue.remaining.is_empty()
            && queue.completion.as_ref().is_some_and(|completion| {
                matches!(
                    completion.post_actions.first(),
                    Some(PendingCounterPostAction::ContinueTokenEventDelivery { .. })
                )
            })
    })
}

/// CR 608.2c: Resume the queued creation after the paused batch's final entry
/// has been handed off. Returns `false` when delivery paused again.
pub(crate) fn resume_parked_token_event_delivery(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> bool {
    if !parked_token_event_delivery_is_ready(state) {
        return true;
    }
    drain_pending_counter_additions(state, events);
    matches!(state.waiting_for, WaitingFor::Priority { .. })
}

pub(crate) fn append_pending_counter_post_actions(
    state: &mut GameState,
    post_actions: Vec<PendingCounterPostAction>,
) {
    if post_actions.is_empty() {
        return;
    }
    if let Some(completion) = state
        .active_counter_additions_mut()
        .and_then(|queue| queue.completion.as_mut())
    {
        completion.post_actions.extend(post_actions);
    }
}

fn object_counter_addition(
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
    ability_tag: Option<AbilityTag>,
) -> PendingCounterAddition {
    PendingCounterAddition::Object {
        actor,
        object_id,
        counter_type,
        count,
        cause,
        ability_tag,
    }
}

fn apply_object_counter_addition(
    state: &mut GameState,
    addition: PendingCounterAddition,
    events: &mut Vec<GameEvent>,
) -> bool {
    let PendingCounterAddition::Object {
        actor,
        object_id,
        counter_type,
        count,
        cause,
        ability_tag,
    } = addition
    else {
        return true;
    };
    !matches!(
        place_counter_addition_with_receipt(
            state,
            actor,
            object_id,
            counter_type,
            count,
            cause,
            ability_tag,
            events,
        )
        .0,
        CounterAdditionOutcome::Paused
    )
}

fn merge_pending_counter_completion_after_nested_pause(
    state: &mut GameState,
    completion: PendingEffectResolved,
) {
    let Some(queue) = state.active_counter_additions_mut() else {
        park_counter_completion_outside_active_direct_choice(state, completion);
        return;
    };

    let Some(nested_completion) = queue.completion.as_mut() else {
        queue.completion = Some(completion);
        return;
    };

    nested_completion
        .post_actions
        .extend(completion.post_actions);
    match completion.resolution_event {
        PendingEffectResolutionEvent::Emit => {
            nested_completion
                .post_actions
                .push(PendingCounterPostAction::EmitEffectResolved {
                    kind: completion.kind,
                    source_id: completion.source_id,
                });
        }
        PendingEffectResolutionEvent::Suppress => {}
    }
    if let Some(action) = completion.player_action {
        nested_completion
            .post_actions
            .push(PendingCounterPostAction::RecordPlayerAction {
                player_id: action.player_id,
                action: action.action,
            });
    }
}

/// CR 608.2c + CR 616.1: Park a completion that outlived a paused post-action
/// when no counter-additions queue is active to absorb it.
///
/// The default is unchanged — push the completion as the active inner frame.
/// The one exception is a pause that installed a direct-choice owner (a fresh
/// `ProliferateChoice`, say). That owner must stay at the stack top until its
/// action handler consumes it — `ResolutionStack::validate` rejects a buried
/// direct-choice owner — so pushing on top of it would corrupt the stack exactly
/// the way issue #7384 did. There the completion becomes the owner's PARENT
/// instead and runs once the owner is consumed, preserving the instruction
/// order; and when it owes nothing at all it is dropped rather than parked, so
/// no empty frame is installed above a live prompt.
///
/// Note that a completion parked as a parent is no longer the ACTIVE queue, so a
/// later `append_pending_counter_post_actions` would not find it. No such
/// appender is reachable while a direct-choice prompt is live, and the ordering
/// caveat on `ContinueProliferateActions` records the condition that would
/// change that.
fn park_counter_completion_outside_active_direct_choice(
    state: &mut GameState,
    completion: PendingEffectResolved,
) {
    let active_owns_prompt = state
        .resolution_stack
        .last()
        .is_some_and(|frame| matches!(frame.gate(), FrameGate::DirectChoice(_)));
    if !active_owns_prompt {
        // Every non-direct-choice pause keeps its historical shape, including
        // the empty placeholder frame that a later
        // `append_pending_counter_post_actions` may still land work on.
        stash_pending_counter_additions(state, Vec::new(), completion);
        return;
    }
    if completion.is_noop() {
        return;
    }
    let queue = PendingCounterAdditionQueue {
        remaining: Vec::new(),
        completion: Some(completion),
    };
    if state
        .insert_counter_additions_parent_of_active(queue)
        .is_err()
    {
        // Unreachable from a valid stack: the guard above proves an active child
        // exists, and inserting BELOW the top leaves the top — and so the prompt
        // gate — untouched. The insert validates a CLONE and assigns only on
        // success, so a failure leaves both stack and journal untouched.
        //
        // A failure therefore means the stack was ALREADY invalid, and the two
        // recoveries are not symmetric. Pushing the queue instead would stack an
        // owner above a live prompt, adding a SECOND validate violation to a
        // stack that already has one; dropping the completion forfeits its
        // terminal event but leaves the stack no worse than it was found. The
        // drop is the deliberate choice: compounding stack corruption is what
        // makes this class unrecoverable, and panicking is the very failure mode
        // #7384 reported.
        debug_assert!(
            false,
            "inserting a counter-additions parent below a direct-choice owner must validate"
        );
    }
}

/// CR 614.1c + CR 122.6 + CR 614.5: all entry contributions of one kind
/// form one placement, so a counter replacement gets one opportunity.
pub(crate) fn coalesce_entry_counters(
    counters: impl IntoIterator<Item = (CounterType, u32)>,
) -> Vec<(CounterType, u32)> {
    let mut merged: Vec<(CounterType, u32)> = Vec::new();
    for (counter_type, count) in counters {
        if count == 0 {
            continue;
        }
        if let Some((_, total)) = merged.iter_mut().find(|(kind, _)| *kind == counter_type) {
            *total = total.saturating_add(count);
        } else {
            merged.push((counter_type, count));
        }
    }
    merged
}

fn ready_copy_entry_completion(
    queue: &PendingCounterAdditionQueue,
) -> Option<ObjectIncarnationRef> {
    if !queue.remaining.is_empty() {
        return None;
    }
    match queue.completion.as_ref()?.post_actions.first()? {
        PendingCounterPostAction::FinishCopyTargetChoiceEntry { entrant, .. } => Some(*entrant),
        _ => None,
    }
}

/// CR 608.2f + CR 614.5 (F1): append `events` to a paused simultaneous
/// multi-seat token clause's reunited span. Early-returns unless the clause
/// record is installed; callers pass the slice that belongs to the clause
/// (the installing action passes its clause window, later actions pass whole
/// buffers). Consumers dedup the overlapping feeds.
pub(crate) fn feed_simultaneous_token_clause(state: &mut GameState, events: &[GameEvent]) {
    let Some(record) = state.pending_simultaneous_token_clause.as_mut() else {
        return;
    };
    record.accumulated.extend(events.iter().cloned());
}

/// CR 608.2f + CR 614.5 (F1): entry/exit feeds around the counter drain so a
/// paused token clause captures each seat's committed entry events however the
/// drain exits — stash+return, merge+return, incomplete-remaining return,
/// while-exhaustion falloff, or a no-active-frame call.
pub(crate) fn drain_pending_counter_additions(state: &mut GameState, events: &mut Vec<GameEvent>) {
    feed_simultaneous_token_clause(state, events);
    drain_pending_counter_additions_inner(state, events);
    feed_simultaneous_token_clause(state, events);
}

fn drain_pending_counter_additions_inner(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // Leave a ready fallible action resident without cloning or re-parking it.
    while let Some(mut queue) = state
        .active_counter_additions()
        .filter(|queue| ready_copy_entry_completion(queue).is_none())
        .cloned()
    {
        // CR 614.12a + CR 608.2c: The active batch still owes its liminal
        // entry. Its terminal resumes the compound event after that entry.
        if parked_token_event_delivery_is_ready(state)
            && crate::game::engine_replacement::liminal_token_entry_resume_is_pending(state)
        {
            return;
        }
        let Some(next) = queue.remaining.first().cloned() else {
            state
                .take_active_counter_additions()
                .expect("settled counter-additions queue must own the active frame")
                .expect("settled counter-additions frame must exist");
            if let Some(PendingEffectResolved {
                kind,
                source_id,
                resolution_event,
                mut post_actions,
                player_action,
            }) = queue.completion.take()
            {
                while let Some(action) = post_actions.first().cloned() {
                    // The boolean effects layer cannot propagate entry replay's
                    // EngineError. Leave this action at the head for the
                    // result-aware engine boundary, including when earlier
                    // post-actions ran before it.
                    if matches!(
                        action,
                        PendingCounterPostAction::FinishCopyTargetChoiceEntry { .. }
                    ) {
                        stash_pending_counter_additions(
                            state,
                            Vec::new(),
                            PendingEffectResolved {
                                kind,
                                source_id,
                                resolution_event,
                                post_actions,
                                player_action,
                            },
                        );
                        return;
                    }
                    post_actions.remove(0);
                    // CR 608.2c: the rest of a token event owes this completion's
                    // terminal event, so a further pause parks both together, below
                    // the choice the pause raised.
                    let action = match action {
                        PendingCounterPostAction::ContinueTokenEventDelivery { delivery }
                            if kind == EffectKind::Token
                                && source_id == delivery.source_id
                                && post_actions.is_empty()
                                && player_action.is_none() =>
                        {
                            if !super::token::continue_token_event_delivery(
                                state,
                                *delivery,
                                resolution_event,
                                events,
                            ) {
                                return;
                            }
                            continue;
                        }
                        action => action,
                    };
                    if !apply_pending_counter_post_action(state, action, events) {
                        merge_pending_counter_completion_after_nested_pause(
                            state,
                            PendingEffectResolved {
                                kind,
                                source_id,
                                resolution_event,
                                post_actions,
                                player_action,
                            },
                        );
                        return;
                    }
                }
                match resolution_event {
                    PendingEffectResolutionEvent::Emit => {
                        events.push(GameEvent::EffectResolved {
                            kind,
                            source_id,
                            subject: None,
                        });
                    }
                    PendingEffectResolutionEvent::Suppress => {}
                }
                if let Some(action) = player_action {
                    events.push(GameEvent::PlayerPerformedAction {
                        player_id: action.player_id,
                        action: action.action,
                        look_count: None,
                        scry_bottom_count: None,
                        scry_top_count: None,
                    });
                }
            }
            continue;
        };
        queue.remaining.remove(0);
        let referent_set = queue
            .completion
            .as_ref()
            .and_then(PendingEffectResolved::proliferate_referent_set);
        state
            .replace_active_counter_additions(queue)
            .expect("re-parked counter-additions queue must own the active frame");
        let completed = apply_counter_addition_plan_item(state, next, referent_set, events);
        if !completed {
            return;
        }
    }
}

/// CR 614.12 + CR 616.1: whether the active counter frame has settled every
/// addition and owes only a fallible copy-entry tail for the engine boundary.
pub(crate) fn copy_entry_completion_is_ready(state: &GameState) -> bool {
    state
        .active_counter_additions()
        .and_then(ready_copy_entry_completion)
        .is_some()
}

/// CR 614.12 + CR 616.1: consume fallible copy-entry tails at the engine boundary.
/// Each iteration consumes a head action. Ordinary drains stop before it;
/// popping the frame before replay exposes its real parent and prevents repeats.
pub(crate) fn resume_copy_target_entry_completions(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), crate::game::engine::EngineError> {
    // Nothing is drained until this function has consumed a tail. Once it has,
    // `drain_pending_counter_additions` runs over whatever counter frame is on
    // top: the remainder the tail left behind, or an exposed parent counter
    // frame. The latter is benign because the due-root check above runs first
    // and the ordinary drains would take the same frame anyway. A frame this
    // function never reached belongs to the ordinary drains, which also defer to
    // a due counter-cost root; draining it first would reorder the boundary for
    // every card, not just copy entries.
    let mut consumed_tail = false;
    while matches!(state.waiting_for, WaitingFor::Priority { .. }) {
        if state.counter_cost_root_is_due() {
            return Ok(());
        }
        if consumed_tail {
            drain_pending_counter_additions(state, events);
            if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
                return Ok(());
            }
        }
        let Some(entrant) = state
            .active_counter_additions()
            .and_then(ready_copy_entry_completion)
        else {
            return Ok(());
        };
        let mut completion = state
            .take_active_counter_additions()
            .ok()
            .flatten()
            .and_then(|mut queue| queue.completion.take())
            .ok_or_else(|| {
                crate::game::engine::EngineError::InvalidAction(
                    "Copy entry completion lost its counter frame".to_string(),
                )
            })?;
        let PendingCounterPostAction::FinishCopyTargetChoiceEntry { resume_stage, .. } =
            completion.post_actions.remove(0)
        else {
            unreachable!("ready copy-entry head was checked")
        };
        match crate::game::engine_replacement::resume_copy_target_choice_entry(
            state,
            entrant,
            resume_stage,
            events,
        )? {
            CopyEntryResumption::Paused => {
                if !completion.is_noop() {
                    merge_pending_counter_completion_after_nested_pause(state, completion);
                }
                return Ok(());
            }
            CopyEntryResumption::Completed => {}
        }
        consumed_tail = true;
        // Emit the completion event only AFTER its post-actions. A non-noop
        // remainder is drained on the next iteration; no empty frame survives.
        if completion.is_noop() {
            continue;
        }
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            stash_pending_counter_additions(state, Vec::new(), completion);
        } else {
            // CR 608.2c + CR 616.1: the tail's deferred-event replay can raise a
            // parent continuation's prompt and still return `Completed`. A plain
            // push would bury a direct-choice owner under this remainder, so
            // park it the way the paused branch does and stop; the remainder
            // runs once the prompt is consumed.
            merge_pending_counter_completion_after_nested_pause(state, completion);
            return Ok(());
        }
    }
    Ok(())
}

fn apply_pending_counter_post_action(
    state: &mut GameState,
    action: PendingCounterPostAction,
    events: &mut Vec<GameEvent>,
) -> bool {
    match action {
        PendingCounterPostAction::FinalizeOutsideGameCardEntry {
            object_id,
            source_id,
            name,
        } => {
            crate::game::zone_pipeline::finalize_outside_game_card_entry(
                state,
                Some((object_id, name)),
                source_id,
                events,
            );
            true
        }
        PendingCounterPostAction::EmitEffectResolved { kind, source_id } => {
            events.push(GameEvent::EffectResolved {
                kind,
                source_id,
                subject: None,
            });
            true
        }
        PendingCounterPostAction::RecordPlayerAction { player_id, action } => {
            events.push(GameEvent::PlayerPerformedAction {
                player_id,
                action,
                look_count: None,
                scry_bottom_count: None,
                scry_top_count: None,
            });
            true
        }
        // CR 701.34a: The interrupted proliferate action is now complete —
        // publish it and drive whatever actions the effect still owes. Returns
        // `false` when another `ProliferateChoice` is open; the completion this
        // ran from is empty by construction, so nothing is re-parked and the
        // fresh direct-choice frame is left owning the stack top.
        PendingCounterPostAction::ContinueProliferateActions { pending } => {
            super::proliferate::continue_proliferate_actions(state, pending, events)
        }
        // CR 701.21a: the keeper marks have settled; the disposal half of the same
        // printed instruction is now owed.
        PendingCounterPostAction::ContinuePlayerScopeSacrifice {
            kept,
            scoped_players,
            sacrifice_filter,
            source_id,
            source_controller,
        } => super::choose_and_sacrifice_rest::continue_player_scope_sacrifice(
            state,
            &kept,
            &scoped_players,
            &sacrifice_filter,
            source_id,
            source_controller,
            events,
        ),
        PendingCounterPostAction::AddSubtype { object_id, subtype } => {
            if let Some(obj) = state.objects.get_mut(&object_id) {
                if !obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&subtype))
                {
                    obj.card_types.subtypes.push(subtype.clone());
                    obj.base_card_types.subtypes.push(subtype);
                }
            }
            true
        }
        PendingCounterPostAction::ContinueAmassAfterTokenCreation {
            controller,
            subtype,
            count,
            ability,
        } => super::amass::continue_amass_after_token_creation(
            state, controller, &subtype, count, &ability, events,
        ),
        // CR 701.71a: the token-creation replacement settled; choose a Jace
        // token and put the counters on it. `false` = paused again, either on
        // `EmpowerJaceChoice` or on a counter-placement replacement choice.
        PendingCounterPostAction::ContinueEmpowerJaceAfterTokenCreation {
            controller,
            source_id,
            count,
        } => super::empower_jace::continue_after_creation(
            state, controller, source_id, count, events,
        ),
        PendingCounterPostAction::FinalizeAmass {
            object_id,
            subtype,
            ability,
        } => {
            super::amass::finalize_amass(state, object_id, &subtype, &ability, events);
            true
        }
        PendingCounterPostAction::InjectPredefinedTokenAbilities { object_id } => {
            // CR 111.10 + CR 400.7: Incubator tokens get predefined
            // subtype abilities and battlefield-entry bookkeeping after their
            // replacement-processed counters finish.
            super::token::inject_predefined_token_abilities(state, object_id);
            crate::game::layers::mark_layers_entered(state, object_id);
            crate::game::restrictions::record_token_created(state, object_id);
            // CR 603.6a: finalize the deferred ZoneChanged here, once the
            // token's counters have actually settled, so ETB trigger
            // observers (Altar of the Brood, Soul Warden, etc.) see the
            // Incubator's final counter count rather than firing early on a
            // pre-replacement-choice snapshot (issue #4238).
            //
            // CR 400.7 + CR 608.2i + CR 603.2c: route the record and the emit through the single
            // `from: None → Battlefield` authority so the emitted record carries this turn's real
            // zone-change index instead of the `0` placeholder. The authority calls
            // `record_battlefield_entry` itself, so the co-located call that used to sit above is
            // deleted — keeping it would double-count `battlefield_entries_this_turn`.
            crate::game::zones::record_and_emit_entry_from_no_zone(state, object_id, events);
            true
        }
        // CR 508.4 + CR 509.4: resolve the blocking choice owed after an
        // entry's earlier attack-destination answer before publication.
        PendingCounterPostAction::SettleEntryBlocking {
            object_id,
            controller,
        } => {
            if super::token::settle_deferred_entry_blocking(state, object_id, controller, events) {
                stash_pending_counter_post_actions(
                    state,
                    EffectKind::CopyTokenOf,
                    object_id,
                    vec![PendingCounterPostAction::SettleEntryBlocking {
                        object_id,
                        controller,
                    }],
                );
                return false;
            }
            true
        }
        PendingCounterPostAction::FinalizeTokenEntry {
            required_attack,
            object_id,
            name,
            attach_to,
            sacrifice_at,
            source_id,
            controller,
        } => {
            // CR 111.1 + CR 111.10 + CR 603.6a: once ETB counters finish,
            // complete token entry exactly as the uninterrupted token path
            // does: abilities/bookkeeping, attachment, ETB events, and any
            // delayed sacrifice trigger.
            super::token::inject_resolved_token_abilities(state, object_id);
            crate::game::layers::mark_layers_entered(state, object_id);
            crate::game::restrictions::record_token_created(state, object_id);
            if let Some(host) = attach_to {
                match host {
                    crate::game::game_object::AttachTarget::Object(id) => {
                        super::attach::attach_to_with_events(state, object_id, id, events);
                    }
                    crate::game::game_object::AttachTarget::Player(pid) => {
                        super::attach::attach_to_player_with_events(state, object_id, pid, events);
                    }
                }
            }
            super::token::install_required_attack(state, object_id, required_attack.as_ref());

            // CR 400.7 + CR 608.2i + CR 603.2c: route the record and the entry pair through the
            // single `from: None → Battlefield` authority so the emitted `ZoneChanged` carries
            // this turn's real zone-change index. The authority calls `record_battlefield_entry`
            // itself, so the co-located call that used to precede the attachment block is
            // deleted; that also moves the CR 608.2i snapshot point to AFTER `attach_to`'s
            // synchronous layer flush, so an attached token's entry row records its post-flush
            // characteristics (sanctioned by `battlefield_entry_record_for`'s own doc).
            //
            // OBJECT-GONE: if the token is no longer in `state.objects` when its parked counters
            // settle, this route reports NOTHING — no CR 400.7 row, no `ZoneChanged`, and no
            // `TokenCreated`. No guard here: `push_committed_token_entry_events` withholds
            // `TokenCreated` on the authority's own `None` verdict, which is the same predicate
            // that keeps `restrictions::record_token_created` above from writing a row. See that
            // function's doc for the wrong-trigger-fire measurement this prevents.
            super::token::push_committed_token_entry_events(
                state, object_id, name, source_id, events,
            );
            if state.objects.contains_key(&object_id)
                && matches!(sacrifice_at, Some(Duration::UntilEndOfCombat))
            {
                let sacrifice_token = DelayedTrigger {
                    condition: DelayedTriggerCondition::AtNextPhase {
                        phase: crate::types::phase::Phase::EndCombat,
                    },
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Sacrifice {
                            target: TargetFilter::Any,
                            count: QuantityExpr::Fixed { value: 1 }.into(),
                            min_count: 0,
                        },
                        vec![TargetRef::Object(object_id)],
                        source_id,
                        controller,
                    )),
                    controller,
                    source_id,
                    one_shot: true,
                    kind: DelayedTriggerKind::Ordinary,
                    provenance: crate::types::identifiers::DelayedInstallIdentity::LegacyDelayed,
                };
                crate::game::triggers::install_delayed_trigger(state, sacrifice_token, events);
            }
            super::token::record_last_created_token(state, object_id);
            true
        }
        PendingCounterPostAction::ContinueTokenCreation {
            owner,
            spec,
            enter_tapped,
            remaining_count,
        } => {
            if remaining_count == 0 {
                return true;
            }
            let event = ProposedEvent::CreateToken {
                redirected_to: None,
                owner,
                spec,
                copy: None,
                enter_tapped,
                count: remaining_count,
                appended: Vec::new(),
                applied: HashSet::new(),
            };
            let created_ids = state.last_created_token_ids.clone();
            super::token::apply_create_token_after_replacement_with_created_ids(
                state,
                event,
                created_ids,
                PendingEffectResolutionEvent::Suppress,
                events,
            )
        }
        // CR 614.1a + CR 616.1f: the rest of a compound CreateToken event — the
        // batches still to deliver after the one that paused — and the single
        // publication of its created referent.
        PendingCounterPostAction::ContinueTokenEventDelivery { delivery } => {
            super::token::continue_token_event_delivery(
                state,
                *delivery,
                PendingEffectResolutionEvent::Suppress,
                events,
            )
        }
        PendingCounterPostAction::FinalizeCopyTokenEntry {
            required_attack,
            object_id,
            name,
            enters_attacking,
            attack_destination,
            blocking_attacker,
            blocking_choice,
            source_id,
            controller,
        } => {
            // CR 508.4 + CR 111.1 + CR 603.6a: complete copy-token entry after
            // replacement-processed counters finish, preserving attacking
            // placement and the normal token ETB events.
            if enters_attacking {
                crate::game::combat::enter_attacking_at_destination(
                    state,
                    object_id,
                    source_id,
                    controller,
                    &attack_destination,
                );
            }
            super::token::inject_predefined_token_abilities(state, object_id);
            crate::game::layers::mark_layers_entered(state, object_id);
            crate::game::restrictions::record_token_created(state, object_id);
            // CR 400.7 + CR 608.2i + CR 603.2c: route the record and the entry pair through the
            // single `from: None → Battlefield` authority so the emitted `ZoneChanged` carries
            // this turn's real zone-change index. The authority calls `record_battlefield_entry`
            // itself, so the co-located call that used to live here is deleted — keeping it would
            // double-count `battlefield_entries_this_turn` for every `FinalizeCopyTokenEntry`
            // token.
            //
            // OBJECT-GONE: same contract as the `FinalizeTokenEntry` arm above — a token that is
            // no longer in `state.objects` when its parked counters settle reports nothing,
            // because `push_committed_token_entry_events` gates `TokenCreated` on the authority's
            // `None` verdict, so it never disagrees with the existence-guarded
            // `record_token_created` ledger write immediately above it.
            if blocking_choice == crate::types::proposed_event::TokenBlockingChoice::Pinned {
                super::token::place_token_blocking(state, object_id, blocking_attacker, events);
            }
            super::token::install_required_attack(state, object_id, required_attack.as_ref());
            super::token::push_committed_token_entry_events(
                state, object_id, name, source_id, events,
            );
            // The anaphora slot has TWO destinations on this route — ledger 3 and the in-flight
            // copy batch's `created_ids`, which `token_copy.rs`'s drain assigns WHOLESALE back onto
            // ledger 3 — so one guarded call owns both. Guarding the ledger write and pushing the
            // buffer as a separate statement republished the withheld id and overwrote the guarded
            // list with it.
            super::token::record_last_created_copy_batch_token(state, object_id);
            true
        }
        PendingCounterPostAction::ContinueCopyTokenCreation {
            owner,
            copy,
            enter_tapped,
            enter_with_counters,
            remaining_count,
        } => {
            // CR 707.2 + CR 608.2c: the rest of the paused copy batch, published
            // after the referent so far.
            super::token_copy::resume_copy_token_batch_remainder(
                state,
                owner,
                *copy,
                enter_tapped,
                enter_with_counters,
                remaining_count,
                events,
            )
        }
        PendingCounterPostAction::ContinueCopyTokenEntryAfterAuraHost { object_id, tail } => {
            // CR 303.4f: the host choice is answered and the attach is applied;
            // run the rest of this token's entry (copy exceptions, entry counters,
            // entry events) plus the rest of the batch.
            super::token_copy::continue_copy_token_entry_after_aura_host(
                state, object_id, *tail, events,
            )
        }
        PendingCounterPostAction::ContinueNonLiminalCopyTokenAfterEntryPayment {
            object_id,
            tail,
        } => {
            // CR 614.12a + CR 707.2: the copied entry payment is answered and
            // latched; journal the birth with the answer, run the rest of this
            // token's entry, plus the rest of the batch.
            super::token_copy::continue_copy_token_after_entry_payment(
                state, object_id, *tail, events,
            )
        }
        PendingCounterPostAction::ApplyCopyTokenModificationsAndFinalize {
            required_attack,
            object_id,
            name,
            enters_attacking,
            attack_destination,
            blocking_attacker,
            blocking_choice,
            source_id,
            controller,
            choose_defender,
            remaining_modifications,
            donor,
        } => super::token_copy::apply_remaining_token_modifications_after_counter_pause(
            state,
            required_attack,
            object_id,
            name,
            enters_attacking,
            attack_destination,
            blocking_attacker,
            blocking_choice,
            source_id,
            controller,
            choose_defender,
            remaining_modifications,
            donor,
            events,
        ),
        action @ PendingCounterPostAction::FinalizeCommittedLiminalTokenEntry { .. } => {
            // CR 111.1 + CR 603.6a + CR 614.12a: a liminal token may have
            // been committed to the battlefield before an ETB-counter
            // replacement paused. Finish the same token-entry tail after that
            // replacement resolves so the battlefield object is not stranded
            // without abilities, entry events, or delayed cleanup.
            super::token::finalize_committed_liminal_token_entry_from_action(state, action, events)
        }
        PendingCounterPostAction::ContinueLiminalCopyTokenBatch {
            owner,
            copy,
            enter_tapped,
            enter_with_counters,
            remaining_count,
        } => super::token::continue_liminal_copy_token_batch_after_counter_pause(
            state,
            owner,
            copy,
            enter_tapped,
            enter_with_counters,
            remaining_count,
            events,
        ),
        PendingCounterPostAction::EmitCommittedCopyTokenEntry { object_id } => {
            // CR 509.4: a ControllerChooses parked entry settles at this
            // pausable preflush, after the copy body and mandatory choices.
            if super::token::settle_pending_token_entry_blocking(state, object_id, events) {
                stash_pending_counter_post_actions(
                    state,
                    EffectKind::CopyTokenOf,
                    object_id,
                    vec![PendingCounterPostAction::EmitCommittedCopyTokenEntry { object_id }],
                );
                return false;
            }
            // CR 400.7 + CR 616.1: the ETB-counter ordering choice is answered and `BecomeCopy`
            // has run (or, on the pre-`BecomeCopy` commit pause, the copy chain was abandoned and
            // this is as realized as that route gets), so realize the entry inside the drain —
            // before the rest of this action, whether or not that action settles.
            //
            // MEASURED redundancy, stated rather than implied: when the drain's action DOES settle
            // to `Priority` (the Faithful Watchdog fixture in
            // `tests/integration/token_zone_change_index.rs`, and every route the current card pool
            // reaches), `token::realize_settled_token_battlefield_entry` realizes it anyway — from
            // inside `apply_action` ahead of that action's CR 603.2 scan, and, for handlers that
            // never reach that pipeline, from `apply_action_boundary_core`, which now runs
            // `run_post_action_pipeline_from` over the slice it appended. Deleting this call AND the
            // in-`apply_action` one flips no test. It is kept for a drain that does NOT settle in
            // its own action, where this is the only in-action realization point, and because the
            // in-`apply_action` call orders the CR 400.7 row ahead of that action's CR 704.3 SBA
            // pass (CR 704.5f). `false` means an earlier convergence point already realized it
            // (structurally idempotent, `Option::take_if`), which is not an error.
            let _ = super::token::flush_pending_token_battlefield_entry(state, object_id, events);
            if !state.last_created_token_ids.contains(&object_id) {
                super::token::record_last_created_token(state, object_id);
            }
            // DELIBERATELY NOT `record_last_created_copy_batch_token`: this arm RE-SYNCS the batch
            // buffer with the whole guarded ledger rather than appending one id, and the two are not
            // interchangeable — the buffer accumulates across batches while the ledger is reset per
            // batch. Merging the ledger cannot publish an id the ledger's own guard withheld, so
            // this shape needs no second predicate; it needs the source to stay the GUARDED ledger,
            // which is what `state.last_created_token_ids` is after the call above.
            super::token::record_copy_batch_ledger_on_active_copy_token(state);
            true
        }
        PendingCounterPostAction::FinishCopyTargetChoiceEntry {
            entrant,
            resume_stage,
        } => {
            // The drain parks this fallible action for the result-aware engine
            // boundary (`resume_copy_target_entry_completions`) and never
            // dispatches it here. Should a caller reach this arm anyway, re-park
            // the action rather than dropping the entry it still owes.
            debug_assert!(
                false,
                "fallible copy entry action must be consumed at the engine boundary"
            );
            stash_pending_counter_additions(
                state,
                Vec::new(),
                PendingEffectResolved::with_post_actions_without_effect(
                    EffectKind::BecomeCopy,
                    entrant.object_id,
                    vec![PendingCounterPostAction::FinishCopyTargetChoiceEntry {
                        entrant,
                        resume_stage,
                    }],
                ),
            );
            false
        }
        PendingCounterPostAction::FinishMeldEntry { context } => {
            crate::game::meld::finish_deferred_meld_entry(state, context, events);
            true
        }
        PendingCounterPostAction::ClearPendingEtbCounters { object_id } => {
            state
                .pending_etb_counters
                .retain(|(pending_id, _, _)| *pending_id != object_id);
            true
        }
        PendingCounterPostAction::ContinueZoneDeliveryTail {
            object_id,
            from,
            to,
            cause,
            source_id,
            duration,
            exile_controller,
            exile_tracking,
            enters_attacking,
            drain,
        } => {
            // CR 614.12a: the delivery tail may surface a Devour as-enters
            // sacrifice `EffectZoneChoice`. On that pause, return `false` so the
            // drain stashes the remaining post-actions and pauses; the tail's
            // post-effect already fired (it surfaced the choice), so the resume
            // path continues from the EffectZoneChoice resolution.
            match super::change_zone::apply_zone_delivery_tail(
                state,
                object_id,
                from,
                to,
                cause,
                source_id,
                duration.as_ref(),
                exile_controller,
                exile_tracking,
                drain,
                // CR 701.24a: the counter-pause continuation never carries a
                // library placement — library placements bear no enters-with
                // counters and never enter the battlefield, so they never reach
                // the counter-replacement pause that re-enters this tail. (A
                // placement is not a shuffle; the tail's auto-shuffle gate is moot
                // here because this path never delivers to the library.)
                None,
                crate::types::ability::LibraryShuffleMode::PerObject,
                events,
            ) {
                super::change_zone::ZoneDeliveryResult::Done => {
                    if enters_attacking && to == Zone::Battlefield {
                        let controller = state
                            .objects
                            .get(&object_id)
                            .map(|object| object.controller)
                            .expect("a settled battlefield entrant must exist");
                        // CR 508.4: an entrant joins combat only after its
                        // replacement-modified entry has fully settled.
                        if crate::game::combat::choose_entry_attack_target_or_enter(
                            state, object_id, controller,
                        )
                        .is_some()
                        {
                            return false;
                        }
                    }
                    // CR 305.1 + CR 603.2: a played land whose delivery-tail
                    // counter-order choice paused this entry parked its
                    // `LandPlayed` occurrence in `deferred_entry_events`. The
                    // entry is now complete, so flush it into `events` for the
                    // priority-time trigger scan (issue #8738).
                    if to == Zone::Battlefield {
                        crate::game::engine_replacement::flush_deferred_entry_events_into_priority_scan(
                            state,
                            object_id,
                            events,
                        );
                    }
                    true
                }
                super::change_zone::ZoneDeliveryResult::NeedsChoice(_) => false,
            }
        }
        PendingCounterPostAction::RecordStationed {
            spacecraft_id,
            creature_id,
            counters_added,
        } => {
            // CR 702.184a: Station records the completed keyword action after
            // its replacement-processed charge counters finish.
            events.push(GameEvent::Stationed {
                spacecraft_id,
                creature_id,
                counters_added,
            });
            true
        }
        PendingCounterPostAction::MarkMonstrous { object_id } => {
            // CR 701.37a: a creature becomes monstrous after the monstrosity
            // instruction resolves, even if counter placement was modified or
            // prevented.
            if let Some(obj) = state.objects.get_mut(&object_id) {
                obj.monstrous = true;
            }
            true
        }
        PendingCounterPostAction::MarkRenowned { object_id } => {
            // CR 702.112a: a creature becomes renowned after the renown
            // instruction resolves, even if counter placement was modified or
            // prevented.
            if let Some(obj) = state.objects.get_mut(&object_id) {
                obj.is_renowned = true;
            }
            true
        }
        // CR 701.44a + CR 701.44b: the explore's counter settled; deal with the
        // revealed card or publish the explore. `false` = the disposition
        // prompt is open and owns its own resumption.
        PendingCounterPostAction::ContinueExploreAfterCounter { tail } => {
            super::explore::finish_explore_after_counter(state, tail, events)
        }
    }
}

/// CR 400.7: which permanent `object` is, for the display of a counter change;
/// none off the battlefield, where a display has no permanent to name.
fn battlefield_incarnation(object: &GameObject) -> DisplayOnly<Option<u64>> {
    DisplayOnly::new((object.zone == Zone::Battlefield).then_some(object.incarnation))
}

/// CR 122.1 + CR 122.6: Apply an already-accepted counter addition and record
/// the actor/recipient snapshot for "counters you've put this turn" quantities.
pub(crate) fn apply_counter_addition(
    state: &mut GameState,
    actor: PlayerId,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    events: &mut Vec<GameEvent>,
) {
    if count == 0 {
        return;
    }

    let (object, battlefield_incarnation, expected_old, zone) = {
        let Some(object) = state.objects.get(&object_id) else {
            return;
        };
        (
            ObjectIncarnationRef::from_object(object),
            battlefield_incarnation(object),
            object
                .counters(Reader::Rule)
                .get(&counter_type)
                .copied()
                .unwrap_or(0),
            object.zone,
        )
    };
    let command = ResolvedObjectCounterCommand {
        object,
        counter_type: counter_type.clone(),
        expected_old,
        edit: ResolvedObjectCounterEdit::Add { actor, count },
        cause: state.current_or_begin_rules_execution_node(),
    };
    if apply_resolved_counter_edit(state, &command).is_err() {
        return;
    }
    state
        .resolved_rules_journal
        .record_object_counter(command)
        .expect("resolved counter addition must have a live journal cause");

    // CR 608.2c: stamp the open instruction so placements of different
    // instructions of one resolution stay separate events (mirrors
    // `apply_counter_removal`).
    let instruction_lead = crate::game::zones::open_placement_lead(state, events.len());
    events.push(GameEvent::CounterAdded {
        object_id,
        counter_type,
        count,
        // CR 122.1 + CR 603.2c: record who placed the counters so actor-gated
        // "whenever you/an opponent put counters" triggers can match.
        actor,
        instruction_lead,
        zone: Some(zone),
        battlefield_incarnation,
    });
}

/// CR 122.1 + CR 122.6: Apply one exact post-replacement counter delivery.
///
/// The command carries the recipient occurrence, prior count, final delivered
/// count, and causal node. This applier never re-enters CR 614's replacement
/// pipeline, so a retained-prefix replay cannot apply Vorinclex/Hardened
/// Scales class replacements twice.
pub fn apply_resolved_counter_edit(
    state: &mut GameState,
    command: &ResolvedObjectCounterCommand,
) -> Result<(), ResolvedObjectCounterReplayInvariantError> {
    apply_resolved_counter_edits(state, command, std::num::NonZeroU32::MIN)
}

/// CR 122.1 + CR 122.6: [`apply_resolved_counter_edit`] for `repeats` identical deliveries: the
/// count moves by the delivered count `repeats` times, and an addition is recorded as that many
/// placement events.
pub fn apply_resolved_counter_edits(
    state: &mut GameState,
    command: &ResolvedObjectCounterCommand,
    repeats: std::num::NonZeroU32,
) -> Result<(), ResolvedObjectCounterReplayInvariantError> {
    let object = state.objects.get(&command.object.object_id).ok_or(
        ResolvedObjectCounterReplayInvariantError::MissingObject(command.object),
    )?;
    let found_reference = ObjectIncarnationRef::from_object(object);
    if found_reference != command.object {
        return Err(ResolvedObjectCounterReplayInvariantError::StaleObject {
            expected: command.object,
            found: found_reference,
        });
    }
    let found_count = object
        .counters(Reader::Bookkeeping)
        .get(&command.counter_type)
        .copied()
        .unwrap_or(0);
    if found_count != command.expected_old {
        return Err(
            ResolvedObjectCounterReplayInvariantError::CounterPreconditionMismatch {
                counter_type: command.counter_type.clone(),
                expected: command.expected_old,
                found: found_count,
            },
        );
    }

    // Reject invalid edits before inspecting any lifetime. The same validated
    // command is then applied once, both in live execution and prefix replay.
    let next_count = match &command.edit {
        ResolvedObjectCounterEdit::Add { count, .. } => {
            if *count == 0 {
                return Err(ResolvedObjectCounterReplayInvariantError::ZeroCount);
            }
            count
                .checked_mul(repeats.get())
                .and_then(|added| command.expected_old.checked_add(added))
                .ok_or(ResolvedObjectCounterReplayInvariantError::CounterOverflow {
                    counter_type: command.counter_type.clone(),
                    previous: command.expected_old,
                    added: count.saturating_mul(repeats.get()),
                })?
        }
        ResolvedObjectCounterEdit::Remove { count } => {
            if *count == 0 {
                return Err(ResolvedObjectCounterReplayInvariantError::ZeroCount);
            }
            count
                .checked_mul(repeats.get())
                .and_then(|removed| command.expected_old.checked_sub(removed))
                .ok_or(
                    ResolvedObjectCounterReplayInvariantError::CounterPreconditionMismatch {
                        counter_type: command.counter_type.clone(),
                        expected: command.expected_old,
                        found: count.saturating_mul(repeats.get()),
                    },
                )?
        }
    };

    // CR 611.2a + CR 611.2b: A resolved "for as long as" effect lasts only
    // for its stated duration.
    // Capture only a duration that is presently true for the exact object
    // incarnation named by this accepted edit. The independent application
    // condition does not determine whether the duration has ended.
    let started_counter_durations: Vec<u64> = state
        .transient_continuous_effects
        .iter()
        .filter_map(|effect| {
            let Duration::ForAsLongAs {
                condition:
                    crate::types::ability::StaticCondition::RecipientHasCounters {
                        counters,
                        minimum,
                        maximum,
                    },
            } = &effect.duration
            else {
                return None;
            };
            let subject = match effect.duration_subject {
                Some(subject) => subject,
                None => match &effect.affected {
                    TargetFilter::SpecificObject { id } => effect
                        .affected_recipient
                        .or_else(|| state.objects.get(id).map(ObjectIncarnationRef::from_object))?,
                    _ => return None,
                },
            };
            (subject == command.object
                && subject.is_current(state)
                && crate::game::conditions::counter_condition_matches(
                    state.objects.get(&subject.object_id)?,
                    counters,
                    *minimum,
                    *maximum,
                ))
            .then_some(effect.id)
        })
        .collect();

    let added_record = {
        let object = state.objects.get_mut(&command.object.object_id).ok_or(
            ResolvedObjectCounterReplayInvariantError::MissingObject(command.object),
        )?;
        match &command.edit {
            ResolvedObjectCounterEdit::Add { actor, count } => {
                object
                    .counters_mut(Reader::Bookkeeping)
                    .insert(command.counter_type.clone(), next_count);
                sync_derived_from_counters(object, &command.counter_type);
                crate::types::counter::prune_zero_counters(
                    object.counters_mut(Reader::Bookkeeping),
                );
                Some(CounterAddedRecord {
                    actor: *actor,
                    object_id: object.id,
                    incarnation: Some(object.incarnation),
                    counter_type: command.counter_type.clone(),
                    count: *count,
                    name: object.name.clone(),
                    core_types: object.card_types.core_types.clone(),
                    subtypes: object.card_types.subtypes.clone(),
                    supertypes: object.card_types.supertypes.clone(),
                    keywords: object.keywords.clone(),
                    // CR 709.4b + CR 202.3d: combined colors / mana value for a
                    // split card off the stack remain part of the event-time fact.
                    colors: object.effective_colors(),
                    mana_value: object.effective_mana_value(),
                    controller: object.controller,
                    owner: object.owner,
                })
            }
            ResolvedObjectCounterEdit::Remove { .. } => {
                object
                    .counters_mut(Reader::Bookkeeping)
                    .insert(command.counter_type.clone(), next_count);
                sync_derived_from_counters(object, &command.counter_type);

                // CR 122.1 + CR 306.5c: A drained tracked planeswalker keeps a
                // present zero loyalty key so layer re-derivation preserves 0.
                let keep_zero = command.counter_type == CounterType::Loyalty && next_count == 0;
                crate::types::counter::prune_zero_counters(
                    object.counters_mut(Reader::Bookkeeping),
                );
                if keep_zero {
                    object
                        .counters_mut(Reader::Bookkeeping)
                        .insert(command.counter_type.clone(), 0);
                }
                None
            }
        }
    };

    // CR 611.2a + CR 611.2b: Retire effects whose duration ends on this
    // edit; later counters cannot resume an ended effect.
    if !started_counter_durations.is_empty() {
        state.transient_continuous_effects.retain(|effect| {
            if !started_counter_durations.contains(&effect.id) {
                return true;
            }
            let Duration::ForAsLongAs {
                condition:
                    crate::types::ability::StaticCondition::RecipientHasCounters {
                        counters,
                        minimum,
                        maximum,
                    },
            } = &effect.duration
            else {
                return true;
            };
            state
                .objects
                .get(&command.object.object_id)
                .is_some_and(|object| {
                    crate::game::conditions::counter_condition_matches(
                        object, counters, *minimum, *maximum,
                    )
                })
        });
    }
    // CR 613.1 + CR 613.1f + CR 122.1: Any accepted counter edit can change
    // whether a continuous effect or static ability observes "has a counter"
    // (keyword counters grant abilities at layer 6, and a counter-gated grant
    // such as Rishkar's "{T}: Add {G}" stops when the last counter leaves).
    // Mark layers dirty unconditionally rather than whitelisting counter kinds.
    state.layers_dirty.mark_full();
    if let Some(record) = added_record {
        state.counter_added_this_turn.insert(record, repeats);
    }
    Ok(())
}

/// CR 122.1 + CR 609.3: Apply an already-accepted counter removal, removing at
/// most the number actually present and keeping derived counter-backed
/// characteristics in sync.
pub(crate) fn apply_counter_removal(
    state: &mut GameState,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> u32 {
    if count == 0 {
        return 0;
    }
    let (object, battlefield_incarnation, expected_old, zone) = {
        let Some(object) = state.objects.get(&object_id) else {
            return 0;
        };
        (
            ObjectIncarnationRef::from_object(object),
            battlefield_incarnation(object),
            object
                .counters(Reader::Rule)
                .get(&counter_type)
                .copied()
                .unwrap_or(0),
            object.zone,
        )
    };
    let removed = expected_old.min(count);
    if removed == 0 {
        return 0;
    }
    let command = ResolvedObjectCounterCommand {
        object,
        counter_type: counter_type.clone(),
        expected_old,
        edit: ResolvedObjectCounterEdit::Remove { count: removed },
        cause: state.current_or_begin_rules_execution_node(),
    };
    if apply_resolved_counter_edit(state, &command).is_err() {
        return 0;
    }
    state
        .resolved_rules_journal
        .record_object_counter(command)
        .expect("resolved counter removal must have a live journal cause");

    // CR 608.2c: stamp the open instruction so removals of different
    // instructions of one resolution stay separate events.
    let instruction_lead = crate::game::zones::open_instruction_lead(state, events.len());
    events.push(GameEvent::CounterRemoved {
        object_id,
        counter_type,
        count: removed,
        instruction_lead,
        zone: Some(zone),
        battlefield_incarnation,
    });
    removed
}

/// CR 601.2h: Resolve a `CounterMatch` cost intent against the counters
/// currently on `object_id`, returning the concrete `CounterType` that the
/// cost will actually remove. `OfType(t)` passes through unchanged; `Any`
/// picks the type with the largest current count from the object's counter
/// map (so the cost is satisfiable iff at least one counter is present). The
/// largest-count heuristic is rules-correct for single-type permanents (Loch
/// Mare's -1/-1 only) and deterministic-enough for multi-type fallbacks
/// pending a NeedsChoice prompt for the player paying the cost to choose
/// (CR 601.2h: the player makes the choices required to pay — follow-up work).
///
/// Returns `None` when `Any` is requested but the object has no counters.
/// Callers should treat that as "skip the removal step" — the payability
/// gate (`cost_payability::counter_on_object`) already prevents activation in
/// that case, so this is defense-in-depth.
pub fn resolve_counter_match_for_removal(
    state: &GameState,
    object_id: ObjectId,
    counter_type: &crate::types::counter::CounterMatch,
) -> Option<CounterType> {
    match counter_type {
        crate::types::counter::CounterMatch::OfType(t) => Some(t.clone()),
        #[expect(clippy::disallowed_methods, reason = "the payer's counter choice")]
        crate::types::counter::CounterMatch::Any => state
            .objects
            .get(&object_id)?
            .counters(Reader::Ability)
            .iter()
            .filter(|(_, &n)| n > 0)
            // Issue #4878: `obj.counters` is a default-RandomState HashMap, so
            // `max_by_key` alone would break ties by per-process hash-iteration
            // order. Tie-break by CounterType's derived Ord for a deterministic
            // choice when two or more types share the max count.
            .max_by(|(ta, &na), (tb, &nb)| na.cmp(&nb).then_with(|| ta.cmp(tb)))
            .map(|(ty, _)| ty.clone()),
    }
}

/// CR 122.1d + CR 101.2: Returns `true` when an active
/// `CountersCantBeRemoved { counter_type }` static's `affected` filter matches
/// the given object for the given counter type. "Can't" effects take precedence
/// over any game action that would remove counters (Fear of Sleep Paralysis).
pub(crate) fn counter_removal_blocked(
    state: &GameState,
    object_id: ObjectId,
    counter_type: &CounterType,
) -> bool {
    use crate::types::statics::StaticMode;
    crate::game::functioning_abilities::battlefield_active_statics(state).any(
        |(source_obj, def)| {
            if let StaticMode::CountersCantBeRemoved {
                counter_type: ref ct,
            } = def.mode
            {
                if ct != counter_type {
                    return false;
                }
                // `def.affected` is Option<TargetFilter>; None means "all permanents".
                match &def.affected {
                    None => true,
                    Some(filter) => crate::game::static_abilities::static_filter_matches(
                        state,
                        &crate::game::static_abilities::StaticCheckContext {
                            target_id: Some(object_id),
                            ..Default::default()
                        },
                        filter,
                        source_obj.id,
                    ),
                }
            } else {
                false
            }
        },
    )
}

/// CR 122.1 + CR 616.1 + CR 118.11: how one counter removal through the
/// replacement pipeline ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterRemovalOutcome {
    /// The removal is over: this many counters were actually removed (0 when a
    /// prohibition blocked it or a replacement prevented it).
    Removed(u32),
    /// A replacement needs its controller's choice first. `waiting_for` holds
    /// that prompt; the replacement pipeline performs the removal once the
    /// choice is made, so its count is not known yet.
    AwaitingReplacementChoice,
}

/// CR 614.1: Remove counters from an object through the replacement pipeline.
///
/// Single authority for counter removal, mirroring `add_counter_with_replacement`.
/// Used by:
/// - effect resolution (resolve_remove)
/// - combat / effect damage to planeswalkers (CR 120.3c, CR 306.8) and battles (CR 120.3h, CR 310.6)
/// - loyalty-ability cost payment (CR 606.4) for negative loyalty amounts
///
/// The count is clamped to the number of counters actually present, so callers
/// can pass the raw damage/cost amount without pre-clamping.
///
/// CR 122.1 + CR 118.3: reports how the removal ended (see
/// [`CounterRemovalOutcome`]). A blocked or prevented removal removed nothing;
/// a removal waiting on a replacement choice has not happened yet.
pub fn remove_counter_with_replacement(
    state: &mut GameState,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> CounterRemovalOutcome {
    remove_counter_with_replacement_inner(state, object_id, counter_type, count, None, events)
}

/// CR 602.2b + CR 606.4: propose one loyalty-counter cost removal with an
/// identity marker that survives replacement ordering and distinguishes this
/// root from any identical child removal.
pub(crate) fn remove_loyalty_cost_counter_with_replacement(
    state: &mut GameState,
    object_id: ObjectId,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> CounterRemovalOutcome {
    remove_counter_with_replacement_inner(
        state,
        object_id,
        CounterType::Loyalty,
        count,
        Some(LoyaltyCostRoot::InitiatingRemoval),
        events,
    )
}

fn remove_counter_with_replacement_inner(
    state: &mut GameState,
    object_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    loyalty_cost_root: Option<LoyaltyCostRoot>,
    events: &mut Vec<GameEvent>,
) -> CounterRemovalOutcome {
    // CR 101.2: "Can't" overrides "can" — if a static prohibits removal of
    // this counter type from this object, bail out immediately.
    if counter_removal_blocked(state, object_id, &counter_type) {
        return CounterRemovalOutcome::Removed(0);
    }

    let proposed = ProposedEvent::RemoveCounter {
        object_id,
        counter_type,
        count,
        loyalty_cost_root,
        applied: HashSet::new(),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            if let ProposedEvent::RemoveCounter {
                object_id,
                counter_type,
                count,
                ..
            } = event
            {
                CounterRemovalOutcome::Removed(apply_counter_removal(
                    state,
                    object_id,
                    counter_type,
                    count,
                    events,
                ))
            } else {
                CounterRemovalOutcome::Removed(0)
            }
        }
        // CR 614.6: a prevented removal never happens, so nothing was removed.
        ReplacementResult::Prevented => CounterRemovalOutcome::Removed(0),
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            CounterRemovalOutcome::AwaitingReplacementChoice
        }
    }
}

pub(crate) fn apply_counter_move_commit(
    state: &mut GameState,
    counter_move: PendingCounterMove,
    events: &mut Vec<GameEvent>,
) {
    if !counter_move_commit_is_valid(state, &counter_move) {
        return;
    }
    let removed = apply_counter_removal(
        state,
        counter_move.source_id,
        counter_move.counter_type.clone(),
        counter_move.remove_count,
        events,
    );
    let put = counter_move.add_count;
    apply_counter_addition(
        state,
        counter_move.actor,
        counter_move.destination_id,
        counter_move.counter_type,
        counter_move.add_count,
        events,
    );
    // CR 122.5: a counter is moved only if it is both removed and put, so extra
    // counters from a doubling effect were not moved.
    let moved_before = u32::try_from(state.last_effect_amount.unwrap_or(0)).unwrap_or(0);
    publish_counter_removal_total(state, moved_before.saturating_add(removed.min(put)), None);
}

/// CR 122.5: `add_count` may be 0. A move whose placement was modified down to
/// no counters (halving one) still removes from the source. Read from the
/// Devoted Druid ruling, which separates "can't put" (Solemnity, which cancels
/// the move as `Prevented`) from a modified placement (Vizier of Remedies),
/// which can still be done even if it puts no counters.
fn counter_move_commit_is_valid(state: &GameState, counter_move: &PendingCounterMove) -> bool {
    counter_move.remove_count > 0
        && counter_move.source_id != counter_move.destination_id
        // CR 122.5: no counter is removed or put if either object is no longer
        // in the correct zone. A departed player's permanents stay in
        // `state.objects` after CR 800.4a exiles them.
        && [counter_move.source_id, counter_move.destination_id]
            .iter()
            .all(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|object| object.zone == Zone::Battlefield)
            })
        && counter_count(state, counter_move.source_id, &counter_move.counter_type)
            >= counter_move.remove_count
}

pub(crate) fn apply_move_counter_after_replacement(
    state: &mut GameState,
    event: ProposedEvent,
    events: &mut Vec<GameEvent>,
) -> bool {
    let ProposedEvent::MoveCounter {
        actor,
        source_id,
        destination_id,
        counter_type,
        remove_count,
        add_count,
        stage,
        cause,
        applied: _,
    } = event
    else {
        return true;
    };

    let counter_move = PendingCounterMove {
        actor,
        source_id,
        destination_id,
        counter_type,
        remove_count,
        add_count,
        cause,
    };

    match stage {
        CounterMoveStage::Remove => {
            if !counter_move_commit_is_valid(state, &counter_move) {
                return true;
            }
            let proposed = ProposedEvent::MoveCounter {
                actor: counter_move.actor,
                source_id: counter_move.source_id,
                destination_id: counter_move.destination_id,
                counter_type: counter_move.counter_type,
                remove_count: counter_move.remove_count,
                add_count: counter_move.add_count,
                stage: CounterMoveStage::Add,
                cause: counter_move.cause,
                applied: HashSet::new(),
            };
            match replacement::replace_event(state, proposed, events) {
                ReplacementResult::Execute(event) => {
                    apply_move_counter_after_replacement(state, event, events)
                }
                ReplacementResult::Prevented => true,
                ReplacementResult::NeedsChoice(player) => {
                    state.set_waiting_for(
                        crate::game::replacement::replacement_choice_waiting_for(player, state),
                    );
                    false
                }
            }
        }
        CounterMoveStage::Add => {
            apply_counter_move_commit(state, counter_move, events);
            true
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn move_counter_with_replacement(
    state: &mut GameState,
    actor: PlayerId,
    source_id: ObjectId,
    destination_id: ObjectId,
    counter_type: CounterType,
    count: u32,
    cause: CounterCause,
    events: &mut Vec<GameEvent>,
) -> bool {
    move_counter_with_replacement_entry(
        state,
        PendingCounterMove {
            actor,
            source_id,
            destination_id,
            counter_type,
            remove_count: count,
            add_count: count,
            cause,
        },
        events,
    )
}

fn move_counter_with_replacement_entry(
    state: &mut GameState,
    counter_move: PendingCounterMove,
    events: &mut Vec<GameEvent>,
) -> bool {
    if counter_move.remove_count == 0
        || counter_move.add_count == 0
        || counter_move.source_id == counter_move.destination_id
    {
        return true;
    }
    if !counter_move_commit_is_valid(state, &counter_move) {
        return true;
    }
    // CR 101.2: Moving counters away is removal from the source — if a
    // "can't be removed" prohibition covers the source, block the move.
    if counter_removal_blocked(state, counter_move.source_id, &counter_move.counter_type) {
        return true;
    }
    let proposed = ProposedEvent::MoveCounter {
        actor: counter_move.actor,
        source_id: counter_move.source_id,
        destination_id: counter_move.destination_id,
        counter_type: counter_move.counter_type,
        remove_count: counter_move.remove_count,
        add_count: counter_move.add_count,
        stage: CounterMoveStage::Remove,
        cause: counter_move.cause,
        applied: HashSet::new(),
    };
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            apply_move_counter_after_replacement(state, event, events)
        }
        ReplacementResult::Prevented => true,
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(crate::game::replacement::replacement_choice_waiting_for(
                player, state,
            ));
            false
        }
    }
}

pub(crate) fn drain_pending_counter_moves(state: &mut GameState, events: &mut Vec<GameEvent>) {
    while let Some(mut queue) = state.active_counter_moves().cloned() {
        let Some(next) = queue.remaining.first().cloned() else {
            state
                .take_active_counter_moves()
                .expect("settled counter-moves queue must own the active frame")
                .expect("settled counter-moves frame must exist");
            events.push(GameEvent::EffectResolved {
                kind: queue.effect_kind,
                source_id: queue.source_id,
                subject: None,
            });
            continue;
        };
        queue.remaining.remove(0);
        state
            .replace_active_counter_moves(queue)
            .expect("re-parked counter-moves queue must own the active frame");
        if !move_counter_with_replacement_entry(state, next, events) {
            return;
        }
    }
}

/// Add counters to target objects.
pub fn resolve_add(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let additions = resolved_counter_additions(state, ability);

    let completion =
        PendingEffectResolved::new(EffectKind::from(&ability.effect), ability.source_id);
    for (index, addition) in additions.iter().enumerate() {
        let PendingCounterAddition::Object {
            object_id,
            count,
            counter_type,
            ..
        } = addition
        else {
            continue;
        };
        let event_start = events.len();
        if !apply_object_counter_addition(state, addition.clone(), events) {
            stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
            return Ok(());
        }
        if *count > 0 {
            emit_evolved_event_for_counter_addition(
                ability,
                events,
                event_start,
                *object_id,
                counter_type,
            );
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 115.10a + CR 608.2d: whether a `PutCounter` still awaits a recipient
/// chosen as it resolves ("a creature they control", no "target"). An
/// attachment host ("equipped creature") is fixed by the game, not chosen.
pub(super) fn awaits_resolution_recipient_choice(ability: &ResolvedAbility) -> bool {
    matches!(&ability.effect, Effect::PutCounter { target, .. }
        if !target.contains_source_attachment_host())
        && super::awaits_resolution_object_choice(ability)
}

/// CR 608.2d + CR 614.17b: optional counter placements require a recipient
/// that can receive the counters. CR 609.3: mandatory placements still choose
/// a recipient so later instructions can affect it even if the placement fails.
pub(super) fn resolution_recipient_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<ObjectId> {
    let Effect::PutCounter {
        target,
        counter_type,
        count,
    } = &ability.effect
    else {
        return Vec::new();
    };
    if !ability.optional
        && ability.optional_for.is_none()
        && ability.accepted_counter_placement.is_none()
    {
        return super::resolution_choice_candidates(state, ability, target, |_| true);
    }
    let counter_count = counter_addition_quantity(state, ability, count);
    let prohibitions = replacement::CounterPlacementProhibitions::active(state);
    super::resolution_choice_candidates(state, ability, target, |id| {
        !prohibitions.forbid_object_counters(
            state,
            ability.controller,
            id,
            counter_type.clone(),
            counter_count(id),
            CounterCause::ResolvingEffect,
        )
    })
}

fn counter_addition_quantity<'a>(
    state: &'a GameState,
    ability: &'a ResolvedAbility,
    count: &'a QuantityExpr,
) -> impl Fn(ObjectId) -> u32 + 'a {
    // CR 608.2h: Recipient-relative quantities are evaluated per object.
    // CR 107.1 + CR 107.1b: the count (a power/toughness Sum is exact; see
    // resolve_amount_with_targets); a negative count is treated as zero.
    let shared = (!crate::types::ability::quantity_expr_uses_recipient(count))
        .then(|| crate::game::quantity::resolve_amount_with_targets(state, count, ability));
    move |id| {
        shared.unwrap_or_else(|| {
            crate::game::quantity::resolve_quantity_with_targets_and_recipient(
                state, count, ability, id,
            )
            .max(0) as u32
        })
    }
}

pub(crate) fn resolved_counter_additions(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<PendingCounterAddition> {
    let (counter_type, count) = match &ability.effect {
        Effect::PutCounter {
            counter_type,
            count,
            ..
        } => (counter_type.clone(), count.clone()),
        _ => (
            CounterType::Plus1Plus1,
            crate::types::ability::QuantityExpr::Fixed { value: 1 },
        ),
    };

    // CR 601.2d: If distribution was assigned at cast time, apply per-target counter counts.
    if let Some(distribution) = &ability.distribution {
        distribution
            .iter()
            .filter_map(|(target, count)| {
                if let crate::types::ability::TargetRef::Object(obj_id) = target {
                    Some(object_counter_addition(
                        ability.controller,
                        *obj_id,
                        counter_type.clone(),
                        *count,
                        // CR 614.16: resolving-effect placements are eligible.
                        CounterCause::ResolvingEffect,
                        // CR 702.43a: carry the resolving ability's keyword origin (a modular triggered ability) onto the placement.
                        ability.context.ability_tag,
                    ))
                } else {
                    None
                }
            })
            .collect()
    } else {
        let targets = resolve_defined_or_targets(state, ability);
        let counter_count = counter_addition_quantity(state, ability, &count);
        targets
            .into_iter()
            .map(|obj_id| {
                object_counter_addition(
                    ability.controller,
                    obj_id,
                    counter_type.clone(),
                    counter_count(obj_id),
                    // CR 614.16: resolving-effect placements are eligible.
                    CounterCause::ResolvingEffect,
                    // CR 702.43a: carry the resolving ability's keyword origin (a modular triggered ability) onto the placement.
                    ability.context.ability_tag,
                )
            })
            .collect()
    }
}

fn emit_evolved_event_for_counter_addition(
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    event_start: usize,
    object_id: ObjectId,
    counter_type: &CounterType,
) {
    if ability.context.ability_tag != Some(AbilityTag::Evolve)
        || *counter_type != CounterType::Plus1Plus1
    {
        return;
    }
    let evolved = events[event_start..].iter().any(|event| {
        matches!(
            event,
            GameEvent::CounterAdded {
                object_id: added_to,
                counter_type: CounterType::Plus1Plus1,
                count,
                ..
            } if *added_to == object_id && *count > 0
        )
    });
    if evolved {
        events.push(GameEvent::Evolved { object_id });
    }
}

/// CR 122.1 + CR 603.2c + CR 608.2h: Reproduce onto the effect's target(s) the
/// counters that the triggering counter-placement event just put onto the
/// recipient creature ("put the same number and kind of counters" / "put one of
/// each of those kinds of counters"). The kind→count multiset is read from
/// `state.current_trigger_events` — which, under the per-recipient firing model
/// (`matching_counter_added_events_by_recipient`), holds exactly one recipient's
/// `GameEvent::CounterAdded` occurrences (one per kind placed on it). Unlike
/// `resolve_move` this reads the DELTA the event placed, not the recipient's
/// total counter map. The multiset is snapshotted from the firing's events
/// (CR 608.2h), so later changes to the recipient's counters don't affect it.
pub fn resolve_reproduce_event_counters(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let per_kind_count = match &ability.effect {
        Effect::ReproduceEventCounters { per_kind_count, .. } => *per_kind_count,
        _ => return Ok(()),
    };

    // Fold the firing's `CounterAdded` occurrences into a kind→count multiset,
    // preserving first-seen kind order for deterministic placement/event order.
    // `None` marks a kind whose SameNumber sum is not representable as `u32`.
    let mut reproduced: Vec<(CounterType, Option<u32>)> = Vec::new();
    for event in &state.current_trigger_events {
        let GameEvent::CounterAdded {
            counter_type,
            count,
            ..
        } = event
        else {
            continue;
        };
        // CR 122.1: "one of each of those kinds" (PerKind) ignores the event's
        // per-kind magnitude; "the same number and kind" (SameNumber) reproduces
        // exactly what the event placed, summing repeated kinds.
        let amount = match per_kind_count {
            EventCounterReproductionCount::SameNumber => *count,
            EventCounterReproductionCount::PerKind(n) => n,
        };
        if amount == 0 {
            continue;
        }
        match reproduced.iter_mut().find(|(kind, _)| kind == counter_type) {
            Some((_, existing)) => match per_kind_count {
                // SameNumber sums repeated kinds; PerKind is a flat per-kind
                // count, so a repeated kind stays at `n` (already recorded).
                // CR 107.1 + CR 122.1: counter counts have no rules maximum,
                // but the engine stores them as `u32`. A sum past `u32::MAX`
                // could not be placed on any permanent, so the kind's
                // reproduction is dropped, the same outcome
                // `apply_counter_addition` gives any addition past `u32::MAX`
                // (no counters, no `CounterAdded` event). It is never clamped:
                // clamping would place a capped count. A dropped kind stays
                // dropped for the rest of the fold.
                EventCounterReproductionCount::SameNumber => {
                    *existing = existing.and_then(|sum| sum.checked_add(amount));
                }
                EventCounterReproductionCount::PerKind(_) => {}
            },
            None => reproduced.push((counter_type.clone(), Some(amount))),
        }
    }
    let reproduced: Vec<(CounterType, u32)> = reproduced
        .into_iter()
        .filter_map(|(kind, amount)| amount.map(|amount| (kind, amount)))
        .collect();

    if reproduced.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let targets = resolve_defined_or_targets(state, ability);
    let additions: Vec<PendingCounterAddition> = targets
        .into_iter()
        .flat_map(|obj_id| {
            reproduced.iter().map(move |(kind, amount)| {
                object_counter_addition(
                    ability.controller,
                    obj_id,
                    kind.clone(),
                    *amount,
                    // CR 614.16: resolving-effect placements are eligible.
                    CounterCause::ResolvingEffect,
                    None,
                )
            })
        })
        .collect();

    let completion =
        PendingEffectResolved::new(EffectKind::from(&ability.effect), ability.source_id);
    for (index, addition) in additions.iter().cloned().enumerate() {
        if !apply_object_counter_addition(state, addition, events) {
            // CR 614: a replacement choice paused placement — stash the rest so
            // the continuation drains them after the choice resolves.
            stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 122.1: Place counters on all battlefield objects matching a filter (no targeting).
pub fn resolve_add_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (counter_type, count, counter_num_shared, target_filter) = match &ability.effect {
        Effect::PutCounterAll {
            counter_type,
            count,
            target,
        } => {
            let resolved =
                crate::game::quantity::resolve_quantity_with_targets(state, count, ability).max(0)
                    as u32;
            (
                counter_type.clone(),
                count.clone(),
                resolved,
                target.clone(),
            )
        }
        _ => return Ok(()),
    };
    // CR 608.2c: Bind the `TrackedSetId(0)` sentinel emitted by the parser for
    // "put a counter on each [card] this way" continuations to the active
    // chain tracked set. Empty sets are *not* skipped here: a chained counter
    // effect refers to the preceding effect's set even when it affected no
    // objects. Preserve that counter-specific fallback while supporting the
    // filtered "each of those <type>" intersection.
    // CR 700.2 + CR 608.2c: both sentinel arms below are ladders whose FIRST rung
    // is `chain_tracked_set_id`, and that rung is what mode scoping acts on — the
    // boundary reset in `resolve_ability_chain` clears it at each mode root, so
    // the chain rung either holds the currently-resolving mode's own set or is
    // absent. The trailing raw `max_by_key` rung is the fallback, and it stays
    // mode-correct for the same reason the other sentinel readers do: the
    // ordering argument written once on `effects::publish_tracked_set`.
    // Deliberately not routed through `targeting::resolve_tracked_set_id`: that
    // authority SKIPS empty sets, and here not skipping is the correct semantics
    // (a chained counter effect refers to the preceding effect's set even when it
    // affected no objects).
    let target_filter =
        match crate::game::effects::resolved_object_filter(state, ability, &target_filter) {
            #[expect(clippy::disallowed_methods, reason = "latest tracked set id")]
            TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0),
            } => state
                .chain_tracked_set_id
                .map(|id| TargetFilter::TrackedSet { id })
                .or_else(|| crate::game::targeting::current_combat_damage_source_filter(state))
                .or_else(|| {
                    state
                        .tracked_object_sets
                        .iter()
                        .max_by_key(|(id, _)| id.0)
                        .map(|(id, _)| TargetFilter::TrackedSet { id: *id })
                })
                .unwrap_or(TargetFilter::TrackedSet {
                    id: crate::types::identifiers::TrackedSetId(0),
                }),
            #[expect(clippy::disallowed_methods, reason = "latest tracked set id")]
            TargetFilter::TrackedSetFiltered {
                id: crate::types::identifiers::TrackedSetId(0),
                filter,
                caused_by,
            } => {
                if let Some(id) = state.chain_tracked_set_id {
                    TargetFilter::TrackedSetFiltered {
                        id,
                        filter,
                        caused_by,
                    }
                } else if let Some(source_filter) =
                    crate::game::targeting::current_combat_damage_source_filter(state)
                {
                    TargetFilter::And {
                        filters: vec![source_filter, *filter],
                    }
                } else if let Some((&id, _)) =
                    state.tracked_object_sets.iter().max_by_key(|(id, _)| id.0)
                {
                    TargetFilter::TrackedSetFiltered {
                        id,
                        filter,
                        caused_by,
                    }
                } else {
                    TargetFilter::TrackedSetFiltered {
                        id: crate::types::identifiers::TrackedSetId(0),
                        filter,
                        caused_by,
                    }
                }
            }
            filter => filter,
        };

    // Collect matching IDs first to avoid borrow conflict during mutation.
    // CR 107.3a + CR 601.2b + CR 608.2h: bind created-token membership once per scan.
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    let last_created = crate::game::filter::scan_last_created(state, &target_filter, &ctx);
    let ctx = ctx.scoped_to_last_created(&last_created);
    let matching_ids: Vec<crate::types::identifiers::ObjectId> =
        if let TargetFilter::TrackedSet { id } = target_filter {
            state
                .tracked_object_sets
                .get(&id)
                .cloned()
                .unwrap_or_default()
        } else {
            state
                .battlefield
                .iter()
                .filter(|id| {
                    crate::game::filter::matches_target_filter(state, **id, &target_filter, &ctx)
                })
                .copied()
                .collect()
        };

    // CR 122.1 + CR 608.2c: A per-recipient count ("each other creature you
    // control equal to THAT CREATURE's toughness" — Canopy Gargantuan) is
    // re-evaluated against each object; a uniform count (the source's power —
    // Ouroboroid) is resolved once and shared. Detected via the recipient-
    // binding scope the parser stamps on per-recipient counts.
    let count_uses_recipient = crate::types::ability::quantity_expr_uses_recipient(&count);

    let additions: Vec<PendingCounterAddition> = matching_ids
        .into_iter()
        .map(|obj_id| {
            let counter_num = if count_uses_recipient {
                crate::game::quantity::resolve_quantity_with_targets_and_recipient(
                    state, &count, ability, obj_id,
                )
                .max(0) as u32
            } else {
                counter_num_shared
            };
            object_counter_addition(
                ability.controller,
                obj_id,
                counter_type.clone(),
                counter_num,
                // CR 614.16: resolving-effect placements are eligible.
                CounterCause::ResolvingEffect,
                None,
            )
        })
        .collect();

    let completion =
        PendingEffectResolved::new(EffectKind::from(&ability.effect), ability.source_id);
    for (index, addition) in additions.iter().cloned().enumerate() {
        if !apply_object_counter_addition(state, addition, events) {
            stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// Multiply counters on target objects (default: double).
pub fn resolve_multiply(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (counter_type, multiplier) = match &ability.effect {
        Effect::MultiplyCounter {
            counter_type,
            multiplier,
            ..
        } => (counter_type.clone(), *multiplier as u32),
        _ => (CounterType::Plus1Plus1, 2),
    };

    let mut additions = Vec::new();
    for obj_id in resolve_defined_or_targets(state, ability) {
        let current = state
            .objects
            .get(&obj_id)
            .ok_or(EffectError::ObjectNotFound(obj_id))?
            .counters(Reader::Ability)
            .get(&counter_type)
            .copied()
            .unwrap_or(0);
        let to_add = current.saturating_mul(multiplier).saturating_sub(current);
        if to_add > 0 {
            // CR 701.10e: doubling counters gives the permanent that many
            // additional counters, so this must flow through the central
            // counter-addition path for replacement effects and per-turn
            // "counters you've put" history.
            additions.push(object_counter_addition(
                ability.controller,
                obj_id,
                counter_type.clone(),
                to_add,
                // CR 614.16: resolving-effect placements are eligible.
                CounterCause::ResolvingEffect,
                None,
            ));
        }
    }

    let completion =
        PendingEffectResolved::new(EffectKind::from(&ability.effect), ability.source_id);
    for (index, addition) in additions.iter().cloned().enumerate() {
        if !apply_object_counter_addition(state, addition, events) {
            stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
            return Ok(());
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2d + CR 118.12 + CR 122.1: True when a `RemoveCounter` effect used as
/// an optional "you may" gate cannot be performed — none of its resolved target
/// object(s) hold a matching counter that is *permitted to be removed*. "You may
/// remove a charge counter from this artifact" with zero charge counters (Sun
/// Droplet), or with the counter present but frozen by a `CountersCantBeRemoved`
/// static (Fear of Sleep Paralysis class).
///
/// CR 608.2d: a player can't choose an impossible option. Removing a counter that
/// isn't there — or one an effect forbids removing — does nothing, so the
/// up-front "you may" must not be offered. CR 118.12: the `EffectOutcome::
/// OptionalEffectPerformed` rider ("If you do, gain 1 life") checks whether the
/// player chose to perform the action; if the action is impossible the choice is
/// never offered, so the rider must not fire.
///
/// The recipient binding and the removable-counter filter are the resolver's own
/// authorities (`counter_removal_targets`, `removable_counter_entries`), so
/// feasibility and resolution can never diverge.
///
/// CR 118.3 + CR 118.12 + CR 608.2d: An optional exact counter removal ("you
/// may remove N [kind] counters from X. If you do, ...") requires at least N
/// removable matching counters — a player cannot choose to remove 3 counters
/// when only 2 exist and still claim the "If you do" reward (Magnanimous
/// Magistrate, Verazol, Mercurial Spelldancer, Nazar). Where the player chose
/// any number of objects (Garnet, Princess of Alexandria), one of them holding
/// the count is enough (CR 609.3). `UpTo` and "remove all"
/// (`Fixed(-1)`) remain feasible whenever at least 1 removable matching counter
/// exists (and an `UpTo` cap of 0 is infeasible). Returns `false` (feasible)
/// for any non-`RemoveCounter` effect so the caller's other arms are unaffected.
pub(crate) fn remove_counter_optional_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let Effect::RemoveCounter {
        counter_type,
        count,
        scope,
        ..
    } = &ability.effect
    else {
        return false;
    };
    if removal_owns_optional_choice(ability) {
        return false;
    }
    let (up_to_max, is_up_to) = count.peel_up_to();
    let required: u32 = if is_up_to {
        match remove_counter_choice_cap(state, up_to_max, ability) {
            Some(0) => return true,
            _ => 1,
        }
    } else if matches!(
        count,
        crate::types::ability::QuantityExpr::Fixed { value } if *value < 0
    ) {
        1
    } else {
        let raw_count = crate::game::quantity::resolve_quantity_with_targets(state, count, ability);
        if raw_count <= 0 {
            return true;
        }
        raw_count as u32
    };
    // The resolver's own recipient binding: a mass population, a tracked set,
    // or the chosen/anaphoric targets.
    let targets = counter_removal_targets(state, ability);
    let counter_match = counter_type
        .clone()
        .map_or(CounterMatch::Any, CounterMatch::OfType);
    let removable_on = |obj_id: &crate::types::identifiers::ObjectId| -> u32 {
        state.objects.get(obj_id).map_or(0, |obj| {
            removable_counter_entries(state, obj, &counter_match)
                .fold(0u32, |acc, (_, n)| acc.saturating_add(n))
        })
    };
    let feasible = match scope {
        CounterRemovalScope::Single => {
            if is_up_to {
                // CR 107.1c + CR 608.2d: `resolve_remove_interactive` takes only the first target
                // for `CounterRemovalScope::Single`, so feasibility checks that same first target.
                targets
                    .first()
                    .is_some_and(|obj_id| removable_on(obj_id) >= required)
            } else if ability
                .multi_target
                .as_ref()
                .is_some_and(|spec| spec.min_is_fixed_zero())
            {
                // CR 609.3: the player chose any number of objects, so an effect
                // that can't be done to one of them (its counters are gone) is
                // still done to the others. The count stays per object.
                targets
                    .iter()
                    .any(|obj_id| removable_on(obj_id) >= required)
            } else {
                // CR 118.3 + CR 608.2d: `resolve_remove` removes `required` from every target in
                // `targets`, so every target must hold at least `required` removable counters.
                !targets.is_empty()
                    && targets
                        .iter()
                        .all(|obj_id| removable_on(obj_id) >= required)
            }
        }
        // CR 609.3: mass removal removes from each permanent that has removable matching counters.
        CounterRemovalScope::All => targets.iter().any(|obj_id| removable_on(obj_id) > 0),
        // CR 118.3 + CR 608.2d: "from among" exact removal needs the full count across the pool.
        CounterRemovalScope::Among => {
            let total = targets
                .iter()
                .fold(0u32, |acc, obj_id| acc.saturating_add(removable_on(obj_id)));
            total >= required
        }
    };
    !feasible
}

/// CR 701.10e + CR 115.1 + CR 608.2d: the battlefield population a NON-TARGETED
/// counter multiplication acts on ("double the number of ... counters on each
/// <filter>"). `Some(ids)` when the ability genuinely names a described
/// population; `None` when it does not, so the caller keeps its ordinary
/// targeted / anaphoric resolution.
///
/// THE GATE — six refusal conditions, grouped into five bullets below (the
/// `multi_target` / `optional_targeting` pair shares one), and why this is not a
/// pool-scan fallback
/// (`effects/phase_out.rs`):
///  * `target_choice_timing == Resolution` is the LEADING conjunct and the only
///    one that is correct by construction. CR 115.10a: a clause with no literal
///    "target" names its recipient by description, and
///    `lower::target_choice_timing_for_clause` stamps exactly that clause
///    `Resolution`; a clause that DID say "target" keeps `Stack` and can never
///    reach this tier no matter what its target list looks like at resolution.
///    This is the same discriminator the source-attachment-host arm of
///    `resolve_defined_or_targets` already uses, further down this FILE (that is
///    a different function — this helper is called from it).
///  * `ability.targets.is_empty()` is a second, weaker guard and is NOT by itself
///    sufficient — do not restore the earlier claim that it reads a raw list.
///    `ability_utils::validate_targets_in_chain` REWRITES `targets` to the
///    CR 608.2b-legal subset before `stack.rs` resolves the ability, so a
///    targeted ability whose chosen target went stale can arrive here with an
///    EMPTY list. Nothing sweeps today only because CR 608.2b fizzling is
///    chain-wide (`targeting::check_fizzle`) and no counter-multiplication card
///    has a chain sibling that would keep such an ability resolving — an accident
///    of the corpus, not an invariant. The timing conjunct above is what makes it
///    an invariant. `targets.is_empty()` is also wrong in the other direction — a
///    `ChooseOneOf` branch injects a bookkeeping `TargetRef::Player` that is not
///    an object choice at all — so it must stay a conjunct rather than become the
///    test. (It is NOT reachable via chain propagation: `can_inherit_parent_
///    targets` in `effects/mod.rs` refuses to propagate into a `Resolution`-timed
///    node unless the effect names `ParentTarget`, so a descriptor node cannot
///    inherit its parent's targets.)
///  * CR 601.2c + CR 608.2b — `multi_target.is_none()` and `!optional_targeting`:
///    "up to N target ..." / "any number of target ..." may LEGALLY announce zero
///    targets (Zimone, Paradox Sculptor: `MultiTargetSpec { min: 0, max: 2 }`;
///    Kinetic Ooze: `{ min: 0, max: None }`). Empty targets there means the
///    controller chose none and the effect must affect NOTHING — the same refusal
///    `effects::resolved_battlefield_object_ids` states in `effects/mod.rs`.
///    This conjunct is NOT theoretical: without it, an "any number of other target
///    creatures" activation announced with zero targets doubles every matching
///    creature on the battlefield, INCLUDING THE OPPONENT'S. Guarded by the
///    apply()-level tests in this module and in `double.rs`.
///  * `!target.is_context_ref()`: `SelfRef` / `TriggeringSource` / `ParentTarget`
///    / `None` are deterministic anaphors resolved by the tiers above, not
///    populations. Defence in depth only, and stated as such rather than
///    oversold: every filter this refuses is ALSO refused by
///    `names_enumerable_population()` below — the unit variants fall into its
///    `_ => false` arm, a `chosen_player` filter is a CONTENTLESS `Typed` that
///    fails its `!type_filters.is_empty() || !properties.is_empty()` test, and an
///    `ExiledBySource` composite fails its every-leg test — so no input
///    discriminates it here. It is genuinely
///    load-bearing in the PARSER twin `counter_recipient_is_resolvable`, which
///    ADMITS anaphors — keep the two in step.
///  * `target.names_enumerable_population()`: the filter must actually DESCRIBE a
///    population. Without this, a recipient phrase the parser could not classify
///    at all (a contentless `Typed`, or `TargetFilter::Any`) matches every object
///    and doubles every counter on every permanent BOTH players control. The
///    parser keeps such a phrase at `Effect::unimplemented` (`counter.rs`), and
///    this is the second, independent guard. Note the predicate's documented
///    scope: it refuses UNCLASSIFIED recipients, not MISCLASSIFIED ones.
///
/// Upstream, the parser reaches this shape only for a clause with no literal
/// "target" (CR 115.10a), which `lower::target_choice_timing_for_clause` stamps
/// `TargetChoiceTiming::Resolution` so no target slot is ever built — a third
/// independent guard.
///
/// CR 702.26b: a phased-out permanent is treated as though it does not exist, so
/// the population comes from `battlefield_phased_in_ids()`.
///
/// ZONE SCOPE: the enumeration is the BATTLEFIELD only, and the gate's last
/// conjunct refuses anything else rather than answering a zone-qualified
/// recipient with a battlefield population. `names_enumerable_population()` is
/// zone-agnostic on purpose — it answers "does this describe a population", and
/// "each creature in your graveyard" (`Typed{[Creature], You, InZone(Graveyard)}`)
/// genuinely does — so the zone conjunct lives here, next to the enumeration it
/// constrains. Without it that filter resolves to nothing and the effect is a
/// SILENT NO-OP; with it the clause never lowers to an effect at all
/// (`counter.rs::recipient_zone_is_battlefield` is the parser half) and stays an
/// honest `Effect::unimplemented`. This is deliberately narrower than
/// `effects::resolved_battlefield_object_ids`, which honours
/// `TargetFilter::extract_in_zone()` and enumerates that zone; a future
/// zone-aware counter multiplication should route through that helper rather
/// than loosen this conjunct in place.
pub(super) fn nontargeted_counter_population_ids(
    state: &GameState,
    ability: &ResolvedAbility,
    target: &TargetFilter,
) -> Option<Vec<ObjectId>> {
    if ability.target_choice_timing != TargetChoiceTiming::Resolution
        || !ability.targets.is_empty()
        || ability.multi_target.is_some()
        || ability.optional_targeting
        || target.is_context_ref()
        || !target.names_enumerable_population()
        // CR 400.1: this enumeration is the BATTLEFIELD only (see ZONE SCOPE
        // above), so a zone-qualified recipient must not be answered with a
        // battlefield population. Every zone the filter names must be the
        // battlefield; naming none is the battlefield default. `counter.rs`'s
        // `recipient_zone_is_battlefield` is the parser half of this guard.
        || !target
            .population_zones()
            .iter()
            .all(|zone| *zone == Zone::Battlefield)
    {
        return None;
    }
    let effective_filter = crate::game::effects::resolved_object_filter(state, ability, target);
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    Some(
        state
            .battlefield_phased_in_ids()
            .into_iter()
            .filter(|id| {
                crate::game::filter::matches_target_filter(state, *id, &effective_filter, &ctx)
            })
            .collect(),
    )
}

/// CR 122.1: the objects a `RemoveCounter` node removes counters from. Shared
/// by `resolve_remove`, `remove_counter_optional_is_infeasible` and
/// `stack_reach`, so a pending node is read with the resolver's own binding.
pub(super) fn counter_removal_targets(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<crate::types::identifiers::ObjectId> {
    let Effect::RemoveCounter { scope, target, .. } = &ability.effect else {
        return resolve_defined_or_targets(state, ability);
    };
    match scope {
        // CR 122.1 + CR 115.10a + CR 608.2h: Determine the population as the
        // instruction applies. Earlier clauses' targets do not narrow it.
        CounterRemovalScope::All | CounterRemovalScope::Among => {
            super::resolved_battlefield_population_ids(state, ability, target)
        }
        CounterRemovalScope::Single => {
            if matches!(
                target,
                TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
            ) {
                crate::game::targeting::resolved_object_ids_for_filter(state, ability, target)
            } else {
                resolve_defined_or_targets(state, ability)
            }
        }
    }
}

/// Resolve targeting to object IDs using the typed TargetFilter.
pub(super) fn resolve_defined_or_targets(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<crate::types::identifiers::ObjectId> {
    let target_spec = match &ability.effect {
        Effect::MultiplyCounter { target, .. }
        | Effect::RemoveCounter { target, .. }
        // CR 122.1 + CR 603.2c: reproduction targets exactly like `PutCounter` —
        // `SelfRef` short-circuits to the source (Captain Marvel), a real target
        // falls through to the chosen-target return (Aragorn).
        | Effect::ReproduceEventCounters { target, .. }
        | Effect::PutCounter { target, .. } => Some(target),
        _ => None,
    };
    // CR 608.2b: do not replace an unavailable ParentTarget announcement
    // with an attack batch, event subject, attached host, or source.
    if matches!(target_spec, Some(TargetFilter::ParentTarget))
        && ability.has_authoritative_empty_binding()
    {
        return Vec::new();
    }

    // Whether the ability carries any chosen *object* target. The branch
    // resolver in `choose_one_of::resolve_branch` injects a bookkeeping
    // `TargetRef::Player(chooser)` into `ability.targets`, so a plain
    // `is_empty()` check would miss the "no object target was chosen" case for a
    // `ChooseOneOf` branch. Counter placement targets objects, so the
    // source-fallback below keys off the absence of object targets, not raw
    // emptiness.
    let has_object_target = ability
        .targets
        .iter()
        .any(|t| matches!(t, TargetRef::Object(_)));

    // The signature of a `ChooseOneOf` branch: `choose_one_of::resolve_branch`
    // stamps the chooser as `scoped_player` and injects a bookkeeping
    // `TargetRef::Player(chooser)` into `ability.targets`. It distinguishes a
    // branch lifted under a `SelfRef` parent (which surfaces no object target
    // slot) from a chain element whose object target was skipped or became
    // illegal. Any player that element still lists was targeted by the chain
    // ("target opponent gains control of ..."). See the `ParentTarget` arm below.
    let has_choice_bookkeeping_player = ability
        .scoped_player
        .is_some_and(|chooser| ability.targets.contains(&TargetRef::Player(chooser)));
    let has_player_target = ability
        .targets
        .iter()
        .any(|t| matches!(t, TargetRef::Player(_)));

    // CR 608.2c: SelfRef is the printed-name anaphor — always resolves to the
    // source object regardless of `ability.targets`. Mirrors the post-#323
    // short-circuit in `targeting::resolved_targets`. Without this, a chained
    // `PutCounter { target: SelfRef }` sub-ability would inherit the parent's
    // targets via chain propagation in `effects::mod.rs::resolve_ability_chain`.
    // CR 400.7: `self_ref_binding` is empty when the source left and returned
    // before resolution.
    if let Some(TargetFilter::SelfRef) = target_spec {
        return ability.self_ref_binding(state).into_iter().collect();
    }

    // CR 201.5a + CR 400.7: a granter named by a granted body is its stamped incarnation.
    if let Some(filter @ TargetFilter::GrantingObject { .. }) = target_spec {
        return crate::game::targeting::resolved_object_ids_for_filter(state, ability, filter);
    }

    // CR 608.2c (tier 2 of `resolved_targets`): `None` falls back to the source
    // object when no chosen targets were supplied — preserves the LTB
    // self-trigger anaphor ("put a +1/+1 counter on it"). Chain propagation
    // populates the slot for legitimately targeted sub-abilities, which never
    // reach this arm.
    if matches!(target_spec, Some(TargetFilter::None)) && ability.targets.is_empty() {
        return ability.self_ref_binding(state).into_iter().collect();
    }

    // CR 608.2c: A `ParentTarget` with no object target slot resolves to the
    // source ONLY for a `ChooseOneOf` of `PutCounter` branches lifted under a
    // `TargetOnly { target: SelfRef }` parent (Reluctant Role Model: "put a
    // flying, lifelink, or +1/+1 counter on it"). The SelfRef parent surfaces
    // no target slot, so the branch's propagated `ability.targets` carries only
    // the bookkeeping `TargetRef::Player(chooser)` that `resolve_branch` injects
    // — the signature that proves no object target was ever offered.
    //
    // CR 608.2b: This must NOT fire when an optional ("up to one target") object
    // slot WAS offered and the controller chose no target (Abigale: "up to one
    // other target creature ... Put ... counters ... on that creature"). There
    // the anaphor "that creature" has no referent, so this part of the effect
    // doesn't happen and no counters are placed. That case leaves `targets`
    // truly empty (no chosen object, no injected chooser), so falling through to
    // the no-op return below is correct — the source must not gain counters.
    if matches!(target_spec, Some(TargetFilter::ParentTarget))
        && !has_object_target
        && has_player_target
    {
        if has_choice_bookkeeping_player {
            return ability.self_ref_binding(state).into_iter().collect();
        }
        // CR 608.2b + CR 115.6: the object "it" names became illegal or was never chosen, so
        // this instruction does nothing. It never falls back to the source.
        return Vec::new();
    }

    // CR 508.1 + CR 603.2c + CR 608.2c (issue #5949): A batched attack trigger's
    // "each of them"/"those creatures" anaphor (`ParentTarget` with no chosen
    // object target) refers to the whole declared-attackers batch. Route through
    // the shared attack-trigger batch resolver — the exact path `Effect::Pump`
    // uses via `resolved_targets` for Champions from Beyond's "those creatures
    // get +4/+4" — so the counter is placed on every attacker (Vrestin,
    // Menoptra Leader). Non-attack `ParentTarget` contexts return `None` here
    // and fall through to the existing event-context resolution below.
    if matches!(target_spec, Some(TargetFilter::ParentTarget))
        && !has_object_target
        && !has_choice_bookkeeping_player
    {
        if let Some(targets) =
            crate::game::targeting::parent_target_refs_from_attack_trigger_context(state)
        {
            return targets
                .into_iter()
                .filter_map(|target| match target {
                    TargetRef::Object(id) => Some(id),
                    TargetRef::Player(_) => None,
                })
                .collect();
        }
    }

    // CR 608.2c + CR 122.1: `ParentTargetSlot { index }` — a later counter
    // instruction that refers to a specific earlier declared target slot ("put a
    // +1/+1 counter on the creature you control", index 0). The counter node's
    // local `ability.targets` may have been replaced with the most-recent parent
    // slot by chain propagation, so resolve against the flattened chain root
    // through the single slot authority in `targeting`.
    //
    // CR 608.2b + CR 400.7 + CR 603.7c: the authority indexes the declared
    // slots first and only then drops the selected referent when it was an
    // illegal target at resolution or its pin went stale, so no later slot is
    // renumbered. Never pre-filter the slot list itself — see the standing
    // constraint recorded at the `ParentTargetSlot` arm in
    // `targeting::resolved_object_ids_for_filter_with_context`.
    if let Some(TargetFilter::ParentTargetSlot { index }) = target_spec {
        return crate::game::targeting::resolve_live_parent_slot_from_root(state, ability, *index)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }

    // CR 608.2k: "the exiled card" — an untargeted reference to the object
    // referred to by this ability's cost (Jhoira of the Ghitu: "Put four time
    // counters on the exiled card"). Resolved from the recursively-stamped
    // `cost_paid_object`; mirrors the `resolved_targets` chokepoint arm.
    if let Some(TargetFilter::CostPaidObject) = target_spec {
        // CR 400.7: the shared live-reference guard — a departed/returned
        // referent yields nothing rather than a same-id object.
        return ability
            .cost_paid_object
            .iter()
            .filter_map(|snap| snap.live_object_id(state))
            .collect();
    }

    // CR 608.2c: A `ParentTarget` in a chained counter effect refers to the
    // object chosen by the parent instruction. Prefer that propagated object
    // target over the triggering event context; for a landfall trigger, the
    // latter is the entering land rather than the creature chosen by the
    // player. The object guard deliberately excludes the chooser-only target
    // bookkeeping used by `ChooseOneOf` branches above.
    if matches!(target_spec, Some(TargetFilter::ParentTarget)) && has_object_target {
        return ability
            .live_object_targets(state)
            .into_iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(id),
                TargetRef::Player(_) => None,
            })
            .collect();
    }

    if let Some(filter) = target_spec {
        if matches!(
            filter,
            TargetFilter::TrackedSet { .. } | TargetFilter::TrackedSetFiltered { .. }
        ) {
            return crate::game::targeting::resolved_object_ids_for_filter(state, ability, filter);
        }
        // CR 400.7 + CR 608.2k: an event subject binds only while it can be found.
        if let Some(ids) =
            crate::game::targeting::bound_event_referent_objects(state, ability, filter)
        {
            return ids;
        }
        // CR 400.7 + CR 608.2k: the event's object became a new object; the raw
        // read below must not find it by id.
        if matches!(filter, TargetFilter::ParentTarget)
            && crate::game::targeting::untargeted_parent_referent_is_unfindable(state, ability)
        {
            return Vec::new();
        }
        let event_targets =
            crate::game::targeting::resolve_event_context_targets(state, filter, ability.source_id);
        if !event_targets.is_empty() {
            return event_targets
                .into_iter()
                .filter_map(|target| match target {
                    TargetRef::Object(id) => Some(id),
                    TargetRef::Player(_) => None,
                })
                .collect();
        }
        if let Some(hosts) =
            crate::game::targeting::resolution_bound_attachment_hosts(state, ability, filter)
        {
            return hosts;
        }
    }

    if let Effect::MultiplyCounter { target, .. } = &ability.effect {
        if let Some(population) = nontargeted_counter_population_ids(state, ability, target) {
            return population;
        }
    }

    // CR 400.7 + CR 603.7c: a delayed counter effect's pinned referent that
    // became a new object is dropped. Substitution only: the source-fallback
    // arms and the attack-batch arm above all key off `has_object_target` /
    // `has_choice_bookkeeping_player`, computed from the RAW `ability.targets`,
    // so those preconditions stay intact and an emptied list here cannot
    // re-bind to a different object. No early return, hence no EffectResolved
    // question.
    //
    // This is `lagrella, the magpie`'s route: her delayed `PutCounter` reaches
    // here with the returned card in `targets`. She is correct only because the
    // pin is never STAMPED for her (her condition names the referent's own
    // entry) — not because this read is exempted.
    ability
        .live_object_targets(state)
        .into_iter()
        .filter_map(|t| {
            if let TargetRef::Object(id) = t {
                Some(id)
            } else {
                None
            }
        })
        .collect()
}

/// CR 122.5 + CR 608.2d: the kinds of counter that can be moved from `source_id`
/// onto `destination_id`: present on the first, removable from it, and able to
/// be put on the second. Sorted, so the offered order does not follow `HashMap`
/// iteration.
fn movable_counter_kinds(
    state: &GameState,
    actor: PlayerId,
    source_id: ObjectId,
    destination_id: ObjectId,
) -> Vec<CounterType> {
    // CR 122.5: a counter can't be moved from an object onto itself.
    if source_id == destination_id {
        return Vec::new();
    }
    let Some(source) = state.objects.get(&source_id) else {
        return Vec::new();
    };
    let prohibitions = replacement::CounterPlacementProhibitions::active(state);
    let mut kinds: Vec<CounterType> = removable_counter_entries(state, source, &CounterMatch::Any)
        .map(|(kind, _)| kind)
        .filter(|kind| {
            !prohibitions.forbid_object_counters(
                state,
                actor,
                destination_id,
                (*kind).clone(),
                1,
                CounterCause::ResolvingEffect,
            )
        })
        .cloned()
        .collect();
    kinds.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    kinds
}

/// CR 608.2d: the offered option "move one counter of `kind`", bound to the two
/// objects already determined for this resolution.
fn counter_move_branch(
    kind: CounterType,
    source_id: ObjectId,
    destination_id: ObjectId,
) -> AbilityDefinition {
    let description = format!("move a {} counter", kind.display_phrase());
    AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::MoveCounters {
            source: TargetFilter::SpecificObject { id: source_id },
            counter_type: Some(kind),
            count: Some(QuantityExpr::Fixed { value: 1 }),
            mode: CounterTransferMode::Move,
            selection: CounterMoveSelection::StackTarget,
            target: TargetFilter::SpecificObject { id: destination_id },
        },
    )
    .description(description)
}

/// CR 122.5 / CR 122.8: Read counters from source and transfer them to target.
/// True move effects remove counters from the source. "Put its counters on"
/// effects copy matching counters from source/LKI state without removal.
pub fn resolve_move(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (source_filter, counter_type_filter, count, mode, selection, target_filter) =
        match &ability.effect {
            Effect::MoveCounters {
                source,
                counter_type,
                count,
                mode,
                selection,
                target,
            } => (
                source,
                counter_type.as_ref(),
                count.as_ref(),
                *mode,
                *selection,
                target,
            ),
            _ => return Ok(()),
        };

    let transfer_limit = count
        .map(|expr| crate::game::quantity::resolve_quantity_with_targets(state, expr, ability))
        .map(|value| value.max(0) as u32);

    // CR 608.2c + CR 122.5: "moved this way" counts this instruction's own moves.
    // Start at zero after the printed count is read ("move that many"), so a move
    // that does nothing reports zero, not an earlier instruction's amount.
    if mode == CounterTransferMode::Move {
        publish_counter_removal_total(state, 0, None);
    }

    let source_ids = resolve_counter_transfer_sources(state, ability, source_filter, mode);
    if mode == CounterTransferMode::Move {
        match selection {
            CounterMoveSelection::StackTargetAnyNumber => {
                let dest_ids = resolve_counter_transfer_destinations(
                    state,
                    ability,
                    source_filter,
                    target_filter,
                );
                return resolve_stack_target_move_distribution(
                    state,
                    ability,
                    source_ids,
                    dest_ids,
                    counter_type_filter,
                    events,
                );
            }
            CounterMoveSelection::ResolutionDistributionAnyNumber => {
                return resolve_move_distribution(
                    state,
                    ability,
                    source_ids,
                    counter_type_filter,
                    target_filter,
                    events,
                );
            }
            CounterMoveSelection::StackTarget => {}
        }
    }

    let dest_ids =
        resolve_counter_transfer_destinations(state, ability, source_filter, target_filter);

    if source_ids.is_empty() || dest_ids.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    if mode != CounterTransferMode::Move {
        // CR 122.1 / CR 122.5: Non-move counter transfers copy counters by
        // placing new counters, so each addition goes through the replacement
        // pipeline rather than the atomic move-counter path.
        let mut additions = Vec::new();
        for source_id in source_ids {
            let source_counters = counter_transfer_source_counters(
                state,
                source_id,
                mode,
                counter_type_filter,
                ability,
            );
            if source_counters.is_empty() {
                continue;
            }
            let mut remaining = transfer_limit;
            for dest_id in &dest_ids {
                for (ct, available) in &source_counters {
                    let count = remaining.map_or(*available, |limit| limit.min(*available));
                    if count == 0 {
                        continue;
                    }
                    additions.push(object_counter_addition(
                        ability.controller,
                        *dest_id,
                        ct.clone(),
                        count,
                        // CR 614.16: resolving-effect placements are eligible.
                        CounterCause::ResolvingEffect,
                        None,
                    ));
                    if let Some(limit) = remaining.as_mut() {
                        *limit = limit.saturating_sub(count);
                    }
                }
            }
        }

        let completion =
            PendingEffectResolved::new(EffectKind::from(&ability.effect), ability.source_id);
        for (index, addition) in additions.iter().cloned().enumerate() {
            if !apply_object_counter_addition(state, addition, events) {
                stash_pending_counter_additions(state, additions[index + 1..].to_vec(), completion);
                return Ok(());
            }
        }
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // CR 608.2d: "move a counter" names no kind, so the controller chooses one as
    // the effect is applied, among the kinds that can be moved (CR 122.5). One
    // such kind needs no choice.
    let sole_kind;
    let counter_type_filter = match (counter_type_filter, transfer_limit, source_ids.as_slice()) {
        (None, Some(1), &[source_id]) => {
            let destination_id = dest_ids[0];
            let kinds = movable_counter_kinds(state, ability.controller, source_id, destination_id);
            match kinds.as_slice() {
                [] => {
                    events.push(GameEvent::EffectResolved {
                        kind: EffectKind::from(&ability.effect),
                        source_id: ability.source_id,
                        subject: None,
                    });
                    return Ok(());
                }
                [kind] => {
                    sole_kind = kind.clone();
                    Some(&sole_kind)
                }
                _ => {
                    let branches = kinds
                        .into_iter()
                        .map(|kind| counter_move_branch(kind, source_id, destination_id))
                        .collect();
                    // The chain walker parks the parent's `sub_ability` behind
                    // this prompt, so the choice carries none of its own.
                    let choice = ResolvedAbility::new(
                        Effect::ChooseOneOf {
                            chooser: PlayerFilter::Controller,
                            branches,
                            kind: ChooseOneOfKind::Ordinary,
                        },
                        Vec::new(),
                        ability.source_id,
                        ability.controller,
                    );
                    return super::choose_one_of::resolve(state, &choice, events);
                }
            }
        }
        (filter, _, _) => filter,
    };

    for source_id in source_ids {
        let source_counters =
            counter_transfer_source_counters(state, source_id, mode, counter_type_filter, ability);

        if source_counters.is_empty() {
            continue;
        }

        let mut remaining = transfer_limit;
        let destinations: &[ObjectId] = if mode == CounterTransferMode::Move {
            &dest_ids[..1]
        } else {
            &dest_ids
        };

        for dest_id in destinations.iter().copied() {
            if mode == CounterTransferMode::Move && source_id == dest_id {
                continue;
            }
            for (ct, available) in &source_counters {
                let count = remaining.map_or(*available, |limit| limit.min(*available));
                if count == 0 {
                    continue;
                }
                if !move_counter_with_replacement(
                    state,
                    ability.controller,
                    source_id,
                    dest_id,
                    ct.clone(),
                    count,
                    // CR 614.16: move producers pass the initiating cause —
                    // this transfer is initiated by a resolving effect.
                    CounterCause::ResolvingEffect,
                    events,
                ) {
                    return Ok(());
                }
                if let Some(limit) = remaining.as_mut() {
                    *limit = limit.saturating_sub(count);
                }
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

fn resolve_move_distribution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    source_ids: Vec<ObjectId>,
    counter_type_filter: Option<&CounterType>,
    target_filter: &TargetFilter,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Some(source_id) = source_ids.first().copied() else {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };

    let available = counter_transfer_source_counters(
        state,
        source_id,
        CounterTransferMode::Move,
        counter_type_filter,
        ability,
    );
    let destinations =
        resolution_counter_move_destinations(state, ability, target_filter, source_id);

    if available.is_empty() || destinations.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    state.set_waiting_for(WaitingFor::MoveCountersDistribution {
        player: ability.controller,
        source_id,
        counter_type: counter_type_filter.cloned(),
        available,
        destinations,
        pending_effect: Box::new(ability.clone()),
    });
    Ok(())
}

fn resolve_stack_target_move_distribution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    source_ids: Vec<ObjectId>,
    dest_ids: Vec<ObjectId>,
    counter_type_filter: Option<&CounterType>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Some(source_id) = source_ids.first().copied() else {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };
    let destinations: Vec<ObjectId> = dest_ids
        .into_iter()
        .filter(|dest_id| *dest_id != source_id)
        .take(1)
        .collect();
    let available = counter_transfer_source_counters(
        state,
        source_id,
        CounterTransferMode::Move,
        counter_type_filter,
        ability,
    );

    if available.is_empty() || destinations.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    state.set_waiting_for(WaitingFor::MoveCountersDistribution {
        player: ability.controller,
        source_id,
        counter_type: counter_type_filter.cloned(),
        available,
        destinations,
        pending_effect: Box::new(ability.clone()),
    });
    Ok(())
}

fn resolution_counter_move_destinations(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    source_id: ObjectId,
) -> Vec<ObjectId> {
    let effective_filter =
        crate::game::effects::resolved_object_filter(state, ability, target_filter);
    let ctx = crate::game::filter::FilterContext::from_ability(ability);
    state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter(|id| *id != source_id)
        .filter(|id| {
            crate::game::filter::matches_target_filter(state, *id, &effective_filter, &ctx)
        })
        .collect()
}

pub(crate) fn validate_and_queue_counter_move_distribution(
    state: &mut GameState,
    selections: &[CounterMoveChoice],
    source_id: ObjectId,
    available: &[(CounterType, u32)],
    destinations: &[ObjectId],
    pending_effect: &ResolvedAbility,
) -> Result<(), EffectError> {
    let mut seen_choices = HashSet::new();
    let mut requested_by_type: Vec<(CounterType, u32)> = Vec::new();
    let mut moves = Vec::new();

    for selection in selections {
        if selection.count == 0 {
            return Err(EffectError::InvalidParam(
                "counter move selections must have positive counts".to_string(),
            ));
        }
        if !destinations.contains(&selection.destination_id) {
            return Err(EffectError::InvalidParam(
                "counter move destination is not legal".to_string(),
            ));
        }
        if !seen_choices.insert((selection.destination_id, selection.counter_type.clone())) {
            return Err(EffectError::InvalidParam(
                "counter move destination and counter type pairs must be unique".to_string(),
            ));
        }

        if let Some((_, total)) = requested_by_type
            .iter_mut()
            .find(|(ct, _)| *ct == selection.counter_type)
        {
            *total = total.saturating_add(selection.count);
        } else {
            requested_by_type.push((selection.counter_type.clone(), selection.count));
        }

        moves.push(PendingCounterMove {
            actor: pending_effect.controller,
            source_id,
            destination_id: selection.destination_id,
            counter_type: selection.counter_type.clone(),
            remove_count: selection.count,
            add_count: selection.count,
            // CR 614.16: distribution moves are initiated by the resolving
            // effect that opened the distribution prompt.
            cause: CounterCause::ResolvingEffect,
        });
    }

    for (counter_type, requested) in requested_by_type {
        let available_count = available
            .iter()
            .find(|(ct, _)| *ct == counter_type)
            .map(|(_, count)| *count)
            .unwrap_or(0);
        if requested > available_count {
            return Err(EffectError::InvalidParam(
                "counter move request exceeds available counters".to_string(),
            ));
        }
    }

    state.push_counter_moves(PendingCounterMoveQueue {
        remaining: moves,
        effect_kind: EffectKind::from(&pending_effect.effect),
        source_id: pending_effect.source_id,
    });
    Ok(())
}

fn resolve_counter_transfer_sources(
    state: &GameState,
    ability: &ResolvedAbility,
    source_filter: &TargetFilter,
    mode: CounterTransferMode,
) -> Vec<ObjectId> {
    // CR 608.2b: an unavailable source announcement supplies no information.
    if matches!(source_filter, TargetFilter::ParentTarget)
        && ability.has_authoritative_empty_binding()
    {
        return Vec::new();
    }
    if matches!(source_filter, TargetFilter::SelfRef | TargetFilter::None) {
        return match mode {
            // CR 122.8 + CR 608.2h: a triggered ability that puts "this
            // creature's counters" on another object reads the counters the
            // source had (its departure's last known information once it has
            // left); it does not act on the source, so the source need not be
            // found.
            CounterTransferMode::Put if ability.trigger_source.is_some() => {
                vec![ability.source_id]
            }
            // CR 400.7: moving counters (CR 122.5) removes them from the source,
            // which acts on it, so the source must still be found; any other
            // ability's put keeps the same binding.
            CounterTransferMode::Move | CounterTransferMode::Put => {
                ability.self_ref_binding(state).into_iter().collect()
            }
        };
    }

    // CR 122.8 + CR 608.2h: putting "those counters" reads the departed object's
    // information (The Ozolith); moving them (CR 122.5) acts on the source, so
    // it must still be the object the event named.
    let source = match mode {
        // allow-raw-event-referent: CR 608.2h information read of the departed object's counters
        CounterTransferMode::Put => crate::game::targeting::resolve_event_context_target(
            state,
            source_filter,
            ability.source_id,
        ),
        CounterTransferMode::Move => {
            crate::game::targeting::affected_event_context_target(state, ability, source_filter)
        }
    };
    if let Some(TargetRef::Object(id)) = source {
        return vec![id];
    }

    ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .take(1)
        .collect()
}

fn resolve_counter_transfer_destinations(
    state: &GameState,
    ability: &ResolvedAbility,
    source_filter: &TargetFilter,
    target_filter: &TargetFilter,
) -> Vec<ObjectId> {
    // CR 608.2b: an unavailable destination cannot be replaced by event context.
    if matches!(target_filter, TargetFilter::ParentTarget)
        && ability.has_authoritative_empty_binding()
    {
        return Vec::new();
    }
    if matches!(target_filter, TargetFilter::SelfRef | TargetFilter::None) {
        return ability.self_ref_binding(state).into_iter().collect();
    }

    if matches!(target_filter, TargetFilter::LastCreated) {
        return crate::game::targeting::resolve_event_context_targets(
            state,
            target_filter,
            ability.source_id,
        )
        .into_iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(id),
            TargetRef::Player(_) => None,
        })
        .collect();
    }

    // CR 400.7 + CR 608.2k: an event-subject destination binds only while it can be found.
    if let Some(ids) =
        crate::game::targeting::bound_event_referent_objects(state, ability, target_filter)
    {
        return ids;
    }
    if let Some(TargetRef::Object(id)) =
        crate::game::targeting::affected_event_context_target(state, ability, target_filter)
    {
        return vec![id];
    }

    let skip_source_slot = !source_filter.is_context_ref();
    ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .skip(usize::from(skip_source_slot))
        .collect()
}

fn counter_transfer_source_counters(
    state: &GameState,
    source_id: ObjectId,
    mode: CounterTransferMode,
    counter_type_filter: Option<&CounterType>,
    ability: &ResolvedAbility,
) -> Vec<(CounterType, u32)> {
    let counters = match mode {
        // CR 122.5: moving a counter removes it from the object it is on, so
        // only the live object's counters can move.
        CounterTransferMode::Move => live_counters(state, source_id),
        CounterTransferMode::Put => put_source_counters(state, source_id, ability),
    };

    counters
        .into_iter()
        .filter(|(ct, count)| *count > 0 && counter_type_filter.is_none_or(|filter| filter == ct))
        .collect()
}

fn live_counters(
    state: &GameState,
    object_id: ObjectId,
) -> std::collections::HashMap<CounterType, u32> {
    state
        .objects
        .get(&object_id)
        .map(|obj| obj.counters(Reader::Ability).clone())
        .unwrap_or_default()
}

/// CR 122.8 + CR 608.2h + CR 400.7: the counters a "put its counters on"
/// instruction reproduces from `source_id`, in precedence order:
///
/// 1. The departure that fired (or created) this ability, when it is the
///    source's battlefield departure: that event's record is the departed
///    object's last known information.
/// 2. This triggered ability's own source, when `source_id` is it. While the
///    ability can find that source in the public zone it was expected to be
///    in, its current counters answer (CR 608.2h): the captured incarnation
///    itself, or the object this same effect moved back into that zone, which
///    the effect can find (CR 400.7j). Otherwise — this effect moved it into
///    another zone, or it left that zone some other way, whether or not it
///    came back as a new object (CR 400.7) — the answer is that incarnation's
///    last known information, never the live same-id object and never the
///    ObjectId-keyed LKI cache, which a later incarnation may have overwritten.
/// 3. Any other source: its live counters, else the ObjectId-keyed LKI cache.
fn put_source_counters(
    state: &GameState,
    source_id: ObjectId,
    ability: &ResolvedAbility,
) -> std::collections::HashMap<CounterType, u32> {
    if let Some(counters) = departure_counters_for_counter_reproduction(
        state,
        source_id,
        ability.context.creation_lookback_event.as_deref(),
    ) {
        return counters;
    }

    if let Some(source) = ability.trigger_source.as_ref().filter(|source| {
        source_id == ability.source_id && source.identity.reference.object_id == source_id
    }) {
        // CR 608.2h + CR 400.7j: current information only for the object the
        // ability can find, and only in its expected zone.
        let found_in_expected_zone = ability.source_is_current(state)
            && state
                .objects
                .get(&source_id)
                .is_some_and(|object| object.zone == source.identity.expected_zone);
        return if found_in_expected_zone {
            live_counters(state, source_id)
        } else {
            captured_source_last_known_counters(state, source)
        };
    }

    let counters = live_counters(state, source_id);
    if !counters.is_empty() {
        return counters;
    }
    state
        .lki_cache
        .get(&source_id)
        .map(|lki| lki.counters.read(Reader::Ability).clone())
        .unwrap_or_default()
}

/// CR 608.2h + CR 400.7: the last known counters of a triggered ability's
/// captured source incarnation after it left its expected zone. An incarnation
/// leaves a zone only once, so the latest zone change recorded with that exact
/// identity is the move it left by, and that record's snapshot is its last
/// known information; without one this turn, the ability's own capture is the
/// latest information the engine holds.
fn captured_source_last_known_counters(
    state: &GameState,
    source: &crate::types::game_state::TriggerSourceContext,
) -> std::collections::HashMap<CounterType, u32> {
    state
        .zone_changes_this_turn
        .iter()
        .rev()
        .find_map(|record| {
            record
                .trigger_source_context()
                .filter(|departed| departed.identity.reference == source.identity.reference)
        })
        .unwrap_or(source)
        .lki
        .counters
        .read(Reader::Ability)
        .clone()
}

/// CR 122.8 + CR 603.7 + CR 603.10a: the departure a counter reproduction reads.
/// A phase-delayed ability carries the departure it was created under
/// (`creation_lookback_event`) because the phase event that fires it names no
/// object; every other resolution reads the event that fired it.
fn departure_counters_for_counter_reproduction(
    state: &GameState,
    source_id: ObjectId,
    creation_lookback_event: Option<&GameEvent>,
) -> Option<std::collections::HashMap<CounterType, u32>> {
    let Some(
        event @ GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Battlefield),
            ..
        },
    ) = creation_lookback_event.or(state.current_trigger_event.as_ref())
    else {
        return None;
    };
    if *object_id != source_id {
        return None;
    }

    // CR 122.8 + CR 400.7 + CR 608.2h: a dies trigger that puts the departed
    // object's counters on another object reproduces the old incarnation's LKI
    // counters, not counters on a same-id object that later returned.
    Some(
        match crate::types::game_state::battlefield_departure_trigger_source_context(event) {
            BattlefieldDepartureSourceContext::Present(context) => {
                context.lki.counters.read(Reader::Ability).clone()
            }
            BattlefieldDepartureSourceContext::Absent => state
                .lki_cache
                .get(object_id)
                .map(|lki| lki.counters.read(Reader::Ability).clone())
                .unwrap_or_default(),
            BattlefieldDepartureSourceContext::Malformed => Default::default(),
        },
    )
}

/// CR 122.5 + CR 608.2d: an optional fixed stack-target counter move is
/// impossible only when the resolver's own source/destination/counter census
/// cannot produce a positive valid commit. This deliberately does not predict
/// replacement effects or interactive move-selection modes; those remain
/// offerable rather than being incorrectly suppressed.
pub(crate) fn move_counters_optional_is_infeasible(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let Effect::MoveCounters {
        source,
        counter_type,
        count,
        mode: CounterTransferMode::Move,
        selection: CounterMoveSelection::StackTarget,
        target,
    } = &ability.effect
    else {
        return false;
    };

    let transfer_limit = count
        .as_ref()
        .map(|expr| crate::game::quantity::resolve_quantity_with_targets(state, expr, ability))
        .map(|value| value.max(0) as u32);
    if transfer_limit == Some(0) {
        return true;
    }

    let source_ids =
        resolve_counter_transfer_sources(state, ability, source, CounterTransferMode::Move);
    let destination_ids = resolve_counter_transfer_destinations(state, ability, source, target);
    let Some(destination_id) = destination_ids.first().copied() else {
        return true;
    };
    let has_committable_move = source_ids.into_iter().any(|source_id| {
        counter_transfer_source_counters(
            state,
            source_id,
            CounterTransferMode::Move,
            counter_type.as_ref(),
            ability,
        )
        .into_iter()
        .any(|(counter_type, available)| {
            let count = transfer_limit.map_or(available, |limit| limit.min(available));
            counter_move_commit_is_valid(
                state,
                &PendingCounterMove {
                    actor: ability.controller,
                    source_id,
                    destination_id,
                    counter_type,
                    remove_count: count,
                    add_count: count,
                    cause: CounterCause::Other,
                },
            )
        })
    });

    !has_committable_move
}

fn counter_count(state: &GameState, object_id: ObjectId, counter_type: &CounterType) -> u32 {
    state
        .objects
        .get(&object_id)
        .and_then(|obj| obj.counters(Reader::Ability).get(counter_type).copied())
        .unwrap_or(0)
}

/// Remove counters from target objects, clamping at 0.
/// CR 122.1: When counter_type is empty, removes counters of every type (Vampire Hexmage).
pub fn resolve_remove(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::RemoveCounter {
        counter_type,
        count,
        scope,
        target,
        ..
    } = &ability.effect
    else {
        return Err(EffectError::InvalidParam("expected counter removal".into()));
    };
    let scope = *scope;
    // CR 107.1c + CR 608.2d: UpTo preserves the chooser's election even
    // when the evaluated maximum is zero.
    if let (max, true) = count.peel_up_to() {
        let max_total = remove_counter_choice_cap(state, max, ability);
        return resolve_remove_interactive(
            state,
            ability,
            scope,
            counter_type.clone(),
            max_total,
            events,
        );
    }
    if scope == CounterRemovalScope::Among {
        return Err(EffectError::InvalidParam(
            "from-among counter removal requires an up-to count".into(),
        ));
    }
    let raw_count = crate::game::quantity::resolve_quantity_with_targets(state, count, ability);

    // CR 122.1: a mass removal whose recipient is a player population removes
    // counters from players, not permanents. Enumerate the players matching the
    // population filter and remove counters from each of them.
    if matches!(target, TargetFilter::PlayerMatching { .. }) {
        return resolve_remove_players(state, ability, counter_type, raw_count, events);
    }

    let targets = counter_removal_targets(state, ability);

    // CR 608.2d: A finite untyped single removal ("remove a counter from target
    // permanent", Thrull Parasite) gives the controller the choice of which counter
    // to remove when the target has more than one kind that can be removed. The
    // prompt lists the same removable kinds this check counts.
    if counter_type.is_none() && scope == CounterRemovalScope::Single && raw_count > 0 {
        if let [target] = targets.as_slice() {
            let budgets = counter_removal_budgets(state, [*target], &CounterMatch::Any);
            if budgets
                .first()
                .is_some_and(|budget| budget.counters.len() > 1)
            {
                return resolve_remove_interactive(
                    state,
                    ability,
                    scope,
                    None,
                    Some(raw_count as u32),
                    events,
                );
            }
        }
    }

    let mut remaining = VecDeque::new();
    for obj_id in targets {
        // Build the list of (counter_type, count) pairs to remove.
        let removals: Vec<(CounterType, u32)> = if let Some(counter_type) = counter_type {
            let available = counter_count(state, obj_id, counter_type);
            if available == 0 && scope == CounterRemovalScope::All {
                // CR 609.3: removing a counter from an object that has none of
                // that kind is impossible, so a mass removal ("remove a -1/-1
                // counter from each creature you control") queues a row only for
                // the members that have one, not for every member of the
                // population. A single chosen object keeps its row unchanged.
                Vec::new()
            } else {
                // CR 122.1: count == -1 means "remove all" — resolve to the actual counter count.
                let counter_num = if raw_count < 0 {
                    available
                } else {
                    raw_count as u32
                };
                vec![(counter_type.clone(), counter_num)]
            }
        } else {
            // Remove all counter types. count == -1 means remove all of each type;
            // a positive count removes that many in total. A single target with
            // more than one removable kind asked its controller above (CR 608.2d),
            // so a finite single removal reaching here has at most one kind to take.
            // CR 122.1 + CR 101.2: only counters that can be removed are walked.
            let mut counters: Vec<(CounterType, u32)> = state
                .objects
                .get(&obj_id)
                .map(|obj| {
                    removable_counter_entries(state, obj, &CounterMatch::Any)
                        .map(|(ct, v)| (ct.clone(), v))
                        .collect()
                })
                .unwrap_or_default();
            order_untyped_removal_kinds(&mut counters, scope, raw_count);
            if raw_count < 0 {
                counters
            } else {
                let mut budget = raw_count as u32;
                counters
                    .into_iter()
                    .filter_map(|(ct, available)| {
                        if budget == 0 {
                            return None;
                        }
                        let to_remove = available.min(budget);
                        budget -= to_remove;
                        Some((ct, to_remove))
                    })
                    .collect()
            }
        };

        remaining.extend(removals.into_iter().filter_map(|(counter_type, count)| {
            (count > 0).then_some(PendingCounterRemoval {
                object_id: obj_id,
                counter_type,
                count,
            })
        }));
    }

    // CR 107.1: counter counts have no rules maximum, but the queue total is a
    // fixed-width `u32` over every queued removal (two permanents with 2^31
    // counters each already exceed it). It is a diagnostic aggregate, so it
    // saturates; each queued entry keeps its true count.
    let total = remaining
        .iter()
        .fold(0u32, |total, entry| total.saturating_add(entry.count));
    state.push_counter_removals(PendingCounterRemovalQueue {
        remaining,
        effect_kind: EffectKind::from(&ability.effect),
        source_ability_id: ability.source_id,
        total,
        applied_total: 0,
        in_flight: None,
        result_producer: counter_removal_producer(state, ability)?,
    });
    drain_pending_counter_removals(state, events);

    Ok(())
}

/// CR 122.1: Remove counters of a single type (or every type when
/// `counter_type` is `None`) from every player in a mass population. The count
/// is `raw_count`: a negative value ("remove all") strips every counter of the
/// named kind from each player; a finite value removes at most that many per
/// player. Returns nothing on empty populations — an honest no-op, since no
/// player had any counters of the kind.
///
/// Object-only counter kinds (`+1/+1`, loyalty, time, …) cannot exist on a
/// player, so a named non-generic kind is a no-op here. Poison and energy live
/// in dedicated fields; the named player-counter kinds (experience, rad,
/// ticket) and generic Oracle-text counter kinds (e.g. "point") live in maps.
fn resolve_remove_players(
    state: &mut GameState,
    ability: &ResolvedAbility,
    counter_type: &Option<CounterType>,
    raw_count: i32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::RemoveCounter { target, .. } = &ability.effect else {
        return Err(EffectError::InvalidParam("expected counter removal".into()));
    };
    let TargetFilter::PlayerMatching { player } = target else {
        return Err(EffectError::InvalidParam(
            "expected player population".into(),
        ));
    };

    let apnap = crate::game::players::apnap_order(state);
    let player_ids = super::player_scope_members(state, player, ability, apnap);

    let mut removed_total = 0u32;
    for player_id in player_ids {
        let eliminated = state
            .players
            .iter()
            .any(|p| p.id == player_id && p.is_eliminated);
        if eliminated {
            continue;
        }
        if let Some(counter_type) = counter_type {
            if let CounterType::Generic(_) = counter_type {
                let available = state
                    .players
                    .iter()
                    .find(|p| p.id == player_id)
                    .map(|p| p.generic_player_counter(counter_type))
                    .unwrap_or(0);
                if available == 0 {
                    continue;
                }
                let num = if raw_count < 0 {
                    available
                } else {
                    raw_count as u32
                }
                .min(available);
                let removed = state
                    .players
                    .get_mut(player_id.0 as usize)
                    .expect("live player")
                    .remove_generic_player_counters(counter_type, num);
                removed_total = removed_total.saturating_add(removed);
            }
        } else {
            // CR 122.1: drain every counter kind on the player. Snapshot every
            // count under one immutable borrow, then mutate — the borrow must
            // end before `drain_player_counter_kind` / `get_mut` borrow `state`
            // mutably.
            let player_ref = state
                .players
                .iter()
                .find(|p| p.id == player_id)
                .expect("live player");
            let poison = player_ref.poison_counters;
            let energy = player_ref.energy;
            let named: Vec<(PlayerCounterKind, u32)> = [
                PlayerCounterKind::Experience,
                PlayerCounterKind::Rad,
                PlayerCounterKind::Ticket,
            ]
            .into_iter()
            .map(|kind| (kind, player_ref.player_counter(&kind)))
            .collect();
            let generics: Vec<(CounterType, u32)> = player_ref
                .generic_player_counters
                .iter()
                .map(|(ct, &n)| (ct.clone(), n))
                .collect();
            if poison > 0 {
                super::player_counter::drain_player_counter_kind(
                    state,
                    player_id,
                    PlayerCounterKind::Poison,
                    poison,
                    events,
                );
                removed_total = removed_total.saturating_add(poison);
            }
            if energy > 0 {
                super::player_counter::drain_player_energy(state, player_id, events);
                removed_total = removed_total.saturating_add(energy);
            }
            for (kind, available) in named {
                if available > 0 {
                    super::player_counter::drain_player_counter_kind(
                        state, player_id, kind, available, events,
                    );
                    removed_total = removed_total.saturating_add(available);
                }
            }
            for (counter_type, available) in generics {
                if available > 0 {
                    let removed = state
                        .players
                        .get_mut(player_id.0 as usize)
                        .expect("live player")
                        .remove_generic_player_counters(&counter_type, available);
                    removed_total = removed_total.saturating_add(removed);
                }
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::RemoveCounter,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// `obj.counters` is a `HashMap`, whose iteration order changes from run to
/// run, and the printed instruction fixes no order among the kinds a
/// remove-all removes. A mass removal (`CounterRemovalScope::All`) or a remove-all
/// (`raw_count < 0`) walks the kinds in `CounterType` order so the event order
/// is deterministic. A finite untyped single removal ("remove a counter from
/// target permanent", Thrull Parasite) is not remove-all processing: CR 608.2d
/// gives its kind choice to the player, so this ordering must not decide which
/// kind its budget removes, and its kinds are left as read.
fn order_untyped_removal_kinds(
    counters: &mut [(CounterType, u32)],
    scope: CounterRemovalScope,
    raw_count: i32,
) {
    if scope == CounterRemovalScope::All || raw_count < 0 {
        counters.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    }
}

/// CR 608.2d + CR 608.2h: the total cap of an interactive counter removal, read
/// from the inner maximum of its `UpTo` count. The legacy "remove all" sentinel
/// (`Fixed { value: -1 }`, wrapped for "any number of counters") is uncapped
/// (`None`, CR 107.1c); any other maximum — a printed N or the announced X of
/// "remove up to X counters" (CR 107.3a) — is determined once, as the effect is
/// applied, and floors at zero.
fn remove_counter_choice_cap(
    state: &GameState,
    max: &QuantityExpr,
    ability: &ResolvedAbility,
) -> Option<u32> {
    match max {
        QuantityExpr::Fixed { value } if *value < 0 => None,
        _ => Some(
            crate::game::quantity::resolve_quantity_with_targets(state, max, ability).max(0) as u32,
        ),
    }
}

/// CR 608.2c + CR 608.2h: publish how many counters an interactive removal
/// removed. Keep both legacy "this way" channels available: the
/// `EventContextAmount` count ("create that many", Tetravus) and the
/// `PreviousEffectAmount` amount ("for each counter removed this way", Hex
/// Parasite). A named producer also publishes the settled amount to
/// its pinned occurrence for readers later in the same resolution. A counter
/// move publishes its running total here too.
pub(super) fn publish_counter_removal_total(
    state: &mut GameState,
    total: u32,
    producer: Option<(ReturnResultOccurrenceId, ReturnResultId)>,
) {
    let total = crate::game::arithmetic::u32_to_i32_saturating(total);
    state.last_effect_count = Some(total);
    super::set_last_effect_amount(state, Some(total));
    if let Some((occurrence, id)) = producer {
        super::publish_instruction_result(state, occurrence, id, InstructionResult::Amount(total))
            .expect("settled counter removal publishes once to its pinned occurrence");
    }
}

fn counter_removal_producer(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<Option<(ReturnResultOccurrenceId, ReturnResultId)>, EffectError> {
    match ability.declares_return_result {
        Some(InstructionResultDeclaration::Amount(id)) => state
            .active_return_result_occurrence
            .map(|occurrence| Some((occurrence, id)))
            .ok_or_else(|| EffectError::MissingParam("counter removal result occurrence".into())),
        Some(
            InstructionResultDeclaration::ZoneChanges(_)
            | InstructionResultDeclaration::Choice { .. },
        )
        | None => Ok(None),
    }
}

/// CR 608.2d: The distribution answer is the player's resolution-time choice, including the choice to remove nothing.
pub(crate) fn removal_owns_optional_choice(ability: &ResolvedAbility) -> bool {
    ability.optional
        && ability.optional_for.is_none()
        && ability.optional_player.is_none()
        && matches!(&ability.effect, Effect::RemoveCounter {
            scope: CounterRemovalScope::Among, count, ..
        } if count.peel_up_to().1)
}

/// CR 122.1 + CR 101.2: Counter kinds on the object that can be chosen for removal.
pub(crate) fn removable_counter_entries<'a>(
    state: &'a GameState,
    object: &'a GameObject,
    counter_type: &'a CounterMatch,
) -> impl Iterator<Item = (&'a CounterType, u32)> + 'a {
    object
        .counters(Reader::Ability)
        .iter()
        .filter_map(move |(kind, &count)| {
            (count > 0
                && counter_type.matches(kind)
                && !counter_removal_blocked(state, object.id, kind))
            .then_some((kind, count))
        })
}

/// CR 122.1 + CR 608.2h: Public, removable counter budgets on the chosen objects.
pub(crate) fn counter_removal_budgets(
    state: &GameState,
    objects: impl IntoIterator<Item = ObjectId>,
    counter_type: &CounterMatch,
) -> Vec<CounterRemovalBudget> {
    let mut seen = HashSet::new();
    objects
        .into_iter()
        .filter(|id| seen.insert(*id))
        .filter_map(|object_id| {
            let object = state.objects.get(&object_id)?;
            let mut counters: Vec<_> = removable_counter_entries(state, object, counter_type)
                .map(|(kind, count)| (kind.clone(), count))
                .collect();
            if counters.is_empty() {
                return None;
            }
            counters.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            Some(CounterRemovalBudget {
                object_id,
                counters,
            })
        })
        .collect()
}

/// CR 608.2d + CR 101.2: Rebuild the parked offer after rehydration.
/// The saved rows identify the objects chosen when the instruction suspended.
/// An empty offer still accepts an elected zero through the continuation.
pub(crate) fn restore_counter_removal_choice(state: &mut GameState) {
    let WaitingFor::RemoveCountersChoice {
        available,
        pending_effect,
        ..
    } = &state.waiting_for
    else {
        return;
    };
    let Effect::RemoveCounter { counter_type, .. } = &pending_effect.effect else {
        return;
    };
    let counter_type = counter_type
        .clone()
        .map_or(CounterMatch::Any, CounterMatch::OfType);
    let budgets = counter_removal_budgets(
        state,
        available.iter().map(|budget| budget.object_id),
        &counter_type,
    );
    let mut restored = state.waiting_for.clone();
    if let WaitingFor::RemoveCountersChoice { available, .. } = &mut restored {
        *available = budgets;
    }
    state.set_waiting_for(restored);
}

/// CR 107.1c + CR 608.2d: The controller chooses a distribution within the
/// public budgets and the total cap fixed as the instruction is applied.
fn resolve_remove_interactive(
    state: &mut GameState,
    ability: &ResolvedAbility,
    scope: CounterRemovalScope,
    counter_type: Option<CounterType>,
    max_total: Option<u32>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let targets = counter_removal_targets(state, ability);
    let limit = match scope {
        CounterRemovalScope::Single => 1,
        CounterRemovalScope::All | CounterRemovalScope::Among => targets.len(),
    };
    let counter_type = counter_type.map_or(CounterMatch::Any, CounterMatch::OfType);
    let available = counter_removal_budgets(state, targets.into_iter().take(limit), &counter_type);
    let available_total = available
        .iter()
        .flat_map(|budget| &budget.counters)
        .fold(0u32, |total, (_, count)| total.saturating_add(*count));
    let max_total = max_total.map(|cap| cap.min(available_total));
    let result_producer = counter_removal_producer(state, ability)?;

    let optional = removal_owns_optional_choice(ability);
    let min_total = counter_removal_min_total(ability, optional, max_total);
    if !optional && (available.is_empty() || max_total == Some(0)) {
        publish_counter_removal_total(state, 0, result_producer);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    state.set_waiting_for(WaitingFor::RemoveCountersChoice {
        player: ability.controller,
        available,
        max_total,
        min_total,
        optionality: if optional {
            crate::game::play_trace::AnswerOptionality::Optional
        } else {
            crate::game::play_trace::AnswerOptionality::Mandatory
        },
        result_producer,
        pending_effect: Box::new(ability.clone()),
    });
    Ok(())
}

/// CR 608.2d: The fewest counters a removal prompt's answer may remove. A printed
/// count ("remove a counter", "remove two counters") is removed in full, up to the
/// counters available (`max_total` is already capped there); only an "up to N" or
/// "any number" count, or a removal the player may elect not to perform, lets the
/// player remove fewer, down to none. The prompt publishes this value, and the
/// validator, the interaction projection and the AI candidates read it from there.
fn counter_removal_min_total(
    ability: &ResolvedAbility,
    optional: bool,
    max_total: Option<u32>,
) -> u32 {
    let player_chooses_count = matches!(
        &ability.effect,
        Effect::RemoveCounter { count, .. } if count.peel_up_to().1
    );
    if optional || player_chooses_count {
        0
    } else {
        max_total.unwrap_or(0)
    }
}

/// CR 608.2d: The total a removal prompt's answer must fall within: at least
/// `min_total` (the prompt's published minimum) and, when capped, at most
/// `max_total`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CounterRemovalBounds {
    pub(crate) min_total: u32,
    pub(crate) max_total: Option<u32>,
}

impl CounterRemovalBounds {
    fn check(self, total: u32) -> Result<(), EffectError> {
        if self.max_total.is_some_and(|cap| total > cap) {
            return Err(EffectError::InvalidParam(
                "counter removal request exceeds the most counters the effect may remove".into(),
            ));
        }
        // CR 608.2d: "The player can't choose an option that's illegal or
        // impossible" — a printed count must be removed in full (`min_total`,
        // published on the prompt by `counter_removal_min_total`).
        if total < self.min_total {
            return Err(EffectError::InvalidParam(format!(
                "counter removal must remove at least {} counter(s)",
                self.min_total
            )));
        }
        Ok(())
    }
}

/// Validate cost and effect distributions against the same per-object, per-type budget.
pub(crate) fn validate_counter_selection(
    available: &[CounterRemovalBudget],
    selections: &[CounterCostChoice],
) -> Result<u32, EffectError> {
    let budgets: HashMap<_, _> = available
        .iter()
        .flat_map(|budget| {
            budget
                .counters
                .iter()
                .map(move |(kind, count)| ((budget.object_id, kind), *count))
        })
        .collect();
    let mut seen = HashSet::new();
    let mut total = 0u32;
    for row in selections {
        let key = (row.object_id, &row.counter_type);
        if row.count == 0 {
            return Err(EffectError::InvalidParam(
                "counter removal selections must have positive counts".into(),
            ));
        }
        if !seen.insert(key) {
            return Err(EffectError::InvalidParam(
                "counter removal selections must have distinct object and counter type pairs"
                    .into(),
            ));
        }
        if row.count > budgets.get(&key).copied().unwrap_or(0) {
            return Err(EffectError::InvalidParam(
                "counter removal request exceeds available counters".into(),
            ));
        }
        total = total.checked_add(row.count).ok_or_else(|| {
            EffectError::InvalidParam("counter removal total exceeds the supported amount".into())
        })?;
    }
    Ok(total)
}

pub(crate) fn validate_and_queue_counter_removal(
    state: &mut GameState,
    response: &CounterRemovalResponse,
    available: &[CounterRemovalBudget],
    bounds: CounterRemovalBounds,
    optionality: AnswerOptionality,
    pending_effect: &ResolvedAbility,
    result_producer: Option<(ReturnResultOccurrenceId, ReturnResultId)>,
) -> Result<(), EffectError> {
    let selections = match (response, optionality) {
        (CounterRemovalResponse::Decline, AnswerOptionality::Optional) => &[][..],
        (CounterRemovalResponse::Decline, AnswerOptionality::Mandatory) => {
            return Err(EffectError::InvalidParam(
                "counter removal cannot be declined".into(),
            ));
        }
        (CounterRemovalResponse::Remove(rows), _) => rows.as_slice(),
    };
    let total = validate_counter_selection(available, selections)?;
    bounds.check(total)?;

    // CR 118.12: The elected payment is independent of the settled counter total.
    if optionality == AnswerOptionality::Optional && pending_effect.sub_ability.is_some() {
        if let Some(frame) = state.active_ability_continuation_frame_mut() {
            frame
                .pending
                .chain
                .set_optional_effect_performed_recursive(matches!(
                    response,
                    CounterRemovalResponse::Remove(_)
                ));
        }
    }

    state.push_counter_removals(PendingCounterRemovalQueue {
        remaining: selections
            .iter()
            .map(|row| PendingCounterRemoval {
                object_id: row.object_id,
                counter_type: row.counter_type.clone(),
                count: row.count,
            })
            .collect(),
        effect_kind: EffectKind::from(&pending_effect.effect),
        source_ability_id: pending_effect.source_id,
        total,
        applied_total: 0,
        in_flight: None,
        result_producer,
    });
    Ok(())
}

/// CR 614.6 + CR 118.11: the in-flight record of a removal about to be handed
/// to the replacement pipeline: the object's count of that counter type before
/// the removal is proposed. The single "before" measure for every owner (the
/// effect queue and the cost payer); `settled_in_flight_counter_removal` takes
/// the "after" measure with the same count.
pub(crate) fn begin_in_flight_counter_removal(
    state: &GameState,
    removal: PendingCounterRemoval,
) -> PendingCounterRemovalInFlight {
    PendingCounterRemovalInFlight {
        counter_count_before: counter_count(state, removal.object_id, &removal.counter_type),
        removal,
    }
}

/// CR 614.6 + CR 118.11: the number of counters a removal handed to the
/// replacement pipeline actually removed, measured as the drop in that
/// object's count of that counter type since the removal was proposed. A
/// replaced removal counts what the modified event did, not what was asked.
pub(crate) fn settled_in_flight_counter_removal(
    state: &GameState,
    in_flight: &PendingCounterRemovalInFlight,
) -> u32 {
    in_flight.counter_count_before.saturating_sub(counter_count(
        state,
        in_flight.removal.object_id,
        &in_flight.removal.counter_type,
    ))
}

/// CR 107.1c + CR 608.2h: Drain the pending "remove any number of counters"
/// selection one `(counter_type, count)` entry at a time through the
/// single-authority remove pipeline so prevention/modification replacements
/// apply. Mirrors `drain_pending_counter_moves`: re-parks the queue (returning
/// early) when a per-removal replacement surfaces a `ReplacementChoice`, and when
/// the queue empties publishes `applied_total` (`publish_counter_removal_total`)
/// BEFORE emitting `EffectResolved` so a downstream "create that many" / "add
/// that much" rider reading `QuantityRef::EventContextAmount`, or a "for each
/// counter removed this way" rider reading `QuantityRef::PreviousEffectAmount`,
/// picks up the removed count.
pub(crate) fn drain_pending_counter_removals(state: &mut GameState, events: &mut Vec<GameEvent>) {
    // The queue is advanced in place on its own frame: each step pops one entry
    // from the front, so a wide mass removal drains in linear time.
    loop {
        let Some(queue) = state.active_counter_removals_mut() else {
            return;
        };
        if let Some(in_flight) = queue.in_flight.take() {
            let settled = settled_in_flight_counter_removal(state, &in_flight);
            let queue = state
                .active_counter_removals_mut()
                .expect("settled counter-removal must retain its active frame");
            queue.applied_total = queue.applied_total.saturating_add(settled);
            continue;
        }
        let Some(removal) = queue.remaining.pop_front() else {
            // CR 608.2h: ordering invariant — stamp the actual removed total before the
            // terminating EffectResolved (and thus before the continuation drains).
            let applied_total = queue.applied_total;
            let producer = queue.result_producer;
            publish_counter_removal_total(state, applied_total, producer);
            let queue = state
                .take_active_counter_removals()
                .expect("settled counter-removals queue must own the active frame")
                .expect("settled counter-removals frame must exist");
            events.push(GameEvent::EffectResolved {
                kind: queue.effect_kind,
                source_id: queue.source_ability_id,
                subject: None,
            });
            continue;
        };
        let (object_id, counter_type, count) = (
            removal.object_id,
            removal.counter_type.clone(),
            removal.count,
        );
        let in_flight = begin_in_flight_counter_removal(state, removal);
        state
            .active_counter_removals_mut()
            .expect("re-parked counter-removals queue must own the active frame")
            .in_flight = Some(in_flight);
        // CR 614.1: single-authority remove pipeline (applies prevention /
        // modification replacements; keeps obj.loyalty / obj.defense in lockstep).
        remove_counter_with_replacement(state, object_id, counter_type, count, events);
        // If a replacement needs a player choice, suspend — the ReplacementChoice
        // resume path re-invokes this drain to finish the remaining removals.
        if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::types::ability::PlayerFilter;

    #[test]
    fn repeated_counter_deliveries_equal_that_many_single_deliveries() {
        let mut start = GameState::new_two_player(1);
        let bears = create_object(
            &mut start,
            CardId(1),
            PlayerId(0),
            "Bears".into(),
            Zone::Battlefield,
        );
        let object = ObjectIncarnationRef::from_object(&start.objects[&bears]);
        let cause = start.current_or_begin_rules_execution_node();
        let command = |expected_old, edit| ResolvedObjectCounterCommand {
            object,
            counter_type: CounterType::Plus1Plus1,
            expected_old,
            edit,
            cause,
        };
        let plus = |state: &GameState| {
            state.objects[&bears]
                .counters(Reader::Bookkeeping)
                .get(&CounterType::Plus1Plus1)
                .copied()
        };
        let add = ResolvedObjectCounterEdit::Add {
            actor: PlayerId(0),
            count: 2,
        };
        let three = std::num::NonZeroU32::new(3).unwrap();
        let mut repeated = start.clone();
        apply_resolved_counter_edits(&mut repeated, &command(0, add.clone()), three).unwrap();
        let mut single = start.clone();
        for expected_old in [0, 2, 4] {
            apply_resolved_counter_edit(&mut single, &command(expected_old, add.clone())).unwrap();
        }
        assert_eq!(plus(&start), None);
        assert_eq!(plus(&repeated), Some(6));
        assert_eq!(plus(&single), Some(6));
        assert_eq!(
            repeated.counter_added_this_turn,
            single.counter_added_this_turn
        );
        let repeats: Vec<u32> = repeated
            .counter_added_this_turn
            .entries()
            .iter()
            .map(|entry| entry.repeats.get())
            .collect();
        assert_eq!(repeats, [3]);
        apply_resolved_counter_edits(
            &mut repeated,
            &command(6, ResolvedObjectCounterEdit::Remove { count: 1 }),
            three,
        )
        .unwrap();
        assert_eq!(plus(&repeated), Some(3));
    }

    #[test]
    fn counter_removal_invalid_distributions_preserve_prompt_and_counters() {
        let mut state = GameState::new_two_player(1);
        let left = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Left".into(),
            Zone::Battlefield,
        );
        let right = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Right".into(),
            Zone::Battlefield,
        );
        let row = |object_id, count| CounterCostChoice {
            object_id,
            counter_type: CounterType::Plus1Plus1,
            count,
        };
        for (id, count) in [(left, u32::MAX), (right, 2)] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, count);
        }
        let budgets = counter_removal_budgets(&state, [left, right], &CounterMatch::Any);
        let ability = make_counter_ability(
            Effect::RemoveCounter {
                counter_type: None,
                count: QuantityExpr::UpTo {
                    max: Box::new(QuantityExpr::Fixed { value: 3 }),
                },
                target: TargetFilter::Any,
                scope: CounterRemovalScope::Among,
            },
            left,
        );
        let wrong_type = CounterCostChoice {
            counter_type: CounterType::Loyalty,
            ..row(left, 1)
        };
        let cases = [
            (CounterRemovalResponse::Decline, "cannot be declined"),
            (
                CounterRemovalResponse::Remove(vec![row(ObjectId(u64::MAX), 1)]),
                "available counters",
            ),
            (
                CounterRemovalResponse::Remove(vec![wrong_type]),
                "available counters",
            ),
            (
                CounterRemovalResponse::Remove(vec![row(right, 3)]),
                "available counters",
            ),
            (
                CounterRemovalResponse::Remove(vec![row(left, 0)]),
                "positive counts",
            ),
            (
                CounterRemovalResponse::Remove(vec![row(left, 1), row(left, 1)]),
                "distinct object and counter type",
            ),
            (
                CounterRemovalResponse::Remove(vec![row(left, u32::MAX), row(right, 1)]),
                "supported amount",
            ),
            (
                CounterRemovalResponse::Remove(vec![row(left, 2), row(right, 2)]),
                "most counters",
            ),
        ];
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: budgets.clone(),
            max_total: Some(3),
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(ability),
        };
        let prompt = state.waiting_for.clone();
        let before = [left, right].map(|id| counter_count(&state, id, &CounterType::Plus1Plus1));
        for (response, message) in cases {
            let error = crate::game::engine::apply(
                &mut state,
                PlayerId(0),
                GameAction::ChooseCountersToRemove { response },
            )
            .unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert_eq!(state.waiting_for, prompt);
            assert_eq!(
                [left, right].map(|id| counter_count(&state, id, &CounterType::Plus1Plus1)),
                before
            );
            assert!(state.active_counter_removals().is_none());
        }
        assert_eq!(
            validate_counter_selection(&budgets, &[row(left, 1), row(right, 2)]).unwrap(),
            3
        );
        assert_eq!(validate_counter_selection(&budgets, &[]).unwrap(), 0);
    }

    use crate::types::ability::{ContinuousModification, StaticCondition};
    use crate::types::counter::CounterMatch;
    use crate::types::game_state::TransientContinuousEffectBindings;
    use crate::types::resolved_commands::ResolvedRulesCommand;

    fn make_two_power_creature(state: &mut GameState, id: ObjectId) {
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.core_types.push(CoreType::Creature);
        object.base_card_types = object.card_types.clone();
        object.set_power(Some(2));
        object.set_copiable_base_power(Some(2));
        object.set_toughness(Some(2));
        object.set_copiable_base_toughness(Some(2));
    }

    fn bound_counter_effect(
        state: &mut GameState,
        affected: ObjectId,
        subject: ObjectIncarnationRef,
        counters: CounterMatch,
        minimum: u32,
        maximum: Option<u32>,
        application_condition: Option<StaticCondition>,
    ) -> u64 {
        let affected_ref = ObjectIncarnationRef::from_object(&state.objects[&affected]);
        state
            .add_transient_continuous_effect_with_bindings(
                affected,
                PlayerId(0),
                Duration::ForAsLongAs {
                    condition: StaticCondition::RecipientHasCounters {
                        counters,
                        minimum,
                        maximum,
                    },
                },
                TargetFilter::SpecificObject { id: affected },
                vec![ContinuousModification::AddPower { value: 1 }],
                application_condition,
                TransientContinuousEffectBindings {
                    affected_recipient: Some(affected_ref),
                    duration_subject: Some(subject),
                    granting_object: None,
                    fixed_affected_set: None,
                },
            )
            .expect("the fixture's duration begins")
    }

    #[test]
    fn accepted_counter_edit_retires_only_exact_started_duration_subject() {
        let mut state = GameState::new_two_player(42);
        let affected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Affected".into(),
            Zone::Battlefield,
        );
        let subject = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Subject".into(),
            Zone::Battlefield,
        );
        make_two_power_creature(&mut state, affected);
        state
            .objects
            .get_mut(&affected)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        let subject_ref = ObjectIncarnationRef::from_object(&state.objects[&subject]);
        let id = bound_counter_effect(
            &mut state,
            affected,
            subject_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            None,
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&affected].power(Reader::Outside),
            Some(3),
            "the bound B duration begins and modifies A"
        );
        let mut events = Vec::new();

        assert_eq!(
            apply_counter_removal(&mut state, affected, CounterType::Shield, 1, &mut events),
            1
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == id),
            "editing affected A cannot end a duration bound to B"
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(state.objects[&affected].power(Reader::Outside), Some(3));
        assert_eq!(
            apply_counter_removal(&mut state, subject, CounterType::Shield, 1, &mut events),
            1
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != id),
            "the last counter on bound B must retire its started duration"
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&affected].power(Reader::Outside),
            Some(2),
            "A loses the modification when B's duration ends"
        );
        assert_eq!(events.len(), 2);
        let removals: Vec<_> = state
            .resolved_rules_journal
            .entries()
            .iter()
            .filter_map(|entry| entry.command.as_ref())
            .filter(|command| matches!(command, ResolvedRulesCommand::ObjectCounter(_)))
            .collect();
        assert_eq!(
            removals.len(),
            2,
            "each accepted edit records exactly one counter command"
        );
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != id),
            "a later shield cannot revive the retired id"
        );
    }

    #[test]
    fn any_counter_duration_retires_only_after_total_reaches_zero() {
        let mut state = GameState::new_two_player(42);
        let affected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Affected".into(),
            Zone::Battlefield,
        );
        let subject = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Subject".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .extend([(CounterType::Shield, 1), (CounterType::Plus1Plus1, 1)]);
        let subject_ref = ObjectIncarnationRef::from_object(&state.objects[&subject]);
        let any_id = bound_counter_effect(
            &mut state,
            affected,
            subject_ref,
            CounterMatch::Any,
            1,
            None,
            None,
        );
        let shield_id = bound_counter_effect(
            &mut state,
            affected,
            subject_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            None,
            None,
        );
        let mut events = Vec::new();
        let mut of_type_case = state.clone();
        let mut of_type_events = Vec::new();
        assert_eq!(
            apply_counter_removal(
                &mut of_type_case,
                subject,
                CounterType::Plus1Plus1,
                1,
                &mut of_type_events,
            ),
            1
        );
        assert_eq!(
            of_type_case.objects[&subject]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            Some(&1)
        );
        assert!(
            of_type_case
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == shield_id),
            "OfType ignores removal of another kind"
        );
        assert_eq!(
            apply_counter_removal(&mut state, subject, CounterType::Shield, 1, &mut events),
            1
        );
        assert_eq!(
            state.objects[&subject]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&1)
        );
        assert!(state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == any_id));
        assert!(state
            .transient_continuous_effects
            .iter()
            .all(|effect| effect.id != shield_id));
        assert_eq!(
            apply_counter_removal(&mut state, subject, CounterType::Plus1Plus1, 1, &mut events),
            1
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != any_id),
            "Any must retire when a different final counter kind is removed"
        );
    }

    #[test]
    fn counter_duration_expiry_respects_bounds_and_rejected_commands() {
        let mut state = GameState::new_two_player(42);
        let subject = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Subject".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        let subject_ref = ObjectIncarnationRef::from_object(&state.objects[&subject]);
        let max_id = bound_counter_effect(
            &mut state,
            subject,
            subject_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            Some(2),
            None,
        );
        let independent_gate_id = bound_counter_effect(
            &mut state,
            subject,
            subject_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            Some(2),
            Some(StaticCondition::HasCounters {
                counters: CounterMatch::OfType(CounterType::Plus1Plus1),
                minimum: 1,
                maximum: None,
            }),
        );
        let source_gate_id = state
            .add_transient_continuous_effect(
                subject,
                PlayerId(0),
                Duration::ForAsLongAs {
                    condition: StaticCondition::HasCounters {
                        counters: CounterMatch::OfType(CounterType::Shield),
                        minimum: 1,
                        maximum: None,
                    },
                },
                TargetFilter::SpecificObject { id: subject },
                vec![ContinuousModification::AddPower { value: 1 }],
                None,
            )
            .expect("the fixture's duration begins");
        let mut events = Vec::new();
        assert_eq!(
            apply_counter_removal(&mut state, subject, CounterType::Shield, 0, &mut events),
            0
        );
        assert!(state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == max_id));
        let stale = ResolvedObjectCounterCommand {
            object: ObjectIncarnationRef::of(subject, subject_ref.incarnation + 1),
            counter_type: CounterType::Shield,
            expected_old: 1,
            edit: ResolvedObjectCounterEdit::Remove { count: 1 },
            cause: state.current_or_begin_rules_execution_node(),
        };
        assert!(apply_resolved_counter_edit(&mut state, &stale).is_err());
        assert!(state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == max_id));
        for expected_old in [1, 2] {
            let command = ResolvedObjectCounterCommand {
                object: subject_ref,
                counter_type: CounterType::Shield,
                expected_old,
                edit: ResolvedObjectCounterEdit::Add {
                    actor: PlayerId(0),
                    count: 1,
                },
                cause: state.current_or_begin_rules_execution_node(),
            };
            apply_resolved_counter_edit(&mut state, &command).unwrap();
            if expected_old == 1 {
                assert!(
                    state
                        .transient_continuous_effects
                        .iter()
                        .any(|effect| effect.id == max_id),
                    "one to two shields preserves the true upper bound"
                );
            }
        }
        assert_eq!(
            state.objects[&subject]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            Some(&3)
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != max_id),
            "the upper bound becomes false on the third shield"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != independent_gate_id),
            "an independent false application gate does not keep an ended duration stored"
        );
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == source_gate_id),
            "source-side HasCounters is not a recipient duration"
        );
    }

    #[test]
    fn stale_duration_subject_does_not_bind_to_new_incarnation() {
        let mut state = GameState::new_two_player(42);
        let affected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Affected".into(),
            Zone::Battlefield,
        );
        let subject = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Subject".into(),
            Zone::Battlefield,
        );
        make_two_power_creature(&mut state, affected);
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        let old_ref = ObjectIncarnationRef::from_object(&state.objects[&subject]);
        let id = bound_counter_effect(
            &mut state,
            affected,
            old_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            None,
            None,
        );
        crate::game::layers::evaluate_layers(&mut state);
        assert_eq!(state.objects[&affected].power(Reader::Outside), Some(3));
        assert!(state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == id));
        state.objects.get_mut(&subject).unwrap().bump_incarnation();
        // Keep a separate pre-flush fixture so the counter-edit identity check
        // cannot pass merely because layer evaluation already retired the id.
        let mut counter_edit_state = state.clone();
        crate::game::layers::evaluate_layers(&mut state);
        // CR 611.2a + CR 400.7: the old subject's duration has ended; a new
        // occurrence cannot sustain the effect.
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != id),
            "layer evaluation must immediately retire the stale subject's effect"
        );
        assert_eq!(
            state.objects[&affected].power(Reader::Outside),
            Some(2),
            "the old duration subject is no longer live after its incarnation changes"
        );
        let old_command = ResolvedObjectCounterCommand {
            object: old_ref,
            counter_type: CounterType::Shield,
            expected_old: 1,
            edit: ResolvedObjectCounterEdit::Remove { count: 1 },
            cause: state.current_or_begin_rules_execution_node(),
        };
        assert!(
            apply_resolved_counter_edit(&mut state, &old_command).is_err(),
            "the old occurrence's command cannot edit the new occurrence"
        );
        assert_eq!(
            state.objects[&subject]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            Some(&1)
        );
        let mut events = Vec::new();
        assert!(counter_edit_state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == id));
        assert_eq!(
            apply_counter_removal(
                &mut counter_edit_state,
                subject,
                CounterType::Shield,
                1,
                &mut events,
            ),
            1
        );
        assert!(
            counter_edit_state
                .transient_continuous_effects
                .iter()
                .any(|effect| effect.id == id),
            "an edit to the new occurrence cannot match the old duration subject"
        );
    }

    #[test]
    fn affected_object_exit_prunes_counter_bound_effect_before_later_counter() {
        let mut state = GameState::new_two_player(42);
        let affected = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Affected".into(),
            Zone::Battlefield,
        );
        let subject = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Subject".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);
        let subject_ref = ObjectIncarnationRef::from_object(&state.objects[&subject]);
        let id = bound_counter_effect(
            &mut state,
            affected,
            subject_ref,
            CounterMatch::OfType(CounterType::Shield),
            1,
            None,
            None,
        );
        assert!(state
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.id == id));
        crate::game::zones::prune_object_bound_effects_on_exit(
            &mut state,
            affected,
            Zone::Battlefield,
            Zone::Graveyard,
        );
        assert!(state
            .transient_continuous_effects
            .iter()
            .all(|effect| effect.id != id));
        state.objects.get_mut(&affected).unwrap().bump_incarnation();
        state
            .objects
            .get_mut(&subject)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 2);
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .all(|effect| effect.id != id),
            "the affected object's later incarnation cannot revive an exited effect"
        );
    }

    /// CR 115.10a: the non-targeted population tier is gated on
    /// `TargetChoiceTiming::Resolution` — the stamp
    /// `lower::target_choice_timing_for_clause` puts on a clause whose recipient
    /// carries no literal "target". A hand-built `ResolvedAbility` defaults to
    /// `Stack` (`ResolvedAbility::new`), which the real parser never produces for
    /// a descriptor population, so these resolver-level fixtures set it
    /// explicitly. Without it every refusal below would be attributable to the
    /// TIMING conjunct rather than to the conjunct actually under test, and the
    /// negatives would pass for the wrong reason.
    fn resolution_timed(
        effect: Effect,
        targets: Vec<TargetRef>,
        source: ObjectId,
        controller: PlayerId,
    ) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(effect, targets, source, controller);
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ControllerRef, FilterProp, QuantityExpr, QuantityModification, ReplacementDefinition,
        ReplacementMode, TargetChoiceTiming, TargetFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::resolution::{
        ResolutionFrame, ResolutionStateWire, RESOLUTION_STATE_WIRE_VERSION,
    };
    use crate::types::zones::Zone;

    fn make_counter_ability(effect: Effect, target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            effect,
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// Non-blocking item 5 (review round on PR #8494, matthewevans): Hangarback
    /// Assembler ("When this artifact enters, conjure a card named Hangarback
    /// Walker onto the battlefield, then put a +1/+1 counter on it.") was
    /// pinned at the AST level only (`counter_anaphor_after_conjure_binds_last_created`
    /// in `parser::oracle_effect::tests`, which asserts `target ==
    /// TargetFilter::LastCreated` but never resolves it). This test drives the
    /// REAL resolvers end to end: a real `Effect::Conjure` produces the actual
    /// Hangarback Walker object, and a real `Effect::PutCounter { target:
    /// LastCreated }` is resolved against it via `resolve_add` — mirroring
    /// `perpetual_grant_after_conjure_installs_on_conjured_object_not_source`
    /// (`effects/perpetual.rs`), the identical LastCreated-runtime-resolution
    /// pattern for a perpetual grant instead of a counter placement.
    #[test]
    fn hangarback_assembler_counter_after_conjure_lands_on_walker_not_source() {
        use crate::types::ability::{ConjureCard, ConjureSource};

        let mut state = GameState::new_two_player(7);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hangarback Assembler".to_string(),
            Zone::Battlefield,
        );

        let conjure_ability = ResolvedAbility::new(
            Effect::Conjure {
                cards: vec![ConjureCard {
                    source: ConjureSource::Named {
                        name: "Hangarback Walker".to_string(),
                    },
                    count: QuantityExpr::Fixed { value: 1 },
                }],
                destination: Zone::Battlefield,
                tapped: false,
                library_position: None,
                library_players: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::conjure::resolve(&mut state, &conjure_ability, &mut events).unwrap();

        let walker_id = *state
            .last_created_token_ids
            .first()
            .expect("Conjure must publish the conjured object as the chain-created referent");
        assert_ne!(
            walker_id, source_id,
            "the conjured Walker must be a distinct object from Hangarback Assembler"
        );

        // `targets` is deliberately EMPTY (mirrors the perpetual-grant sibling
        // test): a real "put a +1/+1 counter on it" clause reaches this
        // resolver with no chosen object target, so `TargetFilter::LastCreated`
        // must be resolved live via `state.last_created_token_ids`, not
        // short-circuited by a pre-populated `ability.targets`.
        let put_counter_ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::LastCreated,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        resolve_add(&mut state, &put_counter_ability, &mut events).unwrap();

        let walker = state.objects.get(&walker_id).unwrap();
        assert_eq!(
            walker
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "the conjured Hangarback Walker must receive the +1/+1 counter"
        );
        let source = state.objects.get(&source_id).unwrap();
        assert_eq!(
            source
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            None,
            "Hangarback Assembler itself must receive no counter"
        );
    }

    /// CR 122.5 + CR 608.2d: only a fixed stack-target move with no positive
    /// commit is impossible. Interactive and non-move shapes stay fail-open.
    #[test]
    fn optional_stack_target_move_infeasibility_requires_no_committable_pair() {
        let mut state = GameState::new_two_player(42);
        let ability_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ability Source".to_string(),
            Zone::Battlefield,
        );
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let destination = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        let move_ability = |targets, count, mode, selection| {
            ResolvedAbility::new(
                Effect::MoveCounters {
                    source: TargetFilter::Any,
                    counter_type: Some(CounterType::Plus1Plus1),
                    count,
                    mode,
                    selection,
                    target: TargetFilter::Any,
                },
                targets,
                ability_source,
                PlayerId(0),
            )
        };

        let targets = vec![TargetRef::Object(source), TargetRef::Object(destination)];
        assert!(move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                targets.clone(),
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Move,
                CounterMoveSelection::StackTarget,
            ),
        ));

        state
            .objects
            .get_mut(&source)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        assert!(!move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                targets.clone(),
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Move,
                CounterMoveSelection::StackTarget,
            ),
        ));
        assert!(move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                vec![TargetRef::Object(source), TargetRef::Object(source)],
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Move,
                CounterMoveSelection::StackTarget,
            ),
        ));
        assert!(move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                targets.clone(),
                Some(QuantityExpr::Fixed { value: 0 }),
                CounterTransferMode::Move,
                CounterMoveSelection::StackTarget,
            ),
        ));
        assert!(move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                vec![TargetRef::Object(source), TargetRef::Object(ObjectId(999))],
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Move,
                CounterMoveSelection::StackTarget,
            ),
        ));
        assert!(!move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                targets.clone(),
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Put,
                CounterMoveSelection::StackTarget,
            ),
        ));
        assert!(!move_counters_optional_is_infeasible(
            &state,
            &move_ability(
                targets,
                Some(QuantityExpr::Fixed { value: 1 }),
                CounterTransferMode::Move,
                CounterMoveSelection::ResolutionDistributionAnyNumber,
            ),
        ));
    }

    /// Kinetic Ooze's full verbatim Oracle text, used only as the branch-identity
    /// reach-guard for the lifted activation line below.
    const KINETIC_OOZE: &str = "This creature enters with X +1/+1 counters on it.\n\
        When this creature enters, destroy up to one target artifact or enchantment with mana value X or less. \
        If X is 5 or more, you draw a card. \
        If X is 10 or more, double the number of +1/+1 counters on any number of other target creatures.";

    /// Kinetic Ooze's recipient clause, verbatim, lifted onto an activation cost
    /// so the clause is reachable through the real activation pipeline. Proven to
    /// take the same parser branch by `kinetic_ooze_counter_clause` below.
    const OOZE_ACTIVATED_LINE: &str =
        "{G}{U}, {T}: Double the number of +1/+1 counters on any number of other target creatures.";

    /// Collect every `(MultiplyCounter effect, enclosing multi_target)` pair in an
    /// ability tree, so a nested conditional sub-ability chain can be compared to
    /// a top-level activated ability.
    fn collect_multiply_counter_shapes(
        def: &crate::types::ability::AbilityDefinition,
        out: &mut Vec<(Effect, Option<crate::types::ability::MultiTargetSpec>)>,
    ) {
        if matches!(&*def.effect, Effect::MultiplyCounter { .. }) {
            out.push(((*def.effect).clone(), def.multi_target.clone()));
        }
        if let Some(sub) = &def.sub_ability {
            collect_multiply_counter_shapes(sub, out);
        }
        if let Some(other) = &def.else_ability {
            collect_multiply_counter_shapes(other, out);
        }
    }

    fn multiply_counter_shape(
        oracle: &str,
        name: &str,
    ) -> (Effect, Option<crate::types::ability::MultiTargetSpec>) {
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &[],
            &["Creature".to_string()],
            &[],
        );
        let mut found = Vec::new();
        for ability in &parsed.abilities {
            collect_multiply_counter_shapes(ability, &mut found);
        }
        for trigger in &parsed.triggers {
            if let Some(execute) = &trigger.execute {
                collect_multiply_counter_shapes(execute, &mut found);
            }
        }
        assert_eq!(
            found.len(),
            1,
            "{name}: expected exactly one MultiplyCounter node, got {found:?}"
        );
        found.remove(0)
    }

    /// Board of the zero-target `apply()` tests: an ability source plus three
    /// counter-bearing creatures with pairwise-distinct counts, two controlled by
    /// the activator and one by the opponent.
    struct ZeroTargetBoard {
        runner: crate::game::scenario::GameRunner,
        src: ObjectId,
        mine_a: ObjectId,
        mine_b: ObjectId,
        theirs: ObjectId,
    }

    fn zero_target_board(activated_line: &str) -> ZeroTargetBoard {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let src = scenario
            .add_creature_from_oracle(P0, "Counter Doubler", 2, 2, activated_line)
            .id();
        let mine_a = scenario.add_creature(P0, "Mine A", 1, 1).id();
        let mine_b = scenario.add_creature(P0, "Mine B", 1, 1).id();
        let theirs = scenario.add_creature(P1, "Theirs", 1, 1).id();

        scenario.with_counter(src, CounterType::Plus1Plus1, 1);
        scenario.with_counter(mine_a, CounterType::Plus1Plus1, 2);
        // A second counter KIND, so the untyped "each kind" sibling can be told
        // apart from the typed one on the same board.
        scenario.with_counter(mine_a, CounterType::Lore, 3);
        scenario.with_counter(mine_b, CounterType::Plus1Plus1, 4);
        scenario.with_counter(theirs, CounterType::Plus1Plus1, 7);
        // CR 602.1a: {G}{U} for the activation cost (everything before the colon).
        scenario.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ],
        );

        ZeroTargetBoard {
            runner: scenario.build(),
            src,
            mine_a,
            mine_b,
            theirs,
        }
    }

    fn counters_on(state: &GameState, id: ObjectId, counter: CounterType) -> u32 {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&counter)
            .copied()
            .unwrap_or(0)
    }

    /// V3 — CR 601.2c + CR 608.2b: an "any number of target ..." counter
    /// multiplication announced with ZERO targets affects NOTHING. "Any number"
    /// (CR 115.6) means zero or more, so declining every optional target is a
    /// legal announcement — and a targeting ability affects only the objects its
    /// controller chose.
    ///
    /// Drives the real `apply()` pipeline (`GameAction::ActivateAbility` → cost
    /// payment → `ChooseTarget{None}` / `SelectCards{[]}` per optional slot →
    /// stack → `counters::resolve_multiply` → `resolve_defined_or_targets`), not a
    /// hand-built `ResolvedAbility`.
    ///
    /// REVERT-FAILING, in the sweep direction and across the table: with only the
    /// old `ability.targets.is_empty()` conjunct guarding the mass tier, zero
    /// announced targets doubled Mine A (2→4), Mine B (4→8) AND the opponent's
    /// creature (7→14) — the recipient filter's `controller` is `None`.
    ///
    /// The committed positive control this gate must not break is
    /// `multiply_counter_with_no_explicit_targets_expands_filter` in this module.
    #[test]
    fn multiply_counter_zero_announced_targets_affects_nothing_through_apply() {
        // BRANCH-IDENTITY REACH-GUARD (/card-test foot-gun 4): the lifted
        // activation line must take the SAME parser branch as the real card, or
        // the rest of this test proves nothing about Kinetic Ooze's class.
        let (card_effect, card_multi) = multiply_counter_shape(KINETIC_OOZE, "Kinetic Ooze");
        let (line_effect, line_multi) =
            multiply_counter_shape(OOZE_ACTIVATED_LINE, "Kinetic Ooze Activated Line");
        assert_eq!(
            card_effect, line_effect,
            "the lifted clause must lower to the same MultiplyCounter as the real card"
        );
        assert_eq!(
            card_multi, line_multi,
            "and to the same MultiTargetSpec: {card_multi:?} vs {line_multi:?}"
        );
        assert!(
            matches!(
                card_multi,
                Some(crate::types::ability::MultiTargetSpec {
                    min: QuantityExpr::Fixed { value: 0 },
                    max: None,
                })
            ),
            "reach-guard: the clause must really be an optional min-0 target set, got {card_multi:?}"
        );

        // --- Zero announced targets: nothing may change.
        let board = zero_target_board(OOZE_ACTIVATED_LINE);
        let mut runner = board.runner;
        let outcome = runner.activate(board.src, 0).resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                crate::types::game_state::WaitingFor::Priority { .. }
            ),
            "the activation must halt at a clean priority window, got {:?}",
            outcome.final_waiting_for()
        );
        assert_eq!(outcome.stack_size(), 0, "the ability must have resolved");

        let state = outcome.state();
        assert_eq!(
            counters_on(state, board.src, CounterType::Plus1Plus1),
            1,
            "\"other\" excludes the source, on both builds"
        );
        assert_eq!(
            counters_on(state, board.mine_a, CounterType::Plus1Plus1),
            2,
            "zero announced targets must leave Mine A alone (today: 4)"
        );
        assert_eq!(
            counters_on(state, board.mine_b, CounterType::Plus1Plus1),
            4,
            "zero announced targets must leave Mine B alone (today: 8)"
        );
        assert_eq!(
            counters_on(state, board.theirs, CounterType::Plus1Plus1),
            7,
            "the sweep crossed the table — the opponent's creature must be untouched (today: 14)"
        );

        // --- PAIRED POSITIVE REACH-GUARD, same test: declaring ONE target on the
        // identical board still doubles exactly that target. Proves cost payment,
        // target announcement and the resolver are all live, so "nothing changed"
        // above cannot pass vacuously.
        let board = zero_target_board(OOZE_ACTIVATED_LINE);
        let mut runner = board.runner;
        let outcome = runner
            .activate(board.src, 0)
            .target_object(board.mine_a)
            .resolve();
        let state = outcome.state();
        assert_eq!(
            counters_on(state, board.mine_a, CounterType::Plus1Plus1),
            4,
            "the one declared target is doubled"
        );
        assert_eq!(
            counters_on(state, board.mine_a, CounterType::Lore),
            3,
            "the TYPED form touches only +1/+1 counters"
        );
        assert_eq!(
            counters_on(state, board.mine_b, CounterType::Plus1Plus1),
            4,
            "an undeclared creature is untouched"
        );
        assert_eq!(
            counters_on(state, board.theirs, CounterType::Plus1Plus1),
            7,
            "the opponent is untouched"
        );
    }

    /// V3c — the gate's `optional_targeting` and `multi_target` conjuncts
    /// (CR 608.2b), which refuse identically. THIS is the row that discriminates
    /// them: it is `resolution_timed`, so the leading timing conjunct passes and
    /// the refusal is attributable to these two — drop either from the gate and
    /// the matching block below turns red.
    ///
    /// Stated precisely because it is easy to get backwards: the `apply()`-level
    /// V3 row above does NOT discriminate `multi_target`. Kinetic Ooze's and
    /// Zimone's clauses both contain the literal word "target", so
    /// `lower::target_choice_timing_for_clause` stamps them `Stack` and the gate's
    /// LEADING conjunct refuses first. V3 is still the honest end-to-end proof
    /// that a zero-target announcement changes nothing through the real pipeline;
    /// it is just not the proof that this conjunct is load-bearing.
    ///
    /// No Oracle text in the corpus produces `optional_targeting: true` on a
    /// counter multiplication, so that half has no `apply()` reachability at all.
    #[test]
    fn multiply_counter_optional_targeting_zero_target_affects_nothing() {
        let (mut state, ids) = two_player_counter_board();
        let effect = Effect::MultiplyCounter {
            counter_type: CounterType::Plus1Plus1,
            multiplier: 2,
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        };
        let mut ability = resolution_timed(effect.clone(), vec![], ObjectId(100), PlayerId(0));
        ability.optional_targeting = true;
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        for id in ids {
            assert_eq!(
                state.objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                2,
                "an optionally-targeted ability with no chosen target affects nothing"
            );
        }

        // Same shape with a hand-built `MultiTargetSpec { min: 0, max: 2 }`.
        let mut ability = resolution_timed(effect.clone(), vec![], ObjectId(100), PlayerId(0));
        ability.multi_target = Some(crate::types::ability::MultiTargetSpec::fixed(0, 2));
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        for id in ids {
            assert_eq!(
                state.objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                2
            );
        }

        // PAIRED POSITIVE, same test: neither conjunct set ⇒ the mass tier runs.
        let ability = resolution_timed(effect, vec![], ObjectId(100), PlayerId(0));
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_eq!(
            state.objects[&ids[0]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&ids[1]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&ids[2]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2,
            "`controller: You` still scopes the population"
        );
    }

    /// V3d — the gate's LEADING conjunct, `target_choice_timing == Resolution`
    /// (CR 115.10a), and the ONLY row that discriminates it. A `Stack`-timed
    /// ability arriving with an EMPTY target list must affect nothing: it said
    /// "target", so its recipient was chosen at announcement, and an empty list at
    /// resolution means that choice is gone — never a licence to enumerate the
    /// battlefield instead.
    ///
    /// The shape is production-reachable in principle, which is why it has a
    /// fixture rather than a comment: `ability_utils::validate_targets_in_chain`
    /// REWRITES `targets` to the CR 608.2b-legal subset before `stack.rs` resolves
    /// the ability, so a stale-target ability can reach a resolver with an empty
    /// list. Nothing reaches it today only because CR 608.2b fizzling is
    /// chain-wide and no counter-multiplication card has a chain sibling — a
    /// property of the corpus, not an invariant.
    ///
    /// GUARD-FAILING: delete the timing conjunct from
    /// `nontargeted_counter_population_ids` and the first block below doubles both
    /// creatures P0 controls (2 → 4) instead of leaving them alone.
    #[test]
    fn multiply_counter_stack_timed_with_emptied_targets_affects_nothing() {
        let effect = || Effect::MultiplyCounter {
            counter_type: CounterType::Plus1Plus1,
            multiplier: 2,
            target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
        };

        // `ResolvedAbility::new` defaults to `TargetChoiceTiming::Stack` — the
        // stamp a clause carrying the literal word "target" keeps.
        let (mut state, ids) = two_player_counter_board();
        let ability = ResolvedAbility::new(effect(), vec![], ObjectId(100), PlayerId(0));
        assert_eq!(
            ability.target_choice_timing,
            TargetChoiceTiming::Stack,
            "reach-guard: this fixture must really be Stack-timed, or it proves nothing"
        );
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        for id in ids {
            assert_eq!(
                state.objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                2,
                "a Stack-timed ability with no surviving target must not sweep"
            );
        }

        // PAIRED POSITIVE, same board and same filter: ONLY the timing differs, so
        // the refusal above is attributable to the timing conjunct and nothing else.
        let ability = resolution_timed(effect(), vec![], ObjectId(100), PlayerId(0));
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_eq!(
            state.objects[&ids[0]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&ids[1]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&ids[2]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2,
            "`controller: You` still scopes the population"
        );
    }

    /// V4 — CR 115.1: a counter multiplication whose recipient phrase names NO
    /// enumerable population affects nothing. Resolver-level by construction:
    /// after the parser gate (`counter_recipient_is_resolvable`) no Oracle text
    /// can emit this shape, so there is no `apply()` instrument;
    /// `counter_multiplication_with_unresolvable_recipient_stays_unimplemented`
    /// in `parser/oracle_effect/counter.rs` covers the parser half.
    ///
    /// REVERT-FAILING: today a contentless `Typed` matches every object, so all
    /// three creatures — including the opponent's — are doubled.
    ///
    /// The committed positive control this gate must not break is
    /// `multiply_counter_with_no_explicit_targets_expands_filter` in this module.
    #[test]
    fn multiply_counter_unenumerable_population_affects_nothing() {
        for unenumerable in [
            TargetFilter::Typed(TypedFilter::default()),
            TargetFilter::Any,
        ] {
            let (mut state, ids) = two_player_counter_board();
            let ability = resolution_timed(
                Effect::MultiplyCounter {
                    counter_type: CounterType::Plus1Plus1,
                    multiplier: 2,
                    target: unenumerable.clone(),
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
            for id in ids {
                assert_eq!(
                    state.objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                    2,
                    "{unenumerable:?} names no population and must double nothing"
                );
            }

            // PAIRED POSITIVE, same test: a real population on the same board does
            // double the controller's creatures, so the resolver is not inert.
            let ability = resolution_timed(
                Effect::MultiplyCounter {
                    counter_type: CounterType::Plus1Plus1,
                    multiplier: 2,
                    target: TargetFilter::Typed(
                        TypedFilter::creature().controller(ControllerRef::You),
                    ),
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
            assert_eq!(
                state.objects[&ids[0]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                4
            );
            assert_eq!(
                state.objects[&ids[1]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                4
            );
            assert_eq!(
                state.objects[&ids[2]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
                2,
                "the opponent's creature stays out of a `controller: You` population"
            );
        }

        // HOSTILE FIXTURE: `SelfRef` returns from its own dedicated arm before the
        // helper is consulted, so the source is still doubled.
        let (mut state, ids) = two_player_counter_board();
        let source = ids[0];
        let ability = resolution_timed(
            Effect::MultiplyCounter {
                counter_type: CounterType::Plus1Plus1,
                multiplier: 2,
                target: TargetFilter::SelfRef,
            },
            vec![],
            source,
            PlayerId(0),
        );
        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();
        assert_eq!(
            state.objects[&source].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4,
            "SelfRef resolves through its own tier, above the population gate"
        );
        assert_eq!(
            state.objects[&ids[1]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2
        );
        assert_eq!(
            state.objects[&ids[2]].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2
        );
    }

    /// Two creatures for P0 and one for P1, each carrying two +1/+1 counters.
    fn two_player_counter_board() -> (GameState, [ObjectId; 3]) {
        let mut state = GameState::new_two_player(42);
        let mine_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Mine A".to_string(),
            Zone::Battlefield,
        );
        let mine_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Mine B".to_string(),
            Zone::Battlefield,
        );
        let theirs = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Battlefield,
        );
        for id in [mine_a, mine_b, theirs] {
            mark_creature(&mut state, id);
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 2);
        }
        (state, [mine_a, mine_b, theirs])
    }

    /// T4 (counter resolver arm) — CR 608.2c + CR 122.1: a `PutCounter` whose
    /// target is `ParentTargetSlot { index }` resolves against the FLATTENED
    /// CHAIN ROOT (from `resolving_stack_entry`), not the node's local targets.
    /// The node's own `targets` here carry only the most-recent parent slot
    /// `[obj1]` (the model-B propagation the arm corrects); slot 0 must still
    /// resolve to `obj0`. Reverting the arm falls through to the local `[obj1]`
    /// for BOTH indices, so the `index: 0 → [obj0]` assertion flips.
    #[test]
    fn resolve_defined_or_targets_parent_target_slot_indexes_chain_root() {
        use crate::types::game_state::{StackEntry, StackEntryKind};

        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let obj0 = ObjectId(1);
        let obj1 = ObjectId(2);

        // Root two-slot chain: TargetOnly(obj0) → TargetOnly(obj1).
        let root = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(obj0)],
            source,
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(obj1)],
            source,
            PlayerId(0),
        ));
        state.resolving_stack_entry = Some(StackEntry {
            id: ObjectId(500),
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(root),
            },
        });

        let put_counter = |index: usize| {
            ResolvedAbility::new(
                Effect::PutCounter {
                    counter_type: crate::types::counter::CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::ParentTargetSlot { index },
                },
                // Local targets = most-recent slot only (model-B inheritance).
                vec![TargetRef::Object(obj1)],
                source,
                PlayerId(0),
            )
        };

        assert_eq!(
            resolve_defined_or_targets(&state, &put_counter(0)),
            vec![obj0]
        );
        assert_eq!(
            resolve_defined_or_targets(&state, &put_counter(1)),
            vec![obj1]
        );
    }

    /// Issue #4878: `resolve_counter_match_for_removal`'s `CounterMatch::Any`
    /// arm used to break count ties with a bare `max_by_key`, which falls back
    /// to `obj.counters`' per-process HashMap (RandomState) iteration order —
    /// a different `CounterType` could be selected for removal across
    /// processes on an identical seed. The fix tie-breaks by `CounterType`'s
    /// derived `Ord`, so a tied object always resolves to the same,
    /// Ord-greatest type. Reverting to bare `max_by_key` makes this assertion
    /// flip to "unspecified" (test would become flaky, not merely wrong).
    #[test]
    fn resolve_counter_match_for_removal_breaks_ties_by_counter_type_ord() {
        use crate::types::counter::{CounterMatch, CounterType};

        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tied Counters Test".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 2);

        // CounterType::Minus1Minus1 is declared after Plus1Plus1, so it is the
        // Ord-greater of the two tied types and must win deterministically.
        assert_eq!(
            resolve_counter_match_for_removal(&state, id, &CounterMatch::Any),
            Some(CounterType::Minus1Minus1)
        );
    }

    fn mark_creature(state: &mut GameState, object_id: ObjectId) {
        state
            .objects
            .get_mut(&object_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
    }

    fn install_noncommuting_counter_replacements(state: &mut GameState) {
        let doubler_id = create_object(
            state,
            CardId(900),
            PlayerId(0),
            "Counter Doubler".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&doubler_id)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .quantity_modification(QuantityModification::DOUBLE),
            );

        let plus_id = create_object(
            state,
            CardId(901),
            PlayerId(0),
            "Counter Plus".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plus_id)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .quantity_modification(QuantityModification::Plus { value: 1 }),
            );
    }

    #[test]
    fn preview_counter_addition_reports_applied_without_mutating_live_state() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Preview Target".to_string(),
            Zone::Battlefield,
        );
        let target = ObjectIncarnationRef::from_object(&state.objects[&target_id]);
        let before = state.clone();

        assert_eq!(
            preview_counter_addition(
                &state,
                PlayerId(0),
                target,
                CounterType::Plus1Plus1,
                2,
                CounterCause::ResolvingEffect,
            ),
            Some(CounterAdditionPreview::Applied { count: 2 })
        );
        assert_eq!(
            state, before,
            "preview must not add counters, events, or replacement-choice state to the live game"
        );
    }

    #[test]
    fn preview_counter_addition_reports_transformed_replacement_without_mutation() {
        let mut state = GameState::new_two_player(42);
        let doubler_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Doubler".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&doubler_id)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .quantity_modification(QuantityModification::DOUBLE),
            );
        let target_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Counter Preview Target".to_string(),
            Zone::Battlefield,
        );
        let target = ObjectIncarnationRef::from_object(&state.objects[&target_id]);
        let before = state.clone();

        assert_eq!(
            preview_counter_addition(
                &state,
                PlayerId(0),
                target,
                CounterType::Plus1Plus1,
                2,
                CounterCause::ResolvingEffect,
            ),
            Some(CounterAdditionPreview::Transformed { count: 4 })
        );
        assert_eq!(
            state, before,
            "replacement processing must remain clone-confined"
        );
    }

    #[test]
    fn preview_counter_addition_reports_prevented_replacement() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Counter-Proof Target".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::AddCounter)
                    .valid_card(TargetFilter::SelfRef)
                    .quantity_modification(QuantityModification::Prevent),
            );
        let target = ObjectIncarnationRef::from_object(&state.objects[&target_id]);

        assert_eq!(
            preview_counter_addition(
                &state,
                PlayerId(0),
                target,
                CounterType::Plus1Plus1,
                1,
                CounterCause::ResolvingEffect,
            ),
            Some(CounterAdditionPreview::Prevented)
        );
    }

    #[test]
    fn preview_counter_addition_reports_replacement_choice_required() {
        let mut state = GameState::new_two_player(42);
        install_noncommuting_counter_replacements(&mut state);
        let target_id = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Counter Preview Target".to_string(),
            Zone::Battlefield,
        );
        let target = ObjectIncarnationRef::from_object(&state.objects[&target_id]);

        assert_eq!(
            preview_counter_addition(
                &state,
                PlayerId(0),
                target,
                CounterType::Plus1Plus1,
                1,
                CounterCause::ResolvingEffect,
            ),
            Some(CounterAdditionPreview::ChoiceRequired {
                player: PlayerId(0)
            })
        );
    }

    #[test]
    fn preview_counter_addition_rejects_stale_object_incarnation() {
        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(6),
            PlayerId(0),
            "Counter Preview Target".to_string(),
            Zone::Battlefield,
        );
        let stale_target = ObjectIncarnationRef::from_object(&state.objects[&target_id]);
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .bump_incarnation();

        assert_eq!(
            preview_counter_addition(
                &state,
                PlayerId(0),
                stale_target,
                CounterType::Plus1Plus1,
                1,
                CounterCause::ResolvingEffect,
            ),
            None,
            "a tactical fact must not apply to a new object that reused the same id"
        );
    }

    /// CR 614.16 (P3-1): the stashed cause survives the pause resume. An
    /// effect-driven placement drained from the counter-addition queue still
    /// matches a hand-built effect-gated doubler, while a cost/TBA placement
    /// fails closed. The gate is hand-built because the parser anchor lands
    /// in Phase 4; the doubling assertion is what flips if drain forwarding
    /// is dropped (revert-fails). Reach-guard: each drained item still lands
    /// (the asserted count IS the landed count).
    #[test]
    fn stashed_cause_survives_drain_for_effect_driven_placements() {
        use crate::types::ability::{
            QuantityModification, ReplacementCondition, ReplacementDefinition,
            ReplacementPlayerScope, TargetFilter,
        };
        use crate::types::identifiers::CardId;
        use crate::types::player::PlayerCounterKind;
        use crate::types::replacements::ReplacementEvent;

        // (cause, expected counters after draining one pending placement)
        for (cause, expected) in [
            (CounterCause::ResolvingEffect, 2u32),
            (CounterCause::ReplacementOrPrevention, 2u32),
            (CounterCause::Other, 1u32),
        ] {
            // Object shape: gated doubler scoped to the target.
            let mut state = GameState::new_two_player(42);
            let target_id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Counter Target".to_string(),
                Zone::Battlefield,
            );
            let mut doubler = ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(QuantityModification::DOUBLE)
                .condition(ReplacementCondition::EffectCausedPlacement);
            doubler.valid_card = Some(TargetFilter::SelfRef);
            state
                .objects
                .get_mut(&target_id)
                .unwrap()
                .replacement_definitions
                .push(doubler);
            stash_pending_counter_additions(
                &mut state,
                vec![PendingCounterAddition::Object {
                    actor: PlayerId(0),
                    object_id: target_id,
                    counter_type: CounterType::Plus1Plus1,
                    count: 1,
                    cause,
                    ability_tag: None,
                }],
                PendingEffectResolved::new(EffectKind::GenericEffect, target_id),
            );
            let mut events = Vec::new();
            drain_pending_counter_additions(&mut state, &mut events);
            assert_eq!(
                state.objects[&target_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                expected,
                "{cause:?} object placement must drain to {expected}"
            );

            // Player + energy shapes: gated doubler scoped to any player.
            let mut state = GameState::new_two_player(42);
            let source_id = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Counter Doubler".to_string(),
                Zone::Battlefield,
            );
            let mut doubler = ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(QuantityModification::DOUBLE)
                .condition(ReplacementCondition::EffectCausedPlacement);
            doubler.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
            state
                .objects
                .get_mut(&source_id)
                .unwrap()
                .replacement_definitions
                .push(doubler);
            stash_pending_counter_additions(
                &mut state,
                vec![
                    PendingCounterAddition::Player {
                        actor: PlayerId(0),
                        player_id: PlayerId(0),
                        counter_kind: PlayerCounterKind::Poison,
                        count: 1,
                        cause,
                    },
                    PendingCounterAddition::Energy {
                        actor: PlayerId(0),
                        player_id: PlayerId(0),
                        count: 1,
                        cause,
                    },
                ],
                PendingEffectResolved::new(EffectKind::GenericEffect, source_id),
            );
            let mut events = Vec::new();
            drain_pending_counter_additions(&mut state, &mut events);
            assert_eq!(
                state.players[0].poison_counters, expected,
                "{cause:?} player placement must drain to {expected}"
            );
            assert_eq!(
                state.players[0].energy, expected,
                "{cause:?} energy placement must drain to {expected}"
            );
        }
    }

    /// CR 614.16 (P3-1): the Remove→Add rebuild carries the initiating cause.
    /// A move initiated by a resolving effect still doubles at its add stage
    /// under a hand-built effect-gated doubler; a cost/TBA-initiated move
    /// fails closed. Revert-fails: dropping the rebuild forwarding halves
    /// the `ResolvingEffect` row. Reach-guard: the source is removed and the
    /// destination holds the asserted count.
    #[test]
    fn move_rebuild_preserves_initiating_cause() {
        use crate::types::ability::{
            QuantityModification, ReplacementCondition, ReplacementDefinition, TargetFilter,
        };
        use crate::types::identifiers::CardId;
        use crate::types::replacements::ReplacementEvent;

        for (cause, expected) in [
            (CounterCause::ResolvingEffect, 2u32),
            (CounterCause::ReplacementOrPrevention, 2u32),
            (CounterCause::Other, 1u32),
        ] {
            let mut state = GameState::new_two_player(42);
            let source_id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Counter Source".to_string(),
                Zone::Battlefield,
            );
            let dest_id = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Counter Destination".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&source_id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);
            let mut doubler = ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(QuantityModification::DOUBLE)
                .condition(ReplacementCondition::EffectCausedPlacement);
            doubler.valid_card = Some(TargetFilter::SelfRef);
            state
                .objects
                .get_mut(&dest_id)
                .unwrap()
                .replacement_definitions
                .push(doubler);

            let mut events = Vec::new();
            assert!(move_counter_with_replacement(
                &mut state,
                PlayerId(0),
                source_id,
                dest_id,
                CounterType::Plus1Plus1,
                1,
                cause,
                &mut events,
            ));
            assert_eq!(
                state.objects[&source_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                0,
                "{cause:?} move must remove the source counter"
            );
            assert_eq!(
                state.objects[&dest_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                expected,
                "{cause:?} move-add stage must land {expected}"
            );
        }
    }

    fn install_counter_removal_optional_replacement(state: &mut GameState) {
        let replacement_id = create_object(
            state,
            CardId(902),
            PlayerId(0),
            "Counter Removal Optional".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_id)
            .expect("counter-removal replacement exists")
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::RemoveCounter)
                    .mode(ReplacementMode::Optional { decline: None }),
            );
    }

    /// Issue #1675 — Canopy Gargantuan: "put a number of +1/+1 counters on each
    /// other creature you control equal to THAT CREATURE's toughness." Each
    /// other creature must receive counters equal to ITS OWN toughness (the
    /// count is re-evaluated per recipient), the source is excluded ("Another"),
    /// and an opponent's creature receives none ("you control").
    #[test]
    fn put_counter_all_per_recipient_toughness() {
        use crate::types::ability::{ObjectScope, QuantityRef};

        let mut state = GameState::new_two_player(42);

        // Canopy Gargantuan (the source).
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Canopy Gargantuan".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, source);
        {
            let o = state.objects.get_mut(&source).unwrap();
            o.set_toughness(Some(7));
            o.set_copiable_base_toughness(Some(7));
        }

        // Three OTHER creatures you control with distinct toughness.
        let others: Vec<(ObjectId, i32)> = [(2u64, 3i32), (3, 5), (4, 1)]
            .into_iter()
            .map(|(cid, tough)| {
                let id = create_object(
                    &mut state,
                    CardId(cid),
                    PlayerId(0),
                    format!("Creature {cid}"),
                    Zone::Battlefield,
                );
                mark_creature(&mut state, id);
                let o = state.objects.get_mut(&id).unwrap();
                o.set_toughness(Some(tough));
                o.set_copiable_base_toughness(Some(tough));
                (id, tough)
            })
            .collect();

        // An opponent's creature — must NOT receive counters ("you control").
        let opp = create_object(
            &mut state,
            CardId(9),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, opp);
        {
            let o = state.objects.get_mut(&opp).unwrap();
            o.set_toughness(Some(4));
            o.set_copiable_base_toughness(Some(4));
        }

        let ability = ResolvedAbility::new(
            Effect::PutCounterAll {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: ObjectScope::Recipient,
                    },
                },
                target: TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::Another]),
                ),
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_add_all(&mut state, &ability, &mut events).unwrap();

        // Each OTHER creature you control gains counters equal to ITS OWN toughness.
        for (id, tough) in &others {
            assert_eq!(
                state.objects[id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                *tough as u32,
                "creature with toughness {tough} must receive {tough} +1/+1 counters"
            );
        }
        // Source ("Another") and the opponent's creature ("you control") get none.
        assert!(
            !state.objects[&source]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "source must be excluded by Another"
        );
        assert!(
            !state.objects[&opp]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "opponent's creature must be excluded by 'you control'"
        );
    }

    /// Issue #588 (Summon: Good King Mog XII, chapter IV): runtime filter
    /// evaluation must honor Moogle subtype + you control + Another — not
    /// blanket every other permanent when the subtype was unknown at parse time.
    #[test]
    fn resolve_add_all_each_other_moogle_you_control_issue_588() {
        let mut state = GameState::new_two_player(42);

        let source = {
            let id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Good King Mog XII".to_string(),
                Zone::Battlefield,
            );
            mark_creature(&mut state, id);
            state.objects.get_mut(&id).unwrap().card_types.subtypes =
                vec!["Moogle".to_string(), "Saga".to_string()];
            id
        };

        let ally_moogle = {
            let id = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Moogle Ally".to_string(),
                Zone::Battlefield,
            );
            mark_creature(&mut state, id);
            state.objects.get_mut(&id).unwrap().card_types.subtypes = vec!["Moogle".to_string()];
            id
        };

        let non_moogle = {
            let id = create_object(
                &mut state,
                CardId(3),
                PlayerId(0),
                "Grizzly Bears".to_string(),
                Zone::Battlefield,
            );
            mark_creature(&mut state, id);
            id
        };

        let opp_moogle = {
            let id = create_object(
                &mut state,
                CardId(4),
                PlayerId(1),
                "Opponent Moogle".to_string(),
                Zone::Battlefield,
            );
            mark_creature(&mut state, id);
            state.objects.get_mut(&id).unwrap().card_types.subtypes = vec!["Moogle".to_string()];
            id
        };

        let land = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Sunlit Marsh".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let ability = ResolvedAbility::new(
            Effect::PutCounterAll {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Typed(
                    TypedFilter::default()
                        .subtype("Moogle".to_string())
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::Another]),
                ),
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_add_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&ally_moogle]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2,
            "other Moogle you control receives two +1/+1 counters"
        );
        assert!(
            !state.objects[&source]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "source excluded by Another"
        );
        assert!(
            !state.objects[&non_moogle]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "non-Moogle creature excluded by subtype filter"
        );
        assert!(
            !state.objects[&opp_moogle]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "opponent Moogle excluded by you control"
        );
        assert!(
            !state.objects[&land]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "land excluded — not a Moogle creature"
        );
    }

    #[test]
    fn add_counter_increments() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        resolve_add(
            &mut state,
            &make_counter_ability(
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Any,
                },
                obj_id,
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.objects[&obj_id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2
        );
    }

    /// CR 122.1: mass removal of a generic counter kind from each player
    /// (Raiders' Allegiance: "remove all point counters from each player").
    #[test]
    fn remove_all_point_counters_from_each_player() {
        let mut state = GameState::new_two_player(42);
        state.players[PlayerId(0).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 3);
        state.players[PlayerId(1).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 5);
        let mut events = Vec::new();

        resolve_remove(
            &mut state,
            &ResolvedAbility::new(
                Effect::RemoveCounter {
                    counter_type: Some(CounterType::Generic("point".into())),
                    count: QuantityExpr::Fixed { value: -1 },
                    target: TargetFilter::PlayerMatching {
                        player: Box::new(PlayerFilter::All),
                    },
                    scope: CounterRemovalScope::All,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[PlayerId(0).0 as usize]
                .generic_player_counters
                .get(&CounterType::Generic("point".into())),
            None
        );
        assert_eq!(
            state.players[PlayerId(1).0 as usize]
                .generic_player_counters
                .get(&CounterType::Generic("point".into())),
            None
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::RemoveCounter,
                ..
            }
        )));
    }

    /// CR 122.1: a finite count removes at most that many per player, leaving
    /// the rest in place.
    #[test]
    fn remove_finite_point_counters_from_each_player() {
        let mut state = GameState::new_two_player(42);
        state.players[PlayerId(0).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 3);
        state.players[PlayerId(1).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 1);
        let mut events = Vec::new();

        resolve_remove(
            &mut state,
            &ResolvedAbility::new(
                Effect::RemoveCounter {
                    counter_type: Some(CounterType::Generic("point".into())),
                    count: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::PlayerMatching {
                        player: Box::new(PlayerFilter::All),
                    },
                    scope: CounterRemovalScope::All,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[PlayerId(0).0 as usize]
                .generic_player_counter(&CounterType::Generic("point".into())),
            1
        );
        assert_eq!(
            state.players[PlayerId(1).0 as usize]
                .generic_player_counter(&CounterType::Generic("point".into())),
            0
        );
    }

    /// CR 122.1: `counter_type: None` drains every counter kind on each player
    /// (poison, energy, named player counters, and generic counters).
    #[test]
    fn remove_all_counters_from_each_player() {
        let mut state = GameState::new_two_player(42);
        state.players[PlayerId(0).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 2);
        state.players[PlayerId(0).0 as usize].poison_counters = 2;
        state.players[PlayerId(0).0 as usize].energy = 2;
        state.players[PlayerId(1).0 as usize]
            .add_generic_player_counters(&CounterType::Generic("point".into()), 2);
        let mut events = Vec::new();

        resolve_remove(
            &mut state,
            &ResolvedAbility::new(
                Effect::RemoveCounter {
                    counter_type: None,
                    count: QuantityExpr::Fixed { value: -1 },
                    target: TargetFilter::PlayerMatching {
                        player: Box::new(PlayerFilter::All),
                    },
                    scope: CounterRemovalScope::All,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[PlayerId(0).0 as usize]
                .generic_player_counter(&CounterType::Generic("point".into())),
            0
        );
        assert_eq!(state.players[PlayerId(0).0 as usize].poison_counters, 0);
        assert_eq!(state.players[PlayerId(0).0 as usize].energy, 0);
        assert_eq!(
            state.players[PlayerId(1).0 as usize]
                .generic_player_counter(&CounterType::Generic("point".into())),
            0
        );
    }

    #[test]
    fn zero_counter_delivery_is_an_ordinary_noop_without_a_command() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        apply_counter_addition(
            &mut state,
            PlayerId(0),
            obj_id,
            CounterType::Plus1Plus1,
            0,
            &mut events,
        );
        apply_counter_removal(&mut state, obj_id, CounterType::Plus1Plus1, 0, &mut events);

        assert!(state.objects[&obj_id].counters(Reader::Outside).is_empty());
        assert!(events.is_empty());
        assert!(state.resolved_rules_journal.entries().is_empty());
    }

    #[test]
    fn parameterized_power_toughness_counter_add_and_remove_marks_layers_dirty() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let counter_type = CounterType::PowerToughness {
            power: 0,
            toughness: -1,
        };
        let mut events = Vec::new();

        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
        apply_counter_addition(
            &mut state,
            PlayerId(0),
            obj_id,
            counter_type.clone(),
            1,
            &mut events,
        );
        assert!(state.layers_dirty.is_dirty());

        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
        apply_counter_removal(&mut state, obj_id, counter_type, 1, &mut events);
        assert!(state.layers_dirty.is_dirty());
    }

    #[test]
    fn stun_counter_add_and_remove_marks_layers_dirty() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
        apply_counter_addition(
            &mut state,
            PlayerId(0),
            obj_id,
            CounterType::Stun,
            1,
            &mut events,
        );
        assert!(state.layers_dirty.is_dirty());
        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Stun),
            Some(&1)
        );

        state.layers_dirty = crate::types::game_state::LayersDirty::Clean;
        apply_counter_removal(&mut state, obj_id, CounterType::Stun, 1, &mut events);
        assert!(state.layers_dirty.is_dirty());
        assert!(!state.objects[&obj_id]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Stun));
    }

    #[test]
    fn remove_counter_decrements_clamped() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        let mut events = Vec::new();

        resolve_remove(
            &mut state,
            &make_counter_ability(
                Effect::RemoveCounter {
                    counter_type: Some(CounterType::Plus1Plus1),
                    count: QuantityExpr::Fixed { value: 3 },
                    target: TargetFilter::Any,
                    scope: CounterRemovalScope::Single,
                },
                obj_id,
            ),
            &mut events,
        )
        .unwrap();

        assert!(
            !state.objects[&obj_id]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "zero-count +1/+1 entry should be pruned after removal"
        );
        assert_eq!(
            state.last_effect_count,
            Some(1),
            "effect context records the one counter actually removed, not the requested three"
        );
    }

    #[test]
    fn apply_counter_removal_prunes_zero_entry() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("charge".to_string()), 1);
        let mut events = Vec::new();

        apply_counter_removal(
            &mut state,
            obj_id,
            CounterType::Generic("charge".to_string()),
            1,
            &mut events,
        );

        assert!(
            state.objects[&obj_id].counters(Reader::Outside).is_empty(),
            "last charge counter removed should leave an empty map"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::CounterRemoved {
                counter_type: CounterType::Generic(_),
                count: 1,
                ..
            }
        )));
    }

    #[test]
    fn add_generic_counter() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Artifact".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        resolve_add(
            &mut state,
            &make_counter_ability(
                Effect::PutCounter {
                    counter_type: CounterType::Generic("charge".to_string()),
                    count: QuantityExpr::Fixed { value: 3 },
                    target: TargetFilter::Any,
                },
                obj_id,
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.objects[&obj_id].counters(Reader::Outside)
                [&CounterType::Generic("charge".to_string())],
            3
        );
    }

    #[test]
    fn add_counter_emits_counter_added_event() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        resolve_add(
            &mut state,
            &make_counter_ability(
                Effect::PutCounter {
                    counter_type: CounterType::Plus1Plus1,
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Any,
                },
                obj_id,
            ),
            &mut events,
        )
        .unwrap();

        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::CounterAdded {
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            }
        )));
    }

    #[test]
    fn add_counter_replacement_choice_stashes_remaining_targets_and_completion() {
        let mut state = GameState::new_two_player(42);
        install_noncommuting_counter_replacements(&mut state);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First Creature".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second Creature".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(first), TargetRef::Object(second)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_add(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let pending = state
            .active_counter_additions()
            .expect("remaining target should be queued");
        assert_eq!(pending.remaining.len(), 1);
        assert!(matches!(
            pending.remaining[0],
            PendingCounterAddition::Object {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            } if object_id == second
        ));
        assert!(matches!(
            pending.completion,
            Some(PendingEffectResolved {
                kind: EffectKind::PutCounter,
                source_id: ObjectId(100),
                player_action: None,
                ..
            })
        ));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn nested_post_action_pause_preserves_parent_completion() {
        let mut state = GameState::new_two_player(42);
        state.push_counter_additions(PendingCounterAdditionQueue {
            remaining: vec![PendingCounterAddition::Object {
                actor: PlayerId(0),
                object_id: ObjectId(10),
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                cause: CounterCause::Other,
                ability_tag: None,
            }],
            completion: Some(PendingEffectResolved::with_post_actions_without_effect(
                EffectKind::Token,
                ObjectId(20),
                vec![PendingCounterPostAction::MarkRenowned {
                    object_id: ObjectId(30),
                }],
            )),
        });

        merge_pending_counter_completion_after_nested_pause(
            &mut state,
            PendingEffectResolved::with_post_actions(
                EffectKind::PutCounter,
                ObjectId(40),
                vec![PendingCounterPostAction::MarkMonstrous {
                    object_id: ObjectId(50),
                }],
            ),
        );

        let queue = state
            .active_counter_additions()
            .expect("nested queue remains installed");
        assert_eq!(queue.remaining.len(), 1);
        let completion = queue
            .completion
            .as_ref()
            .expect("nested completion remains installed");
        assert_eq!(completion.kind, EffectKind::Token);
        assert_eq!(
            completion.resolution_event,
            PendingEffectResolutionEvent::Suppress
        );
        assert!(matches!(
            completion.post_actions.as_slice(),
            [
                PendingCounterPostAction::MarkRenowned {
                    object_id: ObjectId(30)
                },
                PendingCounterPostAction::MarkMonstrous {
                    object_id: ObjectId(50)
                },
                PendingCounterPostAction::EmitEffectResolved {
                    kind: EffectKind::PutCounter,
                    source_id: ObjectId(40)
                }
            ]
        ));
    }

    #[test]
    fn add_all_counter_replacement_choice_stashes_remaining_objects_and_completion() {
        let mut state = GameState::new_two_player(42);
        install_noncommuting_counter_replacements(&mut state);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First Creature".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, first);
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second Creature".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, second);
        let ability = ResolvedAbility::new(
            Effect::PutCounterAll {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter::creature()),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_add_all(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let pending = state
            .active_counter_additions()
            .expect("remaining object should be queued");
        assert_eq!(pending.remaining.len(), 1);
        assert!(matches!(
            pending.remaining[0],
            PendingCounterAddition::Object {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            } if object_id == second
        ));
        assert!(matches!(
            pending.completion,
            Some(PendingEffectResolved {
                kind: EffectKind::PutCounterAll,
                source_id: ObjectId(100),
                player_action: None,
                ..
            })
        ));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn multiply_counter_records_added_counter_history() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);
        let mut events = Vec::new();

        resolve_multiply(
            &mut state,
            &make_counter_ability(
                Effect::MultiplyCounter {
                    counter_type: CounterType::Plus1Plus1,
                    multiplier: 2,
                    target: TargetFilter::Any,
                },
                obj_id,
            ),
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.objects[&obj_id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(state.counter_added_this_turn.entries().len(), 1);
        assert_eq!(
            state.counter_added_this_turn.entries()[0].record.actor,
            PlayerId(0)
        );
        assert_eq!(
            state.counter_added_this_turn.entries()[0].record.object_id,
            obj_id
        );
        assert_eq!(
            state.counter_added_this_turn.entries()[0]
                .record
                .counter_type,
            CounterType::Plus1Plus1
        );
        assert_eq!(state.counter_added_this_turn.entries()[0].record.count, 2);
    }

    #[test]
    fn multiply_counter_replacement_choice_stashes_remaining_targets_and_completion() {
        let mut state = GameState::new_two_player(42);
        install_noncommuting_counter_replacements(&mut state);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "First Creature".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second Creature".to_string(),
            Zone::Battlefield,
        );
        for obj_id in [first, second] {
            state
                .objects
                .get_mut(&obj_id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);
        }
        let ability = ResolvedAbility::new(
            Effect::MultiplyCounter {
                counter_type: CounterType::Plus1Plus1,
                multiplier: 2,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(first), TargetRef::Object(second)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_multiply(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let pending = state
            .active_counter_additions()
            .expect("remaining target should be queued");
        assert_eq!(pending.remaining.len(), 1);
        assert!(matches!(
            pending.remaining[0],
            PendingCounterAddition::Object {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1,
                ..
            } if object_id == second
        ));
        assert!(matches!(
            pending.completion,
            Some(PendingEffectResolved {
                kind: EffectKind::MultiplyCounter,
                source_id: ObjectId(100),
                player_action: None,
                ..
            })
        ));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn multiply_counter_with_no_explicit_targets_expands_filter() {
        let mut state = GameState::new_two_player(42);
        let creature_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Hydra".to_string(),
            Zone::Battlefield,
        );
        let creature_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Elf".to_string(),
            Zone::Battlefield,
        );
        let opponent_creature = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        for id in [creature_a, creature_b, opponent_creature] {
            mark_creature(&mut state, id);
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 2);
        }
        let ability = resolution_timed(
            Effect::MultiplyCounter {
                counter_type: CounterType::Plus1Plus1,
                multiplier: 2,
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        resolve_multiply(&mut state, &ability, &mut Vec::new()).unwrap();

        assert_eq!(
            state.objects[&creature_a].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&creature_b].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            4
        );
        assert_eq!(
            state.objects[&opponent_creature].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            2
        );
    }

    /// Regression test: SelfRef PutCounter (Ajani's Pridemate trigger) must apply the counter
    /// to the source object even when ability.targets is empty.
    #[test]
    fn put_counter_self_ref_applies_to_source() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();

        let ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
            vec![], // empty targets — must resolve via SelfRef → source_id
            source_id,
            PlayerId(0),
        );

        resolve_add(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&source_id].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1,
            "SelfRef counter must land on the source object"
        );
        assert!(
            state.layers_dirty.is_dirty(),
            "layers must be dirtied for P/T counter"
        );
    }

    #[test]
    fn put_counter_resolution_attachment_host_applies_to_equipped_creature() {
        let mut state = GameState::new_two_player(42);
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Blade of the Bloodchief".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Equipped Creature".to_string(),
            Zone::Battlefield,
        );
        mark_creature(&mut state, creature);
        {
            let obj = state.objects.get_mut(&equipment).unwrap();
            obj.card_types.subtypes.push("Equipment".to_string());
            obj.attached_to = Some(creature.into());
        }
        let mut ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(
                    TypedFilter::creature().properties(vec![FilterProp::EquippedBy]),
                ),
            },
            vec![],
            equipment,
            PlayerId(0),
        );
        ability.target_choice_timing = TargetChoiceTiming::Resolution;

        resolve_add(&mut state, &ability, &mut Vec::new()).unwrap();

        assert_eq!(
            state.objects[&creature].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1
        );
        assert!(!state.objects[&equipment]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Plus1Plus1));
    }

    /// Regression test: "+1/+1" oracle-text counter type must map to Plus1Plus1.
    #[test]
    fn parse_counter_type_oracle_text_forms() {
        assert_eq!(parse_counter_type("+1/+1"), CounterType::Plus1Plus1);
        assert_eq!(parse_counter_type("-1/-1"), CounterType::Minus1Minus1);
        assert_eq!(parse_counter_type("P1P1"), CounterType::Plus1Plus1);
        assert_eq!(parse_counter_type("M1M1"), CounterType::Minus1Minus1);
    }

    /// End-to-end Gruff Triplets pipeline test. CR 603.10a + CR 208.3 + CR 122.1:
    /// when a Gruff Triplets dies, each other Gruff Triplets on the battlefield
    /// you control gets +1/+1 counters equal to the dying copy's power (LKI).
    ///
    /// Mirrors the shape of `test_rancor_ltb_pipeline_returns_to_owner_hand` in
    /// bounce.rs: build the parsed trigger AST explicitly, destroy the source,
    /// run `process_triggers` + `resolve_top`, and verify counter placement.
    #[test]
    fn gruff_triplets_dies_trigger_uses_lki_power_for_counter_count() {
        use crate::game::stack::resolve_top;
        use crate::game::triggers::process_triggers;
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ControllerRef, FilterProp, QuantityExpr, QuantityRef,
            TriggerDefinition, TypeFilter, TypedFilter,
        };
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let mut state = GameState::new_two_player(42);

        // Two Gruff Triplets on the battlefield owned by the same player.
        let dying_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Gruff Triplets".to_string(),
            Zone::Battlefield,
        );
        let sibling_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Gruff Triplets".to_string(),
            Zone::Battlefield,
        );
        for &id in &[dying_id, sibling_id] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // Wire the dies-trigger AST as the parser would emit it.
        let target = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature)
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::Named {
                    name: "Gruff Triplets".to_string(),
                }]),
        );
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone);
        trigger.origin = Some(Zone::Battlefield);
        trigger.destination = Some(Zone::Graveyard);
        trigger.valid_card = Some(TargetFilter::SelfRef);
        trigger.trigger_zones = vec![Zone::Graveyard];
        trigger.execute = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounterAll {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: crate::types::ability::ObjectScope::Source,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target,
            },
        )));
        state
            .objects
            .get_mut(&dying_id)
            .unwrap()
            .trigger_definitions
            .push(trigger);

        // Move the dying copy to the graveyard, run the trigger pipeline,
        // resolve the resulting ability.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, dying_id, Zone::Graveyard, &mut events);
        assert!(state.players[0].graveyard.contains(&dying_id));

        process_triggers(&mut state, &events);
        assert_eq!(state.stack.len(), 1, "dies trigger did not reach stack");

        let mut resolve_events = Vec::new();
        resolve_top(&mut state, &mut resolve_events);

        // Sibling should have 3 +1/+1 counters (the dying copy's LKI power).
        // The dying copy itself is in the graveyard and must not receive counters
        // (it no longer matches the battlefield-filtered target set).
        assert_eq!(
            state.objects[&sibling_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            3,
            "sibling should get +1/+1 counters equal to LKI power of dying Triplets"
        );
        assert!(
            !state.objects[&dying_id]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "dying copy in graveyard should not receive counters"
        );
    }

    /// CR 122.1 + CR 603.4 + CR 603.10a: Drizzt Do'Urden — "Whenever a creature
    /// dies, if it had power greater than Drizzt's power, put a number of +1/+1
    /// counters on Drizzt equal to the difference." End-to-end through the real
    /// parser: a larger-power creature dying gates the trigger on and puts
    /// `dyingPower - drizztPower` counters (read from LKI, CR 603.10a); an
    /// equal/smaller creature fails the gate and adds none. Fails on revert
    /// (parser leaves the effect Unimplemented / drops the gate → 0 counters).
    #[test]
    fn drizzt_difference_counters_from_dying_creature_lki_power() {
        use crate::game::stack::resolve_top;
        use crate::game::triggers::process_triggers;
        use crate::types::triggers::TriggerMode;

        // Parse Drizzt's dies trigger from Oracle text (real pipeline).
        let parsed = crate::parser::parse_oracle_text(
            "Double strike\n\
             Whenever a creature dies, if it had power greater than Drizzt's power, \
             put a number of +1/+1 counters on Drizzt equal to the difference.",
            "Drizzt Do'Urden",
            &[],
            &["Creature".to_string()],
            &["Elf".to_string(), "Ranger".to_string()],
        );
        let dies_trigger = parsed
            .triggers
            .iter()
            .find(|t| {
                matches!(t.mode, TriggerMode::ChangesZone)
                    && t.execute
                        .as_ref()
                        .is_some_and(|e| matches!(&*e.effect, Effect::PutCounter { .. }))
            })
            .unwrap_or_else(|| panic!("Drizzt dies PutCounter trigger not parsed: {parsed:#?}"))
            .clone();

        // Run the dies scenario with a creature of the given power; return the
        // number of +1/+1 counters Drizzt ends up with.
        let run = |dying_power: i32| -> u32 {
            let mut state = GameState::new_two_player(42);

            let drizzt_id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Drizzt Do'Urden".to_string(),
                Zone::Battlefield,
            );
            {
                let d = state.objects.get_mut(&drizzt_id).unwrap();
                d.set_power(Some(2));
                d.set_toughness(Some(3));
                d.card_types.core_types.push(CoreType::Creature);
                d.trigger_definitions.push(dies_trigger.clone());
            }

            let dying_id = create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "Hill Giant".to_string(),
                Zone::Battlefield,
            );
            {
                let g = state.objects.get_mut(&dying_id).unwrap();
                g.set_power(Some(dying_power));
                g.set_toughness(Some(3));
                g.card_types.core_types.push(CoreType::Creature);
            }

            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, dying_id, Zone::Graveyard, &mut events);
            process_triggers(&mut state, &events);
            while !state.stack.is_empty() {
                let mut resolve_events = Vec::new();
                resolve_top(&mut state, &mut resolve_events);
            }

            state.objects[&drizzt_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };

        // Larger power (5) than Drizzt (2): gate passes, +1/+1 counters = 5 - 2 = 3.
        assert_eq!(
            run(5),
            3,
            "5-power creature dying should give Drizzt 3 (=5-2) +1/+1 counters"
        );
        // Equal power (2): strict GT gate fails, no counters.
        assert_eq!(run(2), 0, "equal-power creature must not add counters");
        // Smaller power (1): gate fails, no counters.
        assert_eq!(run(1), 0, "smaller-power creature must not add counters");
    }

    /// #5253 (Railway Brawler): "Whenever another creature you control enters,
    /// put X +1/+1 counters on it, where X is its power." End-to-end through the
    /// real parser: an entering creature receives +1/+1 counters equal to ITS
    /// OWN power, not Railway Brawler's. The source and entering creature have
    /// DIFFERENT power so the referent is observable. The where-X
    /// characteristic rung binds the count to the entering creature
    /// (`EventSource`); a count read off the source would read Railway
    /// Brawler's power (the #5253 bug), and this assertion goes red.
    #[test]
    fn railway_brawler_counters_entering_creature_by_its_own_power() {
        use crate::game::stack::resolve_top;
        use crate::game::triggers::process_triggers;
        use crate::types::card_type::CoreType;
        use crate::types::triggers::TriggerMode;

        let parsed = crate::parser::parse_oracle_text(
            "Reach, trample\n\
             Whenever another creature you control enters, put X +1/+1 counters on it, \
             where X is its power.",
            "Railway Brawler",
            &[],
            &["Creature".to_string()],
            &["Dinosaur".to_string()],
        );
        let enters_trigger = parsed
            .triggers
            .iter()
            .find(|t| {
                matches!(t.mode, TriggerMode::ChangesZone)
                    && t.execute
                        .as_ref()
                        .is_some_and(|e| matches!(&*e.effect, Effect::PutCounter { .. }))
            })
            .unwrap_or_else(|| {
                panic!("Railway Brawler enters PutCounter trigger not parsed: {parsed:#?}")
            })
            .clone();

        let mut state = GameState::new_two_player(42);

        // Railway Brawler on the battlefield, controller P0, power 5.
        let brawler_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Railway Brawler".to_string(),
            Zone::Battlefield,
        );
        {
            let b = state.objects.get_mut(&brawler_id).unwrap();
            b.set_power(Some(5));
            b.set_toughness(Some(5));
            b.card_types.core_types.push(CoreType::Creature);
            b.trigger_definitions.push(enters_trigger);
        }

        // Another creature P0 controls, power 3, currently off the battlefield.
        let entering_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );
        {
            let e = state.objects.get_mut(&entering_id).unwrap();
            e.set_power(Some(3));
            e.set_toughness(Some(3));
            e.card_types.core_types.push(CoreType::Creature);
        }

        // The creature enters the battlefield → fires Railway Brawler's trigger.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, entering_id, Zone::Battlefield, &mut events);
        process_triggers(&mut state, &events);
        while !state.stack.is_empty() {
            let mut resolve_events = Vec::new();
            resolve_top(&mut state, &mut resolve_events);
        }

        // The entering creature gets counters equal to ITS OWN power (3), NOT
        // Railway Brawler's power (5).
        assert_eq!(
            state.objects[&entering_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            3,
            "entering creature must get +1/+1 counters = its own power (3), not the source's (5)"
        );
    }

    /// Regression test: MoveCounters must use LKI when the source has changed zones.
    /// Simulates Essence Channeler's "When this creature dies, put its counters on
    /// target creature you control" — the source is in the graveyard with no counters,
    /// but the LKI cache preserves the counters it had on the battlefield.
    #[test]
    fn move_counters_uses_lki_when_source_changed_zones() {
        use crate::types::game_state::LKISnapshot;

        let mut state = GameState::new_two_player(42);

        // Source creature (Essence Channeler) — already in graveyard, no counters
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Essence Channeler".to_string(),
            Zone::Graveyard,
        );

        // Destination creature on battlefield
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        // Populate LKI cache as if the source died with 3 +1/+1 counters
        let mut lki_counters = std::collections::HashMap::new();
        lki_counters.insert(CounterType::Plus1Plus1, 3);
        state.lki_cache.insert(
            source_id,
            LKISnapshot {
                name: "Essence Channeler".to_string(),
                token_image_ref: None,
                power: (Some(5)).into(),
                toughness: (Some(4)).into(),
                base_power: (Some(5)).into(),
                base_toughness: (Some(4)).into(),
                mana_value: 2,
                controller: PlayerId(0),
                owner: PlayerId(0),
                card_types: vec![],
                subtypes: vec![],
                supertypes: vec![],
                keywords: vec![],
                colors: vec![],
                chosen_attributes: Vec::new(),
                counters: (lki_counters).into(),
                tapped: false,
                is_suspected: false,
                was_prepared: false,
                ring_bearer_of: None,
                attachments: Vec::new(),
                produceable_mana_types: Vec::new(),
                intensity: 0,
            },
        );

        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: None,
                count: None,
                mode: CounterTransferMode::Put,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(dest_id)],
            source_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            3,
            "destination should receive counters from LKI cache"
        );
    }

    /// CR 608.2h + CR 400.7j: a triggered ability that moved its own source out
    /// of its expected zone earlier in the same effect can still find the moved
    /// object (the resolution relatch), but "put its counters" must read the
    /// captured incarnation's last known counters — the live graveyard object
    /// has none.
    #[test]
    fn put_its_counters_reads_relatched_self_source_last_known_counters() {
        use crate::types::game_state::ResolutionSourceRelatch;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Carrier".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Recipient".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let mut ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: None,
                count: None,
                mode: CounterTransferMode::Put,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(dest_id)],
            source_id,
            PlayerId(0),
        );
        ability.trigger_source = Some(crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source_id],
        ));
        let captured = state.objects[&source_id].incarnation;

        // The same effect sacrificed its own source before the counter clause.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, source_id, Zone::Graveyard, &mut events);
        state.resolution_source_relatch = Some(ResolutionSourceRelatch {
            object_id: source_id,
            original_stamp: captured,
            current_incarnation: state.objects[&source_id].incarnation,
        });
        assert!(
            ability.source_is_current(&state),
            "reach guard: the relatch must let the effect find its moved source"
        );
        assert!(
            state.objects[&source_id]
                .counters(Reader::Outside)
                .is_empty(),
            "reach guard: the live graveyard object carries no counters"
        );

        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "the recipient gets the departed source's last known counters"
        );
    }

    /// CR 608.2h + CR 400.7j: a triggered ability whose own effect exiled its
    /// source and returned it to the battlefield can find the returned object
    /// there, its expected zone, so "put its counters" reads that object's
    /// current counters, not the departed incarnation's.
    #[test]
    fn put_its_counters_reads_source_returned_to_expected_zone_by_same_effect_live() {
        use crate::types::game_state::ResolutionSourceRelatch;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Carrier".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Recipient".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let mut ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: None,
                count: None,
                mode: CounterTransferMode::Put,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(dest_id)],
            source_id,
            PlayerId(0),
        );
        ability.trigger_source = Some(crate::game::triggers::trigger_source_context_for_latch(
            &state,
            &state.objects[&source_id],
        ));
        let captured = state.objects[&source_id].incarnation;

        // The same effect exiled its own source and returned it before the
        // counter clause; the returned object has one counter of its own.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, source_id, Zone::Exile, &mut events);
        crate::game::zones::move_to_zone(&mut state, source_id, Zone::Battlefield, &mut events);
        state.resolution_source_relatch = Some(ResolutionSourceRelatch {
            object_id: source_id,
            original_stamp: captured,
            current_incarnation: state.objects[&source_id].incarnation,
        });
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        assert_ne!(
            state.objects[&source_id].incarnation, captured,
            "reach guard: the returned source is a new object"
        );
        assert!(
            ability.source_is_current(&state),
            "reach guard: the relatch lets the effect find its returned source"
        );

        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "the recipient gets the returned source's current counters, not the departed 2"
        );
    }

    /// CR 608.2c + CR 122.5: a counter move starts its own total at zero, so a
    /// move that does nothing never leaves an earlier instruction's amount.
    #[test]
    fn counter_move_publishes_its_own_total() {
        // Synthetic: no printed card puts an amount-producing instruction before
        // a counter move and reads the amount after it (nearest: Tester of the
        // Tangential, whose move is a separate reflexive resolution).
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: Some(CounterType::Plus1Plus1),
                count: None,
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(dest_id)],
            source_id,
            PlayerId(0),
        );

        for held in [0, 2] {
            if held > 0 {
                state
                    .objects
                    .get_mut(&source_id)
                    .unwrap()
                    .counters_mut(Reader::Outside)
                    .insert(CounterType::Plus1Plus1, held);
            }
            state.last_effect_amount = Some(5);
            state.last_effect_count = Some(5);

            resolve_move(&mut state, &ability, &mut Vec::new()).unwrap();

            let moved = i32::try_from(held).unwrap();
            assert_eq!(state.last_effect_amount, Some(moved));
            assert_eq!(state.last_effect_count, Some(moved));
        }
    }

    #[test]
    fn move_one_counter_removes_one_from_source_and_adds_one_to_target() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tidus".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Ally".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 5);
        state
            .objects
            .get_mut(&dest_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: Some(CounterType::Plus1Plus1),
                count: Some(QuantityExpr::Fixed { value: 1 }),
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(dest_id)],
            source_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            4
        );
        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1, ..
            } if *object_id == source_id
        )));
    }

    #[test]
    fn atomic_move_counter_add_stage_doubler_removes_one_and_adds_two() {
        use crate::types::ability::{QuantityModification, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        let mut repl = ReplacementDefinition::new(ReplacementEvent::AddCounter);
        repl.valid_card = Some(TargetFilter::SelfRef);
        repl.quantity_modification = Some(QuantityModification::DOUBLE);
        state
            .objects
            .get_mut(&dest_id)
            .unwrap()
            .replacement_definitions
            .push(repl);

        let mut events = Vec::new();
        assert!(move_counter_with_replacement(
            &mut state,
            PlayerId(0),
            source_id,
            dest_id,
            CounterType::Plus1Plus1,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        ));

        assert_eq!(
            state.objects[&source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 1, ..
            } if *object_id == source_id
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::CounterAdded {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count: 2,
                ..
            } if *object_id == dest_id
        )));
    }

    /// CR 616.1 + CR 122.5: a selected CounterMoves queue remains the sole
    /// runtime owner while each move's add stage chooses among noncommuting
    /// counter replacements. The queue re-parks for every prompt and the
    /// current wire restores that real prompt boundary before production
    /// replacement actions resume it.
    #[test]
    fn counter_moves_queue_reparks_and_roundtrips_current_wire_at_replacement_choice() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(910),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let destination_id = create_object(
            &mut state,
            CardId(911),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .expect("counter source exists")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);
        install_noncommuting_counter_replacements(&mut state);
        state.push_counter_moves(PendingCounterMoveQueue {
            remaining: vec![
                PendingCounterMove {
                    actor: PlayerId(0),
                    source_id,
                    destination_id,
                    counter_type: CounterType::Plus1Plus1,
                    remove_count: 1,
                    add_count: 1,
                    cause: CounterCause::Other,
                },
                PendingCounterMove {
                    actor: PlayerId(0),
                    source_id,
                    destination_id,
                    counter_type: CounterType::Plus1Plus1,
                    remove_count: 1,
                    add_count: 1,
                    cause: CounterCause::Other,
                },
            ],
            effect_kind: EffectKind::MoveCounters,
            source_id,
        });

        drain_pending_counter_moves(&mut state, &mut Vec::new());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(matches!(
            state.resolution_stack.last(),
            Some(ResolutionFrame::CounterMoves(_))
        ));
        assert_eq!(
            state
                .active_counter_moves()
                .expect("counter queue remains active at its prompt")
                .remaining
                .len(),
            1
        );

        let saved = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("paused CounterMoves prompt serializes through the current wire");
        assert_eq!(
            saved["resolution_state_version"],
            RESOLUTION_STATE_WIRE_VERSION
        );
        assert!(saved.get("pending_counter_moves").is_none());
        let restored: ResolutionStateWire =
            serde_json::from_value(saved).expect("current CounterMoves prompt restores");
        let mut state = restored.into_game_state();

        for _ in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("production replacement action resumes the counter queue");
            if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                assert!(matches!(
                    state.resolution_stack.last(),
                    Some(ResolutionFrame::CounterMoves(_))
                ));
            }
        }

        assert!(state.active_counter_moves().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(
            state.objects[&source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
        assert!(
            state.objects[&destination_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
                > 2,
            "both counter moves must complete through the chosen replacement paths"
        );
    }

    /// CR 107.1c + CR 608.2h + CR 616.1: the production counter-removal choice
    /// parks its selected tail in CounterRemovals while each removal offers its
    /// applicable optional replacement. The current wire restores that real
    /// replacement prompt before the production actions finish the queue and
    /// stamp its total.
    #[test]
    fn counter_removals_queue_reparks_and_roundtrips_current_wire_at_replacement_choice() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(912),
            PlayerId(0),
            "Counter Removal Source".to_string(),
            Zone::Battlefield,
        );
        let charge = CounterType::Generic("charge".to_string());
        {
            let source = state
                .objects
                .get_mut(&source_id)
                .expect("counter-removal source exists");
            source
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);
            source
                .counters_mut(Reader::Outside)
                .insert(charge.clone(), 1);
        }
        install_counter_removal_optional_replacement(&mut state);
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: vec![crate::types::game_state::CounterRemovalBudget {
                object_id: source_id,
                counters: vec![(CounterType::Plus1Plus1, 1), (charge.clone(), 1)],
            }],
            max_total: None,
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(make_counter_ability(
                Effect::RemoveCounter {
                    counter_type: None,
                    count: QuantityExpr::Fixed { value: -1 },
                    target: TargetFilter::Any,
                    scope: CounterRemovalScope::Single,
                },
                source_id,
            )),
        };

        apply_as_current(
            &mut state,
            GameAction::ChooseCountersToRemove {
                response: CounterRemovalResponse::Remove(vec![
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: CounterType::Plus1Plus1,
                        count: 1,
                    },
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: charge.clone(),
                        count: 1,
                    },
                ]),
            },
        )
        .expect("production removal choice creates its first replacement prompt");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(matches!(
            state.resolution_stack.last(),
            Some(ResolutionFrame::CounterRemovals(_))
        ));
        assert_eq!(
            state
                .active_counter_removals()
                .expect("counter-removals queue owns its prompt")
                .remaining
                .len(),
            1
        );
        assert!(
            state
                .active_counter_removals()
                .expect("counter-removals queue owns its prompt")
                .in_flight
                .is_some(),
            "the paused replacement's removal remains serializable until its actual count settles"
        );

        let saved = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("paused CounterRemovals prompt serializes through the current wire");
        assert_eq!(
            saved["resolution_state_version"],
            RESOLUTION_STATE_WIRE_VERSION
        );
        assert!(saved.get("pending_counter_removals").is_none());
        let restored: ResolutionStateWire =
            serde_json::from_value(saved).expect("current CounterRemovals prompt restores");
        let mut state = restored.into_game_state();

        for replacement_index in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("production replacement action resumes the counter-removals queue");
            if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                let queue = state
                    .active_counter_removals()
                    .expect("re-parked counter-removals queue owns the next prompt");
                assert_eq!(
                    queue.applied_total,
                    replacement_index + 1,
                    "each completed replacement-delayed removal is accumulated before the next re-park"
                );
                assert!(queue.in_flight.is_some());
            }
        }

        assert!(state.active_counter_removals().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.last_effect_count, Some(2));
        assert!(state.objects[&source_id]
            .counters(Reader::Outside)
            .is_empty());
    }

    /// Heartmender's mass removal ("remove a -1/-1 counter from each creature you
    /// control", scope `All`) over a board of `creatures` creatures, of which the
    /// ones at `with_counter` carry one -1/-1 counter each. Returns the state, the
    /// creature ids and the resolved ability, with one optional counter-removal
    /// replacement installed so every proposed removal pauses for a choice.
    fn heartmender_mass_removal_board(
        creatures: usize,
        with_counter: &[usize],
    ) -> (GameState, Vec<ObjectId>, ResolvedAbility) {
        let mut state = GameState::new_two_player(42);
        let ids: Vec<ObjectId> = (0..creatures)
            .map(|index| {
                let id = create_object(
                    &mut state,
                    CardId(1000 + index as u64),
                    PlayerId(0),
                    format!("Creature {index}"),
                    Zone::Battlefield,
                );
                mark_creature(&mut state, id);
                id
            })
            .collect();
        for &index in with_counter {
            state
                .objects
                .get_mut(&ids[index])
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Minus1Minus1, 1);
        }
        install_counter_removal_optional_replacement(&mut state);
        let ability = ResolvedAbility::new(
            Effect::RemoveCounter {
                counter_type: Some(CounterType::Minus1Minus1),
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                scope: CounterRemovalScope::All,
            },
            vec![],
            ids[0],
            PlayerId(0),
        );
        (state, ids, ability)
    }

    /// CR 609.3 + CR 614.1: a finite typed mass removal queues a row only for
    /// the permanents that have a counter of that kind. On a wide board where one
    /// creature has a -1/-1 counter, the paused removal is the only row: nothing
    /// for the creatures without one is left queued behind it.
    #[test]
    fn mass_removal_on_wide_board_queues_one_row_for_the_one_marked_creature() {
        let (mut state, ids, ability) = heartmender_mass_removal_board(12, &[7]);
        let mut events = Vec::new();
        resolve_remove(&mut state, &ability, &mut events).expect("mass removal resolves");

        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "REACH-GUARD: the marked creature's removal pauses for its replacement"
        );
        let queue = state
            .active_counter_removals()
            .expect("the mass removal owns its prompt");
        assert_eq!(
            queue.in_flight.as_ref().map(|f| f.removal.object_id),
            Some(ids[7]),
            "the paused row is the marked creature's"
        );
        assert!(
            queue.remaining.is_empty(),
            "no row is queued for the eleven creatures without a -1/-1 counter: {:?}",
            queue.remaining
        );
        assert_eq!(queue.total, 1);

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("the replacement choice resumes the queue");
        assert!(state.active_counter_removals().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.last_effect_count, Some(1));
        assert!(ids.iter().all(|id| !state.objects[id]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Minus1Minus1)));
    }

    /// CR 614.1 + CR 608.2h: a mass removal that pauses for a replacement on one
    /// permanent resumes with the next permanent's removal, across a save/restore
    /// of the paused queue, and settles each removal's actual count in order.
    #[test]
    fn mass_removal_pauses_and_resumes_across_objects() {
        let (mut state, ids, ability) = heartmender_mass_removal_board(5, &[1, 3]);
        let mut events = Vec::new();
        resolve_remove(&mut state, &ability, &mut events).expect("mass removal resolves");

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let queue = state
            .active_counter_removals()
            .expect("the mass removal owns its first prompt");
        assert_eq!(
            queue.in_flight.as_ref().map(|f| f.removal.object_id),
            Some(ids[1])
        );
        assert_eq!(
            queue
                .remaining
                .iter()
                .map(|removal| removal.object_id)
                .collect::<Vec<_>>(),
            vec![ids[3]],
            "only the second marked creature waits behind the paused row"
        );

        let saved = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("the paused mass removal serializes");
        let restored: ResolutionStateWire =
            serde_json::from_value(saved).expect("the paused mass removal restores");
        let mut state = restored.into_game_state();

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("the first replacement choice resumes the queue");
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "the second creature's removal pauses for its own replacement"
        );
        let queue = state
            .active_counter_removals()
            .expect("the re-parked queue owns the second prompt");
        assert_eq!(
            queue.in_flight.as_ref().map(|f| f.removal.object_id),
            Some(ids[3])
        );
        assert!(queue.remaining.is_empty());
        assert_eq!(queue.applied_total, 1, "the first removal settled");
        assert!(!state.objects[&ids[1]]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Minus1Minus1));
        assert_eq!(
            state.objects[&ids[3]]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1),
            Some(&1),
            "the second removal has not happened yet"
        );

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("the second replacement choice finishes the queue");
        assert!(state.active_counter_removals().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.last_effect_count, Some(2));
        assert!(ids.iter().all(|id| !state.objects[id]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Minus1Minus1)));
    }

    /// CR 122.1 + CR 614.1 + CR 608.2h: a v1 save parked an accepted
    /// counter-removal replacement after removing its current tuple from the
    /// queue. Restore reconstructs that tuple from `pending_replacement`, so
    /// accepting the replacement counts it before the queued tail drains.
    #[test]
    fn legacy_counter_removal_replacement_pause_recovers_in_flight_removal() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(916),
            PlayerId(0),
            "Legacy Counter Removal Source".to_string(),
            Zone::Battlefield,
        );
        let charge = CounterType::Generic("charge".to_string());
        {
            let source = state
                .objects
                .get_mut(&source_id)
                .expect("counter-removal source exists");
            source
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);
            source
                .counters_mut(Reader::Outside)
                .insert(charge.clone(), 1);
        }
        install_counter_removal_optional_replacement(&mut state);
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: vec![crate::types::game_state::CounterRemovalBudget {
                object_id: source_id,
                counters: vec![(CounterType::Plus1Plus1, 1), (charge.clone(), 1)],
            }],
            max_total: None,
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(make_counter_ability(
                Effect::RemoveCounter {
                    counter_type: None,
                    count: QuantityExpr::Fixed { value: -1 },
                    target: TargetFilter::Any,
                    scope: CounterRemovalScope::Single,
                },
                source_id,
            )),
        };
        apply_as_current(
            &mut state,
            GameAction::ChooseCountersToRemove {
                response: CounterRemovalResponse::Remove(vec![
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: CounterType::Plus1Plus1,
                        count: 1,
                    },
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: charge.clone(),
                        count: 1,
                    },
                ]),
            },
        )
        .expect("production removal choice creates its first replacement prompt");

        let queue = state
            .active_counter_removals()
            .expect("counter-removals queue owns the paused prompt")
            .clone();
        let mut legacy_queue = serde_json::to_value(queue).expect("queue serializes");
        legacy_queue["source_id"] = serde_json::to_value(source_id).expect("source ID serializes");
        legacy_queue["remaining"] =
            serde_json::to_value(vec![(charge.clone(), 1_u32)]).expect("legacy tail serializes");
        legacy_queue
            .as_object_mut()
            .expect("queue is an object")
            .remove("in_flight");

        let mut v1 = serde_json::to_value(state).expect("paused game state serializes");
        v1.as_object_mut()
            .expect("game state is an object")
            .remove("resolution_stack");
        v1["pending_counter_removals"] = legacy_queue;
        v1["resolution_state_version"] = serde_json::json!(1);

        let restored: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 counter-removal prompt restores");
        let mut state = restored.into_game_state();
        let in_flight = state
            .active_counter_removals()
            .expect("restored counter-removals queue owns the prompt")
            .in_flight
            .as_ref()
            .expect("legacy replacement prompt recovers its current removal");
        assert_eq!(in_flight.removal.object_id, source_id);
        assert_eq!(in_flight.removal.counter_type, CounterType::Plus1Plus1);
        assert_eq!(in_flight.removal.count, 1);
        assert_eq!(in_flight.counter_count_before, 1);

        for _ in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("replacement choice resumes the legacy counter-removals queue");
        }

        assert!(state.active_counter_removals().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.last_effect_count, Some(2));
        assert!(state.objects[&source_id]
            .counters(Reader::Outside)
            .is_empty());
    }

    /// CR 122.1 + CR 614.1 + CR 608.2h: a v1 queue did not retain the actual
    /// count of a replacement-settled prefix. When its second removal is
    /// paused, migration reconstructs the current removal from the proposed
    /// event and seeds the already-consumed prefix from the only v1 evidence:
    /// requested total minus the unconsumed tail and current request.
    #[test]
    fn legacy_counter_removal_replacement_pause_seeds_settled_prefix() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(917),
            PlayerId(0),
            "Legacy Counter Removal Prefix Source".to_string(),
            Zone::Battlefield,
        );
        let charge = CounterType::Generic("charge".to_string());
        {
            let source = state
                .objects
                .get_mut(&source_id)
                .expect("counter-removal source exists");
            source
                .counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 1);
            source
                .counters_mut(Reader::Outside)
                .insert(charge.clone(), 1);
        }
        install_counter_removal_optional_replacement(&mut state);
        state.waiting_for = WaitingFor::RemoveCountersChoice {
            player: PlayerId(0),
            available: vec![crate::types::game_state::CounterRemovalBudget {
                object_id: source_id,
                counters: vec![(CounterType::Plus1Plus1, 1), (charge.clone(), 1)],
            }],
            max_total: None,
            min_total: 0,
            optionality: Default::default(),
            result_producer: None,
            pending_effect: Box::new(make_counter_ability(
                Effect::RemoveCounter {
                    counter_type: None,
                    count: QuantityExpr::Fixed { value: -1 },
                    target: TargetFilter::Any,
                    scope: CounterRemovalScope::Single,
                },
                source_id,
            )),
        };
        apply_as_current(
            &mut state,
            GameAction::ChooseCountersToRemove {
                response: CounterRemovalResponse::Remove(vec![
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: CounterType::Plus1Plus1,
                        count: 1,
                    },
                    CounterCostChoice {
                        object_id: source_id,
                        counter_type: charge.clone(),
                        count: 1,
                    },
                ]),
            },
        )
        .expect("first removal creates its replacement prompt");
        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("first replacement settles and pauses the second removal");

        let queue = state
            .active_counter_removals()
            .expect("counter-removals queue owns the second prompt");
        assert!(queue.remaining.is_empty());
        assert_eq!(queue.applied_total, 1);
        assert!(queue.in_flight.is_some());

        let mut legacy_queue = serde_json::to_value(queue).expect("queue serializes");
        legacy_queue["source_id"] = serde_json::to_value(source_id).expect("source ID serializes");
        let legacy_queue_object = legacy_queue.as_object_mut().expect("queue is an object");
        legacy_queue_object.remove("applied_total");
        legacy_queue_object.remove("in_flight");

        let mut v1 = serde_json::to_value(state).expect("paused game state serializes");
        v1.as_object_mut()
            .expect("game state is an object")
            .remove("resolution_stack");
        v1["pending_counter_removals"] = legacy_queue;
        v1["resolution_state_version"] = serde_json::json!(1);

        let restored: ResolutionStateWire =
            serde_json::from_value(v1).expect("v1 second counter-removal prompt restores");
        let mut state = restored.into_game_state();
        let queue = state
            .active_counter_removals()
            .expect("restored counter-removals queue owns the second prompt");
        assert_eq!(queue.applied_total, 1);
        assert!(queue.in_flight.is_some());

        for _ in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("replacement choice resumes the legacy counter-removals queue");
        }

        assert!(state.active_counter_removals().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.last_effect_count, Some(2));
        assert!(state.objects[&source_id]
            .counters(Reader::Outside)
            .is_empty());
    }

    /// CR 122.1 + CR 616.1: the production multi-target counter-addition
    /// resolver parks its remaining recipients and completion in CounterAdditions
    /// while each recipient's placement chooses among noncommuting replacements.
    /// The current wire restores that real prompt before production replacement
    /// actions finish the queue.
    #[test]
    fn counter_additions_queue_reparks_and_roundtrips_current_wire_at_replacement_choice() {
        let mut state = GameState::new_two_player(42);
        install_noncommuting_counter_replacements(&mut state);
        let first = create_object(
            &mut state,
            CardId(913),
            PlayerId(0),
            "First Counter Recipient".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(914),
            PlayerId(0),
            "Second Counter Recipient".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(first), TargetRef::Object(second)],
            ObjectId(915),
            PlayerId(0),
        );

        resolve_add(&mut state, &ability, &mut Vec::new())
            .expect("production counter-addition resolver creates its first prompt");
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert!(matches!(
            state.resolution_stack.last(),
            Some(ResolutionFrame::CounterAdditions(_))
        ));
        assert_eq!(
            state
                .active_counter_additions()
                .expect("counter-additions queue owns its prompt")
                .remaining
                .len(),
            1
        );

        let saved = serde_json::to_value(ResolutionStateWire::from_game_state(state))
            .expect("paused CounterAdditions prompt serializes through the current wire");
        assert_eq!(
            saved["resolution_state_version"],
            RESOLUTION_STATE_WIRE_VERSION
        );
        assert!(saved.get("pending_counter_additions").is_none());
        let restored: ResolutionStateWire =
            serde_json::from_value(saved).expect("current CounterAdditions prompt restores");
        let mut state = restored.into_game_state();

        for _ in 0..8 {
            if !matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                break;
            }
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("production replacement action resumes the counter-additions queue");
            if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
                assert!(matches!(
                    state.resolution_stack.last(),
                    Some(ResolutionFrame::CounterAdditions(_))
                ));
            }
        }

        assert!(state.active_counter_additions().is_none());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        for object_id in [first, second] {
            assert!(
                state.objects[&object_id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0)
                    >= 3,
                "each recipient must resolve through both counter replacements"
            );
        }
    }

    #[test]
    fn atomic_move_counter_add_stage_prevention_cancels_whole_move() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
        install_no_counters_replacement(&mut state, dest_id);

        let mut events = Vec::new();
        assert!(move_counter_with_replacement(
            &mut state,
            PlayerId(0),
            source_id,
            dest_id,
            CounterType::Plus1Plus1,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        ));

        assert_eq!(
            state.objects[&source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1
        );
        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::CounterRemoved { .. } | GameEvent::CounterAdded { .. }
        )));
    }

    #[test]
    fn move_counter_uses_selected_source_target_before_destination_target() {
        let mut state = GameState::new_two_player(42);
        let ability_source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tidus".to_string(),
            Zone::Battlefield,
        );
        let counter_source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&counter_source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 2);

        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::Any,
                counter_type: Some(CounterType::Plus1Plus1),
                count: Some(QuantityExpr::Fixed { value: 1 }),
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![
                TargetRef::Object(counter_source_id),
                TargetRef::Object(dest_id),
            ],
            ability_source_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&counter_source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1
        );
        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            1
        );
        assert_eq!(
            state.objects[&ability_source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            0
        );
    }

    #[test]
    fn move_counter_after_target_selection_removes_from_source_and_adds_to_destination() {
        let mut state = GameState::new_two_player(42);
        let ability_source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tidus".to_string(),
            Zone::Battlefield,
        );
        let counter_source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&counter_source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 5);
        state
            .objects
            .get_mut(&dest_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);

        let mut ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::Any,
                counter_type: None,
                count: Some(QuantityExpr::Fixed { value: 1 }),
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::StackTarget,
                target: TargetFilter::Any,
            },
            vec![],
            ability_source_id,
            PlayerId(0),
        );
        crate::game::ability_utils::assign_selected_slots_in_chain(
            &state,
            &mut ability,
            &[
                Some(TargetRef::Object(counter_source_id)),
                Some(TargetRef::Object(dest_id)),
            ],
        )
        .expect("target selection should preserve both move-counters targets");

        let mut events = Vec::new();
        resolve_move(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&counter_source_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            4
        );
        assert_eq!(
            state.objects[&dest_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2
        );
    }

    #[test]
    fn stack_target_any_number_prompts_for_selected_destination_amount() {
        let mut state = GameState::new_two_player(42);
        let ability_source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Ability Source".to_string(),
            Zone::Battlefield,
        );
        let counter_source_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&counter_source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 3);
        state
            .objects
            .get_mut(&counter_source_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 2);

        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::Any,
                counter_type: None,
                count: None,
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::StackTargetAnyNumber,
                target: TargetFilter::Any,
            },
            vec![
                TargetRef::Object(counter_source_id),
                TargetRef::Object(dest_id),
            ],
            ability_source_id,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_move(&mut state, &ability, &mut events).unwrap();

        let WaitingFor::MoveCountersDistribution {
            source_id,
            available,
            destinations,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "expected MoveCountersDistribution, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*source_id, counter_source_id);
        assert_eq!(destinations, &vec![dest_id]);
        assert!(available.contains(&(CounterType::Plus1Plus1, 3)));
        assert!(available.contains(&(CounterType::Loyalty, 2)));
        assert!(events.is_empty());
    }

    #[test]
    fn distribution_allows_same_destination_for_different_counter_types() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Counter Source".to_string(),
            Zone::Battlefield,
        );
        let dest_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Destination".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::MoveCounters {
                source: TargetFilter::SelfRef,
                counter_type: None,
                count: None,
                mode: CounterTransferMode::Move,
                selection: CounterMoveSelection::ResolutionDistributionAnyNumber,
                target: TargetFilter::Any,
            },
            vec![],
            source_id,
            PlayerId(0),
        );

        validate_and_queue_counter_move_distribution(
            &mut state,
            &[
                CounterMoveChoice {
                    destination_id: dest_id,
                    counter_type: CounterType::Plus1Plus1,
                    count: 1,
                },
                CounterMoveChoice {
                    destination_id: dest_id,
                    counter_type: CounterType::Loyalty,
                    count: 1,
                },
            ],
            source_id,
            &[(CounterType::Plus1Plus1, 1), (CounterType::Loyalty, 1)],
            &[dest_id],
            &ability,
        )
        .unwrap();

        let queued = state.active_counter_moves().unwrap();
        assert_eq!(queued.remaining.len(), 2);
    }

    /// CR 306.5c: Adding a Loyalty counter through the resolver must keep
    /// `obj.loyalty` in lockstep with `counters[Loyalty]`. This is the
    /// invariant that prevents the Tezzeret-class display bug where the
    /// loyalty trigger fires but the visible loyalty doesn't update.
    #[test]
    fn add_loyalty_counter_syncs_loyalty_field() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tezzeret".to_string(),
            Zone::Battlefield,
        );
        // Seed pre-existing 4 loyalty counters (planeswalker on battlefield).
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.set_loyalty(Some(4));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 4);

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            pw_id,
            CounterType::Loyalty,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        let obj = &state.objects[&pw_id];
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(5),
            "counter map must reflect the increment"
        );
        assert_eq!(
            obj.loyalty(Reader::Outside),
            Some(5),
            "obj.loyalty must mirror counters[Loyalty] (CR 306.5c)"
        );
    }

    /// CR 306.5c: Removing a Loyalty counter through the resolver must keep
    /// `obj.loyalty` in lockstep, including the saturating clamp at zero.
    #[test]
    fn remove_loyalty_counter_syncs_loyalty_field_with_clamp() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test PW".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.set_loyalty(Some(3));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 3);

        let mut events = Vec::new();
        // Damage exceeds loyalty — must clamp to 0, not underflow.
        remove_counter_with_replacement(&mut state, pw_id, CounterType::Loyalty, 5, &mut events);

        let obj = &state.objects[&pw_id];
        // CR 306.5c + CR 704.5i: a genuinely-tracked planeswalker drained to 0
        // KEEPS its zero loyalty entry so the layer re-derive reports 0 (not the
        // printed base) and the state-based action can fire. (Phantom zeros from
        // removing a counter that was never present are still pruned — see
        // `apply_counter_removal`.)
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(0),
            "drained loyalty entry must persist at 0, not be pruned away"
        );
        assert_eq!(obj.loyalty(Reader::Outside), Some(0));
    }

    /// CR 306.5c (hybrid model): removing loyalty from an object that was NOT
    /// counter-tracked (e.g. a clone whose loyalty comes from the Copy layer)
    /// must NOT leave a persistent 0 entry. Only genuinely-tracked counters keep
    /// their 0; a phantom 0 from `or_insert` on an absent counter is pruned, so
    /// the layer re-derive falls back to the object's field value rather than
    /// killing it. Guards the `was_present` condition in `apply_counter_removal`.
    #[test]
    fn remove_untracked_loyalty_does_not_leave_phantom_zero() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Cloned PW".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        // Loyalty present as a field (Copy-layer value) but NO loyalty counter.
        obj.set_loyalty(Some(5));

        let mut events = Vec::new();
        remove_counter_with_replacement(&mut state, pw_id, CounterType::Loyalty, 1, &mut events);

        assert!(
            !state.objects[&pw_id]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Loyalty),
            "removing an untracked loyalty counter must not create a persistent 0 entry",
        );
    }

    /// CR 310.4c: Defense counters drive `obj.defense` for battles. The same
    /// resolver-sync invariant applies to battles.
    #[test]
    fn add_remove_defense_counter_syncs_defense_field() {
        let mut state = GameState::new_two_player(42);
        let battle_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test Siege".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&battle_id).unwrap();
        obj.set_defense(Some(4));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Defense, 4);

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            battle_id,
            CounterType::Defense,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(state.objects[&battle_id].defense(Reader::Outside), Some(6));
        assert_eq!(
            state.objects[&battle_id]
                .counters(Reader::Outside)
                .get(&CounterType::Defense)
                .copied(),
            Some(6)
        );

        remove_counter_with_replacement(
            &mut state,
            battle_id,
            CounterType::Defense,
            3,
            &mut events,
        );
        assert_eq!(state.objects[&battle_id].defense(Reader::Outside), Some(3));
        assert_eq!(
            state.objects[&battle_id]
                .counters(Reader::Outside)
                .get(&CounterType::Defense)
                .copied(),
            Some(3)
        );
    }

    /// CR 613.1 + CR 306.5c: After the resolver syncs `obj.loyalty`, a forced
    /// `evaluate_layers` call must leave the value unchanged — the layer
    /// reset/re-derive path is idempotent when counters and field already match.
    #[test]
    fn loyalty_field_survives_layer_re_evaluation() {
        use crate::game::layers::evaluate_layers;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test PW".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        // Base printed loyalty 4; counter map starts in sync.
        obj.base_loyalty = Some(4);
        obj.set_loyalty(Some(4));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 4);

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            pw_id,
            CounterType::Loyalty,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(5));

        // Force layer re-evaluation: should re-derive obj.loyalty from the
        // counter map and land on the same value.
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&pw_id].loyalty(Reader::Outside),
            Some(5),
            "obj.loyalty must remain 5 after layer reset+re-derive"
        );
        assert_eq!(
            state.objects[&pw_id]
                .counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(5),
            "counters[Loyalty] must remain 5 after layer evaluation"
        );
    }

    /// CR 306.5c + CR 704.5i regression: a planeswalker drained to 0 loyalty
    /// must still read `Some(0)` after a layer re-evaluation — not snap back to
    /// its printed `base_loyalty`. Removing the last loyalty counter prunes the
    /// zero-count entry (CR 122.1), so the layer re-derive must treat the absent
    /// key as 0. Pre-fix this returned `Some(4)` (base_loyalty), leaving the
    /// planeswalker unkillable: check_zero_loyalty never saw 0, so neither a
    /// `-N` ability nor lethal damage could ever destroy it.
    #[test]
    fn loyalty_drained_to_zero_stays_zero_after_layer_re_evaluation() {
        use crate::game::layers::evaluate_layers;
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test PW".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        // Printed loyalty 4; currently at 7 (entered at 4, gained 3).
        obj.base_loyalty = Some(4);
        obj.set_loyalty(Some(7));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 7);

        let mut events = Vec::new();
        // A "-7" loyalty ability (or 7+ damage) routes through the resolver.
        remove_counter_with_replacement(&mut state, pw_id, CounterType::Loyalty, 7, &mut events);
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(0));
        // CR 306.5c: the drained loyalty entry persists at 0 (it was genuinely
        // tracked) so the layer re-derive can distinguish "tracked, drained to 0"
        // from "not counter-tracked" (absent entry → fall back to base).
        assert_eq!(
            state.objects[&pw_id]
                .counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(0),
            "drained loyalty entry must persist at 0",
        );

        // Force layer re-evaluation: the present 0 entry must re-derive to 0,
        // NOT revert to base_loyalty (4).
        evaluate_layers(&mut state);
        assert_eq!(
            state.objects[&pw_id].loyalty(Reader::Outside),
            Some(0),
            "drained planeswalker must read 0 after layer re-derive, not snap back to printed 4",
        );
    }

    /// Tezzeret, Cruel Captain regression: after a planeswalker enters with
    /// printed loyalty 4 and a "put a loyalty counter on this" trigger fires
    /// twice (e.g., because two artifacts entered), `obj.loyalty` must show
    /// 4 → 5 → 6 in lockstep with the counter map. Pre-fix, the field stayed
    /// stale at 4 (or jumped to 1 after the next layer re-evaluation).
    #[test]
    fn tezzeret_class_loyalty_trigger_synced_each_increment() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tezzeret, Cruel Captain".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.base_loyalty = Some(4);
        obj.set_loyalty(Some(4));
        obj.counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 4);

        let mut events = Vec::new();
        // Trigger 1 fires.
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            pw_id,
            CounterType::Loyalty,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(5));
        assert_eq!(
            state.objects[&pw_id]
                .counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(5)
        );

        // Trigger 2 fires.
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            pw_id,
            CounterType::Loyalty,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(
            state.objects[&pw_id].loyalty(Reader::Outside),
            Some(6),
            "second trigger must take loyalty 5 → 6, not regress to 1"
        );
        assert_eq!(
            state.objects[&pw_id]
                .counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(6)
        );
    }

    /// CR 614.1a + CR 614.1c: A Doubling-Season-class AddCounter replacement
    /// must apply when a planeswalker enters with intrinsic loyalty counters,
    /// because the intrinsic CR 306.5b replacement is now routed through
    /// `add_counter_with_replacement` (which dispatches each counter through
    /// the AddCounter replacement pipeline).
    ///
    /// Uses a hand-crafted replacement that doubles AddCounter quantities to
    /// avoid depending on Doubling Season specifically being implemented.
    #[test]
    fn intrinsic_etb_loyalty_counters_apply_doubling_replacement() {
        use crate::game::engine_replacement::apply_etb_counters;
        use crate::types::ability::{QuantityModification, ReplacementDefinition, TargetFilter};
        use crate::types::card_type::CoreType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);

        // Doubling-Season fixture: a permanent on the battlefield carrying an
        // AddCounter replacement that doubles the count.
        let doubler_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Counter Doubler".to_string(),
            Zone::Battlefield,
        );
        let mut doubler_repl = ReplacementDefinition::new(ReplacementEvent::AddCounter);
        doubler_repl.valid_card = Some(TargetFilter::Any);
        doubler_repl.quantity_modification = Some(QuantityModification::DOUBLE);
        state
            .objects
            .get_mut(&doubler_id)
            .unwrap()
            .replacement_definitions
            .push(doubler_repl);

        // Planeswalker entering the battlefield with printed loyalty 3.
        // We simulate the post-ZoneChange entry path: the object is on the
        // battlefield with empty counter map and obj.loyalty seeded from the
        // printed value, then `apply_etb_counters` dispatches the intrinsic
        // CR 306.5b counter through the AddCounter replacement pipeline.
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test PW".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&pw_id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        obj.set_loyalty(Some(3));
        obj.base_loyalty = Some(3);

        let intrinsic = vec![(CounterType::Loyalty, 3u32)];
        let mut events = Vec::new();
        apply_etb_counters(&mut state, pw_id, &intrinsic, &mut events);

        let obj = &state.objects[&pw_id];
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied(),
            Some(6),
            "Doubling-class replacement must double the intrinsic 3 → 6"
        );
        assert_eq!(
            obj.loyalty(Reader::Outside),
            Some(6),
            "obj.loyalty must mirror the doubled counter count"
        );
    }

    /// CR 614.1a: No-regression guard for the actor/recipient subject axis. A
    /// Doubling-Season-class doubler (`valid_card: SelfRef`, no `valid_player`,
    /// default `Recipient` subject) must fire regardless of *who* puts the
    /// counters — the recipient axis is orthogonal to the actor. Hostile
    /// fixture: an opponent (P1) is the actor placing counters on a permanent
    /// carrying the doubler, and the counters still double. This must stay green
    /// both before and after the Vorinclex actor-scope change.
    #[test]
    fn selfref_doubler_fires_regardless_of_counter_actor() {
        use crate::types::ability::{
            CounterReplacementSubject, QuantityModification, ReplacementDefinition, TargetFilter,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Self Doubler".to_string(),
            Zone::Battlefield,
        );
        let mut repl = ReplacementDefinition::new(ReplacementEvent::AddCounter);
        repl.valid_card = Some(TargetFilter::SelfRef);
        repl.quantity_modification = Some(QuantityModification::DOUBLE);
        assert_eq!(
            repl.counter_replacement_subject,
            CounterReplacementSubject::Recipient,
            "a hand-built AddCounter replacement must default to Recipient subject"
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .replacement_definitions
            .push(repl);

        let mut events = Vec::new();
        // Hostile: the OPPONENT (P1) is the actor putting the counters on P0's
        // permanent. A recipient-scoped doubler must still apply.
        add_counter_with_replacement(
            &mut state,
            PlayerId(1),
            obj_id,
            CounterType::Plus1Plus1,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(4),
            "recipient-scoped SelfRef doubler must double regardless of the actor"
        );
    }

    /// CR 614.1a: THE discriminating test for the actor-vs-recipient subject
    /// axis (Step 3 runtime scoping). Vorinclex's "If you would put …, put twice
    /// that many" doubles the counters *you* put — even on a permanent an
    /// opponent controls (official Vorinclex, Monstrous Raider ruling). This is
    /// the only configuration where the axis is observable: the actor (P0)
    /// differs from the recipient's controller (P1).
    ///
    /// Revert-failing assertion: with `subject = Actor`, the doubler compares the
    /// actor (P0) to Vorinclex's controller (P0) → `You` matches → doubles → 4.
    /// Reverting to `Recipient` would compare the recipient's controller (P1) to
    /// P0 → `You` fails → no doubling → 2.
    #[test]
    fn actor_scoped_doubler_applies_when_actor_differs_from_recipient() {
        use crate::types::ability::{
            CounterReplacementSubject, QuantityModification, ReplacementDefinition,
            ReplacementPlayerScope, TargetFilter,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        // P0 controls Vorinclex: doubles the counters P0 puts, anywhere.
        let vorinclex = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vorinclex".to_string(),
            Zone::Battlefield,
        );
        let mut doubling = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .valid_card(TargetFilter::Any)
            .quantity_modification(QuantityModification::DOUBLE)
            .counter_subject(CounterReplacementSubject::Actor);
        doubling.valid_player = Some(ReplacementPlayerScope::You);
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .replacement_definitions
            .push(doubling);

        // P1's creature receives the counters; P0 is the actor placing them.
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opponent Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0), // actor = P0 (Vorinclex's controller)
            opp_creature,
            CounterType::Plus1Plus1,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(
            state.objects[&opp_creature]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(4),
            "actor-scoped You doubler must double counters P0 puts, even on P1's creature \
             (reverting subject to Recipient scopes by P1 and yields 2)"
        );
    }

    /// CR 614.1a: Negative sibling — an opponent (P1) putting counters on their
    /// own creature is NOT doubled by P0's `You`-scoped Vorinclex, because the
    /// actor (P1) is not "you" relative to Vorinclex's controller (P0).
    #[test]
    fn actor_scoped_you_doubler_ignores_opponent_actor() {
        use crate::types::ability::{
            CounterReplacementSubject, QuantityModification, ReplacementDefinition,
            ReplacementPlayerScope, TargetFilter,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let vorinclex = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Vorinclex".to_string(),
            Zone::Battlefield,
        );
        let mut doubling = ReplacementDefinition::new(ReplacementEvent::AddCounter)
            .valid_card(TargetFilter::Any)
            .quantity_modification(QuantityModification::DOUBLE)
            .counter_subject(CounterReplacementSubject::Actor);
        doubling.valid_player = Some(ReplacementPlayerScope::You);
        state
            .objects
            .get_mut(&vorinclex)
            .unwrap()
            .replacement_definitions
            .push(doubling);

        let p1_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "P1 Bear".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(1), // actor = P1 (an opponent of Vorinclex's controller)
            p1_creature,
            CounterType::Plus1Plus1,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(
            state.objects[&p1_creature]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "a You-scoped doubler must not double the opponent's own counter placement"
        );
    }

    /// CR 614.6 + CR 614.7 + CR 122.1: Melira's Keepers class — a permanent
    /// carrying a self-targeted `AddCounter` replacement with
    /// `QuantityModification::Prevent` must fully suppress incoming
    /// counter-placement events. The replaced event "never happens"
    /// (CR 614.6); no counters land, no `CounterAdded` event fires.
    ///
    /// Helper for the suite of Melira's Keepers tests: installs the
    /// counter-prohibition replacement on `target_id`. Returns nothing — the
    /// caller exercises `add_counter_with_replacement` directly to drive the
    /// pipeline.
    fn install_no_counters_replacement(state: &mut GameState, target_id: ObjectId) {
        use crate::types::ability::{QuantityModification, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;
        let mut repl = ReplacementDefinition::new(ReplacementEvent::AddCounter);
        repl.valid_card = Some(TargetFilter::SelfRef);
        repl.quantity_modification = Some(QuantityModification::Prevent);
        repl.description = Some("~ can't have counters put on it.".to_string());
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .replacement_definitions
            .push(repl);
    }

    #[test]
    fn meliras_keepers_prevents_plus1_plus1_counter_placement() {
        // CR 122.1a + CR 614.6: A +1/+1 counter is a counter (CR 122.1) — the
        // replacement must apply to ANY counter type, including +1/+1.
        let mut state = GameState::new_two_player(42);
        let keepers_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Melira's Keepers".to_string(),
            Zone::Battlefield,
        );
        install_no_counters_replacement(&mut state, keepers_id);

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            keepers_id,
            CounterType::Plus1Plus1,
            3,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert!(
            state.objects[&keepers_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
                == 0,
            "no +1/+1 counters may land on Melira's Keepers"
        );
    }

    #[test]
    fn meliras_keepers_prevents_minus1_minus1_counter_placement() {
        // CR 122.1a + CR 614.6: -1/-1 counters are also counters; the
        // replacement is counter-type-agnostic, so it suppresses these too.
        let mut state = GameState::new_two_player(42);
        let keepers_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Melira's Keepers".to_string(),
            Zone::Battlefield,
        );
        install_no_counters_replacement(&mut state, keepers_id);

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            keepers_id,
            CounterType::Minus1Minus1,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert!(
            state.objects[&keepers_id]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0)
                == 0,
            "no -1/-1 counters may land on Melira's Keepers"
        );
    }

    #[test]
    fn meliras_keepers_prevents_arbitrary_counter_types() {
        // CR 122.1 + CR 614.6: counter-agnostic — every CounterType variant
        // routes through the same `AddCounter` proposed event, so the
        // replacement suppresses charge / poison / generic counters identically.
        let mut state = GameState::new_two_player(42);
        let keepers_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Melira's Keepers".to_string(),
            Zone::Battlefield,
        );
        install_no_counters_replacement(&mut state, keepers_id);

        let mut events = Vec::new();
        // Charge counter — generic named counter, not P/T-affecting.
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            keepers_id,
            CounterType::Generic("charge".to_string()),
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert!(
            state.objects[&keepers_id]
                .counters(Reader::Outside)
                .is_empty(),
            "no counters of any type may land on Melira's Keepers"
        );
    }

    #[test]
    fn meliras_keepers_does_not_affect_other_creatures() {
        // CR 614.1a + TargetFilter::SelfRef: the replacement is scoped to the
        // source object only. Other creatures the same controller controls
        // receive counters normally.
        let mut state = GameState::new_two_player(42);
        let keepers_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Melira's Keepers".to_string(),
            Zone::Battlefield,
        );
        install_no_counters_replacement(&mut state, keepers_id);

        let bystander_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            bystander_id,
            CounterType::Plus1Plus1,
            2,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(
            state.objects[&bystander_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "the bystander must receive +1/+1 counters normally; the replacement is self-scoped"
        );
        assert!(
            state.objects[&keepers_id]
                .counters(Reader::Outside)
                .is_empty(),
            "Melira's Keepers must not have any counters from a placement targeting another object"
        );
    }

    #[test]
    fn meliras_keepers_replacement_filtered_when_source_off_battlefield() {
        // CR 113.6 + CR 614.1: A replacement provided by a permanent functions
        // only while that permanent is on the battlefield (or in another
        // zone-of-function that opted in via `active_zones`). When the source
        // moves to a non-battlefield zone, `find_applicable_replacements`
        // filters it out via its `zones_to_scan` gate (currently Battlefield
        // and Command) — counter placement on that very object (now in the
        // graveyard, unreachable as a counter target in practice) is no
        // longer suppressed by the SelfRef-scoped replacement.
        //
        // We exercise this by setting the source's zone to Graveyard and then
        // proposing an AddCounter event directly against the now-off-battlefield
        // object id. The applier path must skip the replacement (zone gate)
        // and the count must land.
        //
        // CR 122.2 normally erases counters on zone change, but for the
        // purpose of verifying the replacement gate we route the event
        // through the same `add_counter_with_replacement` entrypoint.
        let mut state = GameState::new_two_player(42);
        let keepers_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Melira's Keepers".to_string(),
            Zone::Battlefield,
        );
        install_no_counters_replacement(&mut state, keepers_id);

        // Sanity: while on the battlefield, counters are prevented.
        {
            let mut events = Vec::new();
            add_counter_with_replacement(
                &mut state,
                PlayerId(0),
                keepers_id,
                CounterType::Plus1Plus1,
                1,
                CounterCause::ResolvingEffect,
                &mut events,
            );
            assert!(
                state.objects[&keepers_id]
                    .counters(Reader::Outside)
                    .is_empty(),
                "battlefield-resident Keepers must suppress counters (sanity check)"
            );
        }

        // Move the source out of the battlefield — the zone gate in
        // `find_applicable_replacements` (`zones_to_scan` = Battlefield +
        // Command) must now filter the replacement out.
        state.objects.get_mut(&keepers_id).unwrap().zone = Zone::Graveyard;

        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            keepers_id,
            CounterType::Plus1Plus1,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert_eq!(
            state.objects[&keepers_id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "off-battlefield source's SelfRef replacement must not fire"
        );
    }

    // ─── CountersCantBeRemoved gate tests ───────────────────────────────────

    /// Install a CountersCantBeRemoved(Stun) static on `source_id` that
    /// protects permanents controlled by the source's opponents.
    fn install_counters_cant_be_removed_static(state: &mut GameState, source_id: ObjectId) {
        use crate::types::ability::{ControllerRef, StaticDefinition, TargetFilter, TypedFilter};
        use crate::types::statics::StaticMode;
        let def = StaticDefinition::new(StaticMode::CountersCantBeRemoved {
            counter_type: CounterType::Stun,
        })
        .affected(TargetFilter::Typed(
            TypedFilter::permanent().controller(ControllerRef::Opponent),
        ));
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.static_definitions.push(def);
    }

    /// CR 101.2: `remove_counter_with_replacement` is the single authority for
    /// counter removal. When `CountersCantBeRemoved` prohibits removal, the
    /// counter must remain and no event must fire.
    #[test]
    fn remove_counter_with_replacement_blocked_by_counters_cant_be_removed() {
        let mut state = GameState::new_two_player(42);

        // Player 0 controls the prohibition source (enchantment).
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fear of Sleep Paralysis".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Enchantment);
        install_counters_cant_be_removed_static(&mut state, source);

        // Player 1 controls a creature with a stun counter.
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 2);

        assert!(counter_removal_budgets(&state, [target], &CounterMatch::Any).is_empty());

        let mut events = Vec::new();
        remove_counter_with_replacement(&mut state, target, CounterType::Stun, 1, &mut events);

        // Counter must remain unchanged.
        assert_eq!(
            state.objects[&target]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(2),
            "stun counter must not be removed when blocked by CountersCantBeRemoved"
        );
        // No removal event.
        assert!(
            !events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, counter_type, .. }
                    if *object_id == target && *counter_type == CounterType::Stun
            )),
            "no CounterRemoved event when removal is blocked"
        );
    }

    /// Inverse: without the prohibition, `remove_counter_with_replacement`
    /// removes the counter normally.
    #[test]
    fn remove_counter_with_replacement_succeeds_without_prohibition() {
        let mut state = GameState::new_two_player(42);

        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        let mut events = Vec::new();
        remove_counter_with_replacement(&mut state, target, CounterType::Stun, 1, &mut events);

        // Counter must be removed.
        assert!(
            !state.objects[&target]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "stun counter must be removed when no prohibition exists"
        );
        // Removal event must fire.
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { object_id, counter_type, .. }
                    if *object_id == target && *counter_type == CounterType::Stun
            )),
            "CounterRemoved event must fire for baseline removal"
        );
    }

    /// CR 101.2: Moving counters away is removal from the source. When
    /// `CountersCantBeRemoved` protects the source, the move must be blocked.
    #[test]
    fn move_counter_blocked_by_counters_cant_be_removed() {
        let mut state = GameState::new_two_player(42);

        // Player 0 controls the prohibition source.
        let prohib = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Fear of Sleep Paralysis".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prohib)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Enchantment);
        install_counters_cant_be_removed_static(&mut state, prohib);

        // Player 1 controls a creature with a stun counter (protected).
        let source_perm = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_perm)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&source_perm)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        // Destination for the move.
        let dest = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&dest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut events = Vec::new();
        let result = move_counter_with_replacement(
            &mut state,
            PlayerId(1),
            source_perm,
            dest,
            CounterType::Stun,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        // Move returns true ("complete, nothing happened") but counter stays.
        assert!(result, "move must return true when blocked");
        assert_eq!(
            state.objects[&source_perm]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(1),
            "stun counter must remain on source when move is blocked"
        );
        assert!(
            !state.objects[&dest]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "destination must not receive the counter when move is blocked"
        );
    }

    /// Inverse: without the prohibition, counter moves succeed normally.
    #[test]
    fn move_counter_succeeds_without_prohibition() {
        let mut state = GameState::new_two_player(42);

        let source_perm = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Stunned Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_perm)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&source_perm)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Stun, 1);

        let dest = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Destination".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&dest)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let mut events = Vec::new();
        let result = move_counter_with_replacement(
            &mut state,
            PlayerId(1),
            source_perm,
            dest,
            CounterType::Stun,
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );

        assert!(result, "move must succeed without prohibition");
        assert!(
            !state.objects[&source_perm]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Stun),
            "stun counter must be removed from source after move"
        );
        assert_eq!(
            state.objects[&dest]
                .counters(Reader::Outside)
                .get(&CounterType::Stun)
                .copied(),
            Some(1),
            "destination must receive the counter after move"
        );
    }

    /// COHERENCE INVARIANT for EVERY route that defers a token-entry emit past a pause: **none
    /// reports a creation the others do not.** The tuple is `(TokenCreated events,
    /// created_tokens_this_turn rows, last_created_token_ids entries)` — all THREE ledgers a token
    /// creation writes, not the two that share a guard.
    ///
    /// The third entry is why this assertion is a 3-tuple. Gating the emit on the authority's
    /// `record.is_some()` verdict made the event agree with `created_tokens_this_turn` and
    /// `players_who_created_token_this_turn`, but `last_created_token_ids` — the
    /// `TargetFilter::LastCreated` anaphora slot — was written unguarded on every one of these
    /// routes, so the gone path read `(0, 0, 1)`: the change FLIPPED which ledger the event
    /// disagreed with instead of removing the disagreement, and a 2-tuple is exactly the projection
    /// under which that is invisible. `token::record_last_created_token` now carries the same
    /// existence predicate; MEASURED at the pre-fix tip, this test fails on its first arm with
    /// `left: (0, 0, 1)` against `right: (0, 0, 0)`.
    ///
    /// `restrictions::record_token_created` is existence-guarded, so if the emit is not gated on
    /// the same predicate a vanished token puts a live trigger event
    /// (`trigger_matchers::match_token_created`, keyed in `trigger_index`) on the wire that no
    /// ledger row backs — and that matcher then skips its CR 111.2 controller filter entirely, so
    /// it fires for a controller it should have rejected (measurement in
    /// `token::push_committed_token_entry_events`'s doc). This restores the pre-change behaviour
    /// of the deleted `counters::push_token_entry_events`, whose `let Some(obj) = … else { return;
    /// }` head emitted nothing on the gone path.
    ///
    /// COVERAGE IS THE WHOLE CLASS, not an enumeration of files. The single predicate lives inside
    /// `token::push_committed_token_entry_events`, the ONLY production emit of
    /// `GameEvent::TokenCreated`, so every one of its EIGHT callers inherits it. The five arms
    /// below are the five callers whose emit is separated from the object's creation by a pause —
    /// i.e. every caller on which the object can genuinely be gone. The remaining three emit
    /// inside the same call that created the object —
    /// `token::apply_create_token_after_replacement_with_created_ids`,
    /// `gift_delivery::create_gift_token`, and
    /// `token_copy::apply_copy_token_after_replacement_with_created_ids` — and the latter two
    /// additionally `.expect(…)` the record so a vanished object panics rather than disagreeing
    /// silently.
    ///
    /// NO CR settles whether a token that never successfully entered should fire a creation
    /// trigger, because the situation is unreachable in rules terms: CR 704.3 checks state-based
    /// actions only "whenever a player would get priority", so nothing can remove the token between
    /// its creation and the CR 603.6a enters-the-battlefield check. The gone arm is a defensive
    /// engine artifact of deferring the emit past a replacement pause, and the engineering
    /// requirement on it is internal agreement, not a rules verdict.
    ///
    /// TWO-SIDED, each mutant failing the SAME gone-path assertion on EVERY arm:
    /// * MUTANT-DROP — delete the `if record.is_some()` in `push_committed_token_entry_events` ⇒
    ///   `token_created` reads 1 while both turn ledgers read 0.
    /// * MUTANT-TRIVIALIZE — keep the branch's shape, make it `if true` ⇒ same flip, same
    ///   assertion.
    /// * MUTANT-DROP-3 — delete the `contains_key` in `token::record_last_created_token` ⇒ the
    ///   gone path reads `(0, 0, 1)`, which is the pre-fix behaviour and the third entry's own
    ///   revert probe.
    ///
    /// All three leave the `(1, 1, 1)` positive control passing, so no mutant is caught merely by a
    /// fixture that never ran the arm.
    #[test]
    fn a_vanished_counter_paused_token_reports_neither_creation_event_nor_ledger_row() {
        /// The five routes whose token-entry emit is deferred past a pause. All are driven through
        /// their production entry point: every arm is a `PendingCounterPostAction` variant
        /// dispatched by `apply_pending_counter_post_action`, and the last one parks its entry
        /// through that same dispatcher and is then realized by
        /// `token::flush_pending_token_battlefield_entry`, exactly as
        /// `token::realize_settled_token_battlefield_entry` does from `apply_action`.
        enum Route {
            FinalizeTokenEntry,
            FinalizeCopyTokenEntry,
            ApplyCopyTokenModificationsAndFinalize,
            LiminalEntryEmit,
            LiminalEntryFlush,
        }

        fn run(route: &Route, present: bool) -> (usize, usize, usize) {
            let mut state = GameState::new_two_player(42);
            let source_id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Token Source".to_string(),
                Zone::Battlefield,
            );
            let object_id = create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                "Saproling".to_string(),
                Zone::Battlefield,
            );
            let liminal_entry =
                |entry_events| PendingCounterPostAction::FinalizeCommittedLiminalTokenEntry {
                    required_attack: None,
                    blocking_attacker: None,
                    blocking_choice: Default::default(),
                    object_id,
                    name: "Saproling".to_string(),
                    source_id,
                    controller: PlayerId(0),
                    enters_attacking: false,
                    attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                    attach_to: None,
                    sacrifice_at: None,
                    created_ids: Vec::new(),
                    ability_injection:
                        crate::types::game_state::LiminalTokenAbilityInjection::ResolvedToken,
                    entry_events,
                };
            let action = match route {
                Route::FinalizeCopyTokenEntry => PendingCounterPostAction::FinalizeCopyTokenEntry {
                    required_attack: None,
                    blocking_attacker: None,
                    blocking_choice: Default::default(),
                    object_id,
                    name: "Saproling".to_string(),
                    enters_attacking: false,
                    attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                    source_id,
                    controller: PlayerId(0),
                },
                Route::FinalizeTokenEntry => PendingCounterPostAction::FinalizeTokenEntry {
                    required_attack: None,
                    object_id,
                    name: "Saproling".to_string(),
                    attach_to: None,
                    sacrifice_at: None,
                    source_id,
                    controller: PlayerId(0),
                },
                // Empty `remaining_modifications`: `apply_token_modifications` returns `true` on an
                // empty slice, so the resume reaches its emit tail — the statement under test —
                // without needing an `, except` body.
                Route::ApplyCopyTokenModificationsAndFinalize => {
                    PendingCounterPostAction::ApplyCopyTokenModificationsAndFinalize {
                        required_attack: None,
                        blocking_attacker: None,
                        blocking_choice: Default::default(),
                        object_id,
                        name: "Saproling".to_string(),
                        enters_attacking: false,
                        attack_destination:
                            crate::types::ability::EntryAttackDestination::AnyDefender,
                        source_id,
                        controller: PlayerId(0),
                        choose_defender: false,
                        remaining_modifications: Vec::new(),
                        donor: None,
                    }
                }
                Route::LiminalEntryEmit => {
                    liminal_entry(crate::types::game_state::TokenEntryEventEmission::Emit)
                }
                Route::LiminalEntryFlush => {
                    liminal_entry(crate::types::game_state::TokenEntryEventEmission::Suppress)
                }
            };
            if !present {
                // CR 704.5f is the live way to get here (a 0-toughness copy buried while its
                // counter-ordering prompt was open); removing the object models the same end state
                // without staging a whole SBA pass. Removed BEFORE the resume, which is where the
                // window actually is: the object is committed to the battlefield before the
                // counter replacement pauses, so it can only vanish while the prompt is open.
                state.objects.remove(&object_id);
                state.battlefield.retain(|id| *id != object_id);
            }
            let mut events = Vec::new();
            apply_pending_counter_post_action(&mut state, action, &mut events);
            if matches!(route, Route::LiminalEntryFlush) {
                assert!(
                    state
                        .pending_token_battlefield_entry
                        .as_ref()
                        .is_some_and(|pending| pending.object_id == object_id),
                    "REACH-GUARD: the Suppress arm must have parked the entry, or the flush below \
                     is a no-op and its counts prove nothing"
                );
                assert!(
                    crate::game::effects::token::flush_pending_token_battlefield_entry(
                        &mut state,
                        object_id,
                        &mut events,
                    ),
                    "REACH-GUARD: the flush must consume the parked entry"
                );
            }
            (
                events
                    .iter()
                    .filter(|event| matches!(event, GameEvent::TokenCreated { .. }))
                    .count(),
                state.created_tokens_this_turn.len(),
                state.last_created_token_ids.len(),
            )
        }

        for (route, arm) in [
            (Route::FinalizeTokenEntry, "counters::FinalizeTokenEntry"),
            (
                Route::FinalizeCopyTokenEntry,
                "counters::FinalizeCopyTokenEntry",
            ),
            (
                Route::ApplyCopyTokenModificationsAndFinalize,
                "counters::ApplyCopyTokenModificationsAndFinalize -> \
                 token_copy::apply_remaining_token_modifications_after_counter_pause",
            ),
            (
                Route::LiminalEntryEmit,
                "counters::FinalizeCommittedLiminalTokenEntry (entry_events: Emit)",
            ),
            (
                Route::LiminalEntryFlush,
                "counters::FinalizeCommittedLiminalTokenEntry (entry_events: Suppress) -> \
                 token::flush_pending_token_battlefield_entry",
            ),
        ] {
            // POSITIVE CONTROL — the instrument can report non-zero, so the zeros below are a
            // measurement and not a fixture that never ran the arm.
            assert_eq!(
                run(&route, true),
                (1, 1, 1),
                "{arm}: with the token still on the battlefield the route emits exactly one \
                 TokenCreated AND writes exactly one created_tokens_this_turn row AND publishes \
                 exactly one last_created_token_ids entry"
            );

            // THE INVARIANT: event and ALL THREE ledgers agree on the gone path too.
            assert_eq!(
                run(&route, false),
                (0, 0, 0),
                "{arm}: a vanished token must emit NO TokenCreated and appear in NO token-creation \
                 ledger, because the object it names does not exist. Dropping the \
                 `if record.is_some()` in `push_committed_token_entry_events` yields (1, 0, 0) — a \
                 live creation trigger event backed by an empty ledger. Dropping \
                 `token::record_last_created_token`'s existence guard yields (0, 0, 1) — a dead \
                 object id published into the `TargetFilter::LastCreated` anaphora slot"
            );
        }
    }

    /// The SIXTH `last_created_token_ids` writer, and the one the five arms above do not reach:
    /// `PendingCounterPostAction::EmitCommittedCopyTokenEntry`.
    ///
    /// Its shape differs, which is why it gets its own assertion rather than a sixth arm. The
    /// CR 400.7 row and the `created_tokens_this_turn` write happen UPSTREAM of the counter pause
    /// on this route, so the 3-tuple invariant above does not describe it — on the gone path this
    /// variant legitimately leaves an earlier turn-ledger row alone and its `flush` is a no-op.
    /// What DOES apply is the third ledger on its own: a `TargetFilter::LastCreated` reference must
    /// never name an object that is no longer in `state.objects`.
    ///
    /// Two-sided on the guard it covers: deleting `contains_key` in
    /// `token::record_last_created_token` flips the gone row from 0 to 1 while leaving the positive
    /// control at 1, so the assertion discriminates rather than merely running.
    #[test]
    fn a_vanished_copy_token_is_not_published_to_the_last_created_anaphora_slot() {
        fn run(present: bool) -> (bool, usize) {
            let mut state = GameState::new_two_player(42);
            let object_id = create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                "Copy Token".to_string(),
                Zone::Battlefield,
            );
            assert!(
                state.last_created_token_ids.is_empty(),
                "REACH-GUARD: the slot must start empty, or the count below is not attributable to \
                 this dispatch"
            );
            if !present {
                state.objects.remove(&object_id);
                state.battlefield.retain(|id| *id != object_id);
            }
            let mut events = Vec::new();
            let handled = apply_pending_counter_post_action(
                &mut state,
                PendingCounterPostAction::EmitCommittedCopyTokenEntry { object_id },
                &mut events,
            );
            (
                handled,
                state
                    .last_created_token_ids
                    .iter()
                    .filter(|id| **id == object_id)
                    .count(),
            )
        }

        // POSITIVE CONTROL — this dispatch does publish the slot, so the zero below is a
        // measurement and not a variant that was never matched.
        assert_eq!(
            run(true),
            (true, 1),
            "EmitCommittedCopyTokenEntry with the token present must publish it exactly once to \
             `last_created_token_ids`"
        );
        assert_eq!(
            run(false),
            (true, 0),
            "EmitCommittedCopyTokenEntry with the token gone must publish NOTHING: \
             `TargetFilter::LastCreated` resolves through `state.objects`, so a dead id here is a \
             \"the token you created\" reference to an object that never finished entering"
        );
    }

    /// CR 608.2c + CR 111.1: `EmitCommittedCopyTokenEntry` re-syncs the batch ledger onto an
    /// ACTIVE CopyToken owner by merging, so the earlier batches' tokens the owner already lists
    /// ("those tokens") stay ahead of this batch's. An assignment there would drop them, since
    /// the ledger is reset per batch. The earlier id lives only in the owner's buffer.
    #[test]
    fn emit_committed_copy_token_entry_merges_the_ledger_into_the_active_copy_token_owner() {
        use crate::types::game_state::{OfferedBatchCustody, PendingCopyTokenResolution};
        use std::collections::VecDeque;

        let mut state = GameState::new_two_player(42);
        let earlier = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Earlier Copy".to_string(),
            Zone::Battlefield,
        );
        let object_id = create_object(
            &mut state,
            CardId(0),
            PlayerId(0),
            "Copy Token".to_string(),
            Zone::Battlefield,
        );
        state.push_copy_token(PendingCopyTokenResolution {
            created_ids: vec![earlier],
            remaining: VecDeque::new(),
            effect_kind: EffectKind::CopyTokenOf,
            source_id: earlier,
            referent_set: None,
            offered_batch: OfferedBatchCustody::Settled,
        });
        assert!(
            state.last_created_token_ids.is_empty(),
            "REACH-GUARD: the ledger holds only this batch, and starts empty"
        );
        let mut events = Vec::new();
        assert!(apply_pending_counter_post_action(
            &mut state,
            PendingCounterPostAction::EmitCommittedCopyTokenEntry { object_id },
            &mut events,
        ));
        assert_eq!(state.last_created_token_ids, vec![object_id]);
        assert_eq!(
            state
                .active_copy_token()
                .expect("REACH-GUARD: the owner stays parked")
                .created_ids,
            vec![earlier, object_id],
            "the owner keeps the earlier batch's token, then lists this batch's once"
        );
    }

    /// The COPY-BATCH BUFFER half of the same invariant, and the one every test above is
    /// structurally blind to.
    ///
    /// WHY A SEPARATE TEST RATHER THAN A SIXTH ARM. Every fixture above builds
    /// `GameState::new_two_player(42)`, whose resolution stack has no `ResolutionFrame::CopyToken`,
    /// so `state.active_copy_token_mut()` returns `None` and the copy-batch branch these two routes
    /// carry is NEVER ENTERED. Those tests fail when the ledger-3 guard is reverted, which proves
    /// they are sensitive to the lines that changed — it does not prove they reach the branch where
    /// the guard can be defeated. Sensitivity is not coverage, and the gap it left was real: the
    /// guard shipped with an UNGUARDED `pending.created_ids.push(id)` one line below it at both
    /// sites, republishing the id the guard had just withheld.
    ///
    /// WHAT MAKES THE BUFFER LOAD-BEARING: `token_copy::drain_copy_token_resolution` ends with
    /// `state.last_created_token_ids = pending.created_ids;` — an ASSIGNMENT. So a dead id in the
    /// buffer does not merely duplicate ledger 3, it OVERWRITES the guarded ledger with the
    /// unguarded list. This test therefore measures the state after that drain, which is the
    /// user-visible end state a `TargetFilter::LastCreated` reference actually reads.
    ///
    /// REACHABILITY IS DEMONSTRATED, NOT ASSERTED. The frame is seeded with a SURVIVOR id that
    /// exists only in the buffer, never in ledger 3 before the drain. `survivor_rows == 1` after
    /// the drain is reachable only if the `Some(pending)` branch's container was published, so
    /// deleting the `if let Some(pending)` body inside
    /// `token::record_last_created_copy_batch_token` fails the PRESENT row (the token's own id
    /// never reaches the buffer, so it is gone after the wholesale assign) while the survivor
    /// column still proves the drain itself ran.
    ///
    /// TWO-SIDED, each mutant failing the SAME named assertion — the `gone` row's `dead_rows == 0`:
    /// * MUTANT-DROP — delete the `if !record_last_created_token(…) { return; }` early return in
    ///   `token::record_last_created_copy_batch_token`, i.e. the exact shape that shipped.
    /// * MUTANT-TRIVIALIZE — keep every branch, replace `state.objects.contains_key(&object_id)`
    ///   in `token::record_last_created_token` with `true`.
    ///
    /// Both leave the PRESENT row passing, so neither is caught by a fixture that never ran.
    #[test]
    fn a_vanished_token_never_reaches_the_anaphora_slot_through_the_copy_batch_buffer() {
        use crate::types::game_state::{OfferedBatchCustody, PendingCopyTokenResolution};
        use std::collections::VecDeque;

        /// The two routes that publish a single just-created id while a copy batch is in flight.
        enum Route {
            /// `counters.rs`'s own arm.
            FinalizeCopyTokenEntry,
            /// Dispatched by `counters.rs` into
            /// `token_copy::apply_remaining_token_modifications_after_counter_pause`.
            ApplyCopyTokenModificationsAndFinalize,
        }

        /// `(dead id rows in the buffer, dead id rows in ledger 3 after the drain, survivor rows in
        /// ledger 3 after the drain)`.
        fn run(route: &Route, present: bool) -> (usize, usize, usize) {
            let mut state = GameState::new_two_player(42);
            let source_id = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Token Source".to_string(),
                Zone::Battlefield,
            );
            // An earlier batch's token. It lives ONLY in the buffer, so its presence in ledger 3
            // after the drain is proof the buffer was published there.
            let survivor = create_object(
                &mut state,
                CardId(2),
                PlayerId(0),
                "Earlier Copy".to_string(),
                Zone::Battlefield,
            );
            let object_id = create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                "Copy Token".to_string(),
                Zone::Battlefield,
            );
            state.push_copy_token(PendingCopyTokenResolution {
                created_ids: vec![survivor],
                remaining: VecDeque::new(),
                effect_kind: EffectKind::CopyTokenOf,
                source_id,
                referent_set: None,
                offered_batch: OfferedBatchCustody::Settled,
            });
            assert!(
                state.active_copy_token().is_some(),
                "REACH-GUARD: without an active CopyToken frame the branch under test is dead code \
                 and every count below would be vacuous"
            );
            assert!(
                state.last_created_token_ids.is_empty(),
                "REACH-GUARD: ledger 3 must start empty, or the rows below are not attributable to \
                 this dispatch"
            );
            let action = match route {
                Route::FinalizeCopyTokenEntry => PendingCounterPostAction::FinalizeCopyTokenEntry {
                    required_attack: None,
                    blocking_attacker: None,
                    blocking_choice: Default::default(),
                    object_id,
                    name: "Copy Token".to_string(),
                    enters_attacking: false,
                    attack_destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                    source_id,
                    controller: PlayerId(0),
                },
                Route::ApplyCopyTokenModificationsAndFinalize => {
                    PendingCounterPostAction::ApplyCopyTokenModificationsAndFinalize {
                        required_attack: None,
                        blocking_attacker: None,
                        blocking_choice: Default::default(),
                        object_id,
                        name: "Copy Token".to_string(),
                        enters_attacking: false,
                        attack_destination:
                            crate::types::ability::EntryAttackDestination::AnyDefender,
                        source_id,
                        controller: PlayerId(0),
                        choose_defender: false,
                        remaining_modifications: Vec::new(),
                        donor: None,
                    }
                }
            };
            if !present {
                // CR 704.5f: the live shape is a 0-toughness copy buried while its counter-ordering
                // prompt was open. Removed BEFORE the resume, which is where the window is.
                state.objects.remove(&object_id);
                state.battlefield.retain(|id| *id != object_id);
            }
            let mut events = Vec::new();
            apply_pending_counter_post_action(&mut state, action, &mut events);
            let buffered = state
                .active_copy_token()
                .expect("REACH-GUARD: the dispatch must not consume the CopyToken frame")
                .created_ids
                .iter()
                .filter(|id| **id == object_id)
                .count();
            // The frame has no remaining batches, so this drain is exactly the terminal
            // `state.last_created_token_ids = pending.created_ids;` assignment and nothing else.
            crate::game::effects::token_copy::drain_pending_copy_token_resolution(
                &mut state,
                &mut events,
            );
            let rows = |wanted: ObjectId| {
                state
                    .last_created_token_ids
                    .iter()
                    .filter(|id| **id == wanted)
                    .count()
            };
            (buffered, rows(object_id), rows(survivor))
        }

        for (route, arm) in [
            (
                Route::FinalizeCopyTokenEntry,
                "counters::FinalizeCopyTokenEntry",
            ),
            (
                Route::ApplyCopyTokenModificationsAndFinalize,
                "counters::ApplyCopyTokenModificationsAndFinalize -> \
                 token_copy::apply_remaining_token_modifications_after_counter_pause",
            ),
        ] {
            // POSITIVE CONTROL + REACHABILITY DEMONSTRATION. The buffer column can only be 1 if the
            // `Some(pending)` branch executed, and the survivor column can only be 1 if the drain
            // published that buffer onto ledger 3.
            assert_eq!(
                run(&route, true),
                (1, 1, 1),
                "{arm}: with the token present it must reach the copy batch's `created_ids` AND \
                 survive the drain's wholesale assignment onto `last_created_token_ids`, alongside \
                 the earlier batch's token. Deleting the `if let Some(pending)` body in \
                 `token::record_last_created_copy_batch_token` drops this to (0, 0, 1)"
            );

            // THE INVARIANT.
            assert_eq!(
                run(&route, false),
                (0, 0, 1),
                "{arm}: a vanished token must not enter the copy batch's `created_ids`, because \
                 the drain assigns that buffer WHOLESALE onto `last_created_token_ids` — so an \
                 unguarded buffer push both republishes the id ledger 3's guard withheld and \
                 destroys the guarded ledger. The survivor row must stay 1: the drain still runs \
                 and still publishes, which is what makes the two zeros a measurement of the guard \
                 rather than of a drain that never happened"
            );
        }
    }

    /// Building-block rows for `park_counter_completion_outside_active_direct_choice`
    /// (issue #7384). A post-action may pause having installed a direct-choice
    /// owner; `ResolutionStack::validate` rejects a buried direct-choice owner,
    /// so the completion that outlives the pause may not simply be pushed on top
    /// of it.
    mod parking_a_completion_after_a_paused_post_action {
        use super::*;
        use crate::types::game_state::{PendingEffectResolutionEvent, PendingEffectResolved};
        use crate::types::resolution::{FrameKind, PendingProliferateActions};

        fn live_proliferate_prompt() -> GameState {
            let mut state = GameState::new_two_player(42);
            state
                .install_direct_choice_frame(
                    ResolutionFrame::Proliferate(PendingProliferateActions {
                        actor: PlayerId(0),
                        source_id: ObjectId(77),
                        referent_set: None,
                        remaining: 1,
                    }),
                    WaitingFor::ProliferateChoice {
                        player: PlayerId(0),
                        eligible: vec![TargetRef::Player(PlayerId(0))],
                    },
                )
                .expect("a proliferate owner installs with its own prompt");
            state
        }

        fn owed_completion() -> PendingEffectResolved {
            PendingEffectResolved::new(EffectKind::Proliferate, ObjectId(77))
        }

        /// THE row this branch exists for: the completion goes BELOW the live
        /// prompt, and the resulting stack still validates. Pushing it on top
        /// instead is exactly the corruption #7384 reported.
        #[test]
        fn a_completion_owed_behind_a_live_prompt_becomes_its_parent() {
            let mut state = live_proliferate_prompt();

            merge_pending_counter_completion_after_nested_pause(&mut state, owed_completion());

            let frames: Vec<_> = state.resolution_stack.iter().map(|f| f.kind()).collect();
            assert_eq!(
                frames,
                vec![FrameKind::CounterAdditions, FrameKind::Proliferate],
                "the owed completion parks BELOW the direct-choice owner, which keeps \
                 the stack top — and so the prompt gate — untouched"
            );
            state
                .resolution_stack
                .validate(&state.waiting_for)
                .expect("a direct-choice owner with a parent completion is a valid stack");
        }

        /// A pause that owes nothing installs no frame at all — an empty owner
        /// above a live prompt would bury it for no benefit.
        #[test]
        fn a_completion_owing_nothing_behind_a_live_prompt_is_dropped() {
            let mut state = live_proliferate_prompt();
            let spent = PendingEffectResolved {
                resolution_event: PendingEffectResolutionEvent::Suppress,
                post_actions: Vec::new(),
                player_action: None,
                ..owed_completion()
            };
            assert!(spent.is_noop(), "the row's premise: nothing is owed");

            merge_pending_counter_completion_after_nested_pause(&mut state, spent);

            let frames: Vec<_> = state.resolution_stack.iter().map(|f| f.kind()).collect();
            assert_eq!(
                frames,
                vec![FrameKind::Proliferate],
                "nothing owed means nothing parked"
            );
        }

        /// The historical shape is preserved for every pause that did NOT
        /// install a direct-choice owner — including an empty completion, whose
        /// placeholder frame a later `append_pending_counter_post_actions` may
        /// still land work on.
        #[test]
        fn a_pause_without_a_live_prompt_still_pushes_its_placeholder_frame() {
            let mut state = GameState::new_two_player(42);
            let spent = PendingEffectResolved {
                resolution_event: PendingEffectResolutionEvent::Suppress,
                post_actions: Vec::new(),
                player_action: None,
                ..owed_completion()
            };
            assert!(spent.is_noop());

            merge_pending_counter_completion_after_nested_pause(&mut state, spent);

            let frames: Vec<_> = state.resolution_stack.iter().map(|f| f.kind()).collect();
            assert_eq!(
                frames,
                vec![FrameKind::CounterAdditions],
                "a non-direct-choice pause keeps the placeholder frame it has always \
                 pushed, so a later append still has a queue to land on"
            );
        }
    }

    /// CR 400.7 + CR 608.2k: End-to-end same-storage-id leave-and-return guard
    /// for a LIVE `CostPaidObject` consumer.
    ///
    /// This resolves a real `PutCounter` effect rather than stopping at target
    /// resolution, so it exercises the production boundary
    /// (`resolve_defined_or_targets`) that a `resolved_targets`-only assertion
    /// cannot reach. The referent is captured BEFORE it departs, the
    /// incarnation change is asserted explicitly, and a live inherited parent
    /// target plus an unrelated bystander are on the battlefield throughout —
    /// so a regression cannot hide behind an empty board.
    ///
    /// Paired with
    /// `cost_paid_object_counter_applies_to_referent_that_never_departed`,
    /// which drives the same fixture down the acting branch.
    #[test]
    fn cost_paid_object_counter_skips_new_incarnation_after_same_id_round_trip() {
        use crate::game::zones::create_object;
        use crate::types::ability::CostPaidObjectSnapshot;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );
        let parent_target = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Inherited Parent Target".to_string(),
            Zone::Battlefield,
        );
        let bystander = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        // Capture BEFORE departure — capturing after the round trip would
        // record the NEW incarnation and the test would pass either way.
        let referent_obj = state.objects.get(&referent).expect("referent exists");
        let incarnation_before = referent_obj.incarnation;
        let snapshot = CostPaidObjectSnapshot::capture(
            referent_obj,
            referent_obj.snapshot_public_characteristics(),
        );

        let mut ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::CostPaidObject,
            },
            // A live inherited parent target is present, per the review spec.
            vec![TargetRef::Object(parent_target)],
            source,
            PlayerId(0),
        );
        ability.set_cost_paid_object_recursive(snapshot);

        // CR 400.7: battlefield -> graveyard -> battlefield, same storage id.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Graveyard, &mut events);
        crate::game::zones::move_to_zone(&mut state, referent, Zone::Battlefield, &mut events);

        let returned = state.objects.get(&referent).expect("row survives the move");
        assert_eq!(
            returned.zone,
            Zone::Battlefield,
            "fixture reach-guard: the id must be back on the battlefield, or the \
             assertions below would hold for the wrong reason"
        );
        assert!(
            returned.incarnation > incarnation_before,
            "fixture reach-guard: the round trip must have bumped the incarnation \
             ({} -> {})",
            incarnation_before,
            returned.incarnation
        );

        let resolved = resolve_defined_or_targets(&state, &ability);

        assert!(
            resolved.is_empty(),
            "CR 400.7: the returned permanent is a new object, so the live \
             counter consumer must act on nothing. Got {resolved:?}"
        );
        assert!(
            !resolved.contains(&parent_target),
            "the live inherited parent target must never be substituted"
        );
        assert!(
            !resolved.contains(&bystander),
            "the unrelated bystander must never be substituted"
        );
    }

    /// CR 608.2k: Paired positive for
    /// `cost_paid_object_counter_skips_new_incarnation_after_same_id_round_trip`.
    /// Identical fixture — same live inherited parent target and bystander — but
    /// the referent never departs, so the live consumer DOES act on it. Without
    /// this, the negative above could pass simply by never reaching the arm.
    #[test]
    fn cost_paid_object_counter_applies_to_referent_that_never_departed() {
        use crate::game::zones::create_object;
        use crate::types::ability::CostPaidObjectSnapshot;
        use crate::types::identifiers::CardId;
        use crate::types::zones::Zone;

        let mut state = GameState::new_two_player(42);
        let source = ObjectId(99);
        let referent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Referent".to_string(),
            Zone::Battlefield,
        );
        let parent_target = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Inherited Parent Target".to_string(),
            Zone::Battlefield,
        );
        let _bystander = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bystander".to_string(),
            Zone::Battlefield,
        );

        let referent_obj = state.objects.get(&referent).expect("referent exists");
        let snapshot = CostPaidObjectSnapshot::capture(
            referent_obj,
            referent_obj.snapshot_public_characteristics(),
        );

        let mut ability = ResolvedAbility::new(
            Effect::PutCounter {
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::CostPaidObject,
            },
            vec![TargetRef::Object(parent_target)],
            source,
            PlayerId(0),
        );
        ability.set_cost_paid_object_recursive(snapshot);

        let resolved = resolve_defined_or_targets(&state, &ability);

        assert_eq!(
            resolved,
            vec![referent],
            "CR 608.2k: an undeparted cost-paid referent is still the counter \
             subject, and the inherited parent target does not displace it"
        );
    }

    #[test]
    fn entry_counter_contributions_coalesce_by_kind_in_first_occurrence_order() {
        let counters = coalesce_entry_counters([
            (CounterType::Loyalty, 3),
            (CounterType::Plus1Plus1, 3),
            (CounterType::Loyalty, 1),
            (CounterType::Plus1Plus1, 1),
            (CounterType::Loyalty, 0),
        ]);
        assert_eq!(
            counters,
            vec![(CounterType::Loyalty, 4), (CounterType::Plus1Plus1, 4),]
        );
        assert!(coalesce_entry_counters([(CounterType::Loyalty, 0)]).is_empty());
    }

    /// CR 608.2d: a mass or remove-all untyped removal walks its kinds in
    /// `CounterType` order, whatever order the object's counters were read in,
    /// while a finite untyped single removal ("remove a counter", Thrull
    /// Parasite) leaves its kinds as read, so the ordering never picks the kind
    /// its budget removes.
    #[test]
    fn untyped_removal_kinds_are_ordered_only_for_mass_or_remove_all() {
        let ice = || CounterType::Generic("ice".to_string());
        let read_orders = [
            vec![(ice(), 1), (CounterType::Plus1Plus1, 1)],
            vec![(CounterType::Plus1Plus1, 1), (ice(), 1)],
        ];
        let sorted = vec![(CounterType::Plus1Plus1, 1), (ice(), 1)];

        for read in &read_orders {
            let mut mass_finite = read.clone();
            order_untyped_removal_kinds(&mut mass_finite, CounterRemovalScope::All, 1);
            assert_eq!(mass_finite, sorted, "mass finite from {read:?}");

            let mut single_remove_all = read.clone();
            order_untyped_removal_kinds(&mut single_remove_all, CounterRemovalScope::Single, -1);
            assert_eq!(single_remove_all, sorted, "single remove-all from {read:?}");

            let mut single_finite = read.clone();
            order_untyped_removal_kinds(&mut single_finite, CounterRemovalScope::Single, 1);
            assert_eq!(&single_finite, read, "single finite keeps {read:?}");
        }
    }
}

// Unit-level: an end-to-end Bold Plagiarist board with two same-kind placements on
// one recipient in one firing was not driven (probe 4); these tests call the resolver
// with the firing's `current_trigger_events` directly.
#[cfg(test)]
mod same_number_overflow_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::identifiers::CardId;

    fn charge() -> CounterType {
        CounterType::Generic("charge".to_string())
    }

    fn ice() -> CounterType {
        CounterType::Generic("ice".to_string())
    }

    fn placed(object_id: ObjectId, counter_type: CounterType, count: u32) -> GameEvent {
        GameEvent::CounterAdded {
            object_id,
            counter_type,
            count,
            actor: PlayerId(1),
            instruction_lead: None,
            zone: None,
            battlefield_incarnation: Default::default(),
        }
    }

    /// A state with the placement's recipient and the reproducing creature on
    /// the battlefield, and `firing` as the trigger's event window.
    fn reproduce(
        per_kind_count: EventCounterReproductionCount,
        firing: impl Fn(ObjectId) -> Vec<GameEvent>,
    ) -> (GameState, ObjectId, Vec<GameEvent>) {
        let mut state = GameState::new_two_player(7);
        let recipient = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Their Bear".to_string(),
            Zone::Battlefield,
        );
        let plagiarist = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bold Plagiarist".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_events = firing(recipient);
        let ability = ResolvedAbility::new(
            Effect::ReproduceEventCounters {
                target: TargetFilter::Any,
                per_kind_count,
            },
            vec![TargetRef::Object(plagiarist)],
            plagiarist,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_reproduce_event_counters(&mut state, &ability, &mut events).unwrap();
        (state, plagiarist, events)
    }

    fn count_on(state: &GameState, id: ObjectId, kind: &CounterType) -> u32 {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(kind)
            .copied()
            .unwrap_or(0)
    }

    fn added(events: &[GameEvent], kind: &CounterType) -> Vec<u32> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded {
                    counter_type,
                    count,
                    ..
                } if counter_type == kind => Some(*count),
                _ => None,
            })
            .collect()
    }

    /// Probe 9, the reference outcome: `apply_counter_addition` drops an
    /// addition past `u32::MAX` (no counters, no `CounterAdded` event).
    #[test]
    fn an_addition_past_u32_max_is_dropped_without_an_event() {
        let mut state = GameState::new_two_player(7);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Full Relic".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(charge(), u32::MAX);
        let mut events = Vec::new();
        add_counter_with_replacement(
            &mut state,
            PlayerId(0),
            id,
            charge(),
            1,
            CounterCause::ResolvingEffect,
            &mut events,
        );
        assert_eq!(count_on(&state, id, &charge()), u32::MAX);
        assert!(added(&events, &charge()).is_empty(), "{events:?}");
    }

    /// CR 122.1 + CR 107.1: "the same number and kind of counters" over two
    /// same-kind placements of 2^31 sums past `u32::MAX`. That kind is dropped,
    /// the outcome the add path gives any addition past `u32::MAX`; the other
    /// kind in the same firing is still reproduced.
    #[test]
    fn an_unrepresentable_same_number_sum_drops_only_that_kind() {
        let (state, plagiarist, events) =
            reproduce(EventCounterReproductionCount::SameNumber, |recipient| {
                vec![
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, ice(), 3),
                ]
            });
        // Reach guard: the resolver ran and placed the representable kind.
        assert_eq!(count_on(&state, plagiarist, &ice()), 3);
        assert_eq!(added(&events, &ice()), vec![3]);
        assert_eq!(count_on(&state, plagiarist, &charge()), 0);
        assert!(added(&events, &charge()).is_empty(), "{events:?}");
    }

    /// A later placement of a dropped kind does not bring it back.
    #[test]
    fn a_dropped_same_number_kind_stays_dropped() {
        let (state, plagiarist, events) =
            reproduce(EventCounterReproductionCount::SameNumber, |recipient| {
                vec![
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, charge(), 5),
                    placed(recipient, ice(), 3),
                ]
            });
        assert_eq!(count_on(&state, plagiarist, &ice()), 3);
        assert_eq!(count_on(&state, plagiarist, &charge()), 0);
        assert!(added(&events, &charge()).is_empty(), "{events:?}");
    }

    /// No cap below `u32::MAX`: one placement of 2^31, and a same-kind sum that
    /// lands exactly on `u32::MAX`, are reproduced in full.
    #[test]
    fn a_representable_same_number_sum_is_reproduced_in_full() {
        let (state, plagiarist, _) =
            reproduce(EventCounterReproductionCount::SameNumber, |recipient| {
                vec![placed(recipient, charge(), 1 << 31)]
            });
        assert_eq!(count_on(&state, plagiarist, &charge()), 1 << 31);

        let (state, plagiarist, _) =
            reproduce(EventCounterReproductionCount::SameNumber, |recipient| {
                vec![
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, charge(), (1 << 31) - 1),
                ]
            });
        assert_eq!(count_on(&state, plagiarist, &charge()), u32::MAX);
    }

    /// "One of each of those kinds" ignores magnitude, so the same firing
    /// reproduces one counter of each kind.
    #[test]
    fn per_kind_reproduction_ignores_the_large_magnitudes() {
        let (state, plagiarist, _) =
            reproduce(EventCounterReproductionCount::PerKind(1), |recipient| {
                vec![
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, charge(), 1 << 31),
                    placed(recipient, ice(), 3),
                ]
            });
        assert_eq!(count_on(&state, plagiarist, &charge()), 1);
        assert_eq!(count_on(&state, plagiarist, &ice()), 1);
    }
}
