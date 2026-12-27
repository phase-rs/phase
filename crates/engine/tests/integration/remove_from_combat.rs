use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HEAD_OF_SECURITY: &str = "Weapons Hot — Attacking nontoken creatures you control get +1/+0.
Confine to Quarters — {2}: Remove all attacking creatures from combat. Activate only once.";

fn setup() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn settled(runner: &GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

fn activate(runner: &mut GameRunner, source_id: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
}

fn resolve_activation(runner: &mut GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    settled(runner);
}

fn save(runner: &mut GameRunner, source: ObjectId) {
    activate(runner, source);
    // CR 602.1a + CR 701.21a: sacrifice is paid before resolution.
    assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
    resolve_activation(runner);
}

fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).unwrap();
    runner.advance_until_stack_empty();
    settled(runner);
}

fn advance(runner: &mut GameRunner, phase: Phase) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..40 {
        if runner.state().phase == phase {
            return events;
        }
        let result = match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => runner.declare_attackers(&[]),
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(&[]),
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            prompt => panic!("unexpected combat prompt {prompt:?}"),
        };
        events.extend(result.unwrap().events);
    }
    panic!("did not reach {phase:?}");
}

// CR 500.8: finish this combat and the one inserted immediately after it.
fn finish_two_combats(runner: &mut GameRunner) {
    advance(runner, Phase::PostCombatMain);
    settled(runner);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        2
    );
}

#[test]
fn save_point_removes_attackers_and_blocker_then_adds_one_combat() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario.add_real_card(P0, "Save Point", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db);
    let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    attack(&mut runner, &[bear, angel]);
    advance(&mut runner, Phase::DeclareBlockers);
    runner.declare_blockers(&[(blocker, bear)]).unwrap();
    let combat = runner.state().combat.as_ref().unwrap();
    assert_eq!(combat.attackers.len(), 2);
    assert_eq!(combat.blocker_to_attacker[&blocker], vec![bear]);
    // CR 508.1f + CR 702.20b: only the attacker without vigilance taps.
    assert!(runner.state().objects[&bear].tapped);
    assert!(!runner.state().objects[&angel].tapped);

    save(&mut runner, source);
    let combat = runner.state().combat.as_ref().unwrap();
    assert!(combat.attackers.is_empty());
    assert!(combat.blocker_to_attacker.is_empty());
    assert!(combat.blocker_assignments.is_empty());
    assert!(!runner.state().objects[&bear].tapped);

    // CR 508.8 + CR 510.1: the damage step still happens with nobody to assign damage.
    let events = advance(&mut runner, Phase::CombatDamage);
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
    assert_eq!(runner.state().players[1].life, 20);
    finish_two_combats(&mut runner);
}

#[test]
fn save_point_leaves_the_angel_that_entered_attacking_tapped() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario.add_real_card(P0, "Save Point", Zone::Battlefield, db);
    let geist = scenario.add_real_card(P0, "Geist of Saint Traft", Zone::Battlefield, db);
    let mut runner = scenario.build();
    attack(&mut runner, &[geist]);
    let attackers = &runner.state().combat.as_ref().unwrap().attackers;
    assert_eq!(attackers.len(), 2);
    let angel = attackers
        .iter()
        .find(|a| a.object_id != geist)
        .unwrap()
        .object_id;
    assert!(runner.state().objects[&angel].is_token);
    assert!(runner.state().objects[&angel].tapped);
    assert!(runner.state().objects[&geist].tapped);
    save(&mut runner, source);
    // CR 508.4: the Angel was attacking but never attacked.
    assert!(runner.state().combat.as_ref().unwrap().attackers.is_empty());
    assert!(!runner.state().objects[&geist].tapped);
    assert_eq!(runner.state().objects[&angel].zone, Zone::Battlefield);
    assert!(runner.state().objects[&angel].tapped);
}

#[test]
fn save_point_untaps_an_earlier_attacker_but_not_a_nonattacker() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario.add_real_card(P0, "Save Point", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let idle = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 4],
    );
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&idle).unwrap().tapped = true;
    runner.cast(assault).resolve();
    settled(&runner);
    attack(&mut runner, &[bear]);
    advance(&mut runner, Phase::BeginCombat);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        2
    );
    assert!(runner.state().objects[&bear].tapped);
    assert!(runner.state().objects[&idle].tapped);
    save(&mut runner, source);
    assert!(!runner.state().objects[&bear].tapped);
    assert!(runner.state().objects[&idle].tapped);
}

#[test]
fn save_point_needs_no_creatures() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario.add_real_card(P0, "Save Point", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    save(&mut runner, source);
    finish_two_combats(&mut runner);
}

// The engine has no Rank card type, so the printed abilities are put on an
// enchantment.
#[test]
fn head_of_security_removes_attackers_and_leaves_the_blocker_blocking() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario
        .add_enchantment_from_oracle(P0, "Head of Security (Rank)", HEAD_OF_SECURITY)
        .id();
    let [blocked, unblocked] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    attack(&mut runner, &[blocked, unblocked]);
    advance(&mut runner, Phase::DeclareBlockers);
    runner.declare_blockers(&[(blocker, blocked)]).unwrap();
    let combat = runner.state().combat.as_ref().unwrap();
    assert_eq!(combat.attackers.len(), 2);
    assert_eq!(combat.blocker_to_attacker[&blocker], vec![blocked]);

    activate(&mut runner, source);
    resolve_activation(&mut runner);
    let combat = runner.state().combat.as_ref().unwrap();
    assert!(combat.attackers.is_empty());
    // CR 509.1g: the blocker stays a blocking creature, now blocking nothing.
    assert!(combat.blocker_to_attacker[&blocker].is_empty());
    // CR 506.4: leaving combat doesn't untap a creature.
    assert!(runner.state().objects[&blocked].tapped);
    assert!(runner.state().objects[&unblocked].tapped);
}

#[test]
fn reconnaissance_selects_only_one_attacker() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = setup();
    let source = scenario.add_real_card(P0, "Reconnaissance", Zone::Battlefield, db);
    let [chosen, other, idle] =
        [(); 3].map(|()| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let mut runner = scenario.build();
    attack(&mut runner, &[chosen, other]);
    assert!(runner.state().objects[&chosen].tapped);
    activate(&mut runner, source);
    // CR 602.2b + CR 601.2c: announce exactly one attacking creature.
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected an attacker choice");
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    let legal = &selection.current_legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&TargetRef::Object(chosen)));
    assert!(legal.contains(&TargetRef::Object(other)));
    assert!(!legal.contains(&TargetRef::Object(idle)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .unwrap();
    resolve_activation(&mut runner);
    let attackers = &runner.state().combat.as_ref().unwrap().attackers;
    assert_eq!(attackers.len(), 1);
    assert_eq!(attackers[0].object_id, other);
    assert!(!runner.state().objects[&chosen].tapped);
    assert!(runner.state().objects[&other].tapped);
}
