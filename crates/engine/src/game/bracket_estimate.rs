//! Commander bracket estimator. Profiles a Commander deck along five
//! card-derived axes (Game Changers, Permanent Fast Mana, Mass Land Denial,
//! Extra Turns, Efficient Tutors), folds in table-backed combo evidence and the
//! deck owner's two-card-combo declaration, and returns a `BracketEstimate`
//! placing the deck in bracket B2–B5.
//!
//! The estimate is a **floor**, not an exact tier: a deck with no Game
//! Changers still estimates B2 even if its pilot would call it B3 — only
//! the pilot can declare upward. B1 (Exhibition) stays a manual
//! self-declaration: no official Bracket 1 line is a countable list, and
//! Exhibition depends on the pilot's theme and intended play experience, which
//! card counts cannot establish. B5 is reached by any breach of a Bracket 4
//! ceiling (Game Changers >= 7, Permanent Fast Mana >= 4, or any mass land
//! denial).
//!
//! Pure: no game state, no I/O, no randomness. Same `(deck, db, combo_table)`
//! → identical `BracketEstimate`.
//!
//! Bracket policy is **not** part of the Comprehensive Rules — it is WotC's
//! Commander Format Panel guidance. No Comprehensive Rules annotations apply.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::database::combo_table::{detect_combos_for_resolved, ResolvedComboDeck};
use crate::database::{
    combo_cardinality, CardDatabase, ComboCardinality, ComboCoverage, ComboEntry, ComboMatch,
    ComboProvenance, ComboRelevance, ComboTable, EarlyComboReading, SignalSource,
};
use crate::game::bracket_explanation::{explain, BracketExplanation, CardRoles};
use crate::game::deck_loading::PlayerDeckList;
use crate::types::ability::Comparator;

/// Commander bracket tier. The estimator returns `Core`–`Cedh` (B2–B5);
/// `Exhibition` is a manual self-declaration it never returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, strum::EnumIter)]
#[serde(rename_all = "snake_case")]
pub enum CommanderBracketTier {
    Exhibition, // B1
    Core,       // B2
    Upgraded,   // B3
    Optimized,  // B4
    Cedh,       // B5
}

impl Default for CommanderBracketTier {
    /// Default to `Core` (B2) — the most common casual tier, and the tier
    /// [`effective_tier`] falls back to for a deck with neither a declaration
    /// nor an estimate.
    fn default() -> Self {
        Self::Core
    }
}

impl std::fmt::Display for CommanderBracketTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Exhibition => "Exhibition",
            Self::Core => "Core",
            Self::Upgraded => "Upgraded",
            Self::Optimized => "Optimized",
            Self::Cedh => "Cedh",
        };
        write!(f, "{name}")
    }
}

/// The canonical Display names; [`CommanderBracketTier::from_label`] also accepts aliases.
pub const ACCEPTED_BRACKET_LABELS: &[&str] =
    &["Exhibition", "Core", "Upgraded", "Optimized", "Cedh"];

impl CommanderBracketTier {
    /// Parses a case-insensitive, whitespace-trimmed bracket label: a canonical
    /// [`ACCEPTED_BRACKET_LABELS`] name, or the name the MTG Commander Format page
    /// (2026-12-14) gives the bracket ("Battlecruiser", "Clash", "High-Power",
    /// "Unlimited").
    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim().to_lowercase().as_str() {
            "exhibition" => Some(Self::Exhibition),
            "core" | "battlecruiser" => Some(Self::Core),
            "upgraded" | "clash" => Some(Self::Upgraded),
            "optimized" | "high-power" | "high_power" => Some(Self::Optimized),
            "cedh" | "unlimited" => Some(Self::Cedh),
            _ => None,
        }
    }

    /// Numeric bracket level (B1..=B5 → 1..=5). Used for ordered
    /// comparisons when composing bracket floors.
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Exhibition => 1,
            Self::Core => 2,
            Self::Upgraded => 3,
            Self::Optimized => 4,
            Self::Cedh => 5,
        }
    }

    /// The tier one bracket lower, or `None` for `Exhibition`, which has nothing below it.
    pub fn below(self) -> Option<Self> {
        match self {
            Self::Exhibition => None,
            Self::Core => Some(Self::Exhibition),
            Self::Upgraded => Some(Self::Core),
            Self::Optimized => Some(Self::Upgraded),
            Self::Cedh => Some(Self::Optimized),
        }
    }
}

/// The tier the AI is allowed to act on.
///
/// Bracket policy is WotC Commander Format Panel guidance, **not** the Comprehensive
/// Rules — no `// CR` annotation applies (see the module header).
///
/// Brackets are a self-declaration system — "a tool to guide pregame conversations"
/// (Commander Brackets Beta Update, 2026-02-09) — so the deck owner's declaration is
/// final in both directions: a deck declared below its estimate plays at the
/// declaration, and [`reconcile`] is what reports the under-declaration. An undeclared
/// deck plays at its estimate, and a deck with neither plays at `Core`, the
/// [`CommanderBracketTier`] default. The estimate may itself be `Cedh` when the deck's
/// contents breach a Bracket 4 ceiling; a declaration composes with that floor exactly
/// as it does with any other.
pub fn effective_tier(
    declared: Option<CommanderBracketTier>,
    estimated: Option<CommanderBracketTier>,
) -> EffectiveBracketTier {
    EffectiveBracketTier(declared.or(estimated).unwrap_or_default())
}

/// A tier that has been through [`effective_tier`]. The inner field is private to this
/// module, so the only ways to obtain one are [`effective_tier`] and [`Default`] — a raw
/// declaration cannot reach AI deck features through the wrong parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EffectiveBracketTier(CommanderBracketTier);

impl EffectiveBracketTier {
    pub fn tier(self) -> CommanderBracketTier {
        self.0
    }
}

/// `Core`, matching [`CommanderBracketTier::default`] — the "no deck analysed" value
/// AI deck-feature defaults need. This is the one construction path that does not
/// reconcile, and it carries no deck to reconcile against.
impl Default for EffectiveBracketTier {
    fn default() -> Self {
        Self(CommanderBracketTier::default())
    }
}

/// The deck owner's answer to the two-card-combo barometer (combos that create a loop,
/// lock, or win).
///
/// Brackets are a self-declaration system and this barometer is a statement about
/// deck-building INTENT ("In each bracket that bars two-card combos, the implication
/// there is that you intended for those combos to happen." — Commander Brackets Beta
/// Update, 2026-12-14). This declaration therefore remains the owner's answer even when
/// a measured combo table independently finds a matching line in the card list.
///
/// Three states, not two: an UNANSWERED barometer is not a declared absence, and
/// collapsing them would let a deck nobody asked about read as a clean one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComboDeclaration {
    /// Nobody has answered. The estimate must say so rather than assume "none".
    Undeclared,
    /// The owner states the deck contains no intentional two-card combo that creates a
    /// loop, lock, or win.
    NoneIntended,
    /// The owner states it does.
    Intended {
        /// The pre-2026-12-14 follow-up question (Bracket 3 then barred only early-game
        /// lines). Kept so saved decks and lobby payloads round-trip; no floor reads it
        /// since the 2026-12-14 update removed the window.
        #[serde(default)]
        window: Option<ComboWindow>,
    },
}

impl Default for ComboDeclaration {
    /// `Undeclared` — every payload that predates this field, and every deck nobody
    /// has been asked about, is unanswered, never "clean".
    fn default() -> Self {
        Self::Undeclared
    }
}

/// When a declared combo can assemble: the follow-up the retired Bracket 3 line asked.
/// Not a floor input since 2026-12-14 ("Gone is the "before turn six" phrasing…",
/// Commander Brackets Beta Update, 2026-12-14). Retained as a wire type because saved
/// decks, lobby seats and historical `BracketReasonSource::OwnerComboAnswer` payloads carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComboWindow {
    EarlyGame,
    LateGame,
}

/// The bracket floor a combo declaration forces under the published combo line, or
/// `None` when nothing is claimed.
///
/// Bracket policy is not the Comprehensive Rules (see this module's header), so no
/// rules annotation applies. Each encoded line names the copy it was read from, which
/// is the discipline P3's `FloorRule` rows use:
///
/// * Brackets 1, 2 and 3 — "No two-card combos that create a loop, lock, or win"
///   (MTG Commander Format page, 2026-12-14). A declared intentional combo therefore
///   cannot sit in B1–B3 → floor Optimized.
/// * Bracket 4 has no combo line ("Extra turns and combos are fully allowed here",
///   Commander Brackets Beta Update, 2026-12-14), and Bracket 5 reads "No deck
///   restrictions." So there is no second row and this function never returns Cedh.
/// * The 2026-12-14 update removed the early-game window, so the floor does not
///   depend on `ComboWindow`.
pub fn combo_declaration_floor(declaration: ComboDeclaration) -> Option<CommanderBracketTier> {
    combo_declaration_rule(declaration).map(|rule| rule.floor)
}

/// The one published combo line a declaration falls under, or `None` when nothing is
/// claimed. This is the row the table-backed combo floor uses, so the owner's answer
/// cites the same official line and source as a measured match.
pub(crate) fn combo_declaration_rule(
    declaration: ComboDeclaration,
) -> Option<&'static ComboFloorRule> {
    match declaration {
        ComboDeclaration::Undeclared | ComboDeclaration::NoneIntended => None,
        ComboDeclaration::Intended { .. } => Some(&STANDALONE_TWO_CARD_FLOOR),
    }
}

/// A checkpoint the published Commander format page names. The 2026-12-14 page lists,
/// for each bracket, Game Changers ("0 - 3 Game Changers, none from the Permanent Fast
/// Mana category"), "intentional extra turns", "two-card combos that create a loop,
/// lock, or win", and "mass land denial"; all four are carried here because the panel
/// must state the authority behind each of them. Permanent Fast Mana is a counted axis
/// answered under the `GameChangers` barometer, so it adds no variant here.
///
/// Deliberately NOT the same type as `BracketAxis`, and not a variant added to it. An
/// axis is a curated-list COUNT the engine derives from the deck's cards; a barometer is
/// a question the format asks, which may be answered from an axis, from the deck owner,
/// or not at all. The two sets differ at both ends: `EfficientTutors` is still an axis
/// (evidence only) but stopped being a barometer when the 2025-10-21 update removed the
/// tutor restrictions, and `TwoCardCombos` is a barometer with no axis behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Barometer {
    GameChangers,
    ExtraTurns,
    MassLandDenial,
    TwoCardCombos,
}

/// Whose word a barometer's reading rests on. Brackets are a self-declaration system,
/// so "the deck's owner said so" is a first-class answer — and "nobody said" is a third
/// state that must never be rendered as a declared absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarometerAuthority {
    /// Read from the deck's cards against a dated curated list or combo table.
    Engine,
    /// Stated by the deck's owner. The engine cannot verify it.
    DeckOwner,
    /// Nobody answered it.
    Unanswered,
}

/// The two-card-combo barometer's reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboBarometer {
    pub declaration: ComboDeclaration,
    /// The floor `declaration` forces under the published lines, if any. The engine
    /// computes it (the frontend is a display layer and must not re-derive it) and
    /// `estimate_bracket` has ALREADY folded it into `BracketEstimate::tier`; it is
    /// carried separately so the panel can attribute that part of the tier to the deck
    /// owner rather than to the cards.
    pub floor: Option<CommanderBracketTier>,
}

/// One observable Commander Brackets policy axis.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, strum::EnumIter,
)]
#[serde(rename_all = "snake_case")]
pub enum BracketAxis {
    GameChangers,
    /// Cards on WotC's Permanent Fast Mana list (a subset of Game Changers): none in
    /// B3, up to three in B4.
    PermanentFastMana,
    MassLandDenial,
    ExtraTurns,
    EfficientTutors,
}

/// One bracket axis's reading for a deck.
///
/// Bracket policy is WotC Commander Format Panel guidance, not the
/// Comprehensive Rules, so no rules annotation applies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisReading {
    pub count: u8,
    /// Cards that counted toward this axis, in deck order (commander first).
    pub contributing: Vec<String>,
    /// Pair-sourced contributions, kept separate so display layers do not have
    /// to infer provenance from the flattened card-name evidence.
    #[serde(default)]
    pub combo_pairs: Vec<[String; 2]>,
}

/// Where a floor rule's official line was read from. A `&'static str` struct,
/// not an enum: the engine never dispatches on the value, it only reports it.
/// The non-CR analogue of the descriptive half of a rules annotation.
#[derive(Debug, Clone, Copy)]
pub struct FloorRuleSource {
    /// WotC document title, as published.
    pub document: &'static str,
    /// Publication date, ISO-8601.
    pub published: &'static str,
    pub url: &'static str,
}

/// One official bracket line, encoded. `comparator`/`threshold` say when the
/// line's restriction is exceeded; `floor` is the lowest bracket that still
/// permits the observed count.
///
/// NOT a Comprehensive Rules artifact — Commander Brackets are WotC Commander
/// Format Panel format guidance. See the module header.
#[derive(Debug, Clone, Copy)]
pub struct FloorRule {
    pub axis: BracketAxis,
    pub comparator: Comparator,
    pub threshold: u8,
    pub floor: CommanderBracketTier,
    /// The official sentence this row encodes, quoted verbatim.
    pub official_line: &'static str,
    pub source: FloorRuleSource,
}

const SRC_FORMAT_PAGE: FloorRuleSource = FloorRuleSource {
    document: "MTG Commander Format",
    published: "2026-12-14",
    url: "https://magic.wizards.com/en/formats/commander",
};
/// The canonical article path follows the archive name recorded by plan 61-08.
/// URL needs manual verification.
pub const SRC_UPDATE_2025_10_21: FloorRuleSource = FloorRuleSource {
    document: "Commander Brackets Beta Update",
    published: "2025-10-21",
    url: "https://magic.wizards.com/en/news/announcements/commander-brackets-beta-update-october-21-2025",
};

pub const SRC_UPDATE_2026_12_14: FloorRuleSource = FloorRuleSource {
    document: "Commander Brackets Beta Update",
    published: "2026-12-14",
    url: "https://magic.wizards.com/en/news/announcements/commander-brackets-beta-update-december-14-2026",
};

/// The 2026-12-14 bracket ceilings, one row per countable breach. A deck that
/// exceeds a bracket's ceiling floors to the next bracket up.
const FLOOR_RULES: &[FloorRule] = &[
    FloorRule {
        axis: BracketAxis::GameChangers,
        comparator: Comparator::GE,
        threshold: 1,
        floor: CommanderBracketTier::Upgraded,
        official_line: "Brackets 1 and 2: no Game Changers",
        source: SRC_FORMAT_PAGE,
    },
    FloorRule {
        axis: BracketAxis::GameChangers,
        comparator: Comparator::GE,
        threshold: 4,
        floor: CommanderBracketTier::Optimized,
        official_line: "Bracket 3: 0 - 3 Game Changers, none from the Permanent Fast Mana category",
        source: SRC_FORMAT_PAGE,
    },
    FloorRule {
        axis: BracketAxis::GameChangers,
        comparator: Comparator::GE,
        threshold: 7,
        floor: CommanderBracketTier::Cedh,
        official_line:
            "Bracket 4: 0 - 6 Game Changers, up to three from the Permanent Fast Mana category",
        source: SRC_FORMAT_PAGE,
    },
    FloorRule {
        axis: BracketAxis::PermanentFastMana,
        comparator: Comparator::GE,
        threshold: 1,
        floor: CommanderBracketTier::Optimized,
        official_line: "Bracket 3: 0 - 3 Game Changers, none from the Permanent Fast Mana category",
        source: SRC_FORMAT_PAGE,
    },
    FloorRule {
        axis: BracketAxis::PermanentFastMana,
        comparator: Comparator::GE,
        threshold: 4,
        floor: CommanderBracketTier::Cedh,
        official_line:
            "Bracket 4: 0 - 6 Game Changers, up to three from the Permanent Fast Mana category",
        source: SRC_FORMAT_PAGE,
    },
    FloorRule {
        axis: BracketAxis::MassLandDenial,
        comparator: Comparator::GE,
        threshold: 1,
        floor: CommanderBracketTier::Cedh,
        official_line: "No mass land denial",
        source: SRC_FORMAT_PAGE,
    },
    // The format page lists "0 - 1 intentional extra turns" for Brackets 1-3 and no
    // extra-turn line for Bracket 4. The update article's heuristic makes a second
    // extra-turn card the countable breach. A single stamped card does not raise the
    // estimate, although the published line limits intentional extra turns, which a
    // card count cannot read (Time Stretch grants two).
    FloorRule {
        axis: BracketAxis::ExtraTurns,
        comparator: Comparator::GE,
        threshold: 2,
        floor: CommanderBracketTier::Optimized,
        official_line: "A good basic heuristic for this is whether you have more than one \
                        extra-turn card in your deck.",
        source: SRC_UPDATE_2026_12_14,
    },
    // RETIRED 2025-10-21: EfficientTutors. "the avenue we'd like to take is to
    // remove the tutor restrictions from Commander Brackets entirely and rely on
    // Game Changers to catch the most efficient tutors."
    // — Commander Brackets Beta Update, 2025-10-21.
    // The axis survives as evidence only (no row here): 6 of the 13 curated
    // tutor names are themselves Game Changers, so a tutor floor double-counted
    // cards the Game Changer rows already price.
];

/// The typed predicate carried by one combo-specific floor row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ComboFloorTrigger {
    /// The Brackets 1–3 line; the only `COMBO_FLOOR_RULES` row since 2026-12-14.
    StandaloneTwoCard,
    /// RETIRED 2026-12-14 with Bracket 3's early-game window. Retained only so persisted
    /// `ComboCheck` / `DeclarationVerdict` / `BracketReason` payloads deserialize; no row
    /// carries it, so a fresh estimate never emits it.
    EarlyTwoCard {
        reading: EarlyComboReading,
        assemble_ceiling: u16,
    },
}

/// One official combo-bracket line encoded as data. This is separate from
/// [`FloorRule`] because a pair predicate cannot be represented by an axis
/// count/comparator/threshold row.
#[derive(Debug, Clone, Copy)]
pub struct ComboFloorRule {
    pub trigger: ComboFloorTrigger,
    pub floor: CommanderBracketTier,
    pub official_line: &'static str,
    pub source: FloorRuleSource,
}

/// Brackets 1, 2 and 3 each: "No two-card combos that create a loop, lock, or win"
/// (MTG Commander Format page, 2026-12-14). Bracket 4 has no combo line, so a
/// standalone two-card combo floors to Optimized (B4 High-Power).
const STANDALONE_TWO_CARD_FLOOR: ComboFloorRule = ComboFloorRule {
    trigger: ComboFloorTrigger::StandaloneTwoCard,
    floor: CommanderBracketTier::Optimized,
    official_line: "No two-card combos that create a loop, lock, or win",
    source: SRC_FORMAT_PAGE,
};

/// The early-game row was retired 2026-12-14: "If you want two-card combos, you need
/// to move up to Bracket 4." (Commander Brackets Beta Update, 2026-12-14).
const COMBO_FLOOR_RULES: &[ComboFloorRule] = &[STANDALONE_TWO_CARD_FLOOR];

/// Where the estimator starts before any rule fires.
///
/// NOT Exhibition. Bracket 1 is defined by theme, not by power: "A deck is not
/// Bracket 1 based on power level alone. It's really about the gameplay
/// experience and trying to engender highly thematic gameplay."
/// — Commander Brackets Beta Update, 2025-10-21.
/// An estimator that reads card names cannot observe theme, so returning
/// Exhibition is a claim it has no evidence for. Core is the lowest tier this
/// estimator can assert. A player whose deck IS thematic declares Bracket 1
/// themselves; that declaration governs.
pub(crate) const BASE_FLOOR: CommanderBracketTier = CommanderBracketTier::Core;

/// What a rule did when it was evaluated. Every rule in `FLOOR_RULES` produces
/// one of these, fired or not, so the reader can see an axis was looked at and
/// found clean, and how far it is from the next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BracketCheckOutcome {
    /// The comparator is not satisfied. `cards_until_fired` is the smallest
    /// number of additional matching cards that would satisfy it, or `None`
    /// when no number of additions can.
    Clear { cards_until_fired: Option<u8> },
    /// The comparator is satisfied; this rule contributed `floor`.
    Fired,
}

/// One evaluated `FloorRule`. Wire-visible, so every provenance field is owned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BracketCheck {
    pub axis: BracketAxis,
    pub comparator: Comparator,
    pub threshold: u8,
    /// The tier this rule forces when it fires.
    pub floor: CommanderBracketTier,
    pub observed: u8,
    pub outcome: BracketCheckOutcome,
    /// The official sentence this rule encodes, quoted verbatim.
    pub official_line: String,
    pub source_document: String,
    /// ISO-8601.
    pub source_published: String,
    pub source_url: String,
    /// Card names on this axis, in deck order. The evidence for `observed`.
    pub evidence: Vec<String>,
}

/// One evaluated [`ComboFloorRule`]. Kept separate from [`BracketCheck`] so
/// the axis-count rule wire shape and ratcheted corpus rows remain unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboCheck {
    pub trigger: ComboFloorTrigger,
    pub floor: CommanderBracketTier,
    pub outcome: BracketCheckOutcome,
    pub official_line: String,
    pub source_document: String,
    pub source_published: String,
    pub source_url: String,
    pub evidence: Vec<ComboMatch>,
}

/// How much of the deck the estimator could actually read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstimateConfidence {
    /// Every counted deck name resolved to a printed card face.
    Complete,
    /// At least one counted name did not resolve. Counts are lower bounds.
    Partial,
}

/// What the estimator read, and what it could not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BracketCoverage {
    /// Names in the counted sections, including duplicates.
    pub counted: u16,
    /// How many of those resolved through `CardDatabase::get_face_by_name`.
    pub resolved: u16,
    /// Distinct names that did not resolve, sorted.
    pub unresolved: Vec<String>,
    pub confidence: EstimateConfidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BracketEstimate {
    pub tier: CommanderBracketTier,
    /// Every `BracketAxis` is present, including zero-count axes.
    pub axes: BTreeMap<BracketAxis, AxisReading>,
    /// One row per `FLOOR_RULES` entry, fired or not, in table order.
    pub checks: Vec<BracketCheck>,
    pub coverage: BracketCoverage,
    /// The database's `BracketLists.version`. For an export-loaded database
    /// this is the engine's compiled-in list revision
    /// (`BracketLists::bundled_revision`).
    pub data_version: String,
    /// `None` when the request carried no declaration. Nested `Option` is
    /// avoided by keeping presence-of-a-declaration in the `Option` and the
    /// verdict in the enum: `Undeclared` is the absence of an INPUT, not a
    /// verdict on one, and putting it inside `DeclarationVerdict` would mix
    /// two abstraction layers in one enum (CLAUDE.md, "Separate abstraction
    /// layers in enum design").
    #[serde(default)]
    pub declaration: Option<DeclarationVerdict>,
    #[serde(default)]
    pub combo_barometer: ComboBarometer,
    /// What this estimate could answer, and on whose authority, for every checkpoint the
    /// published format page names. Rendered verbatim by the panel so a barometer nobody
    /// answered can never read as a clean one. A `BTreeMap` for the same reason
    /// `violations` is one: ordered, keyed, and the invariant "at most one entry per
    /// barometer" is expressed in the type.
    #[serde(default)]
    pub barometers: BTreeMap<Barometer, BarometerAuthority>,
    /// Every table match, including matches that do not fire a floor.
    #[serde(default)]
    pub combos: Vec<ComboMatch>,
    /// One row per combo floor when combo coverage was measured. Unmeasured
    /// tables produce no rows rather than misleading `Clear` outcomes.
    #[serde(default)]
    pub combo_checks: Vec<ComboCheck>,
    /// Whether a combo artifact was available for this estimate.
    #[serde(default)]
    pub combo_coverage: ComboCoverage,
    /// Snapshot attribution, present once per estimate rather than per match.
    #[serde(default)]
    pub combo_provenance: Option<ComboProvenance>,
    /// Why the deck sits at `tier` and what would bring it down. The panel renders it
    /// verbatim and derives nothing from it.
    #[serde(default)]
    pub explanation: BracketExplanation,
}

/// How a player's declared bracket relates to the floor the deck's contents
/// establish.
///
/// Bracket policy is **not** part of the Comprehensive Rules — it is WotC's
/// Commander Format Panel guidance, so no rules annotation applies (see the
/// module header). WotC state the constraint three times: the brackets are
/// "a tool to guide pregame conversations—not an ultimate arbiter of who can
/// play against whom" (Commander Brackets Beta Update, 2026-02-09), they are
/// "an entirely optional way to help matchmake your Commander games" (live
/// format page), and "Rule Zero still exists" (Introducing Commander Brackets
/// Beta, 2025-02-11).
///
/// The engine therefore makes exactly one claim: whether a declaration sits
/// strictly BELOW the floor the deck's contents establish. It never claims a
/// declaration above the floor is wrong — `estimate_bracket` returns a floor,
/// and everything above it is the player's to declare. `BASE_FLOOR` is where
/// the estimator starts, not something the contents establish: a card list
/// cannot tell Exhibition from Core, so an `Exhibition` declaration over a Core
/// tier that no checkpoint raised is `AtOrAboveFloor`. A `Cedh` declaration is
/// `AtOrAboveFloor` over any floor, and a lower declaration over a `Cedh` floor
/// (a breached Bracket 4 ceiling) is `BelowFloor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeclarationVerdict {
    /// The declaration is at or above the derived floor. Nothing to report.
    AtOrAboveFloor,
    /// The declaration is strictly below the floor the deck's contents
    /// establish. `raised_by` names the axes that established that floor, in
    /// `BracketAxis` declaration order; the caller reads their card evidence
    /// out of the estimate's own per-axis reading rather than duplicating it
    /// here, so there is exactly one name alphabet on the wire. `raised_by`
    /// names card-derived axes only and is empty when the floor rests on the
    /// owner's own combo declaration (the panel reads `combo_barometer.floor`
    /// for that case). `raised_by_combo_floor` identifies the table-backed
    /// combo row when one established the estimate's tier, except in a rest
    /// verdict over a ruled-out pair, which always carries `None` even though
    /// the pair set the tier: the pair is evidence there, not a violation.
    BelowFloor {
        floor: CommanderBracketTier,
        raised_by: Vec<BracketAxis>,
        #[serde(default)]
        raised_by_combo_floor: Option<ComboFloorTrigger>,
    },
}

/// One bracket-estimate request: a decklist plus, optionally, the bracket its
/// owner declared.
#[derive(Debug, Clone, Deserialize)]
pub struct BracketEstimateRequest {
    pub deck: PlayerDeckList,
    /// `None` means UNDECLARED — not `Core`.
    ///
    /// The request names the declaration it wants reconciled rather than reading
    /// `deck.bracket_tier`, so the deck builder can reconcile its picker's current
    /// value against the list being edited.
    #[serde(default)]
    pub declared_tier: Option<CommanderBracketTier>,
}

/// Reconciles a declared bracket against a computed estimate.
///
/// Ordering goes through [`CommanderBracketTier::as_u8`] — the enum derives
/// `PartialEq, Eq, Hash` but deliberately **not** `Ord`, so a `<` on the
/// variants would not compile and must not be added just to make this read
/// nicer.
pub fn reconcile(declared: CommanderBracketTier, estimate: &BracketEstimate) -> DeclarationVerdict {
    if declared.as_u8() >= estimate.tier.as_u8() {
        return DeclarationVerdict::AtOrAboveFloor;
    }
    let raised_by = floor_raising_axes(estimate);
    let raised_by_combo_floor = estimate
        .combo_checks
        .iter()
        .rev()
        .find(|check| {
            check.outcome == BracketCheckOutcome::Fired
                && check.floor.as_u8() == estimate.tier.as_u8()
        })
        .map(|check| check.trigger);
    let raised_by_declared_combo = estimate.combo_barometer.floor == Some(estimate.tier);
    if raised_by.is_empty() && raised_by_combo_floor.is_none() && !raised_by_declared_combo {
        // Only `BASE_FLOOR` can stand unraised: nothing in the deck establishes it.
        return DeclarationVerdict::AtOrAboveFloor;
    }
    // A measured pair the owner ruled out is evidence, not a violation: the
    // B1–B3 combo line bars *intentional* two-card combos. Set the pair aside
    // and compare the declaration with the highest floor that is left. The
    // pair still fires its check, so it stays in `why` as evidence.
    // (`NoneIntended` implies no declared-combo floor, so
    // `raised_by_declared_combo` is false here by construction.)
    if matches!(
        raised_by_combo_floor,
        Some(ComboFloorTrigger::StandaloneTwoCard)
    ) && matches!(
        estimate.combo_barometer.declaration,
        ComboDeclaration::NoneIntended
    ) {
        let mut rest_floor = BASE_FLOOR;
        let mut rest_by = Vec::new();
        for check in estimate
            .checks
            .iter()
            .filter(|check| check.outcome == BracketCheckOutcome::Fired)
        {
            if check.floor.as_u8() > rest_floor.as_u8() {
                rest_floor = check.floor;
                rest_by.clear();
            }
            if check.floor.as_u8() == rest_floor.as_u8() {
                rest_by.push(check.axis);
            }
        }
        // Only `BASE_FLOOR` can stand unraised: nothing in the deck establishes it.
        if rest_by.is_empty() {
            return DeclarationVerdict::AtOrAboveFloor;
        }
        if declared.as_u8() >= rest_floor.as_u8() {
            return DeclarationVerdict::AtOrAboveFloor;
        }
        return DeclarationVerdict::BelowFloor {
            floor: rest_floor,
            raised_by: rest_by,
            raised_by_combo_floor: None,
        };
    }
    DeclarationVerdict::BelowFloor {
        floor: estimate.tier,
        raised_by,
        raised_by_combo_floor,
    }
}

fn floor_raising_axes(estimate: &BracketEstimate) -> Vec<BracketAxis> {
    estimate
        .checks
        .iter()
        .filter(|check| {
            check.outcome == BracketCheckOutcome::Fired
                && check.floor.as_u8() == estimate.tier.as_u8()
        })
        .map(|check| check.axis)
        .collect()
}

/// Profiles the deck's cards and folds in the owner's combo declaration.
/// Returns `None` when the deck has no commander.
pub fn estimate_bracket(
    deck: &PlayerDeckList,
    db: &CardDatabase,
    combo_table: &ComboTable,
) -> Option<BracketEstimate> {
    use strum::IntoEnumIterator;

    if deck.commander.is_empty() {
        return None;
    }

    // Which deck sections carry cards that can be in a Commander-family game.
    // Enforced by an exhaustive destructure: adding a field to `PlayerDeckList`
    // breaks this binding and forces the next author to classify it.
    //
    // This is WotC Commander Format Panel guidance, not the Comprehensive Rules —
    // no Comprehensive Rules annotation applies (see the module header).
    let PlayerDeckList {
        commander,       // counted — the commander is a card in the game
        main_deck,       // counted — the 99
        companion,       // counted — starts outside the game but can be brought in
        signature_spell, // counted — Oathbreaker RC second command-zone card
        sideboard,       // NOT counted — Commander has no sideboard; the deck
        //   builder parses one, and the request still carries it
        attraction_deck,   // NOT counted — Unfinity variant, outside the 100
        planar_deck,       // NOT counted — Planechase variant deck
        scheme_deck,       // NOT counted — Archenemy variant deck
        contraption_deck,  // NOT counted — Unstable variant deck
        sticker_sheets,    // NOT counted — Unfinity stickers, not cards in the deck
        bracket_tier: _,   // the player's declaration, not a card list
        combo_declaration, // the owner's barometer answer, not a card list
        // Display-only owner choices (CR 203.1 + CR 206.1); never a bracket input.
        printings: _,
        sleeve: _,
    } = deck;
    let _ = (
        sideboard,
        attraction_deck,
        planar_deck,
        scheme_deck,
        contraption_deck,
        sticker_sheets,
    );

    let mut axes: BTreeMap<BracketAxis, AxisReading> = BracketAxis::iter()
        .map(|axis| (axis, AxisReading::default()))
        .collect();

    let counted_names = commander
        .iter()
        .chain(main_deck.iter())
        .chain(companion.iter())
        .chain(signature_spell.iter());
    let mut counted = 0_u16;
    let mut resolved = 0_u16;
    let mut unresolved = BTreeSet::new();
    for name in counted_names {
        counted = counted.saturating_add(1);
        if db.get_face_by_name(name).is_some() {
            resolved = resolved.saturating_add(1);
        } else {
            unresolved.insert(name.clone());
        }
        for axis in db.bracket_signals_for(name).axes() {
            let reading = axes.entry(axis).or_default();
            reading.count = reading.count.saturating_add(1);
            reading.contributing.push(name.clone());
        }
    }

    // The per-name readings, before combo pairs add to them: the explanation lists
    // cards and pairs separately, so it needs the card-only evidence.
    let card_readings = axes.clone();

    let resolved_combo_deck = ResolvedComboDeck::new(deck, db);
    let combos = detect_combos_for_resolved(combo_table, &resolved_combo_deck);
    contribute_combo_axes(&combos, &mut axes);

    let unresolved: Vec<String> = unresolved.into_iter().collect();
    let confidence = if unresolved.is_empty() {
        EstimateConfidence::Complete
    } else {
        EstimateConfidence::Partial
    };
    let (mut tier, checks) = decide_tier(&axes);
    let combo_checks = evaluate_combo_floors(combo_table, &combos, &resolved_combo_deck);
    for check in &combo_checks {
        if check.outcome == BracketCheckOutcome::Fired && check.floor.as_u8() > tier.as_u8() {
            tier = check.floor;
        }
    }
    let combo_floor = combo_declaration_floor(*combo_declaration);
    // The published combo lines are floors like any other; the resolved tier is the
    // highest floor across every checkpoint. Ordering goes through `as_u8()` —
    // `CommanderBracketTier` derives no `Ord` and this unit does not add one.
    let tier = match combo_floor {
        Some(floor) if floor.as_u8() > tier.as_u8() => floor,
        _ => tier,
    };
    let barometers = BTreeMap::from([
        (Barometer::GameChangers, BarometerAuthority::Engine),
        (Barometer::ExtraTurns, BarometerAuthority::Engine),
        (Barometer::MassLandDenial, BarometerAuthority::Engine),
        (
            Barometer::TwoCardCombos,
            match combo_table.coverage() {
                ComboCoverage::Measured => BarometerAuthority::Engine,
                ComboCoverage::Unmeasured => match combo_declaration {
                    ComboDeclaration::Undeclared => BarometerAuthority::Unanswered,
                    ComboDeclaration::NoneIntended | ComboDeclaration::Intended { .. } => {
                        BarometerAuthority::DeckOwner
                    }
                },
            },
        ),
    ]);

    let mut estimate = BracketEstimate {
        tier,
        axes,
        checks,
        coverage: BracketCoverage {
            counted,
            resolved,
            unresolved,
            confidence,
        },
        data_version: db.bracket_lists.version.clone(),
        declaration: None,
        combo_barometer: ComboBarometer {
            declaration: *combo_declaration,
            floor: combo_floor,
        },
        barometers,
        combos,
        combo_checks,
        combo_coverage: combo_table.coverage(),
        combo_provenance: combo_table.provenance().cloned(),
        explanation: BracketExplanation::default(),
    };
    estimate.explanation = explain(
        &estimate,
        &card_readings,
        &CardRoles::new(&resolved_combo_deck.commanders, db),
    );
    Some(estimate)
}

/// Estimate a deck's bracket and, when the request carries a declaration,
/// reconcile it. Pure: no game state, no I/O, no randomness, no floats.
pub fn estimate_bracket_for_request(
    request: &BracketEstimateRequest,
    db: &CardDatabase,
    combos: &ComboTable,
) -> Option<BracketEstimate> {
    let mut estimate = estimate_bracket(&request.deck, db, combos)?;
    estimate.declaration = request
        .declared_tier
        .map(|declared| reconcile(declared, &estimate));
    Some(estimate)
}

/// The standalone row's predicate: a `Standalone` row whose per-deck cardinality
/// reads definitely or arguably two cards. Assembly cost is not read; the 2026-12-14
/// update removed the early-game window.
fn is_standalone_two_card(m: &ComboMatch) -> bool {
    m.relevance == ComboRelevance::Standalone
        && matches!(
            m.cardinality,
            ComboCardinality::DefinitelyTwoCard | ComboCardinality::ArguablyTwoCard
        )
}

/// The retired `EarlyTwoCard` trigger's predicate, evaluated from the payload's own
/// reading and ceiling. No `COMBO_FLOOR_RULES` row carries the trigger, so
/// `evaluate_combo_floors` never reaches it; it keeps `combo_floor_matches` exhaustive
/// over the retained wire variant.
fn is_early_two_card(m: &ComboMatch, reading: EarlyComboReading, ceiling: u16) -> bool {
    m.relevance == ComboRelevance::Standalone
        && reading.accepts(m.cardinality)
        && m.assemble_cost <= ceiling
}

fn combo_floor_matches(trigger: ComboFloorTrigger, combo: &ComboMatch) -> bool {
    match trigger {
        ComboFloorTrigger::StandaloneTwoCard => is_standalone_two_card(combo),
        ComboFloorTrigger::EarlyTwoCard {
            reading,
            assemble_ceiling,
        } => is_early_two_card(combo, reading, assemble_ceiling),
    }
}

fn match_from_entry(entry: &ComboEntry, cardinality: ComboCardinality) -> ComboMatch {
    ComboMatch {
        pieces: entry.pieces.clone(),
        relevance: entry.relevance,
        cardinality,
        assemble_cost: entry.assemble_cost,
        popularity: entry.popularity,
        outcomes: entry.outcomes.clone(),
        axes: entry.axes.clone(),
        source: SignalSource::ComboPair,
    }
}

/// Evaluates every combo row while walking table entries exactly once for the
/// clear-row lookahead.
fn evaluate_combo_floors(
    table: &ComboTable,
    detected: &[ComboMatch],
    resolved: &ResolvedComboDeck,
) -> Vec<ComboCheck> {
    match table.coverage() {
        ComboCoverage::Unmeasured => return Vec::new(),
        ComboCoverage::Measured => {}
    }

    let mut qualifying_entry = vec![false; COMBO_FLOOR_RULES.len()];
    let mut one_piece_present = vec![false; COMBO_FLOOR_RULES.len()];

    for entry in table.entries() {
        let combo = match_from_entry(entry, combo_cardinality(entry, &resolved.commanders));
        let pieces_present = entry
            .pieces
            .iter()
            .filter(|piece| resolved.deck_keys.contains(&piece.key))
            .count();
        for (index, rule) in COMBO_FLOOR_RULES.iter().enumerate() {
            if combo_floor_matches(rule.trigger, &combo) {
                qualifying_entry[index] = true;
                one_piece_present[index] |= pieces_present == 1;
            }
        }
    }

    COMBO_FLOOR_RULES
        .iter()
        .enumerate()
        .map(|(index, rule)| {
            let evidence: Vec<ComboMatch> = detected
                .iter()
                .filter(|combo| combo_floor_matches(rule.trigger, combo))
                .cloned()
                .collect();
            let outcome = if evidence.is_empty() {
                BracketCheckOutcome::Clear {
                    cards_until_fired: if one_piece_present[index] {
                        Some(1)
                    } else if qualifying_entry[index] {
                        Some(2)
                    } else {
                        None
                    },
                }
            } else {
                BracketCheckOutcome::Fired
            };
            ComboCheck {
                trigger: rule.trigger,
                floor: rule.floor,
                outcome,
                official_line: rule.official_line.to_owned(),
                source_document: rule.source.document.to_owned(),
                source_published: rule.source.published.to_owned(),
                source_url: rule.source.url.to_owned(),
                evidence,
            }
        })
        .collect()
}

/// The matched combos that count toward `axis`, in match order. The single authority for
/// which pairs an axis counts: the estimate adds them to its readings and the explanation
/// lists them on the axis's card rules.
pub(crate) fn combo_contributions(combos: &[ComboMatch], axis: BracketAxis) -> Vec<&ComboMatch> {
    match axis {
        BracketAxis::MassLandDenial => combos
            .iter()
            .filter(|combo| {
                let contributes = match combo.relevance {
                    ComboRelevance::Helper | ComboRelevance::Contextual => false,
                    ComboRelevance::Standalone => true,
                };
                contributes && combo.axes.contains(&axis)
            })
            .collect(),
        // The estimator counts pair sources only for mass land denial.
        BracketAxis::GameChangers
        | BracketAxis::PermanentFastMana
        | BracketAxis::ExtraTurns
        | BracketAxis::EfficientTutors => Vec::new(),
    }
}

/// Adds each axis's [`combo_contributions`] to its reading: one count per pair, the pair
/// itself, and each piece name not already contributing.
fn contribute_combo_axes(combos: &[ComboMatch], axes: &mut BTreeMap<BracketAxis, AxisReading>) {
    use strum::IntoEnumIterator;

    for axis in BracketAxis::iter() {
        let relevant = combo_contributions(combos, axis);
        let reading = axes.entry(axis).or_default();
        reading.combo_pairs.extend(relevant.iter().map(|combo| {
            [
                combo.pieces[0].display.clone(),
                combo.pieces[1].display.clone(),
            ]
        }));

        for combo in relevant {
            reading.count = reading.count.saturating_add(1);
            for piece in &combo.pieces {
                if !reading
                    .contributing
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&piece.display))
                {
                    reading.contributing.push(piece.display.clone());
                }
            }
        }
    }
}

/// Smallest `d >= 0` that makes the rule fire, or `None` if additions cannot.
fn cards_until_fired(rule: &FloorRule, observed: u8) -> Option<u8> {
    (0..=(u8::MAX - observed)).find(|d| {
        rule.comparator
            .evaluate(i32::from(observed + d), i32::from(rule.threshold))
    })
}

/// Smallest `d >= 1` whose removal stops a fired rule from firing, or `None` if
/// removals cannot. The mirror of [`cards_until_fired`].
pub(crate) fn cards_until_cleared(
    comparator: Comparator,
    threshold: u8,
    observed: u8,
) -> Option<u8> {
    (1..=observed).find(|d| !comparator.evaluate(i32::from(observed - d), i32::from(threshold)))
}

/// Evaluates every cited floor rule and composes the maximum fired floor.
fn decide_tier(
    readings: &BTreeMap<BracketAxis, AxisReading>,
) -> (CommanderBracketTier, Vec<BracketCheck>) {
    let mut floor = BASE_FLOOR;
    let mut checks = Vec::with_capacity(FLOOR_RULES.len());
    for rule in FLOOR_RULES {
        let reading = readings.get(&rule.axis);
        let observed = reading.map_or(0, |value| value.count);
        let fired = rule
            .comparator
            .evaluate(i32::from(observed), i32::from(rule.threshold));
        if fired && rule.floor.as_u8() > floor.as_u8() {
            floor = rule.floor;
        }
        checks.push(BracketCheck {
            axis: rule.axis,
            comparator: rule.comparator,
            threshold: rule.threshold,
            floor: rule.floor,
            observed,
            outcome: if fired {
                BracketCheckOutcome::Fired
            } else {
                BracketCheckOutcome::Clear {
                    cards_until_fired: cards_until_fired(rule, observed),
                }
            },
            official_line: rule.official_line.to_string(),
            source_document: rule.source.document.to_string(),
            source_published: rule.source.published.to_string(),
            source_url: rule.source.url.to_string(),
            evidence: reading.map_or_else(Vec::new, |value| value.contributing.clone()),
        });
    }
    (floor, checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::bracket_lists::{BracketCardClass, BracketLists};
    use crate::database::{BracketSignals, CardDatabase};
    use crate::game::deck_loading::PlayerDeckList;
    use strum::IntoEnumIterator;

    #[test]
    fn a_declaration_below_the_estimate_is_final() {
        assert_eq!(
            effective_tier(
                Some(CommanderBracketTier::Core),
                Some(CommanderBracketTier::Optimized)
            )
            .tier(),
            CommanderBracketTier::Core
        );
    }

    #[test]
    fn a_declaration_above_the_estimate_is_final() {
        assert_eq!(
            effective_tier(
                Some(CommanderBracketTier::Cedh),
                Some(CommanderBracketTier::Optimized)
            )
            .tier(),
            CommanderBracketTier::Cedh
        );
    }

    #[test]
    fn an_undeclared_deck_plays_at_its_estimate() {
        for estimate in CommanderBracketTier::iter() {
            assert_eq!(effective_tier(None, Some(estimate)).tier(), estimate);
        }
    }

    #[test]
    fn a_deck_with_neither_plays_at_core() {
        assert_eq!(
            effective_tier(None, None).tier(),
            CommanderBracketTier::Core
        );
        assert_eq!(
            effective_tier(Some(CommanderBracketTier::Exhibition), None).tier(),
            CommanderBracketTier::Exhibition
        );
    }

    fn db_with_signals(entries: &[(&str, BracketSignals)]) -> CardDatabase {
        let mass_land_denial: Vec<&str> = entries
            .iter()
            .filter(|(_, signals)| signals.mass_land_denial)
            .map(|(name, _)| *name)
            .collect();
        let extra_turns: Vec<&str> = entries
            .iter()
            .filter(|(_, signals)| signals.extra_turn)
            .map(|(name, _)| *name)
            .collect();
        let efficient_tutors: Vec<&str> = entries
            .iter()
            .filter(|(_, signals)| signals.efficient_tutor)
            .map(|(name, _)| *name)
            .collect();
        let mut db = CardDatabase::default().with_bracket_lists(BracketLists::from_pairs(
            "test-1",
            &[
                (
                    BracketCardClass::MassLandSweepers,
                    mass_land_denial.as_slice(),
                ),
                (BracketCardClass::ExtraTurns, extra_turns.as_slice()),
                (
                    BracketCardClass::EfficientTutors,
                    efficient_tutors.as_slice(),
                ),
            ],
        ));
        db.bracket_signals_by_name = entries
            .iter()
            .map(|(name, signals)| (name.to_lowercase(), *signals))
            .collect();
        db
    }

    fn deck(commander: Vec<&str>, main: Vec<&str>) -> PlayerDeckList {
        PlayerDeckList {
            commander: commander.into_iter().map(String::from).collect(),
            main_deck: main.into_iter().map(String::from).collect(),
            sideboard: Vec::new(),
            ..Default::default()
        }
    }

    const CARD_DATA_WITH_KNOWN_FACES: &str = r#"{
        "known commander": {
            "name": "Known Commander", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [], "static_abilities": [],
            "replacements": [], "keywords": []
        },
        "forest": {
            "name": "Forest", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": ["Basic"], "core_types": ["Land"], "subtypes": ["Forest"] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [], "static_abilities": [],
            "replacements": [], "keywords": []
        },
        "smothering tithe": {
            "name": "Smothering Tithe", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Enchantment"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [], "static_abilities": [],
            "replacements": [], "keywords": [],
            "bracket_signals": { "game_changer": true }
        }
    }"#;

    fn db_with_known_faces() -> CardDatabase {
        CardDatabase::from_json_str(CARD_DATA_WITH_KNOWN_FACES)
            .unwrap()
            .with_bracket_lists(BracketLists::from_pairs("faces-1", &[]))
    }

    /// A stale export that predates the Permanent Fast Mana field: no record
    /// stamps it, while one record (Consecrated Sphinx) carries a stale
    /// `game_changer` stamp the bundled lists override.
    const CARD_DATA_WITHOUT_PFM_FIELD: &str = r#"{
        "known commander": {
            "name": "Known Commander", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "ancient tomb": {
            "name": "Ancient Tomb", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Land"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "chrome mox": {
            "name": "Chrome Mox", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Artifact"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "mana vault": {
            "name": "Mana Vault", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Artifact"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "mox diamond": {
            "name": "Mox Diamond", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Artifact"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "consecrated sphinx": {
            "name": "Consecrated Sphinx", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "bracket_signals": {
                "game_changer": true, "mass_land_denial": false,
                "extra_turn": false, "efficient_tutor": false
            }
        },
        "the one ring": {
            "name": "The One Ring", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": ["Legendary"], "core_types": ["Artifact"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": []
        },
        "tergrid, god of fright": {
            "name": "Tergrid, God of Fright", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": ["Legendary"], "core_types": ["Creature"], "subtypes": ["God"] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "scryfall_oracle_id": "8485cfaa-1dbf-432b-b5d0-92a6aa6a329b",
            "face_index": 0
        },
        "tergrid's lantern": {
            "name": "Tergrid's Lantern", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": ["Legendary"], "core_types": ["Artifact"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "scryfall_oracle_id": "8485cfaa-1dbf-432b-b5d0-92a6aa6a329b",
            "face_index": 1
        },
        "emeritus of woe": {
            "name": "Emeritus of Woe", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Creature"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "scryfall_oracle_id": "emeritus-test-oid",
            "face_index": 0
        },
        "demonic tutor [emeritus-test-oid]": {
            "name": "Demonic Tutor", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Sorcery"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "scryfall_oracle_id": "emeritus-test-oid",
            "face_index": 1
        },
        "demonic tutor": {
            "name": "Demonic Tutor", "mana_cost": { "type": "NoCost" },
            "card_type": { "supertypes": [], "core_types": ["Sorcery"], "subtypes": [] },
            "power": null, "toughness": null, "loyalty": null, "defense": null,
            "oracle_text": null, "abilities": [], "triggers": [],
            "static_abilities": [], "replacements": [], "keywords": [],
            "scryfall_oracle_id": "demonic-tutor-test-oid"
        }
    }"#;

    /// An export without the Permanent Fast Mana field cannot suppress the
    /// floors: the bundled lists are the authority, so one fast-mana card
    /// still floors to B4 and four still floor to B5 — while a card the
    /// December update removed (Consecrated Sphinx, still stamped here as it
    /// would be in a stale export) reads clean instead of staying flagged.
    /// The Tergrid assertions run both with the export's recorded face order
    /// and without it (older exports predate the face-order index): the
    /// front-face query must hold either way.
    #[test]
    fn stale_export_without_the_pfm_field_still_floors_fast_mana() {
        let without_face_order = CARD_DATA_WITHOUT_PFM_FIELD
            .replace(",\n            \"face_index\": 0\n", "\n")
            .replace(",\n            \"face_index\": 1\n", "\n");
        assert!(
            !without_face_order.contains("face_index"),
            "the unordered variant must actually drop the field"
        );
        for (label, json) in [
            ("with face order", CARD_DATA_WITHOUT_PFM_FIELD),
            ("without face order", without_face_order.as_str()),
        ] {
            let db = CardDatabase::from_json_str(json).unwrap();
            let one = estimate_bracket(
                &deck(vec!["Known Commander"], vec!["Ancient Tomb"]),
                &db,
                &ComboTable::default(),
            )
            .unwrap();
            assert_eq!(one.tier, CommanderBracketTier::Optimized, "{label}");
            let four = estimate_bracket(
                &deck(
                    vec!["Known Commander"],
                    vec!["Ancient Tomb", "Chrome Mox", "Mana Vault", "Mox Diamond"],
                ),
                &db,
                &ComboTable::default(),
            )
            .unwrap();
            assert_eq!(four.tier, CommanderBracketTier::Cedh, "{label}");
            assert!(
                db.bracket_signals_for("Consecrated Sphinx").is_clean(),
                "a December-removed card stays clean under the authority list ({label})"
            );
            // A supported short name resolves to the curated spelling before
            // the bundled lookup, so both spellings estimate identically even
            // though the export carries no stamps for either.
            let spelled_out = estimate_bracket(
                &deck(vec!["Known Commander"], vec!["The One Ring"]),
                &db,
                &ComboTable::default(),
            )
            .unwrap();
            let shortened = estimate_bracket(
                &deck(vec!["Known Commander"], vec!["One Ring"]),
                &db,
                &ComboTable::default(),
            )
            .unwrap();
            assert_eq!(spelled_out.tier, CommanderBracketTier::Upgraded, "{label}");
            assert_eq!(shortened.tier, spelled_out.tier, "{label}");
            // A back-face spelling queries the bundled list as its front
            // face, so front, back, and combined spellings all report the
            // same B3 with one Game Changer.
            for name in [
                "Tergrid, God of Fright",
                "Tergrid's Lantern",
                "Tergrid, God of Fright // Tergrid's Lantern",
            ] {
                let estimate = estimate_bracket(
                    &deck(vec!["Known Commander"], vec![name]),
                    &db,
                    &ComboTable::default(),
                )
                .unwrap();
                assert_eq!(
                    estimate.tier,
                    CommanderBracketTier::Upgraded,
                    "{label} {name}"
                );
                assert_eq!(
                    estimate.axes[&BracketAxis::GameChangers].count,
                    1,
                    "{label} {name} counts one Game Changer"
                );
            }
        }
    }

    /// Emeritus of Woe's preparation spell shares its name with the listed
    /// Demonic Tutor, a different card, so the export stores it under a
    /// disambiguated `"name [oracle]"` key. The listing is about the separate
    /// card: Emeritus stays clean with or without recorded face order, and
    /// Demonic Tutor itself still counts.
    #[test]
    fn collision_back_does_not_leak_into_the_front_spelling() {
        let without_face_order = CARD_DATA_WITHOUT_PFM_FIELD
            .replace(",\n            \"face_index\": 0\n", "\n")
            .replace(",\n            \"face_index\": 1\n", "\n");
        for (label, json) in [
            ("with face order", CARD_DATA_WITHOUT_PFM_FIELD),
            ("without face order", without_face_order.as_str()),
        ] {
            let db = CardDatabase::from_json_str(json).unwrap();
            assert!(
                db.bracket_signals_for("Emeritus of Woe").is_clean(),
                "{label}: a namesake's listing is not about Emeritus of Woe"
            );
            assert!(
                db.bracket_signals_for("Demonic Tutor").game_changer,
                "{label}: the listed card itself still counts"
            );
            let tier = |name| {
                estimate_bracket(
                    &deck(vec!["Known Commander"], vec![name]),
                    &db,
                    &ComboTable::default(),
                )
                .unwrap()
                .tier
            };
            assert_eq!(
                tier("Emeritus of Woe"),
                CommanderBracketTier::Core,
                "{label}"
            );
            assert_eq!(
                tier("Demonic Tutor"),
                CommanderBracketTier::Upgraded,
                "{label}"
            );
        }
    }

    #[test]
    fn combo_floor_is_none_when_unanswered_or_declared_absent() {
        assert_eq!(combo_declaration_floor(ComboDeclaration::Undeclared), None);
        assert_eq!(
            combo_declaration_floor(ComboDeclaration::NoneIntended),
            None
        );
    }

    const EVERY_WINDOW: [Option<ComboWindow>; 3] = [
        None,
        Some(ComboWindow::EarlyGame),
        Some(ComboWindow::LateGame),
    ];

    #[test]
    fn combo_floor_is_b4_for_every_declared_combo_whatever_its_window() {
        for window in EVERY_WINDOW {
            assert_eq!(
                combo_declaration_floor(ComboDeclaration::Intended { window }),
                Some(CommanderBracketTier::Optimized),
                "B1-B3 bar two-card combos, so window {window:?} floors to B4"
            );
        }
    }

    #[test]
    fn combo_floor_rules_hold_only_the_standalone_row() {
        assert_eq!(COMBO_FLOOR_RULES.len(), 1);
        let rule = &COMBO_FLOOR_RULES[0];
        assert_eq!(rule.trigger, ComboFloorTrigger::StandaloneTwoCard);
        assert_eq!(rule.floor, CommanderBracketTier::Optimized);
        assert_eq!(
            rule.official_line,
            "No two-card combos that create a loop, lock, or win"
        );
        assert_eq!(rule.source.published, "2026-12-14");
        assert_eq!(rule.source.document, "MTG Commander Format");
        assert_eq!(
            rule.source.url,
            "https://magic.wizards.com/en/formats/commander"
        );
        for window in EVERY_WINDOW {
            assert_eq!(
                combo_declaration_rule(ComboDeclaration::Intended { window }).map(|r| r.trigger),
                Some(rule.trigger)
            );
        }
    }

    #[test]
    fn declared_combo_raises_tier_to_b4_whatever_its_window() {
        for window in EVERY_WINDOW {
            let d = PlayerDeckList {
                combo_declaration: ComboDeclaration::Intended { window },
                ..deck(vec!["Cmdr"], vec!["Forest"])
            };
            let estimate =
                estimate_bracket(&d, &db_with_signals(&[]), &ComboTable::default()).unwrap();

            assert_eq!(
                estimate.tier,
                CommanderBracketTier::Optimized,
                "window {window:?}"
            );
            assert_eq!(
                estimate.combo_barometer.floor,
                Some(CommanderBracketTier::Optimized),
                "window {window:?}"
            );
        }
    }

    #[test]
    fn declared_combo_never_lowers_a_higher_card_derived_floor() {
        let db = db_with_signals(&[(
            "Armageddon",
            BracketSignals {
                mass_land_denial: true,
                ..Default::default()
            },
        )]);
        let d = PlayerDeckList {
            combo_declaration: ComboDeclaration::Intended { window: None },
            ..deck(vec!["Cmdr"], vec!["Armageddon"])
        };
        let estimate = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();

        assert_eq!(
            estimate.combo_barometer.floor,
            Some(CommanderBracketTier::Optimized)
        );
        assert_eq!(
            estimate.tier,
            CommanderBracketTier::Cedh,
            "the mass-land-denial floor (B5) is above the declared combo floor (B4)"
        );
        assert_eq!(
            reconcile(CommanderBracketTier::Optimized, &estimate),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Cedh,
                raised_by: vec![BracketAxis::MassLandDenial],
                raised_by_combo_floor: None,
            }
        );
    }

    #[test]
    fn barometer_authority_distinguishes_unanswered_from_declared_absence() {
        let cases = [
            (ComboDeclaration::Undeclared, BarometerAuthority::Unanswered),
            (
                ComboDeclaration::NoneIntended,
                BarometerAuthority::DeckOwner,
            ),
            (
                ComboDeclaration::Intended { window: None },
                BarometerAuthority::DeckOwner,
            ),
        ];

        for (declaration, expected_combo_authority) in cases {
            let d = PlayerDeckList {
                combo_declaration: declaration,
                ..deck(vec!["Cmdr"], vec!["Forest"])
            };
            let estimate =
                estimate_bracket(&d, &db_with_signals(&[]), &ComboTable::default()).unwrap();

            assert_eq!(estimate.barometers.len(), 4);
            assert_eq!(
                estimate.barometers[&Barometer::TwoCardCombos],
                expected_combo_authority
            );
            for barometer in [
                Barometer::GameChangers,
                Barometer::ExtraTurns,
                Barometer::MassLandDenial,
            ] {
                assert_eq!(estimate.barometers[&barometer], BarometerAuthority::Engine);
            }

            if declaration == ComboDeclaration::Undeclared {
                let value = serde_json::to_value(&estimate).unwrap();
                assert_eq!(
                    value["combo_barometer"],
                    serde_json::json!({
                        "declaration": { "kind": "undeclared" },
                        "floor": null,
                    })
                );
                assert_eq!(
                    value["barometers"],
                    serde_json::json!({
                        "extra_turns": "engine",
                        "game_changers": "engine",
                        "mass_land_denial": "engine",
                        "two_card_combos": "unanswered",
                    })
                );
            }
        }
    }

    #[test]
    fn combo_declaration_round_trips_through_json() {
        let declarations = [
            ComboDeclaration::Undeclared,
            ComboDeclaration::NoneIntended,
            ComboDeclaration::Intended { window: None },
            ComboDeclaration::Intended {
                window: Some(ComboWindow::EarlyGame),
            },
            ComboDeclaration::Intended {
                window: Some(ComboWindow::LateGame),
            },
        ];

        for declaration in declarations {
            let json = serde_json::to_string(&declaration).unwrap();
            assert_eq!(
                serde_json::from_str::<ComboDeclaration>(&json).unwrap(),
                declaration
            );
        }
        assert_eq!(
            serde_json::from_str::<ComboDeclaration>(r#"{"kind":"intended"}"#).unwrap(),
            ComboDeclaration::Intended { window: None }
        );
        assert_eq!(
            serde_json::to_string(&ComboDeclaration::Undeclared).unwrap(),
            r#"{"kind":"undeclared"}"#
        );
        assert_eq!(
            serde_json::to_string(&ComboDeclaration::Intended {
                window: Some(ComboWindow::EarlyGame),
            })
            .unwrap(),
            r#"{"kind":"intended","window":"early_game"}"#
        );
        assert_eq!(
            serde_json::from_str::<ComboDeclaration>(r#"{"kind":"intended","window":"late_game"}"#)
                .unwrap(),
            ComboDeclaration::Intended {
                window: Some(ComboWindow::LateGame),
            }
        );
    }

    #[test]
    fn empty_deck_returns_none() {
        let db = CardDatabase::default();
        let d = deck(vec![], vec![]);
        assert!(estimate_bracket(&d, &db, &ComboTable::default()).is_none());
    }

    #[test]
    fn no_commander_returns_none() {
        let db = CardDatabase::default();
        let d = deck(vec![], vec!["Forest", "Island"]);
        assert!(estimate_bracket(&d, &db, &ComboTable::default()).is_none());
    }

    #[test]
    fn clean_deck_is_base_floor_core() {
        let db = db_with_signals(&[]);
        let d = deck(vec!["Atraxa, Praetors' Voice"], vec!["Forest", "Island"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Core);
        assert!(e
            .axes
            .values()
            .all(|reading| reading.count == 0 && reading.contributing.is_empty()));
        assert!(e
            .checks
            .iter()
            .all(|check| matches!(check.outcome, BracketCheckOutcome::Clear { .. })));
    }

    #[test]
    fn one_game_changer_forces_b3() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Atraxa, Praetors' Voice"], vec!["Smothering Tithe"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Upgraded);
        assert_eq!(e.axes[&BracketAxis::GameChangers].count, 1);
        assert!(e
            .checks
            .iter()
            .any(|check| check.axis == BracketAxis::GameChangers
                && check.threshold == 1
                && check.outcome == BracketCheckOutcome::Fired));
    }

    #[test]
    fn companion_card_is_counted() {
        let db = db_with_signals(&[(
            "Lutri, the Spellchaser",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let d = PlayerDeckList {
            companion: vec!["Lutri, the Spellchaser".to_string()],
            ..deck(vec!["Cmdr"], vec!["Forest"])
        };
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();

        assert_eq!(e.tier, CommanderBracketTier::Upgraded);
        assert_eq!(
            e.axes[&BracketAxis::GameChangers].contributing,
            vec!["Lutri, the Spellchaser"]
        );
    }

    #[test]
    fn signature_spell_card_is_counted() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let d = PlayerDeckList {
            signature_spell: vec!["Smothering Tithe".to_string()],
            ..deck(vec!["Cmdr"], vec!["Forest"])
        };
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();

        assert_eq!(e.tier, CommanderBracketTier::Upgraded);
        assert_eq!(
            e.axes[&BracketAxis::GameChangers].contributing,
            vec!["Smothering Tithe"]
        );
    }

    #[test]
    fn sideboard_card_is_not_counted() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let d = PlayerDeckList {
            sideboard: vec!["Smothering Tithe".to_string()],
            ..deck(vec!["Cmdr"], vec!["Forest"])
        };
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();

        assert_eq!(e.tier, BASE_FLOOR);
        assert!(e.axes[&BracketAxis::GameChangers].contributing.is_empty());
    }

    #[test]
    fn variant_format_decks_are_not_counted() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let excluded_card = vec!["Smothering Tithe".to_string()];
        let d = PlayerDeckList {
            attraction_deck: excluded_card.clone(),
            planar_deck: excluded_card.clone(),
            scheme_deck: excluded_card.clone(),
            contraption_deck: excluded_card.clone(),
            sticker_sheets: excluded_card,
            ..deck(vec!["Cmdr"], vec!["Forest"])
        };
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();

        assert_eq!(e.tier, BASE_FLOOR);
        assert!(e.axes[&BracketAxis::GameChangers].contributing.is_empty());
    }

    #[test]
    fn four_game_changers_forces_b4() {
        let sig = BracketSignals {
            game_changer: true,
            ..Default::default()
        };
        let db = db_with_signals(&[("A", sig), ("B", sig), ("C", sig), ("D", sig)]);
        let d = deck(vec!["Cmdr"], vec!["A", "B", "C", "D"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Optimized);
        assert_eq!(e.axes[&BracketAxis::GameChangers].count, 4);
    }

    #[test]
    fn any_mass_land_denial_forces_b5() {
        let db = db_with_signals(&[(
            "Armageddon",
            BracketSignals {
                mass_land_denial: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Cmdr"], vec!["Armageddon"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Cedh);
    }

    #[test]
    fn one_extra_turn_card_raises_nothing() {
        let db = db_with_signals(&[(
            "Time Warp",
            BracketSignals {
                extra_turn: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Cmdr"], vec!["Time Warp"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.axes[&BracketAxis::ExtraTurns].count, 1);
        assert_eq!(e.tier, CommanderBracketTier::Core);
        assert!(e
            .checks
            .iter()
            .all(|check| check.outcome != BracketCheckOutcome::Fired));
        let extra_turn_check = e
            .checks
            .iter()
            .find(|check| check.axis == BracketAxis::ExtraTurns)
            .expect("the extra-turns row is evaluated");
        assert_eq!(extra_turn_check.threshold, 2);
        assert_eq!(
            extra_turn_check.outcome,
            BracketCheckOutcome::Clear {
                cards_until_fired: Some(1)
            }
        );
    }

    #[test]
    fn two_extra_turn_cards_force_b4() {
        let sig = BracketSignals {
            extra_turn: true,
            ..Default::default()
        };
        let db = db_with_signals(&[("Time Warp", sig), ("Temporal Manipulation", sig)]);
        let d = deck(vec!["Cmdr"], vec!["Time Warp", "Temporal Manipulation"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Optimized);
        assert_eq!(
            reconcile(CommanderBracketTier::Upgraded, &e),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Optimized,
                raised_by: vec![BracketAxis::ExtraTurns],
                raised_by_combo_floor: None,
            }
        );
    }

    /// Mox Diamond, Chrome Mox, Mana Vault and Ancient Tomb are on both the 2026-12-14
    /// Game Changers list and its Permanent Fast Mana category.
    const PERMANENT_FAST_MANA: [&str; 4] =
        ["Mox Diamond", "Chrome Mox", "Mana Vault", "Ancient Tomb"];

    /// 2026-12-14 Game Changers on no other curated list (not Permanent Fast Mana, not
    /// efficient tutors).
    const OTHER_GAME_CHANGERS: [&str; 7] = [
        "Rhystic Study",
        "Cyclonic Rift",
        "Smothering Tithe",
        "Necropotence",
        "Mana Drain",
        "The One Ring",
        "Fierce Guardianship",
    ];

    fn permanent_fast_mana_signals() -> BracketSignals {
        BracketSignals {
            game_changer: true,
            permanent_fast_mana: true,
            ..Default::default()
        }
    }

    fn game_changer_signals() -> BracketSignals {
        BracketSignals {
            game_changer: true,
            ..Default::default()
        }
    }

    #[test]
    fn one_permanent_fast_mana_card_forces_b4_and_sol_ring_does_not() {
        let db = db_with_signals(&[("Mox Diamond", permanent_fast_mana_signals())]);
        let e = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Mox Diamond"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Optimized);
        let fired: Vec<(BracketAxis, CommanderBracketTier)> = e
            .checks
            .iter()
            .filter(|check| check.outcome == BracketCheckOutcome::Fired)
            .map(|check| (check.axis, check.floor))
            .collect();
        assert_eq!(
            fired,
            vec![
                (BracketAxis::GameChangers, CommanderBracketTier::Upgraded),
                (
                    BracketAxis::PermanentFastMana,
                    CommanderBracketTier::Optimized
                ),
            ]
        );
        assert_eq!(
            reconcile(CommanderBracketTier::Upgraded, &e),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Optimized,
                raised_by: vec![BracketAxis::PermanentFastMana],
                raised_by_combo_floor: None,
            }
        );

        // Sol Ring is on no list: "Sol Ring is not a Game Changer and is not counted as
        // Permanent Fast Mana." (MTG Commander Format page, 2026-12-14).
        let sol_ring = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Sol Ring"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(sol_ring.tier, CommanderBracketTier::Core);
        assert_eq!(sol_ring.axes[&BracketAxis::GameChangers].count, 0);
        assert_eq!(sol_ring.axes[&BracketAxis::PermanentFastMana].count, 0);
    }

    #[test]
    fn three_permanent_fast_mana_stay_b4_four_force_b5() {
        let entries: Vec<(&str, BracketSignals)> = PERMANENT_FAST_MANA
            .iter()
            .map(|name| (*name, permanent_fast_mana_signals()))
            .collect();
        let db = db_with_signals(&entries);

        let three = estimate_bracket(
            &deck(vec!["Cmdr"], PERMANENT_FAST_MANA[..3].to_vec()),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(three.axes[&BracketAxis::PermanentFastMana].count, 3);
        assert_eq!(three.tier, CommanderBracketTier::Optimized);

        let four = estimate_bracket(
            &deck(vec!["Cmdr"], PERMANENT_FAST_MANA.to_vec()),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(four.tier, CommanderBracketTier::Cedh);
        let check = |axis: BracketAxis, threshold: u8| {
            four.checks
                .iter()
                .find(|check| check.axis == axis && check.threshold == threshold)
                .expect("row is evaluated")
                .outcome
        };
        assert_eq!(
            check(BracketAxis::PermanentFastMana, 4),
            BracketCheckOutcome::Fired
        );
        assert_eq!(
            check(BracketAxis::GameChangers, 7),
            BracketCheckOutcome::Clear {
                cards_until_fired: Some(3)
            }
        );
    }

    #[test]
    fn six_game_changers_stay_b4_seven_force_b5() {
        let entries: Vec<(&str, BracketSignals)> = OTHER_GAME_CHANGERS
            .iter()
            .map(|name| (*name, game_changer_signals()))
            .collect();
        let db = db_with_signals(&entries);

        let six = estimate_bracket(
            &deck(vec!["Cmdr"], OTHER_GAME_CHANGERS[..6].to_vec()),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(six.axes[&BracketAxis::GameChangers].count, 6);
        assert_eq!(six.tier, CommanderBracketTier::Optimized);

        let seven = estimate_bracket(
            &deck(vec!["Cmdr"], OTHER_GAME_CHANGERS.to_vec()),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(seven.tier, CommanderBracketTier::Cedh);
        assert_eq!(
            reconcile(CommanderBracketTier::Optimized, &seven),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Cedh,
                raised_by: vec![BracketAxis::GameChangers],
                raised_by_combo_floor: None,
            }
        );
    }

    #[test]
    fn floor_rules_encode_the_2026_12_14_table() {
        let format_page = "https://magic.wizards.com/en/formats/commander";
        let update = "https://magic.wizards.com/en/news/announcements/\
                      commander-brackets-beta-update-december-14-2026";
        let b3 = "Bracket 3: 0 - 3 Game Changers, none from the Permanent Fast Mana category";
        let b4 =
            "Bracket 4: 0 - 6 Game Changers, up to three from the Permanent Fast Mana category";
        let expected = [
            (
                BracketAxis::GameChangers,
                1,
                CommanderBracketTier::Upgraded,
                "Brackets 1 and 2: no Game Changers",
                format_page,
            ),
            (
                BracketAxis::GameChangers,
                4,
                CommanderBracketTier::Optimized,
                b3,
                format_page,
            ),
            (
                BracketAxis::GameChangers,
                7,
                CommanderBracketTier::Cedh,
                b4,
                format_page,
            ),
            (
                BracketAxis::PermanentFastMana,
                1,
                CommanderBracketTier::Optimized,
                b3,
                format_page,
            ),
            (
                BracketAxis::PermanentFastMana,
                4,
                CommanderBracketTier::Cedh,
                b4,
                format_page,
            ),
            (
                BracketAxis::MassLandDenial,
                1,
                CommanderBracketTier::Cedh,
                "No mass land denial",
                format_page,
            ),
            (
                BracketAxis::ExtraTurns,
                2,
                CommanderBracketTier::Optimized,
                "A good basic heuristic for this is whether you have more than one \
                 extra-turn card in your deck.",
                update,
            ),
        ];
        assert_eq!(FLOOR_RULES.len(), expected.len());
        for (rule, (axis, threshold, floor, line, url)) in FLOOR_RULES.iter().zip(expected) {
            assert_eq!(rule.axis, axis);
            assert_eq!(rule.comparator, Comparator::GE);
            assert_eq!(rule.threshold, threshold);
            assert_eq!(rule.floor, floor);
            assert_eq!(rule.official_line, line);
            assert_eq!(rule.source.url, url);
            assert_eq!(rule.source.published, "2026-12-14");
        }
        assert_eq!(
            FLOOR_RULES[6].source.document,
            "Commander Brackets Beta Update"
        );
        assert_eq!(FLOOR_RULES[0].source.document, "MTG Commander Format");
    }

    #[test]
    fn overlapping_lists_register_on_every_matching_axis() {
        let db = db_with_signals(&[(
            "Demonic Tutor",
            BracketSignals {
                game_changer: true,
                efficient_tutor: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Cmdr"], vec!["Demonic Tutor"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.axes[&BracketAxis::GameChangers].count, 1);
        assert_eq!(e.axes[&BracketAxis::EfficientTutors].count, 1);
        assert_eq!(e.tier, CommanderBracketTier::Upgraded);
        assert_eq!(
            e.axes[&BracketAxis::GameChangers].contributing,
            vec!["Demonic Tutor"]
        );
        assert_eq!(
            e.axes[&BracketAxis::EfficientTutors].contributing,
            vec!["Demonic Tutor"]
        );
    }

    /// Every card the B5-reachability cases name, stamped with its real 2026-12-14 list
    /// membership.
    fn db_with_real_bracket_cards() -> CardDatabase {
        let extra_turn = BracketSignals {
            extra_turn: true,
            ..Default::default()
        };
        let mut entries: Vec<(&str, BracketSignals)> = vec![
            (
                "Armageddon",
                BracketSignals {
                    mass_land_denial: true,
                    ..Default::default()
                },
            ),
            ("Time Warp", extra_turn),
            ("Temporal Manipulation", extra_turn),
            ("Capture of Jingzhou", extra_turn),
            (
                "Enlightened Tutor",
                BracketSignals {
                    game_changer: true,
                    efficient_tutor: true,
                    ..Default::default()
                },
            ),
        ];
        entries.extend(
            PERMANENT_FAST_MANA
                .iter()
                .map(|name| (*name, permanent_fast_mana_signals())),
        );
        entries.extend(
            OTHER_GAME_CHANGERS
                .iter()
                .map(|name| (*name, game_changer_signals())),
        );
        db_with_signals(&entries)
    }

    #[test]
    fn b5_is_reachable_only_by_breaching_a_b4_ceiling() {
        let db = db_with_real_bracket_cards();
        let all_axes = vec![
            "Armageddon",
            "Time Warp",
            "Temporal Manipulation",
            "Mox Diamond",
            "Chrome Mox",
            "Mana Vault",
            "Ancient Tomb",
            "Rhystic Study",
            "Cyclonic Rift",
            "Smothering Tithe",
            "Enlightened Tutor",
        ];
        let undeclared = ComboDeclaration::Undeclared;
        let cases: Vec<(&str, Vec<&str>, ComboDeclaration, CommanderBracketTier)> = vec![
            (
                "seven non-PFM Game Changers",
                OTHER_GAME_CHANGERS.to_vec(),
                undeclared,
                CommanderBracketTier::Cedh,
            ),
            (
                "six non-PFM Game Changers",
                OTHER_GAME_CHANGERS[..6].to_vec(),
                undeclared,
                CommanderBracketTier::Optimized,
            ),
            (
                "four Permanent Fast Mana",
                PERMANENT_FAST_MANA.to_vec(),
                undeclared,
                CommanderBracketTier::Cedh,
            ),
            (
                "three Permanent Fast Mana",
                PERMANENT_FAST_MANA[..3].to_vec(),
                undeclared,
                CommanderBracketTier::Optimized,
            ),
            (
                "one mass land denial card",
                vec!["Armageddon"],
                undeclared,
                CommanderBracketTier::Cedh,
            ),
            (
                "every axis at once",
                all_axes,
                undeclared,
                CommanderBracketTier::Cedh,
            ),
            (
                "three extra-turn cards",
                vec!["Time Warp", "Temporal Manipulation", "Capture of Jingzhou"],
                undeclared,
                CommanderBracketTier::Optimized,
            ),
            (
                "a declared combo and no listed cards",
                vec!["Forest"],
                ComboDeclaration::Intended { window: None },
                CommanderBracketTier::Optimized,
            ),
        ];
        for (label, main, combo_declaration, expected) in cases {
            let d = PlayerDeckList {
                combo_declaration,
                ..deck(vec!["Cmdr"], main)
            };
            let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
            assert_eq!(e.tier, expected, "{label}");
        }
    }

    #[test]
    fn cedh_declaration_over_optimized_floor_is_at_or_above() {
        let db = db_with_real_bracket_cards();
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], OTHER_GAME_CHANGERS[..4].to_vec()),
            &db,
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
        assert_eq!(
            reconcile(CommanderBracketTier::Cedh, &estimate),
            DeclarationVerdict::AtOrAboveFloor
        );
    }

    #[test]
    fn declaration_equal_to_floor_is_at_or_above() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Smothering Tithe"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(estimate.tier, CommanderBracketTier::Upgraded);
        assert_eq!(
            reconcile(CommanderBracketTier::Upgraded, &estimate),
            DeclarationVerdict::AtOrAboveFloor
        );
    }

    #[test]
    fn declaration_below_floor_reports_floor_and_axes() {
        let db = db_with_signals(&[(
            "Armageddon",
            BracketSignals {
                mass_land_denial: true,
                ..Default::default()
            },
        )]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Armageddon"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(
            reconcile(CommanderBracketTier::Core, &estimate),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Cedh,
                raised_by: vec![BracketAxis::MassLandDenial],
                raised_by_combo_floor: None,
            }
        );
    }

    #[test]
    fn exhibition_over_the_unraised_base_floor_is_at_or_above() {
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Forest"]),
            &db_with_signals(&[]),
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(estimate.tier, BASE_FLOOR);
        assert_eq!(
            reconcile(CommanderBracketTier::Exhibition, &estimate),
            DeclarationVerdict::AtOrAboveFloor
        );
    }

    #[test]
    fn a_declaration_under_the_owners_declared_combo_floor_is_below_it() {
        let mut combo_deck = deck(vec!["Cmdr"], vec!["Forest"]);
        combo_deck.combo_declaration = ComboDeclaration::Intended { window: None };
        let estimate =
            estimate_bracket(&combo_deck, &db_with_signals(&[]), &ComboTable::default()).unwrap();

        assert_eq!(estimate.tier, CommanderBracketTier::Optimized);
        for declared in [CommanderBracketTier::Core, CommanderBracketTier::Upgraded] {
            assert_eq!(
                reconcile(declared, &estimate),
                DeclarationVerdict::BelowFloor {
                    floor: CommanderBracketTier::Optimized,
                    raised_by: Vec::new(),
                    raised_by_combo_floor: None,
                },
                "B1-B3 bar two-card combos, so {declared:?} sits under the B4 floor"
            );
        }
        assert_eq!(
            reconcile(CommanderBracketTier::Optimized, &estimate),
            DeclarationVerdict::AtOrAboveFloor
        );
    }

    #[test]
    fn exhibition_over_one_extra_turn_card_is_at_or_above() {
        let db = db_with_real_bracket_cards();
        // Brackets 1 and 2 allow "0 - 1 intentional extra turns".
        let one = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Time Warp"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(one.axes[&BracketAxis::ExtraTurns].count, 1);
        assert_eq!(
            reconcile(CommanderBracketTier::Exhibition, &one),
            DeclarationVerdict::AtOrAboveFloor
        );

        let two = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Time Warp", "Temporal Manipulation"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(
            reconcile(CommanderBracketTier::Upgraded, &two),
            DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Optimized,
                raised_by: vec![BracketAxis::ExtraTurns],
                raised_by_combo_floor: None,
            }
        );
    }

    #[test]
    fn declaration_above_floor_is_at_or_above() {
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Forest"]),
            &db_with_signals(&[]),
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(estimate.tier, CommanderBracketTier::Core);
        assert_eq!(
            reconcile(CommanderBracketTier::Optimized, &estimate),
            DeclarationVerdict::AtOrAboveFloor
        );
    }

    #[test]
    fn undeclared_request_yields_no_verdict() {
        let request = BracketEstimateRequest {
            deck: deck(vec!["Cmdr"], vec!["Forest"]),
            declared_tier: None,
        };
        let estimate =
            estimate_bracket_for_request(&request, &db_with_signals(&[]), &ComboTable::default())
                .unwrap();

        assert_eq!(estimate.declaration, None);
    }

    #[test]
    fn request_missing_declared_tier_deserializes_to_none_not_core() {
        let request: BracketEstimateRequest =
            serde_json::from_str(r#"{"deck":{"main_deck":[],"commander":["Cmdr"]}}"#).unwrap();
        let bare_deck: PlayerDeckList =
            serde_json::from_str(r#"{"main_deck":[],"commander":["Cmdr"]}"#).unwrap();

        assert_eq!(request.declared_tier, None);
        assert_eq!(bare_deck.bracket_tier, None);
    }

    #[test]
    fn verdict_wire_shape_is_internally_tagged() {
        assert_eq!(
            serde_json::to_value(DeclarationVerdict::AtOrAboveFloor).unwrap(),
            serde_json::json!({ "kind": "at_or_above_floor" })
        );
        assert_eq!(
            serde_json::to_value(DeclarationVerdict::BelowFloor {
                floor: CommanderBracketTier::Optimized,
                raised_by: vec![BracketAxis::MassLandDenial],
                raised_by_combo_floor: None,
            })
            .unwrap(),
            serde_json::json!({
                "kind": "below_floor",
                "floor": "optimized",
                "raised_by": ["mass_land_denial"],
                "raised_by_combo_floor": null,
            })
        );
    }

    #[test]
    fn contributing_cards_listed_per_axis() {
        let db = db_with_signals(&[
            (
                "Smothering Tithe",
                BracketSignals {
                    game_changer: true,
                    ..Default::default()
                },
            ),
            (
                "Cyclonic Rift",
                BracketSignals {
                    game_changer: true,
                    ..Default::default()
                },
            ),
            (
                "Demonic Tutor",
                BracketSignals {
                    efficient_tutor: true,
                    ..Default::default()
                },
            ),
        ]);
        let d = deck(
            vec!["Cmdr"],
            vec!["Smothering Tithe", "Cyclonic Rift", "Demonic Tutor"],
        );
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(
            e.axes[&BracketAxis::GameChangers].contributing,
            vec!["Smothering Tithe", "Cyclonic Rift"]
        );
        assert_eq!(
            e.axes[&BracketAxis::EfficientTutors].contributing,
            vec!["Demonic Tutor"]
        );
    }

    #[test]
    fn determinism_same_inputs_same_estimate() {
        let db = db_with_signals(&[(
            "Demonic Tutor",
            BracketSignals {
                efficient_tutor: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Cmdr"], vec!["Demonic Tutor"]);
        let a = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        let b = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn data_version_is_passed_through() {
        let db = db_with_signals(&[]);
        let d = deck(vec!["Cmdr"], vec!["Forest"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.data_version, "test-1");
    }

    #[test]
    fn signal_on_commander_card_is_counted() {
        let db = db_with_signals(&[(
            "Braids, Cabal Minion",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let d = deck(vec!["Braids, Cabal Minion"], vec!["Forest", "Forest"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.axes[&BracketAxis::GameChangers].count, 1);
        assert_eq!(e.tier, CommanderBracketTier::Upgraded);
    }

    #[test]
    fn highest_axis_wins_and_checks_recorded_per_rule() {
        let db = db_with_signals(&[
            (
                "Smothering Tithe",
                BracketSignals {
                    game_changer: true,
                    ..Default::default()
                },
            ),
            (
                "Armageddon",
                BracketSignals {
                    mass_land_denial: true,
                    ..Default::default()
                },
            ),
        ]);
        let d = deck(vec!["Cmdr"], vec!["Smothering Tithe", "Armageddon"]);
        let e = estimate_bracket(&d, &db, &ComboTable::default()).unwrap();
        assert_eq!(e.tier, CommanderBracketTier::Cedh, "MLD pushes to B5");
        assert_eq!(e.checks.len(), FLOOR_RULES.len());
        assert_eq!(e.checks.len(), 7);
        assert!(e
            .checks
            .iter()
            .any(|check| check.axis == BracketAxis::MassLandDenial
                && check.floor == CommanderBracketTier::Cedh
                && check.outcome == BracketCheckOutcome::Fired));
        assert!(e
            .checks
            .iter()
            .any(|check| check.axis == BracketAxis::GameChangers
                && check.floor == CommanderBracketTier::Upgraded
                && check.outcome == BracketCheckOutcome::Fired));
    }

    #[test]
    fn every_axis_is_present_even_at_zero() {
        use strum::IntoEnumIterator;

        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Forest"]),
            &db_with_signals(&[]),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.axes.len(), BracketAxis::iter().count());
        for axis in BracketAxis::iter() {
            let reading = &estimate.axes[&axis];
            assert_eq!(reading.count, 0);
            assert!(reading.contributing.is_empty());
        }
    }

    #[test]
    fn tutors_are_counted_but_force_no_floor() {
        let tutor = BracketSignals {
            efficient_tutor: true,
            ..Default::default()
        };
        let names = [
            "Tutor 1", "Tutor 2", "Tutor 3", "Tutor 4", "Tutor 5", "Tutor 6", "Tutor 7", "Tutor 8",
            "Tutor 9", "Tutor 10",
        ];
        let entries: Vec<(&str, BracketSignals)> =
            names.iter().map(|name| (*name, tutor)).collect();
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], names.to_vec()),
            &db_with_signals(&entries),
            &ComboTable::default(),
        )
        .unwrap();

        assert_eq!(estimate.tier, BASE_FLOOR);
        assert_eq!(estimate.axes[&BracketAxis::EfficientTutors].count, 10);
        assert!(estimate
            .checks
            .iter()
            .all(|check| check.axis != BracketAxis::EfficientTutors));
    }

    #[test]
    fn every_rule_emits_a_check_row() {
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Forest"]),
            &db_with_signals(&[]),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.checks.len(), FLOOR_RULES.len());
        assert!(estimate
            .checks
            .iter()
            .all(|check| matches!(check.outcome, BracketCheckOutcome::Clear { .. })));
    }

    #[test]
    fn clear_row_reports_cards_until_fired() {
        let signal = BracketSignals {
            game_changer: true,
            ..Default::default()
        };
        let db = db_with_signals(&[("A", signal), ("B", signal), ("C", signal)]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["A", "B", "C"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        let row = estimate
            .checks
            .iter()
            .find(|check| check.axis == BracketAxis::GameChangers && check.threshold == 4)
            .unwrap();
        assert_eq!(
            row.outcome,
            BracketCheckOutcome::Clear {
                cards_until_fired: Some(1)
            }
        );
    }

    #[test]
    fn three_game_changer_rules_present() {
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec![]),
            &db_with_signals(&[]),
            &ComboTable::default(),
        )
        .unwrap();
        let thresholds: Vec<u8> = estimate
            .checks
            .iter()
            .filter(|check| check.axis == BracketAxis::GameChangers)
            .map(|check| check.threshold)
            .collect();
        assert_eq!(thresholds, [1, 4, 7]);
    }

    #[test]
    fn every_floor_rule_cites_a_source() {
        for rule in FLOOR_RULES {
            let published = rule.source.published.as_bytes();
            assert!(!rule.official_line.is_empty());
            assert!(!rule.source.document.is_empty());
            assert!(!rule.source.url.is_empty());
            assert_eq!(published.len(), 10);
            assert!(published
                .iter()
                .enumerate()
                .all(|(index, byte)| matches!(index, 4 | 7) && *byte == b'-'
                    || !matches!(index, 4 | 7) && byte.is_ascii_digit()));
        }
    }

    /// `bracket_explanation::card_rule_reason` relies on both for every fired row, so a
    /// row that breaks one fails here instead of panicking the WASM worker.
    #[test]
    fn every_floor_rule_has_a_tier_below_and_clears_by_removing_cards() {
        for rule in FLOOR_RULES {
            assert!(
                rule.floor.below().is_some(),
                "{:?} >= {} raises to {:?}, which has no tier below it",
                rule.axis,
                rule.threshold,
                rule.floor
            );
            let firing = cards_until_fired(rule, 0)
                .unwrap_or_else(|| panic!("{:?} >= {} never fires", rule.axis, rule.threshold));
            for observed in firing..=u8::MAX {
                if rule
                    .comparator
                    .evaluate(i32::from(observed), i32::from(rule.threshold))
                {
                    assert!(
                        cards_until_cleared(rule.comparator, rule.threshold, observed).is_some(),
                        "{:?} {:?} {} fired at {observed} but removals cannot clear it",
                        rule.axis,
                        rule.comparator,
                        rule.threshold
                    );
                }
            }
        }
    }

    /// The panel keys a reason by floor and axis (or trigger kind), which is unique
    /// only while no two rows share them.
    #[test]
    fn floor_rows_are_unique_per_axis_or_trigger_at_each_floor() {
        let card_rows: BTreeSet<(BracketAxis, u8)> = FLOOR_RULES
            .iter()
            .map(|rule| (rule.axis, rule.floor.as_u8()))
            .collect();
        assert_eq!(card_rows.len(), FLOOR_RULES.len());
        let combo_rows: Vec<(std::mem::Discriminant<ComboFloorTrigger>, u8)> = COMBO_FLOOR_RULES
            .iter()
            .map(|rule| (std::mem::discriminant(&rule.trigger), rule.floor.as_u8()))
            .collect();
        for (index, row) in combo_rows.iter().enumerate() {
            assert!(
                !combo_rows[..index].contains(row),
                "duplicate combo floor row {index}"
            );
        }
    }

    #[test]
    fn floor_is_max_over_fired_rules() {
        let db = db_with_signals(&[
            (
                "Smothering Tithe",
                BracketSignals {
                    game_changer: true,
                    ..Default::default()
                },
            ),
            (
                "Armageddon",
                BracketSignals {
                    mass_land_denial: true,
                    ..Default::default()
                },
            ),
        ]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Smothering Tithe", "Armageddon"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
        assert!(estimate.checks.iter().any(|check| {
            check.axis == BracketAxis::GameChangers
                && check.threshold == 1
                && check.outcome == BracketCheckOutcome::Fired
        }));
        assert!(estimate.checks.iter().any(|check| {
            check.axis == BracketAxis::MassLandDenial && check.outcome == BracketCheckOutcome::Fired
        }));
    }

    #[test]
    fn cards_until_fired_is_none_when_unreachable() {
        let rule = FloorRule {
            axis: BracketAxis::GameChangers,
            comparator: Comparator::LE,
            threshold: 0,
            floor: CommanderBracketTier::Core,
            official_line: "test",
            source: SRC_FORMAT_PAGE,
        };
        assert_eq!(cards_until_fired(&rule, 3), None);
    }

    #[test]
    fn cards_until_cleared_is_the_fewest_removals_or_none_when_removals_cannot_clear() {
        assert_eq!(cards_until_cleared(Comparator::GE, 4, 5), Some(2));
        assert_eq!(cards_until_cleared(Comparator::GE, 1, 3), Some(3));
        assert_eq!(cards_until_cleared(Comparator::GT, 2, 5), Some(3));
        assert_eq!(cards_until_cleared(Comparator::GE, 0, 3), None);
        assert_eq!(cards_until_cleared(Comparator::GE, 1, 0), None);
    }

    #[test]
    fn from_label_accepts_tier_name_aliases() {
        let aliases = [
            ("Battlecruiser", CommanderBracketTier::Core),
            (" clash ", CommanderBracketTier::Upgraded),
            ("High-Power", CommanderBracketTier::Optimized),
            ("high_power", CommanderBracketTier::Optimized),
            ("UNLIMITED", CommanderBracketTier::Cedh),
        ];
        for (label, tier) in aliases {
            assert_eq!(
                CommanderBracketTier::from_label(label),
                Some(tier),
                "{label}"
            );
            assert!(
                !ACCEPTED_BRACKET_LABELS
                    .iter()
                    .any(|accepted| accepted.eq_ignore_ascii_case(label.trim())),
                "{label} is an alias, not a canonical label"
            );
        }
        for rejected in ["high power", "B3", "Medium", ""] {
            assert_eq!(
                CommanderBracketTier::from_label(rejected),
                None,
                "{rejected}"
            );
        }
        for tier in CommanderBracketTier::iter() {
            assert_eq!(
                CommanderBracketTier::from_label(&tier.to_string()),
                Some(tier)
            );
        }
    }

    #[test]
    fn below_steps_down_one_tier_and_stops_at_exhibition() {
        let below: Vec<Option<CommanderBracketTier>> = CommanderBracketTier::iter()
            .map(CommanderBracketTier::below)
            .collect();
        assert_eq!(
            below,
            [
                None,
                Some(CommanderBracketTier::Exhibition),
                Some(CommanderBracketTier::Core),
                Some(CommanderBracketTier::Upgraded),
                Some(CommanderBracketTier::Optimized),
            ]
        );
    }

    #[test]
    fn unresolved_names_are_reported() {
        let estimate = estimate_bracket(
            &deck(
                vec!["Known Commander"],
                vec!["Zulu Missing", "Alpha Missing"],
            ),
            &db_with_known_faces(),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(
            estimate.coverage.unresolved,
            ["Alpha Missing", "Zulu Missing"]
        );
        assert_eq!(estimate.coverage.confidence, EstimateConfidence::Partial);
    }

    #[test]
    fn empty_database_is_partial_not_clean() {
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Forest", "Island"]),
            &CardDatabase::default(),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.coverage.counted, 3);
        assert_eq!(estimate.coverage.resolved, 0);
        assert_eq!(estimate.coverage.confidence, EstimateConfidence::Partial);
    }

    #[test]
    fn fully_resolved_deck_is_complete() {
        let estimate = estimate_bracket(
            &deck(vec!["Known Commander"], vec!["Forest"]),
            &db_with_known_faces(),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.coverage.counted, 2);
        assert_eq!(estimate.coverage.resolved, 2);
        assert!(estimate.coverage.unresolved.is_empty());
        assert_eq!(estimate.coverage.confidence, EstimateConfidence::Complete);
    }

    #[test]
    fn unresolved_names_are_deduplicated_and_sorted() {
        let estimate = estimate_bracket(
            &deck(
                vec!["Missing B"],
                vec!["Missing A", "Missing B", "Missing B", "Missing B"],
            ),
            &CardDatabase::default(),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.coverage.unresolved, ["Missing A", "Missing B"]);
        assert_eq!(estimate.coverage.counted, 5);
    }

    #[test]
    fn signals_are_read_for_unresolved_names() {
        let db = db_with_signals(&[(
            "Armageddon",
            BracketSignals {
                mass_land_denial: true,
                ..Default::default()
            },
        )]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Armageddon"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(estimate.axes[&BracketAxis::MassLandDenial].count, 1);
        assert!(estimate
            .coverage
            .unresolved
            .iter()
            .any(|i| i == "Armageddon"));
        assert_eq!(estimate.tier, CommanderBracketTier::Cedh);
    }

    #[test]
    fn coverage_does_not_change_the_tier() {
        let signal = BracketSignals {
            game_changer: true,
            ..Default::default()
        };
        let unresolved_db = db_with_signals(&[("Smothering Tithe", signal)]);
        let mut resolved_db = db_with_known_faces();
        resolved_db
            .bracket_signals_by_name
            .insert("smothering tithe".to_string(), signal);
        let input = deck(vec!["Known Commander"], vec!["Smothering Tithe"]);
        let unresolved = estimate_bracket(&input, &unresolved_db, &ComboTable::default()).unwrap();
        let resolved = estimate_bracket(&input, &resolved_db, &ComboTable::default()).unwrap();
        assert_eq!(unresolved.tier, resolved.tier);
        assert_eq!(unresolved.axes, resolved.axes);
        assert_eq!(unresolved.checks, resolved.checks);
        assert_eq!(unresolved.coverage.confidence, EstimateConfidence::Partial);
        assert_eq!(resolved.coverage.confidence, EstimateConfidence::Complete);
    }

    #[test]
    fn estimate_serializes_as_an_axis_keyed_reading_map() {
        let db = db_with_signals(&[(
            "Smothering Tithe",
            BracketSignals {
                game_changer: true,
                ..Default::default()
            },
        )]);
        let estimate = estimate_bracket(
            &deck(vec!["Cmdr"], vec!["Smothering Tithe"]),
            &db,
            &ComboTable::default(),
        )
        .unwrap();
        let value = serde_json::to_value(estimate).unwrap();

        assert_eq!(value["axes"]["game_changers"]["count"], 1);
        assert_eq!(
            value["axes"]["game_changers"]["contributing"][0],
            "Smothering Tithe"
        );
        assert_eq!(value["checks"][0]["comparator"], "GE");
        assert_eq!(
            value["checks"][0]["outcome"],
            serde_json::json!({ "kind": "fired" })
        );
        assert_eq!(
            value["checks"][1]["outcome"],
            serde_json::json!({ "kind": "clear", "cards_until_fired": 3 })
        );
        assert_eq!(value["coverage"]["confidence"], "partial");
        assert_eq!(value["declaration"], serde_json::Value::Null);
        let complete = estimate_bracket(
            &deck(vec!["Known Commander"], vec!["Forest"]),
            &db_with_known_faces(),
            &ComboTable::default(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(complete).unwrap()["coverage"]["confidence"],
            "complete"
        );
    }
}
