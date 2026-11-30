//! Issue #11477: Post-game board after a 1v1 win must retain the loser's
//! permanents on the battlefield rather than exiling them before GameOver
//! (CR 800.4a vs CR 104.1).
//!
//! Under CR 104.1, a two-player game ends immediately when a player wins or
//! loses. CR 800.4a ("all objects owned by that player leave the game...") is
//! an optional multiplayer continuation rule ("Unlike two-player games,
//! multiplayer games can continue after one or more players have left the game",
//! CR 800.4) and does not dismantle the terminal battlefield state of a 1v1 game.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::phase::Phase;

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

    // CR 104.1 + CR 800.4: The losing player's permanents must remain on the
    // battlefield for post-game review, not swept into exile under CR 800.4a.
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
