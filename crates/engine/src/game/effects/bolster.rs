use crate::game::effects::counters::{
    add_counter_with_replacement, stash_pending_counter_completion,
};
use crate::game::object_reads::Reader;
use crate::game::quantity::resolve_quantity;
use crate::types::ability::{
    Effect, EffectError, EffectKind, QuantityExpr, ResolvedAbility, TargetChoiceTiming, TargetRef,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{GameState, PendingContinuation, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::CounterCause;

/// CR 701.39a: Bolster N.
///
/// "Choose a creature you control with the least toughness or tied for
/// least toughness among creatures you control. Put N +1/+1 counters
/// on that creature."
///
/// Bolster is a keyword action that "chooses" (not "targets") — hexproof and
/// shroud do not prevent bolster, and the choice is made at resolution time.
///
/// A tie is broken by the controller through a `ChooseFromZoneChoice` whose
/// continuation is this instruction itself, with N already determined; the
/// answer binds the chosen creature as its object target, and the resumed
/// instruction puts the counters on it. Keeping the instruction (rather than a
/// bare counter placement) lets a departure recompute the tie from the live
/// battlefield ([`awaits_tie_break`], [`least_toughness_creatures`]).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let count_expr = match &ability.effect {
        Effect::Bolster { count } => count.clone(),
        _ => return Ok(()),
    };

    let source_id = ability.source_id;
    let controller = ability.controller;

    let n = resolve_quantity(state, &count_expr, controller, source_id).max(0) as u32;

    // CR 701.39a + CR 608.2d: the controller broke a tie; the counters go on
    // the creature they chose.
    if let Some(chosen) = chosen_creature(ability) {
        return put_bolster_counters(state, ability, chosen, n, events);
    }

    let tied = least_toughness_creatures(state, controller);
    match tied.as_slice() {
        // CR 701.39a: If no creatures, do nothing.
        [] => Ok(()),
        // CR 701.39a: Unique minimum — auto-choose and add counters.
        [only] => put_bolster_counters(state, ability, *only, n, events),
        // CR 701.39a: Multiple creatures tied — controller chooses. The
        // continuation is this instruction with N fixed, so the answer handler
        // binds the chosen creature as its object target.
        _ => {
            let mut continuation = ResolvedAbility::new(
                Effect::Bolster {
                    count: QuantityExpr::Fixed { value: n as i32 },
                },
                vec![],
                source_id,
                controller,
            );
            // CR 701.39a + CR 608.2d: the tie is broken by a choice made while
            // the bolster resolves. Only this continuation reads its object
            // target as that choice; a bolster reached through a spell's
            // chain may carry the spell's own target (Pinion Feast's
            // destroyed flyer), which is not a creature it chose.
            continuation.target_choice_timing = TargetChoiceTiming::Resolution;
            state
                .park_ability_continuation(PendingContinuation::new(Box::new(continuation), state));
            state.set_waiting_for(WaitingFor::ChooseFromZoneChoice {
                prior_choices: Default::default(),
                player: controller,
                cards: tied,
                count: 1,
                up_to: false,
                constraint: None,
                source_id,
                reciprocal_role: None,
            });
            Ok(())
        }
    }
}

/// CR 701.39a: the creatures `controller` controls with the least toughness or
/// tied for least toughness among creatures they control, read from the live
/// battlefield (post-layer-system effective toughness). CR 702.26b: a phased-out
/// creature is treated as though it does not exist.
pub(crate) fn least_toughness_creatures(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    let creatures: Vec<(ObjectId, i32)> = state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter_map(|obj_id| {
            let obj = state.objects.get(&obj_id)?;
            if obj.controller != controller {
                return None;
            }
            if !obj
                .card_types
                .core_types
                .contains(&crate::types::card_type::CoreType::Creature)
            {
                return None;
            }
            Some((obj_id, obj.toughness(Reader::Ability).unwrap_or(0)))
        })
        .collect();
    let Some(min_toughness) = crate::game::extremum::least(creatures.iter().map(|(_, t)| *t))
    else {
        return Vec::new();
    };
    creatures
        .into_iter()
        .filter(|(_, t)| *t == min_toughness)
        .map(|(id, _)| id)
        .collect()
}

/// CR 701.39a + CR 608.2d: whether `chain` is a Bolster's tie-break still
/// waiting for its controller to choose a creature.
pub(crate) fn awaits_tie_break(chain: &ResolvedAbility) -> bool {
    is_tie_break(chain) && chosen_creature(chain).is_none()
}

/// Whether `ability` is the tie-break continuation [`resolve`] parks: a
/// Bolster whose choice is made during its resolution.
fn is_tie_break(ability: &ResolvedAbility) -> bool {
    matches!(ability.effect, Effect::Bolster { .. })
        && ability.target_choice_timing == TargetChoiceTiming::Resolution
}

/// The creature the controller chose to break a tie, bound as the tie-break
/// continuation's object target by the answer handler. Any other bolster
/// chooses nothing through its targets: an object target it inherited from
/// its spell names that spell's referent, not a creature to bolster.
fn chosen_creature(ability: &ResolvedAbility) -> Option<ObjectId> {
    if !is_tie_break(ability) {
        return None;
    }
    ability.targets.iter().find_map(|target| match target {
        TargetRef::Object(id) => Some(*id),
        TargetRef::Player(_) => None,
    })
}

/// CR 701.39a: Put N +1/+1 counters on the chosen creature.
fn put_bolster_counters(
    state: &mut GameState,
    ability: &ResolvedAbility,
    creature: ObjectId,
    n: u32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let source_id = ability.source_id;
    if n > 0
        && !add_counter_with_replacement(
            state,
            ability.controller,
            creature,
            CounterType::Plus1Plus1,
            n,
            // CR 614.16: bolster's counters are placed by a resolving ability.
            CounterCause::ResolvingEffect,
            events,
        )
    {
        stash_pending_counter_completion(state, EffectKind::Bolster, source_id);
        return Ok(());
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Bolster,
        source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::zones;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn setup_creature_with_toughness(
        state: &mut GameState,
        card_id: u32,
        toughness: i32,
    ) -> ObjectId {
        let id = zones::create_object(
            state,
            CardId(card_id as u64),
            PlayerId(0),
            format!("Creature {card_id}"),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_copiable_base_power(Some(1));
        obj.set_copiable_base_toughness(Some(toughness));
        obj.set_power(Some(1));
        obj.set_toughness(Some(toughness));
        id
    }

    fn make_bolster_ability(source_id: ObjectId, count: i32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Bolster {
                count: QuantityExpr::Fixed { value: count },
            },
            vec![],
            source_id,
            PlayerId(0),
        )
    }

    /// CR 702.26b + CR 701.39a: a phased-out creature is neither bolstered nor
    /// part of a tie, so the phased-in creature gets the counters unprompted.
    #[test]
    fn bolster_ignores_a_phased_out_creature() {
        let mut state = GameState::new_two_player(42);
        let phased_in = setup_creature_with_toughness(&mut state, 1, 3);
        let phased_out = setup_creature_with_toughness(&mut state, 2, 3);
        assert_eq!(
            least_toughness_creatures(&state, PlayerId(0)),
            vec![phased_in, phased_out],
            "reach: both are tied while phased in"
        );
        state.objects.get_mut(&phased_out).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };
        assert_eq!(
            least_toughness_creatures(&state, PlayerId(0)),
            vec![phased_in]
        );
    }

    #[test]
    fn bolster_auto_chooses_unique_minimum() {
        let mut state = GameState::new_two_player(42);
        let small = setup_creature_with_toughness(&mut state, 1, 1);
        let _big = setup_creature_with_toughness(&mut state, 2, 4);
        let ability = make_bolster_ability(small, 2);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Counters placed on the smallest creature
        let obj = state.objects.get(&small).unwrap();
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(2)
        );
        // Should NOT be waiting for a choice
        assert!(
            !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
            "Should auto-choose when unique minimum"
        );
    }

    #[test]
    fn bolster_prompts_choice_on_tied_minimum() {
        let mut state = GameState::new_two_player(42);
        let a = setup_creature_with_toughness(&mut state, 1, 2);
        let b = setup_creature_with_toughness(&mut state, 2, 2);
        let _big = setup_creature_with_toughness(&mut state, 3, 5);
        let ability = make_bolster_ability(a, 3);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Should be waiting for a choice between the two tied creatures
        match &state.waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*count, 1);
                assert!(cards.contains(&a));
                assert!(cards.contains(&b));
                assert_eq!(cards.len(), 2);
            }
            other => panic!("Expected ChooseFromZoneChoice, got {:?}", other),
        }
        // The continuation is this bolster, waiting for the tie to be broken.
        let continuation = state
            .active_ability_continuation()
            .expect("the tie-break continuation is parked");
        assert!(awaits_tie_break(&continuation.chain));
    }

    #[test]
    fn bolster_does_nothing_with_no_creatures() {
        let mut state = GameState::new_two_player(42);
        // Create a non-creature so the source_id is valid
        let id = zones::create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Enchantment".to_string(),
            Zone::Battlefield,
        );
        let ability = make_bolster_ability(id, 2);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // No events, no waiting
        assert!(events.is_empty());
    }
}
