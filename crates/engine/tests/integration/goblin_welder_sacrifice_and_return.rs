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
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::rules::{drive_with_response, PriorityResponse};

const GOBLIN_WELDER_ORACLE: &str = "{T}: Choose target artifact a player controls and target artifact card in that player's graveyard. If both targets are still legal as this ability resolves, that player simultaneously sacrifices the artifact and returns the artifact card to the battlefield.";

const GRAFDIGGER_CAGE_ORACLE: &str = "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.";

const BOUNCE_ARTIFACT: &str = "Return target artifact to its owner's hand.";

const EXILE_FROM_GRAVEYARD: &str = "Exile target card from a graveyard.";

/// Reach guard: `source` resolved an instruction of `kind`, whatever it then
/// affected. (Mirrors `parent_target_slot_illegal_at_resolution`.)
fn resolved(events: &[GameEvent], kind: EffectKind, source: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved { kind: resolved_kind, source_id, .. }
                if *resolved_kind == kind && *source_id == source
        )
    })
}

/// Reach guard: every stack object left with `outcome` (an activated
/// ability's stack entry carries a fresh id, not its source's, so match the
/// outcome rather than the object).
fn all_stack_resolved(events: &[GameEvent], outcome: StackResolutionOutcome) -> bool {
    let mut saw_any = false;
    for event in events {
        if let GameEvent::StackResolved {
            outcome: resolved_outcome,
            ..
        } = event
        {
            saw_any = true;
            if *resolved_outcome != outcome {
                return false;
            }
        }
    }
    saw_any
}

struct WelderBoard {
    runner: engine::game::scenario::GameRunner,
    welder: engine::types::identifiers::ObjectId,
    p0_artifact: engine::types::identifiers::ObjectId,
    p1_artifact: engine::types::identifiers::ObjectId,
    p0_gy_a: engine::types::identifiers::ObjectId,
    p0_gy_b: engine::types::identifiers::ObjectId,
    p1_gy_a: engine::types::identifiers::ObjectId,
    p1_gy_b: engine::types::identifiers::ObjectId,
    bounce: engine::types::identifiers::ObjectId,
    purge: engine::types::identifiers::ObjectId,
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
    // Response spells for the illegal-target tests; they sit untouched in
    // hands the other tests never cast from.
    let bounce = scenario
        .add_spell_to_hand_from_oracle(P1, "Bounce", true, BOUNCE_ARTIFACT)
        .id();
    let purge = scenario
        .add_spell_to_hand_from_oracle(P1, "Purge", true, EXILE_FROM_GRAVEYARD)
        .id();

    WelderBoard {
        runner: scenario.build(),
        welder,
        p0_artifact,
        p1_artifact,
        p0_gy_a,
        p0_gy_b,
        p1_gy_a,
        p1_gy_b,
        bounce,
        purge,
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
/// fizzles — the graveyard slot's "that player's graveyard" anchor is the
/// bounced artifact's controller, re-derived live like every
/// controller-relative descriptor (cf. the equip recheck: a creature its
/// controller no longer controls is illegal), so no anchor means the
/// dependent slot is illegal too and all targets are illegal. No leg
/// dispatches. Asymmetric with the graveyard-illegal case below (that one
/// resolves with one legal target and the all-targets gate empties both
/// legs): the dependency flows one way. Either way nothing moves, per the
/// ruling — the receipts distinguish the two paths.
/// Paired positive: `goblin_welder_sacrifices_own_artifact_and_returns_own_card`
/// runs the same setup to full execution when both targets are legal.
#[test]
fn goblin_welder_does_nothing_when_battlefield_target_is_illegal() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    let events = drive_with_response(
        &mut board.runner,
        GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
        &[board.p0_artifact, board.p0_gy_a],
        Some(PriorityResponse {
            player: P1,
            instant: board.bounce,
            target: board.p0_artifact,
        }),
    );

    assert!(
        resolved(&events, EffectKind::Bounce, board.bounce),
        "reach guard: the response must have bounced the artifact, or the slot stays legal \
         and this row tests nothing"
    );
    // The bounce resolves (its own receipt is Resolved); the Welder ability
    // fizzles (see the doc comment), so its receipt is AllTargetsIllegal.
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved {
                outcome: StackResolutionOutcome::AllTargetsIllegal,
                ..
            }
        )),
        "the Welder ability fizzles once its anchor target is illegal"
    );
    assert!(
        !resolved(&events, EffectKind::Sacrifice, board.welder),
        "the fizzled ability dispatches no sacrifice leg"
    );
    assert!(
        !resolved(&events, EffectKind::ChangeZone, board.welder),
        "the fizzled ability dispatches no return leg"
    );
    assert!(
        board.runner.state().stack.is_empty(),
        "ability leaves the stack"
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
    assert!(
        !board.runner.state().cost_payment_failed_flag,
        "a fizzled action must not mark the chain as failed"
    );
}

/// CR 608.2b: with the graveyard target exiled in response, the strict
/// all-targets gate blocks everything — the battlefield artifact is not
/// sacrificed. Both legs still dispatch (their events fire); only their
/// effects are empty. Mirror of the battlefield-illegal test above.
#[test]
fn goblin_welder_does_nothing_when_graveyard_target_is_illegal() {
    let mut board = setup();
    let ability_index = activated_index(&board);

    let events = drive_with_response(
        &mut board.runner,
        GameAction::ActivateAbility {
            source_id: board.welder,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
        &[board.p0_artifact, board.p0_gy_a],
        Some(PriorityResponse {
            player: P1,
            instant: board.purge,
            target: board.p0_gy_a,
        }),
    );

    assert!(
        resolved(&events, EffectKind::ChangeZone, board.purge),
        "reach guard: the response must have exiled the graveyard card, or the slot stays legal \
         and this row tests nothing"
    );
    assert!(
        all_stack_resolved(&events, StackResolutionOutcome::Resolved),
        "the ability resolves (one legal target, so no fizzle) rather than being countered"
    );
    assert!(
        resolved(&events, EffectKind::Sacrifice, board.welder),
        "the sacrifice leg dispatches (resolve-empty) rather than skipping"
    );
    assert!(
        resolved(&events, EffectKind::ChangeZone, board.welder),
        "the return leg dispatches (resolve-empty) rather than skipping"
    );
    assert!(
        board.runner.state().stack.is_empty(),
        "ability resolves fully"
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
    assert!(
        !board.runner.state().cost_payment_failed_flag,
        "a gated action that did nothing must not mark the chain as failed"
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

/// CR 608.2c + CR 101.2: the sacrifice and the return are simultaneous, so
/// a sacrificed Grafdigger's Cage still prohibits the paired entry — the
/// artifact creature card stays in the graveyard while the Cage itself is
/// sacrificed. (Sequential "sacrifice, then return" pairs dodge; the
/// simultaneous pair must not.)
#[test]
fn goblin_welder_cannot_dodge_grafdiggers_cage_by_sacrificing_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let welder = scenario
        .add_creature(P0, "Goblin Welder", 1, 1)
        .from_oracle_text(GOBLIN_WELDER_ORACLE)
        .id();
    let cage = scenario
        .add_artifact_from_oracle(P0, "Grafdigger's Cage", GRAFDIGGER_CAGE_ORACLE)
        .id();
    let creature = scenario
        .add_creature_to_graveyard(P0, "GY Ornithopter", 0, 2)
        .as_artifact_creature()
        .id();
    let bauble = scenario.add_artifact_to_graveyard(P0, "GY Bauble").id();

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

    let mut saw_slot_a = false;
    let mut saw_slot_b = false;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { ref selection, .. } => {
                if selection.current_slot == 0 {
                    assert!(
                        selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(cage)),
                        "slot A offers the Cage: {:?}",
                        selection.current_legal_targets
                    );
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(cage)),
                        })
                        .expect("target the Cage");
                    saw_slot_a = true;
                } else {
                    assert!(
                        selection
                            .current_legal_targets
                            .contains(&TargetRef::Object(creature)),
                        "slot B offers the artifact creature card: {:?}",
                        selection.current_legal_targets
                    );
                    runner
                        .act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(creature)),
                        })
                        .expect("target the artifact creature card");
                    saw_slot_b = true;
                }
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

    assert!(saw_slot_a && saw_slot_b, "both slots were announced");
    assert!(runner.state().stack.is_empty(), "ability resolves fully");
    assert_eq!(
        runner.state().objects[&cage].zone,
        Zone::Graveyard,
        "the targeted Cage is sacrificed"
    );
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Graveyard,
        "the sacrificed Cage still prohibits the simultaneous entry"
    );
    assert_eq!(
        runner.state().objects[&bauble].zone,
        Zone::Graveyard,
        "the untargeted graveyard card stays put"
    );
}
