//! Dearly Departed: "As long as this creature is in your graveyard, each Human
//! creature you control enters with an additional +1/+1 counter on it."
//!
//! CR 113.6b: the gate says where the ability functions, so the replacement
//! (CR 614.1c) is live only while its source is in its owner's graveyard. The rows
//! drive real casts and reanimations through the engine pipeline with cards
//! built from verbatim Oracle text.

use engine::game::object_reads::Reader;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

const DEARLY_DEPARTED: &str = "Flying\nAs long as this creature is in your graveyard, each Human creature you control enters with an additional +1/+1 counter on it.";
const GATHER_THE_TOWNSFOLK: &str = "Create two 1/1 white Human creature tokens.\nFateful hour — If you have 5 or less life, create five of those tokens instead.";
const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const TWILIGHTS_CALL: &str = "You may cast this spell as though it had flash if you pay {2} more to cast it. (You may cast it any time you could cast an instant.)\nEach player returns all creature cards from their graveyard to the battlefield.";
const MURDER: &str = "Destroy target creature.";
const BEACON_OF_UNREST: &str = "Put target artifact or creature card from a graveyard onto the battlefield under your control. Shuffle Beacon of Unrest into its owner's library.";
const ARCANE_ADAPTATION: &str = "As this enchantment enters, choose a creature type.\nCreatures you control are the chosen type in addition to their other types. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.";
const YIXLID_JAILER: &str = "Cards in graveyards lose all abilities.";

/// P0's main phase, with mana for every cast in a row.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 12])
    .collect();
    scenario.with_mana_pool(P0, mana);
    scenario
}

fn dearly_departed(scenario: &mut GameScenario, owner: PlayerId, zone: Zone) -> ObjectId {
    let name = "Dearly Departed";
    let card = match zone {
        Zone::Graveyard => scenario.add_creature_to_graveyard(owner, name, 5, 5),
        Zone::Battlefield => scenario.add_creature(owner, name, 5, 5),
        Zone::Hand => scenario.add_creature_to_hand(owner, name, 5, 5),
        Zone::Exile => scenario.add_creature_to_exile(owner, name, 5, 5),
        other => panic!("no fixture for {other:?}"),
    };
    as_dearly_departed(card).id()
}

fn as_dearly_departed<'a>(mut card: CardBuilder<'a>) -> CardBuilder<'a> {
    card.with_subtypes(vec!["Spirit"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{W}{W}"))
        .from_oracle_text(DEARLY_DEPARTED);
    card
}

fn as_elite_vanguard<'a>(mut card: CardBuilder<'a>) -> CardBuilder<'a> {
    card.with_subtypes(vec!["Human", "Soldier"])
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"));
    card
}

fn elite_vanguard_in_hand(scenario: &mut GameScenario) -> ObjectId {
    as_elite_vanguard(scenario.add_creature_to_hand(P0, "Elite Vanguard", 2, 1)).id()
}

fn elite_vanguard_in_graveyard(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    as_elite_vanguard(scenario.add_creature_to_graveyard(owner, "Elite Vanguard", 2, 1)).id()
}

fn grizzly_bears_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id()
}

fn instant(scenario: &mut GameScenario, name: &str, cost: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn sorcery(scenario: &mut GameScenario, name: &str, cost: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn zombify(scenario: &mut GameScenario) -> ObjectId {
    sorcery(scenario, "Zombify", "{3}{B}", ZOMBIFY)
}

fn yixlid_jailer(scenario: &mut GameScenario, player: PlayerId) {
    scenario
        .add_creature_from_oracle(player, "Yixlid Jailer", 2, 1, YIXLID_JAILER)
        .with_subtypes(vec!["Zombie", "Wizard"]);
}

/// The card parsed to its one entry replacement with nothing left unread, so a zero
/// is not the zero of a card that does nothing.
fn assert_parsed(runner: &GameRunner, id: ObjectId) {
    let card = &runner.state().objects[&id];
    let definitions = card.replacement_definitions.as_slice();
    assert_eq!(definitions.len(), 1, "{definitions:?}");
    assert_eq!(definitions[0].event, ReplacementEvent::ChangeZone);
    assert!(
        !card
            .abilities
            .iter()
            .any(|ability| matches!(ability.effect.as_ref(), Effect::Unimplemented { .. })),
        "{:?}",
        card.abilities
    );
}

fn p1p1(runner: &GameRunner, id: ObjectId) -> u32 {
    let object = &runner.state().objects[&id];
    assert_eq!(
        object.zone,
        Zone::Battlefield,
        "{} must have entered",
        object.name
    );
    object
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Cast `spell` at `targets` and let it resolve to an empty stack and P0's priority.
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    runner.cast(spell).target_objects(targets).resolve();
    assert_settled(runner);
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 113.6b: "As long as this creature is in your graveyard" names the only zone
/// the ability functions in.
#[test]
fn cast_human_gets_the_counter_only_from_the_graveyard() {
    for (zone, expected) in [
        (Zone::Graveyard, 1),
        (Zone::Battlefield, 0),
        (Zone::Hand, 0),
        (Zone::Exile, 0),
    ] {
        let mut scenario = board();
        let source = dearly_departed(&mut scenario, P0, zone);
        let vanguard = elite_vanguard_in_hand(&mut scenario);
        let mut runner = scenario.build();
        assert_parsed(&runner, source);

        let outcome = runner.cast(vanguard).resolve();
        assert_eq!(
            outcome.counters(vanguard, CounterType::Plus1Plus1),
            expected,
            "Dearly Departed in {zone:?}"
        );
        outcome.assert_power_toughness(vanguard, 2 + expected as i32, 1 + expected as i32);
        assert_settled(&runner);
    }
}

/// CR 109.5: "Human creature you control" and "your graveyard" both read the card's
/// owner. The same board gives a Human of that player the counter.
#[test]
fn only_that_players_humans_get_the_counter() {
    let mut scenario = board();
    let source = dearly_departed(&mut scenario, P0, Zone::Graveyard);
    let bears = grizzly_bears_in_hand(&mut scenario);
    let vanguard = elite_vanguard_in_hand(&mut scenario);
    let mut runner = scenario.build();
    assert_parsed(&runner, source);
    cast(&mut runner, bears, &[]);
    cast(&mut runner, vanguard, &[]);
    assert_eq!(p1p1(&runner, bears), 0, "a Bear is not a Human");
    assert_eq!(p1p1(&runner, vanguard), 1);

    let mut scenario = board();
    let theirs = dearly_departed(&mut scenario, P1, Zone::Graveyard);
    let vanguard = elite_vanguard_in_hand(&mut scenario);
    let mut runner = scenario.build();
    assert_parsed(&runner, theirs);
    cast(&mut runner, vanguard, &[]);
    assert_eq!(p1p1(&runner, vanguard), 0, "an opponent's graveyard");
}

/// Ruling: "The effect is cumulative. Human creatures you control will enter with a
/// +1/+1 counter for each Dearly Departed in your graveyard." It covers created
/// tokens too, and two mandatory additions raise no ordering prompt.
#[test]
fn each_copy_adds_a_counter_to_each_human_token() {
    let mut scenario = board();
    let copies = [
        dearly_departed(&mut scenario, P0, Zone::Graveyard),
        dearly_departed(&mut scenario, P0, Zone::Graveyard),
    ];
    let gather = sorcery(
        &mut scenario,
        "Gather the Townsfolk",
        "{1}{W}",
        GATHER_THE_TOWNSFOLK,
    );
    let mut runner = scenario.build();
    for copy in copies {
        assert_parsed(&runner, copy);
    }
    cast(&mut runner, gather, &[]);

    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    assert_eq!(tokens.len(), 2);
    for token in tokens {
        assert!(runner.state().objects[&token]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Human"));
        assert_eq!(p1p1(&runner, token), 2);
    }
}

/// CR 614.4 + CR 113.6b: the zone is read at each entry. Once Dearly Departed has
/// left the graveyard, the next Human enters without the counter.
#[test]
fn leaving_the_graveyard_ends_the_effect() {
    let mut scenario = board();
    let source = dearly_departed(&mut scenario, P0, Zone::Graveyard);
    let first = elite_vanguard_in_hand(&mut scenario);
    let second = elite_vanguard_in_hand(&mut scenario);
    let zombify = zombify(&mut scenario);
    let mut runner = scenario.build();
    assert_parsed(&runner, source);

    cast(&mut runner, first, &[]);
    assert_eq!(p1p1(&runner, first), 1);
    cast(&mut runner, zombify, &[source]);
    assert_eq!(p1p1(&runner, source), 0);
    cast(&mut runner, second, &[]);
    assert_eq!(p1p1(&runner, second), 0);
}

/// CR 614.4 + CR 614.12: the replacement must exist before the entry event, and it
/// does when Dearly Departed returns together with the Human, in either order.
#[test]
fn returning_together_with_a_human_still_counts() {
    for source_first in [true, false] {
        let mut scenario = board();
        let (source, vanguard) = if source_first {
            let source = dearly_departed(&mut scenario, P0, Zone::Graveyard);
            (source, elite_vanguard_in_graveyard(&mut scenario, P0))
        } else {
            let vanguard = elite_vanguard_in_graveyard(&mut scenario, P0);
            (
                dearly_departed(&mut scenario, P0, Zone::Graveyard),
                vanguard,
            )
        };
        let call = sorcery(
            &mut scenario,
            "Twilight's Call",
            "{4}{B}{B}",
            TWILIGHTS_CALL,
        );
        let mut runner = scenario.build();
        assert_parsed(&runner, source);
        cast(&mut runner, call, &[]);
        assert_eq!(p1p1(&runner, vanguard), 1, "source first: {source_first}");
        assert_eq!(p1p1(&runner, source), 0, "source first: {source_first}");
    }
}

/// CR 109.5 + CR 108.4a: a card in a graveyard has no controller, so "your" is its
/// owner even when an opponent controlled the permanent that died.
#[test]
fn a_stolen_copy_works_for_its_owner_after_it_dies() {
    let mut scenario = board();
    let source = as_dearly_departed(scenario.add_creature(P0, "Dearly Departed", 5, 5))
        .controlled_by(P1)
        .id();
    let murder = instant(&mut scenario, "Murder", "{1}{B}{B}", MURDER);
    let vanguard = elite_vanguard_in_hand(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, murder, &[source]);
    assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
    assert!(runner.state().players[P0.0 as usize]
        .graveyard
        .contains(&source));
    assert_parsed(&runner, source);
    cast(&mut runner, vanguard, &[]);
    assert_eq!(p1p1(&runner, vanguard), 1);
}

/// CR 614.12 + CR 110.2a: a Human put onto the battlefield under your control from an
/// opponent's graveyard is a Human you control as it enters.
#[test]
fn a_human_from_an_opponents_graveyard_enters_as_yours() {
    for (source_owner, expected) in [(P0, 1), (P1, 0)] {
        let mut scenario = board();
        let source = dearly_departed(&mut scenario, source_owner, Zone::Graveyard);
        let vanguard = elite_vanguard_in_graveyard(&mut scenario, P1);
        let beacon = sorcery(
            &mut scenario,
            "Beacon of Unrest",
            "{3}{B}{B}",
            BEACON_OF_UNREST,
        );
        let mut runner = scenario.build();
        assert_parsed(&runner, source);
        cast(&mut runner, beacon, &[vanguard]);
        assert_eq!(runner.state().objects[&vanguard].controller, P0);
        assert_eq!(
            p1p1(&runner, vanguard),
            expected,
            "Dearly Departed in {source_owner:?}'s graveyard"
        );
    }
}

/// CR 400.7 + CR 110.2: who controlled the permanent that died does not decide who
/// controls the new object the card becomes.
#[test]
fn the_dead_permanents_controller_does_not_decide_the_entry() {
    for (source_owner, expected) in [(P0, 1), (P1, 0)] {
        let mut scenario = board();
        let source = dearly_departed(&mut scenario, source_owner, Zone::Graveyard);
        let vanguard = as_elite_vanguard(scenario.add_creature(P0, "Elite Vanguard", 2, 1))
            .controlled_by(P1)
            .id();
        let murder = instant(&mut scenario, "Murder", "{1}{B}{B}", MURDER);
        let zombify = zombify(&mut scenario);
        let mut runner = scenario.build();
        assert_parsed(&runner, source);

        cast(&mut runner, murder, &[vanguard]);
        let dead = &runner.state().objects[&vanguard];
        assert_eq!((dead.zone, dead.controller), (Zone::Graveyard, P0));
        assert!(runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&vanguard));
        assert_eq!(runner.state().lki_cache[&vanguard].controller, P1);

        cast(&mut runner, zombify, &[vanguard]);
        assert_eq!(runner.state().objects[&vanguard].controller, P0);
        assert_eq!(
            p1p1(&runner, vanguard),
            expected,
            "Dearly Departed in {source_owner:?}'s graveyard"
        );
    }
}

/// CR 614.12: an effect of the entering object itself applies only if it affects just
/// that object, so a Dearly Departed that is a Human gets the other copy's counter and
/// not its own. Arcane Adaptation makes creature spells and off-battlefield creature
/// cards Humans too, so both copies apply to a cast Grizzly Bears.
#[test]
fn a_human_dearly_departed_does_not_count_itself() {
    let mut scenario = board();
    let copies = [
        dearly_departed(&mut scenario, P0, Zone::Graveyard),
        dearly_departed(&mut scenario, P0, Zone::Graveyard),
    ];
    let adaptation = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Arcane Adaptation", ARCANE_ADAPTATION)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    let bears = grizzly_bears_in_hand(&mut scenario);
    let zombify = zombify(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        ["Bear", "Human", "Spirit"].map(str::to_string).to_vec();
    for copy in copies {
        assert_parsed(&runner, copy);
    }

    let prompted = runner.cast(adaptation).resolve();
    assert!(
        matches!(
            prompted.final_waiting_for(),
            WaitingFor::NamedChoice { player: P0, .. }
        ),
        "{:?}",
        prompted.final_waiting_for()
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "Human".to_string(),
        })
        .expect("choose Human");
    assert_settled(&runner);

    cast(&mut runner, bears, &[]);
    assert_eq!(p1p1(&runner, bears), 2);
    cast(&mut runner, zombify, &[copies[0]]);
    assert!(runner.state().objects[&copies[0]]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Human"));
    assert_eq!(p1p1(&runner, copies[0]), 1);
}

/// CR 604.2 + CR 613.1f: while Yixlid Jailer ("Cards in graveyards lose all
/// abilities.") is on the battlefield, a cast Human gets no counter; on the same board
/// without it, the Human gets one.
#[test]
fn yixlid_jailer_stops_dearly_departed() {
    for (jailer, expected) in [(true, 0), (false, 1)] {
        let mut scenario = board();
        let source = dearly_departed(&mut scenario, P0, Zone::Graveyard);
        if jailer {
            yixlid_jailer(&mut scenario, P1);
        }
        let vanguard = elite_vanguard_in_hand(&mut scenario);
        let mut runner = scenario.build();
        assert_parsed(&runner, source);
        cast(&mut runner, vanguard, &[]);
        assert_eq!(p1p1(&runner, vanguard), expected, "Jailer: {jailer}");
    }
}
