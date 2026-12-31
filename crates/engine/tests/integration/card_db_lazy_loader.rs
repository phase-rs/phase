//! The production lazy card-database loader (`CardDatabase::from_export_bytes`): faces stay
//! untyped until read, loads match the eager loader, and a refused export names its cause.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use engine::database::integration_fixture;
use engine::database::{CardDataLoadError, CardDatabase, CardSearchQuery};
use engine::game::coverage::{card_face_coverage_with_subtypes, default_valid_subtypes};
use engine::game::deck_loading::{default_scheme_deck_entries, momir_emblem_ability};
use engine::game::effects::create_token_copy_from_pool::{face_is_eligible, resolve};
use engine::game::install_card_db;
use engine::game::scenario::GameRunner;
use engine::game::zones::create_object;
use engine::types::ability::{
    CardSelectionMode, Comparator, Effect, QuantityExpr, ResolvedAbility, TargetFilter, TypeFilter,
    TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, PayCostKind, RandomDraw, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use rand::Rng;
use serde_json::json;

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
        db.card_names().to_vec(),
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
    let (faces, _, _, _, subtypes, search, subset, _) = &expected;
    assert!(faces.len() > 1000);
    assert!(search["total"].as_u64().unwrap() > 1000);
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

const P0: PlayerId = PlayerId(0);

/// The committed fixture through the production (lazy) loader.
fn lazy_fixture() -> CardDatabase {
    CardDatabase::from_export_bytes(integration_fixture::json().unwrap().into_bytes()).unwrap()
}

fn query(value: serde_json::Value) -> CardSearchQuery {
    serde_json::from_value(value).expect("a valid search query")
}

fn result_names(results: &serde_json::Value) -> Vec<&str> {
    results["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["name"].as_str().unwrap())
        .collect()
}

/// Deck-builder search reads face headers: on a lazily loaded database it types no face, and
/// every result equals the eager load's. Fire // Ice is read off the stack as one card
/// (CR 202.3d + CR 709.4b, CR 903.4).
#[test]
fn deck_builder_search_types_no_face() {
    let db = lazy_fixture();
    let eager = CardDatabase::from_integration_fixture().unwrap();
    let battery = [
        json!({ "limit": usize::MAX }),
        json!({ "text": "fire ice" }),
        json!({ "text": "fire", "colors": ["U"] }),
        json!({ "text": "fire", "cmc_max": 2 }),
        json!({ "type_line": "dragon", "colors": ["R"], "cmc_max": 8 }),
        json!({ "legal_format": "modern", "sets": ["M11"], "text": "bolt" }),
    ];
    let lazy_results: Vec<serde_json::Value> = battery
        .iter()
        .map(|value| serde_json::to_value(db.search(&query(value.clone()))).unwrap())
        .collect();
    assert_eq!(db.typed_face_count(), 0, "search reads headers only");

    for (value, lazy) in battery.iter().zip(&lazy_results) {
        let expected = serde_json::to_value(eager.search(&query(value.clone()))).unwrap();
        assert!(*lazy == expected, "{value}: differs from the eager load");
    }

    let [all, fire_ice, blue_fire, cheap_fire, dragons, bolts] = &lazy_results[..] else {
        unreachable!("six queries");
    };
    assert!(all["total"].as_u64().unwrap() > 1000);
    assert!(dragons["total"].as_u64().unwrap() > 0);
    assert!(bolts["total"].as_u64().unwrap() > 0);

    // One result per oracle id: Fire // Ice appears once, as its front half.
    let fire: Vec<&serde_json::Value> = fire_ice["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|result| result["name"] == "Fire")
        .collect();
    assert_eq!(fire.len(), 1);
    assert!(!result_names(fire_ice).contains(&"Ice"));
    assert_eq!(fire[0]["mana_value"], 4, "{{1}}{{R}} + {{1}}{{U}}");
    assert_eq!(fire[0]["color_identity"], json!(["U", "R"]));
    assert!(
        result_names(blue_fire).contains(&"Fire"),
        "Fire is blue off the stack (Ice's half)"
    );
    assert!(
        !result_names(cheap_fire).contains(&"Fire"),
        "Fire // Ice has mana value 4, over the bound of 2"
    );

    // Positive control: a typed read moves the counter.
    db.get_face_by_name("Lightning Bolt").unwrap();
    assert_eq!(db.typed_face_count(), 1);
}

/// CR 205.3: The subtype lexicon reads face headers and unions them with
/// `default_valid_subtypes()`: it types no face and equals the typed walk's
/// subtypes unioned with the canonical CR 205.3 vocabulary.
#[test]
fn the_subtype_lexicon_types_no_face() {
    let db = lazy_fixture();
    let lexicon = db.valid_subtypes().clone();
    assert_eq!(db.typed_face_count(), 0, "the lexicon reads headers only");
    assert!(lexicon.len() > 100);
    assert!(lexicon.contains("Dragon") && lexicon.contains("Forest"));
    // CR 205.3m creature types and CR 205.3g artifact types from default_valid_subtypes().
    assert!(
        lexicon.contains("Blinkmoth")
            && lexicon.contains("Llama")
            && lexicon.contains("Balloon")
            && lexicon.contains("Blood")
            && lexicon.contains("Gold")
    );
    // CR 205.3n planar subtype from fixture face headers, absent from default_valid_subtypes().
    assert!(lexicon.contains("Dominaria") && !default_valid_subtypes().contains("Dominaria"));

    // Positive control: a typed read moves the counter.
    db.get_face_by_name("Lightning Bolt").unwrap();
    assert_eq!(db.typed_face_count(), 1);

    let typed_only: HashSet<String> = db
        .face_iter()
        .flat_map(|(_, face)| face.card_type.subtypes.iter().cloned())
        .collect();
    assert!(
        !typed_only.contains("Blinkmoth"),
        "reach guard: no fixture face prints Blinkmoth on its type line"
    );
    let expected: HashSet<String> = typed_only
        .into_iter()
        .chain(default_valid_subtypes().iter().cloned())
        .collect();
    assert_eq!(
        lexicon, expected,
        "the lexicon equals the typed walk's subtypes unioned with default_valid_subtypes()"
    );
}

/// CR 904.3: the default scheme deck filters on headers, typing only Scheme faces, and
/// chooses the same twenty supported Schemes the typed scan chose.
#[test]
fn the_default_scheme_deck_types_only_scheme_faces() {
    let db = lazy_fixture();
    let deck = default_scheme_deck_entries(&db);
    let typed = db.typed_face_count();

    let schemes = db
        .face_iter()
        .filter(|(_, face)| face.card_type.core_types.contains(&CoreType::Scheme))
        .count();
    assert_eq!(typed, schemes, "only the Scheme faces were typed");
    assert!(schemes > 20 && schemes < db.card_count() / 10, "{schemes}");

    let mut reference: Vec<_> = db
        .face_iter()
        .map(|(_, face)| face)
        .filter(|face| face.card_type.core_types.contains(&CoreType::Scheme))
        .filter(|face| card_face_coverage_with_subtypes(face, db.valid_subtypes()).is_supported())
        .cloned()
        .collect();
    assert!(
        schemes > reference.len(),
        "an unsupported Scheme reaches the coverage filter"
    );
    reference.sort_by(|a, b| a.name.cmp(&b.name));
    reference.truncate(20);

    assert_eq!(deck.len(), 20);
    assert!(deck.iter().all(
        |entry| entry.count == 1 && entry.card.card_type.core_types.contains(&CoreType::Scheme)
    ));
    assert!(
        deck.iter().map(|entry| &entry.card).eq(reference.iter()),
        "the scheme deck equals the typed scan's"
    );
}

/// A Momir's Madness game on `db`, at P0's precombat main with priority, holding the Momir
/// emblem.
fn momir_game(db: &Arc<CardDatabase>, seed: u64) -> (GameState, ObjectId) {
    let mut state = GameState::new(FormatConfig::momir(), 2, seed);
    state.phase = Phase::PreCombatMain;
    state.turn_number = 2;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    install_card_db(&mut state, Arc::clone(db));
    let emblem = engine::game::effects::create_emblem::grant_emblem(
        &mut state,
        P0,
        Vec::new(),
        Vec::new(),
        vec![momir_emblem_ability()],
    );
    (state, emblem)
}

/// The typed reference pool: names of every face `face_is_eligible` admits at mana value `x`,
/// in scan order. Types the whole corpus.
fn typed_pool(db: &CardDatabase, x: i32, filter: &TargetFilter) -> Vec<String> {
    db.faces_in_scan_order()
        .filter(|face| face_is_eligible(face, Comparator::EQ, x, filter))
        .map(|face| face.name.clone())
        .collect()
}

fn pool_effect(x: i32, filter: TargetFilter) -> Effect {
    Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: filter,
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Fixed { value: x },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    }
}

fn subtype(name: &str) -> TargetFilter {
    TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype(name.to_string())))
}

fn token_names(state: &GameState) -> Vec<String> {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.is_token)
        .map(|object| object.name.clone())
        .collect()
}

/// Activate the Momir emblem with X = `x`, discarding `discard`, and resolve it, as
/// `momir_basic_emblem.rs::activate_emblem` does.
fn activate_momir(state: GameState, emblem: ObjectId, x: u32, discard: ObjectId) -> GameRunner {
    let mut runner = GameRunner::from_state(state);
    runner
        .act(GameAction::ActivateAbility {
            source_id: emblem,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the Momir emblem is accepted");
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => {
                runner.act(GameAction::ChooseX { value: x }).unwrap();
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![discard],
                    })
                    .unwrap();
            }
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected WaitingFor during activation: {other:?}"),
        }
    }
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    runner
}

/// Whether the card a face belongs to has more than one face.
fn is_multi_face(db: &CardDatabase, name: &str) -> bool {
    let oracle_id = db
        .get_face_by_name(name)
        .and_then(|face| face.scryfall_oracle_id.clone());
    !matches!(
        oracle_id.and_then(|oid| db.get_layout_kind(&oid)),
        None | Some(LayoutKind::Single)
    )
}

/// Momir Vig, Simic Visionary Avatar: "{X}, Discard a card: Create a token that's a copy of a
/// creature card with mana value X chosen at random." On a lazily loaded database one
/// activation types only the card it copies, makes one random draw, and copies the card the
/// typed scan copies from the same RNG.
#[test]
fn momir_types_only_the_card_it_copies_and_draws_as_the_typed_scan_does() {
    let db = Arc::new(lazy_fixture());
    let (mut state, emblem) = momir_game(&db, 7);
    for _ in 0..8 {
        state.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let discard = create_object(
        &mut state,
        CardId(999),
        P0,
        "Plains".to_string(),
        Zone::Hand,
    );
    let before_rng = state.rng.clone();
    let typed_before = db.typed_face_count();

    let runner = activate_momir(state, emblem, 8, discard);
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert_eq!(
        db.typed_face_count(),
        typed_before + 1,
        "only the copied card was typed"
    );
    assert_eq!(state.rng.outcome_draws(), before_rng.outcome_draws() + 1);

    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.is_token)
        .collect();
    assert_eq!(tokens.len(), 1);
    assert!(tokens[0]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_eq!(tokens[0].mana_cost.mana_value(), 8);

    let pool = typed_pool(&db, 8, &TargetFilter::Any);
    assert!(pool.len() > 1, "the draw has a choice");
    assert!(
        pool.iter().all(|name| !is_multi_face(&db, name)),
        "no multi-face card is in the X = 8 pool"
    );
    let mut reference = before_rng.clone();
    let index = reference
        .draw(RandomDraw::Outcome)
        .random_range(0..pool.len());
    assert_eq!(token_names(state), vec![pool[index].clone()]);
    assert_eq!(state.rng.get_word_pos(), reference.get_word_pos());
}

/// Momir pool edges at the resolver: a type filter that reads the face types only the
/// header-eligible candidates; an empty pool draws nothing and types nothing.
#[test]
fn momir_pool_filters_and_empty_pools_on_a_lazy_database() {
    let resolve_on = |db: &Arc<CardDatabase>, x: i32, filter: TargetFilter| {
        let (mut state, emblem) = momir_game(db, 7);
        let before_rng = state.rng.clone();
        let ability = ResolvedAbility::new(pool_effect(x, filter), vec![], emblem, P0);
        resolve(&mut state, &ability, &mut Vec::new()).expect("the pool copy resolves");
        (state, before_rng)
    };

    // (a) A type filter that matches: only the header-eligible candidates are typed.
    let db = Arc::new(lazy_fixture());
    let dragon = subtype("Dragon");
    let (state, before_rng) = resolve_on(&db, 8, dragon.clone());
    let typed = db.typed_face_count();
    assert_eq!(state.rng.outcome_draws(), before_rng.outcome_draws() + 1);
    let header_eligible = typed_pool(&db, 8, &TargetFilter::Any).len();
    assert_eq!(typed, header_eligible, "the filter typed each candidate");
    let dragons = typed_pool(&db, 8, &dragon);
    assert!(dragons.len() > 1, "the draw has a choice");
    let mut reference = before_rng.clone();
    let index = reference
        .draw(RandomDraw::Outcome)
        .random_range(0..dragons.len());
    assert_eq!(token_names(&state), vec![dragons[index].clone()]);
    assert_eq!(state.rng.get_word_pos(), reference.get_word_pos());

    // (b) A type filter that matches nothing: no draw, every candidate typed.
    let db = Arc::new(lazy_fixture());
    let goblin = subtype("Goblin");
    let (state, before_rng) = resolve_on(&db, 8, goblin.clone());
    let typed = db.typed_face_count();
    assert!(token_names(&state).is_empty());
    assert_eq!(state.rng.outcome_draws(), before_rng.outcome_draws());
    let header_eligible = typed_pool(&db, 8, &TargetFilter::Any).len();
    assert!(header_eligible > 0, "the empty pool is the filter's");
    assert!(typed_pool(&db, 8, &goblin).is_empty());
    assert_eq!(typed, header_eligible, "the filter typed each candidate");

    // (c) An empty pool: no draw, no face typed.
    let db = Arc::new(lazy_fixture());
    let (state, before_rng) = resolve_on(&db, 14, TargetFilter::Any);
    let typed = db.typed_face_count();
    assert!(token_names(&state).is_empty());
    assert_eq!(state.rng.outcome_draws(), before_rng.outcome_draws());
    assert_eq!(typed, 0, "an empty pool types nothing");
    assert!(typed_pool(&db, 14, &TargetFilter::Any).is_empty());
}
