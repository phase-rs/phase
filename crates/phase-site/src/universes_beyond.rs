//! Universes Beyond card lookup for the site queue.
//!
//! The set-level MTGJSON flag is stamped into the exported card data as
//! `universes_beyond: true`; this module reads that generated file at startup
//! when it is available and always applies the small source-controlled
//! correction list (`data/universes-beyond-overrides.json`). The export flag
//! covers whole UB products; mixed products (Secret Lair, The List) are the
//! overrides' job.

use std::collections::{HashMap, HashSet};
use std::path::Path;

const OVERRIDES_JSON: &str = include_str!("../../../data/universes-beyond-overrides.json");

#[derive(Debug, Clone)]
pub struct UniversesBeyondIndex {
    names: HashSet<String>,
    overrides: HashMap<String, bool>,
}

impl Default for UniversesBeyondIndex {
    fn default() -> Self {
        Self {
            names: HashSet::new(),
            overrides: parse_overrides(OVERRIDES_JSON),
        }
    }
}

impl UniversesBeyondIndex {
    /// Load the UB names from the generated card export, if present, plus the
    /// correction list. Missing/invalid card data degrades to overrides only.
    pub fn load(card_data_path: Option<&Path>) -> Self {
        let mut index = Self::default();
        if let Some(path) = card_data_path {
            if let Ok(text) = std::fs::read_to_string(path) {
                index.ingest_card_data_json(&text);
            }
        }
        index
    }

    /// Collect card names from either the generated compact list
    /// (`{"cards": ["..."]}`) or the exported card map with
    /// `universes_beyond: true`.
    pub fn ingest_card_data_json(&mut self, text: &str) {
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        if let Some(list) = parsed.get("cards").and_then(|v| v.as_array()) {
            for name in list.iter().filter_map(|v| v.as_str()) {
                self.names.insert(normalize(name));
            }
            return;
        }
        let Some(map) = parsed.as_object() else {
            return;
        };
        for (name, record) in map {
            let flagged = match record {
                serde_json::Value::Bool(b) => *b,
                serde_json::Value::Object(obj) => obj
                    .get("universes_beyond")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                serde_json::Value::Array(faces) => faces.iter().any(|face| {
                    face.get("universes_beyond")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                }),
                _ => false,
            };
            if flagged {
                self.names.insert(normalize(name));
            }
        }
    }

    /// Whether `name` is a Universes Beyond card. Overrides win over the
    /// exported flag so a correction needs no card-data regeneration.
    pub fn is_ub(&self, name: &str) -> bool {
        let key = normalize(name);
        if let Some(flag) = self.overrides.get(&key) {
            return *flag;
        }
        self.names.contains(&key)
    }
    /// All Universes Beyond card names (generated list + overrides).
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.names.iter().cloned().collect();
        for (name, flag) in &self.overrides {
            if *flag && !self.names.contains(name) {
                out.push(name.clone());
            }
        }
        out.sort();
        out
    }
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

fn parse_overrides(text: &str) -> HashMap<String, bool> {
    let parsed: serde_json::Value =
        serde_json::from_str(text).unwrap_or(serde_json::Value::Null);
    parsed
        .get("overrides")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(name, flag)| flag.as_bool().map(|b| (normalize(name), b)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_data_flag_and_overrides_work_together() {
        let mut index = UniversesBeyondIndex::default();
        index.ingest_card_data_json(
            r#"{
                "the one ring": {"name":"The One Ring","universes_beyond":true,"printings":["LTR","LTC"]},
                "sol ring": {"name":"Sol Ring","universes_beyond":false,"printings":["LTC","C21"]},
                "lara croft, tomb raider": {"name":"Lara Croft, Tomb Raider","printings":["SLD"]}
            }"#,
        );
        assert!(index.is_ub("The One Ring"));
        assert!(index.is_ub("Lara Croft, Tomb Raider"), "override");
        assert!(!index.is_ub("Sol Ring"), "mixed printings stay in-universe");
        assert!(!index.is_ub("Unknown Card"));
    }

    #[test]
    fn override_false_clears_a_false_positive() {
        let index = UniversesBeyondIndex {
            names: HashSet::from([normalize("False Positive")]),
            overrides: HashMap::from([(normalize("False Positive"), false)]),
        };
        assert!(!index.is_ub("False Positive"));
    }
}
