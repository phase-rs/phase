//! CR 712.14a + CR 110.2a: Optimus returns back face up under its owner's control.

use crate::support::shared_card_db;
use engine::database::CardDatabase;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const FRONT: &str = "Optimus Prime, Hero";
const BACK: &str = "Optimus Prime, Autobot Leader";

#[test]
fn owner_controlled_optimus_returns_converted() {
    destroy_optimus_controlled_by(P1);
}

#[test]
fn stolen_optimus_returns_converted_to_its_owner() {
    destroy_optimus_controlled_by(P0);
}

fn destroy_optimus_controlled_by(controller: PlayerId) {
    // Parse both faces live so a stale curated export cannot mask a regression.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/optimus_prime_hero_mtmte_atomic.json");
    let faces = CardDatabase::from_mtgjson(&path).expect("parse printed Optimus faces");
    let spells = shared_card_db().expect("printed spell fixtures");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let optimus = scenario.add_real_card(P1, FRONT, Zone::Battlefield, &faces);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, spells);
    let theft = (controller == P0)
        .then(|| scenario.add_real_card(P0, "Act of Treason", Zone::Hand, spells));
    let mut pool = vec![ManaType::Black; 3];
    if theft.is_some() {
        pool.extend([ManaType::Red, ManaType::Black, ManaType::Black]);
    }
    scenario.with_mana_pool(
        P0,
        pool.into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    if let Some(spell) = theft {
        runner.cast(spell).target_object(optimus).resolve();
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    }
    let front = &runner.state().objects[&optimus];
    assert_eq!(front.zone, Zone::Battlefield);
    assert_eq!(front.name, FRONT);
    assert_eq!(front.owner, P1);
    assert_eq!(front.controller, controller);
    assert!(!front.transformed);
    assert_eq!(
        front.back_face.as_ref().expect("loaded back face").name,
        BACK
    );

    runner.cast(murder).target_object(optimus).commit();
    runner.pass_both_players();
    // CR 603.3a + CR 603.6c: the last controller controls the dies trigger.
    let state = runner.state();
    assert_eq!(state.objects[&murder].zone, Zone::Graveyard);
    assert_eq!(state.objects[&optimus].zone, Zone::Graveyard);
    assert!(state.players[1].graveyard.contains(&optimus));
    assert_eq!(state.stack.len(), 1);
    let trigger = &state.stack[0];
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(trigger.source_id, optimus);
    assert_eq!(trigger.controller, controller);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));

    runner.resolve_top();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    let returned = &state.objects[&optimus];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.owner, P1);
    assert_eq!(returned.controller, P1);
    assert_eq!(returned.name, BACK);
    assert!(returned.transformed);
}
