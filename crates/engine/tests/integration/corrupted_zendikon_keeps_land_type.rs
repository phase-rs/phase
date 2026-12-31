//! Corrupted Zendikon ("Enchanted land is a 3/3 black Ooze creature. It's still
//! a land.") must stay on the battlefield: the enchanted permanent keeps its
//! Land type (CR 205.1a + CR 205.1b), so the Aura is not an illegal attachment
//! (CR 704.5m) and goes to the graveyard only if the land dies.

use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::casting::can_cast_object_now;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{
    parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CORRUPTED_ZENDIKON_ORACLE: &str = "Enchant land\nEnchanted land is a 3/3 black Ooze creature. It's still a land.\nWhen enchanted land dies, return that card to its owner's hand.";

#[test]
fn corrupted_zendikon_stays_attached_and_land_remains_a_land() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    // A second land that must NOT be affected (presence guard for the filter).
    let other_land = scenario.add_basic_land(P0, ManaColor::Red);
    let aura = scenario
        .add_spell_to_hand(P0, "Corrupted Zendikon", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .from_oracle_text_with_keywords(&["enchant"], CORRUPTED_ZENDIKON_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(9_990), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_991), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    runner.cast(aura).target_object(land).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
    assert_eq!(state.objects[&land].zone, Zone::Battlefield);

    let enchanted = &state.objects[&land];
    assert!(enchanted.card_types.core_types.contains(&CoreType::Land));
    assert!(enchanted
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(enchanted.power(Reader::Outside), Some(3));
    assert_eq!(enchanted.toughness(Reader::Outside), Some(3));

    let other = &state.objects[&other_land];
    assert!(!other.card_types.core_types.contains(&CoreType::Creature));
}

#[test]
fn corrupted_zendikon_on_artifact_land_keeps_artifact_type() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    // A second land that must NOT be affected (presence guard for the filter).
    let other_land = scenario.add_basic_land(P0, ManaColor::Red);
    let aura = scenario
        .add_spell_to_hand(P0, "Corrupted Zendikon", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .from_oracle_text_with_keywords(&["enchant"], CORRUPTED_ZENDIKON_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(9_990), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_991), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    // CR 205.1b: "still a land" retains every prior card type.
    {
        let obj = runner.state_mut().objects.get_mut(&land).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.base_card_types = obj.card_types.clone();
    }
    runner.cast(aura).target_object(land).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
    assert_eq!(state.objects[&land].zone, Zone::Battlefield);

    let enchanted = &state.objects[&land];
    assert!(enchanted.card_types.core_types.contains(&CoreType::Land));
    assert!(enchanted
        .card_types
        .core_types
        .contains(&CoreType::Artifact));
    assert!(enchanted
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(enchanted.power(Reader::Outside), Some(3));
    assert_eq!(enchanted.toughness(Reader::Outside), Some(3));

    let other = &state.objects[&other_land];
    assert!(!other.card_types.core_types.contains(&CoreType::Creature));
}

#[test]
fn corrupted_zendikon_on_creature_land_keeps_prior_creature_types() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_basic_land(P0, ManaColor::Green);
    // A second land that must NOT be affected (presence guard for the filter).
    let other_land = scenario.add_basic_land(P0, ManaColor::Red);
    let aura = scenario
        .add_spell_to_hand(P0, "Corrupted Zendikon", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .from_oracle_text_with_keywords(&["enchant"], CORRUPTED_ZENDIKON_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(9_990), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(9_991), false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    // CR 205.1b: "still a land" retains every prior card type.
    {
        let obj = runner.state_mut().objects.get_mut(&land).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.card_types.subtypes.push("Forest".to_string());
        obj.card_types.subtypes.push("Dryad".to_string());
        obj.base_card_types = obj.card_types.clone();
    }
    // The Creature subtype-set removal matches against the registry.
    runner.state_mut().all_creature_types = vec!["Dryad".to_string(), "Ooze".to_string()];
    runner.cast(aura).target_object(land).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
    assert_eq!(state.objects[&land].zone, Zone::Battlefield);

    let enchanted = &state.objects[&land];
    assert!(enchanted.card_types.core_types.contains(&CoreType::Land));
    // CR 205.1b: prior subtypes survive "still a land"; Ooze is added.
    for sub in ["Forest", "Dryad", "Ooze"] {
        assert!(
            enchanted.card_types.subtypes.iter().any(|s| s == sub),
            "{sub} missing: {:?}",
            enchanted.card_types.subtypes
        );
    }
    assert!(enchanted
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(enchanted.power(Reader::Outside), Some(3));
    assert_eq!(enchanted.toughness(Reader::Outside), Some(3));

    let other = &state.objects[&other_land];
    assert!(!other.card_types.core_types.contains(&CoreType::Creature));
}

struct LandAura {
    name: &'static str,
    cost: &'static str,
    oracle: &'static str,
    stats: (i32, i32),
    subtype: &'static str,
    grants: &'static [Keyword],
}

const AWAKEN: LandAura = LandAura {
    name: "Awaken the Ancient",
    cost: "{1}{R}{R}{R}",
    oracle: "Enchant Mountain\nEnchanted Mountain is a 7/7 red Giant creature with haste. It's still a land.",
    stats: (7, 7),
    subtype: "Giant",
    grants: &[Keyword::Haste],
};

const ZENDIKONS: &[LandAura] = &[
    LandAura {
        name: "Crusher Zendikon",
        cost: "{2}{R}",
        oracle: "Enchant land\nEnchanted land is a 4/2 red Beast creature with trample. It's still a land.\nWhen enchanted land dies, return that card to its owner's hand.",
        stats: (4, 2),
        subtype: "Beast",
        grants: &[Keyword::Trample],
    },
    LandAura {
        name: "Guardian Zendikon",
        cost: "{2}{W}",
        oracle: "Enchant land\nEnchanted land is a 2/6 white Wall creature with defender. It's still a land.\nWhen enchanted land dies, return that card to its owner's hand.",
        stats: (2, 6),
        subtype: "Wall",
        grants: &[Keyword::Defender],
    },
    LandAura {
        name: "Nissa's Zendikon",
        cost: "{3}{G}",
        oracle: "Enchant land\nEnchanted land is a 4/4 Elemental creature with reach and haste. It's still a land.\nWhen enchanted land dies, return that card to its owner's hand.",
        stats: (4, 4),
        subtype: "Elemental",
        grants: &[Keyword::Reach, Keyword::Haste],
    },
    LandAura {
        name: "Wind Zendikon",
        cost: "{U}",
        oracle: "Enchant land\nEnchanted land is a 2/2 blue Elemental creature with flying. It's still a land.\nWhen enchanted land dies, return that card to its owner's hand.",
        stats: (2, 2),
        subtype: "Elemental",
        grants: &[Keyword::Flying],
    },
];

const EMERGENCES: &[LandAura] = &[
    LandAura {
        name: "Crackling Emergence",
        cost: "{1}{R}",
        oracle: "Enchant land you control\nEnchanted land is a 3/3 red Spirit creature with haste. It's still a land.\nIf enchanted land would be destroyed, instead sacrifice this Aura and that land gains indestructible until end of turn.",
        stats: (3, 3),
        subtype: "Spirit",
        grants: &[Keyword::Haste],
    },
    LandAura {
        name: "Harmonious Emergence",
        cost: "{3}{G}",
        oracle: "Enchant land you control\nEnchanted land is a 4/5 green Spirit creature with vigilance and haste. It's still a land.\nIf enchanted land would be destroyed, instead sacrifice this Aura and that land gains indestructible until end of turn.",
        stats: (4, 5),
        subtype: "Spirit",
        grants: &[Keyword::Vigilance, Keyword::Haste],
    },
];

fn animation_scenario(card: &LandAura) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Pay for the Aura and a follow-up spell without tapping the host.
    use ManaType::{Blue, Green, Red, White};
    scenario.with_mana_pool(
        P0,
        [Red, Red, Red, Red, Red, Blue, Blue, Green, White]
            .into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(9_990), false, vec![]))
            .collect(),
    );
    let aura = scenario
        .add_spell_to_hand(P0, card.name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost(card.cost))
        .from_oracle_text_with_keywords(&["enchant"], card.oracle)
        .id();
    (scenario, aura)
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn cast_animation(runner: &mut GameRunner, aura: ObjectId, host: ObjectId, card: &LandAura) {
    runner.cast(aura).target_object(host).resolve();
    assert_resolved(runner);
    let state = runner.state();
    // CR 608.3c + CR 303.4m: the Aura animates its chosen host.
    assert_eq!(state.objects[&aura].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );
    let land = &state.objects[&host];
    assert_eq!(land.zone, Zone::Battlefield);
    // CR 205.1b + CR 613.4b: retain the land and set the new creature's stats.
    assert!(land.card_types.core_types.contains(&CoreType::Land));
    assert!(land.card_types.core_types.contains(&CoreType::Creature));
    assert!(land.card_types.subtypes.iter().any(|s| s == card.subtype));
    assert_eq!(land.power(Reader::Outside), Some(card.stats.0));
    assert_eq!(land.toughness(Reader::Outside), Some(card.stats.1));
    // CR 113.10 + CR 613.1f: each keyword is granted to the land.
    for keyword in card.grants {
        assert!(
            land.has_keyword(keyword),
            "{}: missing {keyword:?}",
            card.name
        );
    }
}

#[test]
fn awaken_the_ancient_tracks_the_enchanted_mountain() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, aura) = animation_scenario(&AWAKEN);
    let host = scenario.add_real_card(P1, "Highland Forest", Zone::Battlefield, db);
    let other = scenario.add_basic_land(P1, ManaColor::Red);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let claim = scenario.add_real_card(P0, "Sea's Claim", Zone::Hand, db);
    let mut runner = scenario.build();
    let incarnation = runner.state().objects[&host].incarnation;
    cast_animation(&mut runner, aura, host, &AWAKEN);

    // CR 303.4e + CR 205.1b + CR 105.3: the same opposing snow dual
    // remains a Mountain and Forest while it becomes a red Giant.
    let state = runner.state();
    let land = &state.objects[&host];
    assert_eq!(land.controller, P1);
    assert_eq!(land.incarnation, incarnation);
    assert!(land.card_types.supertypes.contains(&Supertype::Snow));
    for subtype in ["Mountain", "Forest"] {
        assert!(land.card_types.subtypes.iter().any(|s| s == subtype));
    }
    assert_eq!(land.effective_colors(), [ManaColor::Red]);
    assert!(state.objects[&aura]
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Aura"));
    assert!(!state.objects[&aura].has_keyword(&Keyword::Haste));
    for id in [other, forest] {
        let unaffected = &state.objects[&id];
        assert!(unaffected.card_types.core_types.contains(&CoreType::Land));
        assert!(!unaffected
            .card_types
            .core_types
            .contains(&CoreType::Creature));
        assert!(!unaffected.has_keyword(&Keyword::Haste));
    }

    // CR 305.7 + CR 704.5m + CR 611.3b: setting Island makes Awaken
    // illegal. Its continuous effect ends as the Aura goes to the graveyard.
    runner.cast(claim).target_object(host).resolve();
    assert_resolved(&runner);
    let state = runner.state();
    assert_eq!(
        state.objects[&claim].attached_to,
        Some(AttachTarget::Object(host))
    );
    let land = &state.objects[&host];
    assert_eq!(land.incarnation, incarnation);
    assert_eq!(land.card_types.subtypes, ["Island"]);
    assert!(land.card_types.core_types.contains(&CoreType::Land));
    assert!(!land.card_types.core_types.contains(&CoreType::Creature));
    assert!(!land.has_keyword(&Keyword::Haste));
    assert!(state.players[0].graveyard.contains(&aura));
}

#[test]
fn awaken_the_ancient_requires_a_mountain_target() {
    // CR 303.4a + CR 702.5a: a Forest alone cannot satisfy Enchant Mountain.
    let (mut scenario, aura) = animation_scenario(&AWAKEN);
    scenario.add_basic_land(P0, ManaColor::Green);
    assert!(!can_cast_object_now(scenario.build().state(), P0, aura));

    let (mut scenario, aura) = animation_scenario(&AWAKEN);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    assert!(can_cast_object_now(runner.state(), P0, aura));
    cast_animation(&mut runner, aura, mountain, &AWAKEN);
}

#[test]
fn enchanted_land_animations_grant_their_keywords() {
    let db = shared_card_db().expect("integration card fixture");
    for card in std::iter::once(&AWAKEN).chain(ZENDIKONS).chain(EMERGENCES) {
        let (mut scenario, aura) = animation_scenario(card);
        let other = scenario.add_basic_land(P0, ManaColor::Red);
        let host = scenario.add_real_card(P0, "Mountain", Zone::Hand, db);
        let mut runner = scenario.build();
        // CR 305.1: play the land this turn, then animate it.
        runner
            .act(GameAction::PlayLand {
                object_id: host,
                card_id: runner.state().objects[&host].card_id,
            })
            .unwrap();
        assert_resolved(&runner);
        cast_animation(&mut runner, aura, host, card);
        let state = runner.state();
        let unaffected = &state.objects[&other];
        assert!(unaffected.card_types.core_types.contains(&CoreType::Land));
        assert!(!unaffected
            .card_types
            .core_types
            .contains(&CoreType::Creature));
        for keyword in card.grants {
            assert!(!unaffected.has_keyword(keyword));
        }
        if card.name == AWAKEN.name {
            // CR 302.6 + CR 702.10c: haste permits the tap cost on a fresh
            // creature. CR 305.6 + CR 605.3b: its Mountain ability adds red immediately.
            let mountain = &state.objects[&host];
            assert!(mountain.summoning_sick);
            assert!(!mountain.tapped);
            let red = state.players[0].mana_pool.count_color(ManaType::Red);
            let (_, _, grouped) = legal_actions_full(state);
            let tap = grouped[&host].iter().find(|action| matches!(
                action, GameAction::TapLandForMana { selection, .. } if selection.source.object_id == host
            )).expect("the animated Mountain can tap for mana");
            runner.act(tap.clone()).unwrap();
            assert_resolved(&runner);
            assert!(runner.state().objects[&host].tapped);
            assert_eq!(
                runner.state().players[0]
                    .mana_pool
                    .count_color(ManaType::Red),
                red + 1
            );
        }
    }
}

#[test]
fn zendikon_keywords_and_death_return() {
    let db = shared_card_db().expect("integration card fixture");
    for card in ZENDIKONS {
        let (mut scenario, aura) = animation_scenario(card);
        let host = scenario.add_basic_land(P1, ManaColor::Red);
        let other = scenario.add_basic_land(P1, ManaColor::Red);
        let rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
        let mut runner = scenario.build();
        cast_animation(&mut runner, aura, host, card);

        // CR 700.4 + CR 603.6c + CR 400.7e: the death trigger finds the
        // destroyed land card and returns it to its owner's hand.
        runner.cast(rain).target_object(host).resolve();
        assert_resolved(&runner);
        let state = runner.state();
        assert!(state.players[1].hand.contains(&host), "{}", card.name);
        assert_eq!(state.objects[&other].zone, Zone::Battlefield);
        // CR 704.5m: the unattached Aura goes to its owner's graveyard.
        assert!(state.players[0].graveyard.contains(&aura));
    }
}
