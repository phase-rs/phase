use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Config {
    pub origin: String,
    pub cookie_secure: bool,
    pub onboarding_doc: PathBuf,
    /// Optional extra allowed Origin for local Vite dev.
    pub dev_origin: Option<String>,
    /// Generated card export used to classify decks for the site queue's
    /// "only face decks without Universes Beyond cards" preference. Missing
    /// file degrades to the correction list only.
    pub card_data_path: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            origin: "http://127.0.0.1:8787".to_string(),
            cookie_secure: false,
            onboarding_doc: PathBuf::from("docs/ONBOARDING.md"),
            dev_origin: None,
            card_data_path: PathBuf::from("data/site/universes-beyond-cards.json"),
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let origin =
            std::env::var("SITE_ORIGIN").unwrap_or_else(|_| "http://127.0.0.1:8787".to_string());
        Self {
            origin,
            cookie_secure: std::env::var("SITE_COOKIE_SECURE")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false),
            onboarding_doc: std::env::var("SITE_ONBOARDING_DOC")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("docs/ONBOARDING.md")),
            dev_origin: std::env::var("SITE_DEV_ORIGIN").ok(),
            card_data_path: std::env::var("SITE_CARD_DATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("data/site/universes-beyond-cards.json")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolCard {
    pub name: String,
    pub rarity: String,
    #[serde(default)]
    pub colors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolSet {
    pub name: String,
    pub cards: Vec<PoolCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EconomyPool {
    pub version: u32,
    pub sets: std::collections::BTreeMap<String, PoolSet>,
}

pub const POOL_JSON: &str = include_str!("../../../data/site/economy-pool.json");

impl EconomyPool {
    pub fn load() -> Result<Self, serde_json::Error> {
        serde_json::from_str(POOL_JSON)
    }

    pub fn set_codes(&self) -> Vec<String> {
        self.sets.keys().cloned().collect()
    }

    pub fn card_by_name(&self, name: &str) -> Option<(&str, &PoolCard)> {
        for (code, set) in &self.sets {
            if let Some(c) = set.cards.iter().find(|c| c.name.eq_ignore_ascii_case(name)) {
                return Some((code.as_str(), c));
            }
        }
        None
    }

    /// Cards grouped by rarity for a set, sorted by name for determinism.
    pub fn pool_for(
        &self,
        set_code: &str,
    ) -> Option<std::collections::BTreeMap<String, Vec<&PoolCard>>> {
        let set = self.sets.get(set_code)?;
        let mut out: std::collections::BTreeMap<String, Vec<&PoolCard>> = Default::default();
        for c in &set.cards {
            out.entry(c.rarity.clone()).or_default().push(c);
        }
        for v in out.values_mut() {
            v.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Some(out)
    }

    pub fn all_cards(&self) -> Vec<&PoolCard> {
        let mut v: Vec<&PoolCard> = self.sets.values().flat_map(|s| s.cards.iter()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PremadeDeck {
    pub id: String,
    pub name: String,
    pub format_ids: Vec<String>,
    pub difficulty: String,
    pub archetype: String,
    pub plan: String,
    pub main: Vec<DeckEntry>,
    #[serde(default)]
    pub sideboard: Vec<DeckEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckEntry {
    pub name: String,
    pub count: u8,
}

impl PremadeDeck {
    pub fn main_count(&self) -> u32 {
        self.main.iter().map(|e| e.count as u32).sum()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PremadeDecks {
    pub version: u32,
    pub decks: Vec<PremadeDeck>,
}

pub const PREMADE_JSON: &str = include_str!("../../../data/premade-decks.json");
pub const HEIRLOOM_LEGALITY_JSON: &str = include_str!("../../../data/site/heirloom-legality.json");

impl PremadeDecks {
    pub fn load() -> Result<Self, serde_json::Error> {
        serde_json::from_str(PREMADE_JSON)
    }

    pub fn for_format(&self, format_id: &str) -> Vec<&PremadeDeck> {
        self.decks
            .iter()
            .filter(|d| d.format_ids.iter().any(|f| f == format_id))
            .collect()
    }

    pub fn by_id(&self, id: &str) -> Option<&PremadeDeck> {
        self.decks.iter().find(|d| d.id == id)
    }

    /// Curated decks for a format (no generated fallback exists any more).
    pub fn curated_count(&self, format_id: &str) -> usize {
        self.for_format(format_id).len()
    }
}

/// A queue/Spotlight slot needs at least this many real curated decks.
/// Formats below the threshold stay in the library and can collect votes.
pub const MIN_CURATED_DECKS: usize = 4;

/// Deterministic clock for tests; production leaves `fixed_ms` unset.
#[derive(Debug, Default)]
pub struct Clock {
    fixed_ms: Option<AtomicU64>,
}

impl Clock {
    pub fn fixed(ms: u64) -> Arc<Self> {
        Arc::new(Self {
            fixed_ms: Some(AtomicU64::new(ms)),
        })
    }

    pub fn now_ms(&self) -> i64 {
        match &self.fixed_ms {
            Some(v) => v.load(Ordering::Relaxed) as i64,
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
        }
    }

    #[allow(dead_code)]
    pub fn set_ms(&self, ms: u64) {
        if let Some(v) = &self.fixed_ms {
            v.store(ms, Ordering::Relaxed);
        }
    }
}

pub fn now_ms_global() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
