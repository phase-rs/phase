use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::format::FormatConfig;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const UMBRIS: &str = "Umbris gets +1/+1 for each card your opponents own in exile.\nWhenever Umbris or another Nightmare or Horror you control enters, target opponent exiles cards from the top of their library until they exile a land card.";

fn add_umbris(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Umbris, Fear Manifest", 5, 5, UMBRIS)
        .as_legendary()
        .with_subtypes(vec!["Nightmare", "Horror"])
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
        })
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
            state.objects[&umbris].power,
            state.objects[&umbris].toughness
        ),
        (Some(8), Some(8))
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
            state.objects[&umbris].power,
            state.objects[&umbris].toughness
        ),
        (Some(6), Some(6))
    );
}
