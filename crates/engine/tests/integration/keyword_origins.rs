use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_views, DerivedViews, KeywordOriginView, KeywordView};
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{PerpetualModification, TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{BestowCost, Keyword, ProtectionTarget, WardCost};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn scenario(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn card(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        P0,
        name,
        zone,
        shared_card_db().expect("printed card fixture"),
    )
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());
    runner
}

fn projected(state: &GameState, viewer: Option<PlayerId>) -> GameState {
    match viewer {
        Some(viewer) => filter_state_for_viewer(state, viewer),
        None => filter_state_for_unseated_viewer(state),
    }
}

fn list<'a>(views: &'a DerivedViews, index: Option<&usize>) -> Option<&'a [KeywordView]> {
    index.map(|&index| views.keyword_lists[index].as_slice())
}

fn assert_rows(
    state: &GameState,
    object: ObjectId,
    markers: &[KeywordView],
    preview: &[KeywordView],
) {
    for viewer in [Some(P0), Some(P1), None] {
        let filtered = projected(state, viewer);
        let views = derive_views(&filtered, viewer);
        assert_eq!(
            list(&views, views.keyword_markers.get(&object)),
            (!markers.is_empty()).then_some(markers),
            "markers for {object:?} as {viewer:?}"
        );
        assert_eq!(
            list(&views, views.preview_only_keywords.get(&object)),
            (!preview.is_empty()).then_some(preview),
            "preview for {object:?} as {viewer:?}"
        );
    }
}

fn printed(keyword: Keyword) -> KeywordView {
    KeywordView {
        keyword,
        origin: KeywordOriginView::Printed,
    }
}

fn granted(keyword: Keyword, source: Option<&str>) -> KeywordView {
    KeywordView {
        keyword,
        origin: KeywordOriginView::Granted {
            source_name: source.map(str::to_owned),
        },
    }
}

fn protection(color: ManaColor) -> Keyword {
    Keyword::Protection(ProtectionTarget::Color(color))
}

fn assert_priority(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn choose_option(runner: &mut GameRunner, option: &str) {
    let WaitingFor::NamedChoice {
        player, options, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected named choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let choice = options
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(option))
        .expect(option)
        .clone();
    runner.act(GameAction::ChooseOption { choice }).unwrap();
    assert_priority(runner);
}

fn cast_color_aura(runner: &mut GameRunner, aura: ObjectId, host: ObjectId, color: &str) {
    runner.cast(aura).target_object(host).resolve();
    choose_option(runner, color);
    assert_eq!(runner.state().objects[&aura].attached_to, Some(host.into()));
}

#[test]
fn two_chosen_protections_keep_their_exact_sources() {
    // Main's attribution lookup sees two unresolved ChosenColor grants; neither
    // the exact key nor the shared-name fallback names the two concrete rows.
    for (first_word, first_color, second_word, second_color) in [
        ("Red", ManaColor::Red, "Green", ManaColor::Green),
        ("Green", ManaColor::Green, "Red", ManaColor::Red),
    ] {
        let mut scenario = scenario(&[ManaType::White, ManaType::White, ManaType::Colorless]);
        let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        let blessing = card(&mut scenario, "Benevolent Blessing", Zone::Hand);
        let ward = card(&mut scenario, "Flickering Ward", Zone::Hand);
        let mut runner = build(scenario);
        let first = granted(protection(first_color), Some("Benevolent Blessing"));
        cast_color_aura(&mut runner, blessing, bears, first_word);
        assert_rows(runner.state(), bears, std::slice::from_ref(&first), &[]);
        cast_color_aura(&mut runner, ward, bears, second_word);
        assert_rows(
            runner.state(),
            bears,
            &[
                first,
                granted(protection(second_color), Some("Flickering Ward")),
            ],
            &[],
        );
    }
}

#[test]
fn identical_grants_name_the_first_surviving_source() {
    let mut scenario = scenario(&[
        ManaType::White,
        ManaType::White,
        ManaType::White,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let ward = card(&mut scenario, "Flickering Ward", Zone::Hand);
    let blessing = card(&mut scenario, "Benevolent Blessing", Zone::Hand);
    let mut runner = build(scenario);
    cast_color_aura(&mut runner, ward, bears, "Red");
    let red = protection(ManaColor::Red);
    let first = granted(red.clone(), Some("Flickering Ward"));
    assert_rows(runner.state(), bears, std::slice::from_ref(&first), &[]);
    cast_color_aura(&mut runner, blessing, bears, "Red");
    assert_rows(runner.state(), bears, &[first], &[]);
    runner.activate(ward, 0).resolve();
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&ward].zone, Zone::Hand);
    assert_rows(
        runner.state(),
        bears,
        &[granted(red, Some("Benevolent Blessing"))],
        &[],
    );
}

#[test]
fn one_plate_grant_names_the_plate_for_each_color() {
    let mut scenario = scenario(&[ManaType::Colorless; 4]);
    let commander = card(&mut scenario, "Taigam, Ojutai Master", Zone::Battlefield);
    let plate = card(&mut scenario, "Commander's Plate", Zone::Hand);
    let mut runner = build(scenario);
    // The fixture represents a designated commander already on the battlefield.
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    runner
        .cast(plate)
        .resolve()
        .assert_zone(&[plate], Zone::Battlefield);
    assert_priority(&runner);
    assert_rows(runner.state(), commander, &[], &[]);
    runner.activate(plate, 0).target_object(commander).resolve();
    assert_priority(&runner);
    assert_eq!(
        runner.state().objects[&plate].attached_to,
        Some(commander.into())
    );
    // CR 702.16i: the shorthand represents three separate protection abilities.
    let rows = [ManaColor::Black, ManaColor::Red, ManaColor::Green]
        .map(|color| granted(protection(color), Some("Commander's Plate")));
    assert_rows(runner.state(), commander, &rows, &[]);
}

fn activate_mother(runner: &mut GameRunner, mother: ObjectId, recipient: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: mother,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(recipient)),
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mother);
    assert!(runner.state().objects[&mother].tapped);
}

fn finish_mother(runner: &mut GameRunner) {
    runner.resolve_top();
    choose_option(runner, "Red");
}

#[test]
fn printed_and_granted_protection_do_not_share_an_origin() {
    // Main's name fallback counts both live Protection rows but sees only one
    // ChosenColor grant, so the red grant gets no Mother of Runes label.
    let mut scenario = scenario(&[]);
    let knight = card(&mut scenario, "Black Knight", Zone::Battlefield);
    let mother = card(&mut scenario, "Mother of Runes", Zone::Battlefield);
    // CR 702.16b: the Knight's white protection normally bars Mother's
    // ability. Darkest Hour makes its source black without removing protection.
    card(&mut scenario, "Darkest Hour", Zone::Battlefield);
    let mut runner = build(scenario);
    let own = [
        printed(Keyword::FirstStrike),
        printed(protection(ManaColor::White)),
    ];
    assert_rows(runner.state(), knight, &own, &[]);
    activate_mother(&mut runner, mother, knight);
    finish_mother(&mut runner);
    assert_rows(
        runner.state(),
        knight,
        &[
            own[0].clone(),
            own[1].clone(),
            granted(protection(ManaColor::Red), Some("Mother of Runes")),
        ],
        &[],
    );
}

fn ward_two() -> Keyword {
    Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))
}

#[test]
fn cloak_hides_the_printed_face_but_a_face_up_copy_prints_ward() {
    // Main sends the Ward badge but treats it as ordinary printed Ward, because
    // the face-down profile installed Ward into both keyword lists.
    for hidden in ["Black Knight", "Grizzly Bears"] {
        // Neither the observer nor the holder sees the hidden card's name in the rows.
        let mut scenario = scenario(&[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]);
        let creature = card(&mut scenario, hidden, Zone::Library);
        let coat = card(&mut scenario, "Cryptic Coat", Zone::Hand);
        let clone = card(&mut scenario, "Clone", Zone::Hand);
        let mut runner = build(scenario);
        runner
            .cast(coat)
            .resolve()
            .assert_zone(&[coat], Zone::Battlefield);
        assert_priority(&runner);
        assert!(runner.state().objects[&creature].face_down);
        assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
        let cloaked = KeywordView {
            keyword: ward_two(),
            origin: KeywordOriginView::Cloaked,
        };
        assert_rows(
            runner.state(),
            creature,
            std::slice::from_ref(&cloaked),
            &[],
        );
        // CR 707.2 + CR 708.2: the face-down profile supplies the copy's values.
        runner
            .cast(clone)
            .replacement_choice(0)
            .accept_optional()
            .copy_target(creature)
            .resolve()
            .assert_zone(&[clone], Zone::Battlefield);
        assert_priority(&runner);
        let copied = &runner.state().objects[&clone];
        assert!(!copied.face_down);
        assert_eq!(
            (
                copied.power(Reader::Outside),
                copied.toughness(Reader::Outside)
            ),
            (Some(2), Some(2))
        );
        assert!(copied.name.is_empty());
        assert_rows(runner.state(), clone, &[printed(ward_two())], &[]);
        assert_rows(runner.state(), creature, &[cloaked], &[]);
    }
}

#[test]
fn disguise_ward_is_not_printed() {
    // Main compares live keywords to base_keywords and shows Ward as printed.
    let mut scenario = scenario(&[ManaType::Colorless; 3]);
    let witness = card(&mut scenario, "Granite Witness", Zone::Hand);
    let mut runner = build(scenario);
    runner
        .cast(witness)
        .casting_variant(CastingVariant::FaceDown)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve()
        .assert_zone(&[witness], Zone::Battlefield);
    assert_priority(&runner);
    assert!(runner.state().objects[&witness].face_down);
    assert_rows(
        runner.state(),
        witness,
        &[KeywordView {
            keyword: ward_two(),
            origin: KeywordOriginView::Disguised,
        }],
        &[],
    );
}

#[test]
fn lost_printed_flying_is_granted_when_it_returns() {
    let mut scenario = scenario(&[ManaType::Blue, ManaType::Blue, ManaType::Colorless]);
    let angel = card(&mut scenario, "Serra Angel", Zone::Battlefield);
    let frog = card(&mut scenario, "Turn to Frog", Zone::Hand);
    let jump = card(&mut scenario, "Jump", Zone::Hand);
    let mut runner = build(scenario);
    assert_rows(
        runner.state(),
        angel,
        &[printed(Keyword::Flying), printed(Keyword::Vigilance)],
        &[],
    );
    runner
        .cast(frog)
        .target_object(angel)
        .resolve()
        .assert_zone(&[frog], Zone::Graveyard);
    assert_priority(&runner);
    assert_rows(runner.state(), angel, &[], &[]);
    runner
        .cast(jump)
        .target_object(angel)
        .resolve()
        .assert_zone(&[jump], Zone::Graveyard);
    assert_priority(&runner);
    assert_rows(
        runner.state(),
        angel,
        &[granted(Keyword::Flying, Some("Jump"))],
        &[],
    );
}

fn ringleader(runner: &mut GameRunner, source: ObjectId, recipient: ObjectId) {
    runner
        .cast(source)
        .resolve()
        .assert_zone(&[source], Zone::Battlefield);
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count: 1,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Ringleader must offer the hand card, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, source);
    assert!(cards.contains(&recipient));
    let previous_grants = runner.state().objects[&recipient].perpetual_mods.len();
    runner
        .act(GameAction::SelectCards {
            cards: vec![recipient],
        })
        .unwrap();
    assert_priority(runner);
    assert!(matches!(
        &runner.state().objects[&recipient].perpetual_mods[previous_grants..],
        [PerpetualModification::GrantKeywords { keywords }] if keywords.as_slice() == [Keyword::Haste]
    ));
}

#[test]
fn counter_suspect_and_perpetual_grants_are_unnamed() {
    let mut scenario = scenario(&[
        ManaType::Red,
        ManaType::Green,
        ManaType::Black,
        ManaType::Black,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Hand);
    let ringleader_id = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let fangs = card(&mut scenario, "Unexpected Fangs", Zone::Hand);
    let meddler = card(&mut scenario, "Clandestine Meddler", Zone::Hand);
    let mut runner = build(scenario);
    ringleader(&mut runner, ringleader_id, bears);
    let haste = granted(Keyword::Haste, None);
    runner
        .cast(bears)
        .resolve()
        .assert_zone(&[bears], Zone::Battlefield);
    assert_rows(runner.state(), bears, std::slice::from_ref(&haste), &[]);
    runner
        .cast(fangs)
        .target_object(bears)
        .resolve()
        .assert_zone(&[fangs], Zone::Graveyard);
    assert_priority(&runner);
    assert_rows(
        runner.state(),
        bears,
        &[haste.clone(), granted(Keyword::Lifelink, None)],
        &[],
    );
    runner
        .cast(meddler)
        .target_object(bears)
        .resolve()
        .assert_zone(&[meddler], Zone::Battlefield);
    assert_priority(&runner);
    assert!(runner.state().objects[&bears].is_suspected);
    // CR 701.60c + CR 122.1b: suspect is seeded before the counter fold.
    assert_rows(
        runner.state(),
        bears,
        &[
            haste,
            granted(Keyword::Menace, None),
            granted(Keyword::Lifelink, None),
        ],
        &[],
    );
}

#[test]
fn ringleader_does_not_relabel_fervent_champions_haste() {
    let mut scenario = scenario(&[ManaType::Red; 2]);
    let champion = card(&mut scenario, "Fervent Champion", Zone::Hand);
    let ringleader_id = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let mut runner = build(scenario);
    ringleader(&mut runner, ringleader_id, champion);
    assert_rows(runner.state(), champion, &[], &[]);
    runner
        .cast(champion)
        .resolve()
        .assert_zone(&[champion], Zone::Battlefield);
    assert_priority(&runner);
    assert_rows(
        runner.state(),
        champion,
        &[printed(Keyword::FirstStrike), printed(Keyword::Haste)],
        &[],
    );
}

fn restore(state: &GameState) -> GameState {
    let save = serde_json::to_vec(&PersistedGameState::capture(state.clone())).unwrap();
    serde_json::from_slice::<PersistedGameState>(&save)
        .unwrap()
        .into_game_state()
        .unwrap()
}

#[test]
fn phased_out_keywords_are_unknown_after_load_until_phase_in() {
    let mut scenario = scenario(&[ManaType::Blue, ManaType::Colorless]);
    let angel = card(&mut scenario, "Serra Angel", Zone::Battlefield);
    let ripple = card(&mut scenario, "Reality Ripple", Zone::Hand);
    scenario.add_real_card(P1, "Island", Zone::Library, shared_card_db().unwrap());
    card(&mut scenario, "Island", Zone::Library);
    let mut runner = build(scenario);
    let own = [printed(Keyword::Flying), printed(Keyword::Vigilance)];
    assert_rows(runner.state(), angel, &own, &[]);
    runner
        .cast(ripple)
        .target_object(angel)
        .resolve()
        .assert_zone(&[ripple], Zone::Graveyard);
    assert_priority(&runner);
    assert!(runner.state().objects[&angel].is_phased_out());
    assert_rows(runner.state(), angel, &own, &[]);
    *runner.state_mut() = restore(runner.state());
    assert!(runner.state().objects[&angel].is_phased_out());
    assert_rows(
        runner.state(),
        angel,
        &[Keyword::Flying, Keyword::Vigilance].map(|keyword| KeywordView {
            keyword,
            origin: KeywordOriginView::Unknown,
        }),
        &[],
    );
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().objects[&angel].is_phased_out());
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P0);
    assert!(!runner.state().objects[&angel].is_phased_out());
    assert_rows(runner.state(), angel, &own, &[]);
}

#[test]
fn identical_creatures_share_one_ordered_keyword_list() {
    let mut scenario = scenario(&[]);
    let hawks: Vec<_> = (0..200)
        .map(|_| card(&mut scenario, "Suntail Hawk", Zone::Battlefield))
        .collect();
    let angel = card(&mut scenario, "Serra Angel", Zone::Battlefield);
    let runner = build(scenario);
    let filtered = projected(runner.state(), Some(P0));
    let views = derive_views(&filtered, Some(P0));
    let again = derive_views(&filtered, Some(P0));

    assert_eq!(views, again);
    assert_eq!(views.keyword_lists.len(), 2);
    assert!(views.preview_only_keywords.is_empty());
    assert_eq!(views.keyword_markers.len(), hawks.len() + 1);
    for hawk in hawks {
        let index = views.keyword_markers.get(&hawk);
        assert_eq!(index, Some(&0));
        assert_eq!(
            list(&views, index),
            Some([printed(Keyword::Flying)].as_slice())
        );
    }
    let index = views.keyword_markers.get(&angel);
    assert_eq!(index, Some(&1));
    assert_eq!(
        list(&views, index),
        Some([printed(Keyword::Flying), printed(Keyword::Vigilance)].as_slice())
    );
}

#[test]
fn two_identical_permanents_publish_each_creatures_flying_source() {
    // The client decides whether to aggregate these rows in a fan. The engine
    // reports both creatures independently, even though their card names match.
    for same_source in [false, true] {
        let mut scenario = scenario(&[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
        ]);
        let a = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        let b = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        let runner = if same_source {
            let formation = card(&mut scenario, "Aerial Formation", Zone::Hand);
            let mut runner = build(scenario);
            runner
                .cast(formation)
                .target_objects(&[a, b])
                .resolve()
                .assert_zone(&[formation], Zone::Graveyard);
            for id in [a, b] {
                assert_rows(
                    runner.state(),
                    id,
                    &[granted(Keyword::Flying, Some("Aerial Formation"))],
                    &[],
                );
            }
            runner
        } else {
            let jump = card(&mut scenario, "Jump", Zone::Hand);
            let flight = card(&mut scenario, "Flight", Zone::Hand);
            let mut runner = build(scenario);
            runner
                .cast(jump)
                .target_object(a)
                .resolve()
                .assert_zone(&[jump], Zone::Graveyard);
            assert_rows(
                runner.state(),
                a,
                &[granted(Keyword::Flying, Some("Jump"))],
                &[],
            );
            assert_rows(runner.state(), b, &[], &[]);
            runner
                .cast(flight)
                .target_object(b)
                .resolve()
                .assert_zone(&[flight], Zone::Battlefield);
            assert_rows(
                runner.state(),
                a,
                &[granted(Keyword::Flying, Some("Jump"))],
                &[],
            );
            assert_rows(
                runner.state(),
                b,
                &[granted(Keyword::Flying, Some("Flight"))],
                &[],
            );
            runner
        };
        assert_priority(&runner);
        assert_eq!(
            runner.state().objects[&a].name,
            runner.state().objects[&b].name
        );
        let filtered = projected(runner.state(), Some(P0));
        let views = derive_views(&filtered, Some(P0));
        assert_eq!(
            views.keyword_markers[&a] == views.keyword_markers[&b],
            same_source
        );
    }
}

#[test]
fn bestows_enchant_is_granted_and_the_runes_equipment_is_the_granter() {
    let mut scenario = scenario(&[
        ManaType::White,
        ManaType::White,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let other = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let eidolon = card(&mut scenario, "Hopeful Eidolon", Zone::Hand);
    let rune = card(&mut scenario, "Rune of Sustenance", Zone::Hand);
    let equipment = card(&mut scenario, "Bonesplitter", Zone::Battlefield);
    card(&mut scenario, "Island", Zone::Library);
    let mut runner = build(scenario);
    let enchant = granted(
        Keyword::Enchant(TargetFilter::Typed(TypedFilter::creature())),
        None,
    );
    runner
        .cast(eidolon)
        .casting_variant(CastingVariant::Bestow)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(other)
        .commit();
    assert_eq!(runner.state().objects[&eidolon].zone, Zone::Stack);
    assert!(runner.state().objects[&eidolon].bestow_form.is_some());
    let bestow = printed(Keyword::Bestow(BestowCost::Mana(ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 3,
    })));
    runner.resolve_top();
    assert_priority(&runner);
    assert_eq!(
        runner.state().objects[&eidolon].attached_to,
        Some(other.into())
    );
    assert_rows(
        runner.state(),
        eidolon,
        &[printed(Keyword::Lifelink), enchant],
        &[bestow],
    );
    runner.activate(equipment, 0).target_object(bears).resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(bears.into())
    );
    assert_rows(runner.state(), bears, &[], &[]);
    runner
        .cast(rune)
        .target_object(equipment)
        .resolve()
        .assert_hand_drawn(P0, 1);
    assert_priority(&runner);
    assert_eq!(
        runner.state().objects[&rune].attached_to,
        Some(equipment.into())
    );
    assert_rows(
        runner.state(),
        bears,
        &[granted(Keyword::Lifelink, Some("Bonesplitter"))],
        &[],
    );
}

#[test]
fn text_changes_stay_printed_and_basic_land_type_overwrite_clears_rows() {
    let mut scenario = scenario(&[
        ManaType::Blue,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let knight = card(&mut scenario, "Black Knight", Zone::Battlefield);
    let citadel = card(&mut scenario, "Darksteel Citadel", Zone::Battlefield);
    let sleight = card(&mut scenario, "Sleight of Mind", Zone::Hand);
    let moon = card(&mut scenario, "Blood Moon", Zone::Hand);
    let mut runner = build(scenario);
    assert_rows(
        runner.state(),
        knight,
        &[
            printed(Keyword::FirstStrike),
            printed(protection(ManaColor::White)),
        ],
        &[],
    );
    assert_rows(
        runner.state(),
        citadel,
        &[printed(Keyword::Indestructible)],
        &[],
    );
    runner
        .cast(sleight)
        .target_object(knight)
        .choose_option("White -> Green")
        .resolve()
        .assert_zone(&[sleight], Zone::Graveyard);
    assert_priority(&runner);
    assert_rows(
        runner.state(),
        knight,
        &[
            printed(Keyword::FirstStrike),
            printed(protection(ManaColor::Green)),
        ],
        &[],
    );
    runner
        .cast(moon)
        .resolve()
        .assert_zone(&[moon], Zone::Battlefield);
    assert_priority(&runner);
    assert!(runner.state().objects[&citadel]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Mountain"));
    // CR 305.7: the imposed basic land type strips the land's rules text.
    assert_rows(runner.state(), citadel, &[], &[]);
}

#[test]
fn graveyard_static_names_anger() {
    let mut scenario = scenario(&[]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let anger = card(&mut scenario, "Anger", Zone::Graveyard);
    let mountain = card(&mut scenario, "Mountain", Zone::Hand);
    let mut runner = build(scenario);
    assert_eq!(runner.state().objects[&anger].zone, Zone::Graveyard);
    assert_rows(runner.state(), bears, &[], &[]);
    let card_id = runner.state().objects[&mountain].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: mountain,
            card_id,
        })
        .unwrap();
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Battlefield);
    assert_rows(
        runner.state(),
        bears,
        &[granted(Keyword::Haste, Some("Anger"))],
        &[],
    );
}

#[test]
fn mothers_latched_public_name_survives_either_bounce_timing_but_not_face_down() {
    for bounce_first in [true, false] {
        let mut scenario = scenario(&[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::White,
        ]);
        card(&mut scenario, "Leyline of Anticipation", Zone::Battlefield);
        let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
        let mother = card(&mut scenario, "Mother of Runes", Zone::Battlefield);
        let bounce = card(&mut scenario, "Unsummon", Zone::Hand);
        let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
        let mut runner = build(scenario);
        activate_mother(&mut runner, mother, bears);
        if bounce_first {
            runner.cast(bounce).target_object(mother).commit();
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().objects[&mother].zone, Zone::Hand);
        }
        finish_mother(&mut runner);
        let red = protection(ManaColor::Red);
        let named = granted(red.clone(), Some("Mother of Runes"));
        assert_rows(runner.state(), bears, std::slice::from_ref(&named), &[]);
        if !bounce_first {
            runner
                .cast(bounce)
                .target_object(mother)
                .resolve()
                .assert_zone(&[mother], Zone::Hand);
        }
        assert_rows(runner.state(), bears, std::slice::from_ref(&named), &[]);
        runner
            .cast(mother)
            .resolve()
            .assert_zone(&[mother], Zone::Battlefield);
        assert_rows(runner.state(), bears, &[named], &[]);
        runner
            .cast(cyber)
            .target_object(mother)
            .resolve()
            .assert_zone(&[cyber], Zone::Graveyard);
        assert_priority(&runner);
        assert!(runner.state().objects[&mother].face_down);
        assert_rows(runner.state(), bears, &[granted(red, None)], &[]);
        for viewer in [Some(P0), Some(P1), None] {
            let filtered = projected(runner.state(), viewer);
            assert!(filtered
                .transient_continuous_effects
                .iter()
                .filter(|effect| effect.source_id == mother)
                .all(|effect| effect.public_source_name.is_none()));
        }
    }
}

#[test]
fn legacy_save_names_a_keyword_source_still_in_plain_sight() {
    let mut scenario = scenario(&[]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let mother = card(&mut scenario, "Mother of Runes", Zone::Battlefield);
    let mut runner = build(scenario);
    activate_mother(&mut runner, mother, bears);
    finish_mother(&mut runner);
    let mut save = serde_json::to_value(runner.state()).unwrap();
    for effect in save["transient_continuous_effects"].as_array_mut().unwrap() {
        assert!(effect
            .as_object_mut()
            .unwrap()
            .remove("public_source_name")
            .is_some());
    }
    // Keyword origins are not saved; a restore works them out again.
    let old = restore(&serde_json::from_value(save).unwrap());
    assert_rows(
        &old,
        bears,
        &[granted(protection(ManaColor::Red), Some("Mother of Runes"))],
        &[],
    );
}

#[test]
fn face_down_at_installation_has_no_name_even_if_a_later_viewer_can_look() {
    let mut scenario = scenario(&[ManaType::Blue; 2]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let mother = card(&mut scenario, "Mother of Runes", Zone::Battlefield);
    let cyber = card(&mut scenario, "Cyber Conversion", Zone::Hand);
    let mut runner = build(scenario);
    activate_mother(&mut runner, mother, bears);
    runner.cast(cyber).target_object(mother).commit();
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&mother].face_down);
    finish_mother(&mut runner);
    let grant = runner
        .state()
        .transient_continuous_effects
        .iter()
        .find(|effect| effect.source_id == mother)
        .expect("the pending Mother ability resolves");
    assert!(grant.public_source_name.is_none());
    assert_rows(
        runner.state(),
        bears,
        &[granted(protection(ManaColor::Red), None)],
        &[],
    );
}

#[test]
fn names_are_redacted_when_the_recorded_id_returns_face_down() {
    let mut scenario = scenario(&[
        ManaType::Red,
        ManaType::Black,
        ManaType::Black,
        ManaType::Green,
        ManaType::Green,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    card(&mut scenario, "Leyline of Anticipation", Zone::Battlefield);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let mother = card(&mut scenario, "Mother of Runes", Zone::Battlefield);
    let decoy = card(&mut scenario, "Wind Drake", Zone::Graveyard);
    let bolt = card(&mut scenario, "Lightning Bolt", Zone::Hand);
    let conscription = card(&mut scenario, "Ghastly Conscription", Zone::Hand);
    let gemrazer = card(&mut scenario, "Gemrazer", Zone::Hand);
    let mut runner = build(scenario);
    let old_incarnation = runner.state().objects[&mother].incarnation;
    activate_mother(&mut runner, mother, bears);
    runner.cast(bolt).target_object(mother).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&mother].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    runner.cast(conscription).target_player(P0).commit();
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    for id in [mother, decoy] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert!(runner.state().objects[&id].face_down);
    }
    assert_ne!(runner.state().objects[&mother].incarnation, old_incarnation);
    finish_mother(&mut runner);
    let effect = runner
        .state()
        .transient_continuous_effects
        .iter()
        .find(|effect| effect.source_id == mother)
        .unwrap();
    assert_eq!(
        effect.public_source_name.get().as_deref(),
        Some("Mother of Runes")
    );
    let effect_id = effect.id;
    let mut unnamed = effect.clone();
    *unnamed.public_source_name.get_mut() = None;
    assert_eq!(
        *effect, unnamed,
        "display data does not change rules equality"
    );
    assert_eq!(
        engine::types::display_only::rules_projection(effect).unwrap(),
        engine::types::display_only::rules_projection(&unnamed).unwrap(),
        "display data is absent from rules serialization",
    );
    assert_rows(
        runner.state(),
        bears,
        &[granted(protection(ManaColor::Red), None)],
        &[],
    );
    for viewer in [Some(P0), Some(P1), None] {
        let filtered = projected(runner.state(), viewer);
        let wire = serde_json::to_value(&filtered).unwrap();
        let rows = wire["transient_continuous_effects"].as_array().unwrap();
        let row = rows.iter().find(|row| row["id"] == effect_id).unwrap();
        assert_eq!(row["source_id"], serde_json::to_value(mother).unwrap());
        assert!(row.get("public_source_name").is_none());
        // The legacy `source_name`/`source_id` pair is not changed here.
    }
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(mother)
        .commit();
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: engine::game::merge::MergeSide::Top,
        })
        .unwrap();
    assert_priority(&runner);
    let pile = &runner.state().objects[&mother];
    assert!(!pile.face_down);
    assert_eq!(pile.component_face_down, Some(true));
    assert_rows(
        runner.state(),
        bears,
        &[granted(protection(ManaColor::Red), None)],
        &[],
    );
}

#[test]
fn a_frozen_grant_does_not_name_a_source_that_changed_while_it_was_phased_out() {
    let mut scenario = scenario(&[
        ManaType::Blue,
        ManaType::Blue,
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let archetype = card(&mut scenario, "Archetype of Imagination", Zone::Battlefield);
    let template = card(&mut scenario, "Grizzly Bears", Zone::Battlefield);
    let ripple = card(&mut scenario, "Reality Ripple", Zone::Hand);
    let weave = card(&mut scenario, "Mirrorweave", Zone::Hand);
    let mut runner = build(scenario);
    assert_rows(
        runner.state(),
        bears,
        &[granted(Keyword::Flying, Some("Archetype of Imagination"))],
        &[],
    );
    runner
        .cast(ripple)
        .target_object(bears)
        .resolve()
        .assert_zone(&[ripple], Zone::Graveyard);
    assert!(runner.state().objects[&bears].is_phased_out());
    assert_rows(
        runner.state(),
        bears,
        &[granted(Keyword::Flying, None)],
        &[],
    );
    runner
        .cast(weave)
        .target_object(template)
        .resolve()
        .assert_zone(&[weave], Zone::Graveyard);
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&archetype].name, "Grizzly Bears");
    assert_rows(
        runner.state(),
        bears,
        &[granted(Keyword::Flying, None)],
        &[],
    );
}

#[test]
fn repeated_perpetual_haste_preserves_its_origin_but_a_spell_copy_prints_it() {
    let mut scenario = scenario(&[
        ManaType::Red,
        ManaType::Red,
        ManaType::Green,
        ManaType::Green,
        ManaType::Blue,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Hand);
    let first = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let second = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let double = card(&mut scenario, "Double Major", Zone::Hand);
    let mut runner = build(scenario);
    let haste = granted(Keyword::Haste, None);
    for source in [first, second] {
        ringleader(&mut runner, source, bears);
    }
    *runner.state_mut() = restore(runner.state());
    runner.cast(bears).commit();
    runner.cast(double).target_object(bears).commit();
    // Resolving Double Major replaces one stack entry with another.
    runner.pass_holding_team().unwrap();
    runner.pass_holding_team().unwrap();
    assert_eq!(runner.state().objects[&double].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 2);
    let copy = runner.state().stack[1].id;
    assert_ne!(copy, bears);
    assert_eq!(runner.state().objects[&copy].zone, Zone::Stack);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&copy].zone, Zone::Battlefield);
    assert_rows(runner.state(), copy, &[printed(Keyword::Haste)], &[]);
    runner.resolve_top();
    assert_priority(&runner);
    assert_rows(runner.state(), bears, &[haste], &[]);
}

#[test]
fn a_legacy_perpetual_grant_stays_unknown_after_another_grant() {
    let mut scenario = scenario(&[
        ManaType::Red,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]);
    let bears = card(&mut scenario, "Grizzly Bears", Zone::Hand);
    let first = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let second = card(&mut scenario, "Reckless Ringleader", Zone::Hand);
    let mut runner = build(scenario);
    ringleader(&mut runner, first, bears);
    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let saved_object = save["state"]["objects"][bears.0.to_string()]
        .as_object_mut()
        .unwrap();
    assert!(saved_object.remove("perpetual_keyword_origins").is_some());
    *runner.state_mut() = serde_json::from_value::<PersistedGameState>(save)
        .unwrap()
        .into_game_state()
        .unwrap();
    let unknown = KeywordView {
        keyword: Keyword::Haste,
        origin: KeywordOriginView::Unknown,
    };
    ringleader(&mut runner, second, bears);
    runner
        .cast(bears)
        .resolve()
        .assert_zone(&[bears], Zone::Battlefield);
    assert_rows(runner.state(), bears, &[unknown], &[]);
}

#[test]
fn a_self_grant_is_unnamed() {
    let mut scenario = scenario(&[ManaType::Red]);
    let reckoner = card(&mut scenario, "Boros Reckoner", Zone::Battlefield);
    let mut runner = build(scenario);
    assert_rows(runner.state(), reckoner, &[], &[]);
    runner.activate(reckoner, 0).resolve();
    assert_priority(&runner);
    assert_rows(
        runner.state(),
        reckoner,
        &[granted(Keyword::FirstStrike, None)],
        &[],
    );
}

#[test]
fn a_flipped_card_does_not_keep_its_front_faces_keyword_row() {
    // Erayo's fourth-spell trigger is Unknown in the fixture. Akki's damage
    // trigger can flip a real front face with a different printed keyword.
    let mut scenario = scenario(&[]);
    let akki = card(&mut scenario, "Akki Lavarunner", Zone::Battlefield);
    let mut runner = build(scenario);
    assert_rows(runner.state(), akki, &[printed(Keyword::Haste)], &[]);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(akki, AttackTarget::Player(P1))])
        .unwrap();
    runner.combat_damage().assert_life_delta(P1, -1);
    assert_priority(&runner);
    assert!(runner.state().objects[&akki].flipped);
    assert_eq!(runner.state().objects[&akki].name, "Tok-Tok, Volcano Born");
    assert_rows(
        runner.state(),
        akki,
        &[printed(protection(ManaColor::Red))],
        &[],
    );
}

#[test]
fn abilities_of_merged_components_are_the_piles_own_keywords() {
    use engine::game::merge::MergeSide;

    let mut scenario = scenario(&[ManaType::Green, ManaType::Green, ManaType::Colorless]);
    let drake = card(&mut scenario, "Wind Drake", Zone::Battlefield);
    let gemrazer = card(&mut scenario, "Gemrazer", Zone::Hand);
    let target = scenario.add_real_card(
        P1,
        "Bonesplitter",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let decoy =
        scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, shared_card_db().unwrap());
    let mut runner = build(scenario);
    assert_rows(runner.state(), drake, &[printed(Keyword::Flying)], &[]);
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(drake)
        .commit();
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .unwrap();
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        source_id: Some(source),
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Gemrazer must offer a mutate-trigger target");
    };
    assert_eq!(*source, drake);
    assert_eq!(target_slots.len(), 1);
    for candidate in [target, decoy] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(candidate)));
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap();
    runner.resolve_top();
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&decoy].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&drake].merged_components.len(), 2);
    // CR 702.140e: the top face supplies flying; the merged-in copy supplies
    // the other abilities, not as a granting effect on the Drake.
    assert_rows(
        runner.state(),
        drake,
        &[
            printed(Keyword::Flying),
            printed(Keyword::Reach),
            printed(Keyword::Trample),
        ],
        &[printed(Keyword::Mutate(ManaCost::Cost {
            shards: vec![ManaCostShard::Green; 2],
            generic: 1,
        }))],
    );
}
