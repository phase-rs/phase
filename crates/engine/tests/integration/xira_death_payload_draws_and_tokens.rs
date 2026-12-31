//! Xira, the Golden Sting (verbatim): "Flying, haste. Whenever Xira attacks,
//! put an egg counter on another target creature without an egg counter on
//! it. When that creature dies, if it has an egg counter on it, draw a card
//! and create a 1/1 black Insect creature token with flying."
//!
//! CR 603.7a + CR 608.2c: the death payload keeps its bare-and body whole —
//! the token nests inside the death trigger instead of splitting out. No
//! reward happens when the attack trigger resolves; both happen after the
//! egged creature dies (CR 603.4: the egg gate must hold for the trigger to
//! fire at all).
//!
//! Revert guard: with the token back as a payload sibling, it resolves with
//! the attack trigger (or never binds the death), flipping the hand and
//! token assertions below.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::CounterRemovalResponse;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const XIRA_ORACLE: &str = "Flying, haste\nWhenever Xira attacks, put an egg counter on another target creature without an egg counter on it. When that creature dies, if it has an egg counter on it, draw a card and create a 1/1 black Insect creature token with flying.";
const MURDER_ORACLE: &str = "Destroy target creature.";

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn egg_count(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Generic("egg".to_string()))
                .copied()
        })
        .unwrap_or(0)
}

fn p0_insect_tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.controller == P0
                && o.is_token
                && o.zone == Zone::Battlefield
                && o.power(Reader::Outside) == Some(1)
                && o.toughness(Reader::Outside) == Some(1)
                && o.card_types.subtypes.iter().any(|s| s == "Insect")
        })
        .map(|o| o.id)
        .collect()
}

/// Pass priority until `done` holds.
fn drain_until(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool, what: &str) {
    for _ in 0..40 {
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
            WaitingFor::TargetSelection { selection, .. } => {
                panic!("unexpected target prompt while waiting for {what}: {selection:?}");
            }
            other => panic!("unexpected prompt while waiting for {what}: {other:?}"),
        }
    }
    panic!("{what} never happened");
}

#[test]
fn xira_death_payload_draws_and_tokens_after_the_egged_creature_dies() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let xira = scenario.add_creature_from_oracle(P0, "Xira, the Golden Sting", 3, 3, XIRA_ORACLE);
    let xira = xira.id();
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER_ORACLE)
        .id();
    scenario.add_card_to_library_top(P0, "Draw Filler");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Attack with Xira; egg the Elves through the attack trigger's target
    // prompt.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(xira, AttackTarget::Player(P1))])
        .expect("declare Xira attacking");
    for _ in 0..12 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::TargetSelection { selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(elves)),
                    "the Elves are a legal egg target"
                );
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(elves)),
                    })
                    .expect("egg the Elves");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            other => panic!("unexpected prompt while attacking: {other:?}"),
        }
    }
    let hand_after_attack = hand_count(&runner, P0);
    assert_eq!(
        egg_count(&runner, elves),
        1,
        "the attack trigger puts the egg counter on the Elves"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the attack installs exactly one death watcher"
    );
    assert!(
        p0_insect_tokens(&runner).is_empty(),
        "no token when the attack trigger resolves"
    );

    // P1 has no creatures, so combat walks past blockers on its own. Murder
    // the Elves at any P1 priority with an empty stack (Murder is an
    // instant); fund immediately before casting since pools empty across
    // phases.
    for _ in 0..40 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) && runner.state().stack.is_empty()
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while reaching P1: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) && runner.state().stack.is_empty(),
        "reached P1 priority with an empty stack"
    );
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P1, unit(ManaType::Black));
    }
    runner
        .state_mut()
        .add_mana_to_pool(P1, unit(ManaType::Colorless));
    runner.cast(murder).target_objects(&[elves]).commit();
    drain_until(
        &mut runner,
        |r| r.state().objects[&elves].zone == Zone::Graveyard,
        "Murder resolving",
    );
    // The death trigger fires (egg gate holds): one draw, one 1/1 Insect.
    drain_until(
        &mut runner,
        |r| hand_count(r, P0) == hand_after_attack + 1,
        "the death trigger drawing",
    );
    assert_eq!(
        p0_insect_tokens(&runner).len(),
        1,
        "the death trigger creates the Insect token"
    );
}

fn assert_no_xira_trigger(runner: &GameRunner, xira: ObjectId, context: &str) {
    assert!(
        !runner.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == xira
        )),
        "no Xira trigger {context}"
    );
}

/// CR 603.4: Xira eggs Hex Parasite, its controller strips its own egg with
/// X=1, then the opponent Murders it. The egg gate is false, so the death
/// trigger does nothing: no Xira trigger fires and neither reward happens.
/// (The positive leg above proves the gate passes with the egg on.)
#[test]
fn xira_stripped_egg_death_triggers_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let xira = scenario.add_creature_from_oracle(P0, "Xira, the Golden Sting", 3, 3, XIRA_ORACLE);
    let xira = xira.id();
    let parasite = scenario.add_real_card(P0, "Hex Parasite", Zone::Battlefield, db);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER_ORACLE)
        .id();
    scenario.add_card_to_library_top(P0, "P0 Filler One");
    scenario.add_card_to_library_top(P0, "P0 Filler Two");
    scenario.add_card_to_library_top(P1, "P1 Filler One");
    scenario.add_card_to_library_top(P1, "P1 Filler Two");
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Attack with Xira; egg the Parasite through the attack trigger's target
    // prompt.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(xira, AttackTarget::Player(P1))])
        .expect("declare Xira attacking");
    for _ in 0..12 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::TargetSelection { selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(parasite)),
                    "the Parasite is a legal egg target"
                );
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(parasite)),
                    })
                    .expect("egg the Parasite");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            other => panic!("unexpected prompt while attacking: {other:?}"),
        }
    }
    drain_until(
        &mut runner,
        |r| egg_count(r, parasite) == 1,
        "the egg landing on the Parasite",
    );
    let hand_before_murder = hand_count(&runner, P0);

    // Strip the egg with the Parasite's own ability at X=1.
    for _ in 0..12 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ) && runner.state().stack.is_empty()
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt reaching P0: {other:?}"),
        }
    }
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    runner
        .state_mut()
        .add_mana_to_pool(P0, unit(ManaType::Black));
    runner
        .state_mut()
        .add_mana_to_pool(P0, unit(ManaType::Colorless));
    // Manual drive (the builder doesn't handle ChooseXValue): announce X=1,
    // target the Parasite itself, let Auto payment spend the black mana.
    runner
        .act(GameAction::ActivateAbility {
            source_id: parasite,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate the Parasite");
    for _ in 0..16 {
        if egg_count(&runner, parasite) == 0 {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 1 })
                    .expect("announce X=1");
            }
            WaitingFor::TargetSelection { selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(parasite)),
                    "the Parasite can target itself"
                );
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(parasite)),
                    })
                    .expect("target itself");
            }
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::PhyrexianPayment { .. } => {
                runner
                    .act(GameAction::SubmitPhyrexianChoices {
                        choices: vec![engine::types::game_state::ShardChoice::PayMana],
                    })
                    .expect("pay black for the phyrexian shard");
            }
            WaitingFor::RemoveCountersChoice { available, .. } => {
                runner
                    .act(GameAction::ChooseCountersToRemove {
                        response: CounterRemovalResponse::Remove(vec![
                            engine::types::game_state::CounterCostChoice {
                                object_id: available[0].object_id,
                                counter_type: CounterType::Generic("egg".to_string()),
                                count: 1,
                            },
                        ]),
                    })
                    .expect("remove the egg counter");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            other => panic!("unexpected prompt stripping the egg: {other:?}"),
        }
    }
    assert_eq!(
        egg_count(&runner, parasite),
        0,
        "the strip loop removed the egg"
    );

    // Murder the stripped Parasite, watching for any Xira trigger after
    // every pass — none may appear.
    for _ in 0..12 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ) && runner.state().stack.is_empty()
        {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass to P1");
    }
    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P1, unit(ManaType::Black));
    }
    runner
        .state_mut()
        .add_mana_to_pool(P1, unit(ManaType::Colorless));
    runner.cast(murder).target_objects(&[parasite]).commit();
    for _ in 0..16 {
        assert_no_xira_trigger(&runner, xira, "on the stripped death");
        if runner.state().objects[&parasite].zone == Zone::Graveyard
            && runner.state().stack.is_empty()
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt resolving Murder: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&parasite].zone,
        Zone::Graveyard,
        "the Parasite died"
    );
    assert!(runner.state().stack.is_empty(), "nothing pending");
    assert_eq!(
        hand_count(&runner, P0),
        hand_before_murder,
        "no draw without the egg"
    );
    assert!(
        p0_insect_tokens(&runner).is_empty(),
        "no token without the egg"
    );
}
