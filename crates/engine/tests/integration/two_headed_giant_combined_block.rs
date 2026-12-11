//! CR 805.10d: in Two-Headed Giant the defending TEAM declares blockers as one
//! combined block — creatures controlled by any defending player can block a
//! creature attacking any player on the defending team, and the combined set
//! must be legal as a whole (menace counts both teammates' blockers).
//!
//! 2HG seating (`FormatConfig::two_headed_giant()`, 4 players): P0+P1 are team
//! A, P2+P3 team B (see `game::topology::teammates`).

use engine::game::combat::{block_requirements_for_player, AttackTarget};
use engine::game::engine as game_engine;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::StaticDefinition;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{
    BlockExceptionKind, CombatAloneAction, CombatAloneRequirement, StaticMode,
};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn team_board() -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

/// Drive from the precombat main to the declare-attackers window, passing each
/// holding team together (CR 805.5b).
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

/// Drive from the post-declaration priority window to the declare-blockers
/// window, passing each holding team together (CR 805.5b).
fn drive_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..40 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected priority or declare blockers, got {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

fn declare_attackers_as(
    runner: &mut GameRunner,
    actor: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
) {
    game_engine::apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )
    .expect("the declaration must be accepted");
}

fn declare_blockers_as(
    runner: &mut GameRunner,
    actor: PlayerId,
    assignments: &[(ObjectId, ObjectId)],
) -> Result<engine::types::ActionResult, engine::game::engine::EngineError> {
    game_engine::apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareBlockers {
            assignments: assignments.to_vec(),
        },
    )
}

/// The prompted defender, their valid blocker ids, and each blocker's valid
/// targets. Factored out so the prompt helper's signature stays simple.
type BlockerPromptView = (PlayerId, Vec<ObjectId>, Vec<(ObjectId, Vec<ObjectId>)>);

fn blocker_prompt(runner: &GameRunner) -> BlockerPromptView {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            player,
            valid_blocker_ids,
            valid_block_targets,
            ..
        } => (
            *player,
            valid_blocker_ids.clone(),
            valid_block_targets
                .iter()
                .map(|(blocker, targets)| (*blocker, targets.clone()))
                .collect(),
        ),
        other => panic!("expected DeclareBlockers, got {other:?}"),
    }
}

/// CR 805.10a + CR 805.10d: only P2 is attacked, but P3 is a defending player
/// too — P3 is prompted after P2 and may block the creature attacking P2 with
/// their own creature.
#[test]
fn unattacked_teammate_is_prompted_and_can_block_for_the_team() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let _p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();
    assert_eq!(runner.state().active_player, P0, "reach: team A attacks");

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(
        first,
        P2,
        "the attacked defender declares first, got {:?}",
        runner.state().waiting_for
    );
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline to block");

    let (second, valid_ids, valid_targets) = blocker_prompt(&runner);
    assert_eq!(
        second,
        P3,
        "the unattacked teammate must be prompted next, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        valid_ids.contains(&p3_blocker),
        "P3's creature is a valid blocker in their prompt: {valid_ids:?}"
    );
    assert!(
        valid_targets
            .iter()
            .any(|(blocker, targets)| *blocker == p3_blocker && targets.contains(&attacker)),
        "P3's creature may block the attacker aimed at P2: {valid_targets:?}"
    );

    declare_blockers_as(&mut runner, P3, &[(p3_blocker, attacker)])
        .expect("P3 blocks for the defending team");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&attacker)
            .is_some_and(|blockers| blockers.contains(&p3_blocker)),
        "the team block is recorded: {:?}",
        combat.blocker_assignments
    );
    let _ = P1;
}

/// CR 702.111b + CR 805.10d: a menace attacker may be blocked by one creature
/// from each defending teammate — the combined block is legal as a whole, so
/// the first teammate's single blocker is not rejected for failing the floor
/// on its own.
#[test]
fn menace_block_can_be_split_across_defending_teammates() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Menace Bear", 3, 3).menace().id();
    let p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(first, P2, "reach: the attacked defender declares first");
    declare_blockers_as(&mut runner, P2, &[(p2_blocker, attacker)])
        .expect("the first half of a split menace block must be accepted");

    let (second, _, _) = blocker_prompt(&runner);
    assert_eq!(
        second,
        P3,
        "the teammate declares next, got {:?}",
        runner.state().waiting_for
    );
    declare_blockers_as(&mut runner, P3, &[(p3_blocker, attacker)])
        .expect("the second half completes the menace floor");

    let combat = runner.state().combat.as_ref().expect("combat state");
    let blockers = combat
        .blocker_assignments
        .get(&attacker)
        .expect("the menace attacker is blocked");
    assert!(
        blockers.contains(&p2_blocker) && blockers.contains(&p3_blocker),
        "both teammates' creatures block: {blockers:?}"
    );
}

/// CR 802.4 + CR 802.4b: without shared team turns there is no combined
/// block — each defending player is judged on their own declaration alone,
/// ignoring other players' blocks. A single blocker on a menace attacker is
/// rejected immediately even though another defending player has yet to
/// declare (they may not block this attacker at all).
#[test]
fn menace_floor_stays_per_defender_without_shared_team_turns() {
    let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    sc.at_phase(Phase::PreCombatMain);
    let attacker = sc.add_creature(P0, "Menace Bear", 3, 3).menace().id();
    let other_attacker = sc.add_creature(P0, "Plain Bear", 2, 2).id();
    let p1_blocker = sc.add_creature(PlayerId(1), "P1 Wall", 0, 4).id();
    let _p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (attacker, AttackTarget::Player(PlayerId(1))),
            (other_attacker, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(
        first,
        PlayerId(1),
        "reach: the first attacked defender declares first in APNAP order"
    );
    let error = declare_blockers_as(&mut runner, PlayerId(1), &[(p1_blocker, attacker)])
        .expect_err("a lone block on a menace attacker is illegal on its own");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
}

/// CR 702.111b + CR 805.10d: a split block that is never completed is still
/// illegal — when the last defending teammate declines, the floor is enforced
/// against the combined set, and that teammate can then complete it.
#[test]
fn incomplete_split_menace_block_is_rejected_at_the_last_defender() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Menace Bear", 3, 3).menace().id();
    let p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_blocker, attacker)])
        .expect("the first half of a split menace block must be accepted");
    let (second, _, _) = blocker_prompt(&runner);
    assert_eq!(second, P3, "reach: the teammate declares last");

    let error = declare_blockers_as(&mut runner, P3, &[])
        .expect_err("declining leaves the combined block below the menace floor");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
    let (still, _, _) = blocker_prompt(&runner);
    assert_eq!(
        still,
        P3,
        "the prompt stays with the last defender, got {:?}",
        runner.state().waiting_for
    );

    declare_blockers_as(&mut runner, P3, &[(p3_blocker, attacker)])
        .expect("the last defender completes the floor");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&attacker)
            .is_some_and(|blockers| blockers.len() == 2),
        "the completed block is recorded"
    );
}

/// CR 805.10d + CR 509.1a: two partial menace blocks sharing a single
/// remaining blocker can never both be completed — each creature blocks only
/// one attacker — so the first defender's joint declaration is rejected
/// instead of deferring into a last-defender soft-lock.
#[test]
fn split_menace_shortfalls_sharing_one_remaining_blocker_are_rejected_together() {
    let mut sc = team_board();
    let menace_one = sc.add_creature(P0, "Menace Bear One", 3, 3).menace().id();
    let menace_two = sc.add_creature(P0, "Menace Bear Two", 3, 3).menace().id();
    let p2_first = sc.add_creature(P2, "P2 Wall One", 0, 4).id();
    let p2_second = sc.add_creature(P2, "P2 Wall Two", 0, 4).id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (menace_one, AttackTarget::Player(P2)),
            (menace_two, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(
        &mut runner,
        P2,
        &[(p2_first, menace_one), (p2_second, menace_two)],
    )
    .expect_err("one remaining blocker cannot complete two menace floors");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );

    declare_blockers_as(&mut runner, P2, &[(p2_first, menace_one)])
        .expect("blocking one menace attacker fully is jointly feasible");
    declare_blockers_as(&mut runner, P3, &[(p3_blocker, menace_one)])
        .expect("the teammate completes the one remaining floor");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&menace_one)
            .is_some_and(|blockers| blockers.len() == 2),
        "the completed menace block is recorded"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&menace_two)
            .is_none_or(|blockers| blockers.is_empty()),
        "the other menace attacker stays unblocked, which the floor permits"
    );
}

/// CR 506.5 + CR 805.10d: "can't block alone" (printed on Mogg Flunkies) is
/// judged on the combined block — a teammate's already-declared blocker is a
/// companion, so the Flunkies-shaped creature may block as the second
/// creature of the team block.
#[test]
fn cant_block_alone_creature_blocks_with_teammates_blocker() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_flunkies = sc
        .add_creature(P3, "P3 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_blocker, attacker)])
        .expect("the first teammate blocks");
    declare_blockers_as(&mut runner, P3, &[(p3_flunkies, attacker)])
        .expect("a teammate's blocker is a companion for the combined block");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&attacker)
            .is_some_and(|blockers| blockers.contains(&p3_flunkies)),
        "the combined block is recorded"
    );
}

/// CR 506.5 + CR 805.10d: a "can't block alone" creature declared first
/// defers while a teammate could still add a blocker; when the last teammate
/// declines, the combined judgement is enforced and the teammate can then
/// supply the companion.
#[test]
fn cant_block_alone_blocker_defers_to_teammate_then_is_enforced() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, attacker)])
        .expect("the first declaration defers to the teammate's companion");
    let error = declare_blockers_as(&mut runner, P3, &[])
        .expect_err("declining leaves the combined block with a lone blocker");
    assert!(
        format!("{error:?}").contains("can't block alone"),
        "the rejection names the alone restriction: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_blocker, attacker)])
        .expect("the last defender supplies the companion");
}

/// CR 805.10d: the menace floor surfaced to the unattacked teammate covers
/// attackers aimed at their partner — they may have to supply the missing
/// blockers for the combined block.
#[test]
fn teammate_sees_menace_floor_for_attacker_aimed_at_partner() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Menace Bear", 3, 3).menace().id();
    let _p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let requirements = block_requirements_for_player(runner.state(), P3);
    assert!(
        requirements
            .get(&attacker)
            .is_some_and(|requirement| requirement.count == 2),
        "P3 sees the menace floor for the attacker aimed at P2: {requirements:?}"
    );
}

/// CR 509.1c + CR 805.10d: a must-be-blocked attacker aimed at P2 binds the
/// teammate who can actually block it. P2's ground creature cannot block the
/// flying lure (P2 is not prompted at all); P3's flying creature must block.
#[test]
fn teammate_must_block_lure_aimed_at_partner() {
    let mut sc = team_board();
    let lure = sc
        .add_creature(P0, "Flying Lure", 2, 2)
        .flying()
        .with_static_definition(StaticDefinition::new(StaticMode::MustBeBlocked {
            by: None,
        }))
        .id();
    let _p2_ground = sc.add_creature(P2, "P2 Ground Wall", 0, 4).id();
    let p3_flying = sc.add_creature(P3, "P3 Flying Wall", 0, 4).flying().id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(lure, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(
        first,
        P3,
        "only the teammate has a legal blocker, so they are prompted, got {:?}",
        runner.state().waiting_for
    );

    let error = declare_blockers_as(&mut runner, P3, &[])
        .expect_err("the teammate who can block the lure must do so");
    assert!(
        format!("{error:?}").contains("block requirement"),
        "the rejection names the block requirement: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_flying, lure)])
        .expect("P3 blocks the lure for the team");
}

/// CR 805.10d + CR 509.1a: joint menace feasibility respects block capacity —
/// a remaining creature that can block any number of creatures (printed on
/// Avatar of Hope) completes two shortfalls at once, so the first defender's
/// split declaration stands and the Avatar blocks both attackers.
#[test]
fn multi_block_teammate_can_complete_two_menace_shortfalls() {
    let mut sc = team_board();
    let menace_one = sc.add_creature(P0, "Menace Bear One", 3, 3).menace().id();
    let menace_two = sc.add_creature(P0, "Menace Bear Two", 3, 3).menace().id();
    let p2_first = sc.add_creature(P2, "P2 Wall One", 0, 4).id();
    let p2_second = sc.add_creature(P2, "P2 Wall Two", 0, 4).id();
    let p3_avatar = sc
        .add_creature(P3, "P3 Avatar", 4, 9)
        .with_static_definition(StaticDefinition::new(StaticMode::ExtraBlockers {
            count: None,
        }))
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (menace_one, AttackTarget::Player(P2)),
            (menace_two, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(
        &mut runner,
        P2,
        &[(p2_first, menace_one), (p2_second, menace_two)],
    )
    .expect("the Avatar teammate can complete both floors with one creature");
    declare_blockers_as(
        &mut runner,
        P3,
        &[(p3_avatar, menace_one), (p3_avatar, menace_two)],
    )
    .expect("the Avatar teammate can complete both floors with one creature");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for attacker in [menace_one, menace_two] {
        assert!(
            combat
                .blocker_assignments
                .get(&attacker)
                .is_some_and(|blockers| blockers.len() == 2 && blockers.contains(&p3_avatar)),
            "both menace attackers are blocked by the pair plus the Avatar"
        );
    }
}

/// CR 506.5 + CR 509.1b: no deferral when the only companion target is
/// already at its blocker maximum ("can't be blocked by more than one
/// creature", printed on Stalking Tiger) — the lone Flunkies-shaped blocker
/// is rejected at its own declaration instead of soft-locking the teammate.
#[test]
fn cant_block_alone_is_not_deferred_when_only_companion_target_is_full() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature(P0, "Host Tiger", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
            max: 1,
        }))
        .id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let _p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_flunkies, tiger)])
        .expect_err("no legal companion exists: the only attacker is full");
    assert!(
        format!("{error:?}").contains("can't block alone"),
        "the rejection names the alone restriction: {error:?}"
    );
}

/// CR 506.5 + CR 805.10d: the companion a teammate adds may block a
/// different, still-unblocked attacker — any second declared blocker counts.
/// The flying Flunkies-shaped blocker defers to the ground companion.
#[test]
fn cant_block_alone_defers_to_companion_against_another_attacker() {
    let mut sc = team_board();
    let flying_attacker = sc.add_creature(P0, "Flying Bear", 2, 2).flying().id();
    let ground_attacker = sc.add_creature(P0, "Ground Bear", 2, 2).id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flying Flunkies", 3, 3)
        .flying()
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let p3_blocker = sc.add_creature(P3, "P3 Ground Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (flying_attacker, AttackTarget::Player(P2)),
            (ground_attacker, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, flying_attacker)])
        .expect("the declaration defers to a companion against the other attacker");
    declare_blockers_as(&mut runner, P3, &[(p3_blocker, ground_attacker)])
        .expect("the teammate supplies the companion on the other attacker");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&flying_attacker)
            .is_some_and(|blockers| blockers.contains(&p2_flunkies)),
        "the Flunkies-shaped block stands"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&ground_attacker)
            .is_some_and(|blockers| blockers.contains(&p3_blocker)),
        "the companion block is recorded"
    );
}

/// CR 506.5 + CR 509.1b: no deferral past a combat-wide blocker cap ("no
/// more than one creature can block each combat" — the block half of Silent
/// Arbiter). The Flunkies-shaped blocker already fills the cap, so a
/// companion would be illegal and the lone block is rejected at once.
#[test]
fn cant_block_alone_is_not_deferred_past_a_combat_wide_blocker_cap() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let _p3_capped = sc
        .add_creature(P3, "P3 Arbiter Wall", 0, 4)
        .with_static_definition(StaticDefinition::new(StaticMode::MaxBlockersEachCombat {
            max: 1,
        }))
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_flunkies, attacker)])
        .expect_err("the combat-wide cap leaves no legal companion");
    assert!(
        format!("{error:?}").contains("can't block alone"),
        "the rejection names the alone restriction: {error:?}"
    );
}

/// CR 506.5 + CR 702.111b: the companion may need to be declared as a pair —
/// two creatures completing a menace block together. Single-blocker
/// hypotheticals all fail (one wall alone is a partial menace block; the
/// tiger attacker is already full), so only the pair keeps the first
/// defender's Flunkies-shaped declaration alive.
#[test]
fn cant_block_alone_defers_to_a_menace_pair_completion() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature(P0, "Host Tiger", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
            max: 1,
        }))
        .id();
    let menace = sc.add_creature(P0, "Menace Bear", 3, 3).menace().id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let p3_first = sc.add_creature(P3, "P3 Wall One", 0, 4).id();
    let p3_second = sc.add_creature(P3, "P3 Wall Two", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (menace, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, tiger)])
        .expect("the menace pair completion keeps the lone block alive");
    declare_blockers_as(&mut runner, P3, &[(p3_first, menace), (p3_second, menace)])
        .expect("the teammate declares the menace pair");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&menace)
            .is_some_and(|blockers| blockers.len() == 2),
        "the menace pair is recorded"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&tiger)
            .is_some_and(|blockers| blockers.contains(&p2_flunkies)),
        "the Flunkies-shaped block stands"
    );
}

/// CR 506.5 + CR 509.1b: the companion may need three blockers — a floor-3
/// attacker ("can't be blocked except by three or more creatures", printed
/// on Pathrazer of Ulamog) takes three creatures from the teammate while the
/// tiger attacker is already full, so only that triple keeps the first
/// defender's Flunkies-shaped declaration alive.
#[test]
fn cant_block_alone_defers_to_a_floor_three_completion() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature(P0, "Host Tiger", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
            max: 1,
        }))
        .id();
    let floor_three = sc
        .add_creature(P0, "Floor Three Giant", 9, 9)
        .with_static_definition(StaticDefinition::new(StaticMode::CantBeBlockedExceptBy {
            kind: BlockExceptionKind::MinBlockers { min: 3 },
        }))
        .id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let p3_first = sc.add_creature(P3, "P3 Wall One", 0, 4).id();
    let p3_second = sc.add_creature(P3, "P3 Wall Two", 0, 4).id();
    let p3_third = sc.add_creature(P3, "P3 Wall Three", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (floor_three, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, tiger)])
        .expect("the floor-3 triple keeps the lone block alive");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_first, floor_three),
            (p3_second, floor_three),
            (p3_third, floor_three),
        ],
    )
    .expect("the teammate declares the floor-3 triple");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&floor_three)
            .is_some_and(|blockers| blockers.len() == 3),
        "the floor-3 block is recorded"
    );
}

/// CR 506.5 + CR 702.22h: banding propagation counts in the future combined
/// state. The Flunkies-shaped creature blocks the ground band member; CR
/// 702.22h then counts it against the flying menace bandmate (1 < 2), and
/// the ground-only teammate wall can never complete that floor — its block
/// of the ground member would only be judged after landing — so the lone
/// block is rejected at its own declaration.
#[test]
fn cant_block_alone_is_not_deferred_into_a_banded_menace_shortfall() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature(P0, "Ground Bandmate", 2, 2)
        .with_keyword(Keyword::Banding)
        .id();
    let flying_menace = sc
        .add_creature(P0, "Flying Menace Bandmate", 2, 2)
        .flying()
        .menace()
        .id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    let _p3_wall = sc.add_creature(P3, "P3 Ground Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![
                (ground_bandmate, AttackTarget::Player(P2)),
                (flying_menace, AttackTarget::Player(P2)),
            ],
            bands: vec![vec![ground_bandmate, flying_menace]],
        },
    )
    .expect("the band declaration must be accepted");
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_flunkies, ground_bandmate)])
        .expect_err("banding leaves the menace bandmate short with no completion");
    assert!(
        format!("{error:?}").contains("can't block alone"),
        "the rejection names the alone restriction: {error:?}"
    );
}

/// CR 506.5 + CR 805.10d: singleton companions are probed exactly, not
/// through the budgeted search. P3 holds twelve ground walls that pair only
/// with the already-full tiger (every wall prefix is illegal) plus one
/// reach creature — created last so its ObjectId sorts late — that can
/// block the flyer. A budgeted depth-first search burns its whole node
/// budget inside the walls' illegal subtrees before ever probing that
/// legal singleton; the exact singleton probe finds it, so P2's lone
/// Flunkies-shaped block on the tiger defers instead of being rejected.
#[test]
fn cant_block_alone_defers_to_a_late_singleton_on_a_wide_board() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature(P0, "Host Tiger", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CantBeBlockedByMoreThan {
            max: 1,
        }))
        .id();
    let flyer = sc.add_creature(P0, "Flying Bear", 2, 2).flying().id();
    let p2_flunkies = sc
        .add_creature(P2, "P2 Flunkies", 3, 3)
        .with_static_definition(StaticDefinition::new(StaticMode::CombatAlone {
            action: CombatAloneAction::Block,
            requirement: CombatAloneRequirement::NeedsCompanion,
        }))
        .id();
    for wall in 0..12 {
        sc.add_creature(P3, &format!("P3 Ground Wall {wall}"), 0, 4);
    }
    let p3_reach = sc.add_creature(P3, "P3 Reach Wall", 0, 4).reach().id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (flyer, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, tiger)])
        .expect("the exact singleton probe finds the late reach companion");
    declare_blockers_as(&mut runner, P3, &[(p3_reach, flyer)])
        .expect("the teammate blocks the flyer");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&tiger)
            .is_some_and(|blockers| blockers.contains(&p2_flunkies)),
        "the Flunkies-shaped block stands"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&flyer)
            .is_some_and(|blockers| blockers.contains(&p3_reach)),
        "the companion block is recorded"
    );
}
