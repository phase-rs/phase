//! `ai-duel --format` at the process boundary: the format a run reports, and the
//! format every game row records, are the requested one.
//!
//! The unit tests in `src/bin/ai_duel.rs` stop one hop short of the production
//! entry points: they build a game from a `FormatConfig` but never go through
//! `run_commander_duel` / `run_commander_suite`, which own the hand-off from the
//! parsed `--format` to each game. These tests spawn the binary against a
//! temporary data root so a run that played Commander under another format's
//! header fails here.
//!
//! `FreeformCommander` is the format under test: it is a free-for-all Commander
//! variant (CR 903) that seats four, so the suite accepts it, and it has no
//! deck-size floor, so an eleven-card fixture deck plays out in a few turns.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const FORMAT: &str = "FreeformCommander";

fn card(name: &str, supertype: &str, core_type: &str, subtype: &str) -> serde_json::Value {
    let creature = core_type == "Creature";
    serde_json::json!({
        "name": name,
        "mana_cost": { "type": "NoCost" },
        "card_type": {
            "supertypes": [supertype],
            "core_types": [core_type],
            "subtypes": [subtype]
        },
        "power": if creature { serde_json::json!({ "type": "Fixed", "value": 2 }) } else { serde_json::Value::Null },
        "toughness": if creature { serde_json::json!({ "type": "Fixed", "value": 2 }) } else { serde_json::Value::Null },
        "loyalty": null, "defense": null,
        "oracle_text": null, "non_ability_text": null, "flavor_name": null,
        "keywords": [], "abilities": [], "triggers": [],
        "static_abilities": [], "replacements": [],
        "color_override": null, "scryfall_oracle_id": null
    })
}

/// A data root holding a two-card database and a feed of `decks` identical
/// eleven-card decks (Test Commander + ten basic lands).
fn data_root(tag: &str, decks: usize) -> PathBuf {
    let root = std::env::temp_dir().join(format!("duel_format_cli_{tag}_{}", std::process::id()));
    // A root left by an earlier run with the same pid could hold a stale report.
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("feeds")).expect("create data root");
    let db = serde_json::json!({
        "test commander": card("Test Commander", "Legendary", "Creature", "Human"),
        "test land": card("Test Land", "Basic", "Land", "Plains"),
    });
    fs::write(root.join("card-data.json"), db.to_string()).expect("write card data");
    let feed: Vec<_> = (0..decks)
        .map(|i| {
            serde_json::json!({
                "name": format!("deck {i}"),
                "commander": ["Test Commander"],
                "main": [{ "name": "Test Land", "count": 10 }]
            })
        })
        .collect();
    fs::write(
        root.join("feeds/test.json"),
        serde_json::json!({ "decks": feed }).to_string(),
    )
    .expect("write feed");
    root
}

fn run(root: &Path, args: &[&str]) -> serde_json::Value {
    let output = root.join("report.json");
    let status = Command::new(env!("CARGO_BIN_EXE_ai-duel"))
        .arg(root)
        .args(args)
        .args([
            "--feed",
            "feeds/test.json",
            "--format",
            FORMAT,
            "--seed",
            "1",
        ])
        .args(["--difficulty", "VeryEasy", "--game-timeout", "60"])
        .arg("--output")
        .arg(&output)
        .status()
        .expect("spawn ai-duel");
    assert!(status.success(), "ai-duel {args:?} exited {status}");
    let report = fs::read_to_string(&output).expect("report written");
    serde_json::from_str(&report).expect("report is JSON")
}

#[test]
fn a_commander_duel_plays_and_reports_the_requested_format() {
    let root = data_root("duel", 1);
    let report = run(
        &root,
        &[
            "--commander-1v1",
            "--p0",
            "Test Commander",
            "--p1",
            "Test Commander",
            "--games",
            "2",
        ],
    );
    let _ = fs::remove_dir_all(&root);

    assert_eq!(report["format"], FORMAT);
    assert_eq!(report["decks_validated"], true);
    let games = report["games_detail"].as_array().expect("per-game rows");
    assert_eq!(games.len(), 2);
    for game in games {
        assert_eq!(
            game["format"], FORMAT,
            "a game played another format: {game}"
        );
    }
}

#[test]
fn a_commander_suite_plays_and_reports_the_requested_format() {
    let root = data_root("suite", 4);
    let report = run(&root, &["--commander-suite", "--games", "1"]);
    let _ = fs::remove_dir_all(&root);

    assert_eq!(report["format"], FORMAT);
    assert_eq!(report["decks_validated"], true);
    let games = report["games"].as_array().expect("per-game rows");
    assert_eq!(games.len(), 4, "one game per candidate seat");
    for game in games {
        assert_eq!(
            game["format"], FORMAT,
            "a game played another format: {game}"
        );
    }
}
