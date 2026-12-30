//! Issue #13088: "Target opponent sacrifices …" also offered the spell's own
//! controller when its target was chosen after another targeted mode.
//!
//! CR 115.1 + CR 601.2c: each chosen mode's targets obey that mode's own target
//! restriction, whichever other modes are chosen.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const BLESSED_ALLIANCE: &str = "Escalate {2} (Pay this cost for each mode chosen beyond the first.)\nChoose one or more —\n• Target player gains 4 life.\n• Untap up to two target creatures.\n• Target opponent sacrifices an attacking creature of their choice.";

const BALOR: &str = "Flying\nWhenever this creature attacks or dies, choose one or more. Each mode must target a different player.\n• Target opponent draws three cards, then discards three cards at random.\n• Target opponent sacrifices a nontoken artifact of their choice.\n• This creature deals damage to target opponent equal to the number of cards in their hand.";

/// Choose `first` for the first slot and return what is then offered for the
/// second, as a player picking targets one at a time sees it.
fn offered_after(runner: &mut GameRunner, first: PlayerId) -> Vec<TargetRef> {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(first)),
        })
        .expect("first target");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => {
            selection.current_legal_targets.clone()
        }
        other => panic!("expected the second target, got {other:?}"),
    }
}

/// The legal targets of every slot of the pending target selection.
fn slot_targets(runner: &GameRunner) -> Vec<Vec<TargetRef>> {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => target_slots
            .iter()
            .map(|slot| slot.legal_targets.clone())
            .collect(),
        other => panic!("expected a target selection, got {other:?}"),
    }
}

fn cast_blessed_alliance(modes: Vec<usize>) -> GameRunner {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Blessed Alliance", true, BLESSED_ALLIANCE)
        .id();
    let mut runner = scenario.build();
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for _ in 0..8 {
        pool.add(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Blessed Alliance");
    runner
        .act(GameAction::SelectModes { indices: modes })
        .expect("choose modes");
    runner
}

#[test]
fn sacrifice_mode_alone_offers_only_opponents() {
    let runner = cast_blessed_alliance(vec![2]);
    assert_eq!(
        slot_targets(&runner),
        vec![vec![TargetRef::Player(P1), TargetRef::Player(P2)]]
    );
}

#[test]
fn sacrifice_mode_after_life_gain_offers_only_opponents() {
    let runner = cast_blessed_alliance(vec![0, 2]);
    assert_eq!(
        offered_after(&mut cast_blessed_alliance(vec![0, 2]), P1),
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
    let mut refused = cast_blessed_alliance(vec![0, 2]);
    offered_after(&mut refused, P1);
    assert!(
        refused
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .is_err(),
        "the caster is not an opponent"
    );
    let slots = slot_targets(&runner);
    assert_eq!(slots.len(), 2, "{slots:?}");
    assert!(
        slots[0].contains(&TargetRef::Player(P0)),
        "any player: {slots:?}"
    );
    assert_eq!(slots[1], vec![TargetRef::Player(P1), TargetRef::Player(P2)]);
}

#[test]
fn balor_sacrifice_mode_after_draw_mode_offers_only_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let balor = scenario
        .add_creature_from_oracle(P0, "Balor", 5, 6, BALOR)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(balor, engine::game::combat::AttackTarget::Player(P1))])
        .expect("attack");
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 1],
        })
        .expect("choose modes");
    let slots = slot_targets(&runner);
    assert_eq!(slots.len(), 2, "{slots:?}");
    // The modes must name different players (P1 draws), so only P2 remains.
    assert_eq!(offered_after(&mut runner, P1), vec![TargetRef::Player(P2)]);
}

const QUICK_DRAW: &str = "Target creature you control gets +1/+1 and gains first strike until end of turn. Creatures target opponent controls lose first strike and double strike until end of turn.";

#[test]
fn second_sentence_target_opponent_offers_only_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    scenario.add_creature(P0, "Second Bear", 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Quick Draw", true, QUICK_DRAW)
        .id();
    let mut runner = scenario.build();
    let pool = &mut runner.state_mut().players[0].mana_pool;
    pool.add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Quick Draw");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choose the creature");
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the player target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        selection.current_legal_targets,
        vec![TargetRef::Player(P1), TargetRef::Player(P2)]
    );
}
