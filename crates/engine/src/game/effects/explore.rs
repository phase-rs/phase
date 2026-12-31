use crate::game::filter;
use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::game::priority;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::zone_pipeline::{self, BatchMoveResult, ZoneMoveRequest};
use crate::types::ability::{
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    BatchCompletion, ExploreCompletion, ExploreCounterTail, GameState, PendingCounterPostAction,
    WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::proposed_event::{CounterCause, ProposedEvent};
use crate::types::triggers::ExploredCard;

use super::resolve_ability_chain;

/// CR 701.44c + CR 400.7: the exploring incarnation is departed once it is no
/// longer that exact object on the battlefield; a later object at the same id
/// is a new object. The single "departed" test shared by `publish_explored`,
/// the explore replacement readers and the replay guard.
pub(crate) fn explorer_departed(state: &GameState, explorer: ObjectIncarnationRef) -> bool {
    let on_battlefield = state
        .objects
        .get(&explorer.object_id)
        .is_some_and(|live| live.zone == crate::types::zones::Zone::Battlefield);
    !(on_battlefield && explorer.is_current(state))
}

/// CR 702.26b + CR 702.26d: the exploring incarnation is still that exact
/// object on the battlefield (phasing changes neither its zone nor its
/// incarnation, so it has not departed and CR 701.44c does not apply) but is
/// phased out: it is treated as though it does not exist and is not under its
/// controller's control. The single "phased-out explorer" test the explore
/// trigger matcher reads; `explorer_departed` remains the departed test.
pub(crate) fn explorer_phased_out(state: &GameState, explorer: ObjectIncarnationRef) -> bool {
    explorer.is_current(state)
        && state
            .objects
            .get(&explorer.object_id)
            .is_some_and(GameObject::is_phased_out_permanent)
}

/// CR 701.44a + CR 616.1: put the explore's +1/+1 counter on the exploring
/// creature through the pause-aware counter pipeline
/// (`counters::add_object_counters_then` → `place_counter_addition`), then do
/// what the explore still owes (`tail`, through
/// `PendingCounterPostAction::ContinueExploreAfterCounter`). When two or more
/// replacements modify the counter, the CR 616.1 order choice opens first and
/// `tail` runs only once it is answered, so neither the revealed card's
/// disposition nor the explore's publication (CR 701.44b) can precede it.
///
/// CR 701.44a + CR 701.44c + CR 400.7: the counter lands only on the exploring
/// incarnation while it is on the battlefield; a departed explorer, including
/// one whose card returned as a new object, gets none. Mirrors
/// `super::connive::add_connive_counters`.
///
/// CR 702.26b + CR 702.26d: a phased-out explorer is still on the battlefield
/// (phasing preserves zone and incarnation, so the bound incarnation stays
/// current) but is treated as though it does not exist and cannot be affected —
/// the phase conjunct sits alongside the incarnation check, never inside it,
/// while the reveal still proceeds per CR 701.44a + CR 701.44b. With no
/// recipient, `tail` runs at once.
fn add_explore_counter_then(
    state: &mut GameState,
    explorer: ObjectIncarnationRef,
    controller: PlayerId,
    source_id: ObjectId,
    tail: ExploreCounterTail,
    events: &mut Vec<GameEvent>,
) {
    let explorer_id = explorer.object_id;
    let recipient = state
        .objects
        .get(&explorer_id)
        .filter(|object| explorer.is_current(state) && object.is_phased_in_permanent())
        .map(|object| object.controller);
    let (actor, recipients) = match recipient {
        Some(actor) => (actor, vec![explorer_id]),
        None => (controller, Vec::new()),
    };
    // The returned `false` (a replacement order choice or the disposition
    // prompt is open) needs no handling here: each owns its own resumption.
    super::counters::add_object_counters_then(
        state,
        actor,
        &recipients,
        &CounterType::Plus1Plus1,
        1,
        // CR 614.16: explore's counter is placed by a resolving ability.
        CounterCause::ResolvingEffect,
        EffectKind::Explore,
        source_id,
        PendingCounterPostAction::ContinueExploreAfterCounter { tail },
        events,
    );
}

/// CR 701.44a + CR 701.44b: the single owner of what an explore does once its
/// +1/+1 counter placement has settled. Returns `false` when the revealed
/// card's disposition prompt is open (it owns its own resumption).
pub(crate) fn finish_explore_after_counter(
    state: &mut GameState,
    tail: ExploreCounterTail,
    events: &mut Vec<GameEvent>,
) -> bool {
    match tail {
        // CR 701.44a + CR 701.44b: the permanent explored even though nothing
        // was revealed, so no revealed-card qualifier is satisfied.
        ExploreCounterTail::Publish(explored) => {
            publish_explored(state, explored, events);
            true
        }
        ExploreCounterTail::NonlandDisposition {
            explored,
            revealed_card,
            chooser,
            source_id,
        } => {
            offer_nonland_disposition(state, explored, revealed_card, chooser, source_id);
            false
        }
    }
}

/// CR 701.44a: the player may put the revealed nonland card back on top of
/// their library, or put it into their graveyard. Model with DigChoice
/// keep_count=1, up_to=true so the player may keep 0 or 1:
///   - keep 1 -> kept_destination (top of library, "put it back")
///   - keep 0 -> rest_destination (graveyard)
///
/// The card must NEVER go to hand for a nonland explore.
fn offer_nonland_disposition(
    state: &mut GameState,
    explored: ExploreCompletion,
    revealed_card: ObjectId,
    chooser: PlayerId,
    source_id: ObjectId,
) {
    state.set_waiting_for(WaitingFor::DigChoice {
        mode: crate::types::game_state::DigChoiceMode::Select,
        player: chooser,
        library_owner: chooser,
        selectable_cards: vec![revealed_card],
        cards: vec![revealed_card],
        keep_count: 1,
        // CR 701.44a + CR 701.20a: the explored card is revealed to all
        // players and at most one is kept, so the count is already public.
        public_keep_count: Some(1),
        up_to: true,
        kept_destination: Some(crate::types::zones::Zone::Library),
        rest_destination: Some(crate::types::zones::Zone::Graveyard),
        // CR 701.44a: the printed instruction names both dispositions, so
        // this is a routed remainder, not a silent one.
        rest_remainder: crate::types::ability::DigRestRemainder::Route,
        // CR 701.44a: explore reveals exactly ONE card (the top card of the
        // library) and sends it to one place — hand, graveyard, or left on
        // top. A single card has no remainder to split.
        rest_split_top_count: None,
        rest_order: crate::types::ability::DigRestOrder::Preserve,
        source_id: Some(source_id),
        enter_tapped: false,
        enters_attacking: false,
        enter_with_counters: vec![],
        second_keep: None,
        prior_kept: vec![],
        constraint: None,
        // CR 701.44b: the permanent explores only once this disposition
        // completes; the `DigChoice` reducer publishes `explored` then.
        explore_completion: Some(explored),
        entry_withheld: None,
    });
}

fn next_explore_chooser(
    state: &GameState,
    remaining: &[ObjectId],
) -> Option<(PlayerId, Vec<ObjectId>)> {
    let apnap = crate::game::players::apnap_order(state);
    for player in apnap {
        let choosable: Vec<ObjectId> = remaining
            .iter()
            .copied()
            .filter(|id| {
                state
                    .objects
                    .get(id)
                    .is_some_and(|object| object.controller == player)
            })
            .collect();
        if !choosable.is_empty() {
            return Some((player, choosable));
        }
    }
    None
}

fn collect_explorers(
    state: &GameState,
    ability: &ResolvedAbility,
    filter_spec: &TargetFilter,
) -> Vec<ObjectId> {
    match filter_spec {
        TargetFilter::ParentTarget => ability
            .targets
            .iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(*id),
                _ => None,
            })
            .filter(|obj_id| state.objects.contains_key(obj_id))
            .collect(),
        TargetFilter::TrackedSet { id } => state
            .tracked_object_sets
            .get(id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|obj_id| state.objects.contains_key(obj_id))
            .collect(),
        _ => {
            // CR 107.3a + CR 601.2b: ability-context filter evaluation.
            let ctx = filter::FilterContext::from_ability(ability);
            state
                .battlefield
                .iter()
                .copied()
                .filter(|obj_id| filter::matches_target_filter(state, *obj_id, filter_spec, &ctx))
                .collect()
        }
    }
}

fn continuation_for_remaining(
    state: &mut GameState,
    ability: &ResolvedAbility,
    remaining: Vec<ObjectId>,
) -> Option<ResolvedAbility> {
    if remaining.is_empty() {
        return None;
    }

    let tracked_set_id = super::publish_new_tracked_set(state, remaining, None);

    Some(
        ResolvedAbility::new(
            Effect::ExploreAll {
                filter: TargetFilter::TrackedSet { id: tracked_set_id },
            },
            vec![],
            ability.source_id,
            ability.controller,
        )
        .kind(ability.kind)
        .context(ability.context.clone()),
    )
}

fn resolve_single_explorer(
    state: &mut GameState,
    ability: &ResolvedAbility,
    explorer_id: ObjectId,
    remaining: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let mut single = ResolvedAbility::new(
        Effect::Explore,
        vec![TargetRef::Object(explorer_id)],
        ability.source_id,
        ability.controller,
    )
    .kind(ability.kind)
    .context(ability.context.clone());

    if let Some(next) = continuation_for_remaining(state, ability, remaining) {
        single = single.sub_ability(next);
    } else if let Some(sub) = ability.sub_ability.as_deref() {
        single = single.sub_ability(sub.clone());
    }

    resolve_ability_chain(state, &single, events, 1)
}

fn advance_explore_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    remaining: Vec<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Some((player, choosable)) = next_explore_chooser(state, &remaining) else {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };

    if choosable.len() == 1 {
        let chosen = choosable[0];
        let remaining: Vec<ObjectId> = remaining
            .into_iter()
            .filter(|obj_id| *obj_id != chosen)
            .collect();
        return resolve_single_explorer(state, ability, chosen, remaining, events);
    }

    state.set_waiting_for(WaitingFor::ExploreChoice {
        player,
        source_id: ability.source_id,
        choosable,
        remaining,
        pending_effect: Box::new(ability.clone()),
    });
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

/// CR 701.44a: Explore — reveal the top card of the exploring creature's controller's library.
/// - If the card is a land: put it into that player's hand (no counter).
/// - If the card is not a land: put a +1/+1 counter on the creature, then the player
///   chooses to put the card back on top or into their graveyard
///   (reuses WaitingFor::DigChoice with keep_count=1).
///
/// The exploring creature is the ability's first targeted object; else the
/// departed event subject named by a carried incarnation pin (CR 701.44c);
/// else the ability's source (self-explore). Its exact incarnation is bound
/// once, by `bind_explorer_identity`, before the replacement proposal.
///
/// Bare self-explore heads (Jadelight Ranger, Merfolk Branchwalker, Francisco,
/// Fowl Marauder - `ChangesZone`-SelfRef and `DamageDoneOnceByController`
/// triggers executing a bare `Effect::Explore`) carry no pins:
/// `effect_parent_ref_slots` surfaces no slot for `Effect::Explore`, so
/// seeding writes none, and `extract_event_context_filter` yields no
/// event-filter parent for the carry, so selection always falls through to the
/// source for them. When that source moved (left, and possibly returned as a
/// new object), they bind its stamped source incarnation through the
/// departed-source rung; otherwise they bind the live source.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Some(explorer) = bind_explorer_identity(state, ability) else {
        // CR 701.44c: an explore whose exploring object has no identity — no
        // pin, not on the battlefield, and not the ability's own source — has
        // no last known information to decide which object explored or who
        // controlled it. No printed producer route reaches this arm; a route
        // that did would hide a performed explore from its observers (CR
        // 701.44c), so it must bind an identity instead of relying on this
        // arm. A replacement chain's explore always carries a keyed pin
        // (`replacement::stamp_explore_chain`); a save from a writer that
        // predates those pins, whose parked explore names an explorer that
        // left, is refused at restore
        // (`PersistedRestoreError::LegacyExploreIdentityNotRestorable`, via
        // `chain_has_unbindable_replacement_explore`), so no persisted form
        // reaches this arm either. A bare self-explore binds its stamped
        // source incarnation, and a stack-declared explore target that left
        // is illegal, so that ability does not explore (CR 608.2b). Propose,
        // reveal and publish nothing.
        return Ok(());
    };

    // CR 701.44a + CR 614.1a + CR 614.5: Consult explore replacements (Twists and
    // Turns, Topography Tracker, …) before the reveal/counter/land logic runs.
    // Seed the proposed event's applied set from the resolving ability so an
    // explore produced by a doubling replacement's execute chain excludes the
    // replacement that produced it (no self-invocation) while remaining open to
    // other doublers (CR 616.1f). Empty for a first-time explore.
    let proposed = ProposedEvent::Explore {
        explorer,
        applied: ability.replacement_applied.clone(),
    };
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(_) => {}
        ReplacementResult::Prevented => {
            // CR 603.2g: a replaced explore emits no `GameEvent::Explored` (it
            // never reaches `publish_explored`), so it triggers nothing; the
            // replacement's own explores publish theirs. This instruction
            // bookkeeping is not a completion.
            events.push(GameEvent::EffectResolved {
                kind: EffectKind::from(&ability.effect),
                source_id: ability.source_id,
                subject: None,
            });
            return Ok(());
        }
        ReplacementResult::NeedsChoice(player) => {
            state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            return Ok(());
        }
    }

    resolve_explore_effect(state, ability, explorer, events)
}

/// CR 701.44c + CR 400.7: bind the exploring incarnation once, before the
/// replacement proposal, so the proposal and every explore a replacement chain
/// spawns from it carry the same identity.
///
/// The explorer id is the first targeted object; else the first non-legacy
/// `target_incarnations` pin's object (a carried departed-subject pin, see
/// `super::carry_departed_event_explorer_pin`); else the ability source. Its
/// incarnation comes from, in order:
/// - a non-legacy keyed pin naming the explorer id — the carried pin, the
///   explorer pin `replacement::stamp_explore_chain` writes onto a replacement
///   chain's explore links, or a CR 400.7j arrival re-pin;
/// - the ability's own stamped source incarnation, when the explorer is the
///   source and `~` can no longer find it (`self_ref_binding` is `None`): a
///   self-explorer that left, even one whose card returned as a new object;
/// - the live object, while it is on the battlefield;
/// - the ability's own source incarnation, when the explorer is the source
///   (`source_incarnation` is stamped on every triggered/activated ability at
///   stack push), so a departed self-explorer still explores through its LKI.
///
/// `None` otherwise: nothing names which object explored.
fn bind_explorer_identity(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<ObjectIncarnationRef> {
    let is_keyed_pin = |pin: &&ObjectIncarnationRef| {
        pin.incarnation != crate::types::identifiers::LEGACY_INCARNATION
    };
    let targeted = ability.targets.iter().find_map(|t| match t {
        TargetRef::Object(id) => Some(*id),
        TargetRef::Player(_) => None,
    });
    let explorer_id = targeted
        .or_else(|| {
            ability
                .target_incarnations
                .iter()
                .find(is_keyed_pin)
                .map(|pin| pin.object_id)
        })
        .unwrap_or(ability.source_id);

    if let Some(pin) = ability
        .target_incarnations
        .iter()
        .filter(is_keyed_pin)
        .find(|pin| pin.object_id == explorer_id)
        .copied()
    {
        return Some(pin);
    }
    // CR 701.44c + CR 400.7 + CR 113.7a: a self-explore whose source "~" can no
    // longer find (it left, and may have returned as a new object) explores as
    // the incarnation stamped at stack push: its LKI names which object
    // explored and who controlled it. Mirrors connive's departed source
    // (CR 701.50b).
    if let Some(departed) = (explorer_id == ability.source_id
        && ability.self_ref_binding(state).is_none())
    .then_some(ability.source_incarnation)
    .flatten()
    .map(|incarnation| ObjectIncarnationRef::of(explorer_id, incarnation))
    {
        return Some(departed);
    }
    if let Some(live) = state
        .objects
        .get(&explorer_id)
        .filter(|object| object.zone == crate::types::zones::Zone::Battlefield)
    {
        return Some(ObjectIncarnationRef::from_object(live));
    }
    (explorer_id == ability.source_id)
        .then_some(ability.source_incarnation)
        .flatten()
        .map(|incarnation| ObjectIncarnationRef::of(explorer_id, incarnation))
}

/// CR 701.44c + CR 400.7: whether `ability`, or a link of its chain, is a
/// replacement chain's explore (it carries the replacement in its applied set
/// and declared no stack target) that names no identity this build can prove.
/// Only a writer predating keyed explore pins
/// (`replacement::stamp_explore_chain`) leaves one, and restore refuses it:
/// - nothing binds (no keyed pin, not its own source, nothing of it on the
///   battlefield): `resolve` could not tell which object explores and would
///   perform nothing;
/// - only the live battlefield object at the id binds, but an earlier
///   battlefield incarnation of that id left the battlefield this turn
///   (`explorer_left_battlefield_this_turn`): the live object may be a new
///   object (CR 400.7) that returned after the explore was set up, and the
///   save does not say which incarnation the replacement saw, so binding it
///   could put the explore's counter on the wrong object. Unless the resolving
///   stack entry names that live incarnation
///   (`resolving_entry_names_explorer`): then the returned object is the one
///   whose ability set the explore up, and the live binding stands.
pub(crate) fn chain_has_unbindable_replacement_explore(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    let unbindable = matches!(ability.effect, Effect::Explore)
        && !ability.replacement_applied.is_empty()
        && !crate::game::ability_utils::node_has_stack_target_declaration(ability)
        && bind_explorer_identity(state, ability).is_none_or(|bound| {
            binds_only_live_object(state, ability, bound)
                && explorer_left_battlefield_this_turn(state, bound.object_id)
                && !resolving_entry_names_explorer(state, bound)
        });
    unbindable
        || ability
            .child_links()
            .any(|(_, child)| chain_has_unbindable_replacement_explore(state, child))
}

/// Whether `bound` came only from `bind_explorer_identity`'s live rung: no
/// keyed pin names it, and it is the live battlefield object at its id.
fn binds_only_live_object(
    state: &GameState,
    ability: &ResolvedAbility,
    bound: ObjectIncarnationRef,
) -> bool {
    let pinned = ability.target_incarnations.iter().any(|pin| {
        pin.incarnation != crate::types::identifiers::LEGACY_INCARNATION
            && pin.object_id == bound.object_id
    });
    !pinned
        && state.objects.get(&bound.object_id).is_some_and(|live| {
            live.zone == crate::types::zones::Zone::Battlefield
                && ObjectIncarnationRef::from_object(live) == bound
        })
}

/// CR 400.7 + CR 500.2: whether an incarnation of `object_id` left the
/// battlefield this turn (`zone_changes_this_turn`, which records each move's
/// origin zone). An explore is set up and resolved within one step, since a
/// step ends only with the stack empty (CR 500.2), so a flicker between the
/// two is always in this turn's ledger. Last known information cannot tell
/// this apart: it is also written when the creature spell leaves the stack.
fn explorer_left_battlefield_this_turn(state: &GameState, object_id: ObjectId) -> bool {
    state.zone_changes_this_turn.iter().any(|change| {
        change.object_id == object_id
            && change.from_zone == Some(crate::types::zones::Zone::Battlefield)
    })
}

/// CR 400.7 + CR 701.44c: whether the resolving stack entry, the ability whose
/// resolution set the explore up, names `bound` exactly: as its own source at
/// the incarnation stamped when it went on the stack (a self-explore trigger
/// such as Merfolk Branchwalker's, put there by the returned object itself), or
/// through a keyed `target_incarnations` pin. A legacy parked explore is saved
/// mid-resolution, with no priority in between, so the explorer cannot have
/// moved since the replacement saw it; an object that left and returned after
/// the entry went on the stack is a new object with a newer incarnation and
/// matches neither.
fn resolving_entry_names_explorer(state: &GameState, bound: ObjectIncarnationRef) -> bool {
    state
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .is_some_and(|resolving| {
            (resolving.source_id == bound.object_id
                && resolving.source_incarnation == Some(bound.incarnation))
                || resolving.target_incarnations.iter().any(|pin| {
                    pin.incarnation != crate::types::identifiers::LEGACY_INCARNATION
                        && *pin == bound
                })
        })
}

/// CR 701.44b + CR 701.44c: publish one performed explore — the single
/// authority for `GameEvent::Explored` and its paired completion bookkeeping
/// `EffectResolved { kind: Explore }`.
///
/// The snapshot is the exploring incarnation's: captured live while that exact
/// incarnation is on the battlefield, else its last known information (CR
/// 701.44c: LKI decides which object explored and who controlled it). Without
/// either there is nothing to publish, and neither event is pushed.
pub(crate) fn publish_explored(
    state: &GameState,
    completion: ExploreCompletion,
    events: &mut Vec<GameEvent>,
) {
    let explorer = completion.explorer;
    let snapshot = if !explorer_departed(state, explorer) {
        state.capture_event_object_snapshot(explorer.object_id)
    } else {
        state.capture_departed_event_object_snapshot(explorer)
    };
    let Some(snapshot) = snapshot else {
        return;
    };
    events.push(GameEvent::Explored {
        explorer: Some(Box::new(snapshot)),
        revealed: completion.revealed,
    });
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Explore,
        source_id: explorer.object_id,
        subject: None,
    });
}

/// CR 701.44a: Run the explore reveal/counter/land pipeline without consulting
/// replacement effects. Used when a replacement effect's "instead" chain
/// already resolved the replacement (nested explores must not re-enter).
///
/// `explorer` is the incarnation `bind_explorer_identity` bound; the reveal,
/// the counter and the completion all key on it.
pub(crate) fn resolve_explore_effect(
    state: &mut GameState,
    ability: &ResolvedAbility,
    explorer: ObjectIncarnationRef,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let explorer_id = explorer.object_id;
    // CR 701.44a + CR 701.44c: whose library the explore reveals from. The
    // bound incarnation (`bind_explorer_identity`: keyed pin, else a moved
    // self's stamped source incarnation, else the live battlefield object)
    // answers through its incarnation-keyed controller: live while current, else its
    // last known information. A live battlefield object at the id, then the
    // ability controller, answer only when no record of that incarnation
    // remains.
    let controller = crate::game::ability_utils::incarnation_controller(
        state,
        explorer_id,
        explorer.incarnation,
    )
    .or_else(|| {
        state
            .objects
            .get(&explorer_id)
            .filter(|object| object.zone == crate::types::zones::Zone::Battlefield)
            .map(|object| object.controller)
    })
    .unwrap_or(ability.controller);

    // Find the controller's library
    let player = state
        .players
        .iter()
        .find(|p| p.id == controller)
        .ok_or(EffectError::PlayerNotFound)?;

    let library = state.library_of(player.id);
    if library.is_empty() {
        // CR 701.44a: Explore with empty library — just put a +1/+1 counter.
        // CR 616.1 + CR 701.44b: the explore is published only once that
        // counter's placement settles, after any replacement order choice.
        add_explore_counter_then(
            state,
            explorer,
            controller,
            ability.source_id,
            ExploreCounterTail::Publish(ExploreCompletion {
                explorer,
                revealed: None,
            }),
            events,
        );
        return Ok(());
    }

    // Reveal top card
    let top_card_id = library[0];
    let revealed_name = state
        .objects
        .get(&top_card_id)
        .map(|o| o.name.clone())
        .unwrap_or_default();
    events.push(GameEvent::CardsRevealed {
        player: controller,
        occurrences: state.disclosed_occurrences(&[top_card_id]),
        card_ids: vec![top_card_id],
        card_names: vec![revealed_name],
    });

    // CR 701.44a: the revealed card's branch is fixed at reveal; what later
    // happens to the card does not change which branch the explore took.
    let revealed = if state
        .objects
        .get(&top_card_id)
        .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Land))
    {
        ExploredCard::Land
    } else {
        ExploredCard::Nonland
    };

    match revealed {
        ExploredCard::Land => {
            // CR 701.44a + CR 614.1 + CR 616.1: The revealed land's Library→Hand
            // instruction is a replaceable zone-change event. Keep Explore's
            // completion event on the typed batch tail so a replacement-ordering
            // choice settles the move before "whenever [a creature] explores"
            // triggers or a chained continuation can run.
            let result = zone_pipeline::move_objects_simultaneously_then(
                state,
                vec![ZoneMoveRequest::effect(
                    top_card_id,
                    crate::types::zones::Zone::Hand,
                    ability.source_id,
                )
                .actors(
                    crate::game::zone_pipeline::MoveActors::performer_and_owner(controller),
                )],
                Some(BatchCompletion::ExploreSettled {
                    explored: ExploreCompletion {
                        explorer,
                        revealed: Some(ExploredCard::Land),
                    },
                    then: None,
                }),
                events,
            );
            if matches!(result, BatchMoveResult::NeedsChoice) {
                return Ok(());
            }
        }
        ExploredCard::Nonland => {
            // CR 701.44a: Nonland revealed — put a +1/+1 counter on the creature,
            // then the player chooses to put the card back on top or into the
            // graveyard. CR 616.1: the disposition prompt opens only once the
            // counter's placement settles, after any replacement order choice;
            // CR 701.44b: the explore is published after that disposition.
            add_explore_counter_then(
                state,
                explorer,
                controller,
                ability.source_id,
                ExploreCounterTail::NonlandDisposition {
                    explored: ExploreCompletion {
                        explorer,
                        revealed: Some(ExploredCard::Nonland),
                    },
                    revealed_card: top_card_id,
                    chooser: controller,
                    source_id: ability.source_id,
                },
                events,
            );
        }
    }

    Ok(())
}

/// CR 701.44d: If multiple permanents explore simultaneously, controllers choose
/// the order within APNAP buckets and each permanent explores one at a time.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::ExploreAll { filter } = &ability.effect else {
        return Ok(());
    };
    let remaining = collect_explorers(state, ability, filter);
    advance_explore_all(state, ability, remaining, events)
}

pub fn handle_choice(
    state: &mut GameState,
    chosen: ObjectId,
    remaining: &[ObjectId],
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, crate::game::engine::EngineError> {
    let WaitingFor::ExploreChoice { choosable, .. } = &state.waiting_for else {
        return Err(crate::game::engine::EngineError::InvalidAction(
            "Not waiting for explore choice".to_string(),
        ));
    };
    if !choosable.contains(&chosen) {
        return Err(crate::game::engine::EngineError::InvalidAction(
            "Invalid explore choice".to_string(),
        ));
    }

    // CR 701.44d + CR 608.2c + CR 117.3b: Retire the consumed APNAP-ordering
    // choice before carrying out this explorer's instruction. `Priority` is an
    // internal neutral sentinel here, not a mid-resolution priority grant; the
    // resolving ability grants the active player priority only after it finishes.
    priority::reset_priority(state);
    state.set_waiting_for(WaitingFor::Priority {
        player: state.active_player,
    });

    let remaining: Vec<ObjectId> = remaining
        .iter()
        .copied()
        .filter(|obj_id| *obj_id != chosen)
        .collect();
    resolve_single_explorer(state, ability, chosen, remaining, events).map_err(|err| {
        crate::game::engine::EngineError::InvalidAction(format!(
            "Failed to continue explore sequence: {err}"
        ))
    })?;
    Ok(state.waiting_for.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine;
    use crate::game::object_reads::Reader;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ControllerRef, Effect, QuantityExpr, ReplacementDefinition,
        TargetFilter, TargetRef, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::Keyword;
    use crate::types::player::PlayerId;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::zones::Zone;

    fn make_explore_ability(source_id: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(Effect::Explore, vec![], source_id, PlayerId(0))
    }

    /// Build a creature carrying Topography Tracker's explore replacement:
    /// "If a creature you control would explore, instead it explores, then it
    /// explores again." (execute = Explore, sub_ability = Explore).
    fn topography_replacement() -> ReplacementDefinition {
        ReplacementDefinition::new(ReplacementEvent::Explore)
            .execute(
                AbilityDefinition::new(AbilityKind::Spell, Effect::Explore)
                    .sub_ability(AbilityDefinition::new(AbilityKind::Spell, Effect::Explore)),
            )
            .valid_card(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ))
    }

    /// CR 614.5 + CR 701.44a (issue #5272): Topography Tracker doubles an
    /// explore. The two explores must resolve SEQUENTIALLY through the
    /// interactive pipeline — the first explore reveals a nonland and pauses on
    /// its own DigChoice; the second explore resumes only AFTER that choice.
    /// The naive back-to-back applier revealed the same top card twice (the
    /// first DigChoice never moved it), granting two counters up front and
    /// clobbering the first choice. This test locks correct sequencing.
    #[test]
    fn topography_double_explore_sequences_two_distinct_reveals() {
        let mut state = GameState::new_two_player(42);

        // Tracker carries the double-explore replacement.
        let tracker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Topography Tracker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&tracker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&tracker)
            .unwrap()
            .replacement_definitions
            .push(topography_replacement());

        // The exploring creature.
        let explorer = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Explorer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Three DISTINCT nonlands on top (A, B, C) so both a re-reveal of the
        // same top card AND a spurious self-re-double are detectable, with a land
        // beneath to anchor the library top. Card C must stay untouched: the two
        // explores consume A and B, and the producing replacement must NOT apply
        // to its own output (CR 614.5), so C is never revealed.
        let bolt_a = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        let shock_b = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Library,
        );
        let spark_c = create_object(
            &mut state,
            CardId(6),
            PlayerId(0),
            "Spark".to_string(),
            Zone::Library,
        );
        let land = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&land)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        for id in [bolt_a, shock_b, spark_c] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
        }
        state.players[0].library = vec![bolt_a, shock_b, spark_c, land].into();

        let ability = make_explore_ability(explorer);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // First explore only: exactly ONE counter so far, paused on card A's
        // DigChoice, with the second explore stashed as a continuation.
        assert_eq!(
            state.objects[&explorer]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "only the first of the two explores should have resolved before the DigChoice"
        );
        match &state.waiting_for {
            WaitingFor::DigChoice { cards, .. } => {
                assert_eq!(
                    cards.as_slice(),
                    &[bolt_a],
                    "first explore must reveal the current top card (A)"
                );
            }
            other => panic!("expected DigChoice from first explore, got {other:?}"),
        }
        assert!(
            state.active_ability_continuation().is_some(),
            "the second explore must be stashed while the first waits on DigChoice"
        );

        // Resolve the first DigChoice: send card A to the graveyard so the
        // second explore reveals a DIFFERENT card (B).
        engine::apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();

        assert_eq!(
            state.objects[&explorer]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "second explore should add another counter after the first choice resolves"
        );
        assert!(
            state.players[0].graveyard.contains(&bolt_a),
            "declined first-explore card A must be in the graveyard"
        );
        match &state.waiting_for {
            WaitingFor::DigChoice { cards, .. } => {
                assert_eq!(
                    cards.as_slice(),
                    &[shock_b],
                    "second explore must reveal the NEW top card (B), not re-reveal A"
                );
            }
            other => panic!("expected DigChoice from second explore, got {other:?}"),
        }

        // CR 614.5: resolving the second explore's DigChoice must TERMINATE the
        // explore — the producing replacement cannot apply to its own output, so
        // there is no third explore. If the second link had lost its applied-set
        // exclusion and re-doubled, card C would be revealed here for a third
        // counter and a fresh DigChoice.
        engine::apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();

        assert_eq!(
            state.objects[&explorer]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "exactly two explores must occur — the doubler must not re-apply to itself (CR 614.5)"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "the doubled explore must terminate, not spawn a third DigChoice"
        );
        assert_eq!(
            state.players[0].library.front().copied(),
            Some(spark_c),
            "card C must be untouched on top — the doubler never explores a third time"
        );
    }

    /// CR 616.1 + CR 701.44a (issue #5272): when a multi-creature explore
    /// ("each creature you control explores") is doubled, one creature's two
    /// explores must stay CONSECUTIVE — the next creature must not explore
    /// between them. Models the `Explore(C1).sub(Explore(C2))` chain that
    /// `resolve_single_explorer` builds (Hakbal of the Surging Soul), with
    /// Topography Tracker doubling each explore. After C1's first DigChoice
    /// resolves, C1 must already have its SECOND counter while C2 has none.
    #[test]
    fn doubled_explore_keeps_one_creatures_two_explores_consecutive() {
        let mut state = GameState::new_two_player(42);

        let tracker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Topography Tracker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&tracker)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state
            .objects
            .get_mut(&tracker)
            .unwrap()
            .replacement_definitions
            .push(topography_replacement());

        let c1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "First".to_string(),
            Zone::Battlefield,
        );
        let c2 = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Second".to_string(),
            Zone::Battlefield,
        );
        for id in [c1, c2] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        // Nonlands on top so each explore pauses on a DigChoice; a land anchors
        // the bottom.
        let mut lib = Vec::new();
        for cid in 10..14 {
            let card = create_object(
                &mut state,
                CardId(cid),
                PlayerId(0),
                format!("Nonland {cid}"),
                Zone::Library,
            );
            state
                .objects
                .get_mut(&card)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Instant);
            lib.push(card);
        }
        state.players[0].library = lib.into();

        // Explore C1, then (as the printed next instruction) explore C2 — the
        // shape `resolve_single_explorer` produces for a two-creature explore.
        let second = ResolvedAbility::new(
            Effect::Explore,
            vec![TargetRef::Object(c2)],
            c1,
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::Explore,
            vec![TargetRef::Object(c1)],
            c1,
            PlayerId(0),
        )
        .sub_ability(second);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // C1's first explore paused on its DigChoice; C1 has one counter, C2 none.
        assert_eq!(
            state.objects[&c1]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
        );
        assert_eq!(
            state.objects[&c2]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            None
        );

        // Resolve C1's first DigChoice. C1's SECOND explore must run next — NOT
        // C2's — so C1 reaches two counters while C2 still has none.
        engine::apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();

        assert_eq!(
            state.objects[&c1]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "C1's two explores must be consecutive — C2 must not interleave between them"
        );
        assert_eq!(
            state.objects[&c2]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            None,
            "C2 must not have explored until C1's doubled explore fully completes"
        );

        // Drain C1's second DigChoice: the appended C2 sub must now actually
        // fire (its own doubled explore begins), proving the sub was queued
        // AFTER C1's pair rather than dropped.
        engine::apply_as_current(&mut state, GameAction::SelectCards { cards: vec![] }).unwrap();
        assert_eq!(
            state.objects[&c1]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "C1 must not explore a third time after its pair completes"
        );
        assert_eq!(
            state.objects[&c2]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "C2's explore must run once C1's doubled explore has fully resolved"
        );
    }

    #[test]
    fn explore_scry_prelude_replacement_runs_before_explore() {
        let mut state = GameState::new_two_player(42);

        let twists = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Twists and Turns".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&twists)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let replacement = ReplacementDefinition::new(ReplacementEvent::Explore)
            .execute(
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Scry {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )
                .sub_ability(AbilityDefinition::new(AbilityKind::Spell, Effect::Explore)),
            )
            .valid_card(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ));
        state
            .objects
            .get_mut(&twists)
            .unwrap()
            .replacement_definitions
            .push(replacement);

        let explorer = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Explorer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let top_card = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&top_card)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        let ability = make_explore_ability(explorer);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 614.5 + CR 701.44a: "scry 1, THEN it explores" resolves in printed
        // order through the interactive pipeline. The scry parks its choice FIRST;
        // the explore is stashed and must not run yet (no counter, no reveal).
        match &state.waiting_for {
            WaitingFor::ScryChoice { player, cards } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards.as_slice(), &[top_card]);
            }
            other => panic!("expected the scry prelude to pause first, got {other:?}"),
        }
        assert!(
            !state.objects[&explorer]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Plus1Plus1),
            "the explore must not run until the scry choice resolves"
        );
        assert!(
            state.active_ability_continuation().is_some(),
            "the explore link must be stashed while the scry waits for a choice"
        );

        // Keep the card on top; the stashed explore now runs and reveals it.
        engine::apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![top_card],
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&explorer]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "the scry prelude must still leave the creature exploring (+1/+1 counter)"
        );
        match &state.waiting_for {
            WaitingFor::DigChoice { cards, .. } => {
                assert_eq!(cards.as_slice(), &[top_card]);
            }
            other => panic!("expected the explore's nonland DigChoice, got {other:?}"),
        }
    }

    #[test]
    fn test_explore_land_goes_to_hand() {
        let mut state = GameState::new_two_player(42);
        let explorer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Jadelight Ranger".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&explorer).unwrap().set_power(Some(2));
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .set_toughness(Some(1));
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Put a land on top of library
        let land_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&land_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let ability = make_explore_ability(explorer);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 701.44a: Land revealed — no counter on explorer
        assert!(!state.objects[&explorer]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Plus1Plus1));
        // Land moved to hand
        assert!(state.players[0].hand.contains(&land_id));
        // Land removed from library
        assert!(!state.players[0].library.contains(&land_id));
    }

    #[test]
    fn test_explore_nonland_adds_counter_and_gives_choice() {
        let mut state = GameState::new_two_player(42);
        let explorer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Put a nonland on top of library
        let spell_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);

        let ability = make_explore_ability(explorer);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 701.44a: Nonland revealed — explorer gets +1/+1 counter
        assert_eq!(
            state.objects[&explorer].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1
        );

        // Player chooses to put card back on top or into graveyard
        match &state.waiting_for {
            WaitingFor::DigChoice {
                player,
                cards,
                keep_count,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0], spell_id);
                assert_eq!(*keep_count, 1);
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }
    }

    /// Build an explorer + a nonland on top of its controller's library, with a
    /// land beneath it so "top of library" is unambiguous. Returns (state, ability,
    /// explorer, nonland_id).
    fn nonland_explore_setup() -> (GameState, ResolvedAbility, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let explorer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let spell_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&spell_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        // A land beneath the revealed nonland so library-top is meaningful.
        let beneath = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Island".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&beneath)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);
        let ability = make_explore_ability(explorer);
        (state, ability, explorer, spell_id)
    }

    /// CR 701.44a: a put-back explored nonland card returns to the TOP of the
    /// library, never to hand. Regression for #2017 / #2005 (the kept card
    /// previously fell through to Zone::Hand).
    #[test]
    fn explore_nonland_put_back_goes_to_library_top_not_hand() {
        let (mut state, ability, _explorer, spell_id) = nonland_explore_setup();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Keep the revealed card (put it back on top of the library).
        let waiting = state.waiting_for.clone();
        crate::game::engine_resolution_choices::handle_resolution_choice(
            &mut state,
            waiting,
            crate::types::actions::GameAction::SelectCards {
                cards: vec![spell_id],
            },
            &mut events,
        )
        .unwrap();

        assert_eq!(
            state.players[0].library.front().copied(),
            Some(spell_id),
            "put-back explored nonland must be on top of the library"
        );
        assert!(
            !state.players[0].hand.contains(&spell_id),
            "explored nonland must never go to hand"
        );
    }

    /// CR 701.44a: declining to put the card back sends the explored nonland to
    /// the graveyard (not hand). Regression for #2017 — `up_to: false` previously
    /// forced keeping the card, removing the graveyard option entirely.
    #[test]
    fn explore_nonland_decline_goes_to_graveyard() {
        let (mut state, ability, _explorer, spell_id) = nonland_explore_setup();
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // Decline (keep 0) — put it into the graveyard.
        let waiting = state.waiting_for.clone();
        crate::game::engine_resolution_choices::handle_resolution_choice(
            &mut state,
            waiting,
            crate::types::actions::GameAction::SelectCards { cards: vec![] },
            &mut events,
        )
        .unwrap();

        assert!(
            state.players[0].graveyard.contains(&spell_id),
            "declined explored nonland must go to graveyard"
        );
        assert!(
            !state.players[0].hand.contains(&spell_id),
            "explored nonland must never go to hand"
        );
        assert!(
            !state.players[0].library.contains(&spell_id),
            "declined explored nonland must leave the library"
        );
    }

    #[test]
    fn test_explore_empty_library_adds_counter() {
        let mut state = GameState::new_two_player(42);
        let explorer = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Explorer".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&explorer)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        assert!(state.players[0].library.is_empty());

        let ability = make_explore_ability(explorer);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // With empty library, explorer still gets +1/+1 counter
        assert_eq!(
            state.objects[&explorer].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1
        );
    }

    #[test]
    fn targeted_explore_uses_target_controllers_library() {
        let mut state = GameState::new_two_player(42);
        let target = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let opponent_top = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Opponent Spell".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&opponent_top)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Sorcery);
        let _controller_top = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Controller Land".to_string(),
            Zone::Library,
        );

        let ability = ResolvedAbility::new(
            Effect::Explore,
            vec![TargetRef::Object(target)],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 701.44b: the explore is not complete until the revealed nonland
        // card's disposition, so the reveal publishes neither half of the pair.
        assert!(
            !events.iter().any(|event| matches!(
                event,
                GameEvent::Explored { .. }
                    | GameEvent::EffectResolved {
                        kind: EffectKind::Explore,
                        ..
                    }
            )),
            "the reveal must not publish the explore completion, events: {events:?}"
        );
        assert_eq!(
            state.objects[&target].counters(Reader::Outside)[&CounterType::Plus1Plus1],
            1,
            "targeted explore should put the counter on the chosen creature"
        );
        match &state.waiting_for {
            WaitingFor::DigChoice {
                player,
                cards,
                explore_completion,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(cards.as_slice(), &[opponent_top]);
                // The prompt carries the exploring permanent's identity for the
                // disposition to publish.
                assert_eq!(
                    *explore_completion,
                    Some(ExploreCompletion {
                        explorer: ObjectIncarnationRef::from_object(&state.objects[&target]),
                        revealed: Some(ExploredCard::Nonland),
                    })
                );
            }
            other => panic!("expected DigChoice from opponent library, got {other:?}"),
        }
    }

    #[test]
    fn explore_all_waits_for_choice_when_one_player_has_multiple_explorers() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "First".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Second".to_string(),
            Zone::Battlefield,
        );
        for creature in [first, second] {
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        state
            .objects
            .get_mut(&second)
            .unwrap()
            .keywords
            .push(Keyword::Hexproof);

        let ability = ResolvedAbility::new(
            Effect::ExploreAll {
                filter: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
            },
            vec![],
            ObjectId(901),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ExploreChoice {
                player,
                choosable,
                remaining,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(choosable.len(), 2);
                assert!(choosable.contains(&first));
                assert!(choosable.contains(&second));
                assert_eq!(remaining.len(), 2);
            }
            other => panic!("expected ExploreChoice, got {other:?}"),
        }
    }

    #[test]
    fn explore_all_parent_target_uses_inherited_targets() {
        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "First".to_string(),
            Zone::Battlefield,
        );
        let second = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Second".to_string(),
            Zone::Battlefield,
        );
        let outsider = create_object(
            &mut state,
            CardId(32),
            PlayerId(0),
            "Outsider".to_string(),
            Zone::Battlefield,
        );
        for creature in [first, second, outsider] {
            state
                .objects
                .get_mut(&creature)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let ability = ResolvedAbility::new(
            Effect::ExploreAll {
                filter: TargetFilter::ParentTarget,
            },
            vec![TargetRef::Object(first), TargetRef::Object(second)],
            ObjectId(902),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ExploreChoice { choosable, .. } => {
                assert_eq!(choosable.len(), 2);
                assert!(choosable.contains(&first));
                assert!(choosable.contains(&second));
                assert!(!choosable.contains(&outsider));
            }
            other => panic!("expected ExploreChoice, got {other:?}"),
        }
    }

    /// CR 701.44a (issue #1151): Jadelight Ranger explores twice — the second
    /// explore must resume after the first explore's nonland DigChoice completes.
    #[test]
    fn chained_explore_resumes_after_nonland_dig_choice() {
        let mut state = GameState::new_two_player(42);
        let ranger = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Jadelight Ranger".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&ranger)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let bolt_a = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Lightning Bolt".to_string(),
            Zone::Library,
        );
        let bolt_b = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Library,
        );
        state.players[0].library = vec![bolt_a, bolt_b].into();

        let second_explore = ResolvedAbility::new(Effect::Explore, vec![], ranger, PlayerId(0));
        let ability = ResolvedAbility::new(Effect::Explore, vec![], ranger, PlayerId(0))
            .sub_ability(second_explore);
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert!(
            matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "first explore should pause on DigChoice, got {:?}",
            state.waiting_for
        );
        assert!(
            state.active_ability_continuation().is_some(),
            "second explore must be stashed while first explore waits for DigChoice"
        );
        assert_eq!(
            state.objects[&ranger]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "first explore should add one +1/+1 counter"
        );

        let WaitingFor::DigChoice { cards, .. } = state.waiting_for.clone() else {
            unreachable!();
        };
        engine::apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![cards[0]],
            },
        )
        .unwrap();

        assert_eq!(
            state.objects[&ranger]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2),
            "second explore should add another +1/+1 counter after DigChoice resolves"
        );
    }

    /// CR 701.44c + CR 400.7: the restore predicate names exactly a
    /// replacement chain's explore whose explorer this build cannot bind — no
    /// keyed pin, not its source, nothing on the battlefield — including one
    /// nested behind another link (Twists and Turns' scry). A keyed pin or an
    /// explore no replacement produced is never named.
    #[test]
    fn unbindable_replacement_explore_predicate_spares_pinned_and_non_replacement_links() {
        use crate::types::proposed_event::AppliedReplacementKey;
        use std::collections::HashSet;

        let mut state = GameState::new_two_player(42);
        let twists = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Twists and Turns".to_string(),
            Zone::Battlefield,
        );
        let explorer = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Merfolk Branchwalker".to_string(),
            Zone::Hand,
        );
        let incarnation = state.objects[&explorer].incarnation;
        let link = |applied: bool, pins: Vec<ObjectIncarnationRef>| {
            let mut ability = ResolvedAbility::new(
                Effect::Explore,
                vec![TargetRef::Object(explorer)],
                twists,
                PlayerId(0),
            );
            if applied {
                ability.replacement_applied = HashSet::from([AppliedReplacementKey::Object {
                    source: twists,
                    index: 0,
                }]);
            }
            ability.target_incarnations = pins;
            ability
        };

        // (a) a legacy replacement link naming a departed explorer by id only.
        assert!(chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
        // (b) the same link with the keyed pin this build writes.
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![ObjectIncarnationRef::of(explorer, incarnation)])
        ));
        // (c) an explore no replacement produced.
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(false, vec![])
        ));
        // (d) the unbindable link behind a scry (the chain walk, ruling R5).
        let scry = ResolvedAbility::new(
            Effect::Scry {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            twists,
            PlayerId(0),
        )
        .sub_ability(link(true, vec![]));
        assert!(chain_has_unbindable_replacement_explore(&state, &scry));
        // Paired positive for (a): on the battlefield the live object binds.
        state.objects.get_mut(&explorer).unwrap().zone = Zone::Battlefield;
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
        // (e) CR 400.7: the explorer was exiled and returned this turn, so the
        // live object at the id is a new object the legacy link cannot be
        // proven to name: refused. The keyed pin this build writes still binds.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, explorer, Zone::Exile, &mut events);
        crate::game::zones::move_to_zone(&mut state, explorer, Zone::Battlefield, &mut events);
        let returned = &state.objects[&explorer];
        assert_eq!(returned.zone, Zone::Battlefield, "reach: returned");
        assert_ne!(returned.incarnation, incarnation, "reach: a new object");
        let returned = ObjectIncarnationRef::from_object(returned);
        assert!(chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![returned])
        ));
        // (f) CR 400.7: the resolving entry names the returned incarnation (its
        // own source stamp, or a keyed pin), so the returned object set the
        // explore up and the live binding stands. A stamp or pin naming the
        // departed incarnation is still refused.
        let resolving = |source_incarnation: u64, pins: Vec<ObjectIncarnationRef>| {
            let mut ability = ResolvedAbility::new(Effect::Explore, vec![], explorer, PlayerId(0));
            ability.source_incarnation = Some(source_incarnation);
            ability.target_incarnations = pins;
            crate::types::game_state::StackEntry {
                id: ObjectId(900),
                source_id: explorer,
                controller: PlayerId(0),
                kind: crate::types::game_state::StackEntryKind::ActivatedAbility {
                    source_id: explorer,
                    ability: Box::new(ability),
                },
            }
        };
        state.resolving_stack_entry = Some(resolving(returned.incarnation, vec![]));
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
        state.resolving_stack_entry = Some(resolving(incarnation, vec![returned]));
        assert!(!chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
        state.resolving_stack_entry = Some(resolving(
            incarnation,
            vec![ObjectIncarnationRef::of(explorer, incarnation)],
        ));
        assert!(chain_has_unbindable_replacement_explore(
            &state,
            &link(true, vec![])
        ));
    }
}
