use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const UMBRIS: &str = "Umbris gets +1/+1 for each card your opponents own in exile.\nWhenever Umbris or another Nightmare or Horror you control enters, target opponent exiles cards from the top of their library until they exile a land card.";

fn umbris_mana_cost() -> ManaCost {
    ManaCost::Cost {
        generic: 3,
        shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
    }
}

fn add_umbris(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Umbris, Fear Manifest", 1, 1, UMBRIS)
        .as_legendary()
        .with_subtypes(vec!["Nightmare", "Horror"])
        .with_mana_cost(umbris_mana_cost())
        .id()
}

#[test]
fn umbris_counts_all_opponents_cards_in_exile_regardless_of_exiler() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let umbris = add_umbris(&mut scenario);
    let own = scenario.add_land_to_exile(P0, "Forest").id();
    let first = scenario.add_land_to_exile(P1, "Island").id();
    scenario.add_land_to_exile(P1, "Swamp");
    scenario.add_land_to_exile(PlayerId(2), "Mountain");
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&own).unwrap().exiled_by = Some(P1);
    runner
        .state_mut()
        .objects
        .get_mut(&first)
        .unwrap()
        .exiled_by = Some(P0);
    evaluate_layers(runner.state_mut());
    let state = runner.state();
    assert_eq!(
        (state.objects[&own].owner, state.objects[&own].zone),
        (P0, Zone::Exile)
    );
    assert_eq!(
        (
            state.objects[&umbris].power(Reader::Outside),
            state.objects[&umbris].toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
}

#[test]
fn umbris_excludes_teammate_owned_cards_in_exile() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let umbris = add_umbris(&mut scenario);
    let teammate = scenario.add_land_to_exile(P1, "Forest").id();
    let opponent = scenario.add_land_to_exile(PlayerId(2), "Island").id();
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let state = runner.state();
    assert_eq!(state.objects[&teammate].zone, Zone::Exile);
    assert_eq!(state.objects[&opponent].zone, Zone::Exile);
    assert_eq!(
        (
            state.objects[&umbris].power(Reader::Outside),
            state.objects[&umbris].toughness(Reader::Outside)
        ),
        (Some(2), Some(2))
    );
}

// CR 603.2: Umbris's entrance triggers the exile ability.
// CR 108.3 + CR 102.3 + CR 611.3a: the static bonus follows the current count
// of exiled cards owned by opponents, excluding its controller and teammate.
#[test]
fn umbris_cast_recounts_opponent_owned_exile_after_its_enters_trigger() {
    let opponent = PlayerId(2);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let umbris = scenario
        .add_creature_to_hand_from_oracle(P0, "Umbris, Fear Manifest", 1, 1, UMBRIS)
        .as_legendary()
        .with_subtypes(vec!["Nightmare", "Horror"])
        .with_mana_cost(umbris_mana_cost())
        .id();
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Black,
        ]
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .to_vec(),
    );
    let own = scenario.add_land_to_exile(P0, "Forest").id();
    let teammate = scenario.add_land_to_exile(P1, "Plains").id();
    let below_land = scenario.add_land_to_library_top(opponent, "Swamp").id();
    let land = scenario.add_land_to_library_top(opponent, "Island").id();
    let bear = scenario
        .add_creature_to_library_top(opponent, "Grizzly Bears", 2, 2)
        .id();
    let bolt = scenario
        .add_spell_to_library_top(opponent, "Lightning Bolt", true)
        .id();
    let mut runner = scenario.build();

    runner.cast(umbris).commit();
    runner.resolve_top();
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Umbris's ETB target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let target = TargetRef::Player(opponent);
    // CR 102.3: "target opponent" offers only the other team's players.
    let mut offered = target_slots[selection.current_slot].legal_targets.clone();
    offered.sort_by_key(|t| format!("{t:?}"));
    assert_eq!(
        offered,
        [
            TargetRef::Player(PlayerId(2)),
            TargetRef::Player(PlayerId(3))
        ]
    );
    assert_eq!(runner.state().objects[&umbris].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&umbris].power(Reader::Outside),
        Some(1)
    );
    assert_eq!(
        runner.state().objects[&umbris].toughness(Reader::Outside),
        Some(1)
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("choose Umbris's opponent");
    assert_eq!(runner.stack_names(), ["Umbris, Fear Manifest"]);
    runner.resolve_top();

    let state = runner.state();
    for (id, owner) in [
        (own, P0),
        (teammate, P1),
        (land, opponent),
        (bear, opponent),
        (bolt, opponent),
    ] {
        assert_eq!(
            (state.objects[&id].zone, state.objects[&id].owner),
            (Zone::Exile, owner)
        );
    }
    assert_eq!(state.objects[&below_land].zone, Zone::Library);
    assert_eq!(
        (
            state.objects[&umbris].power(Reader::Outside),
            state.objects[&umbris].toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );

    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(
        (
            state.objects[&umbris].power(Reader::Outside),
            state.objects[&umbris].toughness(Reader::Outside)
        ),
        (Some(4), Some(4))
    );
}
