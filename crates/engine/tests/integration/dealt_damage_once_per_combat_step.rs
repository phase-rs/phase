//! CR 510.2 + CR 510.4 + CR 603.2c: a recipient's combat damage in one
//! step is one trigger occurrence and supplies its total to resolution.

use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, TrustedGameStateEnvelope, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use super::rules::{run_combat, run_combat_and_collect_events};
use crate::support::shared_card_db;

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed card fixture"),
    )
}

fn mana(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        colors
            .iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn double_blockers(scenario: &mut GameScenario, recipient: ObjectId) -> Vec<(ObjectId, ObjectId)> {
    vec![
        (
            printed(scenario, P1, "Grizzly Bears", Zone::Battlefield),
            recipient,
        ),
        (
            printed(scenario, P1, "Centaur Courser", Zone::Battlefield),
            recipient,
        ),
    ]
}

fn reload(runner: &GameRunner) -> GameRunner {
    let save = TrustedGameStateEnvelope::capture(runner.state().clone());
    let json = serde_json::to_vec(&save).expect("save the live game");
    let restored: TrustedGameStateEnvelope =
        serde_json::from_slice(&json).expect("restore the live game");
    GameRunner::from_state(restored.into_game_state())
}

fn choose_player(runner: &mut GameRunner, player: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("choose a player as the trigger target");
}

fn totals(runner: &GameRunner, source: ObjectId) -> Vec<Option<u32>> {
    runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id,
                damage_total,
                ..
            } if *source_id == source => Some(*damage_total),
            _ => None,
        })
        .collect()
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: current } if current == player)
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass to player");
    }
    panic!("did not reach priority for {player:?}");
}

#[test]
fn reckoner_double_block_has_one_five_damage_trigger_across_saves() {
    let mut scenario = main_phase();
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let blocks = double_blockers(&mut scenario, reckoner);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![reckoner], blocks);
    assert_eq!(
        runner
            .state()
            .pending_trigger
            .as_ref()
            .unwrap()
            .damage_total,
        Some(5)
    );

    let mut runner = reload(&runner);
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(5)]);
    let mut restored = reload(&runner);
    restored.advance_until_stack_empty();
    assert_eq!(restored.life(P1), 15);
    assert!(restored.state().stack.is_empty());
    assert!(restored.state().current_trigger_damage_total.is_none());

    let mut legacy =
        serde_json::to_value(TrustedGameStateEnvelope::capture(runner.state().clone()))
            .expect("serialize a Reckoner firing");
    let entry = legacy["state"]["stack"][0]["kind"]["data"]
        .as_object_mut()
        .expect("serialized triggered ability");
    assert!(entry.remove("damage_total").is_some());
    let legacy: TrustedGameStateEnvelope =
        serde_json::from_value(legacy).expect("older stacked firing loads");
    let mut legacy = GameRunner::from_state(legacy.into_game_state());
    assert_eq!(totals(&legacy, reckoner), vec![None]);
    legacy.advance_until_stack_empty();
    let first_source_amount = runner.state().stack[0].kind.clone();
    let StackEntryKind::TriggeredAbility {
        trigger_event: Some(GameEvent::DamageDealt { amount, .. }),
        ..
    } = first_source_amount
    else {
        panic!("a representative combat damage record is retained");
    };
    assert_eq!(legacy.life(P1), 20 - amount as i32);
}

#[test]
fn separate_shocks_each_fire_for_two() {
    let mut scenario = main_phase();
    mana(&mut scenario, P0, &[ManaType::Red; 2]);
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let shocks = [
        printed(&mut scenario, P0, "Shock", Zone::Hand),
        printed(&mut scenario, P0, "Shock", Zone::Hand),
    ];
    let mut runner = scenario.build();

    for (index, shock) in shocks.into_iter().enumerate() {
        runner.cast(shock).target_object(reckoner).commit();
        runner.pass_both_players();
        choose_player(&mut runner, P1);
        assert_eq!(totals(&runner, reckoner), vec![Some(2)]);
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P1), 20 - 2 * (index as i32 + 1));
    }
}

#[test]
fn repeated_damage_mode_keeps_two_noncombat_firings() {
    let mut scenario = main_phase();
    mana(&mut scenario, P0, &[ManaType::Red; 4]);
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let confluence = printed(&mut scenario, P0, "Fiery Confluence", Zone::Hand);
    let mut runner = scenario.build();

    runner.cast(confluence).modes(&[0, 0, 1]).commit();
    runner.pass_both_players();
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        assert_eq!(triggers.len(), 2);
        runner
            .act(GameAction::OrderTriggers { order: vec![0, 1] })
            .unwrap();
    }
    choose_player(&mut runner, P1);
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(1), Some(1)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 16);
}

#[test]
fn double_strike_creates_two_separate_damage_occurrences() {
    let mut scenario = main_phase();
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let ace = printed(&mut scenario, P1, "Fencing Ace", Zone::Battlefield);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    run_combat(
        &mut runner,
        vec![reckoner],
        vec![(ace, reckoner), (bears, reckoner)],
    );
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(1)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 19);
    runner.pass_combat_damage_window();
    // The regular damage step needs an assignment for the two remaining blockers.
    let WaitingFor::AssignCombatDamage { .. } = runner.state().waiting_for else {
        panic!(
            "expected regular damage assignment, got {:?}",
            runner.state().waiting_for
        );
    };
    runner
        .act(GameAction::AssignCombatDamage {
            mode: engine::types::game_state::CombatDamageAssignmentMode::Normal,
            assignments: vec![(ace, 1), (bears, 2)],
            trample_damage: 0,
            controller_damage: 0,
        })
        .expect("assign regular combat damage");
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(3)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 16);
}

#[test]
fn optional_nantuko_reloads_and_resumes_the_full_total() {
    let mut scenario = main_phase();
    let nantuko = printed(&mut scenario, P0, "Broodhatch Nantuko", Zone::Battlefield);
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let shock = printed(&mut scenario, P0, "Shock", Zone::Hand);
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::Red);
    let blocks = double_blockers(&mut scenario, nantuko);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![nantuko], blocks);
    assert_eq!(totals(&runner, nantuko), vec![Some(5)]);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ));
    let mut runner = reload(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_eq!(
        runner
            .battlefield_names()
            .iter()
            .filter(|name| *name == "Insect Token")
            .count(),
        5
    );
    assert!(runner.state().current_trigger_damage_total.is_none());

    runner.cast(shock).target_object(reckoner).commit();
    runner.pass_both_players();
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(2)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 18);
}

#[test]
fn sun_droplet_gets_the_sum_from_two_unblocked_attackers() {
    let mut scenario = main_phase();
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let droplet = printed(&mut scenario, P1, "Sun Droplet", Zone::Battlefield);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![bears, courser], vec![]);
    assert_eq!(totals(&runner, droplet), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&droplet].counters(Reader::Outside)
            [&CounterType::Generic("charge".to_owned())],
        5
    );
    assert_eq!(runner.life(P1), 15);
}

#[test]
fn ripjaw_raptor_draws_once_after_two_blockers_deal_five() {
    let mut scenario = main_phase();
    let raptor = printed(&mut scenario, P0, "Ripjaw Raptor", Zone::Battlefield);
    let blocks = double_blockers(&mut scenario, raptor);
    scenario.with_library_top(P0, &["Forest", "Mountain"]);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![raptor], blocks);
    assert_eq!(totals(&runner, raptor), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), 1);
}

#[test]
fn arcbond_reads_one_total_and_remains_installed_for_the_next_hit() {
    let mut scenario = main_phase();
    mana(&mut scenario, P0, &[ManaType::Red; 3]);
    let arcbond = printed(&mut scenario, P0, "Arcbond", Zone::Hand);
    let giant = printed(&mut scenario, P0, "Colossus of Sardia", Zone::Battlefield);
    let blocks = double_blockers(&mut scenario, giant);
    let shock = printed(&mut scenario, P1, "Shock", Zone::Hand);
    scenario.add_basic_land(P1, engine::types::mana::ManaColor::Red);
    let mut runner = scenario.build();

    runner.cast(arcbond).target_object(giant).resolve();
    run_combat(&mut runner, vec![giant], blocks);
    assert_eq!(totals(&runner, arcbond), vec![Some(5)]);
    let p1_life = runner.life(P1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 15);
    assert_eq!(runner.life(P1), p1_life - 5);

    pass_to(&mut runner, P1);
    runner.cast(shock).target_object(giant).commit();
    runner.pass_both_players();
    assert_eq!(totals(&runner, arcbond), vec![Some(2)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 13);
    assert_eq!(runner.life(P1), p1_life - 7);
}

#[test]
fn moonlight_hunt_still_sums_whole_event_thresholds() {
    let mut scenario = main_phase();
    mana(&mut scenario, P0, &[ManaType::Green; 2]);
    printed(&mut scenario, P0, "Lone Wolf", Zone::Battlefield);
    printed(&mut scenario, P0, "Wandering Wolf", Zone::Battlefield);
    let bystander = printed(&mut scenario, P1, "Innocent Bystander", Zone::Battlefield);
    let hunt = printed(&mut scenario, P0, "Moonlight Hunt", Zone::Hand);
    let mut runner = scenario.build();

    runner.cast(hunt).target_object(bystander).commit();
    runner.pass_both_players();
    assert_eq!(totals(&runner, bystander), vec![Some(4)]);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner
            .battlefield_names()
            .iter()
            .filter(|name| *name == "Clue Token")
            .count(),
        1
    );
}

#[test]
fn wrathful_raptors_fires_once_for_each_dinosaur() {
    let mut scenario = main_phase();
    let raptors = printed(&mut scenario, P0, "Wrathful Raptors", Zone::Battlefield);
    let brontodon = printed(&mut scenario, P0, "Thrashing Brontodon", Zone::Battlefield);
    let mut blocks = double_blockers(&mut scenario, raptors);
    blocks.extend([
        (
            printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
            brontodon,
        ),
        (
            printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield),
            brontodon,
        ),
    ]);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![raptors, brontodon], blocks);
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!(
            "expected two distinct Dinosaur firings, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), 2);
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    choose_player(&mut runner, P1);
    choose_player(&mut runner, P1);
    let mut amounts = totals(&runner, raptors);
    amounts.sort_unstable();
    assert_eq!(amounts, vec![Some(4), Some(5)]);
    let before = runner.life(P1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), before - 9);
}

#[test]
fn hungering_hydra_blocking_two_creatures_adds_the_total_once() {
    let mut scenario = main_phase();
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let hydra = printed(&mut scenario, P1, "Hungering Hydra", Zone::Battlefield);
    printed(&mut scenario, P1, "High Ground", Zone::Battlefield);
    scenario.with_counter(hydra, CounterType::Plus1Plus1, 6);
    let mut runner = scenario.build();

    run_combat(
        &mut runner,
        vec![bears, courser],
        vec![(hydra, bears), (hydra, courser)],
    );
    assert_eq!(totals(&runner, hydra), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&hydra].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        11
    );
}

#[test]
fn collective_opponents_trigger_keeps_its_whole_batch_reading() {
    let mut scenario = main_phase();
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let fblthp = printed(
        &mut scenario,
        P0,
        "Fblthp, Impossibly Lost",
        Zone::Battlefield,
    );
    scenario.with_library_top(P0, &["Forest", "Mountain", "Island"]);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![bears, courser], vec![]);
    assert_eq!(totals(&runner, fblthp), vec![None]);
    assert_eq!(runner.life(P1), 15);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), 2);
}

#[test]
fn glyph_of_life_counts_only_damage_to_the_watched_wall() {
    let mut scenario = main_phase();
    let wall = printed(&mut scenario, P1, "Wall of Glare", Zone::Battlefield);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let unblocked = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let glyph = printed(&mut scenario, P0, "Glyph of Life", Zone::Hand);
    let shock = printed(&mut scenario, P0, "Shock", Zone::Hand);
    scenario.with_counter(wall, CounterType::Plus1Plus1, 2);
    mana(&mut scenario, P0, &[ManaType::White, ManaType::Red]);
    let mut runner = scenario.build();

    runner.cast(glyph).target_object(wall).resolve();
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner.cast(shock).target_object(wall).commit();
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        2
    );
    assert!(totals(&runner, glyph).is_empty());
    assert_eq!(runner.life(P0), 20);
    run_combat(
        &mut runner,
        vec![bears, courser, unblocked],
        vec![(wall, bears), (wall, courser)],
    );
    assert_eq!(totals(&runner, glyph), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 25);
    assert_eq!(runner.life(P1), 18);
}

// CR 120.9 + CR 510.2: Both sources damage the Wall simultaneously. Glyph
// counts only the attacking creature's share.
#[test]
fn glyph_of_life_excludes_redirected_blocker_damage_in_the_same_step() {
    let mut scenario = main_phase();
    let wall = printed(&mut scenario, P1, "Wall of Glare", Zone::Battlefield);
    let blocker = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let second_attacker = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let glyph = printed(&mut scenario, P0, "Glyph of Life", Zone::Hand);
    let harms_way = printed(&mut scenario, P0, "Harm's Way", Zone::Hand);
    mana(&mut scenario, P0, &[ManaType::White; 2]);
    let mut runner = scenario.build();

    runner.cast(glyph).target_object(wall).resolve();
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner.cast(harms_way).target_object(wall).commit();
    runner.pass_both_players();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Harm's Way's source choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(options.contains(&blocker));
    runner
        .act(GameAction::ChooseDamageSource { source: blocker })
        .unwrap();
    assert!(runner.state().stack.is_empty());

    let events = run_combat_and_collect_events(
        &mut runner,
        vec![courser, second_attacker],
        vec![(wall, courser), (blocker, second_attacker)],
    );
    let wall_hits: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(id),
                amount,
                is_combat: true,
                ..
            } if *id == wall => Some((*source_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(wall_hits.len(), 2);
    assert!(wall_hits.contains(&(courser, 3)));
    assert!(wall_hits.contains(&(blocker, 2)));
    assert_eq!(totals(&runner, glyph), vec![Some(3)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 23);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn pain_for_all_keeps_the_combat_total_after_the_damaged_creature_blinks() {
    let mut scenario = main_phase();
    scenario.with_life(P1, 40);
    let giant = printed(&mut scenario, P0, "Colossus of Sardia", Zone::Battlefield);
    let blocks = double_blockers(&mut scenario, giant);
    let slug = printed(&mut scenario, P1, "Catacomb Slug", Zone::Battlefield);
    let aura = printed(&mut scenario, P0, "Pain for All", Zone::Hand);
    let blink = printed(&mut scenario, P0, "Cloudshift", Zone::Hand);
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::White);
    mana(&mut scenario, P0, &[ManaType::Red; 3]);
    let mut runner = scenario.build();

    runner.cast(aura).target_object(giant).commit();
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(slug)],
        })
        .expect("choose the neutral target for the enter trigger");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(giant))
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    run_combat(&mut runner, vec![giant], blocks);
    assert_eq!(totals(&runner, aura), vec![Some(5)]);
    let before = runner.life(P1);
    let incarnation = runner.state().objects[&giant].incarnation;

    runner.cast(blink).target_object(giant).commit();
    runner.pass_both_players();
    assert_ne!(runner.state().objects[&giant].incarnation, incarnation);
    assert_eq!(totals(&runner, aura), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), before - 5);
}

#[test]
fn replacement_pause_keeps_printed_and_delayed_firings_until_the_step_completes() {
    let mut scenario = main_phase();
    let reckoner = printed(&mut scenario, P0, "Boros Reckoner", Zone::Battlefield);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let piker = printed(&mut scenario, P1, "Goblin Piker", Zone::Battlefield);
    printed(
        &mut scenario,
        P1,
        "Torbran, Thane of Red Fell",
        Zone::Battlefield,
    );
    let furnace = printed(&mut scenario, P1, "Furnace of Rath", Zone::Battlefield);
    let arcbond = printed(&mut scenario, P0, "Arcbond", Zone::Hand);
    mana(&mut scenario, P0, &[ManaType::Red; 3]);
    let mut runner = scenario.build();

    runner.cast(arcbond).target_object(reckoner).resolve();
    let mut events = run_combat_and_collect_events(
        &mut runner,
        vec![reckoner],
        vec![(bears, reckoner), (piker, reckoner)],
    );
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "expected an ordering choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert!(totals(&runner, reckoner).is_empty());
    assert!(totals(&runner, arcbond).is_empty());
    assert!(runner.state().pending_trigger.is_none());
    assert!(!events.iter().any(|event| matches!(event,
        GameEvent::DamageDealt {
            target: TargetRef::Object(id), is_combat: true, ..
        } if *id == reckoner
    )));

    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == furnace)
        .expect("Furnace of Rath doubles before Torbran adds two");
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .unwrap()
            .events,
    );
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the two finished firings, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), 2);
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    choose_player(&mut runner, P1);
    assert_eq!(totals(&runner, reckoner), vec![Some(10)]);
    assert_eq!(totals(&runner, arcbond), vec![Some(10)]);

    let mut amounts: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                target: TargetRef::Object(id),
                amount,
                is_combat: true,
                ..
            } if *id == reckoner => Some(*amount),
            _ => None,
        })
        .collect();
    amounts.sort_unstable();
    assert_eq!(amounts, vec![4, 6]);
}

#[test]
fn source_led_nested_ghoul_still_triggers_for_each_blocker() {
    let mut scenario = main_phase();
    let ghoul = printed(&mut scenario, P0, "Nested Ghoul", Zone::Battlefield);
    let blocks = double_blockers(&mut scenario, ghoul);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![ghoul], blocks);
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        assert_eq!(triggers.len(), 2);
        runner
            .act(GameAction::OrderTriggers { order: vec![1, 0] })
            .unwrap();
    }

    // Nested Ghoul's ruling specifies one firing per damaging source even
    // when both sources deal damage in the same combat step.
    let mut amounts: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| {
            let StackEntryKind::TriggeredAbility {
                source_id,
                trigger_event: Some(GameEvent::DamageDealt { amount, .. }),
                ..
            } = &entry.kind
            else {
                return None;
            };
            (*source_id == ghoul).then_some(*amount)
        })
        .collect();
    amounts.sort_unstable();
    assert_eq!(amounts, vec![2, 3]);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner
            .battlefield_names()
            .iter()
            .filter(|name| *name == "Phyrexian Zombie Token")
            .count(),
        2
    );
}

#[test]
fn obliterator_resolves_each_sources_amount() {
    let mut scenario = main_phase();
    let obliterator = printed(
        &mut scenario,
        P0,
        "Phyrexian Obliterator",
        Zone::Battlefield,
    );
    let blocks = double_blockers(&mut scenario, obliterator);
    let lands: Vec<_> = (0..6)
        .map(|_| scenario.add_basic_land(P1, engine::types::mana::ManaColor::Green))
        .collect();
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![obliterator], blocks);
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!(
            "expected two source-led firings, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), 2);
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    assert_eq!(totals(&runner, obliterator), vec![None, None]);

    // Resolve both choices while the defending player has spare lands.
    let mut remaining = lands.len();
    let mut amounts = Vec::new();
    for _ in 0..2 {
        let entry = runner.state().stack.back().expect("one trigger per source");
        let StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::DamageDealt { amount, .. }),
            ..
        } = &entry.kind
        else {
            panic!("expected Obliterator's combat damage event");
        };
        let amount = *amount as usize;
        amounts.push(amount);
        runner.pass_both_players();
        let WaitingFor::EffectZoneChoice {
            player,
            count,
            cards,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected the source controller's sacrifice choice");
        };
        assert_eq!((*player, *count), (P1, amount));
        let cards = cards
            .iter()
            .filter(|id| lands.contains(id))
            .take(amount)
            .copied()
            .collect();
        runner.act(GameAction::SelectCards { cards }).unwrap();
        remaining -= amount;
        assert_eq!(
            lands
                .iter()
                .filter(|id| runner.state().objects[id].zone == Zone::Battlefield)
                .count(),
            remaining
        );
    }
    amounts.sort_unstable();
    assert_eq!(amounts, vec![2, 3]);
}

#[test]
fn risona_loses_one_counter_for_the_whole_combat_damage_step() {
    let mut scenario = main_phase();
    let risona = printed(
        &mut scenario,
        P1,
        "Risona, Asari Commander",
        Zone::Battlefield,
    );
    let indestructible = CounterType::Keyword(KeywordKind::Indestructible);
    scenario.with_counter(risona, indestructible.clone(), 2);
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Battlefield);
    let mut runner = scenario.build();

    run_combat(&mut runner, vec![bears, courser], vec![]);
    assert_eq!(totals(&runner, risona), vec![Some(5)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), 15);
    assert_eq!(
        runner.state().objects[&risona].counters(Reader::Outside)[&indestructible],
        1
    );
}
