//! CR 701.63a + CR 111.4: the Spirit that endure creates has a name, and with it its art.

use std::sync::Arc;

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Catalog art of the X/X Spirit that Krumar Initiate prints.
const X_X_SPIRIT_PRESET: &str = "ce47d822-2ec8-5683-91d7-96716305caac";

/// Catalog art of the plain white 2/2 Spirit, found when the enduring creature prints none.
const TWO_TWO_SPIRIT_PRESET: &str = "c5d0dea4-a25d-5c20-8ddd-f9684af1a48a";

fn db() -> Arc<CardDatabase> {
    Arc::new(CardDatabase::from_integration_fixture_cached().unwrap())
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

/// Krumar Initiate on the battlefield, its "endures 2" waiting for the choice.
fn krumar_endures_two(db: &Arc<CardDatabase>) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana(ManaType::Black, 3));
    let krumar = scenario.add_real_card(P0, "Krumar Initiate", Zone::Battlefield, db);
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db));
    runner.activate(krumar, 0).x(2).resolve();
    runner
}

/// Takes the Spirit from the open endure choice, checks its name and size, and returns the
/// preset of its art.
fn choose_spirit(runner: &mut GameRunner) -> String {
    let WaitingFor::ChooseOneOfBranch {
        player: P0,
        branches,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the endure choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = branches
        .iter()
        .position(|branch| matches!(branch.effect.as_ref(), Effect::Token { .. }))
        .unwrap();
    runner.act(GameAction::ChooseBranch { index }).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());

    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.is_token)
        .collect();
    let [spirit] = tokens.as_slice() else {
        panic!("expected one token, got {}", tokens.len());
    };
    assert_eq!(spirit.name, "Spirit Token");
    assert_eq!(spirit.power(Reader::Outside), Some(2));
    assert_eq!(spirit.toughness(Reader::Outside), Some(2));
    let art = spirit.token_image_ref.as_ref().expect("the Spirit has art");
    art.preset_id.to_string()
}

#[test]
fn krumar_initiates_spirit_has_its_name_and_art() {
    let mut runner = krumar_endures_two(&db());
    assert_eq!(choose_spirit(&mut runner), X_X_SPIRIT_PRESET);
}

#[test]
fn warden_of_the_groves_spirit_has_its_name_and_art() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana(ManaType::Green, 2));
    let warden = scenario.add_real_card(P0, "Warden of the Grove", Zone::Battlefield, &db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, &db);
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(&db));
    runner
        .state_mut()
        .objects
        .get_mut(&warden)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);

    // "It endures X": the entering Grizzly Bears endures, not Warden.
    runner.cast(bears).resolve();
    assert_eq!(choose_spirit(&mut runner), TWO_TWO_SPIRIT_PRESET);
}

/// The open endure choice of an older save holds the token without a name, as a new one does.
/// The Spirit gets its name and art when it is created after the load.
#[test]
fn a_spirit_from_a_loaded_endure_choice_has_its_name_and_art() {
    let db = db();
    let runner = krumar_endures_two(&db);
    let WaitingFor::ChooseOneOfBranch { branches, .. } = &runner.state().waiting_for else {
        panic!("expected the endure choice");
    };
    assert!(branches.iter().any(
        |branch| matches!(branch.effect.as_ref(), Effect::Token { name, .. } if name.is_empty())
    ));
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            state.all_card_names = db.card_names();
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .unwrap();
    let mut runner = GameRunner::from_state(restored);
    assert_eq!(choose_spirit(&mut runner), X_X_SPIRIT_PRESET);
}
