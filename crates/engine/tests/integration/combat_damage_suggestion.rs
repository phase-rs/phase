//! CR 510.1c + CR 702.19b: `DerivedViews::combat_damage_suggestion` — the engine's lethal-first
//! default for an open `WaitingFor::AssignCombatDamage` prompt. Every row reaches the prompt
//! through real combat, pins the published split, submits it verbatim and checks where the
//! damage lands, so the suggestion and the validator cannot drift apart. The AI rows pin the
//! candidate list against hard-coded actions.

use engine::ai_support::candidate_actions;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::engine::{apply, EngineError};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CombatDamageAssignmentMode, CombatDamageSplit, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const THRASTA: &str = "Thrasta, Tempest's Roar";

fn scenario(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(player, name, zone, shared_card_db().expect("card database"))
}

fn permanent(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    card(scenario, player, name, Zone::Battlefield)
}

fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { player, .. } => {
                assert_eq!(*player, P0);
                runner
                    .declare_attackers(attacks)
                    .expect("declare attackers");
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected declare attackers, got {other:?}"),
        }
    }
    panic!("declare attackers was never reached");
}

fn block(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { player, .. } => {
                assert_eq!(*player, P1);
                runner.declare_blockers(blocks).expect("declare blockers");
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected declare blockers, got {other:?}"),
        }
    }
    panic!("declare blockers was never reached");
}

fn chooser(runner: &mut GameRunner, attacker: ObjectId) -> PlayerId {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::AssignCombatDamage {
                player,
                attacker_id,
                ..
            } => {
                assert_eq!(*attacker_id, attacker);
                return *player;
            }
            WaitingFor::DeclareBlockers { player, .. } if *player == P2 => {
                runner
                    .declare_blockers(&[])
                    .expect("P2 declares no blockers");
            }
            WaitingFor::Priority { .. } if runner.state().phase != Phase::CombatDamage => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass to combat damage");
            }
            other => panic!("expected combat damage assignment, got {other:?}"),
        }
    }
    panic!("combat damage assignment was never reached");
}

fn damage_action(assignments: Vec<(ObjectId, u32)>, trample: u32, controller: u32) -> GameAction {
    GameAction::AssignCombatDamage {
        mode: CombatDamageAssignmentMode::Normal,
        assignments,
        trample_damage: trample,
        controller_damage: controller,
    }
}

fn suggested_action(split: CombatDamageSplit) -> GameAction {
    damage_action(
        split.assignments,
        split.trample_damage,
        split.controller_damage,
    )
}

fn candidates(runner: &GameRunner) -> Vec<GameAction> {
    candidate_actions(runner.state())
        .into_iter()
        .map(|candidate| candidate.action)
        .collect()
}

fn wire(runner: &GameRunner, viewer: PlayerId) -> serde_json::Value {
    serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(viewer)))
        .expect("serialize viewer snapshot")
}

/// The combat damage packets `attacker` dealt in `events`.
fn combat_packets(events: &[GameEvent], attacker: ObjectId) -> Vec<(TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: true,
                ..
            } if *source_id == attacker => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

fn submit(
    runner: &mut GameRunner,
    player: PlayerId,
    attacker: ObjectId,
    expected: GameAction,
    expected_damage: &[(TargetRef, u32)],
) {
    let suggestion = derive_views(runner.state(), Some(player))
        .combat_damage_suggestion
        .expect("prompt offers a suggestion");
    let WaitingFor::AssignCombatDamage {
        player: prompt_player,
        total_damage,
        blockers,
        trample,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("suggestion must accompany an assignment prompt");
    };
    assert_eq!(*prompt_player, player);
    let expected_total = if blockers.is_empty() && trample.is_none() {
        0
    } else {
        *total_damage
    };
    assert_eq!(
        suggestion
            .assignments
            .iter()
            .map(|(_, amount)| amount)
            .sum::<u32>()
            + suggestion.trample_damage
            + suggestion.controller_damage,
        expected_total,
    );
    let action = suggested_action(suggestion);
    assert_eq!(action, expected);

    let result = apply(runner.state_mut(), player, action).expect("validator accepts suggestion");
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::AssignCombatDamage { .. }
    ));
    let damage = combat_packets(&result.events, attacker);
    assert_eq!(
        damage.len(),
        expected_damage.len(),
        "combat damage packets: {damage:?}"
    );
    for packet in expected_damage {
        assert!(damage.contains(packet), "missing {packet:?} in {damage:?}");
    }
}

fn cast_removal(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let outcome = runner.cast(spell).target_object(target).resolve();
    assert_eq!(
        outcome.zone_of(target),
        Zone::Graveyard,
        "the removal resolved"
    );
    assert!(outcome.state().stack.is_empty());
}

fn siege_in_hand(scenario: &mut GameScenario, caster: PlayerId) -> ObjectId {
    permanent(scenario, caster, "Island");
    permanent(scenario, caster, "Mountain");
    card(scenario, caster, "Invasion of Kaladesh", Zone::Hand)
}

fn cast_siege(runner: &mut GameRunner, battle: ObjectId, caster: PlayerId) {
    let outcome = runner.cast(battle).resolve();
    let choice = P1.0.to_string();
    let WaitingFor::NamedChoice {
        player, options, ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected Siege protector choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, caster);
    assert!(options.contains(&choice));
    runner
        .act(GameAction::ChooseOption { choice })
        .expect("choose P1 as Siege protector");

    let object = &runner.state().objects[&battle];
    assert_eq!(object.protector(), Some(P1));
    assert_eq!(object.zone, Zone::Battlefield);
}

// Row 1. Siege Behemoth also gives the trampler a second, ordered AI candidate.
#[test]
fn ordinary_trample_offers_lethal_first_on_the_wire() {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    let behemoth = permanent(&mut scenario, P0, "Siege Behemoth");
    let a = permanent(&mut scenario, P1, "Llanowar Elves");
    let b = permanent(&mut scenario, P1, "Llanowar Elves");
    let mut runner = scenario.build();
    attack(
        &mut runner,
        &[
            (attacker, AttackTarget::Player(P1)),
            (behemoth, AttackTarget::Player(P1)),
        ],
    );
    block(&mut runner, &[(a, attacker), (b, attacker)]);
    let player = chooser(&mut runner, attacker);
    let expected = damage_action(vec![(a, 1), (b, 1)], 2, 0);
    assert_eq!(
        candidates(&runner),
        vec![
            expected.clone(),
            GameAction::AssignCombatDamage {
                mode: CombatDamageAssignmentMode::AsThoughUnblocked,
                assignments: vec![],
                trample_damage: 0,
                controller_damage: 0,
            }
        ]
    );
    let snapshot = serde_json::json!({
        "assignments": [[a.0, 1], [b.0, 1]], "trample_damage": 2, "controller_damage": 0,
    });
    for viewer in [P0, P1] {
        assert_eq!(
            wire(&runner, viewer)["derived"]["combat_damage_suggestion"],
            snapshot
        );
    }
    submit(
        &mut runner,
        player,
        attacker,
        expected,
        &[
            (TargetRef::Object(a), 1),
            (TargetRef::Object(b), 1),
            (TargetRef::Player(P1), 2),
        ],
    );
}

// Row 2.
#[test]
fn insufficient_damage_stays_with_the_blockers() {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Argothian Swine");
    let a = permanent(&mut scenario, P1, "Wall of Wood");
    let b = permanent(&mut scenario, P1, "Wall of Wood");
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    block(&mut runner, &[(a, attacker), (b, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(a, 3), (b, 0)], 0, 0),
        &[(TargetRef::Object(a), 3)],
    );
}

// Row 3.
#[test]
fn deathtouch_makes_one_damage_lethal_per_blocker() {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    permanent(&mut scenario, P0, "Ohran Frostfang");
    let a = permanent(&mut scenario, P1, "Wall of Wood");
    let b = permanent(&mut scenario, P1, "Wall of Wood");
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    block(&mut runner, &[(a, attacker), (b, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(a, 1), (b, 1)], 2, 0),
        &[
            (TargetRef::Object(a), 1),
            (TargetRef::Object(b), 1),
            (TargetRef::Player(P1), 2),
        ],
    );
}

// Row 4.
#[test]
fn earlier_assignment_can_cover_all_of_a_blockers_lethal_minimum() {
    let mut scenario = scenario(2);
    let earlier = permanent(&mut scenario, P0, "Stampeding Rhino");
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    let brigade = permanent(&mut scenario, P1, "Foriysian Brigade");
    let mut runner = scenario.build();
    attack(
        &mut runner,
        &[
            (earlier, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P1)),
        ],
    );
    block(&mut runner, &[(brigade, earlier), (brigade, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(brigade, 0)], 4, 0),
        &[(TargetRef::Player(P1), 4)],
    );
    assert_eq!(runner.state().objects[&brigade].zone, Zone::Graveyard);
}

// Rows 5 and 9.
fn no_trample(banding_blocker: &str, chooser_player: PlayerId) {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Siege Behemoth");
    let a = permanent(&mut scenario, P1, banding_blocker);
    let b = permanent(&mut scenario, P1, "Wall of Wood");
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    block(&mut runner, &[(a, attacker), (b, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), chooser_player);
    let expected = damage_action(vec![(a, 3), (b, 4)], 0, 0);
    assert_eq!(
        candidates(&runner),
        vec![
            expected.clone(),
            GameAction::AssignCombatDamage {
                mode: CombatDamageAssignmentMode::AsThoughUnblocked,
                assignments: vec![],
                trample_damage: 0,
                controller_damage: 0,
            }
        ]
    );
    submit(
        &mut runner,
        chooser_player,
        attacker,
        expected,
        &[(TargetRef::Object(a), 3), (TargetRef::Object(b), 4)],
    );
}

#[test]
fn no_trample_puts_remaining_damage_on_the_last_blocker() {
    no_trample("Wall of Wood", P0);
}

#[test]
fn defender_submits_the_suggestion_when_a_blocker_has_banding() {
    no_trample("Shield Bearer", P1);
}

enum PlaneswalkerCase {
    Live,
    LoyaltyCovered,
    Removed,
}

// Rows 6 and 7.
fn trample_over_planeswalker(case: PlaneswalkerCase) {
    let mut scenario = scenario(2);
    let earlier = matches!(case, PlaneswalkerCase::LoyaltyCovered)
        .then(|| permanent(&mut scenario, P0, "Hill Giant"));
    let attacker = permanent(&mut scenario, P0, THRASTA);
    let blocker = permanent(&mut scenario, P1, "Grizzly Bears");
    let jace = permanent(&mut scenario, P1, "Jace Beleren");
    let bolt = matches!(case, PlaneswalkerCase::Removed).then(|| {
        permanent(&mut scenario, P0, "Mountain");
        card(&mut scenario, P0, "Lightning Bolt", Zone::Hand)
    });
    let mut runner = scenario.build();
    let target = AttackTarget::Planeswalker(jace);
    let attacks = earlier
        .into_iter()
        .chain([attacker])
        .map(|id| (id, target))
        .collect::<Vec<_>>();
    attack(&mut runner, &attacks);
    if let Some(bolt) = bolt {
        cast_removal(&mut runner, bolt, jace);
    }
    block(&mut runner, &[(blocker, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    let mut damage = vec![(TargetRef::Object(blocker), 2)];
    let (to_walker, to_controller) = match case {
        PlaneswalkerCase::Live => (3, 2),
        PlaneswalkerCase::LoyaltyCovered | PlaneswalkerCase::Removed => (0, 5),
    };
    if to_walker > 0 {
        damage.push((TargetRef::Object(jace), to_walker));
    }
    damage.push((TargetRef::Player(P1), to_controller));
    let expected = damage_action(vec![(blocker, 2)], to_walker, to_controller);
    assert_eq!(candidates(&runner), vec![expected.clone()]);
    submit(&mut runner, P0, attacker, expected, &damage);
    assert_eq!(runner.state().objects[&jace].zone, Zone::Graveyard);
}

#[test]
fn trample_over_planeswalker_assigns_loyalty_before_controller_damage() {
    trample_over_planeswalker(PlaneswalkerCase::Live);
}

#[test]
fn already_committed_damage_can_cover_all_loyalty() {
    trample_over_planeswalker(PlaneswalkerCase::LoyaltyCovered);
}

#[test]
fn trample_over_departed_planeswalker_reaches_original_defender() {
    trample_over_planeswalker(PlaneswalkerCase::Removed);
}

enum RemovalRecipient {
    Planeswalker,
    Siege,
}

// Row 8.
fn ordinary_trample_after_removal(case: RemovalRecipient) {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    let a = permanent(&mut scenario, P1, "Llanowar Elves");
    let b = permanent(&mut scenario, P1, "Darksteel Myr");
    let recipient = match case {
        RemovalRecipient::Planeswalker => permanent(&mut scenario, P1, "Jace Beleren"),
        RemovalRecipient::Siege => siege_in_hand(&mut scenario, P0),
    };
    for _ in 0..3 {
        permanent(&mut scenario, P0, "Forest");
    }
    let removal = card(&mut scenario, P0, "Beast Within", Zone::Hand);
    let mut runner = scenario.build();
    let target = match case {
        RemovalRecipient::Planeswalker => AttackTarget::Planeswalker(recipient),
        RemovalRecipient::Siege => {
            cast_siege(&mut runner, recipient, P0);
            AttackTarget::Battle(recipient)
        }
    };
    attack(&mut runner, &[(attacker, target)]);
    cast_removal(&mut runner, removal, recipient);
    block(&mut runner, &[(a, attacker), (b, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(a, 1), (b, 3)], 0, 0),
        &[(TargetRef::Object(a), 1), (TargetRef::Object(b), 3)],
    );
}

#[test]
fn ordinary_trample_after_planeswalker_removal_stays_on_blockers() {
    ordinary_trample_after_removal(RemovalRecipient::Planeswalker);
}

#[test]
fn ordinary_trample_after_battle_removal_stays_on_blockers() {
    ordinary_trample_after_removal(RemovalRecipient::Siege);
}

// Row 10.
#[test]
fn no_blockers_and_no_trample_offers_an_empty_normal_split() {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Lone Wolf");
    let blocker = permanent(&mut scenario, P1, "Grizzly Bears");
    permanent(&mut scenario, P0, "Mountain");
    let bolt = card(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    block(&mut runner, &[(blocker, attacker)]);
    cast_removal(&mut runner, bolt, blocker);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(&mut runner, P0, attacker, damage_action(vec![], 0, 0), &[]);
}

// Row 11. P1 protects the Siege, so their blocker survives the Siege owner's concession.
#[test]
fn concession_changes_suggestion_without_replacing_the_prompt() {
    let mut scenario = scenario(3);
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    let blocker = permanent(&mut scenario, P1, "Grizzly Bears");
    // Leyline lets P2 cast their Siege during P0's precombat main phase.
    permanent(&mut scenario, P2, "Leyline of Anticipation");
    let siege = siege_in_hand(&mut scenario, P2);
    let mut runner = scenario.build();
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass to P2");
    }
    cast_siege(&mut runner, siege, P2);
    attack(&mut runner, &[(attacker, AttackTarget::Battle(siege))]);
    block(&mut runner, &[(blocker, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    let prompt = serde_json::to_value(&runner.state().waiting_for).expect("prompt serializes");
    let before = wire(&runner, P0);
    let old: CombatDamageSplit =
        serde_json::from_value(before["derived"]["combat_damage_suggestion"].clone())
            .expect("initial wire suggestion");
    assert_eq!(
        old,
        CombatDamageSplit {
            assignments: vec![(blocker, 2)],
            trample_damage: 2,
            controller_damage: 0
        }
    );

    apply(
        runner.state_mut(),
        P2,
        GameAction::Concede { player_id: P2 },
    )
    .expect("P2 concedes");
    assert_eq!(
        serde_json::to_value(&runner.state().waiting_for).expect("prompt serializes"),
        prompt
    );
    let after = wire(&runner, P0);
    assert_eq!(
        after["derived"]["combat_damage_suggestion"],
        serde_json::json!({
            "assignments": [[blocker.0, 4]], "trample_damage": 0, "controller_damage": 0,
        })
    );
    let mut stale = runner.state().clone();
    let rejection =
        apply(&mut stale, P0, suggested_action(old)).expect_err("old excess has no recipient");
    assert!(rejection
        .to_string()
        .contains("No current recipient for combat damage excess"));
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(blocker, 4)], 0, 0),
        &[(TargetRef::Object(blocker), 4)],
    );
}

// Row 12.
#[test]
fn suggestion_is_absent_outside_damage_assignment() {
    let mut scenario = scenario(2);
    let attacker = permanent(&mut scenario, P0, "Stampeding Rhino");
    let blocker = permanent(&mut scenario, P1, "Grizzly Bears");
    let mut runner = scenario.build();
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    assert!(derive_views(runner.state(), Some(P1))
        .combat_damage_suggestion
        .is_none());
    assert!(wire(&runner, P1)["derived"]
        .get("combat_damage_suggestion")
        .is_none());
    block(&mut runner, &[(blocker, attacker)]);
    assert_eq!(chooser(&mut runner, attacker), P0);
    submit(
        &mut runner,
        P0,
        attacker,
        damage_action(vec![(blocker, 2)], 2, 0),
        &[(TargetRef::Object(blocker), 2), (TargetRef::Player(P1), 2)],
    );
    assert!(derive_views(runner.state(), Some(P1))
        .combat_damage_suggestion
        .is_none());
    assert!(wire(&runner, P1)["derived"]
        .get("combat_damage_suggestion")
        .is_none());
}

// Rows 13–21: trample over planeswalkers with no blocking creature (CR 702.19c/d/e/f, #11644).

/// Thrasta attacks Jace Beleren (loyalty 3); P1 has no creature that could block it.
fn unblocked_thrasta_at_jace() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let jace = permanent(&mut scenario, P1, "Jace Beleren");
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Planeswalker(jace))]);
    (runner, thrasta, jace)
}

/// CR 702.19c: the open prompt is the no-blocker split of `total` damage over a live loyalty
/// threshold of `loyalty`, and the AI's one candidate is loyalty first, then the controller.
fn assert_no_blocker_split_prompt(runner: &GameRunner, total: u32, loyalty: u32) {
    let WaitingFor::AssignCombatDamage {
        total_damage,
        blockers,
        pw_loyalty,
        pw_controller,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected an assignment prompt");
    };
    assert_eq!(*total_damage, total);
    assert!(blockers.is_empty(), "no blocking creature: {blockers:?}");
    assert_eq!(*pw_loyalty, Some(loyalty));
    assert_eq!(*pw_controller, Some(P1));
    assert_eq!(
        candidates(runner),
        vec![damage_action(vec![], loyalty, total - loyalty)]
    );
}

/// Drives combat damage on a board with one legal assignment and returns the attacker's
/// combat damage packets, which prove the damage was dealt rather than skipped.
fn deal_without_prompt(runner: &mut GameRunner, attacker: ObjectId) -> Vec<(TargetRef, u32)> {
    let outcome = runner.combat_damage();
    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::AssignCombatDamage { .. }
        ),
        "a single legal assignment must not prompt"
    );
    combat_packets(outcome.events(), attacker)
}

// Row 13. CR 702.19c + CR 510.1b: unblocked Thrasta (7) at Jace (3) may send the 4 excess to P1.
#[test]
fn unblocked_trample_over_planeswalkers_offers_the_controller_split() {
    let (mut runner, thrasta, jace) = unblocked_thrasta_at_jace();
    assert_eq!(chooser(&mut runner, thrasta), P0);
    assert_no_blocker_split_prompt(&runner, 7, 3);
    submit(
        &mut runner,
        P0,
        thrasta,
        damage_action(vec![], 3, 4),
        &[(TargetRef::Object(jace), 3), (TargetRef::Player(P1), 4)],
    );
    assert_eq!(runner.state().objects[&jace].zone, Zone::Graveyard);
}

// Row 14. CR 702.19c: excess "may" go to the controller, so keeping all of it on the
// planeswalker is legal, while spilling before its loyalty is covered is not.
#[test]
fn unblocked_trample_over_planeswalkers_may_keep_all_damage_on_the_planeswalker() {
    let (mut runner, thrasta, jace) = unblocked_thrasta_at_jace();
    assert_eq!(chooser(&mut runner, thrasta), P0);
    assert!(matches!(
        apply(runner.state_mut(), P0, damage_action(vec![], 2, 5)),
        Err(EngineError::InvalidAction(_))
    ));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AssignCombatDamage { .. }
    ));
    let result = apply(runner.state_mut(), P0, damage_action(vec![], 7, 0))
        .expect("all damage to the planeswalker is legal");
    assert_eq!(
        combat_packets(&result.events, thrasta),
        vec![(TargetRef::Object(jace), 7)]
    );
    assert_eq!(runner.life(P1), 20);
}

// Row 15. Thrasta ruling (2021-06-18): Bear Cub's damage to the same planeswalker counts toward
// its loyalty, so 5 goes to Kiora and 2 to its controller.
// CR 510.1e (partial): Bear Cub is declared first so its damage is committed before Thrasta's
// prompt; tracked by Command Zone #285.
#[test]
fn damage_already_assigned_to_the_planeswalker_lowers_the_loyalty_threshold() {
    let mut scenario = scenario(2);
    let bear_cub = permanent(&mut scenario, P0, "Bear Cub");
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let kiora = permanent(&mut scenario, P1, "Kiora, Behemoth Beckoner");
    let mut runner = scenario.build();
    let target = AttackTarget::Planeswalker(kiora);
    attack(&mut runner, &[(bear_cub, target), (thrasta, target)]);
    assert_eq!(chooser(&mut runner, thrasta), P0);
    assert_no_blocker_split_prompt(&runner, 7, 5);
    submit(
        &mut runner,
        P0,
        thrasta,
        damage_action(vec![], 5, 2),
        &[(TargetRef::Object(kiora), 5), (TargetRef::Player(P1), 2)],
    );
    assert_eq!(runner.state().objects[&kiora].zone, Zone::Graveyard);
}

// Row 16. CR 702.19c: power equal to loyalty leaves no excess, so there is no choice.
#[test]
fn trample_over_planeswalkers_without_excess_assigns_automatically() {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let kiora = permanent(&mut scenario, P1, "Kiora, Behemoth Beckoner");
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Planeswalker(kiora))]);
    assert_eq!(
        deal_without_prompt(&mut runner, thrasta),
        vec![(TargetRef::Object(kiora), 7)]
    );
    assert_eq!(runner.life(P1), 20);
}

// Row 17. CR 702.19f: ordinary trample never sends damage to the planeswalker's controller.
#[test]
fn ordinary_trample_unblocked_at_a_planeswalker_stays_on_it() {
    let mut scenario = scenario(2);
    let dreadmaw = permanent(&mut scenario, P0, "Colossal Dreadmaw");
    let jace = permanent(&mut scenario, P1, "Jace Beleren");
    let mut runner = scenario.build();
    attack(&mut runner, &[(dreadmaw, AttackTarget::Planeswalker(jace))]);
    assert_eq!(
        deal_without_prompt(&mut runner, dreadmaw),
        vec![(TargetRef::Object(jace), 6)]
    );
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().objects[&jace].zone, Zone::Graveyard);
}

// Row 18. CR 702.19e + CR 506.4: the planeswalker left combat, so all damage goes to the
// defending player with no choice.
#[test]
fn unblocked_trample_over_departed_planeswalker_hits_the_defending_player() {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let jace = permanent(&mut scenario, P1, "Jace Beleren");
    permanent(&mut scenario, P0, "Mountain");
    let bolt = card(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Planeswalker(jace))]);
    cast_removal(&mut runner, bolt, jace);
    assert_eq!(
        deal_without_prompt(&mut runner, thrasta),
        vec![(TargetRef::Player(P1), 7)]
    );
    assert_eq!(runner.life(P1), 13);
}

// Row 19. CR 510.1b: attacking a player, there is no planeswalker loyalty to split around.
#[test]
fn unblocked_trample_over_planeswalkers_attacking_a_player_has_no_choice() {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Player(P1))]);
    assert_eq!(
        deal_without_prompt(&mut runner, thrasta),
        vec![(TargetRef::Player(P1), 7)]
    );
    assert_eq!(runner.life(P1), 13);
}

// Row 20. CR 702.19d + CR 702.19c: blocked with its only blocker gone, Thrasta assigns as though
// the blocker had been assigned lethal damage, so the same split is offered.
#[test]
fn blocked_trample_over_planeswalkers_with_no_blockers_left_offers_the_split() {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let jace = permanent(&mut scenario, P1, "Jace Beleren");
    permanent(&mut scenario, P0, "Mountain");
    let bolt = card(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Planeswalker(jace))]);
    block(&mut runner, &[(bears, thrasta)]);
    cast_removal(&mut runner, bolt, bears);
    assert_eq!(chooser(&mut runner, thrasta), P0);
    assert_no_blocker_split_prompt(&runner, 7, 3);
    submit(
        &mut runner,
        P0,
        thrasta,
        damage_action(vec![], 3, 4),
        &[(TargetRef::Object(jace), 3), (TargetRef::Player(P1), 4)],
    );
}

// Row 21. Thrasta ruling (2021-06-18): a planeswalker that is also a creature uses its loyalty,
// not its toughness. Mycosynth Lattice + March of the Machines make Karn Liberated a 7/7
// artifact creature with loyalty 6, so only a loyalty threshold leaves Thrasta (7) any excess.
// No lands: they would be 0/0 artifact creatures.
#[test]
fn creature_planeswalker_threshold_is_its_loyalty_not_its_toughness() {
    let mut scenario = scenario(2);
    let thrasta = permanent(&mut scenario, P0, THRASTA);
    permanent(&mut scenario, P0, "Mycosynth Lattice");
    permanent(&mut scenario, P0, "March of the Machines");
    let karn = permanent(&mut scenario, P1, "Karn Liberated");
    let mut runner = scenario.build();
    attack(&mut runner, &[(thrasta, AttackTarget::Planeswalker(karn))]);
    let walker = &runner.state().objects[&karn];
    assert!(walker.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(
        (
            walker.toughness(Reader::Outside),
            walker.loyalty(Reader::Outside)
        ),
        (Some(7), Some(6))
    );
    block(&mut runner, &[]);
    assert_eq!(chooser(&mut runner, thrasta), P0);
    assert_no_blocker_split_prompt(&runner, 7, 6);
    submit(
        &mut runner,
        P0,
        thrasta,
        damage_action(vec![], 6, 1),
        &[(TargetRef::Object(karn), 6), (TargetRef::Player(P1), 1)],
    );
    assert_eq!(runner.state().objects[&karn].zone, Zone::Graveyard);
}
