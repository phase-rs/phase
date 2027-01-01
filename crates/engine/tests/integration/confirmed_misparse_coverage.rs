//! Coverage metadata changes support classification, never parsed rules.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use engine::database::CardDatabase;
use engine::game::coverage::{
    analyze_coverage, card_face_coverage, card_face_coverage_with_subtypes, card_face_gaps,
    CardCoverageResult, GapDetail, GapDiagnosis, ENTRY_CONSUMER_GAP, ENTRY_PROJECTION_GAP,
};
use engine::game::deck_loading::default_scheme_deck_entries;
use engine::game::deck_validation::{
    evaluate_deck_compatibility, DeckCompatibilityRequest, DeckCoverage, UnsupportedCard,
};
use engine::game::gap_analysis::{analyze_gaps, GapClass};
use engine::types::ability::{
    is_loyalty_ability_cost, AbilityCost, AbilityTag, ContinuousModification, CostCategory, Effect,
    FilterProp, StaticCondition, TargetChoiceTiming, TargetFilter, TriggerConstraint,
    ZoneChoiceCandidateSource,
};
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::format::{GameFormat, SelectedFormat};
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use serde_json::{Map, Value};
use strum::IntoEnumIterator;

fn fixture() -> &'static Map<String, Value> {
    static RAW: LazyLock<Map<String, Value>> = LazyLock::new(|| {
        // Regeneration requires scripts/gen-test-fixture.py and gzip -9 -n.
        let json = engine::database::integration_fixture::json().unwrap();
        serde_json::from_str(&json).unwrap()
    });
    &RAW
}

fn one_registry(rows: &[(&str, MisparseClass)]) -> ConfirmedMisparses {
    let entries: Vec<String> = rows
        .iter()
        .map(|(key, class)| {
            format!(
                "{{ key = {}, class = {}, clauses = [\"census-cited clause\"] }}",
                serde_json::to_string(key).unwrap(),
                serde_json::to_string(class).unwrap(),
            )
        })
        .collect();
    ConfirmedMisparses::parse(&format!("face = [{}]", entries.join(", "))).unwrap()
}

fn one_row(key: &str, class: MisparseClass) -> ConfirmedMisparses {
    one_registry(&[(key, class)])
}

/// Preserve the original export envelope and every unmodified value. Only the
/// marker produced by the production stamper is replaced, including removal.
fn stamped_export(raw: &Map<String, Value>, list: &ConfirmedMisparses) -> Map<String, Value> {
    let mut faces: BTreeMap<&str, CardFace> = raw
        .iter()
        .map(|(key, value)| (key.as_str(), serde_json::from_value(value.clone()).unwrap()))
        .collect();
    list.stamp_all(faces.iter_mut().map(|(key, face)| (*key, face)));
    let mut result = raw.clone();
    for (key, face) in faces {
        let entry = result.get_mut(key).unwrap().as_object_mut().unwrap();
        match face.metadata.confirmed_misparse {
            Some(class) => {
                let metadata = entry
                    .entry("metadata")
                    .or_insert_with(|| Value::Object(Map::new()));
                metadata.as_object_mut().unwrap().insert(
                    "confirmed_misparse".to_string(),
                    serde_json::to_value(class).unwrap(),
                );
            }
            None => {
                if let Some(metadata) = entry.get_mut("metadata") {
                    let metadata = metadata.as_object_mut().unwrap();
                    metadata.remove("confirmed_misparse");
                    if metadata.is_empty() {
                        entry.remove("metadata");
                    }
                }
            }
        }
    }
    result
}

fn database(raw: &Map<String, Value>) -> CardDatabase {
    CardDatabase::from_json_str(&serde_json::to_string(raw).unwrap()).unwrap()
}

fn report(db: &CardDatabase) -> BTreeMap<String, CardCoverageResult> {
    analyze_coverage(db)
        .cards
        .into_iter()
        .map(|card| (card.card_face_key.clone().expect("exact export key"), card))
        .collect()
}

fn handlers(card: &CardCoverageResult) -> Vec<&str> {
    card.gap_details
        .iter()
        .map(|gap| gap.handler.as_str())
        .collect()
}

#[test]
fn confirmed_misparse_parser_validates_exact_identity_and_schema() {
    let rows = r#"face = [
            { key = "same", class = "wrong_count", clauses = ["census-cited clause"] },
            { key = "same [id]", class = "missing_effect", clauses = ["other clause"] },
        ]"#;
    let list = ConfirmedMisparses::parse(rows).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list.class_of("same"), Some(MisparseClass::WrongCount));
    assert_eq!(
        list.class_of("same [id]"),
        Some(MisparseClass::MissingEffect)
    );
    assert_eq!(list.class_of("Same"), None);
    assert_eq!(list.iter().next().unwrap().clauses, ["census-cited clause"]);
    assert!(ConfirmedMisparses::parse("face = []").unwrap().is_empty());
    for invalid in [
        r#"face = [{ key = "same", class = "other", clauses = [] }, { key = "same", class = "other", clauses = [] }]"#,
        r#"face = [{ key = "same", class = "unknown", clauses = [] }]"#,
        r#"face = [{ key = "same", class = "other", clauses = [], why = "not allowed" }]"#,
        "face = []\nunknown = true",
    ] {
        assert!(ConfirmedMisparses::parse(invalid).is_err(), "{invalid}");
    }
}
#[test]
fn confirmed_misparse_round_trip_and_clear_preserve_unlisted_export() {
    let raw: Map<String, Value> = ["lightning bolt", "plains"]
        .into_iter()
        .map(|key| (key.to_string(), fixture()[key].clone()))
        .collect();
    let old = database(&raw);
    assert_eq!(
        old.get_face_by_name("Lightning Bolt")
            .unwrap()
            .metadata
            .confirmed_misparse,
        None
    );
    let list = one_row("lightning bolt", MisparseClass::WrongCount);
    let marked_raw = stamped_export(&raw, &list);
    assert_eq!(marked_raw["plains"], raw["plains"]);
    let marked = database(&marked_raw);
    assert_eq!(
        marked
            .get_face_by_name("Lightning Bolt")
            .unwrap()
            .metadata
            .confirmed_misparse,
        Some(MisparseClass::WrongCount)
    );
    let cleared = stamped_export(&marked_raw, &ConfirmedMisparses::empty());
    assert_eq!(cleared, raw);
    assert_eq!(
        database(&cleared)
            .get_face_by_name("Lightning Bolt")
            .unwrap()
            .metadata
            .confirmed_misparse,
        None
    );

    let absent = one_row("absent exact key", MisparseClass::Other);
    let mut face: CardFace = serde_json::from_value(raw["lightning bolt"].clone()).unwrap();
    let outcome = absent.stamp_all([("lightning bolt", &mut face)]);
    assert_eq!(outcome.marked, 0);
    assert_eq!(outcome.unmatched_keys, ["absent exact key"]);
}

#[test]
fn confirmed_misparse_each_class_changes_both_coverage_authorities() {
    // All classes share one database: `analyze_coverage` has a large fixed cost per call.
    const POOL: usize = 60;
    let mut candidates: Vec<&String> = fixture().keys().collect();
    candidates.sort();
    candidates.truncate(POOL);
    let pool: Map<String, Value> = candidates
        .iter()
        .map(|key| (key.to_string(), fixture()[key.as_str()].clone()))
        .collect();
    let baseline = database(&stamped_export(&pool, &ConfirmedMisparses::empty()));
    let before = report(&baseline);
    let classes: Vec<MisparseClass> = MisparseClass::iter().collect();
    // Reach guards folded into selection: no hidden-key faces, and every chosen
    // card is baseline-supported, gap-free, and has abilities to parse.
    let chosen: Vec<&String> = candidates
        .iter()
        .copied()
        .filter(|key| !key.contains('['))
        .filter(|key| {
            let row = &before[key.as_str()];
            row.supported
                && row.gap_details.is_empty()
                && !baseline
                    .get_face_by_name(key.as_str())
                    .expect("pool face")
                    .abilities
                    .is_empty()
        })
        .take(classes.len())
        .collect();
    assert_eq!(
        chosen.len(),
        classes.len(),
        "first {POOL} fixture keys must supply one distinct gap-free card per MisparseClass"
    );
    let raw: Map<String, Value> = chosen
        .iter()
        .map(|key| (key.to_string(), fixture()[key.as_str()].clone()))
        .collect();
    let rows: Vec<(&str, MisparseClass)> = chosen
        .iter()
        .zip(&classes)
        .map(|(key, class)| (key.as_str(), *class))
        .collect();
    let marked = database(&stamped_export(&raw, &one_registry(&rows)));
    let after = report(&marked);
    for (key, class) in rows {
        let marked_row = &after[key];
        assert_eq!(
            class.handler(),
            format!(
                "Misparse:{}",
                serde_json::to_value(class).unwrap().as_str().unwrap()
            )
        );
        assert!(!marked_row.supported, "{key}: {class:?}");
        assert_eq!(handlers(marked_row), [class.handler()], "{key}: {class:?}");
        assert_eq!(
            card_face_gaps(marked.get_face_by_name(key).unwrap()),
            [class.handler()],
            "{key}: {class:?}"
        );
        assert_eq!(
            serde_json::to_value(&marked_row.parse_details).unwrap(),
            serde_json::to_value(&before[key].parse_details).unwrap(),
            "{key}: {class:?}"
        );
    }
}

/// Every face is compared; printed-name collisions cannot collapse rows.
fn compare_population(raw: &Map<String, Value>, populations: &[(&ConfirmedMisparses, &str)]) {
    let baseline = database(&stamped_export(raw, &ConfirmedMisparses::empty()));
    let before = report(&baseline);
    drop(baseline);
    assert_eq!(before.len(), raw.len());
    for &(list, label) in populations {
        let marked = database(&stamped_export(raw, list));
        let after = report(&marked);
        assert_eq!(after.len(), before.len());
        let mut previously_supported = 0;
        let mut already_unsupported = 0;
        let mut classes = BTreeMap::new();
        for (key, original) in &before {
            let changed = &after[key];
            assert_eq!(
                serde_json::to_value(&original.parse_details).unwrap(),
                serde_json::to_value(&changed.parse_details).unwrap(),
                "parse details: {key}"
            );
            if let Some(class) = list.class_of(key) {
                *classes.entry(class).or_insert(0usize) += 1;
                assert!(!changed.supported, "listed {key}");
                let mut expected = handlers(original);
                expected.push(class.handler());
                expected.sort_unstable();
                expected.dedup();
                assert_eq!(handlers(changed), expected, "listed gaps: {key}");
                assert!(
                    card_face_gaps(marked.get_face_by_name(key).unwrap())
                        .iter()
                        .any(|gap| gap == class.handler()),
                    "face gaps: {key}"
                );
                if original.supported {
                    previously_supported += 1;
                } else {
                    already_unsupported += 1;
                }
            } else {
                assert_eq!(
                    serde_json::to_value(original).unwrap(),
                    serde_json::to_value(changed).unwrap(),
                    "unlisted {key}"
                );
            }
        }
        assert!(!list.is_empty(), "{label}: population must be nonempty");
        assert!(
            previously_supported + already_unsupported > 0,
            "{label}: listed-present witness"
        );
        assert!(
            previously_supported > 0,
            "{label}: real false-green witness"
        );
        eprintln!("{label}: F={previously_supported} U={already_unsupported} per_class={classes:?} compared={}", before.len());
    }
}

/// Krond the Dawn-Clad is fenced by its committed row: its `exile target permanent`
/// uses the shared `TypeFilter::Permanent` matcher, which
/// rejects a battlefield permanent that lost all types; the shared-predicate fix is
/// a follow-up. Warchanter Skald's compound "if it's enchanted or equipped" gate
/// is deliberately not parsed: the trigger collector would read attachment state
/// after the whole resolution (an effect such as Croaking Curse taps the creature
/// and then attaches a Role) instead of at the event, contrary to CR 603.4, so
/// its trigger stays an honest `Effect::Unimplemented` gap exactly as on main and
/// it needs no committed row. The remaining claimed card, Novice Knight, stays
/// supported and gap-free.
/// Sarevok, Deathbringer (a typeless permanent leaving is not counted) keeps its
/// committed row; its gate stays unparsed (`unclaimed_history_gates_stay_unparsed`),
/// so its trigger fails closed. Sandstalker Moloch (shared dig path, ticket 359)
/// keeps its existing unparsed-condition gap with no row: its gate stays unparsed,
/// so its trigger fails closed too.
#[test]
fn intervening_if_unclaimed_cards_stay_unsupported_and_claimed_cards_stay_supported() {
    let committed = ConfirmedMisparses::committed();
    for (key, class) in [
        ("sarevok, deathbringer", MisparseClass::ConditionWrong),
        ("krond the dawn-clad", MisparseClass::TargetWrong),
    ] {
        assert_eq!(committed.class_of(key), Some(class), "committed row: {key}");
    }
    let claimed = ["novice knight"];
    let fenced = [("krond the dawn-clad", MisparseClass::TargetWrong)];
    for (key, class) in fenced {
        assert_eq!(
            fixture()[key]["metadata"]["confirmed_misparse"].clone(),
            serde_json::to_value(class).unwrap(),
            "the committed fixture row carries the stamped class: {key}"
        );
    }
    let pool: Map<String, Value> = fenced
        .iter()
        .map(|(key, _)| *key)
        .chain(claimed.iter().copied())
        .map(|key| (key.to_string(), fixture()[key].clone()))
        .collect();
    let before = report(&database(&stamped_export(
        &pool,
        &ConfirmedMisparses::empty(),
    )));
    let after = report(&database(&stamped_export(&pool, committed)));
    for (key, class) in fenced {
        assert!(before[key].supported, "its gate parses on its own: {key}");
        assert!(
            !after[key].supported,
            "unclaimed card must report a gap: {key}"
        );
        assert!(
            handlers(&after[key]).contains(&class.handler()),
            "typed Misparse gap: {key}"
        );
        assert_eq!(
            serde_json::to_value(&before[key].parse_details).unwrap(),
            serde_json::to_value(&after[key].parse_details).unwrap(),
            "the marker changes support, never the parse: {key}"
        );
    }
    for key in claimed {
        assert_eq!(
            committed.class_of(key),
            None,
            "claimed card has no row: {key}"
        );
        assert!(after[key].supported, "claimed card is supported: {key}");
        assert!(
            after[key].gap_details.is_empty(),
            "claimed card is gap-free: {key}"
        );
    }
}

#[test]
fn confirmed_misparse_fixture_population_and_unlisted_invariance() {
    compare_population(
        fixture(),
        &[
            (
                &one_row("lightning bolt", MisparseClass::WrongCount),
                "fixture constructed population",
            ),
            (
                ConfirmedMisparses::committed(),
                "fixture committed population",
            ),
        ],
    );
}

#[test]
fn confirmed_misparse_full_export_population_and_unlisted_invariance() {
    let Some(raw) = super::support::shared_card_export_json() else {
        return;
    };
    compare_population(
        raw,
        &[
            (
                &one_row("lightning bolt", MisparseClass::WrongCount),
                "full export constructed population",
            ),
            (
                ConfirmedMisparses::committed(),
                "full export committed population",
            ),
        ],
    );
}

#[test]
fn confirmed_misparse_full_compatibility_counts_unique_cards_without_changing_legality() {
    let raw: Map<String, Value> = ["lightning bolt", "plains", "absolving lammasu"]
        .into_iter()
        .map(|key| (key.to_string(), fixture()[key].clone()))
        .collect();
    let baseline = database(&stamped_export(&raw, &ConfirmedMisparses::empty()));
    assert!(card_face_gaps(baseline.get_face_by_name("Lightning Bolt").unwrap()).is_empty());
    assert!(card_face_gaps(baseline.get_face_by_name("Plains").unwrap()).is_empty());
    assert!(!card_face_gaps(baseline.get_face_by_name("Absolving Lammasu").unwrap()).is_empty());
    let mut main_deck = vec![
        "Lightning Bolt".to_string(),
        "Lightning Bolt".to_string(),
        "Absolving Lammasu".to_string(),
    ];
    main_deck.extend(std::iter::repeat_n("Plains".to_string(), 57));
    let request = DeckCompatibilityRequest {
        main_deck,
        selected_format: Some(SelectedFormat::Tag(GameFormat::Vintage)),
        ..Default::default()
    };
    let before = evaluate_deck_compatibility(&baseline, &request);
    assert_eq!(before.selected_format_compatible, Some(true));
    assert_eq!(before.format_legality["vintage"], "legal");
    let marked = database(&stamped_export(
        &raw,
        &one_row("lightning bolt", MisparseClass::WrongCount),
    ));
    let after = evaluate_deck_compatibility(&marked, &request);
    assert_eq!(before.format_legality, after.format_legality);
    assert_eq!(
        before.selected_format_compatible,
        after.selected_format_compatible
    );
    assert_eq!(
        before.selected_format_reasons,
        after.selected_format_reasons
    );
    assert_eq!(before.unknown_cards, after.unknown_cards);
    let before = before.coverage.unwrap();
    let after = after.coverage.unwrap();
    assert_eq!((before.supported_unique, before.total_unique), (2, 3));
    assert_eq!((after.supported_unique, after.total_unique), (1, 3));
    assert_eq!(
        after
            .unsupported_cards
            .iter()
            .map(|card| card.name.as_str())
            .collect::<Vec<_>>(),
        ["Absolving Lammasu", "Lightning Bolt"]
    );
    assert_eq!(
        serde_json::to_value(&before.unsupported_cards[0]).unwrap(),
        serde_json::to_value(&after.unsupported_cards[0]).unwrap()
    );
    assert_eq!(after.unsupported_cards[1].copies, 2);
    assert_eq!(after.unsupported_cards[1].gaps, ["Misparse:wrong_count"]);
}

/// CR 904.3: A scheme deck contains at least 20 Scheme cards. A scheme the
/// coverage authority holds unsupported is rejected by the same rule that
/// rejects any other unsupported scheme, so a marker must reach the deck gate.
#[test]
fn confirmed_misparse_scheme_rejects_marked_real_scheme() {
    const WITNESS: &str = "i call for slaughter";
    let witness = fixture()[WITNESS].clone();
    let mut raw: Map<String, Value> = Map::new();
    raw.insert("plains".to_string(), fixture()["plains"].clone());
    raw.insert(WITNESS.to_string(), witness.clone());
    // Control schemes share the witness's real face data under distinct names.
    for index in 1..=19 {
        let name = format!("Scheme {index}");
        let mut control = witness.clone();
        control["name"] = Value::String(name.clone());
        raw.insert(name.to_lowercase(), control);
    }
    let baseline = database(&stamped_export(&raw, &ConfirmedMisparses::empty()));
    let mut scheme_deck: Vec<String> = (1..=19).map(|index| format!("Scheme {index}")).collect();
    scheme_deck.push("I Call for Slaughter".to_string());
    for name in &scheme_deck {
        assert!(
            card_face_gaps(baseline.get_face_by_name(name).unwrap()).is_empty(),
            "{name} must be a gap-free control"
        );
    }
    let request = DeckCompatibilityRequest {
        main_deck: vec!["Plains".to_string(); 60],
        scheme_deck,
        selected_format: Some(SelectedFormat::Tag(GameFormat::Archenemy)),
        player_count: 4,
        ..Default::default()
    };
    let before = evaluate_deck_compatibility(&baseline, &request);
    assert_eq!(
        before.selected_format_compatible,
        Some(true),
        "{:?}",
        before.selected_format_reasons
    );

    let marked = database(&stamped_export(
        &raw,
        &one_row(WITNESS, MisparseClass::MissingEffect),
    ));
    let after = evaluate_deck_compatibility(&marked, &request);
    assert_eq!(after.selected_format_compatible, Some(false));
    assert_eq!(
        after.selected_format_reasons,
        ["Unsupported scheme cards: I Call for Slaughter"]
    );
}

#[test]
fn confirmed_misparse_hidden_key_is_not_a_printed_name_lookup() {
    let face = fixture()["lightning bolt"].clone();
    let raw: Map<String, Value> = [
        ("lightning bolt".to_string(), face.clone()),
        ("lightning bolt [hidden-id]".to_string(), face),
    ]
    .into_iter()
    .collect();
    let list = one_row("lightning bolt [hidden-id]", MisparseClass::WrongObject);
    let stamped = stamped_export(&raw, &list);
    assert_eq!(stamped["lightning bolt"], raw["lightning bolt"]);
    let db = database(&stamped);
    let results = report(&db);
    assert_eq!(results.len(), 2);
    assert!(results["lightning bolt"].supported);
    assert!(!results["lightning bolt [hidden-id]"].supported);
    assert_eq!(
        handlers(&results["lightning bolt [hidden-id]"]),
        ["Misparse:wrong_object"]
    );
    assert_eq!(
        db.face_iter()
            .find(|(key, _)| *key == "lightning bolt [hidden-id]")
            .unwrap()
            .1
            .name,
        "Lightning Bolt"
    );
}

#[test]
fn confirmed_misparse_removal_restores_only_marker_induced_support() {
    // Academy Loremaster carries a real gap (unrecognized_clause_head); A Premonition of
    // Your Demise used to fill this slot but the parser now supports it fully.
    for key in ["lightning bolt", "academy loremaster"] {
        let raw: Map<String, Value> = [(key.to_string(), fixture()[key].clone())]
            .into_iter()
            .collect();
        let baseline = report(&database(&stamped_export(
            &raw,
            &ConfirmedMisparses::empty(),
        )));
        let marked_raw = stamped_export(&raw, &one_row(key, MisparseClass::MissingEffect));
        let marked = report(&database(&marked_raw));
        assert!(!marked[key].supported);
        assert!(handlers(&marked[key]).contains(&"Misparse:missing_effect"));
        let restored = report(&database(&stamped_export(
            &marked_raw,
            &ConfirmedMisparses::empty(),
        )));
        assert_eq!(
            serde_json::to_value(&restored[key]).unwrap(),
            serde_json::to_value(&baseline[key]).unwrap()
        );
        assert_eq!(restored[key].supported, key == "lightning bolt");
        if key != "lightning bolt" {
            assert!(!baseline[key].gap_details.is_empty());
            assert!(handlers(&baseline[key])
                .iter()
                .all(|gap| handlers(&marked[key]).contains(gap)));
        }
    }
}

#[test]
fn nowhere_to_run_stale_census_row_is_retired() {
    const KEY: &str = "nowhere to run";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Nowhere to Run fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture is refreshed"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::ExtraEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:extra_effect"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Metalworker's "Reveal any number of artifact cards in your hand" keeps its
/// artifact qualifier: the parser types the reveal as an any-number artifact
/// `RevealHand`, and `metalworker_reveal_mana.rs` covers the runtime (only
/// artifact cards are eligible, each revealed card adds {C}{C}). The historical
/// `dropped_qualifier` census row no longer describes the card, so it is retired.
#[test]
fn metalworker_stale_census_row_is_retired() {
    const KEY: &str = "metalworker";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Metalworker fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture is refreshed"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::DroppedQualifier);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:dropped_qualifier"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Chromatic Orrery's `missing_effect` row is retired: its spend-as-any-color
/// static now affects only its controller, and the engine performs every printed
/// clause. Runtime evidence lives in `payment_surplus_certificate.rs`.
#[test]
fn chromatic_orrery_stale_census_row_is_retired() {
    const KEY: &str = "chromatic orrery";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Chromatic Orrery fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture is refreshed"
    );
    // CR 109.5: "you" is the controller, so the fixture frees nobody else's mana.
    let [spend] = face.static_abilities.as_slice() else {
        panic!("expected one static, got {:?}", face.static_abilities);
    };
    assert_eq!(spend.affected, Some(TargetFilter::Controller));
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::MissingEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:missing_effect"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Samut, Tyrant of Naktamun's `missing_effect` census row is retired: the
/// parser already produces the continuous Instant/Sorcery controller-You
/// AddKeyword SplitSecond static, and the engine enforces split second while
/// the granted spell resolves (`stack_object_keyword_grants.rs`). Runtime
/// witness: `samut_split_second_stops_casting_during_its_own_resolution`,
/// `electrodominance_without_samut_casts_bolt_during_resolution` (no-grant
/// positive control), and `samut_split_second_rejects_a_stale_resolution_cast_pick`.
#[test]
fn samut_tyrant_of_naktamun_stale_census_row_is_retired() {
    const KEY: &str = "samut, tyrant of naktamun";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name("Samut, Tyrant of Naktamun")
        .expect("Samut fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the stale fixture marker is removed"
    );
    let [stat] = face.static_abilities.as_slice() else {
        panic!("expected one static, got {:?}", face.static_abilities);
    };
    assert_eq!(stat.mode, StaticMode::Continuous);
    assert_eq!(
        stat.modifications,
        [ContinuousModification::AddKeyword {
            keyword: Keyword::SplitSecond
        }]
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::MissingEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:missing_effect"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

const SAND_SCOUT_KEY: &str = "sand scout";
const SAND_SCOUT_ORACLE: &str = "When this creature enters, if an opponent controls more lands than you, search your library for a Desert card, put it onto the battlefield tapped, then shuffle.\nWhenever one or more land cards are put into your graveyard from anywhere, create a 1/1 red, green, and white Sand Warrior creature token. This ability triggers only once each turn.";

/// Sand Scout is not in the committed fixture, so build its face through the
/// production MTGJSON -> Oracle path from its verbatim Oracle text and printed
/// type line ({1}{W} Creature — Human Scout, 2/2).
fn sand_scout_face() -> CardFace {
    use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
    let card = AtomicCard {
        name: "Sand Scout".to_string(),
        mana_cost: Some("{1}{W}".to_string()),
        colors: vec!["W".to_string()],
        color_identity: vec!["W".to_string()],
        power: Some("2".to_string()),
        toughness: Some("2".to_string()),
        loyalty: None,
        defense: None,
        text: Some(SAND_SCOUT_ORACLE.to_string()),
        layout: "normal".to_string(),
        type_line: Some("Creature — Human Scout".to_string()),
        types: vec!["Creature".to_string()],
        subtypes: vec!["Human".to_string(), "Scout".to_string()],
        supertypes: Vec::new(),
        keywords: None,
        side: None,
        face_name: None,
        mana_value: 2.0,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: None,
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    };
    engine::database::synthesis::build_oracle_face(&card, None)
}

/// Sand Scout's land-to-graveyard trigger parses gap-free (same supported shape
/// as Crawling Sensation / The Gitrog Monster / Titania, Voice of Gaea), so the
/// historical `other` census row no longer describes the card and is retired.
/// Runtime witness: `sand_scout_land_graveyard_token.rs`.
#[test]
fn sand_scout_stale_census_row_is_retired() {
    let committed = ConfirmedMisparses::committed();
    assert_eq!(
        committed.class_of(SAND_SCOUT_KEY),
        None,
        "the stale row is retired"
    );

    let face = sand_scout_face();
    let coverage = card_face_coverage(&face);
    assert!(
        coverage.is_supported(),
        "Sand Scout must be fully supported, gaps: {:?}",
        coverage.gap_handlers()
    );
    assert!(coverage.gaps.is_empty());
    assert!(card_face_gaps(&face).is_empty());

    let raw: Map<String, Value> = [(
        SAND_SCOUT_KEY.to_string(),
        serde_json::to_value(&face).unwrap(),
    )]
    .into_iter()
    .collect();
    let baseline = report(&database(&raw));
    assert!(baseline[SAND_SCOUT_KEY].supported);
    assert!(baseline[SAND_SCOUT_KEY].gap_details.is_empty());

    let old = one_row(SAND_SCOUT_KEY, MisparseClass::Other);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[SAND_SCOUT_KEY].supported);
    assert_eq!(handlers(&before[SAND_SCOUT_KEY]), ["Misparse:other"]);
    assert_eq!(
        serde_json::to_value(&before[SAND_SCOUT_KEY].parse_details).unwrap(),
        serde_json::to_value(&baseline[SAND_SCOUT_KEY].parse_details).unwrap(),
        "stamping the old row leaves parse_details unchanged"
    );

    let restored = stamped_export(&marked, committed);
    assert_eq!(
        restored, raw,
        "restoring the committed registry clears the old marker"
    );
}

const FACE_YOURSELF_KEY: &str = "face yourself";

/// Face Yourself is not in the committed fixture, so build its face through the
/// production MTGJSON -> Oracle path from its verbatim Oracle text, printed
/// mana cost ({5}{R}{R}) and type line (Sorcery).
fn face_yourself_face() -> CardFace {
    use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
    let card = AtomicCard {
        name: "Face Yourself".to_string(),
        mana_cost: Some("{5}{R}{R}".to_string()),
        colors: vec!["R".to_string()],
        color_identity: vec!["R".to_string()],
        power: None,
        toughness: None,
        loyalty: None,
        defense: None,
        text: Some(
            "For each creature target player controls, create a token that's a copy of that creature, except it has haste and \"At the beginning of the end step, if you don't control a planeswalker, sacrifice this token.\""
                .to_string(),
        ),
        layout: "normal".to_string(),
        type_line: Some("Sorcery".to_string()),
        types: vec!["Sorcery".to_string()],
        subtypes: Vec::new(),
        supertypes: Vec::new(),
        keywords: None,
        side: None,
        face_name: None,
        mana_value: 7.0,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: None,
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    };
    engine::database::synthesis::build_oracle_face(&card, None)
}

/// Face Yourself's `target_wrong` census row is retired: the committed registry
/// leaves the exported face unmarked and coverage reports it supported.
/// Runtime witness: `face_yourself_target_player_copy_tokens.rs`.
#[test]
fn face_yourself_stale_census_row_is_retired() {
    let raw: Map<String, Value> = [(
        FACE_YOURSELF_KEY.to_string(),
        serde_json::to_value(face_yourself_face()).unwrap(),
    )]
    .into_iter()
    .collect();

    let old = one_row(FACE_YOURSELF_KEY, MisparseClass::TargetWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[FACE_YOURSELF_KEY].supported);
    assert_eq!(
        handlers(&before[FACE_YOURSELF_KEY]),
        ["Misparse:target_wrong"]
    );

    let committed = stamped_export(&marked, ConfirmedMisparses::committed());
    let after = report(&database(&committed));
    assert!(
        after[FACE_YOURSELF_KEY].supported,
        "{:?}",
        after[FACE_YOURSELF_KEY].gap_details
    );
    assert!(after[FACE_YOURSELF_KEY].gap_details.is_empty());
}

/// A printed face that is not in the committed fixture, as MTGJSON states it.
struct PrintedFace {
    name: &'static str,
    mana_cost: &'static str,
    mana_value: f64,
    colors: &'static [&'static str],
    type_line: &'static str,
    supertypes: &'static [&'static str],
    types: &'static [&'static str],
    subtypes: &'static [&'static str],
    power_toughness: Option<(&'static str, &'static str)>,
    layout: &'static str,
    keywords: Option<&'static [&'static str]>,
    text: &'static str,
}

/// Build the face through the production MTGJSON -> Oracle path from its verbatim
/// Oracle text, printed characteristics and MTGJSON keyword names.
fn printed_face(card: &PrintedFace) -> CardFace {
    use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
    let strings = |items: &[&str]| {
        items
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>()
    };
    let atomic = AtomicCard {
        name: card.name.to_string(),
        mana_cost: Some(card.mana_cost.to_string()),
        colors: strings(card.colors),
        color_identity: strings(card.colors),
        power: card.power_toughness.map(|(power, _)| power.to_string()),
        toughness: card
            .power_toughness
            .map(|(_, toughness)| toughness.to_string()),
        loyalty: None,
        defense: None,
        text: Some(card.text.to_string()),
        layout: card.layout.to_string(),
        type_line: Some(card.type_line.to_string()),
        types: strings(card.types),
        subtypes: strings(card.subtypes),
        supertypes: strings(card.supertypes),
        keywords: card.keywords.map(strings),
        side: None,
        face_name: None,
        mana_value: card.mana_value,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: None,
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    };
    engine::database::synthesis::build_oracle_face(&atomic, None)
}

const RADHA_HEART_OF_KELD: PrintedFace = PrintedFace {
    name: "Radha, Heart of Keld",
    mana_cost: "{1}{R}{G}",
    mana_value: 3.0,
    colors: &["G", "R"],
    type_line: "Legendary Creature — Elf Warrior",
    supertypes: &["Legendary"],
    types: &["Creature"],
    subtypes: &["Elf", "Warrior"],
    power_toughness: Some(("3", "3")),
    layout: "normal",
    keywords: None,
    text: "During your turn, Radha has first strike.\nYou may look at the top card of your library any time, and you may play lands from the top of your library.\n{4}{R}{G}: Radha gets +X/+X until end of turn, where X is the number of lands you control.",
};

const CASE_OF_THE_LOCKED_HOTHOUSE: PrintedFace = PrintedFace {
    name: "Case of the Locked Hothouse",
    mana_cost: "{3}{G}",
    mana_value: 4.0,
    colors: &["G"],
    type_line: "Enchantment — Case",
    supertypes: &[],
    types: &["Enchantment"],
    subtypes: &["Case"],
    power_toughness: None,
    layout: "case",
    keywords: Some(&["Solved"]),
    text: "You may play an additional land on each of your turns.\nTo solve — You control seven or more lands. (If unsolved, solve at the beginning of your end step.)\nSolved — You may look at the top card of your library any time, and you may play lands and cast creature and enchantment spells from the top of your library.",
};

const CASE_OF_THE_LOST_WITNESS: PrintedFace = PrintedFace {
    name: "Case of the Lost Witness",
    mana_cost: "{1}{U}",
    mana_value: 2.0,
    colors: &["U"],
    type_line: "Enchantment — Case",
    supertypes: &[],
    types: &["Enchantment"],
    subtypes: &["Case"],
    power_toughness: None,
    layout: "case",
    keywords: Some(&["Conjure", "Solved"]),
    text: "When this Case enters, conjure four cards named Fblthp, the Lost into your library, then shuffle. Draw a card.\nTo solve — You control a legendary Homunculus.\nSolved — You may look at the top card of your library any time and you may play lands and cast spells from the top of your library.",
};

fn has_look_and_library_permission(face: &CardFace) -> bool {
    let has =
        |wanted: fn(&StaticMode) -> bool| face.static_abilities.iter().any(|s| wanted(&s.mode));
    has(|mode| matches!(mode, StaticMode::MayLookAtTopOfLibrary { .. }))
        && has(|mode| matches!(mode, StaticMode::TopOfLibraryCastPermission { .. }))
}

/// The `missing_effect` row of `card` (the dropped "and you may play ... from the
/// top of your library." conjunct) is retired: the sentence lowers to the look
/// static and the play permission, the committed registry leaves the exported
/// face unmarked, and coverage reports it supported with no gap.
fn assert_look_and_permission_row_retired(card: &PrintedFace) {
    let key = card.name.to_lowercase();
    let key = key.as_str();
    let face = printed_face(card);
    // Reach guard: the verdict below is on the parse that carries both permissions.
    assert!(
        has_look_and_library_permission(&face),
        "{key}: {:?}",
        face.static_abilities
    );
    let raw: Map<String, Value> = [(key.to_string(), serde_json::to_value(face).unwrap())]
        .into_iter()
        .collect();

    let old = one_row(key, MisparseClass::MissingEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[key].supported, "{key}");
    assert_eq!(handlers(&before[key]), ["Misparse:missing_effect"], "{key}");

    assert!(
        ConfirmedMisparses::committed().get(key).is_none(),
        "{key}: the row is deleted with the fix"
    );
    let committed = stamped_export(&marked, ConfirmedMisparses::committed());
    let after = report(&database(&committed));
    assert!(after[key].supported, "{key}: {:?}", after[key].gap_details);
    assert!(after[key].gap_details.is_empty(), "{key}");
}

/// Radha, Heart of Keld: "You may look at the top card of your library any time,
/// and you may play lands from the top of your library."
/// Runtime witness: `top_of_library_look_and_play_permission.rs`.
#[test]
fn radha_heart_of_keld_census_row_is_retired() {
    assert_look_and_permission_row_retired(&RADHA_HEART_OF_KELD);
}

/// Case of the Locked Hothouse and Case of the Lost Witness print the same sentence
/// behind "Solved — ". Both permissions parse, gated on the Case being solved
/// (CR 702.169b), and the "To solve" trigger is limited to its controller's end
/// step (CR 720.3a), so the rows that cited each clause are gone. Runtime
/// witnesses: `case_solves_only_on_your_end_step.rs` for the "To solve" line, and
/// `top_of_library_look_and_play_permission.rs`
/// (`case_of_the_locked_hothouse_grants_library_plays_only_once_solved`,
/// `case_of_the_lost_witness_grants_library_plays_only_once_solved`) for the
/// Solved line.
#[test]
fn solved_look_and_permission_case_rows_are_retired() {
    for card in [&CASE_OF_THE_LOCKED_HOTHOUSE, &CASE_OF_THE_LOST_WITNESS] {
        let face = printed_face(card);
        for static_ability in &face.static_abilities {
            if matches!(
                static_ability.mode,
                StaticMode::MayLookAtTopOfLibrary { .. }
                    | StaticMode::TopOfLibraryCastPermission { .. }
            ) {
                assert_eq!(
                    static_ability.condition,
                    Some(StaticCondition::SourceIsSolved),
                    "{}: {static_ability:?}",
                    card.name
                );
            }
        }

        let solve = face
            .triggers
            .iter()
            .find(|trigger| {
                trigger
                    .execute
                    .as_deref()
                    .is_some_and(|ability| matches!(*ability.effect, Effect::SolveCase))
            })
            .unwrap_or_else(|| panic!("{}: no solve trigger", card.name));
        assert_eq!(solve.phase, Some(Phase::End), "{}", card.name);
        assert_eq!(
            solve.constraint,
            Some(TriggerConstraint::OnlyDuringYourTurn),
            "{}",
            card.name
        );

        assert_look_and_permission_row_retired(card);
    }
}

/// Thieving Skydiver's census row ("X can't be 0." and "If that artifact is an
/// Equipment, attach it to this creature.") is retired: both clauses now parse
/// and behave per Oracle (`thieving_skydiver_kicked_steal`).
#[test]
fn thieving_skydiver_census_row_is_retired() {
    const KEY: &str = "thieving skydiver";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the census row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Thieving Skydiver fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture is refreshed"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::WrongObject);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:wrong_object"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Shoreline Looter: "draw a card. Then discard a card unless there are seven
/// or more cards in your graveyard." The parse already draws unconditionally
/// and gates only the discard, read as the ability resolves (CR 603.5); the
/// Threshold ability word adds no trigger condition (CR 207.2c). Runtime
/// evidence (six cards, seven cards, and reaching seven in response) lives in
/// `later_instruction_unless_bindings.rs`.
#[test]
fn shoreline_looter_stale_census_row_is_retired() {
    const KEY: &str = "shoreline looter";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Shoreline Looter fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture is refreshed"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::ConditionWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:condition_wrong"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Benthic Biomancer: "Whenever one or more +1/+1 counters are put on this
/// creature, draw a card, then discard a card." The parse is a `CounterAdded`
/// trigger on itself, filtered to +1/+1 counters, that draws and then
/// discards. Runtime evidence (Adapt, two counters in one event, separate
/// placements, a -1/-1 counter, counters on another creature, entering with a
/// counter per CR 122.6) lives in `benthic_biomancer_counter_loot.rs`.
#[test]
fn benthic_biomancer_stale_census_row_is_retired() {
    const KEY: &str = "benthic biomancer";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Benthic Biomancer fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::TriggerWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:trigger_wrong"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Showdown of the Skalds: "II, III — Whenever you cast a spell this turn, put
/// a +1/+1 counter on target creature you control." Each chapter creates a
/// delayed spell-cast trigger that lasts until the end of that turn. Runtime
/// evidence (every spell that turn, none on a later turn, the watcher outliving
/// the sacrificed Saga, an opponent's spell, and chapter I's play window) lives
/// in `showdown_of_the_skalds_chapter_spell_watch.rs`.
#[test]
fn showdown_of_the_skalds_stale_census_row_is_retired() {
    const KEY: &str = "showdown of the skalds";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name(KEY)
        .expect("Showdown of the Skalds fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::WrongDuration);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:wrong_duration"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Krark's Thumb: "If you would flip a coin, instead flip two coins and ignore
/// one." The parse is a mandatory `CoinFlip` replacement for its controller
/// that doubles the flip count (CR 614.1a, CR 705.1). Runtime evidence lives in
/// `krarks_thumb_printed_card.rs` (the printed record),
/// `krark_thumb_coin_flip.rs`, `krark_thumb_multiple_coin_flip_replacements.rs`
/// and `coin_flip_until_loss_loop.rs`.
#[test]
fn krarks_thumb_stale_census_row_is_retired() {
    const KEY: &str = "krark's thumb";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the stale row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(KEY).expect("Krark's Thumb fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::MissingEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:missing_effect"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Hidetsugu's Second Rite: "If target player has exactly 10 life, Hidetsugu's Second Rite
/// deals 10 damage to that player." The parse targets the player the condition names and
/// reads that player's life total as the spell resolves (CR 115.1a, CR 608.2c). Runtime
/// evidence lives in `hidetsugus_second_rite.rs`.
#[test]
fn hidetsugus_second_rite_census_row_is_retired() {
    const KEY: &str = "hidetsugu's second rite";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the fixed row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name(KEY)
        .expect("Hidetsugu's Second Rite fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::ConditionWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:condition_wrong"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Yusri, Fortune's Flame: "Whenever Yusri attacks, choose a number between 1 and
/// 5. Flip that many coins. For each flip you win, draw a card. For each flip you
/// lose, Yusri deals 2 damage to you. If you won five flips this way, you may cast
/// spells from your hand this turn without paying their mana costs." The coins
/// follow the chosen number, the damage and the condition count the flips (CR
/// 705.2), and the free casting lasts the turn (CR 611.2a). Runtime evidence lives
/// in `yusri_fortunes_flame.rs`.
#[test]
fn yusri_fortunes_flame_census_row_is_retired() {
    const KEY: &str = "yusri, fortune's flame";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the fixed row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name(KEY)
        .expect("Yusri, Fortune's Flame fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::ConditionWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:condition_wrong"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Jaws, Relentless Predator: "Whenever a noncreature artifact is sacrificed or
/// destroyed, Jaws deals 1 damage to each opponent." The line now lowers to a
/// `Sacrificed` and a `Destroyed` trigger (CR 603.2); the destroy leg used to be
/// dropped. Runtime evidence (destroying and sacrificing Mind Stone, an
/// opponent's Mind Stone, an artifact creature) lives in
/// `jaws_sacrificed_or_destroyed_trigger.rs`.
#[test]
fn jaws_relentless_predator_census_row_is_retired() {
    const KEY: &str = "jaws, relentless predator";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the fixed row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name(KEY)
        .expect("Jaws, Relentless Predator fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let modes: Vec<_> = face.triggers.iter().map(|t| t.mode.clone()).collect();
    assert_eq!(
        modes,
        [
            TriggerMode::DamageDone,
            TriggerMode::Sacrificed,
            TriggerMode::Destroyed
        ]
    );
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::TriggerWrong);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:trigger_wrong"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Karn, Scion of Urza: "−1: Put a card you own with a silver counter on it from
/// exile into your hand." The silver counter is a qualifier of the card
/// (CR 109.2a), chosen as the ability resolves (CR 115.10a), and the put gives
/// the card nothing (CR 122.2). "An opponent chooses one of them." chooses among
/// the cards the +1 revealed, which are still in the library (CR 701.20b).
/// Runtime evidence lives in `karn_scion_of_urza_silver_counters.rs`.
#[test]
fn karn_scion_of_urza_census_row_is_retired() {
    const KEY: &str = "karn, scion of urza";
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(KEY), None, "the census row is retired");

    let raw: Map<String, Value> = [(KEY.to_string(), fixture()[KEY].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db
        .get_face_by_name(KEY)
        .expect("Karn, Scion of Urza fixture");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let [_, minus_one, _] = face.abilities.as_slice() else {
        panic!("expected three abilities, got {:?}", face.abilities);
    };
    assert_eq!(
        minus_one.target_choice_timing,
        TargetChoiceTiming::Resolution
    );
    let Effect::ChangeZone {
        origin: Some(Zone::Exile),
        destination: Zone::Hand,
        target: TargetFilter::Typed(filter),
        enter_with_counters,
        ..
    } = &*minus_one.effect
    else {
        panic!("expected the exile-to-hand put, got {:?}", minus_one.effect);
    };
    assert!(
        filter.properties.iter().any(|prop| matches!(
            prop,
            FilterProp::Counters {
                counters: CounterMatch::OfType(CounterType::Generic(name)),
                ..
            } if name == "silver"
        )),
        "{:?}",
        filter.properties
    );
    assert!(enter_with_counters.is_empty(), "{enter_with_counters:?}");
    let current = report(&db);
    assert!(current[KEY].supported, "{:?}", current[KEY].gap_details);
    assert!(current[KEY].gap_details.is_empty());

    let old = one_row(KEY, MisparseClass::WrongZone);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[KEY].supported);
    assert_eq!(handlers(&before[KEY]), ["Misparse:wrong_zone"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Shared body of the additive-Equipment retired rows: the row is gone, the
/// fixture face carries no marker and grants exactly one equip (CR 702.6a),
/// the card is supported, and re-stamping the old `missing_effect` row marks
/// it unsupported again.
fn assert_additive_equipment_row_retired(key: &str) {
    let committed = ConfirmedMisparses::committed();
    assert_eq!(committed.class_of(key), None, "the fixed row is retired");

    // Coverage checks an added subtype against the subtypes printed in the
    // database, so a printed Equipment (Adventuring Gear) joins the one-card
    // database as the lexicon witness for "Equipment".
    let raw: Map<String, Value> = [key, "adventuring gear"]
        .into_iter()
        .map(|name| (name.to_string(), fixture()[name].clone()))
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(key).expect("fixture face");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "the committed fixture has no marker"
    );
    let equip_grants = face
        .static_abilities
        .iter()
        .flat_map(|definition| &definition.modifications)
        .filter(|modification| {
            matches!(
                modification,
                ContinuousModification::GrantAbility { definition }
                    if definition.ability_tag == Some(AbilityTag::Equip)
            )
        })
        .count();
    assert_eq!(equip_grants, 1, "the static grants its equip once");
    let current = report(&db);
    assert!(current[key].supported, "{:?}", current[key].gap_details);
    assert!(current[key].gap_details.is_empty());

    let old = one_row(key, MisparseClass::MissingEffect);
    let marked = stamped_export(&raw, &old);
    let before = report(&database(&marked));
    assert!(!before[key].supported);
    assert_eq!(handlers(&before[key]), ["Misparse:missing_effect"]);

    let restored = stamped_export(&marked, committed);
    assert_eq!(restored, raw);
}

/// Arterial Alchemy: "Blood tokens you control are Equipment in addition to
/// their other types and have "Equipped creature gets +2/+0" and equip {2}."
/// The equip after the quoted grant is now parsed. Runtime coverage lives in
/// `additive_equipment_type_equip_grant.rs`.
#[test]
fn arterial_alchemy_census_row_is_retired() {
    assert_additive_equipment_row_retired("arterial alchemy");
}

/// Armed with Proof: "Clues you control are Equipment in addition to their
/// other types and have "Equipped creature gets +2/+0" and equip {2}."
#[test]
fn armed_with_proof_census_row_is_retired() {
    assert_additive_equipment_row_retired("armed with proof");
}

/// Dan Lewis: "Noncreature, non-Equipment artifacts you control are Equipment
/// in addition to their other types and have "Equipped creature gets +1/+0"
/// and equip {1}." Runtime coverage lives in
/// `additive_equipment_type_equip_grant.rs`.
#[test]
fn dan_lewis_census_row_is_retired() {
    assert_additive_equipment_row_retired("dan lewis");
}

fn assert_released_census_row_retired(key: &str, class: MisparseClass) {
    let committed = ConfirmedMisparses::committed();
    assert_eq!(
        committed.class_of(key),
        None,
        "{key} is still in the census"
    );

    let raw: Map<String, Value> = [(key.to_string(), fixture()[key].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(key).expect("fixture face");
    assert_eq!(face.metadata.confirmed_misparse, None, "{key}");
    let current = report(&db);
    assert!(
        current[key].supported,
        "{key}: {:?}",
        current[key].gap_details
    );
    assert!(current[key].gap_details.is_empty(), "{key}");

    let marked = stamped_export(&raw, &one_row(key, class));
    let before = report(&database(&marked));
    assert!(!before[key].supported, "{key}");
    assert_eq!(handlers(&before[key]), [class.handler()], "{key}");
    assert_eq!(stamped_export(&marked, committed), raw, "{key}");
}

#[test]
fn chaos_mutation_census_row_is_retired() {
    assert_released_census_row_retired("chaos mutation", MisparseClass::WrongZone);
}

/// Runtime witnesses live in `rain_of_riches_mana_source_ordinal.rs`.
#[test]
fn rain_of_riches_census_row_is_retired() {
    assert_released_census_row_retired("rain of riches", MisparseClass::DroppedQualifier);
}

/// Runtime witnesses live in `census_release_counter_cards.rs`.
#[test]
fn counter_card_census_rows_are_retired() {
    for (key, class) in [
        ("blue mana battery", MisparseClass::CostWrong),
        ("brine seer", MisparseClass::DroppedQualifier),
        ("bring the ending", MisparseClass::WrongObject),
        ("death's presence", MisparseClass::WrongObject),
        ("green mana battery", MisparseClass::WrongCount),
        ("ravenloft adventurer", MisparseClass::WrongObject),
        ("replicating ring", MisparseClass::DroppedQualifier),
        ("rikala, homarid king", MisparseClass::DroppedQualifier),
        ("smoldering egg", MisparseClass::DroppedQualifier),
        ("strixhaven stadium", MisparseClass::DroppedQualifier),
        ("syncopate", MisparseClass::WrongZone),
        ("the knight of weeks", MisparseClass::WrongCount),
        ("white mana battery", MisparseClass::WrongCount),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `census_release_hand_token_cards.rs`.
#[test]
fn hand_token_card_census_rows_are_retired() {
    for (key, class) in [
        ("bandit's talent", MisparseClass::WrongPlayer),
        ("borrowed knowledge", MisparseClass::TargetWrong),
        ("eruth, tormented prophet", MisparseClass::DroppedQualifier),
        ("flamehold grappler", MisparseClass::WrongDuration),
        ("gerrard capashen", MisparseClass::TargetWrong),
        ("kami of bamboo groves", MisparseClass::CostWrong),
        ("krang, master mind", MisparseClass::WrongCount),
        ("peel out", MisparseClass::TargetWrong),
        ("roving actuator", MisparseClass::MissingEffect),
        ("spyglass siren", MisparseClass::ExtraEffect),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `census_release_cost_cards.rs`.
#[test]
fn cost_card_census_rows_are_retired() {
    for (key, class) in [
        ("bigger on the inside", MisparseClass::WrongDuration),
        ("boommobile", MisparseClass::Other),
        ("firecat blitz", MisparseClass::CostWrong),
        ("gargantuan leech", MisparseClass::WrongZone),
        ("immoral bargain", MisparseClass::CostWrong),
        ("origin of thor", MisparseClass::TargetWrong),
        ("panoptic projektor", MisparseClass::DroppedQualifier),
        ("quicken", MisparseClass::WrongDuration),
        ("storm, force of nature", MisparseClass::WrongDuration),
        ("tardis", MisparseClass::WrongDuration),
        ("thelon's curse", MisparseClass::DroppedQualifier),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `census_release_damage_cards_c.rs`.
#[test]
fn damage_card_c_census_rows_are_retired() {
    for (key, class) in [
        ("manticore of the gauntlet", MisparseClass::TargetWrong),
        ("spirit en-kor", MisparseClass::WrongDuration),
        ("vine snare", MisparseClass::TargetWrong),
        ("wall of souls", MisparseClass::TargetWrong),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `census_release_damage_cards_b.rs`.
#[test]
fn damage_card_b_census_rows_are_retired() {
    for (key, class) in [
        ("festival of the guildpact", MisparseClass::WrongCount),
        ("fireblade artist", MisparseClass::TargetWrong),
        ("flames of the raze-boar", MisparseClass::WrongPlayer),
        ("frilled deathspitter", MisparseClass::TargetWrong),
        ("hakka, whispering raven", MisparseClass::WrongObject),
        ("ill-gotten inheritance", MisparseClass::TargetWrong),
        ("jeska and kamahl", MisparseClass::TargetWrong),
        ("lancers en-kor", MisparseClass::WrongDuration),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `census_release_damage_cards_a.rs`.
#[test]
fn damage_card_a_census_rows_are_retired() {
    for (key, class) in [
        ("angel of suffering", MisparseClass::MissingEffect),
        ("arm with aether", MisparseClass::TriggerWrong),
        ("black widow, intel expert", MisparseClass::TriggerWrong),
        ("blind fury", MisparseClass::MissingEffect),
        ("caldera breaker", MisparseClass::WrongPlayer),
        ("cinder seer", MisparseClass::DroppedQualifier),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `memory_jar_delayed_end_step.rs`.
#[test]
fn jar_census_rows_are_retired() {
    for key in [
        "memory jar",
        "magus of the jar",
        "bottled cloister",
        "moonring mirror",
    ] {
        assert_released_census_row_retired(key, MisparseClass::DroppedQualifier);
    }
}

/// Runtime witnesses live in `face_a_dilemma.rs`, `dilemma_real_cards.rs`,
/// `dilemma_history_readers.rs`, `prototype_resolution_cast.rs`, and
/// `tell_me_what_you_see_etb.rs`.
#[test]
fn dilemma_card_census_rows_are_retired() {
    for key in [
        "captain benjamin sisko",
        "elim garak, simple tailor",
        "gabriel lorca, mirror menace",
        "jett reno, problem solver",
        "melkotian adjudicator",
        "obsidian order operative",
        "seven of nine",
        "tell me what you see",
        "the caretaker",
    ] {
        assert_released_census_row_retired(key, MisparseClass::Other);
    }
}

/// Runtime witnesses live in `census_release_massacre_girl.rs`.
#[test]
fn massacre_girl_census_row_is_retired() {
    assert_released_census_row_retired("massacre girl", MisparseClass::WrongDuration);
}

/// Runtime witnesses live in `census_release_energy_damage.rs`.
#[test]
fn energy_damage_card_census_rows_are_retired() {
    for (key, class) in [
        ("galvanic discharge", MisparseClass::WrongObject),
        ("harnessed lightning", MisparseClass::TargetWrong),
    ] {
        assert_released_census_row_retired(key, class);
    }
}

/// Runtime witnesses live in `bramblewood_paragon_entry_types.rs`.
#[test]
fn enters_with_counter_lord_census_rows_are_retired() {
    for key in [
        "bloodspore thrinax",
        "bramblewood paragon",
        "oona's blackguard",
    ] {
        assert_released_census_row_retired(key, MisparseClass::WrongObject);
    }
}

/// Runtime witnesses live in `energy_paid_for_each.rs`.
#[test]
fn die_young_census_row_is_retired() {
    assert_released_census_row_retired("die young", MisparseClass::TargetWrong);
}

/// The one `[−X]` cost of the fixture face `key`.
fn fixture_minus_x_cost(key: &str) -> AbilityCost {
    let raw: Map<String, Value> = [(key.to_string(), fixture()[key].clone())]
        .into_iter()
        .collect();
    let db = database(&raw);
    let face = db.get_face_by_name(key).expect("fixture face");
    let costs: Vec<&AbilityCost> = face
        .abilities
        .iter()
        .filter_map(|ability| ability.cost.as_ref())
        .filter(|cost| matches!(cost, AbilityCost::RemoveCounter { .. }))
        .collect();
    let [minus_x] = costs.as_slice() else {
        panic!("{key}: expected one [−X] cost, got {:?}", face.abilities);
    };
    (*minus_x).clone()
}

/// Chandra, Awakened Inferno and Dyfed, the Guiding Hand: each `cost_wrong` row
/// cited the card's `[−X]` ability. CR 107.7 reads `[−X]` as "Remove X loyalty
/// counters from this permanent" and CR 606.2 makes its ability a loyalty
/// ability; the parsed cost now classifies as a loyalty payment, so a loyalty
/// timing permission reaches it. Runtime witnesses: the `[−X]` tests in
/// `teferi_master_of_time.rs` and, for Chandra's exile rider,
/// `chandra_awakened_inferno_exiles_only_the_permanent_it_damaged` in
/// `anger_of_the_gods_die_exile.rs`.
#[test]
fn minus_x_loyalty_census_rows_are_retired() {
    for key in ["chandra, awakened inferno", "dyfed, the guiding hand"] {
        assert_released_census_row_retired(key, MisparseClass::CostWrong);
        let minus_x = fixture_minus_x_cost(key);
        assert!(is_loyalty_ability_cost(&minus_x), "{key}: {minus_x:?}");
        assert!(
            minus_x.categories().contains(&CostCategory::PaysLoyalty),
            "{key}: {minus_x:?}"
        );
    }
}

fn eligible_schemes(db: &CardDatabase) -> usize {
    db.face_iter()
        .filter(|(_, face)| {
            face.card_type.core_types.contains(&CoreType::Scheme) && card_face_gaps(face).is_empty()
        })
        .count()
}

fn assert_default_schemes(db: &CardDatabase) {
    let selected = default_scheme_deck_entries(db);
    assert_eq!(selected.len(), 20);
    for entry in selected {
        assert_eq!(entry.count, 1);
        assert!(entry.card.card_type.core_types.contains(&CoreType::Scheme));
        assert!(
            card_face_gaps(&entry.card).is_empty(),
            "{}",
            entry.card.name
        );
    }
}

#[test]
fn confirmed_misparse_default_schemes_full_export() {
    let Some(raw) = super::support::shared_card_export_json() else {
        return;
    };
    let committed = ConfirmedMisparses::committed();
    assert!(!committed.is_empty(), "committed list must have rows");
    let mut present = 0;
    let mut listed_schemes = 0;
    for row in committed.iter() {
        if let Some(value) = raw.get(&row.key) {
            let face: CardFace = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(
                face.metadata.confirmed_misparse,
                Some(row.class),
                "export must already carry marker: {}",
                row.key
            );
            present += 1;
            if face.card_type.core_types.contains(&CoreType::Scheme) {
                assert!(card_face_gaps(&face)
                    .iter()
                    .any(|gap| gap == row.class.handler()));
                listed_schemes += 1;
            }
        }
    }
    assert!(present > 0, "full export must contain committed markers");
    let baseline = database(&stamped_export(raw, &ConfirmedMisparses::empty()));
    let supported_before = eligible_schemes(&baseline);
    let excluded_schemes: Vec<_> = baseline
        .face_iter()
        .filter(|(key, face)| {
            committed.class_of(key).is_some()
                && face.card_type.core_types.contains(&CoreType::Scheme)
                && card_face_gaps(face).is_empty()
        })
        .map(|(key, _)| key.to_string())
        .collect();
    // Deleting the last listed Scheme row must not fail this test; the constructed row below
    // proves the marker reaches the default scheme deck whatever the census list still holds.
    let witness = baseline
        .get_face_by_name("I Call for Slaughter")
        .expect("real full-export Scheme witness");
    assert!(witness.card_type.core_types.contains(&CoreType::Scheme));
    assert!(
        card_face_gaps(witness).is_empty(),
        "real Scheme must start eligible"
    );
    let constructed = database(&stamped_export(
        raw,
        &one_row("i call for slaughter", MisparseClass::MissingEffect),
    ));
    assert_eq!(eligible_schemes(&constructed), supported_before - 1);
    assert_eq!(
        card_face_gaps(
            constructed
                .get_face_by_name("I Call for Slaughter")
                .unwrap()
        ),
        ["Misparse:missing_effect"]
    );
    assert_default_schemes(&constructed);
    drop(constructed);
    drop(baseline);
    let marked = database(&stamped_export(raw, committed));
    let supported_after = eligible_schemes(&marked);
    assert_eq!(supported_after, supported_before - excluded_schemes.len());
    for key in &excluded_schemes {
        let face = marked.get_face_by_name(key).unwrap();
        let class = committed.class_of(key).unwrap();
        assert_eq!(face.metadata.confirmed_misparse, Some(class));
        assert_eq!(card_face_gaps(face), [class.handler()]);
    }
    assert_default_schemes(&marked);
    eprintln!("confirmed_misparse_default_schemes_full_export executed full export: committed_rows={} present_markers={present} listed_real_schemes={listed_schemes} excluded_eligible_schemes={} supported_before={supported_before} supported_after={supported_after} selected=20", committed.len(), excluded_schemes.len());
}

/// Production hookup: `analyze_coverage` itself attaches the census clauses and one
/// typed `Misparse` diagnosis per clause to a confirmed-misparse face, and the gap
/// analysis groups that row under the `misparse:<class>` category. Removing the
/// `explain_blank_gaps` call from `analyze_coverage` fails this test.
#[test]
fn analyze_coverage_names_the_census_clauses_and_gap_analysis_groups_them() {
    let key = "i call for slaughter";
    let entry = ConfirmedMisparses::committed()
        .get(key)
        .expect("the committed list carries this face");
    assert_eq!(entry.class, MisparseClass::MissingEffect);
    assert_eq!(entry.clauses, ["They gain haste until end of turn."]);
    let raw: Map<String, Value> = [key]
        .into_iter()
        .map(|key| (key.to_string(), fixture()[key].clone()))
        .collect();
    let db = database(&stamped_export(&raw, ConfirmedMisparses::committed()));
    let cards = analyze_coverage(&db).cards;
    let card = cards
        .iter()
        .find(|card| card.card_face_key.as_deref() == Some(key))
        .expect("exact export key");
    let gap = card
        .gap_details
        .iter()
        .find(|gap| gap.handler == entry.class.handler())
        .expect("the marked face reports its misparse gap");
    assert_eq!(
        gap.source_text.as_deref(),
        Some(entry.clauses.join(" / ").as_str())
    );
    let expected: Vec<GapDiagnosis> = entry
        .clauses
        .iter()
        .map(|clause| GapDiagnosis::Misparse {
            class: entry.class,
            clause: clause.clone(),
        })
        .collect();
    assert_eq!(gap.diagnoses, expected);

    let analysis = analyze_gaps(&cards);
    let category = analysis
        .categories
        .get(&GapClass::Misparse(entry.class).label())
        .expect("the misparse category is reported");
    assert_eq!(category.tally.cards_affected, 1);
    assert!(!category.families.is_empty());
    assert!(category
        .families
        .iter()
        .all(|family| family.tally.cards_affected == 1));
    assert!(
        !analysis.categories.contains_key("undiagnosed"),
        "the misparse row is diagnosed, not undiagnosed"
    );
}

/// Production hookup for swallow text: Isildur's Fateful Strike opens with a
/// reminder line (line 0) that the audit unit absorbs; its swallow warnings flag
/// the printed clause on line 1. The exported text is that clause, never the
/// reminder.
#[test]
fn analyze_coverage_swallow_text_is_the_flagged_clause_not_the_absorbed_reminder() {
    let key = "isildur's fateful strike";
    let oracle = fixture()[key]["oracle_text"].as_str().unwrap();
    let clause = oracle.lines().nth(1).unwrap().trim();
    assert!(oracle.lines().next().unwrap().starts_with('('));
    let raw: Map<String, Value> = [key]
        .into_iter()
        .map(|key| (key.to_string(), fixture()[key].clone()))
        .collect();
    let cards = analyze_coverage(&database(&raw)).cards;
    let card = cards
        .iter()
        .find(|card| card.card_face_key.as_deref() == Some(key))
        .expect("exact export key");
    let swallows: Vec<_> = card
        .gap_details
        .iter()
        .filter(|gap| gap.handler.starts_with("Swallow:"))
        .collect();
    assert!(!swallows.is_empty(), "the card carries swallow gaps");
    for gap in swallows {
        assert_eq!(gap.source_text.as_deref(), Some(clause), "{}", gap.handler);
    }
}

/// Cut Short's real export shape, through `analyze_coverage`: its `Duration_ThisTurn`
/// warning flags the destroy clause on line 1, but the warning's display text holds
/// only line 0 (the Convoke reminder), cut at 140 bytes. Rebuilding the clause from
/// that text names the supported Convoke keyword; the exported text must be the
/// destroy clause. The face is a SYNTHETIC carrier: the Lightning Bolt export entry
/// with Cut Short's name, its Oracle text and its warning, all verbatim from the card
/// database export (Cut Short is not in the committed fixture).
#[test]
fn analyze_coverage_swallow_text_for_cut_short_is_the_destroy_clause_not_convoke() {
    const ORACLE: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)
Destroy target planeswalker that was activated this turn or tapped creature.";
    let mut face = fixture()["lightning bolt"].clone();
    let entry = face.as_object_mut().unwrap();
    entry.insert("name".into(), Value::String("Cut Short".into()));
    entry.insert("oracle_text".into(), Value::String(ORACLE.into()));
    entry.insert(
        "parse_warnings".into(),
        serde_json::json!([{
            "type": "SwallowedClause",
            "detector": "Duration_ThisTurn",
            "description": "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's",
            "line_index": 1,
            "unit_span": {
                "first_line": 0, "last_line": 1, "start_byte": 0, "end_byte": 225,
                "precision": "Exact", "ordinal_within_span": 0
            },
            "items": [0]
        }]),
    );
    let raw: Map<String, Value> = [("cut short".to_string(), face)].into_iter().collect();
    let cards = analyze_coverage(&database(&raw)).cards;
    let card = cards
        .iter()
        .find(|card| card.card_face_key.as_deref() == Some("cut short"))
        .expect("exact export key");
    let gap = card
        .gap_details
        .iter()
        .find(|gap| gap.handler == "Swallow:Duration_ThisTurn")
        .expect("the warning is reported as a swallow gap");
    assert_eq!(
        gap.source_text.as_deref(),
        Some("Destroy target planeswalker that was activated this turn or tapped creature.")
    );
}

// ---------------------------------------------------------------------------
// Deck compatibility gap details
//
// `evaluate_deck_compatibility` feeds the deck editor's unsupported-card panel.
// Its `gaps` stay the bare handler labels, while `gap_details` is the same
// published-report shape the coverage dashboard reads: handler plus the printed
// clause (or unhandled feature) that makes the card unsupported.
// ---------------------------------------------------------------------------

const ZUR_KEY: &str = "zur the enchanter";
/// Verbatim Dominaria Remastered Oracle text (Scryfall, oracle id
/// `d7950018-d744-48a8-81aa-0d8384703f48`).
const ZUR_ORACLE: &str = "Flying\nWhenever Zur attacks, you may search your library for an enchantment card with mana value 3 or less, put it onto the battlefield, then shuffle.";
/// The clause the census cites for Zur the Enchanter, verbatim from
/// `crates/phase-ast/data/confirmed-misparses.toml`. It is also the trigger's
/// printed Oracle line, because the card names itself by a shortened form.
const ZUR_CENSUS_CLAUSE: &str = "Whenever Zur attacks, you may search your library for an enchantment card with mana value 3 or less, put it onto the battlefield, then shuffle.";

/// Zur the Enchanter is not in the committed fixture, so build its face through
/// the production MTGJSON -> Oracle path. Every printed field is verbatim from
/// the Dominaria Remastered printing: {1}{W}{U}{B}, 1/4, Legendary Creature —
/// Human Wizard, Flying. Only the oracle id is verified against MTGJSON; the
/// printing id is left `None` rather than asserted unverified. Parsing through
/// `build_oracle_face` keeps the trigger shaped exactly as card data ships it,
/// so the coverage verdict is the shipping one.
fn zur_the_enchanter_face() -> CardFace {
    use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
    let card = AtomicCard {
        name: "Zur the Enchanter".to_string(),
        mana_cost: Some("{1}{W}{U}{B}".to_string()),
        colors: vec!["B".to_string(), "U".to_string(), "W".to_string()],
        color_identity: vec!["B".to_string(), "U".to_string(), "W".to_string()],
        power: Some("1".to_string()),
        toughness: Some("4".to_string()),
        loyalty: None,
        defense: None,
        text: Some(ZUR_ORACLE.to_string()),
        layout: "normal".to_string(),
        type_line: Some("Legendary Creature — Human Wizard".to_string()),
        types: vec!["Creature".to_string()],
        subtypes: vec!["Human".to_string(), "Wizard".to_string()],
        supertypes: vec!["Legendary".to_string()],
        keywords: Some(vec!["Flying".to_string()]),
        side: None,
        face_name: None,
        mana_value: 4.0,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: Some("d7950018-d744-48a8-81aa-0d8384703f48".to_string()),
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    };
    engine::database::synthesis::build_oracle_face(&card, None)
}

/// Zur's export face stamped by the committed census list, keyed by the exact
/// export key the census lookup uses. The `marked` count is the reach guard: a
/// census key/spelling drift would stamp nothing, and this test would otherwise
/// degrade into "the unmarked card is supported".
fn stamped_zur_export() -> Value {
    let mut face = zur_the_enchanter_face();
    let stamp = ConfirmedMisparses::committed().stamp_all(std::iter::once((ZUR_KEY, &mut face)));
    assert_eq!(
        stamp.marked, 1,
        "the committed census must key Zur the Enchanter by the exact export key {ZUR_KEY}"
    );
    serde_json::to_value(&face).expect("stamped Zur the Enchanter face serializes")
}

fn deck_database(entries: impl IntoIterator<Item = (String, Value)>) -> CardDatabase {
    let raw: Map<String, Value> = entries.into_iter().collect();
    database(&raw)
}

/// The deck path publishes WHAT the confirmed misparse got wrong, not just the
/// handler label: the census clauses joined with " / " and one typed diagnosis
/// per clause. Before `UnsupportedCard::gap_details`, the deck editor received
/// only `Misparse:wrong_object`.
#[test]
fn deck_compatibility_confirmed_misparse_publishes_census_clause() {
    let entry = ConfirmedMisparses::committed()
        .get(ZUR_KEY)
        .expect("the committed list carries Zur the Enchanter");
    assert_eq!(entry.class, MisparseClass::WrongObject);
    assert_eq!(
        entry.clauses,
        [ZUR_CENSUS_CLAUSE],
        "the pinned clause must match the committed census row"
    );

    let db = deck_database([(ZUR_KEY.to_string(), stamped_zur_export())]);
    let request = DeckCompatibilityRequest {
        main_deck: vec!["Zur the Enchanter".to_string()],
        ..Default::default()
    };
    let coverage = evaluate_deck_compatibility(&db, &request)
        .coverage
        .expect("deck compatibility reports coverage");
    assert_eq!((coverage.total_unique, coverage.supported_unique), (1, 0));
    assert_eq!(coverage.unsupported_cards.len(), 1);
    let unsupported = &coverage.unsupported_cards[0];
    assert_eq!(unsupported.name, "Zur the Enchanter");
    assert_eq!(unsupported.gaps, ["Misparse:wrong_object"]);
    assert_eq!(
        unsupported.gap_details.len(),
        1,
        "gaps and gap_details must describe the same set: {:?}",
        unsupported.gaps
    );
    let detail = &unsupported.gap_details[0];
    assert_eq!(detail.handler, "Misparse:wrong_object");
    let expected_text = entry.clauses.join(" / ");
    assert_eq!(detail.source_text.as_deref(), Some(expected_text.as_str()));
    assert_eq!(
        detail.diagnoses,
        [GapDiagnosis::Misparse {
            class: MisparseClass::WrongObject,
            clause: ZUR_CENSUS_CLAUSE.to_string(),
        }],
        "the published gap carries the typed census diagnosis"
    );
}

/// No published deck gap leaves `source_text` blank. The two witnesses are
/// printed fixture faces already pinned as unsupported by
/// `deck_validation`'s `deck_coverage_matches_report_for_printed_warning_and_silent_drop_witnesses`:
/// Pulmonic Sliver's swallow warning (whose runtime text names the detector only) and
/// Druid of the Emerald Grove's silent drop.
#[test]
fn deck_compatibility_gap_details_name_every_gap_source() {
    const WITNESSES: [(&str, &str); 2] = [
        ("Druid of the Emerald Grove", "SilentDrop:1_of_2"),
        ("Pulmonic Sliver", "Swallow:Replacement_Instead"),
    ];
    let raw: Map<String, Value> = WITNESSES
        .iter()
        .map(|(name, _)| {
            let key = name.to_lowercase();
            (key.clone(), fixture()[key.as_str()].clone())
        })
        .collect();
    let db = database(&raw);
    let request = DeckCompatibilityRequest {
        main_deck: WITNESSES.iter().map(|(name, _)| name.to_string()).collect(),
        ..Default::default()
    };
    let coverage = evaluate_deck_compatibility(&db, &request)
        .coverage
        .expect("deck compatibility reports coverage");
    assert_eq!((coverage.total_unique, coverage.supported_unique), (2, 0));
    assert_eq!(coverage.unsupported_cards.len(), 2);
    for (name, expected_gap) in WITNESSES {
        let card = coverage
            .unsupported_cards
            .iter()
            .find(|card| card.name == name)
            .unwrap_or_else(|| panic!("{name} must be reported unsupported"));
        assert_eq!(card.gaps, [expected_gap]);
        assert_eq!(
            card.gap_details
                .iter()
                .map(|gap| gap.handler.as_str())
                .collect::<Vec<_>>(),
            [expected_gap],
            "{name}: gap_details must mirror gaps in order"
        );
        for gap in &card.gap_details {
            let text = gap.source_text.as_deref().unwrap_or_else(|| {
                panic!("{name}: {} must publish the text it concerns", gap.handler)
            });
            assert!(
                !text.trim().is_empty(),
                "{name}: {} publishes blank source text",
                gap.handler
            );
            if name == "Druid of the Emerald Grove" {
                assert!(
                    !text.contains("9 or less"),
                    "{name}: the die-table row the parser did handle must not be named \
                     as the dropped clause: {text}"
                );
                assert_eq!(
                    text,
                    "A printed result-table row is not applied as written: the parse may \
                     handle it, but in an order or form the engine does not run faithfully",
                    "{name}: the die-table gap must say the row is not applied as written"
                );
            }
        }
    }
    let pulmonic_sliver = coverage
        .unsupported_cards
        .iter()
        .find(|card| card.name == "Pulmonic Sliver")
        .expect("Pulmonic Sliver is reported unsupported");
    let swallow_text = pulmonic_sliver.gap_details[0]
        .source_text
        .as_deref()
        .expect("the swallow gap names its printed clause");
    assert!(
        !swallow_text.starts_with("[warning:")
            && swallow_text.contains("on top of its owner's library instead"),
        "the swallow source text is the printed rider, not the detector display: {swallow_text}"
    );
}

/// The regenerated Back for Seconds fixture row reports supported through the
/// production verdict with no parse warnings (F6 demonstration). The shape
/// leg pins the settled output on the fixture-loaded face — the base return,
/// the bargained `ParentTargets` pick, the stamped battlefield mover, and the
/// complement hand move — so a warning-free row that dropped the rider still
/// fails here.
#[test]
fn back_for_seconds_fixture_row_reports_supported() {
    let db = printed_pool(&["back for seconds"]);
    let coverage = verdict_coverage(&db, &["Back for Seconds"]);
    assert_eq!((coverage.total_unique, coverage.supported_unique), (1, 1));
    assert!(
        coverage.unsupported_cards.is_empty(),
        "Back for Seconds is reported supported"
    );
    let face = db
        .get_face_by_name("Back for Seconds")
        .expect("printed Back for Seconds");
    assert!(
        face.parse_warnings.is_empty(),
        "the regenerated row carries no warnings, got {:?}",
        face.parse_warnings
    );
    assert_eq!(
        face.abilities.len(),
        1,
        "Back for Seconds carries one spell ability"
    );
    let root = &face.abilities[0];
    match root.effect.as_ref() {
        Effect::ChangeZone {
            origin,
            destination,
            ..
        } => {
            assert_eq!(*origin, Some(Zone::Graveyard));
            assert_eq!(*destination, Zone::Hand);
        }
        other => panic!("the base return moves graveyard to hand, got {other:?}"),
    }
    let pick = root.sub_ability.as_deref().expect("the bargained pick");
    assert!(pick.optional, "the bargained pick is a may");
    match pick.effect.as_ref() {
        Effect::ChooseFromZone {
            candidate_source, ..
        } => {
            assert!(
                matches!(candidate_source, ZoneChoiceCandidateSource::ParentTargets),
                "the pick reads the declared targets, got {candidate_source:?}"
            );
        }
        other => panic!("the bargained branch picks from the targets, got {other:?}"),
    }
    let mover = pick.sub_ability.as_deref().expect("the battlefield mover");
    // The stamp is a phase-1 field invisible to the base types, so it is
    // read off the serialized face (JSON walk) rather than the typed struct:
    // this keeps the test compiling at base, where it must RED on the stale
    // row, while still pinning the stamp at head.
    let mover_json = serde_json::to_value(mover).expect("mover serializes");
    assert_eq!(
        mover_json.get("partition_complement"),
        Some(&serde_json::Value::Bool(true)),
        "the mover carries the declared partition stamp"
    );
    match mover.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Battlefield);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the mover reads the picked card itself, got {target:?}"
            );
        }
        other => panic!("the mover puts onto the battlefield, got {other:?}"),
    }
    let complement = mover.sub_ability.as_deref().expect("the complement move");
    match complement.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Hand);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the complement reads the picked card itself, got {target:?}"
            );
        }
        other => panic!("the complement returns to hand, got {other:?}"),
    }
}

/// The coverage report and the deck verdict share one explained-gap authority:
/// for each unsupported face, `explained_gap_details` names the same handlers in
/// the same order as `gap_handlers`, and the deck row's `gap_details` serialize
/// byte-for-byte like the published report row's. A drift in either path (the
/// clause lookup, the blank-text fallback, the key) fails here.
#[test]
fn deck_gap_details_match_report_and_face_handlers() {
    let db = deck_database([
        (
            "druid of the emerald grove".to_string(),
            fixture()["druid of the emerald grove"].clone(),
        ),
        (
            "pulmonic sliver".to_string(),
            fixture()["pulmonic sliver"].clone(),
        ),
        (ZUR_KEY.to_string(), stamped_zur_export()),
    ]);
    let request = DeckCompatibilityRequest {
        main_deck: vec![
            "Zur the Enchanter".to_string(),
            "Pulmonic Sliver".to_string(),
            "Druid of the Emerald Grove".to_string(),
        ],
        ..Default::default()
    };
    let coverage = evaluate_deck_compatibility(&db, &request)
        .coverage
        .expect("deck compatibility reports coverage");
    assert_eq!(coverage.unsupported_cards.len(), 3);
    let report = report(&db);
    for card in &coverage.unsupported_cards {
        let key = card.name.to_lowercase();
        let face = db
            .get_face_by_name(&card.name)
            .unwrap_or_else(|| panic!("{key} resolves in the deck database"));
        let face_coverage = card_face_coverage_with_subtypes(face, db.valid_subtypes());
        let explained = face_coverage.explained_gap_details(&key, face);
        assert_eq!(
            explained
                .iter()
                .map(|gap| gap.handler.clone())
                .collect::<Vec<_>>(),
            face_coverage.gap_handlers(),
            "{key}: explained gaps keep the gap order"
        );
        let row = report
            .get(&key)
            .unwrap_or_else(|| panic!("{key} is in the published report"));
        assert!(!row.supported, "{key}: the report agrees it is unsupported");
        assert_eq!(
            serde_json::to_value(&row.gap_details).unwrap(),
            serde_json::to_value(&card.gap_details).unwrap(),
            "{key}: report and deck paths must publish one gap shape"
        );
    }
}

/// Old deck-compatibility payloads (no `gap_details`) still deserialize, and an
/// empty list stays off the wire, so the field is additive for every consumer.
#[test]
fn unsupported_card_gap_details_are_additive_on_the_wire() {
    let legacy = serde_json::json!({
        "name": "Back for Seconds",
        "gaps": ["Swallow:Replacement_Instead"],
    });
    let card: UnsupportedCard =
        serde_json::from_value(legacy).expect("the pre-gap_details shape still deserializes");
    assert!(card.gap_details.is_empty());
    assert_eq!(card.gaps, ["Swallow:Replacement_Instead"]);
    assert_eq!(card.copies, 1, "copies keeps its serde default");
    let reserialized = serde_json::to_value(&card).expect("UnsupportedCard serializes");
    assert!(
        reserialized.get("gap_details").is_none(),
        "an empty gap_details list is omitted: {reserialized}"
    );
    assert_eq!(reserialized["name"], "Back for Seconds");
}

/// `entry_names` is the spelling list the deck editor keys by: absent from a
/// legacy payload (deserialises empty), omitted from the wire while empty, and
/// present as an array once the engine fills it.
#[test]
fn unsupported_card_entry_names_are_additive_on_the_wire() {
    // synthetic card: the wire shape is the subject, not any printed card's gaps
    let legacy = serde_json::json!({
        "name": "Synthetic Card A",
        "gaps": ["Swallow:Replacement_Instead"],
    });
    let mut card: UnsupportedCard =
        serde_json::from_value(legacy).expect("the pre-entry_names shape still deserializes");
    assert!(card.entry_names.is_empty());
    let wire = serde_json::to_value(&card).expect("UnsupportedCard serializes");
    assert!(
        wire.get("entry_names").is_none(),
        "an empty entry_names list is omitted: {wire}"
    );

    card.entry_names = vec![
        "Synthetic Card A".to_string(),
        "Synthetic Card A//B".to_string(),
    ];
    let wire = serde_json::to_value(&card).expect("UnsupportedCard serializes");
    assert_eq!(
        wire["entry_names"],
        serde_json::json!(["Synthetic Card A", "Synthetic Card A//B"]),
        "the requested spellings reach the wire: {wire}"
    );
    let round_trip: UnsupportedCard =
        serde_json::from_value(wire).expect("entry_names round-trips");
    assert_eq!(round_trip.entry_names, card.entry_names);
}

// ---------------------------------------------------------------------------
// Deck compatibility gap details: printed-card witnesses
//
// Every card below is a printed face from the committed integration fixture,
// with its verbatim Oracle text. The census clauses are asserted against the
// committed `confirmed-misparses.toml` AND against the face's printed text, so a
// paraphrase or a drifted census row fails here instead of passing vacuously.
// ---------------------------------------------------------------------------

/// A database holding exactly the named printed fixture faces (fixture keys), so
/// one `analyze_coverage` call over it stays cheap.
fn printed_pool(keys: &[&str]) -> CardDatabase {
    deck_database(keys.iter().map(|key| {
        let face = fixture()
            .get(*key)
            .unwrap_or_else(|| panic!("the integration fixture carries {key}"));
        (key.to_string(), face.clone())
    }))
}

/// The verdict's coverage for a deck of the named cards, through the production
/// entry point.
fn verdict_coverage(db: &CardDatabase, deck: &[&str]) -> DeckCoverage {
    let request = DeckCompatibilityRequest {
        main_deck: deck.iter().map(|name| name.to_string()).collect(),
        ..Default::default()
    };
    evaluate_deck_compatibility(db, &request)
        .coverage
        .expect("deck compatibility reports coverage")
}

fn unsupported_named<'a>(coverage: &'a DeckCoverage, name: &str) -> &'a UnsupportedCard {
    coverage
        .unsupported_cards
        .iter()
        .find(|card| card.name == name)
        .unwrap_or_else(|| {
            panic!(
                "{name} must be reported unsupported, got {:?}",
                coverage
                    .unsupported_cards
                    .iter()
                    .map(|card| card.name.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

/// The card's JSON with the spelling-dependent `entry_names` removed, so two
/// verdicts for one card under different spellings can be compared on every
/// other field.
fn without_entry_names(card: &UnsupportedCard) -> Value {
    let mut value = serde_json::to_value(card).expect("UnsupportedCard serializes");
    value
        .as_object_mut()
        .expect("UnsupportedCard serializes as an object")
        .remove("entry_names");
    value
}

fn printed_oracle(db: &CardDatabase, name: &str) -> String {
    db.get_face_by_name(name)
        .and_then(|face| face.oracle_text.clone())
        .unwrap_or_else(|| panic!("{name} is a printed face with Oracle text"))
}

/// The card's single census gap: expected values come from the printed clauses
/// (pinned against both the committed census row and the face's Oracle text), not
/// from the coverage report.
fn assert_census_gap(
    db: &CardDatabase,
    card: &UnsupportedCard,
    key: &str,
    class: MisparseClass,
    clauses: &[&str],
) {
    let entry = ConfirmedMisparses::committed()
        .get(key)
        .unwrap_or_else(|| panic!("the committed census carries {key}"));
    assert_eq!(entry.class, class, "{key}: census class");
    assert_eq!(entry.clauses, clauses, "{key}: pinned census clauses");
    let oracle = printed_oracle(db, &card.name);
    for clause in clauses {
        assert!(
            oracle.contains(clause),
            "{key}: the census clause is printed Oracle text: {clause}"
        );
    }
    assert!(card.gaps.iter().any(|gap| gap == class.handler()), "{key}");
    let census: Vec<&GapDetail> = card
        .gap_details
        .iter()
        .filter(|gap| gap.handler == class.handler())
        .collect();
    assert_eq!(census.len(), 1, "{key}: one census gap in {:?}", card.gaps);
    assert_eq!(
        census[0].source_text.as_deref(),
        Some(clauses.join(" / ").as_str()),
        "{key}: the gap names the census clauses, joined in census order"
    );
    assert_eq!(
        census[0].diagnoses,
        clauses
            .iter()
            .map(|clause| GapDiagnosis::Misparse {
                class,
                clause: clause.to_string(),
            })
            .collect::<Vec<_>>(),
        "{key}: one typed diagnosis per census clause, in order"
    );
}

/// Multi-clause census gaps reach the deck verdict: the census clauses, joined
/// with " / ", and one typed diagnosis per clause. Zurgo and Ojutai and Abandon
/// Hope each cite two clauses, Aang's Journey one. Reach guards: Plains and
/// Lightning Bolt (supported) are counted but not listed, so the three
/// unsupported rows are not an upstream short circuit.
#[test]
fn deck_compatibility_publishes_multi_clause_census_gaps_for_printed_cards() {
    let db = printed_pool(&[
        "plains",
        "lightning bolt",
        "zurgo and ojutai",
        "abandon hope",
        "aang's journey",
    ]);
    let coverage = verdict_coverage(
        &db,
        &[
            "Plains",
            "Lightning Bolt",
            "Zurgo and Ojutai",
            "Abandon Hope",
            "Aang's Journey",
        ],
    );
    assert_eq!((coverage.total_unique, coverage.supported_unique), (5, 2));
    assert_eq!(coverage.unsupported_cards.len(), 3);
    for supported in ["Plains", "Lightning Bolt"] {
        assert!(
            !coverage
                .unsupported_cards
                .iter()
                .any(|card| card.name == supported),
            "{supported} is supported and carries no gap"
        );
    }
    assert_census_gap(
        &db,
        unsupported_named(&coverage, "Zurgo and Ojutai"),
        "zurgo and ojutai",
        MisparseClass::DroppedQualifier,
        &[
            "Put one of them into your hand and the rest on the bottom of your library in any order.",
            "You may return one of those Dragons to its owner's hand.",
        ],
    );
    assert_census_gap(
        &db,
        unsupported_named(&coverage, "Abandon Hope"),
        "abandon hope",
        MisparseClass::WrongCount,
        &[
            "Look at target opponent's hand and choose X cards from it.",
            "That player discards those cards.",
        ],
    );
    assert_census_gap(
        &db,
        unsupported_named(&coverage, "Aang's Journey"),
        "aang's journey",
        MisparseClass::ExtraEffect,
        &["Search your library for a basic land card. If this spell was kicked, instead search your library for a basic land card and a Shrine card."],
    );
    for card in &coverage.unsupported_cards {
        assert_eq!(
            card.gaps,
            card.gap_details
                .iter()
                .map(|gap| gap.handler.clone())
                .collect::<Vec<_>>(),
            "{}: gaps and gap_details list the same handlers in the same order",
            card.name
        );
    }
}

/// A deck that spells a card by an alias or a composite name resolves to the
/// same export key the report uses, so the census lookup still finds its
/// clauses. A key built from the raw spelling ("lim-dul's paladin") would
/// miss the census row and fall back to a generic handler line, failing the
/// clause assertions below.
#[test]
fn deck_compatibility_census_clauses_survive_alias_and_composite_spellings() {
    // These are spellings a user may type into a deck request, resolved by the
    // engine to the printed card; they are inputs to name resolution, not printed names.
    const PALADIN_CLAUSE: &str = "Whenever this creature attacks and isn't blocked, it assigns no combat damage this turn and defending player loses 4 life.";
    const ROOM_CLAUSES: [&str; 1] =
        ["When you unlock this door, manifest dread, then put three +1/+1 counters on that creature."];
    let db = printed_pool(&["plains", "lim-dûl's paladin", "weight room"]);

    // Exact spelling first: the reference for the alias and composite rows.
    let exact_paladin = verdict_coverage(&db, &["Lim-Dûl's Paladin"]);
    let exact_room = verdict_coverage(&db, &["Weight Room"]);
    assert_census_gap(
        &db,
        unsupported_named(&exact_paladin, "Lim-Dûl's Paladin"),
        "lim-dûl's paladin",
        MisparseClass::MissingEffect,
        &[PALADIN_CLAUSE],
    );
    assert_census_gap(
        &db,
        unsupported_named(&exact_room, "Weight Room"),
        "weight room",
        MisparseClass::WrongObject,
        &ROOM_CLAUSES,
    );
    assert_eq!(
        exact_paladin.unsupported_cards[0].entry_names,
        ["Lim-Dûl's Paladin"],
        "the exact deck states its own spelling"
    );
    assert_eq!(
        exact_room.unsupported_cards[0].entry_names,
        ["Weight Room"],
        "the exact deck states its own spelling"
    );

    // Unaccented alias: `fold_card_name_key` resolves it to the accented key.
    let alias = verdict_coverage(&db, &["Lim-Dul's Paladin"]);
    assert_eq!(alias.unsupported_cards.len(), 1);
    assert_eq!(
        alias.unsupported_cards[0].entry_names,
        ["Lim-Dul's Paladin"],
        "an alias deck states its own spelling"
    );
    assert_eq!(
        without_entry_names(&alias.unsupported_cards[0]),
        without_entry_names(&exact_paladin.unsupported_cards[0]),
        "an alias spelling publishes the same unsupported card"
    );
    // Composite spelling: the front face names the stored face.
    let composite = verdict_coverage(&db, &["Weight Room // Moldering Gym"]);
    assert_eq!(composite.unsupported_cards.len(), 1);
    assert_eq!(
        composite.unsupported_cards[0].entry_names,
        ["Weight Room // Moldering Gym"],
        "a composite deck states its own spelling"
    );
    assert_eq!(
        without_entry_names(&composite.unsupported_cards[0]),
        without_entry_names(&exact_room.unsupported_cards[0]),
        "a composite spelling publishes the same unsupported card"
    );

    // One card under two spellings is one entry, counted twice, with one list.
    let both = verdict_coverage(&db, &["Lim-Dul's Paladin", "Lim-Dûl's Paladin"]);
    assert_eq!(both.unsupported_cards.len(), 1);
    assert_eq!(both.unsupported_cards[0].copies, 2);
    assert_eq!(both.unsupported_cards[0].gap_details.len(), 1);

    // The alias row equals the report's row for the stored key.
    let report = report(&db);
    assert_eq!(
        serde_json::to_value(&report["lim-dûl's paladin"].gap_details).unwrap(),
        serde_json::to_value(&alias.unsupported_cards[0].gap_details).unwrap()
    );

    // Hostile: a name no step resolves yields no entry and no panic, beside a
    // resolvable unsupported card that does produce one.
    let unknown = verdict_coverage(&db, &["Lim-Dul's Paladin", "Totally Not A Real Card Xyzzy"]);
    assert_eq!(unknown.total_unique, 1);
    assert_eq!(unknown.unsupported_cards.len(), 1);
    assert_eq!(unknown.unsupported_cards[0].name, "Lim-Dûl's Paladin");
}

/// Every spelling the engine's name resolution accepts reaches one unsupported
/// card, and that card states each requested spelling so the deck editor can
/// key its reason lookup by the entry the user typed. The four spellings are
/// the whole name, the spaced composite, the glued composite and the
/// single-slash composite — the route is resolution, not layout. Moldering
/// Gym, the Room's other printed door, is supported, so its absence below
/// is a budget result and not an upstream short circuit.
#[test]
fn deck_compatibility_entry_names_cover_every_spelling_of_a_double_named_card() {
    // These are spellings a user may type into a deck request, resolved by the
    // engine to the printed card; they are inputs to name resolution, not printed names.
    let db = printed_pool(&["weight room", "moldering gym"]);
    let spellings = [
        "Weight Room",
        "Weight Room // Moldering Gym",
        "Weight Room//Moldering Gym",
        "Weight Room/Moldering Gym",
    ];
    let deck: Vec<&str> = spellings.into_iter().chain(["Moldering Gym"]).collect();
    let coverage = verdict_coverage(&db, &deck);
    // Reach: the supported door resolved and counted in the same coverage.
    assert_eq!((coverage.total_unique, coverage.supported_unique), (2, 1));
    assert!(
        !coverage
            .unsupported_cards
            .iter()
            .any(|card| card.name == "Moldering Gym"),
        "Moldering Gym is supported, so it carries no reason row"
    );
    assert_eq!(coverage.unsupported_cards.len(), 1);
    let room = unsupported_named(&coverage, "Weight Room");
    assert_eq!(room.copies, 4, "four listing rows, one card");
    let expected: Vec<String> = spellings
        .iter()
        .map(|spelling| spelling.to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        room.entry_names, expected,
        "every requested spelling, sorted, byte-exact"
    );
}

/// The alias route: an unaccented alias and the exact accented name both
/// resolve to one card, and the unsupported row lists both requested spellings.
#[test]
fn deck_compatibility_entry_names_cover_alias_spellings() {
    // These are spellings a user may type into a deck request, resolved by the
    // engine to the printed card; they are inputs to name resolution, not printed names.
    let db = printed_pool(&["lim-dûl's paladin"]);
    let spellings = ["Lim-Dul's Paladin", "Lim-Dûl's Paladin"];
    let coverage = verdict_coverage(&db, &spellings);
    assert_eq!((coverage.total_unique, coverage.supported_unique), (1, 0));
    assert_eq!(coverage.unsupported_cards.len(), 1);
    let paladin = unsupported_named(&coverage, "Lim-Dûl's Paladin");
    assert_eq!(paladin.copies, 2, "two listing rows, one card");
    let expected: Vec<String> = spellings
        .iter()
        .map(|spelling| spelling.to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        paladin.entry_names, expected,
        "the alias and exact spellings are both stated"
    );
}

/// The one intended divergence from the report: entry-projection gaps (CR 614.12,
/// `EntryProjectionPolicy::Include`) are deck-only. Arcane Adaptation's printed
/// as-enters choice is unsupported in the verdict with a published entry gap, but
/// supported in the report; Metallic Mimic, the allowlisted same shape, is
/// supported in both.
#[test]
fn deck_compatibility_entry_projection_gap_is_deck_only_and_explained() {
    let db = printed_pool(&["plains", "arcane adaptation", "metallic mimic"]);
    assert!(
        printed_oracle(&db, "Arcane Adaptation")
            .contains("As this enchantment enters, choose a creature type."),
        "reach: the printed as-enters choice is the entry projection"
    );
    let coverage = verdict_coverage(&db, &["Plains", "Arcane Adaptation", "Metallic Mimic"]);
    assert_eq!((coverage.total_unique, coverage.supported_unique), (3, 2));
    assert_eq!(coverage.unsupported_cards.len(), 1);
    let arcane = unsupported_named(&coverage, "Arcane Adaptation");
    assert_eq!(arcane.gaps, [ENTRY_PROJECTION_GAP]);
    assert_eq!(arcane.gap_details.len(), 1);
    assert_eq!(arcane.gap_details[0].handler, ENTRY_PROJECTION_GAP);
    // The two deck-only entry labels have no printed clause to cite: the report
    // never emits them, so `blank_gap_text` explains the projection limit in
    // plain English instead of falling back to the handler label.
    assert_eq!(
        arcane.gap_details[0].source_text.as_deref(),
        Some(
            "This permanent makes a choice as it enters (such as a creature type) and has \
             static abilities that may write the chosen value into a characteristic (such \
             as adding the chosen creature type to creatures you control, or a chosen \
             colour's protection), a change the engine's entry projection cannot yet \
             prove, so an entry consumer may see unprojected values (CR 614.12)"
        ),
        "the deck-only gap carries a specific explanation: {:?}",
        arcane.gap_details[0]
    );

    // Voice of All reaches the same gap through an `AddKeyword` static
    // (protection from the chosen colour) instead of an allowlisted chosen-
    // subtype write: the unprojected ability write is one entry consumers read,
    // so the verdict publishes the same explanation.
    let voice_db = printed_pool(&["voice of all"]);
    let voice = verdict_coverage(&voice_db, &["Voice of All"]);
    assert_eq!(voice.total_unique, 1);
    let voice_card = unsupported_named(&voice, "Voice of All");
    assert!(
        voice_card
            .gaps
            .iter()
            .any(|gap| gap.as_str() == ENTRY_PROJECTION_GAP),
        "Voice of All publishes the entry-projection gap: {:?}",
        voice_card.gaps
    );
    let projection = voice_card
        .gap_details
        .iter()
        .find(|detail| detail.handler == ENTRY_PROJECTION_GAP)
        .expect("Voice of All carries the entry-projection gap detail");
    assert_eq!(
        projection.source_text.as_deref(),
        Some(
            "This permanent makes a choice as it enters (such as a creature type) and has \
             static abilities that may write the chosen value into a characteristic (such \
             as adding the chosen creature type to creatures you control, or a chosen \
             colour's protection), a change the engine's entry projection cannot yet \
             prove, so an entry consumer may see unprojected values (CR 614.12)"
        ),
        "Voice of All carries the entry-projection explanation: {:?}",
        projection
    );

    let report = report(&db);
    assert!(
        report["arcane adaptation"].supported && report["arcane adaptation"].gap_details.is_empty(),
        "the report excludes the entry-projection check by policy"
    );
    assert!(report["metallic mimic"].supported);
}

/// Byte-for-byte parity between the verdict and the report across a pool of
/// printed faces: the named witnesses of every gap family plus a bounded sorted
/// slice of other fixture faces. Removing exactly the two deck-only entry
/// labels from a verdict list leaves JSON equal to the report row, and the
/// census cards also match the clauses derived from the committed census (not
/// only the report).
#[test]
fn deck_gap_details_equal_report_for_every_unsupported_face_in_a_printed_pool() {
    const WITNESSES: [&str; 13] = [
        "plains",
        "lightning bolt",
        "metallic mimic",
        "zurgo and ojutai",
        "abandon hope",
        "aang's journey",
        "pulmonic sliver",
        "druid of the emerald grove",
        "transcendent dragon",
        "absolving lammasu",
        "arcane adaptation",
        "gríma, saruman's footman",
        "weight room",
    ];
    let mut sorted: Vec<&String> = fixture().keys().collect();
    sorted.sort();
    let mut keys: BTreeSet<&str> = WITNESSES.into_iter().collect();
    // Selection guard: the key is the lowercased printed name, so a verdict row
    // (named by `face.name`) finds its report row by key.
    keys.extend(
        sorted
            .iter()
            .map(|key| key.as_str())
            .filter(|key| !key.contains('['))
            .filter(|key| {
                fixture()[*key]["name"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase() == *key)
            })
            .take(60),
    );
    let key_list: Vec<&str> = keys.iter().copied().collect();
    let db = printed_pool(&key_list);
    let deck: Vec<&str> = key_list
        .iter()
        .map(|key| fixture()[*key]["name"].as_str().expect("printed name"))
        .collect();
    let coverage = verdict_coverage(&db, &deck);
    assert_eq!(coverage.total_unique, key_list.len());
    let report = report(&db);

    let is_deck_only =
        |gap: &GapDetail| gap.handler == ENTRY_PROJECTION_GAP || gap.handler == ENTRY_CONSUMER_GAP;
    let mut families: BTreeSet<&str> = BTreeSet::new();
    let mut deck_only_cards: Vec<&str> = Vec::new();
    let mut census_cards = 0;
    for card in &coverage.unsupported_cards {
        let key = card.name.to_lowercase();
        let row = report
            .get(&key)
            .unwrap_or_else(|| panic!("{key} is in the published report"));
        assert!(!card.gaps.is_empty(), "{key}: an unsupported card has gaps");
        assert_eq!(
            card.gaps,
            card.gap_details
                .iter()
                .map(|gap| gap.handler.clone())
                .collect::<Vec<_>>(),
            "{key}: gaps and gap_details list the same handlers in the same order"
        );
        let shared: Vec<&GapDetail> = card
            .gap_details
            .iter()
            .filter(|gap| !is_deck_only(gap))
            .collect();
        assert_eq!(
            serde_json::to_string(&shared).unwrap(),
            serde_json::to_string(&row.gap_details).unwrap(),
            "{key}: every gap but the deck-only entry gaps equals the report byte for byte"
        );
        if shared.len() == card.gap_details.len() {
            assert!(!row.supported, "{key}: same gaps, so the report agrees");
        } else {
            deck_only_cards.push(card.name.as_str());
        }
        for gap in &card.gap_details {
            assert!(
                gap.source_text
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty()),
                "{key}: {} publishes blank source text",
                gap.handler
            );
            families.insert(gap.handler.split(':').next().unwrap_or_default());
        }
        let face = db.get_face_by_name(&card.name).expect("pool face");
        if let (Some(class), Some(entry)) = (
            face.metadata.confirmed_misparse,
            ConfirmedMisparses::committed().get(&key),
        ) {
            census_cards += 1;
            let census = card
                .gap_details
                .iter()
                .find(|gap| gap.handler == class.handler())
                .unwrap_or_else(|| panic!("{key}: the census gap is published"));
            assert_eq!(
                census.source_text.as_deref(),
                Some(entry.clauses.join(" / ").as_str()),
                "{key}: the published text is the census clauses"
            );
        }
    }
    // The verdict never hides a gap the report publishes.
    for (key, row) in &report {
        if !row.supported {
            assert!(
                coverage
                    .unsupported_cards
                    .iter()
                    .any(|card| card.name.to_lowercase() == *key),
                "{key}: the report lists it unsupported, so the verdict must"
            );
        }
    }
    // Reach guards: every gap family the witnesses stand for, and the divergence.
    for family in ["Misparse", "Swallow", "SilentDrop", "ResolverFeature"] {
        assert!(
            families.contains(family),
            "no {family} gap reached: {families:?}"
        );
    }
    assert!(
        census_cards >= 5,
        "census witnesses reached: {census_cards}"
    );
    unsupported_named(&coverage, "Absolving Lammasu");
    assert!(deck_only_cards.contains(&"Arcane Adaptation"));
    for supported in ["Plains", "Lightning Bolt", "Metallic Mimic"] {
        assert!(
            !coverage
                .unsupported_cards
                .iter()
                .any(|card| card.name == supported),
            "{supported} is supported"
        );
    }
}

/// The wire addition keeps every old field and adds `gap_details` only when
/// there is something to say. The old fields are compared with the per-face
/// computation the verdict made before this field existed.
#[test]
fn unsupported_card_old_fields_are_unchanged_beside_gap_details() {
    let db = printed_pool(&["plains", "pulmonic sliver"]);
    let coverage = verdict_coverage(&db, &["Plains", "Pulmonic Sliver", "Pulmonic Sliver"]);
    assert_eq!((coverage.total_unique, coverage.supported_unique), (2, 1));
    let card = unsupported_named(&coverage, "Pulmonic Sliver");
    let face = db
        .get_face_by_name("Pulmonic Sliver")
        .expect("printed Pulmonic Sliver");
    let face_coverage = card_face_coverage_with_subtypes(face, db.valid_subtypes());

    assert_eq!(card.copies, 2);
    assert_eq!(card.gaps, face_coverage.gap_handlers());
    assert_eq!(card.oracle_text, face.oracle_text);
    assert_eq!(
        serde_json::to_value(&card.parse_details).unwrap(),
        serde_json::to_value(&face_coverage.parse_details).unwrap()
    );

    let wire = serde_json::to_value(card).unwrap();
    assert_eq!(wire["name"], "Pulmonic Sliver");
    assert_eq!(wire["copies"], 2);
    assert_eq!(
        wire["gaps"],
        serde_json::json!(["Swallow:Replacement_Instead"])
    );
    assert_eq!(
        wire["gap_details"][0]["handler"], "Swallow:Replacement_Instead",
        "the new field is on the wire: {wire}"
    );
    let round_trip: UnsupportedCard = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&round_trip).unwrap(), wire);

    // Sibling: without details the key is absent, so the old shape is unchanged.
    let mut bare = card.clone();
    bare.gap_details.clear();
    assert!(serde_json::to_value(&bare)
        .unwrap()
        .get("gap_details")
        .is_none());

    // A whole pre-change payload (no `gap_details` anywhere) still deserializes.
    let legacy: DeckCoverage = serde_json::from_value(serde_json::json!({
        "total_unique": 2,
        "supported_unique": 1,
        "unsupported_cards": [{ "name": "Back for Seconds", "gaps": ["Swallow:Replacement_Instead"] }],
    }))
    .expect("a payload from before gap_details deserializes");
    assert!(legacy.unsupported_cards[0].gap_details.is_empty());
    assert_eq!(legacy.unsupported_cards[0].copies, 1);
}

/// The summary-only hint path never builds coverage, so it is unchanged by the
/// new field; the same request without `summary_only` does build it.
#[test]
fn deck_compatibility_summary_only_still_skips_coverage() {
    let db = printed_pool(&["plains", "hinder"]);
    let mut request = DeckCompatibilityRequest {
        main_deck: vec!["Plains".to_string(), "Hinder".to_string()],
        selected_format: Some(SelectedFormat::Tag(GameFormat::Vintage)),
        ..Default::default()
    };
    let full = evaluate_deck_compatibility(&db, &request);
    let full = full.coverage.expect("full verdict reports coverage");
    assert!(
        !full.unsupported_cards.is_empty(),
        "reach: the same request builds coverage when not summary-only"
    );
    request.summary_only = true;
    assert!(evaluate_deck_compatibility(&db, &request)
        .coverage
        .is_none());
}

/// CR 905.2c + `DraftEffect::AdditionalPick`: Cogwork Librarian's draft clauses
/// are recognized by `draft_effect_from_oracle_text` and executed by the draft
/// reducer (`crates/draft-core/src/pick_pass.rs`), so its historical
/// `missing_effect` census row is retired and deck/draft coverage reports no
/// warning for it. Unimplemented draft-matters cards (Agent of Acquisitions)
/// keep their census rows and continue to report their unsupported clauses.
#[test]
fn cogwork_librarian_implemented_draft_clauses_produce_no_warning_while_unsupported_draft_card_stays_flagged(
) {
    use engine::database::mtgjson::{AtomicCard, AtomicIdentifiers, SetRelatedCards};
    use engine::parser::oracle::draft_effect_from_oracle_text;
    use engine::types::card::DraftEffect;

    const LIBRARIAN_KEY: &str = "cogwork librarian";
    const LIBRARIAN_ORACLE: &str = "Draft this card face up.\nAs you draft a card, you may draft an additional card from that booster pack. If you do, put this card into that booster pack.";
    const AGENT_KEY: &str = "agent of acquisitions";

    assert_eq!(
        draft_effect_from_oracle_text(LIBRARIAN_ORACLE),
        Some(DraftEffect::AdditionalPick),
        "Cogwork Librarian's draft clauses are recognized as the implemented AdditionalPick effect"
    );

    let committed = ConfirmedMisparses::committed();
    assert_eq!(
        committed.class_of(LIBRARIAN_KEY),
        None,
        "Cogwork Librarian's stale census row must be retired"
    );
    let agent_entry = committed
        .get(AGENT_KEY)
        .expect("Agent of Acquisitions' unimplemented draft clauses stay in the committed census");
    assert_eq!(agent_entry.class, MisparseClass::MissingEffect);

    let librarian_atomic = AtomicCard {
        name: "Cogwork Librarian".to_string(),
        mana_cost: Some("{4}".to_string()),
        colors: Vec::new(),
        color_identity: Vec::new(),
        power: Some("3".to_string()),
        toughness: Some("3".to_string()),
        loyalty: None,
        defense: None,
        text: Some(LIBRARIAN_ORACLE.to_string()),
        layout: "normal".to_string(),
        type_line: Some("Artifact Creature — Construct".to_string()),
        types: vec!["Artifact".to_string(), "Creature".to_string()],
        subtypes: vec!["Construct".to_string()],
        supertypes: Vec::new(),
        keywords: None,
        side: None,
        face_name: None,
        mana_value: 4.0,
        legalities: Default::default(),
        leadership_skills: None,
        printings: Vec::new(),
        rulings: Vec::new(),
        is_game_changer: false,
        identifiers: AtomicIdentifiers {
            scryfall_oracle_id: Some("ec0d964e-ca2c-4252-8551-cf1916576653".to_string()),
            scryfall_id: None,
        },
        foreign_data: Vec::new(),
        related_cards: SetRelatedCards::default(),
    };
    let mut librarian_face =
        engine::database::synthesis::build_oracle_face(&librarian_atomic, None);
    assert_eq!(
        committed
            .stamp_all(std::iter::once((LIBRARIAN_KEY, &mut librarian_face)))
            .marked,
        0
    );
    let librarian_value =
        serde_json::to_value(&librarian_face).expect("Cogwork Librarian face serializes");

    let raw: Map<String, Value> = [
        (LIBRARIAN_KEY.to_string(), librarian_value.clone()),
        (AGENT_KEY.to_string(), fixture()[AGENT_KEY].clone()),
    ]
    .into_iter()
    .collect();
    let db = database(&stamped_export(&raw, committed));
    let coverage = evaluate_deck_compatibility(
        &db,
        &DeckCompatibilityRequest {
            main_deck: vec![
                "Cogwork Librarian".to_string(),
                "Agent of Acquisitions".to_string(),
            ],
            ..Default::default()
        },
    )
    .coverage
    .expect("deck compatibility reports coverage");

    assert_eq!((coverage.total_unique, coverage.supported_unique), (2, 1));
    assert_eq!(coverage.unsupported_cards.len(), 1);
    let unsupported = &coverage.unsupported_cards[0];
    assert_eq!(unsupported.name, "Agent of Acquisitions");
    assert_eq!(unsupported.entry_names, ["Agent of Acquisitions"]);
    assert_eq!(unsupported.gaps, ["Misparse:missing_effect"]);
    assert_eq!(
        unsupported.gap_details[0].source_text.as_deref(),
        Some(agent_entry.clauses.join(" / ").as_str())
    );

    // Reach guard: stamping the retired row would have flagged Cogwork Librarian.
    let old = one_row(LIBRARIAN_KEY, MisparseClass::MissingEffect);
    let marked = stamped_export(
        &[(LIBRARIAN_KEY.to_string(), librarian_value)]
            .into_iter()
            .collect(),
        &old,
    );
    let before = report(&database(&marked));
    assert!(!before[LIBRARIAN_KEY].supported);
    assert_eq!(
        handlers(&before[LIBRARIAN_KEY]),
        ["Misparse:missing_effect"]
    );
}
