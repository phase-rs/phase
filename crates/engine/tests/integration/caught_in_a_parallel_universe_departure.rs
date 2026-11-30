//! Caught in a Parallel Universe: "When you encounter Caught in a Parallel
//! Universe, each player chooses a creature controlled by the player to their
//! left. Each player creates a token that's a copy of the creature they chose,
//! except it has menace."
//!
//! A player who leaves the game while the walk is open (CR 104.3a + CR 800.4a)
//! is never asked to choose, and the triggers of a copy made before the walk
//! pauses again are kept for the next priority boundary (CR 603.2).

use engine::game::planechase;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ControllerRef, QuantityModification, ReplacementDefinition, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn encounter(mut scenario: GameScenario) -> GameRunner {
    let db = shared_card_db().expect("the integration card fixture is available");
    let naya = scenario.add_real_card(P0, "Naya", Zone::Command, db);
    let phenomenon = scenario.add_real_card(P0, "Caught in a Parallel Universe", Zone::Command, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.planar_controller = Some(P0);
    state.command_zone.retain(|id| *id != phenomenon);
    state.objects.get_mut(&phenomenon).unwrap().face_down = true;
    state.planar_deck.push_back(phenomenon);

    planechase::planeswalk(state, P0, &mut Vec::new());
    assert_eq!(planechase::active_plane(runner.state()), Some(phenomenon));
    pass_until_prompt(&mut runner);
    assert_ne!(planechase::active_plane(runner.state()), Some(naya));
    runner
}

fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner.pass_holding_team().expect("priority passes");
    }
}

fn assert_copy_prompt(runner: &GameRunner, chooser: PlayerId, pool: &[ObjectId]) {
    let WaitingFor::EachPlayerCopyChosenSelection {
        player, eligible, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected {chooser:?}'s copy choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, chooser, "copy chooser");
    assert_eq!(eligible.len(), pool.len());
    for id in pool {
        assert!(
            eligible.contains(&TargetRef::Object(*id)),
            "missing {id:?} from {eligible:?}"
        );
    }
}

fn select_copy(runner: &mut GameRunner, object: ObjectId) {
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(object)],
        })
        .expect("copy choice succeeds");
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn caught_in_a_parallel_universe_skips_conceded_chooser() {
    let db = shared_card_db().expect("the integration card fixture is available");
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 4, 304);
    scenario.at_phase(Phase::PreCombatMain);
    let p1_bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let p1_lion = scenario.add_real_card(P1, "Savannah Lions", Zone::Battlefield, db);
    let p2_bear = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let p2_lion = scenario.add_real_card(P2, "Savannah Lions", Zone::Battlefield, db);
    let p3_bear = scenario.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let p3_lion = scenario.add_real_card(P3, "Savannah Lions", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = encounter(scenario);

    assert_copy_prompt(&runner, P0, &[p1_bear, p1_lion]);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert_copy_prompt(&runner, P0, &[p2_bear, p2_lion]);
    select_copy(&mut runner, p2_bear);
    assert_copy_prompt(&runner, P2, &[p3_bear, p3_lion]);
    select_copy(&mut runner, p3_lion);
    assert_resolved(&runner);
}

#[test]
fn caught_in_a_parallel_universe_retains_etb_across_departure_replacement_pause() {
    let db = shared_card_db().expect("the integration card fixture is available");
    let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 4, 305);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Lone Missionary", Zone::Battlefield, db);
    scenario.add_real_card(P2, "Doubling Season", Zone::Battlefield, db);
    // Adding one token and doubling the count produce different results in
    // different orders, so the token replacement pipeline asks P2 to choose.
    // The adder is synthetic: the nearest printed one, Chatterfang, Squirrel
    // General, adds different tokens rather than more of the same.
    scenario
        .add_artifact_from_oracle(P2, "Token Augmenter", "")
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::CreateToken)
                .token_owner_scope(ControllerRef::You)
                .quantity_modification(QuantityModification::Plus { value: 1 }),
        );
    let p3_bear = scenario.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let p3_lion = scenario.add_real_card(P3, "Savannah Lions", Zone::Battlefield, db);
    let mut runner = encounter(scenario);

    assert_copy_prompt(&runner, P2, &[p3_bear, p3_lion]);
    let starting_life = runner.state().players[0].life;
    runner
        .act(GameAction::Concede { player_id: P3 })
        .expect("P3 concedes");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P2,
                candidate_count: 2,
                ..
            }
        ),
        "expected P2's token replacement choice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[0].life, starting_life);
    assert!(runner.state().battlefield.iter().any(|id| {
        let object = &runner.state().objects[id];
        object.is_token && object.controller == P0 && object.name == "Lone Missionary"
    }));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P2 orders the token replacements");
    for _ in 0..12 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner.pass_holding_team().expect("resolve the token's ETB");
    }
    assert_resolved(&runner);
    assert_eq!(runner.state().players[0].life, starting_life + 4);
}
