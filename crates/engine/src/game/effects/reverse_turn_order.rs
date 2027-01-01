//! CR 103.1 + CR 101.4: Resolver for `Effect::ReverseTurnOrder` — flips the
//! game's turn-order direction (Aeon Engine, Time Distortion, Temple of Atropos).
//!
//! Physical seating is unchanged; only turn progression (CR 103.1), APNAP
//! ordering (CR 101.4), and priority passing (CR 117.3d) reverse, all keyed on
//! `state.turn_direction`. In a two-player game the reversal is a no-op (both
//! directions yield the same opponent); the observable effect is multiplayer.

use crate::types::ability::{EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::phase::TurnDirection;

/// CR 103.1: Toggle the game's turn-order direction. `turn_direction` is durable
/// state — it persists across turns until another reverse effect flips it back.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    state.turn_direction = match state.turn_direction {
        TurnDirection::Normal => TurnDirection::Reversed,
        TurnDirection::Reversed => TurnDirection::Normal,
    };
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ReverseTurnOrder,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{AbilityKind, Effect, SpellContext};
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    fn make_ability() -> ResolvedAbility {
        ResolvedAbility {
            coin_branches: None,
            declares_chosen_group: None,
            reads_chosen_group: None,
            linked_exile_role: None,
            declares_return_result: None,
            instruction_card_type: None,
            reads_return_result: None,
            detached_remainder: crate::types::ability::DetachedRemainder::NoProducer,
            effect: Effect::ReverseTurnOrder,
            controller: PlayerId(0),
            original_controller: None,
            scoped_player: None,
            scoped_player_target_slot: None,
            target_chooser: None,
            source_id: ObjectId(1),
            cast_occurrence: None,
            cycling_occurrence: None,
            source_incarnation: None,
            announced_source_incarnation: None,
            trigger_source: None,
            trigger_definition_ref: None,
            delayed_origin: None,
            force_block_attacker: None,
            target_incarnations: Vec::new(),
            target_pins: Vec::new(),
            legacy_selected_target_incarnations: Vec::new(),
            chosen_target_slots: Default::default(),
            illegal_target_slots: Vec::new(),
            unjudged_target_slots: Vec::new(),
            illegal_local_target_slots: Vec::new(),
            declared_player_target_slots: Vec::new(),
            targets: vec![],
            kind: AbilityKind::Spell,
            sub_ability: None,
            else_ability: None,
            duration: None,
            condition: None,
            context: SpellContext::default(),
            optional_targeting: false,
            optional: false,
            printed_clause: Default::default(),
            accepted_counter_placement: None,
            optional_player: None,
            optional_for: None,
            multi_target: None,
            target_constraints: Vec::new(),
            target_choice_timing: crate::types::ability::TargetChoiceTiming::Stack,
            description: None,
            selected_mode_labels: Vec::new(),
            modal_instruction_ordinal: None,
            player_scope: None,
            starting_with: None,
            chosen_x: None,
            cost_paid_object: None,
            noted_mana_payment: None,
            cost_paid_objects: Vec::new(),
            effect_context_object: None,
            amassed_army_object: None,
            sacrificed_object: None,
            ability_index: None,
            may_trigger_origin: None,
            repeat_for: None,
            repeat_timing: crate::types::ability::RepeatForTiming::Sequential,
            min_x_value: 0,
            announced_x: None,
            cant_be_copied: false,
            illegal_targets_disposition: Default::default(),
            copy_count_status: crate::types::ability::CopyCountStatus::Pending,
            forward_result: false,
            simultaneous_pair_return: false,
            unless_pay: None,
            distribution: None,
            distribution_order: Default::default(),
            distribute: None,
            target_selection_mode: crate::types::ability::TargetSelectionMode::Chosen,
            chosen_players: Vec::new(),
            repeat_until: None,
            replacement_applied: Default::default(),
            sub_link: crate::types::ability::SubAbilityLink::ContinuationStep,
            target_reads: Default::default(),
            entry_onset: crate::types::ability::ContinuousEffectOnset::WhenFollowed,
            sibling_condition: crate::types::ability::SiblingCondition::Dependent,
            instruction_join: Some(crate::types::ability::InstructionJoin::Own),
            modal: None,
            mode_abilities: vec![],
            parent_target_missing_reason: None,
            activation_cost_reduction: None,
            activation_record: None,
            announced_usage_key: None,
            control_change_instruction: None,
        }
    }

    #[test]
    fn reverse_turn_order_toggles_direction_and_emits_event() {
        let mut state = GameState::default();
        assert_eq!(state.turn_direction, TurnDirection::Normal);
        let ability = make_ability();
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.turn_direction, TurnDirection::Reversed);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::ReverseTurnOrder,
                ..
            }
        )));

        // CR 103.1: a second reversal returns to the default direction.
        resolve(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.turn_direction, TurnDirection::Normal);
    }
}
