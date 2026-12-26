//! Issue #9051 — Tidus, Yuna's Guardian: Cheer must still trigger after the
//! beginning-of-combat counter move has resolved.
//!
//! Oracle text (verified from `client/public/card-data.json`; the card is placed
//! with `add_real_card`, so it carries the real parsed abilities):
//!
//!   At the beginning of combat on your turn, you may move a counter from target
//!   creature you control onto a second target creature you control.
//!   Cheer — Whenever one or more creatures you control with counters on them
//!   deal combat damage to a player, you may draw a card and proliferate. Do
//!   this only once each turn.
//!
//! Clause by clause:
//! - The first ability's action is "move a counter" (CR 122.5). Its "you may"
//!   is not a "Do this only once each turn" action, so taking it spends nothing
//!   that Cheer checks.
//! - CR 603.2h: Cheer "triggers only if its source's controller has not yet
//!   taken the indicated action that turn". The indicated action is Cheer's own
//!   "draw a card and proliferate", which has not been taken yet this turn, so
//!   Cheer triggers when the creature that received the moved counter deals
//!   combat damage to a player (CR 510.2).
//! - Accepting draws one card and proliferates (CR 701.34a): the chosen
//!   permanent with a +1/+1 counter gets another.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn assert_optional_prompt(runner: &GameRunner, source: ObjectId, why: &str) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == source
        ),
        "{why}: expected P0's OptionalEffectChoice from Tidus, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass the empty beginning-of-combat priority window (every player passes,
/// CR 117.4) until the declare-attackers step begins (CR 508.1).
/// `GameRunner::advance_to_combat()` calls `turns::auto_advance` again even
/// when already in `Phase::BeginCombat`, which would re-fire Tidus's
/// beginning-of-combat trigger; passing priority directly avoids that.
fn pass_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..8 {
        if runner.state().phase == Phase::DeclareAttackers {
            return;
        }
        runner
            .pass_holding_team()
            .expect("pass the beginning-of-combat priority window");
    }
    panic!(
        "declare attackers never began; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// CR 603.2h + CR 122.5 + CR 701.34a: after Tidus's beginning-of-combat counter
/// move is accepted, the creature that received the counter deals combat damage
/// to a player and Cheer offers its draw-and-proliferate.
#[test]
fn tidus_cheer_offers_draw_and_proliferate_after_counter_move() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tidus = scenario.add_real_card(P0, "Tidus, Yuna's Guardian", Zone::Battlefield, db);
    let donor = scenario
        .add_creature(P0, "Counter Donor", 2, 2)
        .with_plus_counters(1)
        .id();
    let recipient = scenario.add_creature(P0, "Counter Recipient", 2, 2).id();
    for name in ["Library Card A", "Library Card B", "Library Card C"] {
        scenario.add_card_to_library_top(P0, name);
    }
    let mut runner = scenario.build();

    // CR 507 + CR 603.3d: the beginning-of-combat trigger asks P0 for its two
    // creature targets as it goes on the stack.
    runner.advance_to_phase(Phase::BeginCombat);
    for (slot, chosen) in [donor, recipient].into_iter().enumerate() {
        let WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Tidus's trigger target selection, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(selection.current_slot, slot);
        assert!(
            target_slots[slot]
                .legal_targets
                .contains(&TargetRef::Object(chosen)),
            "slot {slot} must offer {chosen:?}"
        );
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(chosen)),
            })
            .expect("choose the counter-move target");
    }

    // The trigger resolves and asks whether to move the counter; accept.
    runner.resolve_top();
    assert_optional_prompt(&runner, tidus, "the counter move is optional");
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the counter move");
    runner.advance_until_stack_empty();
    assert_eq!(
        (
            plus_counters(&runner, donor),
            plus_counters(&runner, recipient)
        ),
        (0, 1),
        "CR 122.5: the counter moved from the donor onto the recipient"
    );

    // Attack with the recipient (it now has a counter); P1 has no blockers.
    pass_to_declare_attackers(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        ),
        "expected P0's attack declaration, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_attackers(&[(recipient, AttackTarget::Player(P1))])
        .expect("declare the recipient as an attacker");
    let life_before = runner.life(P1);
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    // CR 510.2 + CR 603.2h: combat damage to a player triggers Cheer, whose
    // indicated action has not been taken this turn.
    runner.combat_damage();
    assert_eq!(
        runner.life(P1),
        life_before - 3,
        "reach guard: the 3/3 recipient dealt combat damage to P1"
    );
    assert_optional_prompt(
        &runner,
        tidus,
        "CR 603.2h: Cheer must trigger and offer its draw-and-proliferate",
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Cheer");

    // CR 701.34a: proliferate offers the permanents with counters; choose the recipient.
    let WaitingFor::ProliferateChoice { player, eligible } = &runner.state().waiting_for else {
        panic!(
            "expected the proliferate choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(eligible.contains(&TargetRef::Object(recipient)));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(recipient)],
        })
        .expect("proliferate the recipient");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "Cheer drew one card"
    );
    assert_eq!(
        plus_counters(&runner, recipient),
        2,
        "CR 701.34a: proliferate added a second +1/+1 counter"
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority after Cheer resolves, got {:?}",
        runner.state().waiting_for
    );
}
