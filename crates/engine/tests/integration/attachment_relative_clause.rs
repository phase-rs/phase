use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn fund(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaType], colorless: usize) {
    scenario.with_mana_pool(
        player,
        colors
            .iter()
            .copied()
            .chain(std::iter::repeat_n(ManaType::Colorless, colorless))
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

// Fixtures use separate main-phase windows for each player's sorcery-speed
// casts. All attachments in those windows are established by public actions.
fn set_main_phase_player(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert!(state.stack.is_empty());
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn assert_attachment(runner: &GameRunner, attachment: ObjectId, host: ObjectId) {
    // CR 301.5a + CR 303.4b: the attachment must be on the intended host.
    let objects = &runner.state().objects;
    assert_eq!(objects[&attachment].zone, Zone::Battlefield);
    assert!(
        objects[&host].attachments.contains(&attachment),
        "{attachment:?} must be attached to {host:?}"
    );
    assert_settled(runner);
}

fn cast_aura(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) -> Outcome {
    let outcome = runner.cast(aura).target_object(host).resolve();
    assert_attachment(runner, aura, host);
    outcome
}

fn equip(runner: &mut GameRunner, sword: ObjectId, host: ObjectId) -> Outcome {
    let outcome = runner.activate(sword, 0).target_object(host).resolve();
    assert_attachment(runner, sword, host);
    outcome
}

#[test]
fn koll_buffs_only_enchanted_or_equipped_creature_tokens_once() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Koll, the Forgemaster", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let raises: [ObjectId; 3] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db));
    let [aura, second_aura] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Curiosity", Zone::Hand, db));
    let [sword, second_sword, bear_sword] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Short Sword", Zone::Battlefield, db));
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Hand, db);

    fund(
        &mut scenario,
        P0,
        &[
            ManaType::White,
            ManaType::White,
            ManaType::White,
            ManaType::Blue,
            ManaType::Blue,
        ],
        6,
    );
    fund(&mut scenario, P1, &[ManaType::White], 1);
    let mut runner = scenario.build();
    for raise in raises {
        runner.cast(raise).resolve();
        assert_settled(&runner);
    }

    // CR 111.1: Raise the Alarm creates the tokens through spell resolution.
    let mut soldiers: Vec<_> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, object)| object.zone == Zone::Battlefield && object.is_token)
        .map(|(&id, _)| id)
        .collect();
    soldiers.sort_unstable_by_key(|id| id.0);
    let [aura_only, sword_only, both, opponents_aura, bare, _]: [ObjectId; 6] = soldiers
        .try_into()
        .expect("three casts create six Soldiers");

    cast_aura(&mut runner, aura, aura_only);
    cast_aura(&mut runner, second_aura, both);
    equip(&mut runner, sword, sword_only);
    equip(&mut runner, second_sword, both);
    equip(&mut runner, bear_sword, bear);
    set_main_phase_player(&mut runner, P1);
    let outcome = cast_aura(&mut runner, pacifism, opponents_aura);
    assert_eq!(outcome.controller(pacifism), P1);

    // CR 613.4c: Koll's single +1/+1 stacks with Short Sword's +1/+1.
    // CR 303.4e: the opponent retains control of the Aura on our Soldier.
    for (host, expected, witness) in [
        (aura_only, 2, "Soldier with our Aura"),
        (sword_only, 3, "Soldier with Equipment"),
        (both, 3, "Soldier with both attachments"),
        (opponents_aura, 2, "Soldier with opponent's Aura"),
        (bare, 1, "unattached Soldier"),
        (bear, 3, "equipped nontoken Bear"),
    ] {
        assert_eq!(
            outcome.power_toughness(host),
            (expected, expected),
            "{witness}"
        );
    }
}

#[test]
fn archon_uses_the_attached_auras_current_controller_and_excludes_itself() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let original = scenario.add_real_card(P1, "Archon of the Wild Rose", Zone::Battlefield, db);
    let counterpart = scenario.add_real_card(P0, "Croaking Counterpart", Zone::Hand, db);
    let [ours, theirs, bare] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let [aura, archon_aura] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Curiosity", Zone::Hand, db));
    let sword = scenario.add_real_card(P0, "Short Sword", Zone::Battlefield, db);
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Hand, db);
    let confiscate = scenario.add_real_card(P0, "Confiscate", Zone::Hand, db);
    fund(
        &mut scenario,
        P0,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Green,
        ],
        6,
    );
    fund(&mut scenario, P1, &[ManaType::White], 1);
    let mut runner = scenario.build();

    set_main_phase_player(&mut runner, P1);
    cast_aura(&mut runner, pacifism, theirs);
    set_main_phase_player(&mut runner, P0);
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    let copy = runner.cast(counterpart).target_object(original).resolve();
    copy.assert_zone(&[counterpart], Zone::Graveyard);
    assert_settled(&runner);
    let archon = copy
        .events()
        .iter()
        .find_map(|event| match event {
            GameEvent::TokenCreated {
                object_id,
                source_id,
                ..
            } if *source_id == counterpart => Some(*object_id),
            _ => None,
        })
        .expect("Croaking Counterpart created an Archon copy");
    // CR 707.9b: the copy exception gives this Archon a distinguishable base P/T.
    copy.assert_power_toughness(archon, 1, 1);

    let outcome = cast_aura(&mut runner, aura, ours);
    // CR 613.4b + CR 613.1f: Archon sets the qualifying Bear's base P/T
    // and grants flying. An opposing Aura and an unattached Bear don't qualify.
    outcome.assert_power_toughness(ours, 4, 4);
    assert!(outcome.state().objects[&ours].has_keyword(&Keyword::Flying));
    assert_eq!(outcome.controller(pacifism), P1);
    for (host, witness) in [
        (theirs, "Bear with opponent's Aura"),
        (bare, "unattached Bear"),
    ] {
        assert_eq!(outcome.power_toughness(host), (2, 2), "{witness}");
        assert!(
            !outcome.state().objects[&host].has_keyword(&Keyword::Flying),
            "{witness}"
        );
    }

    let outcome = equip(&mut runner, sword, ours);
    // CR 613.4b + CR 613.4c: Sword's bonus applies after the base setter.
    let bear = &outcome.state().objects[&ours];
    assert_eq!(
        (
            bear.layer_base_power(Reader::Outside),
            bear.layer_base_toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
    outcome.assert_power_toughness(ours, 5, 5);

    let outcome = cast_aura(&mut runner, archon_aura, archon);
    // CR 611.3a: "Other creatures" excludes the now-enchanted Archon copy.
    outcome.assert_power_toughness(archon, 1, 1);
    let outcome = cast_aura(&mut runner, confiscate, pacifism);
    assert_attachment(&runner, pacifism, theirs);
    // CR 303.4e + CR 611.3a: the Aura changes controllers in place and
    // the static effect immediately applies to its host.
    assert_eq!(outcome.controller(pacifism), P0);
    outcome.assert_power_toughness(theirs, 4, 4);
    assert!(outcome.state().objects[&theirs].has_keyword(&Keyword::Flying));
}

#[test]
fn kaima_goads_and_counts_only_opponents_creatures_enchanted_by_our_aura() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaima = scenario.add_real_card(P0, "Kaima, the Fractured Calm", Zone::Battlefield, db);
    let [our_aura_host, their_aura_host] =
        std::array::from_fn(|_| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let our_creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let [aura, own_creature_aura] =
        std::array::from_fn(|_| scenario.add_real_card(P0, "Curiosity", Zone::Hand, db));
    let pacifism = scenario.add_real_card(P1, "Pacifism", Zone::Hand, db);
    fund(&mut scenario, P0, &[ManaType::Blue; 2], 0);
    fund(&mut scenario, P1, &[ManaType::White], 1);
    let mut runner = scenario.build();

    set_main_phase_player(&mut runner, P1);
    let outcome = cast_aura(&mut runner, pacifism, their_aura_host);
    assert_eq!(outcome.controller(pacifism), P1);
    set_main_phase_player(&mut runner, P0);
    let outcome = cast_aura(&mut runner, aura, our_aura_host);
    assert_eq!(outcome.controller(aura), P0);
    let outcome = cast_aura(&mut runner, own_creature_aura, our_creature);
    assert_eq!(outcome.controller(own_creature_aura), P0);
    assert_eq!(outcome.controller(our_creature), P0);
    outcome.assert_counters(kaima, CounterType::Plus1Plus1, 0);

    // CR 603.2b: enter the end step and let the printed trigger reach the stack.
    runner.advance_to_combat();
    runner.declare_attackers(&[]).expect("no attackers");
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1, "Kaima's end step trigger");
    runner.resolve_top();
    assert_settled(&runner);

    // CR 701.15a + CR 122.1a: only the opponent's creature with our Aura is goaded,
    // and that one result supplies the counter.
    let objects = &runner.state().objects;
    assert!(objects[&our_aura_host].goaded_by.contains(&P0));
    assert!(
        objects[&their_aura_host].goaded_by.is_empty(),
        "opponent's creature wearing their own Aura must not be goaded"
    );
    assert!(
        objects[&our_creature].goaded_by.is_empty(),
        "our creature wearing our Aura must not be goaded"
    );
    assert_eq!(
        objects[&kaima]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
}
