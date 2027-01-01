//! Local card search over the loaded `CardDatabase`.
//!
//! This is the single authority for deck-builder card search. The engine owns
//! the rules data the search filters on — format legality (banned-list data),
//! set membership, card types (CR 205), mana value (CR 202.3), and a card's
//! colors (CR 105.2, from explicit face colors or mana symbols) — so
//! search lives here rather than as a third-party HTTP call from the display
//! layer.
//!
//! Results carry only rules data (name, oracle id, mana value, color identity,
//! legalities). Presentation data (artwork, printed type line) is hydrated by
//! the frontend from its local Scryfall image map, keyed by the returned
//! `oracle_id`.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::card_db::{CardDatabase, FaceHeaderView};
use super::legality::LegalityFormat;
use crate::types::card::{CardFace, LayoutKind};
use crate::types::card_type::CardType;
use crate::types::mana::{ManaColor, ManaCost};

/// Default page size, mirroring Scryfall's search page size so the grid renders
/// a comparable result count. `total` still reports the full match count.
const DEFAULT_LIMIT: usize = 175;

/// A card-search request from the deck builder. All fields are optional; an
/// all-empty query matches every card (each filter is skipped when empty), so
/// callers gate on "has criteria" before searching.
#[derive(Debug, Default, Deserialize)]
pub struct CardSearchQuery {
    /// Free text, matched word-by-word (AND) against name + oracle text + type.
    #[serde(default)]
    pub text: String,
    /// WUBRG color letters the card's colors must include (superset match,
    /// mirroring Scryfall's `c:` operator — CR 105.2).
    /// Use C to require an empty color set.
    #[serde(default)]
    pub colors: Vec<String>,
    /// A type word (core type, supertype, or subtype), matched case-insensitively.
    #[serde(default)]
    pub type_line: String,
    /// Inclusive upper bound on mana value (CR 202.3).
    #[serde(default)]
    pub cmc_max: Option<u32>,
    /// Set codes; the card must have a printing in at least one. Format
    /// legality is a separate filter (`legal_format`).
    #[serde(default)]
    pub sets: Vec<String>,
    /// Optional allowed color-identity set (subset match via
    /// [`CardDatabase::off_stack_color_identity`]). When `Some(allowed)`, only
    /// cards whose color identity contains no color outside `allowed` match;
    /// colorless cards match any allowed set, including an empty one.
    #[serde(default)]
    pub color_identity_within: Option<Vec<ManaColor>>,
    /// CR 903.4b: how many colors beyond `color_identity_within` a card may
    /// still need. Covers unfixed pre-game commander color choices: with one
    /// open choice, mono-color cards of any color match a colorless fixed
    /// identity, while two-color cards do not. `None` (and zero) is a strict
    /// subset match.
    #[serde(default)]
    pub color_identity_wildcards: Option<u32>,
    /// The legality table the card must be `legal` in, named by its
    /// `LegalityFormat::as_key` key. A key no table carries fails
    /// deserialization instead of searching unfiltered.
    #[serde(default, deserialize_with = "deserialize_legality_key")]
    pub legal_format: Option<LegalityFormat>,
    /// Max results returned (defaults to [`DEFAULT_LIMIT`]); `total` is unbounded.
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One matching card. Rules data only — the frontend hydrates artwork and the
/// printed type line from its local image map using `oracle_id`.
#[derive(Debug, Serialize)]
pub struct CardSearchResult {
    pub name: String,
    pub oracle_id: Option<String>,
    pub mana_value: u32,
    pub color_identity: Vec<&'static str>,
    pub legalities: BTreeMap<String, String>,
}

/// A page of results plus the full match count (which may exceed `results.len()`
/// when the page limit truncates).
#[derive(Debug, Serialize)]
pub struct CardSearchResults {
    pub results: Vec<CardSearchResult>,
    pub total: usize,
}

fn deserialize_legality_key<'de, D>(deserializer: D) -> Result<Option<LegalityFormat>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)?
        .map(|key| {
            LegalityFormat::from_key(&key)
                .ok_or_else(|| serde::de::Error::custom(format!("unknown legality key {key:?}")))
        })
        .transpose()
}

impl CardDatabase {
    /// Filter the loaded cards by the query, deduplicating multi-face cards by
    /// oracle id. Name/text matches sort ahead of incidental oracle-text hits,
    /// then alphabetically.
    pub fn search(&self, query: &CardSearchQuery) -> CardSearchResults {
        let needle = query.text.trim().to_lowercase();
        // Drop the bare "//" combined-name separator: it is punctuation, never a
        // searchable term. Searching "Commit // Memory" tokenizes to
        // ["commit", "//", "memory"]; the "//" would otherwise fail every
        // face's haystack (split/DFC/Adventure faces are indexed individually).
        let words: Vec<&str> = needle.split_whitespace().filter(|w| *w != "//").collect();
        let colorless = query
            .colors
            .iter()
            .any(|c| c.trim().eq_ignore_ascii_case("C"));
        let requested_colors: Vec<ManaColor> = query
            .colors
            .iter()
            .filter_map(|c| parse_color_letter(c))
            .collect();
        let type_needle = query.type_line.trim().to_lowercase();
        let legal_format = query.legal_format;
        let requested_sets: Vec<String> = query.sets.iter().map(|s| s.to_uppercase()).collect();

        let mut seen_oracle: HashSet<&str> = HashSet::new();
        // (relevance rank, lowercased name for tiebreak, result)
        let mut matched: Vec<(u8, String, CardSearchResult)> = Vec::new();

        for (key, header) in self.face_headers_in_scan_order() {
            let name_lower = header.name.to_lowercase();

            if !words.is_empty() && !self.text_matches(&name_lower, header, &words) {
                continue;
            }
            if colorless || !requested_colors.is_empty() {
                // CR 105.2 + CR 202.3d + CR 709.4b + CR 712.6a: off-stack a split
                // card's colors are the combined colors of both halves, a
                // double-faced card's its front face's.
                let colors = self.off_stack_colors(header);
                if (colorless && !colors.is_empty())
                    || !requested_colors.iter().all(|c| colors.contains(c))
                {
                    continue;
                }
            }
            // CR 712.6a + CR 709.4c: the type filter reads the whole card's
            // off-stack type line, as the color and mana-value filters read its
            // off-stack colors and mana value, so every filter sees one card.
            if !type_needle.is_empty()
                && !type_matches(&self.off_stack_card_type(header), &type_needle)
            {
                continue;
            }
            if let Some(max) = query.cmc_max {
                // CR 202.3d + CR 709.4b + CR 712.6a: off-stack a split card's mana
                // value is the combined value of both halves, a double-faced
                // card's its front face's.
                if self.off_stack_mana_value(header) > max {
                    continue;
                }
            }
            if let Some(allowed) = query.color_identity_within.as_deref() {
                let wildcards = query.color_identity_wildcards.unwrap_or(0) as usize;
                let extra = self
                    .off_stack_color_identity(header)
                    .iter()
                    .filter(|color| !allowed.contains(color))
                    .count();
                if extra > wildcards {
                    continue;
                }
            }
            if let Some(format) = legal_format {
                // CR 100.6: `Restricted` cards are playable at one copy, so
                // default Legal search admits them; validation caps the count.
                let legal = self
                    .legalities
                    .get(key)
                    .and_then(|m| m.get(&format))
                    .is_some_and(|status| status.is_search_legal());
                if !legal {
                    continue;
                }
            }
            if !requested_sets.is_empty() {
                let in_set = self
                    .printings_index
                    .get(key)
                    .is_some_and(|sets| sets.iter().any(|s| requested_sets.contains(s)));
                if !in_set {
                    continue;
                }
            }

            // CR 712.6a: Outside the game or in a zone other than the
            // battlefield or stack, a double-faced card has only its front-face
            // characteristics. Deduplicate multi-face cards by oracle id while
            // scanning the precomputed front-face order.
            if let Some(oracle_id) = header.scryfall_oracle_id {
                if !seen_oracle.insert(oracle_id) {
                    continue;
                }
            }

            // CR 709.4a: a split card has two names, and every multiface card
            // is found by any face's name, so a name hit on a sibling face
            // ranks the card as a name match whichever face row survived the
            // oracle-id deduplication above.
            let rank = if needle.is_empty()
                || name_lower.contains(&needle)
                || self
                    .sibling_names_lower(header)
                    .any(|n| n.contains(&needle))
            {
                0
            } else {
                1
            };
            matched.push((rank, name_lower, self.build_result(key, header)));
        }

        let total = matched.len();
        matched.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
        let results = matched
            .into_iter()
            .take(limit)
            .map(|(_, _, result)| result)
            .collect();

        CardSearchResults { results, total }
    }

    fn build_result(&self, key: &str, header: FaceHeaderView<'_>) -> CardSearchResult {
        let legalities = self
            .legalities
            .get(key)
            .map(|m| {
                m.iter()
                    .map(|(format, status)| {
                        (
                            format.as_key().to_string(),
                            status.as_export_str().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        CardSearchResult {
            name: header.name.to_string(),
            oracle_id: header.scryfall_oracle_id.map(str::to_string),
            // CR 202.3d + CR 709.4b + CR 903.4: off the stack a split card reports
            // the COMBINED mana value and color identity of both halves.
            mana_value: self.off_stack_mana_value(header),
            color_identity: self
                .off_stack_color_identity(header)
                .into_iter()
                .map(color_letter)
                .collect(),
            legalities,
        }
    }

    /// Word-AND match across the card's name, its sibling faces' names, and its
    /// oracle text. Sibling names are folded in so a combined `A // B` query
    /// matches each individual face: split/Aftermath/Fuse cards plus DFC,
    /// Adventure, and MDFC are all indexed per-face, so without the sibling
    /// names no single face's haystack contains every word of its combined
    /// name. Siblings are enumerated layout-agnostically via
    /// `scryfall_oracle_id` → `oracle_id_index` → `face_index` headers.
    fn text_matches(&self, name_lower: &str, header: FaceHeaderView<'_>, words: &[&str]) -> bool {
        let mut haystack = name_lower.to_string();
        for sibling in self.sibling_names_lower(header) {
            haystack.push(' ');
            haystack.push_str(&sibling);
        }
        if let Some(text) = header.oracle_text {
            haystack.push(' ');
            haystack.push_str(&text.to_lowercase());
        }
        words.iter().all(|w| haystack.contains(w))
    }

    /// Lowercased names of the other faces sharing `header`'s oracle id,
    /// enumerated layout-agnostically via `oracle_id_index` → `face_index`.
    fn sibling_names_lower<'a>(
        &'a self,
        header: FaceHeaderView<'a>,
    ) -> impl Iterator<Item = String> + 'a {
        header
            .scryfall_oracle_id
            .and_then(|oid| self.oracle_id_index.get(oid))
            .into_iter()
            .flatten()
            .filter_map(|key| self.face_index.header(key))
            .filter(move |sibling| !sibling.name.eq_ignore_ascii_case(header.name))
            .map(|sibling| sibling.name.to_lowercase())
    }
}

impl CardDatabase {
    /// CR 712.6a + CR 710.2 + CR 716.4: the storage key of the front face the
    /// database records (face order 0) among the faces sharing `oracle_id`.
    /// `None` for a card with no recorded face order (a single-faced card).
    fn front_face_key(&self, oracle_id: Option<&str>) -> Option<&str> {
        self.oracle_id_index
            .get(oracle_id?)?
            .iter()
            .find(|key| self.face_order_index.get(key.as_str()) == Some(&0))
            .map(String::as_str)
    }

    /// CR 712.6a + CR 710.2 + CR 716.4: the recorded front face of the card
    /// `face` belongs to when `face` is ANOTHER face of a double-faced, flip or
    /// adventurer card: the face whose characteristics the whole card has off
    /// the battlefield and stack. `None` when `face` is that front face
    /// already, a single-faced card, or a split card half (CR 709.4: a split
    /// card's off-stack characteristics combine both halves instead).
    pub(crate) fn off_stack_front_face_of(&self, face: &CardFace) -> Option<&CardFace> {
        let oracle_id = face.scryfall_oracle_id.as_deref()?;
        if self.layout_index.get(oracle_id) == Some(&LayoutKind::Split) {
            return None;
        }
        let front = self.face_index.get(self.front_face_key(Some(oracle_id))?)?;
        (front.name != face.name).then_some(front)
    }

    /// CR 400.11b + CR 702.102d + CR 709.3 + CR 712.6a + CR 713.5a: The database-ordered
    /// front face (face index 0: left half of a split card, front face of a
    /// DFC/MDFC/Adventure/Flip/Omen/Meld/Prepare) for `face`, regardless of
    /// which face `face` represents. Returns `None` when no recorded multi-face
    /// front exists in this database.
    pub(crate) fn canonical_front_face_of(&self, face: &CardFace) -> Option<&CardFace> {
        if let Some(front) = face
            .scryfall_oracle_id
            .as_deref()
            .and_then(|oid| self.front_face_key(Some(oid)))
            .and_then(|key| self.face_index.get(key))
        {
            return Some(front);
        }
        self.get_by_name(&face.name).and_then(|rules| {
            crate::database::synthesis::layout_faces(&rules.layout)
                .into_iter()
                .next()
        })
    }

    /// CR 712.6a + CR 202.3d + CR 709.4b: The faces to combine for an
    /// OFF-STACK characteristic of the whole card `header` belongs to,
    /// whichever face `header` is. Off the battlefield and stack a
    /// double-faced, flip or adventurer card has only its front face's
    /// characteristics (CR 712.6a, CR 710.2, CR 716.4), so every layout starts
    /// from the front face the database records (`front_face_key`); a SPLIT
    /// card's mana value and colors are the COMBINED value of both halves, so
    /// this returns BOTH halves for a split card, and just the front face for
    /// every other layout. Siblings are enumerated via `scryfall_oracle_id`
    /// (`oracle_id_index` → `face_index`); Split-ness is read from
    /// `layout_index`. This is the single authority routed through by
    /// deck-builder search, `CardSearchResult`, deck entries
    /// (`DeckEntry::from_resolved_face`), off-stack deck-legality checks and
    /// the draft workspace's deck analysis. Reads headers only, so it types no
    /// face.
    fn off_stack_headers<'a>(&'a self, header: FaceHeaderView<'a>) -> Vec<FaceHeaderView<'a>> {
        let header = self
            .front_face_key(header.scryfall_oracle_id)
            .and_then(|key| self.face_index.header(key))
            .unwrap_or(header);
        let is_split = header
            .scryfall_oracle_id
            .and_then(|oid| self.layout_index.get(oid))
            .is_some_and(|kind| *kind == LayoutKind::Split);
        if !is_split {
            return vec![header];
        }
        let siblings: Vec<FaceHeaderView<'a>> = header
            .scryfall_oracle_id
            .and_then(|oid| self.oracle_id_index.get(oid))
            .map(|keys| {
                keys.iter()
                    .filter_map(|key| self.face_index.header(key))
                    .collect()
            })
            .unwrap_or_default();
        // Defensive: if the sibling index is somehow empty, fall back to the single
        // face rather than reporting a zero mana value / no colors.
        if siblings.is_empty() {
            vec![header]
        } else {
            siblings
        }
    }

    /// CR 202.3d + CR 709.4b + CR 712.6a: off-stack mana value of the whole card —
    /// the combined mana value of both halves for a split card, else its front
    /// face's mana value.
    fn off_stack_mana_value(&self, header: FaceHeaderView<'_>) -> u32 {
        self.off_stack_headers(header)
            .iter()
            .map(|h| h.mana_cost.mana_value())
            .sum()
    }

    /// CR 709.4b + CR 712.6a: each half's own mana cost for a split card (face
    /// order), else just the front face's. An effect that refers to the symbols
    /// in a split card's mana cost sees the separate symbols rather than the
    /// whole mana cost.
    fn off_stack_mana_costs(&self, header: FaceHeaderView<'_>) -> Vec<ManaCost> {
        self.off_stack_headers(header)
            .iter()
            .map(|h| h.mana_cost.clone())
            .collect()
    }

    /// CR 105.2 + CR 709.4b + CR 712.6a: combine the resolved colors of both
    /// split halves off the stack. For double-faced cards use the front face.
    /// Return colors in canonical WUBRG order.
    fn off_stack_colors(&self, header: FaceHeaderView<'_>) -> Vec<ManaColor> {
        let faces = self.off_stack_headers(header);
        ManaColor::ALL
            .into_iter()
            .filter(|color| faces.iter().any(|h| face_colors(*h).contains(color)))
            .collect()
    }

    /// CR 903.4 + CR 202.3d + CR 709.4b: off-stack color identity — the union
    /// across both halves for a split card, else the front face's color
    /// identity (CR 903.4d: a double-faced card's back face counts). Uses the
    /// shared [`color_identity_of_fields`] authority so empty `color_identity`
    /// records fall back to mana-cost shards and `color_override`, matching
    /// deck validation. Returned in canonical WUBRG order.
    fn off_stack_color_identity(&self, header: FaceHeaderView<'_>) -> Vec<ManaColor> {
        let faces = self.off_stack_headers(header);
        let identities: Vec<Vec<ManaColor>> = faces
            .iter()
            .map(|h| color_identity_of_fields(h.color_identity, h.mana_cost, h.color_override))
            .collect();
        ManaColor::ALL
            .into_iter()
            .filter(|color| identities.iter().any(|id| id.contains(color)))
            .collect()
    }

    /// CR 105.2 + CR 709.4b + CR 712.6a: the card's colors off the stack,
    /// combining split halves and reading only the front of double-faced cards.
    pub fn off_stack_colors_for_face(&self, face: &CardFace) -> Vec<ManaColor> {
        self.off_stack_colors(FaceHeaderView::of_face(face))
    }

    /// CR 202.3d + CR 709.4b + CR 712.6a: off-stack mana value of the whole card
    /// `face` belongs to — the combined mana value of both halves for a split
    /// card, else its front face's mana value.
    pub(crate) fn off_stack_mana_value_for_face(&self, face: &CardFace) -> u32 {
        self.off_stack_mana_value(FaceHeaderView::of_face(face))
    }

    /// CR 709.4b + CR 712.6a: each half's own mana cost for a split card (face
    /// order), else just the front face's. An effect that refers to the symbols
    /// in a split card's mana cost sees the separate symbols rather than the
    /// whole mana cost.
    pub(crate) fn off_stack_mana_costs_for_face(&self, face: &CardFace) -> Vec<ManaCost> {
        self.off_stack_mana_costs(FaceHeaderView::of_face(face))
    }

    /// CR 712.6a + CR 709.4c + CR 205.2b: the off-stack type line of the whole
    /// card `face` belongs to, whichever face names it: its front face's type
    /// line, since a double-faced card's back face never supplies it. A split
    /// card "has each card type specified on either of its halves", so this is
    /// the union, in face order and without duplicates, of both halves'
    /// supertypes, card types and subtypes. Routed through the same
    /// `off_stack_headers` authority as the off-stack mana value and costs, so
    /// layout and face order are read from the database, never inferred from a
    /// `//` in a name.
    pub(crate) fn off_stack_card_type_for_face(&self, face: &CardFace) -> CardType {
        self.off_stack_card_type(FaceHeaderView::of_face(face))
    }

    /// `off_stack_card_type_for_face` for a header a search scan holds.
    fn off_stack_card_type(&self, header: FaceHeaderView<'_>) -> CardType {
        let mut card_type = CardType::default();
        for header in self.off_stack_headers(header) {
            push_missing(&mut card_type.supertypes, &header.card_type.supertypes);
            push_missing(&mut card_type.core_types, &header.card_type.core_types);
            push_missing(&mut card_type.subtypes, &header.card_type.subtypes);
        }
        card_type
    }
}

/// Append each of `items` that `into` does not already hold, keeping first-seen order.
fn push_missing<T: Clone + PartialEq>(into: &mut Vec<T>, items: &[T]) {
    for item in items {
        if !into.contains(item) {
            into.push(item.clone());
        }
    }
}

/// CR 903.4: Compute a single face's color identity from its recorded
/// `color_identity` when non-empty, otherwise from its mana-cost shards and
/// `color_override`. Returned in canonical WUBRG order.
pub(crate) fn color_identity_of_fields(
    color_identity: &[ManaColor],
    mana_cost: &ManaCost,
    color_override: Option<&[ManaColor]>,
) -> Vec<ManaColor> {
    if !color_identity.is_empty() {
        return ManaColor::ALL
            .into_iter()
            .filter(|color| color_identity.contains(color))
            .collect();
    }
    ManaColor::ALL
        .into_iter()
        .filter(|&color| {
            matches!(mana_cost, ManaCost::Cost { shards, .. }
                if shards.iter().any(|shard| shard.contributes_to(color)))
                || color_override.is_some_and(|overrides| overrides.contains(&color))
        })
        .collect()
}

/// CR 105.2 + CR 702.114a: an explicit face color replaces mana-symbol
/// colors, including the empty color set for Devoid.
fn face_colors(header: FaceHeaderView<'_>) -> Vec<ManaColor> {
    if let Some(colors) = header.color_override {
        return colors.to_vec();
    }
    let mut colors: Vec<ManaColor> = Vec::new();
    if let ManaCost::Cost { shards, .. } = header.mana_cost {
        for &color in &ManaColor::ALL {
            if shards.iter().any(|s| s.contributes_to(color)) {
                colors.push(color);
            }
        }
    }
    colors
}

/// Case-insensitive type match against core types, supertypes, and subtypes.
fn type_matches(card_type: &CardType, needle: &str) -> bool {
    card_type
        .core_types
        .iter()
        .any(|t| t.to_string().to_lowercase().contains(needle))
        || card_type
            .supertypes
            .iter()
            .any(|t| t.to_string().to_lowercase().contains(needle))
        || card_type
            .subtypes
            .iter()
            .any(|s| s.to_lowercase().contains(needle))
}

fn parse_color_letter(letter: &str) -> Option<ManaColor> {
    match letter.trim().to_uppercase().as_str() {
        "W" => Some(ManaColor::White),
        "U" => Some(ManaColor::Blue),
        "B" => Some(ManaColor::Black),
        "R" => Some(ManaColor::Red),
        "G" => Some(ManaColor::Green),
        _ => None,
    }
}

fn color_letter(color: ManaColor) -> &'static str {
    match color {
        ManaColor::White => "W",
        ManaColor::Blue => "U",
        ManaColor::Black => "B",
        ManaColor::Red => "R",
        ManaColor::Green => "G",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::card_type::CoreType;
    use serde_json::{json, Value};

    /// Build one export entry. `shards`/`generic` form the mana cost (shard and
    /// `color_identity` names use the engine's full color spelling, e.g.
    /// `"Red"`, matching `card-data.json`), and `legalities`/`printings` drive
    /// the legality and set filters.
    #[allow(clippy::too_many_arguments)]
    fn card(
        name: &str,
        oracle_id: &str,
        shards: &[&str],
        generic: u32,
        core_type: &str,
        color_identity: &[&str],
        oracle_text: &str,
        legalities: Value,
        printings: &[&str],
    ) -> Value {
        json!({
            "name": name,
            "mana_cost": { "type": "Cost", "shards": shards, "generic": generic },
            "card_type": { "supertypes": [], "core_types": [core_type], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": oracle_text,
            "non_ability_text": null, "flavor_name": null,
            "keywords": [], "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [],
            "color_override": null,
            "color_identity": color_identity,
            "scryfall_oracle_id": oracle_id,
            "legalities": legalities,
            "printings": printings,
        })
    }

    fn db_from(cards: &[(&str, Value)]) -> CardDatabase {
        let map: serde_json::Map<String, Value> = cards
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect();
        CardDatabase::from_json_str(&Value::Object(map).to_string()).unwrap()
    }

    fn result_names(results: &CardSearchResults) -> Vec<String> {
        results.results.iter().map(|r| r.name.clone()).collect()
    }

    fn sample_db() -> CardDatabase {
        db_from(&[
            (
                "lightning bolt",
                card(
                    "Lightning Bolt",
                    "o-bolt",
                    &["Red"],
                    0,
                    "Instant",
                    &["Red"],
                    "Lightning Bolt deals 3 damage to any target.",
                    json!({ "modern": "legal" }),
                    &["LEA", "M10"],
                ),
            ),
            (
                "grizzly bears",
                card(
                    "Grizzly Bears",
                    "o-bears",
                    &["Green"],
                    1,
                    "Creature",
                    &["Green"],
                    "",
                    json!({ "modern": "legal" }),
                    &["LEA"],
                ),
            ),
            (
                "shock",
                card(
                    "Shock",
                    "o-shock",
                    &["Red"],
                    0,
                    "Instant",
                    &["Red"],
                    "Shock deals 2 damage to any target.",
                    json!({ "modern": "banned" }),
                    &["M10"],
                ),
            ),
        ])
    }

    #[test]
    fn text_matches_name_only() {
        let res = sample_db().search(&CardSearchQuery {
            text: "bolt".into(),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Lightning Bolt"]);
    }

    #[test]
    fn text_matches_oracle_text_and_ranks_name_hits_first() {
        // "damage" hits the oracle text of both Bolt and Shock (neither name),
        // so both return, ordered alphabetically.
        let res = sample_db().search(&CardSearchQuery {
            text: "damage".into(),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Lightning Bolt", "Shock"]);
    }

    #[test]
    fn devoid_is_colorless_in_search_despite_red_mana_cost() {
        let db = crate::test_support::shared_card_db();
        let search = |color: &str, text: &str| {
            db.search(&CardSearchQuery {
                text: text.to_owned(),
                colors: vec![color.to_owned()],
                ..Default::default()
            })
            .results
            .into_iter()
            .any(|card| card.name == text)
        };
        assert!(search("C", "Kozilek's Return"));
        assert!(!search("R", "Kozilek's Return"));
        assert!(!search("C", "Lightning Bolt"));
        assert!(search("R", "Lightning Bolt"));
    }

    #[test]
    fn color_filter_is_superset_match() {
        let db = db_from(&[
            (
                "azorius",
                card(
                    "Azorius Card",
                    "o-az",
                    &["White", "Blue"],
                    0,
                    "Creature",
                    &["White", "Blue"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "white",
                card(
                    "White Card",
                    "o-w",
                    &["White"],
                    0,
                    "Creature",
                    &["White"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
        ]);
        // {W} matches both the mono-white card and the WU card (superset).
        let res = db.search(&CardSearchQuery {
            colors: vec!["W".into()],
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Azorius Card", "White Card"]);
        // {W}{U} matches only the WU card; mono-white lacks blue.
        let res = db.search(&CardSearchQuery {
            colors: vec!["W".into(), "U".into()],
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Azorius Card"]);
    }

    #[test]
    fn type_filter_matches_core_type() {
        let res = sample_db().search(&CardSearchQuery {
            type_line: "creature".into(),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Grizzly Bears"]);
    }

    #[test]
    fn cmc_max_is_inclusive_upper_bound() {
        // Bolt/Shock are mana value 1; Grizzly Bears is {1}{G} = 2.
        let res = sample_db().search(&CardSearchQuery {
            cmc_max: Some(1),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Lightning Bolt", "Shock"]);
    }

    #[test]
    fn legal_format_excludes_banned_and_unknown() {
        // Shock is banned in modern; Bolt and Bears are legal.
        let res = sample_db().search(&CardSearchQuery {
            legal_format: Some(LegalityFormat::Modern),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Grizzly Bears", "Lightning Bolt"]);
    }

    #[test]
    fn legal_format_includes_restricted() {
        // CR 100.6: Restricted cards are playable at one copy, so default
        // Legal search admits them; validation still caps the count. Both
        // fixtures use their actual Oracle text (Brainstorm restricted,
        // Shahrazad banned in Vintage).
        // Shahrazad: "Players play a Magic subgame, using their libraries as
        // their decks. Each player who doesn't win the subgame loses half
        // their life, rounded up."
        let db = db_from(&[
            (
                "brainstorm",
                card(
                    "Brainstorm",
                    "o-brain",
                    &["Blue"],
                    0,
                    "Instant",
                    &["Blue"],
                    "Draw three cards, then put two cards from your hand on top of your library in any order.",
                    json!({ "vintage": "restricted" }),
                    &["LEA"],
                ),
            ),
            (
                "shahrazad",
                card(
                    "Shahrazad",
                    "o-shah",
                    &["White"],
                    0,
                    "Sorcery",
                    &["White"],
                    "Players play a Magic subgame, using their libraries as their decks. Each player who doesn't win the subgame loses half their life, rounded up.",
                    json!({ "vintage": "banned" }),
                    &["ARN"],
                ),
            ),
        ]);
        let res = db.search(&CardSearchQuery {
            legal_format: Some(LegalityFormat::Vintage),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Brainstorm"]);
    }

    #[test]
    fn legal_format_accepts_every_table_key_and_rejects_any_other() {
        use crate::types::format::GameFormat;

        for t in LegalityFormat::ALL {
            let query: CardSearchQuery =
                serde_json::from_value(json!({ "legal_format": t.as_key() })).unwrap();
            assert_eq!(query.legal_format, Some(t));
        }
        let query: CardSearchQuery =
            serde_json::from_value(json!({ "legal_format": Value::Null })).unwrap();
        assert_eq!(query.legal_format, None);
        let query: CardSearchQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(query.legal_format, None);

        for meta in GameFormat::registry() {
            if meta.legality_key.is_some() {
                continue;
            }
            let key = meta.format.to_string().to_lowercase();
            let result: Result<CardSearchQuery, _> =
                serde_json::from_value(json!({ "legal_format": key }));
            assert!(
                result.is_err(),
                "{key:?} must be rejected, not silently unfiltered"
            );
        }
    }

    /// A format whose card data records no legality table (e.g.
    /// Freeform, Freeform Commander) searches unfiltered rather than through a
    /// fallthrough — paired against a table-backed format that still filters.
    #[test]
    fn a_format_whose_card_data_records_no_table_searches_unfiltered() {
        use crate::types::format::GameFormat;

        let db = db_from(&[
            (
                "unrecorded avatar",
                card(
                    "Unrecorded Avatar",
                    "o-unrecorded",
                    &["Blue"],
                    1,
                    "Creature",
                    &["Blue"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "recorded avatar",
                card(
                    "Recorded Avatar",
                    "o-recorded",
                    &["Blue"],
                    1,
                    "Creature",
                    &["Blue"],
                    "",
                    json!({ "legacy": "legal" }),
                    &[],
                ),
            ),
        ]);

        for format in [GameFormat::Freeform, GameFormat::FreeformCommander] {
            let query: CardSearchQuery = serde_json::from_value(json!({
                "text": "avatar",
                "legal_format": format.legality_key(),
            }))
            .unwrap();
            let res = db.search(&query);
            assert_eq!(
                result_names(&res),
                vec!["Recorded Avatar", "Unrecorded Avatar"]
            );
        }

        let legacy_query: CardSearchQuery = serde_json::from_value(json!({
            "text": "avatar",
            "legal_format": GameFormat::Legacy.legality_key(),
        }))
        .unwrap();
        assert_eq!(
            result_names(&db.search(&legacy_query)),
            vec!["Recorded Avatar"]
        );
    }

    #[test]
    fn sets_filter_requires_a_printing_in_set() {
        let res = sample_db().search(&CardSearchQuery {
            sets: vec!["m10".into()], // case-insensitive
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Lightning Bolt", "Shock"]);
    }

    #[test]
    fn multi_face_cards_dedupe_by_oracle_id() {
        let db = db_from(&[
            (
                "front face",
                card(
                    "Front Face",
                    "o-dfc",
                    &["Blue"],
                    1,
                    "Creature",
                    &["Blue"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "back face",
                card(
                    "Back Face",
                    "o-dfc",
                    &[],
                    0,
                    "Land",
                    &[],
                    "",
                    json!({}),
                    &[],
                ),
            ),
        ]);
        let res = db.search(&CardSearchQuery {
            text: "face".into(),
            ..Default::default()
        });
        assert_eq!(res.results.len(), 1, "both faces share an oracle id");
        assert_eq!(res.total, 1);
    }

    #[test]
    fn transform_dfc_search_dedupes_to_exported_front_face() {
        let mut front = card(
            "The Legend of Kyoshi",
            "o-kyoshi",
            &["Green", "Green"],
            4,
            "Enchantment",
            &["Green"],
            "Exile this Saga, then return it to the battlefield transformed under your control.",
            json!({ "standard": "legal" }),
            &["TLA"],
        );
        front["layout"] = json!("transform");
        front["face_index"] = json!(0);
        let mut back = card(
            "Avatar Kyoshi",
            "o-kyoshi",
            &[],
            0,
            "Creature",
            &["Green"],
            "Lands you control have trample and hexproof.",
            json!({ "standard": "legal" }),
            &["TLA"],
        );
        back["mana_cost"] = json!({ "type": "NoCost" });
        back["layout"] = json!("transform");
        back["face_index"] = json!(1);

        let db = db_from(&[("avatar kyoshi", back), ("the legend of kyoshi", front)]);

        let res = db.search(&CardSearchQuery {
            text: "avatar kyoshi".into(),
            ..Default::default()
        });
        assert_eq!(res.results.len(), 1);
        assert_eq!(
            result_names(&res),
            vec!["The Legend of Kyoshi"],
            "CR 712.6a: transform DFCs are represented by their front face outside the battlefield"
        );
        assert_eq!(
            db.get_face_by_oracle_id("o-kyoshi")
                .map(|face| face.name.as_str()),
            Some("The Legend of Kyoshi")
        );
    }

    #[test]
    fn limit_truncates_results_but_total_is_full_count() {
        let res = sample_db().search(&CardSearchQuery {
            limit: Some(1),
            ..Default::default()
        });
        assert_eq!(res.results.len(), 1);
        assert_eq!(res.total, 3, "total reflects all matches, not the page");
    }

    #[test]
    fn result_carries_engine_authoritative_fields() {
        let res = sample_db().search(&CardSearchQuery {
            text: "lightning bolt".into(),
            ..Default::default()
        });
        let bolt = &res.results[0];
        assert_eq!(bolt.oracle_id.as_deref(), Some("o-bolt"));
        assert_eq!(bolt.mana_value, 1);
        assert_eq!(bolt.color_identity, vec!["R"]);
        assert_eq!(
            bolt.legalities.get("modern").map(String::as_str),
            Some("legal")
        );
    }

    /// A two-faced card (split/Aftermath/DFC) is indexed per-face, so searching
    /// its combined `A // B` name must still match (and dedupe to one result)
    /// via the sibling-name fold. Single-face searches still work, and the fold
    /// does not produce cross-card false positives.
    fn split_db() -> CardDatabase {
        db_from(&[
            (
                "commit",
                card(
                    "Commit",
                    "o-commit-memory",
                    &["Blue"],
                    3,
                    "Instant",
                    &["Blue"],
                    "Put target spell or permanent into its owner's library second from the top.",
                    json!({}),
                    &["AKH"],
                ),
            ),
            (
                "memory",
                card(
                    "Memory",
                    "o-commit-memory",
                    &["Blue"],
                    4,
                    "Sorcery",
                    &["Blue"],
                    "Each player shuffles their hand and graveyard into their library, then draws seven cards.",
                    json!({}),
                    &["AKH"],
                ),
            ),
            (
                "lightning bolt",
                card(
                    "Lightning Bolt",
                    "o-bolt",
                    &["Red"],
                    0,
                    "Instant",
                    &["Red"],
                    "Lightning Bolt deals 3 damage to any target.",
                    json!({}),
                    &["LEA"],
                ),
            ),
        ])
    }

    #[test]
    fn split_card_matches_combined_name_and_dedupes() {
        let res = split_db().search(&CardSearchQuery {
            text: "Commit // Memory".into(),
            ..Default::default()
        });
        assert_eq!(
            res.results.len(),
            1,
            "combined name matches via sibling fold and dedupes by oracle id"
        );
    }

    #[test]
    fn split_card_single_face_search_still_matches() {
        for face in ["commit", "memory"] {
            let res = split_db().search(&CardSearchQuery {
                text: face.into(),
                ..Default::default()
            });
            assert_eq!(res.results.len(), 1, "single-face search '{face}' matches");
        }
    }

    /// One face of a multiface card: the shared oracle id plus the export's
    /// `layout` discriminant tell the database which faces belong together.
    fn layout_face(
        name: &str,
        oracle_id: &str,
        shards: &[&str],
        generic: u32,
        core_type: &str,
        layout: &str,
    ) -> Value {
        let mut face = card(
            name,
            oracle_id,
            shards,
            generic,
            core_type,
            &[],
            "",
            json!({}),
            &[],
        );
        face["layout"] = json!(layout);
        face
    }

    /// CR 709.4c: Said // Done (Said {2}{U} Sorcery, Done {3}{U} Instant, MTGJSON
    /// AtomicCards layout "split") has both halves' card types off the stack,
    /// whichever half's face the lookup selected.
    #[test]
    fn off_stack_card_type_unions_both_split_halves() {
        let db = db_from(&[
            (
                "said",
                layout_face("Said", "o-said-done", &["Blue"], 2, "Sorcery", "split"),
            ),
            (
                "done",
                layout_face("Done", "o-said-done", &["Blue"], 3, "Instant", "split"),
            ),
        ]);
        for name in ["Said", "Done", "Said // Done"] {
            let face = db.get_face_by_name(name).expect("a split half resolves");
            let mut core_types = db.off_stack_card_type_for_face(face).core_types;
            core_types.sort();
            assert_eq!(
                core_types,
                vec![CoreType::Instant, CoreType::Sorcery],
                "{name} carries both halves' card types"
            );
        }
    }

    /// CR 709.4a: a split card has two names, so searching one half's name
    /// ranks the card as a name match even when the type filter lets the other
    /// half's row (Said, face order 0, scanned first) win the oracle-id
    /// deduplication: `Done` with Instant selected puts Said // Done ahead of
    /// Bottle-Cap Blast ({4}{R} Instant), whose Improvise reminder text says
    /// "after you're done activating mana abilities", although its name sorts
    /// first.
    #[test]
    fn a_sibling_face_name_hit_ranks_ahead_of_incidental_text_hits() {
        let db = db_from(&[
            (
                "said",
                ordered_face(
                    layout_face("Said", "o-said-done", &["Blue"], 2, "Sorcery", "split"),
                    0,
                ),
            ),
            (
                "done",
                ordered_face(
                    layout_face("Done", "o-said-done", &["Blue"], 3, "Instant", "split"),
                    1,
                ),
            ),
            (
                "bottle-cap blast",
                card(
                    "Bottle-Cap Blast",
                    "o-bottle-cap-blast",
                    &["Red"],
                    4,
                    "Instant",
                    &["Red"],
                    "Improvise (Your artifacts can help cast this spell. Each artifact you tap after you're done activating mana abilities pays for {1}.)\nBottle-Cap Blast deals 5 damage to any target. If excess damage was dealt to a permanent this way, create that many tapped Treasure tokens. (They're artifacts with \"{T}, Sacrifice this token: Add one mana of any color.\")",
                    json!({}),
                    &[],
                ),
            ),
        ]);
        let results = db.search(&CardSearchQuery {
            text: "Done".into(),
            type_line: "instant".into(),
            ..Default::default()
        });
        assert_eq!(
            results
                .results
                .iter()
                .map(|r| r.oracle_id.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("o-said-done"), Some("o-bottle-cap-blast")],
            "one Said // Done result, ahead of the incidental text hit"
        );
    }

    /// One face of a multiface card at its recorded face order.
    fn ordered_face(mut face: Value, face_order: usize) -> Value {
        face["face_index"] = json!(face_order);
        face
    }

    /// Bala Ged Recovery // Bala Ged Sanctuary (MTGJSON layout "modal_dfc"):
    /// front Bala Ged Recovery, a {2}{G} Sorcery; back Bala Ged Sanctuary, a
    /// Land ("This land enters tapped. {T}: Add {G}." -- a mana ability, so
    /// the back face has no color, CR 105.2).
    fn bala_ged_db() -> CardDatabase {
        db_from(&[
            (
                "bala ged recovery",
                ordered_face(
                    layout_face(
                        "Bala Ged Recovery",
                        "o-bala-ged",
                        &["Green"],
                        2,
                        "Sorcery",
                        "modal_dfc",
                    ),
                    0,
                ),
            ),
            (
                "bala ged sanctuary",
                ordered_face(
                    layout_face(
                        "Bala Ged Sanctuary",
                        "o-bala-ged",
                        &[],
                        0,
                        "Land",
                        "modal_dfc",
                    ),
                    1,
                ),
            ),
        ])
    }

    /// CR 712.6a + CR 105.2: every search filter reads the whole card's
    /// off-stack characteristics, so Bala Ged is a green sorcery to the color,
    /// type and mana-value filters together -- never a green land -- and either
    /// face's name still finds it.
    #[test]
    fn search_filters_read_a_double_faced_cards_front_face_together() {
        let db = bala_ged_db();
        let search = |text: &str, type_line: &str, cmc_max: Option<u32>| {
            result_names(&db.search(&CardSearchQuery {
                text: text.into(),
                colors: vec!["G".into()],
                type_line: type_line.into(),
                cmc_max,
                ..Default::default()
            }))
        };
        assert!(
            search("bala ged", "land", None).is_empty(),
            "never a green land"
        );
        assert_eq!(
            search("bala ged", "sorcery", None),
            vec!["Bala Ged Recovery"]
        );
        assert!(
            search("bala ged", "", Some(0)).is_empty(),
            "mana value 3, not 0"
        );
        for name in ["Bala Ged Recovery", "Bala Ged Sanctuary"] {
            assert_eq!(search(name, "", None), vec!["Bala Ged Recovery"], "{name}");
        }
    }

    /// CR 712.6a: Bala Ged Recovery // Bala Ged Sanctuary (MTGJSON layout
    /// "modal_dfc"; front Bala Ged Recovery, a {2}{G} Sorcery; back Bala Ged
    /// Sanctuary, a Land) has only its front face's characteristics off the
    /// battlefield and stack, whichever face's name selected it: one
    /// mana-value-3 sorcery, never a land.
    #[test]
    fn a_double_faced_card_is_its_front_face_off_the_stack_whichever_face_names_it() {
        let db = bala_ged_db();
        let front_cost = db
            .get_face_by_name("Bala Ged Recovery")
            .expect("the front face resolves")
            .mana_cost
            .clone();
        for name in ["Bala Ged Recovery", "Bala Ged Sanctuary"] {
            let face = db.get_face_by_name(name).expect("either face resolves");
            // The shared off-stack authority reads the front face: type line,
            // mana value and mana symbols.
            assert_eq!(
                db.off_stack_card_type_for_face(face).core_types,
                vec![CoreType::Sorcery],
                "{name} is a sorcery off the stack"
            );
            assert_eq!(db.off_stack_mana_value_for_face(face), 3, "{name}");
            assert_eq!(
                db.off_stack_mana_costs_for_face(face),
                vec![front_cost.clone()],
                "{name}"
            );
            // A deck entry keeps the named face as its identity and carries the
            // whole card's off-stack characteristics.
            let entry = crate::game::deck_loading::DeckEntry::from_resolved_face(&db, face, 1);
            assert_eq!(entry.card.name, name);
            assert_eq!(entry.off_stack_face().name, "Bala Ged Recovery", "{name}");
            assert_eq!(entry.off_stack_mana_value(), 3, "{name}");
            assert_eq!(
                entry.off_stack_card_type().core_types,
                vec![CoreType::Sorcery]
            );
            assert_eq!(
                entry.off_stack_mana_costs(),
                std::slice::from_ref(&front_cost),
                "{name}"
            );
        }
    }

    /// A face with no recorded front sibling is its own front face: its own
    /// type line and mana value, nothing stamped on its deck entry.
    #[test]
    fn a_face_without_a_recorded_front_is_its_own_front() {
        let db = sample_db();
        let bears = db.get_face_by_name("Grizzly Bears").expect("resolves");
        assert_eq!(
            db.off_stack_card_type_for_face(bears),
            bears.card_type.clone()
        );
        let entry = crate::game::deck_loading::DeckEntry::from_resolved_face(&db, bears, 1);
        assert!(entry.card.metadata.is_empty());
    }

    #[test]
    fn sibling_fold_does_not_cross_match_unrelated_cards() {
        // "commit" (a split face) + "lightning" (a different card) share no
        // single card, so the sibling fold must not produce a false positive.
        let res = split_db().search(&CardSearchQuery {
            text: "commit lightning".into(),
            ..Default::default()
        });
        assert!(
            res.results.is_empty(),
            "sibling fold only joins same-oracle faces, not arbitrary cards"
        );
    }

    #[test]
    fn color_identity_within_matches_subsets_and_colorless() {
        let db = db_from(&[
            (
                "colorless",
                card(
                    "Sol Ring",
                    "o-sol",
                    &[],
                    1,
                    "Artifact",
                    &[],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "white",
                card(
                    "White Card",
                    "o-w",
                    &["White"],
                    0,
                    "Creature",
                    &["White"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "azorius",
                card(
                    "Azorius Card",
                    "o-wu",
                    &["White", "Blue"],
                    0,
                    "Creature",
                    &["White", "Blue"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "red",
                card(
                    "Red Card",
                    "o-r",
                    &["Red"],
                    0,
                    "Instant",
                    &["Red"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
        ]);

        // Unfiltered when None.
        let res = db.search(&CardSearchQuery {
            color_identity_within: None,
            ..Default::default()
        });
        assert_eq!(
            result_names(&res),
            vec!["Azorius Card", "Red Card", "Sol Ring", "White Card"]
        );

        // Empty allowed set matches only colorless cards.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![]),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Sol Ring"]);

        // Mono-white allows white and colorless, excluding Azorius and red.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::White]),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Sol Ring", "White Card"]);

        // Azorius allows white, blue, Azorius, and colorless, excluding red.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::White, ManaColor::Blue]),
            ..Default::default()
        });
        assert_eq!(
            result_names(&res),
            vec!["Azorius Card", "Sol Ring", "White Card"]
        );
    }

    #[test]
    fn color_identity_wildcards_spend_pregame_choices_beyond_the_fixed_identity() {
        // CR 903.4b: one open pre-game choice admits mono-color cards of any
        // color beyond the fixed identity, but not two-color cards that need
        // two choices. Zero wildcards (and None) is a strict subset match.
        let db = db_from(&[
            (
                "colorless",
                card(
                    "Sol Ring",
                    "o-sol",
                    &[],
                    1,
                    "Artifact",
                    &[],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "green",
                card(
                    "Grizzly Bears",
                    "o-g",
                    &["Green"],
                    2,
                    "Creature",
                    &["Green"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            (
                "boros",
                card(
                    "Lightning Helix",
                    "o-rw",
                    &["Red", "White"],
                    2,
                    "Instant",
                    &["Red", "White"],
                    "",
                    json!({}),
                    &[],
                ),
            ),
        ]);

        // Piper alone: colorless fixed identity, one open choice.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![]),
            color_identity_wildcards: Some(1),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Grizzly Bears", "Sol Ring"]);

        // Fixed colorless (Karn): no wildcards, colorless only.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![]),
            color_identity_wildcards: Some(0),
            ..Default::default()
        });
        assert_eq!(result_names(&res), vec!["Sol Ring"]);

        // Piper plus Rograkh: red fixed, one open choice.
        let res = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::Red]),
            color_identity_wildcards: Some(1),
            ..Default::default()
        });
        assert_eq!(
            result_names(&res),
            vec!["Grizzly Bears", "Lightning Helix", "Sol Ring"]
        );
    }

    #[test]
    fn color_identity_within_checks_combined_split_card_identity() {
        let db = db_from(&[
            (
                "wear",
                layout_face("Wear", "o-wt", &["Red"], 1, "Instant", "split"),
            ),
            (
                "tear",
                layout_face("Tear", "o-wt", &["White"], 0, "Instant", "split"),
            ),
        ]);

        let mono_red = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::Red]),
            ..Default::default()
        });
        assert!(mono_red.results.is_empty());

        let boros = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::Red, ManaColor::White]),
            ..Default::default()
        });
        assert_eq!(boros.results.len(), 1);
        assert_eq!(boros.results[0].color_identity, vec!["W", "R"]);
    }

    #[test]
    fn color_identity_within_falls_back_to_shards_and_color_override() {
        let mut indicator = card(
            "Indicator Card",
            "o-ind",
            &[],
            0,
            "Creature",
            &[],
            "",
            json!({}),
            &[],
        );
        indicator["color_override"] = json!(["Green"]);
        let db = db_from(&[
            (
                "shard",
                card(
                    "Shard Card",
                    "o-shard",
                    &["Blue"],
                    1,
                    "Instant",
                    &[],
                    "",
                    json!({}),
                    &[],
                ),
            ),
            ("indicator", indicator),
            (
                "colorless",
                card(
                    "Colorless Card",
                    "o-cl",
                    &[],
                    1,
                    "Artifact",
                    &[],
                    "",
                    json!({}),
                    &[],
                ),
            ),
        ]);

        let colorless_only = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![]),
            ..Default::default()
        });
        assert_eq!(result_names(&colorless_only), vec!["Colorless Card"]);

        let simic = db.search(&CardSearchQuery {
            color_identity_within: Some(vec![ManaColor::Blue, ManaColor::Green]),
            ..Default::default()
        });
        assert_eq!(
            result_names(&simic),
            vec!["Colorless Card", "Indicator Card", "Shard Card"]
        );
    }

    #[test]
    fn color_identity_within_deserializes_null_empty_and_colors() {
        let omitted: CardSearchQuery = serde_json::from_value(json!({})).unwrap();
        assert_eq!(omitted.color_identity_within, None);

        let null_val: CardSearchQuery =
            serde_json::from_value(json!({ "color_identity_within": Value::Null })).unwrap();
        assert_eq!(null_val.color_identity_within, None);

        let empty: CardSearchQuery =
            serde_json::from_value(json!({ "color_identity_within": [] })).unwrap();
        assert_eq!(empty.color_identity_within, Some(vec![]));

        let wu: CardSearchQuery =
            serde_json::from_value(json!({ "color_identity_within": ["White", "Blue"] })).unwrap();
        assert_eq!(
            wu.color_identity_within,
            Some(vec![ManaColor::White, ManaColor::Blue])
        );
    }
}
