//! Who is asked to pay an "unless" cost.
//!
//! CR 109.5: "you" is the ability's controller, so "unless you pay" asks that
//! player on any player's turn (Flash, Rotting Giant, Faerie Impostor).
//! CR 603.2b + CR 102.1: "at the beginning of each player's upkeep, that player
//! ... unless they ..." asks the player whose upkeep began (Blood Clock, Mogis).
//!
//! Every card comes from the card fixture, so its Oracle text is the printed one:
//! - Flash: "You may put a creature card from your hand onto the battlefield. If
//!   you do, sacrifice it unless you pay its mana cost reduced by {2}."
//! - Mana Leak: "Counter target spell unless its controller pays {3}."
//! - Blood Clock: "At the beginning of each player's upkeep, that player returns
//!   a permanent they control to its owner's hand unless they pay 2 life."
//! - Mogis, God of Slaughter: "At the beginning of each opponent's upkeep, Mogis
//!   deals 2 damage to that player unless they sacrifice a creature of their
//!   choice."
//! - Rotting Giant: "Whenever this creature attacks or blocks, sacrifice it
//!   unless you exile a card from your graveyard."
//! - Faerie Impostor: "When this creature enters, sacrifice it unless you return
//!   another creature you control to its owner's hand."

use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, QuantityExpr};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Exactly Flash's {1}{U}, so every other payment has to come from lands.
fn flash_mana() -> Vec<ManaUnit> {
    [ManaType::Blue, ManaType::Colorless]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect()
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

/// The player and cost of the unless prompt the game is waiting on.
fn unless_prompt(runner: &GameRunner) -> (PlayerId, AbilityCost) {
    match &runner.state().waiting_for {
        WaitingFor::UnlessPayment { player, cost, .. } => (*player, cost.clone()),
        other => panic!("expected an unless payment prompt, got {other:?}"),
    }
}

fn answer_unless(runner: &mut GameRunner, pay: bool) {
    runner
        .act(GameAction::PayUnlessCost { pay })
        .expect("the unless prompt is answered");
}

/// CR 117.3b: nothing is left to resolve and the active player has priority.
fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0's priority, got {:?}",
        runner.state().waiting_for
    );
}

struct FlashGame {
    runner: GameRunner,
    /// The creature card Flash puts onto the battlefield.
    put: ObjectId,
    /// A second creature card in the caster's hand, never chosen.
    decoy: ObjectId,
    /// One untapped basic of each player, able to pay `put`'s reduced cost.
    lands: [ObjectId; 2],
    /// One Grizzly Bears of each player.
    bears: [ObjectId; 2],
}

/// P0's main phase: `caster` casts Flash and puts the card named `put` onto the
/// battlefield. Stops at Flash's unless prompt.
fn flash_put(caster: PlayerId, put: &str, color: ManaColor) -> Option<FlashGame> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lands = [P0, P1].map(|player| scenario.add_basic_land(player, color));
    let bears = [P0, P1]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains", "Plains"]);
    }
    let flash = scenario.add_real_card(caster, "Flash", Zone::Hand, db);
    let put = scenario.add_real_card(caster, put, Zone::Hand, db);
    let decoy = scenario.add_real_card(caster, "Grizzly Bears", Zone::Hand, db);
    scenario.with_mana_pool(caster, flash_mana());

    let mut runner = scenario.build();
    if caster != P0 {
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
    }
    runner.cast(flash).commit();
    runner.advance_until_stack_empty();

    let WaitingFor::OptionalEffectChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "expected Flash's \"you may\", got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, caster);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the caster puts a creature card onto the battlefield");
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the choice of a creature card, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, caster);
    assert!(cards.contains(&put) && cards.contains(&decoy));
    runner
        .act(GameAction::SelectCards { cards: vec![put] })
        .expect("the creature card is chosen");

    Some(FlashGame {
        runner,
        put,
        decoy,
        lands,
        bears,
    })
}

/// Flash with Elvish Visionary ({1}{G}, "When this creature enters, draw a
/// card."), up to the unless prompt, which must ask `caster` for {G}.
fn flash_visionary(caster: PlayerId) -> Option<FlashGame> {
    let game = flash_put(caster, "Elvish Visionary", ManaColor::Green)?;
    // CR 118.7a: only the generic part of {1}{G} is reduced.
    assert_eq!(
        unless_prompt(&game.runner),
        (
            caster,
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 0,
                },
            }
        ),
        "Flash's \"you\" is its controller"
    );
    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    assert_eq!(
        hand_size(&game.runner, caster),
        1,
        "the enters trigger waits until Flash has finished resolving"
    );
    Some(game)
}

fn assert_flash_paid(caster: PlayerId) {
    let Some(mut game) = flash_visionary(caster) else {
        return;
    };
    answer_unless(&mut game.runner, true);
    game.runner.advance_until_stack_empty();

    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    for (player, land) in [P0, P1].into_iter().zip(game.lands) {
        assert_eq!(
            game.runner.state().objects[&land].tapped,
            player == caster,
            "only the caster's Forest pays"
        );
    }
    assert_eq!(zone(&game.runner, game.decoy), Zone::Hand);
    assert_eq!(hand_size(&game.runner, caster), 2, "Visionary drew a card");
    assert_settled(&game.runner);
}

fn assert_flash_declined(caster: PlayerId) {
    let Some(mut game) = flash_visionary(caster) else {
        return;
    };
    answer_unless(&mut game.runner, false);

    // Flash ruling: "If you choose not to pay, the creature is sacrificed
    // immediately. No player will get priority in between".
    assert_eq!(zone(&game.runner, game.put), Zone::Graveyard);
    assert_eq!(hand_size(&game.runner, caster), 1);
    // Flash ruling: "it will trigger enters-the-battlefield abilities even if
    // you choose not to pay."
    game.runner.advance_until_stack_empty();
    assert_eq!(hand_size(&game.runner, caster), 2, "Visionary drew a card");
    assert_eq!(zone(&game.runner, game.decoy), Zone::Hand);
    for land in game.lands {
        assert!(!game.runner.state().objects[&land].tapped);
    }
    assert_settled(&game.runner);
}

#[test]
fn flash_on_the_opponents_turn_asks_its_controller_who_pays() {
    assert_flash_paid(P1);
}

#[test]
fn flash_on_the_opponents_turn_asks_its_controller_who_declines() {
    assert_flash_declined(P1);
}

/// Control: on the caster's own turn the controller is also the active player.
#[test]
fn flash_on_its_controllers_turn_asks_that_player() {
    assert_flash_paid(P0);
    assert_flash_declined(P0);
}

/// Control: "unless its controller pays" asks the targeted spell's controller,
/// here neither Mana Leak's controller nor the active player.
#[test]
fn mana_leak_asks_the_targeted_spells_controller() {
    for pay in [true, false] {
        let Some(db) = shared_card_db() else {
            return;
        };
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let islands = [(); 3].map(|()| scenario.add_basic_land(P1, ManaColor::Blue));
        let flash = scenario.add_real_card(P1, "Flash", Zone::Hand, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
        let leak = scenario.add_real_card(P0, "Mana Leak", Zone::Hand, db);
        for player in [P0, P1] {
            scenario.with_mana_pool(player, flash_mana());
        }
        let mut runner = scenario.build();
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        runner.cast(flash).commit();
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority");
        runner.cast(leak).target_object(flash).commit();
        runner.advance_until_stack_empty();

        assert_eq!(
            unless_prompt(&runner),
            (
                P1,
                AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![],
                        generic: 3,
                    },
                }
            )
        );
        answer_unless(&mut runner, pay);
        if pay {
            assert_eq!(zone(&runner, flash), Zone::Stack);
        } else {
            assert_eq!(zone(&runner, flash), Zone::Graveyard);
        }
        for island in islands {
            assert_eq!(runner.state().objects[&island].tapped, pay);
        }
        runner.advance_until_stack_empty();
        if pay {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: P1, .. }
                ),
                "Flash resolves, got {:?}",
                runner.state().waiting_for
            );
        } else {
            assert_settled(&runner);
        }
    }
}

/// `name` under P1 and one Grizzly Bears for each player, advanced to the unless
/// prompt of its trigger in P0's upkeep. Returns P0's and P1's Bears.
fn opponents_permanent_at_p0s_upkeep(name: &str) -> Option<(GameRunner, ObjectId, [ObjectId; 2])> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let source = scenario.add_real_card(P1, name, Zone::Battlefield, db);
    let bears = [P0, P1]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    runner.advance_until_stack_empty();
    Some((runner, source, bears))
}

/// Each player's upkeep: P0 is asked although P1 controls Blood Clock. P0 has one
/// permanent, so declining leaves no choice of permanent.
#[test]
fn blood_clock_asks_the_player_whose_upkeep_it_is() {
    for pay in [true, false] {
        let Some((mut runner, clock, bears)) = opponents_permanent_at_p0s_upkeep("Blood Clock")
        else {
            return;
        };
        assert_eq!(
            unless_prompt(&runner),
            (
                P0,
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                }
            )
        );
        answer_unless(&mut runner, pay);
        runner.advance_until_stack_empty();

        let (life, bears_zone) = if pay {
            (18, Zone::Battlefield)
        } else {
            (20, Zone::Hand)
        };
        assert_eq!(runner.life(P0), life);
        assert_eq!(zone(&runner, bears[0]), bears_zone);
        assert_eq!(runner.life(P1), 20);
        assert_eq!(zone(&runner, bears[1]), Zone::Battlefield);
        assert_eq!(zone(&runner, clock), Zone::Battlefield);
        assert_settled(&runner);
    }
}

/// Each opponent's upkeep: P0 is asked although P1 controls Mogis, and only P0's
/// creature can be sacrificed.
#[test]
fn mogis_asks_the_opponent_whose_upkeep_it_is() {
    for pay in [true, false] {
        let Some((mut runner, mogis, bears)) =
            opponents_permanent_at_p0s_upkeep("Mogis, God of Slaughter")
        else {
            return;
        };
        let (player, cost) = unless_prompt(&runner);
        assert_eq!(player, P0);
        assert!(matches!(cost, AbilityCost::Sacrifice(_)), "got {cost:?}");
        answer_unless(&mut runner, pay);
        if pay {
            let WaitingFor::WardSacrificeChoice {
                player, permanents, ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected the sacrifice choice, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!((*player, permanents.as_slice()), (P0, &bears[..1]));
            runner
                .act(GameAction::SelectCards {
                    cards: vec![bears[0]],
                })
                .expect("P0 sacrifices its Bears");
        }
        runner.advance_until_stack_empty();

        let (life, bears_zone) = if pay {
            (20, Zone::Graveyard)
        } else {
            (18, Zone::Battlefield)
        };
        assert_eq!(runner.life(P0), life);
        assert_eq!(zone(&runner, bears[0]), bears_zone);
        assert_eq!(runner.life(P1), 20);
        assert_eq!(zone(&runner, bears[1]), Zone::Battlefield);
        assert_eq!(zone(&runner, mogis), Zone::Battlefield);
        assert_settled(&runner);
    }
}

#[test]
fn mogis_has_no_coverage_gaps() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let face = db
        .get_face_by_name("Mogis, God of Slaughter")
        .expect("Mogis is in the card fixture");
    assert_eq!(face.triggers.len(), 1, "the upkeep trigger is parsed");
    let gaps = card_face_gaps(face);
    assert!(gaps.is_empty(), "Mogis has coverage gaps: {gaps:?}");
}

/// A triggered ability on another player's turn: P1's Rotting Giant blocks during
/// P0's combat, and P1 is asked for a card from P1's graveyard.
#[test]
fn rotting_giant_blocking_asks_its_controller_not_the_attacking_player() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P1, "Rotting Giant", Zone::Battlefield, db);
    let graveyard_cards =
        [P0, P1].map(|player| scenario.add_real_card(player, "Mana Leak", Zone::Graveyard, db));
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks P1");
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    runner
        .declare_blockers(&[(giant, attacker)])
        .expect("Rotting Giant blocks");
    runner.advance_until_stack_empty();

    let (player, cost) = unless_prompt(&runner);
    assert_eq!(player, P1, "\"you\" is Rotting Giant's controller");
    assert!(
        matches!(
            cost,
            AbilityCost::Exile {
                zone: Some(Zone::Graveyard),
                ..
            }
        ),
        "got {cost:?}"
    );
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);

    answer_unless(&mut runner, false);
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, giant), Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&giant));
    for card in graveyard_cards {
        assert_eq!(zone(&runner, card), Zone::Graveyard);
    }
    assert!(runner.state().exile.is_empty(), "nothing is exiled");
    assert_settled(&runner);
}

/// The same class, paid: on P0's turn P1's Faerie Impostor enters through Flash,
/// and P1 is asked for another creature P1 controls.
#[test]
fn faerie_impostor_entering_on_the_opponents_turn_asks_its_controller() {
    let Some(mut game) = flash_put(P1, "Faerie Impostor", ManaColor::Blue) else {
        return;
    };
    assert_eq!(unless_prompt(&game.runner).0, P1);
    answer_unless(&mut game.runner, true);
    game.runner.advance_until_stack_empty();

    let (player, cost) = unless_prompt(&game.runner);
    assert_eq!(player, P1, "\"you\" is Faerie Impostor's controller");
    assert!(
        matches!(cost, AbilityCost::ReturnToHand { .. }),
        "got {cost:?}"
    );
    answer_unless(&mut game.runner, true);
    let WaitingFor::UnlessBounceChoice {
        player, permanents, ..
    } = &game.runner.state().waiting_for
    else {
        panic!(
            "expected the creature to return, got {:?}",
            game.runner.state().waiting_for
        );
    };
    let [p0_bears, p1_bears] = game.bears;
    assert_eq!((*player, permanents.as_slice()), (P1, &[p1_bears][..]));
    game.runner
        .act(GameAction::SelectCards {
            cards: vec![p1_bears],
        })
        .expect("P1 returns its Bears");
    game.runner.advance_until_stack_empty();

    assert_eq!(zone(&game.runner, p1_bears), Zone::Hand);
    assert!(game.runner.state().players[1].hand.contains(&p1_bears));
    assert_eq!(zone(&game.runner, game.put), Zone::Battlefield);
    assert_eq!(zone(&game.runner, p0_bears), Zone::Battlefield);
    assert_settled(&game.runner);
}
