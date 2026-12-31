//! "for each {E} paid this way" reads the energy paid during this resolution
//! (CR 107.14 + CR 608.2c). Aether Spike's rows live in
//! `stack_entry_node_reach.rs`.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const DIE_YOUNG: &str = "Choose target creature. You get {E}{E} (two energy counters), then you may pay any amount of {E}. The creature gets -1/-1 until end of turn for each {E} paid this way.";

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn energy(runner: &GameRunner) -> u32 {
    runner.state().players[P0.0 as usize].energy
}

/// Casts Die Young on a 5/5 beside a bystander, with `held` energy already
/// owned, and pays `pay` (`None` declines the payment).
fn die_young(held: u32, pay: Option<u32>) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Target", 5, 5).id();
    let bystander = scenario.add_creature(P1, "Bystander", 5, 5).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Die Young", false, DIE_YOUNG)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.state_mut().players[P0.0 as usize].energy = held;
    runner.cast(spell).target_object(target).commit();
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect {
            accept: pay.is_some(),
        })
        .expect("answer the optional payment");
    if let Some(amount) = pay {
        match runner.state().waiting_for {
            WaitingFor::PayAmountChoice { player, max, .. } => {
                assert_eq!(player, P0);
                assert_eq!(max, held + 2);
            }
            ref other => panic!("expected the energy prompt, got {other:?}"),
        }
        runner
            .act(GameAction::SubmitPayAmount { amount })
            .expect("pay energy");
    }
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::PayAmountChoice { .. }
    ));
    assert!(runner.state().stack.is_empty());
    (runner, target, bystander)
}

#[test]
fn die_young_shrinks_by_the_energy_paid_until_end_of_turn() {
    let (mut runner, target, _) = die_young(0, Some(2));
    assert_eq!(pt(&runner, target), (Some(3), Some(3)));
    assert_eq!(energy(&runner), 0);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(pt(&runner, target), (Some(5), Some(5)));
}

#[test]
fn die_young_partial_payment_counts_only_what_was_paid() {
    let (runner, target, _) = die_young(0, Some(1));
    assert_eq!(pt(&runner, target), (Some(4), Some(4)));
    assert_eq!(energy(&runner), 1);
}

#[test]
fn die_young_counts_the_payment_not_the_energy_gained_or_held() {
    let (runner, target, bystander) = die_young(3, Some(4));
    assert_eq!(pt(&runner, target), (Some(1), Some(1)));
    assert_eq!(pt(&runner, bystander), (Some(5), Some(5)));
    assert_eq!(energy(&runner), 1);
}

#[test]
fn die_young_without_energy_paid_changes_nothing() {
    for pay in [Some(0), None] {
        let (runner, target, _) = die_young(0, pay);
        assert_eq!(pt(&runner, target), (Some(5), Some(5)), "{pay:?}");
        assert_eq!(energy(&runner), 2, "{pay:?}");
    }
}
