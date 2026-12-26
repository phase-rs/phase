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
use engine::types::game_state::{CastPaymentMode, ReplacementCandidateSummary, WaitingFor};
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

/// P0 casts Traumatic Critique ("Traumatic Critique deals X damage to any target. Draw two cards,
/// then discard a card.") for lethal damage on P1, who controls Notion Thief ("If an opponent
/// would draw a card except the first one they draw in each of their draw steps, instead that
/// player skips that draw and you draw a card."), Abundance ("If you would draw a card, you may
/// instead choose land or nonland and reveal cards from the top of your library until you reveal
/// a card of the chosen kind. ...") and Words of Worship. P1 answers with Words of Worship
/// ("{1}: The next time you would draw a card this turn, you gain 5 life instead."). P1 is at 0
/// life when Notion Thief gives them P0's first draw, and has to choose what replaces it
/// (CR 616.1). Words of Worship puts P1 back above 0 before the check (CR 704.3), so P1 stays.
#[test]
fn a_player_back_above_zero_life_before_the_spell_is_done_stays() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let critique = scenario.add_real_card(P0, "Traumatic Critique", Zone::Hand, db);
    let discard = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Swamp", Zone::Hand, db);
    scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db);
    let abundance = scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
    let words = scenario.add_real_card(P1, "Words of Worship", Zone::Battlefield, db);
    for player in [P0, P1, P2] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Plains", Zone::Library, db);
        }
    }
    scenario.with_life(P1, 3);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
        ]
        .map(mana)
        .to_vec(),
    );
    scenario.with_mana_pool(P1, vec![mana(ManaType::White)]);
    let mut runner = scenario.build();

    drop(runner.cast(critique).x(3).target_player(P1).commit());
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner
        .act(GameAction::ActivateAbility {
            source_id: words,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 answers with Words of Worship");
    runner.resolve_top();
    assert_eq!(life(&runner, P1), 3);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();

    // P0's first draw is P1's now. Abundance and Words of Worship can both replace it.
    let candidates = replacements_offered_to(&runner, P1);
    assert_eq!(candidates.len(), 2);
    assert_eq!(life(&runner, P1), 0, "Traumatic Critique dealt 3 damage");
    assert!(!runner.state().players[1].is_eliminated);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id != abundance)
        .expect("Words of Worship is offered");
    let mut events = runner
        .act(GameAction::ChooseReplacement { index })
        .expect("P1 picks Words of Worship")
        .events;
    assert_eq!(life(&runner, P1), 5, "Words of Worship: P1 gains 5 life");

    // P0's second draw is P1's too, and only Abundance is left. P1 turns it down and draws.
    let candidates = replacements_offered_to(&runner, P1);
    assert!(candidates
        .iter()
        .all(|candidate| candidate.source_id == abundance));
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == "Decline")
        .expect("Abundance is optional");
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("P1 turns Abundance down")
            .events,
    );
    assert_eq!(runner.state().players[1].hand.len(), 1, "P1 drew a card");

    // The spell's last instruction, then the state-based action check.
    assert_eq!(runner.state().waiting_for.acting_player(), Some(P0));
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![discard],
            })
            .expect("P0 discards a card")
            .events,
    );
    assert_eq!(runner.state().objects[&discard].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&critique].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(losers(&events), []);
    assert!(!runner.state().players[1].is_eliminated);
    assert_eq!(life(&runner, P1), 5);
}

fn replacements_offered_to(
    runner: &GameRunner,
    chooser: PlayerId,
) -> &[ReplacementCandidateSummary] {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "{chooser:?} must choose a replacement, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, chooser);
    candidates
}
