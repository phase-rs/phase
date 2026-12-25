//! CR 805.10b: on a shared team turn the active TEAM declares attackers as one
//! combined attack. The declare-attackers window parks on the attacking team's
//! representative, but any living member of that team may submit it — the ally
//! drives the declaration, not just the host. Each optional attack cost is
//! then decided by its own attacker's controller (CR 701.43d exert,
//! CR 702.154 enlist), so the follow-up prompts follow the attacker across
//! controllers instead of wedging on the holder.
//!
//! 2HG seating (`FormatConfig::two_headed_giant()`, 4 players): P0+P1 are team
//! A, P2+P3 team B (see `game::topology::teammates`).

use engine::game::combat::AttackTarget;
use engine::game::derived_views::derive_views;
use engine::game::engine as game_engine;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::DecisionBinding;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{AutoPassRequest, FirstPass, TurnBoundary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoice, InteractionChoiceId, InteractionId, InteractionOpportunityResponse,
    InteractionPresentationSurface, InteractionRelation, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionSubmission, ViewerInteraction,
};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const COALITION_SKYKNIGHT: &str = "Flying\nEnlist (As this creature attacks, you may tap a nonattacking creature you control without summoning sickness. When you do, add its power to this creature's until end of turn.)";

fn team_board() -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

/// Drive the runner from its precombat main to the declare-attackers window,
/// passing each holding team together (CR 805.5b).
fn drive_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..40 {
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

/// Submit one attacker→target edge through the typed interaction
/// authority using the issued opaque ids.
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

fn declare_as(
    runner: &mut GameRunner,
    actor: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
) -> Result<engine::types::ActionResult, engine::game::engine::EngineError> {
    game_engine::apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )
}

fn attackers_of(runner: &GameRunner) -> Vec<(ObjectId, AttackTarget)> {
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

/// CR 805.10b: the ally submits the combined declaration through the
/// authenticated boundary while the window sits on the host — both teammates'
/// creatures attack as one combined attack.
#[test]
fn ally_submits_the_combined_declaration() {
    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let ally_bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach: team A's turn, parked on its representative"
    );
    drive_to_declare_attackers(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "reach: the window parks on the host, got {:?}",
        runner.state().waiting_for
    );

    declare_as(
        &mut runner,
        P1,
        &[
            (host_bear, AttackTarget::Player(P2)),
            (ally_bear, AttackTarget::Player(P3)),
        ],
    )
    .expect("the ally's declaration must be accepted on the team window");

    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(host_bear, AttackTarget::Player(P2))),
        "the host's creature attacks through the ally's submission: {committed:?}"
    );
    assert!(
        committed.contains(&(ally_bear, AttackTarget::Player(P3))),
        "the ally's creature attacks through the ally's submission: {committed:?}"
    );
    assert!(
        runner.state().objects[&ally_bear].tapped,
        "CR 508.1f: declared attackers tap"
    );
    // CR 508.2: the active team receives priority after the declaration.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration completes to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The host stages only their own
/// creature; the step does NOT complete — the prompt moves to the ally with
/// the staged creature excluded. The ally stages theirs, the merged set
/// commits, and both creatures attack.
#[test]
fn sequential_team_declaration_commits_both_shares() {
    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let ally_bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(&mut runner, P0, &[(host_bear, AttackTarget::Player(P2))])
        .expect("the host's partial share must stage");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, ref valid_attacker_ids, .. }
                if player == P1
                    && !valid_attacker_ids.contains(&host_bear)
                    && valid_attacker_ids.contains(&ally_bear)
        ),
        "the ally must be prompted next with the staged bear excluded, got {:?}",
        runner.state().waiting_for
    );

    declare_as(&mut runner, P1, &[(ally_bear, AttackTarget::Player(P3))])
        .expect("the ally's share must stage");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the merged declaration completes to priority, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(host_bear, AttackTarget::Player(P2))),
        "the host's staged share attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(ally_bear, AttackTarget::Player(P3))),
        "the ally's staged share attacks: {committed:?}"
    );
    assert!(
        runner.state().objects[&host_bear].tapped && runner.state().objects[&ally_bear].tapped,
        "CR 508.1f: both declared attackers tap"
    );
}

/// A staged teammate cannot stage again: the share is locked once confirmed,
/// so a duplicate submission is rejected instead of silently replacing the
/// first share.
#[test]
fn staged_teammate_cannot_resubmit() {
    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(&mut runner, P0, &[(host_bear, AttackTarget::Player(P2))])
        .expect("the host's share must stage");
    assert!(
        declare_as(&mut runner, P0, &[(host_bear, AttackTarget::Player(P2))]).is_err(),
        "a staged teammate's resubmission must be rejected"
    );
}

/// The host's own submission keeps working exactly as before.
#[test]
fn host_submission_still_accepted() {
    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let ally_bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(
        &mut runner,
        P0,
        &[
            (host_bear, AttackTarget::Player(P2)),
            (ally_bear, AttackTarget::Player(P2)),
        ],
    )
    .expect("the host's declaration must be accepted");

    assert_eq!(attackers_of(&runner).len(), 2);
}

/// The ally is offered declaration candidates while the window sits on the
/// host; the opposing team is offered nothing.
#[test]
fn teammate_sees_declaration_candidates_on_the_team_window() {
    let mut sc = team_board();
    sc.add_creature(P0, "Host Bear", 2, 2).id();
    sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    let (ally_actions, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P1);
    assert!(
        ally_actions
            .iter()
            .any(|action| matches!(action, GameAction::DeclareAttackers { .. })),
        "P1 must be offered declarations on the team window, got {ally_actions:?}"
    );
    let (foe_actions, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P2);
    assert!(
        !foe_actions
            .iter()
            .any(|action| matches!(action, GameAction::DeclareAttackers { .. })),
        "P2 must not be offered declarations on team A's window"
    );
}

/// The client projection names both living teammates (with identity actors)
/// on the team window, so the ally's confirm controls stay eligible while
/// the window sits on the host.
#[test]
fn declare_attackers_bindings_name_the_attacking_team() {
    let mut sc = team_board();
    sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    assert_eq!(
        derive_views(runner.state(), None).declare_attackers_decision_bindings,
        vec![
            DecisionBinding {
                semantic_owner: P0,
                authorized_actor: P0,
            },
            DecisionBinding {
                semantic_owner: P1,
                authorized_actor: P1,
            },
        ]
    );
}

/// CR 701.43d: the optional "exert as it attacks" cost is decided by the
/// attacker's controller. The host submits the combined declaration, but the
/// exert prompt for the ally's Khenra Scrapper is addressed to the ally —
/// parking it on the host would wedge, since the permission check requires
/// the decider to control the attacker.
#[test]
fn exert_choice_routes_to_the_attackers_controller() {
    use engine::types::ability::Effect;
    use engine::types::triggers::TriggerMode;

    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let khenra = sc.add_real_card(
        P1,
        "Khenra Scrapper",
        Zone::Battlefield,
        shared_card_db().expect("printed fixture"),
    );
    let mut runner = sc.build();

    // Reach guard: the fixture parses to an exert-as-attack trigger.
    let object = &runner.state().objects[&khenra];
    assert!(
        object.trigger_definitions.iter_unchecked().any(|entry| {
            entry.definition.mode == TriggerMode::Exerted
                && entry
                    .definition
                    .execute
                    .as_deref()
                    .is_some_and(|ability| matches!(ability.effect.as_ref(), Effect::Pump { .. }))
        }),
        "SHAPE: Khenra Scrapper must parse to an exert-as-attack pump: {:#?}",
        object.trigger_definitions
    );

    drive_to_declare_attackers(&mut runner);
    declare_as(
        &mut runner,
        P0,
        &[
            (host_bear, AttackTarget::Player(P2)),
            (khenra, AttackTarget::Player(P2)),
        ],
    )
    .expect("the host's combined declaration must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ExertChoice { player, attacker, .. }
                if player == P1 && attacker == khenra
        ),
        "the exert prompt must address the ally, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseExert { exert: true },
    )
    .expect("the ally's exert answer must be accepted");
    assert!(
        runner.state().exerted_this_turn.contains(&khenra),
        "CR 701.43d: the ally paid the exert cost for their own attacker"
    );
}

/// CR 702.154: Enlist is decided by the attacking creature's controller. The
/// ally submits the declaration and then enlists their own helper — the whole
/// flow completes without the host touching the prompt.
#[test]
fn enlist_choice_routes_to_the_attackers_controller() {
    let mut sc = team_board();
    let skyknight = sc
        .add_creature_from_oracle(P1, "Coalition Skyknight", 2, 2, COALITION_SKYKNIGHT)
        .id();
    let helper = sc.add_creature(P1, "Helper", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(&mut runner, P1, &[(skyknight, AttackTarget::Player(P2))])
        .expect("the ally's declaration must be accepted");
    // CR 805.10b: the ally staged only their share, so the declaration is
    // incomplete — the prompt moves to the host, excluding the staged attacker.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, ref valid_attacker_ids, .. }
                if player == P0 && !valid_attacker_ids.contains(&skyknight)
        ),
        "the host must be prompted next, got {:?}",
        runner.state().waiting_for
    );
    declare_as(&mut runner, P0, &[]).expect("the host stages an empty share");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EnlistChoice { player, attacker, ref eligible, .. }
                if player == P1 && attacker == skyknight && eligible.contains(&helper)
        ),
        "the enlist prompt must address the ally, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseEnlist {
            target: Some(helper),
        },
    )
    .expect("the ally's enlist answer must be accepted");
    assert!(
        runner.state().objects[&helper].tapped,
        "CR 702.154b: the enlisted helper taps to pay the attack cost"
    );
}

/// CR 702.154 + CR 805.10b: successive Enlist prompts follow each
/// attacker's controller across the team. The host's skyknight and the
/// ally's skyknight attack together; the first prompt addresses the
/// host, and answering it advances the queue to the ally's prompt
/// instead of wedging or re-addressing the holder.
#[test]
fn mixed_enlist_queue_visits_both_controllers_in_order() {
    let mut sc = team_board();
    let host_skyknight = sc
        .add_creature_from_oracle(P0, "Coalition Skyknight", 2, 2, COALITION_SKYKNIGHT)
        .id();
    let host_helper = sc.add_creature(P0, "Host Helper", 2, 2).id();
    let ally_skyknight = sc
        .add_creature_from_oracle(P1, "Coalition Skyknight", 2, 2, COALITION_SKYKNIGHT)
        .id();
    let ally_helper = sc.add_creature(P1, "Ally Helper", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(
        &mut runner,
        P1,
        &[
            (host_skyknight, AttackTarget::Player(P2)),
            (ally_skyknight, AttackTarget::Player(P2)),
        ],
    )
    .expect("the ally's combined declaration must be accepted");
    // CR 805.10b: the helpers are still undeclared, so the declaration is
    // incomplete — the prompt moves to the host with both skyknights excluded.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, ref valid_attacker_ids, .. }
                if player == P0
                    && !valid_attacker_ids.contains(&host_skyknight)
                    && !valid_attacker_ids.contains(&ally_skyknight)
        ),
        "the host must be prompted next, got {:?}",
        runner.state().waiting_for
    );
    declare_as(&mut runner, P0, &[]).expect("the host stages an empty share");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EnlistChoice { player, attacker, .. }
                if player == P0 && attacker == host_skyknight
        ),
        "first prompt addresses the host's attacker, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseEnlist {
            target: Some(host_helper),
        },
    )
    .expect("the host's enlist answer must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EnlistChoice { player, attacker, .. }
                if player == P1 && attacker == ally_skyknight
        ),
        "second prompt addresses the ally's attacker, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseEnlist {
            target: Some(ally_helper),
        },
    )
    .expect("the ally's enlist answer must be accepted");
    assert!(
        runner.state().objects[&host_helper].tapped && runner.state().objects[&ally_helper].tapped,
        "CR 702.154b: both enlisted helpers tap to pay the attack costs"
    );
}

/// A combined attack with one exert creature per teammate walks the prompt
/// across both controllers in declaration order: the ally answers first,
/// then the host.
#[test]
fn mixed_exert_queue_visits_both_controllers_in_order() {
    let mut sc = team_board();
    let host_khenra = sc.add_real_card(
        P0,
        "Khenra Scrapper",
        Zone::Battlefield,
        shared_card_db().expect("printed fixture"),
    );
    let ally_khenra = sc.add_real_card(
        P1,
        "Khenra Scrapper",
        Zone::Battlefield,
        shared_card_db().expect("printed fixture"),
    );
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(
        &mut runner,
        P1,
        &[
            (ally_khenra, AttackTarget::Player(P2)),
            (host_khenra, AttackTarget::Player(P3)),
        ],
    )
    .expect("the ally's combined declaration must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ExertChoice { player, attacker, .. }
                if player == P1 && attacker == ally_khenra
        ),
        "first prompt addresses the ally's attacker, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseExert { exert: false },
    )
    .expect("the ally declines their own exert");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ExertChoice { player, attacker, .. }
                if player == P0 && attacker == host_khenra
        ),
        "second prompt addresses the host's attacker, got {:?}",
        runner.state().waiting_for
    );

    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseExert { exert: false },
    )
    .expect("the host declines their own exert");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::ExertChoice { .. }),
        "the exert queue drains after both controllers answer, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 805.10b: the attack declaration is team-owned, but the auto-pass
/// preference it carries is per-seat. The ally's Pass Turn during the
/// shared window stores under the ally — the representative's auto-pass
/// and pass-turn shortcuts are untouched — and the ally can still submit
/// the attack afterwards.
#[test]
fn ally_pass_turn_during_declare_attackers_binds_the_ally() {
    let mut sc = team_board();
    let ally_bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "reach: parked on the shared declaration window"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P0),
        "reach: the host holds no auto-pass yet"
    );

    // A Declare Attackers phase stop keeps the prompt open while armed.
    runner.state_mut().phase_stops.insert(
        P0,
        vec![PhaseStop {
            phase: Phase::DeclareAttackers,
            scope: PhaseStopScope::AllTurns,
        }],
    );
    // The representative arms their own request first (holder installs own).
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::UnlessResponse,
            },
        },
    )
    .expect("the representative arms their own request");
    assert!(
        runner.state().phase_stop_hit(P0),
        "reach: the Declare Attackers stop held at install time"
    );
    assert!(
        runner
            .state()
            .pass_turn_shortcuts
            .get(&P0)
            .is_some_and(|record| record.consumed_step == Some(Phase::DeclareAttackers)),
        "R10-F3: the install-time stop hit marks the step consumed"
    );

    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: FirstPass::UnlessResponse,
            },
        },
    )
    .expect("the ally may set their own auto-pass on the shared window");
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the host's own arming is in place"
    );
    assert!(
        runner
            .state()
            .pass_turn_shortcuts
            .get(&P0)
            .is_some_and(|record| record.released_window.is_none()),
        "the host's live shortcut record is in place"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "the preference stores under the acting ally"
    );

    // N6: the acting ally's deliberate declaration clears their own
    // request — preference cleanup resolves through the same owner
    // authority as the store, not the parked holder.
    declare_as(&mut runner, P1, &[(ally_bear, AttackTarget::Player(P2))])
        .expect("the ally still submits the attack afterwards");
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "the ally's deliberate declaration clears their own request"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the representative's live request survives the ally's declaration"
    );
    assert!(
        runner
            .state()
            .pass_turn_shortcuts
            .get(&P0)
            .is_some_and(|record| record.released_window.is_none()),
        "the representative's live shortcut record survives the ally's declaration"
    );
    assert!(
        attackers_of(&runner)
            .iter()
            .any(|(attacker, _)| *attacker == ally_bear),
        "the ally's bear attacks"
    );
}

/// R2-F10: the representative's typed submission commits through the
/// interaction authority — issued opportunity, opaque ids, actor
/// recheck, relation decode, reducer.
#[test]
fn representative_typed_attack_submission_commits_attackers() {
    let mut sc = team_board();
    let bear = sc.add_creature(P0, "Host Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("typed-attack-rep".to_string()),
    )
    .expect("authority binds");
    let filtered = filter_state_for_viewer(runner.state(), P0);
    let view = derive_viewer_interaction(runner.state(), &filtered, P0);
    let (interaction_id, candidates) = attack_relations_opportunity(&view);
    submit_attack_as(
        &mut runner,
        P0,
        interaction_id,
        choice_id_for_object(&candidates, bear),
        choice_id_for_player_seat(&candidates, P2.0),
    )
    .expect("the representative's typed submission commits");
    assert!(
        attackers_of(&runner)
            .iter()
            .any(|(attacker, _)| *attacker == bear),
        "the typed submission commits the intended attacker"
    );
}

/// R2-F10 + R2-F1: the ally's typed submission commits through the
/// interaction authority; their own live request is cleared while the
/// representative's live request and shortcut record survive.
#[test]
fn ally_typed_attack_submission_commits_and_clears_own_request() {
    let mut sc = team_board();
    let bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("typed-attack-ally".to_string()),
    )
    .expect("authority binds");

    runner.state_mut().phase_stops.insert(
        P0,
        vec![PhaseStop {
            phase: Phase::DeclareAttackers,
            scope: PhaseStopScope::AllTurns,
        }],
    );
    for actor in [P0, P1] {
        game_engine::apply(
            runner.state_mut(),
            actor,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: FirstPass::UnlessResponse,
                },
            },
        )
        .expect("each teammate arms their own request");
    }

    let filtered = filter_state_for_viewer(runner.state(), P1);
    let view = derive_viewer_interaction(runner.state(), &filtered, P1);
    let (interaction_id, candidates) = attack_relations_opportunity(&view);
    submit_attack_as(
        &mut runner,
        P1,
        interaction_id,
        choice_id_for_object(&candidates, bear),
        choice_id_for_player_seat(&candidates, P2.0),
    )
    .expect("the ally's typed submission commits");
    assert!(
        attackers_of(&runner)
            .iter()
            .any(|(attacker, _)| *attacker == bear),
        "the typed submission commits the intended attacker"
    );
    assert!(
        !runner.state().auto_pass.contains_key(&P1),
        "the ally's deliberate typed declaration clears their own request"
    );
    assert!(
        runner.state().auto_pass.contains_key(&P0),
        "the representative's live request survives the ally's declaration"
    );
    assert!(
        runner
            .state()
            .pass_turn_shortcuts
            .get(&P0)
            .is_some_and(|record| record.released_window.is_none()),
        "the representative's live shortcut record survives the ally's declaration"
    );
}

/// R2-F10: an opponent's submission of the team's live capability is
/// rejected at the actor check without committing an attack.
#[test]
fn opponent_typed_attack_submission_is_rejected_without_committing() {
    let mut sc = team_board();
    let bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("typed-attack-foe".to_string()),
    )
    .expect("authority binds");

    let filtered = filter_state_for_viewer(runner.state(), P1);
    let view = derive_viewer_interaction(runner.state(), &filtered, P1);
    let (interaction_id, candidates) = attack_relations_opportunity(&view);
    submit_attack_as(
        &mut runner,
        P2,
        interaction_id,
        choice_id_for_object(&candidates, bear),
        choice_id_for_player_seat(&candidates, P2.0),
    )
    .expect_err("the opponent cannot use the team's live capability");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "the window stays open after the rejected submission"
    );
    if let Some(combat) = runner.state().combat.as_ref() {
        assert!(
            combat.attackers.is_empty(),
            "no attack committed by the rejected submission"
        );
    }
}

/// CR 506.5 + CR 805.10b: a companion requirement ("can't attack alone") is
/// a whole-declaration property, so it is judged only at completion. One
/// teammate stages Grizzly Bears and the other then submits Mogg Flunkies —
/// the share is accepted, and the merged pair attacks. The reverse order
/// works too: the lone Flunkies stages first and the Bears complete it.
#[test]
fn companion_creatures_attack_together_from_separate_shares() {
    const MOGG_FLUNKIES: &str = "This creature can't attack or block alone.";
    for ally_first in [false, true] {
        let mut sc = team_board();
        let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
        let ally_flunkies = sc
            .add_creature_from_oracle(P1, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
            .id();
        let mut runner = sc.build();
        drive_to_declare_attackers(&mut runner);

        let (first, first_attacks, second, second_attacks) = if ally_first {
            (
                P1,
                vec![(ally_flunkies, AttackTarget::Player(P2))],
                P0,
                vec![(host_bear, AttackTarget::Player(P2))],
            )
        } else {
            (
                P0,
                vec![(host_bear, AttackTarget::Player(P2))],
                P1,
                vec![(ally_flunkies, AttackTarget::Player(P2))],
            )
        };
        declare_as(&mut runner, first, &first_attacks)
            .expect("a companion share must stage even when it cannot attack alone");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ),
            "the declaration must stay open for the teammate, got {:?}",
            runner.state().waiting_for
        );
        declare_as(&mut runner, second, &second_attacks)
            .expect("the teammate's share must complete the declaration");
        let committed = attackers_of(&runner);
        assert!(
            committed.contains(&(host_bear, AttackTarget::Player(P2))),
            "ally_first={ally_first}: the Bears attack: {committed:?}"
        );
        assert!(
            committed.contains(&(ally_flunkies, AttackTarget::Player(P2))),
            "ally_first={ally_first}: the Flunkies attack beside them: {committed:?}"
        );
    }
}

/// CR 805.10b + CR 508.1d: a completion failure with other shares staged
/// reopens the whole declaration as a successful step — clearing every share
/// and re-parking on the first declarer — instead of wedging on a locked
/// share the failing seat cannot amend. Crawlspace caps the combat at two
/// attackers while the ally's Juggernaut must attack: the capped combination
/// cannot complete, so the team rebuilds with one fewer Bear and finishes.
#[test]
fn capped_completion_failure_reopens_the_whole_declaration() {
    const CRAWLSPACE: &str = "No more than two creatures can attack you each combat.";
    const JUGGERNAUT: &str = "Juggernaut attacks each combat if able.";
    let mut sc = team_board();
    let bear_one = sc.add_creature(P0, "Bear One", 2, 2).id();
    let bear_two = sc.add_creature(P0, "Bear Two", 2, 2).id();
    let juggernaut = sc
        .add_creature_from_oracle(P1, "Juggernaut", 5, 3, JUGGERNAUT)
        .id();
    sc.add_enchantment_from_oracle(P2, "Crawlspace", CRAWLSPACE);
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    // The host stages both Bears (two is the cap); the declaration stays
    // open for the ally.
    declare_as(
        &mut runner,
        P0,
        &[
            (bear_one, AttackTarget::Player(P2)),
            (bear_two, AttackTarget::Player(P2)),
        ],
    )
    .expect("the host's capped share must stage");
    // Adding Juggernaut would break the cap, so the share is refused — the
    // pre-existing stage-time behavior for a combination that can never be
    // legal.
    match declare_as(&mut runner, P1, &[(juggernaut, AttackTarget::Player(P2))]) {
        Err(error) => assert!(
            format!("{error:?}").contains("No more than 2 creature(s)"),
            "the share must be refused for breaking the cap, got {error:?}"
        ),
        Ok(_) => panic!("three attackers break the two-attacker cap"),
    }
    // The ally stages empty instead: every living member has now staged, so
    // completion runs — and the requirement Juggernaut misses fails it. The
    // window must reopen for the whole team rather than wedge.
    declare_as(&mut runner, P1, &[]).expect("the empty share stages");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "the failed completion must re-park on the first declarer, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().staged_attack_declarations.is_empty(),
        "the failed completion must clear every staged share"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            reopened_reason, ..
        } => assert!(
            reopened_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("attack requirement(s)")),
            "the reopened prompt must carry the merged failure reason, got {reopened_reason:?}"
        ),
        other => panic!("expected the reopened prompt, got {other:?}"),
    }
    // Rebuild with one fewer Bear: the host's share stages, the ally's
    // Juggernaut completes, and the capped pair commits.
    declare_as(&mut runner, P0, &[(bear_one, AttackTarget::Player(P2))])
        .expect("the rebuilt share must stage");
    declare_as(&mut runner, P1, &[(juggernaut, AttackTarget::Player(P2))])
        .expect("Juggernaut must complete the rebuilt declaration");
    let committed = attackers_of(&runner);
    assert_eq!(
        committed.len(),
        2,
        "exactly the rebuilt pair attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(bear_one, AttackTarget::Player(P2))),
        "the kept Bear attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(juggernaut, AttackTarget::Player(P2))),
        "Juggernaut attacks exactly once: {committed:?}"
    );
}

/// CR 805.10b + CR 702.22d: an illegal band spanning two shares reopens the
/// whole declaration the same way. The host bands their Hero with the ally's
/// Bear but aims them at different players; the ally's share triggers
/// completion, the band fails it, and the team rebuilds without the band.
#[test]
fn illegal_band_reopens_the_whole_declaration() {
    use engine::types::keywords::Keyword;
    let mut sc = team_board();
    let hero = sc
        .add_creature(P0, "Benalish Hero", 1, 1)
        .with_keyword(Keyword::Banding)
        .id();
    let bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    // The host declares the Hero in a band with the Bear but aims the Hero
    // elsewhere; bands are completion-only, so the share stages.
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![(hero, AttackTarget::Player(P2))],
            bands: vec![vec![hero, bear]],
        },
    )
    .expect("a banded share stages before completion judges it");
    // The ally's share aims the Bear at the other head: the merged band is
    // illegal, so completion fails and the whole declaration reopens.
    declare_as(&mut runner, P1, &[(bear, AttackTarget::Player(P3))])
        .expect("the ally's share stages");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "the illegal band must re-park on the first declarer, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().staged_attack_declarations.is_empty(),
        "the illegal band must clear every staged share"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            reopened_reason, ..
        } => assert!(
            reopened_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("mixes attack targets")),
            "the reopened prompt must carry the band failure reason, got {reopened_reason:?}"
        ),
        other => panic!("expected the reopened prompt, got {other:?}"),
    }
    // Rebuild without the band: both shares stage and the pair commits.
    declare_as(&mut runner, P0, &[(hero, AttackTarget::Player(P2))])
        .expect("the rebuilt share must stage");
    declare_as(&mut runner, P1, &[(bear, AttackTarget::Player(P3))])
        .expect("the ally's share must complete the rebuilt declaration");
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(hero, AttackTarget::Player(P2))),
        "the Hero attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(bear, AttackTarget::Player(P3))),
        "the Bear attacks its own target: {committed:?}"
    );
}

/// CR 805.10b + CR 508.1d: two turn-boundary auto-passes do not replay the
/// declaration up to the loop cap. The second head holds must-attack
/// Juggernaut; both heads pre-commit to attacking with nothing. The two
/// empty shares complete to an illegal merged set, so the declaration
/// reopens at once with the failure reason — and the drive stops there
/// instead of re-staging the same auto shares. A player can then submit
/// Juggernaut to finish combat.
#[test]
fn two_auto_passes_hand_back_the_reopened_declaration() {
    const JUGGERNAUT: &str = "Juggernaut attacks each combat if able.";
    fn pass_turn(runner: &mut GameRunner, actor: PlayerId) {
        game_engine::apply(
            runner.state_mut(),
            actor,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: Default::default(),
                },
            },
        )
        .unwrap_or_else(|error| {
            panic!("{actor:?} must be able to pre-commit to attacking with nothing: {error:?}")
        });
    }

    let mut sc = team_board();
    let juggernaut = sc
        .add_creature_from_oracle(P1, "Juggernaut", 5, 3, JUGGERNAUT)
        .id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    // The second head passes first, then the first: the second install
    // drives both empty shares, the completion fails the requirement, and
    // the reopened prompt — not another auto share — is what comes back.
    pass_turn(&mut runner, P1);
    // Each journaled prompt install is one loop pass through the auto
    // drive: without the reopen break the drive re-stages the same auto
    // shares ~500 times (the empty-stack iteration cap), so the command
    // count bounds the loop, not the clock.
    let commands_before = runner
        .state()
        .resolved_rules_journal
        .next_command_ordinal()
        .0;
    pass_turn(&mut runner, P0);
    let commands_spent = runner
        .state()
        .resolved_rules_journal
        .next_command_ordinal()
        .0
        - commands_before;
    assert!(
        commands_spent < 50,
        "the reopened declaration must end the automatic drive, not replay it to the cap: {commands_spent} journal commands"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "the reopened declaration must be handed back promptly, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().staged_attack_declarations.is_empty(),
        "the reopened declaration must start from cleared shares"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            reopened_reason, ..
        } => assert!(
            reopened_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("attack requirement(s)")),
            "the reopened prompt must carry the failure reason, got {reopened_reason:?}"
        ),
        other => panic!("expected the reopened prompt, got {other:?}"),
    }
    // A player can submit Juggernaut to finish combat.
    declare_as(&mut runner, P0, &[(juggernaut, AttackTarget::Player(P2))])
        .expect("the combined share must stage");
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(juggernaut, AttackTarget::Player(P2))),
        "Juggernaut must attack exactly once: {committed:?}"
    );
    assert_eq!(committed.len(), 1, "only Juggernaut attacks: {committed:?}");
}

/// CR 805.10b: a game saved after the first share restores the staged share,
/// and the teammate's second share then commits both exactly once. A
/// serializer that dropped the staged field would restore an empty staged
/// map: the prompt would still name the ally, but the host's share would be
/// gone, so the ally's share could not complete the declaration.
#[test]
fn saved_declaration_resumes_and_commits_both_shares() {
    let mut sc = team_board();
    let host_bear = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let ally_bear = sc.add_creature(P1, "Ally Bear", 3, 3).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);

    declare_as(&mut runner, P0, &[(host_bear, AttackTarget::Player(P2))])
        .expect("the host's share must stage");
    let json =
        serde_json::to_string(runner.state()).expect("a mid-declaration game must serialize");
    let restored: engine::types::game_state::GameState =
        serde_json::from_str(&json).expect("a mid-declaration game must restore");
    assert!(
        restored.staged_attack_declarations.contains_key(&P0),
        "the host's staged share must survive the round trip"
    );
    *runner.state_mut() = restored;
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P1
        ),
        "the restored game must still owe the ally's share, got {:?}",
        runner.state().waiting_for
    );
    declare_as(&mut runner, P1, &[(ally_bear, AttackTarget::Player(P2))])
        .expect("the ally's share must complete the restored declaration");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the restored declaration must commit, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(host_bear, AttackTarget::Player(P2))),
        "the restored host share attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(ally_bear, AttackTarget::Player(P2))),
        "the ally share attacks: {committed:?}"
    );
}
