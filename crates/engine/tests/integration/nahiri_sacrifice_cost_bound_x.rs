//! CR 107.3a + CR 601.2b: Nahiri's Sacrifice is the spell-side sibling of
//! Scrap Welder's cost-bound X — the only printed spell whose additional
//! cost filters by mana value X:
//!
//!   "As an additional cost to cast this spell, sacrifice an artifact or
//!   creature with mana value X. Nahiri's Sacrifice deals X damage divided
//!   as you choose among any number of target creatures."
//!
//! X is announced while casting, capped by the greatest mana value among
//! the permanents that can pay it; the sacrifice offers only mana-value-X
//! permanents; and the commit gate must read the announced X, or every
//! offered permanent fails validation.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const NAHIRI_ORACLE: &str = "As an additional cost to cast this spell, sacrifice an artifact or creature with mana value X.\nNahiri's Sacrifice deals X damage divided as you choose among any number of target creatures.";

fn pool(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn generic_cost(value: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: value,
    }
}

/// CR 107.3a + CR 601.2b + CR 601.2h: announce X = 3, sacrifice the
/// mana-value-3 artifact, and deal 3 damage — the commit gate accepts the
/// permanent the X-bound offering produced.
#[test]
fn nahiri_announces_x_and_pays_with_mana_value_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nahiri = scenario
        .add_spell_to_hand_from_oracle(P0, "Nahiri's Sacrifice", false, NAHIRI_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let mv3 = scenario
        .add_creature(P0, "MV3 Myr", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(3))
        .id();
    let victim = scenario.add_creature(P1, "Victim", 5, 5).id();
    scenario.with_mana_pool(P0, pool(&[ManaType::Red, ManaType::Colorless]));
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&nahiri].card_id;
    let mut events = runner
        .act(GameAction::CastSpell {
            object_id: nahiri,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin the cast")
        .events;

    let mut saw_choose_x = false;
    let mut saw_sacrifice = false;
    for _ in 0..32 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { min, max, .. } => {
                assert_eq!(min, 0, "X minimum is 0");
                assert_eq!(
                    max, 3,
                    "X is capped by the greatest sacrificable mana value"
                );
                events.extend(
                    runner
                        .act(GameAction::ChooseX { value: 3 })
                        .expect("announce X = 3")
                        .events,
                );
                saw_choose_x = true;
            }
            WaitingFor::TargetSelection { .. } => {
                events.extend(
                    runner
                        .act(GameAction::SelectTargets {
                            targets: vec![TargetRef::Object(victim)],
                        })
                        .expect("target the victim")
                        .events,
                );
            }
            WaitingFor::DistributeAmong { total, .. } => {
                assert_eq!(total, 3, "damage pool to divide must be 3");
                events.extend(
                    runner
                        .act(GameAction::DistributeAmong {
                            distribution: vec![(TargetRef::Object(victim), 3)],
                        })
                        .expect("assign all 3 damage to the victim")
                        .events,
                );
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ref choices,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![mv3],
                    "only the mana-value-3 permanent can pay when X = 3"
                );
                events.extend(
                    runner
                        .act(GameAction::SelectCards { cards: vec![mv3] })
                        .expect("sacrifice the mana-value-3 permanent")
                        .events,
                );
                saw_sacrifice = true;
            }
            WaitingFor::Priority { .. } => {
                events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
            }
            other => panic!("unexpected waiting state during cast: {other:?}"),
        }
    }

    assert!(saw_choose_x, "cast must require announcing X");
    assert!(saw_sacrifice, "cast must require sacrificing the permanent");
    assert!(runner.state().stack.is_empty(), "spell resolves fully");
    assert_eq!(
        runner.state().objects[&mv3].zone,
        Zone::Graveyard,
        "the sacrificed permanent is in the graveyard"
    );
    let dealt: u32 = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt { amount, .. } => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(dealt, 3, "the spell deals the announced X damage");
}
