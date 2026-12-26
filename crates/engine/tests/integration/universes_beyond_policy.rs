//! Issue #12701 — "Universes Beyond off": a host-chosen `FormatConfig`
//! policy that rejects decks holding a Universes Beyond card and lets players
//! who set it only match players who set the same (the host is authoritative).
//!
//! Verified against the production gate (`validate_deck_for_format`) and the
//! hint path (`evaluate_deck_compatibility`, full and summary).

use engine::database::CardDatabase;
use engine::game::{
    evaluate_deck_compatibility, validate_deck_for_format, DeckCompatibilityRequest,
};
use engine::types::format::{FormatConfig, GameFormat, SelectedFormat, UniversesBeyondPolicy};

fn face(name: &str, printings: &[&str], universes_beyond: Option<bool>) -> serde_json::Value {
    let mut card = serde_json::json!({
        "name": name,
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": [], "core_types": [], "subtypes": [] },
        "power": null, "toughness": null, "loyalty": null, "defense": null,
        "oracle_text": null, "non_ability_text": null, "flavor_name": null,
        "keywords": [], "abilities": [], "triggers": [], "static_abilities": [],
        "replacements": [], "color_override": null, "scryfall_oracle_id": null,
        "legalities": { "standard": "legal" },
        "printings": printings
    });
    if let Some(flag) = universes_beyond {
        card["universes_beyond"] = serde_json::json!(flag);
    }
    card
}

/// "The One Ring" is a stamped UB card (all printings LTR/LTC), "Sol Ring" is
/// NOT (LTC is a UB set but C21 is not — every-printing rule), "Legacy Card"
/// predates the flag (absent field = not UB, and printings alone never infer),
/// "Clean Card" is plain and "Plains" pads decks as a Basic land.
fn db() -> CardDatabase {
    let mut plains = face("Plains", &["FDN"], Some(false));
    plains["card_type"] = serde_json::json!({
        "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Plains"]
    });
    let entries = serde_json::json!({
        "the one ring": face("The One Ring", &["LTR", "LTC"], Some(true)),
        "sol ring": face("Sol Ring", &["LTC", "C21"], Some(false)),
        "clean card": face("Clean Card", &["FDN"], Some(false)),
        "legacy card": face("Legacy Card", &["LTR"], None),
        "plains": plains
    });
    CardDatabase::from_json_str(&entries.to_string()).unwrap()
}

/// 4x `name` + 56 Plains: a legal 60-card Standard deck holding `name`.
fn sixty(name: &str) -> Vec<String> {
    let mut deck: Vec<String> = (0..4).map(|_| name.to_string()).collect();
    deck.extend((0..56).map(|_| "Plains".to_string()));
    deck
}

fn request(
    main_deck: Vec<String>,
    policy: Option<UniversesBeyondPolicy>,
) -> DeckCompatibilityRequest {
    let mut request = DeckCompatibilityRequest {
        main_deck,
        selected_format: Some(SelectedFormat::Tag(GameFormat::Standard)),
        player_count: 2,
        ..Default::default()
    };
    request.universes_beyond = policy;
    request
}

#[test]
fn universes_beyond_banned_rejects_a_legal_ub_deck_at_the_gate() {
    let db = db();
    // Positive control: without the policy the same deck is legal.
    assert_eq!(
        validate_deck_for_format(&db, &request(sixty("The One Ring"), None)),
        Ok(())
    );
    let err = validate_deck_for_format(
        &db,
        &request(sixty("The One Ring"), Some(UniversesBeyondPolicy::Banned)),
    )
    .expect_err("Banned must reject a deck holding a Universes Beyond card");
    assert!(
        err.iter()
            .any(|reason| reason == "The One Ring is a Universes Beyond card"),
        "got: {err:?}"
    );
}

#[test]
fn universes_beyond_banned_rejects_the_sideboard_copy_too() {
    let db = db();
    let mut request = request(sixty("Clean Card"), Some(UniversesBeyondPolicy::Banned));
    request.sideboard = vec!["The One Ring".to_string()];
    let err = validate_deck_for_format(&db, &request).expect_err("sideboard UB card rejected");
    assert!(
        err.iter().any(|reason| reason.contains("The One Ring")),
        "got: {err:?}"
    );
}

#[test]
fn universes_beyond_banned_keeps_clean_and_mixed_printing_cards() {
    let db = db();
    for name in ["Clean Card", "Sol Ring", "Legacy Card"] {
        assert_eq!(
            validate_deck_for_format(
                &db,
                &request(sixty(name), Some(UniversesBeyondPolicy::Banned))
            ),
            Ok(()),
            "{name} must stay legal under the ban"
        );
    }
}

#[test]
fn universes_beyond_allowed_and_default_accept_ub_cards() {
    let db = db();
    assert_eq!(
        validate_deck_for_format(
            &db,
            &request(sixty("The One Ring"), Some(UniversesBeyondPolicy::Allowed))
        ),
        Ok(())
    );
    assert_eq!(
        UniversesBeyondPolicy::default(),
        UniversesBeyondPolicy::Allowed
    );
}

#[test]
fn resolved_format_config_carries_the_policy_without_a_request_override() {
    let db = db();
    let mut config = FormatConfig::standard();
    config.universes_beyond = UniversesBeyondPolicy::Banned;
    let request = DeckCompatibilityRequest {
        main_deck: sixty("The One Ring"),
        selected_format: Some(SelectedFormat::Resolved(Box::new(config))),
        player_count: 2,
        ..Default::default()
    };
    let err = validate_deck_for_format(&db, &request)
        .expect_err("a Resolved config carrying Banned must be enforced");
    assert!(
        err.iter().any(|reason| reason.contains("The One Ring")),
        "got: {err:?}"
    );
}

#[test]
fn universes_beyond_ignores_the_commander_maybeboard_slot() {
    let db = db();
    let mut maybeboard = request(sixty("Clean Card"), Some(UniversesBeyondPolicy::Banned));
    maybeboard.sideboard = vec!["The One Ring".to_string()];
    maybeboard.commander = vec!["Clean Card".to_string()];
    let result = evaluate_deck_compatibility(&db, &maybeboard);
    assert!(
        !result
            .selected_format_reasons
            .iter()
            .any(|reason| reason.contains("Universes Beyond")),
        "builder-only Maybeboard must not trip the UB scan: {:?}",
        result.selected_format_reasons
    );

    // Positive control: without a commander the same sideboard is a real
    // sideboard and is still scanned.
    let mut sideboard = request(sixty("Clean Card"), Some(UniversesBeyondPolicy::Banned));
    sideboard.sideboard = vec!["The One Ring".to_string()];
    let result = evaluate_deck_compatibility(&db, &sideboard);
    assert!(
        result
            .selected_format_reasons
            .iter()
            .any(|reason| reason.contains("Universes Beyond")),
        "got: {:?}",
        result.selected_format_reasons
    );
}

#[test]
fn hint_path_agrees_with_the_gate() {
    let db = db();
    let full = evaluate_deck_compatibility(
        &db,
        &request(sixty("The One Ring"), Some(UniversesBeyondPolicy::Banned)),
    );
    assert_eq!(full.selected_format_compatible, Some(false));
    assert!(
        full.selected_format_reasons
            .iter()
            .any(|reason| reason.contains("The One Ring")),
        "got: {:?}",
        full.selected_format_reasons
    );

    let mut summary_request = request(sixty("The One Ring"), Some(UniversesBeyondPolicy::Banned));
    summary_request.summary_only = true;
    let summary = evaluate_deck_compatibility(&db, &summary_request);
    assert_eq!(summary.selected_format_compatible, Some(false));
    assert!(
        summary
            .selected_format_reasons
            .iter()
            .any(|reason| reason.contains("The One Ring")),
        "got: {:?}",
        summary.selected_format_reasons
    );
}
