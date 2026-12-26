//! Issue #11647: Torment of Hailfire removed a player whose life reached 0 while the spell was
//! still resolving.
//!
//! Oracle text: "Repeat the following process X times. Each opponent loses 3 life unless that
//! player sacrifices a nonland permanent of their choice or discards a card."
//!
//! Ruling (2017-07-14): "State-based actions aren't checked in between repetitions of this
//! process." A player at 0 or less life loses the next time a player would receive priority
//! (CR 104.3b, CR 704.3), and no player has priority while a spell resolves (CR 117.2e), so every
//! opponent keeps making their choices until the last repetition is done.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityCost;
use engine::types::actions::{GameAction, UnlessCostBranch};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

struct Board {
    runner: GameRunner,
    torment: ObjectId,
    /// The card in P1's hand, which lets P1 discard instead of losing life.
    card: ObjectId,
}

/// P0 casts the real card for X = `x` from a board where P1 is at 3 life with one card in hand,
/// and stops at the first choice of the resolution.
fn cast_torment(players: u8, x: u32) -> Board {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let torment = scenario.add_real_card(P0, "Torment of Hailfire", Zone::Hand, db);
    let card = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    for seat in 1..players {
        scenario.add_real_card(PlayerId(seat), "Grizzly Bears", Zone::Battlefield, db);
    }
    scenario.with_life(P1, 3);
    scenario.with_mana_pool(
        P0,
        (0..x + 2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    drop(runner.cast(torment).x(x).resolve());
    Board {
        runner,
        torment,
        card,
    }
}

fn assert_asks(runner: &GameRunner, chooser: PlayerId) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::UnlessPaymentChooseCost { player, .. } if *player == chooser
        ),
        "{chooser:?} must be asked, got {:?}",
        runner.state().waiting_for
    );
}

fn decline(runner: &mut GameRunner, chooser: PlayerId) -> Vec<GameEvent> {
    assert_asks(runner, chooser);
    runner
        .act(GameAction::ChooseUnlessCostBranch {
            choice: UnlessCostBranch::Decline,
        })
        .expect("the chooser declines both costs")
        .events
}

fn losers(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerEliminated { player_id } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[usize::from(player.0)].life
}

#[test]
fn an_opponent_at_zero_life_keeps_choosing_until_the_last_repetition() {
    let Board {
        mut runner,
        torment,
        card,
    } = cast_torment(3, 3);

    // Repetition 1: both opponents choose, then lose 3 life together (CR 101.4).
    assert_eq!(losers(&decline(&mut runner, P1)), []);
    assert_eq!(losers(&decline(&mut runner, P2)), []);
    assert_eq!(life(&runner, P1), 0);

    // Repetition 2: P1 is still in the game, is asked again, and pays by discarding.
    let WaitingFor::UnlessPaymentChooseCost { player, costs, .. } = &runner.state().waiting_for
    else {
        panic!("repetition 2: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1, "P1 at 0 life makes repetition 2's choice");
    let index = costs
        .iter()
        .position(|cost| matches!(cost, AbilityCost::Discard { .. }))
        .expect("the discard is offered");
    runner
        .act(GameAction::ChooseUnlessCostBranch {
            choice: UnlessCostBranch::Pay { index },
        })
        .expect("P1 chooses to discard");
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("P1 chooses the card to discard");
    assert_eq!(losers(&decline(&mut runner, P2)), []);
    assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    assert_eq!(life(&runner, P1), 0, "P1 discarded instead of losing life");

    // Repetition 3: P1 is asked once more. P2's answer finishes the spell, and P1 loses at the
    // check before the next priority.
    assert_eq!(losers(&decline(&mut runner, P1)), []);
    assert!(!runner.state().players[1].is_eliminated);
    let events = decline(&mut runner, P2);
    assert_eq!(losers(&events), [P1]);
    assert_eq!(life(&runner, P1), -3);
    let resolved = events
        .iter()
        .position(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == torment),
        )
        .expect("Torment of Hailfire resolved");
    let lost = events
        .iter()
        .position(|event| matches!(event, GameEvent::PlayerEliminated { .. }))
        .expect("P1 left the game");
    assert!(
        resolved < lost,
        "CR 608.2n + CR 704.3: the spell finished before the loss: {events:?}"
    );
    assert_eq!(runner.state().objects[&torment].zone, Zone::Graveyard);
    assert_eq!(life(&runner, P2), 11);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// The only opponent at 0 life is asked in every repetition, and the game ends after the last.
#[test]
fn the_last_opponent_at_zero_life_ends_the_game_only_after_the_spell() {
    let mut runner = cast_torment(2, 2).runner;
    assert_eq!(losers(&decline(&mut runner, P1)), []);
    assert_eq!(life(&runner, P1), 0);
    assert!(runner.state().game_end.is_none());

    assert_eq!(losers(&decline(&mut runner, P1)), [P1]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}
