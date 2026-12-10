use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ManaChoice, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

fn sacrifice_to_altar(runner: &mut GameRunner, altar: ObjectId, victim: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Altar activates");
    loop {
        let action = match &runner.state().waiting_for {
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => GameAction::SelectCards {
                cards: vec![victim],
            },
            WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Black),
                count: 1,
            },
            _ => break,
        };
        runner
            .act(action)
            .expect("the Altar's cost and mana resolve");
    }
}

fn order_prompt(runner: &GameRunner) -> (PlayerId, Vec<ObjectId>) {
    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!(
            "expected OrderTriggers, got {}",
            runner.state().waiting_for.variant_name()
        );
    };
    (*player, triggers.iter().map(|t| t.source_id).collect())
}

/// CR 603.3b: each Walking Corpse sacrificed to Phyrexian Altar triggers Zulaport Cutthroat and
/// Extractor Demon, and P0 chooses their order every time, even after the Demon's trigger was
/// placed last and paused for its target.
#[test]
fn a_second_altar_sacrifice_asks_for_the_trigger_order_again() {
    let db = shared_card_db().expect("the checked-in fixture holds every card");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Card A", "Card B", "Card C", "Card D"]);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let zulaport = scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    let demon = scenario.add_real_card(P0, "Extractor Demon", Zone::Battlefield, db);
    let corpse_a = scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let corpse_b = scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let mut runner = scenario.build();

    sacrifice_to_altar(&mut runner, altar, corpse_a);
    let (player, sources) = order_prompt(&runner);
    assert_eq!(player, P0);
    let mut sorted = sources.clone();
    sorted.sort();
    let mut expected = vec![zulaport, demon];
    expected.sort();
    assert_eq!(sorted, expected);

    let position = |id| sources.iter().position(|s| *s == id).unwrap();
    runner
        .act(GameAction::OrderTriggers {
            order: vec![position(zulaport), position(demon)],
        })
        .expect("the order is accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{}",
        runner.state().waiting_for.variant_name()
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 2);
    assert_eq!(stack.back().map(|entry| entry.source_id), Some(demon));

    while !runner.state().stack.is_empty() {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("unexpected prompt {}", other.variant_name()),
        };
        runner.act(action).expect("the batch resolves");
    }
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[1].graveyard.len(), 2);
    assert_eq!((state.players[0].life, state.players[1].life), (21, 19));

    sacrifice_to_altar(&mut runner, altar, corpse_b);
    let (player, sources) = order_prompt(&runner);
    assert_eq!(player, P0);
    let mut sorted = sources;
    sorted.sort();
    assert_eq!(sorted, expected);
}
