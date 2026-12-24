//! CR 510.1c + CR 510.1d + CR 510.1e: a submitted combat-damage division is checked as a whole
//! before anything is recorded.
//!
//! `GameAction::AssignCombatDamage` and `GameAction::AssignBlockerDamage` arrive from clients, so
//! their portions are untrusted `u32`s. The total must equal the creature's combat damage without
//! wrapping: in a build without overflow checks, a crafted portion near `u32::MAX` could otherwise
//! wrap the sum onto exactly the required amount and smuggle billions of damage past the check.
//! The portions counted are the blockers' (CR 510.1c), the trample excess (CR 702.19b), the
//! planeswalker controller's excess under trample over planeswalkers (CR 702.19c), and a banded
//! blocker's division among the attackers it blocks (CR 510.1d + CR 702.22k). Naming a blocker or
//! blocked attacker twice is rejected too, and so is a division whose two excess fields resolve to
//! the same recipient: once the attacked planeswalker has left combat, trample over planeswalkers
//! sends both to the defending player
//! (CR 702.19e). Zero portions stay legal: unlike CR 601.2d / CR 608.2d, a combat division has no
//! at-least-one rule, and a zero excess field is no portion at all.
//!
//! Every test drives the production combat pipeline (declare attackers, declare blockers, the
//! assignment prompt) and submits through `GameRunner::act`. Each rejection must leave the game
//! state byte-for-byte unchanged and the same prompt open, and a legal division submitted on that
//! same prompt then completes combat.
//!
//! Oracle text verified verbatim against MTGJSON AtomicCards 5.3.0+20261207: War Mammoth
//! ("Trample", 3/3), Thrasta, Tempest's Roar (7/7), Jace Beleren (loyalty 3; Scryfall's `+2:`
//! loyalty-cost form), Benalish Hero (1/1, Banding), Lightning Bolt ("Lightning Bolt deals 3
//! damage to any target.", {R} instant), and the textless Grizzly Bears (2/2) and Craw Wurm (6/4).

use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CombatDamageAssignmentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const WAR_MAMMOTH: &str = "Trample";
const THRASTA: &str = "This spell costs {3} less to cast for each other spell cast this turn.\n\
     Trample, haste\n\
     Trample over planeswalkers (This creature can deal excess combat damage to the controller \
     of the planeswalker it's attacking.)\n\
     Thrasta has hexproof as long as it entered this turn.";
const JACE_BELEREN: &str = "+2: Each player draws a card.\n\
     \u{2212}1: Target player draws a card.\n\
     \u{2212}10: Target player mills twenty cards.";
const BENALISH_HERO: &str = "Banding (Any creatures with banding, and up to one without, can \
     attack in a band. Bands are blocked as a group. If any creatures with banding you control \
     are blocking or being blocked by a creature, you divide that creature's combat damage, not \
     its controller, among any of the creatures it's being blocked by or is blocking.)";

fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn grizzly_bears(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_creature(P1, "Grizzly Bears", 2, 2).id()
}

fn craw_wurm(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_creature(P0, "Craw Wurm", 6, 4).id()
}

fn thrasta(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Thrasta, Tempest's Roar", 7, 7)
        .as_legendary()
        .from_oracle_text_with_keywords(
            &["Trample", "Haste", "Trample over planeswalkers"],
            THRASTA,
        )
        .id()
}

fn jace_beleren(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .as_legendary()
        .id()
}

fn benalish_hero(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Benalish Hero", 1, 1)
        .from_oracle_text_with_keywords(&["Banding"], BENALISH_HERO)
        .id()
}

/// Pass priority until the engine raises a combat-damage assignment prompt, or stops at a window
/// that is not a priority window. Bounded so a stuck transition fails instead of looping.
fn pass_until_damage_prompt(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::AssignCombatDamage { .. } | WaitingFor::AssignBlockerDamage { .. } => {
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => return,
        }
    }
}

/// From P0's precombat main phase: declare `attacks` in `bands`, declare P1's `blocks`
/// (`(blocker, attacker)`), then pass priority until a combat-damage assignment prompt is open.
fn drive_to_damage_prompt(
    runner: &mut GameRunner,
    attacks: Vec<(ObjectId, AttackTarget)>,
    bands: Vec<Vec<ObjectId>>,
    blocks: Vec<(ObjectId, ObjectId)>,
) {
    declare_attacks(runner, attacks, bands);
    block_and_reach_damage_prompt(runner, blocks);
}

/// From P0's precombat main phase: declare `attacks` in `bands`.
fn declare_attacks(
    runner: &mut GameRunner,
    attacks: Vec<(ObjectId, AttackTarget)>,
    bands: Vec<Vec<ObjectId>>,
) {
    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers { attacks, bands })
        .expect("declare attackers");
}

/// After attackers are declared: declare P1's `blocks` (`(blocker, attacker)`), then pass priority
/// until a combat-damage assignment prompt is open.
fn block_and_reach_damage_prompt(runner: &mut GameRunner, blocks: Vec<(ObjectId, ObjectId)>) {
    // CR 508.2: the active player receives priority after attackers are declared.
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P1, .. }
        ),
        "P1 declares blockers, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DeclareBlockers {
            assignments: blocks,
        })
        .expect("declare blockers");
    pass_until_damage_prompt(runner);
}

/// Assert the open prompt is P0's division of `attacker`'s `total_damage` among `blockers`.
fn assert_attacker_prompt(
    runner: &GameRunner,
    attacker: ObjectId,
    total: u32,
    blockers: &[ObjectId],
) {
    let WaitingFor::AssignCombatDamage {
        player,
        attacker_id,
        total_damage,
        blockers: slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected an AssignCombatDamage prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "CR 510.1c: the attacker's controller divides");
    assert_eq!(*attacker_id, attacker);
    assert_eq!(*total_damage, total, "the attacker's combat damage");
    let slot_ids: Vec<ObjectId> = slots.iter().map(|slot| slot.blocker_id).collect();
    assert_eq!(slot_ids, blockers);
}

/// Assert the open prompt is P0's division of `blocker`'s `total_damage` among `attackers`.
fn assert_blocker_prompt(
    runner: &GameRunner,
    blocker: ObjectId,
    total: u32,
    attackers: &[ObjectId],
) {
    let WaitingFor::AssignBlockerDamage {
        player,
        blocker_id,
        total_damage,
        attackers: blocked,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected an AssignBlockerDamage prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        *player, P0,
        "CR 702.22k: the active player divides the blocker's damage"
    );
    assert_eq!(*blocker_id, blocker);
    assert_eq!(*total_damage, total, "the blocker's combat damage");
    assert_eq!(blocked, attackers);
}

/// Submit `action` and assert it is rejected with the state, including the open prompt, untouched.
fn assert_rejected_unchanged(runner: &mut GameRunner, action: GameAction) {
    let before = serde_json::to_value(runner.state()).unwrap();
    let prompt = runner.state().waiting_for.clone();
    let result = runner.act(action);
    assert!(
        matches!(result, Err(EngineError::InvalidAction(_))),
        "a malformed combat-damage division must be rejected, got {result:?}"
    );
    assert_eq!(
        runner.state().waiting_for,
        prompt,
        "the same prompt stays open"
    );
    assert_eq!(
        serde_json::to_value(runner.state()).unwrap(),
        before,
        "rejection must precede every pending-damage write"
    );
}

fn assign_attacker(
    assignments: Vec<(ObjectId, u32)>,
    trample_damage: u32,
    controller_damage: u32,
) -> GameAction {
    GameAction::AssignCombatDamage {
        mode: CombatDamageAssignmentMode::Normal,
        assignments,
        trample_damage,
        controller_damage,
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn marked(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// Pass out of the combat-damage step and assert combat ends cleanly at a priority window.
fn finish_combat(runner: &mut GameRunner) {
    runner.combat_damage();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "combat finishes at a priority window, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

/// A1 — CR 510.1e + CR 702.19b: War Mammoth (3 power, trample) blocked by Grizzly Bears. Four to
/// the Bears plus `u32::MAX` trample excess wraps to 3 without overflow checks; it must be
/// rejected, and the legal 2 + 1 split then completes combat.
#[test]
fn trample_excess_cannot_wrap_onto_the_attackers_power() {
    let mut scenario = board();
    let mammoth = scenario
        .add_creature(P0, "War Mammoth", 3, 3)
        .from_oracle_text_with_keywords(&["Trample"], WAR_MAMMOTH)
        .id();
    let bears = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    drive_to_damage_prompt(
        &mut runner,
        vec![(mammoth, AttackTarget::Player(P1))],
        vec![],
        vec![(bears, mammoth)],
    );
    assert_attacker_prompt(&runner, mammoth, 3, &[bears]);

    assert_rejected_unchanged(&mut runner, assign_attacker(vec![(bears, 4)], u32::MAX, 0));

    let life_before = runner.life(P1);
    runner
        .act(assign_attacker(vec![(bears, 2)], 1, 0))
        .expect("lethal to the Bears and 1 trample excess is legal");
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(life_before - runner.life(P1), 1);
    assert_eq!(zone(&runner, mammoth), Zone::Battlefield);
    assert_eq!(
        marked(&runner, mammoth),
        2,
        "the Bears' 2 damage is not lethal"
    );
    finish_combat(&mut runner);
}

/// A2 — CR 510.1c + CR 510.1e: Craw Wurm (6 power, no trample) blocked by two Grizzly Bears.
/// Portions 7 and `u32::MAX` wrap to 6; they must be rejected. A zero portion stays legal.
#[test]
fn blocker_portions_cannot_wrap_onto_a_non_tramplers_power() {
    let mut scenario = board();
    let wurm = craw_wurm(&mut scenario);
    let first = grizzly_bears(&mut scenario);
    let second = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    drive_to_damage_prompt(
        &mut runner,
        vec![(wurm, AttackTarget::Player(P1))],
        vec![],
        vec![(first, wurm), (second, wurm)],
    );
    assert_attacker_prompt(&runner, wurm, 6, &[first, second]);

    assert_rejected_unchanged(
        &mut runner,
        assign_attacker(vec![(first, 7), (second, u32::MAX)], 0, 0),
    );

    runner
        .act(assign_attacker(vec![(first, 6), (second, 0)], 0, 0))
        .expect("all 6 to one blocker and 0 to the other is a legal division");
    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert_eq!(marked(&runner, second), 0, "the zero portion deals nothing");
    // CR 704.5g: the two Bears deal 2 + 2 = 4 to Craw Wurm, lethal for its toughness of 4.
    assert_eq!(zone(&runner, wurm), Zone::Graveyard);
    finish_combat(&mut runner);
}

/// A3 — CR 702.19c + CR 510.1e: Thrasta (7 power, trample over planeswalkers) attacks Jace
/// Beleren (loyalty 3) and is blocked by Grizzly Bears. 2 + 6 + `u32::MAX` controller excess wraps
/// to 7; it must be rejected. The legal 2 / 3 / 2 split then kills the Bears and Jace and deals 2
/// to P1.
#[test]
fn planeswalker_controller_excess_cannot_wrap_onto_the_attackers_power() {
    let mut scenario = board();
    let thrasta = thrasta(&mut scenario);
    let jace = jace_beleren(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    drive_to_damage_prompt(
        &mut runner,
        vec![(thrasta, AttackTarget::Planeswalker(jace))],
        vec![],
        vec![(bears, thrasta)],
    );
    assert_attacker_prompt(&runner, thrasta, 7, &[bears]);

    assert_rejected_unchanged(&mut runner, assign_attacker(vec![(bears, 2)], 6, u32::MAX));

    let life_before = runner.life(P1);
    runner
        .act(assign_attacker(vec![(bears, 2)], 3, 2))
        .expect("lethal to the Bears and Jace, then 2 to Jace's controller, is legal");
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    // CR 120.3c + CR 704.5i: 3 damage removes Jace's 3 loyalty counters.
    assert_eq!(zone(&runner, jace), Zone::Graveyard);
    assert_eq!(life_before - runner.life(P1), 2);
    finish_combat(&mut runner);
}

/// A5 — CR 702.19e + CR 702.19b + CR 510.1e: Thrasta attacks Jace Beleren, P0's Lightning Bolt
/// removes Jace from combat, and Grizzly Bears blocks. With the planeswalker gone, the trample
/// excess and the controller excess both resolve to the defending player, so 2 to the Bears, 2
/// trample and 3 controller damage would be two portions to P1 and must be rejected. The
/// canonical 2 to the Bears and 5 controller damage then deals P1 one 5-damage portion.
#[test]
fn both_excess_fields_resolving_to_the_defender_after_the_planeswalker_leaves_is_rejected() {
    let mut scenario = board();
    let thrasta = thrasta(&mut scenario);
    let jace = jace_beleren(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let db = shared_card_db().expect("card database");
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    declare_attacks(
        &mut runner,
        vec![(thrasta, AttackTarget::Planeswalker(jace))],
        vec![],
    );
    let outcome = runner.cast(bolt).target_object(jace).resolve();
    // CR 120.3c + CR 704.5i + CR 506.4: 3 damage removes Jace's 3 loyalty counters, and leaving
    // the battlefield removes it from combat.
    assert_eq!(outcome.zone_of(jace), Zone::Graveyard, "the Bolt resolved");
    assert!(outcome.state().stack.is_empty());
    block_and_reach_damage_prompt(&mut runner, vec![(bears, thrasta)]);
    assert_attacker_prompt(&runner, thrasta, 7, &[bears]);

    assert_rejected_unchanged(&mut runner, assign_attacker(vec![(bears, 2)], 2, 3));

    let life_before = runner.life(P1);
    let result = runner
        .act(assign_attacker(vec![(bears, 2)], 0, 5))
        .expect("lethal to the Bears, then all 5 excess to the defending player, is legal");
    let thrasta_damage: Vec<(TargetRef, u32)> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: true,
                ..
            } if *source_id == thrasta => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        thrasta_damage
            .iter()
            .filter(|(target, _)| *target == TargetRef::Player(P1))
            .collect::<Vec<_>>(),
        vec![&(TargetRef::Player(P1), 5)],
        "one 5-damage portion to the defending player, got {thrasta_damage:?}"
    );
    assert_eq!(life_before - runner.life(P1), 5);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    finish_combat(&mut runner);
}

/// A4 — CR 510.1c + CR 510.1e: Craw Wurm blocked by two Grizzly Bears may not name the first
/// Bears twice, even though 3 + 3 equals its power.
#[test]
fn an_attacker_naming_a_blocker_twice_is_rejected() {
    let mut scenario = board();
    let wurm = craw_wurm(&mut scenario);
    let first = grizzly_bears(&mut scenario);
    let second = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    drive_to_damage_prompt(
        &mut runner,
        vec![(wurm, AttackTarget::Player(P1))],
        vec![],
        vec![(first, wurm), (second, wurm)],
    );
    assert_attacker_prompt(&runner, wurm, 6, &[first, second]);

    assert_rejected_unchanged(
        &mut runner,
        assign_attacker(vec![(first, 3), (first, 3)], 0, 0),
    );

    runner
        .act(assign_attacker(vec![(first, 3), (second, 3)], 0, 0))
        .expect("3 to each blocker is a legal division");
    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    // CR 704.5g: the two Bears deal 2 + 2 = 4 to Craw Wurm, lethal for its toughness of 4.
    assert_eq!(zone(&runner, wurm), Zone::Graveyard);
    finish_combat(&mut runner);
}

/// Two Benalish Heroes attack as a band; Grizzly Bears blocks one, so CR 702.22h makes it block
/// both, and CR 702.22k gives P0 the division of its 2 damage between them.
fn banded_heroes_blocked_by_bears() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = board();
    let first = benalish_hero(&mut scenario);
    let second = benalish_hero(&mut scenario);
    let bears = grizzly_bears(&mut scenario);
    let mut runner = scenario.build();
    drive_to_damage_prompt(
        &mut runner,
        vec![
            (first, AttackTarget::Player(P1)),
            (second, AttackTarget::Player(P1)),
        ],
        vec![vec![first, second]],
        vec![(bears, first)],
    );
    assert_blocker_prompt(&runner, bears, 2, &[first, second]);
    (runner, first, second, bears)
}

/// B1 — CR 702.22k + CR 510.1d + CR 510.1e: portions 3 and `u32::MAX` wrap to the Bears' 2
/// power; they must be rejected, and the legal 1 + 1 split then completes combat.
#[test]
fn a_banded_blockers_division_cannot_wrap_onto_its_power() {
    let (mut runner, first, second, bears) = banded_heroes_blocked_by_bears();

    assert_rejected_unchanged(
        &mut runner,
        GameAction::AssignBlockerDamage {
            assignments: vec![(first, 3), (second, u32::MAX)],
        },
    );

    runner
        .act(GameAction::AssignBlockerDamage {
            assignments: vec![(first, 1), (second, 1)],
        })
        .expect("1 to each blocked attacker is a legal division");
    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    // CR 704.5g: each Hero deals 1 to the Bears, 2 in all.
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    finish_combat(&mut runner);
}

/// B2 — CR 510.1d + CR 510.1e: the Bears' division may not name the first Hero twice, even though
/// 1 + 1 equals its power.
#[test]
fn a_banded_blockers_division_naming_an_attacker_twice_is_rejected() {
    let (mut runner, first, second, bears) = banded_heroes_blocked_by_bears();

    assert_rejected_unchanged(
        &mut runner,
        GameAction::AssignBlockerDamage {
            assignments: vec![(first, 1), (first, 1)],
        },
    );

    runner
        .act(GameAction::AssignBlockerDamage {
            assignments: vec![(first, 2)],
        })
        .expect("all 2 to one blocked attacker is a legal division");
    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert_eq!(marked(&runner, second), 0);
    // CR 704.5g: each Hero deals 1 to the Bears, 2 in all.
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    finish_combat(&mut runner);
}
