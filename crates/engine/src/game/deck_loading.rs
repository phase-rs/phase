use crate::types::game_state::RandomDraw;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU8;
use std::sync::{Arc, OnceLock};

use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

use crate::database::mtgjson::hidden_face_key;
use crate::database::{CardDatabase, ComboTable};
use crate::game::bracket_estimate::{estimate_bracket, ComboDeclaration, CommanderBracketTier};
use crate::starter_decks::DeckData;
use crate::types::card::{CardFace, PrintedCardRef, Rarity, TokenImageRef};
use crate::types::card_printing::{
    deck_face_identity, CardPrinting, DeckFaceLookupName, DeckPrinting, DeckPrintingRecord,
    DeckSection, PositionedDeckFacePrintings, ReleasedCompanionPrinting, SharedPrinting,
};
use crate::types::card_type::{CardType, CoreType, Supertype};
use crate::types::display_only::DisplayOnly;
use crate::types::format::{CompanionSlot, WinRule};
use crate::types::game_state::{GameState, OutsideGameCardUse, PlayerDeckPool};
use crate::types::identifiers::CardId;
use crate::types::mana::{ManaColor, ManaCost};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

use super::deck_validation::pregame_chosen_colors;
use super::printed_cards::apply_card_face_to_object;
use super::zones::create_object;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckEntry {
    pub card: CardFace,
    pub count: u32,
}

impl DeckEntry {
    /// CR 202.3d + CR 709.4b: The single authority for building a `DeckEntry`
    /// from a database-resolved card face. Caches the combined off-stack mana
    /// value for a split card (the front-half `mana_cost` alone under-counts it)
    /// on `card.metadata.off_stack_mana_value_override`, so every consumer
    /// (companion checks, deck legality) reads the rules-correct value regardless
    /// of which half `card` holds. Routes through the shared
    /// `CardDatabase::off_stack_mana_value_for_face` seam and only stores the
    /// override when it actually differs (a split card), keeping `metadata` empty
    /// otherwise.
    ///
    /// Both the in-engine resolver (`resolve_names`) and the server transport
    /// resolver (`server_core::deck_resolve::resolve_entries`) construct entries
    /// through here, so the split-card override can never be silently skipped by
    /// a call site that clones a face directly.
    ///
    /// CR 712.6a + CR 710.2 + CR 716.4 + CR 709.4: the entry keeps the face its
    /// name resolved to as its identity and physical card, and caches the WHOLE
    /// card's off-stack characteristics (mana value, mana costs, type line) from
    /// the database's one off-stack authority (`off_stack_headers`): a
    /// double-faced, flip or adventurer card's front face, a split card's two
    /// halves combined. A deck listing Bala Ged Sanctuary is a mana-value-3
    /// sorcery to every deck-level check; a deck listing Desist has an instant
    /// and a sorcery.
    pub fn from_resolved_face(db: &CardDatabase, face: &CardFace, count: u32) -> Self {
        let mut card = face.clone();
        let combined = db.off_stack_mana_value_for_face(face);
        if combined != face.mana_cost.mana_value() {
            card.metadata.off_stack_mana_value_override = Some(combined);
        }
        // CR 709.4b: a split card keeps each half's cost for symbol-reading checks;
        // CR 712.6a: a card named by a back face reads its front face's cost.
        let costs = db.off_stack_mana_costs_for_face(face);
        if costs.as_slice() != std::slice::from_ref(&face.mana_cost) {
            card.metadata.off_stack_mana_costs = costs;
        }
        // CR 712.6a + CR 710.2 + CR 716.4: a card named by another face has its
        // front face's characteristics -- types, abilities, keywords, statics.
        if let Some(front) = db.off_stack_front_face_of(face) {
            card.metadata.off_stack_face = Some(Box::new(front.clone()));
        } else {
            // CR 709.4c: a split card has the card types of both halves.
            let card_type = db.off_stack_card_type_for_face(face);
            if card_type != face.card_type {
                card.metadata.off_stack_card_type = Some(card_type);
            }
        }
        // Star (Pentagram) seating: stamp the shared-oracle-id other face's
        // Star colours — the same shared-id lookup the validator's
        // `tiny_leaders_cost_faces` runs per decklist name, executed here
        // because this is where the `CardDatabase` is available. Load-time
        // recording is db-free, so without this stamp it could only read the
        // named face. The existing caches are insufficient for the pair-union:
        // `off_stack_front_face_of` returns `None` when the face IS the front,
        // `off_stack_mana_costs` carries costs not colours (Ormendahl's Black
        // is a `color_override`), and `off_stack_colors_for_face` is front-only
        // per CR 712.8a.
        if let Some(oracle_id) = face.scryfall_oracle_id.as_deref() {
            let printed_ref = PrintedCardRef {
                oracle_id: oracle_id.to_string(),
                face_name: face.name.clone(),
            };
            if let Some(other) = db.get_other_face_by_printed_ref(&printed_ref) {
                card.metadata.shared_oracle_other_face_colors =
                    super::star::star_face_colors(other).into_iter().collect();
            }
        }
        Self { card, count }
    }

    /// CR 712.6a + CR 710.2 + CR 716.4: the face whose characteristics this
    /// entry's whole card has off the battlefield and stack — the recorded front
    /// face of a double-faced, flip or adventurer card named by another face
    /// (cached on `card.metadata.off_stack_face` by `from_resolved_face`), else
    /// the named face. Deck-level checks read abilities, keywords and statics
    /// here; `card` stays the entry's identity and physical face. A split card's
    /// combined types, mana value and costs are `off_stack_card_type`,
    /// `off_stack_mana_value` and `off_stack_mana_costs`.
    pub fn off_stack_face(&self) -> &CardFace {
        self.card
            .metadata
            .off_stack_face
            .as_deref()
            .unwrap_or(&self.card)
    }

    /// CR 709.4c + CR 712.6a: This entry's OFF-STACK type line — both halves'
    /// card types, supertypes and subtypes for a split card (the combined override
    /// cached on `card.metadata.off_stack_card_type` by `from_resolved_face`),
    /// else `off_stack_face().card_type`: the front face's for a card named by
    /// another face, or the face's own. The single accessor
    /// deck-level checks (companion conditions, the draft workspace analysis)
    /// read for a card's types, as `off_stack_mana_value` is for mana value.
    pub fn off_stack_card_type(&self) -> &CardType {
        self.card
            .metadata
            .off_stack_card_type
            .as_ref()
            .unwrap_or(&self.off_stack_face().card_type)
    }

    /// CR 709.4b + CR 712.6a: the mana costs whose symbols this entry exposes —
    /// one per half for a split card, the front face's for a card named by
    /// another face (cached by `from_resolved_face`), else the face's own.
    /// The single accessor for effects that refer specifically to the symbols in
    /// a mana cost (Jegantha), as `off_stack_mana_value` is for mana value.
    pub fn off_stack_mana_costs(&self) -> &[ManaCost] {
        if self.card.metadata.off_stack_mana_costs.is_empty() {
            std::slice::from_ref(&self.card.mana_cost)
        } else {
            &self.card.metadata.off_stack_mana_costs
        }
    }

    /// CR 202.3d + CR 709.4b + CR 712.6a: This entry's OFF-STACK mana value — the
    /// load-time combined value of both halves for a split card, the front face's
    /// for a card named by another face (cached on
    /// `card.metadata.off_stack_mana_value_override` by `from_resolved_face`),
    /// else the face's own mana value. The single accessor deck-legality / companion
    /// checks read so they never depend on which half `card` is.
    pub fn off_stack_mana_value(&self) -> u32 {
        self.card
            .metadata
            .off_stack_mana_value_override
            .unwrap_or_else(|| self.card.mana_cost.mana_value())
    }
}

/// Lookup identity retained at resolution, indexed before command-zone netting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckEntryLookupName {
    pub section: DeckSection,
    pub entry_index: usize,
    pub name: String,
    /// One row index per original copy ordinal. A hole leaves that copy unstamped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_positions: Option<Vec<Option<usize>>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerDeckPayload {
    #[serde(default)]
    pub main_deck: Vec<DeckEntry>,
    #[serde(default)]
    pub sideboard: Vec<DeckEntry>,
    #[serde(default)]
    pub commander: Vec<DeckEntry>,
    /// CR 702.139a: a companion designated outside the deck. The loader keeps
    /// it only where `FormatConfig::companion_slot` provides a slot (the
    /// commander family, and Limited, where it is netted from the sideboard);
    /// Oathbreaker keeps its separate signature-spell slot.
    #[serde(default)]
    pub companion: Vec<DeckEntry>,
    /// CR 718.2: Optional supplementary Attraction deck (typically 10 cards).
    #[serde(default)]
    pub attraction_deck: Vec<DeckEntry>,
    /// CR 901.15a: Optional shared Planechase planar deck. Only
    /// `DeckPayload::player.planar_deck` is loaded as the communal deck.
    #[serde(default)]
    pub planar_deck: Vec<DeckEntry>,
    /// CR 904.3: Optional shared Archenemy scheme deck. Only the configured
    /// archenemy seat's payload is loaded as the scheme deck.
    #[serde(default)]
    pub scheme_deck: Vec<DeckEntry>,
    /// Unstable Contraptions: optional supplementary Contraption deck.
    #[serde(default)]
    pub contraption_deck: Vec<DeckEntry>,
    /// CR 103.2d: submitted constructed sheets or the sheets chosen for Limited play.
    #[serde(default)]
    pub sticker_sheets: Vec<String>,
    /// Oathbreaker RC: the signature spell (instant/sorcery within the
    /// Oathbreaker's color identity) placed in the command zone alongside
    /// the Oathbreaker. Empty for all non-Oathbreaker formats.
    #[serde(default)]
    pub signature_spell: Vec<DeckEntry>,
    /// The bracket this player's deck owner declared. `None` means undeclared,
    /// and is what payloads and fixtures that omit the field deserialize to.
    #[serde(default)]
    pub bracket_tier: Option<CommanderBracketTier>,
    /// The estimator's bracket floor. `None` means no estimate was taken, such as
    /// for a deck without a commander, a pre-phase payload, or a test fixture.
    /// AI code must never read `bracket_tier` directly; it reads the reconciled
    /// effective tier from the resulting [`crate::types::game_state::PlayerDeckPool`].
    #[serde(default)]
    pub estimated_bracket_tier: Option<CommanderBracketTier>,
    /// Normalized owner choices, display-only (CR 203.1 + CR 206.1).
    /// Resolvers bind these to the payload's entries before database-free loading.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::types::card_printing::deserialize_deck_printings"
    )]
    pub printings: Vec<DeckPrinting>,
    /// Display sleeve selected for the seat submitting this list.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::types::sleeve::deserialize_optional"
    )]
    pub sleeve: Option<crate::types::sleeve::SleeveRef>,
    /// Required correspondence for nonempty normalized printing streams.
    /// Legacy annotated payloads must be normalized with a database before loading.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub printing_entry_names: Vec<DeckEntryLookupName>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeckPayload {
    /// Original bounded booster source, separate from every player's deck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booster_pack_pool: Option<Vec<String>>,
    pub player: PlayerDeckPayload,
    pub opponent: PlayerDeckPayload,
    #[serde(default)]
    pub ai_decks: Vec<PlayerDeckPayload>,
    /// AI difficulty strings per AI seat (opponent-first, then `ai_decks`).
    /// Used by Tauri and server-core to gate cEDH validation on AI difficulty
    /// rather than deck bracket tier. Defaults to empty, which means no AI
    /// seat is cEDH and validation is skipped — safe backward-compat default.
    #[serde(default)]
    pub ai_difficulties: Vec<String>,
}

/// Lightweight deck format using card names only.
/// Resolved into a DeckPayload via a CardDatabase.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayerDeckList {
    pub main_deck: Vec<String>,
    #[serde(default)]
    pub sideboard: Vec<String>,
    #[serde(default)]
    pub commander: Vec<String>,
    /// Commander-family companion held outside the game's 100-card deck.
    #[serde(default)]
    pub companion: Vec<String>,
    #[serde(default)]
    pub attraction_deck: Vec<String>,
    #[serde(default)]
    pub planar_deck: Vec<String>,
    #[serde(default)]
    pub scheme_deck: Vec<String>,
    #[serde(default)]
    pub contraption_deck: Vec<String>,
    #[serde(default)]
    pub sticker_sheets: Vec<String>,
    /// Oathbreaker RC: the signature spell card name. Empty for all non-Oathbreaker formats.
    #[serde(default)]
    pub signature_spell: Vec<String>,
    /// The bracket this player's deck owner declared. `None` means undeclared,
    /// and is what payloads that predate this field deserialize to.
    #[serde(default)]
    pub bracket_tier: Option<CommanderBracketTier>,
    /// The deck owner's answer to the two-card-combo barometer. Defaults to
    /// `Undeclared` when omitted — every payload that predates this field is unanswered,
    /// which is deliberately NOT the same as a declared absence.
    #[serde(default)]
    pub combo_declaration: ComboDeclaration,
    /// The owner's explicit printing choices for this list's cards, keyed by
    /// section and name. Display-only (CR 203.1 + CR 206.1). Absent from the wire when
    /// empty; decoded by `deserialize_deck_printings`.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::types::card_printing::deserialize_deck_printings"
    )]
    pub printings: Vec<DeckPrinting>,
    /// Display sleeve selected for the seat submitting this list.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::types::sleeve::deserialize_optional"
    )]
    pub sleeve: Option<crate::types::sleeve::SleeveRef>,
}

/// `DeckData` (the wire deck) and `PlayerDeckList` (the engine's name-only seat list)
/// carry the same fields. These conversions are the single authority between them:
/// each destructures its source and builds its target without `..`, so a field added
/// to either type is a build error here, not a value one transport silently drops.
impl From<DeckData> for PlayerDeckList {
    fn from(deck: DeckData) -> Self {
        let DeckData {
            main_deck,
            sideboard,
            commander,
            companion,
            attraction_deck,
            planar_deck,
            scheme_deck,
            contraption_deck,
            sticker_sheets,
            signature_spell,
            bracket_tier,
            combo_declaration,
            printings,
            sleeve,
        } = deck;
        Self {
            main_deck,
            sideboard,
            commander,
            companion,
            attraction_deck,
            planar_deck,
            scheme_deck,
            contraption_deck,
            sticker_sheets,
            signature_spell,
            bracket_tier,
            combo_declaration,
            printings,
            sleeve,
        }
    }
}

impl From<PlayerDeckList> for DeckData {
    fn from(list: PlayerDeckList) -> Self {
        let PlayerDeckList {
            main_deck,
            sideboard,
            commander,
            companion,
            attraction_deck,
            planar_deck,
            scheme_deck,
            contraption_deck,
            sticker_sheets,
            signature_spell,
            bracket_tier,
            combo_declaration,
            printings,
            sleeve,
        } = list;
        Self {
            main_deck,
            sideboard,
            commander,
            companion,
            attraction_deck,
            planar_deck,
            scheme_deck,
            contraption_deck,
            sticker_sheets,
            signature_spell,
            bracket_tier,
            combo_declaration,
            printings,
            sleeve,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeckList {
    /// Original bounded booster source; preserve order, copies, and empty lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub booster_pack_pool: Option<Vec<String>>,
    pub player: PlayerDeckList,
    pub opponent: PlayerDeckList,
    #[serde(default)]
    pub ai_decks: Vec<PlayerDeckList>,
    /// AI difficulty strings per seat, in the same order as the AI seats
    /// (opponent first, then `ai_decks`). Used by the WASM bridge and Tauri
    /// commands to gate cEDH bracket validation on AI difficulty rather than
    /// deck bracket tier: validation fires only when any AI seat is `"CEDH"`.
    /// Old payloads that omit this field deserialize as an empty vec, which
    /// means no AI seat is cEDH and validation is skipped — safe default.
    #[serde(default)]
    pub ai_difficulties: Vec<String>,
    /// Every set whose draft boosters the draft behind this deck CONTAINED.
    /// Empty means constructed play — there is no draft behind the deck.
    ///
    /// CR 903.13f(3): "If the draft contained draft boosters from Commander
    /// Masters, any card which can be a player's commander by itself and whose
    /// color identity includes one or fewer colors is considered to have the
    /// partner ability for the purposes of deckbuilding." (See CR 702.124,
    /// "Partner.") This field is what decides whether that grant is in force.
    ///
    /// Plural because CR 903.13's conditions are about CONTAINMENT: a draft
    /// that opened boosters from several sets satisfies each named set's
    /// condition independently, so a mixed draft must carry every set it
    /// contained rather than one chosen representative.
    ///
    /// Old payloads that omit the field deserialize as empty, which is the
    /// constructed-play value and therefore the safe default; ones that wrote
    /// the pre-multi-set `draft_set_code` string restore as a one-set draft.
    #[serde(
        default,
        alias = "draft_set_code",
        deserialize_with = "deserialize_draft_set_codes"
    )]
    pub draft_set_codes: Vec<String>,
}

/// Accept the three spellings a draft's contained sets reach a deck payload in:
/// the `draft_set_codes` array a multi-set draft writes, the single
/// `draft_set_code` string every pre-multi-set producer wrote, and `null` /
/// absent for constructed play.
///
/// Public because the same three shapes arrive at a second boundary —
/// `DeckCompatibilityRequest::draft_set_codes` — and one deserializer owning
/// all of them beats each boundary re-deciding what a legacy payload meant.
/// Mirrors `draft_core::types::deserialize_set_codes`, which does the same job
/// for `DraftSource::Set` snapshots, with the additional `null` arm this
/// boundary needs because its predecessor field was an `Option`.
pub fn deserialize_draft_set_codes<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DraftSetCodes {
        Absent,
        Single(String),
        Sequence(Vec<String>),
    }

    Ok(match DraftSetCodes::deserialize(deserializer)? {
        DraftSetCodes::Absent => Vec::new(),
        DraftSetCodes::Single(code) => vec![code],
        DraftSetCodes::Sequence(codes) => codes,
    })
}

/// Resolve a flat name list into DeckEntry entries using the card database.
/// Groups duplicate names and skips unresolvable names.
///
/// CR 709.2 / CR 712.1: grouping compares the RESOLVED face name, never the
/// caller's raw spelling. A decklist may name one physical card by its
/// composite name (`"Fire // Ice"`), its glued composite (`"Fire//Ice"`), its
/// front-face name (`"Fire"`), or an unaccented alias, and every one of those
/// is one copy of the same card. Comparing the already-resolved
/// `entry.card.name` against the raw input would never match those spellings
/// against each other and would emit several `DeckEntry` values for one card —
/// the same name-identity error `deck_validation::same_card` documents.
/// `db.get_face_by_name` performs the resolution (it routes through
/// `CardDatabase::lookup_key`), so the comparison must happen after it.
fn resolve_names(db: &CardDatabase, names: &[String]) -> Vec<DeckEntry> {
    let mut entries: Vec<DeckEntry> = Vec::new();
    for name in names {
        let Some(face) = db.get_face_by_name(name) else {
            continue;
        };
        if let Some(index) = entries
            .iter()
            .position(|entry| entry.card.name.eq_ignore_ascii_case(&face.name))
        {
            entries[index].count += 1;
        } else {
            // CR 202.3d + CR 709.4b: build through the single authority so the
            // split-card off-stack override is stamped consistently with the
            // server transport resolver.
            entries.push(DeckEntry::from_resolved_face(db, face, 1));
        }
    }
    entries
}

/// A lookup key that resolves back to this exact face, including homonyms.
pub fn round_trip_name(db: &CardDatabase, face: &CardFace) -> String {
    let Some(oracle_id) = face.scryfall_oracle_id.as_deref() else {
        return face.name.clone();
    };
    match db.get_face_by_name(&face.name) {
        Some(found) if found.scryfall_oracle_id.as_deref() == Some(oracle_id) => face.name.clone(),
        Some(_) | None => hidden_face_key(&face.name.to_lowercase(), oracle_id),
    }
}

fn section_entries(payload: &PlayerDeckPayload, section: DeckSection) -> &[DeckEntry] {
    match section {
        DeckSection::MainDeck => &payload.main_deck,
        DeckSection::Sideboard => &payload.sideboard,
        DeckSection::Commander => &payload.commander,
        DeckSection::Companion => &payload.companion,
        DeckSection::AttractionDeck => &payload.attraction_deck,
        DeckSection::PlanarDeck => &payload.planar_deck,
        DeckSection::SchemeDeck => &payload.scheme_deck,
        DeckSection::ContraptionDeck => &payload.contraption_deck,
        DeckSection::SignatureSpell => &payload.signature_spell,
        DeckSection::Unknown => &[],
    }
}

fn section_index(section: DeckSection) -> usize {
    match section {
        DeckSection::MainDeck => 0,
        DeckSection::Sideboard => 1,
        DeckSection::Commander => 2,
        DeckSection::Companion => 3,
        DeckSection::AttractionDeck => 4,
        DeckSection::PlanarDeck => 5,
        DeckSection::SchemeDeck => 6,
        DeckSection::ContraptionDeck => 7,
        DeckSection::SignatureSpell => 8,
        DeckSection::Unknown => 9,
    }
}

/// Where the printing budget loop takes round-trip lookup names from. Deck ingress
/// resolves them through the card database; the between-games rebind reads them from
/// the seat's retained record, so it needs no database (CR 203.1 + CR 206.1:
/// display-only, so a missing database never changes a deck).
#[derive(Clone, Copy)]
enum LookupNames<'a> {
    Database(&'a CardDatabase),
    /// Names come from `DeckPrintingRecord::lookup_name`, a scan of the record's bound
    /// (section, face) entries, so each lookup is linear in them (see `bind_printing_rows`).
    Retained(&'a DeckPrintingRecord),
}

impl<'a> LookupNames<'a> {
    /// `row` renamed to the round-trip name it binds under, or `None` when it names no card.
    fn canonical_row(self, mut row: DeckPrinting) -> Option<DeckPrinting> {
        match self {
            Self::Database(db) => {
                let face = db.get_face_by_name(&row.name)?;
                row.name = round_trip_name(db, face);
                Some(row)
            }
            // Retained rows already carry the round-trip name normalization wrote.
            Self::Retained(_) => Some(row),
        }
    }

    /// The round-trip name `section`'s rows use for `face`: borrowed from the record when
    /// retained (no allocation), owned when `round_trip_name` builds it.
    fn entry_name(self, section: DeckSection, face: &CardFace) -> Option<Cow<'a, str>> {
        match self {
            Self::Database(db) => Some(Cow::Owned(round_trip_name(db, face))),
            Self::Retained(record) => record.lookup_name(section, face).map(Cow::Borrowed),
        }
    }
}

/// The copies a section's entries hold under one round-trip name.
struct NameBudget {
    remaining: u64,
    /// Indices of the entries named so, ascending. Taken (left empty) when the name's
    /// bindings are emitted at its first row, so an empty vector means "already emitted".
    entries: Vec<usize>,
}

/// Every entry of `section` resolved to its lookup name once, grouped by name.
fn section_budgets<'a>(
    payload: &PlayerDeckPayload,
    section: DeckSection,
    names: LookupNames<'a>,
) -> HashMap<Cow<'a, str>, NameBudget> {
    let mut budgets: HashMap<Cow<'a, str>, NameBudget> = HashMap::new();
    for (entry_index, entry) in section_entries(payload, section).iter().enumerate() {
        if let Some(name) = names.entry_name(section, &entry.card) {
            let budget = budgets.entry(name).or_insert_with(|| NameBudget {
                remaining: 0,
                entries: Vec::new(),
            });
            budget.remaining += u64::from(entry.count);
            budget.entries.push(entry_index);
        }
    }
    budgets
}

/// True when `row` can bind at all: a known section, at least one copy, and a name, set
/// code and collector number that are non-empty and free of control characters. The one
/// filter for deck ingress and for a continuation's allocation.
fn is_admissible_printing_row(row: &DeckPrinting) -> bool {
    row.section != DeckSection::Unknown
        && row.count != 0
        && [
            &row.name,
            &row.printing.set_code,
            &row.printing.collector_number,
        ]
        .into_iter()
        .all(|s| !s.is_empty() && !s.chars().any(char::is_control))
}

/// CR 203.1 + CR 206.1: replace `payload`'s rows and bindings with `rows` bound to its
/// entries. Invalid rows disappear. Each (section, round-trip name) row stream is clamped,
/// in row order, to the copies its entries hold. A row left with nothing to bind is
/// dropped. Never changes deck rules or counts.
///
/// Cost: one map probe per row, plus one name resolution per entry of each section that
/// has a row. With the retained authority that resolution scans the record's bound faces
/// (`LookupNames::Retained`), so a section costs O(entries x bound faces): quadratic in
/// the distinct cards of one deck, which is at most a few hundred, and run once per game
/// rebuild. No name is allocated per probe.
fn bind_printing_rows<'a>(
    payload: &mut PlayerDeckPayload,
    rows: impl IntoIterator<Item = DeckPrinting>,
    names: LookupNames<'a>,
) {
    payload.printings.clear();
    payload.printing_entry_names.clear();
    let mut budgets: [Option<HashMap<Cow<'a, str>, NameBudget>>; 10] =
        std::array::from_fn(|_| None);
    for row in rows {
        if !is_admissible_printing_row(&row) {
            continue;
        }
        let Some(mut row) = names.canonical_row(row) else {
            continue;
        };
        let section = budgets[section_index(row.section)]
            .get_or_insert_with(|| section_budgets(payload, row.section, names));
        let Some(budget) = section.get_mut(row.name.as_str()) else {
            continue;
        };
        // The name's bindings are emitted at its first row; later rows find the vector empty.
        let unbound_entries = std::mem::take(&mut budget.entries);
        if budget.remaining > 0 {
            payload
                .printing_entry_names
                .extend(
                    unbound_entries
                        .into_iter()
                        .map(|entry_index| DeckEntryLookupName {
                            row_positions: None,
                            section: row.section,
                            entry_index,
                            name: row.name.clone(),
                        }),
                );
        }
        row.count = u64::from(row.count).min(budget.remaining) as u32;
        if row.count != 0 {
            budget.remaining -= u64::from(row.count);
            row.printing.automatic_art_catalog_version = None;
            payload.printings.push(row);
        }
    }
}

/// Normalize annotation validity and bind surviving streams to resolved entries.
/// Invalid choices silently disappear; they never change deck rules or counts.
/// CR 203.1 + CR 206.1: illustration and expansion symbol have no game effect.
pub fn normalize_deck_printings(db: &CardDatabase, payload: &mut PlayerDeckPayload) {
    let submitted = std::mem::take(&mut payload.printings);
    bind_printing_rows(payload, submitted, LookupNames::Database(db));
}

/// A physical occurrence in an accepted Limited pool, including legacy
/// occurrences whose printing was never recorded.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedLimitedCopy {
    pub name: String,
    pub printing: Option<CardPrinting>,
}

/// An ordered main-deck slot uses a physical occurrence or an added basic.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AcceptedLimitedSlot {
    Physical(AcceptedLimitedCopy),
    Virtual,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptedLimitedRegistration {
    pub main_slots: Vec<AcceptedLimitedSlot>,
    pub sideboard: Vec<AcceptedLimitedCopy>,
    pub companion_index: Option<usize>,
}

/// Technical slot budget for exact Limited registrations. The local builder
/// supports 1,000 virtual basics plus an entire four-seat shared-stack pool
/// (eight packs per seat of up to 255 cards each).
pub const MAX_ACCEPTED_LIMITED_SLOTS: usize = 1_000 + 4 * 8 * u8::MAX as usize;

/// Resolve an accepted Limited registration with its original copy ordinals.
/// Update the name-list projection to the playable inclusive sideboard for
/// callers that also run name-based deck legality checks.
pub fn resolve_accepted_limited_registration(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &mut PlayerDeckList,
    format: &crate::types::format::FormatConfig,
    registration: &AcceptedLimitedRegistration,
) -> Result<PlayerDeckPayload, String> {
    let AcceptedLimitedRegistration {
        main_slots,
        sideboard,
        companion_index,
    } = registration;
    // CR 100.2b + CR 100.5: Ordinary Limited decks have a minimum size and no rules maximum.
    if main_slots.len() != list.main_deck.len()
        || main_slots.len() > MAX_ACCEPTED_LIMITED_SLOTS
        || sideboard.len() > MAX_ACCEPTED_LIMITED_SLOTS
    {
        return Err("Invalid accepted Limited registration size".into());
    }
    if companion_index.is_some_and(|index| index >= sideboard.len()) {
        return Err("Accepted companion index is outside the sideboard".into());
    }

    let mut playable = Vec::new();
    let mut designated = None;
    for (index, copy) in sideboard.iter().enumerate() {
        // CR 100.4b + CR 407.3: only the playable Limited complement
        // enters the sideboard, which includes the designated companion.
        let excluded = crate::database::removed_cards::is_removed_offensive_card(&copy.name)
            || db
                .get_face_by_name(&copy.name)
                .is_some_and(|face| !crate::game::ante_policy_admits_face(format, face));
        if excluded {
            if *companion_index == Some(index) {
                return Err(format!(
                    "Excluded card designated as companion: {}",
                    copy.name
                ));
            }
            continue;
        }
        if *companion_index == Some(index) {
            designated = Some(playable.len());
        }
        playable.push(copy);
    }

    let mut positions = Vec::new();
    let mut virtual_positions = HashSet::new();
    let main = resolve_accepted_section(
        db,
        AcceptedSection::MainDeck,
        list.main_deck
            .iter()
            .map(String::as_str)
            .zip(main_slots.iter().map(|slot| match slot {
                AcceptedLimitedSlot::Physical(copy) => Some(copy),
                AcceptedLimitedSlot::Virtual => None,
            })),
        None,
        &mut positions,
        &mut virtual_positions,
    )?;
    let companion_copy = designated.map(|index| playable[index]);
    if list.companion.len() != usize::from(companion_copy.is_some()) {
        return Err("Accepted designation does not match submitted companion".into());
    }
    let companion = resolve_accepted_section(
        db,
        AcceptedSection::Companion,
        list.companion
            .iter()
            .map(String::as_str)
            .zip(companion_copy.map(Some)),
        None,
        &mut positions,
        &mut virtual_positions,
    )?;
    let side = resolve_accepted_section(
        db,
        AcceptedSection::Sideboard,
        playable
            .iter()
            .map(|copy| (copy.name.as_str(), Some(*copy))),
        designated,
        &mut positions,
        &mut virtual_positions,
    )?;
    list.sideboard = playable.iter().map(|copy| copy.name.clone()).collect();
    let mut payload = resolve_seat_deck_list_entries(
        db,
        combos,
        list,
        "accepted_limited",
        [main, side, companion],
    );
    let trusted_rows: Vec<_> = positions
        .iter()
        .map(|position| position.row.clone())
        .collect();
    crate::types::card_printing::validate_deck_printings_bounds(
        "accepted printings",
        &trusted_rows,
    )?;
    bind_trusted_deck_printings_with_art_slots(
        db,
        &mut payload,
        CompanionSlot::LimitedPool,
        positions,
        Some(&virtual_positions),
    )?;
    Ok(payload)
}

enum AcceptedSection {
    MainDeck,
    Sideboard,
    Companion,
}

fn resolve_accepted_section<'a>(
    db: &CardDatabase,
    section: AcceptedSection,
    slots: impl Iterator<Item = (&'a str, Option<&'a AcceptedLimitedCopy>)>,
    designated: Option<usize>,
    positions: &mut Vec<TrustedPrintingPosition>,
    virtual_positions: &mut HashSet<(usize, usize)>,
) -> Result<Vec<DeckEntry>, String> {
    let (section, label) = match section {
        AcceptedSection::MainDeck => (DeckSection::MainDeck, "main"),
        AcceptedSection::Sideboard => (DeckSection::Sideboard, "sideboard"),
        AcceptedSection::Companion => (DeckSection::Companion, "companion"),
    };
    let mut indices = HashMap::new();
    let mut entries: Vec<DeckEntry> = Vec::new();
    let mut designated_entry = None;
    for (index, (name, copy)) in slots.enumerate() {
        let face = db
            .get_face_by_name(name)
            .ok_or_else(|| format!("Unresolvable card names: {label}:{name}"))?;
        let identity = deck_face_identity(face);
        if let Some(copy) = copy {
            let copy_face = db
                .get_face_by_name(&copy.name)
                .ok_or_else(|| format!("Unresolvable card names: {label}:{}", copy.name))?;
            if deck_face_identity(copy_face) != identity {
                return Err("Trusted copy does not match submitted card".into());
            }
        // CR 100.2b: basic lands may be added to the opened Limited pool.
        } else if !face.card_type.supertypes.contains(&Supertype::Basic)
            || !face.card_type.core_types.contains(&CoreType::Land)
        {
            return Err(format!(
                "Virtual Limited occurrence is not a basic land: {name}"
            ));
        }
        let entry_index = *indices.entry(identity).or_insert_with(|| {
            let entry_index = entries.len();
            entries.push(DeckEntry::from_resolved_face(db, face, 0));
            entry_index
        });
        let entry = &mut entries[entry_index];
        let ordinal = entry.count as usize;
        entry.count += 1;
        if designated == Some(index) {
            // Keep inclusive capacity, but skip this copy in the residual stream.
            designated_entry = Some(entry_index);
            continue;
        }
        match copy {
            Some(copy) => {
                if let Some(printing) = &copy.printing {
                    positions.push(TrustedPrintingPosition {
                        entry_index,
                        ordinal: ordinal - usize::from(designated_entry == Some(entry_index)),
                        row: DeckPrinting {
                            section,
                            name: copy.name.clone(),
                            count: 1,
                            printing: printing.clone(),
                        },
                    });
                }
            }
            None => {
                virtual_positions.insert((entry_index, ordinal));
            }
        }
    }
    Ok(entries)
}

/// A trusted single-copy annotation at a resolved entry's original ordinal.
pub struct TrustedPrintingPosition {
    pub entry_index: usize,
    pub ordinal: usize,
    pub row: DeckPrinting,
}

/// Bind accepted Limited copies before filling remaining main-deck slots with owner art.
/// The payload supplies the name and capacity budget. An inconsistent trusted position
/// rejects the resolution, while unusable owner rows are discarded by normal admission.
pub fn bind_trusted_deck_printings(
    db: &CardDatabase,
    payload: &mut PlayerDeckPayload,
    companion_slot: CompanionSlot,
    positions: impl IntoIterator<Item = TrustedPrintingPosition>,
) -> Result<(), String> {
    bind_trusted_deck_printings_with_art_slots(db, payload, companion_slot, positions, None)
}

fn bind_trusted_deck_printings_with_art_slots(
    db: &CardDatabase,
    payload: &mut PlayerDeckPayload,
    companion_slot: CompanionSlot,
    positions: impl IntoIterator<Item = TrustedPrintingPosition>,
    virtual_positions: Option<&HashSet<(usize, usize)>>,
) -> Result<(), String> {
    const EXACT_SECTIONS: [DeckSection; 3] = [
        DeckSection::MainDeck,
        DeckSection::Sideboard,
        DeckSection::Companion,
    ];

    match payload.companion.as_slice() {
        [] => {}
        [entry]
            if companion_slot == CompanionSlot::LimitedPool
                && entry.count == 1
                && face_capacity(&payload.sideboard, &entry.card) > 0 => {}
        _ => {
            return Err(
                "Trusted Limited companion must be one copy from the inclusive sideboard".into(),
            )
        }
    }

    let mut bindings = Vec::new();
    let mut entry_bindings = HashMap::new();
    let mut main_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for section in EXACT_SECTIONS {
        for (entry_index, entry) in section_entries(payload, section).iter().enumerate() {
            let name = round_trip_name(db, &entry.card);
            let index = bindings.len();
            entry_bindings.insert((section_index(section), entry_index), index);
            if section == DeckSection::MainDeck {
                main_by_name.entry(name.clone()).or_default().push(index);
            }
            bindings.push(DeckEntryLookupName {
                section,
                entry_index,
                name,
                row_positions: Some(vec![None; entry.count as usize]),
            });
        }
    }

    let mut art_positions = HashSet::new();
    if let Some(virtual_positions) = virtual_positions {
        for &(entry, ordinal) in virtual_positions {
            art_positions.insert((
                entry_bindings[&(section_index(DeckSection::MainDeck), entry)],
                ordinal,
            ));
        }
    }
    let art_positions = &art_positions;
    let mut rows = Vec::new();
    for TrustedPrintingPosition {
        entry_index,
        ordinal,
        row,
    } in positions
    {
        if !is_admissible_printing_row(&row) || row.count != 1 {
            return Err("Invalid trusted printing row".into());
        }
        let Some(&index) = entry_bindings.get(&(section_index(row.section), entry_index)) else {
            return Err("Trusted printing entry is out of bounds".into());
        };
        let row = LookupNames::Database(db)
            .canonical_row(row)
            .filter(|row| row.name == bindings[index].name)
            .ok_or("Trusted printing name does not match its entry")?;
        let slot = bindings[index]
            .row_positions
            .as_mut()
            .and_then(|positions| positions.get_mut(ordinal))
            .ok_or("Trusted printing ordinal is out of bounds")?;
        if slot.is_some() {
            return Err("Duplicate trusted printing position".into());
        }
        *slot = Some(rows.len());
        let mut row = row;
        row.printing.automatic_art_catalog_version = None;
        rows.push(row);
    }

    normalize_deck_printings(db, payload);
    let mut uncovered: HashMap<_, _> = main_by_name
        .into_iter()
        .map(|(name, indices)| {
            let slots = indices
                .into_iter()
                .flat_map(|index| {
                    bindings[index]
                        .row_positions
                        .iter()
                        .flatten()
                        .enumerate()
                        .filter_map(move |(ordinal, row)| {
                            (row.is_none()
                                && (virtual_positions.is_none()
                                    || art_positions.contains(&(index, ordinal))))
                            .then_some((index, ordinal))
                        })
                })
                .collect::<Vec<_>>();
            (name, slots.into_iter())
        })
        .collect();

    for mut row in std::mem::take(&mut payload.printings) {
        if row.section == DeckSection::MainDeck {
            if let Some(slots) = uncovered.get_mut(&row.name) {
                row.printing.finish = None;
                for (index, ordinal) in slots.take(row.count as usize) {
                    bindings[index].row_positions.as_mut().unwrap()[ordinal] = Some(rows.len());
                    rows.push(DeckPrinting {
                        count: 1,
                        ..row.clone()
                    });
                }
            }
        } else if !EXACT_SECTIONS.contains(&row.section) {
            rows.push(row);
        }
    }
    payload.printings = rows;
    payload
        .printing_entry_names
        .retain(|binding| !EXACT_SECTIONS.contains(&binding.section));
    payload.printing_entry_names.extend(bindings);
    validate_printing_bindings(payload);
    Ok(())
}

/// CR 100.4: the two lists a sideboard submission repartitions. Owner printings carry
/// between these and no other sections.
const PLAYABLE_PRINTING_SECTIONS: [DeckSection; 2] =
    [DeckSection::MainDeck, DeckSection::Sideboard];

/// `count` consecutive copies of one registered row's printing.
struct PrintingSpan<'a> {
    count: u32,
    printing: Option<&'a CardPrinting>,
}

/// One face's printings for a continuation, indexed like `PLAYABLE_PRINTING_SECTIONS`.
struct PlayablePrintingAllocation<'a> {
    /// What each section's copies bind, up to that section's capacity.
    streams: [Vec<PrintingSpan<'a>>; 2],
    /// The registered rows of each section that no copy bound this game, in row order.
    /// Counts exclude copies assigned to either stream, including the assigned portion
    /// of a split row, so reading on into them never offers a registered copy twice.
    unabsorbed: [Vec<PrintingSpan<'a>>; 2],
}

/// CR 100.4 + CR 203.1 + CR 206.1: `face`'s printing stream for each playable section,
/// given the copies each holds this game (`capacities`, indexed like
/// `PLAYABLE_PRINTING_SECTIONS`). A section binds its own registered rows first, in row
/// order, up to its capacity. The rows that clamp cuts off then fill the other section's
/// remaining copies, in the donor's row order. The unabsorbed suffixes stay in their
/// original section and row order. The continuation sideboard reader appends the
/// sideboard suffix first, then the main-deck suffix, for copies released into the
/// ordinary sideboard after deck loading. Admissible rows from unambiguous streams
/// bind when they fit the effective capacity and the destination key can be emitted.
/// Returning to the original partition restores local bindings when each stream fits
/// its section. A key shared by distinct faces contributes no local or overflow rows.
/// Display-only: no rules path reads the result.
fn allocate_playable_printings<'a>(
    record: &'a DeckPrintingRecord,
    face: &CardFace,
    capacities: [u64; 2],
) -> PlayablePrintingAllocation<'a> {
    let mut vacancies = capacities;
    let mut streams: [_; 2] = std::array::from_fn(|_| Vec::new());
    let mut overflow: [_; 2] = std::array::from_fn(|_| Vec::new());
    for (index, section) in PLAYABLE_PRINTING_SECTIONS.into_iter().enumerate() {
        let Some(name) = record.unambiguous_lookup_name(section, face) else {
            continue;
        };
        let positioned = (section == DeckSection::Sideboard)
            .then(|| record.positioned_rows(section, face))
            .flatten();
        // Trusted sideboard positions were bound against the inclusive sideboard.
        // The dedicated occurrence leaves one trailing spare slot in that binding.
        let positional_spans = positioned.into_iter().flat_map(|placement| {
            let spare = usize::from(
                record
                    .positioned_face(DeckSection::Companion, face)
                    .is_some(),
            );
            (0..placement.rows.len().saturating_sub(spare) as u32).map(|ordinal| PrintingSpan {
                count: 1,
                printing: record.printing_of(section, face, ordinal),
            })
        });
        let stream_spans = record
            .rows_named(section, positioned.is_none().then_some(name))
            .filter(|row| is_admissible_printing_row(row))
            .map(|row| PrintingSpan {
                count: row.count,
                printing: Some(&row.printing),
            });
        let original = positional_spans.chain(stream_spans);
        for span in original {
            let count = vacancies[index].min(u64::from(span.count)) as u32;
            if count > 0 {
                streams[index].push(PrintingSpan { count, ..span });
                vacancies[index] -= u64::from(count);
            }
            if count < span.count {
                overflow[index].push(PrintingSpan {
                    count: span.count - count,
                    ..span
                });
            }
        }
    }
    // Reversed, each section meets the other's overflow: main takes the sideboard's.
    for (index, donor) in overflow.iter_mut().rev().enumerate() {
        for span in donor.iter_mut() {
            if vacancies[index] == 0 {
                break;
            }
            let count = vacancies[index].min(u64::from(span.count)) as u32;
            streams[index].push(PrintingSpan { count, ..*span });
            vacancies[index] -= u64::from(count);
            span.count -= count;
        }
        donor.retain(|span| span.count > 0);
    }
    PlayablePrintingAllocation {
        streams,
        unabsorbed: overflow,
    }
}

/// The copies of `face` in `entries`, by face identity (never by raw name).
fn face_capacity(entries: &[DeckEntry], face: &CardFace) -> u64 {
    let identity = deck_face_identity(face);
    entries
        .iter()
        .filter(|entry| deck_face_identity(&entry.card) == identity)
        .map(|entry| u64::from(entry.count))
        .sum()
}

/// CR 100.4b + CR 702.139a: reserve the original exact Limited designation once,
/// using the effective registration after the dedicated slot has been netted out.
fn continuation_designation(
    record: &DeckPrintingRecord,
    face: &CardFace,
    companion: &[DeckEntry],
    [main, sideboard]: [u64; 2],
) -> Option<(usize, u64)> {
    record.positioned_face(DeckSection::Companion, face)?;
    if face_capacity(companion, face) > 0 {
        return None;
    }
    sideboard
        .checked_sub(1)
        .map(|ordinal| (1, ordinal))
        .or_else(|| main.checked_sub(1).map(|ordinal| (0, ordinal)))
}

fn continuation_allocation<'a>(
    record: &'a DeckPrintingRecord,
    face: &CardFace,
    companion: &[DeckEntry],
    mut capacities: [u64; 2],
) -> PlayablePrintingAllocation<'a> {
    let designation = continuation_designation(record, face, companion, capacities);
    if let Some((section, ordinal)) = designation {
        capacities[section] = ordinal;
    }
    let mut allocation = allocate_playable_printings(record, face, capacities);
    if let Some((section, ordinal)) = designation {
        let stream = &mut allocation.streams[section];
        let allocated: u64 = stream.iter().map(|span| u64::from(span.count)).sum();
        if allocated < ordinal {
            stream.push(PrintingSpan {
                count: (ordinal - allocated) as u32,
                printing: None,
            });
        }
        stream.push(PrintingSpan {
            count: 1,
            printing: record.printing_of(DeckSection::Companion, face, 0),
        });
    }
    allocation
}

/// CR 100.4: continuation binding uses the effective playable partition and the
/// immutable registration. Other sections retain their section-local bindings.
fn bind_continuation_printings(
    seat: &mut PlayerDeckPayload,
    record: Option<&DeckPrintingRecord>,
    sideboard_policy: crate::types::format::SideboardPolicy,
) {
    let Some(record) = record else {
        seat.printings.clear();
        seat.printing_entry_names.clear();
        return;
    };
    let sections = PLAYABLE_PRINTING_SECTIONS;
    let rows = record.rows().iter();
    if sideboard_policy == crate::types::format::SideboardPolicy::Forbidden {
        bind_printing_rows(seat, rows.cloned(), LookupNames::Retained(record));
        return;
    }
    bind_printing_rows(
        seat,
        rows.filter(|row| !sections.contains(&row.section)).cloned(),
        LookupNames::Retained(record),
    );

    let lists = [seat.main_deck.as_slice(), seat.sideboard.as_slice()];
    let mut capacities = HashMap::<_, [u64; 2]>::new();
    let mut indexes = std::array::from_fn::<_, 2, _>(|section| {
        let mut by_face = HashMap::<_, Vec<usize>>::new();
        for (index, entry) in lists[section].iter().enumerate() {
            let identity = deck_face_identity(&entry.card);
            by_face.entry(identity).or_default().push(index);
            capacities.entry(identity).or_default()[section] += u64::from(entry.count);
        }
        by_face
    });

    let mut rows = Vec::new();
    let mut bindings = Vec::new();
    let mut allocations = HashMap::new();
    for (index, (section, entries)) in sections.into_iter().zip(lists).enumerate() {
        let local_names: HashSet<_> = entries
            .iter()
            .filter_map(|entry| record.unambiguous_lookup_name(section, &entry.card))
            .collect();
        for entry in entries {
            let identity = deck_face_identity(&entry.card);
            let Some(entry_indexes) = indexes[index].remove(&identity) else {
                continue;
            };
            let allocation = allocations.entry(identity).or_insert_with(|| {
                continuation_allocation(record, &entry.card, &seat.companion, capacities[&identity])
            });
            let stream = std::mem::take(&mut allocation.streams[index]);
            if stream.is_empty() {
                continue;
            }
            let name = if let Some(name) = record.unambiguous_lookup_name(section, &entry.card) {
                name
            } else {
                let donor_name = record
                    .unambiguous_lookup_name(sections[1 - index], &entry.card)
                    .or_else(|| {
                        record.unambiguous_lookup_name(DeckSection::Companion, &entry.card)
                    });
                let Some(donor_name) = donor_name.filter(|name| !local_names.contains(name)) else {
                    continue;
                };
                donor_name
            };
            let mut positions = Vec::new();
            let positioned = record
                .positioned_face(DeckSection::Companion, &entry.card)
                .is_some();
            for span in stream {
                let copies = if positioned { span.count } else { 1 };
                for _ in 0..copies {
                    let row = span.printing.map(|printing| {
                        let mut printing = printing.clone();
                        printing.automatic_art_catalog_version = None;
                        let row_index = seat.printings.len() + rows.len();
                        rows.push(DeckPrinting {
                            section,
                            name: name.to_string(),
                            count: if positioned { 1 } else { span.count },
                            printing,
                        });
                        row_index
                    });
                    if positioned {
                        positions.push(row);
                    }
                }
            }
            if positioned {
                positions.resize(capacities[&identity][index] as usize, None);
            }
            let mut positions = positions.into_iter();
            bindings.extend(
                entry_indexes
                    .into_iter()
                    .map(|entry_index| DeckEntryLookupName {
                        row_positions: positioned.then(|| {
                            positions
                                .by_ref()
                                .take(entries[entry_index].count as usize)
                                .collect()
                        }),
                        section,
                        entry_index,
                        name: name.to_string(),
                    }),
            );
        }
    }
    seat.printings.extend(rows);
    seat.printing_entry_names.extend(bindings);
}

/// Resolve a single player's deck list (name-only) into a `PlayerDeckPayload`
/// using a `CardDatabase` for lookup. Unresolvable names are silently skipped.
///
/// The `bracket_tier` is taken from `list.bracket_tier`, while the estimator's
/// floor is computed from the complete `PlayerDeckList`. Callers that need a
/// specific declared tier set it on the list before calling.
///
/// Printing choices are normalized and bound to resolved entries.
pub fn resolve_player_deck_list(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &PlayerDeckList,
) -> PlayerDeckPayload {
    resolve_seat_deck_list(db, combos, list, "player")
}

/// `resolve_player_deck_list` with the seat label the estimator's trace carries.
fn resolve_seat_deck_list(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &PlayerDeckList,
    seat: &str,
) -> PlayerDeckPayload {
    let mut payload = resolve_seat_deck_list_entries(
        db,
        combos,
        list,
        seat,
        [
            resolve_names(db, &list.main_deck),
            resolve_names(db, &list.sideboard),
            resolve_names(db, &list.companion),
        ],
    );
    normalize_deck_printings(db, &mut payload);
    payload
}

fn resolve_seat_deck_list_entries(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &PlayerDeckList,
    seat: &str,
    [main_deck, sideboard, companion]: [Vec<DeckEntry>; 3],
) -> PlayerDeckPayload {
    let estimated_bracket_tier = estimate_tier_for_seat(db, combos, list, seat);
    PlayerDeckPayload {
        main_deck,
        sideboard,
        commander: resolve_names(db, &list.commander),
        companion,
        attraction_deck: resolve_names(db, &list.attraction_deck),
        planar_deck: resolve_names(db, &list.planar_deck),
        scheme_deck: resolve_names(db, &list.scheme_deck),
        contraption_deck: resolve_names(db, &list.contraption_deck),
        sticker_sheets: list.sticker_sheets.clone(),
        signature_spell: resolve_names(db, &list.signature_spell),
        bracket_tier: list.bracket_tier,
        estimated_bracket_tier,
        printings: list.printings.clone(),
        sleeve: list.sleeve,
        printing_entry_names: Vec::new(),
    }
}

fn estimate_tier_for_seat(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &PlayerDeckList,
    seat: &str,
) -> Option<CommanderBracketTier> {
    let estimated = estimate_bracket(list, db, combos).map(|estimate| estimate.tier);
    tracing::debug!(
        seat,
        declared_tier = ?list.bracket_tier,
        estimated_tier = ?estimated,
        combo_coverage = ?combos.coverage(),
        "resolved Commander bracket estimate"
    );
    estimated
}

/// Resolve a DeckList (name-only) into a DeckPayload (full CardFace objects)
/// using a CardDatabase for lookup. Unresolvable names are silently skipped.
///
/// Each seat (player, opponent and every AI deck) resolves through the same
/// per-seat path, preserving its `bracket_tier`, computing the estimator's floor
/// from the complete `PlayerDeckList`, and normalizing its printing choices
/// against that seat's resolved entries. Old payloads that omit either bracket
/// field deserialize with `None`.
pub fn resolve_deck_list(db: &CardDatabase, combos: &ComboTable, list: &DeckList) -> DeckPayload {
    assemble_deck_payload(
        list,
        resolve_seat_deck_list(db, combos, &list.player, "player"),
        resolve_seat_deck_list(db, combos, &list.opponent, "opponent"),
        list.ai_decks
            .iter()
            .enumerate()
            .map(|(index, deck)| resolve_seat_deck_list(db, combos, deck, &format!("ai_{index}")))
            .collect(),
    )
}

/// Resolve the exact seats and update their playable name projections for validation.
pub fn resolve_deck_list_with_accepted_registrations(
    db: &CardDatabase,
    combos: &ComboTable,
    list: &mut DeckList,
    format: &crate::types::format::FormatConfig,
    registrations: &[Option<AcceptedLimitedRegistration>],
) -> Result<DeckPayload, String> {
    if registrations.len() != 2 + list.ai_decks.len() {
        return Err("Accepted registrations do not match the deck seats".into());
    }
    let resolve = |index: usize, deck: &mut PlayerDeckList, seat: &str| match &registrations[index]
    {
        Some(registration) => {
            resolve_accepted_limited_registration(db, combos, deck, format, registration)
                .map_err(|reason| format!("{seat} deck: {reason}"))
        }
        None => Ok(resolve_seat_deck_list(db, combos, deck, seat)),
    };
    let player = resolve(0, &mut list.player, "player")?;
    let opponent = resolve(1, &mut list.opponent, "opponent")?;
    let ai_decks = list
        .ai_decks
        .iter_mut()
        .enumerate()
        .map(|(index, deck)| resolve(index + 2, deck, &format!("ai_{index}")))
        .collect::<Result<_, _>>()?;
    Ok(assemble_deck_payload(list, player, opponent, ai_decks))
}

fn assemble_deck_payload(
    list: &DeckList,
    player: PlayerDeckPayload,
    opponent: PlayerDeckPayload,
    ai_decks: Vec<PlayerDeckPayload>,
) -> DeckPayload {
    DeckPayload {
        player,
        opponent,
        ai_decks,
        ai_difficulties: list.ai_difficulties.clone(),
        booster_pack_pool: list.booster_pack_pool.clone(),
    }
}

/// Create a fully-populated GameObject from a CardFace and place it in the owner's library.
pub fn create_object_from_card_face(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Library);

    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);

    obj_id
}

/// The five snow basic land card names that make up every Momir's Madness deck.
/// CR 305.6: Snow-Covered Wastes is intentionally excluded — "Wastes" is the
/// basic colorless land, not a basic land type. These printed names are the
/// single source the format auto-supplies; `deck_validation::evaluate_momir`
/// validates the same structure via typed snow-basic detection, kept in lockstep
/// by the `momir_fixed_deck_*` cross-check tests.
pub const MOMIR_SNOW_BASICS: [&str; 5] = [
    "Snow-Covered Plains",
    "Snow-Covered Island",
    "Snow-Covered Swamp",
    "Snow-Covered Mountain",
    "Snow-Covered Forest",
];

/// Momir's Madness fixed-deck ratio: exactly 12 copies of each snow basic, 60
/// total. Players never build this deck — the engine supplies it for every seat.
const MOMIR_COPIES_PER_BASIC: usize = 12;

/// Display-only art source for the Momir emblem (CR 114.5: an emblem has no art
/// of its own). The emblem is named for Momir Vig, so the client renders the
/// chip with his card art via the standard name-based image lookup — the same
/// `emblem_source` provenance path planeswalker emblems use for their source's
/// art crop.
const MOMIR_EMBLEM_SOURCE_NAME: &str = "Momir Vig, Simic Visionary";

/// The canonical Momir's Madness decklist as a flat name list (12× each of the
/// five snow basics, 60 cards). Single source of truth for the auto-supplied
/// deck across every transport (wasm/server/tauri) and every seat.
pub fn momir_fixed_deck_names() -> Vec<String> {
    let mut names = Vec::with_capacity(MOMIR_SNOW_BASICS.len() * MOMIR_COPIES_PER_BASIC);
    for basic in MOMIR_SNOW_BASICS {
        for _ in 0..MOMIR_COPIES_PER_BASIC {
            names.push(basic.to_string());
        }
    }
    names
}

/// The Dandân default decklist as printed name and copy count: the 80-card
/// pile a game loads as its one shared library when the host submits none.
const DANDAN_DEFAULT_PILE: [(&str, usize); 23] = [
    ("Dandân", 10),
    ("Island", 20),
    ("Memory Lapse", 8),
    ("Accumulated Knowledge", 4),
    ("Magical Hack", 2),
    ("Mystic Sanctuary", 2),
    ("Brainstorm", 2),
    ("Capture of Jingzhou", 2),
    ("Chart a Course", 2),
    ("Control Magic", 2),
    ("Crystal Spray", 2),
    ("Day's Undoing", 2),
    ("Mental Note", 2),
    ("Metamorphose", 2),
    ("Predict", 2),
    ("Telling Time", 2),
    ("Unsubstantiate", 2),
    ("Halimar Depths", 2),
    ("Haunted Fengraf", 2),
    ("Lonely Sandbar", 2),
    ("Remote Isle", 2),
    ("The Surgical Bay", 2),
    ("Svyelunite Temple", 2),
];

/// The Dandân default decklist as a flat name list (80 cards). Single source
/// for the default pile across every transport.
pub fn dandan_default_pile_names() -> Vec<String> {
    DANDAN_DEFAULT_PILE
        .iter()
        .flat_map(|&(name, copies)| std::iter::repeat_n(name.to_string(), copies))
        .collect()
}

pub const DEFAULT_PLANAR_DECK_NAMES: [&str; 40] = [
    "Academy at Tolaria West",
    "Agyrem",
    "Akoum",
    "Antarctic Research Base",
    "Aplan Mortarium",
    "Aretopolis",
    "Bant",
    "Bloodhill Bastion",
    "Celestine Reef",
    "Cliffside Market",
    "Edge of Malacol",
    "Eloren Wilds",
    "Enigma Ridges",
    "Esper",
    "Feeding Grounds",
    "Fields of Summer",
    "Gavony",
    "Ghirapur",
    "Glen Elendra",
    "Glimmervoid Basin",
    "Goldmeadow",
    "Grand Ossuary",
    "Grixis",
    "Grove of the Dreampods",
    "Hedron Fields of Agadeem",
    "Horizon Boughs",
    "Immersturm",
    "Inys Haen",
    "Isle of Vesuva",
    "Izzet Steam Maze",
    "Jund",
    "Kessig",
    "Ketria",
    "Kharasha Foothills",
    "Kilnspire District",
    "Krosa",
    "Lair of the Ashen Idol",
    "Lethe Lake",
    "Littjara",
    "Llanowar",
];

pub fn default_planar_deck_entries(db: &CardDatabase) -> Vec<DeckEntry> {
    DEFAULT_PLANAR_DECK_NAMES
        .iter()
        .map(|name| {
            let card = db
                .get_face_by_name(name)
                .unwrap_or_else(|| panic!("default Planechase card {name} must resolve"))
                .clone();
            assert!(
                card.card_type.core_types.contains(&CoreType::Plane),
                "default Planechase card {name} must be a Plane"
            );
            DeckEntry { card, count: 1 }
        })
        .collect()
}

pub fn default_scheme_deck_entries(db: &CardDatabase) -> Vec<DeckEntry> {
    let valid_subtypes = db.valid_subtypes();
    // Filter on headers first, so only Scheme faces are typed for the coverage check.
    let mut schemes: Vec<CardFace> = db
        .face_headers()
        .filter(|(_, header)| header.card_type.core_types.contains(&CoreType::Scheme))
        .map(|(key, _)| {
            db.face_for_key(key)
                .expect("a header's key is stored in the same face index")
        })
        .filter(|face| {
            crate::game::coverage::card_face_coverage_with_subtypes(face, valid_subtypes)
                .is_supported()
        })
        .cloned()
        .collect();
    schemes.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(
        schemes.len() >= 20,
        "default Archenemy scheme deck requires at least 20 supported Scheme cards; found {}",
        schemes.len()
    );
    // CR 904.3: A scheme deck has at least twenty scheme cards and at most two
    // copies of each card by English name. One copy of the first twenty
    // supported schemes satisfies the same construction rule as user decks.
    schemes
        .into_iter()
        .take(20)
        .map(|card| DeckEntry { card, count: 1 })
        .collect()
}

/// One seat's payload holding exactly this main deck and nothing else.
fn main_deck_only_payload(main_deck: Vec<DeckEntry>) -> PlayerDeckPayload {
    PlayerDeckPayload {
        main_deck,
        sideboard: Vec::new(),
        commander: Vec::new(),
        companion: Vec::new(),
        attraction_deck: Vec::new(),
        planar_deck: Vec::new(),
        scheme_deck: Vec::new(),
        contraption_deck: Vec::new(),
        sticker_sheets: Vec::new(),
        signature_spell: Vec::new(),
        bracket_tier: None,
        estimated_bracket_tier: None,
        // Synthetic decks have no submitted printing choices or bindings.
        printings: Vec::new(),
        sleeve: None,
        printing_entry_names: Vec::new(),
    }
}

/// Build the Dandân `DeckPayload`: the one 80-card pile on `pile_seat`, the
/// seat that holds the shared library, and an empty payload for every other
/// seat. Of the submission only the pile seat's main deck and the seat
/// structure are kept.
fn dandan_pile_payload(
    db: &CardDatabase,
    submitted: &DeckPayload,
    pile_seat: PlayerId,
) -> DeckPayload {
    // CR 103.3: the pile seat's submitted main deck, else the default list, becomes the shared library.
    let submitted_pile = &payload_for_player(submitted, pile_seat).main_deck;
    let pile = if submitted_pile.is_empty() {
        resolve_names(db, &dandan_default_pile_names())
    } else {
        submitted_pile.clone()
    };
    let seat_payload = |seat: PlayerId| {
        if seat == pile_seat {
            let mut payload = main_deck_only_payload(pile.clone());
            if !submitted_pile.is_empty() {
                let source = payload_for_player(submitted, pile_seat);
                let row_remap: Vec<_> = source
                    .printings
                    .iter()
                    .map(|row| {
                        (row.section == DeckSection::MainDeck).then(|| {
                            let index = payload.printings.len();
                            payload.printings.push(row.clone());
                            index
                        })
                    })
                    .collect();
                payload.printing_entry_names = source
                    .printing_entry_names
                    .iter()
                    .filter(|binding| binding.section == DeckSection::MainDeck)
                    .cloned()
                    .map(|mut binding| {
                        if let Some(positions) = &mut binding.row_positions {
                            for index in positions.iter_mut().flatten() {
                                *index = row_remap[*index].expect("main printing row must survive");
                            }
                        }
                        binding
                    })
                    .collect();
            }
            payload
        } else {
            PlayerDeckPayload::default()
        }
    };
    DeckPayload {
        player: seat_payload(PlayerId(0)),
        opponent: seat_payload(PlayerId(1)),
        ai_decks: (0..submitted.ai_decks.len())
            .map(|i| seat_payload(PlayerId((2 + i) as u8)))
            .collect(),
        ai_difficulties: submitted.ai_difficulties.clone(),
        booster_pack_pool: submitted.booster_pack_pool.clone(),
    }
}

/// Build the auto-supplied Momir's Madness `DeckPayload`: every seat (player,
/// opponent, and each AI seat) receives the identical fixed 60-card snow-basic
/// deck. Momir admits exactly one legal deck, so the submitted payload's deck
/// *contents* are ignored; only its seat structure (AI seat count and per-seat
/// difficulties) is preserved so the correct number of players is created.
fn momir_fixed_deck_payload(db: &CardDatabase, submitted: &DeckPayload) -> DeckPayload {
    let fixed_seat = || main_deck_only_payload(resolve_names(db, &momir_fixed_deck_names()));
    DeckPayload {
        player: fixed_seat(),
        opponent: fixed_seat(),
        ai_decks: submitted.ai_decks.iter().map(|_| fixed_seat()).collect(),
        ai_difficulties: submitted.ai_difficulties.clone(),
        booster_pack_pool: submitted.booster_pack_pool.clone(),
    }
}

/// Build the Momir Basic emblem's activated ability programmatically (no Oracle
/// text — emblems have no card to parse). CR 113.1b + CR 114.4:
/// "{X}, Discard a card: Create a token that's a copy of a creature card with
/// mana value X chosen at random. Activate only any time you could cast a sorcery
/// and only once each turn."
pub fn momir_emblem_ability() -> crate::types::ability::AbilityDefinition {
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ActivationRestriction, CardSelectionMode,
        Comparator, DiscardSelfScope, Effect, QuantityExpr, QuantityRef, TargetFilter,
    };
    use crate::types::mana::{ManaCost, ManaCostShard};

    // CR 707.2 + CR 202.3 + CR 701.9b (analogous): random copy of a creature card
    // whose mana value equals the X paid.
    let effect = Effect::CreateTokenCopyFromPool {
        owner: TargetFilter::Controller,
        type_filter: TargetFilter::Any,
        mv: Comparator::EQ,
        mv_bound: QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        },
        selection: CardSelectionMode::Random,
        count: QuantityExpr::Fixed { value: 1 },
        tapped: false,
        enters_attacking: false,
    };

    // Cost: {X} + discard a card. CR 107.3 (X) + CR 701.9a (discard).
    let cost = AbilityCost::Composite {
        costs: vec![
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::X],
                    generic: 0,
                },
            },
            AbilityCost::Discard {
                count: QuantityExpr::Fixed { value: 1 },
                filter: None,
                selection: CardSelectionMode::Chosen,
                self_scope: DiscardSelfScope::FromHand,
            },
        ],
    };

    let mut ability = AbilityDefinition::new(AbilityKind::Activated, effect)
        .cost(cost)
        // CR 307.5 (sorcery speed) + CR 602.5b (once each turn).
        .activation_restrictions(vec![
            ActivationRestriction::AsSorcery,
            ActivationRestriction::OnlyOnceEachTurn,
        ])
        .description(
            "{X}, Discard a card: Create a token that's a copy of a creature card \
             with mana value X chosen at random. Activate only as a sorcery and \
             only once each turn."
                .to_string(),
        );
    // CR 114.4: the ability functions (and is activated) from the command zone.
    ability.activation_zone = Some(Zone::Command);
    ability
}

/// Horde Magic display name for the game-start Horde emblem chip.
const HORDE_EMBLEM_SOURCE_NAME: &str = "The Horde";

/// The Horde's game-start command-zone emblem static: a single continuous
/// ability granting every creature the Horde controls haste (when the
/// ruleset grants it) and "attacks each combat if able" (when the ruleset
/// forces it).
///
/// Both grants are Layer 6 ability-adding continuous effects (CR 613.1f /
/// CR 613.3): `AddKeyword(Haste)` (CR 702.10b), gated on the ruleset's
/// `horde_creatures_haste` (classic Hordes grant it; default Turtle does
/// not — booklet p. 6 excludes newly entered creatures from that turn's
/// combat), and, gated on `horde_creatures_forced_attackers`, a grafted
/// `StaticMode::MustAttack` (CR 508.1d) via `GrantStaticAbility`. The two
/// axes are independent: a no-haste Horde still attacks every combat if
/// able, just never the turn its creatures enter. The outer static is
/// controlled by the Horde, so its `ControllerRef::You` affected-filter
/// resolves to "creatures the Horde controls" — a live read, so a creature
/// that changes controller stops receiving both grants. Mirrors
/// `create_emblem::ninja_pump_static`'s command-zone anthem pattern.
fn horde_emblem_static(
    forced_attackers: bool,
    haste: bool,
) -> Option<crate::types::ability::StaticDefinition> {
    use crate::types::ability::{
        ContinuousModification, ControllerRef, StaticDefinition, TargetFilter, TypedFilter,
    };
    use crate::types::keywords::Keyword;
    use crate::types::statics::StaticMode;

    let mut modifications = Vec::new();
    if haste {
        // CR 702.10b: haste — the Horde's creatures can attack the turn they
        // enter and ignore summoning sickness for tap abilities.
        modifications.push(ContinuousModification::AddKeyword {
            keyword: Keyword::Haste,
        });
    }
    if forced_attackers {
        // CR 508.1d: graft "attacks each combat if able" onto each affected
        // creature as a static ability of its own (self-scoped), so the
        // declare-attackers validation forces it to attack. SelfRef-scoped:
        // `affected: None` is game-wide under the matcher's authority
        // (`static_ability_match_applies` skips the filter when absent), so a
        // bare `StaticDefinition::new` graft would force EVERY creature to
        // attack, including the survivors' board.
        modifications.push(ContinuousModification::GrantStaticAbility {
            definition: Box::new(
                StaticDefinition::new(StaticMode::MustAttack).affected(TargetFilter::SelfRef),
            ),
        });
    }

    if modifications.is_empty() {
        // Neither axis grants anything: install no static rather than an
        // empty continuous effect. No shipped ruleset reaches this (every
        // published Horde forces attackers, with or without haste).
        return None;
    }
    let description = match (haste, forced_attackers) {
        (true, true) => "Creatures the Horde controls have haste and attack each combat if able.",
        (true, false) => "Creatures the Horde controls have haste.",
        (false, true) => "Creatures the Horde controls attack each combat if able.",
        (false, false) => unreachable!("empty modifications return above"),
    };
    Some(
        StaticDefinition::continuous()
            .affected(TargetFilter::Typed(
                TypedFilter::creature().controller(ControllerRef::You),
            ))
            .modifications(modifications)
            .description(description.to_string()),
    )
}

/// The Horde combat rule "only Horde creatures with Defender can block": a Layer 6
/// `GrantStaticAbility` that gives every NON-Defender creature the Horde controls a
/// `CantBlock` static (CR 509.1b). The Horde is an attacking force — its creatures
/// must attack and don't hold the line — so this pairs with the forced-attackers
/// grant as one aggressive-Horde combat package, gated on the same ruleset axis
/// (`horde_creatures_forced_attackers`). A Defender creature (which can't attack,
/// CR 702.3b) is excluded by the `WithoutKeyword(Defender)` affected-filter, so it
/// remains the Horde's only legal blocker. `ControllerRef::You` resolves against the
/// emblem's controller (the Horde), so this is a live "creatures the Horde controls"
/// read, mirroring [`horde_emblem_static`].
fn horde_no_block_static() -> crate::types::ability::StaticDefinition {
    use crate::types::ability::{
        ContinuousModification, ControllerRef, FilterProp, StaticDefinition, TargetFilter,
        TypedFilter,
    };
    use crate::types::keywords::Keyword;
    use crate::types::statics::StaticMode;

    StaticDefinition::continuous()
        .affected(TargetFilter::Typed(
            TypedFilter::creature()
                .controller(ControllerRef::You)
                .properties(vec![FilterProp::WithoutKeyword {
                    value: Keyword::Defender,
                }]),
        ))
        // SelfRef-scoped (see `horde_emblem_static`): a bare `new` graft is
        // game-wide under the matcher's authority and would stop EVERY
        // creature from blocking, including the survivors'.
        .modifications(vec![ContinuousModification::GrantStaticAbility {
            definition: Box::new(
                StaticDefinition::new(StaticMode::CantBlock).affected(TargetFilter::SelfRef),
            ),
        }])
        .description(
            "Non-Defender creatures the Horde controls can't block (only Defenders block)."
                .to_string(),
        )
}

/// Grant the Horde seat its game-start setup: the command-zone emblem (haste on
/// its creatures under `haste`, plus — under `forced_attackers` — the
/// aggressive-combat package of "attacks each combat if able" and "only
/// Defenders can block") and, under the advanced
/// `HordePostCombatActivation::OncePerPermanent` rule, infinite mana (so its
/// post-combat activation costs are payable). Single authority for Horde
/// game-start setup, mirroring the Momir emblem grant; `forced_attackers` and
/// `haste` come from the ruleset, and the infinite-mana grant reads the
/// ruleset directly.
pub fn grant_horde_emblem(
    state: &mut GameState,
    horde_seat: PlayerId,
    forced_attackers: bool,
    haste: bool,
) {
    // The aggressive-Horde combat package: haste + forced attackers (in
    // `horde_emblem_static`, each under its own ruleset axis) and, under the
    // forced-attackers axis, the "only Defenders block" restriction
    // ([`horde_no_block_static`]).
    let mut statics = Vec::new();
    if let Some(combat) = horde_emblem_static(forced_attackers, haste) {
        statics.push(combat);
    }
    if forced_attackers {
        statics.push(horde_no_block_static());
    }
    let emblem_id = crate::game::effects::create_emblem::grant_emblem(
        state,
        horde_seat,
        statics,
        Vec::new(),
        Vec::new(),
    );
    // CR 114.5: give the emblem chip a display-only name (it has no art of its
    // own); `grant_emblem` leaves `emblem_source` unset.
    if let Some(obj) = state.objects.get_mut(&emblem_id) {
        obj.emblem_source = Some(crate::game::game_object::EmblemSource {
            name: HORDE_EMBLEM_SOURCE_NAME.to_string(),
            printed_ref: None,
            printing: crate::types::display_only::DisplayOnly::default(),
        });
    }

    // Hordemagic advanced rule: "Horde has infinite mana (for … activation
    // costs)." Only the decks that actually activate abilities post-combat need
    // it, so gate on the ruleset axis. Reuses the standard unbounded-mana
    // machinery — mark the axes, then `mana_payment::refill_infinite_mana` (run
    // after every action) keeps the pool topped so activation mana costs are
    // payable. The mark is PERSISTENT: the step-end drain exempts seats under
    // `horde::has_horde_infinite_mana` from both the pool-empty and the axis
    // de-realization, so the mana survives to the post-combat queue. Real
    // non-mana costs (tap/sacrifice) are still paid normally.
    if state.format_config.horde_ruleset.as_ref().is_some_and(|r| {
        r.post_combat_activation
            == crate::types::format::HordePostCombatActivation::OncePerPermanent
    }) {
        let axes = crate::game::mana_payment::infinite_mana_axes(horde_seat);
        state.mark_unbounded_loop(horde_seat, &axes, &axes);
        crate::game::mana_payment::refill_infinite_mana(state);
    }
}

/// Create a non-token Horde library card face up in the Horde seat's library.
///
/// Mirrors `create_scheme_deck_card`, but the Horde's engine-supplied deck IS
/// its library (not the command-zone scheme deck): the card sits face up in the
/// owner's `Player::library` with no scheme flag, exactly like any ordinary
/// library card, so `horde::maybe_reveal_next` can reveal and free-cast it. This
/// is the single Horde authority for library-card creation; it reuses
/// `create_object_from_card_face` (the shared library-object building block)
/// rather than duplicating the create + `apply_card_face_to_object` steps.
pub fn create_horde_library_card(
    state: &mut GameState,
    card_face: &CardFace,
    rarity_override: Option<Rarity>,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let obj_id = create_object_from_card_face(state, card_face, owner);
    // Record the card's rarity so a rarity-based wave
    // (`WaveTermination::UntilRarityAtLeast`, the D&D Horde) can tell when a
    // reveal-and-resolve wave ends. Prefer the deck's PINNED rarity: the runtime
    // `card-data.json` export does not carry rarity (`CardFace::rarities` is
    // always empty), so without a pin the wave would never find an uncommon-or-
    // better card and would reveal the whole library. Fall back to the card
    // face's lowest printing rarity if a deck ever relies on DB-supplied rarity.
    #[expect(clippy::disallowed_methods, reason = "printing rarity order")]
    if let Some(obj) = state.objects.get_mut(&obj_id) {
        obj.horde_library_rarity =
            rarity_override.or_else(|| card_face.rarities.iter().min().copied());
    }
    obj_id
}

/// Create a predefined token in the Horde seat's library from a token body.
///
/// CR 111: a token can never be cast, so Cyberman/Dalek tokens wait in the
/// Horde's library and enter the battlefield when revealed
/// (`horde::reveal_library_token`). The object is stamped `is_token` and
/// `is_horde_deck_token` (the CR 704.5d cease-to-exist exemption plus the
/// CR 111.8 movement-freeze carve-out — boss-deck loops move these tokens)
/// and carries the body's full
/// characteristics — P/T, card types, colors, keywords — on both the live and
/// `base_*` fields so `reveal_library_token`'s `GameObject → TokenCharacteristics`
/// projection round-trips the body faithfully. `TokenCharacteristics` has no
/// channel for non-keyword abilities, so keyword-only / vanilla bodies (Cyberman
/// 2/2 vanilla; Dalek 3/3 with Menace) round-trip fully.
/// The predefined-token identity to stamp on an id-pinned Horde library token,
/// so its catalog `rules_text` abilities can be recovered on reveal. Prefer the
/// preset's own `token_image_ref` (correct art + preset id, matching how ordinary
/// token creation resolves identity); if the catalog entry has none, synthesize a
/// minimal ref keyed on the preset id — the only field the reveal-time injection
/// needs to find the preset again.
pub(crate) fn horde_token_image_ref(
    preset: &crate::game::token_presets::TokenPreset,
) -> TokenImageRef {
    preset
        .token_image_ref
        .clone()
        .unwrap_or_else(|| TokenImageRef {
            scryfall_id: preset.id.clone(),
            scryfall_oracle_id: None,
            face_name: None,
            preset_id: preset.id.clone(),
        })
}

/// A token whose printed rules carry a non-keyword (triggered/activated) ability
/// is stamped with its preset identity via `token_image_ref` (`None` for bodies
/// without one); on reveal the apply path re-materializes the preset's catalog
/// abilities from that identity (see `horde::reveal_library_token`).
pub fn create_horde_library_token(
    state: &mut GameState,
    body: &crate::types::proposed_event::TokenCharacteristics,
    token_image_ref: Option<TokenImageRef>,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let obj_id = create_object(
        state,
        CardId(0),
        owner,
        body.display_name.clone(),
        Zone::Library,
    );
    let obj = state.objects.get_mut(&obj_id).expect("just created");
    // CR 111.1: mark as a token; CR 704.5d exemption while library-resident.
    obj.is_token = true;
    obj.is_horde_deck_token = true;
    // Token-layout art lives behind `token_image_ref`, which the client only
    // reads when `display_source` is `Token` — stamp it so these objects never
    // fall back to name lookup (their display names resolve nowhere).
    obj.display_source = crate::game::game_object::DisplaySource::Token;
    // CR 111.4: the token's predefined identity, so `reveal_library_token` can
    // recover its catalog `rules_text` abilities on the apply path.
    obj.token_image_ref = token_image_ref.clone();
    // CR 111.10: link the placeholder to its exact preset. The reveal drives a
    // `CreateToken` with this object as `source_id`, and without the link the
    // create path resolves identity by body alone — ambiguous for same-name
    // families ("Ooze" has six bodies; same-body reprints share Oracle text, so
    // the body match installs from a sibling printing and the reveal's pinned
    // re-inject double-installs the trigger). With the sole-link fast path the
    // create path resolves the pinned preset (or nothing, if the body
    // round-tripped lossy) and the revealed token carries exactly one install.
    obj.source_related_token_ids = token_image_ref
        .map(|image_ref| vec![image_ref.preset_id])
        .unwrap_or_default();
    obj.set_power(body.power);
    obj.set_toughness(body.toughness);
    obj.set_copiable_base_power(body.power);
    obj.set_copiable_base_toughness(body.toughness);
    obj.card_types = crate::types::card_type::CardType {
        supertypes: body.supertypes.clone(),
        core_types: body.core_types.clone(),
        subtypes: body.subtypes.clone(),
    };
    obj.base_card_types = obj.card_types.clone();
    obj.base_name = body.display_name.clone();
    obj.color = body.colors.clone();
    obj.base_color = body.colors.clone();
    obj.keywords = body.keywords.clone();
    obj.base_keywords = body.keywords.clone();
    obj_id
}

/// Build the Horde seat's engine-supplied library for a challenge deck and
/// shuffle it deterministically from the game seed.
///
/// Seat-scoped like the Archenemy scheme deck (`load_shared_scheme_deck`), NOT
/// all-seat like Momir: only the Horde's library is replaced; survivors keep the
/// decks they submitted. Non-token names are resolved from the card DB (any name
/// that fails to resolve panics — the decklist is a fixed engine resource and a
/// silent miss would ship a short library); token names are resolved from the
/// predefined-token catalog. CR 103.3: the assembled library is then shuffled
/// with `state.rng` so reveals are random but reproducible from the game seed.
pub fn load_horde_library(
    state: &mut GameState,
    db: &CardDatabase,
    horde_seat: PlayerId,
    deck: crate::types::format::ChallengeDeck,
) {
    use crate::types::format::ChallengeDeck;

    // Only rarity-wave decks pin per-card rarity (the D&D Horde); every other
    // deck terminates its wave on a different axis (fixed count / nontoken count)
    // and never consults rarity, so it resolves to `None`.
    fn no_pinned_rarity(_name: &str) -> Option<Rarity> {
        None
    }

    let (nontokens, tokens, card_rarity): (_, _, fn(&str) -> Option<Rarity>) = match deck {
        ChallengeDeck::CybermanHorde => (
            crate::game::decks::cyberman_horde::CYBERMAN_HORDE_NONTOKEN_CARDS,
            crate::game::decks::cyberman_horde::CYBERMAN_HORDE_TOKENS,
            no_pinned_rarity,
        ),
        ChallengeDeck::DndHorde => (
            crate::game::decks::dnd_horde::DND_OOZE_NONTOKEN_CARDS,
            crate::game::decks::dnd_horde::DND_OOZE_TOKENS,
            crate::game::decks::dnd_horde::card_rarity,
        ),
        ChallengeDeck::ZombiesHorde => (
            crate::game::decks::zombies_horde::ZOMBIES_HORDE_NONTOKEN_CARDS,
            crate::game::decks::zombies_horde::ZOMBIES_HORDE_TOKENS,
            no_pinned_rarity,
        ),
        ChallengeDeck::SliversHorde => (
            crate::game::decks::slivers_horde::SLIVERS_HORDE_NONTOKEN_CARDS,
            crate::game::decks::slivers_horde::SLIVERS_HORDE_TOKENS,
            no_pinned_rarity,
        ),
        ChallengeDeck::HumansGodzillaHorde => (
            crate::game::decks::humans_godzilla_horde::HUMANS_GODZILLA_HORDE_NONTOKEN_CARDS,
            crate::game::decks::humans_godzilla_horde::HUMANS_GODZILLA_HORDE_TOKENS,
            no_pinned_rarity,
        ),
        // LOTR "Two Towers" — Sauron. Rarity is pinned per card for the uncommon+
        // wave (the runtime DB carries no rarity); revealed Orc Army tokens amass
        // (see `horde::maybe_reveal_next`).
        ChallengeDeck::SauronHorde => (
            crate::game::decks::sauron_horde::SAURON_HORDE_NONTOKEN_CARDS,
            crate::game::decks::sauron_horde::SAURON_HORDE_TOKENS,
            crate::game::decks::sauron_horde::card_rarity,
        ),
        // LOTR "Two Towers" — Saruman. Rarity pinned per card for the uncommon+
        // wave; revealed Orc Army tokens amass (see `horde::maybe_reveal_next`).
        ChallengeDeck::SarumanHorde => (
            crate::game::decks::saruman_horde::SARUMAN_HORDE_NONTOKEN_CARDS,
            crate::game::decks::saruman_horde::SARUMAN_HORDE_TOKENS,
            crate::game::decks::saruman_horde::card_rarity,
        ),
        // The Two Towers picker identity: seat 0's library IS Sauron's (Saruman is
        // the co-horde loaded into seat 1 via `horde_decks()`).
        ChallengeDeck::LotrTwoTowersHorde => (
            crate::game::decks::sauron_horde::SAURON_HORDE_NONTOKEN_CARDS,
            crate::game::decks::sauron_horde::SAURON_HORDE_TOKENS,
            crate::game::decks::sauron_horde::card_rarity,
        ),
        // Turtle Team-Up: the 27-card event deck IS the Boss library (all
        // tokens — the enemy deck has no card-DB cards). The 11-card Boss
        // deck loads separately as the face-down Boss pile (see
        // `boss::load_boss_deck`), not into the library.
        ChallengeDeck::TurtleTeamUpHorde => (
            crate::game::decks::turtle_teamup_horde::TURTLE_TEAMUP_NONTOKEN_CARDS,
            crate::game::decks::turtle_teamup_horde::TURTLE_TEAMUP_EVENT_DECK_TOKENS,
            no_pinned_rarity,
        ),
    };

    // REPLACE, don't append: the Horde seat is an engine-supplied seat, but in a
    // real game it is an AI seat that was auto-assigned a deck, which
    // `load_deck_into_state` already loaded into this library. Clear it (and drop
    // the now-orphaned objects) so the Horde's library ends up EXACTLY the
    // challenge deck — matching this function's contract.
    let stale_library: Vec<crate::types::identifiers::ObjectId> = state
        .players
        .iter()
        .find(|p| p.id == horde_seat)
        .map(|p| p.library.iter().copied().collect())
        .unwrap_or_default();
    for id in &stale_library {
        state.objects.remove(id);
    }
    if let Some(player) = state.players.iter_mut().find(|p| p.id == horde_seat) {
        // allow-raw-zone: pregame setup swaps the stale library for the fixed challenge deck; begins from outside the game, not a zone move (CR 400.11).
        player.library.clear();
    }

    // CR 400.2 + CR 103.3: expand BOTH groups into one combined entry list
    // and shuffle it BEFORE object allocation (a Placement draw, like
    // `shuffled_entry_faces` for hidden-order decks). Sequential `ObjectId`s
    // plus the viewer-visible pile order would otherwise let an observer sort
    // by ID and recover the pre-shuffle assembly order.
    enum HordeLibraryEntry {
        Card {
            // Boxed: `CardFace` dwarfs the token variant (`clippy::large_enum_variant`).
            face: Box<CardFace>,
            pinned: Option<Rarity>,
        },
        Token {
            body: &'static crate::types::proposed_event::TokenCharacteristics,
            image_ref: Option<TokenImageRef>,
        },
    }
    let mut assembled: Vec<HordeLibraryEntry> = Vec::new();
    for (count, name) in nontokens {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| {
                panic!("Horde deck {deck:?} non-token card '{name}' must resolve in the card DB")
            })
            .clone();
        let pinned = card_rarity(name);
        for _ in 0..*count {
            assembled.push(HordeLibraryEntry::Card {
                face: Box::new(face.clone()),
                pinned,
            });
        }
    }

    for (count, selector) in tokens {
        // Resolve a token selector by display name first (the Cyberman deck's
        // uniquely-named "Cyberman"/"Dalek"), then fall back to a preset id. The
        // id path is required for generic subtype tokens whose display name maps
        // to multiple distinct bodies (the D&D Horde's "Ooze" — six same-name
        // bodies in the catalog make name lookup ambiguous, so it pins the id).
        // Prefer a preset id (the path generic subtype tokens must use — the D&D
        // Horde's "Ooze" maps to six same-name bodies, so a name lookup is
        // ambiguous), then a unique display name (Cyberman/Dalek). An id-pinned
        // token also carries its preset IDENTITY onto the library object, so the
        // reveal can materialize the preset's catalog abilities (the
        // self-replicating Ooze's dies trigger). Name-resolved tokens are uniquely
        // named vanilla/keyword bodies with no catalog abilities and pass `None`.
        let (body, token_image_ref): (
            &'static crate::types::proposed_event::TokenCharacteristics,
            Option<TokenImageRef>,
        ) = if let Some(preset) = crate::game::token_presets::known_token_preset_by_id(selector) {
            (&preset.body, Some(horde_token_image_ref(preset)))
        } else if let Some(body) = crate::game::token_presets::known_token_body_by_name(selector) {
            (body, None)
        } else {
            panic!(
                "Horde deck {deck:?} token selector '{selector}' must resolve to a unique body \
                 (by display name or preset id)"
            )
        };
        for _ in 0..*count {
            assembled.push(HordeLibraryEntry::Token {
                body,
                image_ref: token_image_ref.clone(),
            });
        }
    }

    assembled.shuffle(
        state
            .rng
            .draw(crate::types::game_state::RandomDraw::Placement),
    );
    for entry in assembled {
        match entry {
            HordeLibraryEntry::Card { face, pinned } => {
                create_horde_library_card(state, &face, pinned, horde_seat);
            }
            HordeLibraryEntry::Token { body, image_ref } => {
                create_horde_library_token(state, body, image_ref, horde_seat);
            }
        }
    }

    // CR 103.3: shuffle the assembled Horde library. Uses `state.rng` (seeded
    // from the game seed) so the reveal order is random yet reproducible.
    let GameState { players, rng, .. } = state;
    if let Some(player) = players.iter_mut().find(|p| p.id == horde_seat) {
        let placement = rng.draw(crate::types::game_state::RandomDraw::Placement);
        crate::util::im_ext::shuffle_vector(&mut player.library, placement);
    }
}

/// CR 903.5a: the commander is one of the 100 — a decklist that names it in both
/// the command zone and the main deck describes ONE physical card, not two. Nets
/// each command-zone copy out of the main deck, bounded by occurrence
/// (`saturating_sub`), so a main deck holding more copies than the command zone
/// claims keeps its remainder. The single netting authority: the game loader and
/// the companion starting-deck helper both call it, so a deck the loader builds
/// and a deck a companion condition measures can never disagree on its size.
pub fn net_command_zone(main: &[DeckEntry], command: &[&[DeckEntry]]) -> Vec<DeckEntry> {
    let mut netted = main.to_vec();
    for entry in command.iter().copied().flatten() {
        let Some(target) = netted
            .iter_mut()
            .find(|m| m.card.name.eq_ignore_ascii_case(&entry.card.name))
        else {
            continue;
        };
        target.count = target.count.saturating_sub(entry.count);
    }
    netted
}

/// Create a commander GameObject from a CardFace, placing it in the command zone.
pub fn create_commander_from_card_face(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);

    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.is_commander = true;

    obj_id
}

/// Create a non-commander command zone GameObject from a CardFace (e.g. Conspiracy in limited formats per CR 905).
/// Conspiracies with hidden agenda enter face down (CR 905.4a / CR 702.106); others enter face up (CR 905.4).
///
/// The printing is stamped before the conspiracy is set up, so a hidden-agenda
/// conspiracy conceals it as it turns face down (`conceal_printing`).
pub fn create_command_zone_card_from_card_face(
    state: &mut GameState,
    card_face: &CardFace,
    printing: Option<&CardPrinting>,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let mut face = card_face.clone();
    crate::database::synthesis::synthesize_conspiracy(&mut face);

    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, face.name.clone(), Zone::Command);
    stamp_created_card(state, obj_id, printing);

    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, &face);
    obj.is_commander = false;
    obj.controller = owner;

    if crate::game::conspiracy::is_conspiracy(obj) {
        let hidden_agenda = crate::game::conspiracy::card_has_hidden_agenda(&face);
        obj.agenda_name_count = crate::game::conspiracy::agenda_name_count(&face);
        crate::game::conspiracy::start_with_conspiracy(state, obj_id, hidden_agenda);
    }

    obj_id
}

/// CR 718.2: Create an Attraction in the supplementary deck (command zone).
pub fn create_attraction_deck_card(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);
    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.in_attraction_deck = true;
    // allow-raw-zone: new Attraction deck object is born into command-zone bookkeeping (CR 718.2).
    state.command_zone.retain(|id| *id != obj_id);
    state
        .players
        .iter_mut()
        .find(|p| p.id == owner)
        .expect("owner exists")
        .attraction_deck
        .push_back(obj_id);
    obj_id
}

fn load_player_attraction_deck(
    state: &mut GameState,
    payload: &PlayerDeckPayload,
    owner: PlayerId,
) {
    for copy in shuffled_entry_copies(state, payload, DeckSection::AttractionDeck) {
        let id = create_attraction_deck_card(state, copy.face, owner);
        stamp_created_card(state, id, copy.printing.as_deref());
    }
}

/// CR 901.15a / CR 901.15b: Create a card in the single communal planar deck.
/// Cards start face down in the command zone bookkeeping area; `state.planar_deck`
/// is the deck order authority, with front = top.
pub fn create_planar_deck_card(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);
    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.face_down = true;
    // allow-raw-zone: new planar deck object is born into command-zone bookkeeping (CR 901.4 + CR 901.15a).
    state.command_zone.retain(|id| *id != obj_id);
    state.planar_deck.push_back(obj_id);
    obj_id
}

fn load_shared_planar_deck(state: &mut GameState, payload: &PlayerDeckPayload, owner: PlayerId) {
    state.planar_deck.clear();
    for copy in shuffled_entry_copies(state, payload, DeckSection::PlanarDeck) {
        let id = create_planar_deck_card(state, copy.face, owner);
        stamp_created_card(state, id, copy.printing.as_deref());
    }
    state.planar_controller = Some(owner);
    crate::game::planechase::restamp_planar_objects_to_controller(state);
}

/// CR 904.3 / CR 904.4: Create a scheme card in the archenemy's scheme deck.
/// Cards start face down in command-zone bookkeeping; `state.scheme_deck` is
/// the deck order authority, with front = top.
pub fn create_scheme_deck_card(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);
    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.face_down = true;
    // allow-raw-zone: new scheme deck object is born into command-zone bookkeeping (CR 314.2 + CR 904.4).
    state.command_zone.retain(|id| *id != obj_id);
    state.scheme_deck.push_back(obj_id);
    obj_id
}

fn load_shared_scheme_deck(state: &mut GameState, payload: &PlayerDeckPayload, owner: PlayerId) {
    state.scheme_deck.clear();
    for copy in shuffled_entry_copies(state, payload, DeckSection::SchemeDeck) {
        let id = create_scheme_deck_card(state, copy.face, owner);
        stamp_created_card(state, id, copy.printing.as_deref());
    }
    state.archenemy = Some(owner);
}

/// Unstable Contraptions: create a Contraption in the supplementary deck
/// (command zone).
pub fn create_contraption_deck_card(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);
    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.in_contraption_deck = true;
    // allow-raw-zone: Contraption deck object is born into command-zone bookkeeping; Contraption mechanics are outside the CR (CR 701.45a).
    state.command_zone.retain(|id| *id != obj_id);
    state
        .players
        .iter_mut()
        .find(|p| p.id == owner)
        .expect("owner exists")
        .contraption_deck
        .push_back(obj_id);
    obj_id
}

fn load_player_contraption_deck(
    state: &mut GameState,
    payload: &PlayerDeckPayload,
    owner: PlayerId,
) {
    for copy in shuffled_entry_copies(state, payload, DeckSection::ContraptionDeck) {
        let id = create_contraption_deck_card(state, copy.face, owner);
        stamp_created_card(state, id, copy.printing.as_deref());
    }
}

fn payload_for_player(payload: &DeckPayload, player: PlayerId) -> &PlayerDeckPayload {
    match player.0 {
        0 => &payload.player,
        1 => &payload.opponent,
        seat => payload
            .ai_decks
            .get(usize::from(seat.saturating_sub(2)))
            .unwrap_or(&payload.player),
    }
}

fn payload_for_player_mut(payload: &mut DeckPayload, player: PlayerId) -> &mut PlayerDeckPayload {
    match player.0 {
        0 => &mut payload.player,
        1 => &mut payload.opponent,
        seat => {
            let idx = usize::from(seat.saturating_sub(2));
            if idx < payload.ai_decks.len() {
                &mut payload.ai_decks[idx]
            } else {
                &mut payload.player
            }
        }
    }
}

/// Oathbreaker RC: Place a signature spell in the command zone.
/// The `signature_spell` marker drives zone-return, the Oathbreaker-present
/// casting gate, and commander-tax tracking via `commander_cast_count`.
pub fn create_signature_spell_from_card_face(
    state: &mut GameState,
    card_face: &CardFace,
    owner: PlayerId,
) -> crate::types::identifiers::ObjectId {
    let card_id = CardId(state.next_object_id);
    let obj_id = create_object(state, card_id, owner, card_face.name.clone(), Zone::Command);

    let obj = state.objects.get_mut(&obj_id).expect("just created");
    apply_card_face_to_object(obj, card_face);
    obj.mark_signature_spell();

    obj_id
}

/// Source of the seat's match registration.
#[derive(Clone, Copy)]
enum RegistrationSource<'a> {
    /// A new match: built from the payload's normalized rows.
    Payload,
    /// The next game of a match (CR 100.4): the seat's record from the previous game,
    /// reused for every game's allocation, so a row can bind again when the card returns.
    Previous(&'a [PlayerDeckPool]),
}

impl<'a> RegistrationSource<'a> {
    fn previous_pool(self, seat: PlayerId) -> Option<&'a PlayerDeckPool> {
        match self {
            Self::Payload => None,
            Self::Previous(pools) => {
                let previous = pools.iter().find(|pool| pool.player == seat);
                debug_assert!(
                    previous.is_some(),
                    "every rebuilt seat has a previous pool: {seat:?}"
                );
                previous
            }
        }
    }
}

fn bind_submitted_sleeves(state: &mut GameState, payload: &DeckPayload) {
    let submitted = std::iter::once(&payload.player)
        .chain(std::iter::once(&payload.opponent))
        .chain(&payload.ai_decks);
    for (player, deck) in state.players.iter_mut().zip(submitted) {
        player.set_setup_sleeve(deck.sleeve);
    }
}

/// Load deck data into a GameState, creating GameObjects in each player's library and shuffling.
///
/// Panics before mutating state if printing streams lack consistent retained
/// entry bindings. Raw/legacy annotated payloads require database normalization;
/// printing-free legacy payloads need no bindings.
pub fn load_deck_into_state(state: &mut GameState, payload: &DeckPayload) {
    load_decks(state, payload, RegistrationSource::Payload);
    bind_submitted_sleeves(state, payload);
}

/// CR 100.4 + CR 203.1 + CR 206.1: load the next game of a match. Each seat's pool
/// keeps the previous game's printing record (the same allocation), and the payload's
/// rebound rows stamp the new objects.
/// Adds `copies` of `card` to a deck partition, merging into an existing entry
/// of the same name.
pub(crate) fn add_deck_copies<'a>(
    partition: &'a mut Vec<DeckEntry>,
    card: &DeckEntry,
    copies: u32,
) -> &'a CardFace {
    let index = partition
        .iter()
        .position(|entry| entry.card.name == card.card.name);
    let index = index.unwrap_or_else(|| {
        partition.push(DeckEntry {
            card: card.card.clone(),
            count: 0,
        });
        partition.len() - 1
    });
    partition[index].count += copies;
    &partition[index].card
}

pub(crate) fn load_next_game_decks(
    state: &mut GameState,
    payload: &DeckPayload,
    previous: &[PlayerDeckPool],
) {
    load_decks(state, payload, RegistrationSource::Previous(previous));
}

/// Star (Pentagram) wheel-seating input: record each seat's deck colour —
/// the WUBRG-first colour of the union over the SAME faces (named face plus
/// the stamped shared-id other face) of the SAME slots the validator reads
/// (main deck, sideboard, commander, signature spell exactly; planar, scheme,
/// attraction and contraption stay out since the validator ignores them).
/// Star-gated first for zero non-Star cost. Ownership mirrors `load_decks`'
/// enumerate-to-`PlayerId(index)` assignment derivation (`PlayerId` keys),
/// never the display-only sleeve zip.
fn record_star_seat_colors(state: &mut GameState, payload: &DeckPayload) {
    if state.format_config.format.win_rule() != WinRule::StarEnemies {
        return;
    }
    state.star_seat_colors.clear();
    for (seat, deck) in std::iter::once(&payload.player)
        .chain(std::iter::once(&payload.opponent))
        .chain(&payload.ai_decks)
        .enumerate()
    {
        let faces: Vec<&CardFace> = deck
            .main_deck
            .iter()
            .chain(deck.sideboard.iter())
            .chain(deck.commander.iter())
            .chain(deck.signature_spell.iter())
            .map(|entry| &entry.card)
            .collect();
        state.star_seat_colors.insert(
            PlayerId(seat as u8),
            super::star::star_recorded_deck_color(&faces),
        );
    }
}

/// Load the game-start partition, with owner printing bindings from ingress or
/// from the seat's original registration on continuation.
fn load_decks(state: &mut GameState, payload: &DeckPayload, registration: RegistrationSource<'_>) {
    for deck in std::iter::once(&payload.player)
        .chain(std::iter::once(&payload.opponent))
        .chain(&payload.ai_decks)
    {
        validate_printing_bindings(deck);
    }
    record_star_seat_colors(state, payload);
    state.booster_pack_pool = payload.booster_pack_pool.clone().map(Arc::new);
    state.booster_shelf = Arc::default();
    state.deck_pools.clear();
    state.outside_game_cards_brought_in.clear();
    state.sideboard_submitted.clear();

    // CR 903.5f: Commander-style formats (Commander, Brawl, etc.) do not start
    // the game with a sideboard. Phase's deck builder reuses the sideboard
    // slot as a builder-only "Maybeboard" staging area, so the submitted list
    // may carry extra entries for these formats — drop them here so wish /
    // search-outside-the-game effects (Karn the Great Creator, etc.) correctly
    // see an empty sideboard pool per CR 903.5f. The validator (see
    // `deck_validation.rs`) accepts the entries; this is the rule-enforcement
    // boundary.
    let drop_sideboard = matches!(
        state.format_config.sideboard_policy,
        crate::types::format::SideboardPolicy::Forbidden
    );
    // CR 903.5a: the commander is one of the 100 — a decklist that names it in
    // both the command zone and the main deck describes ONE physical card, not
    // two. The validator nets exactly this double-listing out of its deck-size
    // and singleton checks (`CommandZoneNetting::NetAgainstMainDeck` in
    // `deck_validation.rs`), so the loader must drop the same copy or it builds
    // a 101-card game the validator promised was legal. Oathbreaker RC's
    // signature spell is the second command-zone slot with the same "one
    // physical card" identity, and it is netted on the same axis rather than as
    // a special case. This is the rule-enforcement boundary, mirroring
    // `drop_sideboard` above.
    //
    // Netting is bounded by occurrence: `min(command_zone_copies,
    // main_deck_copies)` per card, so a main deck holding more copies than the
    // command zone claims keeps its remainder (and the validator still reports
    // the CR 903.5b singleton violation).
    // The netted slots must mirror the command-zone placement loops below
    // EXACTLY: commanders only when the format's command zone is filled from
    // the decklist's `commander` slot, signature spells only under
    // Oathbreaker. Netting a slot that is not placed would
    // silently delete a library card; placing a slot that is not netted is the
    // 101-card bug this guards. `place_commanders` is therefore read by BOTH
    // this closure and the placement loop — the single predicate is what keeps
    // the two in lockstep.
    //
    // CR 903.5a's "the commander is one of the 100" identity exists only where
    // a command zone does. A constructed payload can still carry a populated
    // `commander` slot (the deck-builder reuses it the way it reuses the
    // sideboard as a maybeboard, and `resolve_deck_list` forwards the slot
    // without gating), and for those formats the card is an ordinary main-deck
    // copy: `deck_validation.rs` counts it with
    // `CommandZoneNetting::CountVerbatim` precisely so a command-zone entry
    // does NOT discount a main-deck copy. Netting it here would start the game
    // one library card short of the decklist the validator approved.
    //
    // NOTE ON SCOPE: placement was UNCONDITIONAL before this change — every
    // format placed whatever sat in the `commander` slot, and nothing was ever
    // netted. This introduces both the netting and a deliberate narrowing of
    // placement to formats whose command zone holds a decklist card. Two
    // pre-existing tests had to declare `FormatConfig::commander()` to keep
    // passing; that is the narrowing, made visible.
    //
    // The predicate is `command_zone_holds_decklist_commander`, NOT
    // `uses_commander`. `uses_commander` marks a CR 903 Commander variant, not
    // "does the command zone hold a decklist card". Tiny Leaders and
    // Oathbreaker seat a real commander card in the command zone without
    // being CR 903 formats, so `uses_commander` is `false` for both while
    // `deck_validation.rs` nets them with `CommandZoneNetting::NetAgainstMainDeck`.
    // Narrowing on `uses_commander`
    // instead WOULD leave a legal Oathbreaker or Tiny Leaders deck's commander
    // in the library AND unplaced in the command zone, while the validator had
    // already netted it out of the deck-size check — the two would disagree
    // about the same card. That is the trap this predicate exists to avoid, not
    // a bug that shipped. `FormatConfig::command_zone` is not the predicate
    // either:
    // Archenemy (CR 904.3 + CR 904.4: the scheme deck lives in the command
    // zone) and Momir have a command zone that holds no
    // decklist card at all, so netting on it would delete a library card.
    //
    // Called on the RESOLVED config, not the bare `GameFormat`: a Custom
    // format is answered from its own `CommandZoneMode`. Deriving Custom from
    // `uses_commander` would reopen exactly that trap for an
    // Oathbreaker-shaped custom format.
    let place_commanders = state.format_config.command_zone_holds_decklist_commander();
    let oathbreaker = state.format_config.format == crate::types::format::GameFormat::Oathbreaker;
    let netted_main_deck = |deck: &PlayerDeckPayload| -> Vec<DeckEntry> {
        let mut command: Vec<&[DeckEntry]> = Vec::new();
        if place_commanders {
            command.push(deck.commander.as_slice());
        }
        if oathbreaker {
            command.push(deck.signature_spell.as_slice());
        }
        net_command_zone(&deck.main_deck, &command)
    };
    let main_deck_for = |deck: &PlayerDeckPayload| {
        let mut entries = netted_main_deck(deck);
        entries.retain(|entry| entry.count > 0);
        entries
    };
    // CR 702.139a: a designated companion slot represents one card, even when a
    // transport bypasses name-list validation and supplies a resolved entry with
    // an aggregated count. Keep one normalized copy in the game pool;
    // construction validation remains responsible for rejecting an oversized
    // submitted list.
    let companion_slot = state.format_config.companion_slot();
    let designated_companion = |submitted: &[DeckEntry]| -> Vec<DeckEntry> {
        submitted
            .first()
            .cloned()
            .map(|mut entry| {
                entry.count = 1;
                vec![entry]
            })
            .unwrap_or_default()
    };
    let allocate_companion_and_sideboard = |submitted_side: &[DeckEntry],
                                            submitted_companion: &[DeckEntry]|
     -> (Vec<DeckEntry>, Vec<DeckEntry>) {
        let side = if drop_sideboard {
            Vec::new()
        } else {
            submitted_side.to_vec()
        };
        match companion_slot {
            CompanionSlot::SideboardOnly => (side, Vec::new()),
            CompanionSlot::CommanderFamily => (side, designated_companion(submitted_companion)),
            // CR 100.4b + CR 702.139a: in Limited every pool card outside the main
            // deck is a sideboard card, so the designation is one of them. A
            // payload that lists the sideboard nets the designated copy out of it;
            // if no copy is there (all of them were put in the main deck) nothing
            // is designated. The server payload carries no sideboard at all and
            // sends the designated card only in its own slot.
            CompanionSlot::LimitedPool if side.is_empty() => {
                (side, designated_companion(submitted_companion))
            }
            CompanionSlot::LimitedPool => {
                let mut side = side;
                let mut allocated = Vec::new();
                for companion in designated_companion(submitted_companion) {
                    if let Some(copy) = side
                        .iter_mut()
                        .find(|entry| entry.card.name == companion.card.name)
                        .filter(|entry| entry.count > 0)
                    {
                        copy.count -= 1;
                        allocated.push(companion);
                    }
                }
                side.retain(|entry| entry.count > 0);
                (side, allocated)
            }
        }
    };
    let signature_spell_for = |submitted: &[DeckEntry]| -> Vec<DeckEntry> {
        if state.format_config.format == crate::types::format::GameFormat::Oathbreaker {
            submitted.to_vec()
        } else {
            Vec::new()
        }
    };
    // CR 903.4a + CR 903.4b: a commander whose player chooses its color before the game
    // begins has the choice its starting deck fixes latched now, for the whole game. The
    // companion joins the choice only when one choice covers it and the starting deck
    // together (`deck_validation::pregame_chosen_colors`), the rule the pre-game companion
    // offer applies (CR 903.11a). Each entry counts once per copy, so two commanders of one
    // name (CR 903.13e) make two choices. Gated on `place_commanders`: a format whose command
    // zone holds no decklist commander has no commander to choose for.
    let commander_chosen_colors_for =
        |commanders: &[DeckEntry], main: &[DeckEntry], companion: &[DeckEntry]| -> Vec<ManaColor> {
            if !place_commanders {
                // The format rule, not missing data: a populated `commander` slot here is an
                // ordinary main-deck copy, never a commander.
                return Vec::new();
            }
            let commander_faces: Vec<(&CardFace, u32)> = commanders
                .iter()
                .map(|entry| (&entry.card, entry.count))
                .collect();
            let starting_deck = main.iter().map(|entry| (&entry.card, entry.count));
            // The pre-game offer reads only the slot's first entry (`companion_offers`).
            let companion = companion.first().map(|entry| &entry.card);
            pregame_chosen_colors(&commander_faces, starting_deck, companion)
        };

    // Build each Arc<Vec<_>> once and share between registered_X and current_X —
    // they start identical and diverge via Arc::make_mut on first mutation.
    for (seat, deck) in std::iter::once(&payload.player)
        .chain(std::iter::once(&payload.opponent))
        .chain(&payload.ai_decks)
        .enumerate()
    {
        let player = PlayerId(seat as u8);
        let previous = registration.previous_pool(player);
        if let Some(seat) = state.players.iter_mut().find(|seat| seat.id == player) {
            if previous.is_some_and(|pool| pool.registered_sticker_sheets.is_none()) {
                // Older matches retained only the exact active selection.
                seat.sticker_sheets.clone_from(&deck.sticker_sheets);
            } else {
                seat.sticker_sheets.clear();
            }
        }
        let (sideboard, companion) =
            allocate_companion_and_sideboard(&deck.sideboard, &deck.companion);
        let main = Arc::new(main_deck_for(deck));
        let sideboard = Arc::new(sideboard);
        let commander = Arc::new(deck.commander.clone());
        let companion = Arc::new(companion);
        let signature = Arc::new(signature_spell_for(&deck.signature_spell));
        let scheme = Arc::new(deck.scheme_deck.clone());
        let commander_chosen_colors = commander_chosen_colors_for(&commander, &main, &companion);
        state.deck_pools.push(PlayerDeckPool {
            player,
            registered_main: Arc::clone(&main),
            current_main: main,
            registered_sideboard: Arc::clone(&sideboard),
            current_sideboard: sideboard,
            registered_companion: Arc::clone(&companion),
            current_companion: companion,
            registered_commander: Arc::clone(&commander),
            current_commander: commander,
            registered_signature_spell: Arc::clone(&signature),
            current_signature_spell: signature,
            registered_planar_deck: if seat == 0 {
                Arc::new(deck.planar_deck.clone())
            } else {
                Arc::default()
            },
            registered_scheme_deck: Arc::clone(&scheme),
            current_scheme_deck: scheme,
            registered_attraction_deck: previous.map_or_else(
                || Arc::new(deck.attraction_deck.clone()),
                |pool| pool.registered_attraction_deck.clone(),
            ),
            registered_contraption_deck: previous.map_or_else(
                || Arc::new(deck.contraption_deck.clone()),
                |pool| pool.registered_contraption_deck.clone(),
            ),
            // Historical payloads carry the last live selection. Only a new match can
            // establish a registration that the previous pool did not record.
            registered_sticker_sheets: previous.map_or_else(
                || Some(Arc::new(deck.sticker_sheets.clone())),
                |pool| pool.registered_sticker_sheets.clone(),
            ),
            bracket_tier: deck.bracket_tier,
            estimated_bracket_tier: deck.estimated_bracket_tier,
            commander_chosen_colors,
            printings: previous.map_or_else(
                || retained_printing_record(deck),
                |pool| {
                    let mut record = pool.printings.clone().into_inner();
                    if let Some(record) = &mut record {
                        DeckPrintingRecord::clear_companion_release(record);
                    }
                    DisplayOnly::new(record)
                },
            ),
        });
    }

    let continuation_payload = match registration {
        RegistrationSource::Payload => None,
        RegistrationSource::Previous(_) => {
            let mut bound = payload.clone();
            for pool in &state.deck_pools {
                let deck = payload_for_player_mut(&mut bound, pool.player);
                if !drop_sideboard {
                    deck.main_deck = pool.registered_main.as_ref().clone();
                    deck.sideboard = pool.registered_sideboard.as_ref().clone();
                    deck.companion = pool.registered_companion.as_ref().clone();
                }
                bind_continuation_printings(
                    deck,
                    pool.printings.get().as_deref(),
                    state.format_config.sideboard_policy,
                );
                validate_printing_bindings(deck);
            }
            Some(bound)
        }
    };
    // CR 400.1: a seat whose library is stored in another seat's container gets
    // no pool and loads no cards; the holder's pool backs the shared pile.
    let library_holders: Vec<PlayerId> = state
        .players
        .iter()
        .map(|player| player.id)
        .filter(|&seat| state.zone_storage_seat(Zone::Library, seat) == seat)
        .collect();
    state
        .deck_pools
        .retain(|pool| library_holders.contains(&pool.player));

    // Effective indexes belong to creation only. Rules readers later in this
    // function keep the submitted payload, including its pre-netting main deck.
    let creation_payload = continuation_payload.as_ref().unwrap_or(payload);
    for (seat, deck) in std::iter::once(&creation_payload.player)
        .chain(std::iter::once(&creation_payload.opponent))
        .chain(&creation_payload.ai_decks)
        .enumerate()
    {
        let owner = PlayerId(seat as u8);
        if library_holders.contains(&owner) {
            // Ingress and forbidden-sideboard continuations consume the netted prefix.
            let retained = if continuation_payload.is_some() && !drop_sideboard {
                None
            } else {
                Some(netted_main_deck(deck))
            };
            load_player_library(state, deck, retained.as_deref(), owner);
        }
    }

    // CR 903.6 + CR 408.1: Place commanders in the command zone at game start.
    // Gated on the same `place_commanders` predicate `main_deck_for` nets with:
    // a format whose command zone is not filled from the decklist's
    // `commander` slot must neither place a command-zone object nor net the
    // slot out of the library, or a populated-but-inert `commander` slot would
    // add a 61st card to a constructed game.
    #[derive(Copy, Clone)]
    enum CommandZonePlacement {
        Commander,
        NonCommanderLimited,
    }
    let placement = if place_commanders {
        Some(CommandZonePlacement::Commander)
    } else if state
        .format_config
        .command_zone_holds_limited_conspiracies()
    {
        Some(CommandZonePlacement::NonCommanderLimited)
    } else {
        None
    };
    if let Some(placement) = placement {
        // Horde Magic: a Horde seat's submitted deck is wholly replaced by its
        // engine-supplied challenge deck (`load_horde_library` below), so its
        // payload `commander` slot is an inert placeholder — placing it would seat
        // a phantom commander the Horde never owns. Skip the same seats whose
        // libraries are replaced.
        let horde_seats = crate::game::horde::horde_seats(state);
        for (seat, deck) in std::iter::once(&creation_payload.player)
            .chain(std::iter::once(&creation_payload.opponent))
            .chain(&creation_payload.ai_decks)
            .enumerate()
        {
            if horde_seats.contains(&PlayerId(seat as u8)) {
                continue;
            }
            let owner = PlayerId(seat as u8);
            for copy in entry_copies(deck, DeckSection::Commander, None) {
                match placement {
                    CommandZonePlacement::Commander => {
                        let id = create_commander_from_card_face(state, copy.face, owner);
                        stamp_created_card(state, id, copy.printing.as_deref());
                    }
                    CommandZonePlacement::NonCommanderLimited => {
                        // CR 905: only Conspiracy cards start in a Limited command zone.
                        if copy
                            .face
                            .card_type
                            .core_types
                            .contains(&crate::types::card_type::CoreType::Conspiracy)
                        {
                            create_command_zone_card_from_card_face(
                                state,
                                copy.face,
                                copy.printing.as_deref(),
                                owner,
                            );
                        }
                    }
                }
            }
        }
    }

    load_player_attraction_deck(state, &creation_payload.player, PlayerId(0));
    load_player_attraction_deck(state, &creation_payload.opponent, PlayerId(1));
    for (i, ai_deck) in creation_payload.ai_decks.iter().enumerate() {
        load_player_attraction_deck(state, ai_deck, PlayerId((2 + i) as u8));
    }
    load_player_contraption_deck(state, &creation_payload.player, PlayerId(0));
    load_player_contraption_deck(state, &creation_payload.opponent, PlayerId(1));
    for (i, ai_deck) in creation_payload.ai_decks.iter().enumerate() {
        load_player_contraption_deck(state, ai_deck, PlayerId((2 + i) as u8));
    }
    if state.format_config.format == crate::types::format::GameFormat::Oathbreaker {
        // Oathbreaker RC: Place signature spells in the command zone at game start.
        for (seat, deck) in std::iter::once(&creation_payload.player)
            .chain(std::iter::once(&creation_payload.opponent))
            .chain(&creation_payload.ai_decks)
            .enumerate()
        {
            for copy in entry_copies(deck, DeckSection::SignatureSpell, None) {
                let id =
                    create_signature_spell_from_card_face(state, copy.face, PlayerId(seat as u8));
                stamp_created_card(state, id, copy.printing.as_deref());
            }
        }
    }

    if state.format_config.format.is_planechase_family() {
        load_shared_planar_deck(state, &creation_payload.player, PlayerId(0));
    }
    // CR 904.3 / CR 904.13d: both Archenemy variants load the archenemy
    // seat's scheme deck as the shared scheme deck.
    if state.format_config.format.is_archenemy_family() {
        let archenemy = crate::game::topology::archenemy(state).unwrap_or(PlayerId(0));
        load_shared_scheme_deck(
            state,
            payload_for_player(creation_payload, archenemy),
            archenemy,
        );
    }

    // Momir Basic: grant each player a game-start command-zone emblem carrying
    // the random-creature-token activated ability (CR 114.1 / CR 113.1b). The
    // emblem's random creature is drawn from `GameState::card_db` when the
    // ability RESOLVES, so this grant has no ordering dependency on the card
    // database being installed yet.
    if state.format_config.format == crate::types::format::GameFormat::Momir {
        for i in 0..state.players.len() {
            let player = PlayerId(i as u8);
            let emblem_id = crate::game::effects::create_emblem::grant_emblem(
                state,
                player,
                Vec::new(),
                Vec::new(),
                vec![momir_emblem_ability()],
            );
            // CR 114.5: give the emblem chip a face. `grant_emblem` leaves
            // `emblem_source` unset (it has no ability source of its own), so
            // attach Momir Vig as the display-only art provenance the client
            // already renders for emblems. Name-only is sufficient — the
            // name-based image path resolves the art crop from the card pool.
            if let Some(obj) = state.objects.get_mut(&emblem_id) {
                obj.emblem_source = Some(crate::game::game_object::EmblemSource {
                    name: MOMIR_EMBLEM_SOURCE_NAME.to_string(),
                    printed_ref: None,
                    printing: crate::types::display_only::DisplayOnly::default(),
                });
            }
        }
    }

    // Horde Magic: grant the Horde seat its game-start command-zone emblem
    // (haste + forced attackers on the Horde's creatures). Mirrors the Momir
    // emblem grant above; scoped to the single Horde seat, unlike Momir's
    // all-seat loop, because only the Horde controls Horde creatures.
    if state.format_config.format == crate::types::format::GameFormat::Horde {
        let ruleset = state.format_config.horde_ruleset.as_ref();
        let forced_attackers = ruleset.is_some_and(|r| r.horde_creatures_forced_attackers);
        // Haste is per-deck: the classic Hordes grant it, default Turtle does
        // not (booklet p. 6 excludes newly entered creatures from combat).
        let haste = ruleset.is_some_and(|r| r.horde_creatures_haste);
        // Every Horde seat gets the emblem — a two-Horde deck (LOTR Two Towers) has
        // two commanders, each controlling its own creatures.
        for horde_seat in crate::game::horde::horde_seats(state) {
            grant_horde_emblem(state, horde_seat, forced_attackers, haste);
        }
    }

    // Turtle Team-Up: load the shuffled Boss pile and deploy stage 1. Beside
    // the emblem grant because it is the same kind of game-start setup; gated
    // on the ruleset's `boss_stages` axis so every classic deck skips it. Deck
    // loading is event-free by design (no consumer exists yet at setup), so
    // stage-1 deploy events (Boss zone moves, Leatherhead's potential
    // enter-gain) go to a throwaway vec — the STATE (pile, deployed Bosses,
    // grafted abilities, life) is what setup must produce.
    if crate::game::horde::has_boss_stages(state) {
        if let Some(&horde_seat) = crate::game::horde::horde_seats(state).first() {
            let mut setup_events = Vec::new();
            crate::game::boss::setup_boss_game(state, horde_seat, &mut setup_events);
        }
    }

    // Collect all creature subtypes for Changeling CDA expansion.
    // CR 205.2b + CR 205.3g + CR 205.3m + CR 205.3q + CR 308.1: delegate to the
    // single shared vocabulary authority in `database/card_db.rs` so deck-only
    // loads exclude canonical non-creature subtypes (e.g. Vehicle on a Kindred
    // Artifact — Wizard Vehicle, Forest on a Land Creature — Forest Dryad) even
    // when no pure non-creature card carrying that subtype is in the decks.
    let all_entries = payload
        .player
        .main_deck
        .iter()
        .chain(&payload.player.commander)
        .chain(&payload.opponent.main_deck)
        .chain(&payload.opponent.commander)
        .chain(
            payload
                .ai_decks
                .iter()
                .flat_map(|d| d.main_deck.iter().chain(d.commander.iter())),
        );
    state.all_creature_types = crate::database::card_db::collect_creature_type_vocabulary(
        all_entries.map(|entry| &entry.card.card_type),
    );

    if !state.planar_deck.is_empty() {
        crate::util::im_ext::shuffle_vector(
            &mut state.planar_deck,
            state.rng.draw(RandomDraw::Placement),
        );
    }
    if !state.scheme_deck.is_empty() {
        crate::util::im_ext::shuffle_vector(
            &mut state.scheme_deck,
            state.rng.draw(RandomDraw::Placement),
        );
    }

    // CR 103.2a: latch each seat's submitted starting-deck size — the netted
    // library plus the placed command-zone decklist cards (commanders when the
    // format seats them, Oathbreaker signature spells), single-counted by
    // construction through `net_command_zone` (a copy netted out of the
    // library is counted exactly once, in the command zone). Sideboards,
    // companions, planar / scheme / attraction / contraption decks, and emblems
    // are NOT starting-deck cards (CR 103.2a / CR 702.139b) and are excluded.
    // `Player::starting_deck_size` never changes mid-game: Whtz's "had"
    // reads this snapshot, not the live library.
    // Boundary: engine-replaced libraries (Horde challenge decks) keep the
    // submitted-placeholder count — no starting-deck reader exists for those
    // seats, so the latch is inert there rather than silently redefined.
    let starting_size = |deck: &PlayerDeckPayload| -> u32 {
        let main: u32 = netted_main_deck(deck).iter().map(|entry| entry.count).sum();
        let mut placed_zone = 0u32;
        if place_commanders {
            placed_zone += deck.commander.iter().map(|entry| entry.count).sum::<u32>();
        }
        if oathbreaker {
            placed_zone += deck
                .signature_spell
                .iter()
                .map(|entry| entry.count)
                .sum::<u32>();
        }
        main.saturating_add(placed_zone)
    };
    for (seat, deck) in std::iter::once(&payload.player)
        .chain(std::iter::once(&payload.opponent))
        .chain(&payload.ai_decks)
        .enumerate()
    {
        if let Some(player) = state.players.get_mut(seat) {
            player.starting_deck_size = starting_size(deck);
        }
    }

    // Shuffle each player's library and supplementary decks.
    let GameState { players, rng, .. } = state;
    for player in players.iter_mut() {
        crate::util::im_ext::shuffle_vector(&mut player.library, rng.draw(RandomDraw::Placement));
        crate::util::im_ext::shuffle_vector(
            &mut player.attraction_deck,
            rng.draw(RandomDraw::Placement),
        );
        crate::util::im_ext::shuffle_vector(
            &mut player.contraption_deck,
            rng.draw(RandomDraw::Placement),
        );
    }
}

/// Assign library object/card IDs in an order independent of the submitted
/// deck list. Public stack/battlefield objects retain their `ObjectId`, so
/// allocating IDs in deck-list order would let opponents recover the hidden
/// identity behind any later face-down spell. The normal library shuffle is
/// intentionally separate: revealed ID/name pairs carry no information about
/// the current order of unrevealed cards.
fn load_player_library(
    state: &mut GameState,
    payload: &PlayerDeckPayload,
    retained: Option<&[DeckEntry]>,
    owner: PlayerId,
) {
    let mut copies = entry_copies(payload, DeckSection::MainDeck, retained);
    assign_basic_land_art(&mut copies);
    shuffle_copy_placement(state, &mut copies);
    for copy in copies {
        let id = create_object_from_card_face(state, copy.face, owner);
        stamp_created_card_shared(
            state,
            id,
            copy.printing
                .map(|printing| SharedPrinting::new(printing.into_owned())),
        );
    }
}

/// Produces a fresh ID-allocation order for every hidden-order deck before its
/// usual game-start shuffle. This prevents a public object ID from encoding the
/// submitted deck-list position once the card is later revealed.
fn shuffled_entry_copies<'a>(
    state: &mut GameState,
    payload: &'a PlayerDeckPayload,
    section: DeckSection,
) -> Vec<DeckCardCopy<'a>> {
    let mut copies = entry_copies(payload, section, None);
    shuffle_copy_placement(state, &mut copies);
    copies
}

struct DeckCardCopy<'a> {
    face: &'a CardFace,
    printing: Option<Cow<'a, CardPrinting>>,
}

fn shuffle_copy_placement(state: &mut GameState, copies: &mut [DeckCardCopy<'_>]) {
    copies.shuffle(state.rng.draw(RandomDraw::Placement));
}

#[derive(Deserialize)]
struct BasicLandArtCatalog {
    version: NonZeroU8,
    lands: HashMap<String, BasicLandArt>,
}

#[derive(Deserialize)]
struct BasicLandArt {
    choices: Vec<BasicLandArtChoice>,
    aliases: HashMap<String, String>,
}

#[derive(Deserialize)]
struct BasicLandArtChoice {
    illustration_id: String,
    #[serde(rename = "set")]
    set_code: String,
    collector_number: String,
}

impl BasicLandArt {
    fn illustration(&self, printing: &CardPrinting) -> Option<&str> {
        let set = printing.set_code.to_ascii_lowercase();
        let collector = printing.collector_number.as_str();
        self.choices
            .iter()
            .find(|choice| choice.set_code == set && choice.collector_number == collector)
            .map(|choice| choice.illustration_id.as_str())
            .or_else(|| {
                self.aliases
                    .get(&format!("{set}/{collector}"))
                    .map(String::as_str)
            })
    }
}

#[derive(Default)]
struct BasicLandArtRotation<'a> {
    occupied: HashSet<&'a str>,
    choices: Vec<&'a BasicLandArtChoice>,
    next: usize,
}

fn basic_land_art_identity(face: &CardFace) -> Option<&str> {
    // CR 205.4c: the Basic supertype is distinct from a basic land subtype.
    if face.card_type.supertypes.contains(&Supertype::Basic)
        && face.card_type.core_types.contains(&CoreType::Land)
    {
        face.scryfall_oracle_id.as_deref()
    } else {
        None
    }
}

/// CR 203.1 + CR 206.1: assign display art after owner binding and netting,
/// before placement. All retained owner choices reserve illustrations before
/// the first vacancy is filled.
fn assign_basic_land_art(copies: &mut [DeckCardCopy<'_>]) {
    static CATALOG: OnceLock<BasicLandArtCatalog> = OnceLock::new();
    let catalog = CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../data/basic-land-art-v1.json"))
            .expect("embedded basic-land art catalog must be valid")
    });

    let mut rotations: HashMap<&str, BasicLandArtRotation<'_>> = HashMap::new();
    for copy in copies.iter() {
        let Some(identity) = basic_land_art_identity(copy.face) else {
            continue;
        };
        let Some(art) = catalog.lands.get(identity) else {
            continue;
        };
        let rotation = rotations.entry(identity).or_default();
        if let Some(illustration) = copy
            .printing
            .as_deref()
            .and_then(|row| art.illustration(row))
        {
            rotation.occupied.insert(illustration);
        }
    }

    for (identity, rotation) in &mut rotations {
        let (used, unused): (Vec<_>, Vec<_>) = catalog.lands[*identity]
            .choices
            .iter()
            .partition(|choice| rotation.occupied.contains(choice.illustration_id.as_str()));
        rotation.choices = unused;
        rotation.choices.extend(used);
        assert!(
            !rotation.choices.is_empty(),
            "covered basic land must have art choices"
        );
    }

    for copy in copies.iter_mut().filter(|copy| copy.printing.is_none()) {
        let Some(rotation) =
            basic_land_art_identity(copy.face).and_then(|identity| rotations.get_mut(identity))
        else {
            continue;
        };
        let choice = rotation.choices[rotation.next];
        copy.printing = Some(Cow::Owned(CardPrinting {
            set_code: choice.set_code.clone(),
            collector_number: choice.collector_number.clone(),
            finish: None,
            automatic_art_catalog_version: Some(catalog.version),
        }));
        rotation.next = (rotation.next + 1) % rotation.choices.len();
    }
}

/// CR 203.1 + CR 206.1: the display-only record a seat's pool retains: the payload's
/// normalized rows, resolved face lookup names, and first-game outside ordinals.
/// Database-free loading retains the same record.
///
/// Deck ingress derives one round-trip name per face. Preserve each distinct key
/// claim from resolved payloads in binding order so continuation allocation can
/// detect shared keys, including claims after a face's first binding.
fn retained_printing_record(
    deck: &PlayerDeckPayload,
) -> DisplayOnly<Option<Arc<DeckPrintingRecord>>> {
    if deck.printings.is_empty()
        && !deck.printing_entry_names.iter().any(|binding| {
            binding.section == DeckSection::Companion && binding.row_positions.is_some()
        })
    {
        return DisplayOnly::new(None);
    }
    let mut lookup_names: Vec<DeckFaceLookupName> = Vec::new();
    for binding in &deck.printing_entry_names {
        let face = &section_entries(deck, binding.section)
            .get(binding.entry_index)
            .expect("printing binding index must name an original resolved entry")
            .card;
        if !lookup_names
            .iter()
            .any(|known| known.name == binding.name && known.names(binding.section, face))
        {
            lookup_names.push(DeckFaceLookupName::of(
                binding.section,
                face,
                binding.name.clone(),
            ));
        }
    }
    let mut outside_positions: Vec<PositionedDeckFacePrintings> = Vec::new();
    for section in [DeckSection::Sideboard, DeckSection::Companion] {
        if !deck
            .printing_entry_names
            .iter()
            .any(|binding| binding.section == section && binding.row_positions.is_some())
        {
            continue;
        }
        let copies = entry_copies_with(deck, section, None, |face, row| (face, row));
        let mut entries = HashMap::new();
        for (face, row) in copies {
            let index = entries.entry(deck_face_identity(face)).or_insert_with(|| {
                let index = outside_positions.len();
                let name = lookup_names
                    .iter()
                    .find(|known| known.names(section, face))?;
                outside_positions.push(PositionedDeckFacePrintings {
                    face: name.clone(),
                    rows: Vec::new(),
                });
                Some(index)
            });
            if let Some(index) = *index {
                outside_positions[index].rows.push(row);
            }
        }
    }
    DisplayOnly::new(Some(Arc::new(
        DeckPrintingRecord::new(deck.printings.clone(), lookup_names)
            .with_outside_positions(outside_positions),
    )))
}

/// CR 100.4b + CR 702.139a: an unrevealed Limited designation rejoins the sideboard.
/// Its printing appends to the receiving face's game-local allocation.
pub(crate) fn release_companion_to_sideboard(
    pool: &mut PlayerDeckPool,
    entry: &DeckEntry,
    _game: u8,
) {
    let receiving_face = add_deck_copies(
        Arc::make_mut(&mut pool.current_sideboard),
        entry,
        entry.count,
    );
    let Some(record) = pool.printings.get().as_deref() else {
        return;
    };
    let Some(source) = record.positioned_face(DeckSection::Companion, &entry.card) else {
        return;
    };
    let release = ReleasedCompanionPrinting {
        face: DeckFaceLookupName::of(DeckSection::Sideboard, receiving_face, source.name.clone()),
        count: entry.count,
        printing: record
            .printing_of(DeckSection::Companion, &entry.card, 0)
            .cloned(),
    };
    if let Some(mut record) = std::mem::take(&mut pool.printings).into_inner() {
        Arc::make_mut(&mut record).register_companion_release(release);
        pool.printings = DisplayOnly::new(Some(record));
    }
}

/// CR 400.11a + CR 400.11b + CR 702.139a: the owner's printing for the copy of `face`
/// that is about to leave `section` (outside the game) as a new object. Copies leave
/// in registration order. The ordinal counts copies of this face already taken from the
/// section this game: registered capacity and game-local releases minus current capacity,
/// plus copies brought in by outside-the-game effects (`outside_game_cards_brought_in`).
/// CR 203.1 + CR 206.1: display-only; no rules path reads the result.
///
/// `section` reuses `DeckSection` rather than a new two-variant source enum, because the
/// record's rows are keyed by `DeckSection`. The non-outside-game arms return `None`
/// exhaustively, so a section added later is a build error here.
pub(crate) fn outside_game_copy_printing(
    pool: &PlayerDeckPool,
    brought_in: &[OutsideGameCardUse],
    game: u8,
    section: DeckSection,
    face: &CardFace,
) -> Option<SharedPrinting> {
    let record = pool.printings.get().as_deref()?;
    // Only the sideboard has an outside-the-game effect that brings copies in mid-game.
    let (registered, current, brought_in) = match section {
        DeckSection::Sideboard => (
            &pool.registered_sideboard,
            &pool.current_sideboard,
            brought_in,
        ),
        DeckSection::Companion => (&pool.registered_companion, &pool.current_companion, &[][..]),
        // No outside-the-game creator takes from these; their copies are stamped at load
        // by `entry_copies`.
        DeckSection::MainDeck
        | DeckSection::Commander
        | DeckSection::AttractionDeck
        | DeckSection::PlanarDeck
        | DeckSection::SchemeDeck
        | DeckSection::ContraptionDeck
        | DeckSection::SignatureSpell
        | DeckSection::Unknown => return None,
    };
    let identity = deck_face_identity(face);
    // A multi-pick outside-game choice calls the sideboard route once per selection, and
    // each call adds 1 to `count`, so copies are counted, not uses.
    let brought: u64 = brought_in
        .iter()
        .filter(|used| used.player == pool.player)
        .filter(|used| {
            current
                .get(used.sideboard_index)
                .is_some_and(|entry| deck_face_identity(&entry.card) == identity)
        })
        .map(|used| u64::from(used.count))
        .sum();
    let capacity = face_capacity(registered, face);
    let release = (section == DeckSection::Sideboard)
        .then(|| record.companion_release(face))
        .flatten();
    let released = release.map_or(0, |release| u64::from(release.count));
    let mut taken = (capacity + released).saturating_sub(face_capacity(current, face)) + brought;
    if let Some(release) = release.filter(|_| (capacity..capacity + released).contains(&taken)) {
        return release.printing.clone().map(SharedPrinting::new);
    }
    if section == DeckSection::Sideboard && game > 1 {
        // Restore uses the saved game-start lists and ordinal. Existing objects keep
        // their stamps.
        let PlayablePrintingAllocation {
            streams: [_, stream],
            unabsorbed: [main, sideboard],
        } = continuation_allocation(
            record,
            face,
            &pool.registered_companion,
            [face_capacity(&pool.registered_main, face), capacity],
        );
        for span in stream.into_iter().chain(sideboard).chain(main) {
            if taken < u64::from(span.count) {
                let mut printing = span.printing?.clone();
                printing.automatic_art_catalog_version = None;
                return Some(SharedPrinting::new(printing));
            }
            taken -= u64::from(span.count);
        }
        return None;
    }
    record
        .printing_of(section, face, u32::try_from(taken).ok()?)
        .cloned()
        .map(SharedPrinting::new)
}

/// Validate correspondence before any object, pool or RNG mutation.
fn validate_printing_bindings(payload: &PlayerDeckPayload) {
    let mut positioned_rows = HashSet::new();
    let mut bindings = HashMap::new();
    let mut capacities: [HashMap<&str, u64>; 10] = std::array::from_fn(|_| HashMap::new());
    for binding in &payload.printing_entry_names {
        let entry = section_entries(payload, binding.section)
            .get(binding.entry_index)
            .expect("printing binding index must name an original resolved entry");
        let key = (section_index(binding.section), binding.entry_index);
        if let Some(previous) = bindings.insert(key, binding) {
            assert!(
                previous.row_positions.is_none()
                    && binding.row_positions.is_none()
                    && previous.name == binding.name,
                "conflicting printing entry bindings"
            );
        } else if let Some(positions) = &binding.row_positions {
            assert_eq!(
                positions.len(),
                entry.count as usize,
                "wrong printing ordinal capacity"
            );
            for &index in positions.iter().flatten() {
                let row = payload
                    .printings
                    .get(index)
                    .expect("positioned printing row is out of bounds");
                assert!(
                    row.section == binding.section
                        && row.name == binding.name
                        && row.count == 1
                        && is_admissible_printing_row(row),
                    "invalid positioned printing row"
                );
                assert!(
                    positioned_rows.insert(index),
                    "duplicate positioned printing row"
                );
            }
        } else {
            *capacities[key.0].entry(&binding.name).or_default() += u64::from(entry.count);
        }
    }
    for (index, row) in payload.printings.iter().enumerate() {
        if positioned_rows.contains(&index) {
            continue;
        }
        let remaining = capacities[section_index(row.section)]
            .get_mut(row.name.as_str())
            .expect("annotated payload requires normalized printing entry bindings");
        assert!(
            row.count > 0 && u64::from(row.count) <= *remaining,
            "printing stream exceeds resolved entry capacity"
        );
        *remaining -= u64::from(row.count);
    }
}

struct PrintingCursor<'a> {
    rows: Vec<(usize, &'a DeckPrinting)>,
    row: usize,
    consumed: u32,
}

impl PrintingCursor<'_> {
    fn next(&mut self) -> Option<usize> {
        let &(index, row) = self.rows.get(self.row)?;
        self.consumed += 1;
        if self.consumed == row.count {
            self.row += 1;
            self.consumed = 0;
        }
        Some(index)
    }
}

fn entry_copies<'a>(
    payload: &'a PlayerDeckPayload,
    section: DeckSection,
    retained: Option<&[DeckEntry]>,
) -> Vec<DeckCardCopy<'a>> {
    entry_copies_with(payload, section, retained, |face, index| DeckCardCopy {
        face,
        printing: index.map(|index| Cow::Borrowed(&payload.printings[index].printing)),
    })
}

fn entry_copies_with<'a, T>(
    payload: &'a PlayerDeckPayload,
    section: DeckSection,
    retained: Option<&[DeckEntry]>,
    mut bind: impl FnMut(&'a CardFace, Option<usize>) -> T,
) -> Vec<T> {
    let entries = section_entries(payload, section);
    let bindings: HashMap<usize, &DeckEntryLookupName> = payload
        .printing_entry_names
        .iter()
        .filter(|binding| binding.section == section)
        .map(|binding| (binding.entry_index, binding))
        .collect();
    let positioned: HashSet<_> = bindings
        .values()
        .filter_map(|binding| binding.row_positions.as_ref())
        .flatten()
        .flatten()
        .copied()
        .collect();
    let mut streams: HashMap<&str, PrintingCursor<'a>> = HashMap::new();
    for (index, row) in payload.printings.iter().enumerate() {
        if row.section != section || positioned.contains(&index) {
            continue;
        }
        streams
            .entry(&row.name)
            .or_insert_with(|| PrintingCursor {
                rows: Vec::new(),
                row: 0,
                consumed: 0,
            })
            .rows
            .push((index, row));
    }
    let capacity = retained
        .unwrap_or(entries)
        .iter()
        .map(|entry| entry.count as usize)
        .sum();
    let mut copies = Vec::with_capacity(capacity);
    for (index, entry) in entries.iter().enumerate() {
        let removed = retained.map_or(0, |counts| entry.count - counts[index].count);
        let binding = bindings.get(&index);
        let mut cursor = binding.and_then(|binding| streams.get_mut(binding.name.as_str()));
        for ordinal in 0..entry.count {
            let row = match binding.and_then(|binding| binding.row_positions.as_ref()) {
                Some(positions) => positions[ordinal as usize],
                None => cursor.as_mut().and_then(|cursor| cursor.next()),
            };
            if ordinal >= removed {
                copies.push(bind(&entry.card, row));
            }
        }
    }
    copies
}

/// Creation-only display metadata: called where an object is created from a deck-pool entry
/// (load, companion to hand, sideboard fetch); never by hydration or by a transition of an
/// existing object.
pub(crate) fn stamp_created_card(
    state: &mut GameState,
    id: crate::types::identifiers::ObjectId,
    printing: Option<&CardPrinting>,
) {
    stamp_created_card_shared(
        state,
        id,
        printing.map(|printing| SharedPrinting::new(printing.clone())),
    );
}

/// `stamp_created_card` for a printing already held behind a `SharedPrinting` (a companion's
/// captured one, an outside-the-game copy's): the object shares that allocation.
pub(crate) fn stamp_created_card_shared(
    state: &mut GameState,
    id: crate::types::identifiers::ObjectId,
    printing: Option<SharedPrinting>,
) {
    if let Some(printing) = printing {
        let object = state.objects.get_mut(&id).expect("just created");
        // One allocation shared by the live and the base printing: both start as the same one.
        object.printing = crate::types::display_only::DisplayOnly::new(Some(printing.clone()));
        object.base_printing = crate::types::display_only::DisplayOnly::new(Some(printing));
    }
}

/// Canonical init sequence for every transport layer: load the decks into
/// the state, then hydrate runtime-only fields (back_face, layout_kind)
/// from the CardDatabase.
///
/// Rehydration populates `GameObject::back_face` for dual-faced cards
/// (Adventure, Omen, Modal DFC, Transform, Meld, Prepare). Without it,
/// `is_adventure_card`, `swap_to_adventure_face`, and the MDFC face-choice
/// gate all silently no-op because `back_face` stays `None`. The WASM
/// bridge, `server-core`, and Tauri commands must all route through here
/// so the three transports can't drift apart again (see the Sagu Wildling
/// multiplayer regression that motivated this consolidation).
///
/// `db` is `Option` only because some call paths (Tauri desktop today)
/// don't yet thread a CardDatabase into their init. Passing `None` emits
/// a `tracing::warn!` so the gap is visible in logs rather than hidden.
pub fn load_and_hydrate_decks(
    state: &mut GameState,
    payload: &DeckPayload,
    db: Option<&CardDatabase>,
) {
    bind_submitted_sleeves(state, payload);
    // Momir's Madness supplies a fixed deck (CR-defined: 12× each snow basic) for
    // every seat — players never build it. Synthesize it here, in the canonical
    // init path shared by all transports, so web/server/tauri and every AI seat
    // receive the identical deck. Hydration needs the CardDatabase to resolve the
    // snow-basic names; with no db we fall back to whatever was submitted.
    let momir_payload;
    let payload = if state.format_config.format == crate::types::format::GameFormat::Momir {
        match db {
            Some(card_db) => {
                momir_payload = momir_fixed_deck_payload(card_db, payload);
                &momir_payload
            }
            None => payload,
        }
    } else {
        payload
    };
    // Dandân loads its one pile (the submitted one, else the default) into the
    // shared library's holder seat; with no db we fall back to whatever was
    // submitted, as Momir does.
    let dandan_payload;
    let payload = if state.format_config.format == crate::types::format::GameFormat::Dandan {
        match db {
            Some(card_db) => {
                dandan_payload = dandan_pile_payload(card_db, payload, state.canonical_seat());
                &dandan_payload
            }
            None => payload,
        }
    } else {
        payload
    };
    let planechase_payload;
    let payload = if state.format_config.format.is_planechase_family()
        && payload.player.planar_deck.is_empty()
    {
        match db {
            Some(card_db) => {
                planechase_payload = {
                    let mut payload = payload.clone();
                    payload.player.planar_deck = default_planar_deck_entries(card_db);
                    payload
                };
                &planechase_payload
            }
            None => payload,
        }
    } else {
        payload
    };
    let archenemy_payload;
    // Both Archenemy variants inject the default scheme deck when the
    // archenemy seat submitted none — 20 distinct schemes satisfies
    // CR 904.3 and CR 904.13d alike.
    let payload = if state.format_config.format.is_archenemy_family() {
        let archenemy = crate::game::topology::archenemy(state).unwrap_or(PlayerId(0));
        if payload_for_player(payload, archenemy)
            .scheme_deck
            .is_empty()
        {
            match db {
                Some(card_db) => {
                    archenemy_payload = {
                        let mut payload = payload.clone();
                        payload_for_player_mut(&mut payload, archenemy).scheme_deck =
                            default_scheme_deck_entries(card_db);
                        payload
                    };
                    &archenemy_payload
                }
                None => payload,
            }
        } else {
            payload
        }
    } else {
        payload
    };
    load_decks(state, payload, RegistrationSource::Payload);
    match db {
        Some(db) => {
            // Horde Magic: inject the Horde seat's engine-supplied library
            // (~300 cards) BEFORE rehydration so the freshly-created non-token
            // cards get their DFC `back_face`/layout hydrated alongside every
            // other object. Seat-scoped (like the Archenemy scheme deck),
            // unlike Momir's all-seat overwrite: survivors keep their submitted
            // decks. Library-resident tokens carry no `printed_ref`, so
            // rehydration skips them and their materialized bodies are
            // preserved. `load_horde_library` shuffles the Horde library itself
            // (CR 103.3) — `load_deck_into_state`'s per-player shuffle already
            // ran, before these cards existed.
            if state.format_config.format == crate::types::format::GameFormat::Horde {
                // Load each Horde seat's own library: seat i gets `horde_decks()[i]`
                // (the primary `challenge_deck` for the archenemy seat, then each
                // co-horde for a two-Horde deck like LOTR Two Towers). `horde_seats`
                // and `horde_decks` are both in seat order, so they zip 1:1.
                let horde_seats = crate::game::horde::horde_seats(state);
                let horde_decks: Vec<crate::types::format::ChallengeDeck> = state
                    .format_config
                    .horde_ruleset
                    .as_ref()
                    .map(|r| r.horde_decks())
                    .unwrap_or_default();
                for (horde_seat, deck) in horde_seats.into_iter().zip(horde_decks) {
                    load_horde_library(state, db, horde_seat, deck);
                }
            }
            hydrate_loaded_game_from_card_db(state, db);
        }
        None => {
            // Latch the warning so a long-running desktop session that
            // starts many games doesn't spam the log on each match.
            // The invariant "some transport is still not passing a db"
            // only needs to be seen once per process.
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    "load_and_hydrate_decks called without a CardDatabase — \
                     dual-faced cards (Adventure, Omen, MDFC, Transform, Meld) \
                     will have back_face=None and their face-specific behavior \
                     will be disabled. Thread a CardDatabase through this call \
                     site to fix. (This warning is emitted once per process.)"
                );
            }
        }
    }
}

/// Hydrate a game whose decks `load_deck_into_state` has just loaded: printed
/// faces and the card-database-derived registries (`rehydrate_game_from_card_db`)
/// plus the full-corpus creature subtype vocabulary.
///
/// The second half of [`load_and_hydrate_decks`], shared with the between-games
/// rebuild (`match_flow`), which reloads decks already synthesized by game one
/// and must not re-run the payload synthesis above.
pub(crate) fn hydrate_loaded_game_from_card_db(state: &mut GameState, db: &CardDatabase) {
    super::printed_cards::rehydrate_game_from_card_db(state, db);
    // CR 205.3m: Seed the creature subtype vocabulary from the full
    // card corpus (not just loaded decks) so types printed only on cards
    // outside this deck, like Saproling and Golem, are recognized
    // by `SharesQuality::CreatureType` (Coat of Arms #1471), the
    // Changeling expansion, and `ChoiceType::CreatureType` (Morophon
    // #1472). The deck-only union performed by `load_deck_into_state`
    // remains as a safety net for the `db == None` path.
    let mut merged: HashSet<String> = state.all_creature_types.drain(..).collect();
    merged.extend(db.creature_type_vocabulary().iter().cloned());
    let mut sorted: Vec<String> = merged.into_iter().collect();
    sorted.sort();
    state.all_creature_types = sorted;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::object_reads::Reader;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ContinuousModification, Effect, PtValue, QuantityExpr,
        StaticDefinition, TargetFilter,
    };
    use crate::types::card_type::CardType;
    use crate::types::format::FormatConfig;
    use crate::types::keywords::Keyword;
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};

    use super::super::printed_cards::derive_colors_from_mana_cost;

    #[test]
    fn printing_positions_decode_legacy_and_project_privately() {
        use crate::game::visibility::filter_state_for_viewer;
        use crate::types::game_state::WaitingFor;
        use serde_json::json;

        let db = snow_basics_db();
        let name = "Snow-Covered Forest";
        let face = db.get_face_by_name(name).unwrap();
        let main = DeckSection::MainDeck;
        let side = DeckSection::Sideboard;
        let historical_binding = json!({"section": "main_deck", "entry_index": 0, "name": name});
        let binding: DeckEntryLookupName =
            serde_json::from_value(historical_binding.clone()).unwrap();
        assert_eq!(serde_json::to_value(&binding).unwrap(), historical_binding);
        let printing = CardPrinting::owner("khm", "284");
        let row = |section| DeckPrinting {
            section,
            name: name.into(),
            count: 1,
            printing: printing.clone(),
        };
        let historical_record = json!({
            "rows": [row(main)],
            "lookup_names": [DeckFaceLookupName::of(main, face, name.into())],
        });
        let record: DeckPrintingRecord = serde_json::from_value(historical_record.clone()).unwrap();
        assert_eq!(serde_json::to_value(&record).unwrap(), historical_record);
        assert_eq!(record.printing_of(main, face, 0), Some(&printing));

        let mut payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry::from_resolved_face(&db, face, 1)],
                sideboard: vec![DeckEntry::from_resolved_face(&db, face, 2)],
                printing_entry_names: vec![binding],
                printings: vec![row(main)],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut state = GameState::new(FormatConfig::freeform(), 2, 42);
        load_deck_into_state(&mut state, &payload);
        let id = state.players[0].library[0];
        assert_eq!(
            state.objects[&id].printing.get().as_deref(),
            Some(&printing)
        );

        bind_trusted_deck_printings(
            &db,
            &mut payload.player,
            FormatConfig::freeform().companion_slot(),
            [TrustedPrintingPosition {
                entry_index: 0,
                ordinal: 1,
                row: row(side),
            }],
        )
        .unwrap();
        let payload: DeckPayload =
            serde_json::from_value(serde_json::to_value(payload).unwrap()).unwrap();
        let mut state = GameState::new(FormatConfig::freeform(), 2, 42);
        load_deck_into_state(&mut state, &payload);
        let retained = state.deck_pools[0].printings.get().as_deref().unwrap();
        let encoded = serde_json::to_value(retained).unwrap();
        let decoded: DeckPrintingRecord = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded, *retained);
        assert!(encoded["outside_positions"].is_array());
        assert_eq!(decoded.printing_of(side, face, 1), Some(&printing));
        assert_eq!(decoded.printing_of(side, face, 0), None);
        let pool = &state.deck_pools[0];
        assert!(outside_game_copy_printing(pool, &[], 1, side, face).is_none());
        let fetched = [OutsideGameCardUse {
            player: PlayerId(0),
            sideboard_index: 0,
            count: 1,
        }];
        assert_eq!(
            outside_game_copy_printing(pool, &fetched, 1, side, face).as_deref(),
            Some(&printing)
        );
        assert!(filter_state_for_viewer(&state, PlayerId(0)).deck_pools[0]
            .printings
            .get()
            .is_none());

        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: Default::default(),
            min_main_deck_size: 1,
            max_sideboard_size: None,
        };
        let owner = filter_state_for_viewer(&state, PlayerId(0));
        let display = owner.deck_pools[0].printings.get().as_deref().unwrap();
        assert_eq!(display.rows(), [row(side), row(main)]);
        assert!(serde_json::to_value(display)
            .unwrap()
            .get("outside_positions")
            .is_none());
        assert!(filter_state_for_viewer(&state, PlayerId(1)).deck_pools[0]
            .printings
            .get()
            .is_none());
        assert!(state.deck_pools[0]
            .printings
            .get()
            .as_ref()
            .unwrap()
            .has_private_positions());
    }

    #[test]
    fn dandan_pile_remaps_positioned_printing_rows() {
        let db = snow_basics_db();
        let name = "Snow-Covered Forest";
        let face = db.get_face_by_name(name).unwrap();
        let positioned_art = CardPrinting::owner("khm", "285");
        let dense_art = CardPrinting::owner("khm", "284");
        let row = |section, printing| DeckPrinting {
            section,
            name: name.into(),
            count: 1,
            printing,
        };
        for positioned in [true, false] {
            let mut payload = DeckPayload {
                player: PlayerDeckPayload {
                    main_deck: vec![
                        DeckEntry::from_resolved_face(&db, face, 2),
                        DeckEntry::from_resolved_face(&db, face, 1),
                    ],
                    sideboard: vec![DeckEntry::from_resolved_face(&db, face, 1)],
                    printings: vec![
                        row(DeckSection::Sideboard, dense_art.clone()),
                        row(DeckSection::MainDeck, positioned_art.clone()),
                        row(DeckSection::MainDeck, dense_art.clone()),
                    ],
                    ..Default::default()
                },
                ..Default::default()
            };
            normalize_deck_printings(&db, &mut payload.player);
            if positioned {
                let binding = payload
                    .player
                    .printing_entry_names
                    .iter_mut()
                    .find(|binding| {
                        binding.section == DeckSection::MainDeck && binding.entry_index == 0
                    })
                    .unwrap();
                // Without remapping, index 1 still points to a valid main row, but swaps
                // the chosen arts of the positioned copy and the dense sibling.
                binding.row_positions = Some(vec![None, Some(1)]);
            }
            let mut placement = [0, 1, 2];
            let mut placement_state = GameState::new(FormatConfig::dandan(), 2, 42);
            placement.shuffle(placement_state.rng.draw(RandomDraw::Placement));
            let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
            load_and_hydrate_decks(&mut state, &payload, Some(&db));
            let mut copies: Vec<_> = state
                .objects
                .values()
                .filter(|object| object.name == name)
                .collect();
            copies.sort_by_key(|object| object.id.0);
            let stamps: Vec<_> = copies
                .iter()
                .map(|object| object.printing.get().as_deref())
                .collect();
            let expected = if positioned {
                [None, Some(&positioned_art), Some(&dense_art)]
            } else {
                [Some(&positioned_art), Some(&dense_art), None]
            };
            assert_eq!(stamps, placement.map(|ordinal| expected[ordinal]));
        }
    }

    #[test]
    fn player_deck_payload_without_estimated_bracket_tier_defaults_to_none() {
        let mut json = serde_json::to_value(PlayerDeckPayload::default()).unwrap();
        json.as_object_mut()
            .unwrap()
            .remove("estimated_bracket_tier");

        let payload: PlayerDeckPayload = serde_json::from_value(json).unwrap();
        assert_eq!(payload.estimated_bracket_tier, None);
    }

    fn make_creature_face() -> CardFace {
        CardFace {
            name: "Grizzly Bears".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            },
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Bear".to_string()],
            },
            power: Some(PtValue::Fixed(2)),
            toughness: Some(PtValue::Fixed(2)),
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: vec![Keyword::Trample],
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Pump {
                    power: PtValue::Fixed(0),
                    toughness: PtValue::Fixed(0),
                    target: TargetFilter::Any,
                },
            )
            .cost(crate::types::ability::AbilityCost::Tap)],
            triggers: vec![],
            static_abilities: vec![],
            replacements: vec![],
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            solve_condition: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: false,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        }
    }

    fn make_instant_face() -> CardFace {
        CardFace {
            name: "Lightning Bolt".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![crate::types::card_type::CoreType::Instant],
                subtypes: vec![],
            },
            power: None,
            toughness: None,
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: vec![],
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 3 },
                    target: TargetFilter::Any,
                    damage_source: None,
                    excess: None,
                },
            )],
            triggers: vec![],
            static_abilities: vec![],
            replacements: vec![],
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            solve_condition: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: false,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        }
    }

    fn single_face_card_json(name: &str) -> serde_json::Value {
        serde_json::json!({
            "name": name,
            "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Instant"], "subtypes": [] },
            "power": null,
            "toughness": null,
            "loyalty": null,
            "defense": null,
            "oracle_text": null,
            "non_ability_text": null,
            "flavor_name": null,
            "keywords": [],
            "abilities": [],
            "triggers": [],
            "static_abilities": [],
            "replacements": [],
            "color_override": null,
            "scryfall_oracle_id": null
        })
    }

    #[test]
    fn resolve_names_groups_mixed_spellings_of_one_card() {
        // CR 709.2 / CR 712.1: a composite name, its glued form, and its
        // front-face name are three spellings of ONE physical card. Grouping
        // must compare the RESOLVED face name — comparing the resolved
        // `entry.card.name` against the raw input never matches these against
        // each other and emits several entries for one card.
        let mut cards = serde_json::Map::new();
        cards.insert("fire".to_string(), single_face_card_json("Fire"));
        let db =
            CardDatabase::from_json_str(&serde_json::Value::Object(cards).to_string()).unwrap();

        let entries = resolve_names(
            &db,
            &[
                "Fire // Ice".to_string(),
                "Fire".to_string(),
                "Fire//Ice".to_string(),
                "fire".to_string(),
            ],
        );

        assert_eq!(entries.len(), 1, "four spellings are one card, not several");
        assert_eq!(entries[0].card.name, "Fire");
        assert_eq!(entries[0].count, 4, "every spelling contributes one copy");
    }

    #[test]
    fn resolve_names_groups_slash_spellings_of_one_card() {
        let mut cards = serde_json::Map::new();
        cards.insert(
            "summon: choco/mog".to_string(),
            single_face_card_json("Summon: Choco/Mog"),
        );
        cards.insert("revival".to_string(), single_face_card_json("Revival"));
        let db =
            CardDatabase::from_json_str(&serde_json::Value::Object(cards).to_string()).unwrap();

        let entries = resolve_names(
            &db,
            &[
                "Summon: Choco/Mog".to_string(),
                "Summon: Choco // Mog".to_string(),
                "Revival/Revenge".to_string(),
                "Revival // Revenge".to_string(),
            ],
        );

        assert_eq!(entries.len(), 2, "two cards, four spellings");
        let choco = entries
            .iter()
            .find(|entry| entry.card.name == "Summon: Choco/Mog")
            .expect("Summon: Choco/Mog must resolve");
        assert_eq!(choco.count, 2);
        let revival = entries
            .iter()
            .find(|entry| entry.card.name == "Revival")
            .expect("Revival must resolve");
        assert_eq!(revival.count, 2);
    }

    #[test]
    fn create_object_from_card_face_populates_characteristics() {
        let mut state = GameState::new_two_player(42);
        let face = make_creature_face();
        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));

        let obj = &state.objects[&obj_id];
        assert_eq!(obj.name, "Grizzly Bears");
        assert_eq!(obj.power(Reader::Outside), Some(2));
        assert_eq!(obj.toughness(Reader::Outside), Some(2));
        assert_eq!(obj.copiable_base_power(Reader::Outside), Some(2));
        assert_eq!(obj.copiable_base_toughness(Reader::Outside), Some(2));
        assert_eq!(obj.keywords, vec![Keyword::Trample]);
        assert_eq!(obj.base_keywords, vec![Keyword::Trample]);
        assert_eq!(obj.color, vec![ManaColor::Green]);
        assert_eq!(obj.base_color, vec![ManaColor::Green]);
        assert_eq!(
            obj.mana_cost,
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 1,
            }
        );
        assert_eq!(obj.abilities.len(), 1);
        assert_eq!(obj.zone, Zone::Library);
        assert_eq!(obj.owner, PlayerId(0));
    }

    #[test]
    fn create_object_from_card_face_color_override() {
        let mut state = GameState::new_two_player(42);
        let mut face = make_creature_face();
        face.color_override = Some(vec![ManaColor::White, ManaColor::Green]);

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert_eq!(obj.color, vec![ManaColor::White, ManaColor::Green]);
    }

    #[test]
    fn create_object_variable_pt_defaults_to_zero() {
        let mut state = GameState::new_two_player(42);
        let mut face = make_creature_face();
        face.power = Some(PtValue::Variable("*".to_string()));
        face.toughness = Some(PtValue::Variable("*".to_string()));

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert_eq!(obj.power(Reader::Outside), Some(0));
        assert_eq!(obj.toughness(Reader::Outside), Some(0));
        assert_eq!(obj.copiable_base_power(Reader::Outside), Some(0));
        assert_eq!(obj.copiable_base_toughness(Reader::Outside), Some(0));
    }

    #[test]
    fn create_object_no_pt_stays_none() {
        let mut state = GameState::new_two_player(42);
        let face = make_instant_face();

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert!(obj.power(Reader::Outside).is_none());
        assert!(obj.toughness(Reader::Outside).is_none());
    }

    #[test]
    fn load_deck_creates_correct_object_count() {
        let mut state = GameState::new_two_player(42);
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![
                    DeckEntry {
                        card: make_creature_face(),
                        count: 4,
                    },
                    DeckEntry {
                        card: make_instant_face(),
                        count: 2,
                    },
                ],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 3,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(state.players[0].library.len(), 6); // 4 + 2
        assert_eq!(state.players[1].library.len(), 3);
        assert_eq!(state.objects.len(), 9); // 6 + 3
    }

    fn whtz_face() -> CardFace {
        let mut face = make_creature_face();
        face.name = "Whtz, the Bibliophile".to_string();
        face.oracle_text = Some(
            "Rulebreaker — A deck with this commander has no maximum deck size.\n{3}, {T}: You draw a card and gain 1 life. This ability costs {3} less to activate if you had 200 or more cards in your starting deck.".to_string(),
        );
        face
    }

    fn filler_face(name: &str) -> CardFace {
        let mut face = make_instant_face();
        face.name = name.to_string();
        face.oracle_text = None;
        face
    }

    /// CR 103.2a: the latch counts the submitted starting deck once —
    /// netted library plus the placed commander, single-counted by
    /// construction. P0 lists Whtz in the main (198 others + Whtz) and in the
    /// command zone: raw slots sum to 200, the latch nets to 199. P1's main
    /// holds 199 Whtz-distinct cards plus Whtz: raw slots sum to 201, the
    /// latch nets to 200. Sideboards and companions never count.
    #[test]
    fn starting_deck_size_latches_netted_commander_deck_counts() {
        let mut state = GameState::new(crate::types::format::FormatConfig::commander(), 2, 42);
        let whtz = || DeckEntry {
            card: whtz_face(),
            count: 1,
        };
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: {
                    let mut main = vec![whtz()];
                    for i in 0..198 {
                        main.push(DeckEntry {
                            card: filler_face(&format!("Filler P0 {i}")),
                            count: 1,
                        });
                    }
                    main
                },
                commander: vec![whtz()],
                sideboard: vec![DeckEntry {
                    card: filler_face("Sideboard P0"),
                    count: 15,
                }],
                companion: vec![DeckEntry {
                    card: filler_face("Companion P0"),
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: {
                    let mut main = vec![whtz()];
                    for i in 0..199 {
                        main.push(DeckEntry {
                            card: filler_face(&format!("Filler P1 {i}")),
                            count: 1,
                        });
                    }
                    main
                },
                commander: vec![whtz()],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        // Placed counts prove the single-count construction.
        assert_eq!(state.players[0].library.len(), 198);
        assert_eq!(state.players[1].library.len(), 199);
        assert_eq!(state.players[0].starting_deck_size, 199);
        assert_eq!(state.players[1].starting_deck_size, 200);
    }

    /// The Oathbreaker signature spell counts exactly once —
    /// a copy listed in both the main and the signature-spell slot nets to
    /// its single command-zone placement.
    #[test]
    fn starting_deck_size_counts_oathbreaker_signature_spell_once() {
        let mut state = GameState::new(crate::types::format::FormatConfig::oathbreaker(), 2, 42);
        let sig = || DeckEntry {
            card: filler_face("Signature Spell"),
            count: 1,
        };
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: {
                    let mut main = vec![sig()];
                    for i in 0..59 {
                        main.push(DeckEntry {
                            card: filler_face(&format!("Filler {i}")),
                            count: 1,
                        });
                    }
                    main
                },
                commander: vec![DeckEntry {
                    card: filler_face("Oathbreaker"),
                    count: 1,
                }],
                signature_spell: vec![sig()],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: filler_face("Opp"),
                    count: 3,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        // 60 listed main - 1 netted signature double + 1 commander + 1 signature.
        assert_eq!(state.players[0].library.len(), 59);
        assert_eq!(state.players[0].starting_deck_size, 61);
    }

    /// A minimal card database containing only the five snow basic lands, so a
    /// unit test can exercise the Momir auto-deck synthesis without the full
    /// 92MB corpus.
    fn snow_basics_db() -> CardDatabase {
        let mut map = serde_json::Map::new();
        for (key, name, subtype) in [
            ("snow-covered plains", "Snow-Covered Plains", "Plains"),
            ("snow-covered island", "Snow-Covered Island", "Island"),
            ("snow-covered swamp", "Snow-Covered Swamp", "Swamp"),
            ("snow-covered mountain", "Snow-Covered Mountain", "Mountain"),
            ("snow-covered forest", "Snow-Covered Forest", "Forest"),
        ] {
            map.insert(
                key.to_string(),
                serde_json::json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": ["Basic", "Snow"],
                        "core_types": ["Land"],
                        "subtypes": [subtype]
                    },
                    "power": null, "toughness": null, "loyalty": null, "defense": null,
                    "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                    "keywords": [], "abilities": [], "triggers": [],
                    "static_abilities": [], "replacements": [],
                    "color_override": null, "scryfall_oracle_id": null
                }),
            );
        }
        let json = serde_json::Value::Object(map).to_string();
        CardDatabase::from_json_str(&json).expect("snow-basics fixture parses")
    }

    fn archenemy_scheme_db() -> CardDatabase {
        let mut map = serde_json::Map::new();
        for index in 1..=20 {
            let name = format!("Scheme {index}");
            map.insert(
                name.to_lowercase(),
                serde_json::json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": [],
                        "core_types": ["Scheme"],
                        "subtypes": []
                    },
                    "power": null, "toughness": null, "loyalty": null, "defense": null,
                    "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                    "keywords": [], "abilities": [], "triggers": [],
                    "static_abilities": [], "replacements": [],
                    "color_override": null, "scryfall_oracle_id": null
                }),
            );
        }
        let json = serde_json::Value::Object(map).to_string();
        CardDatabase::from_json_str(&json).expect("scheme fixture parses")
    }

    #[test]
    fn archenemy_commander_empty_scheme_deck_injects_default() {
        // CR 904.13d via the shared Archenemy family path: an empty
        // archenemy-seat scheme deck injects the 20-distinct-scheme
        // default, which satisfies the 10-singleton minimum too.
        let db = archenemy_scheme_db();
        let mut state = GameState::new(
            crate::types::format::FormatConfig::archenemy_commander(),
            4,
            42,
        );
        let payload = DeckPayload::default();

        load_and_hydrate_decks(&mut state, &payload, Some(&db));

        assert_eq!(state.archenemy, Some(PlayerId(0)));
        assert_eq!(state.scheme_deck.len(), 20);
        assert_eq!(state.deck_pools[0].registered_scheme_deck.len(), 20);
        assert!(state
            .scheme_deck
            .iter()
            .all(|id| state.objects[id].face_down));
    }

    #[test]
    fn momir_fixed_deck_names_is_sixty_snow_basics() {
        let names = momir_fixed_deck_names();
        assert_eq!(names.len(), 60, "Momir's Madness deck is exactly 60 cards");
        for basic in MOMIR_SNOW_BASICS {
            assert_eq!(
                names.iter().filter(|n| n.as_str() == basic).count(),
                12,
                "exactly 12 copies of {basic}"
            );
        }
    }

    #[test]
    fn archenemy_empty_scheme_deck_injects_valid_default_face_down() {
        let db = archenemy_scheme_db();
        let mut state = GameState::new(crate::types::format::FormatConfig::archenemy(), 2, 42);
        let payload = DeckPayload::default();

        load_and_hydrate_decks(&mut state, &payload, Some(&db));

        assert_eq!(state.archenemy, Some(PlayerId(0)));
        assert_eq!(state.scheme_deck.len(), 20);
        assert_eq!(state.deck_pools[0].registered_scheme_deck.len(), 20);
        assert!(state
            .scheme_deck
            .iter()
            .all(|id| state.objects[id].face_down));
        assert!(state.scheme_deck.iter().all(|id| {
            state.objects[id]
                .card_types
                .core_types
                .contains(&crate::types::card_type::CoreType::Scheme)
        }));
    }

    #[test]
    fn submitted_deck_sleeve_is_optional_and_lenient() {
        let mut wire = serde_json::json!({"main_deck": ["Forest"]});
        for (sleeve, expected) in [
            (
                serde_json::json!({"type": "Pattern", "pattern": "Waves", "color": "#12AbEF"}),
                serde_json::json!({"type": "Pattern", "pattern": "Waves", "color": "#12abef"}),
            ),
            (
                serde_json::json!({"type": "Pattern", "pattern": "Waves", "color": 7}),
                serde_json::Value::Null,
            ),
            (
                serde_json::json!(["Pattern", "Waves", "#12abef"]),
                serde_json::Value::Null,
            ),
        ] {
            wire["sleeve"] = sleeve;
            let deck: PlayerDeckList = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(deck).unwrap()["sleeve"], expected);
        }
    }

    #[test]
    fn momir_auto_supplies_fixed_deck_for_every_seat() {
        // The bug: starting a Momir's Madness game failed deck validation because
        // no Momir-legal deck was selected. The engine now supplies the fixed
        // 60-card snow-basic deck for every seat regardless of what was submitted.
        // This test drives the real `load_and_hydrate_decks` path with an EMPTY
        // payload (one AI seat) and would fail if the synthesis were reverted.
        let mut state = GameState::new(crate::types::format::FormatConfig::momir(), 3, 42);
        let db = snow_basics_db();

        use crate::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};
        let sleeve = |pattern, color| {
            Some(SleeveRef::Pattern {
                pattern,
                color: SleeveColor::from_rgb(color),
            })
        };
        let submitted = DeckPayload {
            player: PlayerDeckPayload {
                sleeve: sleeve(SleevePattern::Panel, 0x171e2a),
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                sleeve: sleeve(SleevePattern::Slash, 0x763137),
                ..Default::default()
            },
            ai_decks: vec![PlayerDeckPayload::default()],
            ..Default::default()
        };

        load_and_hydrate_decks(&mut state, &submitted, Some(&db));

        assert_eq!(*state.players[0].sleeve.get(), submitted.player.sleeve);
        assert_eq!(*state.players[1].sleeve.get(), submitted.opponent.sleeve);
        assert_eq!(*state.players[2].sleeve.get(), None);
        for player in 0..3 {
            let library = &state.players[player].library;
            assert_eq!(
                library.len(),
                60,
                "seat {player} library is the fixed 60-card Momir deck"
            );
            let snow_count = library
                .iter()
                .filter(|id| MOMIR_SNOW_BASICS.contains(&state.objects[id].name.as_str()))
                .count();
            assert_eq!(snow_count, 60, "seat {player} holds only snow basics");

            // Every seat is fully initialized: it also owns exactly one Momir
            // emblem in the command zone (CR 114.1) — the source of the
            // random-creature activated ability that makes the deck playable.
            let emblems = state
                .command_zone
                .iter()
                .filter(|id| {
                    let obj = &state.objects[id];
                    obj.is_emblem && obj.owner == PlayerId(player as u8)
                })
                .count();
            assert_eq!(emblems, 1, "seat {player} owns exactly one Momir emblem");
        }
    }

    #[test]
    fn load_deck_drops_sideboard_for_commander_format() {
        // CR 903.5f: a Commander player does not start the game with a
        // sideboard. The deck-builder's Maybeboard reuses the sideboard slot,
        // so any submitted entries must be dropped here — Karn the Great
        // Creator and similar effects depend on `current_sideboard` being
        // empty in Commander.
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::commander();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                sideboard: vec![DeckEntry {
                    card: make_instant_face(),
                    count: 3,
                }],
                commander: vec![],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                sideboard: vec![DeckEntry {
                    card: make_instant_face(),
                    count: 2,
                }],
                commander: vec![],
                ..Default::default()
            },
            ai_decks: vec![],
            ai_difficulties: vec![],
            booster_pack_pool: None,
        };

        load_deck_into_state(&mut state, &payload);

        assert!(state.deck_pools[0].current_sideboard.is_empty());
        assert!(state.deck_pools[0].registered_sideboard.is_empty());
        assert!(state.deck_pools[1].current_sideboard.is_empty());
        assert!(state.deck_pools[1].registered_sideboard.is_empty());
    }

    #[test]
    fn load_deck_nets_a_commander_also_listed_in_the_main_deck() {
        // CR 903.5a: the commander is one of the 100. A decklist naming it in
        // both the command zone and the main deck describes ONE physical card,
        // and the validator nets exactly that double-listing out of its
        // deck-size and singleton checks. If the loader did not drop the same
        // copy it would build a 101-card game the validator called legal.
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::commander();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![
                    DeckEntry {
                        card: make_creature_face(),
                        count: 1,
                    },
                    DeckEntry {
                        card: make_instant_face(),
                        count: 2,
                    },
                ],
                commander: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        let library = state
            .objects
            .values()
            .filter(|o| o.owner == PlayerId(0) && o.zone == Zone::Library)
            .count();
        assert_eq!(
            library, 2,
            "the commander's main-deck listing is the same physical card as its              command-zone entry, so only the untouched instant playset remains"
        );
        assert!(
            !state.deck_pools[0]
                .registered_main
                .iter()
                .any(|e| e.card.name == "Grizzly Bears"),
            "the registered pool must agree with the library about the 100"
        );
        assert_eq!(
            state
                .objects
                .values()
                .filter(|o| o.owner == PlayerId(0) && o.zone == Zone::Command)
                .count(),
            1,
            "the card is still in the command zone — netted, not deleted"
        );
    }

    #[test]
    fn load_deck_nets_only_as_many_copies_as_the_command_zone_claims() {
        // Netting is the CR 903.5a double-listing correction, not a blanket
        // amnesty: a main deck holding MORE copies than the command zone claims
        // keeps its remainder, so the copy-limit verdict still has something to
        // catch.
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::commander();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 3,
                }],
                commander: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(
            state
                .objects
                .values()
                .filter(|o| o.owner == PlayerId(0) && o.zone == Zone::Library)
                .count(),
            2,
            "only the one copy the command zone claims is netted away"
        );
    }

    #[test]
    fn load_deck_does_not_net_a_commander_slot_in_a_format_without_a_command_zone() {
        // CR 903.5a's "the commander is one of the 100" identity exists only
        // where a format designates a decklist commander for the command zone.
        // CR 408.1 defines the zone generally (Archenemy schemes live there per
        // CR 904.4), so the zone's existence is NOT the test — the decklist
        // commander is. A
        // constructed payload can still arrive with a populated `commander`
        // slot — the deck builder reuses the slot and `resolve_deck_list`
        // forwards it ungated — and for such a format that card is an ordinary
        // main-deck copy.
        //
        // This is the negative twin of
        // `constructed_copy_limit_does_not_net_out_a_commander_slot_entry` in
        // `deck_validation.rs`: the validator counts the slot with
        // `CommandZoneNetting::CountVerbatim`, so the loader must not discount a
        // main-deck copy against it or the game starts one library card short
        // of the decklist the validator approved. It also pins the other half of
        // the mirror — an inert slot must not be placed either, or the same deck
        // would gain a card in the command zone.
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::standard();
        assert!(
            !state.format_config.uses_commander,
            "fixture must exercise the no-command-zone arm"
        );
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![
                    DeckEntry {
                        card: make_creature_face(),
                        count: 4,
                    },
                    DeckEntry {
                        card: make_instant_face(),
                        count: 2,
                    },
                ],
                commander: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(
            state
                .objects
                .values()
                .filter(|o| o.owner == PlayerId(0) && o.zone == Zone::Library)
                .count(),
            6,
            "with no command zone the slot nets nothing — every submitted              main-deck copy stays in the library"
        );
        assert_eq!(
            state.deck_pools[0]
                .registered_main
                .iter()
                .filter(|e| e.card.name == "Grizzly Bears")
                .map(|e| e.count)
                .sum::<u32>(),
            4,
            "the registered pool must agree with the library about the playset"
        );
        assert!(
            state.command_zone.is_empty(),
            "a format with no command zone places nothing there, so the netting              gate and the placement gate stay mirrored"
        );
    }

    #[test]
    fn load_deck_ignores_signature_spells_outside_oathbreaker() {
        let mut state = GameState::new_two_player(42);
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                signature_spell: vec![DeckEntry {
                    card: make_instant_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert!(state.deck_pools[0].current_signature_spell.is_empty());
        assert!(state.deck_pools[0].registered_signature_spell.is_empty());
        assert!(state.command_zone.is_empty());
    }

    #[test]
    fn load_deck_keeps_oathbreaker_signature_spells_in_the_command_zone() {
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::oathbreaker();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                signature_spell: vec![DeckEntry {
                    card: make_instant_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(state.deck_pools[0].current_signature_spell.len(), 1);
        assert_eq!(state.command_zone.len(), 1);
        let signature_spell = &state.objects[&state.command_zone[0]];
        assert!(signature_spell.is_signature_spell());
        assert_eq!(
            serde_json::to_value(signature_spell).expect("signature spell must serialize")
                ["signature_spell"],
            serde_json::json!({}),
            "the wire marker must be non-null so clients recognize the signature spell"
        );
    }

    /// CR 903.5a: Oathbreaker's command zone holds a decklist card, so its
    /// commander must be placed in the command zone AND netted out of the
    /// library — the two halves of one physical card's identity.
    ///
    /// This PR narrows command-zone placement, which was unconditional before
    /// it, to formats whose zone holds a decklist commander. Oathbreaker is the
    /// case that makes the narrowing predicate load-bearing rather than
    /// cosmetic: it is not a CR 903 format, so
    /// `FormatConfig::uses_commander` is `false` for it, and gating on that
    /// field instead would leave a legal Oathbreaker in the library with no
    /// command-zone object while `deck_validation` had already netted it out of
    /// the deck-size check. The `current_main.is_empty()` and
    /// `library.len() == 0` assertions below are what pin the netting half.
    #[test]
    fn load_deck_places_the_oathbreaker_in_the_command_zone() {
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::oathbreaker();
        let commander = make_creature_face();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: commander.clone(),
                    count: 1,
                }],
                commander: vec![DeckEntry {
                    card: commander.clone(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(
            state.command_zone.len(),
            1,
            "the Oathbreaker must occupy the command zone"
        );
        assert!(state.objects[&state.command_zone[0]].is_commander);
        // CR 903.5a: netted out of the library, so the same physical card is
        // not in two zones at once.
        assert!(
            state.deck_pools[0].current_main.is_empty(),
            "the command-zone copy must be netted out of the main deck"
        );
        assert_eq!(
            state.players[0].library.len(),
            0,
            "the netted copy must not also be shuffled into the library"
        );
    }

    /// Tiny Leaders has the same shape as Oathbreaker: a decklist card in the
    /// command zone outside CR 903, so `uses_commander` is
    /// `false` while `deck_validation` nets with `NetAgainstMainDeck`.
    #[test]
    fn load_deck_places_the_tiny_leaders_commander_in_the_command_zone() {
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::tiny_leaders();
        let commander = make_creature_face();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: commander.clone(),
                    count: 1,
                }],
                commander: vec![DeckEntry {
                    card: commander.clone(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert_eq!(state.command_zone.len(), 1);
        assert!(state.objects[&state.command_zone[0]].is_commander);
        assert!(state.deck_pools[0].current_main.is_empty());
    }

    /// Control for the two tests above: Archenemy has `command_zone: true`
    /// (CR 904.3 + CR 904.4, the scheme deck) but its zone holds no decklist
    /// card, so a
    /// populated-but-inert `commander` slot must be neither placed nor netted.
    /// Widening the predicate to `FormatConfig::command_zone` instead of
    /// `command_zone_holds_decklist_commander` would delete this library card.
    #[test]
    fn load_deck_neither_places_nor_nets_a_commander_slot_without_a_decklist_command_zone() {
        let mut state = GameState::new_two_player(42);
        state.format_config = crate::types::format::FormatConfig::archenemy();
        let card = make_creature_face();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: card.clone(),
                    count: 1,
                }],
                commander: vec![DeckEntry {
                    card: card.clone(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert!(
            state.command_zone.is_empty(),
            "Archenemy's command zone holds schemes, not a decklist commander"
        );
        assert_eq!(
            state.deck_pools[0].current_main.len(),
            1,
            "an inert commander slot must not discount a real main-deck card"
        );
    }

    #[test]
    fn load_deck_clears_outside_game_cards_brought_in() {
        let mut state = GameState::new_two_player(42);
        state
            .outside_game_cards_brought_in
            .push(crate::types::game_state::OutsideGameCardUse {
                player: PlayerId(0),
                sideboard_index: 0,
                count: 1,
            });
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                sideboard: vec![DeckEntry {
                    card: make_instant_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 1,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        assert!(state.outside_game_cards_brought_in.is_empty());
    }

    #[test]
    fn load_deck_shuffles_libraries() {
        // Use a large enough deck that shuffle is virtually guaranteed to change order
        let mut entries = Vec::new();
        for i in 0..20 {
            entries.push(DeckEntry {
                card: CardFace {
                    name: format!("Card {}", i),
                    ..make_creature_face()
                },
                count: 1,
            });
        }

        let mut state = GameState::new_two_player(42);
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: entries,
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);

        // Collect names in library order
        let names: Vec<String> = state.players[0]
            .library
            .iter()
            .map(|id| state.objects[id].name.clone())
            .collect();

        // Check that the order differs from insertion order (Card 0, Card 1, ...)
        let insertion_order: Vec<String> = (0..20).map(|i| format!("Card {}", i)).collect();
        assert_ne!(names, insertion_order, "Library should be shuffled");
    }

    #[test]
    fn library_object_ids_do_not_encode_submitted_deck_order() {
        let entries = (0..20)
            .map(|i| DeckEntry {
                card: CardFace {
                    name: format!("Card {i}"),
                    ..make_creature_face()
                },
                count: 1,
            })
            .collect::<Vec<_>>();
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: entries,
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };
        let mut first = GameState::new_two_player(42);
        let mut repeated = GameState::new_two_player(42);
        load_deck_into_state(&mut first, &payload);
        load_deck_into_state(&mut repeated, &payload);

        let names_by_id = |state: &GameState| {
            let mut objects = state
                .objects
                .iter()
                .filter(|(_, object)| object.owner == PlayerId(0))
                .collect::<Vec<_>>();
            objects.sort_by_key(|(id, _)| **id);
            objects
                .into_iter()
                .map(|(id, object)| {
                    assert_eq!(object.card_id.0, id.0);
                    object.name.clone()
                })
                .collect::<Vec<_>>()
        };
        let insertion_order = (0..20).map(|i| format!("Card {i}")).collect::<Vec<_>>();
        let first_names = names_by_id(&first);

        assert_ne!(
            first_names, insertion_order,
            "public object IDs must not reveal submitted deck order"
        );
        assert_eq!(
            first_names,
            names_by_id(&repeated),
            "ID assignment must stay deterministic for replay"
        );
    }

    #[test]
    fn create_object_with_trigger_definitions() {
        let mut state = GameState::new_two_player(42);
        let mut face = make_creature_face();
        face.triggers = vec![crate::types::ability::TriggerDefinition::new(
            crate::types::triggers::TriggerMode::ChangesZone,
        )
        .destination(Zone::Battlefield)];

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert_eq!(obj.trigger_definitions.len(), 1);
        assert_eq!(
            obj.trigger_definitions[0].definition.mode,
            crate::types::triggers::TriggerMode::ChangesZone
        );
    }

    #[test]
    fn create_object_with_static_definitions() {
        let mut state = GameState::new_two_player(42);
        let mut face = make_creature_face();
        face.static_abilities = vec![StaticDefinition::continuous()
            .affected(TargetFilter::SelfRef)
            .modifications(vec![ContinuousModification::AddPower { value: 2 }])];

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert_eq!(obj.static_definitions.len(), 1);
        assert_eq!(
            obj.static_definitions[0].mode,
            crate::types::statics::StaticMode::Continuous
        );
    }

    #[test]
    fn create_object_with_replacement_definitions() {
        let mut state = GameState::new_two_player(42);
        let mut face = make_creature_face();
        face.replacements = vec![crate::types::ability::ReplacementDefinition::new(
            crate::types::replacements::ReplacementEvent::DamageDone,
        )
        .valid_card(TargetFilter::SelfRef)];

        let obj_id = create_object_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];
        assert_eq!(obj.replacement_definitions.len(), 1);
        assert_eq!(
            obj.replacement_definitions[0].event,
            crate::types::replacements::ReplacementEvent::DamageDone
        );
    }

    #[test]
    fn derive_colors_multicolor() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
            generic: 1,
        };
        let colors = derive_colors_from_mana_cost(&cost);
        assert_eq!(colors, vec![ManaColor::White, ManaColor::Blue]);
    }

    #[test]
    fn derive_colors_no_cost() {
        let colors = derive_colors_from_mana_cost(&ManaCost::NoCost);
        assert!(colors.is_empty());
    }

    #[test]
    fn derive_colors_hybrid() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlue],
            generic: 0,
        };
        let colors = derive_colors_from_mana_cost(&cost);
        assert_eq!(colors, vec![ManaColor::White, ManaColor::Blue]);
    }

    #[test]
    fn derive_colors_deduplicates() {
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 0,
        };
        let colors = derive_colors_from_mana_cost(&cost);
        assert_eq!(colors, vec![ManaColor::Red]);
    }

    #[test]
    fn deck_payload_serializes_roundtrips() {
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 4,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };
        let json = serde_json::to_string(&payload).unwrap();
        let deserialized: DeckPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.player.main_deck.len(), 1);
        assert_eq!(deserialized.player.main_deck[0].count, 4);
        assert_eq!(deserialized.player.main_deck[0].card.name, "Grizzly Bears");
    }

    #[test]
    fn load_deck_with_commanders_creates_command_zone_objects() {
        let mut state = GameState::new_two_player(42);
        // CR 903.6: a commander is put into the command zone at the start of
        // the game. This PR narrows placement from unconditional to
        // command-zone-holding formats, so this pre-existing test must now
        // declare one; without it the payload's `commander` slot is inert.
        state.format_config = crate::types::format::FormatConfig::commander();
        let commander_face = CardFace {
            name: "Kaalia".to_string(),
            card_type: CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Angel".to_string()],
            },
            ..make_creature_face()
        };

        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 3,
                }],
                commander: vec![DeckEntry {
                    card: commander_face,
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: make_creature_face(),
                    count: 3,
                }],
                ..Default::default()
            },
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        // Commander is in command zone, not library
        assert_eq!(state.players[0].library.len(), 3);
        assert_eq!(state.command_zone.len(), 1);

        let cmd_id = state.command_zone[0];
        let cmd = &state.objects[&cmd_id];
        assert_eq!(cmd.name, "Kaalia");
        assert_eq!(cmd.zone, Zone::Command);
        assert!(cmd.is_commander);
        assert_eq!(cmd.owner, PlayerId(0));
    }

    #[test]
    fn resolve_combined_face_commander_name_creates_command_zone_object() {
        let front_face = CardFace {
            name: "Brigid, Clachan's Heart".to_string(),
            card_type: CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Kithkin".to_string(), "Warrior".to_string()],
            },
            ..make_creature_face()
        };
        let back_face = CardFace {
            name: "Brigid, Doun's Mind".to_string(),
            card_type: CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Kithkin".to_string(), "Soldier".to_string()],
            },
            ..make_creature_face()
        };
        let db_json = serde_json::json!({
            "brigid, clachan's heart": front_face,
            "brigid, doun's mind": back_face,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&db_json).unwrap();
        let list = DeckList {
            player: PlayerDeckList {
                main_deck: vec![String::from("Grizzly Bears")],
                sideboard: vec![],
                commander: vec![String::from(
                    "Brigid, Clachan's Heart // Brigid, Doun's Mind",
                )],
                ..Default::default()
            },
            opponent: PlayerDeckList {
                main_deck: vec![],
                sideboard: vec![],
                commander: vec![],
                ..Default::default()
            },
            ..Default::default()
        };

        let payload = resolve_deck_list(&db, &ComboTable::default(), &list);
        assert_eq!(payload.player.commander.len(), 1);
        assert_eq!(
            payload.player.commander[0].card.name,
            "Brigid, Clachan's Heart"
        );

        let mut state = GameState::new_two_player(42);
        // CR 903.6: command-zone placement now requires a format whose command
        // zone holds a decklist commander (narrowed by this PR from
        // unconditional), so this pre-existing test must declare one.
        state.format_config = crate::types::format::FormatConfig::commander();
        load_deck_into_state(&mut state, &payload);

        assert_eq!(state.command_zone.len(), 1);
        let commander = &state.objects[&state.command_zone[0]];
        assert_eq!(commander.name, "Brigid, Clachan's Heart");
        assert_eq!(commander.zone, Zone::Command);
        assert!(commander.is_commander);
    }

    #[test]
    fn load_and_hydrate_seeds_creature_types_from_card_database() {
        // CR 205.3m + #1471/#1472: the creature type vocabulary must come from
        // the full CardDatabase corpus, not just from the loaded decks. A deck
        // that lists only Grizzly Bears must still recognize "Testling" and
        // "Testgolem" as creature types because they appear on cards in the DB.
        // They are made up, so the committed vocabulary cannot supply them.
        //
        // This is the building-block test for SharesQuality::CreatureType
        // (Coat of Arms) and ChoiceType::CreatureType (Morophon) — once the
        // vocabulary is populated from the corpus, both effects see the
        // complete creature-type universe regardless of deck composition.
        let bears = make_creature_face();
        let testling = CardFace {
            name: "Testling".to_string(),
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Testling".to_string()],
            },
            ..make_creature_face()
        };
        let testgolem = CardFace {
            name: "Walking Testgolem".to_string(),
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![
                    crate::types::card_type::CoreType::Artifact,
                    crate::types::card_type::CoreType::Creature,
                ],
                subtypes: vec!["Testgolem".to_string()],
            },
            ..make_creature_face()
        };
        let db_json = serde_json::json!({
            "grizzly bears": bears.clone(),
            "testling": testling,
            "walking testgolem": testgolem,
        })
        .to_string();
        let db = CardDatabase::from_json_str(&db_json).unwrap();

        // Deck lists ONLY Grizzly Bears — Testling and Testgolem must still be
        // recognized after hydration because the DB knows about them.
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: bears,
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };

        let mut state = GameState::new_two_player(42);
        load_and_hydrate_decks(&mut state, &payload, Some(&db));

        assert!(
            state.all_creature_types.iter().any(|i| i == "Testling"),
            "Testling must be recognized via corpus seeding (#1471 Coat of Arms)"
        );
        assert!(
            state.all_creature_types.iter().any(|i| i == "Testgolem"),
            "Testgolem must be recognized via corpus seeding (#1472 Morophon)"
        );
        assert!(
            state.all_creature_types.iter().any(|i| i == "Bear"),
            "deck-listed subtype must still appear"
        );
        // CR 205.3m: the dialog offers a type neither the deck nor the corpus prints.
        assert!(
            crate::game::effects::choose::compute_options(
                &state,
                &crate::types::ability::ChoiceType::creature_type(),
                PlayerId(0),
                PlayerId(0),
                crate::types::identifiers::ObjectId(0),
                None,
                None,
                &[],
            )
            .iter()
            .any(|option| option == "Army"),
            "Army must be offered although no card face prints it"
        );
        // Sorted and deduped.
        let mut sorted = state.all_creature_types.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(state.all_creature_types, sorted);
    }

    #[test]
    fn load_and_hydrate_without_db_preserves_deck_only_vocabulary() {
        // The db == None path must still seed creature types from the loaded
        // deck (the existing fallback behavior in `load_deck_into_state`).
        // This guards against regressing the safety net when callers do not
        // thread a CardDatabase through. The subtype is made up, so only the
        // deck can supply it.
        let mut testbear = make_creature_face();
        testbear.card_type.subtypes = vec!["Testbear".to_string()];
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                main_deck: vec![DeckEntry {
                    card: testbear,
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };

        let mut state = GameState::new_two_player(42);
        load_and_hydrate_decks(&mut state, &payload, None);
        assert!(state.all_creature_types.iter().any(|i| i == "Testbear"));
    }

    #[test]
    fn load_deck_commander_subtypes_collected() {
        let mut state = GameState::new_two_player(42);
        let commander_face = CardFace {
            name: "Kaalia".to_string(),
            card_type: CardType {
                supertypes: vec![],
                core_types: vec![crate::types::card_type::CoreType::Creature],
                subtypes: vec!["Testangel".to_string(), "Testcleric".to_string()],
            },
            ..make_creature_face()
        };

        let payload = DeckPayload {
            player: PlayerDeckPayload {
                commander: vec![DeckEntry {
                    card: commander_face,
                    count: 1,
                }],
                ..Default::default()
            },
            opponent: PlayerDeckPayload::default(),
            ..Default::default()
        };

        load_deck_into_state(&mut state, &payload);

        // Commander creature subtypes are collected for Changeling CDA. They are
        // made up, so the committed vocabulary cannot supply them.
        assert!(state.all_creature_types.iter().any(|i| i == "Testangel"));
        assert!(state.all_creature_types.iter().any(|i| i == "Testcleric"));
    }

    fn twin_face_json(oracle_id: &str) -> serde_json::Value {
        let mut face = single_face_card_json("Twin");
        face["card_type"]["core_types"] = serde_json::json!(["Land"]);
        face["scryfall_oracle_id"] = serde_json::json!(oracle_id);
        face
    }

    /// Two distinct cards named "Twin": the bare key resolves to `winner`, so `loser` is
    /// reachable only under its qualified key (`round_trip_name`).
    fn twin_database() -> CardDatabase {
        let mut cards = serde_json::Map::new();
        cards.insert("twin".to_string(), twin_face_json("winner"));
        cards.insert("twin [loser]".to_string(), twin_face_json("loser"));
        CardDatabase::from_json_str(&serde_json::Value::Object(cards).to_string()).unwrap()
    }

    fn twin_row(name: &str, count: u32, tag: &str) -> DeckPrinting {
        DeckPrinting {
            section: DeckSection::MainDeck,
            name: name.to_string(),
            count,
            printing: CardPrinting::owner(tag, "1"),
        }
    }

    /// `(section, entry_index, name)`: `DeckEntryLookupName` has no `PartialEq`.
    fn binding_tuples(payload: &PlayerDeckPayload) -> Vec<(DeckSection, usize, String)> {
        payload
            .printing_entry_names
            .iter()
            .map(|binding| (binding.section, binding.entry_index, binding.name.clone()))
            .collect()
    }

    /// CR 203.1 + CR 206.1: the budget loop is one building block over two name
    /// authorities. Same-named entries in the main deck and sideboard do not reach a
    /// game-two payload (sideboard submission is name-keyed); in the other sections they
    /// do (the archenemy scheme deck, CR 904.3). This pins the budget for any size.
    #[test]
    fn retained_rebind_is_a_normalization_fixed_point_with_independent_homonym_budgets() {
        let db = twin_database();
        let winner = db.get_face_by_name("Twin").expect("bare Twin");
        let loser = db.get_face_by_name("twin [loser]").expect("qualified Twin");
        // Reach: the two faces are distinct cards and round-trip under distinct keys.
        assert_eq!(round_trip_name(&db, winner), "Twin");
        assert_eq!(round_trip_name(&db, loser), "twin [loser]");

        // The composition the server resolver performs: one entry per submitted key.
        let entry = |face: &CardFace, count| DeckEntry::from_resolved_face(&db, face, count);
        let mut payload = PlayerDeckPayload {
            main_deck: vec![entry(winner, 1), entry(loser, 3), entry(winner, 4)],
            printings: vec![
                twin_row("Twin", u32::MAX, "winner-art"),
                twin_row("twin [loser]", u32::MAX, "loser-art"),
            ],
            ..Default::default()
        };
        payload.printings[0].printing.automatic_art_catalog_version = std::num::NonZeroU8::new(1);
        normalize_deck_printings(&db, &mut payload);
        assert_eq!(
            payload.printings,
            [
                twin_row("Twin", 5, "winner-art"),
                twin_row("twin [loser]", 3, "loser-art")
            ],
            "reach: each homonym's clamp is its own copies"
        );
        let mut forged_retained = payload.clone();
        forged_retained.printings[0]
            .printing
            .automatic_art_catalog_version = std::num::NonZeroU8::new(1);
        let pool = PlayerDeckPool {
            printings: retained_printing_record(&forged_retained),
            ..Default::default()
        };

        // Fixed point: rebinding the same lists reproduces normalization's rows and bindings.
        let mut bare = payload.clone();
        bare.printings.clear();
        bare.printing_entry_names.clear();
        let mut rebound = bare;
        bind_continuation_printings(
            &mut rebound,
            pool.printings.get().as_deref(),
            FormatConfig::standard().sideboard_policy,
        );
        assert_eq!(rebound.printings, payload.printings);
        assert_eq!(binding_tuples(&rebound), binding_tuples(&payload));

        // Shrink: each homonym clamps to its own smaller list.
        let mut shrunk = PlayerDeckPayload {
            main_deck: vec![entry(winner, 1), entry(loser, 1), entry(winner, 2)],
            ..Default::default()
        };
        bind_continuation_printings(
            &mut shrunk,
            pool.printings.get().as_deref(),
            FormatConfig::standard().sideboard_policy,
        );
        assert_eq!(
            shrunk.printings,
            [
                twin_row("Twin", 3, "winner-art"),
                twin_row("twin [loser]", 1, "loser-art")
            ]
        );
        validate_printing_bindings(&shrunk);

        // No record: nothing is bound, and stale rows are cleared.
        let stale = PlayerDeckPayload {
            main_deck: vec![entry(winner, 1)],
            printings: vec![twin_row("Twin", 1, "stale")],
            printing_entry_names: vec![DeckEntryLookupName {
                row_positions: None,
                section: DeckSection::MainDeck,
                entry_index: 0,
                name: "Twin".to_string(),
            }],
            ..Default::default()
        };
        let mut none = stale;
        bind_continuation_printings(&mut none, None, FormatConfig::standard().sideboard_policy);
        let copies = entry_copies(&none, DeckSection::MainDeck, None);
        assert_eq!(copies.len(), 1);
        assert!(copies[0].printing.is_none());
        assert!(none.printings.is_empty());
        assert!(none.printing_entry_names.is_empty());
    }

    #[test]
    fn playable_continuation_binds_carried_homonym_rows_to_resolved_entries() {
        let db = twin_database();
        let winner = db.get_face_by_name("Twin").expect("bare Twin");
        let loser = db.get_face_by_name("twin [loser]").expect("qualified Twin");
        assert_ne!(deck_face_identity(winner), deck_face_identity(loser));
        assert_eq!(round_trip_name(&db, winner), "Twin");
        assert_eq!(round_trip_name(&db, loser), "twin [loser]");
        let entry = |face: &CardFace, count| DeckEntry::from_resolved_face(&db, face, count);
        let mut original = PlayerDeckPayload {
            main_deck: vec![entry(loser, 1), entry(loser, 1)],
            sideboard: vec![entry(winner, 1)],
            printings: vec![
                twin_row("twin [loser]", 1, "loser-first"),
                twin_row("twin [loser]", 1, "loser-second"),
                DeckPrinting {
                    section: DeckSection::Sideboard,
                    ..twin_row("Twin", 2, "winner")
                },
                DeckPrinting {
                    section: DeckSection::Sideboard,
                    ..twin_row("twin [loser]", 1, "wrong-section")
                },
            ],
            ..Default::default()
        };
        normalize_deck_printings(&db, &mut original);
        validate_printing_bindings(&original);
        let before = entry_copies(&original, DeckSection::Sideboard, None);
        assert_eq!(before.len(), 1);
        assert_eq!(
            before[0].printing.as_deref(),
            Some(&CardPrinting::owner("winner", "1"))
        );
        assert_eq!(original.printings.len(), 3);
        assert_eq!(original.printings[2].count, 1);
        let ingress_record = retained_printing_record(&original);
        let expected_record = DeckPrintingRecord::new(
            original.printings.clone(),
            vec![
                DeckFaceLookupName::of(DeckSection::MainDeck, loser, "twin [loser]".to_string()),
                DeckFaceLookupName::of(DeckSection::Sideboard, winner, "Twin".to_string()),
            ],
        );
        assert_eq!(
            serde_json::to_vec(ingress_record.get().as_deref().expect("ingress record")).unwrap(),
            serde_json::to_vec(&expected_record).unwrap()
        );

        // A new match with an unannotated main copy still clamps sideboard ingress
        // to the local copy, even when the over-capacity suffix could fit in main.
        let mut ingress = PlayerDeckPayload {
            main_deck: vec![entry(winner, 1)],
            sideboard: vec![entry(winner, 1)],
            printings: vec![DeckPrinting {
                section: DeckSection::Sideboard,
                ..twin_row("Twin", 2, "side-only")
            }],
            ..Default::default()
        };
        normalize_deck_printings(&db, &mut ingress);
        assert_eq!(ingress.printings[0].count, 1);
        let mut state = GameState::new_two_player(4910);
        load_deck_into_state(
            &mut state,
            &DeckPayload {
                player: ingress,
                ..Default::default()
            },
        );
        assert_eq!(state.objects.len(), 1);
        let created = state.objects.values().next().expect("the main copy loads");
        assert_eq!(created.name, "Twin");
        assert!(created.printing.get().is_none());
        assert!(created.base_printing.get().is_none());

        let record = retained_printing_record(&original);
        let mut moved = PlayerDeckPayload {
            sideboard: vec![entry(loser, 1), entry(winner, 1), entry(loser, 1)],
            ..Default::default()
        };
        bind_continuation_printings(
            &mut moved,
            record.get().as_deref(),
            FormatConfig::standard().sideboard_policy,
        );
        validate_printing_bindings(&moved);
        let copies = entry_copies(&moved, DeckSection::Sideboard, None);
        let actual: Vec<_> = copies
            .iter()
            .map(|copy| (deck_face_identity(copy.face), copy.printing.as_deref()))
            .collect();
        let first = CardPrinting::owner("loser-first", "1");
        let middle = CardPrinting::owner("winner", "1");
        let last = CardPrinting::owner("loser-second", "1");
        assert_eq!(
            actual,
            [
                (deck_face_identity(loser), Some(&first)),
                (deck_face_identity(winner), Some(&middle)),
                (deck_face_identity(loser), Some(&last)),
            ]
        );
    }

    #[test]
    fn playable_continuation_rejects_a_key_claimed_by_another_faces_second_binding() {
        let [face_a, face_b] = ["Face A", "Face B"].map(|name| CardFace {
            name: name.to_string(),
            ..make_creature_face()
        });
        let entry = |face: &CardFace| DeckEntry {
            card: face.clone(),
            count: 1,
        };
        let [main, side] = PLAYABLE_PRINTING_SECTIONS;
        let original = PlayerDeckPayload {
            main_deck: vec![entry(&face_b), entry(&face_b), entry(&face_a)],
            printings: vec![twin_row("x", 1, "shared-x")],
            printing_entry_names: [(1, "y"), (0, "x"), (2, "x")]
                .into_iter()
                .map(|(entry_index, name)| DeckEntryLookupName {
                    row_positions: None,
                    section: main,
                    entry_index,
                    name: name.to_string(),
                })
                .collect(),
            ..Default::default()
        };
        validate_printing_bindings(&original);
        let game_one = entry_copies(&original, main, None);
        assert_eq!(game_one.len(), 3);
        assert_eq!(
            deck_face_identity(game_one[0].face),
            deck_face_identity(&face_b)
        );
        assert_eq!(
            game_one[0].printing.as_deref(),
            Some(&CardPrinting::owner("shared-x", "1"))
        );
        assert!(game_one[1..].iter().all(|copy| copy.printing.is_none()));

        let record = retained_printing_record(&original);
        let retained = record.get().as_deref().expect("game one retains printings");
        assert_eq!(retained.lookup_name(main, &face_b), Some("y"));
        assert_eq!(retained.lookup_name(main, &face_a), Some("x"));
        assert!(retained.printing_of(side, &face_a, 0).is_none());

        let mut moved = PlayerDeckPayload {
            main_deck: vec![entry(&face_b), entry(&face_b)],
            sideboard: vec![entry(&face_a)],
            ..Default::default()
        };
        let policy = FormatConfig::standard().sideboard_policy;
        bind_continuation_printings(&mut moved, Some(retained), policy);
        validate_printing_bindings(&moved);
        let sideboard = entry_copies(&moved, side, None);
        assert_eq!(sideboard.len(), 1);
        assert_eq!(
            deck_face_identity(sideboard[0].face),
            deck_face_identity(&face_a)
        );
        let loader_stamp = sideboard[0].printing.as_deref();
        let pool = PlayerDeckPool {
            registered_main: Arc::new(moved.main_deck.clone()),
            registered_sideboard: Arc::new(moved.sideboard.clone()),
            current_sideboard: Arc::new(moved.sideboard.clone()),
            printings: record.clone(),
            ..Default::default()
        };
        let fetched = outside_game_copy_printing(&pool, &[], 2, side, &face_a);

        // With no swap, base already bound x to A in main. The continuation now fails closed.
        let mut unchanged = original.clone();
        bind_continuation_printings(&mut unchanged, Some(retained), policy);
        validate_printing_bindings(&unchanged);
        let unchanged = entry_copies(&unchanged, main, None);
        assert_eq!(unchanged.len(), 3);
        assert_eq!(
            deck_face_identity(unchanged[2].face),
            deck_face_identity(&face_a)
        );
        assert_eq!(
            (
                loader_stamp,
                fetched.as_deref(),
                unchanged[2].printing.as_deref()
            ),
            (None, None, None),
            "swapped loader, swapped game-two reader, unchanged loader"
        );

        let mut both_keys_have_rows = original;
        both_keys_have_rows
            .printings
            .push(twin_row("y", 1, "unique-y"));
        let y_printing = CardPrinting::owner("unique-y", "1");
        for expected_first_copy in [Some(&y_printing), None] {
            validate_printing_bindings(&both_keys_have_rows);
            let record = retained_printing_record(&both_keys_have_rows);
            let mut continuation = both_keys_have_rows.clone();
            bind_continuation_printings(&mut continuation, record.get().as_deref(), policy);
            validate_printing_bindings(&continuation);
            let copies = entry_copies(&continuation, main, None);
            let stamps: Vec<_> = copies.iter().map(|copy| copy.printing.as_deref()).collect();
            assert_eq!(stamps, [expected_first_copy, None, None]);
            // When x is B's first key, its ambiguity rules out that stream. B does
            // not fall back to its later y claim, even though y has a usable row.
            both_keys_have_rows.printing_entry_names.swap(0, 1);
        }
    }

    #[test]
    fn playable_continuation_skips_carried_rows_with_colliding_retained_keys() {
        let db = twin_database();
        let face_a = db.get_face_by_name("Twin").expect("bare Twin");
        let face_b = db.get_face_by_name("twin [loser]").expect("qualified Twin");
        let entry = |face, count| DeckEntry::from_resolved_face(&db, face, count);
        let original = PlayerDeckPayload {
            main_deck: vec![entry(face_a, 2)],
            sideboard: vec![entry(face_b, 1)],
            printings: vec![
                twin_row("shared", 1, "face-a"),
                DeckPrinting {
                    section: DeckSection::Sideboard,
                    ..twin_row("shared", 1, "face-b")
                },
            ],
            printing_entry_names: PLAYABLE_PRINTING_SECTIONS
                .into_iter()
                .map(|section| DeckEntryLookupName {
                    row_positions: None,
                    section,
                    entry_index: 0,
                    name: "shared".to_string(),
                })
                .collect(),
            ..Default::default()
        };
        validate_printing_bindings(&original);
        let record = retained_printing_record(&original);
        let mut moved = PlayerDeckPayload {
            main_deck: vec![entry(face_a, 2), entry(face_b, 1)],
            ..Default::default()
        };
        bind_continuation_printings(
            &mut moved,
            record.get().as_deref(),
            FormatConfig::standard().sideboard_policy,
        );
        validate_printing_bindings(&moved);
        let copies = entry_copies(&moved, DeckSection::MainDeck, None);
        let actual: Vec<_> = copies
            .iter()
            .map(|copy| (deck_face_identity(copy.face), copy.printing.as_deref()))
            .collect();
        assert_eq!(
            actual,
            [
                (
                    deck_face_identity(face_a),
                    Some(&CardPrinting::owner("face-a", "1"))
                ),
                (deck_face_identity(face_a), None),
                (deck_face_identity(face_b), None),
            ]
        );
    }

    #[test]
    fn playable_continuation_handles_ambiguous_printing_streams() {
        let [face_a, face_b] = ["Face A", "Face B"].map(|name| CardFace {
            name: name.to_string(),
            ..make_creature_face()
        });
        let entry = |face: &CardFace| DeckEntry {
            card: face.clone(),
            count: 1,
        };
        let [main, side] = PLAYABLE_PRINTING_SECTIONS;
        let payload = |sections: [DeckSection; 2]| {
            let mut payload = PlayerDeckPayload::default();
            for (face, section) in [&face_a, &face_b].into_iter().zip(sections) {
                let entries = if section == main {
                    &mut payload.main_deck
                } else {
                    &mut payload.sideboard
                };
                entries.push(entry(face));
            }
            payload
        };
        let register = |sections: [DeckSection; 2]| {
            let mut original = payload(sections);
            for section in PLAYABLE_PRINTING_SECTIONS {
                let entries = section_entries(&original, section).len();
                if entries == 0 {
                    continue;
                }
                original.printings.push(DeckPrinting {
                    section,
                    ..twin_row("shared", 1, if section == main { "main" } else { "side" })
                });
                original
                    .printing_entry_names
                    .extend((0..entries).map(|entry_index| DeckEntryLookupName {
                        row_positions: None,
                        section,
                        entry_index,
                        name: "shared".to_string(),
                    }));
            }
            validate_printing_bindings(&original);
            retained_printing_record(&original)
        };
        let cases = [
            (
                "both move to main",
                [side, side],
                [main, main],
                [None; 2],
                [None; 2],
            ),
            (
                "one moves to main",
                [side, side],
                [main, side],
                [None; 2],
                [None; 2],
            ),
            (
                "both move to side",
                [main, main],
                [side, side],
                [None; 2],
                [None; 2],
            ),
            (
                "one moves to side",
                [main, main],
                [side, main],
                [None; 2],
                [None; 2],
            ),
            (
                "cross-section keys with the local sideboard face present",
                [main, side],
                [side, side],
                [None, Some("side")],
                [Some("main"), Some("side")],
            ),
            (
                "cross-section keys swap into vacated destinations",
                [main, side],
                [side, main],
                [Some("main"), Some("side")],
                [Some("main"), None],
            ),
        ];
        let mut mismatches = Vec::new();
        for (label, original, current, loaded, outside_game) in cases {
            let record = register(original);
            let mut moved = payload(current);
            bind_continuation_printings(
                &mut moved,
                record.get().as_deref(),
                FormatConfig::standard().sideboard_policy,
            );
            validate_printing_bindings(&moved);
            let pool = PlayerDeckPool {
                registered_main: Arc::new(moved.main_deck.clone()),
                registered_sideboard: Arc::new(moved.sideboard.clone()),
                current_sideboard: Arc::new(moved.sideboard.clone()),
                printings: record,
                ..Default::default()
            };
            for (index, (face, section)) in [&face_a, &face_b].into_iter().zip(current).enumerate()
            {
                let copies = entry_copies(&moved, section, None);
                let copy = copies
                    .iter()
                    .find(|copy| deck_face_identity(copy.face) == deck_face_identity(face))
                    .expect("the continuation contains this face");
                let expected = loaded[index].map(|tag| CardPrinting::owner(tag, "1"));
                if copy.printing.as_deref() != expected.as_ref() {
                    mismatches.push((
                        label,
                        "loader",
                        &face.name,
                        copy.printing.as_deref().cloned(),
                    ));
                }
                if section == side {
                    let expected = outside_game[index].map(|tag| CardPrinting::owner(tag, "1"));
                    let actual = outside_game_copy_printing(&pool, &[], 2, side, face);
                    if actual.as_deref() != expected.as_ref() {
                        mismatches.push((
                            label,
                            "sideboard reader",
                            &face.name,
                            actual.as_deref().cloned(),
                        ));
                    }
                }
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn playable_continuation_binds_only_usable_printing_rows() {
        let [face_a, face_b] = ["Face A", "Face B"].map(|name| CardFace {
            name: name.to_string(),
            ..make_creature_face()
        });
        let entry = |face: &CardFace, count| DeckEntry {
            card: face.clone(),
            count,
        };
        let [main, side] = PLAYABLE_PRINTING_SECTIONS;
        let mut mismatches = Vec::new();
        for (destination, donor) in [(main, side), (side, main)] {
            let mut original = PlayerDeckPayload::default();
            for (section, entries) in [
                (main, &mut original.main_deck),
                (side, &mut original.sideboard),
            ] {
                let (tag, entries_to_add) = if section == destination {
                    ("ambiguous", vec![entry(&face_a, 1), entry(&face_b, 1)])
                } else {
                    ("carried", vec![entry(&face_a, 1)])
                };
                original
                    .printing_entry_names
                    .extend(
                        (0..entries_to_add.len()).map(|entry_index| DeckEntryLookupName {
                            row_positions: None,
                            section,
                            entry_index,
                            name: "shared".to_string(),
                        }),
                    );
                entries.extend(entries_to_add);
                original.printings.push(DeckPrinting {
                    section,
                    ..twin_row("shared", 1, tag)
                });
            }
            validate_printing_bindings(&original);
            let record = retained_printing_record(&original);
            let allocation = allocate_playable_printings(
                record.get().as_deref().expect("retained rows"),
                &face_a,
                [0, 0],
            );
            let [main_tail, sideboard_tail] = allocation.unabsorbed;
            let (valid_tail, ambiguous_tail) = if donor == main {
                (main_tail, sideboard_tail)
            } else {
                (sideboard_tail, main_tail)
            };
            assert!(ambiguous_tail.is_empty());
            let [span] = valid_tail.as_slice() else {
                panic!("expected the sole admissible donor row in the tail");
            };
            assert_eq!(span.printing, Some(&CardPrinting::owner("carried", "1")));
            assert_eq!(span.count, 1);
            let (main_deck, sideboard) = if destination == main {
                (vec![entry(&face_a, 2)], vec![entry(&face_b, 1)])
            } else {
                (vec![entry(&face_b, 1)], vec![entry(&face_a, 2)])
            };
            let mut moved = PlayerDeckPayload {
                main_deck,
                sideboard,
                ..Default::default()
            };
            bind_continuation_printings(
                &mut moved,
                record.get().as_deref(),
                FormatConfig::standard().sideboard_policy,
            );
            validate_printing_bindings(&moved);
            let carried = CardPrinting::owner("carried", "1");
            for (section, face, expected) in [
                (destination, &face_a, vec![Some(&carried), None]),
                (donor, &face_b, vec![None]),
            ] {
                let copies = entry_copies(&moved, section, None);
                assert!(copies
                    .iter()
                    .all(|copy| deck_face_identity(copy.face) == deck_face_identity(face)));
                let actual: Vec<_> = copies.iter().map(|copy| copy.printing.as_deref()).collect();
                if actual != expected {
                    mismatches.push(format!("carry to {destination:?}, {section:?}: {actual:?}"));
                }
            }
            let pool = PlayerDeckPool {
                registered_main: Arc::new(moved.main_deck),
                registered_sideboard: Arc::new(moved.sideboard.clone()),
                current_sideboard: Arc::new(moved.sideboard),
                printings: record,
                ..Default::default()
            };
            let (face, expected) = if destination == side {
                (&face_a, Some(&carried))
            } else {
                (&face_b, None)
            };
            assert_eq!(
                outside_game_copy_printing(&pool, &[], 2, side, face).as_deref(),
                expected
            );
        }

        let mut unchanged = PlayerDeckPayload {
            main_deck: vec![entry(&face_a, 1), entry(&face_b, 1)],
            sideboard: vec![entry(&face_a, 1), entry(&face_b, 1)],
            ..Default::default()
        };
        for section in PLAYABLE_PRINTING_SECTIONS {
            for (entry_index, name) in ["valid", "malformed"].into_iter().enumerate() {
                let mut row = DeckPrinting {
                    section,
                    ..twin_row(name, 1, name)
                };
                if entry_index == 1 {
                    row.printing.collector_number.clear();
                }
                unchanged.printings.push(row);
                unchanged.printing_entry_names.push(DeckEntryLookupName {
                    row_positions: None,
                    section,
                    entry_index,
                    name: name.to_string(),
                });
            }
        }
        validate_printing_bindings(&unchanged);
        let record = retained_printing_record(&unchanged);
        let allocation = allocate_playable_printings(
            record.get().as_deref().expect("retained rows"),
            &face_b,
            [0, 0],
        );
        assert!(allocation.unabsorbed.iter().all(Vec::is_empty));
        bind_continuation_printings(
            &mut unchanged,
            record.get().as_deref(),
            FormatConfig::standard().sideboard_policy,
        );
        validate_printing_bindings(&unchanged);
        let valid = CardPrinting::owner("valid", "1");
        let copies = entry_copies(&unchanged, main, None);
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[0].printing.as_deref(), Some(&valid));
        if let Some(printing) = copies[1].printing.as_deref() {
            mismatches.push(format!("malformed main printing: {printing:?}"));
        }
        let pool = PlayerDeckPool {
            registered_main: Arc::new(unchanged.main_deck),
            registered_sideboard: Arc::new(unchanged.sideboard.clone()),
            current_sideboard: Arc::new(unchanged.sideboard),
            printings: record,
            ..Default::default()
        };
        assert_eq!(
            outside_game_copy_printing(&pool, &[], 2, side, &face_a).as_deref(),
            Some(&valid)
        );
        if let Some(printing) = outside_game_copy_printing(&pool, &[], 2, side, &face_b).as_deref()
        {
            mismatches.push(format!("malformed sideboard printing: {printing:?}"));
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    #[test]
    fn playable_continuation_matches_expanded_copy_oracle_for_every_partition() {
        let db = twin_database();
        let face = db.get_face_by_name("Twin").expect("bare Twin");
        let side = DeckSection::Sideboard;
        let main = DeckSection::MainDeck;
        let record = DeckPrintingRecord::new(
            vec![
                twin_row("Twin", 1, "main-first"),
                twin_row("Twin", 2, "main-last"),
                DeckPrinting {
                    section: side,
                    ..twin_row("Twin", 1, "side-first")
                },
                DeckPrinting {
                    section: side,
                    ..twin_row("Twin", 1, "side-last")
                },
            ],
            [main, side]
                .map(|section| DeckFaceLookupName::of(section, face, "Twin".to_string()))
                .to_vec(),
        );
        let original = [
            vec!["main-first", "main-last", "main-last"],
            vec!["side-first", "side-last"],
        ];
        fn expand(rows: Vec<PrintingSpan<'_>>) -> Vec<&str> {
            rows.into_iter()
                .flat_map(|span| {
                    std::iter::repeat_n(
                        span.printing.unwrap().set_code.as_str(),
                        span.count as usize,
                    )
                })
                .collect::<Vec<_>>()
        }
        for capacities in
            (0usize..=6).flat_map(|total| (0..=total).map(move |main| [main, total - main]))
        {
            let allocation =
                allocate_playable_printings(&record, face, capacities.map(|count| count as u64));
            let expanded = allocation.streams.map(expand);
            let [main_tail, sideboard_tail] = allocation.unabsorbed;
            let tail = expand(sideboard_tail)
                .into_iter()
                .chain(expand(main_tail))
                .collect::<Vec<_>>();
            let expected_tail = [1, 0]
                .into_iter()
                .flat_map(|index| {
                    let other = 1 - index;
                    let carried = capacities[other].saturating_sub(original[other].len());
                    original[index]
                        .iter()
                        .copied()
                        .skip(capacities[index] + carried)
                })
                .collect::<Vec<_>>();
            assert_eq!(tail, expected_tail, "capacities {capacities:?}");
            for index in 0..2 {
                let local = &original[index];
                let donor = &original[1 - index];
                let kept = local.len().min(capacities[index]);
                let expected: Vec<_> = local
                    .iter()
                    .copied()
                    .take(kept)
                    .chain(
                        donor
                            .iter()
                            .copied()
                            .skip(capacities[1 - index])
                            .take(capacities[index] - kept),
                    )
                    .collect();
                assert_eq!(expanded[index], expected, "capacities {capacities:?}");
            }
            let mut combined: Vec<_> = expanded.into_iter().flatten().chain(tail).collect();
            combined.sort_unstable();
            assert_eq!(
                combined,
                [
                    "main-first",
                    "main-last",
                    "main-last",
                    "side-first",
                    "side-last"
                ]
            );
        }
    }

    /// CR 100.4 + CR 203.1 + CR 206.1: a continuation load hands every seat, including a
    /// seat of an `ai_decks` list, its own previous record (the same allocation); a new
    /// match builds its own from the payload.
    #[test]
    fn next_game_load_takes_each_seat_record_and_a_new_load_builds_its_own() {
        let seat_face = |seat: u8| CardFace {
            name: format!("Seat {seat} Card"),
            ..make_creature_face()
        };
        let seat_payload = |seat: u8| PlayerDeckPayload {
            main_deck: vec![DeckEntry {
                card: seat_face(seat),
                count: 1,
            }],
            ..Default::default()
        };
        let payload = DeckPayload {
            player: seat_payload(0),
            opponent: seat_payload(1),
            ai_decks: vec![seat_payload(2)],
            ..Default::default()
        };
        let previous: Vec<PlayerDeckPool> = (0..3u8)
            .map(|seat| {
                let name = format!("Seat {seat} Card");
                let lookup =
                    DeckFaceLookupName::of(DeckSection::MainDeck, &seat_face(seat), name.clone());
                PlayerDeckPool {
                    player: PlayerId(seat),
                    printings: DisplayOnly::new(Some(Arc::new(DeckPrintingRecord::new(
                        vec![twin_row(&name, 1, &format!("seat-{seat}"))],
                        vec![lookup],
                    )))),
                    ..Default::default()
                }
            })
            .collect();

        let mut next = GameState::new(FormatConfig::freeform(), 3, 4910);
        load_next_game_decks(&mut next, &payload, &previous);
        assert_eq!(next.deck_pools.len(), 3, "reach: one pool per seat");
        for pool in &next.deck_pools {
            let carried = pool.printings.get().as_ref().expect("a carried record");
            let before = previous
                .iter()
                .find(|old| old.player == pool.player)
                .and_then(|old| old.printings.get().as_ref())
                .expect("the seat's previous record");
            assert!(
                Arc::ptr_eq(carried, before),
                "{:?} takes its own previous record",
                pool.player
            );
        }

        // Control: a new match builds from the payload, whose rows are empty here.
        let mut fresh = GameState::new(FormatConfig::freeform(), 3, 4910);
        load_deck_into_state(&mut fresh, &payload);
        assert_eq!(fresh.deck_pools.len(), 3);
        assert!(fresh
            .deck_pools
            .iter()
            .all(|pool| pool.printings.get().is_none()));
    }
}
