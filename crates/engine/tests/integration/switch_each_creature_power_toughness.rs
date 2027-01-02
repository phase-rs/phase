//! CR 115.10 + CR 613.4d: "switch each creature's power and toughness"
//! announces no target and switches every creature.

use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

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
    // Hexproof would stop a targeted switch; this one targets nothing.
    let theirs = scenario.add_creature(P1, "Theirs", 3, 4).hexproof().id();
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
    // The switch ends with the turn.
    let turn = runner.state().turn_number;
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attackers");
    runner.advance_to_upkeep();
    assert!(runner.state().turn_number > turn, "the turn ended");
    assert_eq!(power_toughness(&mut runner, mine), (2, 1));
    assert_eq!(power_toughness(&mut runner, theirs), (3, 4));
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

/// Verbatim Oracle text (Mannichi, the Fevered Dream).
const MANNICHI: &str = "{1}{R}: Switch each creature's power and toughness until end of turn.";
const MURDER: &str = "Destroy target creature.";
/// Verbatim Oracle text (Invert), a targeted form that must stay targeted.
const INVERT: &str = "Switch the power and toughness of each of up to two target creatures \
                      until end of turn.";

#[test]
fn a_second_mannichi_activation_switches_back() {
    let (mut scenario, mine, theirs) = board();
    let mannichi = scenario
        .add_creature_from_oracle(P0, "Mannichi, the Fevered Dream", 1, 2, MANNICHI)
        .id();
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner.activate(mannichi, 0).resolve();
    assert_eq!(power_toughness(&mut runner, mine), (1, 2));
    assert_eq!(power_toughness(&mut runner, theirs), (4, 3));
    assert_eq!(power_toughness(&mut runner, mannichi), (2, 1));

    runner.activate(mannichi, 0).resolve();
    assert_eq!(power_toughness(&mut runner, mine), (2, 1));
    assert_eq!(power_toughness(&mut runner, theirs), (3, 4));
}

/// CR 113.7a: the enters ability still resolves when its source has left.
#[test]
fn mangled_soulrager_destroyed_with_its_ability_on_the_stack_still_switches() {
    let (mut scenario, mine, theirs) = board();
    let soulrager = scenario
        .add_creature_to_hand(P0, "Mangled Soulrager", 1, 4)
        .from_oracle_text_with_keywords(&["Flying", "Cycling"], MANGLED_SOULRAGER)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    runner.cast(soulrager).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&soulrager].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1, "the enters ability waits");

    runner.cast(murder).target_object(soulrager).commit();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&soulrager].zone, Zone::Graveyard);
    assert_eq!(power_toughness(&mut runner, mine), (1, 2));
    assert_eq!(power_toughness(&mut runner, theirs), (4, 3));
}

#[test]
fn invert_still_switches_only_the_creatures_it_targets() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(P0, "First", 2, 1).id();
    let second = scenario.add_creature(P1, "Second", 3, 4).id();
    let third = scenario.add_creature(P1, "Third", 5, 6).id();
    let invert = scenario
        .add_spell_to_hand_from_oracle(P0, "Invert", true, INVERT)
        .id();
    let mut runner = scenario.build();

    runner
        .cast(invert)
        .target_objects(&[first, second])
        .resolve();

    assert_eq!(power_toughness(&mut runner, first), (1, 2));
    assert_eq!(power_toughness(&mut runner, second), (4, 3));
    assert_eq!(power_toughness(&mut runner, third), (5, 6));
}
