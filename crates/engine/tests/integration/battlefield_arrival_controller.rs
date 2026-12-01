use engine::game::combat::AttackTarget;
use engine::game::merge::{merge_object_onto, MergeSide};
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::ability::{
    AbilityCondition, ControllerRef, DelayedTriggerCondition, Effect, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PHELIA: &str = "Flash\nWhenever Phelia attacks, exile up to one other target nonland permanent. At the beginning of the next end step, return that card to the battlefield under its owner's control. If it entered under your control, put a +1/+1 counter on Phelia.";
const RESPITE: &str = "Exile target nonlegendary creature, then return it to the battlefield under its owner's control. If it entered under your control, put a +1/+1 counter on it. Otherwise, tap it.\nFlashback {1}{W}{U}";
const XANTCHA: &str = "Xantcha enters under the control of an opponent of your choice.\nXantcha attacks each combat if able and can't attack its owner or planeswalkers its owner controls.\n{3}: Xantcha's controller loses 2 life and you draw a card. Any player may activate this ability.";
const VOICE_OF_ALL_ENTRY: &str = "As this creature enters, choose a color.";

fn counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn phelia_attack(owner: PlayerId, token: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let phelia = scenario
        .add_creature(P0, "Phelia, Exuberant Shepherd", 2, 2)
        .as_legendary()
        .from_oracle_text(PHELIA)
        .id();
    let subject = scenario.add_creature(owner, "Subject", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&subject)
        .unwrap()
        .is_token = token;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(phelia, AttackTarget::Player(P1))])
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(subject)],
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(counters(runner.state(), phelia), 0);
    let [delayed] = runner.state().delayed_triggers.as_slice() else {
        panic!("Phelia must install exactly one delayed trigger");
    };
    assert_eq!(delayed.source_id, phelia);
    assert_eq!(
        delayed.condition,
        DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
    );
    assert!(delayed.ability.forward_result);
    let rider = delayed
        .ability
        .sub_ability
        .as_deref()
        .expect("the installed return must carry the counter rider");
    assert!(matches!(&rider.effect, Effect::PutCounter { .. }));
    assert!(matches!(
        rider.condition.as_ref(),
        Some(AbilityCondition::ZoneChangedThisWay {
            filter: TargetFilter::Any,
            destination: Some(Zone::Battlefield),
            arrival_controller: Some(ControllerRef::You),
        })
    ));
    if token {
        assert!(runner
            .state()
            .objects
            .get(&subject)
            .is_none_or(|object| object.zone != Zone::Battlefield));
    } else {
        assert_eq!(runner.state().objects[&subject].zone, Zone::Exile);
    }
    (runner, phelia, subject)
}

fn resolve_end_step(runner: &mut GameRunner) {
    for _ in 0..40 {
        if runner.state().phase == Phase::End {
            runner.advance_until_stack_empty();
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            assert!(runner.state().delayed_triggers.is_empty());
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(&[]).unwrap(),
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority).unwrap(),
            ref other => panic!("unexpected prompt {other:?}"),
        };
    }
    panic!("did not reach the end step");
}

#[test]
fn phelia_counters_only_after_her_owners_card_returns() {
    let (mut runner, phelia, subject) = phelia_attack(P0, false);
    resolve_end_step(&mut runner);
    assert_eq!(runner.state().objects[&subject].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&subject].controller, P0);
    assert_eq!(counters(runner.state(), phelia), 1);
}

#[test]
fn phelia_does_not_count_an_opponents_arrival() {
    let (mut runner, phelia, subject) = phelia_attack(P1, false);
    resolve_end_step(&mut runner);
    assert_eq!(runner.state().objects[&subject].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&subject].controller, P1);
    assert_eq!(counters(runner.state(), phelia), 0);
}

#[test]
fn phelia_exiled_token_cannot_return_or_supply_a_counter() {
    let (mut runner, phelia, subject) = phelia_attack(P0, true);
    resolve_end_step(&mut runner);
    assert!(runner
        .state()
        .objects
        .get(&subject)
        .is_none_or(|object| object.zone != Zone::Battlefield));
    assert_eq!(counters(runner.state(), phelia), 0);
}

#[test]
fn phelia_return_survives_source_blink_without_countering_the_new_source() {
    let (mut runner, phelia, subject) = phelia_attack(P0, false);
    let before = runner.state().objects[&phelia].incarnation;
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), phelia, Zone::Exile, &mut events);
    move_to_zone(runner.state_mut(), phelia, Zone::Battlefield, &mut events);
    assert_ne!(runner.state().objects[&phelia].incarnation, before);
    resolve_end_step(&mut runner);
    assert_eq!(runner.state().objects[&subject].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&subject].controller, P0);
    assert_eq!(counters(runner.state(), phelia), 0);
}

fn assert_cast_settled(result: &CastOutcome) {
    assert_eq!(result.stack_size(), 0);
    assert!(matches!(
        result.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn respite_setup(owner: PlayerId, entry: &str) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let subject = scenario
        .add_creature_from_oracle(owner, "Recipient", 2, 2, entry)
        .id();
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let respite = scenario
        .add_spell_to_hand_from_oracle(P0, "Hallowed Respite", false, RESPITE)
        .id();
    (scenario.build(), respite, subject, decoy)
}

#[test]
fn respite_branches_on_the_arrival_controller() {
    for owner in [P0, P1] {
        let (mut runner, respite, subject, decoy) = respite_setup(owner, "");
        let before = runner.state().objects[&subject].incarnation;
        let result = runner.cast(respite).target_object(subject).resolve();
        assert_cast_settled(&result);
        result.assert_zone(&[respite], Zone::Graveyard);
        let arrived = &result.state().objects[&subject];
        assert_eq!(arrived.zone, Zone::Battlefield);
        assert_ne!(arrived.incarnation, before);
        assert_eq!(arrived.controller, owner);
        result.assert_counters(subject, CounterType::Plus1Plus1, u32::from(owner == P0));
        result.assert_tapped(subject, owner == P1);
        result.assert_counters(decoy, CounterType::Plus1Plus1, 0);
        result.assert_tapped(decoy, false);
    }
}

#[test]
fn respite_partitions_merged_returns_by_arrival_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Battlefield, db);
    let xantcha = scenario
        .add_creature(P0, "Xantcha, Sleeper Agent", 5, 5)
        .as_legendary()
        .from_oracle_text(XANTCHA)
        .id();
    let respite = scenario
        .add_spell_to_hand_from_oracle(P0, "Hallowed Respite", false, RESPITE)
        .id();
    let mut runner = scenario.build();
    // CR 702.140a: the mutate components share an owner. Xantcha's own
    // replacement supplies the different controller when it returns.
    merge_object_onto(
        runner.state_mut(),
        gemrazer,
        xantcha,
        MergeSide::Top,
        &mut Vec::new(),
    );
    let state = runner.state_mut();
    state.battlefield.retain(|&id| id != gemrazer);
    engine::game::layers::evaluate_layers(state);
    assert_eq!(
        runner.state().objects[&xantcha].merged_components,
        [gemrazer, xantcha]
    );
    let before = [gemrazer, xantcha].map(|id| runner.state().objects[&id].incarnation);

    let result = runner.cast(respite).target_object(xantcha).resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[respite], Zone::Graveyard);
    // CR 730.3c: both components return as new objects and receive their own
    // outcome of the arrival-controller instruction.
    result.assert_zone(&[gemrazer, xantcha], Zone::Battlefield);
    for (id, incarnation) in [gemrazer, xantcha].into_iter().zip(before) {
        assert_ne!(result.state().objects[&id].incarnation, incarnation);
    }
    result.assert_controls(P0, gemrazer);
    result.assert_counters(gemrazer, CounterType::Plus1Plus1, 1);
    result.assert_tapped(gemrazer, false);
    result.assert_controls(P1, xantcha);
    result.assert_counters(xantcha, CounterType::Plus1Plus1, 0);
    result.assert_tapped(xantcha, true);
}

#[test]
fn respite_replaced_return_leaves_the_recipient_and_decoy_untouched() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let priest = scenario
        .add_creature_from_oracle(
            P1,
            "Containment Priest",
            2,
            2,
            "Flash\nIf a nontoken creature would enter and it wasn't cast, exile it instead.",
        )
        .id();
    let subject = scenario.add_creature(P0, "Recipient", 2, 2).id();
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let respite = scenario
        .add_spell_to_hand_from_oracle(P0, "Hallowed Respite", false, RESPITE)
        .id();
    let mut runner = scenario.build();
    let result = runner.cast(respite).target_object(subject).resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[subject], Zone::Exile);
    result.assert_zone(&[respite], Zone::Graveyard);
    result.assert_zone(&[priest, decoy], Zone::Battlefield);
    for id in [subject, decoy, priest] {
        result.assert_counters(id, CounterType::Plus1Plus1, 0);
        result.assert_tapped(id, false);
    }
}

#[test]
fn respite_chooses_its_branch_once_after_the_as_enters_answer() {
    for owner in [P0, P1] {
        let (mut runner, respite, subject, decoy) = respite_setup(owner, VOICE_OF_ALL_ENTRY);
        let mut cast = runner.cast(respite).target_object(subject).commit();
        let options = (0..10)
            .find_map(|_| match &cast.state().waiting_for {
                WaitingFor::NamedChoice {
                    player, options, ..
                } => {
                    assert_eq!(*player, owner);
                    Some(options.clone())
                }
                WaitingFor::Priority { .. } => {
                    cast.act(GameAction::PassPriority).expect("priority passes");
                    None
                }
                other => panic!("unexpected prompt {other:?}"),
            })
            .expect("the return pauses on the entry choice");
        assert_eq!(cast.state().objects[&subject].zone, Zone::Exile);
        assert_eq!(counters(cast.state(), subject), 0);
        assert!(!cast.state().objects[&subject].tapped);
        assert_eq!(counters(cast.state(), decoy), 0);
        assert!(!cast.state().objects[&decoy].tapped);
        let choice = options
            .into_iter()
            .find(|option| option.eq_ignore_ascii_case("black"))
            .unwrap();
        cast.act(GameAction::ChooseOption { choice })
            .expect("color answer resumes the return");
        let result = cast.resolve();
        assert_cast_settled(&result);
        result.assert_zone(&[subject], Zone::Battlefield);
        result.assert_zone(&[respite], Zone::Graveyard);
        result.assert_counters(subject, CounterType::Plus1Plus1, u32::from(owner == P0));
        result.assert_tapped(subject, owner == P1);
        result.assert_counters(decoy, CounterType::Plus1Plus1, 0);
        result.assert_tapped(decoy, false);
    }
}
