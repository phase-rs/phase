//! CR 709.4c: a split card has each card type on either half while it isn't a
//! spell on the stack. CR 709.3a: while a half is being cast, and on the stack,
//! only that half is evaluated.
//!
//! Commit // Memory is instant // sorcery and Discovery // Dispersal is sorcery
//! // instant, so each test below depends on the type of the half that is not
//! the object's front characteristics, or on that half being hidden once a face
//! is elected.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const DEJA_VU_ORACLE: &str = "Return target sorcery card from your graveyard to your hand.";

fn mana(types: &[(usize, ManaType)]) -> Vec<ManaUnit> {
    types
        .iter()
        .flat_map(|&(count, ty)| {
            (0..count).map(move |_| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        })
        .collect()
}

fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Ability),
        object.toughness(Reader::Ability),
    )
}

/// CR 709.4c: Tarmogoyf counts both of Commit // Memory's card types.
#[test]
fn tarmogoyf_counts_both_card_types_of_a_split_card_in_a_graveyard() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let goyf = scenario.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Commit", Zone::Graveyard, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    evaluate_layers(runner.state_mut());

    assert_eq!(
        pt(&runner, goyf),
        (Some(2), Some(3)),
        "instant and sorcery are both in the graveyard"
    );
}

/// CR 709.4c + CR 115.1: "target sorcery card" finds Commit // Memory through
/// its Memory half, and still rejects a plain instant.
#[test]
fn deja_vu_returns_a_split_card_with_a_sorcery_half() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let commit = scenario.add_real_card(P0, "Commit", Zone::Graveyard, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
    // A second legal target, so the target prompt is not auto-answered.
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let deja_vu = scenario
        .add_spell_to_hand_from_oracle(P0, "Déjà Vu", false, DEJA_VU_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(P0, mana(&[(1, ManaType::Blue), (2, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&deja_vu].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: deja_vu,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("cast Déjà Vu");

    let legal = match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots[0].legal_targets.clone(),
        other => panic!("expected Déjà Vu's target prompt, got {other:?}"),
    };
    assert!(
        legal.contains(&TargetRef::Object(divination)),
        "reach: a plain sorcery is legal; legal={legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Object(commit)),
        "Commit // Memory is a sorcery card in the graveyard; legal={legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(opt)),
        "a plain instant is not a sorcery card; legal={legal:?}"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(commit)),
        })
        .expect("target Commit // Memory");
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&commit].zone, Zone::Hand);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 709.3a + CR 709.4c: on the stack Commit is only an instant; once it is a
/// card in the graveyard again it is both an instant and a sorcery.
#[test]
fn cast_half_shows_one_type_on_the_stack_and_both_in_the_graveyard() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let goyf = scenario.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let commit = scenario.add_real_card(P0, "Commit", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[(1, ManaType::Blue), (3, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let committed = runner.cast(commit).target_object(bears).commit();
    let spell = &committed.state().objects[&commit];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(
        spell.snapshot_public_characteristics().card_types,
        vec![CoreType::Instant],
        "a spell on the stack has only the cast half's types"
    );

    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&bears].zone, Zone::Library);
    assert_eq!(runner.state().objects[&commit].zone, Zone::Graveyard);
    assert_eq!(pt(&runner, goyf), (Some(2), Some(3)));
}

/// CR 709.4c + CR 601.3e: Torrential Gearhulk can target Discovery // Dispersal
/// as an instant card although its front half is a sorcery, and only the instant
/// half may then be cast.
#[test]
fn gearhulk_targets_a_split_card_and_casts_only_its_instant_half() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let discovery = scenario.add_real_card(P0, "Discovery", Zone::Graveyard, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let gearhulk = scenario.add_real_card(P0, "Torrential Gearhulk", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[(2, ManaType::Blue), (4, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.cast(gearhulk).commit();
    runner.advance_until_stack_empty();

    let legal = match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection { target_slots, .. } => {
            target_slots[0].legal_targets.clone()
        }
        other => panic!("expected Gearhulk's target prompt, got {other:?}"),
    };
    assert!(
        legal.contains(&TargetRef::Object(opt)),
        "reach: a plain instant is legal; legal={legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Object(discovery)),
        "Discovery // Dispersal is an instant card in the graveyard; legal={legal:?}"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(discovery)),
        })
        .expect("target Discovery // Dispersal");
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "expected the free-cast prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the free cast");

    // Only one face is legal, so no face choice is offered.
    let spell = &runner.state().objects[&discovery];
    assert_eq!(
        spell.zone,
        Zone::Stack,
        "waiting_for={:?}",
        runner.state().waiting_for
    );
    assert_eq!(spell.name, "Dispersal");

    runner.advance_until_stack_empty();
    // Dispersal returns the Bears, then their owner discards their only card.
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&discovery].zone, Zone::Exile);
}

/// CR 709.4c + CR 205.2a: among revealed cards, Commit // Memory can be taken as
/// the sorcery beside another instant.
#[test]
fn atraxa_takes_a_split_card_as_a_sorcery_beside_an_instant() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let commit = scenario.add_real_card(P0, "Commit", Zone::Library, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Library, db);
    let atraxa = scenario.add_real_card(P0, "Atraxa, Grand Unifier", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            (1, ManaType::Green),
            (1, ManaType::White),
            (1, ManaType::Blue),
            (1, ManaType::Black),
            (3, ManaType::Colorless),
        ]),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.cast(atraxa).commit();
    runner.advance_until_stack_empty();

    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { cards, .. } => {
            assert!(cards.contains(&commit) && cards.contains(&opt), "{cards:?}");
        }
        other => panic!("expected Atraxa's card-type choice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![commit, opt],
        })
        .expect("an instant and a sorcery are distinct card types");
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&commit].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&opt].zone, Zone::Hand);
}

/// CR 603.10 + CR 709.4c: the card that arrives in the graveyard is a sorcery
/// card, although the spell that resolved was only an instant.
///
/// Synthetic observer: no printed card triggers on an instant or sorcery card
/// arriving in a graveyard. Nearest printed card: Murktide Regent ("Whenever an
/// instant or sorcery card leaves your graveyard").
#[test]
fn resolved_split_spell_arrives_in_the_graveyard_as_both_types() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P0,
        "Sorcery Watcher",
        1,
        1,
        "Whenever a sorcery card is put into your graveyard from anywhere, you gain 1 life.",
    );
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let commit = scenario.add_real_card(P0, "Commit", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(&[(1, ManaType::Blue), (3, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let life = runner.state().players[0].life;

    runner.cast(commit).target_object(bears).commit();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&commit].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[0].life, life + 1);
}

/// Whether `card`, alone in `zone`, is castable under `permission` with mana
/// for it floating in a main phase.
fn castable_under(permission: &str, card: &str, zone: Zone) -> Option<bool> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Permission Source", 1, 1, permission);
    let card = scenario.add_real_card(P0, card, zone, db);
    if zone == Zone::Library {
        // The mana is for the printed cost a library permission still charges.
        scenario.with_mana_pool(
            P0,
            mana(&[
                (1, ManaType::Green),
                (1, ManaType::Blue),
                (3, ManaType::Colorless),
            ]),
        );
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    Some(engine::game::casting::can_cast_object_now(
        runner.state(),
        P0,
        card,
    ))
}

/// CR 709.3a + CR 601.3e + CR 702.127a: outside a graveyard only the front half
/// of an aftermath card can be cast, so a permission for the other half's card
/// type doesn't admit it. Spring // Mind is sorcery // instant and Commit //
/// Memory is instant // sorcery.
///
/// Synthetic permissions: no printed card lets you cast only instants or only
/// sorceries from the top of your library. Nearest printed card: Melek, Izzet
/// Paragon ("You may cast instant and sorcery spells from the top of your
/// library.").
#[test]
fn library_permission_judges_an_aftermath_card_by_its_front_half() {
    const INSTANTS: &str = "You may cast instant spells from the top of your library.";
    const SORCERIES: &str = "You may cast sorcery spells from the top of your library.";

    for (card, admits, refuses) in [
        ("Spring", SORCERIES, INSTANTS),
        ("Commit", INSTANTS, SORCERIES),
    ] {
        let (Some(admitted), Some(refused)) = (
            castable_under(admits, card, Zone::Library),
            castable_under(refuses, card, Zone::Library),
        ) else {
            return;
        };
        // Commit needs a target to be cast, which the permission source is.
        assert!(admitted, "reach: {card} is castable under `{admits}`");
        assert!(!refused, "{card} must not be castable under `{refuses}`");
    }
}

/// CR 709.3a + CR 601.3e: the same rule for a permission to cast from hand
/// without paying. No mana is floating, so only the permission can cast it.
///
/// Synthetic permissions: nearest printed card: Omniscience ("You may cast
/// spells from your hand without paying their mana costs.").
#[test]
fn free_hand_permission_judges_an_aftermath_card_by_its_front_half() {
    const INSTANTS: &str =
        "You may cast instant spells from your hand without paying their mana costs.";
    const SORCERIES: &str =
        "You may cast sorcery spells from your hand without paying their mana costs.";

    let (Some(admitted), Some(refused)) = (
        castable_under(SORCERIES, "Spring", Zone::Hand),
        castable_under(INSTANTS, "Spring", Zone::Hand),
    ) else {
        return;
    };
    assert!(admitted, "reach: Spring is a sorcery");
    assert!(!refused, "Spring is not an instant spell");
}

/// CR 709.4b + CR 105.2: Sunbird Effigy counts both colors of a Fire // Ice
/// used to craft it.
#[test]
fn sunbird_effigy_counts_both_colors_of_a_split_card_used_to_craft_it() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let standard = scenario.add_real_card(P0, "Sunbird Standard", Zone::Battlefield, db);
    let fire_ice = scenario.add_real_card(P0, "Fire", Zone::Graveyard, db);
    scenario.with_mana_pool(P0, mana(&[(5, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let craft = runner.state().objects[&standard]
        .abilities
        .iter()
        .position(|ability| format!("{ability:?}").contains("ExileMaterials"))
        .expect("Sunbird Standard has its craft ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: standard,
            ability_index: craft,
            payment_mode: Default::default(),
        })
        .expect("activate craft");
    // Fire // Ice is the only material, so the choice may be made for us.
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![fire_ice],
            })
            .expect("exile Fire // Ice as the material");
    }
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(runner.state().objects[&fire_ice].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&standard].name, "Sunbird Effigy");
    assert_eq!(
        pt(&runner, standard),
        (Some(2), Some(2)),
        "red and blue are both among the exiled cards"
    );
}
