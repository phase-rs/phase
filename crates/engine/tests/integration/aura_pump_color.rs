use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn assert_resolved(runner: &GameRunner) {
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
}

// CR 608.3c: a resolving Aura enters attached to the object it targeted.
fn assert_attached(runner: &GameRunner, aura: ObjectId, host: ObjectId) {
    let object = &runner.state().objects[&aura];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.attached_to, Some(host.into()));
}

fn assert_wolf(
    runner: &GameRunner,
    id: ObjectId,
    colors: &[ManaColor],
    power: i32,
    toughness: i32,
) {
    let wolf = &runner.state().objects[&id];
    assert_eq!(wolf.zone, Zone::Battlefield);
    assert_eq!(wolf.power(Reader::Outside), Some(power));
    assert_eq!(wolf.toughness(Reader::Outside), Some(toughness));
    assert_eq!(wolf.color.len(), colors.len(), "{id:?}: {:?}", wolf.color);
    assert!(colors.iter().all(|color| wolf.color.contains(color)));
}

#[test]
fn each_aura_replaces_only_its_hosts_colors_and_modifies_its_stats_until_removed() {
    let db = shared_card_db().expect("load integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        [ManaType::Colorless; 3]
            .into_iter()
            .chain([ManaType::Black, ManaType::Black, ManaType::White])
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let theirs = scenario.add_real_card(P1, "Watchwolf", Zone::Battlefield, db);
    let ours = scenario.add_real_card(P0, "Watchwolf", Zone::Battlefield, db);
    // CR 303.4a: supply the MTGJSON keyword hint so "Enchant creature" defines the target.
    let strength = scenario
        .add_spell_to_hand(P0, "Sinister Strength", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}"))
        .from_oracle_text_with_keywords(
            &["enchant"],
            "Enchant creature\nEnchanted creature gets +3/+1 and is black.",
        )
        .id();
    let servitude = scenario
        .add_spell_to_hand(P0, "Grave Servitude", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}"))
        .from_oracle_text_with_keywords(
            &["enchant"],
            "You may cast this spell as though it had flash. If you cast it any time a sorcery couldn't have been cast, the controller of the permanent it becomes sacrifices it at the beginning of the next cleanup step.\nEnchant creature\nEnchanted creature gets +3/-1 and is black.",
        )
        .id();
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let mut runner = scenario.build();

    // CR 105.2 + CR 302.4c: Watchwolf starts green and white ({G}{W}) with printed 3/3.
    let printed = &[ManaColor::Green, ManaColor::White];
    let black = &[ManaColor::Black];
    assert_wolf(&runner, theirs, printed, 3, 3);
    assert_wolf(&runner, ours, printed, 3, 3);

    // CR 702.5a + CR 303.4e: "Enchant creature" allows the opponent's creature.
    runner.cast(strength).target_object(theirs).resolve();
    assert_resolved(&runner);
    assert_attached(&runner, strength, theirs);
    // CR 105.3 + CR 208.1: replace both colors and apply +3/+1.
    assert_wolf(&runner, theirs, black, 6, 4);
    assert_wolf(&runner, ours, printed, 3, 3);

    // CR 303.4m + CR 604.4: each grant applies only to its own host.
    runner.cast(servitude).target_object(ours).resolve();
    assert_resolved(&runner);
    assert_attached(&runner, strength, theirs);
    assert_attached(&runner, servitude, ours);
    assert_wolf(&runner, theirs, black, 6, 4);
    assert_wolf(&runner, ours, black, 6, 2);

    // CR 701.8a + CR 611.3b: destroying Grave Servitude ends both parts of its grant.
    runner.cast(disenchant).target_object(servitude).resolve();
    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&servitude].zone, Zone::Graveyard);
    assert_attached(&runner, strength, theirs);
    assert_wolf(&runner, theirs, black, 6, 4);
    assert_wolf(&runner, ours, printed, 3, 3);
}
