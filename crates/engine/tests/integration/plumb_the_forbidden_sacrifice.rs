use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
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
