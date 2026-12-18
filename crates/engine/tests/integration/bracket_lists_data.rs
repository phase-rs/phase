use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use engine::database::{BracketCardClass, BracketLists};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load_lists() -> BracketLists {
    BracketLists::from_json_path(&repository_root().join("data/bracket_lists.json"))
        .expect("tracked bracket list data must parse")
}

fn date_is_shaped(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
}

#[test]
fn data_file_parses_under_the_new_schema() {
    assert_eq!(load_lists().version, "2026-12-14-wotc");
}

#[test]
fn every_list_has_its_own_dated_source() {
    let lists = load_lists();
    for class in BracketCardClass::ALL {
        let source = &lists
            .get(class)
            .expect("all seven classes must exist")
            .source;
        assert!(!source.url.is_empty(), "{class:?} source URL");
        assert!(date_is_shaped(&source.published), "{class:?} published");
        assert!(date_is_shaped(&source.retrieved), "{class:?} retrieved");
    }
}

/// The archived copies live in the git-ignored `docs/bracket-sources/`
/// (WotC's text is not redistributed), so the tracked data names each one and a
/// checkout that ran `./scripts/fetch-bracket-sources.sh` must hold every one.
#[test]
fn every_wotc_source_has_a_readable_local_copy() {
    let root = repository_root();
    let archive = root.join("docs/bracket-sources");
    let archived = archive.is_dir();
    if !archived {
        eprintln!(
            "skipping the archive check: {} is missing; run ./scripts/fetch-bracket-sources.sh to validate the local copies",
            archive.display()
        );
    }
    // The fetch script writes `docs/bracket-sources/<slug>.txt` for every slug in
    // the tracked source manifest, so each local copy must name one of those.
    let manifest: serde_json::Value = serde_json::from_reader(
        std::fs::File::open(root.join("data/bracket_sources.json"))
            .expect("tracked bracket source manifest should open"),
    )
    .expect("tracked bracket source manifest should parse");
    let fetched: BTreeSet<String> = manifest["sources"]
        .as_array()
        .expect("the manifest lists its sources")
        .iter()
        .map(|source| {
            let slug = source["slug"].as_str().expect("every source has a slug");
            format!("docs/bracket-sources/{slug}.txt")
        })
        .collect();
    let lists = load_lists();
    for class in BracketCardClass::ALL {
        let source = &lists
            .get(class)
            .expect("all seven classes must exist")
            .source;
        match class {
            BracketCardClass::ExtraCombats => assert!(source.local_copy.is_none()),
            BracketCardClass::GameChangers
            | BracketCardClass::PermanentFastMana
            | BracketCardClass::MassLandSweepers
            | BracketCardClass::MassManaDenial
            | BracketCardClass::ExtraTurns
            | BracketCardClass::EfficientTutors => {
                let path = source
                    .local_copy
                    .as_deref()
                    .expect("WotC sources must have an archived local copy");
                assert!(
                    fetched.contains(path),
                    "{class:?} local copy {path} is not a file the fetch script writes"
                );
                if archived {
                    assert!(root.join(path).exists(), "missing local copy {path}");
                }
            }
        }
    }
}

#[test]
fn every_curated_name_resolves_in_the_full_card_export() {
    // The committed integration fixture contains only some of the curated
    // names, so this contract reads the whole export through the shared,
    // cached loader.
    let Some(export) = crate::support::shared_card_export_json() else {
        return;
    };
    let export_names: BTreeSet<String> = export.keys().map(|name| name.to_lowercase()).collect();
    let lists = load_lists();
    let curated_names: Vec<&str> = lists.all_names().collect();
    assert_eq!(curated_names.len(), 98, "curated-name census changed");

    // Curated MDFCs use their front-face card identity. Thus Tergrid resolves
    // against the export's lowercased front-face key; its Lantern face may also
    // be present, but is not a second curated card.
    let unresolved: Vec<&str> = curated_names
        .into_iter()
        .filter(|name| !export_names.contains(*name))
        .collect();
    assert!(
        unresolved.is_empty(),
        "curated bracket-list names missing from the card export: {unresolved:#?}"
    );
}

#[test]
fn correction_a_extra_combats_are_not_extra_turns() {
    let lists = load_lists();
    let combat_names = BTreeSet::from(["aggravated assault", "hellkite charger", "savage beating"]);
    let turns = &lists.get(BracketCardClass::ExtraTurns).unwrap().names;
    let combats = &lists.get(BracketCardClass::ExtraCombats).unwrap().names;
    assert_eq!(turns.len(), 11);
    assert!(combat_names.iter().all(|name| !turns.contains(*name)));
    assert_eq!(
        combats.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        combat_names
    );
    assert!(lists.signals_for("Aggravated Assault").is_clean());
}

#[test]
fn correction_b_sunder_is_a_sweeper_and_the_mana_class_exists() {
    let lists = load_lists();
    let sweepers = &lists.get(BracketCardClass::MassLandSweepers).unwrap().names;
    let denial = &lists.get(BracketCardClass::MassManaDenial).unwrap().names;
    assert_eq!(sweepers.len(), 10);
    assert!(sweepers.contains("sunder"));
    assert_eq!(denial.len(), 10);
    assert!(!denial.contains("sunder"));
    for name in ["winter orb", "blood moon", "stasis"] {
        assert!(denial.contains(name));
    }
}

#[test]
fn correction_b_records_its_own_incompleteness() {
    let lists = load_lists();
    let note = lists
        .get(BracketCardClass::MassManaDenial)
        .unwrap()
        .note
        .as_deref()
        .expect("mass mana denial needs an incompleteness note");
    assert!(note.contains("derivation did not converge"));
}

#[test]
fn correction_c_tutors_are_superseded() {
    let lists = load_lists();
    let superseded = lists
        .get(BracketCardClass::EfficientTutors)
        .unwrap()
        .superseded_by
        .as_ref()
        .expect("tutor guidance must be marked superseded");
    assert_eq!(superseded.published, "2025-10-21");
}

#[test]
fn correction_c_records_the_game_changer_overlap() {
    let lists = load_lists();
    assert_eq!(
        lists.overlap(
            BracketCardClass::GameChangers,
            BracketCardClass::EfficientTutors
        ),
        BTreeSet::from([
            "demonic consultation",
            "demonic tutor",
            "enlightened tutor",
            "imperial seal",
            "mystical tutor",
            "tainted pact",
            "vampiric tutor",
            "worldly tutor",
        ])
    );
}

/// The Game Changers list published 2026-12-14, lowercased, in the format
/// page's category order: Disruption, Tutors, Resource Advantage, Permanent
/// Fast Mana, Combo Pieces.
const OFFICIAL_GAME_CHANGERS: [&str; 59] = [
    "drannith magistrate",
    "farewell",
    "humility",
    "teferi's protection",
    "cyclonic rift",
    "fierce guardianship",
    "force of will",
    "narset, parter of veils",
    "braids, cabal minion",
    "opposition agent",
    "orcish bowmasters",
    "tergrid, god of fright",
    "aura shards",
    "grand arbiter augustin iv",
    "notion thief",
    "glacial chasm",
    "the tabernacle at pendrell vale",
    "enlightened tutor",
    "gifts ungiven",
    "intuition",
    "mystical tutor",
    "demonic consultation",
    "demonic tutor",
    "entomb",
    "imperial seal",
    "tainted pact",
    "vampiric tutor",
    "gamble",
    "crop rotation",
    "natural order",
    "survival of the fittest",
    "worldly tutor",
    "smothering tithe",
    "mana drain",
    "rhystic study",
    "bolas's citadel",
    "griselbrand",
    "necropotence",
    "jeska's will",
    "seedborn muse",
    "sylvan primordial",
    "field of the dead",
    "the one ring",
    "serra's sanctum",
    "gaea's cradle",
    "ancient tomb",
    "chrome mox",
    "gemstone caverns",
    "grim monolith",
    "lion's eye diamond",
    "mana vault",
    "mishra's workshop",
    "mox amber",
    "mox diamond",
    "mox opal",
    "displacer kitten",
    "thassa's oracle",
    "ad nauseam",
    "underworld breach",
];

/// The Permanent Fast Mana category of the 2026-12-14 Game Changers list.
const OFFICIAL_PERMANENT_FAST_MANA: [&str; 12] = [
    "serra's sanctum",
    "gaea's cradle",
    "ancient tomb",
    "chrome mox",
    "gemstone caverns",
    "grim monolith",
    "lion's eye diamond",
    "mana vault",
    "mishra's workshop",
    "mox amber",
    "mox diamond",
    "mox opal",
];

#[test]
fn game_changers_list_is_the_verified_59() {
    let lists = load_lists();
    let list = lists.get(BracketCardClass::GameChangers).unwrap();
    assert_eq!(list.source.published, "2026-12-14");
    let names: BTreeSet<&str> = list.names.iter().map(String::as_str).collect();
    assert_eq!(names, BTreeSet::from(OFFICIAL_GAME_CHANGERS));
    for removed in [
        "biorhythm",
        "coalition victory",
        "consecrated sphinx",
        "panoptic mirror",
    ] {
        assert!(!names.contains(removed), "{removed} came off on 2026-12-14");
    }
    assert!(!names.contains("tergrid, god of fright // tergrid's lantern"));
}

#[test]
fn permanent_fast_mana_list_is_the_verified_12_and_a_subset_of_game_changers() {
    let lists = load_lists();
    let list = lists.get(BracketCardClass::PermanentFastMana).unwrap();
    assert_eq!(list.source.published, "2026-12-14");
    let names: BTreeSet<&str> = list.names.iter().map(String::as_str).collect();
    let official = BTreeSet::from(OFFICIAL_PERMANENT_FAST_MANA);
    assert_eq!(names, official);
    assert_eq!(
        lists.overlap(
            BracketCardClass::GameChangers,
            BracketCardClass::PermanentFastMana
        ),
        official
    );

    let game_changers = &lists.get(BracketCardClass::GameChangers).unwrap().names;
    assert!(names.contains("mox diamond") && game_changers.contains("mox diamond"));
    // WotC: "Sol Ring is not a Game Changer and is not counted as Permanent Fast Mana."
    assert!(!names.contains("sol ring") && !game_changers.contains("sol ring"));
    assert!(game_changers.contains("griselbrand") && !names.contains("griselbrand"));
}

#[test]
fn tracked_lists_classify_real_cards_under_the_2026_12_14_update() {
    let lists = load_lists();

    let mox_diamond = lists.signals_for("Mox Diamond");
    assert!(mox_diamond.game_changer && mox_diamond.permanent_fast_mana);
    let gemstone_caverns = lists.signals_for("Gemstone Caverns");
    assert!(gemstone_caverns.game_changer && gemstone_caverns.permanent_fast_mana);
    let ancient_tomb = lists.signals_for("Ancient Tomb");
    assert!(ancient_tomb.game_changer && ancient_tomb.permanent_fast_mana);

    let griselbrand = lists.signals_for("Griselbrand");
    assert!(griselbrand.game_changer && !griselbrand.permanent_fast_mana);
    let consultation = lists.signals_for("Demonic Consultation");
    assert!(
        consultation.game_changer
            && consultation.efficient_tutor
            && !consultation.permanent_fast_mana
    );

    assert!(lists.signals_for("Consecrated Sphinx").is_clean());
    assert!(lists.signals_for("Biorhythm").is_clean());
    assert!(lists.signals_for("Sol Ring").is_clean());
    assert!(lists.classes_for("Sol Ring").is_empty());
}

fn lists_json(game_changers: Option<&str>) -> String {
    let source = r#""source": {"url": "https://example.test", "published": "2026-12-14", "retrieved": "2026-12-17"}"#;
    let game_changers = game_changers
        .map(|names| format!(r#", "game_changers": {{{source}, "names": {names}}}"#))
        .unwrap_or_default();
    format!(
        r#"{{"version": "test", "lists": {{"permanent_fast_mana": {{{source}, "names": ["Mox Diamond"]}}{game_changers}}}}}"#
    )
}

#[test]
fn permanent_fast_mana_outside_game_changers_is_rejected() {
    assert!(BracketLists::from_json_str(&lists_json(Some(r#"["Ancient Tomb"]"#))).is_err());
    assert!(BracketLists::from_json_str(&lists_json(None)).is_err());

    let valid =
        BracketLists::from_json_str(&lists_json(Some(r#"["Ancient Tomb", "Mox Diamond"]"#)))
            .expect("a Permanent Fast Mana name on the Game Changers list is valid");
    assert!(valid.signals_for("Mox Diamond").permanent_fast_mana);
}

#[test]
fn mass_and_extra_lists_do_not_overlap_game_changers() {
    let lists = load_lists();
    assert!(lists
        .overlap(
            BracketCardClass::GameChangers,
            BracketCardClass::MassLandSweepers
        )
        .is_empty());
    assert!(lists
        .overlap(BracketCardClass::GameChangers, BracketCardClass::ExtraTurns)
        .is_empty());
    assert!(lists
        .overlap(
            BracketCardClass::PermanentFastMana,
            BracketCardClass::MassLandSweepers
        )
        .is_empty());
    assert!(lists
        .overlap(
            BracketCardClass::PermanentFastMana,
            BracketCardClass::ExtraTurns
        )
        .is_empty());
}
