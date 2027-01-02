//! "Regenerate it" shields the object the text already referred to
//! (CR 608.2c + CR 608.2k): the chosen target if there is one, else the object
//! the trigger event names, else the source. An object that left and returned
//! is a new object and gets no shield (CR 400.7).

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::ShieldKind;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const EXPERIMENT_ONE: &str = "Evolve (Whenever a creature you control enters, if that creature has greater power or toughness than this creature, put a +1/+1 counter on this creature.)\nRemove two +1/+1 counters from this creature: Regenerate it. (The next time this creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)";
const DUSKWORKER: &str = "Whenever this creature becomes blocked, regenerate it.\n{3}: This creature gets +1/+0 until end of turn.";
const GORE_VASSAL: &str = "Sacrifice this creature: Put a -1/-1 counter on target creature. Then if that creature's toughness is 1 or greater, regenerate it.";
const MURDER: &str = "Destroy target creature.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";

/// Name, Oracle text, and the life its controller loses.
const TARGETED: [(&str, &str, i32); 4] = [
    ("Boon of Erebos", "Target creature gets +2/+0 until end of turn. Regenerate it. You lose 2 life.", 2),
    ("Butcher's Glee", "Target creature gets +3/+0 and gains lifelink until end of turn. Regenerate it. (Damage dealt by a creature with lifelink also causes its controller to gain that much life.)", 0),
    ("Necrobite", "Target creature gains deathtouch until end of turn. Regenerate it. (The next time that creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)", 0),
    ("Unnatural Endurance", "Devoid (This card has no color.)\nTarget creature gets +2/+0 until end of turn. Regenerate it.", 0),
];

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// An instant in P0's hand that costs nothing.
fn instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id()
}

fn experiment_one(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Experiment One", 1, 1, EXPERIMENT_ONE)
        .with_plus_counters(2)
        .id()
}

fn activated_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost.is_some())
        .expect("the source has an activated ability")
}

/// Regeneration shields on `id` that have not been used.
fn shields(state: &GameState, id: ObjectId) -> usize {
    state.objects[&id]
        .replacement_definitions
        .as_slice()
        .iter()
        .filter(|shield| shield.shield_kind == ShieldKind::Regeneration && !shield.is_consumed)
        .count()
}

fn regenerated(events: &[GameEvent], id: ObjectId) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::Regenerated { object_id } if *object_id == id))
}

/// CR 701.19a: `id` was regenerated and its shield is used up.
fn assert_regenerated(state: &GameState, events: &[GameEvent], id: ObjectId) {
    let object = &state.objects[&id];
    assert_eq!(object.zone, Zone::Battlefield, "it survives");
    assert!(object.tapped, "it is tapped");
    assert_eq!(object.damage_marked(Reader::Outside), 0, "it is healed");
    assert!(regenerated(events, id), "a Regenerated event is emitted");
    assert_eq!(shields(state, id), 0, "the shield is used");
}

/// `id` has a shield exactly when `shielded`, and Murder shows it.
fn assert_murder(runner: &mut GameRunner, murder: ObjectId, id: ObjectId, shielded: bool) {
    assert_eq!(shields(runner.state(), id), usize::from(shielded));
    let outcome = runner.cast(murder).target_object(id).resolve();
    if shielded {
        assert_regenerated(outcome.state(), outcome.events(), id);
    } else {
        assert_eq!(outcome.zone_of(id), Zone::Graveyard);
        assert!(!regenerated(outcome.events(), id));
    }
}

/// Resolve the one object on the stack, first casting Cloudshift on `id` if
/// `flicker` is set.
fn resolve_stack(runner: &mut GameRunner, cloudshift: ObjectId, id: ObjectId, flicker: bool) {
    assert_eq!(runner.state().stack.len(), 1, "reach: it is on the stack");
    let before = runner.state().objects[&id].incarnation;
    if flicker {
        runner.cast(cloudshift).target_object(id).resolve();
    } else {
        runner.advance_until_stack_empty();
    }
    assert!(runner.state().stack.is_empty());
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.incarnation != before, flicker, "CR 400.7");
}

#[test]
fn experiment_one_shields_itself_once() {
    let mut scenario = scenario();
    let experiment = experiment_one(&mut scenario);
    let bystander = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let murders = [(); 2].map(|()| instant(&mut scenario, "Murder", MURDER));
    let mut runner = scenario.build();

    let ability = activated_ability(&runner, experiment);
    runner.activate(experiment, ability).resolve();
    assert_eq!(shields(runner.state(), bystander), 0);
    assert_murder(&mut runner, murders[0], experiment, true);
    assert_murder(&mut runner, murders[1], experiment, false);
}

#[test]
fn experiment_one_survives_lethal_damage_only_after_activating() {
    for activate in [true, false] {
        let mut scenario = scenario();
        let experiment = experiment_one(&mut scenario);
        let bolt = instant(&mut scenario, "Lightning Bolt", LIGHTNING_BOLT);
        let mut runner = scenario.build();

        if activate {
            let ability = activated_ability(&runner, experiment);
            runner.activate(experiment, ability).resolve();
        }
        let outcome = runner.cast(bolt).target_object(experiment).resolve();
        if activate {
            assert_regenerated(outcome.state(), outcome.events(), experiment);
        } else {
            assert_eq!(outcome.zone_of(experiment), Zone::Graveyard);
        }
    }
}

#[test]
fn experiment_one_flickered_in_response_gets_no_shield() {
    for flicker in [false, true] {
        let mut scenario = scenario();
        let experiment = experiment_one(&mut scenario);
        let cloudshift = instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
        let murder = instant(&mut scenario, "Murder", MURDER);
        let mut runner = scenario.build();

        let ability_index = activated_ability(&runner, experiment);
        runner
            .act(GameAction::ActivateAbility {
                source_id: experiment,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the counters pay the cost");
        resolve_stack(&mut runner, cloudshift, experiment, flicker);
        assert_murder(&mut runner, murder, experiment, !flicker);
    }
}

/// Attack with `attackers`, declare `blocks` as (blocker, attacker), and stop
/// before any trigger resolves.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId], blocks: &[(ObjectId, ObjectId)]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("legal attack");
    runner.pass_both_players();
    runner.declare_blockers(blocks).expect("legal blocks");
}

/// Pass from the declare blockers step into combat damage. An attacker with
/// two blockers assigns all of its damage to the first.
fn deal_combat_damage(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                ..
            } => GameAction::AssignCombatDamage {
                mode: Default::default(),
                assignments: vec![(blockers[0].blocker_id, *total_damage)],
                trample_damage: 0,
                controller_damage: 0,
            },
            WaitingFor::Priority { .. } if runner.state().phase == Phase::DeclareBlockers => {
                GameAction::PassPriority
            }
            _ => break,
        };
        events.extend(runner.act(action).expect("combat continues").events);
    }
    assert_eq!(runner.state().phase, Phase::CombatDamage, "reach");
    events
}

fn attacking(state: &GameState, id: ObjectId) -> bool {
    let combat = state.combat.as_ref().expect("combat is not over");
    combat.attackers.iter().any(|a| a.object_id == id)
}

#[test]
fn duskworker_shields_only_itself_when_blocked() {
    for blocker_count in 0..=2 {
        let mut scenario = scenario();
        let duskworker = scenario
            .add_creature_from_oracle(P0, "Duskworker", 2, 2, DUSKWORKER)
            .id();
        let other = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let giants = [(); 3].map(|()| scenario.add_creature(P1, "Hill Giant", 3, 3).id());
        let mut runner = scenario.build();

        let mut blocks = vec![(giants[2], other)];
        blocks.extend(giants[..blocker_count].iter().map(|&id| (id, duskworker)));
        attack(&mut runner, &[duskworker, other], &blocks);
        runner.advance_until_stack_empty();

        let blocked = blocker_count > 0;
        assert_eq!(shields(runner.state(), duskworker), usize::from(blocked));
        for id in giants.into_iter().chain([other]) {
            assert_eq!(shields(runner.state(), id), 0);
        }
        // Ruling: setting up the shield does not remove Duskworker from combat.
        assert!(attacking(runner.state(), duskworker));

        let events = deal_combat_damage(&mut runner);
        if blocked {
            assert_regenerated(runner.state(), &events, duskworker);
        }
        assert_eq!(attacking(runner.state(), duskworker), !blocked);
    }
}

#[test]
fn duskworker_flickered_in_response_gets_no_shield() {
    for flicker in [false, true] {
        let mut scenario = scenario();
        let duskworker = scenario
            .add_creature_from_oracle(P0, "Duskworker", 2, 2, DUSKWORKER)
            .id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let cloudshift = instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
        let murder = instant(&mut scenario, "Murder", MURDER);
        let mut runner = scenario.build();

        attack(&mut runner, &[duskworker], &[(giant, duskworker)]);
        resolve_stack(&mut runner, cloudshift, duskworker, flicker);
        assert_murder(&mut runner, murder, duskworker, !flicker);
    }
}

#[test]
fn it_after_a_chosen_target_is_that_target() {
    for (name, text, life_loss) in TARGETED {
        for flicker in [false, true] {
            let mut scenario = scenario();
            let target = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
            let bystander = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
            let spell = instant(&mut scenario, name, text);
            let cloudshift = instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
            let murder = instant(&mut scenario, "Murder", MURDER);
            let mut runner = scenario.build();
            let life = runner.life(P0);

            let _ = runner.cast(spell).target_object(target).commit();
            resolve_stack(&mut runner, cloudshift, target, flicker);
            // CR 608.2b: with its only target gone, the spell does nothing.
            let lost = if flicker { 0 } else { life_loss };
            assert_eq!(runner.life(P0), life - lost, "{name}");
            assert_eq!(shields(runner.state(), bystander), 0, "{name}");
            assert_murder(&mut runner, murder, target, !flicker);
        }
    }
}

#[test]
fn gore_vassal_regenerates_its_target_if_toughness_remains() {
    let mut scenario = scenario();
    let vassals = [(); 2].map(|()| {
        scenario
            .add_creature_from_oracle(P0, "Gore Vassal", 2, 1, GORE_VASSAL)
            .id()
    });
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let raiders = scenario
        .add_creature(P1, "Mons's Goblin Raiders", 1, 1)
        .id();
    let shock = instant(&mut scenario, "Shock", SHOCK);
    let mut runner = scenario.build();
    let ability = activated_ability(&runner, vassals[0]);

    let shocked = runner.cast(shock).target_object(giant).resolve();
    assert_eq!(shocked.damage_marked(giant), 2, "reach");
    let outcome = runner
        .activate(vassals[0], ability)
        .target_object(giant)
        .resolve();
    assert_regenerated(outcome.state(), outcome.events(), giant);
    assert_eq!(outcome.counters(giant, CounterType::Minus1Minus1), 1);

    let outcome = runner
        .activate(vassals[1], ability)
        .target_object(raiders)
        .resolve();
    assert_eq!(outcome.zone_of(raiders), Zone::Graveyard);
    assert!(!regenerated(outcome.events(), raiders));
}
