use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const TEZZERET: &str = "Whenever an artifact you control enters, put a loyalty counter on Tezzeret.\n[0]: Untap target artifact or creature. If it's an artifact creature, put a +1/+1 counter on it.\n[−3]: Search your library for an artifact card with mana value 1 or less, reveal it, put it into your hand, then shuffle.\n[−7]: You get an emblem with \"At the beginning of combat on your turn, put three +1/+1 counters on target artifact you control. If it's not a creature, it becomes a 0/0 Robot artifact creature.\"";
const LOST_ISLE_CALLING: &str = "Whenever you scry, put a verse counter on this enchantment.\n{4}{U}{U}, Exile this enchantment: Draw a card for each verse counter on this enchantment. If it had seven or more verse counters on it, take an extra turn after this one. Activate only as a sorcery.";

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0));
}

fn announce(runner: &mut GameRunner, source: ObjectId, effect: impl Fn(&Effect) -> bool) {
    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| effect(&ability.effect))
        .expect("the printed activation parsed");
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("legal activation");
}

fn tezzeret_board(target_name: &str) -> (GameScenario, ObjectId, ObjectId) {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_planeswalker_from_oracle(P0, "Tezzeret, Cruel Captain", "Tezzeret", 4, TEZZERET)
        .id();
    let target = scenario.add_real_card(P0, target_name, Zone::Battlefield, db);
    // A second legal object prevents the loyalty path from auto-picking the sole target.
    scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    (scenario, source, target)
}

fn select_tezzeret_target(runner: &mut GameRunner, source: ObjectId, target: ObjectId) {
    runner.state_mut().objects.get_mut(&target).unwrap().tapped = true;
    announce(runner, source, |effect| {
        matches!(effect, Effect::SetTapState { .. })
    });
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Tezzeret must ask for its announced target: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1, "the rider reuses the announced slot");
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(target)));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(target)],
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&target].tapped);
}

fn assert_tezzeret_payoff(runner: &GameRunner, target: ObjectId, counters: u32) {
    assert_settled(runner);
    let object = &runner.state().objects[&target];
    assert!(!object.tapped, "the untap instruction resolved");
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        counters
    );
}

#[test]
fn tezzeret_untaps_and_adds_a_counter_to_an_artifact_creature() {
    let (scenario, source, target) = tezzeret_board("Ornithopter");
    let mut runner = scenario.build();
    select_tezzeret_target(&mut runner, source, target);
    runner.resolve_top();
    assert_tezzeret_payoff(&runner, target, 1);
}

#[test]
fn tezzeret_untaps_a_noncreature_artifact_without_adding_a_counter() {
    let (scenario, source, target) = tezzeret_board("Sol Ring");
    let mut runner = scenario.build();
    select_tezzeret_target(&mut runner, source, target);
    runner.resolve_top();
    assert_tezzeret_payoff(&runner, target, 0);
}

#[test]
fn tezzeret_untaps_a_nonartifact_creature_without_adding_a_counter() {
    let (scenario, source, target) = tezzeret_board("Grizzly Bears");
    let mut runner = scenario.build();
    select_tezzeret_target(&mut runner, source, target);
    runner.resolve_top();
    assert_tezzeret_payoff(&runner, target, 0);
}

#[test]
fn tezzeret_checks_the_artifact_creature_type_at_resolution() {
    let (mut scenario, source, target) = tezzeret_board("Sol Ring");
    // Relic's Roar is cast at instant speed after Tezzeret's target is announced.
    let roar = scenario
        .add_spell_to_hand_from_oracle(P0, "Relic's Roar", true,
            "Until end of turn, target artifact or creature becomes a Dinosaur artifact creature with base power and toughness 4/3 in addition to its other types.")
        .with_mana_cost(ManaCost::Cost { shards: vec![ManaCostShard::Blue], generic: 0 })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    select_tezzeret_target(&mut runner, source, target);
    assert!(!runner.state().objects[&target]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    let mut committed = runner.cast(roar).target_object(target).commit();
    for _ in 0..2 {
        committed.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&target]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    runner.resolve_top();
    assert_tezzeret_payoff(&runner, target, 1);
}

fn lost_isle_activation(verse: u32, extra_counter: bool) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_enchantment_from_oracle(P0, "Lost Isle Calling", LOST_ISLE_CALLING)
        .id();
    scenario.with_counter(source, parse_counter_type("verse"), verse);
    if extra_counter {
        scenario.with_counter(source, parse_counter_type("charge"), 1);
    }
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    for _ in 0..8 {
        scenario.add_land_to_library_top(P0, "Island");
    }
    let mut runner = scenario.build();
    let incarnation = runner.state().objects[&source].incarnation;
    let hand_count = runner.state().players[P0.0 as usize].hand.len();
    announce(&mut runner, source, |effect| {
        matches!(effect, Effect::Draw { .. })
    });
    let exiled = &runner.state().objects[&source];
    assert_eq!(exiled.zone, Zone::Exile, "exile is paid during activation");
    assert_ne!(exiled.incarnation, incarnation);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().players[P0.0 as usize].hand.len(), hand_count);
    runner.resolve_top();
    assert_settled(&runner);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len() - hand_count,
        verse as usize
    );
    runner
}

#[test]
fn lost_isle_calling_seven_verse_counters_draw_and_grant_an_extra_turn() {
    let runner = lost_isle_activation(7, false);
    assert_eq!(runner.state().extra_turns.len(), 1);
    assert_eq!(runner.state().extra_turns[0].player, P0);
}

#[test]
fn lost_isle_calling_six_verse_counters_draw_without_an_extra_turn() {
    let runner = lost_isle_activation(6, true);
    assert!(
        runner.state().extra_turns.is_empty(),
        "the unrelated counter cannot satisfy the verse threshold"
    );
}

#[test]
fn printed_faces_have_no_coverage_gaps() {
    let db = shared_card_db().expect("printed card fixture");
    for name in [
        "Tezzeret, Cruel Captain",
        "Lost Isle Calling",
        "Treasure Map",
        "Hostile Hostel",
    ] {
        let face = db.get_face_by_name(name).expect("printed face");
        assert!(
            engine::game::coverage::card_face_gaps(face).is_empty(),
            "{name}: {:?}",
            engine::game::coverage::card_face_gaps(face)
        );
    }
}
