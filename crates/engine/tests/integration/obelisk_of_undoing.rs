//! Obelisk of Undoing — ownership and control must both hold at activation and resolution.

use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const OBELISK: &str = "{6}, {T}: Return target permanent you both own and control to your hand.";
const RAY: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";

fn setup(owner: PlayerId) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 6],
    );
    let source = scenario
        .add_artifact_from_oracle(owner, "Obelisk of Undoing", OBELISK)
        .controlled_by(P0)
        .id();
    (scenario, source)
}

fn activate(source: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn announce(runner: &mut GameRunner, source: ObjectId, creature: ObjectId) {
    runner.act(activate(source)).unwrap();
    // CR 115.1c + CR 602.2b + CR 601.2c: announce one mandatory target.
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Obelisk target selection, got {:?}",
            runner.state().waiting_for
        )
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    // CR 109.5 + CR 110.2: only the activator's own, controlled permanents qualify.
    let legal = &selection.current_legal_targets;
    assert_eq!(legal.len(), 2, "offered {legal:?}");
    assert!(legal.contains(&TargetRef::Object(source)));
    assert!(legal.contains(&TargetRef::Object(creature)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(creature)),
        })
        .unwrap();
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    let state = runner.state();
    // CR 601.2h + CR 701.26a: the full activation cost includes tapping Obelisk.
    assert!(state.objects[&source].tapped);
    assert_eq!(state.players[0].mana_pool.total(), 0);
    // CR 602.2a + CR 117.3c: the activator controls the ability and receives priority.
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(state.stack.len(), 1);
    let entry = state.stack.back().unwrap();
    let StackEntryKind::ActivatedAbility { source_id, ability } = &entry.kind else {
        panic!("expected an activated ability, got {:?}", entry.kind)
    };
    assert_eq!(*source_id, source);
    assert_eq!(ability.controller, P0);
    assert_eq!(ability.targets, [TargetRef::Object(creature)]);
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn only_permanents_the_activator_owns_and_controls_are_offered() {
    let (mut scenario, source) = setup(P0);
    let creature = scenario.add_creature(P0, "Own", 2, 2).id();
    let borrowed = scenario
        .add_creature(P1, "Borrowed", 2, 2)
        .controlled_by(P0)
        .id();
    let lent = scenario
        .add_creature(P0, "Lent", 2, 2)
        .controlled_by(P1)
        .id();
    let other = scenario.add_creature(P1, "Opponent's", 2, 2).id();
    let mut runner = scenario.build();
    announce(&mut runner, source, creature);
    runner.advance_until_stack_empty();

    // CR 608.2c + CR 400.3: only the chosen permanent returns to its owner's hand.
    let state = runner.state();
    assert_eq!(state.objects[&creature].zone, Zone::Hand);
    assert!(state.players[0].hand.contains(&creature));
    for id in [source, borrowed, lent, other] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
    }
    assert_finished(&runner);
}

#[test]
fn borrowed_obelisk_requires_a_legal_target_before_payment() {
    let (scenario, source) = setup(P1);
    let mut runner = scenario.build();
    // CR 602.2 + CR 601.2c: a missing required target prevents activation and payment.
    let result = runner.act(activate(source));
    assert!(
        matches!(&result, Err(EngineError::ActionNotAllowed(message)) if message == "No legal targets available"),
        "expected refusal for lack of targets, got {result:?}"
    );
    assert!(!runner.state().objects[&source].tapped);
    assert_eq!(runner.state().players[0].mana_pool.total(), 6);
    assert_finished(&runner);

    // CR 109.5 + CR 113.8: "you" is P0, even though P1 owns the source.
    let (mut scenario, source) = setup(P1);
    let creature = scenario.add_creature(P0, "Own", 2, 2).id();
    let mut runner = scenario.build();
    runner.activate(source, 0).target_object(creature).resolve();
    assert!(runner.state().objects[&source].tapped);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Hand);
    assert!(runner.state().players[0].hand.contains(&creature));
    assert_finished(&runner);
}

#[test]
fn losing_control_of_the_announced_target_prevents_its_return() {
    let (mut scenario, source) = setup(P0);
    let creature = scenario.add_creature(P0, "Own", 2, 2).id();
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    announce(&mut runner, source, creature);
    let activation_id = runner.state().stack.back().unwrap().id;
    // CR 117.3d + CR 115.1a: P1 responds by targeting the same creature.
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(ray).target_objects(&[creature]).commit();
    runner.resolve_top();
    // CR 117.4 + CR 613.1b: Ray changes control before Obelisk resolves.
    assert_eq!(runner.state().objects[&creature].controller, P1);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().id, activation_id);

    // CR 608.2b: the sole target is now illegal. The paid ability doesn't resolve.
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&creature].zone, Zone::Battlefield);
    assert_eq!(state.objects[&creature].controller, P1);
    assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    assert!(state.objects[&source].tapped);
    assert_eq!(state.players[0].mana_pool.total(), 0);
    assert_finished(&runner);
}
