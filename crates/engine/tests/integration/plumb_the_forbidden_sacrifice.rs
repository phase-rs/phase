use engine::ai_support::legal_actions_full;
use engine::game::engine::EngineError;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::take_cost_snapshot;
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AdditionalCostInstancePayment, AdditionalCostOrigin, AdditionalCostPaymentMeasure,
    QuantityExpr, QuantityRef, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, ManaChoice, PayCostKind, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, PreparedPersistedGameState, ShardChoice, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{battlefield_departures, shared_card_db};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const PLUMB: &str = "As an additional cost to cast this spell, you may sacrifice one or more creatures. When you do, copy this spell for each creature sacrificed this way.\nYou draw a card and lose 1 life.";
const TORGAAR: &str = "As an additional cost to cast this spell, you may sacrifice any number of creatures. This spell costs {2} less to cast for each creature sacrificed this way.\nWhen Torgaar enters, up to one target player's life total becomes half their starting life total, rounded down.";
const ELIMINATE: &str =
    "As an additional cost to cast this spell, sacrifice X creatures.\nDestroy X target creatures.";
const CUT_YOUR_LOSSES: &str = "Casualty 2 (As you cast this spell, you may sacrifice a creature with power 2 or greater. When you do, copy this spell and you may choose a new target for the copy.)\nTarget player mills half their library, rounded down.";
const JUNIPER_ORDER_ADVOCATE: &str =
    "As long as this creature is untapped, green creatures you control get +1/+1.";
const RAIDING_SCHEMES: &str = "Each noncreature spell you cast has conspire. (As you cast a noncreature spell, you may tap two untapped creatures you control that share a color with it. When you do, copy it and you may choose new targets for the copy. A copy of a permanent spell becomes a token.)";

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
) -> Vec<GameEvent> {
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
        .expect("pay the sacrifice cost")
        .events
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

fn add_mana(runner: &mut GameRunner, mana: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(mana, ObjectId(0), false, vec![]);
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }
}

/// The object whose event waits for a choice.
fn waits_for(runner: &GameRunner) -> Option<ObjectId> {
    let pending = runner.state().pending_replacement.as_ref()?;
    pending.proposed.affected_object_id()
}

/// CR 616.1: `player` applies the effect of `source` to the event that waits for a choice.
fn choose_replacement(runner: &mut GameRunner, player: PlayerId, source: &str) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice {
        player: chooser,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, player);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_name == source)
        .expect("the effect is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the payment goes on after the choice")
        .events
}

/// P0 controls Anhelo, the Painter ("The first instant or sorcery spell you cast each
/// turn has casualty 2.") and Sower of Temptation ("When this creature enters, gain
/// control of target creature for as long as this creature remains on the
/// battlefield."), which took P1's Grizzly Bears. Returns Anhelo, Sower, the Bears and
/// the card `spell` in P0's hand.
fn sower_took_the_bears(spell: &str) -> (GameRunner, [ObjectId; 4]) {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let anhelo = scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let sower = scenario.add_real_card(P0, "Sower of Temptation", Zone::Hand, db);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 4);
    runner.cast(sower).target_object(bears).resolve();
    assert_eq!(runner.state().objects[&bears].controller, P0);
    (runner, [anhelo, sower, bears, spell])
}

/// CR 601.2h + CR 701.21a: P0 names Sower of Temptation for casualty and the Bears it
/// took for Village Rites ("As an additional cost to cast this spell, sacrifice a
/// creature."). A player can sacrifice only what they control, and P1 controls the Bears
/// again once Sower has left, so the Bears leave first.
#[test]
fn a_creature_taken_by_sower_is_sacrificed_before_sower() {
    let (mut runner, [_, sower, bears, rites]) = sower_took_the_bears("Village Rites");
    add_mana(&mut runner, ManaType::Black, 1);
    let cast = runner
        .cast(rites)
        .accept_optional()
        .sacrifice_with(&[sower, bears])
        .commit();
    assert_eq!(battlefield_departures(cast.events()), [bears, sower]);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_cast_with_triggers(&runner, rites, 1);
}

/// CR 610.3 + CR 601.2h: Banisher Priest ("When this creature enters, exile target creature
/// an opponent controls until this creature leaves the battlefield.") holds P1's Angel of
/// Jubilation ("Players can't pay life or sacrifice creatures to cast spells or activate
/// abilities."). The Angel returns as soon as Priest has left, so the Bears that P0 names for
/// Village Rites leave before Priest, which P0 names for casualty.
#[test]
fn a_creature_is_sacrificed_before_the_priest_that_holds_angel_of_jubilation() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let priest = scenario.add_real_card(P0, "Banisher Priest", Zone::Hand, db);
    let rites = scenario.add_real_card(P0, "Village Rites", Zone::Hand, db);
    let angel = scenario.add_real_card(P1, "Angel of Jubilation", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::White, 3);
    runner.cast(priest).target_object(angel).resolve();
    assert_eq!(runner.state().objects[&angel].zone, Zone::Exile);

    add_mana(&mut runner, ManaType::Black, 1);
    let cast = runner
        .cast(rites)
        .accept_optional()
        .sacrifice_with(&[priest, bears])
        .commit();
    assert_eq!(battlefield_departures(cast.events()), [bears, priest]);
    assert_eq!(runner.state().objects[&angel].zone, Zone::Battlefield);
    assert_cast_with_triggers(&runner, rites, 1);
}

/// CR 601.2h: Kaervek's Spite ("As an additional cost to cast this spell, sacrifice all permanents
/// you control and discard your hand.") would take Sower too, so casualty, which P0 pays with
/// Sower, is paid first. P1 controls the Bears again then, and P0 sacrifices only Anhelo.
#[test]
fn kaerveks_spite_does_not_take_the_creature_that_sower_gave_back() {
    let (mut runner, [anhelo, sower, bears, spite]) = sower_took_the_bears("Kaervek's Spite");
    add_mana(&mut runner, ManaType::Black, 3);
    let cast = runner
        .cast(spite)
        .accept_optional()
        .sacrifice_with(&[sower])
        .target_player(P1)
        .commit();
    assert_eq!(battlefield_departures(cast.events()), [sower, anhelo]);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bears].controller, P1);
}

/// CR 601.2h: P1's Sower of Temptation took P0's Bears, and then P0's own Sower took P1's, which
/// P0 names for casualty, so the Bears come back during the payment. The permanents that Kaervek's
/// Spite asks for and records have to be exactly those that leave. Replacement choices change
/// nothing. With P1's Rest in Peace and P0's Leyline of the Void, P0 chooses what exiles P1's
/// Sower, so the game waits before the Bears come back. With P1's Leyline, P0 chooses for each
/// permanent that P0 owns.
#[test]
fn kaerveks_spite_records_exactly_the_permanents_that_leave() {
    let db = shared_card_db().expect("fixture database");
    for leyline_controller in [None, Some(P0), Some(P1)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let anhelo = scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let [sower, taken_sower] = [P0, P1]
            .map(|owner| scenario.add_real_card(owner, "Sower of Temptation", Zone::Hand, db));
        let spite = scenario.add_real_card(P0, "Kaervek's Spite", Zone::Hand, db);
        for _ in 0..4 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        if let Some(controller) = leyline_controller {
            scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
            scenario.add_real_card(controller, "Leyline of the Void", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        add_mana(&mut runner, ManaType::Blue, 4);
        for (player, sower, target) in [(P1, taken_sower, bears), (P0, sower, taken_sower)] {
            let state = runner.state_mut();
            state.active_player = player;
            state.priority_player = player;
            state.waiting_for = WaitingFor::Priority { player };
            runner.cast(sower).target_object(target).resolve();
            assert_eq!(runner.state().objects[&target].controller, player);
        }

        add_mana(&mut runner, ManaType::Black, 3);
        cast(&mut runner, spite);
        elect_optional_cost(&mut runner);
        let eligible = [sower, taken_sower];
        let mut events = pay_sacrifice(&mut runner, &eligible, 1, 1, &[taken_sower]);
        let target = Some(TargetRef::Player(P1));
        let chosen = runner.act(GameAction::ChooseTarget { target });
        events.extend(chosen.expect("P0 targets P1").events);
        // P0 arranges its own cards for the graveyard (CR 404.3).
        let WaitingFor::PayCost { choices, .. } = runner.state().waiting_for.clone() else {
            panic!("P0 arranges the permanents that Kaervek's Spite asks for");
        };
        assert!(choices.contains(&anhelo) && choices.contains(&sower));
        let count = choices.len();
        events.extend(pay_sacrifice(&mut runner, &choices, count, count, &choices));
        let chosen_for = match leyline_controller {
            None => vec![],
            Some(P0) => vec![taken_sower],
            Some(_) => choices.clone(),
        };
        for permanent in chosen_for {
            assert_eq!(waits_for(&runner), Some(permanent));
            let zone = runner.state().objects[&permanent].zone;
            assert_eq!(zone, Zone::Battlefield);
            events.extend(choose_replacement(&mut runner, P0, "Rest in Peace"));
        }

        let asked_for = [&[taken_sower], &choices[..]].concat();
        assert_eq!(battlefield_departures(&events), asked_for);
        let state = runner.state();
        assert_eq!(state.objects[&bears].controller, P0, "the Bears came back");
        assert_eq!(state.sacrificed_permanents_this_turn.len(), asked_for.len());
        let spell = state.stack.front().and_then(|entry| entry.ability());
        let recorded = &spell.expect("Spite is on the stack").cost_paid_objects;
        let recorded: Vec<_> = recorded.iter().map(|paid| paid.object_id()).collect();
        assert_eq!(recorded, asked_for);
    }
}

/// CR 601.2h + CR 614.6: P0 sacrifices Hill Giant for casualty. Kalitas ("If a nontoken creature
/// an opponent controls would die, instead exile that card and create a 2/2 black Zombie creature
/// token.") makes a Zombie from it, and P0 gets the Zombie because Crafty Cutpurse entered this
/// turn ("When this creature enters, each token that would be created under an opponent's control
/// this turn is created under your control instead."). Kaervek's Spite is still cast, and the
/// creatures that P0 had before leave after Hill Giant.
#[test]
fn kaerveks_spite_is_cast_when_casualty_gives_its_player_a_zombie() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let anhelo = scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let cutpurse = scenario.add_real_card(P0, "Crafty Cutpurse", Zone::Hand, db);
    let spite = scenario.add_real_card(P0, "Kaervek's Spite", Zone::Hand, db);
    scenario.add_real_card(P1, "Kalitas, Traitor of Ghet", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 4);
    runner.cast(cutpurse).resolve();

    add_mana(&mut runner, ManaType::Black, 3);
    cast(&mut runner, spite);
    elect_optional_cost(&mut runner);
    let (actions, _, _) = legal_actions_full(runner.state());
    assert!(actions.contains(&GameAction::SelectCards { cards: vec![giant] }));
    runner
        .act(GameAction::CancelCast)
        .expect("P0 takes Kaervek's Spite back");

    let cast = runner
        .cast(spite)
        .accept_optional()
        .sacrifice_with(&[giant, anhelo, bears, cutpurse])
        .target_player(P1)
        .commit();
    let departures = battlefield_departures(cast.events());
    assert_eq!(departures[..4], [giant, anhelo, bears, cutpurse]);
    let zombie = cast.events().iter().find_map(|event| match event {
        GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
        _ => None,
    });
    let zombie = zombie.expect("Kalitas makes a Zombie");
    assert_eq!(runner.state().objects[&zombie].controller, P0);
}

/// CR 601.2h + CR 702.153a: casualty 2 asks for "a creature with power 2 or greater".
/// Join the Maestros has it, and Anhelo, the Painter gives it to the spell again.
/// Mogg Fanatic is 2/2 only while Goblin Chieftain ("Other Goblin creatures you control
/// get +1/+1 and have haste.") is on the battlefield, so Fanatic leaves first.
#[test]
fn a_creature_that_goblin_chieftain_pumps_is_sacrificed_before_chieftain() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let chieftain = scenario.add_real_card(P0, "Goblin Chieftain", Zone::Battlefield, db);
    let fanatic = scenario.add_real_card(P0, "Mogg Fanatic", Zone::Battlefield, db);
    let maestros = scenario.add_real_card(P0, "Join the Maestros", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Black, 5);

    cast(&mut runner, maestros);
    let mut events = Vec::new();
    for (eligible, named) in [
        (&[chieftain, fanatic][..], chieftain),
        (&[fanatic][..], fanatic),
    ] {
        elect_optional_cost(&mut runner);
        events.extend(pay_sacrifice(&mut runner, eligible, 1, 1, &[named]));
    }
    assert_eq!(battlefield_departures(&events), [fanatic, chieftain]);
}

/// CR 601.2h: a player pays costs in any order, so 2 life can be paid before or after two
/// sacrifices. With Righteous Valkyrie ("As long as you have at least 7 life more than your
/// starting life total, creatures you control get +2/+2."), P0 can sacrifice Memnite and then
/// Ornithopter before paying for Gut Shot. With Thraben Doomsayer ("Fateful hour — As long as you
/// have 5 or less life, other creatures you control get +2/+2."), P0 can pay for Join the Maestros
/// before sacrificing two Grand Architects, which are 1/3 with "Other blue creatures you control
/// get +1/+1."
#[test]
fn life_can_be_paid_before_or_after_two_sacrifices() {
    let db = shared_card_db().expect("fixture database");
    for (life, others, sacrificed, spell, mana) in [
        (
            27,
            ["Silverquill, the Disputant", "Righteous Valkyrie"],
            ["Memnite", "Ornithopter"],
            "Gut Shot",
            0,
        ),
        (
            7,
            ["K'rrik, Son of Yawgmoth", "Thraben Doomsayer"],
            ["Grand Architect", "Grand Architect"],
            "Join the Maestros",
            4,
        ),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, life);
        scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
        for name in others {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let named = sacrificed.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
        let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
        let mut runner = scenario.build();
        add_mana(&mut runner, ManaType::Colorless, mana);

        cast(&mut runner, spell);
        for creature in named {
            elect_optional_cost(&mut runner);
            runner
                .act(GameAction::SelectCards {
                    cards: vec![creature],
                })
                .expect("name the creature for casualty");
        }
        let mut events = Vec::new();
        loop {
            let action = match runner.state().waiting_for {
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                },
                WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
                WaitingFor::PhyrexianPayment { .. } => GameAction::SubmitPhyrexianChoices {
                    choices: vec![ShardChoice::PayLife],
                },
                _ => break,
            };
            events.extend(runner.act(action).expect("the cast goes on").events);
        }
        assert_eq!(battlefield_departures(&events), named);
        assert_eq!(runner.life(P0), life - 2);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    }
}

/// CR 601.2h + CR 702.78a: P0 may pay the sacrifices before tapping creatures for conspire, so
/// their order is settled on the board before those taps. Sower took P1's Llanowar Elves, which
/// are 2/2 only while Juniper Order Advocate is untapped. P0 names Sower for casualty 1 from
/// Silverquill and the Elves for casualty 2 from Anhelo, and taps Juniper for conspire. The
/// Elves leave first, because P1 controls them again once Sower has left.
#[test]
fn sacrifices_are_ordered_before_conspire_taps_a_creature() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let silverquill =
        scenario.add_real_card(P0, "Silverquill, the Disputant", Zone::Battlefield, db);
    let anhelo = scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let juniper = scenario
        .add_creature_from_oracle(P0, "Juniper Order Advocate", 1, 2, JUNIPER_ORDER_ADVOCATE)
        .with_color(vec![ManaColor::White])
        .id();
    scenario.add_enchantment_from_oracle(P0, "Raiding Schemes", RAIDING_SCHEMES);
    let sower = scenario.add_real_card(P0, "Sower of Temptation", Zone::Hand, db);
    let swords = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db);
    let elves = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 4);
    runner.cast(sower).target_object(elves).resolve();

    add_mana(&mut runner, ManaType::White, 1);
    cast(&mut runner, swords);
    let mut events = Vec::new();
    for (eligible, named) in [
        (&[silverquill, anhelo, juniper, sower, elves][..], sower),
        (&[silverquill, elves][..], elves),
    ] {
        elect_optional_cost(&mut runner);
        events.extend(pay_sacrifice(&mut runner, eligible, 1, 1, &[named]));
    }
    elect_optional_cost(&mut runner);
    for action in [
        GameAction::SelectCards {
            cards: vec![juniper, silverquill],
        },
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        },
    ] {
        events.extend(runner.act(action).expect("the cast goes on").events);
    }
    assert_eq!(battlefield_departures(&events), [elves, sower]);
    assert!(runner.state().objects[&juniper].tapped);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, .. }
    ));
}

/// CR 601.2h + CR 702.78a: P0 can tap two Grand Architects for conspire before sacrificing both
/// for casualty 2 from Anhelo and from Cut Your Losses. They are 1/3 with "Other blue creatures
/// you control get +1/+1." After the first has left, only Augusta, Dean of Order ("Other tapped
/// creatures you control get +1/+0.") keeps the second at power 2.
#[test]
fn creatures_can_be_tapped_for_conspire_before_they_are_sacrificed() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in ["Anhelo, the Painter", "Augusta, Dean of Order"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let architects =
        ["Grand Architect"; 2].map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
    scenario.add_enchantment_from_oracle(P0, "Raiding Schemes", RAIDING_SCHEMES);
    let losses = scenario
        .add_spell_to_hand_from_oracle(P0, "Cut Your Losses", false, CUT_YOUR_LOSSES)
        .from_oracle_text_with_keywords(&["Casualty"], CUT_YOUR_LOSSES)
        .with_color(vec![ManaColor::Blue])
        .id();
    let mut runner = scenario.build();

    cast(&mut runner, losses);
    let mut events = Vec::new();
    let [first, second] = architects;
    for cards in [vec![first], vec![second], vec![first, second]] {
        elect_optional_cost(&mut runner);
        let named = runner.act(GameAction::SelectCards { cards });
        events.extend(named.expect("name creatures for the cost").events);
    }
    let target = Some(TargetRef::Player(P1));
    let chosen = runner.act(GameAction::ChooseTarget { target });
    events.extend(chosen.expect("the cast goes on").events);
    assert_eq!(battlefield_departures(&events), architects);
}

/// CR 601.2h + CR 614.6: a sacrificed creature goes where a replacement effect puts it.
/// Tarmogoyf's "power is equal to the number of card types among cards in all graveyards",
/// which is 1 for P1's Forest, and Benalish Marshal ("Other creatures you control get
/// +1/+1.") makes it 2. P1's Leyline of the Void ("If a card would be put into an opponent's
/// graveyard from anywhere, exile it instead.") exiles the Marshal, so Tarmogoyf has power 1
/// after that and has to leave first.
#[test]
fn tarmogoyf_is_sacrificed_before_the_marshal_that_leyline_exiles() {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let anhelo = scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let marshal = scenario.add_real_card(P0, "Benalish Marshal", Zone::Battlefield, db);
    let tarmogoyf = scenario.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Forest", Zone::Graveyard, db);
    scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    let maestros = scenario.add_real_card(P0, "Join the Maestros", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Black, 5);

    cast(&mut runner, maestros);
    let mut events = Vec::new();
    for (eligible, named) in [
        (&[anhelo, marshal, tarmogoyf][..], marshal),
        (&[anhelo, tarmogoyf][..], tarmogoyf),
    ] {
        elect_optional_cost(&mut runner);
        events.extend(pay_sacrifice(&mut runner, eligible, 1, 1, &[named]));
    }
    assert_eq!(battlefield_departures(&events), [tarmogoyf, marshal]);
    assert_eq!(runner.state().objects[&marshal].zone, Zone::Exile);
}

/// P0 controls Anhelo, the Painter, `first` and Soulless One ("Soulless One's power and
/// toughness are each equal to the number of Zombies on the battlefield plus the number of
/// Zombie cards in all graveyards."), and P1 controls `p1_controls`. P0 casts Join the Maestros
/// and pays casualty 2 twice, first with `first` and then with Soulless One. Returns those two
/// and what happened.
fn casualty_with_soulless_one_named_second(
    first: &str,
    p1_controls: &[&str],
) -> (GameRunner, [ObjectId; 2], Vec<GameEvent>) {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    let named = [
        scenario.add_real_card(P0, first, Zone::Battlefield, db),
        scenario.add_real_card(P0, "Soulless One", Zone::Battlefield, db),
    ];
    for name in p1_controls {
        scenario.add_real_card(P1, name, Zone::Battlefield, db);
    }
    let maestros = scenario.add_real_card(P0, "Join the Maestros", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Black, 5);

    cast(&mut runner, maestros);
    let mut events = Vec::new();
    for eligible in [&named[..], &named[1..]] {
        elect_optional_cost(&mut runner);
        events.extend(pay_sacrifice(&mut runner, eligible, 1, 1, &eligible[..1]));
    }
    (runner, named, events)
}

/// CR 601.2h + CR 616.1: P0 chooses whether Kalitas ("If a nontoken creature an opponent controls
/// would die, instead exile that card and create a 2/2 black Zombie creature token.") or Leyline
/// of the Void ("If a card would be put into an opponent's graveyard from anywhere, exile it
/// instead.") exiles Walking Corpse, a 2/2 Zombie. Only Kalitas would leave a Zombie, so Soulless
/// One could be a 1/1 after that. It leaves before P0 knows, while the Corpse still counts.
#[test]
fn soulless_one_is_sacrificed_before_the_zombie_that_it_counts() {
    let exilers = ["Kalitas, Traitor of Ghet", "Leyline of the Void"];
    for chosen in exilers {
        let (mut runner, [corpse, soulless], mut events) =
            casualty_with_soulless_one_named_second("Walking Corpse", &exilers);
        for _ in 0..2 {
            events.extend(choose_replacement(&mut runner, P0, chosen));
        }
        assert_eq!(battlefield_departures(&events), [soulless, corpse]);
    }
}

/// CR 601.2h + CR 616.1: with two Soulless Ones, the second one has power 2 only if Kalitas made
/// a Zombie from the first one. Either P0 has to choose Kalitas instead of Leyline of the Void,
/// or P1 first has to choose which of Doubling Season and Peregrin Took applies to the token.
/// The payments can be legal, so the game doesn't refuse them.
#[test]
fn a_payment_that_depends_on_a_choice_is_not_refused() {
    let kalitas = "Kalitas, Traitor of Ghet";
    for (p1_controls, chooser, chosen) in [
        (&[kalitas, "Leyline of the Void"][..], P0, kalitas),
        (
            &[kalitas, "Doubling Season", "Peregrin Took"][..],
            P1,
            "Doubling Season",
        ),
    ] {
        let (mut runner, soulless, mut events) =
            casualty_with_soulless_one_named_second("Soulless One", p1_controls);
        events.extend(choose_replacement(&mut runner, chooser, chosen));
        while matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            events.extend(choose_replacement(&mut runner, chooser, chosen));
        }
        assert_eq!(battlefield_departures(&events), soulless);
    }
}

/// P0 casts Join the Maestros, which has casualty 2 four times, because P0 has three Anhelos with
/// Mirror Gallery (`The "legend rule" doesn't apply.`). P1 has `pairs` copies each of Rest in Peace
/// and Leyline of the Void, so P0 chooses what exiles each creature (CR 616.1).
fn maestros_with_four_casualties(pairs: usize) -> (GameScenario, ObjectId) {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Mirror Gallery", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Anhelo, the Painter", Zone::Battlefield, db);
    }
    for _ in 0..pairs {
        scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Leyline of the Void", Zone::Battlefield, db);
    }
    let maestros = scenario.add_real_card(P0, "Join the Maestros", Zone::Hand, db);
    (scenario, maestros)
}

/// P0 names one of `creatures` for each casualty of `maestros`. The last one starts the search for
/// an order of all four, which can project 512 boards. Each of them needs one copy of the game, and
/// another one if a card returns from exile.
fn name_four_casualties(
    runner: &mut GameRunner,
    maestros: ObjectId,
    creatures: [ObjectId; 4],
) -> Result<Vec<GameEvent>, EngineError> {
    add_mana(runner, ManaType::Black, 5);
    cast(runner, maestros);
    let before = take_cost_snapshot();
    let results = creatures.map(|creature| {
        elect_optional_cost(runner);
        let cards = vec![creature];
        runner.act(GameAction::SelectCards { cards })
    });
    let copies = take_cost_snapshot().since(before).state_copies;
    assert!((100..1_100).contains(&copies), "{copies}");
    let results = results.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(results
        .into_iter()
        .flat_map(|result| result.events)
        .collect())
}

/// CR 601.2h + CR 616.1: the search for an order of a spell's sacrifices projects a board for each
/// replacement effect that P0 can choose. No order keeps both Grand Architects, which are 1/3 with
/// "Other blue creatures you control get +1/+1.", at power 2, and the search for one stops before
/// it has tried them all. With four effects, the search for what can be sacrificed still finds that
/// the Bears have to leave before Sower of Temptation, which took them. With eight, the creatures
/// leave in the order in which P0 named them.
#[test]
fn exile_effects_do_not_multiply_the_search_for_an_order() {
    let db = shared_card_db().expect("fixture database");
    for pairs in [2, 4] {
        let (mut scenario, maestros) = maestros_with_four_casualties(pairs);
        let [first, second] =
            [(); 2].map(|_| scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db));
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let sower = scenario.add_real_card(P0, "Sower of Temptation", Zone::Hand, db);
        let mut runner = scenario.build();
        add_mana(&mut runner, ManaType::Blue, 4);
        runner.cast(sower).target_object(bears).resolve();

        let named = match pairs {
            2 => [first, second, sower, bears],
            _ => [first, second, bears, sower],
        };
        let mut events = name_four_casualties(&mut runner, maestros, named)
            .expect("the four creatures can pay in some order");
        for _ in 0..4 {
            events.extend(choose_replacement(&mut runner, P0, "Rest in Peace"));
        }
        let order = [first, second, bears, sower];
        assert_eq!(battlefield_departures(&events), order);
    }
}

/// CR 601.2h + CR 734.1: the search takes no longer for a cast that can't be paid. Two Banisher
/// Priests ("When this creature enters, exile target creature an opponent controls until this
/// creature leaves the battlefield.") hold P1's Angels of Jubilation ("Players can't pay life or
/// sacrifice creatures to cast spells or activate abilities."), so nothing can be sacrificed once
/// one Priest has left. With two effects, the search tries every order, and the last creature is
/// refused. With eight, it stops before that, so P0 still chooses what exiles the first Priest, and
/// then the cast is reversed.
#[test]
fn exile_effects_do_not_multiply_the_search_for_an_unpayable_cast() {
    let db = shared_card_db().expect("fixture database");
    for pairs in [1, 4] {
        let (mut scenario, maestros) = maestros_with_four_casualties(pairs);
        let priests =
            [(); 2].map(|_| scenario.add_real_card(P0, "Banisher Priest", Zone::Hand, db));
        let angels = [(); 2]
            .map(|_| scenario.add_real_card(P1, "Angel of Jubilation", Zone::Battlefield, db));
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let wurm = scenario.add_creature(P0, "Craw Wurm", 6, 4).id();
        let mut runner = scenario.build();
        for (priest, angel) in priests.into_iter().zip(angels) {
            add_mana(&mut runner, ManaType::White, 3);
            runner.cast(priest).target_object(angel).resolve();
        }

        let named = [priests[0], priests[1], giant, wurm];
        let result = name_four_casualties(&mut runner, maestros, named);
        if pairs == 1 {
            assert!(matches!(result, Err(EngineError::ActionNotAllowed(_))));
            runner
                .act(GameAction::CancelCast)
                .expect("P0 takes Join the Maestros back");
        } else {
            result.expect("the search stops before it has tried every order");
            choose_replacement(&mut runner, P0, "Rest in Peace");
        }
        let state = runner.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(state.stack.is_empty());
        assert_eq!(state.objects[&maestros].zone, Zone::Hand);
        for (ids, zone) in [(&named[..], Zone::Battlefield), (&angels, Zone::Exile)] {
            assert!(ids.iter().all(|id| state.objects[id].zone == zone));
        }
    }
}

/// P0 casts `spell`, which asks for two sacrifices with the casualty from Anhelo, the Painter, and
/// names Hill Giant and then P2's Bears, which P0 took with Sower of Temptation. P1 has Rest in
/// Peace. With another effect that exiles cards among the `permanents`, P0 chooses which one
/// applies (CR 616.1). To pay by hand, P0 uses the first source of mana. Returns the game at the
/// first of these choices or at the offer to assist, with the spell and the two creatures.
fn name_hill_giant_and_the_bears_of_p2(
    spell: &str,
    payment_mode: CastPaymentMode,
    permanents: &[(PlayerId, &str)],
) -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let db = shared_card_db().expect("fixture database");
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..10 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    for (player, name) in [(P0, "Anhelo, the Painter"), (P1, "Rest in Peace")]
        .iter()
        .chain(permanents)
    {
        scenario.add_real_card(*player, name, Zone::Battlefield, db);
    }
    let giant = scenario.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let [sower, forest, spell] = ["Sower of Temptation", "Forest", spell]
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db));
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Blue, 4);
    runner
        .cast(sower)
        .free_cast()
        .target_object(bears)
        .resolve();

    add_mana(&mut runner, ManaType::Red, 2);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        })
        .expect("P0 casts the spell");
    let mut sacrifices = [giant, bears].into_iter();
    loop {
        let action = match &runner.state().waiting_for {
            WaitingFor::AssistChoosePlayer { .. } | WaitingFor::ReplacementChoice { .. } => {
                return (runner, spell, [giant, bears]);
            }
            WaitingFor::TargetSelection { selection, .. } => GameAction::ChooseTarget {
                target: selection.current_legal_targets.first().cloned(),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::BlightChoice { creatures, .. } => GameAction::SelectCards {
                cards: vec![creatures[0]],
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            } => GameAction::SelectCards {
                cards: vec![forest],
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => GameAction::SelectCards {
                cards: vec![sacrifices.next().expect("two sacrifices")],
            },
            WaitingFor::ManaPayment { .. } => {
                let mut selections = activatable_mana_source_selections(runner.state(), P0);
                if selections.is_empty() {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("P0 pays with the mana in the pool");
                    continue;
                }
                let selection = selections.remove(0);
                let source = &runner.state().objects[&selection.source.object_id];
                if source.card_types.core_types.contains(&CoreType::Land) {
                    GameAction::TapLandForMana {
                        selection,
                        payment_mode,
                    }
                } else {
                    GameAction::ActivateManaSource { selection }
                }
            }
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("P0 pays");
    }
}

/// The players answer every choice and pass until the next turn begins. No creature attacks.
fn finish_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..60 {
        if runner.state().turn_number > turn {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            // The copy from casualty may keep the target of the spell.
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("the game goes on");
    }
    panic!("the turn doesn't end: {:?}", runner.state().waiting_for);
}

/// CR 616.1 + CR 734.1: before the first sacrifice, P0 already had to choose for another payment:
/// what exiles the card that is discarded for Thrill of Possibility, whether Winding Constrictor or
/// Vorinclex changes the counters for Cinder Strike first ("As an additional cost to cast this
/// spell, you may blight 1."), what exiles Lotus Petal, or whether Furnace of Rath or Torbran is
/// applied first to the damage of Overabundance ("Whenever a player taps a land for mana, that
/// player adds one mana of any type that land produced, and this enchantment deals 1 damage to the
/// player."). P2 concedes at the next choice, and the Bears leave. For Cinder Strike, the inverse of
/// the cast begins in the middle of the blight, so the cast isn't reversed, and the game goes on.
/// The other casts are reversed. The discard for Thrill of Possibility comes after the mana is
/// spent. The mana abilities of the Petal and the Swamp are over before the mana is spent, so they
/// stand: P0 has the black mana again, and the damage isn't dealt twice. When P0 taps the Swamp by
/// hand, P3 also concedes in between.
#[test]
fn a_cast_is_not_reversed_into_the_middle_of_another_payment() {
    use CastPaymentMode::{Auto, Manual};
    let leyline = (P1, "Leyline of the Void");
    let damage = [
        leyline,
        (P0, "Swamp"),
        (P1, "Overabundance"),
        (P1, "Furnace of Rath"),
        (P1, "Torbran, Thane of Red Fell"),
    ];
    for (name, payment_mode, permanents, first, black_mana) in [
        (
            "Thrill of Possibility",
            Auto,
            &[leyline, (P0, "Anhelo, the Painter"), (P0, "Mirror Gallery")][..],
            "Rest in Peace",
            Some(0),
        ),
        (
            "Cinder Strike",
            Auto,
            &[
                leyline,
                (P0, "Anhelo, the Painter"),
                (P0, "Mirror Gallery"),
                (P0, "Winding Constrictor"),
                (P1, "Vorinclex, Monstrous Raider"),
            ],
            "Winding Constrictor",
            None,
        ),
        (
            "Village Rites",
            Auto,
            &[leyline, (P0, "Lotus Petal")],
            "Rest in Peace",
            Some(1),
        ),
        ("Village Rites", Auto, &damage, "Furnace of Rath", Some(2)),
        ("Village Rites", Manual, &damage, "Furnace of Rath", Some(2)),
    ] {
        let (mut runner, spell, [giant, _]) =
            name_hill_giant_and_the_bears_of_p2(name, payment_mode, permanents);
        assert_ne!(waits_for(&runner), Some(giant), "{permanents:?}");
        choose_replacement(&mut runner, P0, first);
        if payment_mode == Manual {
            runner
                .act(GameAction::Concede { player_id: P3 })
                .expect("a player can concede at any time");
            runner
                .act(GameAction::PassPriority)
                .expect("P0 pays with the mana of the Swamp");
        }
        assert_eq!(waits_for(&runner), Some(giant), "{permanents:?}");
        let life = runner.life(P0);
        runner
            .act(GameAction::Concede { player_id: P2 })
            .expect("a player can concede at any time");
        if let Some(black_mana) = black_mana {
            choose_replacement(&mut runner, P0, "Rest in Peace");
            let pool = &runner.state().players[0].mana_pool;
            assert_eq!(
                pool.count_color(ManaType::Black),
                black_mana,
                "{permanents:?}"
            );
        }
        finish_turn(&mut runner);
        assert_eq!(runner.life(P0), life, "{permanents:?}");
        let zones = if black_mana.is_some() {
            [Zone::Hand, Zone::Battlefield]
        } else {
            [Zone::Exile, Zone::Exile]
        };
        assert_eq!(
            [spell, giant].map(|id| runner.state().objects[&id].zone),
            zones,
            "{permanents:?}"
        );
    }
}

/// CR 702.132a + CR 734.1: P3 pays {1} toward Huddle Up with Lotus Petal. When P2
/// leaves with the second casualty creature, reversing payment also takes back
/// the helper's automatic mana ability, including the choice that exiled the Petal.
#[test]
fn reversing_a_failed_casualty_payment_restores_the_assist_helpers_lotus_petal() {
    let (mut runner, spell, [giant, _]) = name_hill_giant_and_the_bears_of_p2(
        "Huddle Up",
        CastPaymentMode::Auto,
        &[
            (P0, "Anhelo, the Painter"),
            (P0, "Mirror Gallery"),
            (P0, "Island"),
            (P1, "Leyline of the Void"),
            (P3, "Lotus Petal"),
        ],
    );
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::AssistChoosePlayer { player: P0, candidates, .. } if candidates.contains(&P3)
    ));
    runner
        .act(GameAction::ChooseAssistPlayer { player: Some(P3) })
        .expect("P0 asks P3 to help");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AssistPayment {
            caster: P0,
            chosen: P3,
            ..
        }
    ));
    runner
        .act(GameAction::CommitAssistPayment { generic: 1 })
        .expect("P3 commits one mana");
    let petal = waits_for(&runner).expect("P3 chooses what exiles Lotus Petal");
    assert_eq!(runner.state().objects[&petal].name, "Lotus Petal");
    choose_replacement(&mut runner, P3, "Rest in Peace");
    assert_eq!(runner.state().objects[&petal].zone, Zone::Exile);
    assert_eq!(runner.state().players[3].mana_pool.total(), 0);
    assert_eq!(waits_for(&runner), Some(giant));
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 leaves with the Bears");
    choose_replacement(&mut runner, P0, "Rest in Peace");

    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&spell].zone, Zone::Hand);
    assert_eq!(state.objects[&giant].zone, Zone::Battlefield);
    assert_eq!(state.objects[&petal].zone, Zone::Battlefield);
    assert!(!state.objects[&petal].tapped);
    assert_eq!(state.players[3].mana_pool.total(), 0);
    assert!(state
        .players
        .iter()
        .all(|player| player.mana_pool.units().all(|unit| unit.source_id != petal)));
    finish_turn(&mut runner);
}

/// CR 616.1 + CR 734.1: a payment waits because two effects could change it. P3 controls one of them
/// and concedes, and the other one finishes the payment as part of the concession. That is the
/// discard for Thrill of Possibility, or the blight for Cinder Strike. For Kaervek's Spite it is the
/// sacrifice of Lotus Petal, after which the automatic payment also spends the mana, before P0
/// arranges the permanents that Spite sacrifices (CR 404.3). P0 goes on, and P2 concedes while P0
/// chooses whether Rest in Peace or Kalitas exiles Hill Giant. The Bears leave, but no inverse of
/// the cast has the blight or the mana for Spite, so those casts aren't reversed. The mana for
/// Thrill of Possibility is spent before the discard, so its inverse has both.
#[test]
fn a_cast_is_not_reversed_without_a_payment_that_a_concession_finished() {
    use CastPaymentMode::{Auto, Manual};
    // The cards in P0's hand, the -1/-1 counters and the mana spent on the spell.
    let paid = |state: &GameState, spell: ObjectId| {
        let counters: u32 = state
            .battlefield
            .iter()
            .filter_map(|id| {
                let counters = state.objects[id].counters(Reader::Outside);
                counters.get(&CounterType::Minus1Minus1)
            })
            .sum();
        let mana = state.objects[&spell].mana_spent_to_cast_amount;
        (state.players[0].hand.len(), counters, mana)
    };
    for (name, payment_mode, permanents, [first, then], reversed) in [
        (
            "Thrill of Possibility",
            Manual,
            &[(P3, "Leyline of the Void")][..],
            [(2, 0, 2), (1, 0, 2)],
            true,
        ),
        (
            "Cinder Strike",
            Manual,
            &[
                (P0, "Winding Constrictor"),
                (P3, "Vorinclex, Monstrous Raider"),
            ],
            [(2, 0, 0), (2, 2, 0)],
            false,
        ),
        (
            "Kaervek's Spite",
            Auto,
            &[
                (P0, "Swamp"),
                (P0, "Swamp"),
                (P0, "Lotus Petal"),
                (P3, "Leyline of the Void"),
            ],
            [(2, 0, 0), (2, 0, 3)],
            false,
        ),
    ] {
        let others = [
            (P0, "Anhelo, the Painter"),
            (P0, "Mirror Gallery"),
            (P1, "Kalitas, Traitor of Ghet"),
        ];
        let permanents = [&others[..], permanents].concat();
        let (mut runner, spell, [giant, _]) =
            name_hill_giant_and_the_bears_of_p2(name, payment_mode, &permanents);
        // The announced spell stays in hand until its costs are paid, so the
        // hand holds the spell and the card the first payment waits for.
        assert_eq!(paid(runner.state(), spell), first, "{name}");
        runner
            .act(GameAction::Concede { player_id: P3 })
            .expect("a player can concede at any time");
        assert_eq!(paid(runner.state(), spell), then, "{name}");
        let action = match &runner.state().waiting_for {
            // The mana for Thrill of Possibility is already spent.
            WaitingFor::ReplacementChoice { .. } => None,
            WaitingFor::ManaPayment { player: P0, .. } => Some(GameAction::PassPriority),
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } => Some(GameAction::SelectCards {
                cards: choices.clone(),
            }),
            other => panic!("{name}: unexpected prompt {other:?}"),
        };
        if let Some(action) = action {
            runner.act(action).expect("P0 goes on with the payment");
        }
        assert_eq!(waits_for(&runner), Some(giant), "{name}");
        runner
            .act(GameAction::Concede { player_id: P2 })
            .expect("a player can concede at any time");
        finish_turn(&mut runner);
        assert_eq!(
            [spell, giant].map(|id| runner.state().objects[&id].zone),
            if reversed {
                [Zone::Hand, Zone::Battlefield]
            } else {
                [Zone::Exile, Zone::Exile]
            },
            "{name}"
        );
        if reversed {
            assert_eq!(paid(runner.state(), spell), (2, 0, 0), "{name}");
        }
    }
}

/// CR 601.2g + CR 734.1: what is left of a mana ability doesn't pay for the spell. P0 sacrifices
/// Lotus Petal ("{T}, Sacrifice this artifact: Add one mana of any color.") for Village Rites and
/// has to choose whether Rest in Peace or P3's Leyline of the Void exiles it. P3 concedes instead,
/// and the Petal is exiled as part of the concession. When P0 pays by hand, the mana stays in the
/// pool if P0 takes the spell back, and also if P2 concedes while P0 chooses what exiles Hill Giant,
/// so that the Bears leave and the cast is reversed. When the payment is automatic, P3's concession
/// already spends the mana, and the inverse of the cast doesn't have that, so the cast isn't
/// reversed.
#[test]
fn a_mana_ability_that_a_concession_finished_does_not_pay_for_the_spell() {
    use CastPaymentMode::{Auto, Manual};
    let reversed = [Zone::Hand, Zone::Battlefield];
    for (payment_mode, taken_back, mana, zones) in [
        (Manual, true, 1, reversed),
        (Manual, false, 1, reversed),
        (Auto, false, 0, [Zone::Exile, Zone::Exile]),
    ] {
        let (mut runner, rites, [giant, _]) = name_hill_giant_and_the_bears_of_p2(
            "Village Rites",
            payment_mode,
            &[
                (P0, "Lotus Petal"),
                (P1, "Kalitas, Traitor of Ghet"),
                (P3, "Leyline of the Void"),
            ],
        );
        let petal = waits_for(&runner).expect("P0 has to choose what exiles Lotus Petal");
        assert_eq!(runner.state().objects[&petal].zone, Zone::Battlefield);
        runner
            .act(GameAction::Concede { player_id: P3 })
            .expect("a player can concede at any time");
        assert_eq!(runner.state().objects[&petal].zone, Zone::Exile);
        if payment_mode == Manual {
            runner
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Black),
                    count: 1,
                })
                .expect("P0 chooses the color of the mana");
            runner
                .act(if taken_back {
                    GameAction::CancelCast
                } else {
                    GameAction::PassPriority
                })
                .expect("P0 takes the spell back or pays with the mana");
        }
        if !taken_back {
            assert_eq!(waits_for(&runner), Some(giant));
            runner
                .act(GameAction::Concede { player_id: P2 })
                .expect("a player can concede at any time");
            choose_replacement(&mut runner, P0, "Rest in Peace");
        }
        let pool = &runner.state().players[0].mana_pool;
        assert_eq!(
            pool.count_color(ManaType::Black),
            mana,
            "{payment_mode:?} {taken_back}"
        );
        finish_turn(&mut runner);
        assert_eq!(
            [rites, giant].map(|id| runner.state().objects[&id].zone),
            zones,
            "{payment_mode:?} {taken_back}"
        );
    }
}

/// CR 734.1: P0 casts Village Rites with Omniscience ("You may cast spells from your hand without
/// paying their mana costs."). The game is saved and loaded at the choice for Hill Giant or for the
/// Bears, and then P2 concedes. A current save has the inverse of the whole cast. An earlier
/// version began the inverse only with the answer for Hill Giant, in the middle of the payment, so
/// the cast isn't reversed, and the game goes on.
#[test]
fn a_cast_in_a_save_of_an_earlier_version_is_not_reversed_into_its_payment() {
    for (earlier_version, answers) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
        let (mut runner, rites, creatures) = name_hill_giant_and_the_bears_of_p2(
            "Village Rites",
            CastPaymentMode::Auto,
            &[(P0, "Omniscience"), (P1, "Leyline of the Void")],
        );
        for answered in 0..=answers {
            if answered > 0 {
                choose_replacement(&mut runner, P0, "Rest in Peace");
            }
            let mut saved =
                serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
            if earlier_version {
                let inverse = saved["state"]["spell_cast_reversal"]
                    .as_object_mut()
                    .expect("the cast is open");
                inverse.remove("undoes_every_payment");
                inverse.remove("payment");
                if answered == 0 {
                    inverse["cost_mutations"] = false.into();
                    inverse["undo"] = serde_json::json!([]);
                    inverse["comparison_undo"] = serde_json::json!([]);
                }
            }
            let restored = prepare_import(saved)
                .unwrap()
                .finalize_after_rehydration(|_| Ok(()))
                .unwrap();
            runner = GameRunner::from_state(restored);
        }
        assert_eq!(waits_for(&runner), Some(creatures[answers]));
        runner
            .act(GameAction::Concede { player_id: P2 })
            .expect("a player can concede at any time");
        finish_turn(&mut runner);
        let zones = if earlier_version {
            [Zone::Exile, Zone::Exile]
        } else {
            [Zone::Hand, Zone::Battlefield]
        };
        assert_eq!(
            [rites, creatures[0]].map(|id| runner.state().objects[&id].zone),
            zones,
            "{earlier_version} {answers}"
        );
    }
}
