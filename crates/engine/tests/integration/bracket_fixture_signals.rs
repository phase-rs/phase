//! Pins the committed integration fixture's current Commander bracket signals.

use std::collections::BTreeSet;
use std::path::Path;

use engine::database::{
    integration_fixture, BracketCardClass, BracketLists, BracketSignals, CardDatabase,
};

const AGGRAVATED_ASSAULT: &str = "Aggravated Assault";
const ANCIENT_TOMB: &str = "Ancient Tomb";
const ENLIGHTENED_TUTOR: &str = "Enlightened Tutor";
const NEXUS_OF_FATE: &str = "Nexus of Fate";
const OBLITERATE: &str = "Obliterate";
const SOL_RING: &str = "Sol Ring";
const TERGRID_GOD_OF_FRIGHT: &str = "Tergrid, God of Fright";
const TERGRIDS_LANTERN: &str = "Tergrid's Lantern";
const WISHCLAW_TALISMAN: &str = "Wishclaw Talisman";

fn shared_db() -> Option<&'static CardDatabase> {
    let Some(db) = crate::support::shared_card_db() else {
        eprintln!("skipping: committed integration card fixture is unavailable");
        return None;
    };
    Some(db)
}

fn fixture_signals(db: &CardDatabase, name: &str) -> Option<BracketSignals> {
    if db.get_face_by_name(name).is_none() {
        eprintln!(
            "skipping: {name} is not in integration_cards/ — regenerate the committed fixture"
        );
        return None;
    }
    Some(db.bracket_signals_for(name))
}

#[test]
fn known_game_changer_reads_true_through_database() {
    let Some(db) = shared_db() else {
        return;
    };
    let Some(signals) = fixture_signals(db, ANCIENT_TOMB) else {
        return;
    };

    assert!(
        signals.game_changer,
        "Ancient Tomb must retain its Game Changer signal in the committed fixture"
    );
}

/// The signals `name` reads through the database, failing loudly when the committed
/// fixture lacks the card rather than skipping.
fn committed_signals(db: &CardDatabase, name: &str) -> BracketSignals {
    db.get_face_by_name(name)
        .unwrap_or_else(|| panic!("{name} present in committed fixture"));
    db.bracket_signals_for(name)
}

/// The committed fixture's raw records, keyed by lowercase card name.
fn committed_records() -> serde_json::Map<String, serde_json::Value> {
    let json = integration_fixture::json().expect("committed integration fixture is readable");
    serde_json::from_str(&json).expect("committed integration fixture is a JSON object")
}

#[test]
fn committed_fixture_represents_all_five_curated_axes() {
    let Some(db) = shared_db() else {
        return;
    };
    let ancient_tomb = committed_signals(db, ANCIENT_TOMB);
    let enlightened_tutor = committed_signals(db, ENLIGHTENED_TUTOR);
    let extra_turn = committed_signals(db, NEXUS_OF_FATE);
    let efficient_tutor = committed_signals(db, WISHCLAW_TALISMAN);
    let mass_land_denial = committed_signals(db, OBLITERATE);

    assert!(ancient_tomb.game_changer, "Game Changer axis disappeared");
    assert!(
        ancient_tomb.permanent_fast_mana,
        "Permanent Fast Mana axis disappeared"
    );
    assert!(enlightened_tutor.game_changer);
    assert!(enlightened_tutor.efficient_tutor);
    assert!(
        !enlightened_tutor.permanent_fast_mana,
        "Enlightened Tutor is a Game Changer outside the Permanent Fast Mana category"
    );
    assert!(extra_turn.extra_turn, "extra-turn axis disappeared");
    assert!(
        efficient_tutor.efficient_tutor,
        "efficient-tutor axis disappeared"
    );
    assert!(
        mass_land_denial.mass_land_denial,
        "mass-land-denial axis disappeared"
    );
}

/// "Sol Ring is not a Game Changer and is not counted as Permanent Fast Mana."
/// (MTG Commander Format page, 2026-12-14).
#[test]
fn sol_ring_is_clean_in_the_committed_fixture() {
    let Some(db) = shared_db() else {
        return;
    };
    assert!(committed_signals(db, SOL_RING).is_clean());
    let records = committed_records();
    let record = records
        .get("sol ring")
        .expect("sol ring present in committed fixture");
    assert!(
        record.get("bracket_signals").is_none(),
        "a clean card carries no bracket_signals record: {:?}",
        record.get("bracket_signals")
    );
}

/// Permanent Fast Mana is a category of the Game Changers list, so every stamped
/// record that carries it also carries the Game Changer flag.
#[test]
fn subset_invariant_holds_over_every_committed_record() {
    if !integration_fixture::exists() {
        eprintln!("skipping: committed integration card fixture is unavailable");
        return;
    }
    let records = committed_records();
    let flag = |record: &serde_json::Value, field: &str| {
        record["bracket_signals"][field].as_bool() == Some(true)
    };

    let ancient_tomb = records
        .get("ancient tomb")
        .expect("ancient tomb present in committed fixture");
    assert!(flag(ancient_tomb, "permanent_fast_mana"));
    let stamped: BTreeSet<&str> = records
        .iter()
        .filter(|(_, record)| flag(record, "permanent_fast_mana"))
        .map(|(key, _)| key.as_str())
        .collect();
    let repository_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundled = BracketLists::from_json_path(&repository_root.join("data/bracket_lists.json"))
        .expect("bundled bracket lists should parse");
    let listed_in_fixture: BTreeSet<&str> = bundled
        .get(BracketCardClass::PermanentFastMana)
        .expect("bundled lists should name Permanent Fast Mana")
        .names
        .iter()
        .map(String::as_str)
        .filter(|name| records.contains_key(*name))
        .collect();
    assert_eq!(
        stamped, listed_in_fixture,
        "Permanent Fast Mana stamps must match data/bracket_lists.json exactly"
    );

    for (key, record) in &records {
        if flag(record, "permanent_fast_mana") {
            assert!(
                flag(record, "game_changer"),
                "{key} is Permanent Fast Mana but not a Game Changer"
            );
        }
    }
}

#[test]
fn aggravated_assault_reads_as_extra_combat_evidence_not_an_extra_turn() {
    let Some(db) = shared_db() else {
        return;
    };
    let Some(signals) = fixture_signals(db, AGGRAVATED_ASSAULT) else {
        return;
    };

    // The correction landed in 61-02 and reached the committed fixture in 61-06.
    assert!(
        !signals.extra_turn,
        "Aggravated Assault must not be classified as an extra-turn card"
    );
}

#[test]
fn enlightened_tutor_currently_counts_on_two_axes() {
    let Some(db) = shared_db() else {
        return;
    };
    let Some(signals) = fixture_signals(db, ENLIGHTENED_TUTOR) else {
        return;
    };

    // KNOWN DEFECT: step 61-02 records this overlap, and step 61-04 retires
    // the tutor floor after WotC removed tutor restrictions on 2025-10-21.
    assert!(
        signals.efficient_tutor,
        "current baseline classifies Enlightened Tutor as an efficient tutor"
    );
    assert!(
        signals.game_changer,
        "current baseline also classifies Enlightened Tutor as a Game Changer"
    );
}

#[test]
fn tergrid_modal_dfc_currently_flags_both_faces() {
    let Some(db) = shared_db() else {
        return;
    };
    let Some(front) = fixture_signals(db, TERGRID_GOD_OF_FRIGHT) else {
        return;
    };
    let Some(back) = fixture_signals(db, TERGRIDS_LANTERN) else {
        return;
    };

    // KNOWN ARTIFACT: both Tergrid faces carry the Game Changer flag, so the
    // fixture has one more flagged face than official cards. The Game Changers
    // axis forces Bracket 3 at >=1, Bracket 4 at >=4 and Bracket 5 at >=7, so
    // face-level counting would double-count this modal DFC.
    assert!(
        front.game_changer,
        "Tergrid's front face must retain its Game Changer signal"
    );
    assert!(
        back.game_changer,
        "Tergrid's back face must retain its Game Changer signal"
    );
}
