//! The Theorist, Jace Beleren — "At the beginning of each opponent's draw step,
//! you draw a card." (issue #11594).
//!
//! CR 603.2b: a beginning-of-opponent's-draw-step trigger triggers when each
//! opponent's draw step begins — and NOT during its controller's own draw step.
//! The active player's normal draw is a turn-based action that doesn't use the
//! stack (CR 504.1 + CR 703.4d); the trigger goes on the stack the next time a
//! player would receive priority (CR 603.3), before the active player gets
//! priority (CR 504.2). CR 102.2 defines the opponent in a two-player game;
//! CR 102.3 in a game between teams.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ORACLE: &str = "At the beginning of each opponent's draw step, you draw a card.\n\
+1: Create a 1/1 blue Illusion creature token.\n\
\u{2212}2: For each opponent, return up to one target artifact or creature that player controls to its owner's hand.\n\
\u{2212}6: Draw three cards. Then put X +1/+1 counters on each creature you control, where X is the number of cards in your hand.";

const P2: PlayerId = PlayerId(2);

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Hand && obj.controller == player)
        .count()
}

/// Seed a small library for each player so the draw-step draws never deck a player.
fn seed_libraries(scenario: &mut GameScenario) {
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Island");
        scenario.add_card_to_library_top(P1, "Forest");
    }
}

fn theorist_on_battlefield(scenario: &mut GameScenario) {
    scenario.add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 3, ORACLE);
}

/// Advance the production turn structure until it is `target_player`'s
/// `target_phase`, answering the turn-based priority/combat windows as they open.
fn advance_to(runner: &mut GameRunner, target_phase: Phase, target_player: PlayerId) {
    for _ in 0..200 {
        if runner.state().phase == target_phase && runner.state().active_player == target_player {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("priority pass while advancing turn");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty attacker declaration");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("empty blocker declaration");
            }
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                let player = candidates
                    .first()
                    .copied()
                    .expect("draw-step order must offer a candidate");
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player })
                    .expect("choose draw-step order");
            }
            _ => break,
        }
    }
    panic!(
        "did not reach {target_player:?}'s {target_phase:?}; phase={:?} active={:?} waiting={:?}",
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
}

/// CR 603.2b + CR 102.2 + CR 504.2: during the OPPONENT's (P1's) draw step, the
/// Theorist's controller (P0) draws a card from the trigger, in addition to P1's
/// own turn-based draw.
#[test]
fn theorist_draws_card_during_opponent_draw_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario);
    theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();
    // Stop at P1's upkeep, before the draw step, to take a clean baseline.
    advance_to(&mut runner, Phase::Upkeep, P1);
    let p0_before = hand_count(&runner, P0);
    let p1_before = hand_count(&runner, P1);

    advance_to(&mut runner, Phase::Draw, P1);
    runner.advance_until_stack_empty();

    let p0_drawn = hand_count(&runner, P0).saturating_sub(p0_before);
    let p1_drawn = hand_count(&runner, P1).saturating_sub(p1_before);

    assert_eq!(
        p1_drawn, 1,
        "the active player P1 must draw their turn-based card"
    );
    assert_eq!(
        p0_drawn, 1,
        "the Theorist's controller P0 must draw a card during the opponent's draw step"
    );
}

/// CR 102.2 + CR 504.2: the trigger is scoped to OPPONENTS' draw steps, so it
/// must NOT fire during its own controller's (P0's) draw step.
#[test]
fn theorist_does_not_draw_during_its_own_draw_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    seed_libraries(&mut scenario);
    theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();
    let p0_before = hand_count(&runner, P0);

    advance_to(&mut runner, Phase::Draw, P0);
    runner.advance_until_stack_empty();

    let p0_drawn = hand_count(&runner, P0).saturating_sub(p0_before);
    assert_eq!(
        p0_drawn, 1,
        "only the turn-based draw may occur during the controller's own draw step"
    );
}

/// CR 603.2b + CR 504.2: in a three-player game the Theorist's controller (P0)
/// draws at EACH opponent's draw step — both P1's and P2's — not only the first
/// opponent's.
#[test]
fn theorist_draws_at_every_opponents_draw_step_in_multiplayer() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Upkeep);
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Island");
        scenario.add_card_to_library_top(P1, "Forest");
        scenario.add_card_to_library_top(P2, "Plains");
    }
    theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();

    advance_to(&mut runner, Phase::Upkeep, P1);
    let p0_before_p1 = hand_count(&runner, P0);
    advance_to(&mut runner, Phase::Draw, P1);
    runner.advance_until_stack_empty();
    let p0_after_p1 = hand_count(&runner, P0);

    advance_to(&mut runner, Phase::Upkeep, P2);
    let p0_before_p2 = hand_count(&runner, P0);
    advance_to(&mut runner, Phase::Draw, P2);
    runner.advance_until_stack_empty();
    let p0_after_p2 = hand_count(&runner, P0);

    assert_eq!(
        p0_after_p1.saturating_sub(p0_before_p1),
        1,
        "P0 must draw a card at P1's draw step"
    );
    assert_eq!(
        p0_after_p2.saturating_sub(p0_before_p2),
        1,
        "P0 must draw a card at P2's draw step"
    );
}

/// CR 805.4 + CR 805.4d + CR 504.2 + CR 121.2d: in Two-Headed Giant the
/// Theorist's controller (P0, team A) draws at the OPPOSING team's shared draw
/// step (team B), once for that step (CR 805.4d: "each opponent's" step trigger
/// fires once, not once per opposing player).
#[test]
fn theorist_draws_at_opposing_team_shared_draw_step() {
    use engine::types::format::FormatConfig;

    const P3: PlayerId = PlayerId(3);

    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::Upkeep);
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Island");
        scenario.add_card_to_library_top(P1, "Forest");
        scenario.add_card_to_library_top(P2, "Plains");
        scenario.add_card_to_library_top(P3, "Swamp");
    }
    theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();

    // Team B's turn: P2 is the representative active seat.
    advance_to(&mut runner, Phase::Upkeep, P2);
    let p0_before = hand_count(&runner, P0);
    advance_to(&mut runner, Phase::Draw, P2);
    // Answer the shared-team draw-step order prompt, then let the step finish.
    for _ in 0..8 {
        if let WaitingFor::ChooseDrawStepOrder { candidates, .. } =
            runner.state().waiting_for.clone()
        {
            let player = candidates.first().copied().expect("a draw-step candidate");
            runner
                .act(GameAction::ChooseDrawStepPlayer { player })
                .expect("choose draw order");
        } else {
            break;
        }
    }
    runner.advance_until_stack_empty();
    let p0_drawn = hand_count(&runner, P0).saturating_sub(p0_before);

    assert_eq!(
        p0_drawn, 1,
        "P0 must draw a card at the opposing team's shared draw step"
    );
}
