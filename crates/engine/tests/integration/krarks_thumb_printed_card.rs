//! Krark's Thumb, loaded as the printed card.
//!
//! Oracle text (verbatim): "If you would flip a coin, instead flip two coins
//! and ignore one."
//!
//! `krark_thumb_coin_flip.rs`, `krark_thumb_multiple_coin_flip_replacements.rs`
//! and `coin_flip_until_loss_loop.rs` cover the replacement with the Thumb
//! parsed from its text: single flips, N flips, flip-until-lose runs, several
//! Thumbs, and an opponent's Thumb. These tests run the same replacement on the
//! printed records of the Thumb and of the cards that flip:
//!   - CR 705.2: a "whenever you lose a coin flip" ability sees only the kept
//!     coin, just like a "whenever you win" one.
//!   - 2019-01-25 ruling: "this replaces each individual coin flip". Three
//!     printed flips are three pairs, and one coin of each pair is ignored.
//!   - The same ruling: "You will know the results of all simultaneous flips
//!     before choosing which to ignore." The three pairs are on the table at one
//!     prompt.
//!   - CR 608.2c + CR 707.2: Mirror March's "that creature" is still the
//!     entering creature after the keep choices.
//!
//! The coins are pinned through the game's RNG; every other step is a public
//! action.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use rand::Rng;

use crate::support::{coin_sets, shared_card_db};

const KRARKS_THUMB: &str = "Krark's Thumb";

const W: bool = true;
const L: bool = false;

/// Pin the next coins to `coins`. Call after the spell is cast and before the
/// first flip.
fn pin(runner: &mut GameRunner, coins: &[bool]) {
    let seed = (0..100_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            coins
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("a seed produces the pinned coins");
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng = GameRng::seed_from_u64(seed);
}

/// What happened while the stack resolved.
#[derive(Default)]
struct Outcome {
    /// The coins offered at each keep prompt, one row per flip.
    offered: Vec<Vec<Vec<bool>>>,
    /// Every coin flip that happened (CR 614.1a: "ignore one" leaves one per
    /// pair).
    flips: Vec<(PlayerId, bool)>,
    /// The text of each trigger that asked for a target.
    triggers: Vec<String>,
}

/// Resolve the stack. The `n`th keep prompt keeps the coin at `keep[n][i]` of its
/// `i`th flip; a trigger's target is P1. Panics on any other prompt.
fn resolve_stack(runner: &mut GameRunner, keep: &[&[usize]]) -> Outcome {
    let mut outcome = Outcome::default();
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return outcome,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::CoinFlipKeepChoice { player, sets, .. } => {
                assert_eq!(player, P0, "the flipper ignores the other coin");
                let keep_indices = keep[outcome.offered.len()].to_vec();
                outcome.offered.push(coin_sets(&sets));
                GameAction::SelectCoinFlips { keep_indices }
            }
            WaitingFor::TriggerTargetSelection { description, .. } => {
                outcome
                    .triggers
                    .push(description.expect("the trigger shows its text"));
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Player(P1)],
                }
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        };
        let result = runner.act(action).expect("the action is legal");
        outcome
            .flips
            .extend(result.events.iter().filter_map(|event| match event {
                GameEvent::CoinFlipped { player_id, won, .. } => Some((*player_id, *won)),
                _ => None,
            }));
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// The number of tokens named `name` on the battlefield under P0's control, and
/// the number of all P0's tokens.
fn tokens(runner: &GameRunner, name: &str) -> (usize, usize) {
    let state = runner.state();
    let all: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token && object.controller == P0)
        .collect();
    let named = all.iter().filter(|object| object.name == name).count();
    (named, all.len())
}

/// P0 is in their precombat main phase with `lands` untapped.
fn table(lands: &[&str]) -> GameScenario {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for land in lands {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    scenario
}

/// Karplusan Minotaur: "Whenever you win a coin flip, this creature deals 1
/// damage to any target. Whenever you lose a coin flip, this creature deals 1
/// damage to any target of an opponent's choice." Stitch in Time: "Flip a coin.
/// If you win the flip, take an extra turn after this one." The pair holds a
/// win and a loss; only the kept one counts. (The lose trigger's "of an
/// opponent's choice" is not modelled and not checked here.)
#[test]
fn win_and_lose_triggers_see_only_the_kept_coin() {
    let db = shared_card_db().expect("printed integration card database");
    for (index, kept) in [(0, W), (1, L)] {
        let mut scenario = table(&["Island", "Mountain", "Island"]);
        scenario.add_real_card(P0, KRARKS_THUMB, Zone::Battlefield, db);
        scenario.add_real_card(P0, "Karplusan Minotaur", Zone::Battlefield, db);
        let stitch = scenario.add_real_card(P0, "Stitch in Time", Zone::Hand, db);
        let mut runner = scenario.build();
        let life = runner.life(P1);
        drop(runner.cast(stitch).commit());
        pin(&mut runner, &[W, L]);

        let outcome = resolve_stack(&mut runner, &[&[index]]);

        assert_eq!(outcome.offered, [[[W, L]]], "one flip is one pair");
        assert_eq!(outcome.flips, [(P0, kept)], "only the kept coin counts");
        let [trigger] = outcome.triggers.as_slice() else {
            panic!("exactly one trigger: {:?}", outcome.triggers);
        };
        let expected = if kept {
            "Whenever you win a coin flip"
        } else {
            "Whenever you lose a coin flip"
        };
        assert!(trigger.starts_with(expected), "kept {kept}: {trigger}");
        assert_eq!(runner.life(P1), life - 1, "that one trigger resolved");
        assert_eq!(
            runner.state().extra_turns.len(),
            usize::from(kept),
            "Stitch in Time reads the kept coin"
        );
    }
}

/// Flock of Rabid Sheep: "Flip X coins. For each flip you win, create a 2/2
/// green Sheep creature token named Rabid Sheep." With X = 3 there are three
/// separate pairs, all shown at one prompt before any coin is kept, and only kept
/// wins make a Sheep. Each pair here holds a win, at a different place, so keeping
/// it wins all three flips; the unreplaced coins would win only one. Under an
/// opponent's Thumb the same three flips are not replaced ("If *you* would flip a
/// coin").
#[test]
fn three_flips_offer_all_three_pairs_at_once_to_the_thumbs_controller_only() {
    let db = shared_card_db().expect("printed integration card database");
    let coins = [W, L, L, W, W, L];
    let pairs = vec![vec![W, L], vec![L, W], vec![W, L]];
    for (thumb_controller, offered, flips) in
        [(P0, vec![pairs], [W, W, W]), (P1, vec![], [W, L, L])]
    {
        let mut scenario = table(&["Forest"; 5]);
        scenario.add_real_card(thumb_controller, KRARKS_THUMB, Zone::Battlefield, db);
        let flock = scenario.add_real_card(P0, "Flock of Rabid Sheep", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(flock).x(3).commit());
        pin(&mut runner, &coins);

        let outcome = resolve_stack(&mut runner, &[&[0, 1, 0]]);

        assert_eq!(outcome.offered, offered);
        assert_eq!(outcome.flips, flips.map(|won| (P0, won)));
        let wins = flips.iter().filter(|&&won| won).count();
        assert_eq!(tokens(&runner, "Rabid Sheep"), (wins, wins));
    }
}

/// Mirror March: "Whenever a nontoken creature you control enters, flip a coin
/// until you lose a flip. For each flip you won, create a token that's a copy
/// of that creature." The run stops at the first kept loss, and each kept win
/// copies Grizzly Bears, the creature that entered.
#[test]
fn mirror_march_copies_the_entering_creature_after_the_keep_choices() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = table(&["Forest", "Forest"]);
    scenario.add_real_card(P0, KRARKS_THUMB, Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mirror March", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    drop(runner.cast(bears).commit());
    pin(&mut runner, &[W, L, L, W, W, L]);

    let outcome = resolve_stack(&mut runner, &[&[0], &[1], &[1]]);

    assert_eq!(
        outcome.offered,
        [[[W, L]], [[L, W]], [[W, L]]],
        "whether there is a next flip depends on the kept coin"
    );
    assert_eq!(outcome.flips, [(P0, W), (P0, W), (P0, L)]);
    assert_eq!(tokens(&runner, "Grizzly Bears"), (2, 2));
}
