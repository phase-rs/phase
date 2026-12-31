use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn assert_priority(runner: &GameRunner, active: PlayerId, phase: Phase) {
    let state = runner.state();
    assert_eq!(state.phase, phase);
    assert_eq!(state.active_player, active);
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

fn assert_colors(runner: &GameRunner, id: ObjectId, expected: &[ManaColor]) {
    let creature = &runner.state().objects[&id];
    assert_eq!(creature.zone, Zone::Battlefield);
    assert_eq!(
        creature.color.len(),
        expected.len(),
        "{id:?}: {:?}",
        creature.color
    );
    assert!(
        expected.iter().all(|color| creature.color.contains(color)),
        "{id:?}: {:?}",
        creature.color
    );
}

#[test]
fn disciple_grants_flying_and_replaces_only_the_targets_colors_until_cleanup() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain).with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let source = scenario
        .add_creature_from_oracle(
            P0,
            "Disciple of Kangee",
            2,
            2,
            "{U}, {T}: Target creature gains flying and becomes blue until end of turn.",
        )
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let [ours, theirs] = [P0, P1].map(|player| {
        scenario
            .add_creature(player, "Watchwolf", 3, 3)
            .with_subtypes(vec!["Wolf"])
            .with_mana_cost(parse_mtgjson_mana_cost("{G}{W}"))
            .id()
    });
    let mut runner = scenario.build();

    // CR 105.2: each creature starts with its printed mana cost's colors.
    let printed = &[ManaColor::Green, ManaColor::White];
    assert_colors(&runner, source, &[ManaColor::White]);
    for wolf in [ours, theirs] {
        assert_colors(&runner, wolf, printed);
        assert!(!has_keyword(
            &runner.state().objects[&wolf],
            &Keyword::Flying
        ));
    }
    // CR 107.4a + CR 107.5 + CR 115.1c: pay blue and tap to target the opponent's creature.
    assert!(!runner.state().objects[&source].tapped);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    runner.activate(source, 0).target_object(theirs).resolve();
    assert_priority(&runner, P0, Phase::PostCombatMain);
    assert!(runner.state().objects[&source].tapped);
    assert!(runner.state().players[0].mana_pool.is_empty());

    // CR 113.10 + CR 105.3 + CR 611.2c: only the chosen creature gains flying and turns blue.
    assert!(has_keyword(
        &runner.state().objects[&theirs],
        &Keyword::Flying
    ));
    assert_colors(&runner, theirs, &[ManaColor::Blue]);
    assert_colors(&runner, ours, printed);
    assert_colors(&runner, source, &[ManaColor::White]);
    for other in [ours, source] {
        assert!(!has_keyword(
            &runner.state().objects[&other],
            &Keyword::Flying
        ));
    }

    // CR 611.2a + CR 514.2: both changes last through the end step and expire in cleanup.
    runner.advance_to_end_step();
    assert_priority(&runner, P0, Phase::End);
    assert_colors(&runner, theirs, &[ManaColor::Blue]);
    assert!(has_keyword(
        &runner.state().objects[&theirs],
        &Keyword::Flying
    ));
    runner.advance_to_upkeep();
    assert_priority(&runner, P1, Phase::Upkeep);
    assert_colors(&runner, theirs, printed);
    assert!(!has_keyword(
        &runner.state().objects[&theirs],
        &Keyword::Flying
    ));
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or_default()
}

#[test]
fn camouflage_grants_hexproof_and_clears_only_the_sources_colors_until_cleanup() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain).with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 2],
    );
    let [source, other] = [P0, P1].map(|player| {
        scenario.add_creature_from_oracle(
            player,
            "Ultimate Spider-Man",
            4,
            3,
            "First strike, haste\n\
             Camouflage — {2}: Put a +1/+1 counter on Ultimate Spider-Man. He gains hexproof and becomes colorless until end of turn.\n\
             Whenever you attack, double the number of each kind of counter on each Spider and legendary creature you control.",
        )
        .as_legendary()
        .with_subtypes(vec!["Spider", "Human", "Hero"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}{G}{W}"))
        .id()
    });
    let mut runner = scenario.build();

    // CR 105.2: both copies start red, green and white.
    let printed = &[ManaColor::Red, ManaColor::Green, ManaColor::White];
    for id in [source, other] {
        assert_colors(&runner, id, printed);
        assert!(!has_keyword(
            &runner.state().objects[&id],
            &Keyword::Hexproof
        ));
        assert_eq!(plus_one_counters(&runner, id), 0);
    }

    // CR 107.4b + CR 115.10a: pay two generic mana without choosing a target.
    assert_eq!(runner.state().players[0].mana_pool.total(), 2);
    runner.activate(source, 0).resolve();
    assert_priority(&runner, P0, Phase::PostCombatMain);
    assert!(runner.state().players[0].mana_pool.is_empty());
    // CR 201.5 + CR 608.2c: place the +1/+1 counter on the activating permanent.
    assert_eq!(plus_one_counters(&runner, source), 1);
    // CR 113.10 + CR 105.2c: that same permanent gains hexproof and has no colors.
    assert!(has_keyword(
        &runner.state().objects[&source],
        &Keyword::Hexproof
    ));
    assert_colors(&runner, source, &[]);
    assert_eq!(plus_one_counters(&runner, other), 0);
    assert!(!has_keyword(
        &runner.state().objects[&other],
        &Keyword::Hexproof
    ));
    assert_colors(&runner, other, printed);

    // CR 611.2a + CR 514.2: the temporary changes expire in cleanup. The counter stays.
    runner.advance_to_upkeep();
    assert_priority(&runner, P1, Phase::Upkeep);
    assert_colors(&runner, source, printed);
    assert!(!has_keyword(
        &runner.state().objects[&source],
        &Keyword::Hexproof
    ));
    assert_eq!(plus_one_counters(&runner, source), 1);
}
