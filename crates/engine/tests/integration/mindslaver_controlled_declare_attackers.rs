//! CR 723.5 + CR 805.10b: on a controlled turn the controller declares
//! attackers through the normal boundaries, and the share is staged under
//! the controlled seat — in a two-player game and in Two-Headed Giant.
//!
//! The reducer keys the share to the decision owner the boundary authorized
//! (the controlled seat), never re-derived from the submitting connection:
//! re-deriving returned `WrongPlayer` whenever the two differed, so nobody
//! could declare attackers on the controlled turn.

use engine::game::combat::AttackTarget;
use engine::game::engine::{apply, apply_as_current};
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoice, InteractionChoiceId, InteractionId, InteractionOpportunityResponse,
    InteractionPresentationSurface, InteractionRelation, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionSubmission, ViewerInteraction,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

use super::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Advance to `active`'s pre-combat main with priority in hand, driving empty
/// combats on the way. Declaration prompts before the assertion turn are
/// submitted empty because nothing attacks until then.
fn advance_to_main(runner: &mut GameRunner, turn: u32, active_player: PlayerId) {
    for _ in 0..512 {
        let state = runner.state();
        if state.turn_number == turn
            && state.active_player == active_player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert!(state.stack.is_empty());
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty declaration");
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("never reached turn {turn} with {active_player:?} in the pre-combat main phase");
}

/// Drive the controlled seat's pre-combat priority to the declare-attackers
/// window. The pass loop submits through the controller automatically.
fn drive_controlled_to_declare_attackers(runner: &mut GameRunner, seat: PlayerId) {
    // Re-sync the window onto the controlled seat: installing control does
    // not itself re-derive `priority_player`, and the pass legality check
    // compares it against the controlled seat's authorized submitter.
    engine::game::public_state::sync_waiting_for(
        runner.state_mut(),
        &WaitingFor::Priority { player: seat },
    );
    for _ in 0..64 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

fn declare(
    runner: &mut GameRunner,
    actor: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
) -> Result<engine::types::ActionResult, engine::game::engine::EngineError> {
    apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )
}

fn committed_attackers(runner: &GameRunner) -> Vec<(ObjectId, AttackTarget)> {
    runner
        .state()
        .combat
        .as_ref()
        .expect("combat state present after the declaration")
        .attackers
        .iter()
        .map(|info| (info.object_id, info.attack_target))
        .collect()
}

/// Two-player game: P0 controls P1's turn (Mindslaver). The controller
/// declares P1's creature as an attacker — and may also decline to attack.
#[test]
fn mindslaver_controller_declares_through_both_boundaries() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    // CR 723: P0 controls P1's turn, installed once the controlled turn has
    // begun — a turn boundary retires the latch.
    // CR 723.3: the controlled player (P1) is still the active player.
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P1
        ),
        "reach: the prompt parks on the controlled player, got {:?}",
        runner.state().waiting_for
    );

    declare(&mut runner, P0, &[(bear, AttackTarget::Player(P0))])
        .expect("the controller declares through the collapsed boundary");
    assert!(
        committed_attackers(&runner).contains(&(bear, AttackTarget::Player(P0))),
        "the controlled player's creature attacks"
    );
    assert!(
        runner.state().objects[&bear].tapped,
        "CR 508.1f: the declared attacker taps"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration completes to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The seat-derived boundary (`apply_as_current`, the headless-driver path)
/// reaches the same declaration for the same controlled turn.
#[test]
fn mindslaver_controller_declares_through_the_seat_boundary() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);

    apply_as_current(
        runner.state_mut(),
        GameAction::DeclareAttackers {
            attacks: vec![(bear, AttackTarget::Player(P0))],
            bands: vec![],
        },
    )
    .expect("the seat boundary declares for the controlled turn");
    assert!(
        committed_attackers(&runner).contains(&(bear, AttackTarget::Player(P0))),
        "the controlled player's creature attacks"
    );
}

/// The controller may also decline: an empty declaration through the
/// controller completes combat with no attackers.
#[test]
fn mindslaver_controller_may_decline_to_attack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .expect("bear exists")
        .summoning_sick = false;
    advance_to_main(&mut runner, 3, P1);
    runner.state_mut().turn_decision_controller = Some(P0);
    drive_controlled_to_declare_attackers(&mut runner, P1);

    declare(&mut runner, P0, &[]).expect("the controller may stage no attack");
    assert!(
        committed_attackers(&runner).is_empty(),
        "no attackers were declared"
    );
}

/// Two-Headed Giant: an opponent controls one head (P0) on team A's turn.
/// CR 805.8 controls the whole team, so the controller stages each head's
/// share in turn; each share is staged under its own head, and the combined
/// declaration commits once every head has staged.
#[test]
fn controlled_head_declares_on_the_shared_turn() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, PlayerId(3)] {
        scenario.with_library_top(player, &["Swamp"; 12]);
    }
    let head_bear = scenario.add_creature(P0, "Head Bear", 2, 2).id();
    let mate_bear = scenario.add_creature(P1, "Mate Bear", 3, 3).id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);
    for id in [head_bear, mate_bear] {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("bear exists")
            .summoning_sick = false;
    }
    // P2 (opposing team) controls P0's decisions this turn.
    runner.state_mut().turn_decision_controller = Some(P2);
    drive_controlled_to_declare_attackers(&mut runner, P0);

    declare(&mut runner, P2, &[(head_bear, AttackTarget::Player(P2))])
        .expect("the controller declares the controlled head's creature");
    // The teammate still owes a share: the prompt moves to P1 with the
    // controlled head's creature excluded.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, ref valid_attacker_ids, .. }
                if player == P1 && !valid_attacker_ids.contains(&head_bear)
        ),
        "the teammate must be prompted next, got {:?}",
        runner.state().waiting_for
    );
    declare(&mut runner, P2, &[(mate_bear, AttackTarget::Player(P2))])
        .expect("the controller stages the second head's share");
    let committed = committed_attackers(&runner);
    assert!(
        committed.contains(&(head_bear, AttackTarget::Player(P2))),
        "the controlled head's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(mate_bear, AttackTarget::Player(P2))),
        "the teammate's creature attacks: {committed:?}"
    );
}

/// Find the attack-declaration Relations opportunity in a viewer
/// interaction, returning its id and candidates.
fn attack_relations_opportunity(
    view: &ViewerInteraction,
) -> (InteractionId, Vec<InteractionChoice>) {
    view.opportunities
        .iter()
        .find_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Relations { .. },
                candidates,
            } => Some((opportunity.interaction_id.clone(), candidates.clone())),
            _ => None,
        })
        .expect("the attack Relations opportunity is issued")
}

/// Opaque choice id of the candidate whose Object surface names `object`.
fn choice_id_for_object(candidates: &[InteractionChoice], object: ObjectId) -> InteractionChoiceId {
    candidates
        .iter()
        .find(|choice| {
            choice.surfaces.iter().any(|surface| {
                matches!(
                    surface,
                    InteractionPresentationSurface::Object { reference, .. }
                        if reference == &object.0.to_string()
                )
            })
        })
        .expect("the schema contains the requested object")
        .id
        .clone()
}

/// Opaque choice id of the candidate whose Player surface names `seat`.
fn choice_id_for_player_seat(candidates: &[InteractionChoice], seat: u8) -> InteractionChoiceId {
    candidates
        .iter()
        .find(|choice| {
            choice.surfaces.iter().any(|surface| {
                matches!(
                    surface,
                    InteractionPresentationSurface::Player { seat: s, .. } if *s == seat
                )
            })
        })
        .expect("the schema contains the requested player")
        .id
        .clone()
}

/// Submit one attacker→target edge through the typed interaction authority
/// using the issued opaque ids.
fn submit_attack_as(
    runner: &mut GameRunner,
    actor: PlayerId,
    interaction_id: InteractionId,
    attacker_choice: InteractionChoiceId,
    target_choice: InteractionChoiceId,
) -> Result<(), String> {
    submit_interaction(
        runner.state_mut(),
        actor,
        InteractionSubmission {
            interaction_id,
            response: InteractionResponse::Relations {
                relations: vec![InteractionRelation {
                    source_id: attacker_choice,
                    target_id: target_choice,
                    group: None,
                }],
            },
        },
    )
    .map(|_| ())
    .map_err(|error| format!("{error:?}"))
}

/// CR 723 + CR 805.8 + CR 805.10b: the printed Mindslaver ("You control
/// target player during that player's next turn") is activated, the game
/// advances to the controlled team's combat through public actions, and the
/// controller submits each head's share through the controller's own issued
/// interaction — where the authenticated actor (P2) differs from the
/// decision owner (P0, then P1) — until combat advances. Installing the latch
/// by hand would bypass the activation, and submitting through `apply`
/// would bypass the issued-interaction path.
#[test]
fn printed_mindslaver_controlled_shares_submit_through_issued_interactions() {
    let Some(db) = shared_card_db() else { return };
    let mut runner = super::pass_turn_siblings::controlled_team_run(db, |scenario, _db| {
        for (seat, name) in [(P0, "Head Bear"), (P1, "Mate Bear")] {
            scenario.add_creature(seat, name, 2, 2);
        }
    });
    for (_, object) in runner.state_mut().objects.iter_mut() {
        if object.name == "Head Bear" || object.name == "Mate Bear" {
            object.summoning_sick = false;
        }
    }
    let head_bear = runner
        .state()
        .objects
        .iter()
        .find(|(_, object)| object.controller == P0 && object.name == "Head Bear")
        .map(|(id, _)| *id)
        .expect("the controlled head's bear survives to its turn");
    let mate_bear = runner
        .state()
        .objects
        .iter()
        .find(|(_, object)| object.controller == P1 && object.name == "Mate Bear")
        .map(|(id, _)| *id)
        .expect("the teammate's bear survives to its turn");
    drive_controlled_to_declare_attackers(&mut runner, P0);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "reach: the controlled team's declaration parks on its first head, got {:?}",
        runner.state().waiting_for
    );

    // Each head's share goes through the controller's issued interaction:
    // the slot's authenticated actor is P2 while the decision owner is the
    // head. A reducer that re-derived the owner from the connection would
    // answer WrongPlayer here instead of staging the share.
    for (seat, bear, session) in [
        (P0, head_bear, "mindslaver-issued-head"),
        (P1, mate_bear, "mindslaver-issued-mate"),
    ] {
        bind_interaction_authority(
            runner.state_mut(),
            InteractionSessionId(session.to_string()),
        )
        .expect("authority binds");
        let filtered = filter_state_for_viewer(runner.state(), P2);
        let view = derive_viewer_interaction(runner.state(), &filtered, P2);
        assert!(
            view.can_submit,
            "reach: the controller is issued the {seat:?} head's declaration"
        );
        let (interaction_id, candidates) = attack_relations_opportunity(&view);
        submit_attack_as(
            &mut runner,
            P2,
            interaction_id,
            choice_id_for_object(&candidates, bear),
            choice_id_for_player_seat(&candidates, P3.0),
        )
        .unwrap_or_else(|error| {
            panic!("the controller's issued {seat:?} share must stage: {error}")
        });
    }

    let committed = committed_attackers(&runner);
    assert!(
        committed.contains(&(head_bear, AttackTarget::Player(P3))),
        "the controlled head's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(mate_bear, AttackTarget::Player(P3))),
        "the teammate's creature attacks: {committed:?}"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "combat advances past the controlled declaration, got {:?}",
        runner.state().waiting_for
    );
}
