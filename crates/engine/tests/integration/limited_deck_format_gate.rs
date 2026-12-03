use engine::database::legality::legalities_to_export_map;
use engine::database::CardDatabase;
use engine::game::deck_loading::{momir_fixed_deck_names, PlayerDeckList};
use engine::game::deck_validation::{
    evaluate_deck_compatibility, evaluate_deck_format_gate, validate_name_deck_for_format_full,
    validate_player_deck_for_format, DeckCompatibilityRequest,
};
use engine::types::card::CardFace;
use engine::types::custom_format::CustomFormatDef;
use engine::types::format::{FormatConfig, GameFormat, SelectedFormat};
use engine::types::match_config::MatchType;
use serde_json::{json, Map, Value};

fn request(main_deck: Vec<String>, sideboard: Vec<String>) -> DeckCompatibilityRequest {
    DeckCompatibilityRequest {
        main_deck,
        sideboard,
        selected_format: Some(SelectedFormat::Tag(GameFormat::Limited)),
        selected_match_type: Some(MatchType::Bo1),
        player_count: 2,
        ..Default::default()
    }
}

fn forests(count: usize) -> Vec<String> {
    std::iter::repeat_n("Forest".to_string(), count).collect()
}

#[test]
fn limited_gate_full_summary_and_game_entry_accept_known_short_decks_and_refuse_bad_names() {
    let db = crate::support::shared_card_db().expect("curated card export is required");
    assert!(db.get_face_by_name("Forest").is_some());
    assert!(db.get_face_by_name("Contract from Below").is_some());

    let mut unknown_main = forests(19);
    unknown_main.push("Unknown Limited Probe".to_string());
    let mut ante_main = forests(19);
    ante_main.push("Contract from Below".to_string());
    let cases = [
        // Bare Limited's one-card acceptance is the pre-existing generic
        // size gap. Draft submission applies the session's configured floor.
        ("bare one", request(forests(1), vec![]), None),
        ("custom cube 20", request(forests(20), vec![]), None),
        ("known 39", request(forests(39), vec![]), None),
        ("default 40", request(forests(40), vec![]), None),
        (
            "unknown main",
            request(unknown_main, vec![]),
            Some("Unknown cards"),
        ),
        (
            "unknown sideboard",
            request(forests(20), vec!["Unknown Limited Probe".to_string()]),
            Some("Unknown cards"),
        ),
        ("ante main", request(ante_main, vec![]), Some("ante")),
        (
            "ante sideboard",
            request(forests(20), vec!["Contract from Below".to_string()]),
            Some("ante"),
        ),
    ];

    for (label, full_request, expected_reason) in cases {
        let gate = evaluate_deck_format_gate(db, &full_request);
        let full = evaluate_deck_compatibility(db, &full_request);
        let mut summary_request = full_request.clone();
        summary_request.summary_only = true;
        let summary = evaluate_deck_compatibility(db, &summary_request);
        let game_entry = validate_name_deck_for_format_full(
            db,
            &full_request.main_deck,
            &full_request.sideboard,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &FormatConfig::limited(),
            Some(MatchType::Bo1),
            2,
        );
        match expected_reason {
            None => {
                assert!(gate.compatible, "{label}: {:?}", gate.reasons);
                assert_eq!(full.selected_format_compatible, Some(true), "{label}");
                assert_eq!(summary.selected_format_compatible, Some(true), "{label}");
                assert!(summary.selected_format_reasons.is_empty(), "{label}");
                assert_eq!(game_entry, Ok(()), "{label}");
            }
            Some(reason) => {
                assert!(!gate.compatible, "{label}: gate must refuse");
                assert!(
                    gate.reasons.iter().any(|r| r.contains(reason)),
                    "{label}: {:?}",
                    gate.reasons
                );
                assert_eq!(full.selected_format_compatible, Some(false), "{label}");
                assert_eq!(summary.selected_format_compatible, Some(false), "{label}");
                assert!(
                    summary
                        .selected_format_reasons
                        .iter()
                        .any(|r| r.contains(reason)),
                    "{label}: {:?}",
                    summary.selected_format_reasons
                );
                assert!(game_entry.is_err(), "{label}: game entry must refuse");
                assert!(
                    game_entry.unwrap_err().iter().any(|r| r.contains(reason)),
                    "{label}: game entry must preserve {reason}"
                );
                if reason == "Unknown cards" {
                    assert_eq!(
                        summary.unknown_cards,
                        vec!["Unknown Limited Probe"],
                        "{label}"
                    );
                } else {
                    assert!(
                        gate.reasons
                            .iter()
                            .any(|r| r.contains("Contract from Below")),
                        "{label}: {:?}",
                        gate.reasons
                    );
                }
            }
        }
    }
}

#[test]
fn limited_gate_keeps_the_cross_format_ante_refusal() {
    let db = crate::support::shared_card_db().expect("curated card export is required");
    assert!(db.get_face_by_name("Contract from Below").is_some());
    let mut main_deck = forests(39);
    main_deck.push("Contract from Below".to_string());
    let gate = evaluate_deck_format_gate(db, &request(main_deck, vec![]));
    assert!(!gate.compatible);
    assert!(
        gate.reasons
            .iter()
            .any(|reason| reason.contains("Contract from Below") && reason.contains("ante")),
        "{:?}",
        gate.reasons
    );
}

const ATTRACTIONS: [&str; 10] = [
    "Balloon Stand",
    "Bounce Chamber",
    "Bumper Cars",
    "Clown Extruder",
    "Concession Stand",
    "Costume Shop",
    "Drop Tower",
    "Ferris Wheel",
    "Foam Weapons Kiosk",
    "Fortune Teller",
];
const CONTRAPTIONS: [&str; 15] = [
    "Accessories to Murder",
    "Applied Aeronautics",
    "Arms Depot",
    "Auto-Key",
    "Bee-Bee Gun",
    "Boomflinger",
    "Buzz Buggy",
    "Deadly Poison Sampler",
    "Dictation Quillograph",
    "Dispatch Dispensary",
    "Division Table",
    "Dogsnail Engine",
    "Dual Doomsuits",
    "Duplication Device",
    "Sap Sucker",
];
const SHEETS: [&str; 11] = [
    "Playable Delusionary Hydra",
    "Notorious Sliver War",
    "Demonic Tourist Laser",
    "Night Brushwagg Ringmaster",
    "Sassy Gremlin Blood",
    "Giant Mana Cake",
    "Weird Angel Flame",
    "Slimy Burrito Illusion",
    "Narrow-Minded Baloney Fireworks",
    "Sticky Kavu Daredevil",
    "Snazzy Aether Homunculus",
];
const ISAMARU: &str = "Isamaru, Hound of Konda";
const KERUGA: &str = "Keruga, the Macrosage";

fn names(raw: &[&str]) -> Vec<String> {
    raw.iter().map(|name| (*name).to_owned()).collect()
}

// Only construction characteristics enter these supplementary decisions.
// Every Attraction in ATTRACTIONS is Commander-legal; Centrifuge is acorn.
fn registration_db() -> CardDatabase {
    let ordinary = crate::support::shared_card_db().unwrap();
    let mut rows = Map::new();
    for name in [
        "Forest",
        "Plains",
        ISAMARU,
        "Jeweled Lotus",
        "Savannah Lions",
        "Snow-Covered Plains",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Mountain",
        "Snow-Covered Forest",
    ] {
        let mut row = serde_json::to_value(ordinary.get_face_by_name(name).unwrap()).unwrap();
        row["legalities"] = json!(legalities_to_export_map(
            ordinary.get_legalities(name).unwrap()
        ));
        rows.insert(name.to_lowercase(), row);
    }
    for (pool, subtype) in [
        (ATTRACTIONS.as_slice(), "Attraction"),
        (CONTRAPTIONS.as_slice(), "Contraption"),
        (["Centrifuge"].as_slice(), "Attraction"),
    ] {
        for &name in pool {
            let mut row = serde_json::to_value(CardFace::default()).unwrap();
            row["name"] = name.into();
            row["card_type"] =
                json!({"supertypes": [], "core_types": ["Artifact"], "subtypes": [subtype]});
            if ATTRACTIONS.contains(&name) {
                row["legalities"] = json!({"commander": "legal"});
            }
            if name == "Sap Sucker" {
                row["color_identity"] = json!(["Green"]);
            }
            rows.insert(name.to_lowercase(), row);
        }
    }
    let mut keruga = serde_json::to_value(CardFace::default()).unwrap();
    keruga["name"] = KERUGA.into();
    keruga["card_type"] = json!({"supertypes":["Legendary"], "core_types":["Creature"], "subtypes":["Dinosaur","Hippo"]});
    keruga["keywords"] = json!([{"Companion":{"type":"MinManaValue","data":3}}]);
    rows.insert(KERUGA.to_lowercase(), keruga);
    CardDatabase::from_json_str(&Value::Object(rows).to_string()).unwrap()
}

fn check_registration(
    db: &CardDatabase,
    deck: &PlayerDeckList,
    rules: &FormatConfig,
    expected: &[&str],
) {
    let mut request: DeckCompatibilityRequest =
        serde_json::from_value(serde_json::to_value(deck).unwrap()).unwrap();
    request.selected_format = Some(SelectedFormat::Resolved(Box::new(rules.clone())));
    request.player_count = 2;
    let check = |accepted: bool, reasons: &[String]| {
        assert_eq!(
            accepted,
            expected.is_empty(),
            "{}: {reasons:?}",
            rules.format
        );
        for &message in expected {
            assert!(
                reasons.iter().any(|reason| reason.contains(message)),
                "{message} in {reasons:?}"
            );
        }
    };
    let gate = evaluate_deck_format_gate(db, &request);
    check(gate.compatible, &gate.reasons);
    for summary in [false, true] {
        request.summary_only = summary;
        let result = evaluate_deck_compatibility(db, &request);
        check(
            result.selected_format_compatible.unwrap(),
            &result.selected_format_reasons,
        );
        let reference = match rules.format {
            GameFormat::Standard => Some(&result.standard),
            GameFormat::Commander => Some(&result.commander),
            _ => None,
        };
        if let Some(reference) = reference {
            if summary {
                assert_eq!(reference.compatible, expected.is_empty());
            } else {
                check(reference.compatible, &reference.reasons);
            }
        }
        assert!(
            result.unknown_cards.is_empty(),
            "supplementary cards stay outside ordinary coverage"
        );
    }
    let entry = validate_player_deck_for_format(db, deck.clone(), &[], rules, None, 2);
    check(entry.is_ok(), &entry.err().unwrap_or_default());
}

fn plain_deck(count: usize) -> PlayerDeckList {
    PlayerDeckList {
        main_deck: vec!["Plains".into(); count],
        ..Default::default()
    }
}

fn commander_deck(count: usize) -> PlayerDeckList {
    let mut deck = plain_deck(count - 1);
    deck.main_deck.push(ISAMARU.into());
    deck.commander.push(ISAMARU.into());
    deck
}

#[test]
fn format_legality_includes_supplementary_cards_and_ignores_sticker_sheets() {
    let db = registration_db();
    let mut request = DeckCompatibilityRequest {
        main_deck: names(&["Plains"]),
        sticker_sheets: names(&SHEETS),
        ..Default::default()
    };
    let legality = |request: &DeckCompatibilityRequest| {
        evaluate_deck_compatibility(&db, request).format_legality
    };
    assert_eq!(legality(&request)["standard"], "legal");
    request.attraction_deck = names(&ATTRACTIONS);
    let with_attractions = legality(&request);
    assert_eq!(with_attractions["standard"], "not_legal");
    assert_eq!(with_attractions["commander"], "legal");
    request.attraction_deck.clear();
    request.contraption_deck = names(&CONTRAPTIONS);
    assert_eq!(legality(&request)["standard"], "not_legal");
    request.main_deck.push("Jeweled Lotus".into());
    assert_eq!(legality(&request)["commander"], "banned");
}

#[test]
fn fixed_formats_refuse_each_supplementary_registration_and_preserve_card_reasons() {
    let db = registration_db();
    for (rules, base) in [
        (FormatConfig::dandan(), plain_deck(80)),
        (
            FormatConfig::momir(),
            PlayerDeckList {
                main_deck: momir_fixed_deck_names(),
                ..Default::default()
            },
        ),
    ] {
        check_registration(&db, &base, &rules, &[]);
        let refusal = "does not use Attraction decks, Contraption decks, or sticker sheets";
        for deck in [
            PlayerDeckList {
                attraction_deck: names(&ATTRACTIONS),
                ..base.clone()
            },
            PlayerDeckList {
                contraption_deck: names(&CONTRAPTIONS),
                ..base.clone()
            },
            PlayerDeckList {
                sticker_sheets: names(&SHEETS),
                ..base.clone()
            },
        ] {
            check_registration(&db, &deck, &rules, &[refusal]);
        }
        let malformed = PlayerDeckList {
            attraction_deck: vec!["Plains".into()],
            contraption_deck: vec!["Unknown Contraption".into()],
            sticker_sheets: vec!["Unknown sheet".into()],
            ..base
        };
        check_registration(
            &db,
            &malformed,
            &rules,
            &[
                refusal,
                "Attraction deck: Plains has the wrong subtype",
                "Contraption deck: unknown card Unknown Contraption",
                "Sticker sheets: unknown sheet Unknown sheet",
            ],
        );
    }
}

#[test]
fn constructed_registration_uses_each_section_identity_threshold_and_format_pool() {
    let db = registration_db();
    let rules = FormatConfig::freeform();
    let deck = PlayerDeckList {
        attraction_deck: names(&ATTRACTIONS),
        contraption_deck: names(&CONTRAPTIONS),
        sticker_sheets: names(&SHEETS[..10]),
        ..plain_deck(60)
    };
    check_registration(&db, &plain_deck(60), &rules, &[]);
    check_registration(&db, &deck, &rules, &[]);
    for (short, reason) in [
        (
            PlayerDeckList {
                attraction_deck: names(&ATTRACTIONS[..9]),
                ..deck.clone()
            },
            "Attraction deck requires at least 10",
        ),
        (
            PlayerDeckList {
                contraption_deck: names(&CONTRAPTIONS[..14]),
                ..deck.clone()
            },
            "Contraption deck requires at least 15",
        ),
        (
            PlayerDeckList {
                sticker_sheets: names(&SHEETS[..9]),
                ..deck.clone()
            },
            "at least 10 in constructed",
        ),
    ] {
        check_registration(&db, &short, &rules, &[reason]);
    }
    let mut short = deck.clone();
    short.attraction_deck.pop();
    short.contraption_deck.pop();
    short.sticker_sheets.pop();
    check_registration(
        &db,
        &short,
        &rules,
        &[
            "Attraction deck requires at least 10",
            "Contraption deck requires at least 15",
            "at least 10 in constructed",
        ],
    );
    for (slot, replacement, reason) in [
        (0, "BALLOON STAND", "Attraction deck: duplicate"),
        (0, "Arms Depot", "Attraction deck: Arms Depot"),
        (1, "Plains", "Contraption deck: Plains"),
        (1, "Unknown card", "Contraption deck: unknown"),
        (1, "ARMS DEPOT", "Contraption deck: duplicate"),
        (2, "PLAYABLE DELUSIONARY HYDRA", "Sticker sheets: duplicate"),
        (2, "Sticker sheet", "Sticker sheets: unknown"),
        (2, "Plains", "Sticker sheets: unknown"),
    ] {
        let mut bad = deck.clone();
        let section = [
            &mut bad.attraction_deck,
            &mut bad.contraption_deck,
            &mut bad.sticker_sheets,
        ];
        *section.into_iter().nth(slot).unwrap().last_mut().unwrap() = replacement.into();
        check_registration(&db, &bad, &rules, &[reason]);
    }

    let mut standard = PlayerDeckList {
        sticker_sheets: names(&SHEETS),
        ..plain_deck(60)
    };
    check_registration(&db, &standard, &FormatConfig::standard(), &[]);
    standard.main_deck.pop();
    check_registration(&db, &standard, &FormatConfig::standard(), &["60"]);
    for (a, c, reason) in [
        (
            names(&ATTRACTIONS),
            vec![],
            "Attraction deck: Balloon Stand",
        ),
        (vec![], names(&CONTRAPTIONS), "Contraption deck: Arms Depot"),
    ] {
        check_registration(
            &db,
            &PlayerDeckList {
                attraction_deck: a,
                contraption_deck: c,
                ..plain_deck(60)
            },
            &FormatConfig::standard(),
            &[reason],
        );
    }
    let mut copies = PlayerDeckList {
        sideboard: vec!["Savannah Lions".into(); 2],
        sticker_sheets: names(&SHEETS),
        ..plain_deck(60)
    };
    copies.main_deck[..2].fill("Savannah Lions".into());
    let custom =
        CustomFormatDef::from_lobby_config("Four copies".into(), &FormatConfig::standard())
            .unwrap();
    let copy_rules = FormatConfig::for_custom_rules(&custom.rules);
    check_registration(&db, &copies, &copy_rules, &[]);
    let mut req: DeckCompatibilityRequest =
        serde_json::from_value(serde_json::to_value(&copies).unwrap()).unwrap();
    req.selected_format = Some(SelectedFormat::Resolved(Box::new(copy_rules.clone())));
    assert_eq!(
        evaluate_deck_compatibility(&db, &req)
            .coverage
            .unwrap()
            .total_unique,
        2
    );
    copies.sideboard.push("Savannah Lions".into());
    check_registration(&db, &copies, &copy_rules, &["Savannah Lions"]);

    let mut commander = commander_deck(100);
    commander.attraction_deck = names(&ATTRACTIONS);
    check_registration(&db, &commander, &FormatConfig::commander(), &[]);
    commander.attraction_deck[0] = "Centrifuge".into();
    check_registration(
        &db,
        &commander,
        &FormatConfig::commander(),
        &["Attraction deck: Centrifuge"],
    );
    let mut tiny = commander_deck(50);
    check_registration(&db, &tiny, &FormatConfig::tiny_leaders(), &[]);
    tiny.attraction_deck = names(&ATTRACTIONS);
    check_registration(
        &db,
        &tiny,
        &FormatConfig::tiny_leaders(),
        &["Attraction deck: Clown Extruder"],
    );

    let mut custom =
        CustomFormatDef::from_lobby_config("Registered pool".into(), &FormatConfig::standard())
            .unwrap()
            .rules;
    check_registration(&db, &deck, &FormatConfig::for_custom_rules(&custom), &[]);
    custom.legality.banned.push("Clown Extruder".into());
    check_registration(
        &db,
        &deck,
        &FormatConfig::for_custom_rules(&custom),
        &["Attraction deck: Clown Extruder"],
    );
}

#[test]
fn limited_registration_admits_opened_duplicates_and_measures_only_main_cards_for_companion() {
    let db = registration_db();
    for (rules, base) in [
        (FormatConfig::limited(), plain_deck(40)),
        (FormatConfig::commander_draft(), commander_deck(60)),
    ] {
        let deck = PlayerDeckList {
            attraction_deck: vec!["Clown Extruder".into(); 3],
            contraption_deck: vec!["Arms Depot".into()],
            sticker_sheets: vec![SHEETS[0].into(); 3],
            ..base
        };
        check_registration(&db, &deck, &rules, &[]);
        let mut changed = deck.clone();
        changed.contraption_deck.push("Arms Depot".into());
        check_registration(&db, &changed, &rules, &[]);
        changed.attraction_deck.pop();
        check_registration(
            &db,
            &changed,
            &rules,
            &["Attraction deck requires at least 3"],
        );
        changed.attraction_deck.push("Clown Extruder".into());
        changed.sticker_sheets.push(SHEETS[1].into());
        check_registration(&db, &changed, &rules, &["at most 3"]);
        let mut misplaced = deck.clone();
        misplaced.attraction_deck[0] = SHEETS[0].into();
        check_registration(&db, &misplaced, &rules, &["Attraction deck: unknown"]);
    }
    let mut companion = PlayerDeckList {
        companion: vec![KERUGA.into()],
        attraction_deck: vec!["Clown Extruder".into(); 3],
        ..plain_deck(40)
    };
    check_registration(&db, &companion, &FormatConfig::limited(), &[]);
    companion.main_deck[0] = "Savannah Lions".into();
    check_registration(
        &db,
        &companion,
        &FormatConfig::limited(),
        &["not a legal companion"],
    );

    let mut white = commander_deck(100);
    white.contraption_deck = names(&CONTRAPTIONS);
    check_registration(&db, &white, &FormatConfig::freeform_commander(), &[]);
    white.main_deck[0] = "Forest".into();
    check_registration(
        &db,
        &white,
        &FormatConfig::freeform_commander(),
        &["Forest"],
    );
}
