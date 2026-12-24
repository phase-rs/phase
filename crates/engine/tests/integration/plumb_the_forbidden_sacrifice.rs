use engine::ai_support::legal_actions_full;
use engine::game::engine::EngineError;
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AdditionalCostInstancePayment, AdditionalCostOrigin, AdditionalCostPaymentMeasure,
    QuantityExpr, QuantityRef, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, PayCostKind, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, PreparedPersistedGameState, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PLUMB: &str = "As an additional cost to cast this spell, you may sacrifice one or more creatures. When you do, copy this spell for each creature sacrificed this way.\nYou draw a card and lose 1 life.";
const TORGAAR: &str = "As an additional cost to cast this spell, you may sacrifice any number of creatures. This spell costs {2} less to cast for each creature sacrificed this way.\nWhen Torgaar enters, up to one target player's life total becomes half their starting life total, rounded down.";
const ELIMINATE: &str =
    "As an additional cost to cast this spell, sacrifice X creatures.\nDestroy X target creatures.";

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("declare cast");
}

fn elect_optional_cost(runner: &mut GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("elect to pay the optional additional cost");
}

fn pay_sacrifice(
    runner: &mut GameRunner,
    eligible: &[ObjectId],
    min: usize,
    max: usize,
    chosen: &[ObjectId],
) {
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        min_count,
        count,
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected sacrifice payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*min_count, *count), (min, max));
    assert_eq!(choices.len(), eligible.len());
    assert!(eligible.iter().all(|id| choices.contains(id)));
    runner
        .act(GameAction::SelectCards {
            cards: chosen.to_vec(),
        })
        .expect("pay the sacrifice cost");
}

fn assert_cast_with_triggers(runner: &GameRunner, spell: ObjectId, triggers: usize) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), 1 + triggers);
    assert_eq!(stack.front().unwrap().id, spell);
    assert!(stack
        .iter()
        .skip(1)
        .all(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

fn assert_cast(runner: &GameRunner, spell: ObjectId) {
    assert_cast_with_triggers(runner, spell, 0);
}

// GameRunner::resolve_top waits for the stack to shrink. A copy ability can
// grow the stack, so track the departure of the specific top entry.
fn resolve_one(runner: &mut GameRunner) {
    let top = runner.state().stack.back().expect("entry to resolve").id;
    for _ in 0..8 {
        runner.act(GameAction::PassPriority).expect("pass priority");
        if runner.state().stack.iter().all(|entry| entry.id != top) {
            return;
        }
    }
    panic!("stack entry {top:?} did not resolve");
}

fn order_triggers(runner: &mut GameRunner, count: usize) {
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!(
            "expected trigger ordering, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), count);
    runner
        .act(GameAction::OrderTriggers {
            order: (0..count).collect(),
        })
        .expect("order simultaneous triggers");
}

fn fill_library(scenario: &mut GameScenario, count: usize) {
    for _ in 0..count {
        scenario.add_card_to_library_top(P0, "Draw fixture");
    }
}

fn add_fodder(scenario: &mut GameScenario) -> [ObjectId; 2] {
    [
        scenario.add_creature(P0, "First creature", 2, 2).id(),
        scenario.add_creature(P0, "Second creature", 2, 2).id(),
    ]
}

/// CR 118.8b + CR 601.2h: electing the optional cost requires at least one
/// creature. CR 121.1 + CR 119.3: the original draws one card and loses one life.
#[test]
fn plumb_pays_one_or_two_creatures_and_rejects_zero() {
    for n in [1, 2] {
        let mut scenario = GameScenario::new();
        let spell = plumb_with_mana(&mut scenario);
        fill_library(&mut scenario, 4);
        let fodder = add_fodder(&mut scenario);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        let library_count = runner.state().players[0].library.len();

        cast(&mut runner, spell);
        elect_optional_cost(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                min_count: 1,
                count: 2,
                ..
            }
        ));
        assert!(matches!(
            runner.act(GameAction::SelectCards { cards: vec![] }),
            Err(EngineError::InvalidAction(message)) if message.contains("Must sacrifice")
        ));
        assert!(fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
        pay_sacrifice(&mut runner, &fodder, 1, 2, &fodder[..n]);

        assert_cast_with_triggers(&runner, spell, 1);
        assert_eq!(runner.state().stack.back().unwrap().source_id, spell);
        let ability = runner
            .state()
            .stack
            .front()
            .and_then(|entry| entry.ability())
            .expect("Plumb's effect on the stack");
        assert_eq!(ability.chosen_x, None);
        for (index, id) in fodder.iter().enumerate() {
            assert_eq!(
                runner.state().objects[id].zone,
                if index < n {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
        }
        // CR 707.10: each copy is put on the stack above the original.
        resolve_one(&mut runner);
        assert_eq!(runner.state().stack.len(), n + 1);
        assert!(runner
            .state()
            .stack
            .iter()
            .skip(1)
            .all(|entry| matches!(entry.kind, StackEntryKind::Spell { .. })));
        for resolved in 1..=n + 1 {
            resolve_one(&mut runner);
            assert_eq!(runner.state().stack.len(), n + 1 - resolved);
            assert_eq!(runner.life(P0), life - resolved as i32);
            assert_eq!(
                runner.state().players[0].library.len(),
                library_count - resolved
            );
            assert_eq!(
                runner.state().objects[&spell].zone,
                if resolved <= n {
                    Zone::Stack
                } else {
                    Zone::Graveyard
                }
            );
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn plumb_declined_printed_cost_has_no_copy_trigger() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let fodder = add_fodder(&mut scenario);
    fill_library(&mut scenario, 2);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Printed,
            ..
        }
    ));
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("decline the printed cost");
    assert_cast(&runner, spell);
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
    resolve_one(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.life(P0), life - 1);
    assert_eq!(runner.state().players[0].library.len(), 1);
}

/// CR 601.2f: the reduction is applied once for each creature sacrificed.
#[test]
fn torgaar_preserves_zero_or_two_sacrifice_reduction() {
    for n in [0, 2] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario
            .add_creature_to_hand_from_oracle(P0, "Torgaar, Famine Incarnate", 7, 6, TORGAAR)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 6,
            })
            .id();
        let swamps: Vec<_> = (0..8)
            .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
            .collect();
        let fodder = add_fodder(&mut scenario);
        let mut runner = scenario.build();

        cast(&mut runner, spell);
        elect_optional_cost(&mut runner);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { min: 0, max: 2, .. }
        ));
        runner
            .act(GameAction::ChooseX { value: n as u32 })
            .expect("choose how many creatures to sacrifice");
        // The zero path can advance immediately once its empty payment is known.
        if n != 0 || matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
            pay_sacrifice(&mut runner, &fodder, n, n, &fodder[..n]);
        }
        assert_cast(&runner, spell);
        assert_eq!(
            swamps
                .iter()
                .filter(|id| runner.state().objects[*id].tapped)
                .count(),
            8 - 2 * n
        );
        for id in fodder {
            assert_eq!(
                runner.state().objects[&id].zone,
                if n == 0 {
                    Zone::Battlefield
                } else {
                    Zone::Graveyard
                }
            );
        }
    }
}

/// CR 107.3a + CR 601.2b: the literal X is announced and binds the target count
/// as well as the exact sacrifice payment.
#[test]
fn eliminate_the_competition_preserves_announced_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Eliminate the Competition", false, ELIMINATE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 4,
        })
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let fodder = add_fodder(&mut scenario);
    let targets = [
        scenario.add_creature(P1, "First target", 2, 2).id(),
        scenario.add_creature(P1, "Second target", 2, 2).id(),
    ];
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { max: 2, .. }
    ));
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("announce X = 2");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: targets.into_iter().map(TargetRef::Object).collect(),
        })
        .expect("choose two targets");
    pay_sacrifice(&mut runner, &fodder, 2, 2, &fodder);
    assert_cast(&runner, spell);
    let ability = runner
        .state()
        .stack
        .back()
        .and_then(|entry| entry.ability())
        .expect("Eliminate the Competition's effect on the stack");
    assert_eq!(ability.chosen_x, Some(2));
    assert!(fodder
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(targets
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
}

const SILVERQUILL: &str = "Flying, vigilance
Each instant and sorcery spell you cast has casualty 1. (As you cast that spell, you may sacrifice a creature with power 1 or greater. When you do, copy the spell and you may choose new targets for the copy.)";
const ZUR: &str = "Flying
Enchantment creatures you control have deathtouch, lifelink, and hexproof.
{1}{W}: Target non-Aura enchantment you control becomes a creature in addition to its other types and has base power and base toughness each equal to its mana value.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.
If a card or token would be put into a graveyard from anywhere, exile it instead.";
const LEYLINE_OF_THE_VOID: &str =
    "If this card is in your opening hand, you may begin the game with it on the battlefield.
If a card would be put into an opponent's graveyard from anywhere, exile it instead.";
const A_LITTLE_CHAT: &str = "Casualty 1 (As you cast this spell, you may sacrifice a creature with power 1 or greater. When you do, copy this spell.)
Look at the top two cards of your library. Put one of them into your hand and the other on the bottom of your library.";
const ZULAPORT_CUTTHROAT: &str =
    "Whenever this creature or another creature you control dies, each opponent loses 1 life and you gain 1 life.";

fn plumb_with_mana(scenario: &mut GameScenario) -> ObjectId {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario
        .add_spell_to_hand_from_oracle(P0, "Plumb the Forbidden", true, PLUMB)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 1,
        })
        .id()
}

fn assert_paid(
    runner: &GameRunner,
    spell: ObjectId,
    origin: AdditionalCostOrigin,
    objects_paid: i32,
) {
    for (measure, expected) in [
        (AdditionalCostPaymentMeasure::Elections, 1),
        (AdditionalCostPaymentMeasure::ObjectsPaid, objects_paid),
    ] {
        let qty = QuantityExpr::Ref {
            qty: QuantityRef::AdditionalCostPaymentCountFor {
                origin,
                origin_ordinal: Some(0),
                measure,
            },
        };
        assert_eq!(
            resolve_quantity(runner.state(), &qty, P0, spell),
            expected,
            "{origin:?} {measure:?}"
        );
    }
}

#[test]
fn plumb_and_granted_casualty_record_separate_payments() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let silverquill = scenario
        .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
        .id();
    let fodder = add_fodder(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Casualty,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        count: 1,
        min_count: 1,
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected casualty's one-creature payment");
    };
    assert!(choices.contains(&silverquill));
    // Paying with the grant source removes its grant before the cast completes.
    runner
        .act(GameAction::SelectCards {
            cards: vec![silverquill],
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Printed,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &fodder, 1, 2, &fodder);

    assert_cast_with_triggers(&runner, spell, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Casualty, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 2);
    for id in [silverquill, fodder[0], fodder[1]] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
}

/// CR 601.2h: Silverquill is the only creature, and its Casualty reservation
/// leaves Plumb's printed cost unpayable.
#[test]
fn plumb_skips_printed_sacrifice_when_casualty_reserves_the_only_creature() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let silverquill = scenario
        .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
        .id();
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Casualty,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &[silverquill], 1, 1, &[silverquill]);

    // CR 601.2h + CR 601.2i: the printed sacrifice is never offered once Casualty reserves the
    // only creature. Sacrificing Silverquill also removes the casualty grant before the spell
    // becomes cast, so no casualty copy triggers either.
    assert_cast(&runner, spell);
    assert_paid(&runner, spell, AdditionalCostOrigin::Casualty, 1);
    assert_eq!(runner.state().objects[&silverquill].zone, Zone::Graveyard);
}

/// CR 601.2i + CR 702.153a: Casualty triggers when the spell is cast after its own cost was paid.
/// Plumb the Forbidden's Oracle text ties its copy count to its printed sacrifice cost.
#[test]
fn plumb_copies_follow_only_the_printed_payment_when_casualty_is_also_paid() {
    for printed_paid in [0, 2] {
        let mut scenario = GameScenario::new();
        let spell = plumb_with_mana(&mut scenario);
        let silverquill = scenario
            .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
            .id();
        let fodder = add_fodder(&mut scenario);
        let casualty_fodder = scenario.add_creature(P0, "Casualty fodder", 1, 1).id();
        fill_library(&mut scenario, 5);
        let mut runner = scenario.build();
        let life = runner.life(P0);

        cast(&mut runner, spell);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                origin: AdditionalCostOrigin::Casualty,
                ..
            }
        ));
        elect_optional_cost(&mut runner);
        pay_sacrifice(
            &mut runner,
            &[silverquill, fodder[0], fodder[1], casualty_fodder],
            1,
            1,
            &[casualty_fodder],
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                origin: AdditionalCostOrigin::Printed,
                ..
            }
        ));
        if printed_paid == 0 {
            runner
                .act(GameAction::DecideOptionalCost { index: 1 })
                .expect("decline Plumb's cost after paying Casualty");
        } else {
            elect_optional_cost(&mut runner);
            pay_sacrifice(
                &mut runner,
                &[silverquill, fodder[0], fodder[1]],
                1,
                3,
                &fodder,
            );
            order_triggers(&mut runner, 2);
        }
        let trigger_count = 1 + usize::from(printed_paid != 0);
        assert_cast_with_triggers(&runner, spell, trigger_count);
        assert_paid(&runner, spell, AdditionalCostOrigin::Casualty, 1);
        let mut copy_counts = Vec::new();
        for _ in 0..trigger_count {
            let stack = &runner.state().stack;
            let StackEntryKind::TriggeredAbility { description, .. } = &stack.back().unwrap().kind
            else {
                panic!("expected a copy trigger");
            };
            let expected = if description.as_deref() == Some("Casualty") {
                1
            } else {
                printed_paid
            };
            let remaining = stack.len() - 1;
            resolve_one(&mut runner);
            assert_eq!(runner.state().stack.len(), remaining + expected);
            copy_counts.push(expected);
            for _ in 0..expected {
                resolve_one(&mut runner);
            }
        }
        copy_counts.sort_unstable();
        assert_eq!(
            copy_counts,
            if printed_paid == 0 {
                vec![1]
            } else {
                vec![1, 2]
            }
        );
        assert_cast(&runner, spell);
        resolve_one(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.life(P0), life - 2 - printed_paid as i32);
        assert_eq!(runner.state().players[0].library.len(), 3 - printed_paid);
    }
}

/// CR 113.7a + CR 608.2h + CR 707.10: the trigger copies the paid-for spell
/// from its last known information after Counterspell removes the original.
#[test]
fn plumb_makes_its_paid_copies_after_the_original_is_countered() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let counterspell = scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, "Counter target spell.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let fodder = add_fodder(&mut scenario);
    fill_library(&mut scenario, 3);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    cast(&mut runner, spell);
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &fodder, 1, 2, &fodder);
    assert_cast_with_triggers(&runner, spell, 1);
    let trigger = runner.state().stack.back().unwrap().id;
    runner.act(GameAction::PassPriority).expect("pass to P1");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    cast(&mut runner, counterspell);
    let counter = runner.state().stack.back().unwrap();
    assert_eq!(counter.id, counterspell);
    assert_eq!(
        counter.ability().unwrap().targets,
        [TargetRef::Object(spell)]
    );
    resolve_one(&mut runner);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().id, trigger);
    resolve_one(&mut runner);
    assert_eq!(runner.state().stack.len(), 2);
    for _ in 0..2 {
        resolve_one(&mut runner);
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.life(P0), life - 2);
    assert_eq!(runner.state().players[0].library.len(), 1);
}

const ARCHMAGE_EMERITUS: &str =
    "Magecraft — Whenever you cast or copy an instant or sorcery spell, draw a card.";

#[test]
fn plumb_triggers_magecraft_for_the_cast_and_each_copy_only_for_survivors() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let archmage = scenario
        .add_creature_from_oracle(P0, "Archmage Emeritus", 2, 2, ARCHMAGE_EMERITUS)
        .id();
    let sacrificed_archmage = scenario
        .add_creature_from_oracle(P0, "Archmage Emeritus", 2, 2, ARCHMAGE_EMERITUS)
        .id();
    let fodder = scenario.add_creature(P0, "Fodder", 2, 2).id();
    fill_library(&mut scenario, 8);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    cast(&mut runner, spell);
    elect_optional_cost(&mut runner);
    pay_sacrifice(
        &mut runner,
        &[archmage, sacrificed_archmage, fodder],
        1,
        3,
        &[sacrificed_archmage, fodder],
    );
    order_triggers(&mut runner, 2);
    assert_cast_with_triggers(&runner, spell, 2);
    assert_eq!(
        runner.state().objects[&sacrificed_archmage].zone,
        Zone::Graveyard
    );
    let mut cast_triggers = 0;
    let mut copy_triggers = 0;
    for _ in 0..7 {
        let Some(entry) = runner.state().stack.back() else {
            break;
        };
        assert_ne!(entry.source_id, sacrificed_archmage);
        let magecraft = entry.source_id == archmage;
        if magecraft {
            match &entry.kind {
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::SpellCast { object_id, .. }),
                    ..
                } => {
                    assert_eq!(*object_id, spell);
                    cast_triggers += 1;
                }
                StackEntryKind::TriggeredAbility {
                    trigger_event: Some(GameEvent::SpellCopied { .. }),
                    ..
                } => copy_triggers += 1,
                other => panic!("unexpected magecraft trigger: {other:?}"),
            }
        }
        let before = runner.state().players[0].library.len();
        resolve_one(&mut runner);
        if magecraft {
            assert_eq!(runner.state().players[0].library.len(), before - 1);
        }
        if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
            order_triggers(&mut runner, 2);
        }
    }
    // CR 601.2i + CR 707.10: magecraft sees one spell cast and two spell copies.
    assert!(runner.state().stack.is_empty());
    assert_eq!((cast_triggers, copy_triggers), (1, 2));
    assert_eq!(runner.life(P0), life - 3);
    assert_eq!(runner.state().players[0].library.len(), 2);
}

fn add_zur_and_rest_in_peace(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    scenario.with_mana_pool(
        P0,
        [ManaType::White, ManaType::Colorless]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let zur = scenario
        .add_creature_from_oracle(P0, "Zur, Eternal Schemer", 1, 4, ZUR)
        .id();
    let rest = scenario
        .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    (zur, rest)
}

fn animate_rest_in_peace(runner: &mut GameRunner, zur: ObjectId, rest: ObjectId) {
    let outcome = runner.activate(zur, 0).target_object(rest).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().objects[&rest]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
}

/// CR 400.6 + CR 614.1: Rest in Peace still affects both moves in the
/// sacrifice payment, even when selected first.
#[test]
fn plumb_consults_rest_in_peace_for_both_sacrifices_in_either_order() {
    for rest_first in [true, false] {
        let mut scenario = GameScenario::new();
        let spell = plumb_with_mana(&mut scenario);
        let (zur, rest) = add_zur_and_rest_in_peace(&mut scenario);
        let mut runner = scenario.build();
        animate_rest_in_peace(&mut runner, zur, rest);

        cast(&mut runner, spell);
        elect_optional_cost(&mut runner);
        let chosen = if rest_first { [rest, zur] } else { [zur, rest] };
        pay_sacrifice(&mut runner, &[rest, zur], 1, 2, &chosen);

        assert_cast_with_triggers(&runner, spell, 1);
        assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 2);
        for id in chosen {
            assert_eq!(
                runner.state().objects[&id].zone,
                Zone::Exile,
                "selection order: {chosen:?}"
            );
        }
        // CR 707.10: the trigger puts exactly two spell copies above Plumb.
        resolve_one(&mut runner);
        let stack = &runner.state().stack;
        assert_eq!(stack.len(), 3);
        assert_eq!(stack.front().unwrap().id, spell);
        assert!(stack.iter().skip(1).all(|entry| matches!(
            entry.kind,
            StackEntryKind::Spell { .. }
        ) && runner.state().objects[&entry.id]
            .copied_from_zone
            .is_some()));
    }
}

/// CR 601.2h + CR 614.1: The earlier Casualty payment removes Rest in
/// Peace before the printed sacrifice is checked for replacements.
#[test]
fn plumb_rechecks_replacements_between_casualty_and_printed_sacrifice() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let (zur, rest) = add_zur_and_rest_in_peace(&mut scenario);
    let silverquill = scenario
        .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
        .id();
    fill_library(&mut scenario, 4);
    let mut runner = scenario.build();
    animate_rest_in_peace(&mut runner, zur, rest);

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Casualty,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &[zur, rest, silverquill], 1, 1, &[rest]);

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Printed,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &[zur, silverquill], 1, 2, &[zur]);
    order_triggers(&mut runner, 2);

    assert_cast_with_triggers(&runner, spell, 2);
    assert_paid(&runner, spell, AdditionalCostOrigin::Casualty, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 1);
    for (id, zone) in [
        (rest, Zone::Exile),
        (zur, Zone::Graveyard),
        (silverquill, Zone::Battlefield),
    ] {
        assert_eq!(runner.state().objects[&id].zone, zone);
    }

    let mut trigger_descriptions = Vec::new();
    for _ in 0..2 {
        let stack = &runner.state().stack;
        let StackEntryKind::TriggeredAbility { description, .. } = &stack.back().unwrap().kind
        else {
            panic!("expected a copy trigger");
        };
        trigger_descriptions.push(description.clone());
        let before = stack.len();
        resolve_one(&mut runner);
        let stack = &runner.state().stack;
        assert_eq!(stack.len(), before);
        let copy = stack.back().unwrap();
        assert!(matches!(copy.kind, StackEntryKind::Spell { .. }));
        assert!(runner.state().objects[&copy.id].copied_from_zone.is_some());
        resolve_one(&mut runner);
    }
    assert_eq!(
        trigger_descriptions
            .iter()
            .filter(|description| description.as_deref() == Some("Casualty"))
            .count(),
        1,
    );
    assert_cast(&runner, spell);
}

fn prepare_import(
    saved: serde_json::Value,
) -> Result<PreparedPersistedGameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(saved)
        .expect("save decodes before checked restore")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
}

/// CR 603.10a: Cutthroat sees Silverquill's death before it dies paying
/// the second Casualty cost.
#[test]
fn cutthroat_observes_both_casualty_payments() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "A Little Chat", true, A_LITTLE_CHAT)
        .from_oracle_text_with_keywords(&["Casualty"], A_LITTLE_CHAT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let silverquill = scenario
        .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
        .id();
    let cutthroat = scenario
        .add_creature_from_oracle(P0, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
        .id();
    let mut runner = scenario.build();
    let (own_life, opponent_life) = (runner.life(P0), runner.life(P1));

    cast(&mut runner, spell);
    for (eligible, selected) in [
        (&[silverquill, cutthroat][..], silverquill),
        (&[cutthroat][..], cutthroat),
    ] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                player: P0,
                origin: AdditionalCostOrigin::Casualty,
                ..
            }
        ));
        elect_optional_cost(&mut runner);
        pay_sacrifice(&mut runner, eligible, 1, 1, &[selected]);
    }
    for id in [silverquill, cutthroat] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }

    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &runner.state().waiting_for
    else {
        panic!("expected to order the death and Casualty triggers");
    };
    let count = triggers.len();
    // Resolve the drain triggers while A Little Chat and its copy trigger wait.
    let mut order: Vec<_> = (0..count).collect();
    order.sort_by_key(|&index| triggers[index].source_id == cutthroat);
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("put Cutthroat's triggers on top");
    assert_cast_with_triggers(&runner, spell, count);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == cutthroat)
            .count(),
        2
    );
    for _ in 0..2 {
        assert_eq!(runner.state().stack.back().unwrap().source_id, cutthroat);
        resolve_one(&mut runner);
    }
    assert_eq!(runner.life(P0), own_life + 2);
    assert_eq!(runner.life(P1), opponent_life - 2);
    assert_cast_with_triggers(&runner, spell, count - 2);
}

/// CR 603.10a: Restore the look-back group for the two creatures sacrificed
/// to Torgaar, including Cutthroat's view of the other creature's death.
#[test]
fn legacy_unkeyed_torgaar_payment_preserves_both_cutthroat_triggers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_creature_to_hand_from_oracle(P0, "Torgaar, Famine Incarnate", 7, 6, TORGAAR)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 6,
        })
        .id();
    let swamps: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
        .collect();
    let cutthroat = scenario
        .add_creature_from_oracle(P0, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let chosen = [cutthroat, bears];
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("declare Torgaar");
    elect_optional_cost(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue {
            player: P0,
            min: 0,
            max: 2,
            ..
        }
    ));
    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("choose to sacrifice two creatures");
    pay_sacrifice(&mut runner, &chosen, 2, 2, &chosen);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let entries = saved["state"]["pending_cast"]["deferred_sacrificed_permanents"]
        .as_array_mut()
        .expect("the pending cast retains deferred selections");
    assert_eq!(entries.len(), 2);
    for (entry, id) in entries.iter_mut().zip(chosen) {
        assert_eq!(entry["object_id"], serde_json::to_value(id).unwrap());
        // v0.139.0 stored Selected entries without payment keys.
        *entry = serde_json::json!({
            "type": "Selected",
            "object_id": entry["object_id"],
            "filter": entry["filter"],
        });
    }
    let restored = prepare_import(saved)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    let mut runner = GameRunner::from_state(restored);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    for id in chosen {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    let (own_life, opponent_life) = (runner.life(P0), runner.life(P1));
    for swamp in swamps.into_iter().take(4) {
        let (_, _, grouped) = legal_actions_full(runner.state());
        let tap = grouped[&swamp]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the restored mana prompt offers the untapped Swamp");
        runner.act(tap.clone()).expect("tap Swamp");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("commit Torgaar's payment");
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        order_triggers(&mut runner, 2);
    }
    for id in chosen {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_cast_with_triggers(&runner, spell, 2);
    for _ in 0..2 {
        assert_eq!(runner.state().stack.back().unwrap().source_id, cutthroat);
        resolve_one(&mut runner);
    }
    assert_eq!(runner.life(P0), own_life + 2);
    assert_eq!(runner.life(P1), opponent_life - 2);
    assert_cast(&runner, spell);
}

/// CR 702.153b + CR 614.4: The first Casualty payment removes Rest in Peace
/// before the second Casualty consults replacements for Zur.
#[test]
fn legacy_unkeyed_casualty_payments_consult_and_deliver_separately() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let islands = [
        scenario.add_basic_land(P0, ManaColor::Blue),
        scenario.add_basic_land(P0, ManaColor::Blue),
    ];
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "A Little Chat", true, A_LITTLE_CHAT)
        .from_oracle_text_with_keywords(&["Casualty"], A_LITTLE_CHAT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let (zur, rest) = add_zur_and_rest_in_peace(&mut scenario);
    let silverquill = scenario
        .add_creature_from_oracle(P0, "Silverquill, the Disputant", 4, 4, SILVERQUILL)
        .id();
    let mut runner = scenario.build();
    animate_rest_in_peace(&mut runner, zur, rest);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("declare A Little Chat");

    for (eligible, selected) in [
        (vec![zur, rest, silverquill], rest),
        (vec![zur, silverquill], zur),
    ] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice {
                origin: AdditionalCostOrigin::Casualty,
                ..
            }
        ));
        elect_optional_cost(&mut runner);
        pay_sacrifice(&mut runner, &eligible, 1, 1, &[selected]);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    for id in [rest, zur] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let entries = saved["state"]["pending_cast"]["deferred_sacrificed_permanents"]
        .as_array_mut()
        .expect("the pending cast retains deferred selections");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["filter"], entries[1]["filter"]);
    assert_ne!(entries[0]["instance"], entries[1]["instance"]);
    for (entry, id) in entries.iter_mut().zip([rest, zur]) {
        assert_eq!(entry["object_id"], serde_json::to_value(id).unwrap());
        // The v0.139.0 Selected variant contains exactly these fields.
        *entry = serde_json::json!({
            "type": "Selected",
            "object_id": entry["object_id"],
            "filter": entry["filter"],
        });
    }
    let restored = prepare_import(saved)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    let mut runner = GameRunner::from_state(restored);
    for island in islands {
        let (_, _, grouped) = legal_actions_full(runner.state());
        let tap = grouped[&island]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the restored mana prompt offers the untapped Island");
        runner.act(tap.clone()).expect("tap Island");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("commit payment");
    order_triggers(&mut runner, 2);
    assert_cast_with_triggers(&runner, spell, 2);
    assert_eq!(runner.state().objects[&rest].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&zur].zone, Zone::Graveyard);
}

#[test]
fn plumb_payment_count_survives_replacement_pause_and_restore() {
    let mut scenario = GameScenario::new();
    let spell = plumb_with_mana(&mut scenario);
    let rest = scenario
        .add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
        .id();
    let leyline = scenario
        .add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID)
        .id();
    let fodder = add_fodder(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &fodder, 1, 2, &fodder);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));

    for (index, replacement) in [rest, leyline].into_iter().enumerate() {
        for id in fodder {
            assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        }
        if index == 1 {
            let saved =
                serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
            for corruption in [
                "range",
                "payment index",
                "completed payment index",
                "consult cursor",
                "delivery queue",
                "missing approved delivery",
                "null approved delivery",
                "rewound consult cursor",
            ] {
                let mut malformed = saved.clone();
                let resume =
                    &mut malformed["state"]["pending_cost_move_resume"]["SacrificeForCost"];
                let count = resume["chosen"].as_array().unwrap().len();
                let batch = &mut resume["completion"]["batch"];
                match corruption {
                    "range" => batch["payments"][0]["end"] = (count + 1).into(),
                    "payment index" | "completed payment index" => {
                        let payments = batch["payments"].as_array().unwrap().len();
                        let index = payments + usize::from(corruption == "payment index");
                        batch["payment_index"] = index.into();
                    }
                    "consult cursor" => resume["paused_at_index"] = count.into(),
                    "delivery queue" => {
                        let deliveries = batch["deliveries"].as_array_mut().unwrap();
                        assert_eq!(deliveries.len(), 1);
                        deliveries.push(deliveries[0].clone());
                    }
                    "null approved delivery" => {
                        let delivery = &mut batch["deliveries"][0];
                        assert!(delivery.is_object());
                        *delivery = serde_json::Value::Null;
                    }
                    "missing approved delivery" | "rewound consult cursor" => {
                        let deliveries = batch["deliveries"].as_array_mut().unwrap();
                        assert_eq!(deliveries.len(), 1);
                        assert!(deliveries[0].is_object());
                        deliveries.clear();
                        if corruption == "rewound consult cursor" {
                            assert_eq!(resume["paused_at_index"].as_u64(), Some(1));
                            resume["paused_at_index"] = 0.into();
                        }
                    }
                    _ => unreachable!(),
                }
                assert!(
                    matches!(
                        prepare_import(malformed),
                        Err(PersistedRestoreError::InvalidSpellSacrificeBatch(_))
                    ),
                    "checked import accepted an invalid {corruption}"
                );
            }
            let restored = prepare_import(saved)
                .unwrap()
                .finalize_after_rehydration(|_| Ok(()))
                .unwrap();
            runner = GameRunner::from_state(restored);
        }
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected an ordering choice for each sacrifice");
        };
        assert_eq!(candidates.len(), 2);
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == replacement)
            .unwrap();
        runner.act(GameAction::ChooseReplacement { index }).unwrap();
    }

    assert_cast_with_triggers(&runner, spell, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 2);
    for id in fodder {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
}

#[test]
fn linked_sacrifice_is_offered_once_when_a_spell_has_targets() {
    // Plumb is the printed ranged reflexive cost and has no target. Cut Your
    // Losses is the nearest targeted analogue and uses a Casualty keyword.
    // Combine their printed clauses to exercise the linked printed-cost
    // declaration before target selection and check that it is offered once.
    let text = PLUMB.replace(
        "You draw a card and lose 1 life.",
        "Target player mills half their library, rounded down.",
    );
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Targeted sacrifice fixture", true, &text)
        .with_mana_cost(ManaCost::zero())
        .id();
    let fodder = add_fodder(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice {
            origin: AdditionalCostOrigin::Printed,
            ..
        }
    ));
    elect_optional_cost(&mut runner);
    pay_sacrifice(&mut runner, &fodder, 1, 2, &fodder[..1]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .unwrap();

    assert_cast_with_triggers(&runner, spell, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 1);
}

#[test]
fn legacy_additional_cost_quantity_and_payment_decode_as_elections() {
    let json = serde_json::json!({
        "type": "AdditionalCostPaymentCountFor", "origin": "Replicate", "origin_ordinal": 0
    });
    let qty: QuantityRef = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        qty,
        QuantityRef::AdditionalCostPaymentCountFor {
            origin: AdditionalCostOrigin::Replicate,
            origin_ordinal: Some(0),
            measure: AdditionalCostPaymentMeasure::Elections,
        }
    );
    assert_eq!(serde_json::to_value(qty).unwrap(), json);

    let json = serde_json::json!({ "origin": "Replicate", "count": 3 });
    let payment: AdditionalCostInstancePayment = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(
        payment,
        AdditionalCostInstancePayment::new(AdditionalCostOrigin::Replicate, 3)
    );
    assert_eq!(serde_json::to_value(payment).unwrap(), json);
}
