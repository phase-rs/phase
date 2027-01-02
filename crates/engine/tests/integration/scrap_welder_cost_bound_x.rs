//! Scrap Welder's cost-bound X end to end through the production activation
//! pipeline.
//!
//! Oracle text:
//!   "{T}, Sacrifice an artifact with mana value X: Return target artifact
//!   card with mana value less than X from your graveyard to the battlefield.
//!   It gains haste until end of turn."
//!
//! X is bound by the sacrifice cost itself (CR 107.3a + CR 601.2b), so the
//! activation announces X before target selection (mirroring the
//! discard-with-X path): the X cap is the greatest mana value among the
//! artifacts that can pay the cost, the sacrifice offers only mana-value-X
//! artifacts, and the effect target offers only mana-value-less-than-X
//! graveyard cards (strictly less — a card with mana value equal to X is not
//! a legal target, per the card's ruling).

use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SCRAP_WELDER_ORACLE: &str = "{T}, Sacrifice an artifact with mana value X: Return target artifact card with mana value less than X from your graveyard to the battlefield. It gains haste until end of turn.";

fn generic_cost(value: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: value,
    }
}

/// CR 107.3a + CR 601.2b + ruling: announce X = 3, sacrifice the mana-value-3
/// artifact, and return a mana-value-1 graveyard artifact — while the
/// mana-value-3 graveyard card proves the bound is strictly less than X.
#[test]
fn scrap_welder_announces_x_and_returns_less_than_x() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Scrap Welder", 3, 3)
        .from_oracle_text(SCRAP_WELDER_ORACLE)
        .id();
    let mv0 = scenario
        .add_creature(P0, "MV0 Bauble", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(0))
        .id();
    let mv1 = scenario
        .add_creature(P0, "MV1 Bauble", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(1))
        .id();
    let mv3 = scenario
        .add_creature(P0, "MV3 Bauble", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(3))
        .id();

    let gy0 = scenario
        .add_artifact_to_graveyard(P0, "GY MV0")
        .with_mana_cost(generic_cost(0))
        .id();
    let gy1 = scenario
        .add_artifact_to_graveyard(P0, "GY MV1")
        .with_mana_cost(generic_cost(1))
        .id();
    // Equal-to-X decoy: must NOT be targetable when X = 3 (the ruling).
    let gy3 = scenario
        .add_artifact_to_graveyard(P0, "GY MV3")
        .with_mana_cost(generic_cost(3))
        .id();
    // A second sub-X candidate keeps target selection genuinely interactive
    // instead of the engine auto-selecting a sole legal target.
    let _ = (mv0, mv1, gy0);

    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&welder]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");

    runner
        .act(GameAction::ActivateAbility {
            source_id: welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    let mut saw_choose_x = false;
    let mut saw_target = false;
    let mut saw_sacrifice = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { min, max, .. } => {
                assert_eq!(min, 0, "X may legally be 0");
                assert_eq!(
                    max, 3,
                    "max X is the greatest mana value among the artifacts that can pay it"
                );
                runner
                    .act(GameAction::ChooseX { value: 3 })
                    .expect("announce X = 3");
                saw_choose_x = true;
            }
            WaitingFor::TargetSelection { ref selection, .. } => {
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy0)),
                    "mana-value-0 card is a legal target when X = 3"
                );
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy1)),
                    "mana-value-1 card is a legal target when X = 3"
                );
                assert!(
                    !selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy3)),
                    "mana-value-3 card is NOT a legal target when X = 3 (strictly less than X)"
                );
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(gy1)],
                    })
                    .expect("target the mana-value-1 graveyard card");
                saw_target = true;
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ref choices,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![mv3],
                    "only the mana-value-3 artifact can pay the sacrifice when X = 3"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![mv3] })
                    .expect("sacrifice the mana-value-3 artifact");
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
        "activation must require sacrificing the artifact"
    );
    assert!(runner.state().stack.is_empty(), "ability resolves fully");
    assert_eq!(
        runner.state().objects[&gy1].zone,
        Zone::Battlefield,
        "the target returns to the battlefield"
    );
    assert!(
        runner.state().objects[&gy1].has_keyword(&Keyword::Haste),
        "the returned artifact gains haste"
    );
    assert_eq!(
        runner.state().objects[&mv3].zone,
        Zone::Graveyard,
        "the sacrificed artifact is in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&mv0].zone,
        Zone::Battlefield,
        "non-sacrificed artifacts stay put"
    );
}

/// CR 202.3 boundary: with X = 1 only mana value 0 is less than X, so the
/// mana-value-1 graveyard card (equal to X) is excluded from targeting while
/// the mana-value-1 artifact is the only sacrifice.
#[test]
fn scrap_welder_x_one_excludes_equal_mv_from_targets() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Scrap Welder", 3, 3)
        .from_oracle_text(SCRAP_WELDER_ORACLE)
        .id();
    // Two mana-value-1 artifacts: a sole candidate would let the engine
    // auto-select instead of prompting, so the pair keeps the sacrifice
    // genuinely interactive.
    let mv1a = scenario
        .add_creature(P0, "MV1 Bauble A", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(1))
        .id();
    let mv1b = scenario
        .add_creature(P0, "MV1 Bauble B", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(1))
        .id();
    let gy0a = scenario
        .add_artifact_to_graveyard(P0, "GY MV0 A")
        .with_mana_cost(generic_cost(0))
        .id();
    let gy0b = scenario
        .add_artifact_to_graveyard(P0, "GY MV0 B")
        .with_mana_cost(generic_cost(0))
        .id();
    let gy1 = scenario
        .add_artifact_to_graveyard(P0, "GY MV1")
        .with_mana_cost(generic_cost(1))
        .id();

    let mut runner = scenario.build();
    let ability_index = runner.state().objects[&welder]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");

    runner
        .act(GameAction::ActivateAbility {
            source_id: welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    let mut saw_target = false;
    let mut saw_sacrifice = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { max, .. } => {
                assert_eq!(max, 1, "only a mana-value-1 artifact can pay");
                runner
                    .act(GameAction::ChooseX { value: 1 })
                    .expect("announce X = 1");
            }
            WaitingFor::TargetSelection { ref selection, .. } => {
                assert_eq!(
                    selection.current_legal_targets.len(),
                    2,
                    "only mana-value-0 cards are less than X = 1: {:?}",
                    selection.current_legal_targets
                );
                assert!(
                    selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy0a))
                        && selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(gy0b)),
                    "both mana-value-0 cards are offered: {:?}",
                    selection.current_legal_targets
                );
                assert!(
                    !selection
                        .current_legal_targets
                        .contains(&TargetRef::Object(gy1)),
                    "the equal-to-X card is NOT offered: {:?}",
                    selection.current_legal_targets
                );
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(gy0a)],
                    })
                    .expect("target a mana-value-0 graveyard card");
                saw_target = true;
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ref choices,
                ..
            } => {
                assert_eq!(
                    choices.len(),
                    2,
                    "only mana-value-1 artifacts can pay when X = 1: {choices:?}"
                );
                assert!(
                    choices.contains(&mv1a) && choices.contains(&mv1b),
                    "both mana-value-1 artifacts are offered: {choices:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![mv1a] })
                    .expect("sacrifice a mana-value-1 artifact");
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

    assert!(saw_target && saw_sacrifice, "both prompts were answered");
    assert_eq!(
        runner.state().objects[&gy0a].zone,
        Zone::Battlefield,
        "the mana-value-0 target returns"
    );
    assert_eq!(
        runner.state().objects[&gy1].zone,
        Zone::Graveyard,
        "the equal-to-X card stays in the graveyard"
    );
}

/// CR 601.2b + CR 601.2c + CR 602.2b: with only a mana-value-1 sacrifice
/// and a mana-value-1 graveyard card, no single X completes both halves
/// (X = 0 cannot pay; X = 1 has no legal target), so the activation must
/// not be offered at all — payment-feasible and target-feasible checked
/// independently would over-offer it.
#[test]
fn scrap_welder_not_offered_when_no_single_x_completes_both_halves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Scrap Welder", 3, 3)
        .from_oracle_text(SCRAP_WELDER_ORACLE)
        .id();
    scenario
        .add_creature(P0, "MV1 Bauble", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(1));
    scenario
        .add_artifact_to_graveyard(P0, "GY MV1")
        .with_mana_cost(generic_cost(1));

    let runner = scenario.build();
    let ability_index = runner.state().objects[&welder]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");
    assert!(
        !engine::game::casting::can_activate_ability_now(runner.state(), P0, welder, ability_index),
        "no single X pays the sacrifice and targets the graveyard card"
    );
}

/// Paired positive: a mana-value-2 sacrifice with a mana-value-1 graveyard
/// card completes at X = 2, so the activation is offered.
#[test]
fn scrap_welder_offered_when_one_x_completes_both_halves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Scrap Welder", 3, 3)
        .from_oracle_text(SCRAP_WELDER_ORACLE)
        .id();
    scenario
        .add_creature(P0, "MV2 Bauble", 0, 0)
        .as_artifact()
        .with_mana_cost(generic_cost(2));
    scenario
        .add_artifact_to_graveyard(P0, "GY MV1")
        .with_mana_cost(generic_cost(1));

    let runner = scenario.build();
    let ability_index = runner.state().objects[&welder]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability");
    assert!(
        engine::game::casting::can_activate_ability_now(runner.state(), P0, welder, ability_index),
        "X = 2 pays the sacrifice and targets the graveyard card"
    );
}
