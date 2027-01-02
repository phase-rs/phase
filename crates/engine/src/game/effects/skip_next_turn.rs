use crate::game::quantity::resolve_quantity;
use crate::types::ability::{Effect, EffectError, EffectKind, ResolvedAbility};
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;

/// CR 614.10: "Skip your next N turns." — increments the per-player `turns_to_skip`
/// counter by the resolved quantity (`count` defaults to 1). The turn system checks
/// this counter during `start_next_turn` and skips the turn if non-zero.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let Effect::SkipNextTurn { target, count } = &ability.effect else {
        return Err(EffectError::MissingParam(
            "expected SkipNextTurn effect".into(),
        ));
    };

    // Resolve the target to a PlayerId.
    let Some(player) = super::resolve_player_for_context_ref(state, ability, target) else {
        return Ok(());
    };

    // CR 805.8: With shared team turns, skipping a player skips that player's
    // team turn once; store the team's seat-order representative as anchor.
    let player = crate::game::topology::normalize_shared_turn_recipient(state, player);

    // CR 107.1: resolve `count` in the ability's context; clamp at zero.
    let n = resolve_quantity(state, count, ability.controller, ability.source_id).max(0) as u32;
    if n == 0 {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::SkipNextTurn,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // Ensure the turns_to_skip vector is large enough.
    let idx = player.0 as usize;
    if idx >= state.turns_to_skip.len() {
        state.turns_to_skip.resize(idx + 1, 0);
    }
    state.turns_to_skip[idx] += n;

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::SkipNextTurn,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{AbilityKind, QuantityExpr, SpellContext, TargetFilter, TargetRef};
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    fn make_ability(target: TargetFilter, controller: PlayerId) -> ResolvedAbility {
        make_ability_with_count(target, controller, QuantityExpr::Fixed { value: 1 })
    }

    fn make_ability_with_count(
        target: TargetFilter,
        controller: PlayerId,
        count: QuantityExpr,
    ) -> ResolvedAbility {
        ResolvedAbility {
            coin_branches: None,
            declares_chosen_group: None,
            reads_chosen_group: None,
            linked_exile_role: None,
            declares_return_result: None,
            instruction_card_type: None,
            reads_return_result: None,
            detached_remainder: crate::types::ability::DetachedRemainder::NoProducer,
            effect: Effect::SkipNextTurn { target, count },
            controller,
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
    fn skip_next_turn_increments_counter() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability(TargetFilter::Controller, PlayerId(0));

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[0], 1);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::EffectResolved {
                kind: EffectKind::SkipNextTurn,
                ..
            }
        )));
    }

    #[test]
    fn skip_next_turn_stacks() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability(TargetFilter::Controller, PlayerId(0));

        resolve(&mut state, &ability, &mut events).unwrap();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[0], 2);
    }

    #[test]
    fn skip_next_turn_targeted_player() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let mut ability = make_ability(TargetFilter::Any, PlayerId(0));
        ability.targets = vec![TargetRef::Player(PlayerId(1))];

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[1], 1);
    }

    #[test]
    fn skip_next_turn_count_greater_than_one() {
        // CR 614.10: Ral Zarek [-7] "skip their next X turns" — count > 1.
        let mut state = GameState::default();
        let mut events = Vec::new();
        let mut ability = make_ability_with_count(
            TargetFilter::Any,
            PlayerId(0),
            QuantityExpr::Fixed { value: 3 },
        );
        ability.targets = vec![TargetRef::Player(PlayerId(1))];

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[1], 3);
    }

    #[test]
    fn skip_next_turn_zero_count_is_noop() {
        let mut state = GameState::default();
        let mut events = Vec::new();
        let ability = make_ability_with_count(
            TargetFilter::Controller,
            PlayerId(0),
            QuantityExpr::Fixed { value: 0 },
        );

        resolve(&mut state, &ability, &mut events).unwrap();

        // No side-effect on turns_to_skip (vector may stay empty).
        assert!(state.turns_to_skip.is_empty() || state.turns_to_skip[0] == 0);
    }

    #[test]
    fn two_hg_skip_next_turn_uses_team_representative_once() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 0);
        let mut events = Vec::new();
        let mut ability = make_ability(TargetFilter::Any, PlayerId(2));
        ability.targets = vec![TargetRef::Player(PlayerId(1))];

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[0], 1);
        assert_eq!(state.turns_to_skip.get(1).copied().unwrap_or(0), 0);
    }

    #[test]
    fn standard_skip_next_turn_targeted_player_is_not_normalized() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 0);
        let mut events = Vec::new();
        let mut ability = make_ability(TargetFilter::Any, PlayerId(0));
        ability.targets = vec![TargetRef::Player(PlayerId(1))];

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.turns_to_skip[1], 1);
    }
}
