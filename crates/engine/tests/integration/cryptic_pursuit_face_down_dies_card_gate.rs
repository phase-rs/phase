//! Cryptic Pursuit: "Whenever a face-down creature you control dies, exile it if it's an instant
//! or sorcery card. You may cast that card until the end of your next turn." Yarus, Roar of the
//! Old Gods: "... return it to the battlefield face down ... if it's a permanent card, then turn
//! it face up."
//!
//! CR 400.7e + CR 608.2h + CR 708.9: the gate reads the card the face-down creature became in the
//! graveyard, never the nameless face-down 2/2 that left the battlefield.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CastingPermission, Duration, PlayerScope};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("Cryptic Pursuit regressions require the integration card fixture")
}

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&t| ManaUnit::new(t, ObjectId(0), false, Vec::new()))
        .collect()
}

fn fill_libraries(scenario: &mut GameScenario) {
    for _ in 0..5 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db());
    }
}

fn assert_manifested(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(
        object.face_down,
        "the library top must be manifested face down"
    );
}

fn assert_drained(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn grants(runner: &GameRunner, id: ObjectId) -> &[CastingPermission] {
    &runner.state().objects[&id].casting_permissions
}

fn assert_single_next_turn_grant(runner: &GameRunner, id: ObjectId) {
    let [permission] = grants(runner, id) else {
        panic!(
            "expected exactly one permission, got {:?}",
            grants(runner, id)
        );
    };
    assert!(
        matches!(
            permission,
            CastingPermission::PlayFromExile {
                duration: Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller
                },
                granted_to: P0,
                ..
            }
        ),
        "unexpected permission {permission:?}"
    );
}

/// Cryptic Pursuit on P0's battlefield; Lightning Bolt from hand manifests `top`, Shock kills it.
fn manifest_and_kill(top: &str) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Cryptic Pursuit", Zone::Battlefield, db());
    let manifested = scenario.add_real_card(P0, top, Zone::Library, db());
    fill_libraries(&mut scenario);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Red; 3]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(bolt).target_player(P1).resolve();
    assert_manifested(&runner, manifested);
    runner.cast(shock).target_object(manifested).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    (runner, manifested)
}

#[test]
fn manifested_instant_dies_and_is_exiled_castable() {
    let (mut runner, bolt) = manifest_and_kill("Lightning Bolt");
    let card = &runner.state().objects[&bolt];
    assert_eq!(card.zone, Zone::Exile);
    assert!(!card.face_down);
    assert_single_next_turn_grant(&runner, bolt);
    assert!(legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt)
    ));

    let outcome = runner.cast(bolt).target_player(P1).resolve();
    assert_eq!(outcome.life_delta(P1), -3);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
}

#[test]
fn manifested_creature_card_dies_and_stays_in_graveyard() {
    let (runner, bears) = manifest_and_kill("Grizzly Bears");
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert!(grants(&runner, bears).is_empty());
}

#[test]
fn simultaneous_deaths_each_read_their_own_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Cryptic Pursuit", Zone::Battlefield, db());
    let bolt_card = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db());
    let bears_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db());
    let shock_card = scenario.add_real_card(P0, "Shock", Zone::Library, db());
    fill_libraries(&mut scenario);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(bolt).target_player(P1).resolve();
    runner.cast(shock).target_player(P1).resolve();
    assert_manifested(&runner, bolt_card);
    assert_manifested(&runner, bears_card);
    // Pyroclasm's own cast manifests the Shock card above it; its Exile below is the reach proof.
    runner.cast(pyroclasm).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);

    assert_eq!(runner.state().objects[&bolt_card].zone, Zone::Exile);
    assert_single_next_turn_grant(&runner, bolt_card);
    assert_eq!(runner.state().objects[&shock_card].zone, Zone::Exile);
    assert_single_next_turn_grant(&runner, shock_card);
    assert_eq!(runner.state().objects[&bears_card].zone, Zone::Graveyard);
    assert!(grants(&runner, bears_card).is_empty());
}

/// Yarus, Roar of the Old Gods on P0's battlefield; Soul Summons manifests `top`, Shock kills it.
fn yarus_manifest_and_kill(top: &str) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Yarus, Roar of the Old Gods", Zone::Battlefield, db());
    let manifested = scenario.add_real_card(P0, top, Zone::Library, db());
    fill_libraries(&mut scenario);
    let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db());
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::White, ManaType::Red, ManaType::Colorless]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner.cast(summons).resolve();
    assert_manifested(&runner, manifested);
    runner.cast(shock).target_object(manifested).resolve();
    runner.advance_until_stack_empty();
    assert_drained(&runner);
    (runner, manifested)
}

#[test]
fn yarus_returns_a_permanent_card_and_leaves_an_instant_card() {
    let (runner, bolt) = yarus_manifest_and_kill("Lightning Bolt");
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);

    let (runner, bears) = yarus_manifest_and_kill("Grizzly Bears");
    let card = &runner.state().objects[&bears];
    assert_eq!(card.zone, Zone::Battlefield);
    assert!(!card.face_down);
    assert_eq!(card.name, "Grizzly Bears");
}
