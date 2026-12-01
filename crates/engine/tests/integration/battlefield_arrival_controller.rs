use engine::game::combat::AttackTarget;
use engine::game::merge::MergeSide;
use engine::game::scenario::{CastCommit, CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCondition, ChoiceType, ControllerRef, DelayedTriggerCondition, Effect, TargetFilter,
    TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::game_state::{BatchDeliveryStage, CastingVariant, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::ResolutionFrame;
use engine::types::zones::Zone;
use engine::types::GameEvent;

const PHELIA: &str = "Flash\nWhenever Phelia attacks, exile up to one other target nonland permanent. At the beginning of the next end step, return that card to the battlefield under its owner's control. If it entered under your control, put a +1/+1 counter on Phelia.";
const RESPITE: &str = "Exile target nonlegendary creature, then return it to the battlefield under its owner's control. If it entered under your control, put a +1/+1 counter on it. Otherwise, tap it.\nFlashback {1}{W}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn phelia_attack(owner: PlayerId, token: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase_scenario();
    let subject = scenario.add_creature(owner, "Subject", 2, 2).id();
    phelia_attack_with(scenario, subject, token)
}

fn main_phase_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn phelia_attack_with(
    mut scenario: GameScenario,
    subject: ObjectId,
    token: bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let phelia = scenario
        .add_creature(P0, "Phelia, Exuberant Shepherd", 2, 2)
        .as_legendary()
        .from_oracle_text(PHELIA)
        .id();
    let mut runner = scenario.build();
    if token {
        runner
            .state_mut()
            .objects
            .get_mut(&subject)
            .unwrap()
            .is_token = true;
    }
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
fn phelia_counts_xantchas_arrival_controller_instead_of_its_owner() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    // CR 110.2: Xantcha's entry replacement gives it to the owner's sole
    // opponent in each row, so ownership predicts the opposite outcome.
    for (owner, arrival_controller, expected_counters) in [(P0, P1, 0), (P1, P0, 1)] {
        let mut scenario = main_phase_scenario();
        let xantcha =
            scenario.add_real_card(owner, "Xantcha, Sleeper Agent", Zone::Battlefield, db);
        let (mut runner, phelia, _) = phelia_attack_with(scenario, xantcha, false);
        resolve_end_step(&mut runner);
        let arrived = &runner.state().objects[&xantcha];
        assert_eq!(arrived.zone, Zone::Battlefield);
        assert_eq!(arrived.owner, owner);
        assert_eq!(arrived.controller, arrival_controller);
        assert_eq!(counters(runner.state(), phelia), expected_counters);
    }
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
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase_scenario();
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::White);
    let subject = scenario.add_creature(P0, "Subject", 2, 2).id();
    let (mut runner, phelia, _) = phelia_attack_with(scenario, subject, false);
    let before = runner.state().objects[&phelia].incarnation;
    let result = runner.cast(cloudshift).target_object(phelia).resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[cloudshift], Zone::Graveyard);
    result.assert_zone(&[phelia], Zone::Battlefield);
    // CR 400.7: Cloudshift returns Phelia as a new object.
    assert_ne!(result.state().objects[&phelia].incarnation, before);
    resolve_end_step(&mut runner);
    assert_eq!(runner.state().objects[&subject].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&subject].controller, P0);
    assert_eq!(counters(runner.state(), phelia), 0);
}

fn assert_cast_settled(result: &CastOutcome) {
    assert_eq!(result.stack_size(), 0);
    assert!(result.state().resolution_stack.is_empty());
    assert!(matches!(
        result.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn add_respite(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Hallowed Respite", false, RESPITE)
        .id()
}

fn respite_setup(
    setup_subject: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = main_phase_scenario();
    let subject = setup_subject(&mut scenario);
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let respite = add_respite(&mut scenario);
    (scenario.build(), respite, subject, decoy)
}

#[test]
fn respite_branches_on_the_arrival_controller() {
    for owner in [P0, P1] {
        let (mut runner, respite, subject, decoy) =
            respite_setup(|scenario| scenario.add_creature(owner, "Recipient", 2, 2).id());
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

fn wait_for_counter_replacements(
    cast: &mut CastCommit<'_>,
    scales: ObjectId,
    evolution: ObjectId,
) -> usize {
    for _ in 0..10 {
        match &cast.state().waiting_for {
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                // CR 616.1: P0 orders the competing replacements for its creature.
                assert_eq!(*player, P0);
                assert_eq!(candidates.len(), 2);
                assert!(candidates
                    .iter()
                    .any(|candidate| candidate.source_id == evolution));
                return candidates
                    .iter()
                    .position(|candidate| candidate.source_id == scales)
                    .expect("Hardened Scales must be offered");
            }
            WaitingFor::Priority { .. } if !cast.state().stack.is_empty() => {
                cast.act(GameAction::PassPriority).expect("priority passes");
            }
            other => panic!("expected a counter replacement choice, got {other:?}"),
        }
    }
    panic!("did not reach the counter replacement choice");
}

#[test]
fn respite_resumes_its_rider_after_triskelions_entry_counter_choice() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase_scenario();
    let triskelion = scenario.add_real_card(P0, "Triskelion", Zone::Battlefield, db);
    let scales = scenario.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db);
    let evolution = scenario.add_real_card(P0, "Branching Evolution", Zone::Battlefield, db);
    let respite = add_respite(&mut scenario);
    let mut runner = scenario.build();
    let before = runner.state().objects[&triskelion].incarnation;
    let mut cast = runner.cast(respite).target_object(triskelion).commit();
    let index = wait_for_counter_replacements(&mut cast, scales, evolution);
    let entry_answer = cast.act(GameAction::ChooseReplacement { index }).unwrap();
    assert!(
        matches!(
            entry_answer.waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "the entry answer must surface the rider's replacement choice"
    );

    let index = wait_for_counter_replacements(&mut cast, scales, evolution);
    assert_ne!(cast.state().objects[&triskelion].incarnation, before);
    assert_eq!(counters(cast.state(), triskelion), 8);
    let rider_answer = cast.act(GameAction::ChooseReplacement { index }).unwrap();
    assert!(
        matches!(
            rider_answer.waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "after the rider answer: {:?}, frames: {:?}, counters: {}",
        rider_answer.waiting_for,
        cast.state()
            .resolution_stack
            .iter()
            .map(|frame| frame.kind())
            .collect::<Vec<_>>(),
        counters(cast.state(), triskelion)
    );
    assert_eq!(counters(cast.state(), triskelion), 12);
    assert!(cast.state().stack.is_empty());
    assert!(
        cast.state().resolution_stack.is_empty(),
        "the rider answer must retire the resolution frames: {:?}",
        cast.state()
            .resolution_stack
            .iter()
            .map(|frame| frame.kind())
            .collect::<Vec<_>>()
    );
    assert!(cast.state().resolving_stack_entry.is_none());

    let result = cast.resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[respite], Zone::Graveyard);
    result.assert_zone(&[triskelion], Zone::Battlefield);
    result.assert_controls(P0, triskelion);
    // CR 616.1 + CR 608.2c: Scales first on each placement gives (3+1)*2 + (1+1)*2.
    result.assert_counters(triskelion, CounterType::Plus1Plus1, 12);
}

fn count_taps<'a>(events: impl Iterator<Item = &'a GameEvent>, subject: ObjectId) -> usize {
    events
        .filter(|event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == subject))
        .count()
}

#[test]
fn respite_defers_the_merged_returns_tap_until_after_the_counter_choice() {
    let mut scenario = main_phase_scenario();
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let xantcha = scenario.add_real_card(P0, "Xantcha, Sleeper Agent", Zone::Hand, db);
    let scales = scenario.add_real_card(P0, "Hardened Scales", Zone::Hand, db);
    let evolution = scenario.add_real_card(P0, "Branching Evolution", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [ManaType::Green; 8]
            .into_iter()
            .chain([ManaType::Black, ManaType::Red])
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let respite = add_respite(&mut scenario);
    let mut runner = scenario.build();
    let result = runner.cast(xantcha).resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[xantcha], Zone::Battlefield);
    result.assert_controls(P1, xantcha);

    // CR 702.140a: P0 can mutate onto the P1-controlled Xantcha because both cards have the same owner.
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(xantcha)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&xantcha].merged_components,
        [gemrazer, xantcha]
    );
    assert_eq!(runner.state().objects[&xantcha].controller, P1);

    // Cast these after the merge so the mutate trigger has no legal target.
    for enchantment in [scales, evolution] {
        let result = runner.cast(enchantment).resolve();
        assert_cast_settled(&result);
        result.assert_zone(&[enchantment], Zone::Battlefield);
        result.assert_controls(P0, enchantment);
    }

    let before = [gemrazer, xantcha].map(|id| runner.state().objects[&id].incarnation);
    let mut cast = runner.cast(respite).target_object(xantcha).commit();
    let index = wait_for_counter_replacements(&mut cast, scales, evolution);
    assert_eq!(cast.state().objects[&xantcha].zone, Zone::Battlefield);
    assert_eq!(cast.state().objects[&xantcha].controller, P1);
    assert!(!cast.state().objects[&xantcha].tapped);
    let answer = cast.act(GameAction::ChooseReplacement { index }).unwrap();

    let result = cast.resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[respite], Zone::Graveyard);
    // CR 730.3c: both components return as new objects.
    result.assert_zone(&[gemrazer, xantcha], Zone::Battlefield);
    for (id, incarnation) in [gemrazer, xantcha].into_iter().zip(before) {
        assert_ne!(result.state().objects[&id].incarnation, incarnation);
    }
    result.assert_controls(P0, gemrazer);
    result.assert_counters(gemrazer, CounterType::Plus1Plus1, 4);
    result.assert_tapped(gemrazer, false);
    result.assert_controls(P1, xantcha);
    result.assert_counters(xantcha, CounterType::Plus1Plus1, 0);
    result.assert_tapped(xantcha, true);
    assert_eq!(
        count_taps(answer.events.iter().chain(result.events()), xantcha),
        1
    );
}

#[test]
fn respite_counters_each_component_after_a_merged_returns_color_choice() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase_scenario();
    let voice = scenario.add_real_card(P0, "Voice of All", Zone::Hand, db);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let respite = add_respite(&mut scenario);
    scenario.with_mana_pool(
        P0,
        [ManaType::White; 4]
            .into_iter()
            .chain([ManaType::Green; 3])
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    let result = runner.cast(voice).choose_option("Black").resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[voice], Zone::Battlefield);
    assert_eq!(
        result.state().objects[&voice].chosen_color(),
        Some(ManaColor::Black)
    );

    // CR 702.140a: Voice of All is a non-Human creature with the same owner as Gemrazer.
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(voice)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    // Gemrazer's mutate trigger has no legal target on this battlefield.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&voice].merged_components,
        [gemrazer, voice]
    );

    let paused = runner.cast(respite).target_object(voice).resolve();
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::Color { .. },
        options,
        ..
    } = paused.final_waiting_for()
    else {
        panic!(
            "expected Voice of All's return color choice, got {:?}",
            paused.final_waiting_for()
        );
    };
    // CR 614.12a: Voice of All chooses before entering, while Respite's return is pending.
    paused.assert_zone(&[gemrazer, voice], Zone::Exile);
    assert!(
        paused.state().resolution_stack.iter().any(|frame| matches!(
            frame,
            ResolutionFrame::BatchDelivery(batch)
                if batch.staged.as_ref().is_some_and(|staged| {
                    staged.stage == BatchDeliveryStage::Approving
                        && staged.asking.is_some_and(|member| member.object_id == voice)
                })
        )),
        "the staged return must await Voice of All's entry replacement choice"
    );
    assert_eq!(
        paused
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(respite)
    );
    assert!(paused
        .state()
        .objects
        .keys()
        .all(|&id| counters(paused.state(), id) == 0));
    let choice = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case("red"))
        .expect("red must be offered")
        .clone();
    runner.act(GameAction::ChooseOption { choice }).unwrap();

    let state = runner.state();
    // CR 730.3c: Respite finds both components and applies its counter instruction to each.
    for id in [gemrazer, voice] {
        let permanent = &state.objects[&id];
        assert_eq!(permanent.zone, Zone::Battlefield);
        assert_eq!(permanent.controller, P0);
        assert!(permanent.merged_components.is_empty());
        assert_eq!(counters(state, id), 1);
        assert!(!permanent.tapped);
    }
    assert_eq!(state.objects[&voice].chosen_color(), Some(ManaColor::Red));
    assert_eq!(state.objects[&respite].zone, Zone::Graveyard);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
}

#[test]
fn respite_counters_each_component_after_a_merged_returns_counter_choice() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase_scenario();
    let triskelion = scenario.add_real_card(P0, "Triskelion", Zone::Hand, db);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let scales = scenario.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db);
    let evolution = scenario.add_real_card(P0, "Branching Evolution", Zone::Battlefield, db);
    let respite = add_respite(&mut scenario);
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless; 7]
            .into_iter()
            .chain([
                ManaType::Green,
                ManaType::Green,
                ManaType::White,
                ManaType::Blue,
            ])
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    let mut cast = runner.cast(triskelion).commit();
    let index = wait_for_counter_replacements(&mut cast, scales, evolution);
    cast.act(GameAction::ChooseReplacement { index }).unwrap();
    let result = cast.resolve();
    assert_cast_settled(&result);
    result.assert_zone(&[triskelion], Zone::Battlefield);
    result.assert_counters(triskelion, CounterType::Plus1Plus1, 8);

    // CR 702.140a: Triskelion is a non-Human creature with the same owner as Gemrazer.
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(triskelion)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&triskelion].merged_components,
        [gemrazer, triskelion]
    );
    let before = runner.state().objects[&triskelion].incarnation;

    let mut cast = runner.cast(respite).target_object(triskelion).commit();
    let index = wait_for_counter_replacements(&mut cast, scales, evolution);
    assert!(matches!(
        cast.state().resolution_stack.last(),
        Some(ResolutionFrame::CounterAdditions(_))
    ));
    assert!(cast.state().resolution_stack.iter().any(|frame| matches!(
        frame,
        ResolutionFrame::BatchDelivery(batch)
            if batch.staged.as_ref().is_some_and(|staged| staged.stage == BatchDeliveryStage::Delivering)
                && batch.paused_current.is_some()
    )));
    let entry_answer = cast.act(GameAction::ChooseReplacement { index }).unwrap();
    assert_eq!(counters(cast.state(), triskelion), 8);
    assert!(
        matches!(
            entry_answer.waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "the staged return must pass both arrivals to the rider after the entry answer"
    );

    // CR 730.3c + CR 616.1: each returned component gets its own replacement choice.
    for _ in 0..2 {
        let index = wait_for_counter_replacements(&mut cast, scales, evolution);
        cast.act(GameAction::ChooseReplacement { index }).unwrap();
    }
    let state = cast.state();
    assert_ne!(state.objects[&triskelion].incarnation, before);
    for (id, expected_counters) in [(triskelion, 12), (gemrazer, 4)] {
        let permanent = &state.objects[&id];
        assert_eq!(permanent.zone, Zone::Battlefield);
        assert_eq!(permanent.controller, P0);
        assert!(permanent.merged_components.is_empty());
        assert!(!permanent.tapped);
        assert_eq!(counters(state, id), expected_counters);
    }
    assert_eq!(state.objects[&respite].zone, Zone::Graveyard);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
}

#[test]
fn respite_replaced_return_leaves_the_recipient_and_decoy_untouched() {
    let mut scenario = main_phase_scenario();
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
    let respite = add_respite(&mut scenario);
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
fn respite_chooses_its_branch_once_after_voice_of_alls_color_choice() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    for owner in [P0, P1] {
        let (mut runner, respite, subject, decoy) = respite_setup(|scenario| {
            let subject = scenario.add_real_card(owner, "Voice of All", Zone::Battlefield, db);
            // Scenario placement bypasses the initial color choice and restores
            // priority to the owner of the placed permanent.
            scenario.at_phase(Phase::PreCombatMain);
            subject
        });
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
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
        // CR 614.12a: the color choice happens before Voice of All enters.
        assert_eq!(cast.state().objects[&subject].zone, Zone::Exile);
        assert_eq!(counters(cast.state(), subject), 0);
        assert!(!cast.state().objects[&subject].tapped);
        assert_eq!(counters(cast.state(), decoy), 0);
        assert!(!cast.state().objects[&decoy].tapped);
        let choice = options
            .into_iter()
            .find(|option| option.eq_ignore_ascii_case("black"))
            .unwrap();
        let answer = cast
            .act(GameAction::ChooseOption { choice })
            .expect("color answer resumes the return");
        let result = cast.resolve();
        assert_cast_settled(&result);
        result.assert_zone(&[subject], Zone::Battlefield);
        assert_eq!(
            result.state().objects[&subject].chosen_color(),
            Some(ManaColor::Black)
        );
        result.assert_zone(&[respite], Zone::Graveyard);
        result.assert_counters(subject, CounterType::Plus1Plus1, u32::from(owner == P0));
        result.assert_tapped(subject, owner == P1);
        assert_eq!(
            count_taps(answer.events.iter().chain(result.events()), subject),
            usize::from(owner == P1)
        );
        result.assert_counters(decoy, CounterType::Plus1Plus1, 0);
        result.assert_tapped(decoy, false);
    }
}
