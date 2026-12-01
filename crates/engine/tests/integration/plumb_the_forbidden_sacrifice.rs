use engine::game::engine::EngineError;
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AdditionalCostInstancePayment, AdditionalCostOrigin, AdditionalCostPaymentMeasure,
    QuantityExpr, QuantityRef, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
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
    eligible: &[ObjectId; 2],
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

fn assert_cast(runner: &GameRunner, spell: ObjectId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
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
        scenario.at_phase(Phase::PreCombatMain);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Plumb the Forbidden", true, PLUMB)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 1,
            })
            .id();
        let land = scenario.add_basic_land(P0, ManaColor::Black);
        scenario.add_basic_land(P0, ManaColor::Black);
        let second = scenario.add_card_to_library_top(P0, "Second card");
        let drawn = scenario.add_card_to_library_top(P0, "Drawn card");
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

        assert_cast(&runner, spell);
        let ability = runner
            .state()
            .stack
            .back()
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
        assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
        runner.resolve_top();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.life(P0), life - 1);
        assert_eq!(runner.state().players[0].library.len(), library_count - 1);
        assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&second].zone, Zone::Library);
    }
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
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.
If a card or token would be put into a graveyard from anywhere, exile it instead.";
const LEYLINE_OF_THE_VOID: &str =
    "If this card is in your opening hand, you may begin the game with it on the battlefield.
If a card would be put into an opponent's graveyard from anywhere, exile it instead.";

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
    // Paying with the grant source leaves only the original spell on the stack.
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

    assert_cast(&runner, spell);
    assert_paid(&runner, spell, AdditionalCostOrigin::Casualty, 1);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 2);
    for id in [silverquill, fodder[0], fodder[1]] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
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

    let saved = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    runner = GameRunner::from_state(restored);
    for replacement in [rest, leyline] {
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

    assert_cast(&runner, spell);
    assert_paid(&runner, spell, AdditionalCostOrigin::Printed, 2);
    for id in fodder {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
}

#[test]
fn linked_sacrifice_is_offered_once_when_a_spell_has_targets() {
    // Give the spell a target to exercise the pre-target declaration route.
    let text = PLUMB.replace(
        "You draw a card and lose 1 life.",
        "Target player draws a card.",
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

    assert_cast(&runner, spell);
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
