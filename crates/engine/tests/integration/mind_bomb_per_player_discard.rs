//! Mind Bomb (#9735): "deals damage to each player equal to 3 minus the number of
//! cards they discarded this way" counts each damaged player's own discards
//! (CR 608.2c), not the total across the table.

use engine::game::scenario::GameScenario;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P0: PlayerId = PlayerId(0);

const LIBRARY_OF_LENG: &str = "You have no maximum hand size.\nIf an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.";

const MIND_BOMB: &str = "Each player may discard up to three cards. Mind Bomb deals damage to each player equal to 3 minus the number of cards they discarded this way.";

/// Three players, each holding three cards. `plan[seat]` is `None` to decline
/// the optional discard, or `Some(n)` to accept it and discard `n` cards.
/// Returns each seat's life lost. A seat in `leng` controls Library of Leng and
/// redirects each of its discards to the top of its library.
fn resolve_mind_bomb_with_leng(plan: [Option<usize>; 3], leng: Option<PlayerId>) -> [i32; 3] {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let seats = [P0, PlayerId(1), PlayerId(2)];
    for seat in seats {
        for i in 0..3 {
            scenario.add_card_to_hand(seat, &format!("Hand {} {i}", seat.0));
        }
    }
    if let Some(seat) = leng {
        scenario.add_artifact_from_oracle(seat, "Library of Leng", LIBRARY_OF_LENG);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mind Bomb", false, MIND_BOMB)
        .id();
    let mut runner = scenario.build();
    let life_before = seats.map(|seat| runner.state().players[usize::from(seat.0)].life);
    runner.cast(spell).commit();

    let mut optional_prompts = Vec::new();
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player, .. } => {
                optional_prompts.push(*player);
                GameAction::DecideOptionalEffect {
                    accept: plan[usize::from(player.0)].is_some(),
                }
            }
            WaitingFor::DiscardChoice { player, cards, .. } => GameAction::SelectCards {
                cards: cards
                    .iter()
                    .take(plan[usize::from(player.0)].expect("only accepting seats choose"))
                    .copied()
                    .collect(),
            },
            // Index 0 applies the offered Library of Leng redirect.
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            other => panic!("unexpected prompt {other:?}"),
        };
        println!(
            "DBG wf={:?} act={:?}",
            runner.state().waiting_for.variant_name(),
            action
        );
        runner.act(action).expect("action accepted");
        println!(
            "DBG sets={:?} causes={:?} table={:?}",
            runner.state().tracked_object_sets,
            runner.state().tracked_set_member_causes,
            runner.state().last_effect_counts_by_player
        );
    }

    // Reach guards: the spell resolved, every seat was asked, and each seat
    // discarded exactly what it chose.
    assert!(runner.state().stack.is_empty(), "Mind Bomb must resolve");
    assert_eq!(optional_prompts, seats.to_vec(), "APNAP optional prompts");
    for seat in seats {
        let discarded = runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.zone == Zone::Graveyard && obj.owner == seat && obj.id != spell)
            .count();
        let expected = if leng == Some(seat) {
            0
        } else {
            plan[usize::from(seat.0)].unwrap_or(0)
        };
        assert_eq!(discarded, expected);
        let kept = runner.state().players[usize::from(seat.0)].hand.len();
        assert_eq!(kept, 3 - plan[usize::from(seat.0)].unwrap_or(0));
    }

    let life_after = seats.map(|seat| runner.state().players[usize::from(seat.0)].life);
    std::array::from_fn(|i| life_before[i] - life_after[i])
}

fn resolve_mind_bomb(plan: [Option<usize>; 3]) -> [i32; 3] {
    resolve_mind_bomb_with_leng(plan, None)
}

/// The issue's table: 0 (declined), 1 and 3 discards take 3, 2 and 0 damage.
#[test]
fn mind_bomb_counts_each_players_own_discards() {
    assert_eq!(resolve_mind_bomb([None, Some(1), Some(3)]), [3, 2, 0]);
}

/// A declining seat after accepting seats does not inherit their count, and the
/// first seat's discards survive the later prompts.
#[test]
fn mind_bomb_trailing_decline_takes_full_damage() {
    assert_eq!(resolve_mind_bomb([Some(3), Some(2), None]), [0, 1, 3]);
}

#[test]
fn mind_bomb_declining_between_discarders() {
    assert_eq!(resolve_mind_bomb([Some(1), None, Some(2)]), [2, 3, 1]);
}

/// Accepting and choosing no cards is zero discards.
#[test]
fn mind_bomb_accepting_with_no_cards_takes_full_damage() {
    assert_eq!(resolve_mind_bomb([Some(2), Some(0), Some(0)]), [1, 3, 3]);
}

#[test]
fn mind_bomb_everyone_declines() {
    assert_eq!(resolve_mind_bomb([None, None, None]), [3, 3, 3]);
}

/// CR 701.9a: a discard redirected to the library is still that player's
/// discard, even though the card's characteristics are undefined (CR 701.9c).
#[test]
fn mind_bomb_counts_discards_redirected_to_a_hidden_zone() {
    assert_eq!(
        resolve_mind_bomb_with_leng([None, Some(1), Some(3)], Some(PlayerId(1))),
        [3, 2, 0]
    );
}
