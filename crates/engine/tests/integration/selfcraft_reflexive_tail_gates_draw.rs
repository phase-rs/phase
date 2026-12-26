//! Selfcraft Mechan (verbatim): "When this creature enters, you may sacrifice
//! an artifact. When you do, put a +1/+1 counter on target creature and draw
//! a card."
//!
//! CR 603.12 + CR 608.2c: the trailing bare-and conjunct nests under the
//! printed reflexive gate instead of resolving as an unconditional sibling.
//! Declining the sacrifice draws nothing and puts no counter; accepting
//! sacrifices the artifact, then the reflexive trigger puts the counter and
//! draws. This witnesses the whole reflexive-tail family (the sac-lands,
//! Savai Thundermane, Sorin, Wall of Stolen Identity, Bone Rattler, Nyssa of
//! Traken, Unscrupulous Contractor, Ziatora, Sigil of Myrkul, Overseer of
//! Vault 76), which share the one keep-whole mechanism.
//!
//! Revert guard: with the tail split back out, the draw resolves
//! unconditionally — the decline leg draws a card it must not.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const P0: PlayerId = PlayerId(0);

const SELFCRAFT_ORACLE: &str = "When this creature enters, you may sacrifice an artifact. When you do, put a +1/+1 counter on target creature and draw a card.";

fn hand_count(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Drive one Selfcraft cast through its ETB, answering the sacrifice offer
/// with `accept` and sacrificing `fodder` + countering `recipient` when
/// accepted.
///
/// CR 603.12 + CR 603.3d: the counter target is chosen when the REFLEXIVE
/// trigger goes on the stack — after the sacrifice resolves — never with the
/// ETB trigger, and never on the decline leg. The prompt counters below fail
/// on a target prompt before the sacrifice, a target prompt after decline,
/// or a missing reflexive target prompt after acceptance.
fn resolve_selfcraft_etb(
    runner: &mut GameRunner,
    craft: ObjectId,
    accept: bool,
    fodder: ObjectId,
    recipient: ObjectId,
) {
    runner.cast(craft).commit();
    let mut saw_offer = 0;
    let mut saw_target = 0;
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                let _ = runner.act(GameAction::OrderTriggers { order });
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                saw_offer += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("answer the sacrifice offer");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                assert!(accept, "no sacrifice choice on the decline leg");
                assert!(cards.contains(&fodder), "the artifact is a legal sacrifice");
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![fodder],
                    })
                    .expect("sacrifice the artifact");
            }
            WaitingFor::TargetSelection { selection, .. }
            | WaitingFor::TriggerTargetSelection { selection, .. } => {
                assert!(accept, "no counter-target prompt on the decline leg");
                assert_eq!(
                    runner.state().objects[&fodder].zone,
                    Zone::Graveyard,
                    "the reflexive target is chosen after the sacrifice resolves"
                );
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(recipient)),
                    "the recipient is a legal counter target"
                );
                saw_target += 1;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(recipient)),
                    })
                    .expect("target the counter");
            }
            other => panic!("unexpected prompt resolving Selfcraft: {other:?}"),
        }
    }
    assert_eq!(saw_offer, 1, "the sacrifice is offered exactly once");
    assert_eq!(
        saw_target,
        if accept { 1 } else { 0 },
        "the reflexive target prompt appears exactly on acceptance"
    );
    assert!(
        runner.state().stack.is_empty(),
        "resolution returns to an empty stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution returns to priority"
    );
}

#[test]
fn selfcraft_reflexive_tail_gates_counter_and_draw_on_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let craft1 = scenario
        .add_creature_to_hand_from_oracle(P0, "Selfcraft Mechan", 3, 4, SELFCRAFT_ORACLE)
        .id();
    let craft2 = scenario
        .add_creature_to_hand_from_oracle(P0, "Selfcraft Mechan", 3, 4, SELFCRAFT_ORACLE)
        .id();
    let ornithopter = scenario
        .add_creature(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .id();
    scenario.add_card_to_library_top(P0, "Draw Filler One");
    scenario.add_card_to_library_top(P0, "Draw Filler Two");
    let mut runner = scenario.build();

    // Fund both casts generously (live-parsed costs resolve benignly).
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    for _ in 0..10 {
        runner
            .state_mut()
            .add_mana_to_pool(P0, unit(ManaType::Colorless));
    }
    for _ in 0..4 {
        runner
            .state_mut()
            .add_mana_to_pool(P0, unit(ManaType::Blue));
    }

    // Decline leg: no sacrifice, so no counter and no draw.
    resolve_selfcraft_etb(&mut runner, craft1, false, ornithopter, craft1);
    assert_eq!(
        runner.state().objects[&ornithopter].zone,
        Zone::Battlefield,
        "declined: the artifact stays"
    );
    assert_eq!(
        plus_one_counters(&runner, craft1),
        0,
        "declined: no counter"
    );
    assert_eq!(hand_count(&runner, P0), 1, "declined: no draw");

    // Accept leg: sacrifice the artifact, then the reflexive trigger puts
    // the counter and draws.
    resolve_selfcraft_etb(&mut runner, craft2, true, ornithopter, craft2);
    assert_eq!(
        runner.state().objects[&ornithopter].zone,
        Zone::Graveyard,
        "accepted: the artifact is sacrificed"
    );
    assert_eq!(
        plus_one_counters(&runner, craft2),
        1,
        "accepted: the counter lands"
    );
    assert_eq!(hand_count(&runner, P0), 1, "accepted: spent one, drew one");
    assert_eq!(
        plus_one_counters(&runner, craft1),
        0,
        "the declined trigger left nothing behind"
    );
}
