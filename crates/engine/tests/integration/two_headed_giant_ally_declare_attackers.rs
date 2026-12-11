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
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::DecisionBinding;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{AutoPassRequest, FirstPass, TurnBoundary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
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
        !runner.state().auto_pass.contains_key(&P0),
        "the host's auto-pass must be unchanged by the ally's submission"
    );
    assert!(
        !runner.state().pass_turn_shortcuts.contains_key(&P0),
        "the host's pass-turn shortcuts must be unchanged"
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
        attackers_of(&runner)
            .iter()
            .any(|(attacker, _)| *attacker == ally_bear),
        "the ally's bear attacks"
    );
}
