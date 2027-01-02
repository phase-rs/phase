//! CR 601.2a + CR 601.2f + CR 709.3a: an alternative cost that reads "its mana
//! value" is paid at the cast half's own mana value. A split card's off-stack
//! mana value combines both halves (CR 709.4b), but the card is a spell of the
//! chosen half once it is proposed, which is when the cost is determined.
//!
//! Assault // Battery: Assault {R} (mana value 1), Battery {3}{G} (mana value
//! 4), 5 combined.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::rules::run_combat;

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

fn put_on_library_top(
    runner: &mut GameRunner,
    id: ObjectId,
    owner: engine::types::player::PlayerId,
) {
    let library = &mut runner.state_mut().players[owner.0 as usize].library;
    library.retain(|card| *card != id);
    library.insert(0, id);
}

/// Bolas's Citadel: "If you cast a spell this way, pay life equal to its mana
/// value rather than pay its mana cost." Casting Assault from the top of the
/// library costs 1 life, not 5.
#[test]
fn bolas_citadel_charges_the_cast_half_of_a_split_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Bolas's Citadel", Zone::Battlefield, db());
    let assault = scenario.add_real_card(P0, "Assault", Zone::Library, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    put_on_library_top(&mut runner, assault, P0);

    runner
        .cast(assault)
        .modal_back_face(false)
        .target_player(P1)
        .resolve();

    assert_eq!(
        runner.state().objects[&assault].zone,
        Zone::Graveyard,
        "reach: Assault was cast from the top of the library and resolved"
    );
    assert_eq!(runner.life(P1), 18, "Assault dealt 2 damage");
    assert_eq!(
        runner.life(P0),
        19,
        "Assault costs 1 life for its own mana value, not 5 for both halves"
    );
}

/// CR 709.3a: only the chosen half is evaluated to see if it can be cast, so
/// 2 life is enough for Assault.
#[test]
fn bolas_citadel_offers_a_half_the_player_can_pay_for() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 2);
    scenario.add_real_card(P0, "Bolas's Citadel", Zone::Battlefield, db());
    let assault = scenario.add_real_card(P0, "Assault", Zone::Library, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    put_on_library_top(&mut runner, assault, P0);

    assert!(engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == assault)));
    runner
        .cast(assault)
        .modal_back_face(false)
        .target_player(P1)
        .resolve();

    assert_eq!(runner.life(P1), 18, "Assault dealt 2 damage");
    assert_eq!(runner.life(P0), 1, "Assault costs 1 life");
}

/// Nashi, Moon Sage's Scion: "Until end of turn, you may play one of those
/// cards. If you cast a spell this way, pay life equal to its mana value rather
/// than paying its mana cost." After Nashi's combat damage exiles Assault //
/// Battery, casting Assault costs 1 life, not 5.
#[test]
fn nashi_charges_the_cast_half_of_a_split_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nashi = scenario.add_real_card(P0, "Nashi, Moon Sage's Scion", Zone::Battlefield, db());
    let assault = scenario.add_real_card(P1, "Assault", Zone::Library, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Library, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    put_on_library_top(&mut runner, assault, P1);
    put_on_library_top(&mut runner, island, P0);

    run_combat(&mut runner, vec![nashi], vec![]);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&assault].zone,
        Zone::Exile,
        "reach: Nashi's combat damage exiled Assault // Battery, found {:?}",
        runner.state().waiting_for
    );
    runner.advance_to_phase(Phase::PostCombatMain);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: a main-phase priority window, found {:?}",
        runner.state().waiting_for
    );
    let life_before = runner.life(P0);
    let opponent_before = runner.life(P1);

    runner
        .cast(assault)
        .modal_back_face(false)
        .target_player(P1)
        .resolve();

    assert_eq!(
        runner.state().objects[&assault].zone,
        Zone::Graveyard,
        "reach: Assault was cast from exile and resolved"
    );
    assert_eq!(
        runner.life(P1),
        opponent_before - 2,
        "Assault dealt 2 damage"
    );
    assert_eq!(
        runner.life(P0),
        life_before - 1,
        "Assault costs 1 life for its own mana value, not 5 for both halves"
    );
}

/// CR 118.9d + CR 601.2h: the same declaration tail serves Bolas's Citadel. A
/// spell that declares its kicker before its targets (Bloodchief's Thirst, mana
/// value 1) cast from the top of the library with the kicker unpaid costs 1
/// life, not nothing.
#[test]
fn bolas_citadel_charges_a_kicker_spell_declared_before_its_targets() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Bolas's Citadel", Zone::Battlefield, db());
    let thirst = scenario.add_real_card(P0, "Bloodchief's Thirst", Zone::Library, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    put_on_library_top(&mut runner, thirst, P0);

    runner.cast(thirst).target_object(bears).resolve();

    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach: Bloodchief's Thirst was cast from the top of the library and resolved"
    );
    assert_eq!(
        runner.life(P0),
        19,
        "Bloodchief's Thirst costs 1 life for its mana value"
    );
}
