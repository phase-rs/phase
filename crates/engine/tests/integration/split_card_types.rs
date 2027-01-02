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
use engine::types::ability::{
    AbilityCost, CardPlayMode, CastingPermission, Duration, TargetFilter, TargetRef, TypeFilter,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};

use engine::game::casting::{can_cast_object_now, spell_objects_available_to_cast};
use engine::game::derived_views::{ClientGameStateRef, DerivedViews};
use engine::game::filter_state_for_viewer;
use engine::game::perf_counters::{showing_half_reads, take_cost_snapshot};

use crate::support::shared_card_db as load_db;

/// Synthetic permanent: no printed card exiles any card and then permits only
/// instants from among them.
const INSTANT_KEEPER: &str = "{0}: Exile target card from a graveyard.\n\
    You may cast instant spells from among cards you own exiled with this creature.";

/// Activate `keeper`'s ability on `card`.
fn exile_with(runner: &mut GameRunner, keeper: ObjectId, card: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: keeper,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate the exile ability");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(card)),
        })
        .expect("target the card");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
}

/// A standing permission for `player` to cast the card it is on if it is an
/// instant.
fn instant_grant_to(player: PlayerId) -> CastingPermission {
    CastingPermission::PlayFromExile {
        duration: Duration::Permanent,
        granted_to: player,
        mode: CardPlayMode::Cast,
        frequency: CastFrequency::Unlimited,
        source_id: None,
        source_name: None,
        exiled_by_ability_controller: None,
        mana_spend_permission: None,
        graveyard_replacement: None,
        card_filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant))),
        single_use_group: None,
        single_use: false,
        cast_cost_modifier: None,
        alt_ability_cost: None,
        without_paying_mana_cost: false,
        land_enter_tapped: EtbTapState::Unspecified,
        invalidation: None,
        play_window: None,
        provenance: Default::default(),
    }
}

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
    // The dialog is told both of Commit // Memory's types, to offer this pick.
    assert_eq!(
        client_derived_views(&runner, P0)
            .choice_card_types
            .get(&commit),
        Some(&vec![CoreType::Instant, CoreType::Sorcery])
    );
    assert!(
        client_derived_views(&runner, P1)
            .choice_card_types
            .is_empty(),
        "only the chooser is told"
    );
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

    craft_with(&mut runner, standard, fire_ice);

    assert_eq!(runner.state().objects[&fire_ice].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&standard].name, "Sunbird Effigy");
    assert_eq!(
        pt(&runner, standard),
        (Some(2), Some(2)),
        "red and blue are both among the exiled cards"
    );
}

fn craft_with(runner: &mut GameRunner, standard: ObjectId, material: ObjectId) {
    let craft = runner.state().objects[&standard]
        .abilities
        .iter()
        .position(|ability| {
            matches!(&ability.cost, Some(AbilityCost::Composite { costs })
                if costs
                    .iter()
                    .any(|cost| matches!(cost, AbilityCost::ExileMaterials { .. })))
        })
        .expect("Sunbird Standard has its craft ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: standard,
            ability_index: craft,
            payment_mode: Default::default(),
        })
        .expect("activate craft");
    // With a single possible material, the choice may be made for us.
    if matches!(runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![material],
            })
            .expect("exile the material");
    }
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());
}

fn client_derived_views(runner: &GameRunner, viewer: PlayerId) -> DerivedViews {
    let filtered = filter_state_for_viewer(runner.state(), viewer);
    let wire = serde_json::to_value(ClientGameStateRef::wrap_filtered(
        runner.state(),
        &filtered,
        Some(viewer),
    ))
    .expect("the client state serializes");
    serde_json::from_value(wire["derived"].clone()).expect("the derived views deserialize")
}

const INSTANTS_FROM_GRAVEYARD: &str = "You may cast instant spells from your graveyard.";

/// `card` alone in P0's graveyard under `permission`, with `floating` mana, and
/// an opponent's creature for Dispersal to return.
///
/// Synthetic permissions: no printed card lets you cast only instants, or only
/// creature spells beside a split card, from your graveyard. Nearest printed
/// card: Kess, Dissident Mage.
fn graveyard_board(
    permission: &str,
    card: &str,
    floating: &[(usize, ManaType)],
) -> Option<(GameRunner, ObjectId)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Permission Source", 1, 1, permission);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let card = scenario.add_real_card(P0, card, Zone::Graveyard, db);
    scenario.with_mana_pool(P0, mana(floating));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    Some((runner, card))
}

const DISPERSAL_MANA: &[(usize, ManaType)] = &[
    (1, ManaType::Blue),
    (1, ManaType::Black),
    (3, ManaType::Colorless),
];

/// P0 has exiled the top `cards` of `library_owner`'s library and may cast one
/// instant spell from among them this turn.
///
/// Synthetic spell: no printed card grants only an instant from among exiled
/// cards. Nearest printed card: Chandra, Hope's Beacon (an instant or sorcery).
fn exile_board(library_owner: PlayerId, cards: &[&str]) -> Option<(GameRunner, Vec<ObjectId>)> {
    exile_board_with(library_owner, cards, "an instant spell", DISPERSAL_MANA)
}

/// [`exile_board`], permitting `permitted` with `floating` mana.
fn exile_board_with(
    library_owner: PlayerId,
    cards: &[&str],
    permitted: &str,
    floating: &[(usize, ManaType)],
) -> Option<(GameRunner, Vec<ObjectId>)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let cards: Vec<ObjectId> = cards
        .iter()
        .map(|name| scenario.add_real_card(library_owner, name, Zone::Library, db))
        .collect();
    let whose = if library_owner == P0 {
        "your"
    } else {
        "target opponent's"
    };
    let count = if cards.len() == 1 {
        "card"
    } else {
        "two cards"
    };
    let grant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Exile Grant",
            false,
            &format!(
                "Exile the top {count} of {whose} library. You may cast {permitted} from among \
                 them this turn."
            ),
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_mana_pool(P0, mana(floating));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    if library_owner == P0 {
        runner.cast(grant).commit();
    } else {
        runner.cast(grant).target_player(library_owner).commit();
    }
    runner.advance_until_stack_empty();
    for card in &cards {
        assert_eq!(runner.state().objects[card].zone, Zone::Exile);
    }
    Some((runner, cards))
}

fn offered(runner: &GameRunner, card: ObjectId) -> bool {
    spell_objects_available_to_cast(runner.state(), P0).contains(&card)
        && can_cast_object_now(runner.state(), P0, card)
}

fn announce(runner: &mut GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .expect("cast the split card");
}

fn target_the_bears(runner: &mut GameRunner) {
    if !matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        return;
    }
    let bears = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Grizzly Bears");
    runner
        .act(GameAction::ChooseTarget {
            target: bears.map(TargetRef::Object),
        })
        .expect("target the Bears");
}

/// CR 709.3a: Discovery // Dispersal is cast from where the permission admits
/// only its instant half, which is not the half the card shows.
fn casts_dispersal_only(runner: &mut GameRunner, discovery: ObjectId) {
    assert!(
        offered(runner, discovery),
        "the instant half earns the offer"
    );
    announce(runner, discovery);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "expected the face prompt, got {:?}",
        runner.state().waiting_for
    );
    let listed = engine::ai_support::legal_actions(runner.state());
    assert!(listed.contains(&GameAction::ChooseModalFace { back_face: true }));
    assert!(!listed.contains(&GameAction::ChooseModalFace { back_face: false }));
    assert!(
        runner
            .act(GameAction::ChooseModalFace { back_face: false })
            .is_err(),
        "Discovery is a sorcery"
    );
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("choose Dispersal");
    target_the_bears(runner);
    let spell = &runner.state().objects[&discovery];
    assert_eq!(
        spell.zone,
        Zone::Stack,
        "waiting_for={:?}",
        runner.state().waiting_for
    );
    assert_eq!(spell.name, "Dispersal");
}

#[test]
fn graveyard_permission_admits_a_split_card_by_its_other_half() {
    let Some((mut runner, discovery)) =
        graveyard_board(INSTANTS_FROM_GRAVEYARD, "Discovery", DISPERSAL_MANA)
    else {
        return;
    };
    casts_dispersal_only(&mut runner, discovery);
}

/// Asking about the other half costs one scratch copy of the game however many
/// split cards are asked, and reading a showing half costs none. Discovery shows
/// its sorcery half and needs the other; Commit shows its instant half.
#[test]
fn listing_castable_split_cards_copies_the_game_at_most_once() {
    let Some(db) = load_db() else {
        return;
    };
    let copies_listing = |cards: &[&str]| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Permission Source", 1, 1, INSTANTS_FROM_GRAVEYARD);
        let cards: Vec<ObjectId> = cards
            .iter()
            .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
            .collect();
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        let before = take_cost_snapshot();
        let offered = spell_objects_available_to_cast(runner.state(), P0);
        let copies = take_cost_snapshot().since(before).state_copies;
        for card in &cards {
            assert!(offered.contains(card), "every card has an instant half");
        }
        copies
    };

    assert_eq!(copies_listing(&["Commit", "Commit"]), 0);
    assert_eq!(copies_listing(&["Discovery"]), 1);
    assert_eq!(
        copies_listing(&[
            "Discovery",
            "Discovery",
            "Commit",
            "Discovery",
            "Commit",
            "Discovery",
        ]),
        1
    );
}

/// Asking about the other half looks at that card alone, so listing twice as
/// many split cards reads showing halves twice as often, not four times.
#[test]
fn listing_split_cards_in_a_graveyard_reads_each_one_once() {
    let Some(db) = load_db() else {
        return;
    };
    // `pairs` Commits, offered as they show, and `pairs` Discoveries, each
    // asked about again.
    let reads_listing = |pairs: usize| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Permission Source", 1, 1, INSTANTS_FROM_GRAVEYARD);
        let cards: Vec<ObjectId> = (0..pairs)
            .flat_map(|_| ["Commit", "Discovery"])
            .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
            .collect();
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        let before = showing_half_reads();
        let offered = spell_objects_available_to_cast(runner.state(), P0);
        let reads = showing_half_reads() - before;
        for card in &cards {
            assert!(offered.contains(card), "every card has an instant half");
        }
        reads
    };

    let two = reads_listing(2);
    assert!(two > 0, "reach: showing halves are read");
    assert_eq!(reads_listing(4), 2 * two);
}

/// The same under a permission that reaches an opponent's graveyard.
///
/// Synthetic spell: The Great Work grants instants and sorceries from any
/// graveyard; only instants are granted here.
#[test]
fn listing_split_cards_in_any_graveyard_reads_each_one_once() {
    let Some(db) = load_db() else {
        return;
    };
    let reads_listing = |pairs: usize| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let grant = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Graveyard Grant",
                false,
                "Until end of turn, you may cast instant spells from any graveyard.",
            )
            .with_mana_cost(ManaCost::zero())
            .id();
        let cards: Vec<ObjectId> = (0..pairs)
            .flat_map(|_| ["Commit", "Discovery"])
            .map(|name| scenario.add_real_card(P1, name, Zone::Graveyard, db))
            .collect();
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        runner.cast(grant).commit();
        runner.advance_until_stack_empty();
        let before = showing_half_reads();
        let offered = spell_objects_available_to_cast(runner.state(), P0);
        let reads = showing_half_reads() - before;
        for card in &cards {
            assert!(offered.contains(card), "every card has an instant half");
        }
        reads
    };

    let two = reads_listing(2);
    assert!(two > 0, "reach: showing halves are read");
    assert_eq!(reads_listing(4), 2 * two);
}

/// The same for cards a permanent has exiled.
#[test]
fn listing_split_cards_in_exile_reads_each_one_once() {
    let Some(db) = load_db() else {
        return;
    };
    let reads_listing = |pairs: usize| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let keeper = scenario
            .add_creature_from_oracle(P0, "Instant Keeper", 1, 1, INSTANT_KEEPER)
            .id();
        let cards: Vec<ObjectId> = (0..pairs)
            .flat_map(|_| ["Commit", "Discovery"])
            .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db))
            .collect();
        // A spare, so the last target prompt is not auto-answered.
        scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        for &card in &cards {
            exile_with(&mut runner, keeper, card);
        }
        let before = showing_half_reads();
        let offered = spell_objects_available_to_cast(runner.state(), P0);
        let reads = showing_half_reads() - before;
        for card in &cards {
            assert!(offered.contains(card), "every card has an instant half");
        }
        reads
    };

    let two = reads_listing(2);
    assert!(two > 0, "reach: showing halves are read");
    assert_eq!(reads_listing(4), 2 * two);
}

/// The same for cards that each carry their own permission, in the caster's
/// exile or in an opponent's graveyard.
#[test]
fn listing_split_cards_with_their_own_permissions_reads_each_one_once() {
    let Some(db) = load_db() else {
        return;
    };
    for (owner, zone) in [(P0, Zone::Exile), (P1, Zone::Graveyard)] {
        let reads_listing = |pairs: usize| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let cards: Vec<ObjectId> = (0..pairs)
                .flat_map(|_| ["Commit", "Discovery"])
                .map(|name| scenario.add_real_card(owner, name, zone, db))
                .collect();
            let mut runner = scenario.build();
            engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
            // Set directly: only the cost of listing is measured here.
            for card in &cards {
                runner
                    .state_mut()
                    .objects
                    .get_mut(card)
                    .expect("card exists")
                    .casting_permissions = vec![instant_grant_to(P0)];
            }
            let before = showing_half_reads();
            let offered = spell_objects_available_to_cast(runner.state(), P0);
            let reads = showing_half_reads() - before;
            for card in &cards {
                assert!(offered.contains(card), "{zone:?}: every card is offered");
            }
            reads
        };

        let two = reads_listing(2);
        assert!(two > 0, "{zone:?}: reach: showing halves are read");
        assert_eq!(reads_listing(4), 2 * two, "{zone:?}");
    }
}

/// Each card is turned back before the next one is asked: with three
/// Discoveries the other two still count as sorcery cards.
///
/// Synthetic permission: no printed card makes a graveyard cast depend on a
/// count of sorcery cards.
#[test]
fn asking_about_one_split_card_leaves_the_others_as_they_were() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(
        P0,
        "Permission Source",
        1,
        1,
        "As long as there are two or more sorcery cards in your graveyard, you may cast \
         instant spells from your graveyard.",
    );
    let cards: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_real_card(P0, "Discovery", Zone::Graveyard, db))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let offered = spell_objects_available_to_cast(runner.state(), P0);
    for card in &cards {
        assert!(offered.contains(card), "two other sorcery cards remain");
    }
}

/// CR 709.3a: the affordable sorcery half doesn't make the card castable when
/// only the instant half is permitted and it can't be paid for.
#[test]
fn an_unpayable_permitted_half_is_not_offered_for_the_other_halfs_price() {
    let Some((runner, discovery)) = graveyard_board(
        INSTANTS_FROM_GRAVEYARD,
        "Discovery",
        &[(1, ManaType::Blue), (1, ManaType::Colorless)],
    ) else {
        return;
    };
    assert!(!can_cast_object_now(runner.state(), P0, discovery));
}

#[test]
fn a_split_card_with_no_permitted_half_is_not_offered() {
    let Some((runner, discovery)) = graveyard_board(
        "You may cast creature spells from your graveyard.",
        "Discovery",
        DISPERSAL_MANA,
    ) else {
        return;
    };
    assert!(!offered(&runner, discovery));
}

#[test]
fn exile_permission_admits_a_split_card_by_its_other_half() {
    let Some((mut runner, cards)) = exile_board(P0, &["Discovery"]) else {
        return;
    };
    casts_dispersal_only(&mut runner, cards[0]);
}

/// CR 108.3 + CR 601.2a: the same for a card the caster doesn't own.
#[test]
fn exile_permission_admits_an_opponents_split_card_by_its_other_half() {
    let Some((mut runner, cards)) = exile_board(P1, &["Discovery"]) else {
        return;
    };
    assert_eq!(runner.state().objects[&cards[0]].owner, P1);
    casts_dispersal_only(&mut runner, cards[0]);
}

/// CR 702.127a: Spring // Mind's instant half can't be cast from exile.
#[test]
fn exile_permission_does_not_admit_an_aftermath_half() {
    let Some((runner, cards)) = exile_board(P0, &["Spring"]) else {
        return;
    };
    assert!(!offered(&runner, cards[0]));
}

/// CR 601.2i: a cancelled cast leaves the card as it was, still offered; the
/// cast that goes through spends the one spell the permission allows.
#[test]
fn a_cancelled_other_half_is_offered_again_and_one_cast_spends_the_permission() {
    let Some((mut runner, cards)) = exile_board(P0, &["Discovery", "Opt"]) else {
        return;
    };
    let (discovery, opt) = (cards[0], cards[1]);
    assert!(offered(&runner, opt), "reach: Opt is an instant");

    // Cancelled once the face is chosen, while the spell is being paid for.
    let card_id = runner.state().objects[&discovery].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: discovery,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("cast the split card");
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("choose Dispersal");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach: Dispersal waits to be paid, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&discovery].name, "Dispersal");
    runner.act(GameAction::CancelCast).expect("cancel the cast");
    assert_eq!(runner.state().objects[&discovery].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&discovery].name, "Discovery");

    casts_dispersal_only(&mut runner, discovery);
    runner.advance_until_stack_empty();
    assert!(!offered(&runner, opt), "the permission was for one spell");
}

/// Sunbird Effigy crafted from Fire // Ice under `lattice`, with Painter's
/// Servant naming `painted` and Glorious Anthem keeping the Effigy alive.
fn effigy_board(lattice: bool, painted: Option<ManaColor>) -> Option<(GameRunner, ObjectId)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if lattice {
        scenario.add_real_card(P0, "Mycosynth Lattice", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
    let standard = scenario.add_real_card(P0, "Sunbird Standard", Zone::Battlefield, db);
    let painter = painted.map(|_| scenario.add_real_card(P0, "Painter's Servant", Zone::Hand, db));
    scenario.add_real_card(P0, "Naturalize", Zone::Hand, db);
    let fire_ice = scenario.add_real_card(P0, "Fire", Zone::Graveyard, db);
    scenario.with_mana_pool(P0, mana(&[(1, ManaType::Green), (8, ManaType::Colorless)]));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    if let (Some(painter), Some(color)) = (painter, painted) {
        runner.cast(painter).commit();
        runner.resolve_top();
        runner
            .act(GameAction::ChooseOption {
                choice: format!("{color:?}"),
            })
            .expect("name a color");
    }
    craft_with(&mut runner, standard, fire_ice);
    assert_eq!(runner.state().objects[&fire_ice].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&standard].name, "Sunbird Effigy");
    Some((runner, standard))
}

/// CR 105.3 + CR 613.1e + CR 613.7: a color added keeps both halves' colors; a
/// color set replaces them, and later additions don't bring them back.
#[test]
fn sunbird_effigy_follows_color_changes_to_the_exiled_split_card() {
    for (lattice, painted, colors) in [
        (false, Some(ManaColor::Green), 3),
        (false, Some(ManaColor::Red), 2),
        (true, None, 0),
        (true, Some(ManaColor::Green), 1),
        // The added color is the front half's own.
        (true, Some(ManaColor::Red), 1),
    ] {
        let Some((runner, effigy)) = effigy_board(lattice, painted) else {
            return;
        };
        assert_eq!(
            pt(&runner, effigy),
            (Some(colors + 1), Some(colors + 1)),
            "lattice={lattice} painted={painted:?}"
        );
    }
}

/// CR 611.3a: both colors count again once Mycosynth Lattice is gone.
#[test]
fn sunbird_effigy_counts_both_colors_again_after_the_lattice_leaves() {
    let Some((mut runner, effigy)) = effigy_board(true, None) else {
        return;
    };
    let named = |runner: &GameRunner, name: &str| {
        runner
            .state()
            .objects
            .values()
            .find(|object| object.name == name)
            .map(|object| object.id)
            .expect("the card is in the game")
    };
    let lattice = named(&runner, "Mycosynth Lattice");
    let naturalize = named(&runner, "Naturalize");
    assert_eq!(pt(&runner, effigy), (Some(1), Some(1)));

    runner.cast(naturalize).target_object(lattice).commit();
    runner.advance_until_stack_empty();
    evaluate_layers(runner.state_mut());

    assert_eq!(runner.state().objects[&lattice].zone, Zone::Graveyard);
    assert_eq!(pt(&runner, effigy), (Some(3), Some(3)));
}

/// CR 105.3 + CR 702.102b: a fused Wear // Tear under Mycosynth Lattice is a
/// colorless spell, although both halves are printed with a color.
///
/// Synthetic observer: nearest printed card: Guttersnipe ("Whenever you cast an
/// instant or sorcery spell").
#[test]
fn a_fused_split_spell_made_colorless_is_neither_halfs_color() {
    let Some(db) = load_db() else {
        return;
    };
    for (lattice, color, gained) in [
        (false, "red", 1),
        (false, "white", 1),
        (true, "red", 0),
        (true, "white", 0),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if lattice {
            scenario.add_real_card(P0, "Mycosynth Lattice", Zone::Battlefield, db);
        }
        scenario.add_creature_from_oracle(
            P0,
            "Color Watcher",
            1,
            1,
            &format!("Whenever you cast a {color} spell, you gain 1 life."),
        );
        // Reads the color the cast was recorded with.
        let counter = scenario
            .add_creature_from_oracle(
                P0,
                "Color Counter",
                1,
                1,
                &format!("Color Counter gets +1/+1 for each {color} spell you've cast this turn."),
            )
            .id();
        let ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
        let anthem = scenario.add_real_card(P1, "Glorious Anthem", Zone::Battlefield, db);
        let wear = scenario.add_real_card(P0, "Wear", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            mana(&[
                (1, ManaType::Red),
                (1, ManaType::White),
                (1, ManaType::Colorless),
            ]),
        );
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        let life = runner.state().players[0].life;

        runner
            .cast(wear)
            .casting_variant(CastingVariant::Fuse)
            .target_objects(&[ring, anthem])
            .commit();
        runner.advance_until_stack_empty();

        assert_eq!(runner.state().objects[&ring].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&anthem].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().players[0].life,
            life + gained,
            "lattice={lattice} color={color}"
        );
        evaluate_layers(runner.state_mut());
        assert_eq!(
            pt(&runner, counter),
            (Some(1 + gained), Some(1 + gained)),
            "lattice={lattice} color={color}"
        );
    }
}

/// CR 601.2b: from exile the face prompt refuses a half that can't be paid for,
/// before any payment starts.
#[test]
fn the_exile_face_prompt_refuses_an_unpayable_half() {
    let Some((mut runner, cards)) = exile_board_with(
        P0,
        &["Discovery"],
        "an instant or sorcery spell",
        &[(1, ManaType::Blue), (1, ManaType::Colorless)],
    ) else {
        return;
    };
    let discovery = cards[0];
    assert!(
        offered(&runner, discovery),
        "reach: Discovery can be paid for"
    );
    let card_id = runner.state().objects[&discovery].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: discovery,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("cast the split card");
    assert!(runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .is_err());
    runner
        .act(GameAction::ChooseModalFace { back_face: false })
        .expect("choose Discovery");
}

/// CR 601.3 + CR 709.3a: the same through a permanent's standing permission over
/// the cards exiled with it.
///
/// Synthetic permission: nearest printed card: Intrepid Paleontologist ("You may
/// cast Dinosaur creature spells from among cards you own exiled with this
/// creature.").
#[test]
fn a_permanents_exile_permission_admits_a_split_card_by_its_other_half() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let keeper = scenario
        .add_creature_from_oracle(P0, "Instant Keeper", 1, 1, INSTANT_KEEPER)
        .id();
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let discovery = scenario.add_real_card(P0, "Discovery", Zone::Graveyard, db);
    // A second legal target, so the target prompt is not auto-answered.
    scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
    scenario.with_mana_pool(P0, mana(DISPERSAL_MANA));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert!(!offered(&runner, discovery), "nothing permits it yet");

    exile_with(&mut runner, keeper, discovery);

    casts_dispersal_only(&mut runner, discovery);
}
