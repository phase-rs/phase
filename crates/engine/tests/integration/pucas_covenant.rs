use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ORACLE: &str = "Whenever a creature you control with a counter on it dies, you may return another target permanent card with mana value less than or equal to the number of counters on that creature from your graveyard to your hand. Do this only once each turn.";

fn scenario(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_enchantment_from_oracle(P0, "Puca's Covenant", ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"));
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn graveyard_card(scenario: &mut GameScenario, name: &str, mana: &str) -> ObjectId {
    scenario
        .add_creature_to_graveyard(P0, name, 1, 1)
        .with_mana_cost(parse_mtgjson_mana_cost(mana))
        .id()
}

fn dying_creature(scenario: &mut GameScenario, name: &str, counters: u32) -> ObjectId {
    let id = scenario
        .add_creature(P0, name, 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
        .id();
    scenario.with_counter(id, CounterType::Generic("fungus".into()), counters);
    id
}

fn target_pool(runner: &mut GameRunner) -> Vec<TargetRef> {
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                player,
                target_slots,
                selection,
                ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(selection.current_slot, 0);
                return target_slots[0].legal_targets.clone();
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner.act(GameAction::OrderTriggers { order }).unwrap();
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("expected Covenant target selection, got {other:?}"),
        }
    }
    panic!("Covenant did not ask for a target")
}

fn choose_target(runner: &mut GameRunner, id: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        })
        .unwrap();
}

fn answer_optional(runner: &mut GameRunner, accept: bool) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .unwrap();
                return;
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref other => panic!("expected Covenant's optional return, got {other:?}"),
        }
    }
    panic!("Covenant did not offer its optional return")
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn single_death(grave_cost: &str, over_cost: &str) {
    let mut scenario = scenario(&[ManaType::Black, ManaType::Black, ManaType::Colorless]);
    let dying = dying_creature(&mut scenario, "Dying creature", 1);
    scenario.with_counter(dying, CounterType::Plus1Plus1, 2);
    let at_cap = graveyard_card(&mut scenario, "At cap", grave_cost);
    let over_cap = graveyard_card(&mut scenario, "Over cap", over_cost);
    let below_cap = graveyard_card(&mut scenario, "Below cap", "{2}");
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
        .id();

    let mut runner = scenario.build();
    runner.cast(murder).target_object(dying).commit();
    let pool = target_pool(&mut runner);
    assert_eq!(pool.len(), 2, "{pool:?}");
    assert!(pool.contains(&TargetRef::Object(at_cap)));
    assert!(pool.contains(&TargetRef::Object(below_cap)));
    assert!(!pool.contains(&TargetRef::Object(over_cap)));
    assert!(!pool.contains(&TargetRef::Object(dying)));
    choose_target(&mut runner, at_cap);
    answer_optional(&mut runner, true);
    assert_finished(&runner);
    assert_eq!(runner.state().objects[&at_cap].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&over_cap].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&dying].zone, Zone::Graveyard);
}

#[test]
fn covenant_offers_a_card_at_the_counter_cap() {
    single_death("{3}", "{4}");
}

#[test]
fn covenant_counts_x_as_zero_for_cards_in_the_graveyard() {
    single_death("{3}", "{4}");
    single_death("{X}{3}", "{X}{4}");
}

fn simultaneous_deaths() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario(&[
        ManaType::White,
        ManaType::White,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let low = dying_creature(&mut scenario, "Low counter total", 2);
    let high = dying_creature(&mut scenario, "High counter total", 4);
    let shared = graveyard_card(&mut scenario, "Below both caps", "{2}");
    let between = graveyard_card(&mut scenario, "Between caps", "{3}");
    let wrath = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Wrath of God",
            false,
            "Destroy all creatures. They can't be regenerated.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}{W}"))
        .id();
    let mut runner = scenario.build();
    runner.cast(wrath).commit();

    let mut saw_high_firing = false;
    let mut saw_low_firing = false;
    let mut chosen = Vec::new();
    for _ in 0..2 {
        let pool = target_pool(&mut runner);
        assert!(pool.contains(&TargetRef::Object(shared)));
        let target = if pool.contains(&TargetRef::Object(between)) {
            assert!(!saw_high_firing, "{pool:?}");
            saw_high_firing = true;
            assert_eq!(pool.len(), 3, "{pool:?}");
            assert!(pool.contains(&TargetRef::Object(low)));
            assert!(!pool.contains(&TargetRef::Object(high)));
            between
        } else {
            assert!(!saw_low_firing, "{pool:?}");
            saw_low_firing = true;
            assert_eq!(pool.len(), 2, "{pool:?}");
            assert!(pool.contains(&TargetRef::Object(high)));
            assert!(!pool.contains(&TargetRef::Object(low)));
            shared
        };
        choose_target(&mut runner, target);
        chosen.push(target);
    }
    assert!(saw_high_firing && saw_low_firing);
    assert_eq!(runner.state().stack.len(), 2);
    (runner, chosen[1], chosen[0])
}

#[test]
fn covenant_simultaneous_firings_have_separate_caps_and_exclusions() {
    let (mut runner, top, bottom) = simultaneous_deaths();
    answer_optional(&mut runner, false);
    answer_optional(&mut runner, false);
    assert_finished(&runner);
    assert_eq!(runner.state().objects[&top].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bottom].zone, Zone::Graveyard);
}

#[test]
fn covenant_declining_leaves_the_action_available_but_accepting_spends_it() {
    let (mut runner, top, bottom) = simultaneous_deaths();
    answer_optional(&mut runner, false);
    answer_optional(&mut runner, true);
    assert_finished(&runner);
    assert_eq!(runner.state().objects[&top].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bottom].zone, Zone::Hand);

    let (mut runner, top, bottom) = simultaneous_deaths();
    answer_optional(&mut runner, true);
    runner.advance_until_stack_empty();
    assert_finished(&runner);
    assert_eq!(runner.state().objects[&top].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bottom].zone, Zone::Graveyard);
}
