//! Issue #11477: the post-game board after a 1v1 game shows the game as it
//! ended, rather than with the loser's objects exiled before GameOver.
//!
//! CR 800.1: "A multiplayer game is a game that begins with more than two
//! players." CR 800.4a's departure (owned objects leave the game, control
//! effects giving the leaver control end, the leaver's stack objects that are
//! not cards cease to exist, the rest of what they control is exiled) is a
//! multiplayer rule. In a game that began with two players, a player's leaving
//! ends the game (CR 104.2a, CR 104.3a, CR 104.4a), and "a game ends
//! immediately" (CR 104.1), so no object moves and no control effect ends.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Act of Treason's Oracle text.
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that \
    creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

#[test]
fn two_player_lethal_damage_loss_preserves_loser_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 3);

    let p0_creature = scenario.add_creature(P0, "Attacker", 4, 4).id();
    let p1_creature = scenario.add_creature(P1, "Defender Bear", 2, 2).id();
    let bolt_id = scenario.add_bolt_to_hand(P0);

    let mut runner = scenario.build();

    let bolt_card_id = runner.state().objects[&bolt_id].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: bolt_id,
            card_id: bolt_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("select target");
    }

    runner.resolve_top();

    // P1 reaches 0 life and is eliminated, ending the game immediately (CR 104.1).
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(p) } if p == P0
        ),
        "Game should be over with P0 winning. Got: {:?}",
        runner.state().waiting_for
    );

    // CR 800.1 + CR 104.1: the losing player's permanents stay on the
    // battlefield the game ended with; CR 800.4a does not run in a duel.
    assert!(
        runner.state().battlefield.contains(&p1_creature),
        "loser's creature must remain on battlefield after 1v1 game end"
    );
    assert!(
        !runner.state().exile.contains(&p1_creature),
        "loser's creature must not be in exile after 1v1 game end"
    );
    assert!(
        runner.state().battlefield.contains(&p0_creature),
        "winner's creature must remain on battlefield"
    );
}

#[test]
fn two_player_concession_preserves_conceding_player_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let p0_creature = scenario.add_creature(P0, "Player Bear", 2, 2).id();
    let p1_creature = scenario.add_creature(P1, "Conceding Bear", 2, 2).id();

    let mut runner = scenario.build();

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("concede should succeed");

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(p) } if p == P0
        ),
        "Game should be over with P0 winning after P1 concedes. Got: {:?}",
        runner.state().waiting_for
    );

    assert!(
        runner.state().battlefield.contains(&p1_creature),
        "conceding player's creature must remain on battlefield after 1v1 concession"
    );
    assert!(
        !runner.state().exile.contains(&p1_creature),
        "conceding player's creature must not be in exile after 1v1 concession"
    );
    assert!(runner.state().battlefield.contains(&p0_creature));
}

/// CR 800.1 + CR 104.3a + CR 104.1: P0 resolves Act of Treason on P1's Grizzly
/// Bears, then concedes that turn. The two-player game ends with the Bears under
/// P0's control, and that is how the final state shows them: the control effect
/// does not end (CR 800.4a's second step is a multiplayer rule), and P0's cards
/// stay in P0's graveyard and hand.
///
/// REVERT-FAILING: ending control effects in a duel hands the Bears back to P1,
/// and sweeping the other zones exiles Act of Treason and the card in hand.
#[test]
fn two_player_concession_keeps_a_resolved_control_effect_and_every_zone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .with_mana_cost(ManaCost::zero())
        .id();
    let in_hand = scenario.add_creature_to_hand(P0, "Spare Bear", 2, 2).id();
    let mut runner = scenario.build();

    runner.cast(treason).target_objects(&[bears]).resolve();
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "reach: Act of Treason resolved and P0 controls the Bears"
    );
    assert_eq!(runner.state().objects[&treason].zone, Zone::Graveyard);

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
    assert!(runner.state().battlefield.contains(&bears));
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "the Bears stay under the control they had when the game ended"
    );
    assert_eq!(runner.state().objects[&treason].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&in_hand].zone, Zone::Hand);
}
