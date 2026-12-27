//! CR 608.2c: an instruction skipped by its own false condition affects
//! nothing, so following text that reads "this way" sees an empty set, never a
//! set an earlier resolution published.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SHOCK_TEXT: &str = "Shock deals 2 damage to any target.";

fn card_db() -> &'static engine::database::CardDatabase {
    shared_card_db().expect("the integration card fixture must load")
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

fn highest_tracked_set(runner: &GameRunner) -> Vec<ObjectId> {
    let mut members = runner
        .state()
        .tracked_object_sets
        .iter()
        .max_by_key(|(id, _)| id.0)
        .map(|(_, members)| members.clone())
        .unwrap_or_default();
    members.sort();
    members
}

// Kathril's twelve-instruction chain needs more than the default test stack.
#[test]
fn kathril_with_every_gate_false_counts_no_earlier_set() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(kathril_with_every_gate_false_counts_no_earlier_set_body)
        .expect("spawn the deep-chain test on its own stack")
        .join()
        .expect("the deep-chain test must not panic");
}

/// Expedited Inheritance first leaves a two-card set as the highest set; Kathril
/// then enters with only a vanilla creature card in P0's graveyard, so no counter is put on
/// a creature "this way" and Kathril gets no +1/+1 counter.
fn kathril_with_every_gate_false_counts_no_earlier_set_body() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let expedited =
        scenario.add_real_card(P0, "Expedited Inheritance", Zone::Battlefield, card_db());
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut exiled = vec![
        scenario.add_card_to_library_top(P0, "P0 Card A"),
        scenario.add_card_to_library_top(P0, "P0 Card B"),
    ];
    exiled.sort();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();
    let kathril = scenario.add_real_card(P0, "Kathril, Aspect Warper", Zone::Hand, card_db());

    let mut runner = scenario.build();
    runner
        .cast(shock)
        .target_object(bears)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == expedited
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 accepts");
    runner.advance_until_stack_empty();
    assert_resolved(&runner);

    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::White,
            ManaType::Black,
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut casting = runner.cast(kathril).commit();
    casting.act(GameAction::PassPriority).expect("P0 passes");
    casting.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, kathril);
    assert_eq!(
        highest_tracked_set(&runner),
        exiled,
        "the earlier exile is the highest set as Kathril's trigger resolves"
    );
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&kathril].zone, Zone::Battlefield);
    assert!(
        runner.state().objects[&kathril]
            .counters(Reader::Outside)
            .values()
            .all(|&n| n == 0),
        "no counter was put on a creature this way, got {:?}",
        runner.state().objects[&kathril].counters(Reader::Outside)
    );
}
