//! Runtime coverage for Jhoira, Weatherlight Corsair (FRC).
//!
//! Oracle text (Scryfall):
//! "Whenever Jhoira enters or attacks, target opponent reveals cards from the
//! top of their library until they reveal a historic permanent card. You put
//! that card onto the battlefield under your control and lose life equal to
//! that permanent's mana value. That player puts the rest of the revealed cards
//! on the bottom of their library in a random order."

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const JHOIRA_ORACLE: &str = "Whenever Jhoira enters or attacks, target opponent reveals cards from the top of their library until they reveal a historic permanent card. You put that card onto the battlefield under your control and lose life equal to that permanent's mana value. That player puts the rest of the revealed cards on the bottom of their library in a random order.";

#[test]
fn jhoira_enters_reveals_historic_puts_it_under_your_control_and_loses_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    // Top of P1's library is a non-historic creature (the miss); beneath it is
    // a legendary permanent with mana value 3 (the historic hit).
    let historic = scenario
        .add_creature_to_library_top(P1, "Historic Relic", 1, 1)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let miss = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    runner.cast(jhoira).target_player(P1).resolve();

    let state = runner.state();
    assert_eq!(state.objects[&jhoira].zone, Zone::Battlefield);
    assert_eq!(state.objects[&jhoira].controller, P0);
    assert_eq!(
        state.objects[&historic].zone,
        Zone::Battlefield,
        "the revealed historic permanent card is put onto the battlefield"
    );
    assert_eq!(
        state.objects[&historic].controller, P0,
        "the revealed card enters under Jhoira's controller's control"
    );
    assert_eq!(
        state.players[0].life, 17,
        "Jhoira's controller loses life equal to the permanent's mana value (3)"
    );
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.objects[&miss].zone, Zone::Library);
    assert_eq!(
        state.players[1].library.iter().copied().collect::<Vec<_>>(),
        vec![miss],
        "the rest of the revealed cards goes to the bottom of that player's library"
    );
}

#[test]
fn jhoira_whiff_does_not_lose_life_and_keeps_the_revealed_cards_on_the_bottom() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let top = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let second = scenario
        .add_creature_to_library_top(P1, "Runeclaw Bear", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    runner.cast(jhoira).target_player(P1).resolve();

    let state = runner.state();
    assert_eq!(
        state.players[0].life, 20,
        "no permanent was put, so no life is lost"
    );
    assert_eq!(state.objects[&top].zone, Zone::Library);
    assert_eq!(state.objects[&second].zone, Zone::Library);
    let mut remaining: Vec<_> = state.players[1].library.iter().copied().collect();
    remaining.sort_by_key(|id| id.0);
    let mut expected = vec![top, second];
    expected.sort_by_key(|id| id.0);
    assert_eq!(remaining, expected);
}

#[test]
fn jhoira_attack_trigger_targets_an_opponent_and_reveals_historic() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let historic = scenario
        .add_creature_to_library_top(P1, "Historic Relic", 1, 1)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jhoira, AttackTarget::Player(P1))])
        .expect("Jhoira attacks");

    // P1 is the only legal opponent, so the attack trigger auto-selects it. If
    // a target prompt were offered it would mean the controller (P0) was also
    // legal; any prompt must offer that opponent and only that opponent.
    if let WaitingFor::TriggerTargetSelection { target_slots, .. } =
        runner.state().waiting_for.clone()
    {
        assert_eq!(target_slots.len(), 1);
        assert_eq!(
            target_slots[0].legal_targets,
            vec![TargetRef::Player(P1)],
            "the attack trigger targets an opponent, never Jhoira's controller"
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("choose the opponent");
    }

    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&historic].zone, Zone::Battlefield);
    assert_eq!(state.objects[&historic].controller, P0);
    assert_eq!(state.players[0].life, 18);
}
