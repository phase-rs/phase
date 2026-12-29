//! CR 805.10d: in Two-Headed Giant the defending TEAM declares blockers as one
//! combined block — creatures controlled by any defending player can block a
//! creature attacking any player on the defending team, and the combined set
//! must be legal as a whole (menace counts both teammates' blockers).
//!
//! 2HG seating (`FormatConfig::two_headed_giant()`, 4 players): P0+P1 are team
//! A, P2+P3 team B (see `game::topology::teammates`).

use crate::support::shared_card_db;
use engine::game::combat::{
    complete_blocker_proposal, find_blocker_proposal, AttackTarget, CombatTaxPosture,
};
use engine::game::effects::attach::attach_to_with_events;
use engine::game::effects::token::predefined_token_abilities;
use engine::game::engine as game_engine;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    GameState, PaymentTransactionRoot, PersistedGameState, PersistedRestoreError, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::{Phase, PhaseStop, PhaseStopScope};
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
const GAEAS_PROTECTOR: &str = "This creature must be blocked if able.";
const SLAYERS_CLEAVER: &str =
    "Equipped creature gets +3/+1 and must be blocked by an Eldrazi if able.\nEquip {4}";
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
const BLOOD_PET: &str = "Sacrifice this creature: Add {B}.";
const GEMSTONE_MINE: &str = "This land enters with three mining counters on it.\n{T}, Remove a mining counter from this land: Add one mana of any color. If there are no mining counters on this land, sacrifice it.";
const INTREPID_ACE: &str = "This creature gets +2/+0 as long as it isn't attacking or blocking.";
/// Invasion of Zendikar front face, verbatim except the Siege reminder
/// (type-intrinsic, omitted per convention). Not in the committed card
/// fixture, so the R3-F9 Siege test carries the text.
const INVASION_OF_ZENDIKAR: &str = "When this Siege enters, search your library for up to two basic land cards, put them onto the battlefield tapped, then shuffle.";
const ARCHANGEL_OF_TITHES: &str = "Flying\nAs long as this creature is untapped, creatures can't attack you or planeswalkers you control unless their controller pays {1} for each of those creatures.\nAs long as this creature is attacking, creatures can't block unless their controller pays {1} for each of those creatures.";
const ANCIENT_TOMB: &str = "{T}: Add {C}{C}. This land deals 2 damage to you.";
const QAL_SISMA_BEHEMOTH: &str = "This creature can't attack or block unless you pay {2}.";
const COURTLY_PROVOCATEUR: &str =
    "{T}: Target creature attacks this turn if able.\n{T}: Target creature blocks this turn if able.";
const BOGGART_BRUTE: &str = "Menace";
const KOZILEKS_PREDATOR: &str = "When this creature enters, create two 0/1 colorless Eldrazi Spawn creature tokens. They have \"Sacrifice this token: Add {C}.\"";
const ELDRAZI_SPAWN: &str = "Sacrifice this token: Add {C}.";
const NEUROK_SPY: &str =
    "This creature can't be blocked as long as defending player controls an artifact.";
const OPPRESSIVE_RAYS: &str = "Enchant creature\nEnchanted creature can't attack or block unless its controller pays {3}.\nActivated abilities of enchanted creature cost {3} more to activate.";
const CAVERNS_OF_DESPAIR: &str =
    "No more than two creatures can attack each combat.\nNo more than two creatures can block each combat.";
const NIMANA_SKITTER_SNEAK: &str = "As long as an opponent has eight or more cards in their graveyard, this creature gets +1/+0 and has menace.";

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

/// Suppress the creatureless auto-submit for `seat` at declare-blockers so
/// the seat holds an explicit prompt and submits its own answer: without a
/// stop, a seat with no valid blockers declares empty automatically.
fn hold_declare_blockers_prompt(runner: &mut GameRunner, seat: PlayerId) {
    runner.state_mut().phase_stops.insert(
        seat,
        vec![PhaseStop {
            phase: Phase::DeclareBlockers,
            scope: PhaseStopScope::AllTurns,
        }],
    );
}

const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";

/// Flicker `predator` with a printed Cloudshift at P2's first precombat-main
/// priority so the blockers enter through Kozilek's Predator's printed ETB
/// ("create two 0/1 colorless Eldrazi Spawn creature tokens") — real tokens
/// (CR 111.1), not creature cards. The `cloudshift` spell must already sit
/// in P2's hand with its {W} seeded in P2's mana pool. Returns the two
/// spawned token ids in ascending order.
fn flicker_predator_for_spawn(
    runner: &mut GameRunner,
    cloudshift: ObjectId,
    predator: ObjectId,
) -> (ObjectId, ObjectId) {
    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                panic!("reached attackers before P2 could flicker the Predator")
            }
            WaitingFor::Priority { player } if *player == P2 => break,
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected priority before attackers, got {other:?}"),
        }
    }
    let predator_before = runner.state().objects[&predator].incarnation;
    runner.cast(cloudshift).target_object(predator).resolve();
    // Reach-guards: the flicker returned the Predator as a new object and
    // the printed ETB created exactly two real tokens on the battlefield.
    assert_ne!(
        runner.state().objects[&predator].incarnation,
        predator_before,
        "Cloudshift returned the Predator as a new incarnation"
    );
    let mut spawn: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, obj)| obj.is_token && obj.controller == P2 && obj.zone == Zone::Battlefield)
        .map(|(id, _)| *id)
        .collect();
    spawn.sort_by_key(|id| id.0);
    assert_eq!(
        spawn.len(),
        2,
        "the printed ETB created exactly two Spawn tokens"
    );
    assert!(
        runner.state().objects[&spawn[0]].is_token && runner.state().objects[&spawn[1]].is_token,
        "both blockers are real tokens, not creature cards"
    );
    (spawn[0], spawn[1])
}

/// Create a Treasure token on `owner`'s battlefield (mirrors the
/// `issue_6157_gold_token_auto_mana_payment` recipe): a Treasure's "{T},
/// Sacrifice this token: Add one mana of any color" (CR 111.10a)
/// auto-taps deterministically, sacrificing the token itself.
fn make_treasure(state: &mut GameState, owner: PlayerId, card_id: u64) -> ObjectId {
    let id = create_object(
        state,
        CardId(card_id),
        owner,
        "Treasure".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Artifact);
    obj.card_types.subtypes.push("Treasure".to_string());
    obj.base_card_types = obj.card_types.clone();
    let abilities = predefined_token_abilities("Treasure");
    *std::sync::Arc::make_mut(&mut obj.abilities) = abilities.clone();
    *std::sync::Arc::make_mut(&mut obj.base_abilities) = abilities;
    id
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
                if message.contains("RESTORE_INCOMPATIBLE_BLOCK_DECLARATION: incompatible mid-declaration save")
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

/// Drive any remaining declare-blockers / combat-tax prompts after a taxed
/// accept (a staged 2HG split parks the teammate's declaration behind the
/// opener's payment) until the active team holds priority, collecting
/// every event along the way.
fn finish_taxed_block_declaration(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..10 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { player, .. } => {
                let seat = *player;
                events.extend(
                    declare_blockers_as(runner, seat, &[])
                        .expect("the teammate declines")
                        .events,
                );
            }
            WaitingFor::CombatTaxPayment { player, .. } => {
                let seat = *player;
                events.extend(
                    game_engine::apply(
                        runner.state_mut(),
                        seat,
                        GameAction::PayCombatTax { accept: true },
                    )
                    .expect("the teammate pays")
                    .events,
                );
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt after the taxed block: {other:?}"),
        }
    }
    panic!(
        "blockers never finished, stuck at {:?}",
        runner.state().waiting_for
    );
}

/// Drive from the post-blockers priority window through combat damage,
/// assigning all of each blocked attacker's damage to its first blocker
/// and each blocker's damage to its first attacker, then assert `target`
/// lost exactly `damage` life.
fn drive_damage_and_assert_life_delta(runner: &mut GameRunner, target: PlayerId, damage: i32) {
    let life_before: i32 = runner.state().players[target.0 as usize].life;
    for _ in 0..32 {
        if runner.state().phase == Phase::CombatDamage
            || runner.state().phase == Phase::EndCombat
            || runner.state().phase == Phase::PostCombatMain
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("teams pass priority");
            }
            other => panic!("unexpected prompt before combat damage: {other:?}"),
        }
    }
    for _ in 0..32 {
        if runner.state().phase == Phase::EndCombat || runner.state().phase == Phase::PostCombatMain
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::AssignCombatDamage {
                total_damage,
                ref blockers,
                ..
            } => {
                let first = blockers[0].blocker_id;
                runner
                    .act(GameAction::AssignCombatDamage {
                        mode: Default::default(),
                        assignments: vec![(first, total_damage)],
                        trample_damage: 0,
                        controller_damage: 0,
                    })
                    .expect("assign the blocked attacker's damage");
            }
            WaitingFor::AssignBlockerDamage {
                total_damage,
                ref attackers,
                ..
            } => {
                let first = attackers[0];
                runner
                    .act(GameAction::AssignBlockerDamage {
                        assignments: vec![(first, total_damage)],
                    })
                    .expect("assign the blocker's damage");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("teams pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                runner.advance_until_stack_empty();
            }
            other => panic!("unexpected prompt during combat damage: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().players[target.0 as usize].life,
        life_before - damage,
        "combat damage totals exactly the unblocked power"
    );
}

/// CR 509.1d + CR 509.1g + CR 400.7 (review 6310544930 F1): a blocker
/// sacrificed to pay its own block tax is gone before blockers are
/// established, so it blocks nothing. P0 attacks with Archangel of Tithes
/// (block tax {1} while attacking) and Grizzly Bears, both at P2; P2
/// blocks Bears with Blood Pet (its only black source: the {B} from
/// sacrificing itself) and Archangel with Storm Crow, paying the {2}
/// with the sacrifice plus a land. The Pet ends in the graveyard with
/// no pair recorded and Bears unblocked; the surviving Crow pair
/// records and Archangel stays blocked.
#[test]
fn sacrificed_block_tax_payer_blocks_nothing() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let crow = sc
        .add_creature_from_oracle(P2, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let _p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (bears, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(pet, bears), (crow, archangel)])
        .expect("the taxed declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    let mut events = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} with the sacrifice plus the land")
    .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );

    // Reach-guard: the Pet's sacrifice actually paid, so the vanished
    // blocker cannot hide behind an unpaid tax.
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "the Pet sacrificed itself to pay"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&bears)
            .is_none_or(|blockers| !blockers.contains(&pet)),
        "no pair is recorded for the sacrificed blocker"
    );
    assert!(
        !combat.declared_block_pairs.contains(&(pet, bears)),
        "the declared pairs omit the sacrificed blocker"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::BlockersDeclared { assignments, .. }
            if assignments.contains(&(pet, bears))
        )),
        "no declaration event names the sacrificed blocker"
    );
    // Reach-guard: the surviving mana-paid blocker still lands, so the
    // omission is the vanished creature rather than a dropped declaration.
    assert!(
        combat
            .blocker_assignments
            .get(&archangel)
            .is_some_and(|blockers| blockers == &vec![crow]),
        "the surviving paid block is recorded"
    );
    let bears_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == bears)
        .expect("Bears attacks");
    assert!(
        !bears_info.blocked,
        "Bears is unblocked after its only blocker vanished"
    );
    let archangel_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == archangel)
        .expect("Archangel attacks");
    assert!(
        archangel_info.blocked,
        "Archangel stays blocked by the surviving Crow"
    );

    // CR 510.2: unblocked Bears deals 2 to the defending team while
    // blocked Archangel deals none to players.
    drive_damage_and_assert_life_delta(&mut runner, P2, 2);
}

/// CR 509.1f + CR 509.1g (review 6310544930 F1 companion): when the ONLY
/// taxed blocker sacrifices itself to pay, the settled payment stands
/// (no refund — the Pet stays in the graveyard) and the empty survivor
/// list commits as an empty declaration through the existing
/// `handle_empty_blockers` path: no pairs, no events naming the Pet,
/// both attackers unblocked, and their full power deals damage.
#[test]
fn sole_sacrificed_block_tax_payer_commits_empty() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let _p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (bears, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(pet, bears)])
        .expect("the taxed declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    let mut events = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1} with the sacrifice")
    .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );

    // CR 509.1f + CR 509.1g: the tax paid for this completed declaration
    // stands — the Pet stays sacrificed even though nothing blocks.
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "the settled payment stands: the Pet stays sacrificed"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat.blocker_assignments.is_empty(),
        "no block is recorded for the vanished sole blocker"
    );
    assert!(
        combat.declared_block_pairs.is_empty(),
        "no declared pairs survive the vanished sole blocker"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::BlockersDeclared { assignments, .. }
            if assignments.contains(&(pet, bears))
        )),
        "no declaration event names the sacrificed blocker"
    );
    assert!(
        combat.attackers.iter().all(|info| !info.blocked),
        "both attackers are unblocked after the only blocker vanished"
    );

    // CR 510.2: Grizzly Bears (2) plus Archangel of Tithes (3) deal 5 to
    // the defender.
    drive_damage_and_assert_life_delta(&mut runner, P2, 5);
}

/// CR 805.10d (one declaration) + CR 509.1b-f + CR 509.1g/h (F1 witness):
/// P0 attacks P2 with Nimana Skitter-Sneak + Archangel of Tithes (block tax
/// {1} per blocker); P2's graveyard sits at 7. P2 legally blocks Nimana with
/// Blood Pet alone (no menace yet at 7 cards), then pays the {1} by
/// sacrificing the Pet itself (7->8). Menace engages mid-payment, but
/// restrictions were already checked BEFORE costs were paid (CR 509.1b-f)
/// and the vanished blocker simply establishes nothing (CR 509.1g): Nimana
/// ends UNBLOCKED (CR 509.1h), P3's empty is accepted, and combat reaches
/// priority with no strand. Pre-fix the empty-survivor branch routed the
/// paid declaration back through validation, where the live menace floor
/// saw the one frozen pair and rejected the payment.
#[test]
fn menace_gained_during_tax_payment_leaves_attacker_unblocked() {
    let mut sc = team_board();
    let nimana = sc
        .add_creature_from_oracle(P0, "Nimana Skitter-Sneak", 3, 4, NIMANA_SKITTER_SNEAK)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    // Seed P2's graveyard at exactly 7 so the Pet's self-sacrifice (7->8)
    // engages menace mid-payment.
    for i in 0..7 {
        sc.add_creature_to_graveyard(P2, &format!("Fodder {i}"), 1, 1);
    }
    let mut runner = sc.build();
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.zone == Zone::Graveyard && obj.owner == P2)
            .count(),
        7,
        "P2's graveyard starts at 7: menace is not yet engaged"
    );

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (nimana, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    // Hold P3's prompt so the creatureless seat submits explicitly through
    // the staged split (the default auto-submit path is covered by
    // default_completion_for_creatureless_teammate below).
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(pet, nimana)])
        .expect("the single block is legal: no menace at 7 cards");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1} by sacrificing the Pet");
    let mut events = declare_blockers_as(&mut runner, P3, &[])
        .expect("P3's empty is accepted: the chosen blocker vanished, leaving Nimana unblocked")
        .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );

    // Reach-guards: the tax prompt was seen (above), the Pet paid (below),
    // and the menace static is LIVE (the +1/+0 clause shares Nimana's
    // threshold condition), so the unblocked end state cannot hide behind
    // an unpaid tax or an unengaged menace.
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "the Pet sacrificed itself to pay"
    );
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.zone == Zone::Graveyard && obj.owner == P2)
            .count(),
        8,
        "P2's graveyard went 7->8 mid-payment"
    );
    assert_eq!(
        runner.state().objects[&nimana].power(Reader::Outside),
        Some(4),
        "Nimana's threshold static is live (+1/+0 engaged at 8 cards)"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        !combat.blocker_assignments.contains_key(&nimana),
        "no block is recorded for the vanished blocker"
    );
    assert!(
        combat.declared_block_pairs.is_empty(),
        "no declared pairs survive the vanished block"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::BlockersDeclared { assignments, .. }
            if assignments.contains(&(pet, nimana))
        )),
        "no declaration event names the sacrificed blocker"
    );
    let nimana_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == nimana)
        .expect("Nimana attacks");
    assert!(
        !nimana_info.blocked,
        "Nimana is unblocked after its only blocker vanished mid-payment"
    );
    assert!(
        combat.attackers.iter().all(|info| !info.blocked),
        "both attackers are unblocked"
    );

    // CR 510.2: menaced Nimana (3+1) plus Archangel (3) deal 7 to the defender.
    drive_damage_and_assert_life_delta(&mut runner, P2, 7);
}

/// CR 509.1b-f + CR 805.10d (F1 sibling): the menace gained mid-payment also
/// may not strand the declaration while the blocker that held the line is
/// still there. P2 blocks Nimana with Grizzly Bears and Runeclaw Bear with
/// Blood Pet, then pays the {2} with a Swamp and the sacrificed Pet (7->8).
/// The whole declaration was legal when its restrictions were checked, so
/// creatureless P3 completes it and the lone Bears keep blocking a Nimana
/// that now has menace.
#[test]
fn menace_gained_during_tax_payment_keeps_surviving_sole_blocker() {
    let mut sc = team_board();
    let nimana = sc
        .add_creature_from_oracle(P0, "Nimana Skitter-Sneak", 3, 4, NIMANA_SKITTER_SNEAK)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let runeclaw = sc.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let bears = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    sc.add_basic_land(P2, ManaColor::Black);
    for i in 0..7 {
        sc.add_creature_to_graveyard(P2, &format!("Fodder {i}"), 1, 1);
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (nimana, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
            (runeclaw, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(bears, nimana), (pet, runeclaw)])
        .expect("both single blocks are legal: no menace at 7 cards");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { player: P2, .. }
        ),
        "expected P2's tax prompt, got {:?}",
        runner.state().waiting_for
    );
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} with the Swamp and the Pet");
    let mut events = declare_blockers_as(&mut runner, P3, &[])
        .expect("P3 completes a declaration that was legal before its costs were paid")
        .events;
    finish_taxed_block_declaration(&mut runner, &mut events);

    // Reach-guards: the Pet paid and Nimana's threshold static is live.
    assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);
    assert!(
        runner.state().objects[&nimana].has_keyword(&Keyword::Menace),
        "Nimana gained menace at eight cards"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&nimana),
        Some(&vec![bears]),
        "the surviving Bears still block Nimana"
    );
    assert!(
        !combat.blocker_assignments.contains_key(&runeclaw),
        "the sacrificed Pet blocks nothing"
    );
}

/// CR 702.111b + CR 805.10d (F1 converse): paying with the only blocker
/// chosen for a menace attacker does not excuse the team from completing the
/// block. Blood Pet alone on Boggart Brute is legal only because P3 can still
/// add a second blocker, so once the Pet is sacrificed P3 may not decline.
#[test]
fn sacrificed_partial_menace_block_still_owes_its_second_blocker() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let bears = sc.add_creature(P3, "Grizzly Bears", 2, 2).id();
    sc.add_basic_land(P3, ManaColor::Green);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    declare_blockers_as(&mut runner, P2, &[(pet, brute)])
        .expect("the partial block defers to P3's Bears");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1} by sacrificing the Pet");

    assert!(
        declare_blockers_as(&mut runner, P3, &[]).is_err(),
        "one chosen blocker on a menace attacker is not a legal combined block"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P3, .. }
        ) && runner.state().payment_transaction.is_some(),
        "the rejected answer leaves P2's paid declaration staged and P3 to answer again"
    );
    let staged = runner.state().clone();
    assert!(
        game_engine::apply(
            runner.state_mut(),
            P3,
            GameAction::PayCombatTax { accept: false },
        )
        .is_err(),
        "P3 has been quoted no tax to decline"
    );
    assert_eq!(
        (
            &runner.state().waiting_for,
            &runner.state().payment_transaction
        ),
        (&staged.waiting_for, &staged.payment_transaction),
        "the stray decline leaves the split as it was"
    );
    declare_blockers_as(&mut runner, P3, &[(bears, brute)])
        .expect("P3's Bears complete the two chosen blockers");
    let mut events = Vec::new();
    finish_taxed_block_declaration(&mut runner, &mut events);
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(combat.blocker_assignments.get(&brute), Some(&vec![bears]));
}

/// CR 802.4b: defenders who don't share a turn declare separately, so one
/// player's paid declaration never fixes the board the next is judged on.
/// P1 blocks Runeclaw Bear with Blood Pet and sacrifices it to pay (7->8),
/// which gives the Nimana attacking P2 menace before P2 declares.
#[test]
fn menace_gained_from_another_defenders_payment_applies_without_shared_turns() {
    let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    sc.at_phase(Phase::PreCombatMain);
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let runeclaw = sc.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let nimana = sc
        .add_creature_from_oracle(P0, "Nimana Skitter-Sneak", 3, 4, NIMANA_SKITTER_SNEAK)
        .id();
    let pet = sc
        .add_creature_from_oracle(P1, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    for i in 0..7 {
        sc.add_creature_to_graveyard(P1, &format!("Fodder {i}"), 1, 1);
    }
    let bears = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let wall = sc.add_creature(P2, "Wall of Stone", 0, 8).id();
    sc.add_basic_land(P2, ManaColor::Green);
    sc.add_basic_land(P2, ManaColor::Green);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P1)),
            (runeclaw, AttackTarget::Player(P1)),
            (nimana, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    declare_blockers_as(&mut runner, P1, &[(pet, runeclaw)]).expect("P1's block is legal");
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P1 pays the {1} by sacrificing the Pet");
    assert_eq!(runner.state().objects[&pet].zone, Zone::Graveyard);

    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            player: P2,
            block_requirements,
            ..
        } => assert_eq!(
            block_requirements.get(&nimana).map(|floor| floor.count),
            Some(2),
            "P2's prompt shows the menace Nimana has now"
        ),
        other => panic!("expected P2's blocker prompt, got {other:?}"),
    }
    let error = declare_blockers_as(&mut runner, P2, &[(bears, nimana)])
        .expect_err("a lone blocker on a menace attacker is illegal");
    assert!(
        format!("{error:?}").contains("must be blocked by 2 or more"),
        "the rejection names the menace floor: {error:?}"
    );
    declare_blockers_as(&mut runner, P2, &[(bears, nimana), (wall, nimana)])
        .expect("two blockers satisfy menace");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2}");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&nimana),
        Some(&vec![bears, wall])
    );
}

/// CR 509.1b + CR 805.10d: a combat-wide blocker cap counts every blocker the
/// team chose, including one sacrificed to pay. With Caverns of Despair, P2's
/// Grizzly Bears and Blood Pet use both blocks, so P3 may not add a third after
/// the Pet pays, but may still decline.
#[test]
fn combat_wide_cap_counts_a_blocker_sacrificed_to_pay() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    sc.add_enchantment_from_oracle(P0, "Caverns of Despair", CAVERNS_OF_DESPAIR);
    let bears = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    sc.add_basic_land(P2, ManaColor::Black);
    let p3_bear = sc.add_creature(P3, "Runeclaw Bear", 2, 2).id();
    sc.add_basic_land(P3, ManaColor::Green);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(bears, brute), (pet, brute)])
        .expect("two blockers satisfy menace and the cap");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} with the Swamp and the Pet");

    let error = declare_blockers_as(&mut runner, P3, &[(p3_bear, brute)])
        .expect_err("the team already chose two blockers");
    assert!(
        format!("{error:?}").contains("No more than 2"),
        "the rejection names the combat-wide cap: {error:?}"
    );
    let mut events = declare_blockers_as(&mut runner, P3, &[])
        .expect("P3 may still decline")
        .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "reach: the Pet paid"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(combat.blocker_assignments.get(&brute), Some(&vec![bears]));
}

/// CR 509.1b + CR 805.10d: an evasion ability lost while the team pays doesn't
/// open a new block. P2's only artifact, a Treasure, makes Neurok Spy
/// unblockable; paying for a different block with it leaves P3 judged on the
/// board the declaration was made on, so the Spy still can't be blocked.
#[test]
fn evasion_lost_during_tax_payment_still_bars_the_teammates_block() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let runeclaw = sc.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let spy = sc
        .add_creature_from_oracle(P0, "Neurok Spy", 2, 2, NEUROK_SPY)
        .id();
    let p2_bear = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "Balduvian Bears", 2, 2).id();
    sc.add_basic_land(P3, ManaColor::Green);
    let mut runner = sc.build();
    let treasure = make_treasure(runner.state_mut(), P2, 9301);

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (runeclaw, AttackTarget::Player(P2)),
            (spy, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(p2_bear, runeclaw)]).expect("P2's block is legal");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1} with the Treasure");

    let (seat, _, targets) = blocker_prompt(&runner);
    assert_eq!(seat, P3);
    assert_eq!(
        targets,
        vec![(p3_bear, vec![runeclaw])],
        "P3 is offered Runeclaw Bear but not the Spy"
    );
    assert!(
        declare_blockers_as(&mut runner, P3, &[(p3_bear, spy)]).is_err(),
        "the Spy couldn't be blocked when the team declared"
    );
    let mut events = declare_blockers_as(&mut runner, P3, &[])
        .expect("P3 may still decline")
        .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        runner.state().battlefield.iter().all(|id| *id != treasure),
        "reach: the Treasure paid"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&runeclaw),
        Some(&vec![p2_bear])
    );
    assert!(!combat.blocker_assignments.contains_key(&spy));
}

/// CR 805.10d + CR 904.2: with three defenders on one team, an untaxed block
/// made after a teammate paid is still part of the combined block. P1 pays for
/// Oppressive Rays, P2 blocks Boggart Brute alone and untaxed, and P3 can't
/// then decline and leave a menace attacker with one blocker.
#[test]
fn untaxed_block_after_a_paid_one_counts_toward_the_combined_block() {
    let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    let runeclaw = sc.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let p1_bear = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    for _ in 0..3 {
        sc.add_basic_land(P1, ManaColor::Green);
    }
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "Balduvian Bears", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "Forest Bear", 2, 2).id();
    let mut runner = sc.build();
    attach_to_with_events(runner.state_mut(), rays, p1_bear, &mut Vec::new());
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (runeclaw, AttackTarget::Player(P1)),
            (brute, AttackTarget::Player(P1)),
        ],
    );
    drive_to_declare_blockers(&mut runner);
    declare_blockers_as(&mut runner, P1, &[(p1_bear, runeclaw)]).expect("P1's block is legal");
    game_engine::apply(
        runner.state_mut(),
        P1,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P1 pays the {3}");
    declare_blockers_as(&mut runner, P2, &[(p2_bear, brute)])
        .expect("P2's partial block defers to P3's bear");
    assert!(
        declare_blockers_as(&mut runner, P3, &[]).is_err(),
        "one blocker on a menace attacker is not a legal combined block"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, brute)])
        .expect("P3's bear completes the block");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&brute),
        Some(&vec![p2_bear, p3_bear])
    );
    assert!(
        combat.pre_payment_board.is_none(),
        "a finished declaration keeps no pre-payment board"
    );
}

/// Default completion for a creatureless teammate (F2g companion to
/// `menace_gained_during_tax_payment_leaves_attacker_unblocked`): the same
/// mid-payment menace witness WITHOUT holding P3's prompt, so P3 completes
/// through the default auto-submit route (`run_auto_pass_loop`) rather than
/// an explicit phase-stop submission. Both P3-completion modes must reach
/// the identical correct end state.
#[test]
fn default_completion_for_creatureless_teammate() {
    let mut sc = team_board();
    let nimana = sc
        .add_creature_from_oracle(P0, "Nimana Skitter-Sneak", 3, 4, NIMANA_SKITTER_SNEAK)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    for i in 0..7 {
        sc.add_creature_to_graveyard(P2, &format!("Fodder {i}"), 1, 1);
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (nimana, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    // No phase stop: P3 is creatureless, so the default auto-submit route
    // completes its declaration.
    declare_blockers_as(&mut runner, P2, &[(pet, nimana)])
        .expect("the single block is legal: no menace at 7 cards");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1} by sacrificing the Pet");
    let mut events = Vec::new();
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );

    // Identical correct end state to the explicit phase-stop mode.
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "the Pet sacrificed itself to pay"
    );
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|obj| obj.zone == Zone::Graveyard && obj.owner == P2)
            .count(),
        8,
        "P2's graveyard went 7->8 mid-payment"
    );
    assert_eq!(
        runner.state().objects[&nimana].power(Reader::Outside),
        Some(4),
        "Nimana's threshold static is live (+1/+0 engaged at 8 cards)"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        !combat.blocker_assignments.contains_key(&nimana),
        "no block is recorded for the vanished blocker"
    );
    assert!(
        combat.declared_block_pairs.is_empty(),
        "no declared pairs survive the vanished block"
    );
    let nimana_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == nimana)
        .expect("Nimana attacks");
    assert!(
        !nimana_info.blocked,
        "Nimana is unblocked after its only blocker vanished mid-payment"
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "no staged split orphans past the finished declaration"
    );

    // CR 510.2: menaced Nimana (3+1) plus Archangel (3) deal 7 to the defender.
    drive_damage_and_assert_life_delta(&mut runner, P2, 7);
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
/// mandated by Courtly Provocateur. The solver proves the fresh team
/// maximum is one (the mandated Bear on Tiger), and P2 spending Tiger's
/// only slot drops the proven after-maximum to zero. P2's block is
/// rejected instead of accepted on an unexplored zero.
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
    // Reach through the acting submitter's projection: the payment is staged
    // (canonical state is untouched until the split settles), and the
    // projection shows the staged shadow with the counter spent. Without a
    // live split this reads the canonical state, as before.
    let staged_view = filter_state_for_viewer(runner.state(), P3);
    assert_eq!(
        staged_view.objects[&mine]
            .counters(Reader::Outside)
            .get(&mining),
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
        mine_object.counters(Reader::Outside).get(&mining),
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
    // Reach through the acting submitter's projection: the declaration is
    // staged (canonical state is untouched until the split settles), and the
    // projection shows the staged shadow with the Ace blocking. Without a
    // live split this reads the canonical state, as before.
    let staged_view = filter_state_for_viewer(runner.state(), P3);
    assert_eq!(
        staged_view.objects[&ace].power(Reader::Outside),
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
        runner.state().objects[&ace].power(Reader::Outside),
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
                    obj.set_defense(Some(3));
                    obj.base_defense = Some(3);
                    obj.counters_mut(Reader::Outside)
                        .insert(CounterType::Defense, 3);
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

/// CR 734.1 + CR 805.10d (F3): the pre-first-declaration backup is server
/// execution authority (rewind history for a tax-decline reopen), not viewer
/// state. P2 commits UNTAXED (the snapshot goes live), P3 declares TAXED;
/// at P3's tax prompt the canonical state carries the backup, trusted
/// persistence round-trips it, and every seated + spectator projection omits
/// it — the field reads None and the key is absent from the serialized wire.
/// REVERT PROBE: delete `filtered.block_declaration_backup = None;` from
/// `filter_state_for_scope` (mirrors
/// `parked_single_discard_is_absent_from_every_viewer_projection`).
#[test]
fn block_declaration_backup_round_trips_persistence_but_not_viewer_projections() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear_a = sc.add_creature(P3, "P3 Bear A", 2, 2).id();
    let p3_bear_b = sc.add_creature(P3, "P3 Bear B", 2, 2).id();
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

    // P2 declines (empty, untaxed): the snapshot goes live with nothing spent.
    declare_blockers_as(&mut runner, P2, &[]).expect("P2 may decline");
    // P3 proposes the taxed menace completion (both Bears: the floor needs two).
    declare_blockers_as(
        &mut runner,
        P3,
        &[(p3_bear_a, trailblazer), (p3_bear_b, trailblazer)],
    )
    .expect("P3 proposes the taxed completion");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => {
            assert_eq!(*player, P3, "P3's taxed proposal opens P3's tax prompt")
        }
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "reach-guard: the canonical state carries the live backup at P3's prompt"
    );

    // Trusted persistence round-trips the payload.
    let live_wire = serde_json::to_value(runner.state()).expect("the live state serializes");
    assert!(
        live_wire
            .get("block_declaration_backup")
            .is_some_and(|value| value.is_object()),
        "the trusted live-state wire carries the backup object"
    );
    let wire = capture_wire(runner.state());
    let restored = restore_persisted(wire).expect("the mid-declaration save restores");
    assert_eq!(
        serde_json::to_value(&restored.block_declaration_backup).expect("backup serializes"),
        serde_json::to_value(&runner.state().block_declaration_backup).expect("backup serializes"),
        "trusted persistence round-trips the backup payload"
    );

    // Every viewer projection omits it — seated and spectator alike.
    for viewer in [P0, P1, P2, P3] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        assert!(
            view.block_declaration_backup.is_none(),
            "viewer {viewer:?} must not receive the reopen backup"
        );
        let view_wire = serde_json::to_value(&view).expect("the filtered snapshot serializes");
        assert!(
            view_wire.get("block_declaration_backup").is_none(),
            "viewer {viewer:?}'s snapshot must not serialize the backup key at all"
        );
    }
    let spectator = filter_state_for_unseated_viewer(runner.state());
    assert!(
        spectator.block_declaration_backup.is_none(),
        "a spectator must not receive the reopen backup"
    );
    assert!(
        serde_json::to_value(&spectator)
            .expect("the spectator snapshot serializes")
            .get("block_declaration_backup")
            .is_none(),
        "a spectator's snapshot must not serialize the backup key at all"
    );
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "filtering must not alter the authoritative server carrier"
    );
}

/// CR 509.1d + CR 734.1 + CR 805.10d (F1 witness): a tax-decline reopen
/// cancels the staged payments instead of refunding them — including a
/// payment that sacrificed its own source. Trailblazer (menace) +
/// attacking Archangel (block tax {1}); P2 holds a Bear plus a Treasure as
/// its ONLY mana, P3 a Bear and a land. P2 blocks and auto-pays from the
/// Treasure (provisional: the token survives on the canonical base); P3
/// proposes and declines. Nothing tax-free can advance P3, so the split
/// voids with the Treasure restored (CR 734.1: payments canceled) and P2
/// re-prompted — then both pay and finish. Pre-fix the reopen restored
/// pools/taps but the sacrificed Treasure stayed in the graveyard.
#[test]
fn tax_reopen_restores_sacrificed_treasure() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let _p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();
    // P2's only mana: one untapped Treasure.
    let treasure = make_treasure(runner.state_mut(), P2, 900);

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
    let accept_p2 = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax from the Treasure");
    // The accept staged: a live split descriptor, and nothing committed on
    // the canonical base — the Bear is undeclared and the Treasure survives.
    assert!(
        runner.state().payment_transaction.is_some(),
        "P2's accept stages the split"
    );
    let staged = runner
        .state()
        .payment_transaction
        .as_deref()
        .expect("staged");
    assert!(
        matches!(
            staged.root,
            PaymentTransactionRoot::BlockSplit(ref split) if split.opener == P2
        ),
        "the staged root is P2's block split"
    );
    assert_eq!(
        staged.transcript.len(),
        1,
        "the transcript holds the opener's accept"
    );
    assert_eq!(staged.transcript[0].authenticated_actor, P2);
    assert_eq!(staged.transcript[0].semantic_owner, P2);
    assert_eq!(
        staged.transcript[0].action,
        GameAction::PayCombatTax { accept: true }
    );
    assert!(
        !runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by
            .contains(&P2),
        "the opener is staged, not committed, on the canonical base"
    );
    assert_eq!(
        runner.state().objects[&treasure].zone,
        Zone::Battlefield,
        "the provisional payment leaves the Treasure on the canonical base"
    );
    assert!(
        !runner.state().objects[&treasure].tapped,
        "the canonical Treasure stays untapped while staged"
    );
    // Staged events batch at settle: the accept publishes nothing per-seat yet.
    assert!(
        !accept_p2.events.iter().any(|event| matches!(
            event,
            GameEvent::CombatTaxPaid { .. }
                | GameEvent::BlockersDeclared { .. }
                | GameEvent::CombatTaxDeclined { .. }
        )),
        "mid-split staging publishes no per-seat events: {:?}",
        accept_p2.events
    );
    // Viewer contract: the acting submitter (P3, holding the prompt) sees the
    // staged shadow; attackers see the base plus the prompt.
    let p3_view = filter_state_for_viewer(runner.state(), P3);
    assert!(
        p3_view
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by
            .contains(&P2),
        "the acting submitter sees the staged declaration"
    );
    assert_eq!(
        p3_view.objects[&treasure].zone,
        Zone::Graveyard,
        "the acting submitter sees the staged sacrifice"
    );
    assert_eq!(
        p3_view.waiting_for,
        runner.state().waiting_for,
        "the shadow prompt is the canonical prompt"
    );
    let p0_view = filter_state_for_viewer(runner.state(), P0);
    assert!(
        !p0_view
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by
            .contains(&P2),
        "an attacker sees the base, not the staged declaration"
    );
    assert_eq!(
        p0_view.objects[&treasure].zone,
        Zone::Battlefield,
        "an attacker sees the unspent Treasure"
    );

    // P3 proposes the completion, then declines the tax.
    let declare_p3 = declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    assert!(
        !declare_p3.events.iter().any(|event| matches!(
            event,
            GameEvent::CombatTaxPaid { .. }
                | GameEvent::BlockersDeclared { .. }
                | GameEvent::CombatTaxDeclined { .. }
        )),
        "mid-split staging publishes no per-seat events: {:?}",
        declare_p3.events
    );
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    let decline_p3 = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    // The strand voids the split: P2 is re-prompted with the Treasure back.
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P2,
            "the decline reopens P2's declaration, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P2 re-prompted, got {other:?}"),
    }
    assert!(
        runner.state().payment_transaction.is_none(),
        "the void drops the staged split"
    );
    assert_eq!(
        runner.state().objects[&treasure].zone,
        Zone::Battlefield,
        "CR 734.1: the voided payment restores the sacrificed Treasure"
    );
    assert!(
        !runner.state().objects[&treasure].tapped,
        "the restored Treasure is untapped for the re-declaration"
    );
    assert!(
        runner.state().players[P2.0 as usize].mana_pool.is_empty(),
        "no provisional mana survives the void"
    );
    // The void publishes the decline exactly once, and only at the void.
    let declines = decline_p3
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CombatTaxDeclined { player, dropped }
                    if *player == P3 && dropped == &vec![p3_bear]
            )
        })
        .count();
    assert_eq!(
        declines, 1,
        "the void publishes one decline: {:?}",
        decline_p3.events
    );

    // Recovery: both pay for real and the combined block holds both Bears.
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 re-declares after the reopen");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays again with the restored Treasure");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)]).expect("P3 proposes again");
    let finish_p3 = game_engine::apply(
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
    assert_eq!(
        runner.state().objects[&treasure].zone,
        Zone::Graveyard,
        "the finished split consumes the Treasure for real"
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the finished split settles its descriptor"
    );
    // The settle batches both seats' staged events exactly once.
    for player in [P2, P3] {
        let paid = finish_p3
            .events
            .iter()
            .filter(|event| {
                matches!(event, GameEvent::CombatTaxPaid { player: payer, .. } if *payer == player)
            })
            .count();
        assert_eq!(
            paid, 1,
            "seat {player:?} paid exactly once: {:?}",
            finish_p3.events
        );
    }
    assert_eq!(
        finish_p3
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::BlockersDeclared { .. }))
            .count(),
        2,
        "both staged declarations publish at settle: {:?}",
        finish_p3.events
    );
}

/// CR 509.1c + CR 805.10d (F1): a decline the split CAN advance past records
/// normally instead of voiding. Plain Bear attacker (no floor) + attacking
/// Archangel (block tax {1}); P2 blocks and stages, P3 proposes and declines.
/// Empty is a legal tax-free declaration for P3, so the decline is a choice:
/// the descriptor survives, P3 is re-prompted, and the split still finishes
/// with P2's block intact. The decline itself publishes only at settle.
#[test]
fn split_decline_with_tax_free_advance_continues_without_void() {
    let mut sc = team_board();
    let bear_attacker = sc.add_creature(P0, "P0 Bear", 2, 2).id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (bear_attacker, AttackTarget::Player(P2)),
            (archangel, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, bear_attacker)]).expect("P2 starts the split");
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, bear_attacker)]).expect("P3 proposes");
    let decline_p3 = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    // No void: the staged split survives and P3 is re-prompted.
    assert!(
        runner.state().payment_transaction.is_some(),
        "the advance keeps the staged split live"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P3,
            "the decliner is re-prompted, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 re-prompted, got {other:?}"),
    }
    assert!(
        !decline_p3
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::CombatTaxDeclined { .. })),
        "the recorded decline stays staged until settle: {:?}",
        decline_p3.events
    );
    // P3 finishes empty; the split commits with P2's block intact.
    let finish = declare_blockers_as(&mut runner, P3, &[]).expect("P3 finishes empty");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&bear_attacker)
            .is_some_and(|blockers| blockers == &vec![p2_bear]),
        "P2's staged block lands at settle"
    );
    assert!(runner.state().objects[&p2_land].tapped, "P2 paid for real");
    assert!(!runner.state().objects[&p3_land].tapped, "P3 never paid");
    assert!(
        runner.state().payment_transaction.is_none(),
        "the finished split settles its descriptor"
    );
    let declines = finish
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CombatTaxDeclined { player, dropped }
                    if *player == P3 && dropped == &vec![p3_bear]
            )
        })
        .count();
    assert_eq!(
        declines, 1,
        "the recorded decline publishes exactly once at settle: {:?}",
        finish.events
    );
}

/// CR 509.1d + CR 734.1 (F1/B2): an accept the payer cannot fund rejects the
/// ENTRY and keeps the staged split. P2 stages (Bear + land); P3 (Bear +
/// land, tapped after P2 staged so the deferral still grants) proposes,
/// then accepts: the payment fails, the descriptor (with P2's staged
/// accept) is intact, P3 stays at its tax prompt, and the opener is still
/// staged-not-committed. P3 then declines, which voids the strand.
/// (A life-denominated variant is unexpressible: `UnlessPay` costs are
/// mana-only and Heat Wave's life clause parses `Unrecognized`, so this
/// mana-variant exercises the same entry-rejection path.)
#[test]
fn unpayable_accept_rejects_the_entry_and_keeps_the_staged_split() {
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
    let p3_land = sc.add_basic_land(P3, ManaColor::Red);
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
    .expect("P2 pays the tax");
    // White-box setup: P3's mana was spent elsewhere after P2 staged (a
    // tapped land and an empty pool). P3 must be fundable while P2's partial
    // defers — otherwise the deferral itself is rejected — and resourceless
    // only once its own accept is on the table.
    runner
        .state_mut()
        .objects
        .get_mut(&p3_land)
        .expect("P3 land")
        .tapped = true;
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    let error = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect_err("the resourceless accept fails");
    assert!(
        format!("{error:?}").contains("Cannot pay mana cost"),
        "the rejection names the unpayable cost: {error:?}"
    );
    // The entry is rejected; the staged split is untouched.
    assert!(
        runner.state().payment_transaction.is_some(),
        "the failed entry keeps the staged split live"
    );
    let staged = runner
        .state()
        .payment_transaction
        .as_deref()
        .expect("staged");
    assert_eq!(
        staged.transcript.len(),
        2,
        "the rejected accept never enters the transcript"
    );
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(
            *player,
            P3,
            "P3 stays at its tax prompt, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 still at its tax prompt, got {other:?}"),
    }
    assert!(
        !runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by
            .contains(&P2),
        "the opener is still staged, not committed"
    );
    // P3 declines instead, and the strand voids the split.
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
    assert!(
        runner.state().payment_transaction.is_none(),
        "the void drops the staged split"
    );
}

/// CR 509.1d + CR 734.1 + CR 805.10d + CR 810.8 (F1/B8): lethal mana spent
/// mid-split converges at settle instead of stranding it. 2HG shares life
/// per team, so a payer cannot be eliminated alone by damage — the team
/// total decides — and a mid-split lethal payment ends the game: team B at
/// 2, P3 pays its {1} Archangel tax from Ancient Tomb ("{T}: Add {C}{C}.
/// This land deals 2 damage to you."), the 2 damage zeroes the team, and
/// the split settles into the terminal state with the staged events
/// published exactly once and no prompt left hanging.
/// (The as-specified individual-elimination variant is unreachable in 2HG:
/// `collect_life_losers` judges the shared pool, so any lethal mid-split
/// damage ends the game; this test pins the convergence of that path.)
#[test]
fn lethal_mana_source_team_loss_converges_at_split_settle() {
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
    let _tomb = sc
        .add_land_from_oracle(P3, "Ancient Tomb", ANCIENT_TOMB)
        .id();
    let mut runner = sc.build();
    // Team B at 2: the Tomb's 2 damage zeroes the shared total.
    runner.state_mut().players[P2.0 as usize].life = 1;
    runner.state_mut().players[P3.0 as usize].life = 1;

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
    let accept_p2 = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    assert!(
        runner.state().payment_transaction.is_some(),
        "P2's accept stages the split"
    );
    assert!(
        !accept_p2.events.iter().any(|event| matches!(
            event,
            GameEvent::CombatTaxPaid { .. } | GameEvent::BlockersDeclared { .. }
        )),
        "mid-split staging publishes no per-seat events: {:?}",
        accept_p2.events
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    let lethal = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("the lethal accept resolves");
    // The team is gone and the game is over — converged, not stranded.
    assert!(
        runner.state().players[P2.0 as usize].is_eliminated
            && runner.state().players[P3.0 as usize].is_eliminated,
        "the Tomb zeroes team B"
    );
    match &runner.state().waiting_for {
        WaitingFor::GameOver { winner } => assert!(
            winner.is_some_and(|seat| seat == P0 || seat == P1),
            "team A wins, got {winner:?}"
        ),
        other => panic!("expected the game to end, got {other:?}"),
    }
    assert!(
        runner.state().game_end.is_some(),
        "the terminal result is recorded"
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the settled split leaves no descriptor"
    );
    // The settle batches both seats' staged events exactly once.
    for player in [P2, P3] {
        let paid = lethal
            .events
            .iter()
            .filter(|event| {
                matches!(event, GameEvent::CombatTaxPaid { player: payer, .. } if *payer == player)
            })
            .count();
        assert_eq!(
            paid, 1,
            "seat {player:?} paid exactly once: {:?}",
            lethal.events
        );
    }
    assert_eq!(
        lethal
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::BlockersDeclared { .. }))
            .count(),
        2,
        "both staged declarations publish at settle: {:?}",
        lethal.events
    );
}

/// CR 104.3a + CR 800.4a + CR 734.1 + CR 810.8b (F1): a concession
/// mid-split voids the staged split and converges instead of stranding it.
/// CR 810.8b takes the conceder's whole team with them, so in two-team 2HG
/// any mid-split concession ends the game — there is no surviving defender
/// to re-prompt. Both legs pin that convergence: the opener's team
/// conceding (void through the retired-owner path) and the attacking team
/// conceding (void with the opener alive). Either way the descriptor and
/// backup are gone with no combat resurrection (the staged declarations
/// never land, departed permanents stay gone), the void publishes no
/// decline (nobody declined), and the terminal records the surviving team.
/// (A "survivor re-declares" variant is unreachable in 2HG: teams leave
/// together, so a mid-split departure always decides a two-team game.)
#[test]
fn concession_mid_split_voids_and_converges() {
    for conceder in [P2, P0] {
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
            .expect("P2 starts the split");
        game_engine::apply(
            runner.state_mut(),
            P2,
            GameAction::PayCombatTax { accept: true },
        )
        .expect("P2 pays the tax");
        assert!(
            runner.state().payment_transaction.is_some(),
            "P2's accept stages the split"
        );
        let result = game_engine::apply(
            runner.state_mut(),
            conceder,
            GameAction::Concede {
                player_id: conceder,
            },
        )
        .expect("the concession resolves");
        // The departure voids the split and decides the game: no descriptor,
        // no backup, no resurrection of staged declarations or departed
        // permanents, and no decline published (nobody declined).
        assert!(
            runner.state().payment_transaction.is_none(),
            "the departure voids the staged split"
        );
        assert!(
            runner.state().block_declaration_backup.is_none(),
            "a departure void never restores the backup"
        );
        assert!(
            !result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::CombatTaxDeclined { .. })),
            "a departure void publishes no decline: {:?}",
            result.events
        );
        let combat = runner.state().combat.as_ref().expect("combat state");
        assert!(
            combat.blockers_declared_by.is_empty(),
            "nothing is committed on the swept base"
        );
        assert!(
            combat.declared_block_pairs.is_empty(),
            "no staged pairs survive the void"
        );
        if conceder == P2 {
            assert!(
                runner.state().players[P2.0 as usize].is_eliminated
                    && runner.state().players[P3.0 as usize].is_eliminated,
                "CR 810.8b: the conceder's team leaves together"
            );
            assert_ne!(
                runner.state().objects[&p2_bear].zone,
                Zone::Battlefield,
                "the departed Bear stays gone"
            );
            assert_ne!(
                runner.state().objects[&p3_bear].zone,
                Zone::Battlefield,
                "the teammate's Bear leaves with the team"
            );
            match &runner.state().waiting_for {
                WaitingFor::GameOver { winner } => assert!(
                    winner.is_some_and(|seat| seat == P0 || seat == P1),
                    "team A wins, got {winner:?}"
                ),
                other => panic!("expected the game to end, got {other:?}"),
            }
        } else {
            assert!(
                runner.state().players[P0.0 as usize].is_eliminated
                    && runner.state().players[P1.0 as usize].is_eliminated,
                "CR 810.8b: the conceder's team leaves together"
            );
            match &runner.state().waiting_for {
                WaitingFor::GameOver { winner } => assert!(
                    winner.is_some_and(|seat| seat == P2 || seat == P3),
                    "team B wins, got {winner:?}"
                ),
                other => panic!("expected the game to end, got {other:?}"),
            }
        }
        assert!(
            runner.state().game_end.is_some(),
            "the terminal result is recorded"
        );
    }
}

/// Drive a duel from the precombat main to the declare-attackers window.
fn drive_duel_to_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => return,
            WaitingFor::Priority { player } => {
                let player = *player;
                game_engine::apply(runner.state_mut(), player, GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

/// Drive a duel from the post-declaration priority window to the
/// declare-blockers window.
fn drive_duel_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::Priority { player } => {
                let player = *player;
                game_engine::apply(runner.state_mut(), player, GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("expected priority or declare blockers, got {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

/// Blast-radius pin (F1): duels never stage (no shared turn takes a split),
/// and attack taxes never stage (a single declaration, discarded whole on
/// decline). Taxed block accept in a duel commits directly; attack decline
/// rebuilds the prompt directly.
#[test]
fn duel_taxed_block_and_attack_decline_never_stage() {
    // Taxed block in a duel: P0 attacks with Archangel + Bear; P1 blocks the
    // Bear (taxed {1}) and pays. No descriptor at any point.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let archangel = sc
            .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
            .id();
        let bear = sc.add_creature(P0, "P0 Bear", 2, 2).id();
        let p1_bear = sc.add_creature(P1, "P1 Bear", 2, 2).id();
        let _p1_land = sc.add_basic_land(P1, ManaColor::Red);
        let mut runner = sc.build();

        drive_duel_to_declare_attackers(&mut runner);
        declare_attackers_as(
            &mut runner,
            P0,
            &[
                (archangel, AttackTarget::Player(P1)),
                (bear, AttackTarget::Player(P1)),
            ],
        );
        drive_duel_to_declare_blockers(&mut runner);

        declare_blockers_as(&mut runner, P1, &[(p1_bear, bear)]).expect("P1 blocks the Bear");
        assert!(
            runner.state().payment_transaction.is_none(),
            "a duel block declaration stages nothing"
        );
        game_engine::apply(
            runner.state_mut(),
            P1,
            GameAction::PayCombatTax { accept: true },
        )
        .expect("P1 pays the tax");
        assert!(
            runner.state().payment_transaction.is_none(),
            "a duel block accept stages nothing"
        );
        assert!(
            runner
                .state()
                .combat
                .as_ref()
                .expect("combat state")
                .blocker_assignments
                .get(&bear)
                .is_some_and(|blockers| blockers == &vec![p1_bear]),
            "the duel block commits directly"
        );
    }
    // Attack decline in a duel: P1 holds the untapped Archangel (attack
    // tax); P0 declares, then declines. No descriptor; fresh prompt.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let _archangel = sc
            .add_creature_from_oracle(P1, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
            .id();
        let bear = sc.add_creature(P0, "P0 Bear", 2, 2).id();
        let mut runner = sc.build();

        drive_duel_to_declare_attackers(&mut runner);
        declare_attackers_as(&mut runner, P0, &[(bear, AttackTarget::Player(P1))]);
        match &runner.state().waiting_for {
            WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P0),
            other => panic!("expected P0's attack-tax prompt, got {other:?}"),
        }
        assert!(
            runner.state().payment_transaction.is_none(),
            "an attack declaration stages nothing"
        );
        game_engine::apply(
            runner.state_mut(),
            P0,
            GameAction::PayCombatTax { accept: false },
        )
        .expect("P0 declines the attack tax");
        assert!(
            runner.state().payment_transaction.is_none(),
            "an attack decline stages nothing"
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ),
            "the decline rebuilds the attack prompt, got {:?}",
            runner.state().waiting_for
        );
    }
}

/// CR 509.1d + CR 734.1 (F1): a live split descriptor round-trips trusted
/// persistence and resumes. P2 stages; the wire carries the v2 descriptor,
/// restore keeps it with its transcript, the restored game answers P3's
/// prompt through the split to completion, and projections omit the
/// descriptor while keeping the prompt.
#[test]
fn mid_split_persistence_round_trips_and_resumes() {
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
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    assert!(
        runner.state().payment_transaction.is_some(),
        "P2's accept stages the split"
    );
    // The live-state wire carries the v2 split descriptor with its transcript.
    let live_wire = serde_json::to_value(runner.state()).expect("the live state serializes");
    let tx = live_wire
        .get("payment_transaction")
        .expect("the wire carries the staged split");
    assert_eq!(
        tx.get("wire_version"),
        Some(&serde_json::json!(2)),
        "split descriptors write wire version 2"
    );
    assert_eq!(
        tx.get("root").and_then(|root| root.get("opener")).cloned(),
        Some(serde_json::to_value(P2).expect("seat serializes")),
        "the untagged root carries the split opener"
    );
    assert_eq!(
        tx.get("transcript")
            .and_then(|transcript| transcript.as_array())
            .map(Vec::len),
        Some(1),
        "the wire carries the opener's accepted answer"
    );
    // Restore keeps the live descriptor with its transcript.
    let restored =
        restore_persisted(capture_wire(runner.state())).expect("the staged split restores");
    let live = restored
        .payment_transaction
        .as_deref()
        .expect("the descriptor survives restore");
    assert!(
        matches!(
            live.root,
            PaymentTransactionRoot::BlockSplit(ref split) if split.opener == P2
        ),
        "the restored root is P2's block split"
    );
    assert_eq!(live.transcript.len(), 1, "the transcript survives restore");
    assert_eq!(
        restored.waiting_for,
        runner.state().waiting_for,
        "the prompt survives restore"
    );
    // Projections omit the descriptor while keeping the prompt.
    for viewer in [P0, P1, P2, P3] {
        let view = filter_state_for_viewer(&restored, viewer);
        assert!(
            view.payment_transaction.is_none(),
            "viewer {viewer:?}'s projection omits the split descriptor"
        );
    }
    assert!(
        filter_state_for_unseated_viewer(&restored)
            .payment_transaction
            .is_none(),
        "a spectator's projection omits the split descriptor"
    );
    // Resume on the restored game: P3 proposes and pays; the split completes
    // with both Bears blocking.
    *runner.state_mut() = restored;
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 proposes the completion");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays and finishes the split");
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blocker_assignments
            .get(&trailblazer)
            .is_some_and(|blockers| blockers.len() == 2),
        "the resumed split holds both Bears"
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the finished split settles its descriptor"
    );
}

/// CR 509.1c + CR 805.10d (F1 no-regression pin): the no-transaction reopen
/// path still rewinds through the backup. P2 commits UNTAXED (a Bear into
/// menace — the snapshot goes live); P3's only completion is its Qal Sisma
/// Behemoth ("This creature can't attack or block unless you pay {2}"),
/// whose self-tax opens a prompt P3 declines WITHOUT ever accepting, so no
/// split stages: the decline reopens through the backup restore (consuming
/// it) and re-prompts P2. Recovery replays the split with P3 paying the
/// {2} — a last-seat begin over a live backup, settled and cleared.
/// Passes identically before and after staged splits — it pins the shared
/// restore helper's no-transaction caller.
#[test]
fn untaxed_commit_then_taxed_decline_reopens_through_backup_restore() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let behemoth = sc
        .add_creature_from_oracle(P3, "Qal Sisma Behemoth", 5, 5, QAL_SISMA_BEHEMOTH)
        .id();
    let p3_land_a = sc.add_basic_land(P3, ManaColor::Red);
    let p3_land_b = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(trailblazer, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 starts the split untaxed");
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "reach: the untaxed commit snapshots the backup"
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "reach: untaxed commits stage nothing"
    );
    declare_blockers_as(&mut runner, P3, &[(behemoth, trailblazer)])
        .expect("P3 proposes the taxed completion");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => {
            assert_eq!(*player, P3, "the Behemoth's self-tax opens P3's prompt")
        }
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    // No split ever staged, so the decline reopens through the backup.
    assert!(
        runner.state().payment_transaction.is_none(),
        "no split staged without an accept"
    );
    assert!(
        runner.state().block_declaration_backup.is_none(),
        "the reopen consumes the backup"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P2,
            "the decline reopens P2's declaration, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P2 re-prompted, got {other:?}"),
    }
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat.blockers_declared_by.is_empty(),
        "the restore rewinds the committed partial"
    );
    // Recovery: P2 re-declares, P3 pays the {2} self-tax and finishes.
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 re-declares after the reopen");
    declare_blockers_as(&mut runner, P3, &[(behemoth, trailblazer)]).expect("P3 proposes again");
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays the self-tax and finishes");
    assert!(
        runner.state().objects[&p3_land_a].tapped && runner.state().objects[&p3_land_b].tapped,
        "P3 paid the full {{2}}"
    );
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blocker_assignments
            .get(&trailblazer)
            .is_some_and(|blockers| blockers.len() == 2),
        "the menace block holds Bear and Behemoth"
    );
    assert!(
        runner.state().payment_transaction.is_none()
            && runner.state().block_declaration_backup.is_none(),
        "the last-seat settle clears descriptor and backup"
    );
}

/// F2 R1 board shape: four menace attackers plus `vanilla` filler, P2
/// holding six Bears, P3 holding Avatar of Hope plus two Bears, driven
/// to the declare-blockers window with everything attacking P2. The Avatar
/// alone has 2^(4+vanilla) possible declarations.
struct TripBoard {
    runner: GameRunner,
    menaces: Vec<ObjectId>,
    p2_bears: Vec<ObjectId>,
    avatar: ObjectId,
}

fn trip_board(vanilla: usize) -> TripBoard {
    let mut sc = team_board();
    let mut menaces = Vec::new();
    for _ in 0..4 {
        menaces.push(
            sc.add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
                .id(),
        );
    }
    let mut attacks: Vec<(ObjectId, AttackTarget)> = menaces
        .iter()
        .map(|menace| (*menace, AttackTarget::Player(P2)))
        .collect();
    for index in 0..vanilla {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P2)));
    }
    let mut p2_bears = Vec::new();
    for index in 0..6 {
        p2_bears.push(sc.add_creature(P2, &format!("P2 Bear {index}"), 2, 2).id());
    }
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    for index in 0..2 {
        sc.add_creature(P3, &format!("P3 Bear {index}"), 2, 2);
    }
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    TripBoard {
        runner,
        menaces,
        p2_bears,
        avatar,
    }
}

/// CR 805.10d + CR 509.1b: four menace attackers plus 9 filler, with a
/// 4-pair completion (the Avatar on every menace) that no singleton, pair or
/// triple replaces. P2's one-per-menace partial is legal because P3 can finish
/// it, however many attackers the Avatar could block, and finding that out lists
/// only a few of the Avatar's 2^13 possible declarations.
#[test]
fn completion_lookahead_finds_a_wide_completion_without_listing_subsets() {
    let TripBoard {
        mut runner,
        menaces,
        p2_bears,
        avatar,
    } = trip_board(9);
    let partial: Vec<(ObjectId, ObjectId)> = menaces
        .iter()
        .zip(p2_bears.iter())
        .map(|(menace, bear)| (*bear, *menace))
        .collect();
    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &partial)
        .expect("P3's Avatar can complete all four menaces");
    let listed = perf_counters::snapshot().block_declaration_subset_choices_built;
    assert!(listed < 1000, "the lookahead listed {listed} subsets");
    let finish: Vec<(ObjectId, ObjectId)> =
        menaces.iter().map(|menace| (avatar, *menace)).collect();
    declare_blockers_as(&mut runner, P3, &finish).expect("P3 lands the Avatar quad");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for menace in &menaces {
        assert!(
            combat
                .blocker_assignments
                .get(menace)
                .is_some_and(|blockers| blockers.len() == 2 && blockers.contains(&avatar)),
            "each menace settles with its Bear plus the Avatar"
        );
    }
}

/// The same four-menace shape with no filler (4 attackers) grants through the
/// full search. A declaration with no tax is validated once before landing.
#[test]
fn completion_lookahead_small_shape_grants_through_search() {
    let TripBoard {
        mut runner,
        menaces,
        p2_bears,
        avatar,
        ..
    } = trip_board(0);
    let partial: Vec<(ObjectId, ObjectId)> = menaces
        .iter()
        .zip(p2_bears.iter())
        .map(|(menace, bear)| (*bear, *menace))
        .collect();
    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &partial)
        .expect("the small shape completes through the searched universe");
    let snap = perf_counters::snapshot();
    assert_eq!(
        snap.block_lookahead_constraint_builds, 1,
        "a declaration with no tax is validated once before landing"
    );
    assert!(
        snap.block_declaration_subset_choices_built < 1000,
        "the small universe stays bounded (got {})",
        snap.block_declaration_subset_choices_built
    );
    let finish: Vec<(ObjectId, ObjectId)> =
        menaces.iter().map(|menace| (avatar, *menace)).collect();
    declare_blockers_as(&mut runner, P3, &finish).expect("P3 lands the Avatar quad");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for menace in &menaces {
        assert!(
            combat
                .blocker_assignments
                .get(menace)
                .is_some_and(|blockers| blockers.len() == 2 && blockers.contains(&avatar)),
            "each menace settles with its Bear plus the Avatar"
        );
    }
}

/// CR 509.1c + CR 805.10d: on the board that used to trip the removed
/// joint-space guard, the block requirement solver now proves the fresh team
/// maximum (the mandated Bear's slot) without exhausting, and P2's decline
/// grants against it. Tiger attacking P3, P2 holding one Bear, P3 holding
/// twelve Bears with one Courtly-mandated.
#[test]
fn wide_board_decline_grants_without_exhaustion() {
    let mut sc = team_board();
    let tiger = sc
        .add_creature_from_oracle(P0, "Stalking Tiger", 3, 3, STALKING_TIGER)
        .id();
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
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

    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[]).expect("the decline grants on the proved maximum");
    assert_eq!(
        perf_counters::snapshot().block_completion_search_exhaustions,
        0,
        "the solver proves this board without exhausting"
    );
    declare_blockers_as(&mut runner, P3, &[(p3_bears[0], tiger)])
        .expect("the mandated Bear takes Tiger's only slot");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&tiger)
            .is_some_and(|blockers| blockers.len() == 1 && blockers.contains(&p3_bears[0])),
        "Tiger settles blocked by the mandated Bear"
    );
}

/// CR 509.1b + CR 509.1c: the preferred-proposal search finds a declaration for
/// a lone Avatar of Hope facing 13 attackers, listing only the few of its 2^13
/// possible declarations it examines.
#[test]
fn find_blocker_proposal_searches_a_wide_any_number_blocker() {
    let mut sc = team_board();
    let mut attacks = Vec::new();
    for index in 0..13 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P3)));
    }
    sc.add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE);
    // P2 holds a Bear so the engine prompts the decline (a seat with
    // nothing to block with is skipped outright).
    let _p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    perf_counters::reset();
    let before = perf_counters::snapshot();
    let found = find_blocker_proposal(runner.state(), P3, CombatTaxPosture::Refuse, |proposed| {
        proposed.len() == 3
    });
    let after = perf_counters::snapshot();
    let listed = after.block_declaration_subset_choices_built
        - before.block_declaration_subset_choices_built;
    assert!(listed < 10, "the search listed {listed} subsets");
    let Some(GameAction::DeclareBlockers { assignments }) = found else {
        panic!("a legal three-attacker block exists, got {found:?}");
    };
    assert_eq!(assignments.len(), 3);
}

/// CR 509.1c + CR 805.10d (round-9 F1 witness): declining a block tax on a
/// wide board builds no subset table when the empty declaration is legal.
/// Archangel of Tithes plus 13 Storm Crows attack P2; P2 (one Crow it
/// declines to block with) declares empty first, which records the first
/// defender and takes the reopen backup; P3's lone Avatar of Hope proposes
/// one block and declines the {1}. The decline advances (P3 is re-prompted,
/// no reopen) with O(attackers) work: at base the helper built P3's 2^14
/// universe before learning empty is legal.
#[test]
fn wide_tax_decline_advances_without_building_subsets() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let mut attacks = vec![(archangel, AttackTarget::Player(P2))];
    for index in 0..13 {
        let crow = sc
            .add_creature_from_oracle(P0, &format!("Storm Crow {index}"), 1, 2, STORM_CROW)
            .id();
        attacks.push((crow, AttackTarget::Player(P2)));
    }
    // P2 holds a Crow it could block with (a seat with nothing to block
    // with is skipped outright) and declines to, recording the first
    // defender and taking the reopen backup.
    let _p2_crow = sc
        .add_creature_from_oracle(P2, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[]).expect("P2 declares empty first");
    declare_blockers_as(&mut runner, P3, &[(avatar, attacks[1].0)])
        .expect("P3 proposes the Avatar block");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    perf_counters::reset();
    let before = perf_counters::snapshot();
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    let after = perf_counters::snapshot();
    // Counters first: at base the decline builds P3's 2^14 universe, so the
    // allocation assert is the discriminating red.
    assert!(
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
            < 1000,
        "the decline builds no subset table, built {}",
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
    );
    assert_eq!(
        after.block_completion_search_exhaustions - before.block_completion_search_exhaustions,
        0,
        "no bound trips: the empty declaration is legal"
    );
    // F2: with no requirements on the board the decline helper returns
    // before quoting any candidate pair, so no battlefield sweep runs.
    assert_eq!(
        after.static_full_scans - before.static_full_scans,
        0,
        "requirement-free decline performs no candidate tax quotes"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P3,
            "the decline advances with P3 re-prompted, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 re-prompted, got {other:?}"),
    }
    // Finish: P3's explicit empty completes the combined block and combat
    // runs clean with nothing blocking.
    // F1: the final empty submission inherits the shared bounded check, so
    // it validates without materializing P3's 2^14 universe either.
    perf_counters::reset();
    let before_empty = perf_counters::snapshot();
    declare_blockers_as(&mut runner, P3, &[]).expect("P3's empty completes the block");
    let after_empty = perf_counters::snapshot();
    assert!(
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
            < 1000,
        "the final empty builds no subset table, built {}",
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
    );
    assert_eq!(
        after_empty.block_completion_search_exhaustions
            - before_empty.block_completion_search_exhaustions,
        0,
        "no bound trips on the final empty submission"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blocker_assignments
            .is_empty(),
        "no block is recorded after the declined tax"
    );
    // CR 510.1a (power) + CR 510.2 (simultaneity): 13 printed 1/2 Crows
    // (1 each) plus Archangel (3) deal 13x1 + 3 = 16 to the team.
    drive_damage_and_assert_life_delta(&mut runner, P2, 16);
}

/// CR 509.1c + CR 805.10d (round-10 F1 witness): declining a block tax on a
/// wide board advances even with requirements present when empty is the
/// tax-free optimum. 14 printed 1/2 Storm Crows attack P2 with a Lure on
/// the first Crow and Oppressive Rays on P3's lone Avatar of Hope (so only
/// P3's blocks are taxed); P2 blocks the Lured Crow untaxed, committing
/// directly with the reopen backup; P3 proposes the Avatar block and
/// declines the {3}. No requirement is satisfiable tax-free, so the bounded
/// max-zero proof grants the advance with O(pairs) work: P3 is re-prompted,
/// P2's block stands, and P3's empty completes the block. At base the
/// helper tripped the subset cap and rewound P2.
#[test]
fn wide_lure_tax_decline_preserves_teammate_block() {
    let mut sc = team_board();
    let mut attacks = Vec::new();
    for index in 0..14 {
        let crow = sc
            .add_creature_from_oracle(P0, &format!("Storm Crow {index}"), 1, 2, STORM_CROW)
            .id();
        attacks.push((crow, AttackTarget::Player(P2)));
    }
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_crow = sc
        .add_creature_from_oracle(P2, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, attacks[0].0, &mut setup_events),
        "reach: Lure enchants the first Crow"
    );
    assert!(
        attach_to_with_events(runner.state_mut(), rays, avatar, &mut setup_events),
        "reach: Oppressive Rays enchants the Avatar"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    // Untaxed: commits directly and takes the reopen backup, staging nothing.
    declare_blockers_as(&mut runner, P2, &[(p2_crow, attacks[0].0)])
        .expect("P2 blocks the Lured Crow");
    assert!(
        runner.state().payment_transaction.is_none(),
        "the untaxed declaration stages no split"
    );
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "the first declaration takes the reopen backup"
    );
    // Paired positive, pre-decline: P2's committed block is on the table.
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by,
        vec![P2],
        "P2's block commits before the decline"
    );
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blocker_assignments
            .get(&attacks[0].0),
        Some(&vec![p2_crow]),
        "the Lured Crow is blocked by P2's Crow before the decline"
    );
    declare_blockers_as(&mut runner, P3, &[(avatar, attacks[0].0)])
        .expect("P3 proposes the Avatar block");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    perf_counters::reset();
    let before = perf_counters::snapshot();
    let decline_p3 = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    let after = perf_counters::snapshot();
    // Counters first: at base the decline trips the cap and reopens, so the
    // allocation asserts plus the advance asserts below are the red.
    assert!(
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
            < 1000,
        "the decline builds no subset table, built {}",
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
    );
    assert_eq!(
        after.block_completion_search_exhaustions - before.block_completion_search_exhaustions,
        0,
        "no bound trips: empty is the tax-free optimum"
    );
    // F2: P3's 14 eligible pairs share one blocker, so the requirement
    // check quotes the Rays tax once no matter how many attackers there
    // are, instead of rescanning per pair.
    assert_eq!(
        after.static_full_scans - before.static_full_scans,
        1,
        "the requirement-bearing decline quotes tax once for the shared blocker"
    );
    // Advance, not reopen: P3 is re-prompted, P2's block stands, and the
    // backup is intact for a later genuine strand.
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P3,
            "the decline advances with P3 re-prompted, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 re-prompted, got {other:?}"),
    }
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by,
        vec![P2],
        "nothing is rewound by the advance"
    );
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "the backup survives the advance"
    );
    let declines = decline_p3
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CombatTaxDeclined { player, dropped }
                    if *player == P3 && dropped == &vec![avatar]
            )
        })
        .count();
    assert_eq!(
        declines, 1,
        "the advance publishes one decline: {:?}",
        decline_p3.events
    );
    // Finish: P3's explicit empty completes the combined block with only
    // P2's block standing.
    // F1: the final empty submission inherits the shared bounded check, so
    // it validates without materializing P3's 2^14 universe either.
    perf_counters::reset();
    let before_empty = perf_counters::snapshot();
    declare_blockers_as(&mut runner, P3, &[]).expect("P3's empty completes the block");
    let after_empty = perf_counters::snapshot();
    assert!(
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
            < 1000,
        "the final empty builds no subset table, built {}",
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
    );
    assert_eq!(
        after_empty.block_completion_search_exhaustions
            - before_empty.block_completion_search_exhaustions,
        0,
        "no bound trips on the final empty submission"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&attacks[0].0),
        Some(&vec![p2_crow]),
        "only P2's block stands"
    );
}

/// CR 509.1c + CR 805.10d (round-10 F1 staged witness): the staged-split
/// decline intercept inherits the bounded max-zero proof through the shared
/// helper. Attacking Archangel of Tithes (block tax {1}) plus 13 printed
/// 1/2 Storm Crows attack P2 with a Lure on the first Crow and Oppressive
/// Rays on P3's lone Avatar of Hope (so P3's blocks cost {4}); P2 blocks
/// the Lured Crow and pays the {1}, staging the split; P3 proposes the
/// Avatar block and declines the {4}. No requirement is satisfiable
/// tax-free in the projected shadow, so the intercept advances without
/// voiding: the split stays live, P3 is re-prompted, and P3's empty settles
/// with P2's block intact. At base the intercept tripped the cap and voided
/// the split.
#[test]
fn staged_wide_requirements_decline_advances_without_void() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let mut attacks = vec![(archangel, AttackTarget::Player(P2))];
    for index in 0..13 {
        let crow = sc
            .add_creature_from_oracle(P0, &format!("Storm Crow {index}"), 1, 2, STORM_CROW)
            .id();
        attacks.push((crow, AttackTarget::Player(P2)));
    }
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_crow = sc
        .add_creature_from_oracle(P2, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let p2_land = sc.add_basic_land(P2, ManaColor::Red);
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let p3_land = sc.add_basic_land(P3, ManaColor::Red);
    let mut runner = sc.build();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, attacks[1].0, &mut Vec::new()),
        "reach: Lure enchants the first Crow"
    );
    assert!(
        attach_to_with_events(runner.state_mut(), rays, avatar, &mut Vec::new()),
        "reach: Oppressive Rays enchants the Avatar"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    // Taxed: P2's accept stages the split instead of committing.
    declare_blockers_as(&mut runner, P2, &[(p2_crow, attacks[1].0)])
        .expect("P2 blocks the Lured Crow");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {1}");
    assert!(
        runner.state().payment_transaction.is_some(),
        "P2's accept stages the split"
    );
    declare_blockers_as(&mut runner, P3, &[(avatar, attacks[1].0)])
        .expect("P3 proposes the Avatar block");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    perf_counters::reset();
    let before = perf_counters::snapshot();
    let decline_p3 = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    let after = perf_counters::snapshot();
    // F1: the staged-split decline intercept inherits the bounded max-zero
    // proof through the shared helper, and every replay re-validation of
    // the taxed declarations re-enters the same shared validator — so the
    // peek `project()` plus the post-push replay no longer materialize
    // P3's 2^14 universe (at base the measured built-delta was
    // 32768 = 2 x 16384).
    assert!(
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
            < 1000,
        "the staged decline builds no subset table, built {}",
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
    );
    assert_eq!(
        after.block_completion_search_exhaustions - before.block_completion_search_exhaustions,
        0,
        "no bound trips: the staged decline advances"
    );
    // No void: the staged split survives and P3 is re-prompted.
    assert!(
        runner.state().payment_transaction.is_some(),
        "the advance keeps the staged split live"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P3,
            "the decliner is re-prompted, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 re-prompted, got {other:?}"),
    }
    assert!(
        !decline_p3
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::CombatTaxDeclined { .. })),
        "the recorded decline stays staged until settle: {:?}",
        decline_p3.events
    );
    // P3 finishes empty; the split settles with P2's block intact.
    // F1: the final empty submission settles through the same shared
    // validator, so it builds no subset table either.
    perf_counters::reset();
    let before_empty = perf_counters::snapshot();
    let finish = declare_blockers_as(&mut runner, P3, &[]).expect("P3 finishes empty");
    let after_empty = perf_counters::snapshot();
    assert!(
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
            < 1000,
        "the final empty builds no subset table, built {}",
        after_empty.block_declaration_subset_choices_built
            - before_empty.block_declaration_subset_choices_built
    );
    assert_eq!(
        after_empty.block_completion_search_exhaustions
            - before_empty.block_completion_search_exhaustions,
        0,
        "no bound trips on the final empty submission"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(
        combat
            .blocker_assignments
            .get(&attacks[1].0)
            .is_some_and(|blockers| blockers == &vec![p2_crow]),
        "P2's staged block lands at settle"
    );
    assert!(runner.state().objects[&p2_land].tapped, "P2 paid for real");
    assert!(!runner.state().objects[&p3_land].tapped, "P3 never paid");
    assert!(
        runner.state().payment_transaction.is_none(),
        "the finished split settles its descriptor"
    );
    let declines = finish
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CombatTaxDeclined { player, dropped }
                    if *player == P3 && dropped == &vec![avatar]
            )
        })
        .count();
    assert_eq!(
        declines, 1,
        "the recorded decline publishes exactly once at settle: {:?}",
        finish.events
    );
}

/// CR 509.1c + CR 805.10d: when the decliner is genuinely stranded on a wide
/// board, the decline reopens the split, and proving the strand does not list
/// the Avatar's 2^14 possible declarations. 13 printed 1/2
/// Storm Crows plus a Lured 2/1 Goblin Trailblazer (menace) attack P2, with
/// Oppressive Rays on P3's lone Avatar of Hope (so only P3's blocks are
/// taxed); P2 starts a menace partial on the Trailblazer untaxed,
/// committing with the reopen backup (P3's 3 lands make the singleton
/// (Avatar, Trailblazer) completion probe hit, granting
/// the menace-floor deferral); P3 proposes the Avatar block and declines
/// the {3}. Declaring nothing leaves the menace partial below its floor and
/// the Avatar can't block without the tax, so P2 is re-prompted with nothing
/// committed.
#[test]
fn wide_requirements_decline_strands_and_reopens() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let mut attacks = vec![(trailblazer, AttackTarget::Player(P2))];
    for index in 0..13 {
        let crow = sc
            .add_creature_from_oracle(P0, &format!("Storm Crow {index}"), 1, 2, STORM_CROW)
            .id();
        attacks.push((crow, AttackTarget::Player(P2)));
    }
    let lure = sc
        .add_enchantment_from_oracle(P0, "Lure", LURE)
        .with_subtypes(vec!["Aura"])
        .id();
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_crow = sc
        .add_creature_from_oracle(P2, "Storm Crow", 1, 2, STORM_CROW)
        .id();
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut p3_lands = Vec::new();
    for _ in 0..3 {
        p3_lands.push(sc.add_basic_land(P3, ManaColor::Red));
    }
    let mut runner = sc.build();
    let mut setup_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), lure, attacks[0].0, &mut setup_events),
        "reach: Lure enchants the Trailblazer"
    );
    assert!(
        attach_to_with_events(runner.state_mut(), rays, avatar, &mut setup_events),
        "reach: Oppressive Rays enchants the Avatar"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    // Untaxed menace partial: commits directly with the reopen backup,
    // staging nothing — the menace floor defers to P3's Avatar (doc comment).
    declare_blockers_as(&mut runner, P2, &[(p2_crow, attacks[0].0)])
        .expect("P2 starts the menace partial");
    assert!(
        runner.state().payment_transaction.is_none(),
        "the untaxed declaration stages no split"
    );
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "the first declaration takes the reopen backup"
    );
    declare_blockers_as(&mut runner, P3, &[(avatar, attacks[0].0)])
        .expect("P3 proposes the Avatar block");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    perf_counters::reset();
    let before = perf_counters::snapshot();
    let decline_p3 = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    let after = perf_counters::snapshot();
    assert!(
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
            < 100,
        "proving the strand lists no subset table, listed {}",
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
    );
    assert!(
        after.block_completion_search_exhaustions == before.block_completion_search_exhaustions,
        "the strand is proven, not assumed"
    );
    // The decline reopens: P2 is re-prompted with nothing committed and the
    // backup consumed, and both Auras stay attached.
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P2,
            "the decline reopens P2's declaration, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P2 re-prompted, got {other:?}"),
    }
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by
            .is_empty(),
        "the reopen rewinds P2's committed block"
    );
    assert!(
        runner.state().block_declaration_backup.is_none(),
        "the reopen consumes the backup"
    );
    assert_eq!(
        runner.state().objects[&lure].zone,
        Zone::Battlefield,
        "the Lure stays attached through the reopen"
    );
    assert_eq!(
        runner.state().objects[&rays].zone,
        Zone::Battlefield,
        "the Rays stay attached through the reopen"
    );
    assert!(
        !runner.state().objects[&p2_crow].tapped,
        "P2's Crow is untapped for the re-declaration"
    );
    let declines = decline_p3
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CombatTaxDeclined { player, dropped }
                    if *player == P3 && dropped == &vec![avatar]
            )
        })
        .count();
    assert_eq!(
        declines, 1,
        "the reopen publishes one decline: {:?}",
        decline_p3.events
    );
    // Recovery: P2 re-starts the menace partial and P3 pays the {3} through
    // a staged split to settle — the taxed accept proves no tax-free
    // completion existed, so the strand above was genuine.
    declare_blockers_as(&mut runner, P2, &[(p2_crow, attacks[0].0)])
        .expect("P2 re-starts the menace partial after the reopen");
    declare_blockers_as(&mut runner, P3, &[(avatar, attacks[0].0)])
        .expect("P3 proposes the completing Avatar block");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays the {3}");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the staged split settles its descriptor"
    );
    assert!(
        p3_lands
            .iter()
            .all(|land| runner.state().objects[land].tapped),
        "P3 paid the {{3}} for real"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&attacks[0].0),
        Some(&vec![p2_crow, avatar]),
        "the Trailblazer settles blocked by both"
    );
}

/// CR 509.1c + CR 805.10d (round-9 F1 behavior pin): a requirement-free
/// illegal empty with a tax-free nonempty completion still advances through
/// the gated exact search — the empty-first short-circuit must not turn it
/// into a reopen. A menace Trailblazer plus one Storm Crow attack P2 with
/// Oppressive Rays on P3's Avatar (so only Avatar blocks are taxed); P2
/// blocks the Trailblazer untaxed, committing a partial with the reopen
/// backup; P3 proposes the taxed Avatar block alongside the completing
/// Bear and declines the {3}. P3's empty leaves the menace partial at one,
/// but P3's Bear completes it tax-free, so the decline advances with P2's
/// block standing.
#[test]
fn menace_partial_decline_advances_on_tax_free_completion() {
    let mut sc = team_board();
    let trailblazer = sc
        .add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
        .id();
    let crow = sc
        .add_creature_from_oracle(P0, "Storm Crow", 2, 2, STORM_CROW)
        .id();
    let attacks = vec![
        (trailblazer, AttackTarget::Player(P2)),
        (crow, AttackTarget::Player(P2)),
    ];
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "P2 Bear", 2, 2).id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut runner = sc.build();
    assert!(
        attach_to_with_events(runner.state_mut(), rays, avatar, &mut Vec::new()),
        "reach: Oppressive Rays enchants the Avatar"
    );
    evaluate_layers(runner.state_mut());

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    // Untaxed partial: commits directly with the reopen backup, deferring
    // the menace floor to P3's Bear.
    declare_blockers_as(&mut runner, P2, &[(p2_bear, trailblazer)])
        .expect("P2 starts the menace partial");
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer), (avatar, crow)])
        .expect("P3 proposes the completing block with the taxed Avatar");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    perf_counters::reset();
    let before = perf_counters::snapshot();
    game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: false },
    )
    .expect("P3 declines the tax");
    let after = perf_counters::snapshot();
    assert!(
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
            < 100,
        "the narrow search builds a tiny universe, built {}",
        after.block_declaration_subset_choices_built
            - before.block_declaration_subset_choices_built
    );
    assert_eq!(
        after.block_completion_search_exhaustions - before.block_completion_search_exhaustions,
        0,
        "no bound trips on the narrow board"
    );
    // Advance, not reopen: P3 is re-prompted, P2's partial stands, and the
    // backup is intact for a later genuine strand.
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers { player, .. } => assert_eq!(
            *player,
            P3,
            "the decline advances with P3 re-prompted, got {:?}",
            runner.state().waiting_for
        ),
        other => panic!("expected P3 re-prompted, got {other:?}"),
    }
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .blockers_declared_by,
        vec![P2],
        "nothing is rewound by the advance"
    );
    assert!(
        runner.state().block_declaration_backup.is_some(),
        "the backup survives the advance"
    );
    // Recovery: P3's Bear completes the menace pair untaxed.
    declare_blockers_as(&mut runner, P3, &[(p3_bear, trailblazer)])
        .expect("P3 completes the menace block");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    let blockers = runner
        .state()
        .combat
        .as_ref()
        .expect("combat state")
        .blocker_assignments
        .get(&trailblazer)
        .cloned()
        .unwrap_or_default();
    assert_eq!(blockers.len(), 2, "both Bears block the Trailblazer");
    assert!(blockers.contains(&p2_bear) && blockers.contains(&p3_bear));
}

/// CR 805.10d: four menace attackers plus 8 filler (12 total), P2 starting one
/// Bear on each menace, P3 holding a lone Avatar. No singleton, pair or triple
/// completes (each menace needs one more), so the full search exhibits the
/// Avatar quad, again without listing the Avatar's 2^12 declarations.
#[test]
fn completion_lookahead_exhibits_a_lone_avatar_quad() {
    let mut sc = team_board();
    // Menace first so the exhibited quad sorts before every other 4-set.
    let mut menaces = Vec::new();
    for _ in 0..4 {
        menaces.push(
            sc.add_creature_from_oracle(P0, "Goblin Trailblazer", 2, 1, GOBLIN_TRAILBLAZER)
                .id(),
        );
    }
    let mut attacks: Vec<(ObjectId, AttackTarget)> = menaces
        .iter()
        .map(|menace| (*menace, AttackTarget::Player(P2)))
        .collect();
    for index in 0..8 {
        let bear = sc.add_creature(P0, &format!("P0 Bear {index}"), 2, 2).id();
        attacks.push((bear, AttackTarget::Player(P2)));
    }
    let mut p2_bears = Vec::new();
    for index in 0..4 {
        p2_bears.push(sc.add_creature(P2, &format!("P2 Bear {index}"), 2, 2).id());
    }
    let avatar = sc
        .add_creature_from_oracle(P3, "Avatar of Hope", 4, 9, AVATAR_OF_HOPE)
        .id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &attacks);
    drive_to_declare_blockers(&mut runner);

    let declaration: Vec<(ObjectId, ObjectId)> = menaces
        .iter()
        .zip(p2_bears.iter())
        .map(|(menace, bear)| (*bear, *menace))
        .collect();
    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &declaration).expect("the quad completes");
    let snap = perf_counters::snapshot();
    assert_eq!(
        snap.block_lookahead_constraint_builds, 1,
        "a declaration with no tax is validated once before landing"
    );
    assert!(
        snap.block_declaration_subset_choices_built < 1000,
        "the search listed {} subsets",
        snap.block_declaration_subset_choices_built
    );
    let finish: Vec<(ObjectId, ObjectId)> =
        menaces.iter().map(|menace| (avatar, *menace)).collect();
    declare_blockers_as(&mut runner, P3, &finish).expect("P3 lands the Avatar quad");
    let combat = runner.state().combat.as_ref().expect("combat state");
    for menace in &menaces {
        assert!(
            combat
                .blocker_assignments
                .get(menace)
                .is_some_and(|blockers| blockers.len() == 2 && blockers.contains(&avatar)),
            "each menace settles with its Bear plus the Avatar"
        );
    }
}

/// CR 509.1b + CR 509.1d + CR 702.111b + CR 509.1g (review 6310544930 F1
/// witness): combined legality judges the CHOSEN pre-payment pairs while
/// only surviving incarnations block. P0 attacks P2 with Archangel of
/// Tithes (block tax {1} while attacking) + Boggart Brute (menace); P2
/// first flickers Kozilek's Predator with a printed Cloudshift so two real
/// Eldrazi Spawn tokens enter through the Predator's printed ETB, then
/// blocks Brute with Predator + one Spawn token and pays the {2} by
/// sacrificing BOTH tokens (the declared one plus an undeclared second —
/// P2's only mana; CR 704.5d removes them from the game, not the
/// graveyard). P3 holds no creatures and submits empty: ACCEPTED — menace
/// was satisfied by the 2-pair chosen declaration — with only Predator
/// blocking and receiving damage.
#[test]
fn menace_floor_judges_chosen_pairs_when_a_blocker_is_sacrificed_to_pay() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let predator = sc
        .add_creature_from_oracle(P2, "Kozilek's Predator", 3, 3, KOZILEKS_PREDATOR)
        .id();
    // No Spawn on the setup board: both blockers enter through the
    // Predator's printed ETB below — real tokens (CR 111.1), never
    // creature cards.
    let cloudshift = sc
        .add_spell_to_hand_from_oracle(P2, "Cloudshift", true, CLOUDSHIFT)
        .id();
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    // P3 deliberately creatureless: its empty submission is the judgement
    // under test.
    let mut runner = sc.build();
    let (spawn1, spawn2) = flicker_predator_for_spawn(&mut runner, cloudshift, predator);

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    // Hold P3's prompt so the creatureless seat answers explicitly instead
    // of being auto-submitted.
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(predator, brute), (spawn1, brute)])
        .expect("the taxed 2-pair menace declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    let mut events = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} by sacrificing both Spawn")
    .events;
    // P3 (no creatures) submits empty — must be ACCEPTED through the
    // split: menace was satisfied by the 2-pair chosen declaration
    // (CR 509.1b/702.111b). Pre-fix the survivor-only set holds 1 pair
    // against a floor of 2, so split admission rejects and the empty
    // bypasses onto the canonical base, orphaning the split.
    let p3 = declare_blockers_as(&mut runner, P3, &[])
        .expect("P3's empty is accepted: the chosen 2-pair satisfied menace");
    events.extend(p3.events);
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "reach: the split completed through the replay commit (no bypass orphan)"
    );

    // Reach-guard: the tax prompt was seen (above) and both Spawn were
    // consumed paying the {2}, so the survivor-only state below cannot
    // hide behind an unpaid tax. Real tokens never reach the graveyard as
    // cards: state-based actions remove them from the game (CR 704.3/
    // CR 704.5d), so the objects are gone entirely.
    for spawn in [spawn1, spawn2] {
        assert!(
            runner.state().objects.get(&spawn).is_none(),
            "both sacrificed Spawn tokens ceased to exist (CR 704.5d)"
        );
    }
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.chosen_block_pairs,
        Some(vec![(predator, brute), (spawn1, brute)]),
        "the locked chosen set keeps the sacrificed blocker's pair for legality"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&brute)
            .is_some_and(|blockers| blockers == &vec![predator]),
        "only the surviving Predator blocks Brute"
    );
    assert!(
        !combat.declared_block_pairs.contains(&(spawn1, brute)),
        "the declared pairs omit the sacrificed blocker"
    );
    // Declaration events name only the surviving incarnation.
    let declared_union: Vec<(ObjectId, ObjectId)> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::BlockersDeclared { assignments, .. } => Some(assignments.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        declared_union,
        vec![(predator, brute)],
        "the published declarations name exactly the surviving pair"
    );
    let brute_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == brute)
        .expect("Brute attacks");
    assert!(
        brute_info.blocked,
        "Brute stays blocked by the surviving Predator"
    );

    // CR 510.2: blocked Brute deals none to players while unblocked
    // Archangel deals 3 to the defending team.
    drive_damage_and_assert_life_delta(&mut runner, P2, 3);
    // Predator received Brute's 3 (mutual destruction: 3/3 meets 3/2).
    assert_eq!(
        runner.state().objects[&predator].zone,
        Zone::Graveyard,
        "Predator received Brute's lethal 3"
    );
    assert_eq!(
        runner.state().objects[&brute].zone,
        Zone::Graveyard,
        "Brute died to Predator's 3"
    );
    // Attacker-departure rot: Brute's death dropped every chosen pair on
    // it (the blocker-side keep across the sacrifice prune is pinned by
    // the pre-damage chosen assertion above).
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.chosen_block_pairs,
        Some(vec![]),
        "the departed attacker's chosen pairs rotted"
    );
    assert!(
        combat.declared_block_pairs.is_empty(),
        "the declared survivor pairs rotted with the departed attacker"
    );
}

/// CR 509.1b "or not at all" + CR 509.1g (F1 hostile corner): when the
/// ONLY declared blockers sacrifice themselves to pay, the attacker ends
/// UNBLOCKED (nothing survived to block) and the teammate's empty is
/// accepted. P2 first flickers a sidelined Predator with a printed
/// Cloudshift so two real Spawn tokens enter through the printed ETB, then
/// declares only the two tokens on Brute and sacrifices both for the {2}
/// (CR 704.5d removes them from the game); P3 (creatureless) submits empty.
/// Pins that the fix judges legality on the chosen pairs without marking
/// the attacker blocked.
#[test]
fn all_sacrificed_menace_block_leaves_attacker_unblocked_and_accepts_empty() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    // No Spawn on the setup board: both blockers enter through a
    // Predator's printed ETB below — real tokens (CR 111.1), never
    // creature cards. The Predator itself sits out the block.
    let cloudshift_predator = sc
        .add_creature_from_oracle(P2, "Kozilek's Predator", 3, 3, KOZILEKS_PREDATOR)
        .id();
    let cloudshift = sc
        .add_spell_to_hand_from_oracle(P2, "Cloudshift", true, CLOUDSHIFT)
        .id();
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    let (spawn1, spawn2) = flicker_predator_for_spawn(&mut runner, cloudshift, cloudshift_predator);

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    // Hold P3's prompt so the creatureless seat answers explicitly instead
    // of being auto-submitted.
    hold_declare_blockers_prompt(&mut runner, P3);
    declare_blockers_as(&mut runner, P2, &[(spawn1, brute), (spawn2, brute)])
        .expect("the taxed 2-Spawn menace declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    let mut events = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} by sacrificing both declared Spawn")
    .events;
    declare_blockers_as(&mut runner, P3, &[])
        .expect("P3's empty is accepted after the all-vanished block")
        .events
        .drain(..)
        .for_each(|event| events.push(event));
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );

    // Reach-guards: the tax prompt was seen (above) and both declared
    // Spawn were consumed, so the unblocked end state cannot hide behind
    // an unpaid tax or an undeclared blocker. Real tokens never reach the
    // graveyard as cards: state-based actions remove them from the game
    // (CR 704.3/CR 704.5d), so the objects are gone entirely.
    for spawn in [spawn1, spawn2] {
        assert!(
            runner.state().objects.get(&spawn).is_none(),
            "both declared Spawn tokens ceased to exist (CR 704.5d)"
        );
    }
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.chosen_block_pairs,
        Some(vec![(spawn1, brute), (spawn2, brute)]),
        "the locked chosen set keeps both vanished pairs though nothing survived"
    );
    assert!(
        !combat.blocker_assignments.contains_key(&brute),
        "no block is recorded for the vanished blockers"
    );
    assert!(
        combat.declared_block_pairs.is_empty(),
        "no declared pairs survive the all-vanished block"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::BlockersDeclared { assignments, .. }
            if assignments.contains(&(spawn1, brute))
                || assignments.contains(&(spawn2, brute))
        )),
        "no declaration event names the sacrificed blockers"
    );
    assert!(
        combat.attackers.iter().all(|info| !info.blocked),
        "both attackers are unblocked after every blocker vanished"
    );

    // CR 510.2: Brute (3) plus Archangel (3) deal 6 to the defender.
    drive_damage_and_assert_life_delta(&mut runner, P2, 6);
}

/// CR 509.1d + CR 734.1 + CR 805.10d (F1 staged-split inheritance): the
/// witness board driven through an explicit staged split — P2 first flickers
/// Predator with a printed Cloudshift so two real Spawn tokens enter through
/// the printed ETB, then P2's accept stages via `begin_block_split` (live
/// descriptor, canonical base uncommitted) and the replay commit inherits
/// the chosen pairs, so P3's empty is accepted on the 2-pair menace and only
/// Predator lands (the sacrificed tokens cease to exist, CR 704.5d).
#[test]
fn staged_split_inherits_chosen_pairs_through_replay_commit() {
    assert_spawn_payment_replay(TeammateCompletion::ExplicitPrompt);
}

/// The same real-token replay with creatureless P3 left to complete by
/// default, inside P2's accept, instead of answering a held prompt.
#[test]
fn spawn_payment_replay_completes_by_default_for_creatureless_teammate() {
    assert_spawn_payment_replay(TeammateCompletion::Default);
}

/// How the creatureless teammate completes the combined block.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TeammateCompletion {
    ExplicitPrompt,
    Default,
}

fn assert_spawn_payment_replay(completion: TeammateCompletion) {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let predator = sc
        .add_creature_from_oracle(P2, "Kozilek's Predator", 3, 3, KOZILEKS_PREDATOR)
        .id();
    // No Spawn on the setup board: both blockers enter through the
    // Predator's printed ETB below — real tokens (CR 111.1), never
    // creature cards.
    let cloudshift = sc
        .add_spell_to_hand_from_oracle(P2, "Cloudshift", true, CLOUDSHIFT)
        .id();
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    let (spawn1, spawn2) = flicker_predator_for_spawn(&mut runner, cloudshift, predator);

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    // Without the stop the creatureless seat completes automatically, so
    // there is no staged position to inspect.
    if completion == TeammateCompletion::ExplicitPrompt {
        hold_declare_blockers_prompt(&mut runner, P3);
    }
    declare_blockers_as(&mut runner, P2, &[(predator, brute), (spawn1, brute)])
        .expect("the taxed 2-pair menace declaration prompts for payment");
    let mut events = game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2's accept stages the split")
    .events;
    if completion == TeammateCompletion::ExplicitPrompt {
        // The accept staged: a live split descriptor, and nothing committed
        // on the canonical base.
        assert!(
            runner.state().payment_transaction.is_some(),
            "P2's accept stages the split"
        );
        let staged = runner
            .state()
            .payment_transaction
            .as_deref()
            .expect("staged");
        assert!(
            matches!(
                staged.root,
                PaymentTransactionRoot::BlockSplit(ref split) if split.opener == P2
            ),
            "the staged root is P2's block split"
        );
        assert!(
            !runner
                .state()
                .combat
                .as_ref()
                .expect("combat state")
                .blockers_declared_by
                .contains(&P2),
            "the opener is staged, not committed, on the canonical base"
        );
        for spawn in [spawn1, spawn2] {
            assert_eq!(
                runner.state().objects[&spawn].zone,
                Zone::Battlefield,
                "the provisional payment leaves the Spawn on the canonical base"
            );
        }
        // P3's empty completes the split; the replay commit inherits the
        // staged chosen pairs. Pre-fix this strands on the survivor-only set.
        events.extend(
            declare_blockers_as(&mut runner, P3, &[])
                .expect("P3's empty completes the staged split")
                .events,
        );
    }
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the finished split settles its descriptor"
    );

    // Reach-guards: the staged descriptor was seen (above) and the replay
    // commit consumed both Spawn for real. Real tokens never reach the
    // graveyard as cards: state-based actions remove them from the game
    // (CR 704.3/CR 704.5d), so the objects are gone entirely.
    for spawn in [spawn1, spawn2] {
        assert!(
            runner.state().objects.get(&spawn).is_none(),
            "the finished split consumes both Spawn tokens for real (CR 704.5d)"
        );
    }
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.chosen_block_pairs,
        Some(vec![(predator, brute), (spawn1, brute)]),
        "the replay commit inherited the staged chosen pairs"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&brute)
            .is_some_and(|blockers| blockers == &vec![predator]),
        "only the surviving Predator blocks Brute after the replay commit"
    );
    let declared_union: Vec<(ObjectId, ObjectId)> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::BlockersDeclared { assignments, .. } => Some(assignments.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        declared_union,
        vec![(predator, brute)],
        "the replay commit publishes exactly the surviving pair"
    );

    // CR 510.2: blocked Brute deals none; unblocked Archangel deals 3.
    drive_damage_and_assert_life_delta(&mut runner, P2, 3);
}

/// Old-save fallback: a wire without `chosen_block_pairs` restores with
/// chosen None and legality falls back to declared (accessor == declared).
/// Untaxed menace board (no Archangel, so no chosen set ever locks): P2
/// lands Predator + Spawn on Brute directly; the save at P3's prompt,
/// stripped of the key, restores — and P3's completing Bear is ACCEPTED,
/// proving the fallback judged P2's 2 declared pairs (an empty fallback
/// would strand P3's single pair at 1 against a floor of 2).
#[test]
fn old_save_without_chosen_falls_back_to_declared() {
    let mut sc = team_board();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let predator = sc
        .add_creature_from_oracle(P2, "Kozilek's Predator", 3, 3, KOZILEKS_PREDATOR)
        .id();
    let spawn1 = sc
        .add_creature_from_oracle(P2, "Eldrazi Spawn", 0, 1, ELDRAZI_SPAWN)
        .with_subtypes(vec!["Eldrazi", "Spawn"])
        .id();
    let p3_bear = sc.add_creature(P3, "P3 Bear", 2, 2).id();
    let mut runner = sc.build();

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(&mut runner, P0, &[(brute, AttackTarget::Player(P2))]);
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(predator, brute), (spawn1, brute)])
        .expect("the untaxed 2-pair menace declaration lands directly");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "reach: the save pauses at P3's prompt"
    );

    let mut wire = capture_wire(runner.state());
    let stripped = strip_wire_key(&mut wire, "chosen_block_pairs");
    assert!(stripped > 0, "reach: the fresh save carries the chosen key");
    let restored = restore_persisted(wire).expect("the old save restores");
    assert!(
        restored
            .combat
            .as_ref()
            .expect("combat state")
            .chosen_block_pairs
            .is_none(),
        "a wire without the chosen key restores with chosen None (declared fallback)"
    );
    assert_eq!(
        restored
            .combat
            .as_ref()
            .expect("combat state")
            .declared_block_pairs,
        vec![(predator, brute), (spawn1, brute)],
        "the restored save keeps P2's declared pairs"
    );
    *runner.state_mut() = restored;

    // The fallback judges the declared 2-pair: P3's third pair completes
    // to 3 and is accepted. An empty fallback would reject it (1 < 2).
    declare_blockers_as(&mut runner, P3, &[(p3_bear, brute)])
        .expect("P3's third pair is accepted via the declared fallback");
}

/// CR 805.10d multi-authority (F1): P2 AND P3 are each taxed and each
/// sacrifices — P2 first flickers Predator with a printed Cloudshift so two
/// real Spawn tokens enter through the printed ETB, then declares Predator
/// plus one Spawn token on Brute and pays two with both tokens (CR 704.5d
/// removes them from the game); P3 declares Blood Pet on Brute and pays one
/// with the Pet itself (a card: graveyard). The chosen set accumulates
/// across both seats while only Predator survives blocking.
#[test]
fn multi_authority_taxed_blocks_accumulate_chosen_across_seats() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let predator = sc
        .add_creature_from_oracle(P2, "Kozilek's Predator", 3, 3, KOZILEKS_PREDATOR)
        .id();
    // No Spawn on the setup board: both blockers enter through the
    // Predator's printed ETB below — real tokens (CR 111.1), never
    // creature cards.
    let cloudshift = sc
        .add_spell_to_hand_from_oracle(P2, "Cloudshift", true, CLOUDSHIFT)
        .id();
    sc.with_mana_pool(
        P2,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    let pet = sc
        .add_creature_from_oracle(P3, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let mut runner = sc.build();
    let (spawn1, spawn2) = flicker_predator_for_spawn(&mut runner, cloudshift, predator);

    drive_to_declare_attackers(&mut runner);
    declare_attackers_as(
        &mut runner,
        P0,
        &[
            (archangel, AttackTarget::Player(P2)),
            (brute, AttackTarget::Player(P2)),
        ],
    );
    drive_to_declare_blockers(&mut runner);

    declare_blockers_as(&mut runner, P2, &[(predator, brute), (spawn1, brute)])
        .expect("P2's taxed 2-pair menace declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's tax prompt, got {other:?}"),
    }
    game_engine::apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the {2} by sacrificing both Spawn");
    declare_blockers_as(&mut runner, P3, &[(pet, brute)])
        .expect("P3's taxed Pet declaration prompts for payment");
    match &runner.state().waiting_for {
        WaitingFor::CombatTaxPayment { player, .. } => assert_eq!(*player, P3),
        other => panic!("expected P3's tax prompt, got {other:?}"),
    }
    let mut events = game_engine::apply(
        runner.state_mut(),
        P3,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P3 pays the {1} by sacrificing the Pet")
    .events;
    finish_taxed_block_declaration(&mut runner, &mut events);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "blockers finish at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "reach: the split completed through the replay commit (no bypass orphan)"
    );

    // Reach-guards: both seats' tax prompts were seen (above) and every
    // sacrificing payer was consumed, so the survivor-only state below
    // cannot hide behind an unpaid tax. The Pet is a card (graveyard); real
    // Spawn tokens never reach the graveyard as cards — state-based actions
    // remove them from the game (CR 704.3/CR 704.5d).
    for spawn in [spawn1, spawn2] {
        assert!(
            runner.state().objects.get(&spawn).is_none(),
            "every sacrificed Spawn token ceased to exist (CR 704.5d)"
        );
    }
    assert_eq!(
        runner.state().objects[&pet].zone,
        Zone::Graveyard,
        "the sacrificing Pet card is consumed"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.chosen_block_pairs,
        Some(vec![(predator, brute), (spawn1, brute), (pet, brute)]),
        "the chosen set accumulated across both taxed seats"
    );
    assert!(
        combat
            .blocker_assignments
            .get(&brute)
            .is_some_and(|blockers| blockers == &vec![predator]),
        "only the surviving Predator blocks Brute"
    );
    assert!(
        !combat
            .declared_block_pairs
            .iter()
            .any(|&(blocker, _)| blocker == spawn1 || blocker == pet),
        "the declared pairs omit both sacrificed blockers"
    );
    let declared_union: Vec<(ObjectId, ObjectId)> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::BlockersDeclared { assignments, .. } => Some(assignments.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        declared_union,
        vec![(predator, brute)],
        "the published declarations name exactly the surviving pair"
    );
    let brute_info = combat
        .attackers
        .iter()
        .find(|info| info.object_id == brute)
        .expect("Brute attacks");
    assert!(
        brute_info.blocked,
        "Brute stays blocked by the surviving Predator"
    );

    // CR 510.2: blocked Brute deals none; unblocked Archangel deals 3.
    drive_damage_and_assert_life_delta(&mut runner, P2, 3);
}

/// CR 509.1c + CR 702.22h: P0 attacks with an equipped Grizzly Bears banded with
/// Benalish Hero. P2 may decline to block and may block with its Bears; neither
/// needs the engine's last-resort offer.
#[test]
fn band_must_be_blocked_by_filter_credits_only_pairs_on_the_attacker() {
    fn board() -> (GameRunner, ObjectId, ObjectId) {
        let mut sc = team_board();
        let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let hero = sc
            .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
            .id();
        let cleaver = sc
            .add_artifact_from_oracle(P0, "Slayer's Cleaver", SLAYERS_CLEAVER)
            .with_subtypes(vec!["Equipment"])
            .id();
        let p2_bear = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
        let _p3_bear = sc.add_creature(P3, "Grizzly Bears", 2, 2).id();
        let _devastator = sc
            .add_creature_from_oracle(P3, "Eldrazi Devastator", 8, 9, "Trample")
            .with_subtypes(vec!["Eldrazi"])
            .id();
        let mut runner = sc.build();
        assert!(
            attach_to_with_events(runner.state_mut(), cleaver, bears, &mut Vec::new()),
            "reach: Slayer's Cleaver equips the Bears"
        );
        evaluate_layers(runner.state_mut());
        drive_to_declare_attackers(&mut runner);
        game_engine::apply(
            runner.state_mut(),
            P0,
            GameAction::DeclareAttackers {
                attacks: vec![
                    (bears, AttackTarget::Player(P2)),
                    (hero, AttackTarget::Player(P2)),
                ],
                bands: vec![vec![bears, hero]],
            },
        )
        .expect("the band declaration must be accepted");
        drive_to_declare_blockers(&mut runner);
        (runner, p2_bear, bears)
    }

    let (mut runner, _p2_bear, _bears) = board();
    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[])
        .expect("P2 may decline to block without the last-resort fallback");
    assert_eq!(
        perf_counters::snapshot().block_last_resort_offer_accepted,
        0,
        "the decline is accepted strictly"
    );

    let (mut runner, p2_bear, bears) = board();
    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[(p2_bear, bears)])
        .expect("P2 may block the band with its Bears");
    assert_eq!(
        perf_counters::snapshot().block_last_resort_offer_accepted,
        0,
        "the block is accepted strictly"
    );
}

/// CR 509.1c + CR 702.22h + CR 805.10d: P0 attacks with Gaea's Protector
/// banded with Benalish Hero plus a second Gaea's Protector outside the band.
/// P2 blocking the Hero also blocks the first Protector through the band, so
/// the team maximum of two survives and the block is accepted strictly.
#[test]
fn banded_must_be_blocked_already_met_counts_as_banked() {
    let mut sc = team_board();
    let first_protector = sc
        .add_creature_from_oracle(P0, "Gaea's Protector", 4, 2, GAEAS_PROTECTOR)
        .id();
    let hero = sc
        .add_creature_from_oracle(P0, "Benalish Hero", 1, 1, BENALISH_HERO)
        .id();
    let second_protector = sc
        .add_creature_from_oracle(P0, "Gaea's Protector", 4, 2, GAEAS_PROTECTOR)
        .id();
    let p2_bear = sc.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let _p3_bear = sc.add_creature(P3, "Grizzly Bears", 2, 2).id();
    let mut runner = sc.build();
    drive_to_declare_attackers(&mut runner);
    game_engine::apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: vec![
                (first_protector, AttackTarget::Player(P2)),
                (hero, AttackTarget::Player(P2)),
                (second_protector, AttackTarget::Player(P2)),
            ],
            bands: vec![vec![first_protector, hero]],
        },
    )
    .expect("the band declaration must be accepted");
    drive_to_declare_blockers(&mut runner);

    perf_counters::reset();
    declare_blockers_as(&mut runner, P2, &[(p2_bear, hero)]).expect(
        "P2 blocking the Hero also blocks the first Protector, so the team maximum survives",
    );
    assert_eq!(
        perf_counters::snapshot().block_last_resort_offer_accepted,
        0,
        "the block is accepted strictly, not through the last-resort offer"
    );
}
