//! CR 109.2a + CR 611.3a: keywords gated on card types in "your graveyard".

use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::{assert_complete, shared_card_db};

const WINDWRIGHT_MAGE: &str = "Lifelink (Damage dealt by this creature also causes you to gain that much life.)\nThis creature has flying as long as an artifact card is in your graveyard.";
const VENGEFUL_FIREBRAND: &str = "This creature has haste as long as a Warrior card is in your graveyard.\n{R}: This creature gets +1/+0 until end of turn.";
const BLOODFIRE_ENFORCERS: &str = "This creature has first strike and trample as long as an instant card and a sorcery card are in your graveyard.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Windwright Mage owned by P0.
fn windwright_mage(scenario: &mut GameScenario) -> CardBuilder<'_> {
    let mut mage = scenario.add_creature(P0, "Windwright Mage", 2, 2);
    mage.as_artifact_creature()
        .with_subtypes(vec!["Human", "Wizard"])
        .from_oracle_text_with_keywords(&["Lifelink"], WINDWRIGHT_MAGE);
    mage
}

fn bloodfire_enforcers(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Bloodfire Enforcers", 5, 2)
        .with_subtypes(vec!["Human", "Monk"])
        .from_oracle_text(BLOODFIRE_ENFORCERS)
        .id()
}

fn assert_resolved(runner: &GameRunner) {
    let state = runner.state();
    assert_complete(state);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
}

fn graveyard(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    let players = &runner.state().players;
    let player = players.iter().find(|p| p.id == player).unwrap();
    player.graveyard.iter().copied().collect()
}

fn assert_in_graveyard(runner: &GameRunner, id: ObjectId, player: PlayerId) {
    assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    assert!(graveyard(runner, player).contains(&id));
}

fn count_in_graveyard(runner: &GameRunner, player: PlayerId, card_type: CoreType) -> usize {
    graveyard(runner, player)
        .iter()
        .filter(|id| {
            let types = &runner.state().objects[*id].card_types.core_types;
            types.contains(&card_type)
        })
        .count()
}

fn has(runner: &GameRunner, id: ObjectId, keyword: Keyword) -> bool {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    object.has_keyword(&keyword)
}

/// Whether Bloodfire Enforcers has first strike and whether it has trample.
fn enforcers_keywords(runner: &GameRunner, enforcers: ObjectId) -> (bool, bool) {
    (
        has(runner, enforcers, Keyword::FirstStrike),
        has(runner, enforcers, Keyword::Trample),
    )
}

/// P0 pays `mana` to cast `spell` with `target` as its only target, and it resolves.
fn cast(runner: &mut GameRunner, spell: ObjectId, mana: &[ManaType], target: TargetRef) {
    for &color in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, Vec::new()));
    }
    let cast = runner.cast(spell);
    let committed = match &target {
        TargetRef::Object(id) => cast.target_object(*id),
        TargetRef::Player(player) => cast.target_player(*player),
    }
    .commit();
    let stack = &committed.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!(stack[0].id, spell);
    assert_eq!(stack[0].ability().unwrap().targets, [target]);
    committed.resolve();
    assert_resolved(runner);
    assert_in_graveyard(runner, spell, P0);
}

fn disenchant(runner: &mut GameRunner, spell: ObjectId, artifact: ObjectId, owner: PlayerId) {
    let mana = [ManaType::Colorless, ManaType::White];
    cast(runner, spell, &mana, TargetRef::Object(artifact));
    assert_in_graveyard(runner, artifact, owner);
}

/// P0 exiles `card` from P0's graveyard with Coffin Purge.
fn purge(runner: &mut GameRunner, spell: ObjectId, card: ObjectId) {
    assert_in_graveyard(runner, card, P0);
    cast(runner, spell, &[ManaType::Black], TargetRef::Object(card));
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
}

#[test]
fn windwright_mage_flying_follows_artifact_card_in_your_graveyard() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let mage = windwright_mage(&mut scenario).id();
    let own = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let opposing = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    let first = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let coffin_purge = scenario.add_real_card(P0, "Coffin Purge", Zone::Hand, db);
    let mut runner = scenario.build();

    assert!(has(&runner, mage, Keyword::Lifelink));
    assert!(!has(&runner, mage, Keyword::Flying));

    disenchant(&mut runner, first, opposing, P1);
    assert!(!has(&runner, mage, Keyword::Flying));

    disenchant(&mut runner, second, own, P0);
    assert!(has(&runner, mage, Keyword::Flying));

    purge(&mut runner, coffin_purge, own);
    assert!(!has(&runner, mage, Keyword::Flying));
    assert!(has(&runner, mage, Keyword::Lifelink));
    assert_resolved(&runner);
}

/// CR 109.5: "your" is the static ability's current controller.
#[test]
fn windwright_mage_reads_its_controllers_graveyard() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let mage = windwright_mage(&mut scenario).controlled_by(P1).id();
    let owners = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let controllers = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db);
    let first = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let mut runner = scenario.build();
    let owner_and_controller = |runner: &GameRunner| {
        let object = &runner.state().objects[&mage];
        (object.owner, object.controller)
    };
    assert_eq!(owner_and_controller(&runner), (P0, P1));

    disenchant(&mut runner, first, owners, P0);
    assert!(!has(&runner, mage, Keyword::Flying));

    disenchant(&mut runner, second, controllers, P1);
    assert_eq!(owner_and_controller(&runner), (P0, P1));
    assert!(has(&runner, mage, Keyword::Flying));
    assert_resolved(&runner);
}

#[test]
fn vengeful_firebrand_haste_needs_a_warrior_card() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let firebrand = scenario
        .add_creature(P0, "Vengeful Firebrand", 5, 2)
        .with_subtypes(vec!["Elemental", "Warrior"])
        .from_oracle_text(VENGEFUL_FIREBRAND)
        .id();
    let soldier = scenario.add_real_card(P0, "Elite Vanguard", Zone::Battlefield, db);
    let warrior = scenario.add_real_card(P0, "Goblin Piker", Zone::Battlefield, db);
    let first = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let coffin_purge = scenario.add_real_card(P0, "Coffin Purge", Zone::Hand, db);
    let mut runner = scenario.build();
    assert!(!has(&runner, firebrand, Keyword::Haste));

    cast(
        &mut runner,
        first,
        &[ManaType::Red],
        TargetRef::Object(soldier),
    );
    assert_in_graveyard(&runner, soldier, P0);
    assert!(!has(&runner, firebrand, Keyword::Haste));

    cast(
        &mut runner,
        second,
        &[ManaType::Red],
        TargetRef::Object(warrior),
    );
    assert_in_graveyard(&runner, warrior, P0);
    assert!(has(&runner, firebrand, Keyword::Haste));

    purge(&mut runner, coffin_purge, warrior);
    assert_in_graveyard(&runner, soldier, P0);
    assert!(!has(&runner, firebrand, Keyword::Haste));
    assert_resolved(&runner);
}

#[test]
fn bloodfire_enforcers_need_instant_and_sorcery_cards() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let enforcers = bloodfire_enforcers(&mut scenario);
    // Any five of these six include both an instant and a sorcery.
    for name in ["Lightning Bolt", "Divination"] {
        for _ in 0..3 {
            scenario.add_real_card(P1, name, Zone::Library, db);
        }
    }
    let scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let coffin_purge = scenario.add_real_card(P0, "Coffin Purge", Zone::Hand, db);
    let mut runner = scenario.build();
    let pair_in_graveyard = |runner: &GameRunner, player| {
        (
            count_in_graveyard(runner, player, CoreType::Instant),
            count_in_graveyard(runner, player, CoreType::Sorcery),
        )
    };
    assert_eq!(enforcers_keywords(&runner, enforcers), (false, false));

    cast(&mut runner, scour, &[ManaType::Blue], TargetRef::Player(P1));
    let opposing = pair_in_graveyard(&runner, P1);
    assert!(matches!(opposing, (2, 3) | (3, 2)), "{opposing:?}");
    assert_eq!(graveyard(&runner, P0), [scour]);
    assert_eq!(pair_in_graveyard(&runner, P0), (0, 1));
    assert_eq!(enforcers_keywords(&runner, enforcers), (false, false));

    let life = runner.life(P1);
    cast(&mut runner, bolt, &[ManaType::Red], TargetRef::Player(P1));
    assert_eq!(runner.life(P1), life - 3);
    assert_eq!(pair_in_graveyard(&runner, P0), (1, 1));
    assert_eq!(enforcers_keywords(&runner, enforcers), (true, true));

    purge(&mut runner, coffin_purge, scour);
    assert_eq!(pair_in_graveyard(&runner, P0), (2, 0));
    assert_eq!(pair_in_graveyard(&runner, P1), opposing);
    assert_eq!(enforcers_keywords(&runner, enforcers), (false, false));
    assert_resolved(&runner);
}

/// CR 709.4c: in the graveyard, Incubation // Incongruity is an instant card and a
/// sorcery card, so it meets both halves of the condition alone.
#[test]
fn bloodfire_enforcers_count_both_halves_of_a_split_card() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = scenario();
    let enforcers = bloodfire_enforcers(&mut scenario);
    let creature = scenario.add_real_card(P0, "Goblin Piker", Zone::Library, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Divination", Zone::Library, db);
    }
    let split = scenario.add_real_card(P0, "Incubation", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    assert!(graveyard(&runner, P0).is_empty());
    assert_eq!(enforcers_keywords(&runner, enforcers), (false, false));

    let committed = runner.cast(split).modal_face(false).commit();
    let stack = &committed.state().stack;
    assert_eq!(stack.len(), 1);
    assert_eq!(stack[0].id, split);
    assert!(stack[0].ability().unwrap().targets.is_empty());
    committed.resolve();

    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            player,
            cards,
            selectable_cards,
            up_to,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(cards.len(), 5);
            assert_eq!(*selectable_cards, [creature]);
            assert!(*up_to);
        }
        other => panic!("expected Incubation's choice, got {other:?}"),
    }
    assert_eq!(enforcers_keywords(&runner, enforcers), (false, false));
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("take no creature");

    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Library);
    assert_eq!(graveyard(&runner, P0), [split]);
    assert!(graveyard(&runner, P1).is_empty());
    assert_eq!(enforcers_keywords(&runner, enforcers), (true, true));
}
