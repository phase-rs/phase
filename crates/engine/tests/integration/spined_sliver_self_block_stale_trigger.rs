//! Spined Sliver: "Whenever a Sliver becomes blocked, that Sliver gets +1/+1
//! until end of turn for each creature blocking it."
//!
//! CR 400.7: when the blocked attacker is also the trigger's source, the
//! firing pin seeded at stack placement must survive resolution — the
//! narrowed declaration event carries IDs only, so re-seeding at resolution
//! would read the returned object's live incarnation and let the stale
//! trigger pump a different game object reusing the storage id. Both the
//! recipient and the count validate the preserved pin, so the stale trigger
//! pumps nothing.
//!
//! Revert guard: without pin preservation, the original trigger re-pins the
//! returned Sliver and counts its Saproling blocker, pumping a second +1/+1
//! (4/4 instead of the legal 3/3).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const SPINED_ORACLE: &str = "Whenever a Sliver becomes blocked, that Sliver gets +1/+1 until end of turn for each creature blocking it.";
const ADEPT_ORACLE: &str = "{U}{U}{U}, {T}: Return target permanent to its owner's hand.";
const FLASH_FOLIAGE_ORACLE: &str = "Cast this spell only during combat after blockers are declared.\nCreate a 1/1 green Saproling creature token that's blocking target creature attacking you.\nDraw a card.";

fn power(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .power(Reader::Outside)
        .expect("a creature has power")
}

fn toughness(runner: &GameRunner, id: ObjectId) -> i32 {
    runner.state().objects[&id]
        .toughness(Reader::Outside)
        .expect("a creature has toughness")
}

fn fund(
    runner: &mut GameRunner,
    player: PlayerId,
    blue: usize,
    black: usize,
    green: usize,
    colorless: usize,
) {
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    for _ in 0..blue {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Blue));
    }
    for _ in 0..black {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Black));
    }
    for _ in 0..green {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Green));
    }
    for _ in 0..colorless {
        runner
            .state_mut()
            .add_mana_to_pool(player, unit(ManaType::Colorless));
    }
}

/// Pass priority until `done` holds. Lets each rehearsal spell resolve while
/// the Sliver's original trigger stays pending beneath it.
fn drain_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool, what: &str) {
    for _ in 0..24 {
        if done(runner) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while waiting for {what}: {other:?}"),
        }
    }
    panic!("{what} never happened");
}

fn sliver_trigger_count(runner: &GameRunner, sliver: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == sliver
            )
        })
        .count()
}

/// Pass priority until the stack is empty (steps do not advance here).
fn drain_stack(runner: &mut GameRunner) {
    drain_until(runner, |r| r.state().stack.is_empty(), "an empty stack");
}

#[test]
fn self_block_stale_trigger_pumps_nothing_after_bounce_and_reblock() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The Sliver is both source and blocked attacker. Satoru (real fixture
    // card) grants the hand ninjutsu that brings it back attacking.
    let sliver = scenario
        .add_creature_from_oracle(P0, "Spined Sliver", 2, 2, SPINED_ORACLE)
        .with_subtypes(vec!["Sliver"])
        .id();
    let satoru = scenario.add_real_card(P0, "Satoru Umezawa", Zone::Battlefield, db);
    let adept = scenario.add_creature_from_oracle(P1, "Temporal Adept", 1, 1, ADEPT_ORACLE);
    let adept = adept.id();
    let foliage = scenario
        .add_spell_to_hand_from_oracle(P1, "Flash Foliage", true, FLASH_FOLIAGE_ORACLE)
        .id();
    scenario.add_card_to_library_top(P1, "P1 Filler");
    for i in 1..=4 {
        scenario.add_card_to_library_top(P0, &format!("P0 Filler {i}"));
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Declare attackers, block only the Sliver: its trigger fires with the
    // Sliver as both source and blocked attacker.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (sliver, AttackTarget::Player(P1)),
            (satoru, AttackTarget::Player(P1)),
        ])
        .expect("declare Sliver and Satoru attacking");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before blockers: {other:?}"),
        }
    }
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(adept, sliver)],
        })
        .expect("the Adept blocks only the Sliver");
    // Fund inside combat (pools empty across phases). P0: granted ninjutsu
    // {2}{U}{B}. P1: Adept {U}{U}{U} + Flash Foliage {2}{G}.
    fund(&mut runner, P0, 1, 1, 0, 2);
    fund(&mut runner, P1, 3, 0, 1, 2);
    assert!(
        !runner.state().stack.is_empty(),
        "reach: the Sliver trigger is pending"
    );

    // P1 taps the Adept to bounce the Sliver with the trigger pending.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    // Commit semantics (not builder resolve, which would drain the pending
    // trigger beneath): activate, answer the target prompt, then let only
    // the activation resolve.
    runner
        .act(GameAction::ActivateAbility {
            source_id: adept,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the Adept");
    for _ in 0..4 {
        let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
            break;
        };
        assert!(
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(sliver)),
            "the Sliver is a legal bounce target"
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(sliver)),
            })
            .expect("target the Sliver");
    }
    drain_until(
        &mut runner,
        |r| r.state().objects[&sliver].zone == Zone::Hand,
        "the Adept bounce resolving",
    );
    assert_eq!(
        sliver_trigger_count(&runner, sliver),
        1,
        "reach: the original trigger is still pending"
    );

    // P0 ninjutsus the Sliver back attacking, returning unblocked Satoru.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P0");
    }
    runner
        .act(GameAction::ActivateNinjutsu {
            ninjutsu_object_id: sliver,
            creature_to_return: satoru,
        })
        .expect("ninjutsu the Sliver back attacking");
    drain_until(
        &mut runner,
        |r| r.state().objects[&sliver].zone == Zone::Battlefield,
        "the Sliver returning",
    );
    assert_eq!(
        runner.state().objects[&satoru].zone,
        Zone::Hand,
        "reach: Satoru returned to hand"
    );
    assert_eq!(
        sliver_trigger_count(&runner, sliver),
        1,
        "reach: only the original trigger is pending"
    );

    // P1 blocks the returned Sliver with a fresh Saproling: a NEW trigger
    // fires for the new block.
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    runner.cast(foliage).target_objects(&[sliver]).commit();
    drain_until(
        &mut runner,
        |r| r.state().objects[&foliage].zone == Zone::Graveyard,
        "Flash Foliage resolving",
    );
    assert_eq!(
        sliver_trigger_count(&runner, sliver),
        2,
        "reach: the re-block fired a second trigger"
    );
    drain_stack(&mut runner);

    // Exactly one +1/+1 (the new block): 2/2 -> 3/3. The stale trigger pumps
    // nothing.
    assert_eq!(
        power(&runner, sliver),
        3,
        "one pump from the new block only"
    );
    assert_eq!(
        toughness(&runner, sliver),
        3,
        "one pump from the new block only"
    );
}
