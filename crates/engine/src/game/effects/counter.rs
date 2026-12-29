use std::collections::HashSet;

use crate::game::ability_utils::{build_resolved_from_def, declared_targets_in_chain};
use crate::game::effects::destroy::{self, DestroyOutcome};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::stack::{self, CounteredSpell};
use crate::game::static_abilities::{check_static_ability, StaticCheckContext};
use crate::game::targeting::{self, TriggeringSpell};
use crate::game::zone_pipeline::{
    self, BatchDeliveryResult, BatchMoveResult, MoveActors, PausedMoveOwner,
    SimultaneousMoveResult, ZoneMoveRequest,
};
use crate::types::ability::{
    CastFromZoneDriver, CounterSourceRider, Duration, Effect, EffectError, EffectKind,
    ResolutionCastWindow, ResolvedAbility, SpellStackToGraveyardReplacement, StaticDefinition,
    TargetFilter, TargetRef,
};
use crate::types::events::{GameEvent, Targeter};
use crate::types::game_state::{
    BatchCompletion, CastingVariant, CounterPopulation, CounterSpellDelivery, GameState,
    StackEntry, StackEntryKind,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::proposed_event::{CounterSubstitute, ProposedEvent};
use crate::types::statics::StaticMode;
use crate::types::zones::Zone;

/// CR 101.2: intrinsic, permanent-granted and resolution-created prohibitions
/// all prevent countering through the same guard, without making targeting illegal.
fn spell_cant_be_countered(state: &GameState, object_id: ObjectId) -> bool {
    let ctx = StaticCheckContext {
        source_id: Some(object_id),
        target_id: Some(object_id),
        ..Default::default()
    };
    check_static_ability(state, StaticMode::CantBeCountered, &ctx)
        || state.objects.get(&object_id).is_some_and(|obj| {
            super::super::functioning_abilities::active_static_definitions(state, obj)
                .any(|sd| sd.mode == StaticMode::CantBeCountered)
        })
        || crate::game::static_abilities::transient_cant_be_countered_prohibits(state, object_id)
}

/// Counter target spells or abilities on the stack.
/// Spells are removed from the stack and moved to graveyard.
/// Abilities are simply removed from the stack (they aren't cards).
/// Respects CantBeCountered static ability.
///
/// CR 118.12: "Counter target spell unless its controller pays {X}" is no
/// longer handled here. The unless-pay modifier travels on
/// `ResolvedAbility.unless_pay` and is intercepted by the unified pipeline
/// in `game::effects::mod` BEFORE this resolver runs. By the time we reach
/// `resolve`, either the player declined to pay (so the counter goes
/// through unconditionally) or there was no unless-pay to begin with.
///
/// CR 701.6 + CR 608.2c: If the effect carries a `source_rider`, it runs as a
/// follow-up instruction acting on the countered ability's source permanent —
/// only when an *ability* (not a spell) was countered (CR 110.1 (a permanent is on the battlefield) + CR 113.1c (a stack ability is an object whose source can be a permanent): a
/// spell is not a permanent, and neither is an ability on the stack). `CounterSourceRider::LosesAbilities` registers a
/// continuous "loses all abilities for as long as ~" static (Tidebinder);
/// `CounterSourceRider::Destroy` destroys the permanent (Teferi's Response,
/// Green Slime).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_rider = match &ability.effect {
        Effect::Counter { source_rider, .. } => source_rider.clone(),
        _ => None,
    };

    // CR 614.1a: an exile rider only names cards countered by this instruction.
    state.exile_rider_countered_ids.clear();
    let mut seen = HashSet::new();
    let targets = countered_targets(state, ability)
        .into_iter()
        .filter_map(|target| {
            let TargetRef::Object(referent) = target else {
                return None;
            };
            let entry = &state.stack[countered_stack_index(state, referent)?];
            seen.insert(entry.id).then_some(())?;
            admit_counter(state, ability, entry)
        })
        .collect();
    let mut countered_ability_source = None;
    if matches!(
        drive_counters(
            state,
            ability,
            targets,
            &mut countered_ability_source,
            events,
        ),
        BatchMoveResult::NeedsChoice
    ) {
        return Ok(());
    }

    // CR 608.2c: The rider is a follow-up instruction conditional on the prior
    // counter outcome — it runs only when an ability (not a spell) was actually
    // countered. EffectResolved is already pushed above, so an early return on a
    // mid-resolution replacement choice loses nothing.
    if let Some(source_permanent_id) = countered_ability_source {
        match source_rider {
            // CR 611.2: Apply the "loses all abilities ..." static to the
            // countered ability's source permanent (Tishana's Tidebinder).
            Some(CounterSourceRider::LosesAbilities {
                static_def,
                source_filter,
                duration,
            }) => {
                // CR 608.2c + CR 109.2 + CR 608.2h: the printed type condition
                // ("an ability of an artifact, creature, or planeswalker") is
                // asked of the countered ability's SOURCE permanent — not the
                // rider's host — against its current characteristics. A land or
                // enchantment source fails it and is left untouched. `None` is
                // the untyped "a permanent's ability" reading.
                let source_qualifies = source_filter.as_deref().is_none_or(|filter| {
                    crate::game::filter::matches_target_filter(
                        state,
                        source_permanent_id,
                        filter,
                        &crate::game::filter::FilterContext::from_ability(ability),
                    )
                });
                if source_qualifies {
                    apply_source_static(
                        state,
                        ability.source_id,
                        source_permanent_id,
                        &static_def,
                        *duration,
                    );
                }
            }
            // CR 701.8: Destroy the countered ability's source permanent
            // (Teferi's Response, Green Slime) through the shared guarded path
            // so emblem (CR 114.5), zone, and indestructible (CR 702.12b)
            // guards cannot be bypassed.
            Some(CounterSourceRider::Destroy) => {
                match destroy::destroy_single_object(
                    state,
                    source_permanent_id,
                    ability.source_id,
                    // CR 701.8: "destroy that permanent" with no "can't be
                    // regenerated" clause.
                    false,
                    events,
                ) {
                    DestroyOutcome::Completed | DestroyOutcome::Skipped => {}
                    // `state.waiting_for` is set by the replacement pipeline.
                    DestroyOutcome::NeedsChoice => return Ok(()),
                }
            }
            None => {}
        }
    }

    Ok(())
}

/// CR 701.6a + CR 113.7a: the stack entry `resolve` removes for the countered
/// referent `obj_id`: the entry whose id is `obj_id`. An entry that only has
/// `obj_id` as its source, such as a spell's own cast trigger, is a different
/// stack object and is not matched.
pub(super) fn countered_stack_index(state: &GameState, obj_id: ObjectId) -> Option<usize> {
    state.stack.iter().rposition(|e| e.id == obj_id)
}

/// CR 608.2k: the trigger event a `Counter { TriggeringSource | ParentTarget }`
/// reads "that spell" / "that ability" from, with the object that event names.
fn counter_trigger_event<'a>(
    state: &'a GameState,
    ability: &ResolvedAbility,
) -> Option<(&'a GameEvent, ObjectId)> {
    let Effect::Counter {
        target: TargetFilter::TriggeringSource | TargetFilter::ParentTarget,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let event = state.current_trigger_event.as_ref()?;
    // CR 608.2k: an ability-triggering observer ("that ability" — Strict
    // Proctor) counters the observed stack entry by its entry id.
    if let GameEvent::AbilityTriggered { stack_entry, .. } = event {
        return stack_entry.as_ref().map(|id| (event, *id));
    }
    Some((event, targeting::extract_source_from_event(event)?))
}

/// CR 701.6a: the spells or abilities a `Counter` node counters. Shared by
/// `resolve` and `stack_reach`, so a pending node is read with the resolver's
/// own binding.
pub(super) fn countered_targets(state: &GameState, ability: &ResolvedAbility) -> Vec<TargetRef> {
    let Effect::Counter { target, .. } = &ability.effect else {
        return ability.targets.clone();
    };
    // The observed occurrence was removed before placement (CR 603.3d), so
    // "that ability" names nothing on the stack: counter nothing. Explicit
    // rather than falling through to the own-source fallback, which would
    // find no entry either but only by accident. No CR number claimed for
    // the absence-of-referent plumbing itself.
    if matches!(
        target,
        TargetFilter::TriggeringSource | TargetFilter::ParentTarget
    ) && matches!(
        state.current_trigger_event,
        Some(GameEvent::AbilityTriggered {
            stack_entry: None,
            ..
        })
    ) {
        return Vec::new();
    }
    // CR 608.2k: "that spell" / "that ability" is identified through the
    // trigger event.
    if let Some((event, object_id)) = counter_trigger_event(state, ability) {
        return event_countered_referent(state, event, object_id)
            .map(TargetRef::Object)
            .into_iter()
            .collect();
    }
    targeting::resolved_targets(ability, target, state)
}

/// CR 608.2k + CR 701.6a: the referent a trigger's "that spell" / "that
/// ability" counters, given `object_id`, the object its trigger `event` names.
/// `None` counters nothing.
fn event_countered_referent(
    state: &GameState,
    event: &GameEvent,
    object_id: ObjectId,
) -> Option<ObjectId> {
    let on_stack = |id: ObjectId| state.stack.iter().any(|e| e.id == id).then_some(id);
    match event {
        // CR 601.2i + CR 400.7: the spell as it was cast; once it left the
        // stack, or was cast again, it is not "that spell".
        GameEvent::SpellCast { .. } => match targeting::triggering_spell(state) {
            Some(TriggeringSpell::OnStack(entry)) => Some(entry.id),
            Some(TriggeringSpell::Departed(_) | TriggeringSpell::Gone) | None => None,
        },
        // CR 702.21a: "that spell or ability" is the one that targeted.
        GameEvent::BecomesTarget {
            source_id,
            targeter,
            ..
        } => targeting_stack_entry(state, *source_id, *targeter),
        // CR 113.7: the event names the object that moved.
        GameEvent::ZoneChanged { .. } => state
            .stack
            .iter()
            .rev()
            .find(|e| e.source_id == object_id)
            .map(|e| e.id),
        _ => on_stack(object_id),
    }
}

/// CR 702.21a + CR 608.2k: the id of the stack entry a `BecomesTarget` event
/// records as the one that targeted. Changing that entry's targets does not
/// change which entry it is. `None` once it has left the stack, even when
/// another spell or ability of its source is still there (CR 113.7a).
fn targeting_stack_entry(
    state: &GameState,
    source_id: ObjectId,
    targeter: Option<Targeter>,
) -> Option<ObjectId> {
    let names = |entry: &&StackEntry| match targeter {
        Some(Targeter::Spell(_)) => {
            targeting::is_targeting_entry(state, entry, source_id, targeter)
        }
        Some(Targeter::Ability(ability)) => ability.stack_entry == Some(entry.id),
        // An event saved before the targeter was recorded. Restore names the
        // entry when an ability targeted
        // (`GameState::restore_or_refuse_legacy_targeting_events`), so what is
        // left is a spell that declares targets.
        None => {
            entry.id == source_id
                && matches!(entry.kind, StackEntryKind::Spell { .. })
                && entry
                    .ability()
                    .is_some_and(|ability| !declared_targets_in_chain(ability).is_empty())
        }
    };
    state.stack.iter().find(names).map(|entry| entry.id)
}

/// CR 701.6 + CR 405.1: Mass counter — iterate every stack entry and counter
/// each one that matches the class filter. Mirrors `destroy::resolve_all` in
/// shape: collect matching IDs, then run the same removal/zone-move logic the
/// single-target `resolve` uses (re-using `CR 702.34a` Flashback exile-on-
/// counter and `CR 701.6a` countered-spell-to-graveyard rules).
///
/// Stack entry matching is delegated to `targeting::stack_entry_matches_filter`
/// so `CounterAll` shares the same `StackSpell`, `StackAbility`, typed,
/// controller, and stack-target-constraint semantics as ordinary stack
/// targeting.
///
/// CR 101.2 / CR 614.5: `CantBeCountered` is honored per-entry in the same
/// loop the single-target counter uses. CR 118.12 ("unless pays") does not
/// apply: mass counter is non-targeting (CR 115.1), so no controller is given
/// the opt-out choice — and no current corpus card combines mass counter with
/// an unless-cost.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let target_filter = match &ability.effect {
        Effect::CounterAll { target } => target.clone(),
        _ => TargetFilter::None,
    };

    // CR 608.2f: decide which entries the instruction affects in the common
    // pre-action state. Stack order identifies members; it does not determine
    // which affected player gets a replacement choice first.
    let targets = state
        .stack
        .iter()
        .filter(|entry| {
            targeting::stack_entry_matches_filter(
                state,
                entry,
                &target_filter,
                ability.controller,
                ability.source_id,
            )
        })
        .filter_map(|entry| admit_counter(state, ability, entry))
        .collect();
    drive_counters(state, ability, targets, &mut None, events);
    Ok(())
}

struct AdmittedCounter {
    entry: ObjectId,
    spell: Option<AdmittedSpell>,
}

struct AdmittedSpell {
    identity: ObjectIncarnationRef,
    request: ZoneMoveRequest,
    casting_variant: CastingVariant,
    cause: Option<crate::types::ability::ThisWayCause>,
}

fn admit_counter(
    state: &GameState,
    ability: &ResolvedAbility,
    entry: &StackEntry,
) -> Option<AdmittedCounter> {
    // CR 101.2: a counter prohibition is checked before any of the other
    // entries affected by this instruction are removed.
    if spell_cant_be_countered(state, entry.id) {
        return None;
    }
    let spell = if let StackEntryKind::Spell {
        casting_variant, ..
    } = entry.kind
    {
        let identity = ObjectIncarnationRef::from_object(state.objects.get(&entry.id)?);
        let (request, cause) = counter_destination(state, ability, entry.id, casting_variant);
        Some(AdmittedSpell {
            identity,
            request,
            casting_variant,
            cause,
        })
    } else {
        None
    };
    Some(AdmittedCounter {
        entry: entry.id,
        spell,
    })
}

/// A spell another effect moves instead of letting it be countered (CR 614.6).
struct SubstitutedSpell {
    entry: ObjectId,
    casting_variant: CastingVariant,
    substitute: CounterSubstitute,
}

/// CR 614.1a + CR 616.1g: ask, for each spell about to be countered, whether another
/// effect replaces that. This precedes everything the counter would do: a replaced
/// spell "was never actually countered" (Guile ruling 2007-10-01), so the counter's
/// own destination and its "countered this way" riders never reach it.
///
/// Every spell of one instruction would be countered by the same player's spell or
/// ability, and "you control" is the only thing a printed replacement asks (Guile),
/// so either all of them are replaced or none is.
fn replace_counters(
    state: &mut GameState,
    ability: &ResolvedAbility,
    targets: Vec<AdmittedCounter>,
    events: &mut Vec<GameEvent>,
) -> (Vec<AdmittedCounter>, Vec<SubstitutedSpell>) {
    let mut countered = Vec::with_capacity(targets.len());
    let mut substituted = Vec::new();
    for target in targets {
        let substitute = target.spell.as_ref().and_then(|spell| {
            counter_substitute(state, ability, target.entry, events)
                .map(|substitute| (spell.casting_variant, substitute))
        });
        match substitute {
            Some((casting_variant, substitute)) => substituted.push(SubstitutedSpell {
                entry: target.entry,
                casting_variant,
                substitute: *substitute,
            }),
            None => countered.push(target),
        }
    }
    (countered, substituted)
}

fn counter_substitute(
    state: &mut GameState,
    ability: &ResolvedAbility,
    spell: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Option<Box<CounterSubstitute>> {
    let proposed = ProposedEvent::CounterSpell {
        object_id: spell,
        source_id: ability.source_id,
        source_controller: ability.controller,
        substitute: None,
        applied: HashSet::new(),
    };
    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(ProposedEvent::CounterSpell { substitute, .. }) => substitute,
        // `counter_applier` always hands the event back, and a mandatory
        // replacement with nothing left to order raises no choice (CR 616.1f).
        ReplacementResult::Execute(_)
        | ReplacementResult::Prevented
        | ReplacementResult::NeedsChoice(_) => {
            debug_assert!(false, "a counter replacement neither prevents nor prompts");
            state.pending_replacement = None;
            None
        }
    }
}

/// CR 614.6 + CR 608.2f: move the replaced spells, all at once, and hand back the
/// instructions printed after that move.
fn move_substituted_spells(
    state: &mut GameState,
    spells: Vec<SubstitutedSpell>,
    events: &mut Vec<GameEvent>,
) -> Option<ResolvedAbility> {
    if spells.is_empty() {
        return None;
    }
    let follow_up = substitute_follow_up(state, &spells);
    let mut requests = Vec::with_capacity(spells.len());
    for spell in spells {
        // Off the stack before its face is restored, so it is remembered as the spell
        // it was (CR 608.2h), as a countered spell is.
        let index = state
            .stack
            .iter()
            .position(|entry| entry.id == spell.entry)
            .expect("admitted stack entry must remain until it is moved");
        stack::remove_nonresolving_stack_entry_at(
            state,
            index,
            crate::game::lifecycle::DelayedTerminalDisposition::Removed,
        )
        .expect("matched entry is on the stack");
        if spell.casting_variant.restores_front_face_after_stack_exit() {
            stack::restore_alternative_spell_face_before_zone_delivery(
                state,
                spell.entry,
                spell.casting_variant,
            );
        }
        requests.push(
            ZoneMoveRequest::effect(
                spell.entry,
                spell.substitute.destination,
                spell.substitute.source_id,
            )
            .actors(MoveActors {
                performed_by: Some(spell.substitute.controller),
                ownership_actor: None,
            }),
        );
    }
    match zone_pipeline::move_objects_simultaneously(state, requests, events) {
        SimultaneousMoveResult::Done => follow_up,
        // CR 616.1: the follow-up waits for the moves to settle.
        SimultaneousMoveResult::NeedsChoice(_) => {
            super::append_to_pending_continuation(state, follow_up.map(Box::new));
            None
        }
    }
}

/// The instructions that follow the moves, about the cards they move. CR 108.2 +
/// CR 707.10: a copy of a spell isn't a card, so "that card" names nothing for it.
///
/// CR 608.2g: a player allowed to cast several spells during a resolution casts them
/// in the order they choose, so several free plays are one window over those cards.
fn substitute_follow_up(state: &GameState, spells: &[SubstitutedSpell]) -> Option<ResolvedAbility> {
    let mut plays = spells
        .iter()
        .filter(|spell| {
            state
                .objects
                .get(&spell.entry)
                .is_some_and(|object| object.is_represented_by_a_card())
        })
        .filter_map(|spell| {
            let follow_up = spell.substitute.follow_up.as_deref()?;
            Some((TargetRef::Object(spell.entry), follow_up, &spell.substitute))
        });
    let (card, follow_up, substitute) = plays.next()?;
    let mut play = build_resolved_from_def(follow_up, substitute.source_id, substitute.controller);
    let mut cards = vec![card];
    cards.extend(plays.map(|(card, ..)| card));
    if cards.len() > 1 {
        if let Effect::CastFromZone { driver, .. } = &mut play.effect {
            *driver = CastFromZoneDriver::ResolutionWindow {
                bounds: ResolutionCastWindow::UNBOUNDED,
            };
        }
        // The window is itself the "may".
        play.optional = false;
    }
    play.set_unpinned_targets(cards);
    Some(play)
}

/// CR 701.6a + CR 608.2f: cancel the entire admitted population as one action.
/// Its physical cards are a single batch, including cards with different destinations.
/// Spells whose counter is replaced (CR 614.6) are moved instead, and what follows
/// that move happens before the rest of the countering spell or ability (CR 608.2c +
/// CR 608.2g; Guile ruling 2007-10-01: "it then continues to resolve").
fn drive_counters(
    state: &mut GameState,
    ability: &ResolvedAbility,
    targets: Vec<AdmittedCounter>,
    countered_ability_source: &mut Option<ObjectId>,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    let (targets, substituted) = replace_counters(state, ability, targets, events);
    let follow_up = move_substituted_spells(state, substituted, events);
    let mut population = CounterPopulation {
        source_id: ability.source_id,
        parent_entry: state.resolving_stack_entry.as_ref().map(|entry| entry.id),
        kind: EffectKind::from(&ability.effect),
        track_result: super::resolution_next_needs_tracked_set(state, ability),
        countered: Vec::with_capacity(targets.len()),
    };
    let mut victims = Vec::new();
    let mut requests = Vec::new();
    for target in targets {
        let index = state
            .stack
            .iter()
            .position(|entry| entry.id == target.entry)
            .expect("admitted stack entry must remain until its simultaneous cancellation");
        let removed = stack::remove_nonresolving_stack_entry_at(
            state,
            index,
            crate::game::lifecycle::DelayedTerminalDisposition::Countered,
        )
        .expect("matched entry is on the stack");
        events.push(GameEvent::SpellCountered {
            object_id: target.entry,
            countered_by: ability.source_id,
            countered_by_controller: ability.controller,
        });
        if let Some(spell) = target.spell {
            if spell.cause.is_some() {
                state.exile_rider_countered_ids.push(target.entry);
            }
            if spell.casting_variant.restores_front_face_after_stack_exit() {
                super::super::stack::restore_alternative_spell_face_before_zone_delivery(
                    state,
                    target.entry,
                    spell.casting_variant,
                );
            }
            victims.push(CounterSpellDelivery {
                spell: CounteredSpell::from_removed(removed, spell.identity),
                destination: spell.request.to,
            });
            requests.push(spell.request);
            population.countered.push((target.entry, spell.cause));
        } else {
            *countered_ability_source = Some(removed.entry.source_id);
            population.countered.push((target.entry, None));
            stack::report_countered_ability(removed, events);
        }
    }
    if !requests.is_empty() {
        let batch_depth = state.resolution_stack.capture_child_boundary();
        let result = if population.countered.len() > 1 {
            zone_pipeline::move_countered_population(state, requests, events)
        } else {
            zone_pipeline::move_objects_returning_group(state, requests, events)
        };
        if let BatchDeliveryResult::NeedsChoice(parked) = result {
            state.staged_population_parent =
                Some(crate::types::game_state::StagedPopulationParent {
                    group: parked.0.group(),
                    batch_depth,
                });
            let completion = BatchCompletion::CounterDelivery {
                group_id: parked.0.group(),
                victims,
                population: Box::new(population),
            };
            zone_pipeline::defer_completion_on_paused_move(
                state,
                PausedMoveOwner::Batch(parked),
                completion,
            );
            super::append_to_pending_continuation(state, follow_up.map(Box::new));
            return BatchMoveResult::NeedsChoice;
        }
    }
    for victim in victims {
        victim.spell.finish_delivery(events);
    }
    events.push(GameEvent::EffectResolved {
        kind: population.kind,
        source_id: population.source_id,
        subject: None,
    });
    if let Some(follow_up) = follow_up {
        let _ = super::resolve_ability_chain(state, &follow_up, events, 1);
        if super::waits_for_resolution_choice(&state.waiting_for) {
            return BatchMoveResult::NeedsChoice;
        }
    }
    BatchMoveResult::Done
}

pub(crate) fn resume_counter_delivery(
    state: &mut GameState,
    victims: Vec<CounterSpellDelivery>,
    population: CounterPopulation,
    events: &mut Vec<GameEvent>,
) -> BatchMoveResult {
    for victim in victims {
        victim.spell.finish_delivery(events);
    }
    // CR 608.2m: the counter instruction already began resolving. Hand
    // back what it actually countered even if its controller has left; the
    // remaining instructions determine which of their actions are possible.
    if state.game_end.is_none() {
        if population.track_result {
            super::publish_tracked_set_with_causes(state, population.countered);
        }
        events.push(GameEvent::EffectResolved {
            kind: population.kind,
            source_id: population.source_id,
            subject: None,
        });
    }
    BatchMoveResult::Done
}

fn counter_destination(
    state: &GameState,
    ability: &ResolvedAbility,
    obj_id: ObjectId,
    casting_variant: CastingVariant,
) -> (ZoneMoveRequest, Option<crate::types::ability::ThisWayCause>) {
    let exiles_on_counter = casting_variant.replaces_stack_to_graveyard_with_exile()
        || stack::spell_is_exiled_on_leaving_stack(state, obj_id, casting_variant);
    let countered_spell_zone = match &ability.effect {
        Effect::Counter {
            countered_spell_zone,
            ..
        } => countered_spell_zone.as_ref(),
        _ => None,
    };
    let exile_rider = matches!(&ability.effect, Effect::Counter { .. })
        .then_some(ability)
        .and_then(|ability| ability.sub_ability.as_deref())
        .filter(|sub| super::cast_from_zone::graveyard_exile_rider_applies_to(state, sub, obj_id));
    let exile_instead_of_graveyard_on_counter = exile_rider.is_some();
    // CR 122.1 + CR 614.1a: the counters the applying rider puts
    // on the card it exiles (Delay: "exile it with three time
    // counters on it", issue #8795) travel with the move, so the
    // zone pipeline stamps them through the same counter
    // authority every other entry counter uses.
    let rider_entry_counters = exile_rider
        .map(|sub| super::cast_from_zone::graveyard_exile_rider_entry_counters(state, sub, obj_id))
        .unwrap_or_default();
    // CR 701.6a + CR 614.1a: choose the countered spell's
    // destination. Exile precedence (alt-cost keyword exile-on-
    // stack-exit, or the graveyard-exile sub-ability rider) wins
    // over the library/hand redirect, which itself wins over the
    // default graveyard rule. `library_position` carries the
    // top/bottom placement so the pipeline routes through
    // `move_to_library_at_index` (no auto-shuffle).
    let mut library_position = None;
    let dest = if exiles_on_counter || exile_instead_of_graveyard_on_counter {
        Zone::Exile
    } else {
        match countered_spell_zone {
            Some(SpellStackToGraveyardReplacement::Hand) => Zone::Hand,
            Some(SpellStackToGraveyardReplacement::Library { position }) => {
                library_position = Some(position.clone());
                Zone::Library
            }
            // CR 614.1a: `Exile` is a member of the shared
            // destination type (cast-this-way rider), but the
            // COUNTER parser never emits it — exile-on-counter is
            // handled by the `exile_instead_of_graveyard_on_counter`
            // branch above, so reaching here would mean a redundant
            // (not double) exile. Kept as an explicit arm to keep
            // the match exhaustive without a wildcard.
            Some(SpellStackToGraveyardReplacement::Exile) => Zone::Exile,
            None => Zone::Graveyard,
        }
    };
    let mut req = ZoneMoveRequest::effect(obj_id, dest, ability.source_id);
    if !rider_entry_counters.is_empty() {
        req = req.with_counters(rider_entry_counters);
    }
    if let Some(position) = library_position {
        // CR 701.6a + CR 614.1a: place at the named library
        // position (Memory Lapse top / Spell Crumple bottom)
        // rather than shuffling in.
        req = req.at_library_position(position);
    }
    (
        req,
        exile_instead_of_graveyard_on_counter
            .then_some(crate::types::ability::ThisWayCause::Exiled),
    )
}

/// CR 611.2: Register a transient continuous effect for a counter's
/// `CounterSourceRider::LosesAbilities` static.
///
/// The effect targets the countered ability's source permanent and persists
/// for the rider's `duration` (Tishana: `Duration::WhileHostOnBattlefield` —
/// "for as long as this creature remains on the battlefield", a CR 611.2b
/// state reading that a phase-out of the counter source also ends,
/// CR 702.26f).
fn apply_source_static(
    state: &mut GameState,
    counter_source_id: ObjectId,
    source_permanent_id: ObjectId,
    static_def: &StaticDefinition,
    duration: Duration,
) {
    // Only apply if the source permanent is still on the battlefield
    if !state.battlefield.contains(&source_permanent_id) {
        return;
    }

    let controller = state
        .objects
        .get(&counter_source_id)
        .map(|o| o.controller)
        .unwrap_or_default();

    state.add_transient_continuous_effect(
        counter_source_id,
        controller,
        duration,
        TargetFilter::SpecificObject {
            id: source_permanent_id,
        },
        static_def.modifications.clone(),
        static_def.condition.clone(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        ContinuousModification, ControllerRef, Duration, Effect, FilterProp, KeywordAction,
        StaticDefinition, TargetFilter, TypeFilter, TypedFilter,
    };
    use crate::types::card_type::{CardType, CoreType};
    use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::player::PlayerId;
    use crate::types::statics::StaticMode;

    /// CR 614.6: a graveyard→exile `Moved` redirect (Rest in Peace / Leyline of
    /// the Void class): "if a card would be put into a graveyard from anywhere,
    /// exile it instead."
    fn graveyard_exile_redirect() -> crate::types::ability::ReplacementDefinition {
        use crate::types::ability::{AbilityDefinition, AbilityKind, ReplacementDefinition};
        use crate::types::replacements::ReplacementEvent;
        use crate::types::zones::EtbTapState;
        ReplacementDefinition::new(ReplacementEvent::Moved)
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
                    enter_tapped: EtbTapState::Unspecified,
                    enters_attacking: false,
                    up_to: false,
                    enter_with_counters: vec![],
                    conditional_enter_with_counters: vec![],
                    face_down_profile: None,
                    enters_modified_if: None,
                },
            ))
            .description("If a card would be put into a graveyard, exile it instead.".to_string())
    }

    /// C3 discriminating test (PLAN §8 Risk #3): a countered spell now leaves the
    /// stack through the zone-change pipeline, so a graveyard→exile `Moved`
    /// redirect (Rest in Peace) fires on it — the countered spell ends in EXILE,
    /// not the graveyard.
    ///
    /// FAILS on the pre-C3 raw `move_to_zone(state, obj_id, Zone::Graveyard, ..)`
    /// delivery: that never proposed the inner ZoneChange, so the redirect was
    /// silently dropped and the spell reached the graveyard.
    #[test]
    fn countered_spell_honors_rest_in_peace_graveyard_to_exile_redirect() {
        let mut state = GameState::new_two_player(42);

        // Rest in Peace on the battlefield: a global graveyard→exile redirect.
        let rip = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Rest in Peace".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&rip).unwrap().replacement_definitions =
            vec![graveyard_exile_redirect()].into();

        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Doomed Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty(), "spell countered (off the stack)");
        // The discriminating assertions: the redirect sent it to exile, NOT the
        // graveyard.
        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "Rest in Peace must redirect the countered spell to exile"
        );
        assert!(
            !state.players[1].graveyard.contains(&obj_id),
            "the countered spell must NOT reach the graveyard under Rest in Peace"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::SpellCountered { .. })),
            "a SpellCountered event must still fire"
        );
    }

    #[test]
    fn counter_removes_from_stack_and_moves_to_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty());
        assert!(state.players[1].graveyard.contains(&obj_id));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCountered { .. })));
    }

    // Double Negative reads “Counter up to two target spells.” Its optional
    // two-target announcement is not yet admitted by the parser. This checks
    // the resolver's already-bound target list without claiming cast coverage.
    #[test]
    fn targeted_counter_settles_every_bound_spell_once() {
        let mut state = GameState::new_two_player(42);
        let mut targets = Vec::new();
        for name in ["Lightning Bolt", "Shock"] {
            let id = create_object(&mut state, CardId(1), PlayerId(1), name.into(), Zone::Stack);
            state.stack.push_back(StackEntry {
                id,
                source_id: id,
                controller: PlayerId(1),
                kind: StackEntryKind::Spell {
                    card_id: CardId(1),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
            targets.push(id);
        }
        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackSpell,
                source_rider: None,
                countered_spell_zone: None,
            },
            targets.iter().copied().map(TargetRef::Object).collect(),
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        for id in targets {
            assert!(state.players[1].graveyard.contains(&id));
            assert_eq!(
                events.iter().filter(|event| matches!(event,
                    GameEvent::StackResolved { object_id, outcome: crate::types::events::StackResolutionOutcome::Countered }
                        if *object_id == id)).count(),
                1
            );
        }
    }

    #[test]
    fn graveyard_permission_exile_rider_exiles_countered_spell() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::GraveyardPermission {
                    source: ObjectId(200),
                    frequency: crate::types::statics::CastFrequency::OncePerTurn,
                    slot_type: None,
                    graveyard_destination_replacement: Some(Zone::Exile),
                },
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty());
        assert!(state.exile.contains(&obj_id));
        assert!(!state.players[1].graveyard.contains(&obj_id));
    }

    #[test]
    fn counter_exile_rider_exiles_countered_spell_without_graveyard() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Countered Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let exile_rider = ResolvedAbility::new(
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                destination: Zone::Exile,
                origin: Some(Zone::Graveyard),
                target: TargetFilter::ParentTarget,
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
            ObjectId(100),
            PlayerId(0),
        );
        let mut ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(exile_rider));
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&obj_id].zone, Zone::Exile);
        assert!(!state.players[1].graveyard.contains(&obj_id));
    }

    #[test]
    fn cant_be_countered_spell_stays_on_stack() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Uncounterable".to_string(),
            Zone::Stack,
        );
        // Add CantBeCountered static definition to the spell
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(StaticMode::CantBeCountered));
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Spell should still be on the stack (not countered)
        assert_eq!(state.stack.len(), 1);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCountered { .. })));
    }

    #[test]
    fn counter_ability_applies_source_static_to_counter_source() {
        let mut state = GameState::new_two_player(42);

        // Source permanent on the battlefield (e.g., a creature whose ability was activated)
        let source_permanent = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Source Creature".to_string(),
            Zone::Battlefield,
        );

        // Tidebinder on the battlefield (the counter source)
        let tidebinder = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Tidebinder".to_string(),
            Zone::Battlefield,
        );

        // Triggered ability on the stack (from the source creature)
        let ability_on_stack = ObjectId(999);
        state.stack.push_back(StackEntry {
            id: ability_on_stack,
            source_id: source_permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source_permanent,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Dummy".to_string(),
                        description: None,
                    },
                    vec![],
                    source_permanent,
                    PlayerId(1),
                )),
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

        let source_static = StaticDefinition::continuous()
            .modifications(vec![ContinuousModification::RemoveAllAbilities]);

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
                source_rider: Some(CounterSourceRider::LosesAbilities {
                    static_def: Box::new(source_static),
                    source_filter: None,
                    duration: Box::new(Duration::UntilHostLeavesPlay),
                }),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(ability_on_stack)],
            tidebinder,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // Ability should be removed from stack
        assert!(state.stack.is_empty(), "ability should be countered");

        // Should register a transient continuous effect targeting the source permanent
        assert_eq!(
            state.transient_continuous_effects.len(),
            1,
            "Should have one transient continuous effect"
        );
        let tce = &state.transient_continuous_effects[0];
        assert_eq!(tce.source_id, tidebinder, "source should be Tidebinder");
        assert_eq!(
            tce.affected,
            TargetFilter::SpecificObject {
                id: source_permanent
            },
            "should target the source permanent"
        );
        assert_eq!(
            tce.duration,
            Duration::UntilHostLeavesPlay,
            "should persist while Tidebinder is on battlefield"
        );
        assert_eq!(
            tce.modifications,
            vec![ContinuousModification::RemoveAllAbilities],
            "should remove all abilities"
        );
    }

    /// Discriminating guard for the `CounterSourceRider::LosesAbilities.duration`
    /// field-threading: the registered TCE's duration must come from the RIDER'S
    /// field, not a hard-coded `Duration::UntilHostLeavesPlay` in
    /// `apply_source_static`. Uses a deliberately non-default duration
    /// (`UntilEndOfTurn`) so a reverted resolver (literal constant) FAILS this
    /// assertion. Non-vacuity: the two SBA-adjacent asserts prove the counter
    /// actually fired (stack emptied) and a TCE was registered before we read
    /// its duration.
    #[test]
    fn counter_ability_source_static_duration_comes_from_rider_field() {
        let mut state = GameState::new_two_player(42);

        let source_permanent = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Source Creature".to_string(),
            Zone::Battlefield,
        );
        let tidebinder = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Tidebinder".to_string(),
            Zone::Battlefield,
        );

        let ability_on_stack = ObjectId(999);
        state.stack.push_back(StackEntry {
            id: ability_on_stack,
            source_id: source_permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source_permanent,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Dummy".to_string(),
                        description: None,
                    },
                    vec![],
                    source_permanent,
                    PlayerId(1),
                )),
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

        let source_static = StaticDefinition::continuous()
            .modifications(vec![ContinuousModification::RemoveAllAbilities]);

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
                source_rider: Some(CounterSourceRider::LosesAbilities {
                    static_def: Box::new(source_static),
                    source_filter: None,
                    // Non-default sentinel: the resolver must thread THIS value.
                    duration: Box::new(Duration::UntilEndOfTurn),
                }),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(ability_on_stack)],
            tidebinder,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // Reach-guards: the counter must have fired and installed a TCE, so the
        // duration read below is not vacuously against an absent effect.
        assert!(state.stack.is_empty(), "ability should be countered");
        assert_eq!(
            state.transient_continuous_effects.len(),
            1,
            "the loses-abilities TCE must be registered"
        );
        assert_eq!(
            state.transient_continuous_effects[0].duration,
            Duration::UntilEndOfTurn,
            "TCE duration must be threaded from the rider field, not hard-coded"
        );
    }

    #[test]
    fn counter_spell_does_not_apply_source_static() {
        let mut state = GameState::new_two_player(42);

        let tidebinder = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Tidebinder".to_string(),
            Zone::Battlefield,
        );

        // A spell on the stack (not an ability)
        let spell_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: spell_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let source_static = StaticDefinition::continuous()
            .modifications(vec![ContinuousModification::RemoveAllAbilities]);

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: Some(CounterSourceRider::LosesAbilities {
                    static_def: Box::new(source_static),
                    source_filter: None,
                    duration: Box::new(Duration::UntilHostLeavesPlay),
                }),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(spell_id)],
            tidebinder,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // Spell countered, but the rider should NOT be applied (it's a spell,
        // not an ability — CR 110.1 / CR 701.8a).
        assert!(
            state.transient_continuous_effects.is_empty(),
            "source_rider should not apply when countering a spell"
        );
    }

    /// CR 701.8: Countering an *ability* with the Destroy rider destroys the
    /// ability's source permanent (Teferi's Response, Green Slime).
    #[test]
    fn counter_ability_destroy_rider_destroys_source_permanent() {
        let mut state = GameState::new_two_player(42);

        // The source permanent whose ability is on the stack.
        let source_permanent = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Source Creature".to_string(),
            Zone::Battlefield,
        );

        // The counter source (e.g. Green Slime).
        let counter_source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Green Slime".to_string(),
            Zone::Battlefield,
        );

        let ability_on_stack = ObjectId(999);
        state.stack.push_back(StackEntry {
            id: ability_on_stack,
            source_id: source_permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source_permanent,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Dummy".to_string(),
                        description: None,
                    },
                    vec![],
                    source_permanent,
                    PlayerId(1),
                )),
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

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
                source_rider: Some(CounterSourceRider::Destroy),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(ability_on_stack)],
            counter_source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // CR 701.6a: ability removed from the stack.
        assert!(state.stack.is_empty(), "ability should be countered");
        // CR 701.8a: the source permanent moved battlefield → graveyard.
        assert!(
            !state.battlefield.contains(&source_permanent),
            "source permanent should leave the battlefield"
        );
        assert!(
            state.players[1].graveyard.contains(&source_permanent),
            "source permanent should be in its owner's graveyard"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == source_permanent)),
            "a destroy event should fire for the source permanent"
        );
    }

    /// CR 701.8 + CR 109.2: the Destroy rider ("if a permanent's ability is
    /// countered this way") carries no type gate, so it destroys a LAND source
    /// too — only the typed Tidebinder-class rider
    /// (`LosesAbilities::source_filter`) restricts by type.
    #[test]
    fn counter_ability_destroy_rider_still_destroys_a_land_source() {
        let mut state = GameState::new_two_player(42);
        let source_permanent = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Source Land".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source_permanent).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.base_card_types = obj.card_types.clone();
        }
        let counter_source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Green Slime".to_string(),
            Zone::Battlefield,
        );
        let ability_on_stack = ObjectId(999);
        state.stack.push_back(StackEntry {
            id: ability_on_stack,
            source_id: source_permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source_permanent,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Dummy".to_string(),
                        description: None,
                    },
                    vec![],
                    source_permanent,
                    PlayerId(1),
                )),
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
        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
                source_rider: Some(CounterSourceRider::Destroy),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(ability_on_stack)],
            counter_source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        assert!(state.stack.is_empty(), "reach-guard: ability countered");
        assert!(
            !state.battlefield.contains(&source_permanent),
            "the untyped Destroy rider must still destroy a land source"
        );
    }

    /// CR 701.8a / CR 110.1 discriminator: countering a *spell* with the Destroy
    /// rider destroys nothing — a spell on the stack is not a permanent, so the
    /// rider does not fire. (This is the spell-vs-ability gate, the structural
    /// encoding of "if a permanent's ability is countered this way".)
    #[test]
    fn counter_spell_destroy_rider_destroys_nothing() {
        let mut state = GameState::new_two_player(42);

        let counter_source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Teferi's Response".to_string(),
            Zone::Battlefield,
        );

        // A battlefield permanent recorded as the countered spell's stack
        // `source_id`. This is the sharp CR 110.1 discriminator: if the rider
        // fired on the spell-vs-ability gate's *wrong* (spell) side, this
        // battlefield permanent would be destroyed. The spell-vs-ability gate
        // must skip the rider entirely for spells, so this permanent survives —
        // independent of the destroy zone guard.
        let decoy_permanent = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Decoy Creature".to_string(),
            Zone::Battlefield,
        );

        // A spell on the stack (not an ability), whose `source_id` points at a
        // battlefield permanent.
        let spell_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell_id,
            source_id: decoy_permanent,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: Some(CounterSourceRider::Destroy),
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(spell_id)],
            counter_source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // CR 701.6a: the spell was countered into its owner's graveyard.
        assert!(state.stack.is_empty(), "spell should be countered");
        assert!(state.players[1].graveyard.contains(&spell_id));
        // CR 701.8a / CR 110.1: a countered spell is not a permanent — the
        // rider does not fire, so the battlefield permanent recorded as the
        // spell's source survives and no destroy event is produced.
        assert!(
            state.battlefield.contains(&decoy_permanent),
            "the destroy rider must not fire when a spell is countered (CR 110.1)"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::CreatureDestroyed { .. })),
            "no destroy event should fire when a spell is countered"
        );
    }

    #[test]
    fn flashback_spell_exiles_when_countered() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Flashback Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Flashback,
                actual_mana_spent: 0,
            },
        });

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // CR 702.34a: Flashback spell should exile when countered, not go to graveyard.
        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "Flashback spell should be exiled when countered"
        );
    }

    #[test]
    fn jumpstart_spell_exiles_when_countered() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Jump-start Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::JumpStart,
                actual_mana_spent: 0,
            },
        });

        let counter_ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &counter_ability, &mut events).unwrap();

        // CR 702.133a: "exile this card instead of putting it anywhere else any
        // time it would leave the stack" — a countered jump-started spell exiles,
        // it does not go to the graveyard.
        assert_eq!(
            state.objects[&obj_id].zone,
            Zone::Exile,
            "Jump-start spell should be exiled when countered, not put in the graveyard"
        );
    }

    /// CR 118.12 (M1 fold): Post the 2026-05-09 fold, the counter resolver
    /// has no bespoke `unless_pay` branch — the modifier flows through the
    /// generic `ResolvedAbility.unless_pay` path in `effects::mod`. This
    /// test guards against re-introducing a counter-specific branch by
    /// verifying that the resolver itself unconditionally counters when
    /// invoked directly with no `unless_pay` (the `unless_pay` is consumed
    /// upstream before the ability reaches `counter::resolve`).
    #[test]
    fn counter_resolver_unconditionally_counters_when_unless_pay_consumed_upstream() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: obj_id,
            source_id: obj_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        // Build a Counter ability — no unless_pay set on the ResolvedAbility,
        // mirroring what reaches `counter::resolve` after the unified
        // `unless_pay` interceptor strips the modifier from `pending_effect`.
        let ability = ResolvedAbility::new(
            Effect::Counter {
                target: TargetFilter::Any,
                source_rider: None,
                countered_spell_zone: None,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Spell counters unconditionally — the resolver does not search for
        // an unless modifier on `ability.unless_pay`, because the runtime
        // owns that gate at the call layer above.
        assert!(state.stack.is_empty(), "spell should be countered");
        assert!(state.players[1].graveyard.contains(&obj_id));
    }

    /// CR 701.6 + CR 405.1: Mass counter iterates the stack and counters every
    /// spell matching the class filter. Mixed-population test: P1 has two
    /// spells (matched by `StackSpell + Card + controller: Opponent`), P0 has one
    /// spell and one ability on the stack. Only P1's spells should leave the stack.
    #[test]
    fn test_counter_all_opponent_spells_filters_own_spells() {
        let mut state = GameState::new_two_player(42);
        // P1 (opponent of P0) has two spells on the stack.
        let p1_spell_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Lightning Bolt".to_string(),
            Zone::Stack,
        );
        let p1_spell_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Counterspell".to_string(),
            Zone::Stack,
        );
        // P0 has one spell on the stack — should NOT be countered.
        let p0_spell = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Healing Salve".to_string(),
            Zone::Stack,
        );
        let p1_ability = ObjectId(901);
        // Stamp Instant card_type onto each so the filter evaluator
        // classifies them as Card/Spell objects.
        for id in [p1_spell_a, p1_spell_b, p0_spell] {
            let card_type = CardType {
                core_types: vec![CoreType::Instant],
                ..Default::default()
            };
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }
        for (id, controller) in [
            (p1_spell_a, PlayerId(1)),
            (p1_spell_b, PlayerId(1)),
            (p0_spell, PlayerId(0)),
        ] {
            state.stack.push_back(StackEntry {
                id,
                source_id: id,
                controller,
                kind: StackEntryKind::Spell {
                    card_id: CardId(0),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }
        state.stack.push_back(StackEntry {
            id: p1_ability,
            source_id: p1_spell_a,
            controller: PlayerId(1),
            kind: StackEntryKind::TriggeredAbility {
                source_id: p1_spell_a,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Draw {
                        count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                    vec![],
                    p1_spell_a,
                    PlayerId(1),
                )),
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

        let opponent_spell_filter = TargetFilter::And {
            filters: vec![
                TargetFilter::StackSpell,
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Card],
                    controller: Some(ControllerRef::Opponent),
                    properties: vec![FilterProp::InZone { zone: Zone::Stack }],
                }),
            ],
        };

        // Glen Elendra-shape ability — controller is P0, so "your opponents"
        // resolves to P1.
        let ability = ResolvedAbility::new(
            Effect::CounterAll {
                target: opponent_spell_filter,
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // P1's spells were countered → graveyard, removed from stack.
        assert_eq!(
            state.stack.len(),
            2,
            "P0's spell and P1's stack ability remain, P1's two spells countered"
        );
        assert!(state.stack.iter().any(|entry| entry.id == p0_spell));
        assert!(state.stack.iter().any(|entry| entry.id == p1_ability));
        assert!(state.players[1].graveyard.contains(&p1_spell_a));
        assert!(state.players[1].graveyard.contains(&p1_spell_b));
        assert!(!state.players[0].graveyard.contains(&p0_spell));
        // Two SpellCountered events emitted.
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::SpellCountered { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn test_counter_all_artifact_spells_uses_composed_stack_spell_filter() {
        let mut state = GameState::new_two_player(42);
        let artifact_spell = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Arcane Signet".to_string(),
            Zone::Stack,
        );
        let instant_spell = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Opt".to_string(),
            Zone::Stack,
        );

        {
            let card_type = CardType {
                core_types: vec![CoreType::Artifact],
                ..Default::default()
            };
            let obj = state.objects.get_mut(&artifact_spell).unwrap();
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }
        {
            let card_type = CardType {
                core_types: vec![CoreType::Instant],
                ..Default::default()
            };
            let obj = state.objects.get_mut(&instant_spell).unwrap();
            obj.card_types = card_type.clone();
            obj.base_card_types = card_type;
        }

        for id in [artifact_spell, instant_spell] {
            state.stack.push_back(StackEntry {
                id,
                source_id: id,
                controller: PlayerId(1),
                kind: StackEntryKind::Spell {
                    card_id: CardId(0),
                    ability: None,
                    casting_variant: CastingVariant::Normal,
                    actual_mana_spent: 0,
                },
            });
        }

        let ability = ResolvedAbility::new(
            Effect::CounterAll {
                target: TargetFilter::And {
                    filters: vec![
                        TargetFilter::StackSpell,
                        TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Artifact],
                            controller: None,
                            properties: vec![FilterProp::InZone { zone: Zone::Stack }],
                        }),
                    ],
                },
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack.iter().next().unwrap().id, instant_spell);
        assert!(state.players[1].graveyard.contains(&artifact_spell));
        assert!(!state.players[1].graveyard.contains(&instant_spell));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::SpellCountered { object_id, .. } if *object_id == artifact_spell))
                .count(),
            1
        );
    }

    /// CR 113.3 + CR 405.1: "Counter all abilities" — the resolver matches
    /// every activated/triggered ability on the stack, including keyword actions, via
    /// `TargetFilter::StackAbility { controller: None, tag: None, kind: None }` and removes the entry without moving any
    /// card to a graveyard (abilities aren't cards).
    #[test]
    fn test_counter_all_abilities_removes_ability_entries() {
        let mut state = GameState::new_two_player(42);
        let perm = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Source Permanent".to_string(),
            Zone::Battlefield,
        );

        // Two triggered abilities + one activated ability + one keyword action
        // + one spell on stack.
        let trig_a = ObjectId(901);
        let trig_b = ObjectId(902);
        let act = ObjectId(903);
        let keyword_action = ObjectId(904);
        let spell = create_object(
            &mut state,
            CardId(20),
            PlayerId(1),
            "Spell".to_string(),
            Zone::Stack,
        );
        for ab_id in [trig_a, trig_b] {
            state.stack.push_back(StackEntry {
                id: ab_id,
                source_id: perm,
                controller: PlayerId(1),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: perm,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Unimplemented {
                            name: "Trig".to_string(),
                            description: None,
                        },
                        vec![],
                        perm,
                        PlayerId(1),
                    )),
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
        state.stack.push_back(StackEntry {
            id: act,
            source_id: perm,
            controller: PlayerId(1),
            kind: StackEntryKind::ActivatedAbility {
                source_id: perm,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "Act".to_string(),
                        description: None,
                    },
                    vec![],
                    perm,
                    PlayerId(1),
                )),
            },
        });
        state.stack.push_back(StackEntry {
            id: keyword_action,
            source_id: perm,
            controller: PlayerId(1),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::Crew {
                    source: ObjectIncarnationRef::from_object(&state.objects[&perm]),
                    paid_creature_ids: vec![],
                },
            },
        });
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(20),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });

        let ability = ResolvedAbility::new(
            Effect::CounterAll {
                target: TargetFilter::StackAbility {
                    controller: None,
                    tag: None,
                    kind: None,
                },
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // All four ability/action entries removed; spell remains on stack.
        assert_eq!(state.stack.len(), 1, "only the spell remains");
        assert_eq!(state.stack.iter().next().unwrap().id, spell);
        // No card moved to graveyard (abilities aren't cards).
        assert!(state.players[1].graveyard.is_empty());
        // Four SpellCountered events for the ability/action entries.
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::SpellCountered { .. }))
                .count(),
            4
        );
    }

    #[test]
    fn test_counter_all_opponent_abilities_preserves_your_abilities() {
        let mut state = GameState::new_two_player(42);
        let your_perm = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Your Source".to_string(),
            Zone::Battlefield,
        );
        let opponent_perm = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Opponent Source".to_string(),
            Zone::Battlefield,
        );
        let your_ability = ObjectId(910);
        let opponent_ability = ObjectId(911);
        for (entry_id, source_id, controller) in [
            (your_ability, your_perm, PlayerId(0)),
            (opponent_ability, opponent_perm, PlayerId(1)),
        ] {
            state.stack.push_back(StackEntry {
                id: entry_id,
                source_id,
                controller,
                kind: StackEntryKind::TriggeredAbility {
                    source_id,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Draw {
                            count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                            target: TargetFilter::Controller,
                        },
                        vec![],
                        source_id,
                        controller,
                    )),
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

        let ability = ResolvedAbility::new(
            Effect::CounterAll {
                target: TargetFilter::StackAbility {
                    controller: Some(ControllerRef::Opponent),
                    tag: None,
                    kind: None,
                },
            },
            vec![],
            ObjectId(999),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack.iter().next().unwrap().id, your_ability);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::SpellCountered { object_id, .. } if *object_id == opponent_ability))
                .count(),
            1
        );
    }
}
