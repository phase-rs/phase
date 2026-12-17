//! Regression for issue #3883: Kari Zev, Skyship Raider must create a Ragavan
//! token tapped and attacking when she attacks.
//!
//! https://github.com/phase-rs/phase/issues/3883

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{AttackTargetChoicePurpose, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::AttackTarget;
use super::support::shared_card_db;

const KARI_ZEV_ORACLE: &str = "First strike, menace\n\
    Whenever Kari Zev attacks, create Ragavan, a legendary 2/1 red Monkey creature token. \
    Ragavan enters tapped and attacking. Exile that token at end of combat.";

fn ragavan_tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.controller == P0
                && o.zone == Zone::Battlefield
                && o.is_token
                && o.name.eq_ignore_ascii_case("Ragavan")
        })
        .map(|o| o.id)
        .collect()
}

fn resolve_attack_trigger(runner: &mut GameRunner) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                runner
                    .act(GameAction::OrderTriggers { order: vec![] })
                    .expect("order triggers");
            }
            other => panic!("unexpected waiting state during Kari Zev trigger: {other:?}"),
        }
    }
    panic!("Kari Zev trigger did not resolve");
}

#[test]
fn kari_zev_attack_creates_ragavan_tapped_and_attacking() {
    let runner = kari_attack(GameScenario::new());
    let tokens = ragavan_tokens(&runner);
    assert_eq!(
        tokens.len(),
        1,
        "Kari Zev must create exactly one Ragavan token"
    );

    assert_ragavan_attack(&runner, tokens[0], AttackTarget::Player(P1), P1);
}

/// Regression for the Discord follow-up on #3883: if the Ragavan token is
/// blocked and killed in combat, resolving the delayed "exile that token at
/// end of combat" trigger must not crash. The token ceases to exist (CR
/// 704.5d) as a state-based action before the delayed trigger fires, so by
/// the time `ChangeZone` runs, `state.objects` no longer has an entry for it.
#[test]
fn kari_zev_ragavan_dying_in_combat_does_not_crash_delayed_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let kari = scenario
        .add_creature_from_oracle(P0, "Kari Zev, Skyship Raider", 1, 3, KARI_ZEV_ORACLE)
        .id();
    let db = shared_card_db().expect("integration card fixture");
    let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);

    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(kari, AttackTarget::Player(P1))])
        .expect("declare Kari Zev attacking P1");

    resolve_attack_trigger(&mut runner);

    let tokens = ragavan_tokens(&runner);
    assert_eq!(
        tokens.len(),
        1,
        "Kari Zev must create exactly one Ragavan token"
    );
    let ragavan = tokens[0];

    // CR 508.2: the active player gets priority after the attack trigger
    // resolves — pass through it to reach the declare-blockers step.
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }

    runner
        .declare_blockers(&[(blocker, ragavan)])
        .expect("declare blocker on Ragavan");

    let _ = runner.combat_damage();

    // The 2/2 blocker deals lethal combat damage to the 2/1 Ragavan; the SBA
    // check removes the dead token from `state.objects` entirely (CR 704.5d)
    // before the delayed exile trigger gets a chance to fire.
    assert!(
        !runner.state().objects.contains_key(&ragavan),
        "Ragavan must have died and ceased to exist before its delayed exile fires"
    );

    // Drive the delayed "exile that token at end of combat" trigger to
    // resolution. Before the fix, this panicked inside `move_to_zone`
    // (`.expect("object exists")`) because the token had already ceased to
    // exist. It must now resolve as a silent no-op.
    runner.advance_until_stack_empty();
}

pub(super) fn choose_token_destination(
    runner: &mut GameRunner,
    target: AttackTarget,
    expected_options: &[AttackTarget],
) -> ObjectId {
    let entrant = offered_token_destination(runner, expected_options);
    runner
        .act(GameAction::ChooseEntryAttackTarget { target })
        .expect("choose the token's attack destination");
    entrant
}

pub(super) fn offered_token_destination(
    runner: &GameRunner,
    expected_options: &[AttackTarget],
) -> ObjectId {
    let WaitingFor::EntryAttackTargetChoice {
        player: P0,
        object_id,
        valid_targets,
        purpose: AttackTargetChoicePurpose::EnterAttacking,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected an entering attacker's destination choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(valid_targets.len(), expected_options.len());
    assert!(expected_options
        .iter()
        .all(|option| valid_targets.contains(option)));
    *object_id
}

fn kari_attack(mut scenario: GameScenario) -> GameRunner {
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("integration card fixture");
    let kari = scenario.add_real_card(P0, "Kari Zev, Skyship Raider", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(kari, AttackTarget::Player(P1))])
        .expect("declare Kari Zev attacking P1");
    runner.advance_until_stack_empty();
    runner
}

fn assert_ragavan_attack(
    runner: &GameRunner,
    ragavan: ObjectId,
    target: AttackTarget,
    defender: PlayerId,
) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(ragavan_tokens(runner), [ragavan]);
    assert!(runner.state().objects[&ragavan].tapped);
    let attack = runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .find(|attack| attack.object_id == ragavan)
        .expect("Ragavan is in combat");
    assert_eq!(attack.attack_target, target);
    assert_eq!(attack.defending_player, defender);
}

#[test]
fn ragavan_can_attack_liliana_and_is_exiled_at_end_of_combat() {
    let mut scenario = GameScenario::new();
    let db = shared_card_db().expect("integration card fixture");
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);
    let mut runner = kari_attack(scenario);

    let target = AttackTarget::Planeswalker(liliana);
    let ragavan =
        choose_token_destination(&mut runner, target, &[AttackTarget::Player(P1), target]);
    assert_ragavan_attack(&runner, ragavan, target, P1);
    assert_eq!(
        runner.state().objects[&liliana].counters(Reader::Outside)[&CounterType::Loyalty],
        3
    );

    let events = runner.combat_damage().events().to_vec();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(
        runner.state().objects[&liliana].counters(Reader::Outside)[&CounterType::Loyalty],
        1
    );
    assert_ragavan_exiled(&mut runner, ragavan, events);
}

fn assert_ragavan_exiled(runner: &mut GameRunner, ragavan: ObjectId, mut events: Vec<GameEvent>) {
    assert_eq!(runner.state().phase, Phase::EndCombat);
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("resolve delayed exile")
                .events,
        );
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. }
                if *object_id == ragavan
        )),
        "the delayed trigger must exile Ragavan from the battlefield"
    );
}

#[test]
fn ragavan_can_attack_an_opponent_kari_did_not_attack() {
    let mut runner = kari_attack(GameScenario::new_n_player(3, 42));
    let p2 = PlayerId(2);
    let target = AttackTarget::Player(p2);
    let ragavan =
        choose_token_destination(&mut runner, target, &[AttackTarget::Player(P1), target]);
    assert_ragavan_attack(&runner, ragavan, target, p2);
}

#[test]
fn ragavan_attacks_the_remaining_defender_after_a_concession() {
    let mut runner = kari_attack(GameScenario::new_n_player(3, 42));
    let p2 = PlayerId(2);
    let target = AttackTarget::Player(P1);
    let ragavan = offered_token_destination(&runner, &[target, AttackTarget::Player(p2)]);

    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while Ragavan's destination is pending");
    // CR 508.4 + CR 608.2d + CR 800.4a: P1 is the sole legal destination now.
    assert_ragavan_attack(&runner, ragavan, target, P1);

    let events = runner.combat_damage().events().to_vec();
    assert_ragavan_exiled(&mut runner, ragavan, events);
}

#[test]
fn kari_conceding_during_ragavans_entry_only_triggers_shredder_for_kari() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let db = shared_card_db().expect("integration card fixture");
    let shredder = scenario.add_real_card(P1, "Super Shredder", Zone::Battlefield, db);
    let mut runner = kari_attack(scenario);
    let ragavan = offered_token_destination(
        &runner,
        &[AttackTarget::Player(P1), AttackTarget::Player(PlayerId(2))],
    );

    let result = runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("Kari's controller concedes during Ragavan's destination choice");
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        panic!("a surviving player should have priority");
    };
    assert!(engine::game::players::is_alive(runner.state(), player));

    runner
        .act(GameAction::PassPriority)
        .expect("pass after Kari's controller concedes");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 603.6c: Super Shredder sees Kari leave the battlefield.
    assert_eq!(
        runner.state().objects[&shredder]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or_default(),
        1
    );
    assert!(!runner.state().objects.contains_key(&ragavan));
    assert!(!runner.state().battlefield.contains(&ragavan));
    assert!(!result.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, .. } | GameEvent::TokenCreated { object_id, .. }
            if *object_id == ragavan
    )));
    assert!(!runner
        .state()
        .zone_changes_this_turn
        .iter()
        .any(|record| record.object_id == ragavan));
}

#[test]
fn ragavan_can_choose_liliana_after_a_defender_concedes() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let db = shared_card_db().expect("integration card fixture");
    let p2 = PlayerId(2);
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);
    let jace = scenario.add_real_card(p2, "Jace Beleren", Zone::Battlefield, db);
    let mut runner = kari_attack(scenario);

    let defender = AttackTarget::Player(P1);
    let target = AttackTarget::Planeswalker(liliana);
    let ragavan = offered_token_destination(
        &runner,
        &[
            defender,
            target,
            AttackTarget::Player(p2),
            AttackTarget::Planeswalker(jace),
        ],
    );
    runner
        .act(GameAction::Concede { player_id: p2 })
        .expect("P2 concedes while Ragavan's destination is pending");

    // CR 508.4 + CR 608.2d + CR 800.4a: only the remaining defender and
    // their planeswalker are eligible destinations for Ragavan.
    assert_eq!(
        offered_token_destination(&runner, &[defender, target]),
        ragavan
    );
    let result = runner
        .act(GameAction::ChooseEntryAttackTarget { target })
        .expect("choose Liliana from the refreshed destinations");
    assert_ragavan_attack(&runner, ragavan, target, P1);
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: None, to: Zone::Battlefield, .. }
            if *object_id == ragavan
    )));

    let events = runner.combat_damage().events().to_vec();
    assert_ragavan_exiled(&mut runner, ragavan, events);
}

#[test]
fn ragavan_can_attack_a_siege_protected_by_an_opponent() {
    let mut scenario = GameScenario::new();
    let db = shared_card_db().expect("integration card fixture");
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);
    let invasion = scenario.add_real_card(P0, "Invasion of Zendikar", Zone::Battlefield, db);
    let mut runner = kari_attack(scenario);
    assert_eq!(runner.state().objects[&invasion].controller, P0);
    assert_eq!(runner.state().objects[&invasion].protector(), Some(P1));
    let target = AttackTarget::Battle(invasion);
    let ragavan = choose_token_destination(
        &mut runner,
        target,
        &[
            AttackTarget::Player(P1),
            AttackTarget::Planeswalker(liliana),
            target,
        ],
    );
    assert_ragavan_attack(&runner, ragavan, target, P1);
}
