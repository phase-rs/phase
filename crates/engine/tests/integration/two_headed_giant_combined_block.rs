//! CR 805.10d: in Two-Headed Giant the defending TEAM declares blockers as one
//! combined block — creatures controlled by any defending player can block a
//! creature attacking any player on the defending team, and the combined set
//! must be legal as a whole (menace counts both teammates' blockers).
//!
//! 2HG seating (`FormatConfig::two_headed_giant()`, 4 players): P0+P1 are team
//! A, P2+P3 team B (see `game::topology::teammates`).

use crate::support::shared_card_db;
use engine::game::combat::{complete_blocker_proposal, AttackTarget, CombatTaxPosture};
use engine::game::effects::attach::attach_to_with_events;
use engine::game::engine as game_engine;
use engine::game::layers::evaluate_layers;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, PersistedGameState, PersistedRestoreError, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

// Printed Oracle texts (rules text verbatim from card data; reminder text
// omitted per house convention) for every rules-bearing creature in these
// tests. Synthetic keyword/static injection cannot catch broken
// printed-card wiring, so mechanics under review always come from real
// cards; vanilla walls and bears remain synthetic load.
const GOBLIN_TRAILBLAZER: &str = "Menace";
const MOGG_FLUNKIES: &str = "This creature can't attack or block alone.";
const AVATAR_OF_HOPE: &str = "If you have 3 or less life, this spell costs {6} less to cast.\nFlying\nThis creature can block any number of creatures.";
const SILENT_ARBITER: &str =
    "No more than one creature can attack each combat.\nNo more than one creature can block each combat.";
const RAMPAGING_CERATOPS: &str =
    "This creature can't be blocked except by three or more creatures.";
const STALKING_TIGER: &str = "This creature can't be blocked by more than one creature.";
const GOBLIN_WAR_DRUMS: &str = "Creatures you control have menace.";
const TROMOKRATIS: &str = "Tromokratis has hexproof unless it's attacking or blocking.\nTromokratis can't be blocked unless all creatures defending player controls block it.";
const BENALISH_HERO: &str = "Banding";
const DIMIR_SPYBUG: &str =
    "Flying\nMenace\nWhenever you surveil, put a +1/+1 counter on this creature.";
const CRAVEN_HULK: &str = "This creature can't block alone.";
const STORM_CROW: &str = "Flying";
const CANOPY_STALKER: &str =
    "This creature must be blocked if able.\nWhen this creature dies, you gain 1 life for each creature that died this turn.";
const GIANT_SPIDER: &str = "Reach";
const DEEPROOT_WARRIOR: &str =
    "Whenever this creature becomes blocked, it gets +1/+1 until end of turn.";
const BATTLE_STRAIN: &str =
    "Whenever a creature blocks, this enchantment deals 1 damage to that creature's controller.";
const OCHRAN_ASSASSIN: &str = "Deathtouch\nAll creatures able to block this creature do so.";
const MESA_PEGASUS: &str = "Flying\nBanding";
const LURE: &str = "Enchant creature\nAll creatures able to block enchanted creature do so.";
const RIVER_BOA: &str = "Islandwalk\n{G}: Regenerate this creature.";
const BIRDS_OF_PARADISE: &str = "Flying\n{T}: Add one mana of any color.";
const GEMSTONE_MINE: &str = "This land enters with three mining counters on it.\n{T}, Remove a mining counter from this land: Add one mana of any color. If there are no mining counters on this land, sacrifice it.";
const INTREPID_ACE: &str = "This creature gets +2/+0 as long as it isn't attacking or blocking.";
/// Invasion of Zendikar front face, verbatim except the Siege reminder
/// (type-intrinsic, omitted per convention). Not in the committed card
/// fixture, so the R3-F9 Siege test carries the text.
const INVASION_OF_ZENDIKAR: &str = "When this Siege enters, search your library for up to two basic land cards, put them onto the battlefield tapped, then shuffle.";
const ARCHANGEL_OF_TITHES: &str = "Flying\nAs long as this creature is untapped, creatures can't attack you or planeswalkers you control unless their controller pays {1} for each of those creatures.\nAs long as this creature is attacking, creatures can't block unless their controller pays {1} for each of those creatures.";
const COURTLY_PROVOCATEUR: &str =
    "{T}: Target creature attacks this turn if able.\n{T}: Target creature blocks this turn if able.";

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
    let attacker = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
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
    let attacker = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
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
    let attacker = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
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
    let menace_one = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let menace_two = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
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
/// companion, so Mogg Flunkies may block as the second creature of the
/// team block.
#[test]
fn cant_block_alone_creature_blocks_with_teammates_blocker() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_flunkies = sc
        .add_creature_from_oracle(P3, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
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
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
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
/// blockers for the combined block. Read from P3's live prompt payload
/// after P2 declines, not from the helper directly.
#[test]
fn teammate_sees_menace_floor_for_attacker_aimed_at_partner() {
    let mut sc = team_board();
    let attacker = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let _p2_blocker = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(first, P2, "reach: the attacked defender declares first");
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline to block");

    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            player,
            block_requirements,
            ..
        } => {
            assert_eq!(
                *player,
                P3,
                "reach: the teammate is prompted next, got {:?}",
                runner.state().waiting_for
            );
            assert!(
                block_requirements
                    .get(&attacker)
                    .is_some_and(|requirement| requirement.count == 2),
                "P3's live prompt carries the menace floor for the attacker aimed at P2: {block_requirements:?}"
            );
        }
        other => panic!("expected P3's DeclareBlockers prompt, got {other:?}"),
    }
}

/// CR 509.1c + CR 805.10d: a must-be-blocked attacker aimed at P2 binds
/// the teammate when P2 has no legal blocker at all (P2 is not prompted);
/// Canopy Stalker ("This creature must be blocked if able") must then be
/// blocked by P3's creature.
#[test]
fn teammate_must_block_lure_aimed_at_partner() {
    let mut sc = team_board();
    let stalker = sc
        .add_creature_from_oracle(P0, "Canopy Stalker", 4, 2, CANOPY_STALKER)
        .id();
    let p3_blocker = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(stalker, AttackTarget::Player(P2))]);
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
    declare_blockers_as(&mut runner, P3, &[(p3_blocker, stalker)])
        .expect("P3 blocks the lure for the team");
}

/// CR 805.10d + CR 509.1a: joint menace feasibility respects block capacity —
/// a remaining creature that can block any number of creatures (printed on
/// Avatar of Hope) completes two shortfalls at once, so the first defender's
/// split declaration stands and the Avatar blocks both attackers.
#[test]
fn multi_block_teammate_can_complete_two_menace_shortfalls() {
    let mut sc = team_board();
    let menace_one = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let menace_two = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let p2_first = sc.add_creature(P2, "P2 Wall One", 0, 4).id();
    let p2_second = sc.add_creature(P2, "P2 Wall Two", 0, 4).id();
    let p3_avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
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
/// creature", printed on Stalking Tiger) — the lone Flunkies blocker
/// is rejected at its own declaration instead of soft-locking the teammate.
#[test]
fn cant_block_alone_is_not_deferred_when_only_companion_target_is_full() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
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
/// Mogg Flunkies can only meet the ground bear (no flying), so the lone
/// block defers to the teammate's crow on the Storm Crow attacker.
#[test]
fn cant_block_alone_defers_to_companion_against_another_attacker() {
    let mut sc = team_board();
    let ground_attacker = sc.add_creature(P0, "Ground Bear", 2, 2).id();
    let crow_attacker = sc
        .add_creature_from_oracle(P0, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
        .id();
    let p3_crow = sc
        .add_creature_from_oracle(P3, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (ground_attacker, AttackTarget::Player(P2)),
            (crow_attacker, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, ground_attacker)])
        .expect("the declaration defers to a companion against the other attacker");
    declare_blockers_as(&mut runner, P3, &[(p3_crow, crow_attacker)])
        .expect("the teammate supplies the companion on the other attacker");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&ground_attacker)
            .is_some_and(|blockers| blockers.contains(&p2_flunkies)),
        "the Flunkies block stands"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&crow_attacker)
            .is_some_and(|blockers| blockers.contains(&p3_crow)),
        "the companion block is recorded"
    );
}

/// CR 506.5 + CR 509.1b: no deferral past a combat-wide blocker cap ("no
/// more than one creature can block each combat" — the block half of Silent
/// Arbiter). The Flunkies blocker already fills the cap, so a
/// companion would be illegal and the lone block is rejected at once.
#[test]
fn cant_block_alone_is_not_deferred_past_a_combat_wide_blocker_cap() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
        .id();
    let _p3_capped = sc
        .add_creature_from_oracle(P3, "Silent Arbiter", 1, 5, SILENT_ARBITER)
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
/// defender's Flunkies declaration alive.
#[test]
fn cant_block_alone_defers_to_a_menace_pair_completion() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let menace = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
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
        "the Flunkies block stands"
    );
}

/// CR 506.5 + CR 509.1b: the companion may need three blockers — a floor-3
/// attacker (Rampaging Ceratops) takes three creatures from the teammate
/// while the tiger attacker is already full, so only that triple keeps the
/// first defender's Flunkies declaration alive.
#[test]
fn cant_block_alone_defers_to_a_floor_three_completion() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let floor_three = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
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

/// CR 506.5 + CR 702.22h + CR 805.10d: companion judgement needs no
/// menace machinery on band boards. Mogg Flunkies blocks the ground
/// band member; legality judges explicit pairs (no floor engages), so
/// only the alone check defers — the ground-only teammate wall
/// companions it, and propagation settles both band members.
#[test]
fn cant_block_alone_defers_on_a_band_board() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let flying_menace = sc
        .add_creature_from_oracle(P0, "Dimir Spybug", 1, 1, DIMIR_SPYBUG)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
        .id();
    let p3_wall = sc.add_creature(P3, "P3 Ground Wall", 0, 4).id();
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

    declare_blockers_as(&mut runner, P2, &[(p2_flunkies, ground_bandmate)])
        .expect("the alone check defers to the teammate");
    declare_blockers_as(&mut runner, P3, &[(p3_wall, ground_bandmate)])
        .expect("one wall companions the Flunkies");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&flying_menace)
            .is_some_and(|blockers| blockers.len() == 2),
        "propagation counts both walls against the menace bandmate"
    );
}

/// CR 506.5 + CR 805.10d: singleton companions are probed exactly, not
/// through the budgeted search. P3 holds twelve ground walls that pair only
/// with the already-full tiger (every wall prefix is illegal) plus one
/// reach creature — created last so its ObjectId sorts late — that can
/// block the flyer. A budgeted depth-first search burns its whole node
/// budget inside the walls' illegal subtrees before ever probing that
/// legal singleton; the exact singleton probe finds it, so P2's lone
/// Flunkies block on the tiger defers instead of being rejected.
#[test]
fn cant_block_alone_defers_to_a_late_singleton_on_a_wide_board() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let flyer = sc
        .add_creature_from_oracle(P0, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let p2_flunkies = sc
        .add_creature_from_oracle(P2, "Mogg Flunkies", 3, 3, MOGG_FLUNKIES)
        .id();
    for wall in 0..12 {
        sc.add_creature(P3, &format!("P3 Ground Wall {wall}"), 0, 4);
    }
    let p3_reach = sc
        .add_creature_from_oracle(P3, "Giant Spider", 2, 4, GIANT_SPIDER)
        .id();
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
        "the Flunkies block stands"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&flyer)
            .is_some_and(|blockers| blockers.contains(&p3_reach)),
        "the companion block is recorded"
    );
}

/// CR 805.10d + CR 509.1a: block capacity lets one creature block MORE
/// attackers, never the same attacker twice. Rampaging Ceratops ("can't
/// be blocked except by three or more creatures", the same floor-3 shape
/// as the Pathrazer of Ulamog witness) is blocked once by P2; P3's only
/// creature is Avatar of Hope ("can block any number of creatures") — it
/// still adds only one block against the Ceratops, so the 2-shortfall is
/// incompletable and P2's partial is rejected at once instead of
/// stranding P3 with no legal declaration.
#[test]
fn multi_block_creature_cannot_fill_two_slots_on_one_attacker() {
    let mut sc = team_board();
    let pathrazer = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(pathrazer, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_wall, pathrazer)])
        .expect_err("one Avatar cannot supply two slots against Pathrazer");
    assert!(
        format!("{error:?}").contains("must be blocked by 3 or more"),
        "the rejection names the floor: {error:?}"
    );
}

/// CR 702.22h + CR 805.10d: legality judges explicitly declared pairs;
/// propagation settles the combat. P2's and P3's walls on the ground
/// bandmate are accepted outright (no floor engages on explicit pairs
/// alone), and the settled block covers the flying menace bandmate too.
#[test]
fn explicit_band_block_settles_on_both_members() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let flying_menace = sc
        .add_creature_from_oracle(P0, "Dimir Spybug", 1, 1, DIMIR_SPYBUG)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_wall = sc.add_creature(P3, "P3 Wall", 0, 4).id();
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

    declare_blockers_as(&mut runner, P2, &[(p2_wall, ground_bandmate)])
        .expect("no floor engages on explicit pairs alone");
    declare_blockers_as(&mut runner, P3, &[(p3_wall, ground_bandmate)])
        .expect("the second wall is accepted outright");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&flying_menace)
            .is_some_and(|blockers| blockers.len() == 2),
        "propagation counts both walls against the menace bandmate"
    );
}

/// CR 702.22h + CR 805.10d: one Bear declared on the ground bandmate
/// blocks the whole band (accepted outright — no floor engages on
/// explicit pairs), while a Bear declared directly on the menace
/// bandmate is rejected for the explicit floor shortfall.
#[test]
fn single_hero_block_covers_the_band_direct_spybug_block_rejected() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let flying_menace = sc
        .add_creature_from_oracle(P0, "Dimir Spybug", 1, 1, DIMIR_SPYBUG)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_crow = sc
        .add_creature_from_oracle(P3, "Storm Crow", 1, 1, STORM_CROW)
        .id();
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

    declare_blockers_as(&mut runner, P2, &[(p2_wall, ground_bandmate)])
        .expect("one wall on the Hero is accepted outright");
    let error = declare_blockers_as(&mut runner, P3, &[(p3_crow, flying_menace)])
        .expect_err("one blocker cannot meet the explicit menace floor");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[]).expect("P3 may decline");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for member in [ground_bandmate, flying_menace] {
        assert!(
            combat
                .blocker_assignments
                .get(&member)
                .is_some_and(|blockers| blockers.len() == 1),
            "propagation settles the lone wall on both band members"
        );
    }
}

/// CR 509.1b + CR 805.10d: a floor above its attacker's own maximum can
/// never be satisfied. Stalking Tiger ("can't be blocked by more than one
/// creature") plus menace granted by Goblin War Drums ("Creatures you
/// control have menace"): P2's single block leaves a shortfall whose
/// completion would break the maximum, so it is rejected at once instead
/// of stranding P3.
#[test]
fn menace_shortfall_above_the_attacker_maximum_is_rejected_at_once() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let _drums = sc
        .add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_wall = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_wall, tiger)])
        .expect_err("completing the floor would break the maximum");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
}

/// CR 509.1b + CR 805.10d: deferral respects the combat-wide blocker cap
/// ("No more than one creature can block each combat", the block half of
/// Silent Arbiter). P2's single block on a menace attacker fills the cap,
/// so no teammate addition is legal and the partial is rejected at once
/// instead of stranding P3.
#[test]
fn menace_shortfall_is_rejected_when_the_combat_wide_cap_is_full() {
    let mut sc = team_board();
    let attacker = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_wall = sc
        .add_creature_from_oracle(P3, "Silent Arbiter", 1, 5, SILENT_ARBITER)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_wall, attacker)])
        .expect_err("the cap leaves no legal completion");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
}

/// CR 509.1b + CR 805.10d: a teammate can join an already-legal team
/// block on Tromokratis ("can't be blocked unless all creatures
/// defending player controls block it"). P2 blocks with every able
/// creature; P3's addition must not trip the unless-all check over P2's
/// already-declared blockers.
#[test]
fn teammate_can_join_a_completed_unless_all_team_block() {
    let mut sc = team_board();
    let tromokratis = sc
        .add_creature_from_oracle(P0, "Tromokratis", 8, 8, TROMOKRATIS)
        .id();
    let p2_first = sc.add_creature(P2, "P2 Wall One", 0, 4).id();
    let p2_second = sc.add_creature(P2, "P2 Wall Two", 0, 4).id();
    let p3_wall = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tromokratis, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(
        &mut runner,
        P2,
        &[(p2_first, tromokratis), (p2_second, tromokratis)],
    )
    .expect("the attacked seat blocks with everything able");
    declare_blockers_as(&mut runner, P3, &[(p3_wall, tromokratis)])
        .expect("the teammate joins the completed unless-all block");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&tromokratis)
            .is_some_and(|blockers| blockers.len() == 3),
        "all three blockers are recorded"
    );
}

/// CR 509.1b + CR 805.10d: an unmet unless-all scope defers like a menace
/// shortfall. Tromokratis attacks P3, so unattacked P2 declares first; P2's
/// wall cannot satisfy P3's scope on its own, but P3 can still complete
/// it — the partial defers instead of stranding a requirement-bound
/// teammate with no legal declaration.
#[test]
fn unless_all_scope_defers_to_the_attacked_teammate() {
    let mut sc = team_board();
    let tromokratis = sc
        .add_creature_from_oracle(P0, "Tromokratis", 8, 8, TROMOKRATIS)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let p3_wall = sc.add_creature(P3, "P3 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tromokratis, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(
        first, P2,
        "reach: the unattacked teammate declares first in turn order"
    );
    declare_blockers_as(&mut runner, P2, &[(p2_wall, tromokratis)])
        .expect("the unmet scope defers to the attacked seat");
    declare_blockers_as(&mut runner, P3, &[(p3_wall, tromokratis)])
        .expect("the attacked seat completes its scope");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&tromokratis)
            .is_some_and(|blockers| blockers.len() == 2),
        "both teammates' blockers are recorded"
    );
}

/// CR 509.1c + CR 805.10d: attacker-carried requirements are scored over
/// legal team completions. Either teammate can be the sole blocker of
/// Canopy Stalker ("This creature must be blocked if able") — P2 may
/// decline and let P3 satisfy it — but the team cannot finish with zero
/// blockers on it.
#[test]
fn either_teammate_can_be_the_sole_lure_blocker_but_not_neither() {
    let mut sc = team_board();
    let stalker = sc
        .add_creature_from_oracle(P0, "Canopy Stalker", 4, 2, CANOPY_STALKER)
        .id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(stalker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    // P2 declines; the requirement defers to P3, who satisfies it alone.
    declare_blockers_as(&mut runner, P2, &[])
        .expect("P2 may decline when the teammate can satisfy the lure");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, stalker)])
        .expect("P3 blocks the lure alone for the team");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&stalker)
            .is_some_and(|blockers| blockers == &vec![p3_bear]),
        "P3 is the sole blocker"
    );
}

/// CR 509.1c + CR 805.10d: the attacked seat can satisfy the lure alone
/// and the teammate then declines — an already-satisfied requirement is
/// not demanded twice.
#[test]
fn attacked_seat_can_be_the_sole_lure_blocker() {
    let mut sc = team_board();
    let stalker = sc
        .add_creature_from_oracle(P0, "Canopy Stalker", 4, 2, CANOPY_STALKER)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(stalker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, stalker)])
        .expect("P2 satisfies the lure alone");
    declare_blockers_as(&mut runner, P3, &[]).expect("P3 may decline once the lure is satisfied");
}

/// CR 509.1c + CR 805.10d: the team cannot finish with zero blockers on a
/// lure both teammates could block. P2 declines (deferring to P3), then
/// P3's own decline is rejected with the last defender holding the step.
#[test]
fn team_cannot_decline_a_lure_both_teammates_could_block() {
    let mut sc = team_board();
    let stalker = sc
        .add_creature_from_oracle(P0, "Canopy Stalker", 4, 2, CANOPY_STALKER)
        .id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(stalker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[])
        .expect("P2 may decline when the teammate can satisfy the lure");
    let error = declare_blockers_as(&mut runner, P3, &[])
        .expect_err("the last defender cannot abandon a satisfiable lure");
    assert!(
        format!("{error:?}").contains("block requirement"),
        "the rejection names the block requirement: {error:?}"
    );
}

/// CR 506.5 + CR 805.10d: pair completions are found regardless of pair
/// order. Craven Hulk ("can't block alone") takes the max-1 Stalking
/// Tiger; twelve ground walls pair only with the full Tiger; two Storm
/// Crows complete the Dimir Spybug's menace floor. A budgeted search
/// burns out inside the walls' illegal subtrees before ever probing the
/// late crow pair — the exact pairs phase finds it.
#[test]
fn cant_block_alone_defers_to_a_late_menace_pair_on_a_wide_board() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let spybug = sc
        .add_creature_from_oracle(P0, "Dimir Spybug", 1, 1, DIMIR_SPYBUG)
        .id();
    let hulk = sc
        .add_creature_from_oracle(P2, "Craven Hulk", 4, 4, CRAVEN_HULK)
        .id();
    for wall in 0..12 {
        sc.add_creature(P3, &format!("P3 Ground Wall {wall}"), 0, 4);
    }
    let crow_one = sc
        .add_creature_from_oracle(P3, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let crow_two = sc
        .add_creature_from_oracle(P3, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (spybug, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(hulk, tiger)])
        .expect("the exact pairs phase finds the late crow pair");
    declare_blockers_as(&mut runner, P3, &[(crow_one, spybug), (crow_two, spybug)])
        .expect("the teammate declares the menace pair");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&spybug)
            .is_some_and(|blockers| blockers.len() == 2),
        "the menace pair is recorded"
    );
}

/// CR 509.3c + CR 805.10d: the bare "becomes blocked" form triggers once
/// per attacker however many teammates blocked it. Deeproot Warrior
/// ("Whenever this creature becomes blocked, it gets +1/+1 until end of
/// turn") attacked P2 is blocked by P2's bear and P3's bear: exactly one
/// trigger fires, not one per declaration.
#[test]
fn split_block_triggers_becomes_blocked_once_per_attacker() {
    let mut sc = team_board();
    let warrior = sc
        .add_creature_from_oracle(P0, "Deeproot Warrior", 2, 2, DEEPROOT_WARRIOR)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(warrior, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, warrior)]).expect("P2 blocks the warrior");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, warrior)]).expect("P3 joins the block");
    let warrior_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == warrior)
        .count();
    assert_eq!(
        warrior_triggers,
        1,
        "the bare becomes-blocked form fires once per attacker, got {}",
        runner.state().stack.len()
    );
}

/// CR 509.3a + CR 805.10d: merging trigger inputs preserves per-blocker
/// cardinality. Battle Strain ("Whenever a creature blocks, this
/// enchantment deals 1 damage to that creature's controller") sees both
/// teammates' blocks: two triggers (one per blocking creature), proving
/// the merged input keeps every pair.
#[test]
fn split_block_preserves_per_blocker_trigger_cardinality() {
    let mut sc = team_board();
    let bear_attacker = sc.add_creature(P0, "Host Bear", 2, 2).id();
    let strain = sc
        .add_enchantment_from_oracle(P0, "Battle Strain", BATTLE_STRAIN)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[(bear_attacker, AttackTarget::Player(P2))],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, bear_attacker)]).expect("P2 blocks");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, bear_attacker)]).expect("P3 joins the block");
    if let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = runner.state().waiting_for.clone()
    {
        let order: Vec<usize> = (0..triggers.len()).collect();
        game_engine::apply(
            runner.state_mut(),
            player,
            GameAction::OrderTriggers { order },
        )
        .expect("trigger ordering must be accepted");
    }
    let strain_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == strain)
        .count();
    assert_eq!(
        strain_triggers,
        2,
        "one trigger per blocking creature, got {:?}",
        runner.state().stack
    );
}

/// CR 509.1c + CR 805.10d: score deferral requires the completion to
/// cover the shortfall. Ochran Assassin ("All creatures able to block
/// this creature do so") attacks P2; P2's decline leaves P2's own
/// must-block requirement unsatisfiable by anyone else, so it is
/// rejected even though P3 holds a legal block of their own. Bearer-bound
/// requirements cannot be passed to a teammate.
#[test]
fn bearer_bound_requirement_cannot_defer_to_a_teammate() {
    let mut sc = team_board();
    let ochran = sc
        .add_creature_from_oracle(P0, "Ochran Assassin", 1, 1, OCHRAN_ASSASSIN)
        .id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    // P3's bear is never declared with: its presence proves the deferral
    // is denied for lack of cover, not for lack of a legal P3 declaration.
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(ochran, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[])
        .expect_err("P2's own must-block is uncoverable by P3");
    assert!(
        format!("{error:?}").contains("block requirement"),
        "the rejection names the block requirement: {error:?}"
    );
}

/// CR 702.22h + CR 805.10d: legality judges explicit pairs, so a lone
/// wall on the ground bandmate needs no completion — the last defender
/// may decline, and the settled block still covers both band members
/// via propagation.
#[test]
fn last_defender_may_decline_when_band_block_needs_no_completion() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let flying_menace = sc
        .add_creature_from_oracle(P0, "Dimir Spybug", 1, 1, DIMIR_SPYBUG)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let _p3_wall = sc.add_creature(P3, "P3 Wall", 0, 4).id();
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

    declare_blockers_as(&mut runner, P2, &[(p2_wall, ground_bandmate)])
        .expect("no floor engages on explicit pairs alone");
    declare_blockers_as(&mut runner, P3, &[]).expect("the last defender may decline");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for member in [ground_bandmate, flying_menace] {
        assert!(
            combat
                .blocker_assignments
                .get(&member)
                .is_some_and(|blockers| blockers.len() == 1),
            "propagation settles the lone wall on both band members"
        );
    }
}

/// CR 509.1c + CR 805.10d: a lure no single seat can satisfy alone is
/// still satisfied jointly. Canopy Stalker with menace (Goblin War
/// Drums), one bear per defender: the lure binds each seat (required 1
/// via deferral-aware legality), so the first decline shortfalls and is
/// rejected when no teammate completion covers the union; blocking with
/// both bears completes legally.
#[test]
fn split_menace_lure_block_cannot_be_declined_by_both_teammates() {
    let mut sc = team_board();
    let stalker = sc
        .add_creature_from_oracle(P0, "Canopy Stalker", 4, 2, CANOPY_STALKER)
        .id();
    let _drums = sc
        .add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(stalker, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[])
        .expect_err("P2's decline leaves the lure jointly unsatisfiable");
    declare_blockers_as(&mut runner, P2, &[(p2_bear, stalker)])
        .expect("the joint block starts with P2's bear");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, stalker)])
        .expect("the joint block completes with P3's bear");
}

/// CR 509.1c + CR 702.22h + CR 805.10d (R10-F2, R11-F1): the
/// team-maximum search scores extra pairs through settled maps, not
/// just the declared list. Goblin Trailblazer (menace) bands with
/// a Lured Mesa Pegasus; P2's ground bear blocks only the Trailblazer
/// while P3's Storm Crow can take either member. The lure is
/// satisfiable only with P2's pairs settled and propagated, so the
/// after-maximum must see them — pre-fix it scored the settled block
/// without the extra edges and falsely rejected P2's block with the
/// team-maximum error.
#[test]
fn team_maximum_sees_propagation_from_extra_pairs() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let pegasus = sc
        .add_creature_from_oracle(P0, "Mesa Pegasus", 1, 1, MESA_PEGASUS)
        .id();
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let crow = sc
        .add_creature_from_oracle(P3, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, pegasus, &mut setup_events),
        "reach: Lure enchants the Pegasus"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![
                (trailblazer, AttackTarget::Player(P3)),
                (pegasus, AttackTarget::Player(P3)),
            ],
            bands: vec![vec![trailblazer, pegasus]],
        },
    )
    .expect("the band declaration must be accepted");
    drive_to_declare_blockers(&mut runner);

    let (first, _, _) = blocker_prompt(&runner);
    assert_eq!(first, P2, "reach: P2 declares first in APNAP order");
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the lure stays satisfiable through propagation of P2's block");
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            player,
            must_be_blocked_targets,
            ..
        } => {
            assert_eq!(
                *player,
                P3,
                "reach: the teammate is prompted next, got {:?}",
                runner.state().waiting_for
            );
            assert!(
                must_be_blocked_targets
                    .get(&crow)
                    .is_some_and(|targets| targets.contains(&pegasus)),
                "P3's live prompt binds the Crow to the Lured Pegasus: {must_be_blocked_targets:?}"
            );
        }
        other => panic!("expected P3's DeclareBlockers prompt, got {other:?}"),
    }
    let combat = runner.state().combat.as_ref().expect("combat state");
    for member in [trailblazer, pegasus] {
        assert!(
            combat
                .blocker_assignments
                .get(&member)
                .is_some_and(|blockers| blockers == &vec![p2_bear]),
            "P2's block lands on the Trailblazer and propagates to the Pegasus"
        );
    }
}

/// CR 509.1b + CR 509.1c + CR 805.10d (M3): the team-maximum search
/// counts each proposed blocker once against the combat-wide cap.
/// Silent Arbiter caps the combat at one blocker; a vanilla attacker
/// aims at P3. P2's optional Bear must be rejected (it would take the
/// only slot from P3's Courtly-mandated Bear); P2 may decline so P3
/// blocks alone. Pre-fix the search staged P3's Bear into the live
/// maps before validating it, double-counting it to two and zeroing
/// both maxima — so P2's slot-stealing block was wrongly accepted.
#[test]
fn team_maximum_counts_each_blocker_once_under_the_combat_cap() {
    let mut sc = team_board();
    let attacker = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let _arbiter = sc
        .add_creature_from_oracle(P3, "Silent Arbiter", 1, 5, SILENT_ARBITER)
        .id();
    let courtly = sc
        .add_creature_from_oracle(P3, "Courtly Provocateur", 1, 1, COURTLY_PROVOCATEUR)
        .id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    runner.pass_holding_team().expect("active team passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes to P3");
    assert!(
        runner.state().waiting_for == (WaitingFor::Priority { player: P3 }),
        "reach: P3 holds priority for the activation, got {:?}",
        runner.state().waiting_for
    );
    runner.activate(courtly, 1).target_object(p3_bear).resolve();
    runner.advance_until_stack_empty();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(attacker, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, attacker)])
        .expect_err("P2's optional block takes P3's only slot");
    assert!(
        format!("{error:?}").contains("Declaration leaves"),
        "the rejection names the team maximum: {error:?}"
    );
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, attacker)])
        .expect("P3's required bear is accepted as the sole blocker");
}

/// CR 509.1b + CR 702.22h + CR 805.10d (M4): a sibling band member's
/// maximum does not bind another member's explicit shortfall. Hero
/// and Stalking Tiger band under War Drums; both Bears block the Hero.
/// P2's first block defers (Tiger's maximum of one is unengaged at
/// zero explicit blocks) and P3 completes; propagation settles both
/// walls on both members. Pre-fix the prefilter applied Tiger's
/// maximum across the band and rejected P2's block.
#[test]
fn band_member_maximum_does_not_bind_sibling_shortfalls() {
    let mut sc = team_board();
    let hero = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let _drums = sc
        .add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![
                (hero, AttackTarget::Player(P2)),
                (tiger, AttackTarget::Player(P2)),
            ],
            bands: vec![vec![hero, tiger]],
        },
    )
    .expect("the band declaration must be accepted");
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, hero)])
        .expect("the Hero shortfall defers past the sibling maximum");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, hero)])
        .expect("the teammate completes the Hero block");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for member in [hero, tiger] {
        assert!(
            combat
                .blocker_assignments
                .get(&member)
                .is_some_and(|blockers| blockers.len() == 2),
            "propagation settles both walls on both band members"
        );
    }
}

/// Guard for M4: an attacker carrying both menace and a maximum of one
/// still rejects a direct block past its maximum. Solo Stalking Tiger
/// under War Drums — P2's lone Bear needs two blockers the maximum
/// forbids, so the declaration is rejected without deferral.
#[test]
fn menace_maximum_one_still_rejects_direct_over_max_blocks() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let _drums = sc
        .add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    // Present so the rejection proves over-maximum, not missing supply.
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)])
        .expect_err("two blockers can never fit under a maximum of one");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the unsatisfiable floor: {error:?}"
    );
}

/// CR 509.1b + CR 805.10d (O1): the AI completion fallback returns a
/// hard-legal declaration even when no requirements score. Trailblazer
/// aims at P2; P2's Bear starts the menace block. P3's empty proposal
/// is rejected (floor), so the fallback must complete with P3's Bear —
/// pre-fix it returned empty (zero requirements meant an empty
/// witness) and the engine rejected the fallback too, wedging autoplay.
#[test]
fn ai_fallback_completes_teammate_started_menace_block() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(trailblazer, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the menace partial defers to the teammate");
    match complete_blocker_proposal(runner.state(), P3, &[], CombatTaxPosture::Refuse) {
        GameAction::DeclareBlockers { assignments } => assert_eq!(
            assignments,
            vec![(p3_bear, trailblazer)],
            "the fallback completes the menace block"
        ),
        other => panic!("expected a block completion, got {other:?}"),
    }
}

/// CR 509.1c + CR 805.10d (R3-F1): a teammate's tax decline reopens the
/// combined declaration instead of stranding combat. Trailblazer
/// (menace) + attacking Archangel (block tax {1}); each defender holds
/// a Bear and one red mana. P2 blocks and pays; P3 proposes and
/// declines. Nothing tax-free can advance P3, so P2's split is voided
/// (mana refunded) and P2 is re-prompted — then both pay and finish.
/// Pre-fix the decline rebuilt P3's prompt, where empty fails menace
/// and re-proposing re-quotes the declined tax.
#[test]
fn tax_decline_reopens_teammate_committed_split() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let _p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (trailblazer, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)]).expect("P2 starts the split");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P2,
            "the decline reopens P2's declaration, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P2 re-prompted, got {other:?}"),
    }
    // Recovery: P2 re-declares and pays again from the same single land
    // (proving the refund), then P3 pays and the split finishes.
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 re-declares after the reopen");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays again with refunded mana");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)]).expect("P3 proposes again");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays and finishes the split");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&trailblazer)
            .is_some_and(|blockers| blockers.len() == 2),
        "the combined block holds both Bears"
    );
}

/// CR 509.1c + CR 805.10d (R3-F3): competing per-seat lure requirements
/// share one achievable team maximum. Stalking Tiger (max 1) wearing
/// Lure attacks P3; each defender holds a Bear. P2 blocking alone
/// satisfies the maximum, so P2's block is accepted and P3 (whose Bear
/// can no longer legally block) may decline. Pre-fix the
/// remaining-seat maximum rejected P2's block.
#[test]
fn team_lure_first_seat_blocks_second_declines() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    // Present so P3's decline proves excuse-by-maximum, not missing supply.
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, tiger, &mut setup_events),
        "reach: Lure enchants the Tiger"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)])
        .expect("P2's block satisfies the team maximum");
    declare_blockers_as(&mut runner, P3, &[]).expect("P3 may decline");
}

/// Companion (R3-F3): P2 declining preserves the maximum for P3, so the
/// decline is accepted — but the team cannot decline both. Pre-fix the
/// union cover rejected P2's decline (P3's Bear cannot satisfy P2's
/// exact pair).
#[test]
fn team_lure_first_seat_declines_second_blocks() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    // Present so P2's decline proves maximum-preservation, not missing supply.
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, tiger, &mut setup_events),
        "reach: Lure enchants the Tiger"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    let error =
        declare_blockers_as(&mut runner, P3, &[]).expect_err("the team cannot decline both");
    assert!(
        format!("{error:?}").contains("block requirement"),
        "the rejection names the requirement: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, tiger)]).expect("P3 blocks alone");
}

/// Perf (CodeRabbit round-2 N2, R2-F6): the team-completion lookahead
/// must not materialize every teammate subset before trying a
/// singleton. P3's Avatar of Hope can block any of twenty-four
/// attackers; P2's partial menace block completes through one Avatar
/// assignment. Pre-fix this would build 2^24 subset choices before the
/// first probe; post-fix the singleton probe decides with work
/// proportional to enumerating legal pairs.
#[test]
fn teammate_lookahead_completes_without_enumerating_avatar_subsets() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let mut attacks = vec![(trailblazer, AttackTarget::Player(P2))];
    for index in 0..23 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P2)));
    }
    let _avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the Avatar singleton completes the menace floor");
}

/// CR 509.1b + CR 805.10d (CodeRabbit round-2 N3): a completion its
/// defender cannot pay for is not a completion. Trailblazer (menace) +
/// attacking Archangel of Tithes (block tax {1}); P2 holds a bear and a
/// land, P3 a bear and no mana. P2's single block would strand P3 (who
/// can neither complete nor decline), so it is rejected at once; both
/// seats may still decline.
#[test]
fn unaffordable_teammate_completion_rejects_the_partial_block() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (trailblazer, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect_err("P3 cannot afford the only completion");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    declare_blockers_as(&mut runner, P3, &[]).expect("P3 may decline");
}

/// Companion to the unaffordable-completion rejection (R2-F2): when
/// BOTH defenders can pay the block tax, the same split menace block
/// completes — P2 declares the first half and pays, then P3 finishes
/// and pays, and the combined block holds both Bears.
#[test]
fn affordable_teammate_completion_completes_the_split_block() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let _p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (trailblazer, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the first half defers to the funded teammate");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("the funded teammate finishes the floor");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays the tax");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&trailblazer)
            .is_some_and(|blockers| blockers.len() == 2),
        "the combined block holds both Bears"
    );
}

/// Companion-search completeness (CodeRabbit round-2 N4): Hulk on Tiger
/// (max 1) with P3 holding eight ground bears and a second attacker,
/// Ceratops (floor 3). The only completion is exactly three bears on
/// Ceratops; pairs on the already-full Tiger are pruned from the
/// choice universe, so the search finds the late triple in budget.
#[test]
fn cant_block_alone_finds_a_late_triple_completion() {
    let mut sc = team_board();
    // Creation order fixes IDs ascending: Tiger lowest, as witnessed.
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let hulk = sc
        .add_creature_from_oracle(P2, "Craven Hulk", 4, 4, CRAVEN_HULK)
        .id();
    let mut p3_bears = Vec::new();
    for index in 0..8 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let ceratops = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (ceratops, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(hulk, tiger)])
        .expect("the late triple on Ceratops completes Hulk");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_bears[0], ceratops),
            (p3_bears[1], ceratops),
            (p3_bears[2], ceratops),
        ],
    )
    .expect("three blockers finish on Ceratops");
}

/// Companion-search completeness in the other creation order (R2-F5):
/// same board with Ceratops created first, so the triple sits in the
/// early branches. Both orders must accept and finish with three
/// blockers on Ceratops.
#[test]
fn cant_block_alone_finds_an_early_triple_completion() {
    let mut sc = team_board();
    // Creation order fixes IDs ascending: Ceratops first here.
    let ceratops = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let hulk = sc
        .add_creature_from_oracle(P2, "Craven Hulk", 4, 4, CRAVEN_HULK)
        .id();
    let mut p3_bears = Vec::new();
    for index in 0..8 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (ceratops, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(hulk, tiger)])
        .expect("the early triple on Ceratops completes Hulk");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_bears[0], ceratops),
            (p3_bears[1], ceratops),
            (p3_bears[2], ceratops),
        ],
    )
    .expect("three blockers finish on Ceratops");
}

/// Four-pair split past Tiger pairs (R3-F5): Tiger (max 1, created
/// first so its pairs sort first) plus two Ceratops (floor 3; the
/// second stands in for Pathrazer of Ulamog — same floor-three
/// clause, and its annihilator resolves before blockers, orthogonal
/// to the search). P2 starts one Bear on each floor and leaves the
/// Tiger unblocked; P3 holds eight Bears (standing in for the 1/1
/// Goblin tokens — power is unexercised). The only completions are
/// 2+2 splits across the floors: monotonic restriction pruning cuts
/// the illegal Tiger-heavy subtrees, so the budgeted search finds
/// one and P2's partial is accepted. Fails without the pruning: the
/// search exhausts inside the Tiger subtrees and the deferral is
/// wrongly denied.
#[test]
fn split_floors_find_a_late_two_plus_two_completion() {
    let mut sc = team_board();
    // Creation order fixes IDs ascending: Tiger lowest, as witnessed.
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p2_bear_a = sc.add_creature(P2, "P2 Bear A", 2, 2).id();
    let p2_bear_b = sc.add_creature(P2, "P2 Bear B", 2, 2).id();
    let mut p3_bears = Vec::new();
    for index in 0..8 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let ceratops_a = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let ceratops_b = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (ceratops_a, AttackTarget::Player(P2)),
            (ceratops_b, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(
        &mut runner,
        P2,
        &[(p2_bear_a, ceratops_a), (p2_bear_b, ceratops_b)],
    )
    .expect("the 2+2 floor split completes the partial block");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_bears[0], ceratops_a),
            (p3_bears[1], ceratops_a),
            (p3_bears[2], ceratops_b),
            (p3_bears[3], ceratops_b),
        ],
    )
    .expect("P3 finishes both floors");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for ceratops in [ceratops_a, ceratops_b] {
        assert!(
            combat
                .blocker_assignments
                .get(&ceratops)
                .is_some_and(|blockers| blockers.len() == 3),
            "each Ceratops settles at exactly three blockers"
        );
    }
}

/// Four-pair split in the other creation order (R3-F5): same board
/// with both Ceratops created first, so the floor pairs sort early.
/// Both orders must accept and settle three blockers on each
/// Ceratops.
#[test]
fn split_floors_find_an_early_two_plus_two_completion() {
    let mut sc = team_board();
    // Creation order fixes IDs ascending: Ceratops first here.
    let ceratops_a = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let ceratops_b = sc
        .add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
        .id();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p2_bear_a = sc.add_creature(P2, "P2 Bear A", 2, 2).id();
    let p2_bear_b = sc.add_creature(P2, "P2 Bear B", 2, 2).id();
    let mut p3_bears = Vec::new();
    for index in 0..8 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (ceratops_a, AttackTarget::Player(P2)),
            (ceratops_b, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(
        &mut runner,
        P2,
        &[(p2_bear_a, ceratops_a), (p2_bear_b, ceratops_b)],
    )
    .expect("the 2+2 floor split completes the partial block");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_bears[0], ceratops_a),
            (p3_bears[1], ceratops_a),
            (p3_bears[2], ceratops_b),
            (p3_bears[3], ceratops_b),
        ],
    )
    .expect("P3 finishes both floors");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for ceratops in [ceratops_a, ceratops_b] {
        assert!(
            combat
                .blocker_assignments
                .get(&ceratops)
                .is_some_and(|blockers| blockers.len() == 3),
            "each Ceratops settles at exactly three blockers"
        );
    }
}

/// Six-pair split past Tiger pairs (R3-F5): same shape one floor
/// deeper — Tiger (max 1, created first) plus three Ceratops (floor
/// 3). P2 starts one Bear on each floor and leaves the Tiger
/// unblocked; P3 holds ten Bears. The only completions are 2+2+2
/// splits: pruning cuts the illegal Tiger-heavy subtrees, so the
/// budgeted search finds one and P2's partial is accepted. Fails
/// without the pruning.
#[test]
fn three_floor_split_completes_past_tiger_pairs() {
    let mut sc = team_board();
    // Creation order fixes IDs ascending: Tiger lowest, as witnessed.
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let mut p2_bears = Vec::new();
    for index in 0..3 {
        p2_bears.push(sc.add_creature(P2, &format!("P2 Bear {index}"), 2, 2).id());
    }
    let mut p3_bears = Vec::new();
    for index in 0..10 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let mut ceratops = Vec::new();
    for _ in 0..3 {
        ceratops.push(
            sc.add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
                .id(),
        );
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    let mut attacks = vec![(tiger, AttackTarget::Player(P2))];
    for attacker in &ceratops {
        attacks.push((*attacker, AttackTarget::Player(P2)));
    }
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    let mut declaration = Vec::new();
    for (index, attacker) in ceratops.iter().enumerate() {
        declaration.push((p2_bears[index], *attacker));
    }
    declare_blockers_as(&mut runner, P2, &declaration)
        .expect("the 2+2+2 floor split completes the partial block");
    declare_blockers_as(
        &mut runner,
        P3,
        &[
            (p3_bears[0], ceratops[0]),
            (p3_bears[1], ceratops[0]),
            (p3_bears[2], ceratops[1]),
            (p3_bears[3], ceratops[1]),
            (p3_bears[4], ceratops[2]),
            (p3_bears[5], ceratops[2]),
        ],
    )
    .expect("P3 finishes all three floors");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for attacker in &ceratops {
        assert!(
            combat
                .blocker_assignments
                .get(attacker)
                .is_some_and(|blockers| blockers.len() == 3),
            "each Ceratops settles at exactly three blockers"
        );
    }
}

/// Exhaustion denies the deferral (R3-F5): four Ceratops (floor 3)
/// plus the Tiger, P2 starting one Bear on each floor, P3 holding
/// twelve Bears. A 2+2+2+2 completion exists, but it sits past
/// every budget even with pruning, so the lookahead exhausts and
/// the deferral is denied with the floor error rather than granted
/// on a guess. Exhaustion is fail-closed, and it maps to the same
/// floor error as a genuine miss (it claims no completion was
/// exhibited, not that none exists).
#[test]
fn floor_completion_search_exhaustion_denies_the_deferral() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let mut p2_bears = Vec::new();
    for index in 0..4 {
        p2_bears.push(sc.add_creature(P2, &format!("P2 Bear {index}"), 2, 2).id());
    }
    let mut p3_bears = Vec::new();
    for index in 0..12 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let mut ceratops = Vec::new();
    for _ in 0..4 {
        ceratops.push(
            sc.add_creature_from_oracle(P0, "Rampaging Ceratops", 5, 4, RAMPAGING_CERATOPS)
                .id(),
        );
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    let mut attacks = vec![(tiger, AttackTarget::Player(P2))];
    for attacker in &ceratops {
        attacks.push((*attacker, AttackTarget::Player(P2)));
    }
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    let mut declaration = Vec::new();
    for (index, attacker) in ceratops.iter().enumerate() {
        declaration.push((p2_bears[index], *attacker));
    }
    perf_counters::reset();
    let error = declare_blockers_as(&mut runner, P2, &declaration)
        .expect_err("an unexhibited completion denies the deferral");
    assert!(
        format!("{error:?}").contains("must be blocked by 3 or more"),
        "exhaustion maps to the floor error: {error:?}"
    );
    assert!(
        perf_counters::snapshot().block_completion_search_exhaustions >= 1,
        "the deny came from an exhausted search, not a completed miss"
    );
}

/// Probes before building with requirements present (R3-F6): the
/// R2-F6 24-attacker board plus a Courtly mandate on P3's Avatar of
/// Hope. Trailblazer (menace) and 23 Bears attack P3; P2 starts one
/// Bear on Trailblazer. One Avatar assignment completes menace and
/// obeys the mandate — and the lookahead must find that singleton
/// WITHOUT building the Avatar's 2^24 subset universe first: the
/// lookahead's own build counter stays zero across P2's declaration,
/// and total materialized choices stay bounded (dozens of ambient
/// single-blocker universes, never the 16M Avatar universe).
/// (Pre-fix this board bypassed the fast path on the nonempty
/// requirement set and built all subsets before the first probe.)
#[test]
fn mandated_avatar_singleton_probes_before_building_subsets() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let mut attacks = vec![(trailblazer, AttackTarget::Player(P3))];
    for index in 0..23 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P3)));
    }
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let courtly = sc
        .add_creature_from_oracle(P3, "Courtly Provocateur", 1, 1, COURTLY_PROVOCATEUR)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear_a = sc.add_creature(P3, "P3 Bear A", 2, 2).id();
    let p3_bear_b = sc.add_creature(P3, "P3 Bear B", 2, 2).id();
    let mut runner = sc.build();

    runner.pass_holding_team().expect("active team passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes to P3");
    runner.activate(courtly, 1).target_object(avatar).resolve();
    runner.advance_until_stack_empty();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the mandated Avatar singleton completes menace");
    let snap = perf_counters::snapshot();
    // Reach-guard: P3 blocking without the Avatar must fail on the
    // mandate score (not floors — Trailblazer is fully blocked) —
    // otherwise the zero below would hold on the empty fast path
    // instead of the nonempty-requirement path under test.
    // (Snapshot already taken, so this declaration cannot move it.)
    let vanilla = attacks[1].0;
    let error = declare_blockers_as(
        &mut runner,
        P3,
        &[(p3_bear_a, trailblazer), (p3_bear_b, vanilla)],
    )
    .expect_err("skipping the mandated Avatar fails the score");
    assert!(
        format!("{error:?}").contains("obtainable"),
        "the rejection is the mandate shortfall: {error:?}"
    );
    assert_eq!(
        snap.block_lookahead_constraint_builds, 0,
        "the lookahead builds no universe before the singleton probe hits"
    );
    assert!(
        snap.block_declaration_subset_choices_built < 1000,
        "total materialized choices stay bounded (got {})",
        snap.block_declaration_subset_choices_built
    );
}

/// Small-board companion to the 24-attacker regression (R3-F6): same
/// shape with eight attackers, where ambient team-maximum and prompt
/// builds still run but the lookahead's own build counter stays
/// zero. Forcing the build before the probes makes it one
/// (toggle-verified) — a binary pin the cumulative counter cannot
/// give, since ambient builds dominate small boards.
#[test]
fn mandated_avatar_singleton_bounds_lookahead_builds() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let mut attacks = vec![(trailblazer, AttackTarget::Player(P3))];
    for index in 0..7 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P3)));
    }
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let courtly = sc
        .add_creature_from_oracle(P3, "Courtly Provocateur", 1, 1, COURTLY_PROVOCATEUR)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear_a = sc.add_creature(P3, "P3 Bear A", 2, 2).id();
    let p3_bear_b = sc.add_creature(P3, "P3 Bear B", 2, 2).id();
    let mut runner = sc.build();

    runner.pass_holding_team().expect("active team passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes to P3");
    runner.activate(courtly, 1).target_object(avatar).resolve();
    runner.advance_until_stack_empty();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("the mandated Avatar singleton completes menace");
    let snap = perf_counters::snapshot();
    // Reach-guard: P3 blocking without the Avatar must fail on the
    // mandate score (not floors — Trailblazer is fully blocked).
    let vanilla = attacks[1].0;
    let error = declare_blockers_as(
        &mut runner,
        P3,
        &[(p3_bear_a, trailblazer), (p3_bear_b, vanilla)],
    )
    .expect_err("skipping the mandated Avatar fails the score");
    assert!(
        format!("{error:?}").contains("obtainable"),
        "the rejection is the mandate shortfall: {error:?}"
    );
    assert_eq!(
        snap.block_lookahead_constraint_builds, 0,
        "the lookahead builds no universe before the singleton probe hits"
    );
}

/// The trusted persisted wire the production writer produces.
fn capture_wire(state: &GameState) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("the persisted state serializes")
}

/// The production restore: decode, prepare, finalize.
fn restore_persisted(wire: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(wire)
        .expect("the persisted wire decodes")
        .into_game_state()
}

/// Remove every `key` from every object in `wire`; returns removals.
/// What a pre-#12036 writer persisted: the same wire without lists
/// the old writer never wrote (`serde(default)` yields empty).
fn strip_wire_key(wire: &mut serde_json::Value, key: &str) -> usize {
    match wire {
        serde_json::Value::Object(object) => {
            let mut removed = usize::from(object.remove(key).is_some());
            for child in object.values_mut() {
                removed += strip_wire_key(child, key);
            }
            removed
        }
        serde_json::Value::Array(values) => values
            .iter_mut()
            .map(|child| strip_wire_key(child, key))
            .sum(),
        _ => 0,
    }
}

/// Mid-declaration restore (R3-F7): a v0.143.0 writer persisted P2's
/// per-seat declaration event but no explicit-pair list. Tiger
/// attacks P2, a Bear attacks P3; P2 blocks Tiger with a Bear. The
/// save at P3's prompt, stripped of the list, restores with Tiger's
/// slot reconstructed as occupied: P3 cannot add a second Bear to
/// Tiger (maximum), but finishes on its own attacker.
#[test]
fn restored_mid_declaration_save_keeps_tiger_slot_occupied() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p3_attacker = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (p3_attacker, AttackTarget::Player(P3)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)]).expect("P2 takes Tiger's only slot");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "reach: the save pauses at P3's prompt"
    );

    let mut wire = capture_wire(runner.state());
    let stripped = strip_wire_key(&mut wire, "declared_block_pairs");
    assert!(stripped > 0, "reach: the fresh save carries the list");
    let restored = restore_persisted(wire).expect("the legacy save restores");
    assert_eq!(
        restored
            .combat
            .as_ref()
            .expect("combat state")
            .declared_block_pairs,
        vec![(p2_bear, tiger)],
        "Tiger's slot is reconstructed from P2's pending event"
    );
    *runner.state_mut() = restored;

    let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, tiger)])
        .expect_err("Tiger's slot is already occupied");
    assert!(
        format!("{error:?}").contains("can't be blocked by more than 1"),
        "the rejection names the maximum: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, p3_attacker)])
        .expect("P3 finishes on its own attacker");
}

/// Incompatible-save refusal (R3-F7): seats marked decided with no
/// pending declaration record leave the explicit pairs unprovable
/// (live maps mix declared and propagated pairs), so the production
/// restore refuses rather than resuming with misjudged legality.
#[test]
fn restored_mid_declaration_save_without_record_is_refused() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p3_attacker = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (p3_attacker, AttackTarget::Player(P3)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)]).expect("P2 takes Tiger's only slot");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "reach: the save pauses at P3's prompt"
    );

    let mut wire = capture_wire(runner.state());
    let stripped_pairs = strip_wire_key(&mut wire, "declared_block_pairs");
    let stripped_events = strip_wire_key(&mut wire, "pending_blocker_declaration_events");
    assert!(
        stripped_pairs > 0 && stripped_events > 0,
        "reach: the fresh save carries both the list and P2's event"
    );
    let error = restore_persisted(wire).expect_err("no record to rebuild from");
    assert!(
        matches!(
            error,
            PersistedRestoreError::RehydrationFailed(ref message)
                if message.contains("incompatible mid-declaration save")
        ),
        "the refusal names the incompatibility: {error:?}"
    );
}

/// Requirement-free validation builds no subset universe (CodeRabbit
/// round-4 Q0): 24 Bears attack P3; P2 declines and P3 submits its
/// untapped Avatar against one Bear alone. Scoring a
/// requirement-free declaration must not materialize the Avatar's
/// 2^24 subset universe to learn required and score are both zero.
#[test]
fn requirement_free_avatar_singleton_validates_without_building() {
    let mut sc = team_board();
    let mut attacks = Vec::new();
    for index in 0..24 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P3)));
    }
    let first = attacks[0].0;
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    // P2 holds a Bear so the engine prompts the decline (a seat with
    // nothing to block with is skipped outright).
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    perf_counters::reset();
    declare_blockers_as(&mut runner, P3, &[(avatar, first)])
        .expect("the Avatar singleton blocks one Bear");
    let built = perf_counters::snapshot().block_declaration_subset_choices_built;
    assert!(
        built < 1000,
        "validation builds no Avatar universe (got {built} choices)"
    );
}

/// Small-board companion pinning the requirement-free fast path
/// (Q0): same shape with eight attackers. Always building would
/// materialize the Avatar's 256 subsets here; skipping keeps the
/// counter near zero (toggle-verified).
#[test]
fn requirement_free_validation_skips_build_on_small_board() {
    let mut sc = team_board();
    let mut attacks = Vec::new();
    for index in 0..8 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P3)));
    }
    let first = attacks[0].0;
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    // P2 holds a Bear so the engine prompts the decline (a seat with
    // nothing to block with is skipped outright).
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    perf_counters::reset();
    declare_blockers_as(&mut runner, P3, &[(avatar, first)])
        .expect("the Avatar singleton blocks one Bear");
    let built = perf_counters::snapshot().block_declaration_subset_choices_built;
    assert!(
        built < 100,
        "validation builds no Avatar universe (got {built} choices)"
    );
}

/// Empty-declaration restore (CodeRabbit round-4 Q6): P2 legally
/// declines (empty assignments, still a recorded declaration) and the
/// save at P3's prompt round-trips unmodified — a present record with
/// no assignments is proven emptiness, not missing evidence. Only a
/// save with decided seats and no record at all is refused.
#[test]
fn restored_mid_declaration_save_after_empty_decline_round_trips() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p3_attacker = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (tiger, AttackTarget::Player(P2)),
            (p3_attacker, AttackTarget::Player(P3)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 declines");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "reach: the save pauses at P3's prompt"
    );

    let wire = capture_wire(runner.state());
    let restored = restore_persisted(wire).expect("the empty-decline save restores");
    assert!(
        restored
            .combat
            .as_ref()
            .expect("combat state")
            .declared_block_pairs
            .is_empty(),
        "nothing committed means nothing reconstructed"
    );
    *runner.state_mut() = restored;

    declare_blockers_as(&mut runner, P3, &[(p3_bear, p3_attacker)])
        .expect("P3 finishes on its own attacker");
}

/// Paid commit ignores payment taps (CodeRabbit round-4 Q2): Archangel
/// of Tithes attacks P2 ({1} per blocker); P2's Birds of Paradise is
/// P2's only mana source, so paying its own tax taps itself. The
/// blocker was untapped when chosen (CR 509.1a is a choice-time check)
/// and tapping to pay during 509.1f costs cannot retroactively
/// invalidate the choice: the commit lands. (Revalidating at commit
/// rejects a paid-for declaration after the mana is spent.)
#[test]
fn taxed_blocker_tapped_to_pay_its_own_tax_still_commits() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let birds = sc
        .add_creature_from_oracle(P2, "Birds of Paradise", 0, 1, BIRDS_OF_PARADISE)
        .id();
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(archangel, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(birds, archangel)])
        .expect("the taxed declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("paying with the blocker itself commits");
    assert!(
        runner.state().objects[&birds].tapped,
        "reach: the Birds tapped itself to pay"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&archangel)
            .is_some_and(|blockers| blockers == &vec![birds]),
        "the paid block is recorded"
    );
}

/// Stacked lures keep effect identity in the team maximum (CodeRabbit
/// round-4 Q3): attacker A carries one Lure, attacker B two, and each
/// defender holds one Bear that can block either. Both Bears on B
/// obeys four requirements; P2 blocking A caps the team at three, so
/// P2's partial is rejected. Collapsing the two B auras into one
/// entry would report two either way and wrongly accept.
#[test]
fn stacked_lure_split_preserves_effect_identity_in_team_maximum() {
    let mut sc = team_board();
    let attacker_a = sc.add_creature(P0, "Attacker A", 2, 2).id();
    let attacker_b = sc.add_creature(P0, "Attacker B", 2, 2).id();
    let lure_a = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let lure_b1 = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let lure_b2 = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    // Present so the team maximum counts P3's completion, not missing supply.
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure_a, attacker_a, &mut setup_events),
        "reach: Lure enchants attacker A"
    );
    assert!(
        attach_to_with_events(runner.state_mut(), lure_b1, attacker_b, &mut setup_events),
        "reach: first Lure enchants attacker B"
    );
    assert!(
        attach_to_with_events(runner.state_mut(), lure_b2, attacker_b, &mut setup_events),
        "reach: second Lure enchants attacker B"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (attacker_a, AttackTarget::Player(P2)),
            (attacker_b, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, attacker_a)])
        .expect_err("blocking A caps the team below its maximum");
    assert!(
        format!("{error:?}").contains("CR 509.1c"),
        "the rejection names the requirement rule: {error:?}"
    );
}

/// Unexplored team maximum is not zero (CodeRabbit round-4 Q4): Tiger
/// (max 1) attacks P3; P2 holds one Bear and P3 holds twelve, one
/// mandated by Courtly Provocateur. The joint space (2^13) trips the
/// choice-product guard, so the fresh search reports unexplored — but
/// a greedy feasible witness (the mandated Bear on Tiger) lower-bounds
/// it at one, and P2 spending Tiger's only slot drops the proven
/// after-maximum to zero. P2's block is rejected instead of accepted
/// on an unexplored zero.
#[test]
fn optional_block_cannot_spend_mandated_slot_past_guard() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut p3_bears = Vec::new();
    for index in 0..12 {
        p3_bears.push(sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2).id());
    }
    let courtly = sc
        .add_creature_from_oracle(P3, "Courtly Provocateur", 1, 1, COURTLY_PROVOCATEUR)
        .id();
    let mut runner = sc.build();

    runner.pass_holding_team().expect("active team passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes to P3");
    runner
        .activate(courtly, 1)
        .target_object(p3_bears[0])
        .resolve();
    runner.advance_until_stack_empty();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)])
        .expect_err("P2 cannot spend the mandated blocker's only slot");
    assert!(
        format!("{error:?}").contains("0 of 1 team block requirement"),
        "the rejection names the dropped maximum: {error:?}"
    );
}

/// Counter-cost payment survives the reopen (CodeRabbit round-4 Q7):
/// same split as the tax-reopen test, but P2's only mana is a
/// Gemstone Mine. Paying removes a mining counter; P3's decline
/// reopens the split, and the Mine comes back untapped with all
/// three counters — otherwise the re-declaration strands on mana.
#[test]
fn tax_reopen_restores_spent_mining_counters() {
    let mining = parse_counter_type("mining");
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mine = sc
        .add_land_from_oracle(P2, "Gemstone Mine", GEMSTONE_MINE)
        .id();
    sc.with_counter(mine, mining.clone(), 3);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let _p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (trailblazer, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)]).expect("P2 starts the split");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax from the Mine");
    assert_eq!(
        runner.state().objects[&mine].counters.get(&mining),
        Some(&2),
        "reach: payment spent one mining counter"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P2,
            "the decline reopens P2's declaration, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P2 re-prompted, got {other:?}"),
    }
    let mine_object = &runner.state().objects[&mine];
    assert!(
        !mine_object.tapped,
        "the reopen untaps the Mine for the re-declaration"
    );
    assert_eq!(
        mine_object.counters.get(&mining),
        Some(&3),
        "the reopen restores the spent mining counter"
    );
    // Recovery: the refunded Mine pays again and the split finishes.
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 re-declares after the reopen");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays again with refunded counters");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)]).expect("P3 proposes again");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays and finishes the split");
}

/// Reopen re-evaluates blocking-gated layers (CodeRabbit round-4 Q9):
/// same split with Intrepid Ace (+2/+0 while not blocking) as P2's
/// blocker. After P3's decline reopens, the Ace is no longer blocking
/// and must read 4/1 again — without the layers mark the flush skips
/// re-evaluation and the stale blocking value (2/1) survives.
#[test]
fn tax_reopen_refreshes_blocking_gated_power() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let ace = sc
        .add_creature_from_oracle(P2, "Intrepid Ace", 2, 1, INTREPID_ACE)
        .id();
    let _p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let _p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (trailblazer, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(ace, trailblazer)]).expect("P2 starts the split");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    assert_eq!(
        runner.state().objects[&ace].power,
        Some(2),
        "reach: the blocking Ace loses its bonus"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    assert_eq!(
        runner.state().objects[&ace].power,
        Some(4),
        "the reopened (unblocked) Ace regains its bonus"
    );
}

/// CR 702.14c + CR 805.10e (CodeRabbit round-2 N5): landwalk reads the
/// ATTACKED player, not the blocker's controller. River Boa attacks P2;
/// P2 holds an Island, P3 none: the Boa is unblockable, so neither
/// seat's prompt offers it and P3's block is rejected.
#[test]
fn teammate_cannot_block_landwalk_attacker_aimed_at_island_holder() {
    let mut sc = team_board();
    let boa = sc
        .add_creature_from_oracle(P0, "River Boa", 2, 1, RIVER_BOA)
        .id();
    let plain = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let _p2_island = sc.add_basic_land(P2, ManaColor::Blue);
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (boa, AttackTarget::Player(P2)),
            (plain, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    let (prompted, _, targets) = blocker_prompt(&runner);
    assert_eq!(prompted, P2, "the attacked seat declares first");
    assert!(
        !targets.iter().any(|entry| entry.1.contains(&boa)),
        "the unblockable Boa must not be offered to P2"
    );
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    let (prompted, _, targets) = blocker_prompt(&runner);
    assert_eq!(prompted, P3, "the teammate declares next");
    assert!(
        !targets.iter().any(|entry| entry.1.contains(&boa)),
        "the unblockable Boa must not be offered to P3"
    );
    let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
        .expect_err("P3 cannot block the unblockable Boa");
    assert!(
        format!("{error:?}").contains("landwalk"),
        "the rejection names landwalk: {error:?}"
    );
    let _ = p2_bear;
}

/// Converse: the Island sits only with P3 while the Boa attacks P2.
/// The attacked player holds no Island, so the Boa is blockable and
/// P3's Bear blocks it.
#[test]
fn teammate_may_block_landwalk_attacker_when_attacked_seat_lacks_the_land() {
    let mut sc = team_board();
    let boa = sc
        .add_creature_from_oracle(P0, "River Boa", 2, 1, RIVER_BOA)
        .id();
    let plain = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let _p3_island = sc.add_basic_land(P3, ManaColor::Blue);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (boa, AttackTarget::Player(P2)),
            (plain, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    let (prompted, _, targets) = blocker_prompt(&runner);
    assert_eq!(prompted, P3, "the teammate declares next");
    assert!(
        targets.iter().any(|entry| entry.1.contains(&boa)),
        "the blockable Boa must be offered to P3"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
        .expect("no Island with the attacked player: the block is legal");
    let _ = p2_bear;
}

/// CR 702.22h + CR 509.3: band members blocked only via propagation
/// still became blocked, so trigger inputs carry their pairs. A wall on
/// the Hero of a Hero/Deeproot Warrior band fires Deeproot's
/// becomes-blocked trigger once (bare per-attacker form); Battle Strain
/// fires once for the wall (per-blocker dedup even across the explicit
/// and propagated pairs).
#[test]
fn band_propagation_feeds_trigger_inputs_once_per_form() {
    let mut sc = team_board();
    let ground_bandmate = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let warrior = sc
        .add_creature_from_oracle(P0, "Deeproot Warrior", 2, 2, DEEPROOT_WARRIOR)
        .id();
    let strain = sc
        .add_enchantment_from_oracle(P0, "Battle Strain", BATTLE_STRAIN)
        .id();
    let p2_wall = sc.add_creature(P2, "P2 Wall", 0, 4).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![
                (ground_bandmate, AttackTarget::Player(P2)),
                (warrior, AttackTarget::Player(P2)),
            ],
            bands: vec![vec![ground_bandmate, warrior]],
        },
    )
    .expect("the band declaration must be accepted");
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_wall, ground_bandmate)])
        .expect("one wall on the Hero is accepted outright");
    if let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = runner.state().waiting_for.clone()
    {
        let order: Vec<usize> = (0..triggers.len()).collect();
        game_engine::apply(
            runner.state_mut(),
            player,
            GameAction::OrderTriggers { order },
        )
        .expect("trigger ordering must be accepted");
    }
    let warrior_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == warrior)
        .count();
    assert_eq!(
        warrior_triggers, 1,
        "the propagated block fires becomes-blocked once"
    );
    let strain_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == strain)
        .count();
    assert_eq!(
        strain_triggers, 1,
        "the wall triggers Strain once across both its pairs"
    );
}

/// CR 509.1c + CR 805.10d: an optional first block must not erase a
/// teammate's mandatory block. Tiger (max 1) attacks P3; P3's bear
/// must block (Courtly Provocateur); P2's optional bear would fill the
/// maximum. P2's block is rejected (it destroys the team's only way to
/// obey the requirement); P2 may decline and P3 blocks alone.
#[test]
fn optional_first_block_must_not_erase_mandatory_team_block() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let courtly = sc
        .add_creature_from_oracle(P3, "Courtly Provocateur", 1, 1, COURTLY_PROVOCATEUR)
        .id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    // P3 must hold priority to tap Courtly: the active team passes,
    // then P2 passes individually within the holding team.
    runner.pass_holding_team().expect("active team passes");
    game_engine::apply(runner.state_mut(), P2, GameAction::PassPriority).expect("P2 passes to P3");
    assert!(
        runner.state().waiting_for == (WaitingFor::Priority { player: P3 }),
        "reach: P3 holds priority for the activation, got {:?}",
        runner.state().waiting_for
    );
    runner.activate(courtly, 1).target_object(p3_bear).resolve();
    runner.advance_until_stack_empty();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tiger, AttackTarget::Player(P3))]);
    drive_to_declare_blockers(&mut runner);

    let error = declare_blockers_as(&mut runner, P2, &[(p2_bear, tiger)])
        .expect_err("P2's optional block erases P3's mandate");
    assert!(
        format!("{error:?}").contains("block requirement"),
        "the rejection names the team requirement: {error:?}"
    );
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, tiger)])
        .expect("P3's required bear is accepted as the sole blocker");
}

/// CR 509.1b + CR 805.10e (R2-F8): a teammate cannot block Tromokratis
/// while the attacked seat controls a creature that cannot block. P2's
/// tapped Bear makes the unless-all scope unmeetable (Gatherer ruling
/// 2/1/2014), so P3's block is rejected; P3 may still decline.
#[test]
fn teammate_cannot_block_tromokratis_past_tapped_seat_blocker() {
    let mut sc = team_board();
    let tromokratis = sc
        .add_creature_from_oracle(P0, "Tromokratis", 8, 8, TROMOKRATIS)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    runner.state_mut().objects.get_mut(&p2_bear).unwrap().tapped = true;

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(tromokratis, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    let (prompted, _, _) = blocker_prompt(&runner);
    assert_eq!(prompted, P3, "P2 has no blockers to declare with");
    let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, tromokratis)])
        .expect_err("the tapped Bear makes Tromokratis unblockable");
    assert!(
        format!("{error:?}").contains("cannot block it"),
        "the rejection names the unmeetable scope: {error:?}"
    );
    declare_blockers_as(&mut runner, P3, &[]).expect("P3 may decline");
}

/// Turn an existing battlefield creature into a Siege battle with the
/// given protector and printed defense (local copy of the helper in
/// `attack_target_latch.rs`: it is private to that module).
fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

/// CR 702.14c + CR 805.10e (R2-F7, R3-F9 fixtures): landwalk against
/// a planeswalker reads the controller. River Boa attacks P2's Jace,
/// the Mind Sculptor (printed, from the fixture database): with an
/// Island under P2 (and none under P3), P3's Bear is neither offered
/// nor accepted; with the Island only under P3, P3's Bear blocks.
#[test]
fn landwalk_reads_planeswalker_controller_for_teammate_block() {
    let db = shared_card_db().expect("integration fixture must be present");
    for island_seat in [P2, P3] {
        let mut sc = team_board();
        let boa = sc
            .add_creature_from_oracle(P0, "River Boa", 2, 1, RIVER_BOA)
            .id();
        let jace = sc.add_real_card(P2, "Jace, the Mind Sculptor", Zone::Battlefield, db);
        let plain = sc.add_creature(P0, "P0 Bear", 2, 2).id();
        let _island = sc.add_basic_land(island_seat, ManaColor::Blue);
        let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
        let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
        let mut runner = sc.build();

        drive_to_declare_attackers(&mut runner);
        declare_attackers_as(
            &mut runner,
            P0,
            &[
                (boa, AttackTarget::Planeswalker(jace)),
                (plain, AttackTarget::Player(P2)),
            ],
        );
        drive_to_declare_blockers(&mut runner);

        declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
        let (prompted, _, targets) = blocker_prompt(&runner);
        assert_eq!(prompted, P3, "the teammate declares next");
        let offered = targets.iter().any(|entry| entry.1.contains(&boa));
        if island_seat == P2 {
            assert!(!offered, "the unblockable Boa must not be offered to P3");
            let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
                .expect_err("P3 cannot block the unblockable Boa");
            assert!(
                format!("{error:?}").contains("landwalk"),
                "the rejection names landwalk: {error:?}"
            );
        } else {
            assert!(offered, "the blockable Boa must be offered to P3");
            declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
                .expect("no Island with the controller: the block is legal");
        }
    }
}

/// CR 702.14c + CR 805.10e (R2-F7, R3-F9 fixtures): landwalk against
/// a battle reads the protector, not the controller. P0 casts a
/// printed Invasion of Zendikar ({3}{G}); its synthesized as-enters
/// intrinsic pauses for a protector choice (P2 and P3 are both legal
/// opponents) and P0 selects P2, then declines the tutor search. With
/// an Island under P2, P3's Bear is neither offered nor accepted; with
/// the Island only under P0 (the controller), P3's Bear blocks.
#[test]
fn landwalk_reads_battle_protector_for_teammate_block() {
    for island_seat in [P2, P0] {
        let mut sc = team_board();
        let boa = sc
            .add_creature_from_oracle(P0, "River Boa", 2, 1, RIVER_BOA)
            .id();
        let invasion = sc
            .add_siege_to_hand_from_oracle(P0, "Invasion of Zendikar", INVASION_OF_ZENDIKAR)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 3,
            })
            .id();
        sc.with_mana_pool(
            P0,
            vec![
                mana(ManaType::Green),
                mana(ManaType::Colorless),
                mana(ManaType::Colorless),
                mana(ManaType::Colorless),
            ],
        );
        let plain = sc.add_creature(P0, "P0 Bear", 2, 2).id();
        let _island = sc.add_basic_land(island_seat, ManaColor::Blue);
        let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
        let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
        // Tutor targets: two basic Forests, so the up-to-two search
        // surfaces a real prompt (declined below).
        for _ in 0..2 {
            sc.add_land_to_library_top(P0, "Forest")
                .as_basic()
                .with_subtypes(vec!["Forest"]);
        }
        let mut runner = sc.build();

        runner.cast(invasion).resolve();
        // ETB: the as-enters protector choice pauses first (two legal
        // opponents), the Siege finishes entering, then the tutor
        // trigger resolves (declined: up to two may find zero). Step
        // manually: breaking at the first priority would strand the
        // tutor on the stack.
        let mut chose_protector = false;
        let mut answered_search = false;
        let mut siege = None;
        for _ in 0..24 {
            // Printed type-line metadata the Oracle-text ETB object does
            // not carry (subtypes, defense, counters) — set as soon as
            // the Siege lands, before any priority pass lets SBA defeat
            // the counter-less Siege. The cast, ETB trigger, tutor, and
            // protector choice are all production paths.
            if chose_protector && siege.is_none() {
                let found = runner
                    .state()
                    .battlefield
                    .iter()
                    .find(|id| {
                        runner.state().objects.get(id).is_some_and(|obj| {
                            obj.controller == P0
                                && obj.name == "Invasion of Zendikar"
                                && obj.card_types.core_types.contains(&CoreType::Battle)
                        })
                    })
                    .copied();
                if let Some(id) = found {
                    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
                    obj.card_types.subtypes = vec!["Siege".to_string()];
                    obj.base_card_types = obj.card_types.clone();
                    obj.defense = Some(3);
                    obj.base_defense = Some(3);
                    obj.counters.insert(CounterType::Defense, 3);
                    siege = Some(id);
                }
            }
            match runner.state().waiting_for.clone() {
                // The synthesized Siege intrinsic asks as a named
                // opponent choice (options are player numbers). No
                // SBA-backstop arm: if the intrinsic ever stops
                // installing, this must fail loudly, not pass via the
                // backstop.
                WaitingFor::NamedChoice { options, .. } => {
                    assert!(
                        options.iter().any(|o| o == "2") && options.iter().any(|o| o == "3"),
                        "both opponents are legal protectors: {options:?}"
                    );
                    runner
                        .act(GameAction::ChooseOption {
                            choice: "2".to_string(),
                        })
                        .expect("P0 selects P2 as protector");
                    chose_protector = true;
                }
                WaitingFor::SearchChoice { .. } => {
                    runner
                        .act(GameAction::SelectCards { cards: vec![] })
                        .expect("the up-to-two search may find zero");
                    answered_search = true;
                }
                WaitingFor::Priority { player } => {
                    if runner.state().stack.is_empty() && chose_protector && answered_search {
                        break;
                    }
                    game_engine::apply(runner.state_mut(), player, GameAction::PassPriority)
                        .expect("priority passes around");
                }
                other => panic!("unexpected prompt after the cast: {other:?}"),
            }
        }
        assert!(chose_protector, "reach: the ETB asked for a protector");
        assert!(answered_search, "reach: the ETB tutor was answered");
        let siege = siege.expect("reach: the Siege is on the battlefield");
        assert!(
            runner.state().battlefield.contains(&siege),
            "reach: the Siege survives to combat"
        );
        assert_eq!(
            runner.state().objects[&siege].protector(),
            Some(P2),
            "reach: P2 protects the Siege"
        );

        drive_to_declare_attackers(&mut runner);
        declare_attackers_as(
            &mut runner,
            P0,
            &[
                (boa, AttackTarget::Battle(siege)),
                (plain, AttackTarget::Player(P2)),
            ],
        );
        drive_to_declare_blockers(&mut runner);

        declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
        let (prompted, _, targets) = blocker_prompt(&runner);
        assert_eq!(prompted, P3, "the teammate declares next");
        let offered = targets.iter().any(|entry| entry.1.contains(&boa));
        if island_seat == P2 {
            assert!(!offered, "the unblockable Boa must not be offered to P3");
            let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
                .expect_err("P3 cannot block the unblockable Boa");
            assert!(
                format!("{error:?}").contains("landwalk"),
                "the rejection names landwalk: {error:?}"
            );
        } else {
            assert!(offered, "the blockable Boa must be offered to P3");
            declare_blockers_as(&mut runner, P3, &[(p3_bear, boa)])
                .expect("no Island with the protector: the block is legal");
        }
    }
}
