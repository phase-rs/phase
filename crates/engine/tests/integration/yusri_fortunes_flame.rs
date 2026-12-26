//! Yusri, Fortune's Flame, and the printed cards that share its two clauses.
//!
//! Oracle text (verbatim): "Flying\nWhenever Yusri attacks, choose a number between 1
//! and 5. Flip that many coins. For each flip you win, draw a card. For each flip you
//! lose, Yusri deals 2 damage to you. If you won five flips this way, you may cast
//! spells from your hand this turn without paying their mana costs."
//!
//!   - CR 608.2c: the coins, the draws, the damage and the permission are separate
//!     instructions, followed in that order.
//!   - CR 608.2d + CR 608.2h: "that many" is the number the controller just chose.
//!   - CR 705.2 + CR 614.6: "for each flip" counts the kept coin of each flip.
//!   - CR 120.4b + CR 121.2a: the damage is one event and the draw one instruction, so
//!     replacement and prevention effects see all of it.
//!   - CR 611.2a + CR 118.9 + CR 117.1a: the permission lasts the turn. Each spell is
//!     cast later, at its normal timing, and with X = 0 (ruling, 2021-06-18).
//!
//! The coins are pinned through the game's RNG; every other step is a public action, except
//! in the save test, which writes the tally.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::ResolutionStateWire;
use engine::types::zones::Zone;
use rand::Rng;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const YUSRI: &str = "Yusri, Fortune's Flame";

const W: bool = true;
const L: bool = false;

/// Pin the next coins to `coins`.
fn pin(runner: &mut GameRunner, coins: &[bool]) {
    let seed = (0..200_000)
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

/// Save the game through the resolution wire and load it again.
fn reload(runner: &mut GameRunner) {
    runner.state_mut().capture_rng_word_pos();
    let wire = serde_json::to_value(ResolutionStateWire::from_game_state(runner.state().clone()))
        .expect("the paused game serializes");
    let restored: ResolutionStateWire =
        serde_json::from_value(wire).expect("the paused game restores");
    *runner.state_mut() = restored.into_game_state();
    runner.state_mut().rehydrate_rng();
}

/// P0's turn, before combat. Both libraries hold `library` cards named `card`.
fn table(card: &str, library: usize) -> GameScenario {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..library {
            scenario.add_real_card(player, card, Zone::Library, db);
        }
    }
    scenario
}

fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&attacker| (attacker, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("the attack is legal");
}

/// What happened while the stack resolved.
#[derive(Default)]
struct Outcome {
    /// Won flips are `true`, in flip order.
    flips: Vec<bool>,
    /// The amount of each damage event dealt to P0.
    damage: Vec<u32>,
    /// Cards P0 drew.
    draws: usize,
    /// The number of sets at each keep prompt.
    keeps: Vec<usize>,
    /// Answered replacement prompts.
    replacements: usize,
    /// Permanents sacrificed by any player.
    sacrificed: usize,
}

/// Answers for the prompts of [`resolve`].
#[derive(Default)]
struct Answers<'a> {
    /// The number chosen.
    number: u8,
    /// The coin kept from each set.
    keep: &'a [usize],
    /// How many replacement prompts are accepted; the rest are declined.
    accept_replacements: usize,
}

/// Resolve the stack from P0's attack trigger or spell, saving and reloading the game at
/// every prompt. Panics on a prompt the printed text does not ask for, so an "are you
/// sure" prompt for the free-cast permission fails here.
fn resolve(runner: &mut GameRunner, answers: &Answers) -> Outcome {
    let mut outcome = Outcome::default();
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert!(runner.state().resolution_stack.is_empty());
                assert!(
                    runner.state().coin_flips_this_resolution.is_empty(),
                    "the results end with the resolution that flipped them"
                );
                return outcome;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::NumberRange { .. },
                options,
                ..
            } => {
                assert_eq!(player, P0);
                let choice = answers.number.to_string();
                assert!(options.contains(&choice), "{options:?}");
                GameAction::ChooseOption { choice }
            }
            WaitingFor::CoinFlipKeepChoice { player, sets, .. } => {
                assert_eq!(player, P0);
                outcome.keeps.push(sets.len());
                GameAction::SelectCoinFlips {
                    keep_indices: answers.keep.to_vec(),
                }
            }
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                assert_eq!(player, P0);
                let decline = outcome.replacements >= answers.accept_replacements;
                outcome.replacements += 1;
                let index = candidates
                    .iter()
                    .position(|candidate| (candidate.description == "Decline") == decline)
                    .expect("the prompt offers both answers");
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                ..
            } => {
                let chosen: Vec<_> = cards.iter().copied().take(count).collect();
                assert!(
                    chosen
                        .iter()
                        .all(|id| runner.state().objects[id].controller == player),
                    "each player sacrifices their own creatures"
                );
                assert_eq!(
                    outcome.sacrificed, 0,
                    "no sacrifice before every choice is made"
                );
                GameAction::SelectCards { cards: chosen }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        if !matches!(action, GameAction::PassPriority) {
            reload(runner);
        }
        let result = runner.act(action).expect("the action is legal");
        for event in &result.events {
            match event {
                GameEvent::CoinFlipped { player_id, won, .. } => {
                    assert_eq!(*player_id, P0);
                    outcome.flips.push(*won);
                }
                GameEvent::DamageDealt {
                    target: TargetRef::Player(P0),
                    amount,
                    ..
                } => outcome.damage.push(*amount),
                GameEvent::CardDrawn { player_id: P0, .. } => outcome.draws += 1,
                GameEvent::PermanentSacrificed { .. } => outcome.sacrificed += 1,
                _ => {}
            }
        }
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

fn can_cast(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

/// A copy of `name` in P0's hand other than `not`.
fn another_in_hand(runner: &GameRunner, name: &str, not: ObjectId) -> ObjectId {
    let state = runner.state();
    *state.players[0]
        .hand
        .iter()
        .find(|id| **id != not && state.objects[id].name == name)
        .expect("a drawn copy is in hand")
}

fn creatures(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[id];
            object.controller == player
                && object.card_types.core_types.contains(&CoreType::Creature)
        })
        .count()
}

/// Zero to four wins: one card per won flip, 2 damage per lost flip as one
/// event, and no free casting. Opportunity ({4}{U}{U}, instant) could be cast at this
/// priority if the permission existed; P0 has no mana.
#[test]
fn wins_draw_losses_burn_and_fewer_than_five_wins_grant_nothing() {
    let db = shared_card_db().expect("printed integration card database");
    let cases: [(u8, &[bool]); 7] = [
        (5, &[L, L, L, L, L]),
        (3, &[L, W, L]),
        (5, &[L, W, L, W, L]),
        (5, &[W, W, L, L, W]),
        (5, &[W, W, L, W, W]),
        (4, &[W, W, W, W]),
        (1, &[L]),
    ];
    for (number, coins) in cases {
        let mut scenario = table("Grizzly Bears", 10);
        let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
        let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, db);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        attack(&mut runner, &[yusri]);
        pin(&mut runner, coins);

        let outcome = resolve(
            &mut runner,
            &Answers {
                number,
                ..Default::default()
            },
        );

        let wins = coins.iter().filter(|&&won| won).count();
        let losses = (coins.len() - wins) as u32;
        assert_eq!(outcome.flips, coins, "{number} chosen");
        assert_eq!(outcome.draws, wins, "{coins:?}");
        let damage: &[u32] = if losses == 0 { &[] } else { &[2 * losses] };
        assert_eq!(outcome.damage, damage, "{coins:?}: one event");
        assert_eq!(runner.life(P0), life - 2 * losses as i32, "{coins:?}");
        assert!(!can_cast(&runner, opportunity), "{coins:?}");
    }
}

/// Five wins: five cards, no damage, no question about the permission. Without mana,
/// instants are castable in combat, the drawn ones too; Mindculling ({5}{U}, sorcery)
/// waits for the main phase; Mind Spring ({X}{U}{U}) is cast with X = 0. The permission
/// ends with the turn and never helps the opponent.
#[test]
fn five_wins_let_the_controller_cast_their_hand_for_free_this_turn() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = table("Opportunity", 40);
    let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
    let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, db);
    let mindculling = scenario.add_real_card(P0, "Mindculling", Zone::Hand, db);
    let mind_spring = scenario.add_real_card(P0, "Mind Spring", Zone::Hand, db);
    let theirs = scenario.add_real_card(P1, "Opportunity", Zone::Hand, db);
    let mut runner = scenario.build();
    attack(&mut runner, &[yusri]);
    assert!(!can_cast(&runner, opportunity), "control: no mana");
    pin(&mut runner, &[W; 5]);

    let outcome = resolve(
        &mut runner,
        &Answers {
            number: 5,
            ..Default::default()
        },
    );

    assert_eq!(outcome.flips, [W; 5]);
    assert_eq!((outcome.draws, outcome.damage.len()), (5, 0));
    let drawn = another_in_hand(&runner, "Opportunity", opportunity);
    assert!(can_cast(&runner, opportunity));
    assert!(can_cast(&runner, drawn));
    assert!(!can_cast(&runner, mindculling), "a sorcery, in combat");
    let hand = runner.state().players[0].hand.len();
    runner.cast(opportunity).target_player(P0).resolve();
    assert_eq!(runner.state().players[0].hand.len(), hand - 1 + 4);
    let drawn_later = *runner.state().players[0].hand.last().expect("a card");
    assert!(can_cast(&runner, drawn_later), "drawn after the grant");
    runner.act(GameAction::PassPriority).expect("pass");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    assert!(!can_cast(&runner, theirs), "\"you\" is Yusri's controller");
    while runner.state().phase != Phase::PostCombatMain {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(can_cast(&runner, mindculling));
    assert!(can_cast(&runner, mind_spring));
    let hand = runner.state().players[0].hand.len();
    runner.cast(mind_spring).resolve();
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand - 1,
        "X is 0, so it draws nothing"
    );

    // The next own main phase: the permission ended at cleanup (CR 514.2).
    for turn_player in [P1, P0] {
        runner.advance_to_end_step();
        for _ in 0..40 {
            if runner.state().active_player == turn_player
                && runner.state().phase == Phase::PreCombatMain
            {
                break;
            }
            let action = match runner.state().waiting_for.clone() {
                WaitingFor::DiscardToHandSize { cards, count, .. } => GameAction::SelectCards {
                    // Keep the watched card.
                    cards: cards
                        .iter()
                        .copied()
                        .filter(|id| *id != mindculling && *id != drawn)
                        .take(count)
                        .collect(),
                },
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: Vec::new(),
                    bands: Vec::new(),
                },
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => panic!("unexpected prompt: {other:?}"),
            };
            runner.act(action).expect("the action is legal");
        }
        assert_eq!(runner.state().active_player, turn_player);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
    }
    assert_eq!(runner.state().objects[&mindculling].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert!(!can_cast(&runner, mindculling));
    assert!(!can_cast(&runner, drawn));
}

/// Krark's Thumb: "If you would flip a coin, instead flip two coins and ignore one." All
/// five pairs are offered at one prompt, and only the kept coins count.
#[test]
fn under_krarks_thumb_only_the_kept_flips_count() {
    let db = shared_card_db().expect("printed integration card database");
    let pairs = [W, L, L, W, W, L, W, L, L, W];
    let all_wins = [0, 1, 0, 0, 1];
    let one_loss = [0, 1, 1, 0, 1];
    for (keep, kept, damage, free) in [
        (all_wins, [W, W, W, W, W], vec![], true),
        (one_loss, [W, W, L, W, W], vec![2], false),
    ] {
        let mut scenario = table("Grizzly Bears", 10);
        scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
        let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
        let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, db);
        let mut runner = scenario.build();
        attack(&mut runner, &[yusri]);
        pin(&mut runner, &pairs);

        let outcome = resolve(
            &mut runner,
            &Answers {
                number: 5,
                keep: &keep,
                ..Default::default()
            },
        );

        assert_eq!(outcome.keeps, [5], "one prompt with five sets");
        assert_eq!(outcome.flips, kept);
        assert_eq!(outcome.draws, kept.iter().filter(|&&won| won).count());
        assert_eq!(outcome.damage, damage);
        assert_eq!(can_cast(&runner, opportunity), free);
    }
}

/// "That many" is the chosen number, not the number of attackers.
#[test]
fn a_second_attacker_does_not_change_the_number_of_flips() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = table("Grizzly Bears", 10);
    let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    attack(&mut runner, &[yusri, bears]);
    pin(&mut runner, &[W, L, L, W, L]);

    let outcome = resolve(
        &mut runner,
        &Answers {
            number: 5,
            ..Default::default()
        },
    );

    assert_eq!(outcome.flips, [W, L, L, W, L]);
    assert_eq!((outcome.draws, outcome.damage), (2, vec![6]));
}

/// #10162: Stinkweed Imp in the graveyard ("Dredge 5") offers to replace a draw. The
/// draw pauses after every coin was flipped; the other draws, the damage and the
/// free-cast permission still follow, and still know the results.
#[test]
fn a_replaced_draw_keeps_the_other_draws_the_damage_and_the_permission() {
    let db = shared_card_db().expect("printed integration card database");
    let cases: [(&[bool], usize, &[u32], bool); 2] =
        [(&[W; 5], 4, &[], true), (&[W, L, W], 1, &[2], false)];
    for (coins, drawn, damage, free) in cases {
        let mut scenario = table("Grizzly Bears", 20);
        let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
        let imp = scenario.add_real_card(P0, "Stinkweed Imp", Zone::Graveyard, db);
        let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, db);
        let mut runner = scenario.build();
        attack(&mut runner, &[yusri]);
        pin(&mut runner, coins);

        let outcome = resolve(
            &mut runner,
            &Answers {
                number: coins.len() as u8,
                accept_replacements: 1,
                ..Default::default()
            },
        );

        assert_eq!(outcome.replacements, 1, "{coins:?}: dredged once");
        assert_eq!(runner.state().objects[&imp].zone, Zone::Hand);
        assert_eq!(outcome.flips, coins);
        assert_eq!(outcome.draws, drawn, "{coins:?}");
        assert_eq!(outcome.damage, damage, "{coins:?}");
        assert_eq!(can_cast(&runner, opportunity), free, "{coins:?}");
    }
}

/// "For each flip you lose, Yusri deals 2 damage to you" is one damage event (Culmination of
/// Studies ruling, 2021-04-16, on the same wording: "all of the damage is dealt as a single
/// event"). Urza's Armor ("If a source would deal damage to you, prevent 1 of that damage.")
/// prevents 1 of each event (CR 615.10): 3 lost flips deal 5, not 3.
#[test]
fn a_prevention_effect_applies_once_to_the_damage_of_all_lost_flips() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = table("Grizzly Bears", 10);
    let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
    scenario.add_real_card(P0, "Urza's Armor", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let life = runner.life(P0);
    attack(&mut runner, &[yusri]);
    pin(&mut runner, &[L, W, L, L]);

    let outcome = resolve(
        &mut runner,
        &Answers {
            number: 4,
            ..Default::default()
        },
    );

    assert_eq!(outcome.flips, [L, W, L, L]);
    assert_eq!(outcome.damage, [5]);
    assert_eq!(runner.life(P0), life - 5);
}

/// "For each flip you win, draw a card" is one instruction to draw that many cards, which an
/// effect that refers to the number of cards can replace (CR 121.2a). Alms Collector ("If an
/// opponent would draw two or more cards, instead you and that player each draw a card.")
/// replaces three draws once, and does nothing to a single one.
#[test]
fn a_replacement_of_several_draws_sees_every_won_flip() {
    let db = shared_card_db().expect("printed integration card database");
    for (coins, theirs) in [([W, W, W], 1), ([L, W, L], 0)] {
        let mut scenario = table("Grizzly Bears", 10);
        let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
        scenario.add_real_card(P1, "Alms Collector", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let hand = runner.state().players[1].hand.len();
        attack(&mut runner, &[yusri]);
        pin(&mut runner, &coins);

        let outcome = resolve(
            &mut runner,
            &Answers {
                number: 3,
                ..Default::default()
            },
        );

        assert_eq!(outcome.flips, coins);
        assert_eq!(outcome.draws, 1, "{coins:?}");
        assert_eq!(
            runner.state().players[1].hand.len(),
            hand + theirs,
            "{coins:?}"
        );
    }
}

/// CR 800.4a + CR 608.2c: P1's Notion Thief ("If an opponent would draw a card except the
/// first one they draw in each of their draw steps, instead that player skips that draw and
/// you draw a card.") takes P0's first draw, and P1 leaves while their Abundance asks about
/// it. The rest of Yusri's ability belongs to P0: the second draw, now P0's, and the damage.
#[test]
fn the_ability_goes_on_when_another_player_leaves_inside_its_draw() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new_n_player(3, 1);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for _ in 0..5 {
            scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
        }
    }
    let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
    scenario.add_real_card(P1, "Notion Thief", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Abundance", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(yusri, AttackTarget::Player(P2))])
        .expect("the attack is legal");
    pin(&mut runner, &[W, L, W]);
    let life = runner.life(P0);
    for _ in 0..3 {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    reload(&mut runner);
    runner
        .act(GameAction::ChooseOption {
            choice: "3".to_string(),
        })
        .expect("P0 chooses 3");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "Abundance asks P1: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.life(P0), life, "the damage is owed");
    reload(&mut runner);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 may concede");

    let outcome = resolve(&mut runner, &Answers::default());
    assert!(outcome.flips.is_empty(), "every coin was flipped before");
    assert_eq!(runner.state().players[0].hand.len(), 1, "the second draw");
    assert_eq!(runner.life(P0), life - 2);
}

/// Yusri leaves with the trigger on the stack (Lightning Bolt): the number is still
/// chosen and every instruction is still followed (CR 608.2h), the permission included.
#[test]
fn the_trigger_resolves_fully_after_yusri_died() {
    let db = shared_card_db().expect("printed integration card database");
    let cases: [(&[bool], &[u32], bool); 2] = [(&[W, L, W], &[2], false), (&[W; 5], &[], true)];
    for (coins, damage, free) in cases {
        let mut scenario = table("Grizzly Bears", 10);
        let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, db);
        let mut runner = scenario.build();
        attack(&mut runner, &[yusri]);
        assert_eq!(runner.state().stack.len(), 1, "the attack trigger");
        drop(runner.cast(bolt).target_object(yusri).commit());
        for _ in 0..2 {
            runner.act(GameAction::PassPriority).expect("pass");
        }
        assert_eq!(runner.state().objects[&yusri].zone, Zone::Graveyard);
        assert_eq!(runner.state().stack.len(), 1, "the trigger is still there");
        pin(&mut runner, coins);

        let outcome = resolve(
            &mut runner,
            &Answers {
                number: coins.len() as u8,
                ..Default::default()
            },
        );

        assert_eq!(outcome.flips, coins);
        assert_eq!(outcome.draws, coins.iter().filter(|&&won| won).count());
        assert_eq!(outcome.damage, damage);
        assert_eq!(can_cast(&runner, opportunity), free, "{coins:?}");
    }
}

/// By Invitation Only: "Choose a number between 0 and 13. Each player sacrifices that
/// many creatures of their choice." 0 is a legal choice, a player with fewer creatures
/// sacrifices all of them, and all are sacrificed at the same time, after every choice
/// (rulings, 2021-11-19).
#[test]
fn by_invitation_only_makes_each_player_sacrifice_the_chosen_number() {
    let db = shared_card_db().expect("printed integration card database");
    for (number, left) in [(2, [1, 0, 1]), (0, [3, 1, 3])] {
        let mut scenario = GameScenario::new_n_player(3, 1);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..5 {
            scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        for (player, count) in [(P0, 3), (P1, 1), (P2, 3)] {
            for _ in 0..count {
                scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db);
            }
        }
        let spell = scenario.add_real_card(P0, "By Invitation Only", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).commit());

        resolve(
            &mut runner,
            &Answers {
                number,
                ..Default::default()
            },
        );

        assert_eq!(
            [
                creatures(&runner, P0),
                creatures(&runner, P1),
                creatures(&runner, P2)
            ],
            left,
            "{number} chosen"
        );
    }
}

/// My Deck is About a Seven: "Choose a number between 6 and 8. My Deck is About a Seven
/// deals that much damage to target creature."
#[test]
fn my_deck_is_about_a_seven_deals_the_chosen_damage() {
    let db = shared_card_db().expect("printed integration card database");
    for number in [6, 8] {
        let mut scenario = table("Grizzly Bears", 1);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        let target = scenario.add_real_card(P1, "Darksteel Colossus", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, "My Deck is About a Seven", Zone::Hand, db);
        let mut runner = scenario.build();
        drop(runner.cast(spell).target_object(target).commit());

        resolve(
            &mut runner,
            &Answers {
                number,
                ..Default::default()
            },
        );

        assert_eq!(
            runner.state().objects[&target].damage_marked(Reader::Outside),
            u32::from(number)
        );
    }
}

/// Choice of Damnations: "Target opponent chooses a number. You may have that player lose
/// that much life." The opponent's number belongs to that spell: Yusri attacks afterwards,
/// its controller chooses 1, and one coin is flipped.
#[test]
fn a_number_an_opponent_chose_earlier_does_not_count_for_yusri() {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = table("Grizzly Bears", 10);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    let yusri = scenario.add_real_card(P0, YUSRI, Zone::Battlefield, db);
    let damnations = scenario.add_real_card(P0, "Choice of Damnations", Zone::Hand, db);
    let mut runner = scenario.build();
    let life = runner.life(P1);
    drop(runner.cast(damnations).target_player(P1).commit());
    loop {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::NamedChoice { player, .. } => {
                assert_eq!(player, P1);
                GameAction::ChooseOption {
                    choice: "4".to_string(),
                }
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is legal");
    }
    assert_eq!(runner.life(P1), life - 4);

    attack(&mut runner, &[yusri]);
    pin(&mut runner, &[W]);
    let outcome = resolve(
        &mut runner,
        &Answers {
            number: 1,
            ..Default::default()
        },
    );

    assert_eq!(outcome.flips, [W]);
    assert_eq!((outcome.draws, outcome.damage.len()), (1, 0));
}

/// The coin tally is left out of a save while it is empty, and restored when it is not. A
/// save of an older release loads in `coin_flip_released_writer.rs`.
#[test]
fn the_coin_tally_survives_a_save() {
    let runner = table("Grizzly Bears", 1).build();
    let mut state = runner.state().clone();
    let empty = serde_json::to_value(&state).expect("serializes");
    assert!(empty.get("coin_flips_this_resolution").is_none());
    let loaded: engine::types::game_state::GameState =
        serde_json::from_value(empty).expect("a save without the field loads");
    assert!(loaded.coin_flips_this_resolution.is_empty());

    state.coin_flips_this_resolution = vec![engine::types::events::CoinFlipReading::Called {
        result: engine::types::ability::CoinFlipResult::Lost,
    }];
    let new = serde_json::to_value(&state).expect("serializes");
    let loaded: engine::types::game_state::GameState =
        serde_json::from_value(new).expect("a new save loads");
    assert_eq!(
        loaded.coin_flips_this_resolution,
        state.coin_flips_this_resolution
    );
}
