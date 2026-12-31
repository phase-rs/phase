//! Untapping a union of your permanents during each other player's untap step.
//!
//! Prophet of Kruphix: "Untap all creatures and lands you control during each other player's untap
//! step." Murkfiend Liege: "Untap all green and/or blue creatures you control during each other
//! player's untap step."
//!
//! CR 604.1 + CR 502.3: each is a static ability that adds permanents to another player's untap
//! step. It is not an instruction the resolving creature spell follows, so entering the
//! battlefield untaps nothing.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

struct Card {
    name: &'static str,
    cost: &'static str,
    power: i32,
    toughness: i32,
    oracle: &'static str,
    /// What the printed subject covers on P0's side of `board`, the card itself included.
    untaps: &'static [&'static str],
}

const PROPHET_OF_KRUPHIX: Card = Card {
    name: "Prophet of Kruphix",
    cost: "{3}{G}{U}",
    power: 2,
    toughness: 3,
    oracle: "Untap all creatures and lands you control during each other player's untap step.\n\
             You may cast creature spells as though they had flash.",
    untaps: &[
        "Forest",
        "Grizzly Bears",
        "Merfolk of the Pearl Trident",
        "Prophet of Kruphix",
        "Savannah Lions",
    ],
};

const MURKFIEND_LIEGE: Card = Card {
    name: "Murkfiend Liege",
    cost: "{2}{G/U}{G/U}{G/U}",
    power: 4,
    toughness: 4,
    oracle: "Other green creatures you control get +1/+1.\n\
             Other blue creatures you control get +1/+1.\n\
             Untap all green and/or blue creatures you control during each other player's untap step.",
    untaps: &[
        "Grizzly Bears",
        "Merfolk of the Pearl Trident",
        "Murkfiend Liege",
    ],
};

/// P0 has permanents inside and outside both printed subjects. Every player has a green creature,
/// which either subject covers when P0 controls it.
fn board(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.");
    scenario
        .add_creature(P0, "Merfolk of the Pearl Trident", 1, 1)
        .with_color(vec![ManaColor::Blue]);
    scenario
        .add_creature(P0, "Savannah Lions", 2, 1)
        .with_color(vec![ManaColor::White]);
    for player in (0..players).map(PlayerId) {
        scenario
            .add_creature(player, "Grizzly Bears", 2, 2)
            .with_color(vec![ManaColor::Green]);
        scenario.add_card_to_library_top(player, "Forest");
    }
    scenario
}

fn tap_everything(runner: &mut GameRunner) {
    for id in runner.state().battlefield.clone() {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
}

/// Every untapped permanent, by controller and name.
fn untapped(runner: &GameRunner) -> Vec<(PlayerId, &str)> {
    let state = runner.state();
    let mut untapped: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| !object.tapped)
        .map(|object| (object.controller, object.name.as_str()))
        .collect();
    untapped.sort_unstable();
    untapped
}

/// Walks every other player's untap step. All permanents are tapped before each one, so what is
/// untapped in the upkeep after it is exactly what that step untapped.
fn assert_untaps_in_each_other_players_untap_step(
    runner: &mut GameRunner,
    players: u8,
    card: &Card,
) {
    for active in (1..players).map(PlayerId) {
        tap_everything(runner);
        runner.advance_to_end_step();
        runner.advance_to_upkeep();
        assert_eq!(
            (runner.state().active_player, runner.state().phase),
            (active, Phase::Upkeep)
        );
        let mut expected: Vec<_> = card.untaps.iter().map(|name| (P0, *name)).collect();
        expected.push((active, "Grizzly Bears"));
        assert_eq!(untapped(runner), expected, "{active:?}'s untap step");
    }
}

fn check_on_the_battlefield(card: &Card) {
    for players in [2, 4] {
        let mut scenario = board(players);
        scenario
            .add_creature_from_oracle(P0, card.name, card.power, card.toughness, card.oracle)
            .with_mana_cost(parse_mtgjson_mana_cost(card.cost));
        assert_untaps_in_each_other_players_untap_step(&mut scenario.build(), players, card);
    }
}

#[test]
fn prophet_of_kruphix_untaps_your_creatures_and_lands() {
    check_on_the_battlefield(&PROPHET_OF_KRUPHIX);
}

#[test]
fn murkfiend_liege_untaps_your_green_and_blue_creatures() {
    check_on_the_battlefield(&MURKFIEND_LIEGE);
}

fn check_entering(card: &Card) {
    let mut scenario = board(2);
    let unit = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    let mut pool = vec![unit(ManaType::Green); 4];
    pool.push(unit(ManaType::Blue));
    scenario.with_mana_pool(P0, pool);
    let spell = scenario
        .add_creature_to_hand_from_oracle(P0, card.name, card.power, card.toughness, card.oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(card.cost))
        .id();
    let mut runner = scenario.build();
    tap_everything(&mut runner);

    runner
        .cast(spell)
        .resolve()
        .assert_zone(&[spell], Zone::Battlefield);
    assert_eq!(
        untapped(&runner),
        [(P0, card.name)],
        "only the creature that entered is untapped"
    );

    // Reach guard: the ability is there, and works from the next untap step on.
    assert_untaps_in_each_other_players_untap_step(&mut runner, 2, card);
}

#[test]
fn prophet_of_kruphix_untaps_nothing_when_it_enters() {
    check_entering(&PROPHET_OF_KRUPHIX);
}

#[test]
fn murkfiend_liege_untaps_nothing_when_it_enters() {
    check_entering(&MURKFIEND_LIEGE);
}
