//! Hatchery Sliver grants each Sliver spell Replicate for that spell's own mana cost.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{
    AbilityCondition, AbilityCost, AdditionalCost, AdditionalCostOrigin,
    AdditionalCostRepeatability,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;

const HATCHERY_SLIVER_ORACLE: &str = "Replicate {1}{G} (When you cast this spell, copy it for \
each time you paid its replicate cost.)\nEach Sliver spell you cast has replicate. The replicate \
cost is equal to its mana cost. (A copy of a permanent spell becomes a token.)";
const MUSCLE_SLIVER_ORACLE: &str = "All Sliver creatures get +1/+1.";

fn sliver_mana_cost() -> ManaCost {
    ManaCost::Cost {
        generic: 1,
        shards: vec![ManaCostShard::Green],
    }
}

fn add_green_mana(runner: &mut GameRunner, count: usize) {
    for _ in 0..count {
        runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    }
}

fn assert_replicate_prompt(runner: &GameRunner, expected_ordinal: u32, expected_times_paid: u32) {
    let WaitingFor::OptionalCostChoice {
        cost,
        times_kicked,
        pending_cast,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Replicate optional-cost prompt, got {:?}",
            runner.state().waiting_for
        );
    };

    assert_eq!(
        times_kicked, expected_times_paid,
        "Replicate prompt must count payments for its own keyword instance"
    );
    let instance = pending_cast
        .additional_cost_queue
        .first()
        .expect("Replicate prompt must retain its queued keyword instance");
    assert_eq!(instance.origin, AdditionalCostOrigin::Replicate);
    assert_eq!(
        instance.origin_ordinal, expected_ordinal,
        "Replicate prompt must identify the correct granted keyword instance"
    );
    let AdditionalCost::Optional {
        cost,
        repeatability,
        ..
    } = cost
    else {
        panic!("expected optional Replicate cost, got {cost:?}");
    };
    assert_eq!(repeatability, AdditionalCostRepeatability::Repeatable);
    let AbilityCost::Mana { cost } = cost else {
        panic!("expected mana Replicate cost, got {cost:?}");
    };
    assert_eq!(
        cost,
        sliver_mana_cost(),
        "Hatchery's granted Replicate must concretize to the recipient Sliver's mana cost"
    );
}

fn assert_replicate_payment_records(runner: &GameRunner, spell: ObjectId, expected: &[(u32, u32)]) {
    let payments = &runner.state().objects[&spell].additional_cost_payments;
    assert_eq!(payments.len(), expected.len());
    for (payment, (ordinal, count)) in payments.iter().zip(expected) {
        assert_eq!(payment.origin, AdditionalCostOrigin::Replicate);
        assert_eq!(payment.origin_ordinal, *ordinal);
        assert_eq!(payment.count, *count);
    }
}

fn hatchery_grants_replicate_scenario(grants: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    for _ in 0..grants {
        let mut hatchery =
            scenario.add_creature_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE);
        hatchery
            .with_mana_cost(sliver_mana_cost())
            .with_subtypes(vec!["Sliver"]);
    }

    let muscle = scenario
        .add_creature_to_hand_from_oracle(P0, "Muscle Sliver", 1, 1, MUSCLE_SLIVER_ORACLE)
        .with_mana_cost(sliver_mana_cost())
        .with_subtypes(vec!["Sliver"])
        .id();

    (scenario.build(), muscle)
}

fn cast_creature(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the Sliver must enter the normal casting pipeline");
}

fn muscle_token_count(runner: &GameRunner) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|object| object.name == "Muscle Sliver" && object.is_token)
        .count()
}

#[test]
fn hatchery_granted_replicate_charges_the_recipient_slivers_mana_cost_once() {
    let (mut runner, muscle) = hatchery_grants_replicate_scenario(1);
    add_green_mana(&mut runner, 4); // Muscle's {1}{G}, then one granted Replicate {1}{G}.

    cast_creature(&mut runner, muscle);
    assert_replicate_prompt(&runner, 0, 0);

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("paying the granted Replicate cost must be accepted");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .is_err());

    assert_replicate_payment_records(&runner, muscle, &[(0, 1)]);
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        0,
        "the recipient's base and granted Replicate costs must consume all four green mana"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        muscle_token_count(&runner),
        1,
        "one granted Replicate payment must create one Muscle Sliver token"
    );
}

/// CR 702.56a + CR 702.56b (issue #8050 class): a single granted Replicate
/// instance paid N times must copy the spell exactly N times. The cast-time
/// payment loop records one `AdditionalCostInstancePayment` row per payment, so
/// a seam that enqueues one copy trigger per row multiplies with the trigger's
/// own per-payment `repeat_for` and yields N * N tokens (4 payments -> 16).
#[test]
fn one_hatchery_grant_paid_four_times_creates_exactly_four_tokens() {
    let (mut runner, muscle) = hatchery_grants_replicate_scenario(1);
    // Muscle's {1}{G}, then four granted Replicate {1}{G} payments.
    add_green_mana(&mut runner, 10);

    cast_creature(&mut runner, muscle);
    for payment in 0..4 {
        assert_replicate_prompt(&runner, 0, payment);
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("each granted Replicate payment must be accepted");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    assert_replicate_payment_records(&runner, muscle, &[(0, 1), (0, 1), (0, 1), (0, 1)]);
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        0,
        "the base cost and four granted Replicate payments must consume all ten green mana"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        muscle_token_count(&runner),
        4,
        "four payments for ONE granted Replicate instance must create four tokens, not sixteen"
    );
}

/// CR 702.56b: "If a spell has multiple instances of replicate, each is paid
/// separately and triggers based on the payments made for it, not any other
/// instance of replicate." Casting Hatchery Sliver while a second Hatchery
/// Sliver grants it replicate gives the spell a printed instance (ordinal 0)
/// and a granted instance (ordinal 1). Paying them unevenly must produce
/// `printed_payments + granted_payments` tokens — this is the printed/granted
/// ordinal boundary the dynamic seam slices on, so it exercises both the
/// face-synthesized trigger and the `printed_count..effective_count` range.
///
/// REVERT-TO-RED: restoring the per-payment-row seam in
/// `collect_pending_triggers_with_collection` makes the granted instance enqueue
/// one trigger per payment, each already repeating per payment — 2 + 3 * 3 = 11
/// tokens instead of 5.
#[test]
fn printed_and_granted_replicate_instances_each_copy_only_their_own_payments() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut grantor =
        scenario.add_creature_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE);
    grantor
        .with_mana_cost(sliver_mana_cost())
        .with_subtypes(vec!["Sliver"]);
    let cast_hatchery = scenario
        .add_creature_to_hand_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE)
        .with_mana_cost(sliver_mana_cost())
        .with_subtypes(vec!["Sliver"])
        .id();
    let mut runner = scenario.build();
    // Hatchery's {1}{G}, two printed Replicate payments, three granted payments.
    add_green_mana(&mut runner, 12);

    cast_creature(&mut runner, cast_hatchery);
    for payment in 0..2 {
        assert_replicate_prompt(&runner, 0, payment);
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("each printed Replicate payment must be accepted");
    }
    assert_replicate_prompt(&runner, 0, 2);
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("declining a third printed payment must advance to the granted instance");

    for payment in 0..3 {
        assert_replicate_prompt(&runner, 1, payment);
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("each granted Replicate payment must be accepted");
    }
    // Reach-guard: both instances really took payments, on their own ordinals.
    assert_replicate_payment_records(
        &runner,
        cast_hatchery,
        &[(0, 1), (0, 1), (1, 1), (1, 1), (1, 1)],
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        0,
        "the base cost and five Replicate payments must consume all twelve green mana"
    );

    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, triggers } if triggers.len() == 2
    ));
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("order the independent Replicate triggers");
    let mut resolved_ordinals = [false; 2];
    for _ in 0..2 {
        let trigger = runner.state().stack.last().expect("next Replicate trigger");
        let StackEntryKind::TriggeredAbility { description, .. } = &trigger.kind else {
            panic!("expected a Replicate trigger");
        };
        let expected_ordinal = match description.as_deref() {
            Some("Replicate") => 1, // Granted by the other Hatchery Sliver.
            Some(
                "Replicate \u{2014} copy this spell once for each time its replicate cost was paid",
            ) => 0,
            other => panic!("unexpected Replicate trigger description {other:?}"),
        };
        let Some(AbilityCondition::AdditionalCostPaid {
            origin: Some(AdditionalCostOrigin::Replicate),
            origin_ordinal: Some(ordinal),
            ..
        }) = trigger.ability().expect("trigger ability").condition
        else {
            panic!("expected an ordinal-bound Replicate trigger");
        };
        assert_eq!(
            ordinal, expected_ordinal,
            "printed and granted instances retain their payment ordinals"
        );
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("resolve one trigger");
        }
        let copies = runner
            .state()
            .stack
            .iter()
            .filter(|entry| {
                entry.id != cast_hatchery && matches!(entry.kind, StackEntryKind::Spell { .. })
            })
            .count();
        // CR 702.56b: each trigger copies only for payments of its own instance.
        assert_eq!(copies, [2, 3][ordinal as usize], "ordinal {ordinal}");
        resolved_ordinals[ordinal as usize] = true;
        for _ in 0..(2 * copies) {
            runner
                .act(GameAction::PassPriority)
                .expect("resolve the copies before the next trigger");
        }
    }
    assert_eq!(resolved_ordinals, [true; 2]);
    runner.advance_until_stack_empty();
    let hatchery_tokens = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|object| object.name == "Hatchery Sliver" && object.is_token)
        .count();
    assert_eq!(
        hatchery_tokens, 5,
        "each Replicate instance must copy only for its own payments: 2 printed + 3 granted"
    );
}

#[test]
fn two_hatchery_grants_keep_replicate_payments_on_distinct_ordinals() {
    let (mut runner, muscle) = hatchery_grants_replicate_scenario(2);
    add_green_mana(&mut runner, 6); // Muscle's {1}{G}, then one {1}{G} payment for each grant.

    cast_creature(&mut runner, muscle);
    assert_replicate_prompt(&runner, 0, 0);

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("first granted Replicate payment must be accepted");
    assert_replicate_prompt(&runner, 0, 1);

    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("declining another payment for the first grant must advance the queue");
    assert_replicate_prompt(&runner, 1, 0);

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("second granted Replicate payment must be accepted");
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, triggers } if triggers.len() == 2
    ));

    assert_replicate_payment_records(&runner, muscle, &[(0, 1), (1, 1)]);
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        0,
        "the recipient's base and two granted Replicate costs must consume all six green mana"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        muscle_token_count(&runner),
        2,
        "two independent granted Replicate payments must create two Muscle Sliver tokens"
    );
}

#[test]
fn printed_hatchery_replicate_keeps_its_fixed_cost() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hatchery = scenario
        .add_creature_to_hand_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE)
        .with_mana_cost(sliver_mana_cost())
        .with_subtypes(vec!["Sliver"])
        .id();
    let mut runner = scenario.build();
    add_green_mana(&mut runner, 4); // Hatchery's {1}{G}, then printed Replicate {1}{G}.

    cast_creature(&mut runner, hatchery);
    assert_replicate_prompt(&runner, 0, 0);

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("paying printed Replicate must be accepted");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    assert_replicate_payment_records(&runner, hatchery, &[(0, 1)]);
    assert_eq!(runner.state().players[P0.0 as usize].mana_pool.total(), 0);

    runner.advance_until_stack_empty();
    let hatchery_tokens = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|object| object.name == "Hatchery Sliver" && object.is_token)
        .count();
    assert_eq!(
        hatchery_tokens, 1,
        "one printed Replicate payment must create one Hatchery Sliver token"
    );
}

#[test]
fn one_paid_hatchery_instance_produces_only_its_trigger_and_tokens() {
    for paid_ordinal in [0, 1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE)
            .with_mana_cost(sliver_mana_cost())
            .with_subtypes(vec!["Sliver"]);
        let spell = scenario
            .add_creature_to_hand_from_oracle(P0, "Hatchery Sliver", 2, 2, HATCHERY_SLIVER_ORACLE)
            .with_mana_cost(sliver_mana_cost())
            .with_subtypes(vec!["Sliver"])
            .id();
        let mut runner = scenario.build();
        add_green_mana(&mut runner, 8);
        cast_creature(&mut runner, spell);
        for ordinal in [0, 1] {
            let payments = if ordinal == paid_ordinal { 2 } else { 0 };
            for count in 0..=payments {
                assert_replicate_prompt(&runner, ordinal, count);
                runner
                    .act(GameAction::DecideOptionalCost {
                        index: usize::from(count == payments),
                    })
                    .expect("accept the election");
            }
        }
        assert_replicate_payment_records(&runner, spell, &[(paid_ordinal, 1); 2]);
        assert_eq!(runner.state().players[0].mana_pool.total(), 2);
        assert_eq!(runner.state().stack.len(), 2);
        assert!(matches!(
            runner.state().stack[1].kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        for _ in 0..2 {
            runner
                .act(GameAction::PassPriority)
                .expect("resolve the one trigger");
        }
        assert_eq!(runner.state().stack.len(), 3);
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(
                    |entry| entry.id != spell && matches!(entry.kind, StackEntryKind::Spell { .. })
                )
                .count(),
            2
        );
        runner.advance_until_stack_empty();
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner
                .state()
                .battlefield
                .iter()
                .filter(|id| {
                    let object = &runner.state().objects[id];
                    object.name == "Hatchery Sliver" && object.is_token
                })
                .count(),
            2
        );
    }
}
