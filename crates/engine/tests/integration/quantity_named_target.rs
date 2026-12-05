use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MAJESTY: &str = "Draw cards equal to the power of target creature you control.";
const GRACE: &str = "You gain life equal to target creature's power.";
const WALL: &str = "Defender, flying\nAt the beginning of your end step, you may gain life equal to the power of target creature you control.";

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(player, name, zone, shared_card_db().expect("card fixtures"))
}

fn mana(kind: ManaType) -> ManaUnit {
    ManaUnit::new(kind, ObjectId(9900), false, vec![])
}

fn announce_spell(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce spell and reach its target prompt");
}

fn choose(runner: &mut GameRunner, creature: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(creature)),
        })
        .expect("choose required creature");
}

fn pass_round(runner: &mut GameRunner) {
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn majesty() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..6 {
        printed(&mut scenario, P0, "Grizzly Bears", Zone::Library);
    }
    let creature = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    scenario.with_counter(creature, engine::types::counter::CounterType::Plus1Plus1, 1);
    printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Soul's Majesty", false, MAJESTY)
        .id();
    (scenario, spell, creature)
}

fn assert_majesty_prompt(runner: &GameRunner, creature: ObjectId) {
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Soul's Majesty target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    // CR 115.1a: casting requires exactly one creature controlled by the caster.
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&TargetRef::Object(creature)));
    assert!(legal.iter().all(|target| matches!(
        target,
        TargetRef::Object(id) if runner.state().objects[id].controller == P0
    )));
}

#[test]
fn majesty_announces_one_creature_you_control() {
    let (scenario, spell, creature) = majesty();
    let mut runner = scenario.build();
    announce_spell(&mut runner, spell);
    assert_majesty_prompt(&runner, creature);
}

#[test]
fn majesty_draws_live_power_after_pump() {
    let (mut scenario, spell, creature) = majesty();
    scenario.with_mana_pool(P0, vec![mana(ManaType::Black)]);
    let pump = printed(&mut scenario, P0, "Boon of Erebos", Zone::Hand);
    let mut runner = scenario.build();
    announce_spell(&mut runner, spell);
    assert_majesty_prompt(&runner, creature);
    choose(&mut runner, creature);
    runner.cast(pump).target_object(creature).commit();
    pass_round(&mut runner);
    assert_eq!(runner.state().objects[&pump].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    let hand = runner.state().players[0].hand.len();
    pass_round(&mut runner);
    assert_finished(&runner);
    // CR 608.2h: read power after Boon raises it from three to five.
    assert_eq!(runner.state().players[0].hand.len(), hand + 5);
}

#[test]
fn majesty_fizzles_after_target_leaves() {
    let (mut scenario, spell, creature) = majesty();
    scenario.with_mana_pool(P1, vec![mana(ManaType::Black), mana(ManaType::Black)]);
    let removal = printed(&mut scenario, P1, "Doom Blade", Zone::Hand);
    let mut runner = scenario.build();
    announce_spell(&mut runner, spell);
    assert_majesty_prompt(&runner, creature);
    choose(&mut runner, creature);
    runner
        .act(GameAction::PassPriority)
        .expect("give opponent priority");
    runner.cast(removal).target_object(creature).commit();
    pass_round(&mut runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert_majesty_fizzles(&mut runner, spell);
}

#[test]
fn majesty_fizzles_after_target_returns_as_new_object() {
    let (mut scenario, spell, creature) = majesty();
    scenario.with_mana_pool(P0, vec![mana(ManaType::White)]);
    let blink = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    let mut runner = scenario.build();
    announce_spell(&mut runner, spell);
    assert_majesty_prompt(&runner, creature);
    choose(&mut runner, creature);
    let original = runner.state().objects[&creature].incarnation;
    runner.cast(blink).target_object(creature).commit();
    pass_round(&mut runner);
    let returned = &runner.state().objects[&creature];
    assert_eq!(returned.zone, Zone::Battlefield);
    // CR 400.7: the returned creature is a new object.
    assert_ne!(returned.incarnation, original);
    assert_majesty_fizzles(&mut runner, spell);
}

fn assert_majesty_fizzles(runner: &mut GameRunner, spell: ObjectId) {
    assert_eq!(runner.state().stack.len(), 1);
    let hand = runner.state().players[0].hand.len();
    pass_round(runner);
    assert_finished(runner);
    // CR 608.2b: the spell goes to the graveyard without resolving.
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[0].hand.len(), hand);
}

#[test]
fn grace_reads_an_opponents_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    scenario.with_counter(creature, engine::types::counter::CounterType::Plus1Plus1, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Soul's Grace", true, GRACE)
        .id();
    let mut runner = scenario.build();
    let cast = runner.cast(spell).target_object(creature).commit();
    let ability = cast
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability())
        .expect("Soul's Grace on the stack");
    assert!(matches!(&ability.effect, Effect::TargetOnly { .. }));
    assert_eq!(ability.targets, [TargetRef::Object(creature)]);
    cast.resolve().assert_life_delta(P0, 4);
    assert_finished(&runner);
}

fn wall() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let wall = scenario
        .add_creature_from_oracle(P0, "Wall of Reverence", 1, 6, WALL)
        .id();
    let creature = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    (scenario, wall, creature)
}

fn announce_wall(runner: &mut GameRunner, wall: ObjectId, creature: ObjectId) {
    runner.advance_to_end_step();
    // CR 117.5 + CR 603.3d: the trigger asks for a target before end-step priority.
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Wall target selection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&TargetRef::Object(wall)));
    assert!(legal.contains(&TargetRef::Object(creature)));
    choose(runner, creature);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    let entry = runner.state().stack.last().expect("committed Wall trigger");
    assert_eq!(entry.source_id, wall);
    assert_eq!(
        entry.ability().expect("trigger ability").targets,
        [TargetRef::Object(creature)]
    );
}

fn assert_wall_choice(runner: &GameRunner, wall: ObjectId) {
    // CR 603.5: the may choice is made during resolution.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == wall
        ),
        "expected optional life gain, got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn wall_accepts_and_gains_live_power() {
    let (mut scenario, wall, creature) = wall();
    let pump = printed(&mut scenario, P0, "Boon of Erebos", Zone::Hand);
    let mut runner = scenario.build();
    announce_wall(&mut runner, wall, creature);
    runner
        .state_mut()
        .add_mana_to_pool(P0, mana(ManaType::Black))
        .expect("fund Boon in the end step");
    runner.cast(pump).target_object(creature).commit();
    pass_round(&mut runner);
    assert_eq!(runner.state().objects[&pump].zone, Zone::Graveyard);
    let after_pump = runner.life(P0);
    pass_round(&mut runner);
    assert_wall_choice(&runner, wall);
    assert_eq!(runner.life(P0), after_pump);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept life gain");
    assert_finished(&runner);
    assert_eq!(runner.life(P0), after_pump + 4);
}

#[test]
fn wall_can_decline_at_resolution() {
    let (scenario, wall, creature) = wall();
    let mut runner = scenario.build();
    let life = runner.life(P0);
    announce_wall(&mut runner, wall, creature);
    pass_round(&mut runner);
    assert_wall_choice(&runner, wall);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline life gain");
    assert_finished(&runner);
    assert_eq!(runner.life(P0), life);
}

#[test]
fn wall_loses_its_only_target_before_the_may_choice() {
    let (mut scenario, wall, creature) = wall();
    let removal = printed(&mut scenario, P1, "Doom Blade", Zone::Hand);
    let mut runner = scenario.build();
    let life = runner.life(P0);
    announce_wall(&mut runner, wall, creature);
    for _ in 0..2 {
        runner
            .state_mut()
            .add_mana_to_pool(P1, mana(ManaType::Black))
            .expect("fund Doom Blade in the end step");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("give opponent priority");
    runner.cast(removal).target_object(creature).commit();
    pass_round(&mut runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    pass_round(&mut runner);
    // CR 608.2b: no resolution-time prompt when the sole target is illegal.
    assert_finished(&runner);
    assert_eq!(runner.life(P0), life);
}
