use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::ability::{
    AbilityDefinition, AdditionalCost, CastingRestriction, ModalChoice, PtValue,
    ReplacementDefinition, SolveCondition, SpellCastingOption, StaticDefinition, TriggerDefinition,
};
use super::card_type::CardType;
use super::confirmed_misparse::MisparseClass;
use super::format::{DeckCopyLimit, DeckSizeOverride, PregameColorChoice};
use super::keywords::Keyword;
use super::mana::{ManaColor, ManaCost};
use super::oracle_diagnostic::OracleDiagnostic;

/// Card rarity as assigned per-printing in MTGJSON set data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Mythic,
    Special,
    Bonus,
}

/// Diagnostic metadata for a card face. Grouped here to keep debug/pipeline
/// concerns separate from game-logic fields. Omitted from JSON when empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardMetadata {
    /// Number of abilities translated from Forge card scripts (fallback for Oracle parser gaps).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forge_abilities: u32,
    /// Number of triggers translated from Forge card scripts.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forge_triggers: u32,
    /// Number of static abilities translated from Forge card scripts.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forge_statics: u32,
    /// Number of replacement effects translated from Forge card scripts.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forge_replacements: u32,
    /// MTGJSON token UUIDs linked from the printed source card.
    ///
    /// Display/catalog metadata only: token creation rules still flow through
    /// `Effect::Token` -> `TokenSpec` -> `ProposedEvent::CreateToken`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_token_ids: Vec<String>,
    /// Exact Scryfall printing IDs seen for this card in MTGJSON set files.
    /// Used only as future-facing image/catalog metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_printing_ids: Vec<String>,
    /// Alchemy "spellbook" — the fixed list of card names this card can draft
    /// from (MTGJSON `relatedCards.spellbook`). Reading the face from the card data
    /// copies it into the face's `DraftFromSpellbook` instructions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spellbook: Vec<String>,
    /// CR 202.3d + CR 709.4b + CR 712.6a: The card's OFF-STACK mana value when it
    /// differs from this face's own `mana_cost.mana_value()` — the COMBINED mana
    /// value of both halves for a SPLIT card (Fire // Ice is MV 4, not one half's
    /// 2), or the front face's for a card named by another face (Bala Ged
    /// Sanctuary is MV 3, its front Bala Ged Recovery's).
    /// Precomputed at deck-load time (`deck_loading::resolve_names`, where the
    /// `CardDatabase` is available) so runtime deck checks that have only a single
    /// `CardFace` — notably companion validation, which has no database — can read
    /// the rules-correct combined value. `None` means "use this face's own mana
    /// value"; the field lives on the already-`Default`-constructed `CardMetadata`
    /// so no `CardFace`/`DeckEntry` construction site needs to change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_stack_mana_value_override: Option<u32>,
    /// CR 709.4b + CR 712.6a: The card's OFF-STACK mana costs when they differ
    /// from this face's own `mana_cost` — each half's own cost for a SPLIT card,
    /// in face order, or the front face's cost for a card named by another face —
    /// stamped alongside `off_stack_mana_value_override` by
    /// `DeckEntry::from_resolved_face`. An effect that refers to the symbols in a
    /// split card's mana cost sees the separate symbols of every half rather than
    /// the whole mana cost (Jegantha sees {1} twice in Fire // Ice), and a
    /// deck-level check has only one `CardFace`. Empty when this face's own
    /// `mana_cost` is the off-stack one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off_stack_mana_costs: Vec<crate::types::mana::ManaCost>,
    /// CR 709.4c: A SPLIT card's combined OFF-STACK type line — a split card
    /// "has each card type specified on either of its halves", so Cease // Desist
    /// is an instant and a sorcery whichever half this face is. Stamped by
    /// `DeckEntry::from_resolved_face` when it differs from this half's own
    /// `card_type`. A card named by another face of a double-faced, flip or
    /// adventurer card carries its front face in `off_stack_face` instead.
    /// `None` means use `DeckEntry::off_stack_face().card_type`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_stack_card_type: Option<crate::types::card_type::CardType>,
    /// CR 712.6a + CR 710.2 + CR 716.4: The card's recorded FRONT face when this
    /// face is another face of a double-faced, flip or adventurer card — the face
    /// whose characteristics (types, abilities, keywords, statics) the whole card
    /// has off the battlefield and stack. Stamped by
    /// `DeckEntry::from_resolved_face` so deck-level checks (companion
    /// conditions) read the whole card while the entry keeps the face it was
    /// named by. `None` when this face is already the off-stack face (a front
    /// face, a single-faced card, or a split card half, whose combined
    /// characteristics are the other `off_stack_*` fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_stack_face: Option<Box<CardFace>>,
    /// CR 709.4a: A split card's combined off-stack names (all halves in face
    /// order, e.g. `["Fire", "Ice"]`), stamped by `CardDatabase` when loading a
    /// `LayoutKind::Split` card so any bare `CardFace` (sideboard, companion,
    /// booster pack) exposes all of the split card's names off the stack without
    /// needing a database lookup at runtime. Empty for non-split cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off_stack_names: Vec<String>,
    /// Curated support classification only; never projected onto a game object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_misparse: Option<MisparseClass>,
    /// Star (Pentagram) seating: the shared-oracle-id OTHER face's Star colours
    /// (`star_face_colors` of the face `get_other_face_by_printed_ref` finds),
    /// stamped by `DeckEntry::from_resolved_face` where the `CardDatabase` is
    /// available. Load-time recording is db-free, and the existing caches carry
    /// the wrong semantics for the pair-union (`off_stack_front_face_of` is
    /// `None` when the face IS the front, `off_stack_mana_costs` are costs not
    /// colours, `off_stack_colors_for_face` is front-only per CR 712.8a) — so
    /// this stamp is the only sound channel. Empty for single-faced cards and
    /// whenever the other face contributes no colour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_oracle_other_face_colors: Vec<ManaColor>,
}

impl CardMetadata {
    pub fn is_empty(&self) -> bool {
        self.forge_abilities == 0
            && self.forge_triggers == 0
            && self.forge_statics == 0
            && self.forge_replacements == 0
            && self.related_token_ids.is_empty()
            && self.source_printing_ids.is_empty()
            && self.spellbook.is_empty()
            && self.off_stack_mana_value_override.is_none()
            && self.off_stack_mana_costs.is_empty()
            && self.off_stack_card_type.is_none()
            && self.off_stack_face.is_none()
            && self.off_stack_names.is_empty()
            && self.confirmed_misparse.is_none()
            && self.shared_oracle_other_face_colors.is_empty()
    }
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PrintedCardRef {
    pub oracle_id: String,
    pub face_name: String,
}

/// A card ability that changes how the booster draft proceeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftEffect {
    AdditionalPick,
}

/// Exact image reference for a printed token.
///
/// This is display metadata only. It is deliberately separate from
/// `TokenCharacteristics`/`TokenSpec` because CR 111.3 characteristics define
/// token game state, while art selection is a client presentation concern.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenImageRef {
    pub scryfall_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scryfall_oracle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_name: Option<String>,
    pub preset_id: String,
}

/// Intrinsic token body for art selection, derived engine-side.
///
/// When no exact [`TokenImageRef`] matched, the client falls back to a
/// shape-based token search. That search must be keyed by the token's
/// PRINTED (base) characteristics — never live values, which pumps, color
/// setters, and anthem grants distort. This descriptor is the single
/// authority for that intrinsic body: it is refreshed whenever a token's
/// base is installed (creation injectors) and rides copy effects alongside
/// [`TokenImageRef`], reverting with them.
///
/// Display metadata only: it carries no game state and old snapshots
/// (where it is absent) degrade to the legacy live-field lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenArtDescriptor {
    pub power: Option<i32>,
    pub toughness: Option<i32>,
    pub colors: Vec<crate::types::mana::ManaColor>,
    pub subtypes: Vec<String>,
    /// Keyword family names (one per printed keyword, e.g.
    /// `"FirstStrike"`; the art mapping names every recognized variant
    /// explicitly because `Keyword::kind` collapses ~60 of them to
    /// `Unknown`); the client formats them into `kw:` predicates. Truly
    /// unknown keywords carry their raw payload instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Whether the printed body carries any abilities at all (keywords,
    /// activated/triggered abilities, replacement/static definitions).
    /// Grants never contribute: only `base_*` stores are read.
    pub has_abilities: bool,
}

/// CR 306.5b + CR 107.3m: A supported printed planeswalker-loyalty value.
///
/// `CardFace::loyalty` deliberately remains raw source data because card data
/// also contains unsupported expressions such as `*` and `1d4+1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrintedLoyalty {
    Fixed(u32),
    X,
}

impl PrintedLoyalty {
    /// Interprets only the printed loyalty forms the runtime can model.
    pub fn from_raw(raw: Option<&str>) -> Option<Self> {
        raw.and_then(|value| {
            if value == "X" {
                Some(Self::X)
            } else {
                value.parse().ok().map(Self::Fixed)
            }
        })
    }

    /// CR 107.3m: only the resolving spell's own X supplies this ETB replacement.
    pub fn entry_counter_count(self, resolving_spell_x: Option<u32>) -> u32 {
        match self {
            Self::Fixed(value) => value,
            Self::X => resolving_spell_x.unwrap_or(0),
        }
    }

    /// CR 107.3g: off the stack, a printed X is zero.
    pub fn off_stack_value(self) -> u32 {
        match self {
            Self::Fixed(value) => value,
            Self::X => 0,
        }
    }
}

/// CR 702.148a-b + CR 612: The alternate (cleave-cost) text variant of a spell
/// with Cleave. Cleave's second ability is a text-changing effect that removes
/// every square-bracketed span from the spell's rules text. Because the removal
/// can change which effects/triggers/statics/replacements the spell produces
/// (Dig Up loses its "reveal it" step; Winged Portent loses its flyer filter),
/// the parser runs a second pass over the bracket-removed text and stores the
/// resulting ability set here. When a spell is cast for its cleave cost
/// (`CastingVariant::Cleave`), the casting flow swaps these onto the stack
/// object before the spell is prepared. Absent for every non-cleave face, so
/// `card-data.json` stays byte-identical for the rest of the corpus.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleaveVariant {
    pub abilities: Vec<AbilityDefinition>,
    pub triggers: Vec<TriggerDefinition>,
    pub static_abilities: Vec<StaticDefinition>,
    pub replacements: Vec<ReplacementDefinition>,
}

/// CR 903.5a: compat reader for the `no_maximum_deck_size` key. Corpus
/// payloads stamped before the typed retype carry a bare bool (`true` on the
/// two stamped faces); current payloads carry the tagged [`DeckSizeOverride`]
/// union under the same key. A missing key is handled by `default`, not here.
fn deserialize_deck_size_override<'de, D>(
    deserializer: D,
) -> Result<Option<DeckSizeOverride>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Compat {
        Legacy(bool),
        Typed(DeckSizeOverride),
    }
    Ok(match Option::<Compat>::deserialize(deserializer)? {
        None => None,
        Some(Compat::Legacy(true)) => Some(DeckSizeOverride::NoMaximum),
        Some(Compat::Legacy(false)) => None,
        Some(Compat::Typed(override_value)) => Some(override_value),
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFace {
    pub name: String,
    pub mana_cost: ManaCost,
    pub card_type: CardType,
    pub power: Option<PtValue>,
    pub toughness: Option<PtValue>,
    pub loyalty: Option<String>,
    pub defense: Option<String>,
    pub oracle_text: Option<String>,
    pub non_ability_text: Option<String>,
    pub flavor_name: Option<String>,
    pub keywords: Vec<Keyword>,
    pub abilities: Vec<AbilityDefinition>,
    pub triggers: Vec<TriggerDefinition>,
    pub static_abilities: Vec<StaticDefinition>,
    pub replacements: Vec<ReplacementDefinition>,
    /// CR 702.148a-b: Alternate ability set used when this face is cast for its
    /// cleave cost (bracketed text removed). `None` for every non-cleave face,
    /// keeping serialized card data byte-identical for the rest of the corpus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleave_variant: Option<CleaveVariant>,
    pub color_override: Option<Vec<ManaColor>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color_identity: Vec<ManaColor>,
    #[serde(default)]
    pub scryfall_oracle_id: Option<String>,
    /// Modal spell metadata ("Choose one —", "Choose two —", etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal: Option<ModalChoice>,
    /// Additional casting cost ("As an additional cost to cast this spell, ...").
    /// Parsed from Oracle text or synthesized from keywords (e.g. kicker).
    /// When present, the casting flow prompts the player for a decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_cost: Option<AdditionalCost>,
    /// Spell-casting restrictions ("Cast this spell only during combat", etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_restrictions: Vec<CastingRestriction>,
    /// Spell-casting options ("you may pay ... rather than pay this spell's mana cost", etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub casting_options: Vec<SpellCastingOption>,
    /// CR 720.3a: Solve condition for Case enchantments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solve_condition: Option<SolveCondition>,
    /// CR 207.2c + CR 601.2f: Strive per-target surcharge cost.
    /// "This spell costs {X} more to cast for each target beyond the first."
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strive_cost: Option<ManaCost>,
    /// Whether this card can serve as a Brawl commander.
    /// Derived from MTGJSON `leadershipSkills.brawl` OR type-line analysis
    /// (legendary creature, legendary planeswalker, or "can be your commander").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub brawl_commander: bool,
    /// CR 903.3: Whether this card can serve as a Commander.
    /// Derived from MTGJSON `leadershipSkills.commander` (covers Vehicles,
    /// Spacecraft, Backgrounds, "can be your commander" cards) UNION
    /// our own type-line analysis (legendary creature, legendary Vehicle,
    /// legendary Spacecraft with a P/T box, legendary Background, or
    /// "can be your commander" Oracle text). The union mirrors
    /// `brawl_commander` so we stay correct when MTGJSON is missing or stale.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_commander: bool,
    /// Oathbreaker RC: Whether this card can serve as an Oathbreaker.
    /// Derived from MTGJSON `leadershipSkills.oathbreaker` UNION type-line
    /// analysis (legendary Planeswalker). Mirrors the `is_commander` /
    /// `brawl_commander` synthesis pattern.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_oathbreaker: bool,
    /// CR 100.2a / CR 903.5b: Per-card override to the default constructed copy
    /// limit, parsed from deck-construction Oracle text ("A deck can have any
    /// number of cards named ~." / "A deck can have up to N cards named ~." /
    /// the singleton override). `None` means the default four-of (or Commander
    /// singleton) limit applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck_copy_limit: Option<DeckCopyLimit>,
    /// CR 903.5a: Deck-construction override — "A deck with this commander has
    /// no maximum deck size" (Whtz, the Bibliophile) and the "your starting
    /// deck can contain any number of cards beyond the maximum deck size"
    /// class (The Covert Blue Mage). Read at deck-validation time by
    /// `effective_deck_size_rule`, never at runtime. `None` for every other
    /// face, keeping serialized card data byte-identical for the corpus.
    ///
    /// Serialized under the legacy `no_maximum_deck_size` key: current
    /// payloads carry the tagged [`DeckSizeOverride`] union, while corpus
    /// payloads stamped before the retype carry a bare `true`. The custom
    /// reader accepts both; a missing key still means `None`. Keeping the key
    /// (rather than renaming it) turns an old peer reading a new payload
    /// into a loud type error instead of a silently dropped marker.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "no_maximum_deck_size",
        deserialize_with = "deserialize_deck_size_override"
    )]
    pub deck_size_override: Option<DeckSizeOverride>,
    /// CR 903.4b: this commander's player chooses its color before the game begins (Clara
    /// Oswald, The Prismatic Piper, Faceless One). The choice applies during deck construction
    /// and throughout the game, and it affects the commander's color identity. Stamped from the
    /// face's own Oracle text by the card-data build. `None` for every other face, keeping
    /// serialized card data byte-identical for the corpus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pregame_color_choice: Option<PregameColorChoice>,
    /// CR 718.1: Lit-up roll numbers for Attraction card variants (d6 values 1–6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attraction_lights: Vec<u8>,
    /// Parser diagnostic warnings — silent fallbacks, ignored remainders, bare filters.
    /// Populated at build time by the Oracle parser warning accumulator.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parse_warnings: Vec<OracleDiagnostic>,
    /// Diagnostic metadata (forge source counts, etc.). Omitted from JSON when empty.
    #[serde(default, skip_serializing_if = "CardMetadata::is_empty")]
    pub metadata: CardMetadata,
    /// Set of all rarities this card has been printed at (across all sets).
    /// Used for format legality checks (e.g. PDH commander must have an uncommon printing).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub rarities: BTreeSet<Rarity>,
}

/// Runtime layout discriminant for double-faced cards.
///
/// Stored on `BackFaceData` so the engine can distinguish Modal DFCs
/// (which allow face-choice per CR 712.9) from Transform DFCs at runtime.
/// Intentionally separate from `phase_parser::mtgjson::LayoutKind` which is a
/// build-pipeline type without serialization derives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutKind {
    Single,
    Split,
    Flip,
    Transform,
    Meld,
    Adventure,
    Modal,
    Omen,
    /// CR 702.xxx: Prepare (Strixhaven) frame mechanic — a two-face card whose
    /// face `b` is a "prepare spell" (Sorcery/Instant). When face `a` is
    /// prepared, a copy of face `b` can be cast. Structurally an Adventure
    /// analog. Assign when WotC publishes SOS CR update.
    Prepare,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardLayout {
    Single(CardFace),
    Split(CardFace, CardFace),
    Flip(CardFace, CardFace),
    Transform(CardFace, CardFace),
    Meld(CardFace, CardFace),
    Adventure(CardFace, CardFace),
    Modal(CardFace, CardFace),
    Omen(CardFace, CardFace),
    /// CR 702.xxx: Prepare (Strixhaven) — face `a` is the creature, face `b` is
    /// the prepare-spell (Sorcery/Instant). When the creature is prepared, its
    /// controller may cast a copy of face `b`. Assign when WotC publishes SOS
    /// CR update.
    Prepare(CardFace, CardFace),
    Specialize(CardFace, Vec<CardFace>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardRules {
    pub layout: CardLayout,
    pub meld_with: Option<String>,
}

impl CardRules {
    pub fn name(&self) -> &str {
        match &self.layout {
            CardLayout::Single(face)
            | CardLayout::Split(face, _)
            | CardLayout::Flip(face, _)
            | CardLayout::Transform(face, _)
            | CardLayout::Meld(face, _)
            | CardLayout::Adventure(face, _)
            | CardLayout::Modal(face, _)
            | CardLayout::Omen(face, _)
            | CardLayout::Prepare(face, _)
            | CardLayout::Specialize(face, _) => &face.name,
        }
    }

    pub fn face_names(&self) -> Vec<&str> {
        match &self.layout {
            CardLayout::Single(face) => vec![&face.name],
            CardLayout::Split(a, b)
            | CardLayout::Flip(a, b)
            | CardLayout::Transform(a, b)
            | CardLayout::Meld(a, b)
            | CardLayout::Adventure(a, b)
            | CardLayout::Modal(a, b)
            | CardLayout::Omen(a, b)
            | CardLayout::Prepare(a, b) => vec![&a.name, &b.name],
            CardLayout::Specialize(base, variants) => {
                let mut names = vec![base.name.as_str()];
                for v in variants {
                    names.push(&v.name);
                }
                names
            }
        }
    }
}

#[cfg(test)]
mod deck_size_override_compat_tests {
    use super::*;

    fn face_json_with_marker(value: serde_json::Value) -> serde_json::Value {
        // Serialize a full default face first: most fields carry no
        // `#[serde(default)]`, so a hand-written minimal object would not
        // deserialize. Mutating the one key keeps the payload realistic.
        let mut json = serde_json::to_value(CardFace::default()).expect("face serializes");
        json["no_maximum_deck_size"] = value;
        json
    }

    /// CR 903.5a: the typed override serializes under the legacy
    /// `no_maximum_deck_size` key — the key is preserved, only the value
    /// shape changes. `None` omits the key exactly as before.
    #[test]
    fn typed_override_keeps_the_legacy_key() {
        let face = CardFace {
            deck_size_override: Some(DeckSizeOverride::NoMaximum),
            ..CardFace::default()
        };
        let json = serde_json::to_value(&face).expect("face serializes");
        assert_eq!(
            json["no_maximum_deck_size"],
            serde_json::json!({"type": "NoMaximum"}),
            "the override must keep the legacy key, got: {json}"
        );

        let plain = CardFace::default();
        let json = serde_json::to_value(&plain).expect("face serializes");
        assert!(
            json.get("no_maximum_deck_size").is_none(),
            "an unmarked face must omit the key, got: {json}"
        );
        assert!(
            json.get("deck_size_override").is_none(),
            "the new field name must never leak onto the wire, got: {json}"
        );
    }

    /// CR 903.5a: corpus payloads stamped before the retype (`true` / `false`
    /// / `null` / missing key) still read — never silently dropped.
    #[test]
    fn legacy_bool_marker_parses_to_the_typed_override() {
        let face: CardFace = serde_json::from_value(face_json_with_marker(serde_json::json!(true)))
            .expect("legacy true parses");
        assert_eq!(face.deck_size_override, Some(DeckSizeOverride::NoMaximum));

        let face: CardFace =
            serde_json::from_value(face_json_with_marker(serde_json::json!(false)))
                .expect("legacy false parses");
        assert_eq!(face.deck_size_override, None);

        let face: CardFace = serde_json::from_value(face_json_with_marker(serde_json::Value::Null))
            .expect("explicit null parses");
        assert_eq!(face.deck_size_override, None);

        let mut missing = face_json_with_marker(serde_json::json!(true));
        missing
            .as_object_mut()
            .expect("object")
            .remove("no_maximum_deck_size");
        let face: CardFace = serde_json::from_value(missing).expect("missing key parses");
        assert_eq!(face.deck_size_override, None);
    }
}

#[cfg(test)]
mod pregame_color_choice_field_tests {
    use std::num::NonZeroU8;

    use super::*;

    /// CR 903.4b: a marked face serializes the pre-game color choice under its own key.
    #[test]
    fn marked_face_serializes_the_choice_under_its_own_key() {
        let face = CardFace {
            pregame_color_choice: Some(PregameColorChoice::Colors(NonZeroU8::MIN)),
            ..CardFace::default()
        };
        let json = serde_json::to_value(&face).expect("face serializes");
        assert_eq!(
            json["pregame_color_choice"],
            serde_json::json!({"type": "Colors", "data": 1}),
            "the marker must serialize under its own key, got: {json}"
        );
    }

    /// An unmarked face omits the key, so the rest of the corpus serializes byte-identically,
    /// and card data without the key (the integration fixture, older exports) reads `None`.
    #[test]
    fn unmarked_face_omits_the_key_and_reads_back_as_none() {
        let json = serde_json::to_value(CardFace::default()).expect("face serializes");
        assert!(
            json.get("pregame_color_choice").is_none(),
            "an unmarked face must omit the key, got: {json}"
        );

        let face: CardFace =
            serde_json::from_value(json).expect("a face without the key deserializes");
        assert_eq!(face.pregame_color_choice, None);
    }
}
