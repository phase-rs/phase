//! Pins the legacy bracket-signal wire shape through database loading and estimation.

use std::collections::BTreeSet;

use engine::database::{BracketLists, BracketSignals, CardDatabase, ComboTable};
use engine::game::bracket_estimate::{
    estimate_bracket, BracketAxis, BracketCheckOutcome, CommanderBracketTier, EstimateConfidence,
};
use engine::game::deck_loading::PlayerDeckList;

const LEGACY_CARD_DATA: &str = r#"{
    "smothering tithe": {
        "name": "Smothering Tithe",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": [], "core_types": ["Enchantment"], "subtypes": [] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": [],
        "bracket_signals": {
            "game_changer": true,
            "mass_land_denial": false,
            "extra_turn": false,
            "efficient_tutor": false
        }
    },
    "ancient tomb": {
        "name": "Ancient Tomb",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": [], "core_types": ["Land"], "subtypes": [] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": [],
        "bracket_signals": { "game_changer": true }
    },
    "forest": {
        "name": "Forest",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Forest"] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": []
    }
}"#;

/// A current export: `ancient tomb` carries the five-key stamp `oracle-gen`
/// writes from the 2026-12-14 lists, beside a legacy four-key stamp and a
/// stamp-less record.
const CURRENT_CARD_DATA: &str = r#"{
    "ancient tomb": {
        "name": "Ancient Tomb",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": [], "core_types": ["Land"], "subtypes": [] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": [],
        "bracket_signals": {
            "game_changer": true,
            "mass_land_denial": false,
            "extra_turn": false,
            "efficient_tutor": false,
            "permanent_fast_mana": true
        }
    },
    "smothering tithe": {
        "name": "Smothering Tithe",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": [], "core_types": ["Enchantment"], "subtypes": [] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": [],
        "bracket_signals": {
            "game_changer": true,
            "mass_land_denial": false,
            "extra_turn": false,
            "efficient_tutor": false
        }
    },
    "forest": {
        "name": "Forest",
        "mana_cost": { "type": "NoCost" },
        "card_type": { "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Forest"] },
        "power": null,
        "toughness": null,
        "loyalty": null,
        "defense": null,
        "oracle_text": null,
        "abilities": [],
        "triggers": [],
        "static_abilities": [],
        "replacements": [],
        "keywords": []
    }
}"#;

fn legacy_db() -> CardDatabase {
    CardDatabase::from_json_str(LEGACY_CARD_DATA)
        .unwrap()
        .with_bracket_lists(BracketLists::from_json_str(r#"{"version":"test-1"}"#).unwrap())
}

#[test]
fn legacy_card_data_export_still_carries_bracket_signals() {
    let db = legacy_db();

    assert!(db
        .bracket_signals_for("Smothering Tithe")
        .axes()
        .contains(&BracketAxis::GameChangers));
    assert!(db
        .bracket_signals_for("Ancient Tomb")
        .axes()
        .contains(&BracketAxis::GameChangers));
    assert!(db.bracket_signals_for("Forest").axes().is_empty());
}

#[test]
fn estimate_over_a_legacy_export_reports_an_axis_keyed_reading() {
    let db = legacy_db();
    let deck = PlayerDeckList {
        commander: vec!["Atraxa, Praetors' Voice".to_string()],
        main_deck: vec!["Smothering Tithe".to_string(), "Forest".to_string()],
        ..Default::default()
    };

    let estimate = estimate_bracket(&deck, &db, &ComboTable::default()).unwrap();
    assert_eq!(estimate.tier, CommanderBracketTier::Upgraded);
    assert_eq!(estimate.axes[&BracketAxis::GameChangers].count, 1);
    assert_eq!(
        estimate.axes[&BracketAxis::GameChangers].contributing,
        ["Smothering Tithe"]
    );
    assert_eq!(estimate.axes[&BracketAxis::MassLandDenial].count, 0);
    assert!(estimate.checks.iter().any(|check| {
        check.axis == BracketAxis::GameChangers
            && check.threshold == 1
            && check.outcome == BracketCheckOutcome::Fired
    }));
    assert!(estimate.checks.iter().any(|check| {
        check.axis == BracketAxis::MassLandDenial
            && check.outcome
                == BracketCheckOutcome::Clear {
                    cards_until_fired: Some(1),
                }
    }));
    assert_eq!(estimate.coverage.counted, 3);
    assert_eq!(estimate.coverage.resolved, 2);
    assert_eq!(estimate.coverage.unresolved, ["Atraxa, Praetors' Voice"]);
    assert_eq!(estimate.coverage.confidence, EstimateConfidence::Partial);
}

#[test]
fn a_current_export_permanent_fast_mana_stamp_survives_database_load_and_subset_export() {
    let db = CardDatabase::from_json_str(CURRENT_CARD_DATA).unwrap();
    assert!(db
        .bracket_signals_for("Ancient Tomb")
        .axes()
        .contains(&BracketAxis::GameChangers));

    let names: BTreeSet<String> = ["Ancient Tomb", "Smothering Tithe", "Forest"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let subset: serde_json::Value = serde_json::from_str(&db.export_subset_json(&names)).unwrap();
    assert_eq!(
        subset["ancient tomb"]["bracket_signals"]["permanent_fast_mana"],
        serde_json::Value::Bool(true),
        "the AI-worker subset must re-emit the stored Permanent Fast Mana stamp"
    );
    assert_eq!(
        subset["smothering tithe"]["bracket_signals"]["permanent_fast_mana"],
        serde_json::Value::Bool(false),
        "a legacy four-key stamp loads with Permanent Fast Mana unset"
    );
    assert_eq!(
        subset["forest"]["bracket_signals"],
        serde_json::json!({
            "game_changer": false,
            "mass_land_denial": false,
            "extra_turn": false,
            "efficient_tutor": false,
            "permanent_fast_mana": false
        })
    );
}

#[test]
fn a_permanent_fast_mana_stamp_is_not_clean() {
    assert!(BracketSignals::default().is_clean());
    let stamp = BracketSignals {
        permanent_fast_mana: true,
        ..BracketSignals::default()
    };
    assert!(!stamp.is_clean());
}
