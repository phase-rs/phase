use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use super::bracket_lists::{BracketLists, BracketSignals};
use super::legality::{normalize_legalities, CardLegalities, LegalityFormat, LegalityStatus};
use super::mtgjson::Ruling;
use crate::game::bracket_estimate::BracketAxis;
use crate::types::ability::Effect;
use crate::types::ability_visit::{
    effects_mut, visit_ability_def, visit_replacement, visit_static, visit_trigger,
};
use crate::types::card::{CardFace, CardRules, LayoutKind, PrintedCardRef};
use crate::types::card_type::{is_valid_subtype_spelling, CardType, CoreType};
use crate::types::text_grammar::creature_subtypes;

use std::io::{BufReader, Read};

/// Shared, cheaply-cloneable handle to the loaded [`CardDatabase`].
///
/// Exists so `GameState` can carry the database for resolvers that must query
/// the whole card corpus at resolution time (Momir's random creature draw)
/// rather than pre-staging a copy of it into state. `Arc` keeps
/// `GameState::clone()` during AI search O(1), matching the `Arc` on
/// `card_face_registry` / `all_card_names`.
///
/// `Debug` is hand-written as a one-line summary: `GameState` derives `Debug`,
/// and a derived impl here would dump every loaded card face on any `{:?}` of
/// a game state.
#[derive(Clone)]
pub struct CardDbHandle(Arc<CardDatabase>);

impl CardDbHandle {
    pub fn new(db: Arc<CardDatabase>) -> Self {
        Self(db)
    }

    pub fn arc(&self) -> &Arc<CardDatabase> {
        &self.0
    }
}

impl std::fmt::Debug for CardDbHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CardDbHandle({} faces)", self.0.face_index.len())
    }
}

impl std::ops::Deref for CardDbHandle {
    type Target = CardDatabase;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<Arc<CardDatabase>> for CardDbHandle {
    fn from(db: Arc<CardDatabase>) -> Self {
        Self(db)
    }
}

/// A `face_index` entry: typed at load (native eager loaders) or an export record typed on first
/// read (the lazy loader).
pub(crate) enum FaceSlot {
    Typed(Box<CardFace>),
    Raw(Box<RawFace>),
}

// Each slot is a pointer, so a face index does not reserve a typed face per bucket.
const _: () = assert!(std::mem::size_of::<FaceSlot>() <= 2 * std::mem::size_of::<usize>());

/// An export record kept as a range of the text it was read from, typed on its first read.
pub(crate) struct RawFace {
    text: Arc<String>,
    record: std::ops::Range<usize>,
    header: FaceHeader,
    // Validation sees the full grammar before discarding it. Deferred test
    // loaders conservatively leave every record eligible for indexing.
    may_read_damage: bool,
    /// CR 709.4a: Combined off-stack half names for `LayoutKind::Split` cards,
    /// stamped at load/decode time without eagerly typing `face`.
    off_stack_names: Vec<String>,
    face: OnceLock<Box<CardFace>>,
}

impl FaceSlot {
    fn face(&self) -> &CardFace {
        match self {
            FaceSlot::Typed(face) => face,
            // Under `RecordValidation::AtLoad` the record was already deserialized at load, so
            // this panic is an invariant violation. Under the test-only `OnFirstRead` it is the
            // deferred input error.
            FaceSlot::Raw(raw) => raw.face.get_or_init(|| {
                let mut face = with_bound_spellbook(
                    serde_json::from_str::<CardExportEntry>(&raw.text[raw.record.clone()])
                        .unwrap_or_else(|error| {
                            panic!(
                                "card-data record for `{}` does not deserialize: {error}",
                                raw.header.name
                            )
                        })
                        .face,
                );
                if !raw.off_stack_names.is_empty() {
                    face.metadata.off_stack_names = raw.off_stack_names.clone();
                }
                Box::new(face)
            }),
        }
    }

    pub(crate) fn set_off_stack_names(&mut self, names: Vec<String>) {
        match self {
            FaceSlot::Typed(face) => face.metadata.off_stack_names = names,
            FaceSlot::Raw(raw) => {
                debug_assert!(
                    raw.face.get().is_none(),
                    "off_stack_names must be stamped before lazy init"
                );
                raw.off_stack_names = names;
            }
        }
    }

    /// The single header authority: the fields corpus scans read, without typing a raw face.
    fn header(&self) -> FaceHeaderView<'_> {
        match self {
            FaceSlot::Typed(face) => FaceHeaderView::of_face(face),
            FaceSlot::Raw(raw) => raw.header.view(),
        }
    }
}

/// CR 709.4a: Stamp every `LayoutKind::Split` card's combined half names (in
/// face order, e.g. `["Fire", "Ice"]`) onto each of its `FaceSlot`s without
/// eagerly typing lazy `RawFace`s.
pub(crate) fn stamp_split_off_stack_names(
    face_index: &mut HashMap<String, FaceSlot>,
    oracle_id_index: &HashMap<String, Vec<String>>,
    layout_index: &HashMap<String, LayoutKind>,
) {
    for (oracle_id, layout_kind) in layout_index {
        if *layout_kind != LayoutKind::Split {
            continue;
        }
        let Some(keys) = oracle_id_index.get(oracle_id) else {
            continue;
        };
        let mut names: Vec<String> = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(slot) = face_index.get(key) else {
                continue;
            };
            let name = slot.header().name;
            if !names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                names.push(name.to_string());
            }
        }
        if names.len() > 1 {
            for key in keys {
                if let Some(slot) = face_index.get_mut(key) {
                    slot.set_off_stack_names(names.clone());
                }
            }
        }
    }
}

/// Alchemy: gives each spellbook instruction of a face read from the card data that face's
/// list, so the instruction keeps it wherever it is copied, granted or waiting.
fn with_bound_spellbook(mut face: CardFace) -> CardFace {
    let list = Arc::new(face.metadata.spellbook.clone());
    let mut bind = |effect: &mut Effect| {
        if let Effect::DraftFromSpellbook { book, .. } = effect {
            book.get_or_insert_with(|| Arc::clone(&list));
        }
        ControlFlow::<()>::Continue(())
    };
    for ability in &mut face.abilities {
        let _ = effects_mut::visit_ability_def(ability, &mut bind);
    }
    for trigger in &mut face.triggers {
        let _ = effects_mut::visit_trigger(trigger, &mut bind);
    }
    for static_ability in &mut face.static_abilities {
        let _ = effects_mut::visit_static(static_ability, &mut bind);
    }
    for replacement in &mut face.replacements {
        let _ = effects_mut::visit_replacement(replacement, &mut bind);
    }
    face
}

/// `face` with its list on each spellbook instruction, for a face that can come from elsewhere.
/// A face without a list is hand-built, and its instructions use the source object's.
pub(crate) fn with_spellbook_lists(face: &CardFace) -> Cow<'_, CardFace> {
    if face.metadata.spellbook.is_empty() {
        return Cow::Borrowed(face);
    }
    let mut lacks_list = |effect: &Effect| match effect {
        Effect::DraftFromSpellbook { book: None, .. } => ControlFlow::Break(()),
        _ => ControlFlow::Continue(()),
    };
    let lacking = face
        .abilities
        .iter()
        .any(|ability| visit_ability_def(ability, &mut lacks_list).is_break())
        || face
            .triggers
            .iter()
            .any(|trigger| visit_trigger(trigger, &mut lacks_list).is_break())
        || face
            .static_abilities
            .iter()
            .any(|definition| visit_static(definition, &mut lacks_list).is_break())
        || face
            .replacements
            .iter()
            .any(|replacement| visit_replacement(replacement, &mut lacks_list).is_break());
    if lacking {
        Cow::Owned(with_bound_spellbook(face.clone()))
    } else {
        Cow::Borrowed(face)
    }
}

/// The face store, keyed by lowercased face name.
/// The lazy loader leaves a face untyped until its first read.
#[derive(Default)]
pub(crate) struct FaceIndex(HashMap<String, FaceSlot>);

impl FaceIndex {
    pub(crate) fn get(&self, key: &str) -> Option<&CardFace> {
        self.0.get(key).map(FaceSlot::face)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &CardFace)> {
        self.0.iter().map(|(key, slot)| (key, slot.face()))
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &CardFace> {
        self.0.values().map(FaceSlot::face)
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, key: String, face: CardFace) {
        self.0.insert(key, FaceSlot::Typed(Box::new(face)));
    }

    /// Every face's header, keyed by storage key, without typing any face.
    pub(crate) fn headers(&self) -> impl Iterator<Item = (&String, FaceHeaderView<'_>)> {
        self.0.iter().map(|(key, slot)| (key, slot.header()))
    }

    /// The header of the face stored under `key`, without typing it.
    pub(crate) fn header(&self, key: &str) -> Option<FaceHeaderView<'_>> {
        self.0.get(key).map(FaceSlot::header)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn typed_face_count(&self) -> usize {
        self.0
            .values()
            .filter(|slot| match slot {
                FaceSlot::Typed(_) => true,
                FaceSlot::Raw(raw) => raw.face.get().is_some(),
            })
            .count()
    }
}

impl From<HashMap<String, CardFace>> for FaceIndex {
    fn from(faces: HashMap<String, CardFace>) -> Self {
        Self(
            faces
                .into_iter()
                .map(|(key, face)| (key, FaceSlot::Typed(Box::new(face))))
                .collect(),
        )
    }
}

#[cfg(test)]
impl PartialEq for FaceIndex {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(key, face)| other.get(key) == Some(face))
    }
}

mod face_header;
pub(crate) use face_header::{FaceHeader, FaceHeaderView};

#[cfg(feature = "test-support")]
mod fixture_cache;

#[derive(Default)]
pub struct CardDatabase {
    pub(crate) cards: HashMap<String, CardRules>,
    pub(crate) face_index: FaceIndex,
    pub(crate) name_alias_index: HashMap<String, String>,
    pub(crate) oracle_id_index: HashMap<String, Vec<String>>,
    /// Maps face key (lowercased card name) to its original zero-based position
    /// inside MTGJSON's multi-face record. Export loading flattens faces into a
    /// JSON object, whose iteration order is not a rules authority.
    pub(crate) face_order_index: HashMap<String, usize>,
    /// Deterministic card-search scan order. Built once by database loaders so
    /// interactive search does not allocate and sort the full face index on
    /// every query.
    pub(crate) search_face_keys: Vec<String>,
    /// Maps oracle_id → runtime LayoutKind for multi-face cards.
    /// Enables `rehydrate_game_from_card_db` to determine the correct layout kind
    /// when `get_by_name` returns None (export path doesn't build `CardRules`).
    pub(crate) layout_index: HashMap<String, LayoutKind>,
    pub(crate) legalities: HashMap<String, CardLegalities>,
    /// Maps face key (lowercased card name) → set codes the card was printed in.
    /// Populated only via the export path (MTGJSON `printings` field).
    /// Used by the coverage dashboard to group cards by set.
    pub(crate) printings_index: HashMap<String, Vec<String>>,
    /// Maps face key (lowercased card name) → official WotC rulings.
    /// Populated only via the export path. Only front faces of multi-face
    /// cards carry rulings; back-face lookups return the empty slice.
    pub(crate) rulings_index: HashMap<String, Vec<Ruling>>,
    pub(crate) errors: Vec<(PathBuf, String)>,
    /// Non-MTGJSON bracket-axis name lists, attached by `with_bracket_lists`.
    /// A database loaded from an export that predates the Permanent Fast Mana
    /// field entirely holds the full compiled-in lists
    /// (`BracketLists::bundled_lists`); otherwise it holds only the engine's
    /// compiled-in list revision (`BracketLists::bundled_revision`); that
    /// function says when the two can differ.
    pub(crate) bracket_lists: BracketLists,
    /// Stamped during `from_export_entries` from each `CardExportEntry`'s
    /// `bracket_signals` field. Keyed by lowercased card name. Read by
    /// `bracket_signals_for` at runtime, unless `ignore_stamps` is set.
    pub(crate) bracket_signals_by_name: HashMap<String, BracketSignals>,
    /// True when the export predates the Permanent Fast Mana field entirely:
    /// its older stamps cannot be unioned with the current lists (a union
    /// cannot express the removals between revisions), so the bundled lists
    /// are the authority and the stamps are not read. Attaching lists
    /// explicitly with `with_bracket_lists` resets this to false, restoring
    /// the documented union for callers that control both sides.
    pub(crate) ignore_stamps: bool,
    /// CR 205.3m: creature subtype vocabulary, as built by
    /// `collect_creature_type_vocabulary`. Sorted and deduplicated. Seeds
    /// `GameState::all_creature_types` at game start so consumers like
    /// `ChoiceType::CreatureType` (Morophon) and `SharesQuality::CreatureType`
    /// (Coat of Arms, Changeling expansion) see every creature type, not just
    /// the subset present in the loaded decks.
    pub(crate) creature_type_vocabulary: Vec<String>,
    /// Lazily-built coverage subtype lexicon (see `valid_subtypes`). Built on
    /// first use so repeated deck-compatibility requests do not rescan every
    /// face; the database is immutable once loaded.
    pub(crate) valid_subtypes: OnceLock<HashSet<String>>,
    /// Lazily-built card-name universe (see `card_names`): every face header's name, sorted
    /// and deduplicated. Built on first use and shared by every game seeded from this
    /// database; the database is immutable once loaded.
    pub(crate) card_names: OnceLock<Arc<[String]>>,
    pub(crate) damage_readers: crate::game::player_damage_history::ReaderIndex,
}

impl CardDatabase {
    /// Build from MTGJSON atomic cards, running the Oracle text parser.
    /// Used by tests and the oracle_gen binary for library-level access.
    pub fn from_mtgjson(mtgjson_path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        super::oracle_loader::load_from_mtgjson(mtgjson_path)
    }

    /// Load from a pre-processed card-data export.
    /// Eager: types every face at load; native whole-corpus walkers (coverage, audits, set
    /// checks, generators) read typed faces.
    pub fn from_export(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let file = std::fs::File::open(path)?;
        let reader = BufReader::new(file);
        Self::from_export_reader(reader)
    }

    /// Load a pre-processed card-data export from an already-open reader.
    /// The stream is read into memory and parsed by [`Self::from_json_str`], because
    /// serde_json parses a `str` much faster than an `io::Read`.
    /// Eager: types every face at load; native whole-corpus walkers (coverage, audits, set
    /// checks, generators) read typed faces.
    pub fn from_export_reader<R: Read>(mut reader: R) -> Result<Self, Box<dyn std::error::Error>> {
        let mut json = String::new();
        reader.read_to_string(&mut json)?;
        Ok(Self::from_json_str(&json)?)
    }

    /// Load from a card-data export JSON string.
    /// For native and test callers that hold the export as a string; both WASM bridges load
    /// through [`Self::from_export_bytes`].
    /// Eager: types every face at load; native whole-corpus walkers (coverage, audits, set
    /// checks, generators) read typed faces.
    pub fn from_json_str(json: &str) -> Result<Self, serde_json::Error> {
        let entries: HashMap<String, CardExportEntry> = serde_json::from_str(json)?;
        Ok(Self::from_export_entries(entries))
    }

    /// Production lazy loader. Keeps the export text as the backing store, so resident memory is
    /// the text plus the indexes and one [`FaceHeader`] per face; each face is typed on its first
    /// read. Every record is validated at load, so a malformed record fails the load naming its
    /// key. The input allocation becomes the retained text, with no copy.
    pub fn from_export_bytes(bytes: Vec<u8>) -> Result<Self, CardDataLoadError> {
        let text = String::from_utf8(bytes)
            .map_err(|error| CardDataLoadError::NotUtf8(error.utf8_error()))?;
        Self::from_export_text_lazily(text, RecordValidation::AtLoad)
    }

    /// Test loader: like [`Self::from_export_reader`], but each face is typed on its first read,
    /// which panics naming the card if its record does not deserialize.
    #[cfg(feature = "test-support")]
    pub fn from_export_reader_typing_faces_on_read<R: Read>(
        mut reader: R,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut json = String::new();
        reader.read_to_string(&mut json)?;
        Self::from_export_text_typing_faces_on_read(json)
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn from_export_text_typing_faces_on_read(
        json: String,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self::from_export_text_lazily(
            json,
            RecordValidation::OnFirstRead,
        )?)
    }

    /// The single lazy loader body: every face is stored as its record's range of `text` plus a
    /// typed [`FaceHeader`]. Records are read in document order and the last occurrence of a
    /// duplicate key wins, as in the eager loader's `HashMap`.
    fn from_export_text_lazily(
        text: String,
        validation: RecordValidation,
    ) -> Result<Self, CardDataLoadError> {
        let text = Arc::new(text);
        let ExportRecordsInDocumentOrder(records) =
            serde_json::from_str(&text).map_err(CardDataLoadError::NotAnObjectOfRecords)?;
        let mut by_key = HashMap::with_capacity(records.len());
        for (key, record) in records {
            let record = record.get();
            // Borrowed raw values are slices of `text`, so each record's range is its address offset.
            let start = record.as_ptr() as usize - text.as_ptr() as usize;
            let range = start..start + record.len();
            let export_record = match validation {
                RecordValidation::AtLoad => {
                    let entry = match serde_json::from_str::<CardExportEntry>(record) {
                        Ok(entry) => entry,
                        Err(source) => return Err(CardDataLoadError::Record { key, source }),
                    };
                    ExportRecord {
                        face: FaceSlot::Raw(Box::new(RawFace {
                            text: Arc::clone(&text),
                            record: range,
                            may_read_damage:
                                crate::game::player_damage_history::has_reader_or_producer(
                                    &entry.face,
                                ),
                            header: FaceHeader::from_face(entry.face),
                            off_stack_names: Vec::new(),
                            face: OnceLock::new(),
                        })),
                        legalities: entry.legalities,
                        layout: entry.layout,
                        face_order: entry.face_index,
                        printings: entry.printings,
                        rulings: entry.rulings,
                        alternate_names: entry.alternate_names,
                        bracket_signals: entry.bracket_signals,
                    }
                }
                #[cfg(feature = "test-support")]
                RecordValidation::OnFirstRead => {
                    let parsed = serde_json::from_str::<FaceHeader>(record).and_then(|header| {
                        Ok((header, serde_json::from_str::<ExportRecordAux>(record)?))
                    });
                    let (header, aux) = match parsed {
                        Ok(parsed) => parsed,
                        Err(source) => return Err(CardDataLoadError::Record { key, source }),
                    };
                    ExportRecord {
                        face: FaceSlot::Raw(Box::new(RawFace {
                            text: Arc::clone(&text),
                            record: range,
                            header,
                            may_read_damage: true,
                            off_stack_names: Vec::new(),
                            face: OnceLock::new(),
                        })),
                        legalities: aux.legalities,
                        layout: aux.layout,
                        face_order: aux.face_index,
                        printings: aux.printings,
                        rulings: aux.rulings,
                        alternate_names: aux.alternate_names,
                        bracket_signals: aux.bracket_signals,
                    }
                }
            };
            by_key.insert(key, export_record);
        }
        Ok(Self::from_export_records(by_key))
    }

    fn from_export_entries(entries: HashMap<String, CardExportEntry>) -> Self {
        Self::from_export_records(entries.into_iter().map(|(key, entry)| {
            (
                key,
                ExportRecord {
                    face: FaceSlot::Typed(Box::new(with_bound_spellbook(entry.face))),
                    legalities: entry.legalities,
                    layout: entry.layout,
                    face_order: entry.face_index,
                    printings: entry.printings,
                    rulings: entry.rulings,
                    alternate_names: entry.alternate_names,
                    bracket_signals: entry.bracket_signals,
                },
            )
        }))
    }

    fn from_export_records(entries: impl IntoIterator<Item = (String, ExportRecord)>) -> Self {
        let entries = entries.into_iter();
        let mut face_index = HashMap::with_capacity(entries.size_hint().0);
        let mut oracle_id_index: HashMap<String, Vec<String>> = HashMap::new();
        let mut face_order_index: HashMap<String, usize> = HashMap::new();
        let mut layout_index: HashMap<String, LayoutKind> = HashMap::new();
        let mut legalities = HashMap::new();
        let mut printings_index: HashMap<String, Vec<String>> = HashMap::new();
        let mut rulings_index: HashMap<String, Vec<Ruling>> = HashMap::new();
        let mut bracket_signals_by_name: HashMap<String, BracketSignals> =
            HashMap::with_capacity(entries.size_hint().0);
        let mut alternate_names: Vec<(String, String)> = Vec::new();

        for (export_key, entry) in entries {
            let storage_key = export_key.to_lowercase();
            // One printed face can also be stored under a hidden `[<oracle id>]` key.
            // Only the record under the printed name speaks for its alternate names, or
            // the copy would make them look claimed by two cards.
            if !entry.alternate_names.is_empty()
                && entry.face.header().name.to_lowercase() == storage_key
            {
                alternate_names.extend(
                    entry
                        .alternate_names
                        .into_iter()
                        .map(|name| (name, storage_key.clone())),
                );
            }
            if let Some(face_order) = entry.face_order {
                face_order_index.insert(storage_key.clone(), face_order);
            }
            if let Some(oracle_id) = entry.face.header().scryfall_oracle_id.map(str::to_string) {
                oracle_id_index
                    .entry(oracle_id.clone())
                    .or_default()
                    .push(storage_key.clone());
                if let Some(layout_kind) = entry.layout.as_deref().and_then(map_layout_str) {
                    layout_index.entry(oracle_id).or_insert(layout_kind);
                }
            }
            face_index.insert(storage_key.clone(), entry.face);
            bracket_signals_by_name.insert(storage_key.clone(), entry.bracket_signals);

            if !entry.printings.is_empty() {
                printings_index.insert(storage_key.clone(), entry.printings);
            }

            if !entry.rulings.is_empty() {
                rulings_index.insert(storage_key.clone(), entry.rulings);
            }

            let normalized = normalize_legalities(&entry.legalities);
            if !normalized.is_empty() {
                legalities.insert(storage_key.clone(), normalized);
            }
        }
        for keys in oracle_id_index.values_mut() {
            // Equal face orders still need a total order: the export can hold one
            // printed face under two keys sharing an oracle id (Marang River Regent
            // and its hidden `[<oracle id>]` key, both face order 0), and the input
            // comes from a HashMap, whose iteration order is not a rules authority.
            // Order by (face order, ascending storage key), matching
            // `build_search_face_keys`'s (oracle id, face order, key) order, so
            // every loader agrees.
            keys.sort_by(|a, b| {
                let face_order =
                    |key: &str| face_order_index.get(key).copied().unwrap_or(usize::MAX);
                face_order(a).cmp(&face_order(b)).then_with(|| a.cmp(b))
            });
        }
        stamp_split_off_stack_names(&mut face_index, &oracle_id_index, &layout_index);
        let face_index = FaceIndex(face_index);
        let search_face_keys = build_search_face_keys(&face_index, &face_order_index);
        let mut name_alias_index = build_name_alias_index(face_index.keys());
        register_alternate_names(&mut name_alias_index, &face_index, alternate_names);
        let creature_type_vocabulary = collect_creature_type_vocabulary(
            face_index.headers().map(|(_, header)| header.card_type),
        );

        // An export that stamps no record with Permanent Fast Mana predates the
        // field, so its silence is absence of data, not absence of fast mana:
        // backfill the category (and every other curated axis) from the
        // compiled-in lists. An export that stamps the field keeps its stamps
        // alone, exactly as before.
        let export_has_permanent_fast_mana = bracket_signals_by_name
            .values()
            .any(|signals| signals.permanent_fast_mana);
        let bracket_lists = BracketLists::for_export_stamps(export_has_permanent_fast_mana);
        let ignore_stamps = !export_has_permanent_fast_mana;

        Self {
            cards: HashMap::new(),
            face_index,
            name_alias_index,
            oracle_id_index,
            face_order_index,
            search_face_keys,
            layout_index,
            legalities,
            printings_index,
            rulings_index,
            errors: Vec::new(),
            bracket_lists,
            bracket_signals_by_name,
            ignore_stamps,
            creature_type_vocabulary,
            valid_subtypes: OnceLock::new(),
            card_names: OnceLock::new(),
            damage_readers: Default::default(),
        }
    }

    pub fn get_by_name(&self, name: &str) -> Option<&CardRules> {
        let key = self.lookup_key(name);
        self.cards.get(&key)
    }

    pub fn get_face_by_name(&self, name: &str) -> Option<&CardFace> {
        let key = self.lookup_key(name);
        self.face_index.get(&key)
    }

    /// Emit a card-data export JSON containing ONLY the named faces, suitable for
    /// `from_json_str`. Reconstructs each `CardExportEntry` from the in-memory
    /// indices. Legalities are intentionally empty: AI workers never run a
    /// deck-legality check, and the built DB retains only the normalized
    /// `legalities` form (there is no raw `HashMap<String, String>` source to
    /// re-emit — see `from_export_entries`). Alternate names are left out too: `names`
    /// and every name a running game holds are printed face names.
    pub fn export_subset_json(&self, names: &std::collections::BTreeSet<String>) -> String {
        let mut out: HashMap<String, CardExportEntry> = HashMap::with_capacity(names.len());
        for name in names {
            let key = self.lookup_key(name);
            let Some(face) = self.face_index.get(&key) else {
                continue;
            };
            let layout = face
                .scryfall_oracle_id
                .as_deref()
                .and_then(|id| self.layout_index.get(id).copied())
                .and_then(layout_kind_to_str)
                .map(str::to_string);
            let entry = CardExportEntry {
                face: face.clone(),
                legalities: HashMap::new(),
                layout,
                face_index: self.face_order_index.get(&key).copied(),
                printings: self.printings_index.get(&key).cloned().unwrap_or_default(),
                rulings: self.rulings_index.get(&key).cloned().unwrap_or_default(),
                alternate_names: BTreeSet::new(),
                bracket_signals: self
                    .bracket_signals_by_name
                    .get(&key)
                    .copied()
                    .unwrap_or_default(),
            };
            // Preserve the database storage key, not merely the printed face
            // name. Meld pairs have two distinct combined-back records with the
            // same printed name and different oracle ids; oracle-gen keeps the
            // loser under a hidden `[oracle-id]` key. Re-keying both by
            // `face.name` here collapsed one half in AI-worker subsets.
            out.insert(key, entry);
        }
        serde_json::to_string(&out).expect("CardExportEntry serialization is infallible")
    }

    /// Resolve a face by its Scryfall oracle id. Used as a fallback when a
    /// name-based lookup fails — e.g. cube/deck imports whose source cached a
    /// pre-reveal placeholder name that no longer matches the printed name.
    /// oracle id is stable across renames, alternate art, and split/Room faces
    /// (which share one oracle id). Returns the first exported face for the id;
    /// for single-face cards that is unambiguous, and split-card imports resolve
    /// by name long before this fallback runs.
    pub fn get_face_by_oracle_id(&self, oracle_id: &str) -> Option<&CardFace> {
        self.oracle_id_index
            .get(oracle_id)?
            .iter()
            .find_map(|name| self.face_index.get(name))
    }

    pub fn get_face_by_printed_ref(&self, printed_ref: &PrintedCardRef) -> Option<&CardFace> {
        self.oracle_id_index
            .get(&printed_ref.oracle_id)?
            .iter()
            .filter_map(|name| self.face_index.get(name))
            .find(|face| face.name == printed_ref.face_name)
    }

    pub fn get_other_face_by_printed_ref(&self, printed_ref: &PrintedCardRef) -> Option<&CardFace> {
        let mut other_faces = self
            .oracle_id_index
            .get(&printed_ref.oracle_id)?
            .iter()
            .filter_map(|name| self.face_index.get(name))
            .filter(|face| face.name != printed_ref.face_name);
        let other = other_faces.next()?;
        if other_faces.next().is_some() {
            return None;
        }
        Some(other)
    }

    pub fn get_legalities(&self, name: &str) -> Option<&CardLegalities> {
        let key = self.lookup_key(name);
        self.legalities.get(&key)
    }

    pub fn legality_status(&self, name: &str, format: LegalityFormat) -> Option<LegalityStatus> {
        self.get_legalities(name)
            .and_then(|m| m.get(&format).copied())
    }

    /// Returns the set codes a card has been printed in (e.g. `["M11", "LEA"]`),
    /// or `None` if the card was loaded via a path that doesn't record printings.
    pub fn printings_for(&self, name: &str) -> Option<&[String]> {
        let key = self.lookup_key(name);
        self.printings_index.get(&key).map(Vec::as_slice)
    }

    /// CR 712.2 + CR 601.3e: whether the face stored under `key` (a
    /// `face_iter` key, already normalized) is the card's FRONT face — the one
    /// a printed card presents outside the battlefield.
    ///
    /// Back faces are stored in `face_index` alongside their fronts and inherit
    /// the whole card's `printings`/`rarities`, so any consumer that enumerates
    /// printings (booster collation, set browsing) must exclude them or the
    /// same physical card is counted twice. Single-faced cards record no face
    /// order and are fronts by definition.
    pub fn is_front_face_key(&self, key: &str) -> bool {
        self.face_order_index.get(key).copied().unwrap_or(0) == 0
    }

    /// The position of a face in its card's printed order, if the card data records one.
    pub(crate) fn printed_face_order(&self, name: &str) -> Option<usize> {
        self.face_order_index.get(&self.lookup_key(name)).copied()
    }

    /// Set codes recorded for a `face_iter` key, without the name normalization
    /// [`printings_for`](Self::printings_for) performs. Callers iterating
    /// `face_iter` already hold the storage key; re-deriving it per card costs a
    /// lowercase allocation and an alias lookup for every face in the corpus.
    pub fn printings_for_key(&self, key: &str) -> &[String] {
        self.printings_index
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// The face stored under `key`, a key a `face_headers*` scan already holds: typed on its
    /// first read, with no name resolution (as [`Self::printings_for_key`]). A header-first scan
    /// types through this only the faces it hands out.
    pub(crate) fn face_for_key(&self, key: &str) -> Option<&CardFace> {
        self.face_index.get(key)
    }

    /// Returns the official WotC rulings for a card. Returns an empty slice
    /// when the card has no recorded rulings, when the card was loaded via a
    /// path that doesn't record rulings, or when looking up a back-face name
    /// (rulings are attached to the front face only).
    pub fn rulings_for(&self, name: &str) -> &[Ruling] {
        let key = self.lookup_key(name);
        self.rulings_index
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn card_count(&self) -> usize {
        self.cards.len().max(self.face_index.len())
    }

    /// Returns the runtime layout kind for a face identified by oracle_id.
    /// Used by `rehydrate_game_from_card_db` to determine the correct layout
    /// discriminant when `get_by_name` returns None (export loading path).
    pub fn get_layout_kind(&self, oracle_id: &str) -> Option<LayoutKind> {
        self.layout_index.get(oracle_id).copied()
    }

    /// Faces of every card whose layout is `kind`.
    pub(crate) fn faces_with_layout(&self, kind: LayoutKind) -> impl Iterator<Item = &CardFace> {
        self.layout_index
            .iter()
            .filter(move |(_, layout)| **layout == kind)
            .filter_map(|(oracle_id, _)| self.oracle_id_index.get(oracle_id))
            .flatten()
            .filter_map(|key| self.face_index.get(key))
    }

    pub fn export_integrity_errors(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for (oracle_id, layout_kind) in &self.layout_index {
            let face_count = self.oracle_id_index.get(oracle_id).map_or(0, Vec::len);
            if layout_kind_requires_multiple_faces(*layout_kind) && face_count < 2 {
                errors.push(format!(
                    "oracle_id {oracle_id} has layout {layout_kind:?} but only {face_count} exported face(s)"
                ));
            }
        }
        errors.extend(self.unenforceable_static_condition_errors());
        errors
    }

    /// CR 118.12a + CR 601.2f: no exported static ability may carry a condition
    /// whose truth is decided by a round-trip its OWN mode's enforcement point
    /// never runs (`StaticCondition::is_unenforceable_on`).
    ///
    /// Such a condition is a false green, not a bug the player can see: the
    /// layer pipeline hard-codes those leaves to `false`, so the static silently
    /// never applies while coverage reports the gate fully supported. Awesome
    /// Presence (CR 509.1b `CantBeBlocked` + an `UnlessPay` no block-declaration
    /// prompt ever offers) and Hipparion (`BlockRestriction`, same) shipped that
    /// way for exactly as long as the parser-side gate was the only check.
    ///
    /// This is the CORPUS-WIDE half of that gate, and it exists because the
    /// parser-side half is a call-site discipline that has been breached three
    /// times. `oracle_static::static_helpers::gate_static_condition` fires only
    /// where a parser route calls it; this fires on the shipped export no matter
    /// which route built the definition, so a fourth bypass fails CI on the
    /// first card that reaches it. Both read the same predicate, so they cannot
    /// drift apart.
    ///
    /// Reported as an integrity error rather than repaired in place on purpose:
    /// the honest repair needs the clause's Oracle text, which only the parser
    /// has (see `unenforceable_gate_marker`, which labels the gap with it).
    /// Silently substituting a marker here would hide the bypass instead of
    /// surfacing it.
    ///
    /// CR 613.1f + CR 604.1: the walk is over
    /// [`StaticDefinition::walk_self_and_granted`], not over
    /// `face.static_abilities` alone. A `ContinuousModification::
    /// GrantStaticAbility` owns a whole nested `StaticDefinition` — its own
    /// mode, its own scope, and its own `condition` — so the top-level view
    /// leaves every granted definition unchecked, and an unofferable
    /// `UnlessPay` inside one bypasses this backstop exactly the way the
    /// parser-side gate was bypassed three times before it existed. Nesting is
    /// transitive (a granted static may itself grant one), which is why the
    /// recursion lives in the shared walk rather than being open-coded here.
    fn unenforceable_static_condition_errors(&self) -> Vec<String> {
        let mut errors: Vec<String> = self
            .face_index
            .values()
            .flat_map(|face| {
                let mut face_errors = Vec::new();
                for root in &face.static_abilities {
                    // The collector never breaks, so the traversal always runs
                    // to completion and the `ControlFlow` result carries no
                    // information.
                    let _: ControlFlow<()> = root.walk_self_and_granted(&mut |def| {
                        let unenforceable = def
                            .condition
                            .as_ref()
                            .filter(|condition| condition.is_unenforceable_on(&def.mode));
                        if let Some(condition) = unenforceable {
                            face_errors.push(format!(
                                "{}: static {:?} carries a condition its enforcement point can \
                                 never satisfy ({:?}) — it must be routed through \
                                 oracle_static::static_helpers::gate_static_condition",
                                face.name, def.mode, condition
                            ));
                        }
                        ControlFlow::Continue(())
                    });
                }
                face_errors
            })
            .collect();
        // `face_index` is a HashMap, so the natural order is nondeterministic;
        // a CI failure list that reshuffles between runs is unreadable.
        errors.sort();
        errors
    }

    pub fn errors(&self) -> &[(PathBuf, String)] {
        &self.errors
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &CardRules)> {
        self.cards.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Types every face on a lazily loaded database; a production scan reads
    /// `face_headers` / `face_headers_in_scan_order` and types only the faces it
    /// hands out (through `face_for_key`). Kept for native whole-corpus walkers.
    pub fn face_iter(&self) -> impl Iterator<Item = (&str, &CardFace)> {
        self.face_index.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Every loaded face in the database's deterministic scan order.
    ///
    /// `face_iter` walks a `HashMap` and so yields a different order per
    /// process; this walks the precomputed `search_face_keys` (sorted by
    /// oracle id, then face order, then key), which is identical for any two
    /// loads of the same card data. Use this — never `face_iter` — whenever
    /// the ORDER is load-bearing, such as an RNG draw whose result has to
    /// match across peers and replays.
    ///
    /// Types every face on a lazily loaded database; a production scan reads
    /// `face_headers` / `face_headers_in_scan_order` and types only the faces it
    /// hands out (through `face_for_key`). Kept for native whole-corpus walkers.
    pub fn faces_in_scan_order(&self) -> impl Iterator<Item = &CardFace> {
        self.face_iter_in_scan_order().map(|(_, face)| face)
    }

    /// `face_iter` in the deterministic order `faces_in_scan_order` documents.
    ///
    /// Types every face on a lazily loaded database; a production scan reads
    /// `face_headers` / `face_headers_in_scan_order` and types only the faces it
    /// hands out (through `face_for_key`). Kept for native whole-corpus walkers.
    pub fn face_iter_in_scan_order(&self) -> impl Iterator<Item = (&str, &CardFace)> {
        self.search_face_keys
            .iter()
            .filter_map(|key| self.face_index.get(key).map(|face| (key.as_str(), face)))
    }

    /// CR 205.3: Coverage subtype lexicon — every subtype printed on a loaded
    /// face unioned with [`crate::game::coverage::default_valid_subtypes()`], the
    /// same set `analyze_coverage` uses. Reads face headers only (types no face
    /// on a lazily loaded database), computed once per database and cached.
    pub fn valid_subtypes(&self) -> &HashSet<String> {
        self.valid_subtypes
            .get_or_init(|| crate::game::coverage::collect_valid_subtypes(self))
    }

    /// CR 205.3m: Returns the full creature subtype vocabulary: the committed
    /// creature types plus those on loaded creature faces. Sorted and
    /// deduplicated. Consumers seed `GameState::all_creature_types` from this so
    /// types that no creature card in the loaded decks shares, token-only ones
    /// included, are still recognized by `SharesQuality::CreatureType`,
    /// `ChoiceType::CreatureType`, and the Changeling expansion.
    pub fn creature_type_vocabulary(&self) -> &[String] {
        &self.creature_type_vocabulary
    }

    /// Every face's header, keyed by storage key, in `face_iter`'s (map) order. Reading a header
    /// types no face.
    pub(crate) fn face_headers(&self) -> impl Iterator<Item = (&str, FaceHeaderView<'_>)> {
        self.face_index
            .headers()
            .map(|(key, header)| (key.as_str(), header))
    }

    /// [`Self::face_headers`] in the deterministic scan order [`Self::faces_in_scan_order`]
    /// documents: identical for any two loads of the same card data, so an order-bearing scan
    /// (an RNG draw that must match across peers and replays) can read headers without typing a
    /// face.
    pub(crate) fn face_headers_in_scan_order(
        &self,
    ) -> impl Iterator<Item = (&str, FaceHeaderView<'_>)> {
        self.search_face_keys.iter().filter_map(|key| {
            self.face_index
                .0
                .get(key)
                .map(|slot| (key.as_str(), slot.header()))
        })
    }

    /// Preserve draw order. A prepare sibling can contribute even when the
    /// front's own validated grammar contains no readers or producers.
    pub(crate) fn potential_damage_readers(&self) -> impl Iterator<Item = (&str, &CardFace)> {
        self.search_face_keys.iter().filter_map(|key| {
            let slot = self.face_index.0.get(key)?;
            if let FaceSlot::Raw(raw) = slot {
                if !raw.may_read_damage
                    && raw
                        .header
                        .scryfall_oracle_id
                        .as_deref()
                        .and_then(|id| self.get_layout_kind(id))
                        != Some(LayoutKind::Prepare)
                {
                    return None;
                }
            }
            Some((key.as_str(), slot.face()))
        })
    }

    /// Test support: how many faces have been typed so far.
    #[cfg(feature = "test-support")]
    pub fn typed_face_count(&self) -> usize {
        self.face_index.typed_face_count()
    }

    /// Returns all card names (title-cased as stored in face data), sorted and deduplicated.
    /// Computed once per database and cached: every call returns the same shared allocation,
    /// which games store in `GameState::all_card_names`. Reads face headers only.
    pub fn card_names(&self) -> Arc<[String]> {
        Arc::clone(self.card_names.get_or_init(|| {
            let mut names: Vec<String> = self
                .face_headers()
                .map(|(_, header)| header.name.to_string())
                .collect();
            names.sort();
            names.dedup();
            names.into()
        }))
    }

    /// Attach loaded `BracketLists` to the database. Returns `Self` so it can
    /// be chained off `from_export` / `from_json_str` builders. Attaching
    /// lists explicitly restores the union of stamps and lists even when the
    /// export predates the Permanent Fast Mana field: the caller controls
    /// both sides.
    pub fn with_bracket_lists(mut self, lists: BracketLists) -> Self {
        self.bracket_lists = lists;
        self.ignore_stamps = false;
        self
    }

    /// Case-insensitive bracket-signal lookup. Exported and curated-list axes
    /// are unioned, so when lists are attached with `with_bracket_lists`, a
    /// stale export cannot suppress a newly curated Game Changer. Other axes
    /// likewise retain signals from either source. An export-loaded database
    /// attaches no lists and reads the export's stamps alone, unless no
    /// record stamps Permanent Fast Mana — then the export predates the
    /// field, and the compiled-in bundled lists are attached as a backfill.
    /// Returns all-false `BracketSignals` when the name is unknown to both.
    ///
    /// Multi-face combined names (`"A // B"` — partner pairs, MDFCs, split,
    /// etc.) are aggregated face-by-face with logical-OR *before* the
    /// single-face fast path. `lookup_key` collapses combined names to their
    /// front face, so without this pre-split a back-face signal would be
    /// silently dropped whenever the front face is in the export map.
    ///
    /// The split is `split_composite_name`, the one [`Self::lookup_key`] uses.
    /// A narrower split would leave a composite name it does not accept
    /// aggregating only its front face's signals, silently losing a back-face
    /// Game Changer / mass-land-denial / extra-turn signal in Commander
    /// bracket classification.
    ///
    /// A single-faced card whose printed name contains a separator
    /// (`"SP//dr, Piloted by Peni"`, `"Summon: Choco/Mog"`) must NOT be split,
    /// so the whole-name lookup is tried first — the same false-positive
    /// guard, and the same ordering, that `lookup_key` documents. "Whole name"
    /// here spans every source this function reads, `bracket_lists` included,
    /// since a curated list entry may name a card the export map does not
    /// carry, and the unaccented-alias index, which `lookup_key` folds through
    /// before it splits.
    pub fn bracket_signals_for(&self, name: &str) -> BracketSignals {
        // Exact-match guard only: a name that is ITSELF an indexed card must
        // not be split. Deliberately not `lookup_key`, which collapses a
        // composite name to its front face and would therefore report every
        // composite name whose front face is indexed as a "whole name",
        // suppressing the very aggregation this function exists to perform.
        let lower = name.to_lowercase();
        // `bracket_lists` is a third source of whole printed names: it keys on
        // the raw lowercased name with no index membership, so a curated-list
        // card that is absent from the export map is known ONLY here. Omitting
        // it would split such a name on its literal `//` into two nonexistent
        // faces and report all-false, dropping its real signal. It takes the
        // ORIGINAL `name`, not `lower`: `contains` owns its own case folding,
        // so passing the pre-folded copy would fold twice and imply the lookup
        // is case-sensitive to a future caller.
        // The unaccented-alias index is a fourth whole-name source, and
        // `lookup_key` folds through it BEFORE its composite split. Omitting
        // it here would make the two functions disagree about what is a
        // composite name — the exact failure `lookup_key`'s doc warns is
        // wrong by construction — for a single-faced card whose printed name
        // carries a separator and a diacritic, typed unaccented.
        let is_indexed_whole_name = self.face_index.contains_key(&lower)
            || self.cards.contains_key(&lower)
            || self.bracket_lists.contains(name)
            || self
                .name_alias_index
                .contains_key(&fold_card_name_key(name));
        if let Some((a, b)) = split_composite_name(name).filter(|_| !is_indexed_whole_name) {
            let mut axes: BTreeSet<BracketAxis> = self.signals_for_single_face(a.trim()).axes();
            axes.extend(self.signals_for_single_face(b.trim()).axes());
            return BracketSignals::from_axes(&axes);
        }
        self.signals_for_single_face(name)
    }

    /// The data version `estimate_bracket` stamps onto `BracketEstimate::data_version`, which `pod_selection` compares declared labels against.
    pub fn bracket_lists_version(&self) -> &str {
        &self.bracket_lists.version
    }

    /// Printed names to query the bundled lists under for a submitted name.
    /// WotC lists name the card by its front face (CR 712.6a: a double-faced
    /// card outside the game has only its front face's characteristics), so a
    /// back-face spelling ("Tergrid's Lantern") must query as its front face
    /// ("Tergrid, God of Fright"). Uses the first face in oracle-index order,
    /// whose tiebreak sorts by recorded face order — but only when the export
    /// records the order for every face of the card. Without recorded order
    /// there is no front face to pick (older exports predate the face-order
    /// index), so every face of the card is queried instead, except a face
    /// whose name belongs to a different card. The order check
    /// runs on sibling storage keys: a hidden multiface face lives under a
    /// `"name [oracle]"` key, and its order entry lives there too, so a
    /// face-name check would misdetect ordered exports as unordered. Empty
    /// when `name` does not resolve to a face at all.
    fn bundled_lookup_names(&self, name: &str) -> Vec<String> {
        let resolved = match self.resolve_name(name) {
            Some(resolved) => resolved,
            None => return Vec::new(),
        };
        let face = match self.face_index.get(&resolved.key) {
            Some(face) => face,
            None => return Vec::new(),
        };
        let faces = self.faces_of_card(face);
        let ordered = face
            .scryfall_oracle_id
            .as_deref()
            .and_then(|oracle_id| self.oracle_id_index.get(oracle_id))
            .is_none_or(|keys| {
                keys.iter()
                    .all(|key| self.face_order_index.contains_key(key))
            });
        if ordered {
            // Every face, including a lone face, has recorded order: the
            // first one is the front face.
            return faces
                .into_iter()
                .next()
                .map(|front| front.name.clone())
                .into_iter()
                .collect();
        }
        // A listed name means the card printed under it. When that name's own
        // storage key holds a different card, the face only shares the name
        // (Emeritus of Woe's preparation spell is named Demonic Tutor), so the
        // listing is not about this card.
        faces
            .into_iter()
            .filter(|card| {
                self.face_index
                    .get(&card.name.to_lowercase())
                    .is_none_or(|named| named.scryfall_oracle_id == card.scryfall_oracle_id)
            })
            .map(|card| card.name.clone())
            .collect()
    }

    fn signals_for_single_face(&self, name: &str) -> BracketSignals {
        let key = self.lookup_key(name);
        // Query the bundled lists under the card's front-face spelling(s) so
        // supported short names ("One Ring") match the curated spelling
        // ("The One Ring") and back-face spellings ("Tergrid's Lantern")
        // match the curated front-face spelling ("Tergrid, God of Fright").
        // Names the database cannot resolve keep the submitted spelling: a
        // card from a set the export does not know yet can still be curated.
        let mut list_names = self.bundled_lookup_names(name);
        if list_names.is_empty() {
            list_names.push(name.to_string());
        }
        let mut axes: BTreeSet<BracketAxis> = BTreeSet::new();
        for list_name in &list_names {
            axes.extend(self.bracket_lists.signals_for(list_name).axes());
        }
        if !self.ignore_stamps {
            if let Some(card_signals) = self.bracket_signals_by_name.get(&key) {
                axes.extend(card_signals.axes());
            }
        }
        BracketSignals::from_axes(&axes)
    }

    /// Single authority for resolving any caller-supplied card name — including
    /// a multi-face composite name (`"Front // Back"`) — to a key in
    /// `face_index` / `cards`. Every name-keyed accessor on `CardDatabase`
    /// routes through here or through the [`Self::resolve_name`] it wraps; no
    /// caller may re-implement composite-name splitting.
    ///
    /// Resolution order is significant and must be preserved:
    /// 1. Exact (lowercased) match. This MUST precede the composite split so a
    ///    single-faced card whose printed name contains a separator
    ///    (`"SP//dr, Piloted by Peni"`, `"Summon: Choco/Mog"`) is not mistaken
    ///    for a composite name.
    /// 2. Alias fold (`build_name_alias_index`, then `register_alternate_names`).
    /// 3. Composite split (`split_composite_name`), taking the **front** face,
    ///    then retrying steps 1 and 2 against that front segment.
    ///
    /// Collapsing to the front face is correct for decklist *identity*
    /// resolution: a composite name denotes exactly one card. CR 709.2: although
    /// split cards have two castable halves, each split card is only one card,
    /// so a deck entry for `"Fire // Ice"` is one copy of that card, not two.
    /// It is deliberately lossy in the other direction — the back half is not
    /// reachable through this function, and CR 709.4a (each split card has two
    /// names, and an effect choosing a name must choose one half, not both)
    /// means name-choice effects must not be routed through this collapse.
    /// Callers that genuinely need per-face data for a composite name must
    /// split the name themselves and query each face, the way
    /// [`Self::bracket_signals_for`] does; do not widen `lookup_key` to return
    /// multiple keys. Such a caller must split with `split_composite_name` and
    /// apply the same exact-match-first guard, or it will disagree with
    /// `lookup_key` about what is a composite name — `bracket_signals_for` is
    /// the worked example.
    ///
    /// `data/card-data.json` stores each face under its own key and contains no
    /// composite `"A // B"` keys, so composite-name support rests entirely on
    /// the composite split in [`Self::resolve_name`] with no data-level
    /// backstop. The regression barrier is therefore the `get_face_by_name`
    /// tests in this module; any refactor of this function must keep them
    /// passing.
    ///
    /// `pub(crate)` so in-crate name-keyed code (notably deck validation, which
    /// keys copy counts and coverage buckets by resolved name) can reuse this
    /// one resolution instead of re-implementing the composite split with a
    /// different — and therefore wrong — ordering.
    pub(crate) fn lookup_key(&self, name: &str) -> String {
        self.resolve_name(name)
            .map_or_else(|| name.to_lowercase(), |resolved| resolved.key)
    }

    /// [`Self::lookup_key`]'s resolution, also reporting which step matched;
    /// `None` when no step did.
    fn resolve_name(&self, name: &str) -> Option<ResolvedName> {
        let lower = name.to_lowercase();
        if self.face_index.contains_key(&lower) || self.cards.contains_key(&lower) {
            return Some(ResolvedName {
                key: lower,
                matched: NameMatch::WholeName,
            });
        }
        if let Some(alias) = self.name_alias_index.get(&fold_card_name_key(name)) {
            return Some(ResolvedName {
                key: alias.clone(),
                matched: NameMatch::WholeName,
            });
        }
        if let Some((front, _)) = split_composite_name(&lower) {
            let front = front.trim();
            if self.face_index.contains_key(front) || self.cards.contains_key(front) {
                return Some(ResolvedName {
                    key: front.to_string(),
                    matched: NameMatch::CompositeFront,
                });
            }
            if let Some(alias) = self.name_alias_index.get(&fold_card_name_key(front)) {
                return Some(ResolvedName {
                    key: alias.clone(),
                    matched: NameMatch::CompositeFront,
                });
            }
        }
        None
    }

    /// The printed spelling of the card `name` resolves to, in the shape
    /// `name` has: a name that resolves whole yields that face's printed
    /// name, and a composite name whose segments name every face of one
    /// card, in face order, yields those faces' printed names joined with
    /// `" // "`. A name that resolves to a single face is never widened to a
    /// composite.
    ///
    /// `None` when `name` does not resolve, when a composite name's segments
    /// are not exactly its card's faces (a partner pair, a reversed or
    /// partial spelling), or when the printed spelling would not resolve back
    /// to the same key through [`Self::lookup_key`].
    pub fn canonical_name(&self, name: &str) -> Option<String> {
        let resolved = self.resolve_name(name)?;
        let face = self.face_index.get(&resolved.key)?;
        let printed = match resolved.matched {
            NameMatch::WholeName => face.name.clone(),
            NameMatch::CompositeFront => {
                let faces = self.faces_of_card(face);
                let segments = composite_name_segments(name);
                let names_every_face = segments.len() == faces.len()
                    && segments.iter().zip(&faces).all(|(segment, card_face)| {
                        self.get_face_by_name(segment)
                            .is_some_and(|named| named.name == card_face.name)
                    });
                if !names_every_face {
                    return None;
                }
                faces
                    .iter()
                    .map(|card_face| card_face.name.as_str())
                    .collect::<Vec<_>>()
                    .join(" // ")
            }
        };
        (self.lookup_key(&printed) == resolved.key).then_some(printed)
    }

    /// Other printed faces for display, in face order. CR 709.4c: both halves
    /// of a split card contribute types and abilities. Keep each face separate
    /// for reference: alternate characteristics don't apply in the pool for
    /// flip (CR 710.2), double-faced (CR 712.6a) or adventurer (CR 716.4) cards.
    ///
    /// The export can hold one printed face under two keys (Marang River Regent
    /// is also `marang river regent [<oracle id>]`), so faces are compared by
    /// value and each is listed once.
    pub fn other_faces_of_card<'a>(&'a self, face: &'a CardFace) -> Vec<&'a CardFace> {
        let mut others = self.faces_of_card(face);
        others.retain(|other| *other != face);
        others.dedup();
        others
    }

    /// The faces stored under `face`'s oracle id, in `oracle_id_index` order;
    /// just `face` when it has no oracle id or none of that id's keys is
    /// indexed.
    fn faces_of_card<'a>(&'a self, face: &'a CardFace) -> Vec<&'a CardFace> {
        let siblings: Vec<&CardFace> = face
            .scryfall_oracle_id
            .as_deref()
            .and_then(|oracle_id| self.oracle_id_index.get(oracle_id))
            .map(|keys| {
                keys.iter()
                    .filter_map(|key| self.face_index.get(key))
                    .collect()
            })
            .unwrap_or_default();
        if siblings.is_empty() {
            vec![face]
        } else {
            siblings
        }
    }
}

pub(crate) fn build_search_face_keys(
    face_index: &FaceIndex,
    face_order_index: &HashMap<String, usize>,
) -> Vec<String> {
    // Each face's sort key is read once, not once per comparison.
    let mut keyed: Vec<(&str, usize, &String)> = face_index
        .headers()
        .map(|(key, header)| {
            (
                header.scryfall_oracle_id.unwrap_or(""),
                face_order_index.get(key).copied().unwrap_or(usize::MAX),
                key,
            )
        })
        .collect();
    keyed.sort_unstable();
    keyed.into_iter().map(|(_, _, key)| key.clone()).collect()
}

/// CR 205.2b + CR 205.3g + CR 205.3h + CR 205.3i + CR 205.3j + CR 205.3k +
/// CR 205.3m + CR 205.3q + CR 308.1: subtype categories are disjoint — a
/// creature type (shared by Creature and Kindred, legacy Tribal, faces) never
/// appears on a non-creature face, while land/artifact/enchantment/spell/
/// planeswalker/battle subtypes belong to their own fixed CR lists. MTGJSON
/// flattens every face's subtypes into a single array, so a multi-type creature
/// or kindred face ("Land Creature — Forest Dryad", "Artifact Creature —
/// Equipment Construct", "Kindred Artifact — Wizard Vehicle") carries
/// non-creature subtypes alongside the genuine creature type. Collect candidate
/// subtypes from creature/kindred/tribal faces, then subtract both the
/// canonical non-creature subtype tables and every subtype observed on a
/// non-creature face (case-insensitively), preserving canonical casing.
///
/// CR 205.3e + CR 205.3m: a player may choose any existing creature type,
/// including one printed on no card face (Army, Servo) and one a playtest card
/// carries without a card type (Old Fogey's Dinosaur). The committed subtype
/// vocabulary names those, so its creature types are always included. Returns the
/// sorted, deduped vocabulary.
pub(crate) fn collect_creature_type_vocabulary<'a>(
    card_types: impl Iterator<Item = &'a CardType>,
) -> Vec<String> {
    let mut creature_candidates: HashSet<&str> = HashSet::new();
    let mut non_creature_subtypes_lower: HashSet<String> =
        crate::types::card_type::fixed_noncreature_subtypes()
            .map(str::to_ascii_lowercase)
            .collect();
    for card_type in card_types {
        let core_types = &card_type.core_types;
        let is_creature_face = core_types.contains(&CoreType::Creature)
            || core_types.contains(&CoreType::Kindred)
            || core_types.contains(&CoreType::Tribal);
        if is_creature_face {
            creature_candidates.extend(card_type.subtypes.iter().map(String::as_str));
        } else {
            non_creature_subtypes_lower.extend(
                card_type
                    .subtypes
                    .iter()
                    .map(|subtype| subtype.to_ascii_lowercase()),
            );
        }
    }
    creature_candidates
        .into_iter()
        .filter(|subtype| {
            is_valid_subtype_spelling(subtype)
                && !non_creature_subtypes_lower.contains(&subtype.to_ascii_lowercase())
        })
        .map(str::to_string)
        .chain(creature_subtypes().map(str::to_string))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(crate) fn build_name_alias_index<'a>(
    keys: impl Iterator<Item = &'a String>,
) -> HashMap<String, String> {
    let mut aliases: HashMap<String, Option<String>> = HashMap::new();
    for key in keys {
        let mut register_alias = |alias: String| {
            aliases
                .entry(alias)
                .and_modify(|existing| {
                    if existing.as_deref() != Some(key.as_str()) {
                        *existing = None;
                    }
                })
                .or_insert_with(|| Some(key.clone()));
        };

        let folded = fold_card_name_key(key);
        if folded != *key {
            register_alias(folded);
        }

        // Deck imports often drop the leading article ("Eleventh Doctor" vs
        // "The Eleventh Doctor"). Register the stripped form when unambiguous.
        if let Some(stripped) = key.strip_prefix("the ").filter(|s| !s.is_empty()) {
            register_alias(fold_card_name_key(stripped));
        }

        // Decks saved while the client's deck repair rewrote a bare `/` to
        // ` // ` carry a name like "Summon: Choco/Mog" as "Summon: Choco // Mog".
        // Register that spelling as an alias of the printed name; the composite
        // split would otherwise read it as a multi-face name.
        if !key.contains("//") {
            let segments: Vec<&str> = key
                .split('/')
                .map(str::trim)
                .filter(|segment| !segment.is_empty())
                .collect();
            if segments.len() > 1 {
                register_alias(fold_card_name_key(&segments.join(" // ")));
            }
        }
    }
    aliases
        .into_iter()
        .filter_map(|(alias, key)| key.map(|key| (alias, key)))
        .collect()
}

/// CR 201.6: a card printed with an alternate name has only its real name for deck
/// construction, so `(alternate name, card key)` pairs become further aliases of the card.
/// They rank last: a printed name or an existing alias keeps its card, and an alternate
/// name that two cards claim is dropped.
fn register_alternate_names(
    aliases: &mut HashMap<String, String>,
    face_index: &FaceIndex,
    alternate_names: Vec<(String, String)>,
) {
    let mut claims: HashMap<String, Option<String>> = HashMap::new();
    for (name, key) in alternate_names {
        let folded = fold_card_name_key(&name);
        if face_index.contains_key(&folded) || aliases.contains_key(&folded) {
            continue;
        }
        match claims.entry(folded) {
            Entry::Vacant(claim) => {
                claim.insert(Some(key));
            }
            Entry::Occupied(mut claim) => {
                if claim.get().as_deref() != Some(key.as_str()) {
                    claim.insert(None);
                }
            }
        }
    }
    aliases.extend(
        claims
            .into_iter()
            .filter_map(|(alias, key)| key.map(|key| (alias, key))),
    );
}

/// The face separator of a composite multi-face name: the first `//` (spaced
/// or glued) when the name contains one, otherwise the first single `/`.
/// Returns the text before and after it, untrimmed. A printed name can itself
/// contain either separator (`"SP//dr, Piloted by Peni"`, `"Summon: Choco/Mog"`),
/// so a caller must try the whole name as a key before splitting.
fn split_composite_name(name: &str) -> Option<(&str, &str)> {
    name.split_once("//").or_else(|| name.split_once('/'))
}

/// `name` split at every separator [`split_composite_name`] finds, each
/// segment trimmed.
fn composite_name_segments(name: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut rest = name;
    while let Some((head, tail)) = split_composite_name(rest) {
        segments.push(head.trim());
        rest = tail;
    }
    segments.push(rest.trim());
    segments
}

/// Which step of [`CardDatabase::resolve_name`] matched a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameMatch {
    /// The whole name, exactly or through `name_alias_index`.
    WholeName,
    /// Only the front segment of a composite name.
    CompositeFront,
}

struct ResolvedName {
    key: String,
    matched: NameMatch,
}

fn fold_card_name_key(name: &str) -> String {
    let mut folded = String::with_capacity(name.len());
    for ch in name.chars() {
        for lower in ch.to_lowercase() {
            match lower {
                'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => folded.push('a'),
                'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => folded.push('c'),
                'ď' | 'đ' => folded.push('d'),
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => folded.push('e'),
                'ĝ' | 'ğ' | 'ġ' | 'ģ' => folded.push('g'),
                'ĥ' | 'ħ' => folded.push('h'),
                'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => folded.push('i'),
                'ĵ' => folded.push('j'),
                'ķ' => folded.push('k'),
                'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => folded.push('l'),
                'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => folded.push('n'),
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ō' | 'ŏ' | 'ő' | 'ø' => folded.push('o'),
                'ŕ' | 'ŗ' | 'ř' => folded.push('r'),
                'ś' | 'ŝ' | 'ş' | 'š' => folded.push('s'),
                'ţ' | 'ť' | 'ŧ' => folded.push('t'),
                'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => {
                    folded.push('u')
                }
                'ŵ' => folded.push('w'),
                'ý' | 'ÿ' | 'ŷ' => folded.push('y'),
                'ź' | 'ż' | 'ž' => folded.push('z'),
                'æ' => folded.push_str("ae"),
                'œ' => folded.push_str("oe"),
                'þ' => folded.push_str("th"),
                'ð' => folded.push('d'),
                'ß' => folded.push_str("ss"),
                '’' | '‘' | '＇' => folded.push('\''),
                _ => folded.push(lower),
            }
        }
    }
    folded
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct CardExportEntry {
    #[serde(flatten)]
    face: CardFace,
    #[serde(default)]
    legalities: HashMap<String, String>,
    /// MTGJSON layout string for multi-face cards (e.g. "modal_dfc", "transform").
    #[serde(default)]
    layout: Option<String>,
    /// Original zero-based position of this face within MTGJSON's multi-face
    /// record. Optional so older card-data exports remain loadable.
    #[serde(default)]
    face_index: Option<usize>,
    /// Set codes the card has been printed in (from MTGJSON `printings`).
    #[serde(default)]
    printings: Vec<String>,
    /// Official WotC rulings; populated on the front face only for multi-face cards.
    #[serde(default)]
    rulings: Vec<Ruling>,
    /// Alternate names the card has been printed with (CR 201.6). Optional so older
    /// card-data exports remain loadable.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    alternate_names: BTreeSet<String>,
    /// Bracket-axis signals stamped by the export pipeline (Task 4). Cards
    /// exported before Task 4 will deserialize to all-false `BracketSignals::default()`.
    #[serde(default)]
    bracket_signals: BracketSignals,
}

/// An export record as the index builder consumes it.
struct ExportRecord {
    face: FaceSlot,
    legalities: HashMap<String, String>,
    layout: Option<String>,
    face_order: Option<usize>,
    printings: Vec<String>,
    rulings: Vec<Ruling>,
    alternate_names: BTreeSet<String>,
    bracket_signals: BracketSignals,
}

/// A card-data export that the lazy loader refused.
#[derive(Debug, thiserror::Error)]
pub enum CardDataLoadError {
    #[error("card data is not UTF-8: {0}")]
    NotUtf8(std::str::Utf8Error),
    #[error("card data is not a JSON object of card records: {0}")]
    NotAnObjectOfRecords(#[source] serde_json::Error),
    #[error("card-data record `{key}` does not deserialize: {source}")]
    Record {
        key: String,
        #[source]
        source: serde_json::Error,
    },
}

/// When the lazy loader deserializes each record in full.
#[derive(Clone, Copy)]
enum RecordValidation {
    /// Every record is deserialized once into `CardExportEntry` at load. A malformed record
    /// fails the load naming its key.
    AtLoad,
    /// Test fixtures only. Only the header and auxiliary fields are read at load.
    #[cfg(feature = "test-support")]
    OnFirstRead,
}

/// Every `(key, record)` of an export's top-level object, in document order, duplicates included.
struct ExportRecordsInDocumentOrder<'a>(Vec<(String, &'a serde_json::value::RawValue)>);

impl<'de> Deserialize<'de> for ExportRecordsInDocumentOrder<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Records;

        impl<'de> serde::de::Visitor<'de> for Records {
            type Value = ExportRecordsInDocumentOrder<'de>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON object of card records")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                // Every occurrence is visited, so a schema-invalid earlier duplicate fails as it
                // does in the eager loader, and the first malformed record in document order is
                // the one named.
                let mut records = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some(entry) =
                    map.next_entry::<String, &'de serde_json::value::RawValue>()?
                {
                    records.push(entry);
                }
                Ok(ExportRecordsInDocumentOrder(records))
            }
        }

        deserializer.deserialize_map(Records)
    }
}

/// The non-face fields of a card-data record; the first-read loader reads its face's
/// [`FaceHeader`] separately and skips the rest of the record.
#[cfg(feature = "test-support")]
#[derive(Deserialize)]
struct ExportRecordAux {
    #[serde(default)]
    legalities: HashMap<String, String>,
    #[serde(default)]
    layout: Option<String>,
    #[serde(default)]
    face_index: Option<usize>,
    #[serde(default)]
    printings: Vec<String>,
    #[serde(default)]
    rulings: Vec<Ruling>,
    #[serde(default)]
    alternate_names: BTreeSet<String>,
    #[serde(default)]
    bracket_signals: BracketSignals,
}

fn layout_kind_requires_multiple_faces(layout_kind: LayoutKind) -> bool {
    matches!(
        layout_kind,
        LayoutKind::Split
            | LayoutKind::Flip
            | LayoutKind::Transform
            | LayoutKind::Meld
            | LayoutKind::Adventure
            | LayoutKind::Modal
            | LayoutKind::Omen
            | LayoutKind::Prepare
    )
}

/// Exhaustive inverse of `map_layout_str`: runtime `LayoutKind` → the MTGJSON
/// layout string `from_export_entries` expects. `Single` has no string form
/// (single-face cards carry no layout discriminant). No wildcard arm, so a new
/// `LayoutKind` variant forces a compile error here until it is mapped.
fn layout_kind_to_str(kind: LayoutKind) -> Option<&'static str> {
    match kind {
        LayoutKind::Modal => Some("modal_dfc"),
        LayoutKind::Transform => Some("transform"),
        LayoutKind::Adventure => Some("adventure"),
        LayoutKind::Meld => Some("meld"),
        LayoutKind::Split => Some("split"),
        LayoutKind::Flip => Some("flip"),
        LayoutKind::Omen => Some("omen"),
        LayoutKind::Prepare => Some("prepare"),
        LayoutKind::Single => None,
    }
}

/// Convert MTGJSON layout string to runtime `LayoutKind`.
/// Returns `None` for single-face layouts since they don't need a layout discriminant.
fn map_layout_str(s: &str) -> Option<LayoutKind> {
    match s {
        "modal_dfc" => Some(LayoutKind::Modal),
        "transform" => Some(LayoutKind::Transform),
        "adventure" => Some(LayoutKind::Adventure),
        "meld" => Some(LayoutKind::Meld),
        // CR 702.127a: aftermath is found on split cards.
        "split" | "aftermath" => Some(LayoutKind::Split),
        "flip" => Some(LayoutKind::Flip),
        "omen" => Some(LayoutKind::Omen),
        // CR 702.xxx: Prepare (Strixhaven) — Adventure-family frame. Assign
        // when WotC publishes SOS CR update.
        "prepare" => Some(LayoutKind::Prepare),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind, Effect, ModalChoice,
        PlayerFilter, QuantityExpr, ReplacementDefinition, StaticDefinition, TargetChoiceTiming,
        TargetFilter, TriggerDefinition,
    };
    use crate::types::card_type::CardType;
    use crate::types::keywords::Keyword;
    use crate::types::mana::ManaCost;

    pub(super) fn test_face(name: &str) -> CardFace {
        CardFace {
            name: name.to_string(),
            mana_cost: ManaCost::NoCost,
            card_type: CardType::default(),
            power: None,
            toughness: None,
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: Vec::<Keyword>::new(),
            abilities: Vec::<AbilityDefinition>::new(),
            triggers: Vec::<TriggerDefinition>::new(),
            static_abilities: Vec::<StaticDefinition>::new(),
            replacements: Vec::<ReplacementDefinition>::new(),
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

    #[test]
    fn export_reader_matches_the_streaming_parse_on_the_committed_fixture() {
        use crate::database::integration_fixture;
        use crate::test_support::assert_same_database;

        let streamed = CardDatabase::from_export_entries(
            serde_json::from_reader(integration_fixture::reader().unwrap())
                .expect("streaming parse"),
        );
        let buffered = CardDatabase::from_export_reader(integration_fixture::reader().unwrap())
            .expect("buffered parse");
        assert_same_database(&streamed, &buffered);
    }

    #[test]
    fn lazy_and_cached_fixture_loads_are_observably_identical_to_the_eager_load() {
        use super::fixture_cache::{self, Key};
        use crate::database::integration_fixture;
        use crate::database::search::CardSearchQuery;
        use crate::test_support::{assert_same_database, load_fixture};

        let eager = CardDatabase::from_integration_fixture().unwrap();
        let lazy = load_fixture();
        let production =
            CardDatabase::from_export_bytes(integration_fixture::json().unwrap().into_bytes())
                .expect("the production loader accepts the fixture");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture-cache");
        let key = Key {
            fixture_hash: 1,
            binary_len: 2,
            binary_mtime_ns: 3,
        };
        fixture_cache::write(&path, key, &lazy).expect("the lazy load is cacheable");
        let cached = fixture_cache::read(&path, key).expect("the written cache is served");

        for db in [&lazy, &cached, &production] {
            for (key, slot) in &db.face_index.0 {
                let FaceSlot::Raw(raw) = slot else {
                    panic!("{key} was typed at load");
                };
                let face = eager.face_index.get(key).unwrap();
                assert_eq!(raw.header.view(), FaceHeaderView::of_face(face), "{key}");
            }
            assert_eq!(db.card_names(), eager.card_names());
            assert_eq!(db.typed_face_count(), 0);
        }

        let walk = |db: &CardDatabase| {
            let faces: std::collections::BTreeMap<String, serde_json::Value> = db
                .face_iter()
                .map(|(key, face)| (key.to_string(), serde_json::to_value(face).unwrap()))
                .collect();
            let scan: Vec<String> = db
                .face_iter_in_scan_order()
                .map(|(key, _)| key.to_string())
                .collect();
            let search = serde_json::to_value(db.search(&CardSearchQuery {
                limit: Some(usize::MAX),
                ..Default::default()
            }))
            .unwrap();
            let all: BTreeSet<String> = db.face_index.keys().cloned().collect();
            let subset: serde_json::Value =
                serde_json::from_str(&db.export_subset_json(&all)).unwrap();
            (
                faces,
                scan,
                db.valid_subtypes().clone(),
                {
                    let mut errors = db.export_integrity_errors();
                    errors.sort();
                    errors
                },
                search,
                subset,
            )
        };
        let expected = walk(&eager);
        for (label, db) in [
            ("first-read", &lazy),
            ("cached", &cached),
            ("production", &production),
        ] {
            assert_same_database(&eager, db);
            assert!(expected == walk(db), "{label}: whole walks differ");
        }
    }

    #[test]
    fn a_loaded_face_puts_its_spellbook_on_its_instructions() {
        use crate::database::integration_fixture;

        fn books<'a>(value: &'a serde_json::Value, out: &mut Vec<Option<&'a serde_json::Value>>) {
            match value {
                serde_json::Value::Object(fields) => {
                    if fields.get("type").and_then(|tag| tag.as_str()) == Some("DraftFromSpellbook")
                    {
                        out.push(fields.get("book"));
                    }
                    fields.values().for_each(|field| books(field, out));
                }
                serde_json::Value::Array(items) => items.iter().for_each(|item| books(item, out)),
                _ => {}
            }
        }

        let export = integration_fixture::json().unwrap();
        let mut in_export = Vec::new();
        let export_value = serde_json::from_str(&export).unwrap();
        books(&export_value, &mut in_export);
        assert!(!in_export.is_empty() && in_export.iter().all(Option::is_none));

        for db in [
            CardDatabase::from_integration_fixture().unwrap(),
            CardDatabase::from_export_bytes(export.into_bytes()).unwrap(),
        ] {
            let mut bound = 0;
            for (key, face) in db.face_iter() {
                let list = serde_json::json!(face.metadata.spellbook);
                let face = serde_json::to_value(face).unwrap();
                let mut found = Vec::new();
                books(&face, &mut found);
                assert!(found.iter().all(|book| *book == Some(&list)), "{key}");
                bound += found.len();
            }
            assert_eq!(bound, in_export.len());
        }
    }

    #[test]
    fn header_walks_type_no_face() {
        use crate::database::integration_fixture;

        let db = CardDatabase::from_export_bytes(integration_fixture::json().unwrap().into_bytes())
            .unwrap();
        let len = db.face_index.len();
        assert!(len > 1000, "the fixture loads {len} faces");
        assert_eq!(db.face_headers().count(), len);
        let scan_keys: Vec<&str> = db
            .face_headers_in_scan_order()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(scan_keys.len(), len);
        assert!(scan_keys.iter().eq(db.search_face_keys.iter()));
        let (_, bolt) = db
            .face_headers()
            .find(|(key, _)| *key == "lightning bolt")
            .expect("the fixture holds Lightning Bolt");
        assert_eq!(bolt.name, "Lightning Bolt");
        assert_eq!(
            bolt.oracle_text,
            Some("Lightning Bolt deals 3 damage to any target.")
        );
        assert!(db.card_names().len() > 1000);
        assert_eq!(db.typed_face_count(), 0);

        // Positive control: a typed walk does move the counter.
        assert_eq!(db.face_iter().count(), len);
        assert_eq!(db.typed_face_count(), len);
    }

    #[test]
    fn production_loader_keeps_the_input_allocation_as_its_text() {
        use crate::database::integration_fixture;

        let bytes = integration_fixture::json().unwrap().into_bytes();
        let input = bytes.as_ptr();
        let db = CardDatabase::from_export_bytes(bytes).unwrap();
        assert!(db.face_index.len() > 1000);
        let mut raw_faces = db.face_index.0.values().map(|slot| match slot {
            FaceSlot::Raw(raw) => raw,
            FaceSlot::Typed(face) => panic!("{} was typed at load", face.name),
        });
        let raw = raw_faces.next().expect("the fixture is not empty");
        assert!(std::ptr::eq(raw.text.as_ptr(), input));
        assert_eq!(raw_faces.count() + 1, db.face_index.len());
    }

    #[test]
    fn lazy_fixture_types_every_face() {
        use crate::test_support::load_fixture;

        let db = load_fixture();
        assert_eq!(db.face_index.typed_face_count(), 0);
        assert_eq!(db.face_iter().count(), db.face_index.len());
        assert_eq!(db.face_index.typed_face_count(), db.face_index.len());
    }

    #[test]
    #[should_panic(expected = "card-data record for `Words of Worship` does not deserialize")]
    fn lazy_load_defers_a_malformed_record_until_read_and_names_it() {
        let mut malformed = serde_json::to_value(test_face("Words of Worship")).unwrap();
        malformed["abilities"] =
            serde_json::json!([{"kind": "Spell", "effect": {"type": "Unknown"}}]);
        let export = serde_json::json!({
            "Lightning Bolt": serde_json::to_value(test_face("Lightning Bolt")).unwrap(),
            "Words of Worship": malformed,
        });
        let db =
            CardDatabase::from_export_reader_typing_faces_on_read(export.to_string().as_bytes())
                .expect("the skeleton loads");
        assert!(db.get_face_by_name("Lightning Bolt").is_some());
        db.get_face_by_name("Words of Worship");
    }

    #[test]
    fn card_names_equal_the_typed_face_walk_on_the_committed_fixture() {
        let db = crate::test_support::shared_card_db();
        let mut expected: Vec<String> = db.face_iter().map(|(_, face)| face.name.clone()).collect();
        expected.sort();
        expected.dedup();
        assert!(expected.len() < db.face_index.len());
        assert_eq!(db.card_names().to_vec(), expected);
    }

    #[test]
    fn card_names_are_built_once_per_database_and_shared() {
        let record = |name: &str| serde_json::to_value(test_face(name)).unwrap();
        let export = serde_json::json!({
            "Zephyr Drake": record("Zephyr Drake"),
            "Lightning Bolt": record("Lightning Bolt"),
            "Lightning Bolt Alias": record("Lightning Bolt"),
            "Ancestral Recall": record("Ancestral Recall"),
        })
        .to_string();
        let db = CardDatabase::from_export_bytes(export.clone().into_bytes()).unwrap();
        // Reach guard: the duplicate name is stored under two keys, so dedup runs.
        assert_eq!(db.face_index.len(), 4);

        let first = db.card_names();
        let second = db.card_names();
        assert!(
            Arc::ptr_eq(&first, &second),
            "the list is built once and shared"
        );
        assert_eq!(
            first.to_vec(),
            ["Ancestral Recall", "Lightning Bolt", "Zephyr Drake"]
        );

        // The cache belongs to the instance: another database built from the same bytes
        // builds its own equal list.
        let other = CardDatabase::from_export_bytes(export.into_bytes()).unwrap();
        let theirs = other.card_names();
        assert_eq!(theirs, first);
        assert!(!Arc::ptr_eq(&theirs, &first));
    }

    #[test]
    fn search_face_keys_order_by_oracle_id_then_face_order_then_key() {
        let rows: [(&str, Option<&str>, Option<usize>); 6] = [
            ("ancestral recall", None, None),
            ("black lotus", None, None),
            ("delver of secrets", Some("o-dv"), None),
            ("insectile aberration", Some("o-dv"), Some(1)),
            ("revival", Some("o-rr"), Some(0)),
            ("revenge", Some("o-rr"), Some(1)),
        ];
        let mut face_index = HashMap::new();
        let mut face_order_index = HashMap::new();
        for (key, oracle, order) in rows {
            let mut face = test_face(key);
            face.scryfall_oracle_id = oracle.map(str::to_string);
            face_index.insert(key.to_string(), face);
            if let Some(order) = order {
                face_order_index.insert(key.to_string(), order);
            }
        }
        assert_eq!(
            build_search_face_keys(&FaceIndex::from(face_index), &face_order_index),
            [
                "ancestral recall",
                "black lotus",
                "insectile aberration",
                "delver of secrets",
                "revival",
                "revenge",
            ]
        );
    }

    fn tie_record(name: &str, oracle_id: &str, face_order: Option<usize>) -> ExportRecord {
        let mut face = test_face(name);
        face.scryfall_oracle_id = Some(oracle_id.to_string());
        ExportRecord {
            face: FaceSlot::Typed(Box::new(face)),
            legalities: HashMap::new(),
            layout: None,
            face_order,
            printings: Vec::new(),
            rulings: Vec::new(),
            alternate_names: BTreeSet::new(),
            bracket_signals: BracketSignals::default(),
        }
    }

    /// The export can hold one printed face under two keys sharing an oracle id and
    /// face order (`marang river regent` and its hidden `[<oracle id>]` key).
    /// `oracle_id_index` order must be a function of `(face_order, key)`, never of
    /// the `HashMap`/input iteration order that feeds `from_export_records`.
    #[test]
    fn oracle_id_index_tie_breaks_same_face_order_keys_by_key_regardless_of_input_order() {
        let rows: [(&str, &str, Option<usize>); 5] = [
            ("alpha back", "Alpha Back", Some(1)),
            ("marang river regent", "Marang River Regent", Some(0)),
            (
                "marang river regent [o-tie]",
                "Marang River Regent",
                Some(0),
            ),
            ("zeta no order", "Zeta No Order", None),
            ("beta no order", "Beta No Order", None),
        ];
        let expected = [
            "marang river regent",
            "marang river regent [o-tie]",
            "alpha back",
            "beta no order",
            "zeta no order",
        ];
        let build = |order: [usize; 5]| -> Vec<String> {
            let records = order.into_iter().map(|i| {
                let (key, name, face_order) = rows[i];
                (key.to_string(), tie_record(name, "o-tie", face_order))
            });
            let db = CardDatabase::from_export_records(records);
            db.oracle_id_index
                .get("o-tie")
                .cloned()
                .expect("the tied oracle id is indexed")
        };
        assert_eq!(build([0, 1, 2, 3, 4]), expected);
        assert_eq!(build([4, 3, 2, 1, 0]), expected);
        assert_eq!(build([2, 0, 4, 1, 3]), expected);

        // Production entry point: `from_json_str` -> `from_export_entries` -> HashMap
        // iteration order. Repeated builds must all agree with the derived order.
        let json = export_json(&[
            ("alpha back", "Alpha Back", Some("o-tie"), Some(1)),
            (
                "marang river regent",
                "Marang River Regent",
                Some("o-tie"),
                Some(0),
            ),
            (
                "marang river regent [o-tie]",
                "Marang River Regent",
                Some("o-tie"),
                Some(0),
            ),
            ("zeta no order", "Zeta No Order", Some("o-tie"), None),
            ("beta no order", "Beta No Order", Some("o-tie"), None),
        ]);
        for _ in 0..8 {
            let db = CardDatabase::from_json_str(&json).unwrap();
            assert_eq!(db.oracle_id_index.get("o-tie").cloned().unwrap(), expected);
        }
    }

    /// CR 118.12a: the corpus-wide half of the unenforceable-gate authority.
    ///
    /// Both directions matter and neither is exercised by the shipped export
    /// today (the parser gate defers every such condition before it reaches
    /// here), so this is the only thing that proves the gate is not vacuous:
    /// the ACCEPT direction pins that a legitimate `UnlessPay` on a combat-taxed
    /// mode — Ghostly Prison, the card the whole enforcement-point axis exists
    /// to keep working — is not swept up, and the REJECT direction pins that the
    /// same leaf on a mode with no payment prompt fails the export.
    #[test]
    fn export_integrity_rejects_only_conditions_their_mode_can_never_satisfy() {
        use crate::types::ability::{StaticCondition, UnlessPayScaling};
        use crate::types::mana::ManaCost;
        use crate::types::statics::StaticMode;

        let pay_gate = || StaticCondition::UnlessPay {
            cost: ManaCost::NoCost,
            scaling: UnlessPayScaling::default(),
            defended: None,
        };
        let face_with = |name: &str, mode: StaticMode| {
            let mut face = test_face(name);
            let mut def = StaticDefinition::new(mode);
            def.condition = Some(pay_gate());
            face.static_abilities = vec![def];
            face
        };

        // ACCEPT: CR 508.1h — `WaitingFor::CombatTaxPayment` prompts the
        // attacking player at declaration, so the gate is satisfiable.
        let mut taxed = HashMap::new();
        taxed.insert(
            "ghostly prison".to_string(),
            face_with("Ghostly Prison", StaticMode::CantAttack),
        );
        let db =
            CardDatabase::from_json_str(&serde_json::to_string(&taxed).unwrap()).expect("parses");
        assert!(
            db.export_integrity_errors().is_empty(),
            "a payment gate on a combat-taxed mode is enforceable and must pass: {:?}",
            db.export_integrity_errors()
        );

        // REJECT: CR 509.1b — no prompt exists at block declaration against an
        // evasion static, so the layer pipeline hard-codes the leaf `false`.
        let mut untaxed = HashMap::new();
        untaxed.insert(
            "probe".to_string(),
            face_with("Untaxed Probe", StaticMode::CantBeBlocked),
        );
        let db =
            CardDatabase::from_json_str(&serde_json::to_string(&untaxed).unwrap()).expect("parses");
        let errors = db.export_integrity_errors();
        assert!(
            errors.iter().any(|e| e.contains("Untaxed Probe")),
            "a payment gate on a mode with no payment prompt must fail the export \
             no matter which parser route built it, got {errors:?}"
        );
    }

    /// CR 613.1f + CR 604.1 + CR 118.12a: a granted static ability is a static
    /// ability, so the unenforceable-gate backstop must reach the condition on
    /// the definition a `ContinuousModification::GrantStaticAbility` nests —
    /// and on the definition THAT one nests, transitively.
    ///
    /// Regression for the top-level-only view: the outer definition here is
    /// deliberately clean (no condition at all, and a mode that WOULD accept a
    /// payment gate), so the only thing that can fail the export is the inner
    /// definition's leaf. Before the walk existed this face shipped reported as
    /// fully supported while the inner `CantBeBlocked` gate was hard-coded
    /// `false` by the layer pipeline — the exact Awesome Presence shape, one
    /// level down.
    #[test]
    fn export_integrity_reaches_conditions_on_nested_granted_statics() {
        use crate::types::ability::{ContinuousModification, StaticCondition, UnlessPayScaling};
        use crate::types::mana::ManaCost;
        use crate::types::statics::StaticMode;

        let pay_gate = || StaticCondition::UnlessPay {
            cost: ManaCost::NoCost,
            scaling: UnlessPayScaling::default(),
            defended: None,
        };

        // Innermost: CR 509.1b — no block-declaration prompt exists, so this
        // leaf is the unofferable gate.
        let mut inner = StaticDefinition::new(StaticMode::CantBeBlocked);
        inner.condition = Some(pay_gate());

        // Middle: a granted static that is itself clean, proving the walk does
        // not stop at the first level of nesting.
        let mut middle = StaticDefinition::continuous();
        middle.modifications = vec![ContinuousModification::GrantStaticAbility {
            definition: Box::new(inner),
        }];

        // Outer/top-level: clean, and on `CantAttack`, whose CR 508.1h combat-tax
        // prompt makes a payment gate legitimately enforceable — so a top-level
        // -only check finds nothing to report on this face.
        let mut outer = StaticDefinition::new(StaticMode::CantAttack);
        outer.modifications = vec![ContinuousModification::GrantStaticAbility {
            definition: Box::new(middle),
        }];

        let mut faces = HashMap::new();
        let mut face = test_face("Nested Grant Probe");
        face.static_abilities = vec![outer];
        faces.insert("nested grant probe".to_string(), face);
        let db =
            CardDatabase::from_json_str(&serde_json::to_string(&faces).unwrap()).expect("parses");

        let errors = db.export_integrity_errors();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Nested Grant Probe") && e.contains("CantBeBlocked")),
            "an unofferable payment gate two levels inside GrantStaticAbility must fail \
             the export rather than leaving the card falsely supported, got {errors:?}"
        );

        // ACCEPT direction at depth: the same nesting with an enforceable inner
        // mode must still pass, so the recursion is not a blanket rejection of
        // every nested condition.
        let mut inner_ok = StaticDefinition::new(StaticMode::CantAttack);
        inner_ok.condition = Some(pay_gate());
        let mut outer_ok = StaticDefinition::continuous();
        outer_ok.modifications = vec![ContinuousModification::GrantStaticAbility {
            definition: Box::new(inner_ok),
        }];
        let mut ok_faces = HashMap::new();
        let mut ok_face = test_face("Nested Taxed Probe");
        ok_face.static_abilities = vec![outer_ok];
        ok_faces.insert("nested taxed probe".to_string(), ok_face);
        let ok_db = CardDatabase::from_json_str(&serde_json::to_string(&ok_faces).unwrap())
            .expect("parses");
        assert!(
            ok_db.export_integrity_errors().is_empty(),
            "a nested payment gate on a combat-taxed mode is enforceable and must pass: {:?}",
            ok_db.export_integrity_errors()
        );
    }

    /// CR 109.4 (Matt R2-F4): the corpus-wide export gate refuses a typed
    /// Continuous static gated on a `PlayerAttackedPlayer` with a
    /// resolution-scoped `ChosenPlayer` endpoint — bare or nested under
    /// `Not` — because the layer pipeline has no resolving ability to
    /// answer it. CR 109.4 + CR 115.1 (Matt R7-F2): the same refusal
    /// covers the target-relative endpoints (`TargetPlayer`/`TargetOpponent`).
    /// The same gate with bindable endpoints ships clean.
    /// Pre-fix the target-relative shapes pass the export.
    #[test]
    fn export_integrity_refuses_unanswerable_attack_gate() {
        use crate::types::ability::{ControllerRef, StaticCondition, StaticDefinition};

        let gate = |attacker: ControllerRef| StaticCondition::Not {
            condition: Box::new(StaticCondition::PlayerAttackedPlayer {
                attacker,
                defender: ControllerRef::You,
            }),
        };
        let face_with = |name: &str, condition: StaticCondition| {
            let mut face = test_face(name);
            let mut def = StaticDefinition::continuous();
            def.condition = Some(condition);
            face.static_abilities = vec![def];
            face
        };

        // REJECT: bare and nested-Not unanswerable gates fail the export no
        // matter which parser route built them.
        for (key, name, condition) in [
            (
                "chosen probe",
                "Chosen Probe",
                StaticCondition::PlayerAttackedPlayer {
                    attacker: ControllerRef::ChosenPlayer { index: 0 },
                    defender: ControllerRef::You,
                },
            ),
            (
                "nested chosen probe",
                "Nested Chosen Probe",
                gate(ControllerRef::ChosenPlayer { index: 0 }),
            ),
            (
                "target probe",
                "Target Probe",
                gate(ControllerRef::TargetPlayer),
            ),
            (
                "target opponent probe",
                "Target Opponent Probe",
                gate(ControllerRef::TargetOpponent),
            ),
        ] {
            let mut faces = HashMap::new();
            faces.insert(key.to_string(), face_with(name, condition));
            let db = CardDatabase::from_json_str(&serde_json::to_string(&faces).unwrap())
                .expect("parses");
            let errors = db.export_integrity_errors();
            assert!(
                errors.iter().any(|e| e.contains(name)),
                "an unanswerable attack gate must fail the export, got {errors:?}"
            );
        }

        // ACCEPT: the same gate with bindable endpoints ships clean.
        // `ActivePlayer` reads live game state with no ability context.
        let mut ok_faces = HashMap::new();
        ok_faces.insert(
            "bound probe".to_string(),
            face_with("Bound Probe", gate(ControllerRef::ActivePlayer)),
        );
        let ok_db = CardDatabase::from_json_str(&serde_json::to_string(&ok_faces).unwrap())
            .expect("parses");
        assert!(
            ok_db.export_integrity_errors().is_empty(),
            "a bindable attack gate must pass the export: {:?}",
            ok_db.export_integrity_errors()
        );
    }

    #[test]
    fn export_loaders_read_legacy_draw_replacements_and_preserve_current_metadata() {
        let gain_life = || {
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 5 },
                    player: TargetFilter::Controller,
                },
            )
        };
        let current = gain_life()
            .player_scope(PlayerFilter::All)
            .condition(AbilityCondition::IsYourTurn)
            .target_choice_timing(TargetChoiceTiming::Resolution)
            .sub_ability(gain_life())
            .with_else_ability(gain_life())
            .with_modal(
                ModalChoice {
                    min_choices: 1,
                    max_choices: 1,
                    mode_count: 1,
                    ..Default::default()
                },
                vec![gain_life()],
            );
        let mut face = test_face("Words of Worship");
        face.oracle_text = Some(
            "{1}: The next time you would draw a card this turn, you gain 5 life instead."
                .to_string(),
        );
        face.abilities.push(
            AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::CreateDrawReplacement {
                    replacement_effect: Box::new(current.clone()),
                },
            )
            .cost(AbilityCost::Mana {
                cost: ManaCost::generic(1),
            })
            .description(
                "{1}: The next time you would draw a card this turn, you gain 5 life instead."
                    .to_string(),
            ),
        );
        let mut export = serde_json::json!({ "words of worship": face });
        // Exact bare replacement payload witnessed in the original-base export.
        let legacy =
            serde_json::json!({"type": "GainLife", "amount": {"type": "Fixed", "value": 5}});
        for (payload, expected) in [
            (legacy, gain_life()),
            (serde_json::to_value(&current).unwrap(), current),
        ] {
            export["words of worship"]["abilities"][0]["effect"]["replacement_effect"] =
                payload.clone();
            let bytes = serde_json::to_vec(&export).unwrap();
            let json = std::str::from_utf8(&bytes).unwrap();
            for db in [
                CardDatabase::from_export_reader(bytes.as_slice())
                    .expect("reader reaches the replacement decoder"),
                CardDatabase::from_json_str(json)
                    .expect("string loader reaches the replacement decoder"),
            ] {
                let loaded = db
                    .get_face_by_name("Words of Worship")
                    .expect("populated face survives loading");
                assert_eq!(loaded.abilities.len(), 1);
                assert_eq!(loaded.abilities[0].kind, AbilityKind::Activated);
                let Effect::CreateDrawReplacement { replacement_effect } =
                    &*loaded.abilities[0].effect
                else {
                    panic!("expected replacement on loaded face")
                };
                assert_eq!(**replacement_effect, expected);
                assert!(matches!(
                    *replacement_effect.effect,
                    Effect::GainLife {
                        amount: QuantityExpr::Fixed { value: 5 },
                        ..
                    }
                ));
                assert_eq!(replacement_effect.player_scope, expected.player_scope);
                assert_eq!(
                    replacement_effect.mode_abilities.len(),
                    expected.mode_abilities.len()
                );
                let names = ["Words of Worship".to_string()].into_iter().collect();
                let emitted: serde_json::Value =
                    serde_json::from_str(&db.export_subset_json(&names)).unwrap();
                let replacement =
                    &emitted["words of worship"]["abilities"][0]["effect"]["replacement_effect"];
                assert_eq!(replacement["kind"], "Spell");
                assert_eq!(replacement["effect"]["amount"]["value"], 5);
                assert!(replacement.get("type").is_none());
                assert_eq!(*replacement, serde_json::to_value(&expected).unwrap());
            }
            let mut malformed = export.clone();
            malformed["words of worship"]["abilities"][0]["effect"]["replacement_effect"] =
                if payload.get("type").is_some() {
                    serde_json::json!({"type": "GainLife", "amount": {"type": "Fixed"}})
                } else {
                    serde_json::json!({"kind": "Spell", "effect": {"type": "Unknown"}})
                };
            let bad_bytes = serde_json::to_vec(&malformed).unwrap();
            assert!(CardDatabase::from_export_reader(bad_bytes.as_slice()).is_err());
            assert!(CardDatabase::from_json_str(std::str::from_utf8(&bad_bytes).unwrap()).is_err());
        }
    }

    #[test]
    fn from_json_str_parses_legacy_face_map_without_legalities() {
        let mut map = HashMap::new();
        map.insert("test card".to_string(), test_face("Test Card"));
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();
        assert!(db.get_face_by_name("Test Card").is_some());
        assert!(db.get_legalities("Test Card").is_none());
    }

    #[test]
    fn from_json_str_parses_extended_export_with_legalities() {
        let mut map = serde_json::Map::new();
        map.insert(
            "test card".to_string(),
            serde_json::json!({
                "name": "Test Card",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": [], "subtypes": [] },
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
                "scryfall_oracle_id": null,
                "legalities": {
                    "standard": "Legal",
                    "premodern": "Banned",
                    "commander": "not_legal"
                }
            }),
        );

        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.legality_status("Test Card", LegalityFormat::Standard),
            Some(LegalityStatus::Legal)
        );
        assert_eq!(
            db.legality_status("Test Card", LegalityFormat::Commander),
            Some(LegalityStatus::NotLegal)
        );
        assert_eq!(
            db.legality_status("Test Card", LegalityFormat::Premodern),
            Some(LegalityStatus::Banned)
        );
    }

    #[test]
    fn from_json_str_roundtrips_premodern_legalities_without_set_inference() {
        let mut map = serde_json::Map::new();
        map.insert(
            "lightning bolt".to_string(),
            serde_json::json!({
                "name": "Lightning Bolt",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": [], "subtypes": [] },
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
                "scryfall_oracle_id": null,
                "legalities": {
                    "premodern": "Legal"
                }
            }),
        );
        map.insert(
            "channel".to_string(),
            serde_json::json!({
                "name": "Channel",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": [], "subtypes": [] },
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
                "scryfall_oracle_id": null,
                "legalities": {
                    "premodern": "Banned"
                }
            }),
        );

        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.legality_status("Lightning Bolt", LegalityFormat::Premodern),
            Some(LegalityStatus::Legal)
        );
        assert_eq!(
            db.legality_status("Channel", LegalityFormat::Premodern),
            Some(LegalityStatus::Banned)
        );
    }

    #[test]
    fn name_lookup_accepts_unaccented_aliases() {
        let mut map = HashMap::new();
        map.insert("séance board".to_string(), test_face("Séance Board"));
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Seance Board")
                .map(|face| face.name.as_str()),
            Some("Séance Board")
        );
    }

    #[test]
    fn name_aliases_skip_ambiguous_folds() {
        let mut map = HashMap::new();
        map.insert("café".to_string(), test_face("Café"));
        map.insert("cafe".to_string(), test_face("Cafe"));
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Cafe").map(|face| face.name.as_str()),
            Some("Cafe")
        );
    }

    /// An export holding `(key, printed name, alternate names)` records.
    fn alternate_names_export(cards: &[(&str, &str, &[&str])]) -> String {
        let records = cards.iter().map(|(key, name, alternate_names)| {
            let mut record = serde_json::to_value(test_face(name)).unwrap();
            record["alternate_names"] = serde_json::json!(alternate_names);
            (key.to_string(), record)
        });
        serde_json::Value::Object(records.collect()).to_string()
    }

    /// The printed name `name` resolves to, which every loader must agree on.
    fn resolves_to(json: &str, name: &str) -> Option<String> {
        let [eager, lazy, fixture] = [
            CardDatabase::from_json_str(json).unwrap(),
            CardDatabase::from_export_bytes(json.into()).unwrap(),
            CardDatabase::from_export_text_typing_faces_on_read(json.to_string()).unwrap(),
        ]
        .map(|db| db.get_face_by_name(name).map(|face| face.name.clone()));
        assert_eq!(eager, lazy, "{name}");
        assert_eq!(eager, fixture, "{name}");
        eager
    }

    /// CR 201.6: Balin's Tomb is Ancient Tomb for deck construction.
    #[test]
    fn alternate_name_resolves_to_the_real_card() {
        let json = alternate_names_export(&[("ancient tomb", "Ancient Tomb", &["Balin's Tomb"])]);
        for spelling in ["Balin's Tomb", "balin's tomb", "Balin\u{2019}s Tomb"] {
            assert_eq!(
                resolves_to(&json, spelling).as_deref(),
                Some("Ancient Tomb"),
                "{spelling}"
            );
        }
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(
            db.canonical_name("Balin's Tomb").as_deref(),
            Some("Ancient Tomb")
        );
    }

    #[test]
    fn every_alternate_name_of_one_card_resolves() {
        let json = alternate_names_export(&[(
            "command tower",
            "Command Tower",
            &["The Spire", "Croft Manor"],
        )]);
        for name in ["The Spire", "Croft Manor", "Command Tower"] {
            assert_eq!(
                resolves_to(&json, name).as_deref(),
                Some("Command Tower"),
                "{name}"
            );
        }
    }

    /// Synthetic: no printed alternate name collides with another card today.
    #[test]
    fn alternate_name_never_beats_a_real_name_or_existing_alias() {
        let json = alternate_names_export(&[
            ("first", "First", &["Second", "Third", "Fourth", "Own Name"]),
            ("second", "Second", &[]),
            ("the third", "The Third", &[]),
            ("fóurth", "Fóurth", &[]),
        ]);
        for (name, printed) in [
            ("Second", "Second"),
            ("Third", "The Third"),
            ("Fourth", "Fóurth"),
            ("Own Name", "First"),
        ] {
            assert_eq!(resolves_to(&json, name).as_deref(), Some(printed), "{name}");
        }
        // Found only by folding, where the alternate name could answer for the real one.
        assert_ne!(resolves_to(&json, "Sécond").as_deref(), Some("First"));
    }

    /// Synthetic: no printed alternate name is shared by two cards today.
    #[test]
    fn alternate_name_claimed_by_two_cards_is_dropped() {
        let json = alternate_names_export(&[
            ("first", "First", &["Shared", "Mine"]),
            ("second", "Second", &["Shared"]),
        ]);
        assert_eq!(resolves_to(&json, "Shared"), None);
        assert_eq!(resolves_to(&json, "Mine").as_deref(), Some("First"));
    }

    /// A meld back is also stored under a hidden key. That copy is the same card, so
    /// it must not make the name look claimed twice.
    #[test]
    fn a_hidden_copy_of_a_face_does_not_claim_its_alternate_name() {
        let json = alternate_names_export(&[
            ("back", "Back", &["Other Back"]),
            ("back [o-1]", "Back", &["Other Back"]),
        ]);
        assert_eq!(resolves_to(&json, "Other Back").as_deref(), Some("Back"));
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(db.lookup_key("Other Back"), "back");
    }

    /// MTGJSON gives each side of a two-sided card its own alternate name.
    #[test]
    fn both_halves_of_an_alternate_two_sided_name_resolve() {
        let mut export: serde_json::Value = serde_json::from_str(&alternate_names_export(&[
            (
                "search for azcanta",
                "Search for Azcanta",
                &["Heart of the Explorer"],
            ),
            (
                "azcanta, the sunken ruin",
                "Azcanta, the Sunken Ruin",
                &["The Lost Valley"],
            ),
        ]))
        .unwrap();
        for (order, key) in ["search for azcanta", "azcanta, the sunken ruin"]
            .into_iter()
            .enumerate()
        {
            export[key]["scryfall_oracle_id"] = serde_json::json!("o-azcanta");
            export[key]["face_index"] = serde_json::json!(order);
        }
        let db = CardDatabase::from_json_str(&export.to_string()).unwrap();
        assert_eq!(
            db.canonical_name("Heart of the Explorer // The Lost Valley")
                .as_deref(),
            Some("Search for Azcanta // Azcanta, the Sunken Ruin")
        );
        assert_eq!(
            db.canonical_name("The Lost Valley").as_deref(),
            Some("Azcanta, the Sunken Ruin")
        );
    }

    #[test]
    fn export_without_alternate_names_still_loads() {
        let json = serde_json::json!({ "ancient tomb": test_face("Ancient Tomb") }).to_string();
        assert!(!json.contains("alternate_names"));
        assert_eq!(
            resolves_to(&json, "Ancient Tomb").as_deref(),
            Some("Ancient Tomb")
        );
        assert_eq!(resolves_to(&json, "Balin's Tomb"), None);
    }

    #[test]
    fn combined_face_name_lookup_resolves_front_face() {
        let mut map = HashMap::new();
        map.insert(
            "brigid, clachan's heart".to_string(),
            test_face("Brigid, Clachan's Heart"),
        );
        map.insert(
            "brigid, doun's mind".to_string(),
            test_face("Brigid, Doun's Mind"),
        );
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Brigid, Clachan's Heart // Brigid, Doun's Mind")
                .map(|face| face.name.as_str()),
            Some("Brigid, Clachan's Heart")
        );
    }

    #[test]
    fn single_face_name_containing_double_slash_resolves_to_itself() {
        // "SP//dr, Piloted by Peni" is a single-faced card whose printed name
        // literally contains "//". lookup_key must match the exact name before
        // falling back to its "//"-split, so the card is not mistaken for a
        // "front // back" combined name (issue #4790).
        let mut map = HashMap::new();
        map.insert(
            "sp//dr, piloted by peni".to_string(),
            test_face("SP//dr, Piloted by Peni"),
        );
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("SP//dr, Piloted by Peni")
                .map(|face| face.name.as_str()),
            Some("SP//dr, Piloted by Peni")
        );
    }

    #[test]
    fn glued_combined_face_name_resolves_front_face() {
        // A hand-typed glued combined name ("Front//Back", no spaces) resolves to
        // the front face via lookup_key's bare-"//" split, identically to the
        // canonical spaced form — so a deck listing a DFC either way still loads.
        let mut map = HashMap::new();
        map.insert("peter parker".to_string(), test_face("Peter Parker"));
        map.insert(
            "the amazing spider-man".to_string(),
            test_face("The Amazing Spider-Man"),
        );
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Peter Parker//The Amazing Spider-Man")
                .map(|face| face.name.as_str()),
            Some("Peter Parker")
        );
        assert_eq!(
            db.get_face_by_name("Peter Parker // The Amazing Spider-Man")
                .map(|face| face.name.as_str()),
            Some("Peter Parker")
        );
    }

    #[test]
    fn name_lookup_resolves_card_names_without_leading_the() {
        let mut map = serde_json::Map::new();
        map.insert(
            "the eleventh doctor".to_string(),
            serde_json::json!({
                "name": "The Eleventh Doctor",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Time Lord", "Doctor"] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "color_override": null, "scryfall_oracle_id": null, "legalities": {}
            }),
        );
        map.insert(
            "the séance doctor".to_string(),
            serde_json::json!({
                "name": "The Séance Doctor",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["Time Lord", "Doctor"] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "non_ability_text": null, "flavor_name": null,
                "keywords": [], "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "color_override": null, "scryfall_oracle_id": null, "legalities": {}
            }),
        );
        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Eleventh Doctor")
                .map(|face| face.name.as_str()),
            Some("The Eleventh Doctor")
        );
        assert_eq!(
            db.get_face_by_name("Seance Doctor")
                .map(|face| face.name.as_str()),
            Some("The Séance Doctor")
        );
    }

    #[test]
    fn combined_face_name_lookup_resolves_unaccented_front_alias() {
        let mut map = HashMap::new();
        map.insert("séance board".to_string(), test_face("Séance Board"));
        map.insert("planchette".to_string(), test_face("Planchette"));
        let json = serde_json::to_string(&map).unwrap();

        let db = CardDatabase::from_json_str(&json).unwrap();

        assert_eq!(
            db.get_face_by_name("Seance Board // Planchette")
                .map(|face| face.name.as_str()),
            Some("Séance Board")
        );
    }

    #[test]
    fn bracket_signals_lookup_returns_default_when_no_lists_loaded() {
        let db = CardDatabase::default();
        let sig = db.bracket_signals_for("Demonic Tutor");
        assert!(
            sig.is_clean(),
            "default DB has no bracket lists → all signals false"
        );
    }

    #[test]
    fn bracket_signals_lookup_uses_loaded_lists() {
        use crate::database::bracket_lists::{BracketCardClass, BracketLists};
        let lists = BracketLists::from_pairs(
            "t",
            &[(BracketCardClass::EfficientTutors, &["Demonic Tutor"])],
        );
        let db = CardDatabase::default().with_bracket_lists(lists);
        let sig = db.bracket_signals_for("Demonic Tutor");
        assert!(sig.axes().contains(&BracketAxis::EfficientTutors));
    }

    #[test]
    fn curated_game_changer_is_unioned_with_a_false_export_signal() {
        use crate::database::bracket_lists::{BracketCardClass, BracketLists};

        let json = r#"{
            "newly curated card": {
                "name": "Newly Curated Card",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Artifact"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let lists = BracketLists::from_pairs(
            "t",
            &[(BracketCardClass::GameChangers, &["Newly Curated Card"])],
        );
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(lists);

        assert!(db
            .bracket_signals_for("Newly Curated Card")
            .axes()
            .contains(&BracketAxis::GameChangers));
    }

    #[test]
    fn bracket_signals_for_partner_pair_aggregates_face_signals() {
        use crate::database::bracket_lists::BracketLists;
        // Build a database where only the front face is in the export map,
        // marked as a game changer. The back face (Alena) has no signals.
        let json = r#"{
            "halana, kessig ranger": {
                "name": "Halana, Kessig Ranger",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            },
            "alena, trapper founder": {
                "name": "Alena, Trapper Founder",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());

        // Single-face lookup still works.
        assert!(db
            .bracket_signals_for("Halana, Kessig Ranger")
            .axes()
            .contains(&BracketAxis::GameChangers));

        // Partner-pair combined name must aggregate across both faces.
        let sig = db.bracket_signals_for("Halana, Kessig Ranger // Alena, Trapper Founder");
        assert!(
            sig.axes().contains(&BracketAxis::GameChangers),
            "partner-pair name must resolve to either face's signals"
        );
    }

    #[test]
    fn export_database_names_the_bundled_list_revision_and_backfills_fieldless_exports() {
        use crate::database::bracket_lists::BracketLists;
        // Rhystic Study is on the tracked Game Changers list. In an export
        // that predates the Permanent Fast Mana field, its clean stamp is
        // absence of data, so the bundled lists backfill it; once any record
        // stamps the field, the export's stamps are the authority again.
        let fieldless = r#"{
            "rhystic study": {
                "name": "Rhystic Study",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Enchantment"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let stamped = fieldless.replace(
            "\"efficient_tutor\": false",
            "\"efficient_tutor\": false, \"permanent_fast_mana\": true",
        );

        let tracked = BracketLists::from_json_path(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/bracket_lists.json"),
        )
        .expect("tracked bracket list data must parse");
        assert!(
            tracked.signals_for("Rhystic Study").game_changer,
            "the backfill below proves nothing unless the tracked list curates this card"
        );
        let bundled = BracketLists::bundled_revision();
        assert!(!bundled.version.is_empty());

        let backfilled = CardDatabase::from_json_str(fieldless).unwrap();
        assert_eq!(backfilled.bracket_lists_version(), bundled.version);
        assert!(
            backfilled.bracket_signals_for("Rhystic Study").game_changer,
            "a field-less export backfills curated signals from the bundled lists"
        );

        let current = CardDatabase::from_json_str(&stamped).unwrap();
        assert_eq!(current.bracket_lists_version(), bundled.version);
        let stamped_signals = current.bracket_signals_for("Rhystic Study");
        assert!(
            !stamped_signals.game_changer && stamped_signals.permanent_fast_mana,
            "an export that stamps the field reads its stamps alone"
        );
    }

    #[test]
    fn bracket_signals_for_partner_pair_picks_up_back_face_only_signal() {
        use crate::database::bracket_lists::BracketLists;
        // Regression: lookup_key("A // B") collapses to the front face's key,
        // so a back-face-only signal must be picked up by the pre-split
        // aggregation, not the single-face fast path. Explicit empty lists:
        // the synthetic export carries no curated world of its own.
        let json = r#"{
            "halana, kessig ranger": {
                "name": "Halana, Kessig Ranger",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            },
            "alena, trapper founder": {
                "name": "Alena, Trapper Founder",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());
        let sig = db.bracket_signals_for("Halana, Kessig Ranger // Alena, Trapper Founder");
        assert!(
            sig.axes().contains(&BracketAxis::GameChangers),
            "back-face partner signal must survive lookup_key's front-face collapse"
        );
    }

    #[test]
    fn bracket_signals_for_glued_combined_name_picks_up_back_face_signal() {
        use crate::database::bracket_lists::BracketLists;
        // Regression: the pre-split accepted only the spaced " // " form, so a
        // hand-typed glued composite name ("Front//Back") fell through to the
        // single-face fast path, where lookup_key collapses it to the front
        // face — silently dropping a back-face Game Changer signal from
        // Commander bracket classification. The split must accept every
        // composite form lookup_key resolves. Explicit empty lists: the
        // synthetic export carries no curated world of its own.
        let json = r#"{
            "halana, kessig ranger": {
                "name": "Halana, Kessig Ranger",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            },
            "alena, trapper founder": {
                "name": "Alena, Trapper Founder",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());
        assert!(
            db.bracket_signals_for("Halana, Kessig Ranger//Alena, Trapper Founder")
                .axes()
                .contains(&BracketAxis::GameChangers),
            "glued composite name must aggregate both faces, like the spaced form"
        );
    }

    #[test]
    fn bracket_signals_for_single_face_name_containing_double_slash_is_not_split() {
        use crate::database::bracket_lists::BracketLists;
        // The false-positive guard (issue #4790) applied to bracket signals:
        // "SP//dr, Piloted by Peni" is ONE indexed card whose printed name
        // contains "//". Splitting it would look up two nonexistent faces and
        // report all-false, losing its real signal. Explicit empty lists: the
        // synthetic export carries no curated world of its own.
        let json = r#"{
            "sp//dr, piloted by peni": {
                "name": "SP//dr, Piloted by Peni",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());
        assert!(
            db.bracket_signals_for("SP//dr, Piloted by Peni")
                .axes()
                .contains(&BracketAxis::GameChangers),
            "an indexed whole name containing // must not be split into faces"
        );
    }

    #[test]
    fn bracket_signals_for_glued_single_face_name_known_only_to_bracket_lists_is_not_split() {
        use crate::database::bracket_lists::BracketLists;
        // Glued-form twin of the spaced-form fallback test below, for the
        // false-positive guard: "SP//dr, Piloted by Peni" is ONE printed card
        // whose name contains "//", and here it is known only to the curated
        // lists (empty export map). The whole-name guard must consult
        // `bracket_lists` too, or the name is split into two nonexistent faces
        // and its real mass-land-denial signal is lost.
        let lists = BracketLists::from_json_str(
            r#"{
                "version":"t",
                "lists": {
                    "mass_land_sweepers": {
                        "source": {
                            "url":"test",
                            "published":"2026-09-12",
                            "retrieved":"2026-09-12"
                        },
                        "names":["SP//dr, Piloted by Peni"]
                    }
                }
            }"#,
        )
        .unwrap();
        let db = CardDatabase::default().with_bracket_lists(lists);
        assert!(
            db.bracket_signals_for("SP//dr, Piloted by Peni")
                .axes()
                .contains(&BracketAxis::MassLandDenial),
            "a lists-only whole name containing // must not be split into faces"
        );
    }

    #[test]
    fn bracket_signals_for_partner_pair_falls_back_to_bracket_lists_when_not_in_export() {
        use crate::database::bracket_lists::BracketLists;
        // No export entries — bracket_lists is the source of truth.
        let lists = BracketLists::from_json_str(
            r#"{
                "version":"t",
                "lists": {
                    "efficient_tutors": {
                        "source": {
                            "url":"test",
                            "published":"2026-09-12",
                            "retrieved":"2026-09-12"
                        },
                        "names":["Halana, Kessig Ranger"]
                    }
                }
            }"#,
        )
        .unwrap();
        let db = CardDatabase::default().with_bracket_lists(lists);
        let sig = db.bracket_signals_for("Halana, Kessig Ranger // Alena, Trapper Founder");
        assert!(
            sig.axes().contains(&BracketAxis::EfficientTutors),
            "falls back to bracket_lists for partner pair when export map is empty"
        );
    }

    #[test]
    fn creature_type_vocabulary_unions_subtypes_across_creature_faces() {
        // CR 205.3m: vocabulary must include subtypes from every creature
        // face. The subtypes are made up, so only the faces can supply them
        // and not the committed vocabulary.
        // Non-creature faces (Lightning Bolt) must not contribute.
        let mut map = serde_json::Map::new();
        for (key, name, types, subs) in [
            ("testling", "Testling", &["Creature"][..], &["Testling"][..]),
            (
                "walking testgolem",
                "Walking Testgolem",
                &["Artifact", "Creature"][..],
                &["Testgolem"][..],
            ),
            (
                "grizzly bears",
                "Grizzly Bears",
                &["Creature"][..],
                &["Testbear"][..],
            ),
            (
                "lightning bolt",
                "Lightning Bolt",
                &["Instant"][..],
                &[][..],
            ),
            // Duplicate subtype across faces must dedupe.
            (
                "polar bears",
                "Polar Bears",
                &["Creature"][..],
                &["Testbear"][..],
            ),
        ] {
            map.insert(
                key.to_string(),
                serde_json::json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": [],
                        "core_types": types,
                        "subtypes": subs,
                    },
                    "power": null, "toughness": null, "loyalty": null, "defense": null,
                    "oracle_text": null, "abilities": [], "triggers": [],
                    "static_abilities": [], "replacements": [], "keywords": [],
                }),
            );
        }
        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();
        let vocab = db.creature_type_vocabulary();

        assert!(
            vocab.iter().any(|i| i == "Testling"),
            "Testling must appear (creature face)"
        );
        assert!(
            vocab.iter().any(|i| i == "Testgolem"),
            "Testgolem must appear (multi-core-type creature)"
        );
        assert!(vocab.iter().any(|i| i == "Testbear"));
        // Sorted.
        let mut sorted = vocab.to_vec();
        sorted.sort();
        assert_eq!(vocab.to_vec(), sorted, "vocabulary must be sorted");
        // Deduped: "Testbear" appears on two faces but only once in the vocab.
        let bear_count = vocab.iter().filter(|s| *s == "Testbear").count();
        assert_eq!(bear_count, 1, "duplicate subtypes must dedupe");
    }

    #[test]
    fn creature_type_vocabulary_includes_kindred_and_tribal_only_faces() {
        // CR 205.3m + CR 308.1: kindred (and legacy tribal) cards share the
        // creature subtype list. A face whose only qualifying core type is
        // Kindred or Tribal (e.g. "Tribal Enchantment — Faerie", "Kindred
        // Sorcery — Elf") must still contribute its subtype to the vocabulary,
        // even though no Creature core type is present. The subtypes are made up,
        // so the committed vocabulary cannot supply them.
        let mut map = serde_json::Map::new();
        // Legacy Tribal-only face (Bitterblossom-shaped: Tribal Enchantment — Faerie).
        map.insert(
            "fae enchantment".to_string(),
            serde_json::json!({
                "name": "Fae Enchantment",
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": [],
                    "core_types": ["Tribal", "Enchantment"],
                    "subtypes": ["Testfaerie"],
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
            }),
        );
        // Kindred-only face (current-rules shape: Kindred Sorcery — Elf).
        map.insert(
            "elf rite".to_string(),
            serde_json::json!({
                "name": "Elf Rite",
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": [],
                    "core_types": ["Kindred", "Sorcery"],
                    "subtypes": ["Testelf"],
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
            }),
        );
        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();
        let vocab = db.creature_type_vocabulary();
        assert!(
            vocab.iter().any(|i| i == "Testfaerie"),
            "Testfaerie must appear from a Tribal-only face (no Creature core type)"
        );
        assert!(
            vocab.iter().any(|i| i == "Testelf"),
            "Testelf must appear from a Kindred-only face (no Creature core type)"
        );
    }

    #[test]
    fn creature_type_vocabulary_excludes_non_creature_subtypes_on_mixed_faces() {
        // CR 205.2b/205.3: subtype categories are disjoint. The hard case is a
        // MULTI-type creature face whose flat MTGJSON subtypes array mixes a
        // creature type with a non-creature one: "Land Creature — Forest Dryad"
        // (Forest is a land type) and "Artifact Creature — Equipment Construct"
        // (Equipment is an artifact type). Because those non-creature types also
        // appear on pure non-creature faces (basic Forest, an Equipment
        // artifact), the corpus subtraction must drop them and keep only the
        // genuine creature types, here made up (Testdryad, Testconstruct) so the
        // committed vocabulary cannot supply them. Gating on the *face*'s core
        // type alone (the pre-fix behavior) leaks Forest/Equipment into the
        // creature vocabulary and corrupts Changeling / Coat of Arms / Morophon.
        let mut map = serde_json::Map::new();
        for (key, name, types, subs) in [
            (
                "dryad arbor",
                "Dryad Arbor",
                &["Land", "Creature"][..],
                &["Forest", "Testdryad"][..],
            ),
            ("forest", "Forest", &["Land"][..], &["Forest"][..]),
            (
                "equip construct",
                "Walking Toolbox",
                &["Artifact", "Creature"][..],
                &["Equipment", "Testconstruct"][..],
            ),
            (
                "swiftfoot boots",
                "Swiftfoot Boots",
                &["Artifact"][..],
                &["Equipment"][..],
            ),
        ] {
            map.insert(
                key.to_string(),
                serde_json::json!({
                    "name": name,
                    "mana_cost": { "type": "NoCost" },
                    "card_type": {
                        "supertypes": [],
                        "core_types": types,
                        "subtypes": subs,
                    },
                    "power": null, "toughness": null, "loyalty": null, "defense": null,
                    "oracle_text": null, "abilities": [], "triggers": [],
                    "static_abilities": [], "replacements": [], "keywords": [],
                }),
            );
        }
        let json = serde_json::Value::Object(map).to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();
        let vocab = db.creature_type_vocabulary();
        assert!(
            vocab.iter().any(|i| i == "Testdryad"),
            "Testdryad is a creature type and must survive, got {vocab:?}"
        );
        assert!(
            vocab.iter().any(|i| i == "Testconstruct"),
            "Testconstruct is a creature type and must survive, got {vocab:?}"
        );
        assert!(
            !vocab.iter().any(|i| i == "Forest"),
            "Forest is a land type (appears on a pure Land face) — must not leak, got {vocab:?}"
        );
        assert!(
            !vocab.iter().any(|i| i == "Equipment"),
            "Equipment is an artifact type (appears on a pure Artifact face) — must not leak, got {vocab:?}"
        );
    }

    /// CR 205.3m: the vocabulary holds every creature type, whatever the corpus
    /// prints. These are the types no creature or kindred face in the full export
    /// contributed: the token-only ones, plus Dinosaur and Specter, which playtest
    /// cards with no card type (Old Fogey, Xyru Specter) used to subtract.
    #[test]
    fn creature_type_vocabulary_includes_types_no_creature_face_contributes() {
        let face = |name: &str, types: &[&str], subtypes: &[&str]| {
            serde_json::json!({
                "name": name,
                "mana_cost": { "type": "NoCost" },
                "card_type": {
                    "supertypes": [],
                    "core_types": types,
                    "subtypes": subtypes,
                },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
            })
        };
        let json = serde_json::json!({
            "grizzly bears": face("Grizzly Bears", &["Creature"], &["Bear"]),
            "old fogey": face("Old Fogey", &[], &["Dinosaur"]),
            "xyru specter": face("Xyru Specter", &[], &["Specter"]),
            "miss demeanor": face(
                "Miss Demeanor",
                &["Creature"],
                &["Lady", "of", "Proper", "Etiquette"],
            ),
            "the good time sleuth": face("The Good Time Sleuth", &["Creature"], &["Human?"]),
        })
        .to_string();
        let db = CardDatabase::from_json_str(&json).unwrap();
        let vocab = db.creature_type_vocabulary();
        let offers = |subtype: &str| vocab.iter().any(|entry| entry == subtype);

        for subtype in [
            "Army",
            "Balloon",
            "Blinkmoth",
            "Camarid",
            "Caribou",
            "Deserter",
            "Dinosaur",
            "Germ",
            "Graveborn",
            "Llama",
            "Orb",
            "Pentavite",
            "Pincher",
            "Prism",
            "Scion",
            "Sculpture",
            "Serf",
            "Servo",
            "Specter",
            "Tentacle",
            "Tetravite",
            "Triskelavite",
        ] {
            assert!(offers(subtype), "{subtype} must be a creature type");
        }
        // Noncreature subtypes in the committed vocabulary, and type-line
        // fragments that are no subtype at all.
        for other in ["Aura", "Clue", "Forest", "Vehicle", "of", "Human?"] {
            assert!(!offers(other), "{other} must not be a creature type");
        }
    }

    #[test]
    fn single_face_name_containing_slash_resolves_to_itself() {
        let mut map = HashMap::new();
        map.insert(
            "summon: choco/mog".to_string(),
            test_face("Summon: Choco/Mog"),
        );
        map.insert("summon: choco".to_string(), test_face("Summon: Choco"));
        let json = serde_json::to_string(&map).unwrap();
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(
            db.get_face_by_name("Summon: Choco/Mog")
                .map(|face| face.name.as_str()),
            Some("Summon: Choco/Mog")
        );
    }

    #[test]
    fn single_slash_combined_face_name_resolves_front_face() {
        let mut map = HashMap::new();
        map.insert("revival".to_string(), test_face("Revival"));
        map.insert("revenge".to_string(), test_face("Revenge"));
        map.insert("who".to_string(), test_face("Who"));
        map.insert("what".to_string(), test_face("What"));
        let json = serde_json::to_string(&map).unwrap();
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(
            db.get_face_by_name("Revival/Revenge")
                .map(|face| face.name.as_str()),
            Some("Revival")
        );
        assert_eq!(
            db.get_face_by_name("Who / What / When / Where / Why")
                .map(|face| face.name.as_str()),
            Some("Who")
        );
        assert_eq!(
            db.get_face_by_name("Who/What/When/Where/Why")
                .map(|face| face.name.as_str()),
            Some("Who")
        );
        // Reach guard: "Revenge" must still resolve to itself.
        assert_eq!(
            db.get_face_by_name("Revenge")
                .map(|face| face.name.as_str()),
            Some("Revenge")
        );
    }

    #[test]
    fn spaced_spelling_of_a_slash_name_resolves_to_the_printed_name() {
        let mut map = HashMap::new();
        map.insert(
            "summon: choco/mog".to_string(),
            test_face("Summon: Choco/Mog"),
        );
        let json = serde_json::to_string(&map).unwrap();
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(
            db.get_face_by_name("Summon: Choco // Mog")
                .map(|face| face.name.as_str()),
            Some("Summon: Choco/Mog")
        );
        assert_eq!(
            db.get_face_by_name("summon: choco // mog")
                .map(|face| face.name.as_str()),
            Some("Summon: Choco/Mog")
        );
        assert!(
            db.get_face_by_name("Summon: Choco").is_none(),
            "the front segment alone is not the alias's printed name"
        );
    }

    #[test]
    fn spaced_slash_aliases_skip_ambiguous_folds() {
        let mut map = HashMap::new();
        map.insert("x/y".to_string(), test_face("X/Y"));
        map.insert("x / y".to_string(), test_face("X / Y"));
        let json = serde_json::to_string(&map).unwrap();
        let db = CardDatabase::from_json_str(&json).unwrap();
        assert_eq!(
            db.get_face_by_name("X/Y").map(|face| face.name.as_str()),
            Some("X/Y")
        );
        assert_eq!(
            db.get_face_by_name("X / Y").map(|face| face.name.as_str()),
            Some("X / Y")
        );
        assert!(
            db.get_face_by_name("X // Y").is_none(),
            "two distinct keys fold to the same spaced alias, so it must not resolve to either"
        );
    }

    #[test]
    fn bracket_signals_for_single_slash_combined_name_picks_up_back_face_signal() {
        use crate::database::bracket_lists::BracketLists;
        // Explicit empty lists: the synthetic export carries no curated world
        // of its own.
        let json = r#"{
            "halana, kessig ranger": {
                "name": "Halana, Kessig Ranger",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": false, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            },
            "alena, trapper founder": {
                "name": "Alena, Trapper Founder",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());
        assert!(
            db.bracket_signals_for("Halana, Kessig Ranger/Alena, Trapper Founder")
                .game_changer,
            "single-slash composite name must aggregate both faces, like the spaced and glued forms"
        );
    }

    #[test]
    fn bracket_signals_for_single_face_name_containing_slash_is_not_split() {
        use crate::database::bracket_lists::BracketLists;
        // Explicit empty lists: the synthetic export carries no curated world
        // of its own.
        let json = r#"{
            "summon: choco/mog": {
                "name": "Summon: Choco/Mog",
                "mana_cost": { "type": "NoCost" },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": null, "abilities": [], "triggers": [],
                "static_abilities": [], "replacements": [], "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(BracketLists::default());
        assert!(
            db.bracket_signals_for("Summon: Choco/Mog").game_changer,
            "a single-face name containing a bare slash must not be split"
        );
        assert!(
            db.bracket_signals_for("Summon: Choco // Mog").game_changer,
            "the alias-registered spaced spelling must resolve to the same whole name"
        );
    }

    /// Builds a card-data export JSON string from `(key, name, oracle_id, face_index)`
    /// rows, setting `scryfall_oracle_id` and `face_index` on each face (both are
    /// `CardExportEntry` fields; `face` is `#[serde(flatten)]`).
    fn export_json(entries: &[(&str, &str, Option<&str>, Option<usize>)]) -> String {
        let mut map = serde_json::Map::new();
        for (key, name, oracle_id, face_index) in entries {
            let mut face = serde_json::to_value(test_face(name)).unwrap();
            if let Some(oracle_id) = oracle_id {
                face["scryfall_oracle_id"] = serde_json::json!(oracle_id);
            }
            if let Some(face_index) = face_index {
                face["face_index"] = serde_json::json!(face_index);
            }
            map.insert(key.to_string(), face);
        }
        serde_json::Value::Object(map).to_string()
    }

    fn multi_face_db() -> CardDatabase {
        CardDatabase::from_json_str(&export_json(&[
            ("revival", "Revival", Some("o-rr"), Some(0)),
            ("revenge", "Revenge", Some("o-rr"), Some(1)),
            (
                "delver of secrets",
                "Delver of Secrets",
                Some("o-dv"),
                Some(0),
            ),
            (
                "insectile aberration",
                "Insectile Aberration",
                Some("o-dv"),
                Some(1),
            ),
            ("summon: choco/mog", "Summon: Choco/Mog", Some("o-cm"), None),
            ("lightning bolt", "Lightning Bolt", Some("o-lb"), None),
            ("lim-dûl's vault", "Lim-Dûl's Vault", Some("o-ld"), None),
            (
                "the eleventh doctor",
                "The Eleventh Doctor",
                Some("o-ed"),
                None,
            ),
            (
                "sp//dr, piloted by peni",
                "SP//dr, Piloted by Peni",
                Some("o-sp"),
                None,
            ),
            (
                "halana, kessig ranger",
                "Halana, Kessig Ranger",
                Some("o-ha"),
                None,
            ),
            (
                "alena, trapper founder",
                "Alena, Trapper Founder",
                Some("o-al"),
                None,
            ),
        ]))
        .unwrap()
    }

    /// Faces sharing an oracle id at one face order (the Marang River Regent
    /// pair in the committed fixture) must index identically however the
    /// export is loaded: eager and lazy loads iterate independent HashMaps,
    /// so the per-id sort breaks ties on the key itself. Without the tiebreak
    /// each load orders the pair at random and the loaders observably
    /// disagree.
    #[test]
    fn oracle_id_index_breaks_face_order_ties_on_the_key() {
        let json = export_json(&[
            (
                "marang river regent",
                "Marang River Regent",
                Some("o-mr"),
                Some(0),
            ),
            (
                "marang river regent [o-mr]",
                "Marang River Regent",
                Some("o-mr"),
                Some(0),
            ),
            ("coil and catch", "Coil and Catch", Some("o-mr"), Some(1)),
        ]);
        let expected = vec![
            "marang river regent".to_string(),
            "marang river regent [o-mr]".to_string(),
            "coil and catch".to_string(),
        ];
        for _ in 0..25 {
            let eager = CardDatabase::from_json_str(&json).unwrap();
            let lazy = CardDatabase::from_export_text_typing_faces_on_read(json.clone()).unwrap();
            for db in [&eager, &lazy] {
                assert_eq!(
                    db.oracle_id_index.get("o-mr"),
                    Some(&expected),
                    "tied faces index in key order on every loader"
                );
            }
        }
    }

    #[test]
    fn canonical_name_returns_the_printed_name_of_a_whole_name() {
        let db = multi_face_db();
        assert_eq!(
            db.canonical_name("Summon: Choco/Mog"),
            Some("Summon: Choco/Mog".to_string())
        );
        assert_eq!(
            db.canonical_name("Summon: Choco // Mog"),
            Some("Summon: Choco/Mog".to_string())
        );
        assert_eq!(
            db.canonical_name("lightning bolt"),
            Some("Lightning Bolt".to_string())
        );
        assert_eq!(
            db.canonical_name("Lim-Dul's Vault"),
            Some("Lim-Dûl's Vault".to_string())
        );
        assert_eq!(
            db.canonical_name("Eleventh Doctor"),
            Some("The Eleventh Doctor".to_string())
        );
        assert_eq!(
            db.canonical_name("sp//dr, piloted by peni"),
            Some("SP//dr, Piloted by Peni".to_string())
        );
        assert_eq!(db.canonical_name("Summon: Choco"), None);
        assert_eq!(db.canonical_name("Not A Card"), None);
    }

    #[test]
    fn canonical_name_joins_every_face_of_a_composite_spelling() {
        let db = multi_face_db();
        for input in [
            "Revival/Revenge",
            "revival // revenge",
            "Revival//Revenge",
            "Revival // Revenge",
        ] {
            assert_eq!(
                db.canonical_name(input),
                Some("Revival // Revenge".to_string()),
                "input {input:?} must canonicalize to the composite"
            );
        }
        assert_eq!(
            db.canonical_name("Delver of Secrets/Insectile Aberration"),
            Some("Delver of Secrets // Insectile Aberration".to_string())
        );
    }

    #[test]
    fn canonical_name_keeps_a_single_face_spelling_of_a_multi_face_card() {
        let db = multi_face_db();
        assert_eq!(db.canonical_name("Revival"), Some("Revival".to_string()));
        assert_eq!(db.canonical_name("revenge"), Some("Revenge".to_string()));
        assert_eq!(
            db.canonical_name("delver of secrets"),
            Some("Delver of Secrets".to_string())
        );
        assert_eq!(
            db.canonical_name("Insectile Aberration"),
            Some("Insectile Aberration".to_string())
        );
    }

    #[test]
    fn canonical_name_refuses_a_composite_that_is_not_one_cards_faces() {
        let db = multi_face_db();
        for input in [
            "Halana, Kessig Ranger // Alena, Trapper Founder",
            "Revenge // Revival",
            "Revival // Delver of Secrets",
            "Revival // Revenge // Delver of Secrets",
        ] {
            assert!(
                db.get_face_by_name(input).is_some(),
                "reach guard: {input:?} must still resolve through lookup_key"
            );
            assert_eq!(
                db.canonical_name(input),
                None,
                "input {input:?} does not name one card's faces"
            );
        }
    }

    #[test]
    fn faces_of_card_falls_back_to_the_face_itself() {
        let db = multi_face_db();
        let revival = db.face_index.get("revival").unwrap();
        let mut names: Vec<&str> = db
            .faces_of_card(revival)
            .into_iter()
            .map(|f| f.name.as_str())
            .collect();
        names.sort();
        assert_eq!(names, vec!["Revenge", "Revival"]);

        let lonely = test_face("Lonely");
        let faces = db.faces_of_card(&lonely);
        assert_eq!(faces.len(), 1);
        assert!(std::ptr::eq(faces[0], &lonely));

        let mut orphan = test_face("Orphan");
        orphan.scryfall_oracle_id = Some("not-in-index".to_string());
        let faces = db.faces_of_card(&orphan);
        assert_eq!(faces.len(), 1);
        assert!(std::ptr::eq(faces[0], &orphan));
    }

    /// The shipped export holds Marang River Regent, an omen card, under its
    /// name and again under a key with its oracle id.
    #[test]
    fn other_faces_of_card_lists_each_printed_face_once() {
        let db = CardDatabase::from_json_str(&export_json(&[
            (
                "marang river regent",
                "Marang River Regent",
                Some("o-mr"),
                Some(0),
            ),
            (
                "marang river regent [o-mr]",
                "Marang River Regent",
                Some("o-mr"),
                Some(0),
            ),
            ("coil and catch", "Coil and Catch", Some("o-mr"), Some(1)),
        ]))
        .unwrap();
        let others = |name: &str| -> Vec<&str> {
            db.other_faces_of_card(db.get_face_by_name(name).unwrap())
                .into_iter()
                .map(|face| face.name.as_str())
                .collect()
        };
        assert_eq!(others("Marang River Regent"), ["Coil and Catch"]);
        assert_eq!(others("Coil and Catch"), ["Marang River Regent"]);
    }

    #[test]
    fn canonical_name_keeps_the_card_its_input_resolves_to() {
        let db = CardDatabase::from_json_str(&export_json(&[
            ("fire", "Fire", Some("o-fi"), Some(0)),
            ("ice", "Ice", Some("o-fi"), Some(1)),
            ("fire [o-sf]", "Fire", Some("o-sf"), Some(1)),
            ("start [o-sf]", "Start", Some("o-sf"), Some(0)),
        ]))
        .unwrap();
        // Reach guard: the hidden key resolves through get_face_by_name.
        assert_eq!(
            db.get_face_by_name("fire [o-sf]").map(|f| f.name.as_str()),
            Some("Fire")
        );
        assert_eq!(db.canonical_name("fire [o-sf]"), None);
        assert_eq!(db.canonical_name("Fire"), Some("Fire".to_string()));
    }

    #[test]
    fn canonical_name_is_a_fixed_point_on_every_printed_name() {
        // allow-full-card-db: whole-corpus canonical-name drift guard — must check every printed name
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../client/public/card-data.json");
        if !path.exists() {
            eprintln!(
                "SKIP canonical_name_is_a_fixed_point_on_every_printed_name: card-data.json missing"
            );
            return;
        }
        let db = CardDatabase::from_export(&path).expect("card-data export should load");

        let mut checked_faces = 0;
        for (_, face) in db.face_iter() {
            assert_eq!(
                db.canonical_name(&face.name),
                Some(face.name.clone()),
                "every printed face name must be a fixed point of canonical_name"
            );
            checked_faces += 1;
        }
        assert!(checked_faces > 0, "reach guard: the export must load faces");

        let mut checked_groups_with_some = 0;
        let mut current_oracle_id: Option<&str> = None;
        let mut group: Vec<&CardFace> = Vec::new();
        let mut groups: Vec<Vec<&CardFace>> = Vec::new();
        for face in db.faces_in_scan_order() {
            match (current_oracle_id, face.scryfall_oracle_id.as_deref()) {
                (Some(a), Some(b)) if a == b => group.push(face),
                (_, Some(b)) => {
                    if group.len() >= 2 {
                        groups.push(std::mem::take(&mut group));
                    } else {
                        group.clear();
                    }
                    group.push(face);
                    current_oracle_id = Some(b);
                }
                (_, None) => {
                    if group.len() >= 2 {
                        groups.push(std::mem::take(&mut group));
                    } else {
                        group.clear();
                    }
                    current_oracle_id = None;
                }
            }
        }
        if group.len() >= 2 {
            groups.push(group);
        }

        for group in &groups {
            let names: Vec<&str> = group.iter().map(|f| f.name.as_str()).collect();
            let composite = names.join(" // ");
            match db.canonical_name(&composite) {
                None => {}
                Some(resolved) => {
                    assert_eq!(
                        resolved, composite,
                        "a composite of a group's own faces must canonicalize to itself or None"
                    );
                    checked_groups_with_some += 1;
                    let slash_spelling = names.join("/");
                    assert_eq!(
                        db.canonical_name(&slash_spelling),
                        Some(composite.clone()),
                        "the single-slash spelling of a fixed composite must canonicalize the same way"
                    );
                    assert_eq!(
                        db.lookup_key(&slash_spelling),
                        db.lookup_key(&composite),
                        "lookup_key must agree on both spellings"
                    );
                }
            }
        }
        assert!(
            checked_groups_with_some > 0,
            "reach guard: at least one multi-face group must canonicalize to its composite"
        );
    }

    #[test]
    fn from_json_merges_card_signals_with_list_signals() {
        use crate::database::bracket_lists::{BracketCardClass, BracketLists};

        let json = r#"{
            "demonic tutor": {
                "name": "Demonic Tutor",
                "mana_cost": { "type": "Cost", "shards": [], "generic": 1 },
                "card_type": { "supertypes": [], "core_types": ["Sorcery"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": "Search your library...",
                "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "keywords": [],
                "bracket_signals": {
                    "game_changer": true, "mass_land_denial": false,
                    "extra_turn": false, "efficient_tutor": false
                }
            }
        }"#;
        let lists = BracketLists::from_pairs(
            "t",
            &[(BracketCardClass::EfficientTutors, &["Demonic Tutor"])],
        );
        let db = CardDatabase::from_json_str(json)
            .unwrap()
            .with_bracket_lists(lists);
        let sig = db.bracket_signals_for("demonic tutor");
        let axes = sig.axes();
        assert!(axes.contains(&BracketAxis::EfficientTutors));
        assert!(axes.contains(&BracketAxis::GameChangers));
    }

    /// CR 709.4a: Loading a split card (`Fire // Ice`) lazily must stamp
    /// `metadata.off_stack_names = ["Fire", "Ice"]` onto both halves without
    /// eagerly typing `RawFace`s, while single-faced cards keep it empty.
    #[test]
    fn split_card_stamps_off_stack_names_without_eager_typing() {
        let json = r#"{
            "fire": {
                "name": "Fire",
                "mana_cost": { "type": "Cost", "shards": ["Red"], "generic": 1 },
                "card_type": { "supertypes": [], "core_types": ["Instant"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": "Fire deals 2 damage divided as you choose among one or two targets.",
                "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "keywords": [],
                "scryfall_oracle_id": "ae92942b-919c-4ea9-b693-85fcef765d5a",
                "layout": "split",
                "face_index": 0
            },
            "ice": {
                "name": "Ice",
                "mana_cost": { "type": "Cost", "shards": ["Blue"], "generic": 1 },
                "card_type": { "supertypes": [], "core_types": ["Instant"], "subtypes": [] },
                "power": null, "toughness": null, "loyalty": null, "defense": null,
                "oracle_text": "Tap target permanent.\nDraw a card.",
                "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "keywords": [],
                "scryfall_oracle_id": "ae92942b-919c-4ea9-b693-85fcef765d5a",
                "layout": "split",
                "face_index": 1
            },
            "grizzly bears": {
                "name": "Grizzly Bears",
                "mana_cost": { "type": "Cost", "shards": ["Green"], "generic": 1 },
                "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": ["Bear"] },
                "power": { "type": "Fixed", "value": 2 },
                "toughness": { "type": "Fixed", "value": 2 },
                "loyalty": null, "defense": null,
                "oracle_text": "",
                "abilities": [], "triggers": [], "static_abilities": [], "replacements": [],
                "keywords": [],
                "scryfall_oracle_id": "2c8b0f0a-1111-2222-3333-444455556666",
                "layout": "normal",
                "face_index": 0
            }
        }"#;
        let db = CardDatabase::from_export_bytes(json.as_bytes().to_vec())
            .expect("lazy split fixture must load");
        assert_eq!(
            db.typed_face_count(),
            0,
            "stamping split off_stack_names must not eagerly type RawFace slots"
        );
        let fire = db.get_face_by_name("Fire").expect("Fire must exist");
        let ice = db.get_face_by_name("Ice").expect("Ice must exist");
        let bears = db
            .get_face_by_name("Grizzly Bears")
            .expect("Grizzly Bears must exist");
        assert_eq!(
            fire.metadata.off_stack_names,
            vec!["Fire".to_string(), "Ice".to_string()]
        );
        assert_eq!(
            ice.metadata.off_stack_names,
            vec!["Fire".to_string(), "Ice".to_string()]
        );
        assert!(bears.metadata.off_stack_names.is_empty());

        let eager = CardDatabase::from_json_str(json).expect("eager split fixture must load");
        assert_eq!(
            eager
                .get_face_by_name("Fire")
                .expect("Fire must exist")
                .metadata
                .off_stack_names,
            vec!["Fire".to_string(), "Ice".to_string()]
        );
    }
}
