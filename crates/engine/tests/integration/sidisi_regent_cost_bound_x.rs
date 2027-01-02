//! CR 107.3a + CR 601.2b: Sidisi, Regent of the Mire is the sibling of
//! Scrap Welder's cost-bound X — same "sacrifice with mana value X" cost
//! shape, plus "other than Sidisi":
//!
//!   "{T}, Sacrifice a creature you control with mana value X other than
//!   Sidisi: Return target creature card with mana value X plus 1 from your
//!   graveyard to the battlefield. Activate only as a sorcery."
//!
//! X is announced before the sacrifice, capped by the greatest mana value
//! among the permanents that can pay it, and the sacrifice offers only
//! mana-value-X creatures not named Sidisi.
//!
//! The return bound parses "mana value X plus 1" with the offset intact, so
//! the prompt offers mana-value-(X+1) cards and excludes the plain-X cards
//! the old `wrong_count` misparse used to offer.

use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SIDISI_ORACLE: &str = "{T}, Sacrifice a creature you control with mana value X other than Sidisi: Return target creature card with mana value X plus 1 from your graveyard to the battlefield. Activate only as a sorcery.";

fn generic_cost(value: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: value,
    }
}

/// CR 107.3a + CR 601.2b: announce X = 2 and sacrifice the mana-value-2
/// creature that is not Sidisi — Sidisi herself shares mana value 2, so the
/// exact offering proves "other than Sidisi" excludes her.
#[test]
fn sidisi_announces_x_and_excludes_herself_from_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Printed {1}{B}: mana value 2, deliberately equal to the announced X
    // below so "other than Sidisi" does observable work.
    let sidisi = scenario
        .add_creature(P0, "Sidisi, Regent of the Mire", 1, 3)
        .from_oracle_text(SIDISI_ORACLE)
        .with_mana_cost(generic_cost(2))
        .id();
    let mv2 = scenario
        .add_creature(P0, "MV2 Thrull", 2, 2)
        .with_mana_cost(generic_cost(2))
        .id();
    let mv1 = scenario
        .add_creature(P0, "MV1 Thrull", 1, 1)
        .with_mana_cost(generic_cost(1))
        .id();

    // The bound reads X plus 1, so with X = 2 the prompt offers the two
    // mana-value-3 cards; the mana-value-2 card pins the offset by staying
    // unoffered (it is what the old plain-X misparse used to offer).
    let gy3 = scenario
        .add_creature_to_graveyard(P0, "GY MV3", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let gy3b = scenario
        .add_creature_to_graveyard(P0, "GY MV3 B", 3, 3)
        .with_mana_cost(generic_cost(3))
        .id();
    let gy2_decoy = scenario
        .add_creature_to_graveyard(P0, "GY MV2 Decoy", 2, 2)
        .with_mana_cost(generic_cost(2))
        .id();
    let _ = (mv1, gy3b);

    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&sidisi]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: sidisi,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin the activation");

    let mut saw_choose_x = false;
    let mut saw_target = false;
    let mut saw_sacrifice = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { min, max, .. } => {
                assert_eq!(min, 0, "X minimum is 0");
                assert_eq!(
                    max, 2,
                    "X is capped by the greatest sacrificable mana value"
                );
                runner
                    .act(GameAction::ChooseX { value: 2 })
                    .expect("announce X = 2");
                saw_choose_x = true;
            }
            WaitingFor::TargetSelection { ref selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy3)),
                    "mana-value-3 card is offered under the X-plus-1 bound"
                );
                assert!(
                    !selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy2_decoy)),
                    "mana-value-2 card is excluded by the plus-1 offset"
                );
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(gy3)],
                    })
                    .expect("target a graveyard card to complete the flow");
                saw_target = true;
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ref choices,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![mv2],
                    "only the mana-value-2 creature that is not Sidisi can pay when X = 2"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![mv2] })
                    .expect("sacrifice the mana-value-2 creature");
                saw_sacrifice = true;
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }

    assert!(saw_choose_x, "activation must require announcing X");
    assert!(
        saw_target,
        "activation must require choosing the return target"
    );
    assert!(
        saw_sacrifice,
        "activation must require sacrificing the creature"
    );
    assert!(runner.state().stack.is_empty(), "ability resolves fully");
    assert_eq!(
        runner.state().objects[&mv2].zone,
        Zone::Graveyard,
        "the sacrificed creature is in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&gy3].zone,
        Zone::Battlefield,
        "the target returns to the battlefield"
    );
}

/// CR 107.3a edge: X = 0 sacrifices the mana-value-0 creature and completes
/// through a mana-value-1 target under the X-plus-1 bound.
#[test]
fn sidisi_zero_x_sacrifices_mana_value_zero() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let sidisi = scenario
        .add_creature(P0, "Sidisi, Regent of the Mire", 1, 3)
        .from_oracle_text(SIDISI_ORACLE)
        .with_mana_cost(generic_cost(2))
        .id();
    let mv0 = scenario
        .add_creature(P0, "MV0 Thrull", 0, 1)
        .with_mana_cost(generic_cost(0))
        .id();

    let gy1 = scenario
        .add_creature_to_graveyard(P0, "GY MV1", 1, 1)
        .with_mana_cost(generic_cost(1))
        .id();
    let gy0_decoy = scenario
        .add_creature_to_graveyard(P0, "GY MV0 Decoy", 0, 1)
        .with_mana_cost(generic_cost(0))
        .id();

    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&sidisi]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: sidisi,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin the activation");

    let mut saw_sacrifice = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 0 })
                    .expect("announce X = 0");
            }
            WaitingFor::TargetSelection { ref selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy1)),
                    "mana-value-1 card is offered under the X-plus-1 bound"
                );
                assert!(
                    !selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy0_decoy)),
                    "mana-value-0 card is excluded by the plus-1 offset"
                );
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(gy1)],
                    })
                    .expect("target a graveyard card to complete the flow");
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ref choices,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![mv0],
                    "only the mana-value-0 creature can pay when X = 0"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![mv0] })
                    .expect("sacrifice the mana-value-0 creature");
                saw_sacrifice = true;
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }

    assert!(
        saw_sacrifice,
        "activation must require sacrificing the creature"
    );
    assert!(runner.state().stack.is_empty(), "ability resolves fully");
    assert_eq!(
        runner.state().objects[&gy1].zone,
        Zone::Battlefield,
        "the target returns to the battlefield"
    );
}
