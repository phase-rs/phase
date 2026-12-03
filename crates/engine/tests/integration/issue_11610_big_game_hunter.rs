//! Integration test for Issue #11610: Big Game Hunter targeting
//!
//! Verifies that Big Game Hunter correctly offers creatures with power 4 or
//! greater as valid targets when it enters the battlefield.
//!
//! The reported issue was that Big Game Hunter "fails to offer an opposing
//! creature with power at least four". This test ensures that:
//! 1. Creatures with power >= 4 are valid targets
//! 2. Creatures with power < 4 are not valid targets
//! 3. The targeting works for both the controller's and opponents' creatures
//!
//! Note: A related fix for stale power/toughness values (Coat of Arms fix,
//! commit f797c7c5) may have resolved the underlying issue.

#[cfg(test)]
mod tests {
    use phase_engine::game::test_game::TestGameBuilder;
    use phase_engine::types::zones::Zone;

    #[test]
    fn big_game_hunter_targets_4_power_creature() {
        let mut game = TestGameBuilder::new().with_players(2).build();

        let p1 = game.player_id(0);
        let p2 = game.player_id(1);

        // Create a 5/4 creature for player 2
        let big_creature = game.create_creature(p2, "Big Creature", 5, 4);
        game.place_on_battlefield(big_creature);

        // Verify the creature is on the battlefield with the expected power
        let big_obj = game.get_object(big_creature);
        assert_eq!(big_obj.zone, Zone::Battlefield);
        assert_eq!(big_obj.power, Some(5));

        // Create Big Game Hunter for player 1
        let hunter = game.create_named_creature(p1, "Big Game Hunter", 1, 1);

        // Move Big Game Hunter to player 1's hand
        game.move_to_hand(p1, hunter);

        // Cast and resolve Big Game Hunter
        game.pass_priority_until_stack_empty();
        game.cast_from_hand(p1, hunter);
        game.pass_priority_until_stack_empty();

        // Big Game Hunter should trigger
        assert!(
            !game.state().stack.is_empty(),
            "Big Game Hunter's ETB trigger should be on the stack"
        );

        // Get the trigger ability
        let trigger = &game.state().stack[0];
        let ability = trigger
            .ability
            .as_ref()
            .expect("Stack entry should have an ability");

        // Check that there's a target slot for a creature
        assert!(
            !ability.target_slots.is_empty(),
            "Trigger should have at least one target slot"
        );

        // Verify that the 5/4 creature is a legal target
        // This is the core of the test: ensuring creatures with power >= 4
        // are offered as valid targets
        let legal_targets =
            phase_engine::game::targeting::find_legal_targets_for_ability(game.state(), ability);

        let has_big_creature = legal_targets.iter().any(|target| {
            matches!(target, phase_engine::game::targeting::TargetRef::Object(id)
                if *id == big_creature)
        });

        assert!(
            has_big_creature,
            "Big Game Hunter should be able to target a creature with power 5"
        );
    }

    #[test]
    fn big_game_hunter_does_not_target_3_power_creature() {
        let mut game = TestGameBuilder::new().with_players(2).build();

        let p1 = game.player_id(0);
        let p2 = game.player_id(1);

        // Create a 3/3 creature for player 2 (below the threshold)
        let small_creature = game.create_creature(p2, "Small Creature", 3, 3);
        game.place_on_battlefield(small_creature);

        // Verify the creature is on the battlefield with the expected power
        let small_obj = game.get_object(small_creature);
        assert_eq!(small_obj.zone, Zone::Battlefield);
        assert_eq!(small_obj.power, Some(3));

        // Create Big Game Hunter for player 1
        let hunter = game.create_named_creature(p1, "Big Game Hunter", 1, 1);
        game.move_to_hand(p1, hunter);

        // Cast and resolve Big Game Hunter
        game.cast_from_hand(p1, hunter);
        game.pass_priority_until_stack_empty();

        // Big Game Hunter should trigger
        assert!(!game.state().stack.is_empty());

        let trigger = &game.state().stack[0];
        let ability = trigger.ability.as_ref().unwrap();

        // Get legal targets
        let legal_targets =
            phase_engine::game::targeting::find_legal_targets_for_ability(game.state(), ability);

        let has_small_creature = legal_targets.iter().any(|target| {
            matches!(target, phase_engine::game::targeting::TargetRef::Object(id)
                if *id == small_creature)
        });

        assert!(
            !has_small_creature,
            "Big Game Hunter should NOT target a creature with power 3"
        );
    }

    #[test]
    fn big_game_hunter_can_target_own_creatures() {
        let mut game = TestGameBuilder::new().with_players(2).build();

        let p1 = game.player_id(0);

        // Create a 4/4 creature for player 1 (same controller as Big Game Hunter)
        let own_creature = game.create_creature(p1, "Own Big Creature", 4, 4);
        game.place_on_battlefield(own_creature);

        // Create Big Game Hunter for player 1
        let hunter = game.create_named_creature(p1, "Big Game Hunter", 1, 1);
        game.move_to_hand(p1, hunter);

        // Cast and resolve Big Game Hunter
        game.cast_from_hand(p1, hunter);
        game.pass_priority_until_stack_empty();

        let trigger = &game.state().stack[0];
        let ability = trigger.ability.as_ref().unwrap();

        let legal_targets =
            phase_engine::game::targeting::find_legal_targets_for_ability(game.state(), ability);

        let can_target_own = legal_targets.iter().any(|target| {
            matches!(target, phase_engine::game::targeting::TargetRef::Object(id)
                if *id == own_creature)
        });

        assert!(
            can_target_own,
            "Big Game Hunter can target any creature with power >= 4, including its controller's"
        );
    }
}
