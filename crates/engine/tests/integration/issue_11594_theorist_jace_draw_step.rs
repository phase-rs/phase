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
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const ORACLE: &str = "At the beginning of each opponent's draw step, you draw a card.\n\
+1: Create a 1/1 blue Illusion creature token.\n\
\u{2212}2: For each opponent, return up to one target artifact or creature that player controls to its owner's hand.\n\
\u{2212}6: Draw three cards. Then put X +1/+1 counters on each creature you control, where X is the number of cards in your hand.";

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// CR 402.1: Read a player's hand count directly from `Player::hand`
/// (mirroring `ScenarioResult::hand_count`).
fn player_hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .unwrap_or_else(|| panic!("player {player:?} must exist"))
        .hand
        .len()
}

/// Seed a small library for each player so draw-step draws never deck a player.
fn seed_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    let cards = ["Island", "Forest", "Plains", "Swamp"];
    for (idx, &player) in players.iter().enumerate() {
        let card = cards[idx % cards.len()];
        for _ in 0..6 {
            scenario.add_card_to_library_top(player, card);
        }
    }
}

fn theorist_on_battlefield(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 3, ORACLE)
        .id()
}

/// CR 603.2b + CR 603.3: Assert that the stack holds exactly one pending
/// triggered ability from `theorist` controlled by `P0`.
fn assert_single_theorist_trigger_on_stack(runner: &GameRunner, theorist: ObjectId) {
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        1,
        "expected exactly one pending trigger from The Theorist on the stack; got {stack:?}"
    );
    let entry = &stack[0];
    assert_eq!(
        entry.source_id, theorist,
        "pending stack entry must originate from The Theorist"
    );
    assert_eq!(
        entry.controller, P0,
        "The Theorist's trigger must be controlled by P0"
    );
    assert!(
        matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if source_id == theorist
        ),
        "stack entry must be a TriggeredAbility from The Theorist; got {:?}",
        entry.kind
    );
}

/// CR 603.2b + CR 603.3 + CR 102.2 + CR 504.1 + CR 504.2 + CR 703.4d:
/// during the OPPONENT's (P1's) draw step, P1 performs their turn-based draw
/// before priority, The Theorist's trigger goes on the stack waiting for
/// responses (P0's hand is still unchanged), and resolving the trigger draws
/// P0 a card and returns priority to P1 in the draw step.
#[test]
fn theorist_draws_card_during_opponent_draw_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    seed_libraries(&mut scenario, &[P0, P1]);
    let theorist = theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();
    // Advance from P0's end step to P1's upkeep to take a clean baseline.
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let p0_before = player_hand_count(&runner, P0);
    let p1_before = player_hand_count(&runner, P1);

    // Enter P1's draw step and stop at the first draw-step priority window.
    runner.advance_to_phase(Phase::Draw);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "CR 504.2: active player P1 must receive priority with The Theorist's trigger on the stack; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        player_hand_count(&runner, P1),
        p1_before + 1,
        "CR 504.1 + CR 703.4d: active player P1 must complete their turn-based draw before priority"
    );
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before,
        "CR 603.3: P0 must not draw until The Theorist's triggered ability resolves off the stack"
    );
    assert_single_theorist_trigger_on_stack(&runner, theorist);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after resolving The Theorist's trigger"
    );
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "CR 117.3b: P1, the active player, must hold draw-step priority after The Theorist's trigger resolves; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        player_hand_count(&runner, P1),
        p1_before + 1,
        "active player P1 must still have drawn only their turn-based card"
    );
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before + 1,
        "The Theorist's controller P0 must draw a card when the trigger resolves"
    );
}

/// CR 102.2 + CR 504.1 + CR 504.2 + CR 603.2b: the trigger is scoped to
/// OPPONENTS' draw steps, so during its controller's (P0's) own draw step the
/// game reaches draw-step priority with P0's normal turn-based draw and an
/// empty stack (no Theorist trigger).
#[test]
fn theorist_does_not_draw_during_its_own_draw_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    seed_libraries(&mut scenario, &[P0, P1]);
    let _theorist = theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let p0_before = player_hand_count(&runner, P0);

    runner.advance_to_phase(Phase::Draw);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "CR 504.2: P0 must reach draw-step priority; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "CR 102.2 + CR 603.2b: The Theorist must NOT trigger during its controller's own draw step; got {:?}",
        runner.state().stack
    );
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before + 1,
        "CR 504.1: only the turn-based draw may occur during the controller's own draw step"
    );
}

/// CR 603.2b + CR 603.3 + CR 504.1 + CR 504.2: in a three-player game, The
/// Theorist triggers and uses the stack at EACH opponent's draw step — both
/// P1's and P2's — not only the first opponent's.
#[test]
fn theorist_draws_at_every_opponents_draw_step_in_multiplayer() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::End);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    let theorist = theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();

    // Advance from P0's end step to P1's upkeep, then P1's draw step.
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let p0_before_p1 = player_hand_count(&runner, P0);
    let p1_before = player_hand_count(&runner, P1);

    runner.advance_to_phase(Phase::Draw);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold draw-step priority while The Theorist's trigger is on the stack; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(player_hand_count(&runner, P1), p1_before + 1);
    assert_eq!(player_hand_count(&runner, P0), p0_before_p1);
    assert_single_theorist_trigger_on_stack(&runner, theorist);

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before_p1 + 1,
        "P0 must draw a card at P1's draw step"
    );

    // Advance across P1's remaining steps (no creatures on board, so combat has
    // no attacker prompt) into P2's upkeep.
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let p0_before_p2 = player_hand_count(&runner, P0);
    let p2_before = player_hand_count(&runner, P2);

    runner.advance_to_phase(Phase::Draw);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "P2 must hold draw-step priority while The Theorist's trigger is on the stack; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(player_hand_count(&runner, P2), p2_before + 1);
    assert_eq!(player_hand_count(&runner, P0), p0_before_p2);
    assert_single_theorist_trigger_on_stack(&runner, theorist);

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P2
    ));
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before_p2 + 1,
        "P0 must draw a card at P2's draw step"
    );
}

/// CR 805.4 + CR 805.4b + CR 805.4d + CR 121.2d + CR 805.6a + CR 504.2 + CR 603.3:
/// in Two-Headed Giant, entering the opposing team's (team B: P2/P3) shared
/// draw step opens `ChooseDrawStepOrder` with P2 as chooser and `[P2, P3]` as
/// candidates. Choosing the non-identity order (`P3` first) executes both
/// teammates' turn-based draws in `[P3, P2]` order, then places exactly ONE
/// trigger from The Theorist on the stack (CR 805.4d: "you" does not refer to
/// "that opponent", so it triggers once for the shared step, not once per
/// opposing player), and resolving it draws P0 one card and returns normal
/// draw-step priority.
#[test]
fn theorist_draws_at_opposing_team_shared_draw_step() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::End);
    seed_libraries(&mut scenario, &[P0, P1, P2, P3]);
    let theorist = theorist_on_battlefield(&mut scenario);

    let mut runner = scenario.build();

    // Advance from team A's end step to team B's upkeep (P2 is active representative).
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let p0_before = player_hand_count(&runner, P0);
    let p2_before = player_hand_count(&runner, P2);
    let p3_before = player_hand_count(&runner, P3);

    // Enter team B's draw step: must pause unconditionally at ChooseDrawStepOrder.
    runner.advance_to_phase(Phase::Draw);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDrawStepOrder {
                player,
                candidates,
                ordered,
            } if *player == P2 && candidates == &[P2, P3] && ordered.is_empty()
        ),
        "CR 121.2d + CR 805.6a: opposing team's draw step must open ChooseDrawStepOrder \
         with P2 as chooser and [P2, P3] as candidates; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "CR 603.3 + CR 504.1: The Theorist's trigger must not be placed on the stack before \
         the active team's turn-based draws complete; got {:?}",
        runner.state().stack
    );
    assert_eq!(player_hand_count(&runner, P0), p0_before);
    assert_eq!(player_hand_count(&runner, P2), p2_before);
    assert_eq!(player_hand_count(&runner, P3), p3_before);

    // Choose non-identity order (P3 first) through the public action path.
    let draw_result = runner
        .act(GameAction::ChooseDrawStepPlayer { player: P3 })
        .expect("P2 selects P3 to draw first");
    let draw_order: Vec<PlayerId> = draw_result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect();
    assert_eq!(
        draw_order,
        vec![P3, P2],
        "CR 121.2d + CR 805.6a: team B must perform turn-based draws in chosen order [P3, P2]"
    );
    assert_eq!(
        player_hand_count(&runner, P2),
        p2_before + 1,
        "CR 805.4b: P2 must receive their turn-based draw"
    );
    assert_eq!(
        player_hand_count(&runner, P3),
        p3_before + 1,
        "CR 805.4b: P3 must receive their turn-based draw"
    );
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before,
        "CR 603.3: P0 must not draw before The Theorist's trigger resolves"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "CR 504.2 + CR 805.5: P2, representing the active team, must hold priority with the held Theorist trigger on the stack; got {:?}",
        runner.state().waiting_for
    );
    assert_single_theorist_trigger_on_stack(&runner, theorist);

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after resolving The Theorist's trigger"
    );
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::Draw);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P2),
        "CR 805.5b: P2, representing the active team, must hold normal draw-step priority after resolution; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        player_hand_count(&runner, P0),
        p0_before + 1,
        "CR 805.4d: P0 must draw exactly one card at the opposing team's shared draw step"
    );
    assert_eq!(player_hand_count(&runner, P2), p2_before + 1);
    assert_eq!(player_hand_count(&runner, P3), p3_before + 1);
}
