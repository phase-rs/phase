use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const LION_UMBRA: &str = "Enchant modified creature (Equipment, Auras its controller controls, and counters are modifications.)\nEnchanted creature gets +3/+3 and has reach and vigilance.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";

fn add_lion_umbra(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, "Lion Umbra", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}"))
        .from_oracle_text_with_keywords(&["Enchant", "Umbra armor"], LION_UMBRA)
        .id()
}

fn assert_attached(runner: &GameRunner, attachment: ObjectId, host: ObjectId) {
    let attachment = &runner.state().objects[&attachment];
    assert_eq!(attachment.zone, Zone::Battlefield);
    assert_eq!(attachment.attached_to, Some(AttachTarget::Object(host)));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

#[test]
fn lion_umbra_offers_only_modified_creatures() {
    let db = shared_card_db().expect("load integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        [ManaType::Green; 5]
            .into_iter()
            .chain([ManaType::White])
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let countered = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let equipped = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let bare = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let rival_enchanted = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Battlefield, db);
    let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Hand, db);
    let battlegrowth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db);
    let umbra = add_lion_umbra(&mut scenario);
    let mut runner = scenario.build();

    runner
        .cast(battlegrowth)
        .target_object(countered)
        .resolve()
        .assert_counters(countered, CounterType::Plus1Plus1, 1);
    runner
        .activate(bonesplitter, 0)
        .target_object(equipped)
        .resolve();
    assert_attached(&runner, bonesplitter, equipped);
    runner
        .cast(pacifism)
        .target_object(rival_enchanted)
        .resolve();
    assert_attached(&runner, pacifism, rival_enchanted);

    let card_id = runner.state().objects[&umbra].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: umbra,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Lion Umbra must be castable");
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!("Lion Umbra must prompt for an enchant target");
    };
    let legal = &selection.current_legal_targets;
    // CR 700.9 + CR 702.5a: A counter or Equipment qualifies. An Aura
    // controlled by a different player from the creature does not.
    assert_eq!(legal.len(), 2, "{legal:?}");
    assert!(legal.contains(&TargetRef::Object(countered)));
    assert!(legal.contains(&TargetRef::Object(equipped)));
    assert!(!legal.contains(&TargetRef::Object(bare)));
    assert!(!legal.contains(&TargetRef::Object(rival_enchanted)));
}

fn remove_only_counter(host_controller: PlayerId) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().expect("load integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        [ManaType::Green; 3]
            .into_iter()
            .chain([ManaType::Black, ManaType::Colorless])
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let host = scenario.add_real_card(host_controller, "Grizzly Bears", Zone::Battlefield, db);
    let hexmage = scenario.add_real_card(P0, "Vampire Hexmage", Zone::Battlefield, db);
    let battlegrowth = scenario.add_real_card(P0, "Battlegrowth", Zone::Hand, db);
    let umbra = add_lion_umbra(&mut scenario);
    let doom_blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
    let mut runner = scenario.build();

    runner
        .cast(battlegrowth)
        .target_object(host)
        .resolve()
        .assert_counters(host, CounterType::Plus1Plus1, 1);
    let enchanted = runner.cast(umbra).target_object(host).resolve();
    // CR 613.1f + CR 613.4c: Lion Umbra grants both keywords and adds
    // +3/+3 to the 2/2 creature with its +1/+1 counter.
    enchanted.assert_power_toughness(host, 6, 6);
    let creature = &enchanted.state().objects[&host];
    assert!(creature.has_keyword(&Keyword::Reach));
    assert!(creature.has_keyword(&Keyword::Vigilance));
    assert_attached(&runner, umbra, host);

    runner
        .activate(hexmage, 0)
        .target_object(host)
        .resolve()
        .assert_counters(host, CounterType::Plus1Plus1, 0);
    assert_eq!(runner.state().objects[&hexmage].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    (runner, host, umbra, doom_blade)
}

#[test]
fn lion_umbra_keeps_its_controllers_creature_modified_and_replaces_destruction() {
    let (mut runner, host, umbra, doom_blade) = remove_only_counter(P0);
    // CR 700.9: Lion Umbra is itself an Aura the creature's controller controls.
    assert_attached(&runner, umbra, host);

    // CR 702.89a: Doom Blade destroys the Aura instead of the creature.
    runner
        .cast(doom_blade)
        .target_object(host)
        .resolve()
        .assert_zone(&[umbra, doom_blade], Zone::Graveyard);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
}

#[test]
fn lion_umbra_falls_off_opponents_creature_after_the_counter_is_removed() {
    let (runner, host, umbra, _) = remove_only_counter(P1);
    // CR 700.9 + CR 704.5m: The opposing creature is now unmodified.
    assert_eq!(runner.state().objects[&umbra].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
}
