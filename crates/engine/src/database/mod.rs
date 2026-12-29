// Card-data synthesis answers no game rule's greatest or least.
#![allow(clippy::disallowed_methods)]

pub mod augment;
pub mod bracket_lists;
pub mod card_data_provenance;
pub mod card_db;
pub mod combo_table;
pub mod contraptions;
pub mod embalm_eternalize;
pub mod encore;
pub mod haunt;
pub mod hideaway;
#[cfg(feature = "test-support")]
pub mod integration_fixture;
pub mod legality;
pub mod meld;
pub mod name_copy_gate;
pub mod oracle_loader;
pub mod removed_cards;
pub mod search;
pub mod set_catalog;
pub mod set_gating;
pub mod subtype_vocab;
pub mod synthesis;
pub mod unearth;

#[cfg(test)]
mod augment_tests;
#[cfg(test)]
mod embalm_eternalize_tests;
#[cfg(test)]
mod encore_tests;
#[cfg(test)]
mod hideaway_tests;
#[cfg(test)]
mod meld_tests;
#[cfg(test)]
mod unearth_tests;

pub use bracket_lists::{
    BracketCardClass, BracketLists, BracketSignals, CuratedList, LoadedList, PolicySource,
};
pub use card_db::{CardDataLoadError, CardDatabase};
pub use combo_table::{
    combo_cardinality, detect_combos, ComboCardinality, ComboCoverage, ComboEntry,
    ComboFilterCounts, ComboMatch, ComboOmission, ComboOutcome, ComboPiece, ComboPieceZone,
    ComboProvenance, ComboRelevance, ComboResource, ComboSetup, ComboTable, ComboTableDoc,
    ComboTableError, EarlyComboReading, SignalSource,
};
pub use phase_parser::mtgjson;
pub use search::{CardSearchQuery, CardSearchResult, CardSearchResults};

/// Single authority for "is this card runnable by the engine right now?"
///
/// Used by the deck ingestion subcommand to filter preconstructed decks and by
/// any other tooling that needs the same guarantee the runtime face index
/// provides. Vanilla creatures and basic lands (zero abilities) are playable;
/// cards with abilities are playable only when none of those abilities contain
/// an `Effect::Unimplemented` or other unimplemented-marker part, or an
/// unrecognized keyword (`Keyword::Unknown`).
pub fn is_card_playable(db: &CardDatabase, name: &str) -> bool {
    match db.get_face_by_name(name) {
        Some(face) => !crate::game::coverage::card_face_has_unimplemented_parts(face),
        None => false,
    }
}
