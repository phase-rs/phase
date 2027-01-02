use crate::types::card_type::CoreType;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::zones::Zone;
use crate::{
    game::filter::{matches_target_filter, FilterContext},
    types::{
        ability::{TargetFilter, TargetRef},
        player::PlayerId,
    },
};

/// CR 702.95b-d: A soulbond pair is symmetric and both creatures can have only
/// one partner. `controller` is the player forming the pair (CR 702.95a: "another
/// unpaired creature you control") — recorded on both halves so the pair can be
/// broken if either later comes under a different player's control (CR 702.95e).
pub fn pair_objects(
    state: &mut GameState,
    first: ObjectId,
    second: ObjectId,
    controller: PlayerId,
) {
    if first == second {
        return;
    }
    break_pair(state, first);
    break_pair(state, second);
    if let Some(obj) = state.objects.get_mut(&first) {
        obj.paired_with = Some(second);
        obj.pair_controller = Some(controller);
    }
    if let Some(obj) = state.objects.get_mut(&second) {
        obj.paired_with = Some(first);
        obj.pair_controller = Some(controller);
    }
    crate::game::layers::mark_layers_full(state);
}

pub fn break_pair(state: &mut GameState, object_id: ObjectId) {
    let partner = state.objects.get_mut(&object_id).and_then(|obj| {
        obj.pair_controller = None;
        obj.paired_with.take()
    });
    if let Some(partner_id) = partner {
        if let Some(partner_obj) = state.objects.get_mut(&partner_id) {
            if partner_obj.paired_with == Some(object_id) {
                partner_obj.paired_with = None;
                partner_obj.pair_controller = None;
            }
        }
        crate::game::layers::mark_layers_full(state);
    }
}

/// CR 702.95a: The player who formed this creature's soulbond pair, if any.
pub fn pair_controller_of(state: &GameState, object_id: ObjectId) -> Option<PlayerId> {
    state
        .objects
        .get(&object_id)
        .and_then(|obj| obj.pair_controller)
}

pub fn is_unpaired_creature_you_control(
    state: &GameState,
    object_id: ObjectId,
    controller: PlayerId,
) -> bool {
    state.objects.get(&object_id).is_some_and(|obj| {
        obj.zone == Zone::Battlefield
            && obj.controller == controller
            && obj.paired_with.is_none()
            && obj.card_types.core_types.contains(&CoreType::Creature)
    })
}

pub fn legal_pair_choices(
    state: &GameState,
    source_id: ObjectId,
    controller: PlayerId,
    filter: &TargetFilter,
) -> Vec<ObjectId> {
    if !is_unpaired_creature_you_control(state, source_id, controller) {
        return Vec::new();
    }

    let ctx = FilterContext::from_source_with_controller(source_id, controller);
    state
        .battlefield
        .iter()
        .copied()
        .filter(|&object_id| {
            matches_target_filter(state, object_id, filter, &ctx)
                && is_unpaired_creature_you_control(state, object_id, controller)
        })
        .collect()
}

pub fn legal_pair_choice_refs(
    state: &GameState,
    source_id: ObjectId,
    controller: PlayerId,
    filter: &TargetFilter,
) -> Vec<TargetRef> {
    legal_pair_choices(state, source_id, controller, filter)
        .into_iter()
        .map(TargetRef::Object)
        .collect()
}

/// CR 702.95a + CR 702.95e: A soulbond pair ends if either creature leaves the
/// battlefield, stops being a creature, or comes under the control of a player
/// other than the one that formed the pair. Each creature must still be
/// controlled by its recorded pairing controller; comparing the two creatures'
/// current controllers only to each other (the previous behavior) failed to
/// break the pair when a single effect gained control of *both* halves at once
/// (e.g. Mass Manipulation taking a pair of soulbonded Wolfir), leaving the
/// +X/+X bonus erroneously active under the new controller.
pub fn cleanup_invalid_pairs(state: &mut GameState) {
    let to_break: Vec<ObjectId> = state
        .objects
        .walk_candidates()
        .filter_map(|(&id, obj)| {
            let partner_id = obj.paired_with?;
            let Some(partner) = state.objects.get(&partner_id) else {
                return Some(id);
            };
            let self_still_controlled = pair_controller_of(state, id) == Some(obj.controller);
            let partner_still_controlled =
                pair_controller_of(state, partner_id) == Some(partner.controller);
            let valid = obj.zone == Zone::Battlefield
                && partner.zone == Zone::Battlefield
                && self_still_controlled
                && partner_still_controlled
                && obj.card_types.core_types.contains(&CoreType::Creature)
                && partner.card_types.core_types.contains(&CoreType::Creature)
                && partner.paired_with == Some(id);
            (!valid).then_some(id)
        })
        .collect();

    for id in to_break {
        break_pair(state, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::scenario_db::GameScenarioDbExt;
    use crate::types::actions::GameAction;
    use crate::types::game_state::WaitingFor;
    use crate::types::mana::{ManaType, ManaUnit};
    use crate::types::object_map::sweep_test_support::assert_only_first_call_walks;
    use crate::types::phase::Phase;

    /// CR 702.95a + CR 702.95e: Wolfir Silverheart enters and its soulbond ability pairs it with
    /// Horned Turtle. The clean-up finds the pair without a production-path walk of the whole
    /// object map, keeps it while P0 controls both, and ends it when Switcheroo ("Exchange control
    /// of two target creatures.") gives the Turtle to P1.
    #[test]
    fn pair_cleanup_reads_only_walk_candidates() {
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let turtle = scenario.add_real_card(P0, "Horned Turtle", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let wolfir = scenario.add_real_card(P0, "Wolfir Silverheart", Zone::Hand, db);
        let switcheroo = scenario.add_real_card(P0, "Switcheroo", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            [ManaType::Green, ManaType::Blue]
                .into_iter()
                .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 10])
                .collect(),
        );
        let mut runner = scenario.build();
        let partners =
            |state: &GameState| [wolfir, turtle].map(|id| state.objects[&id].paired_with);

        let outcome = runner.cast(wolfir).commit().accept_optional().resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                WaitingFor::PairChoice { player: P0, source_id, choices }
                    if *source_id == wolfir && choices.as_slice() == [turtle]
            ),
            "{:?}",
            outcome.final_waiting_for()
        );
        runner
            .act(GameAction::ChoosePair {
                partner: Some(turtle),
            })
            .expect("the Turtle is a legal partner");
        let paired = [Some(turtle), Some(wolfir)];
        assert_eq!(partners(runner.state()), paired);
        let kept = assert_only_first_call_walks(&mut runner.state().clone(), |state| {
            cleanup_invalid_pairs(state);
            partners(state)
        });
        assert_eq!(kept, paired);

        runner
            .cast(switcheroo)
            .target_objects(&[turtle, bears])
            .resolve();
        runner.advance_until_stack_empty();
        let state = runner.state();
        assert_eq!(state.objects[&turtle].zone, Zone::Battlefield);
        assert_eq!(state.objects[&turtle].controller, P1);
        assert_eq!(partners(state), [None, None]);
    }
}
