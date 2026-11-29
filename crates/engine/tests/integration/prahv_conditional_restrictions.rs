//! Production-path coverage for Prahv's two conditional restrictions.
//!
//! The exact Oracle text is preserved below. The tests enter the cast and combat
//! pipelines through `GameRunner`, then use the engine's public legality helpers
//! for the unaffected-player controls.

use engine::game::casting::can_cast_object_now;
use engine::game::combat::{get_valid_attacker_ids, validate_attackers, AttackTarget};
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const PRAHV_ORACLE: &str = "If you cast a spell this turn, you can't attack with creatures.\n\
If you attacked with creatures this turn, you can't cast spells.\n\
Whenever chaos ensues, you gain life equal to the number of cards in your hand.";

fn zero_instant(
    scenario: &mut GameScenario,
    owner: engine::types::player::PlayerId,
    name: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, name, true, "You gain 1 life.")
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn add_prahv(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Prahv", PRAHV_ORACLE)
        .id()
}

/// CR 508.1c: after the controller casts a spell, that controller's creature
/// declaration is illegal, while an opponent's otherwise-legal declaration is
/// unaffected by the controller-scoped restriction.
#[test]
fn cast_before_combat_restricts_only_the_controller_attackers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 filler"]);
    scenario.with_library_top(P1, &["P1 filler"]);

    let prahv = add_prahv(&mut scenario);
    let controller_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let opponent_creature = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let controller_spell = zero_instant(&mut scenario, P0, "P0 Spell");

    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&prahv].static_definitions.is_empty(),
        "Prahv's exact Oracle text must install its static restrictions"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller's spell must be castable before the restriction is active"
    );

    runner.cast(controller_spell).commit().resolve();
    runner.advance_to_combat();

    // CR 508.1c: a restriction disobeyed by the controller's creature makes the
    // whole attacker declaration illegal, and this is the real GameAction path.
    assert!(
        runner
            .declare_attackers(&[(controller_creature, AttackTarget::Player(P1))])
            .is_err(),
        "the controller's creature must not be declared after the controller cast"
    );

    // Positive scope control: evaluate the same live combat state from the
    // opponent's active-player perspective. The controller-scoped static must
    // leave the opponent's otherwise-legal creature available.
    let mut opponent_state = runner.state().clone();
    opponent_state.active_player = P1;
    assert!(
        get_valid_attacker_ids(&opponent_state).contains(&opponent_creature),
        "the opponent's creature must remain an eligible attacker"
    );
    assert!(
        validate_attackers(&opponent_state, &[opponent_creature]).is_ok(),
        "the opponent's otherwise-legal declaration must remain legal"
    );
}

/// CR 601.3a: after the controller attacks, that controller cannot cast spells,
/// while an opponent's otherwise-legal instant remains castable.
#[test]
fn attack_before_cast_restricts_only_the_controller_casts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let prahv = add_prahv(&mut scenario);
    let controller_creature = scenario.add_creature(P0, "P0 Bear", 2, 2).id();
    let controller_spell = zero_instant(&mut scenario, P0, "P0 Spell");
    let opponent_spell = zero_instant(&mut scenario, P1, "P1 Spell");

    let mut runner = scenario.build();
    assert!(
        !runner.state().objects[&prahv].static_definitions.is_empty(),
        "Prahv's exact Oracle text must install its static restrictions"
    );
    assert!(
        can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller's spell must be castable before the attack"
    );

    runner.advance_to_combat();
    assert!(
        validate_attackers(runner.state(), &[controller_creature]).is_ok(),
        "the controller's creature must be legal before it attacks"
    );
    runner
        .declare_attackers(&[(controller_creature, AttackTarget::Player(P1))])
        .expect("the controller's creature must be declared through combat");

    assert!(
        !can_cast_object_now(runner.state(), P0, controller_spell),
        "the controller must not cast a spell after attacking with creatures"
    );
    assert!(
        can_cast_object_now(runner.state(), P1, opponent_spell),
        "an opponent's otherwise-legal instant must remain castable"
    );
}
