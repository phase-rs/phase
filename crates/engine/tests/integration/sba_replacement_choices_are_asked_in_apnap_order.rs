//! CR 616.1 + CR 101.4: simultaneous death choices use APNAP, not discovery order.
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

#[test]
fn sba_replacement_choices_are_asked_in_apnap_order() {
    let p2 = PlayerId(2);
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let rip = s.add_enchantment_from_oracle(P0, "Rest in Peace", "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.").id();
    let leyline = s.add_enchantment_from_oracle(P0, "Leyline of the Void", "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.").id();
    let second = s.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let first = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let pyroclasm = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Pyroclasm",
            false,
            "Pyroclasm deals 2 damage to each creature.",
        )
        .id();
    let mut runner = s.build();
    for id in [rip, leyline] {
        assert!(!runner.state().objects[&id]
            .replacement_definitions
            .is_empty());
    }
    let paused = runner.cast(pyroclasm).resolve();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = paused.final_waiting_for()
    else {
        panic!("death must pause");
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    for _ in 0..24 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {other:?}"),
        };
        runner.act(action).unwrap();
    }
    for id in [first, second] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}
