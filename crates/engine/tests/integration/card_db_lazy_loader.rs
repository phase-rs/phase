//! The production lazy card-database loader (`CardDatabase::from_export_bytes`): faces stay
//! untyped until read, loads match the eager loader, and a refused export names its cause.

use std::collections::{BTreeMap, BTreeSet};

use engine::database::integration_fixture;
use engine::database::{CardDataLoadError, CardDatabase, CardSearchQuery};

const BOLT_ORACLE: &str = "Lightning Bolt deals 3 damage to any target.";

/// The committed fixture's records, keyed by export key.
fn fixture_records() -> serde_json::Map<String, serde_json::Value> {
    serde_json::from_str(&integration_fixture::json().expect("the fixture reads"))
        .expect("the fixture is a JSON object")
}

/// The fixture record for `key`, as JSON text.
fn record(records: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    serde_json::to_string(&records[key]).unwrap()
}

/// The fixture record for `key` with its first ability's effect replaced by one no engine
/// `Effect` deserializes: still valid JSON, but not a valid card record.
fn corrupted(records: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    let mut record = records[key].clone();
    record["abilities"][0]["effect"] = serde_json::json!({"type": "Unknown"});
    serde_json::to_string(&record).unwrap()
}

/// An export object text with `entries` in this order, duplicate keys kept. A `serde_json::Map`
/// would sort and deduplicate the keys, so the text is assembled directly.
fn export(entries: &[(&str, &str)]) -> String {
    let body: Vec<String> = entries
        .iter()
        .map(|(key, record)| format!("{}:{record}", serde_json::to_string(key).unwrap()))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn production(text: &str) -> Result<CardDatabase, CardDataLoadError> {
    CardDatabase::from_export_bytes(text.as_bytes().to_vec())
}

/// The key a refused load names; its message names it too.
fn record_error_key(result: Result<CardDatabase, CardDataLoadError>) -> String {
    let Err(error) = result else {
        panic!("expected a record error, the export loaded");
    };
    let message = error.to_string();
    let CardDataLoadError::Record { key, .. } = error else {
        panic!("expected a record error, got {message}");
    };
    assert!(message.contains(&key), "{message}");
    key
}

#[test]
fn production_load_types_no_face_until_one_is_read() {
    let records = fixture_records();
    assert!(records.len() > 1000);
    let db = CardDatabase::from_export_bytes(integration_fixture::json().unwrap().into_bytes())
        .expect("the production loader accepts the fixture");
    assert_eq!(db.card_count(), records.len());
    assert_eq!(db.typed_face_count(), 0);

    let bolt = db
        .get_face_by_name("Lightning Bolt")
        .expect("Lightning Bolt");
    assert_eq!(bolt.name, "Lightning Bolt");
    assert_eq!(bolt.oracle_text.as_deref(), Some(BOLT_ORACLE));
    assert_eq!(db.typed_face_count(), 1);

    let again = db.get_face_by_name("Lightning Bolt").unwrap();
    assert!(std::ptr::eq(bolt, again), "the typed face is cached");
    assert_eq!(db.typed_face_count(), 1);

    assert!(db.card_names().len() > 1000);
    assert_eq!(db.typed_face_count(), 1, "card names read headers only");
}

type Walk = (
    BTreeMap<String, serde_json::Value>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    serde_json::Value,
    serde_json::Value,
    Vec<String>,
);

fn walk(db: &CardDatabase) -> Walk {
    let faces: BTreeMap<String, serde_json::Value> = db
        .face_iter()
        .map(|(key, face)| (key.to_string(), serde_json::to_value(face).unwrap()))
        .collect();
    let scan: Vec<String> = db
        .face_iter_in_scan_order()
        .map(|(key, _)| key.to_string())
        .collect();
    let mut subtypes: Vec<String> = db.valid_subtypes().iter().cloned().collect();
    subtypes.sort();
    let search = serde_json::to_value(db.search(&CardSearchQuery {
        limit: Some(usize::MAX),
        ..Default::default()
    }))
    .unwrap();
    let all: BTreeSet<String> = faces.keys().cloned().collect();
    let subset: serde_json::Value = serde_json::from_str(&db.export_subset_json(&all)).unwrap();
    let mut errors = db.export_integrity_errors();
    errors.sort();
    (
        faces,
        scan,
        db.card_names(),
        db.creature_type_vocabulary().to_vec(),
        subtypes,
        search,
        subset,
        errors,
    )
}

#[test]
fn every_loader_yields_the_same_database() {
    let eager = CardDatabase::from_integration_fixture().unwrap();
    let first_read = CardDatabase::from_integration_fixture_typing_faces_on_read().unwrap();
    let cached = CardDatabase::from_integration_fixture_cached().unwrap();
    let production =
        CardDatabase::from_export_bytes(integration_fixture::json().unwrap().into_bytes()).unwrap();
    for (label, db) in [
        ("first-read", &first_read),
        ("cached", &cached),
        ("production", &production),
    ] {
        assert_eq!(db.typed_face_count(), 0, "{label}");
    }

    let expected = walk(&eager);
    let (faces, _, _, vocabulary, subtypes, search, subset, _) = &expected;
    assert!(faces.len() > 1000);
    assert!(search["total"].as_u64().unwrap() > 1000);
    assert!(!vocabulary.is_empty());
    assert!(!subtypes.is_empty());
    assert!(
        subset
            .as_object()
            .unwrap()
            .values()
            .any(|record| record["rulings"]
                .as_array()
                .is_some_and(|rulings| !rulings.is_empty())),
        "the subset export carries rulings"
    );

    for (label, db) in [
        ("first-read", &first_read),
        ("cached", &cached),
        ("production", &production),
    ] {
        assert!(
            walk(db) == expected,
            "{label}: walk differs from the eager load"
        );
    }
}

#[test]
fn a_schema_invalid_record_fails_the_load_naming_its_key() {
    let records = fixture_records();
    let bolt = record(&records, "lightning bolt");
    let bad_worship = corrupted(&records, "words of worship");
    let bad_wind = corrupted(&records, "words of wind");

    // Positive guard: the export without the corrupted record loads.
    let intact = export(&[("lightning bolt", &bolt)]);
    assert_eq!(production(&intact).unwrap().card_count(), 1);

    let one_bad = export(&[
        ("lightning bolt", &bolt),
        ("words of worship", &bad_worship),
    ]);
    let two_bad = export(&[
        ("words of worship", &bad_worship),
        ("words of wind", &bad_wind),
    ]);
    let two_bad_reversed = export(&[
        ("words of wind", &bad_wind),
        ("words of worship", &bad_worship),
    ]);
    let not_an_object = export(&[("lightning bolt", "5")]);

    assert_eq!(record_error_key(production(&one_bad)), "words of worship");
    assert_eq!(record_error_key(production(&two_bad)), "words of worship");
    assert_eq!(
        record_error_key(production(&two_bad_reversed)),
        "words of wind"
    );
    assert_eq!(
        record_error_key(production(&not_an_object)),
        "lightning bolt"
    );

    for export in [&one_bad, &two_bad, &two_bad_reversed] {
        // The corrupted records are valid JSON: the first-read loader defers them.
        CardDatabase::from_export_reader_typing_faces_on_read(export.as_bytes())
            .expect("the first-read loader reads only headers at load");
    }
    for export in [&one_bad, &two_bad, &two_bad_reversed, &not_an_object] {
        assert!(
            CardDatabase::from_json_str(export).is_err(),
            "the eager loader also refuses {export}"
        );
    }
}

#[test]
fn a_duplicate_key_takes_its_last_record_and_validates_every_one() {
    let records = fixture_records();
    let bolt = record(&records, "lightning bolt");
    let wind = record(&records, "words of wind");
    let worship = record(&records, "words of worship");
    let bad_worship = corrupted(&records, "words of worship");

    for (entries, last) in [
        (
            [("lightning bolt", &wind), ("lightning bolt", &bolt)],
            "Lightning Bolt",
        ),
        (
            [("lightning bolt", &bolt), ("lightning bolt", &wind)],
            "Words of Wind",
        ),
    ] {
        let entries = entries.map(|(key, record)| (key, record.as_str()));
        let text = export(&entries);
        let eager = CardDatabase::from_json_str(&text).unwrap();
        let lazy = production(&text).unwrap();
        for db in [&eager, &lazy] {
            assert_eq!(db.card_count(), 1);
            assert_eq!(db.get_face_by_name("lightning bolt").unwrap().name, last);
        }
    }

    let invalid_first = export(&[
        ("words of worship", &bad_worship),
        ("words of worship", &worship),
    ]);
    assert_eq!(
        record_error_key(production(&invalid_first)),
        "words of worship"
    );
    assert!(CardDatabase::from_json_str(&invalid_first).is_err());
}

#[test]
fn non_utf8_input_fails_with_its_own_error() {
    let records = fixture_records();
    let text = export(&[("lightning bolt", &record(&records, "lightning bolt"))]);
    let k = text
        .find("deals 3 damage")
        .expect("the record holds the Oracle text");

    // Positive guard: the same bytes without the inserted byte load.
    assert_eq!(production(&text).unwrap().card_count(), 1);

    let mut bytes = text.into_bytes();
    bytes.insert(k, 0xFF);
    match CardDatabase::from_export_bytes(bytes) {
        Err(CardDataLoadError::NotUtf8(error)) => assert_eq!(error.valid_up_to(), k),
        Err(other) => panic!("expected a UTF-8 error, got {other}"),
        Ok(_) => panic!("expected a UTF-8 error, the export loaded"),
    }
}

#[test]
fn a_document_that_is_not_an_object_of_records_fails_with_its_own_error() {
    // Positive guard: the empty object loads through both loaders.
    assert_eq!(production("{}").unwrap().card_count(), 0);
    assert_eq!(CardDatabase::from_json_str("{}").unwrap().card_count(), 0);

    for text in [
        "[]",
        "\"lightning bolt\"",
        "5",
        "null",
        "",
        "{\"lightning bolt\":",
    ] {
        match production(text) {
            Err(CardDataLoadError::NotAnObjectOfRecords(_)) => {}
            Err(other) => panic!("{text:?}: expected a document error, got {other}"),
            Ok(_) => panic!("{text:?}: expected a document error, the export loaded"),
        }
        assert!(CardDatabase::from_json_str(text).is_err(), "{text:?}");
    }
}
