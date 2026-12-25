use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use engine::database::legality::LegalityStatus;
use engine::parser::oracle::draft_effect_from_oracle_text;
use engine::types::card_printing::FinishResolutionInput;

use crate::set_pool::{
    normalize_pack_variants, LimitedCardPrint, LimitedSetPool, PackSlot, PackVariant, Rarity,
    SheetCard, SheetDefinition, WeightedSheetChoice,
};

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum ExtractionError {
    #[error("failed to parse MTGJSON set file: {0}")]
    ParseError(#[from] serde_json::Error),
    #[error("extraction error: {0}")]
    Other(String),
}

// ---------------------------------------------------------------------------
// MTGJSON deserialization types (private)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct MtgjsonSetFile {
    data: MtgjsonSetData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MtgjsonSetData {
    code: String,
    name: String,
    release_date: Option<String>,
    #[serde(default)]
    booster: Option<MtgjsonBooster>,
    #[serde(default)]
    cards: Vec<MtgjsonCard>,
}

#[derive(Deserialize)]
struct MtgjsonBooster {
    /// Play Booster product (MKM 2024 onward). Preferred when present.
    #[serde(default)]
    play: Option<MtgjsonBoosterConfig>,
    /// Draft Booster product (the legacy limited product, ~2018–2024). Sets
    /// printed before Play Boosters carry `draft` but no `play`.
    #[serde(default)]
    draft: Option<MtgjsonBoosterConfig>,
    /// The unnamed "standard" booster MTGJSON emits for the oldest expansions
    /// (Ice Age, Antiquities, Legends, …) that predate the draft/set/collector
    /// product split. It is the de-facto draft booster for those sets.
    #[serde(default)]
    default: Option<MtgjsonBoosterConfig>,
}

impl MtgjsonBooster {
    /// The draftable booster configuration, in product-recency order: modern
    /// Play Booster, else legacy Draft Booster, else the `default` booster the
    /// oldest expansions carry. All three share an identical MTGJSON shape
    /// (sheets + weighted boosters), so any one drives extraction. The three
    /// are mutually exclusive across the corpus, so the order only documents
    /// intent. Platform-only products (`arena`, `mtgo`) and non-draft products
    /// (`set`, `collector`, `jumpstart`) are deliberately excluded.
    fn draftable(&self) -> Option<&MtgjsonBoosterConfig> {
        // Eager `.or()` (not `.or_else`): `as_ref()` is trivial and side-effect
        // free, so clippy::unnecessary_lazy_evaluations rejects a lazy closure.
        self.play
            .as_ref()
            .or(self.draft.as_ref())
            .or(self.default.as_ref())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MtgjsonBoosterConfig {
    sheets: HashMap<String, MtgjsonSheet>,
    boosters: Vec<MtgjsonBoosterVariant>,
    boosters_total_weight: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MtgjsonSheet {
    cards: HashMap<String, u64>,
    total_weight: u64,
    #[serde(default)]
    allow_duplicates: bool,
    #[serde(default)]
    fixed: bool,
    #[serde(default)]
    foil: bool,
    #[serde(default)]
    balance_colors: bool,
}

#[derive(Deserialize)]
struct MtgjsonBoosterVariant {
    contents: HashMap<String, u8>,
    weight: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MtgjsonCard {
    uuid: String,
    name: String,
    rarity: String,
    number: String,
    finishes: Option<Vec<String>>,
    promo_types: Option<Vec<String>>,
    frame_version: Option<String>,
    set_code: String,
    #[serde(default)]
    booster_types: Vec<String>,
    #[serde(default)]
    supertypes: Vec<String>,
    /// Color identity letters (e.g. ["W", "U"]). Used for bot AI color preference.
    #[serde(default)]
    colors: Vec<String>,
    /// Converted mana cost. Used for bot AI curve awareness.
    #[serde(default, alias = "manaValue")]
    mana_value: f64,
    /// Full type line (e.g. "Creature — Human Wizard"). Used for frontend sorting.
    #[serde(default, rename = "type")]
    type_line: String,
    #[serde(default)]
    text: Option<String>,
    /// Standard's entry in MTGJSON's per-card `legalities` map.
    #[serde(default, rename = "legalities", deserialize_with = "standard_status")]
    standard_status: Option<LegalityStatus>,
}

/// The status only labels a set for the picker, so a `legalities` value of an
/// unexpected shape reads as "no status" and never fails the set file.
fn standard_status<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<LegalityStatus>, D::Error> {
    let legalities = serde_json::Value::deserialize(deserializer)?;
    Ok(legalities["standard"]
        .as_str()
        .and_then(LegalityStatus::from_raw))
}

// ---------------------------------------------------------------------------
// Catalog types
// ---------------------------------------------------------------------------

/// Whether a set is one of the sets the Standard format currently draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StandardLegality {
    Legal,
    NotLegal,
}

/// One set's entry in `draft-pools.json`: its pool, plus the set-picker
/// metadata that only the full MTGJSON set file can answer.
///
/// The metadata is flattened beside the pool's own fields. Pool deserialization
/// ignores it, so the draft engine never reads it, though a host that saves the
/// raw entry keeps it.
#[derive(Debug, Clone, Serialize)]
pub struct DraftCatalogEntry {
    #[serde(flatten)]
    pub pool: LimitedSetPool,
    pub standard_legality: StandardLegality,
}

/// A set is in Standard when every nonbasic card in its file is Standard-legal
/// or Standard-banned (a ban does not remove the set from the format). One
/// reprint being legal does not make an older set a Standard set.
fn standard_legality(cards: &[MtgjsonCard]) -> StandardLegality {
    let mut nonbasic = cards
        .iter()
        .filter(|c| !c.supertypes.iter().any(|s| s == "Basic"))
        .peekable();
    let in_standard = nonbasic.peek().is_some()
        && nonbasic.all(|c| {
            matches!(
                c.standard_status,
                Some(LegalityStatus::Legal | LegalityStatus::Banned)
            )
        });
    if in_standard {
        StandardLegality::Legal
    } else {
        StandardLegality::NotLegal
    }
}

// ---------------------------------------------------------------------------
// Rarity mapping
// ---------------------------------------------------------------------------

fn parse_rarity(s: &str) -> Rarity {
    match s {
        "common" => Rarity::Common,
        "uncommon" => Rarity::Uncommon,
        "rare" => Rarity::Rare,
        "mythic" => Rarity::Mythic,
        "special" => Rarity::Special,
        "bonus" => Rarity::Bonus,
        _ => Rarity::Special,
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Build a UUID → card index spanning one or more parsed set datas.
///
/// Supplemental booster sheets (`specialGuest`, `mysticalArchive`, `theList`,
/// `breakingNews`, `sourceMaterial`, …) reference printings that live in *other*
/// sets' MTGJSON files (`SPG`, `STA`, `OTP`, …), so resolving them needs an index
/// over the whole downloaded corpus, not just the set being extracted.
fn build_card_index(sets: &[MtgjsonSetData]) -> HashMap<&str, &MtgjsonCard> {
    sets.iter()
        .flat_map(|d| d.cards.iter())
        .map(|c| (c.uuid.as_str(), c))
        .collect()
}

/// Extract a [`LimitedSetPool`] from raw MTGJSON per-set JSON content.
///
/// Returns `Ok(None)` if the set has no draftable booster (`play`, `draft`, or
/// `default`), or if its booster cannot collate once removed cards are
/// excluded. Sheet UUIDs are resolved against this set's own cards only — use
/// [`extract_all_set_pools`] when supplemental sheets need cross-set resolution.
pub fn extract_set_pool(json_content: &str) -> Result<Option<LimitedSetPool>, ExtractionError> {
    let file: MtgjsonSetFile = serde_json::from_str(json_content)?;
    let card_index = build_card_index(std::slice::from_ref(&file.data));
    Ok(extract_set_pool_indexed(&file.data, &card_index))
}

/// Extract a [`LimitedSetPool`] from one set's parsed data, resolving sheet UUIDs
/// against `card_index` (which may span multiple sets). Returns `None` if the set
/// has no draftable booster config (`play`/`draft`/`default`), or if its booster
/// cannot collate once removed cards are excluded. `prints` and
/// `basic_lands` stay set-local — they describe *this* set's print run, not the corpus.
fn extract_set_pool_indexed(
    data: &MtgjsonSetData,
    card_index: &HashMap<&str, &MtgjsonCard>,
) -> Option<LimitedSetPool> {
    let booster = data.booster.as_ref().and_then(MtgjsonBooster::draftable)?;

    // Track which UUIDs appear in any sheet (for prints eligibility).
    let mut uuids_in_sheets: HashSet<&str> = HashSet::new();

    // Build sheets, resolving UUIDs against the (possibly cross-set) index.
    let mut sheets = BTreeMap::new();
    for (sheet_name, mtg_sheet) in &booster.sheets {
        let mut cards = Vec::new();
        for (uuid, &weight) in &mtg_sheet.cards {
            uuids_in_sheets.insert(uuid.as_str());
            if let Some(card) = card_index.get(uuid.as_str()) {
                cards.push(SheetCard {
                    name: card.name.clone(),
                    set_code: card.set_code.clone(),
                    collector_number: card.number.clone(),
                    rarity: parse_rarity(&card.rarity),
                    weight,
                    foil_finish: mtg_sheet.foil.then(|| {
                        FinishResolutionInput {
                            finishes: card.finishes.clone(),
                            promo_types: card.promo_types.clone(),
                            set_code: Some(card.set_code.to_ascii_lowercase()),
                            frame: card.frame_version.clone(),
                            ..Default::default()
                        }
                        .resolve_foil_sheet()
                    }),
                    colors: card.colors.clone(),
                    cmc: card.mana_value as u8,
                    type_line: card.type_line.clone(),
                    draft_effect: card.text.as_deref().and_then(draft_effect_from_oracle_text),
                });
            } else {
                eprintln!(
                    "Warning: UUID {uuid} in sheet '{sheet_name}' of set {} not found \
                     in any downloaded set, skipping (pack generation will backfill)",
                    data.code
                );
            }
        }
        // Sort cards by name for deterministic output
        cards.sort_by(|a, b| a.name.cmp(&b.name));
        sheets.insert(
            sheet_name.clone(),
            SheetDefinition {
                cards,
                total_weight: mtg_sheet.total_weight,
                allow_duplicates: mtg_sheet.allow_duplicates,
                fixed: mtg_sheet.fixed,
                foil: mtg_sheet.foil,
                balance_colors: mtg_sheet.balance_colors,
            },
        );
    }

    // Build pack variants
    let mut pack_variants: Vec<PackVariant> = booster
        .boosters
        .iter()
        .map(|variant| {
            let mut contents: Vec<PackSlot> = variant
                .contents
                .iter()
                .map(|(sheet_name, &count)| PackSlot {
                    slot: sheet_name.clone(),
                    count,
                    choices: vec![WeightedSheetChoice {
                        sheet: sheet_name.clone(),
                        weight: 1,
                    }],
                })
                .collect();
            // Sort slots by name for deterministic output
            contents.sort_by(|a, b| a.slot.cmp(&b.slot));
            PackVariant {
                contents,
                weight: variant.weight,
            }
        })
        .collect();
    normalize_pack_variants(&data.code, &mut pack_variants);

    // Build prints: cards tagged for the booster pool or appearing in any sheet.
    // Set-local: this is *this* set's print run, not the cross-set index.
    //
    // `booster_eligible` means "can be opened in a pack of this set", which is
    // exactly sheet membership — the same ground truth across every era. The
    // per-card MTGJSON `boosterTypes` field cannot answer this: it carries pool
    // tags (`default`/`deck`), never the set-level product key, so the old
    // `contains("play")` check was `false` for every card in every set (Play
    // Boosters included) and is unrelated to the `play`/`draft`/`default`
    // product fallback in `MtgjsonBooster::draftable`.
    let prints: Vec<LimitedCardPrint> = data
        .cards
        .iter()
        .filter(|c| {
            c.booster_types.iter().any(|i: &String| i == "play")
                || uuids_in_sheets.contains(c.uuid.as_str())
        })
        .map(|c| LimitedCardPrint {
            print_id: c.uuid.clone(),
            name: c.name.clone(),
            set_code: c.set_code.clone(),
            collector_number: c.number.clone(),
            rarity: parse_rarity(&c.rarity),
            booster_eligible: uuids_in_sheets.contains(c.uuid.as_str()),
        })
        .collect();

    // Build basic_lands: cards with "Basic" in supertypes, deduplicated (set-local).
    let mut basic_lands: Vec<String> = data
        .cards
        .iter()
        .filter(|c| c.supertypes.iter().any(|s| s == "Basic"))
        .map(|c| c.name.clone())
        .collect();
    basic_lands.sort();
    basic_lands.dedup();

    // CR 205.4c: only cards whose card data carries the "Basic" supertype are
    // basic lands. Do not fall back to land-sheet common names: a sheet named
    // "land" can contain nonbasic lands (e.g. Dragon's Maze Guildgates), and
    // classifying them as basic would leak a wrong `land_kind` into pack
    // generation and the carried `deck_basic_lands`. When pack data lacks an
    // authoritative basic-land classification, leave it unset.

    let mut pool = LimitedSetPool {
        code: data.code.clone(),
        name: data.name.clone(),
        release_date: data.release_date.clone(),
        pack_variants,
        pack_variants_total_weight: booster.boosters_total_weight,
        sheets,
        prints,
        basic_lands,
    };
    if let Err(reason) = pool.exclude_removed_cards() {
        eprintln!(
            "Warning: set {} has no collatable booster after removing excluded cards ({reason}), skipping",
            data.code
        );
        return None;
    }
    Some(pool)
}

/// Extract [`DraftCatalogEntry`]s from all JSON files in a directory.
///
/// Returns a `BTreeMap` keyed by lowercase set code. Parses every file once, then
/// resolves all booster sheets against a single corpus-wide UUID index, so
/// supplemental sheets (`specialGuest` etc.) that point at other sets' printings
/// resolve as long as those sets' files are present in `sets_dir`.
pub fn extract_all_set_pools(
    sets_dir: &Path,
) -> Result<BTreeMap<String, DraftCatalogEntry>, ExtractionError> {
    let read_dir = std::fs::read_dir(sets_dir)
        .map_err(|e| ExtractionError::Other(format!("cannot read directory: {e}")))?;

    // Collect the `.json` entries, surfacing directory-entry read errors instead
    // of silently dropping them. Sort for a deterministic parse/progress/error
    // order regardless of the OS-dependent `read_dir` order.
    let mut entries: Vec<std::path::PathBuf> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(e) => {
                let path = e.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    entries.push(path);
                }
            }
            Err(e) => failures.push(format!("could not read a directory entry: {e}")),
        }
    }
    entries.sort();
    let total = entries.len();

    // Pass 1: parse every set file once. A cross-set UUID index needs them all
    // resident simultaneously (`specialGuest` etc. point at other sets' cards).
    // Collect every per-file failure (named by path) rather than aborting on the
    // first, so a corpus with several bad files reports them all in one run.
    let mut datas: Vec<MtgjsonSetData> = Vec::with_capacity(total);
    for (i, path) in entries.iter().enumerate() {
        let filename = path.file_stem().unwrap_or_default().to_string_lossy();
        eprintln!("[{}/{}] Parsing {filename}...", i + 1, total);
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) => {
                failures.push(format!("cannot read {}: {e}", path.display()));
                continue;
            }
        };
        match serde_json::from_str::<MtgjsonSetFile>(&content) {
            Ok(file) => datas.push(file.data),
            Err(e) => failures.push(format!("cannot parse {}: {e}", path.display())),
        }
    }

    if !failures.is_empty() {
        return Err(ExtractionError::Other(format!(
            "{} set file(s) could not be loaded:\n  - {}",
            failures.len(),
            failures.join("\n  - ")
        )));
    }

    let card_index = build_card_index(&datas);

    // Pass 2: extract a pool from each set whose booster has a `play` config.
    let mut pools = BTreeMap::new();
    for data in &datas {
        if let Some(pool) = extract_set_pool_indexed(data, &card_index) {
            eprintln!(
                "  -> {} ({}) — {} sheets, {} prints",
                pool.name,
                pool.code,
                pool.sheets.len(),
                pool.prints.len()
            );
            pools.insert(
                pool.code.to_lowercase(),
                DraftCatalogEntry {
                    standard_legality: standard_legality(&data.cards),
                    pool,
                },
            );
        }
    }

    Ok(pools)
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand_chacha::ChaCha8Rng;
    use serde_json::json;

    use super::*;
    use crate::pack_generator::PackGenerator;
    use crate::pack_source::PackSource;

    fn minimal_set_with_booster() -> String {
        r#"{
            "data": {
                "code": "TST",
                "name": "Test Set",
                "releaseDate": "2025-01-01",
                "booster": {
                    "play": {
                        "sheets": {
                            "common": {
                                "cards": {
                                    "uuid-c1": 10,
                                    "uuid-c2": 10,
                                    "uuid-c3": 10
                                },
                                "totalWeight": 30,
                                "foil": false,
                                "balanceColors": true
                            },
                            "rareMythic": {
                                "cards": {
                                    "uuid-r1": 7,
                                    "uuid-m1": 1
                                },
                                "totalWeight": 8,
                                "foil": false
                            }
                        },
                        "boosters": [
                            {
                                "contents": {
                                    "common": 10,
                                    "rareMythic": 1
                                },
                                "weight": 1
                            }
                        ],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-c1", "name": "Test Common A", "rarity": "common", "number": "1", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-c2", "name": "Test Common B", "rarity": "common", "number": "2", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-c3", "name": "Test Common C", "rarity": "common", "number": "3", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-r1", "name": "Test Rare", "rarity": "rare", "number": "4", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-m1", "name": "Test Mythic", "rarity": "mythic", "number": "5", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] }
                ]
            }
        }"#
        .to_string()
    }

    /// Pre-Play-Booster set: carries a legacy `draft` booster but no `play`.
    /// This is the shape of the entire pre-2024 back catalog (DOM, ELD, WAR, …).
    fn minimal_set_with_draft_booster() -> String {
        r#"{
            "data": {
                "code": "OLD",
                "name": "Old Set",
                "releaseDate": "2019-01-01",
                "booster": {
                    "draft": {
                        "sheets": {
                            "common": {
                                "cards": { "uuid-c1": 10, "uuid-c2": 10 },
                                "totalWeight": 20
                            }
                        },
                        "boosters": [
                            { "contents": { "common": 10 }, "weight": 1 }
                        ],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-c1", "name": "Old Common A", "rarity": "common", "number": "1", "setCode": "OLD", "boosterTypes": [], "supertypes": [] },
                    { "uuid": "uuid-c2", "name": "Old Common B", "rarity": "common", "number": "2", "setCode": "OLD", "boosterTypes": [], "supertypes": [] }
                ]
            }
        }"#
        .to_string()
    }

    fn minimal_set_without_booster() -> String {
        r#"{
            "data": {
                "code": "PRM",
                "name": "Promo Set",
                "cards": []
            }
        }"#
        .to_string()
    }

    #[test]
    fn test_extract_set_with_booster_play() {
        let json = minimal_set_with_booster();
        let result = extract_set_pool(&json).unwrap();
        let pool = result.expect("should return Some for set with booster.play");

        assert_eq!(pool.code, "TST");
        assert_eq!(pool.name, "Test Set");
        assert_eq!(pool.release_date.as_deref(), Some("2025-01-01"));
        assert_eq!(pool.sheets.len(), 2);
        assert_eq!(pool.sheets["common"].cards.len(), 3);
        assert_eq!(pool.sheets["rareMythic"].total_weight, 8);
        assert_eq!(pool.sheets["rareMythic"].cards.len(), 2);
        assert_eq!(pool.pack_variants.len(), 1);
        assert_eq!(pool.pack_variants[0].contents.len(), 2);
        assert_eq!(pool.pack_variants[0].weight, 1);
        assert_eq!(pool.pack_variants_total_weight, 1);
        assert!(!pool.prints.is_empty());
        assert_eq!(pool.prints.len(), 5);

        // Verify card names are resolved (not UUIDs)
        for sheet in pool.sheets.values() {
            for card in &sheet.cards {
                assert!(
                    !card.name.starts_with("uuid-"),
                    "card name should be resolved, not a UUID: {}",
                    card.name
                );
            }
        }

        // Verify balance_colors is preserved
        assert!(pool.sheets["common"].balance_colors);
        assert!(!pool.sheets["rareMythic"].balance_colors);
    }

    #[test]
    fn test_extract_set_without_booster_play() {
        let json = minimal_set_without_booster();
        let result = extract_set_pool(&json).unwrap();
        assert!(
            result.is_none(),
            "set without booster.play should return None"
        );
    }

    #[test]
    fn test_extract_set_falls_back_to_draft_booster() {
        // Pre-Play-Booster sets have only `booster.draft`; they must still be
        // draftable. This covers the entire pre-2024 back catalog.
        let json = minimal_set_with_draft_booster();
        let pool = extract_set_pool(&json)
            .unwrap()
            .expect("set with only a draft booster should yield a pool");

        assert_eq!(pool.code, "OLD");
        assert_eq!(pool.sheets.len(), 1);
        assert_eq!(pool.sheets["common"].cards.len(), 2);
        assert_eq!(pool.pack_variants.len(), 1);
        assert_eq!(pool.prints.len(), 2);
        // Cards carry no `boosterTypes` tag yet are on the draft sheet, so they
        // are booster-eligible: eligibility is sheet membership, not a tag.
        assert!(pool.prints.iter().all(|p| p.booster_eligible));
    }

    #[test]
    fn test_extract_set_falls_back_to_default_booster() {
        // The oldest expansions (Ice Age, Antiquities, Legends, …) carry only a
        // `default` booster — no `play`/`draft`. They must still be draftable.
        let json = r#"{
            "data": {
                "code": "ICE",
                "name": "Ice Age",
                "releaseDate": "1995-06-01",
                "booster": {
                    "default": {
                        "sheets": {
                            "common": { "cards": { "uuid-c1": 1, "uuid-c2": 1 }, "totalWeight": 2 }
                        },
                        "boosters": [{ "contents": { "common": 2 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-c1", "name": "Ice Common A", "rarity": "common", "number": "1", "setCode": "ICE", "boosterTypes": [], "supertypes": [] },
                    { "uuid": "uuid-c2", "name": "Ice Common B", "rarity": "common", "number": "2", "setCode": "ICE", "boosterTypes": [], "supertypes": [] }
                ]
            }
        }"#;

        let pool = extract_set_pool(json)
            .unwrap()
            .expect("set with only a default booster should yield a pool");
        assert_eq!(pool.code, "ICE");
        assert_eq!(pool.sheets["common"].cards.len(), 2);
        assert_eq!(pool.prints.len(), 2);
        assert!(pool.prints.iter().all(|p| p.booster_eligible));
    }

    #[test]
    fn test_play_booster_preferred_over_draft() {
        // A transitional set carrying both products must draft from `play`.
        let json = r#"{
            "data": {
                "code": "DUAL",
                "name": "Dual Set",
                "booster": {
                    "play": {
                        "sheets": { "p": { "cards": { "uuid-p": 1 }, "totalWeight": 1 } },
                        "boosters": [{ "contents": { "p": 1 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    },
                    "draft": {
                        "sheets": { "d": { "cards": { "uuid-d": 1 }, "totalWeight": 1 } },
                        "boosters": [{ "contents": { "d": 1 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-p", "name": "Play Card", "rarity": "common", "number": "1", "setCode": "DUAL", "boosterTypes": [], "supertypes": [] },
                    { "uuid": "uuid-d", "name": "Draft Card", "rarity": "common", "number": "2", "setCode": "DUAL", "boosterTypes": [], "supertypes": [] }
                ]
            }
        }"#;

        let pool = extract_set_pool(json).unwrap().unwrap();
        assert!(
            pool.sheets.contains_key("p") && !pool.sheets.contains_key("d"),
            "play booster sheets must win over draft when both are present"
        );
    }

    #[test]
    fn test_extract_set_invalid_json() {
        let result = extract_set_pool("not valid json at all");
        assert!(result.is_err());
        assert!(matches!(
            result.unwrap_err(),
            ExtractionError::ParseError(_)
        ));
    }

    #[test]
    fn test_uuid_not_in_cards_is_skipped() {
        let json = r#"{
            "data": {
                "code": "TST",
                "name": "Test",
                "booster": {
                    "play": {
                        "sheets": {
                            "common": {
                                "cards": {
                                    "uuid-exists": 10,
                                    "uuid-missing": 10
                                },
                                "totalWeight": 20
                            }
                        },
                        "boosters": [{ "contents": { "common": 10 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-exists", "name": "Found Card", "rarity": "common", "number": "1", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] }
                ]
            }
        }"#;

        let result = extract_set_pool(json).unwrap();
        let pool = result.expect("should still succeed with missing UUID");
        assert_eq!(
            pool.sheets["common"].cards.len(),
            1,
            "missing UUID should be skipped, leaving only the found card"
        );
        assert_eq!(pool.sheets["common"].cards[0].name, "Found Card");
    }

    #[test]
    fn test_rarity_mapping() {
        let json = r#"{
            "data": {
                "code": "TST",
                "name": "Test",
                "booster": {
                    "play": {
                        "sheets": {
                            "all": {
                                "cards": {
                                    "uuid-c": 1,
                                    "uuid-u": 1,
                                    "uuid-r": 1,
                                    "uuid-m": 1
                                },
                                "totalWeight": 4
                            }
                        },
                        "boosters": [{ "contents": { "all": 1 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-c", "name": "C", "rarity": "common", "number": "1", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-u", "name": "U", "rarity": "uncommon", "number": "2", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-r", "name": "R", "rarity": "rare", "number": "3", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-m", "name": "M", "rarity": "mythic", "number": "4", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] }
                ]
            }
        }"#;

        let result = extract_set_pool(json).unwrap().unwrap();

        let sheet_cards = &result.sheets["all"].cards;
        let by_name: HashMap<&str, &SheetCard> =
            sheet_cards.iter().map(|c| (c.name.as_str(), c)).collect();

        assert_eq!(by_name["C"].rarity, Rarity::Common);
        assert_eq!(by_name["U"].rarity, Rarity::Uncommon);
        assert_eq!(by_name["R"].rarity, Rarity::Rare);
        assert_eq!(by_name["M"].rarity, Rarity::Mythic);

        // Also check prints rarity mapping
        let prints_by_name: HashMap<&str, &LimitedCardPrint> =
            result.prints.iter().map(|p| (p.name.as_str(), p)).collect();
        assert_eq!(prints_by_name["C"].rarity, Rarity::Common);
        assert_eq!(prints_by_name["M"].rarity, Rarity::Mythic);
    }

    #[test]
    fn test_basic_lands_from_supertypes() {
        let json = r#"{
            "data": {
                "code": "TST",
                "name": "Test",
                "booster": {
                    "play": {
                        "sheets": {
                            "common": { "cards": { "uuid-c1": 1 }, "totalWeight": 1 }
                        },
                        "boosters": [{ "contents": { "common": 1 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-c1", "name": "Goblin", "rarity": "common", "number": "1", "setCode": "TST", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-p1", "name": "Plains", "rarity": "common", "number": "260", "setCode": "TST", "boosterTypes": [], "supertypes": ["Basic"] },
                    { "uuid": "uuid-p2", "name": "Plains", "rarity": "common", "number": "261", "setCode": "TST", "boosterTypes": [], "supertypes": ["Basic"] },
                    { "uuid": "uuid-i1", "name": "Island", "rarity": "common", "number": "262", "setCode": "TST", "boosterTypes": [], "supertypes": ["Basic"] }
                ]
            }
        }"#;

        let result = extract_set_pool(json).unwrap().unwrap();
        assert_eq!(result.basic_lands, vec!["Island", "Plains"]);
    }

    #[test]
    fn basic_lands_does_not_classify_nonbasic_gate_lands_as_basic() {
        // CR 205.4c: Dragon's Maze has no card carrying the "Basic" supertype,
        // but a land sheet contains nonbasic Guildgates. basic_lands must stay
        // empty so pack generation does not carry a false `land_kind: Basic`
        // for Guildgates into the workspace's `deck_basic_lands`.
        let json = r#"{
            "data": {
                "code": "DGM",
                "name": "Dragon's Maze",
                "booster": {
                    "play": {
                        "sheets": {
                            "land": { "cards": { "uuid-g1": 1 }, "totalWeight": 1 },
                            "common": { "cards": { "uuid-c1": 1 }, "totalWeight": 1 }
                        },
                        "boosters": [{ "contents": { "land": 1, "common": 1 }, "weight": 1 }],
                        "boostersTotalWeight": 1
                    }
                },
                "cards": [
                    { "uuid": "uuid-g1", "name": "Dimir Guildgate", "rarity": "common", "number": "244", "setCode": "DGM", "boosterTypes": ["play"], "supertypes": [] },
                    { "uuid": "uuid-c1", "name": "Grizzly Bears", "rarity": "common", "number": "1", "setCode": "DGM", "boosterTypes": ["play"], "supertypes": [] }
                ]
            }
        }"#;
        let result = extract_set_pool(json).unwrap().unwrap();
        assert!(
            result.basic_lands.is_empty(),
            "no card carries Basic, so basic_lands must be empty: got {:?}",
            result.basic_lands
        );
    }

    #[test]
    fn test_extract_unglued_normalizes_booster_variants() {
        let json = r#"{
            "data": {
                "code": "UGL",
                "name": "Unglued",
                "booster": {
                    "draft": {
                        "sheets": {
                            "basic": { "cards": { "uuid-b": 1 }, "totalWeight": 1 },
                            "common": { "cards": { "uuid-c": 1 }, "totalWeight": 1 },
                            "uncommon": { "cards": { "uuid-u": 1 }, "totalWeight": 1 },
                            "rare": { "cards": { "uuid-r": 1 }, "totalWeight": 1 }
                        },
                        "boosters": [
                            {
                                "contents": { "basic": 1, "common": 6, "rare": 1, "uncommon": 2 },
                                "weight": 3
                            },
                            {
                                "contents": { "basic": 1, "common": 6, "rare": 1, "uncommon": 1 },
                                "weight": 2
                            }
                        ],
                        "boostersTotalWeight": 5
                    }
                },
                "cards": [
                    { "uuid": "uuid-b", "name": "Forest", "rarity": "common", "number": "1", "setCode": "UGL", "supertypes": ["Basic"] },
                    { "uuid": "uuid-c", "name": "Common Card", "rarity": "common", "number": "2", "setCode": "UGL", "supertypes": [] },
                    { "uuid": "uuid-u", "name": "Uncommon Card", "rarity": "uncommon", "number": "3", "setCode": "UGL", "supertypes": [] },
                    { "uuid": "uuid-r", "name": "Rare Card", "rarity": "rare", "number": "4", "setCode": "UGL", "supertypes": [] }
                ]
            }
        }"#;

        let pool = extract_set_pool(json).unwrap().expect("UGL pool extracted");
        assert_eq!(pool.cards_per_pack(), Some(10));
        assert_eq!(pool.pack_variants.len(), 2);
        for variant in &pool.pack_variants {
            let total_cards: u16 = variant.contents.iter().map(|s| u16::from(s.count)).sum();
            assert_eq!(total_cards, 10);
            let uncommon_slot = variant
                .contents
                .iter()
                .find(|s| s.slot == "uncommon")
                .unwrap();
            assert_eq!(uncommon_slot.count, 2);
        }
    }

    #[test]
    #[ignore = "requires the full local MTGJSON set corpus"]
    fn real_booster_products_resolve_opened_finishes() {
        let pools = extract_all_set_pools(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/sets"),
        )
        .unwrap();
        let generate = |source: &PackGenerator, seed| {
            source
                .generate_pack(&mut ChaCha8Rng::seed_from_u64(seed), 0, 0)
                .0
        };
        let finish = |card: &crate::types::DraftCardInstance| {
            let printing = card
                .printing
                .as_ref()
                .expect("booster card has an exact printing");
            assert_eq!(printing.set_code, card.set_code);
            assert_eq!(printing.collector_number, card.collector_number);
            printing.finish.clone()
        };
        let standard = Some(json!({"foil":"standard"}));
        let retro = Some(json!({"foil":"retro"}));
        for (code, printing_set, target, counts, size, expected) in [
            ("otj", "OTJ", "276", &[1, 2][..], 14, standard.clone()),
            ("dmr", "DMR", "388", &[0, 1][..], 15, retro),
            ("soi", "SOI", "265", &[0, 1][..], 15, standard.clone()),
            ("cmr", "CMR", "585", &[1][..], 20, Some(json!("etched"))),
            ("ugl", "UGL", "88", &[0][..], 10, None),
            // Eldritch Moon's basic and foil sheets both reference SOI Plains.
            ("emn", "SOI", "285", &[0, 1][..], 15, standard.clone()),
        ] {
            let pool = &pools[code].pool;
            if matches!(code, "otj" | "dmr") {
                let mut weights = BTreeMap::<u8, u32>::new();
                for variant in &pool.pack_variants {
                    let count = variant
                        .contents
                        .iter()
                        .filter(|slot| pool.sheets[&slot.choices[0].sheet].foil)
                        .map(|slot| slot.count)
                        .sum();
                    *weights.entry(count).or_default() += variant.weight;
                }
                let expected_weights = if code == "otj" {
                    BTreeMap::from([(1, 20), (2, 5)])
                } else {
                    BTreeMap::from([(0, 3200), (1, 1600)])
                };
                assert_eq!(weights, expected_weights);
            }
            let generator = PackGenerator::new(pool.clone());
            let mut observed = HashSet::new();
            let mut target_finish = false;
            let mut target_ordinary = false;
            let mut target_seed = None;
            for seed in 0..32_768 {
                let cards = generate(&generator, seed);
                assert_eq!(cards.len(), size, "{code} seed {seed}");
                let count = cards.iter().filter(|card| finish(card).is_some()).count();
                assert!(counts.contains(&count), "{code} seed {seed}: {count} foils");
                observed.insert(count);
                for card in &cards {
                    if card.set_code == printing_set && card.collector_number == target {
                        let actual = finish(card);
                        if actual == expected {
                            target_finish = true;
                            target_seed = Some(seed);
                        } else {
                            assert_eq!(actual, None, "{code} {target}");
                        }
                        target_ordinary |= actual.is_none();
                    }
                }
                if observed.len() == counts.len()
                    && target_finish
                    && (code == "cmr" || target_ordinary)
                {
                    break;
                }
            }
            assert_eq!(observed.len(), counts.len(), "{code} outcomes");
            assert!(target_finish, "{code} {target} expected finish");
            assert!(code == "cmr" || target_ordinary, "{code} {target} ordinary");

            if code == "dmr" {
                let mut old_pool = serde_json::to_value(pool).unwrap();
                for entry in old_pool["sheets"]["foil"]["cards"].as_array_mut().unwrap() {
                    entry.as_object_mut().unwrap().remove("foil_finish");
                }
                let legacy = PackGenerator::new(serde_json::from_value(old_pool).unwrap());
                let cards = generate(&legacy, target_seed.unwrap());
                assert!(cards.iter().any(|card| {
                    card.set_code == "DMR"
                        && card.collector_number == "388"
                        && card.printing.is_none()
                }));
            }
        }

        let mut isd: MtgjsonSetFile = serde_json::from_str(
            &std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/sets/ISD.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let original = extract_set_pool_indexed(
            &isd.data,
            &build_card_index(std::slice::from_ref(&isd.data)),
        )
        .unwrap();
        let original = PackGenerator::new(original);
        let seed = (0..128)
            .find(|&seed| {
                generate(&original, seed)
                    .iter()
                    .any(|card| finish(card).is_some())
            })
            .unwrap();
        let foil = &mut isd
            .data
            .booster
            .as_mut()
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .sheets
            .get_mut("foil")
            .unwrap();
        foil.cards
            .retain(|uuid, _| !isd.data.cards.iter().any(|card| &card.uuid == uuid));
        let depleted = extract_set_pool_indexed(
            &isd.data,
            &build_card_index(std::slice::from_ref(&isd.data)),
        )
        .unwrap();
        assert!(depleted.sheets["foil"].cards.is_empty());
        let discarded = generate(&PackGenerator::new(depleted), seed);
        assert_eq!(discarded.len(), 15);
        assert!(discarded.iter().all(|card| finish(card).is_none()));
    }

    // --- extract_all_set_pools (directory-level loading) ---

    fn scratch_dir(tag: &str) -> std::path::PathBuf {
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("phase_draft_core_{pid}_{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(dir: &std::path::Path, name: &str, contents: &str) {
        std::fs::write(dir.join(name), contents).unwrap();
    }

    #[test]
    fn all_pools_empty_dir_is_ok_and_empty() {
        let dir = scratch_dir("empty");
        let pools = extract_all_set_pools(&dir).unwrap();
        assert!(pools.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_pools_loads_booster_set_and_skips_non_json_and_boosterless() {
        let dir = scratch_dir("valid");
        write_file(&dir, "tst.json", &minimal_set_with_booster());
        write_file(&dir, "prm.json", &minimal_set_without_booster());
        write_file(&dir, "README.txt", "not a set file");

        let pools = extract_all_set_pools(&dir).unwrap();

        // Only the set with a `booster.play` config yields a pool; the
        // boosterless set and the non-`.json` file are skipped.
        assert_eq!(pools.len(), 1);
        assert!(pools.contains_key("tst"));
        assert!(!pools.contains_key("prm"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_pools_reports_every_bad_file_in_one_error() {
        let dir = scratch_dir("bad");
        write_file(&dir, "good.json", &minimal_set_with_booster());
        write_file(&dir, "bad1.json", "{ not valid json");
        write_file(&dir, "bad2.json", r#"{"data": 123}"#);

        let err = extract_all_set_pools(&dir).unwrap_err();
        let msg = err.to_string();

        // Both bad files are named in a single aggregated error rather than the
        // load aborting on the first one.
        assert!(msg.contains("bad1.json"), "expected bad1.json in: {msg}");
        assert!(msg.contains("bad2.json"), "expected bad2.json in: {msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `play`-booster set whose `common` sheet mixes a removed card
    /// (`Pradesh Gypsies`), a lookalike name (`Cathars' Crusade`) and three
    /// legit commons, and whose `rare` sheet holds only `rare_card`.
    fn set_with_removed_cards(code: &str, rare_card: &str) -> String {
        format!(
            r#"{{
            "data": {{
                "code": "{code}",
                "name": "Set {code}",
                "booster": {{
                    "play": {{
                        "sheets": {{
                            "common": {{
                                "cards": {{ "{code}-1": 5, "{code}-2": 10, "{code}-3": 10, "{code}-4": 10, "{code}-5": 10 }},
                                "totalWeight": 45
                            }},
                            "rare": {{
                                "cards": {{ "{code}-6": 1 }},
                                "totalWeight": 1
                            }}
                        }},
                        "boosters": [
                            {{ "contents": {{ "common": 1, "rare": 1 }}, "weight": 1 }}
                        ],
                        "boostersTotalWeight": 1
                    }}
                }},
                "cards": [
                    {{ "uuid": "{code}-1", "name": "Pradesh Gypsies", "rarity": "common", "number": "1", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }},
                    {{ "uuid": "{code}-2", "name": "Cathars' Crusade", "rarity": "common", "number": "2", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }},
                    {{ "uuid": "{code}-3", "name": "Test Common A", "rarity": "common", "number": "3", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }},
                    {{ "uuid": "{code}-4", "name": "Test Common B", "rarity": "common", "number": "4", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }},
                    {{ "uuid": "{code}-5", "name": "Test Common C", "rarity": "common", "number": "5", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }},
                    {{ "uuid": "{code}-6", "name": "{rare_card}", "rarity": "rare", "number": "6", "setCode": "{code}", "boosterTypes": [], "supertypes": [] }}
                ]
            }}
        }}"#
        )
    }

    #[test]
    fn all_pools_mark_standard_sets_from_nonbasic_card_legality() {
        let set = |code: &str, cards: &[(&str, &[&str])]| {
            let mut file: serde_json::Value =
                serde_json::from_str(&minimal_set_with_booster()).unwrap();
            file["data"]["code"] = json!(code);
            let template = file["data"]["cards"].as_array().unwrap().clone();
            file["data"]["cards"] = template
                .into_iter()
                .enumerate()
                .map(|(i, mut card)| {
                    let (status, supertypes) = cards[i.min(cards.len() - 1)];
                    card["legalities"] = if status.is_empty() {
                        json!({})
                    } else {
                        json!({ "standard": status })
                    };
                    card["supertypes"] = json!(supertypes);
                    card
                })
                .collect();
            file.to_string()
        };
        let dir = scratch_dir("standard");
        // A banned card and a non-legal basic do not take a set out of Standard.
        // The statuses are read as the engine reads them, whatever their case.
        write_file(
            &dir,
            "cur.json",
            &set("CUR", &[("Banned", &[]), ("", &["Basic"]), ("legal", &[])]),
        );
        // An older set with some reprints in Standard is not a Standard set.
        write_file(&dir, "old.json", &set("OLD", &[("Legal", &[]), ("", &[])]));

        // A `legalities` value of the wrong shape costs its set the label only.
        for (code, legalities) in [
            ("NUL", json!(null)),
            ("ARR", json!(["Legal"])),
            ("NUM", json!({ "standard": 1 })),
        ] {
            let mut file: serde_json::Value =
                serde_json::from_str(&set(code, &[("Legal", &[])])).unwrap();
            file["data"]["cards"][0]["legalities"] = legalities;
            write_file(&dir, &format!("{code}.json"), &file.to_string());
        }

        let pools = extract_all_set_pools(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        for code in ["nul", "arr", "num"] {
            assert_eq!(
                pools[code].standard_legality,
                StandardLegality::NotLegal,
                "{code}"
            );
        }
        assert_eq!(pools["cur"].standard_legality, StandardLegality::Legal);
        assert_eq!(pools["old"].standard_legality, StandardLegality::NotLegal);
        // The metadata sits beside the pool fields, and the pool still loads.
        let entry = serde_json::to_value(&pools["cur"]).unwrap();
        assert_eq!(entry["standard_legality"], "legal");
        let pool: LimitedSetPool = serde_json::from_value(entry).unwrap();
        assert_eq!(pool.code, "CUR");
    }

    #[test]
    fn all_pools_omit_removed_offensive_cards() {
        let dir = scratch_dir("removed");
        write_file(
            &dir,
            "tst.json",
            &set_with_removed_cards("TST", "Test Rare"),
        );

        let pools = extract_all_set_pools(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let pool = &pools["tst"].pool;
        let kept = [
            "Cathars' Crusade",
            "Test Common A",
            "Test Common B",
            "Test Common C",
        ];
        // The exact-name match drops only the removed card; the lookalike stays.
        let common = &pool.sheets["common"];
        assert_eq!(
            common
                .cards
                .iter()
                .map(|card| card.name.as_str())
                .collect::<Vec<_>>(),
            kept
        );
        assert_eq!(common.total_weight, 40);
        assert_eq!(
            common.total_weight,
            common.cards.iter().map(|card| card.weight).sum::<u64>()
        );
        assert_eq!(
            pool.prints
                .iter()
                .map(|print| print.name.as_str())
                .collect::<Vec<_>>(),
            [kept.as_slice(), &["Test Rare"]].concat()
        );
        let pack = PackGenerator::new(pool.clone())
            .generate_pack(&mut ChaCha8Rng::seed_from_u64(7), 0, 0)
            .0;
        assert_eq!(pack.len(), 2);
    }

    #[test]
    fn all_pools_skip_a_set_that_cannot_collate_after_exclusion() {
        let dir = scratch_dir("uncollatable");
        write_file(
            &dir,
            "tst.json",
            &set_with_removed_cards("TST", "Test Rare"),
        );
        write_file(&dir, "rmv.json", &set_with_removed_cards("RMV", "Crusade"));

        let pools = extract_all_set_pools(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        // Removing Crusade empties RMV's rare sheet, so only RMV is skipped.
        assert!(!pools.contains_key("rmv"));
        assert!(pools.contains_key("tst"));

        // The same booster with a legit rare extracts, so RMV reaches exclusion.
        let twin_dir = scratch_dir("uncollatable_twin");
        write_file(
            &twin_dir,
            "rmv.json",
            &set_with_removed_cards("RMV", "Cathars' Crusade"),
        );
        let pools = extract_all_set_pools(&twin_dir).unwrap();
        let _ = std::fs::remove_dir_all(&twin_dir);
        assert_eq!(
            pools["rmv"].pool.sheets["rare"]
                .cards
                .iter()
                .map(|card| card.name.as_str())
                .collect::<Vec<_>>(),
            ["Cathars' Crusade"]
        );
    }

    #[test]
    fn all_pools_missing_directory_is_err() {
        let missing = std::env::temp_dir().join("phase_draft_core_missing_dir_xyz");
        let _ = std::fs::remove_dir_all(&missing);
        assert!(extract_all_set_pools(&missing).is_err());
    }
}
