//! `ai-duel --format` at the process boundary: the format a run reports, and the
//! format every game row records, are the requested one.
//!
//! The unit tests in `src/bin/ai_duel.rs` stop one hop short of the production
//! entry points: they build a game from a `FormatConfig` but never go through
//! `run_commander_duel` / `run_commander_suite`, which own the hand-off from the
//! parsed `--format` to each game. These tests spawn the binary against a
//! temporary data root so a run that played Commander under another format's
//! header fails here, and a run whose decks or card data the format refuses
//! stops before its first game.
//!
//! `FreeformCommander` is the format under test: it is a free-for-all Commander
//! variant (CR 903) that seats four, so the suite accepts it, and it has no
//! deck-size floor, so an eleven-card fixture deck plays out in a few turns.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FORMAT: &str = "FreeformCommander";

fn card(name: &str, supertypes: &[&str], core_type: &str, subtype: &str) -> serde_json::Value {
    let creature = core_type == "Creature";
    serde_json::json!({
        "name": name,
        "mana_cost": { "type": "NoCost" },
        "card_type": {
            "supertypes": supertypes,
            "core_types": [core_type],
            "subtypes": [subtype]
        },
        "power": if creature { serde_json::json!({ "type": "Fixed", "value": 2 }) } else { serde_json::Value::Null },
        "toughness": if creature { serde_json::json!({ "type": "Fixed", "value": 2 }) } else { serde_json::Value::Null },
        "loyalty": null, "defense": null,
        "oracle_text": null, "non_ability_text": null, "flavor_name": null,
        "keywords": [], "abilities": [], "triggers": [],
        "static_abilities": [], "replacements": [],
        "color_override": null, "scryfall_oracle_id": null,
        "legalities": { "commander": "legal" }
    })
}

/// A fresh data root holding `cards` as its card export and `decks` as
/// `feeds/test.json`.
fn write_root(tag: &str, cards: serde_json::Value, decks: Vec<serde_json::Value>) -> PathBuf {
    let root = std::env::temp_dir().join(format!("duel_format_cli_{tag}_{}", std::process::id()));
    // A root left by an earlier run with the same pid could hold a stale report.
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("feeds")).expect("create data root");
    fs::write(root.join("card-data.json"), cards.to_string()).expect("write card data");
    fs::write(
        root.join("feeds/test.json"),
        serde_json::json!({ "decks": decks }).to_string(),
    )
    .expect("write feed");
    root
}

/// The fixture export: a legendary commander, a basic land for the main decks,
/// and a second basic land to name as a commander that `FORMAT` refuses
/// (Freeform Commander admits any card that can be cast, and a land is played,
/// never cast: CR 305.1).
fn fixture_cards() -> serde_json::Value {
    serde_json::json!({
        "test commander": card("Test Commander", &["Legendary"], "Creature", "Human"),
        "test land": card("Test Land", &["Basic"], "Land", "Plains"),
        "test island": card("Test Island", &["Basic"], "Land", "Island"),
    })
}

/// A feed deck: `commander` plus `lands` copies of the basic land.
fn deck(name: &str, commander: &str, lands: usize) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "commander": [commander],
        "main": [{ "name": "Test Land", "count": lands }]
    })
}

/// A data root holding the fixture export and a feed of `decks` identical
/// eleven-card decks (Test Commander + ten basic lands).
fn data_root(tag: &str, decks: usize) -> PathBuf {
    let feed = (0..decks)
        .map(|i| deck(&format!("deck {i}"), "Test Commander", 10))
        .collect();
    write_root(tag, fixture_cards(), feed)
}

/// Spawns `ai-duel` over `root` with `--format format`, writing any report to
/// `root/report.json`.
fn spawn(root: &Path, format: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ai-duel"))
        .arg(root)
        .args(args)
        .args([
            "--feed",
            "feeds/test.json",
            "--format",
            format,
            "--seed",
            "1",
        ])
        .args(["--difficulty", "VeryEasy", "--game-timeout", "60"])
        .arg("--output")
        .arg(root.join("report.json"))
        .output()
        .expect("spawn ai-duel")
}

fn run(root: &Path, args: &[&str]) -> serde_json::Value {
    let output = spawn(root, FORMAT, args);
    assert!(
        output.status.success(),
        "ai-duel {args:?} exited {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let report = fs::read_to_string(root.join("report.json")).expect("report written");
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

/// A mixed feed: the first deck's commander is a land (CR 305.1), so the
/// requested format refuses it. The suite must skip it before choosing its four
/// seats, seat the four legal decks after it, and say what it skipped. A suite
/// that stopped passing the requested format to deck selection would seat the
/// refused deck silently.
#[test]
fn a_commander_suite_skips_feed_decks_the_format_refuses_before_seating() {
    let feed = std::iter::once(deck("refused", "Test Island", 10))
        .chain((0..4).map(|i| deck(&format!("deck {i}"), "Test Commander", 10)))
        .collect();
    let root = write_root("suite_mixed", fixture_cards(), feed);
    let output = spawn(&root, FORMAT, &["--commander-suite", "--games", "1"]);
    let report = fs::read_to_string(root.join("report.json"));
    let _ = fs::remove_dir_all(&root);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "exited {}: {stderr}",
        output.status
    );
    assert!(
        stderr.contains(&format!("Skipping refused: refused by {FORMAT}: ")),
        "the refused deck must be skipped with the format's reason: {stderr}"
    );
    assert_eq!(
        stderr.matches("Skipping ").count(),
        1,
        "only the refused deck is skipped: {stderr}"
    );
    let report: serde_json::Value =
        serde_json::from_str(&report.expect("report written")).expect("report is JSON");
    assert_eq!(report["decks_validated"], true);
    assert_eq!(report["games"].as_array().map(Vec::len), Some(4));
}

/// A 1v1 whose P0 deck is legal and whose P1 deck names a land as its commander
/// (CR 305.1) is refused before any game, naming P1. A duel that stopped passing
/// the requested format to its deck check would play the illegal deck.
#[test]
fn a_commander_duel_refuses_when_only_p1s_deck_breaks_the_format() {
    let feed = vec![
        deck("legal", "Test Commander", 10),
        deck("refused", "Test Island", 10),
    ];
    let root = write_root("duel_p1_refused", fixture_cards(), feed);
    let output = spawn(
        &root,
        FORMAT,
        &[
            "--commander-1v1",
            "--p0",
            "Test Commander",
            "--p1",
            "Test Island",
            "--games",
            "2",
        ],
    );
    let report_written = root.join("report.json").exists();
    let _ = fs::remove_dir_all(&root);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("Test Island: refused by {FORMAT}: ")),
        "the refusal names P1's deck and the format: {stderr}"
    );
    assert!(
        !stderr.contains("Test Commander: refused"),
        "P0's deck is legal: {stderr}"
    );
    assert!(!report_written, "no game is played");
}

/// Planechase Commander over a partial export: the feed supplies no planar deck,
/// so the engine would deal its default one (CR 901.3), whose planes this export
/// lacks. The run must be refused before any game with exit 1, naming the
/// missing planes and how to supply them — never a setup panic.
#[test]
fn planechase_commander_over_a_partial_export_is_refused_naming_the_missing_planes() {
    // Two 100-card Commander decks (CR 903.5a) of one legal commander and 99
    // basics, so the decks pass validation and only the planar deck is missing.
    let feed = vec![
        deck("a", "Test Commander", 99),
        deck("b", "Test Commander", 99),
    ];
    let root = write_root("planechase_partial", fixture_cards(), feed);
    let output = spawn(
        &root,
        "PlanechaseCommander",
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
    let report_written = root.join("report.json").exists();
    let _ = fs::remove_dir_all(&root);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "a refusal, not a panic: {stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(
        stderr.contains("Academy at Tolaria West"),
        "the refusal names the missing planes: {stderr}"
    );
    assert!(
        stderr.contains("./scripts/gen-card-data.sh"),
        "the refusal says how to supply them: {stderr}"
    );
    assert!(!report_written, "no game is played");
}

/// Commander Draft decks are built from a draft whose sets decide their deck
/// rules (CR 903.13e, CR 903.13f(3)); a feed carries no draft, so the request is
/// refused before the card data loads.
#[test]
fn commander_draft_is_refused_for_want_of_draft_context() {
    let root = data_root("commander_draft", 1);
    let output = spawn(
        &root,
        "CommanderDraft",
        &[
            "--commander-1v1",
            "--p0",
            "Test Commander",
            "--p1",
            "Test Commander",
        ],
    );
    let report_written = root.join("report.json").exists();
    let _ = fs::remove_dir_all(&root);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("--format CommanderDraft builds decks from a draft"),
        "{stderr}"
    );
    assert!(!report_written, "no game is played");
}
