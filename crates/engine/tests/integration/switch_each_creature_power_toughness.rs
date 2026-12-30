//! CR 115.10 + CR 613.4d: "switch each creature's power and toughness"
//! announces no target and switches every creature.

use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

/// Verbatim Oracle text (Reverse the Polarity).
const REVERSE_THE_POLARITY: &str = "Choose one —\n• Counter all other spells.\n• Switch each \
                                    creature's power and toughness until end of turn.\n• \
                                    Creatures can't be blocked this turn.";
/// Verbatim Oracle text (Mangled Soulrager), the other printed word order.
const MANGLED_SOULRAGER: &str = "Flying\nWhen this creature enters, switch the power and \
                                 toughness of each creature on the battlefield. You get a \
                                 twelve-time boon with \"Whenever a creature you control \
                                 enters, switch its power and toughness.\"\nCycling {1}{U}";

fn power_toughness(runner: &mut GameRunner, id: ObjectId) -> (i32, i32) {
    flush_layers(runner.state_mut());
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("a creature"),
        object.toughness(Reader::Outside).expect("a creature"),
    )
}

fn board() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario.add_creature(P0, "Mine", 2, 1).id();
    let theirs = scenario.add_creature(P1, "Theirs", 3, 4).id();
    (scenario, mine, theirs)
}

#[test]
fn reverse_the_polarity_switches_every_creature() {
    let (mut scenario, mine, theirs) = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Reverse the Polarity", true, REVERSE_THE_POLARITY)
        .id();
    let later = scenario.add_creature_to_hand(P0, "Later", 1, 3).id();
    let mut runner = scenario.build();

    runner.cast(spell).modes(&[1]).resolve();

    assert_eq!(power_toughness(&mut runner, mine), (1, 2));
    assert_eq!(power_toughness(&mut runner, theirs), (4, 3));
    // CR 611.2c: the set was fixed as the spell resolved.
    runner.cast(later).resolve();
    assert_eq!(power_toughness(&mut runner, later), (1, 3));
}

#[test]
fn mangled_soulrager_switches_every_creature_as_it_enters() {
    let (mut scenario, mine, theirs) = board();
    let soulrager = scenario
        .add_creature_to_hand(P0, "Mangled Soulrager", 1, 4)
        .from_oracle_text_with_keywords(&["Flying", "Cycling"], MANGLED_SOULRAGER)
        .id();
    let mut runner = scenario.build();

    runner.cast(soulrager).resolve();

    assert_eq!(power_toughness(&mut runner, mine), (1, 2));
    assert_eq!(power_toughness(&mut runner, theirs), (4, 3));
    assert_eq!(power_toughness(&mut runner, soulrager), (4, 1));
}
