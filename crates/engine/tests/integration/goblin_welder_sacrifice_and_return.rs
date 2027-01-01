//! Goblin Welder's activated ability end to end through the production
//! activation pipeline.
//!
//! Oracle text:
//!   "{T}: Choose target artifact a player controls and target artifact card
//!   in that player's graveyard. If both targets are still legal as this
//!   ability resolves, that player simultaneously sacrifices the artifact and
//!   returns the artifact card to the battlefield."
//!
//! The cross-target bindings are the load-bearing behavior: slot B's "that
//! player's graveyard" is owned by slot A's controller
//! (`Owned{ParentTargetController}` — CR 108.3 + CR 400.3 + CR 608.2c), so
//! the graveyard prompt offers only that player's cards; and the sacrifice
//! names slot 0 as a bound referent performed by its controller (CR 701.21a).
//! The opponent-artifact test proves the owner dynamically follows slot A
//! rather than defaulting to the ability's controller.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GOBLIN_WELDER_ORACLE: &str = "{T}: Choose target artifact a player controls and target artifact card in that player's graveyard. If both targets are still legal as this ability resolves, that player simultaneously sacrifices the artifact and returns the artifact card to the battlefield.";

struct WelderBoard {
    runner: engine::game::scenario::GameRunner,
    welder: engine::types::identifiers::ObjectId,
    p0_artifact: engine::types::identifiers::ObjectId,
    p1_artifact: engine::types::identifiers::ObjectId,
    p0_gy_a: engine::types::identifiers::ObjectId,
    p0_gy_b: engine::types::identifiers::ObjectId,
    p1_gy_a: engine::types::identifiers::ObjectId,
    p1_gy_b: engine::types::identifiers::ObjectId,
}

fn setup() -> WelderBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Goblin Welder", 1, 1)
        .from_oracle_text(GOBLIN_WELDER_ORACLE)
        .id();
    let p0_artifact = scenario
        .add_creature(P0, "P0 Bauble", 0, 0)
        .as_artifact()
        .id();
    let p1_artifact = scenario
        .add_creature(P1, "P1 Bauble", 0, 0)
        .as_artifact()
        .id();
    // Paired graveyard candidates per player: a sole candidate would let
    // the engine auto-select instead of prompting, so the pair keeps slot
    // B genuinely interactive while the other player's pair proves the
    // owner scope excludes it.
    let p0_gy_a = scenario.add_artifact_to_graveyard(P0, "P0 GY A").id();
    let p0_gy_b = scenario.add_artifact_to_graveyard(P0, "P0 GY B").id();
    let p1_gy_a = scenario.add_artifact_to_graveyard(P1, "P1 GY A").id();
    let p1_gy_b = scenario.add_artifact_to_graveyard(P1, "P1 GY B").id();

    WelderBoard {
        runner: scenario.build(),
        welder,
        p0_artifact,
        p1_artifact,
        p0_gy_a,
        p0_gy_b,
        p1_gy_a,
        p1_gy_b,
    }
}

fn activated_index(board: &WelderBoard) -> usize {
    board.runner.state().objects[&board.welder]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, engine::types::ability::AbilityKind::Activated))
        .expect("activated ability")
}

/// CR 608.2c + CR 701.21a: target your own artifact and your own graveyard
/// card — the opponent's graveyard cards are not offered, the artifact is
/// sacrificed, and the card returns to the battlefield.
#[test]
fn goblin_welder_sacrifices_own_artifact_and_returns_own_card() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    let mut saw_slot_a = false;
    let mut saw_slot_b = false;
    for _ in 0..32 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { ref selection, .. } => {
                if selection.current_slot == 0 {
                    assert!(
                        selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(board.p0_artifact))
                            && selection
                                .current_legal_targets
                                .contains(&TargetRef::Object(board.p1_artifact)),
                        "slot A offers artifacts any player controls: {:?}",
                        selection.current_legal_targets
                    );
                    board
                        .runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(board.p0_artifact)),
                        })
                        .expect("target your own artifact");
                    saw_slot_a = true;
                } else {
                    assert_eq!(selection.current_slot, 1, "two slots announced in order");
                    assert!(
                        selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(board.p0_gy_a))
                            && selection
                                .current_legal_targets
                                .contains(&TargetRef::Object(board.p0_gy_b)),
                        "slot B offers your graveyard cards: {:?}",
                        selection.current_legal_targets
                    );
                    assert!(
                        !selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(board.p1_gy_a))
                            && !selection
                                .current_legal_targets
                                .contains(&TargetRef::Object(board.p1_gy_b)),
                        "slot B must NOT offer the opponent's graveyard cards: {:?}",
                        selection.current_legal_targets
                    );
                    board
                        .runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(board.p0_gy_a)),
                        })
                        .expect("target your graveyard card");
                    saw_slot_b = true;
                }
            }
            WaitingFor::Priority { .. } => {
                if board.runner.state().stack.is_empty() {
                    break;
                }
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }

    assert!(saw_slot_a && saw_slot_b, "both slots were announced");
    assert!(
        board.runner.state().stack.is_empty(),
        "ability resolves fully"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_artifact].zone,
        Zone::Graveyard,
        "the targeted artifact is sacrificed"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_gy_a].zone,
        Zone::Battlefield,
        "the targeted graveyard card returns to the battlefield"
    );
    assert_eq!(
        board.runner.state().objects[&board.p1_artifact].zone,
        Zone::Battlefield,
        "the untargeted artifact stays put"
    );
    assert_eq!(
        board.runner.state().objects[&board.p1_gy_a].zone,
        Zone::Graveyard,
        "the opponent's graveyard is untouched"
    );
}

/// CR 608.2b: with the battlefield target bounced in response, the ability
/// still resolves (one target is legal, so no fizzle) but the strict
/// all-targets gate blocks everything — no sacrifice, no return. Paired
/// positive: `goblin_welder_sacrifices_own_artifact_and_returns_own_card`
/// runs the same setup to full execution when both targets are legal.
#[test]
fn goblin_welder_does_nothing_when_battlefield_target_is_illegal() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    for _ in 0..32 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { ref selection, .. } => {
                let target = if selection.current_slot == 0 {
                    TargetRef::Object(board.p0_artifact)
                } else {
                    TargetRef::Object(board.p0_gy_a)
                };
                board
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("announce target");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }
    assert!(
        !board.runner.state().stack.is_empty(),
        "ability is on the stack awaiting resolution"
    );

    // Bounce in response: the battlefield target leaves before resolution.
    board
        .runner
        .state_mut()
        .objects
        .get_mut(&board.p0_artifact)
        .expect("battlefield target")
        .zone = Zone::Hand;

    for _ in 0..32 {
        if board.runner.state().stack.is_empty() {
            break;
        }
        match board.runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during resolution: {other:?}"),
        }
    }

    assert!(
        board.runner.state().stack.is_empty(),
        "ability resolves (one legal target, so no fizzle)"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_artifact].zone,
        Zone::Hand,
        "the bounced artifact is not sacrificed"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_gy_a].zone,
        Zone::Graveyard,
        "the graveyard card is not returned"
    );
}

/// CR 608.2b: with the graveyard target exiled in response, the strict
/// all-targets gate blocks everything — the battlefield artifact is not
/// sacrificed. Mirror of the battlefield-illegal test above.
#[test]
fn goblin_welder_does_nothing_when_graveyard_target_is_illegal() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    for _ in 0..32 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { ref selection, .. } => {
                let target = if selection.current_slot == 0 {
                    TargetRef::Object(board.p0_artifact)
                } else {
                    TargetRef::Object(board.p0_gy_a)
                };
                board
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("announce target");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }
    assert!(
        !board.runner.state().stack.is_empty(),
        "ability is on the stack awaiting resolution"
    );

    // Exile in response: the graveyard target leaves before resolution.
    board
        .runner
        .state_mut()
        .objects
        .get_mut(&board.p0_gy_a)
        .expect("graveyard target")
        .zone = Zone::Exile;

    for _ in 0..32 {
        if board.runner.state().stack.is_empty() {
            break;
        }
        match board.runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during resolution: {other:?}"),
        }
    }

    assert!(
        board.runner.state().stack.is_empty(),
        "ability resolves (one legal target, so no fizzle)"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_artifact].zone,
        Zone::Battlefield,
        "the battlefield artifact is not sacrificed"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_gy_a].zone,
        Zone::Exile,
        "the exiled card is not returned"
    );
}

/// CR 108.3 + CR 400.3 + CR 608.2c: target the opponent's artifact — slot B
/// follows slot A's controller, offering only the opponent's graveyard
/// cards; the opponent sacrifices their artifact and their card returns.
#[test]
fn goblin_welder_follows_slot_a_controller_for_graveyard_and_sacrifice() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin activation");

    let mut saw_slot_a = false;
    let mut saw_slot_b = false;
    for _ in 0..32 {
        match board.runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { ref selection, .. } => {
                if selection.current_slot == 0 {
                    board
                        .runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(board.p1_artifact)),
                        })
                        .expect("target the opponent's artifact");
                    saw_slot_a = true;
                } else {
                    assert_eq!(selection.current_slot, 1, "two slots announced in order");
                    assert!(
                        selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(board.p1_gy_a))
                            && selection
                                .current_legal_targets
                                .contains(&TargetRef::Object(board.p1_gy_b)),
                        "slot B offers the opponent's graveyard cards: {:?}",
                        selection.current_legal_targets
                    );
                    assert!(
                        !selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(board.p0_gy_a))
                            && !selection
                                .current_legal_targets
                                .contains(&TargetRef::Object(board.p0_gy_b)),
                        "slot B must NOT offer your graveyard cards: {:?}",
                        selection.current_legal_targets
                    );
                    board
                        .runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(board.p1_gy_a)),
                        })
                        .expect("target the opponent's graveyard card");
                    saw_slot_b = true;
                }
            }
            WaitingFor::Priority { .. } => {
                if board.runner.state().stack.is_empty() {
                    break;
                }
                board
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve ability");
            }
            other => panic!("unexpected waiting state during activation: {other:?}"),
        }
    }

    assert!(saw_slot_a && saw_slot_b, "both slots were announced");
    assert!(
        board.runner.state().stack.is_empty(),
        "ability resolves fully"
    );
    assert_eq!(
        board.runner.state().objects[&board.p1_artifact].zone,
        Zone::Graveyard,
        "the opponent sacrifices their targeted artifact"
    );
    assert_eq!(
        board.runner.state().objects[&board.p1_gy_a].zone,
        Zone::Battlefield,
        "the opponent's graveyard card returns to the battlefield"
    );
    assert_eq!(
        board.runner.state().objects[&board.p1_gy_a].owner,
        P1,
        "the returned card keeps its owner"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_artifact].zone,
        Zone::Battlefield,
        "your untargeted artifact stays put"
    );
    assert_eq!(
        board.runner.state().objects[&board.p0_gy_a].zone,
        Zone::Graveyard,
        "your graveyard is untouched"
    );
}
