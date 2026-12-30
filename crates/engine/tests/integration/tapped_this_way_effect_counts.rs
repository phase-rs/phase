//! "For each creature tapped this way" on instructions that tap as they resolve:
//! a chosen group (Devout Invocation, Harmony of Nature, Siege Striker) and every
//! creature of a player (Angel's Trumpet). The count is bound to the tap itself, so
//! each producer has to record that its members were tapped (CR 701.26a).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

const DEVOUT_INVOCATION: &str = "Tap any number of untapped creatures you control. Create a 4/4 white Angel creature token with flying for each creature tapped this way.";
const HARMONY_OF_NATURE: &str = "Tap any number of untapped creatures you control. You gain 4 life for each creature tapped this way.";
const SIEGE_STRIKER: &str = "Double strike\nWhenever this creature attacks, you may tap any number of untapped creatures you control. This creature gets +1/+1 until end of turn for each creature tapped this way.";
const ANGELS_TRUMPET: &str = "All creatures have vigilance.\nAt the beginning of each player's end step, tap all untapped creatures that player controls that didn't attack this turn. This artifact deals damage to the player equal to the number of creatures tapped this way.";

/// Cast `name`, tap `chosen` at its prompt, and finish resolving.
fn cast_and_tap(name: &str, text: &str, count: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .id();
    let creatures: Vec<ObjectId> = (0..3).map(|_| scenario.add_vanilla(P0, 1, 1)).collect();
    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner.advance_until_stack_empty();
    tap(&mut runner, &creatures, count);
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    (runner, creatures)
}

/// Answer the resolving instruction's choice with the first `count` creatures.
fn tap(runner: &mut GameRunner, creatures: &[ObjectId], count: usize) {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the choice of creatures to tap, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(cards, creatures);
    runner
        .act(GameAction::SelectCards {
            cards: creatures[..count].to_vec(),
        })
        .unwrap();
    for (index, id) in creatures.iter().enumerate() {
        assert_eq!(runner.state().objects[id].tapped, index < count);
    }
}

#[test]
fn chosen_taps_are_counted() {
    for count in [0, 2, 3] {
        let (runner, creatures) = cast_and_tap("Devout Invocation", DEVOUT_INVOCATION, count);
        assert_eq!(
            runner.state().battlefield.len(),
            creatures.len() + count,
            "one Angel for each of {count}"
        );

        let (runner, _) = cast_and_tap("Harmony of Nature", HARMONY_OF_NATURE, count);
        assert_eq!(runner.life(P0), 20 + 4 * count as i32);
    }
}

#[test]
fn siege_striker_counts_the_creatures_its_trigger_taps() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let striker = scenario
        .add_creature_from_oracle(P0, "Siege Striker", 1, 1, SIEGE_STRIKER)
        .id();
    let others = [
        scenario.add_vanilla(P0, 1, 1),
        scenario.add_vanilla(P0, 1, 1),
    ];
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(striker, engine::game::combat::AttackTarget::Player(P1))])
        .unwrap();
    runner.advance_until_stack_empty();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
    }
    tap(&mut runner, &others, 2);
    let object = &runner.state().objects[&striker];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(3), Some(3))
    );
}

/// Angel's Trumpet taps, and counts, only the untapped creatures of the player whose
/// end step it is that didn't attack this turn.
#[test]
fn angels_trumpet_deals_damage_for_each_creature_it_taps() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P1, "Angel's Trumpet", ANGELS_TRUMPET);
    let attacker = scenario.add_vanilla(P0, 1, 1);
    let already_tapped = scenario.add_vanilla(P0, 1, 1);
    let idle = [
        scenario.add_vanilla(P0, 1, 1),
        scenario.add_vanilla(P0, 1, 1),
    ];
    let theirs = scenario.add_vanilla(P1, 1, 1);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&already_tapped)
        .unwrap()
        .tapped = true;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, engine::game::combat::AttackTarget::Player(P1))])
        .unwrap();
    runner.pass_both_players();
    runner.declare_blockers(&[]).unwrap();
    runner.combat_damage();
    runner.advance_to_end_step();
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "{:?}",
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();

    assert!(idle.iter().all(|id| runner.state().objects[id].tapped));
    assert!(!runner.state().objects[&attacker].tapped, "vigilance");
    assert!(!runner.state().objects[&theirs].tapped);
    assert_eq!(runner.life(P0), 20 - 2);
}
