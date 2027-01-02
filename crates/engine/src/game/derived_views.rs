// engine-citation-gate: symbol anchors only
//! Engine-authored presentation projections over `GameState`.
//!
//! These "derived views" are computed just-in-time at serialization
//! boundaries and sent to clients alongside the viewer-filtered state.
//! Display consumers (React components) consume the pre-grouped shape
//! directly and never compute game logic themselves — per CLAUDE.md's
//! "engine owns all logic" invariant.
//!
//! Contrast with `crates/engine/src/game/derived.rs`, which contains
//! engine-internal state derivation (summoning sickness, commander damage
//! aggregation, etc.). This module is a thin presentation-facing wrapper
//! that composes those helpers into a client-ready shape.

use crate::game::object_reads::Reader;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::io;
use std::num::NonZeroUsize;

use rustc_hash::{FxHashMap, FxHasher};
use smallvec::SmallVec;

use crate::analysis::resource::ResourceAxis;
use crate::database::card_db::CardDbHandle;
use crate::game::ability_utils::{declared_target_entries_in_chain, map_targets_in_chain};
use crate::game::casting::activated_ability_definitions;
use crate::game::combat::{
    active_attack_target, AttackTarget, BattlefieldGoadSources, TrampleKind,
};
use crate::game::combat_damage::{
    combat_damage_to_defender, compute_pw_loyalty_threshold, lethal_first_split,
    normal_assignment_total, ExcessRoute,
};
use crate::game::effects::become_copy::definition_retains_activated_this_ability;
use crate::game::effects::deal_damage::CombatDamageForecast;
use crate::game::effects::token::materialize_catalog_token_payload;
use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::game_object::{
    AttachTarget, DisplaySource, GameObject, KeywordGrantSource, LiveKeywordOrigin,
    ObjectIncarnationRefExt,
};
use crate::game::players::{poison_loss_measure, PoisonLossScope};
use crate::game::printed_cards::effective_case_state;
use crate::game::stack::{
    effective_stack_ability, is_spell_copy, stack_display_controller, stack_display_groups,
    stack_display_groups_revealing, stack_revealed_card_names, StackDisplayGroup,
};
use crate::game::token_presets::known_token_preset_by_id;
use crate::game::topology::{self, Side};
use crate::game::turn_control::DecisionBinding;
use crate::types::ability::{
    keyed_target_pin_is_current, AbilityCost, AbilityDefinition, AbilityKind, AbilityProvenance,
    AbilityTag, ActivationRestriction, CharacteristicSetRef, ContinuousModification,
    CounterCostSelection, Duration, Effect, GameRestriction, KeywordAction, ProhibitedActivity,
    RestrictionPlayerScope, TargetFilter, TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::attribution::EffectRef;
use crate::types::card::{PrintedCardRef, TokenImageRef};
use crate::types::card_printing::SharedPrinting;
use crate::types::card_type::CoreType;
use crate::types::counter::{positive_counter_entries, CounterType};
use crate::types::display_only::{CanonicalDigest, DisplayOnly};
use crate::types::events::{GameEvent, LifeProjection};
use crate::types::format::{GameFormat, TurnStructure};
use crate::types::game_state::{
    AutoMayChoice, CastingVariant, CombatDamageSplit, CombatDamageSubStep, CounterRemovalBudget,
    DamageKind, DepartedStackSpell, GameState, MemberOrderPurpose, PayCostKind, PendingManaAbility,
    StackEntry, StackEntryKind, StackPaidSnapshot, SyntheticTriggerProvenance,
    TransientContinuousEffect, TriggerSourceRead, WaitingFor,
};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::interaction::{InteractionId, InteractionSubmission};
use crate::types::keywords::{Keyword, KeywordKind};
use crate::types::layers::Layer;
use crate::types::mana::{ManaColor, ManaCost, ManaPipId, ManaPool, PaymentContext};
use crate::types::player::PlayerId;
use crate::types::statics::{StaticMode, StaticModeKind};
use crate::types::token_presets::PredefinedTokenKind;
use crate::types::zones::{EtbTapState, Zone};

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_true() -> bool {
    true
}

/// A single commander-damage badge the HUD renders: which victim received
/// `damage` from `commander` (the ObjectId is stable across zone changes
/// because commanders live in `state.objects` for the life of the game).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommanderDamageView {
    pub victim: PlayerId,
    pub commander: ObjectId,
    pub damage: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackTargetDisplay {
    pub target: TargetRef,
    pub label: String,
    /// CR 400.7 + CR 608.2b: whether this slot still names the pinned object.
    /// Uses the positional announcement pin for a declared target, or the
    /// keyed referent pin for an undeclared one. This is not a resolution-legality
    /// check. Player and unpinned targets stay current.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum StackPaidFactView {
    XValue { value: u32 },
    ManaSpent { amount: u32 },
    ColorsSpent { distinct: u32 },
    Kicked { count: usize },
    AdditionalCostPaid,
    CastVariant { variant: String },
    Convoked { count: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerContextDisplay {
    pub event: TriggerContextEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_id: Option<ObjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<PlayerId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum TriggerContextEvent {
    DamageDealt {
        source: Option<String>,
        recipient: DamageRecipientView,
        amount: u32,
        kind: DamageKind,
    },
    ZoneChanged {
        card: TriggerCardView,
        from: Option<Zone>,
        to: Zone,
    },
    Milled {
        to: Zone,
    },
    CardsRevealed {
        cards: RevealedCardsView,
    },
    SpellCast {
        spell: Option<String>,
    },
    AbilityActivated {
        source: Option<String>,
    },
    VehicleCrewed {
        creatures: usize,
        subject: PaymentSubjectView,
    },
    Saddled {
        creatures: usize,
        subject: PaymentSubjectView,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DamageRecipientView {
    Player,
    Object(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum TriggerCardView {
    Named(String),
    Hidden,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum RevealedCardsView {
    Named(String),
    Count(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaymentSubjectView {
    Permanent,
    CostOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackEntryDisplay {
    pub source_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_image_ref: Option<TokenImageRef>,
    /// The source card's printing for this row, derived from the viewer's filtered state.
    /// Display-only: CR 203.1 + CR 206.1, a printing has no effect on game play, so no rules
    /// or AI path reads it. Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
    /// Oracle and face authority for row owner art, from the printing's selected read.
    /// Display-only; no rules or AI path reads it. Absent when the row has no printing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    pub kind_label: String,
    /// The typed template behind `kind_label` for activated and triggered
    /// ability entries (`StackAbilityKindView`); `None` for every other kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ability_kind: Option<StackAbilityKindView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ability_description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_mode_labels: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_pending: bool,
    /// CR 707.10 + CR 707.12: whether this row is a spell no card represents
    /// (a copied spell, or a cast copy of a card).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_copy: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<StackTargetDisplay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paid: Vec<StackPaidFactView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trigger_context: Vec<TriggerContextDisplay>,
    /// Typed synthesized-trigger presentation provenance. This is the only
    /// stack provenance surface consumed by the frontend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<SyntheticTriggerProvenance>,
    /// CR 112.2 + CR 613.1b: the LIVE controller of this stack object, as
    /// `stack::stack_object_controller` derives it. The wire `StackEntry.controller`
    /// stays the CR 112.2 by-default controller (rules state, replay-load-bearing);
    /// this is the engine's answer to "who controls it right now", so the display layer
    /// renders one engine-provided value and never picks between two.
    #[serde(default)]
    pub controller: PlayerId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartedCopyOrderDisplay {
    pub source_name: String,
    pub kind_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ability_description: Option<String>,
}

/// Presentation-only discriminant for the ability template `kind_label` names,
/// published beside it so a localized display layer formats the label from
/// typed data instead of parsing the English string.
///
/// This mirrors the label `stack_entry_detail` chooses, not a rules
/// classification: keyword-action entries (Equip, Crew, …) are labelled by
/// their keyword and carry no value here, and nothing in game logic may read
/// it. `StackAbilityKind` in `types::ability` is the rules-filter axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum StackAbilityKindView {
    /// `number` is the 1-based printed position from
    /// `ResolvedAbility::ability_index`; absent when the ability carries none.
    Activated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        number: Option<NonZeroUsize>,
    },
    Triggered,
}

impl StackAbilityKindView {
    /// The single authority for the English ability label, so `kind_label`
    /// and this value can never disagree.
    fn english_label(self) -> String {
        match self {
            Self::Activated {
                number: Some(number),
            } => format!("Activated ability {number}"),
            Self::Activated { number: None } => "Activated ability".to_string(),
            Self::Triggered => "Triggered ability".to_string(),
        }
    }
}

/// A single player-affecting condition the HUD surfaces as a status icon.
///
/// **Presentation-only discriminant.** `kind` selects an icon + i18n key; it
/// deliberately spans multiple CR sections (CR 104.2b, CR 119.7/.8, CR 118.3,
/// CR 101.2 / CR 702.50b) because the display layer groups "conditions
/// afflicting a player" regardless of which rules section produced them. The
/// categorical-boundary rule governs *rules-primitive* enums; this lives in
/// the `DerivedViews` presentation layer alongside `StackPaidFactView`, so
/// the cross-section span is correct here, not a sibling-cluster smell. The
/// authoritative rules state remains in `StaticMode`, `GameRestriction`, and
/// `EpicEffect` — this enum never feeds game logic, only rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PlayerConditionKind {
    /// CR 104.2b: effect-based win attempts targeting this player are no-ops.
    CantWin,
    /// CR 119.7: life-gain events affecting this player are replaced with nothing.
    CantGainLife,
    /// CR 119.8: life-loss events affecting this player are replaced with nothing.
    CantLoseLife,
    /// CR 118.3: this player can't pay life as a cost.
    CantPayLifeAsCost,
    /// CR 101.2 / CR 702.50b: this player can't cast spells (Epic lock or a
    /// temporary `ProhibitActivity::CastSpells`, possibly spell-filtered — the
    /// `source` card identifies the specifics for the tooltip).
    CantCastSpells,
    /// CR 101.2 + CR 602.5: this player can't activate abilities (mana abilities
    /// may still be exempt — the `source` card identifies the specifics).
    CantActivateAbilities,
    /// CR 101.2 + CR 601.2a: this player may cast spells only from the listed zones.
    CastOnlyFromZones { allowed_zones: Vec<Zone> },
}

/// One rendered row of player status: which `player` is under a `kind` of
/// condition, and the permanent `source` imposing it (when known).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerStatusView {
    pub player: PlayerId,
    pub kind: PlayerConditionKind,
    /// The permanent imposing the condition, when the engine surfaces it.
    /// `None` for the statics-scanned life/cost conditions whose authority
    /// predicate returns a bare `bool` — recovering the granting permanent
    /// would require a second scan, so the FE tooltip falls back to the
    /// condition name. `Some` for stored `GameRestriction`/`EpicEffect` rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ObjectId>,
}

/// One rendered `∞` HUD row: a detected/forced unbounded loop pumps `axis`, and
/// the engine attributes the badge to `player` (the HUD it attaches to). `axis` is the
/// engine-provided identity, and the engine also owns the display family it groups into
/// ([`family_of`], published per seat as [`UnboundedFamilyView`]) — the display layer decides
/// neither attribution nor which axes are unbounded.
///
/// `player` is computed by [`attribution_player`] (NOT the raw producing
/// controller): a payload-keyed axis (each one [`payload_seat`] lists) routes to the player
/// it names (the drain/mill victim, the lifegain/self-mill beneficiary, or the energy
/// or mana holder), while aggregate axes route to the loop's controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnboundedResourceView {
    pub player: PlayerId,
    pub axis: ResourceAxis,
}

/// The display family an unbounded [`ResourceAxis`] groups into. No CR governs a display
/// grouping (cf. `game/filter.rs`'s `context_free_prop_matches_face` Kleene `AnyOf` arm).
///
/// NOT `analysis::corpus::ResourceFamily` — different module, lossy
/// family→representative-axis map, no total inverse, no `Poison`→counters variant.
///
/// `rename_all` so the wire strings ARE the client's family literals — one type, no mirror map.
/// Pinned against the client's `Record<ResourceAxisTag, UnboundedFamily>` by the
/// `unbounded-family-tags.json` golden, which carries all 18 axis-tag→family pairs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnboundedFamily {
    Mana,
    Life,
    Damage,
    Mill,
    Counters,
    Tokens,
    Cards,
    Casts,
    Combats,
    Turns,
    Triggers,
}

/// One `∞` HUD badge: a display family some loop pumps, on the seat it is attributed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnboundedFamilyView {
    pub player: PlayerId,
    pub family: UnboundedFamily,
}

/// CR 733.2a: whether a displayed quantity — a counter row's count (CR 122.1) or a player's life
/// total (CR 119.3) — is real or pumped without bound by an accepted shortcut. `Finite` is the
/// dominant case and is therefore the serde default, so the wire stays quiet for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayMagnitude {
    #[default]
    Finite,
    Unbounded,
}

/// `skip_serializing_if` predicate for [`CounterRowView`]'s `magnitude`, mirroring the free-fn
/// `is_false` shape every sibling display row in this module already uses.
fn is_finite(magnitude: &DisplayMagnitude) -> bool {
    matches!(magnitude, DisplayMagnitude::Finite)
}

/// One RENDERABLE counter row on one object: an (object, counter) pair. CR 122.1 — a counter is a
/// marker ON an object, so the pair IS the row key and no two rows can name one pair.
///
/// `count` is the object's LIVE count; the `unwrap_or(0)` at the projection site is the
/// PRODUCER/PROJECTOR convention mirroring `analysis::resource::grown_beneficial_counter_deltas`,
/// so both ends share one definition of "absent".
///
/// DISPLAY-only — never written back to `GameState`.
///
/// Derive list matches its siblings [`UnboundedResourceView`] / [`UnboundedFamilyView`] exactly.
/// `Eq` is not optional: [`DerivedViews`] itself derives `Eq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterRowView {
    pub counter: CounterType,
    pub count: u32,
    #[serde(default, skip_serializing_if = "is_finite")]
    pub magnitude: DisplayMagnitude,
}

/// Every counter row one object renders, PRE-PARTITIONED by where it renders — so the display
/// layer selects nothing, filters nothing, and interprets no counter type.
///
/// CR 306.5c: a planeswalker's loyalty IS its loyalty-counter count, so a loyalty counter on an
/// object that HAS a loyalty characteristic drives the total badge, never a pill.
/// CR 606.4: a loyalty ABILITY COST is a different game fact and is never projected here.
/// A loyalty counter on an object with NO loyalty characteristic is a `pills` row — CR 306.5c
/// speaks only of planeswalkers, and hiding such a marker would be an over-DROP.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectCounterDisplay {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pills: Vec<CounterRowView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loyalty: Option<CounterRowView>,
}

/// The display family a pumped [`ResourceAxis`] groups into. Exhaustive by design (no wildcard) —
/// a new `ResourceAxis` variant must make a deliberate grouping choice here. Payload-independent
/// by construction: only the variant tag decides the family, exactly as the client's
/// `Record<ResourceAxisTag, UnboundedFamily>` keys on the tag. No CR governs a display grouping.
pub fn family_of(axis: ResourceAxis) -> UnboundedFamily {
    match axis {
        ResourceAxis::Mana(..) => UnboundedFamily::Mana,
        ResourceAxis::Life(_) => UnboundedFamily::Life,
        ResourceAxis::DamageDealt(_) => UnboundedFamily::Damage,
        ResourceAxis::LibraryDelta(_) => UnboundedFamily::Mill,
        ResourceAxis::Counter(_, _) | ResourceAxis::Poison(_) | ResourceAxis::Energy(_) => {
            UnboundedFamily::Counters
        }
        ResourceAxis::TokensCreated => UnboundedFamily::Tokens,
        ResourceAxis::CardsDrawn => UnboundedFamily::Cards,
        ResourceAxis::Casts => UnboundedFamily::Casts,
        ResourceAxis::CombatPhases => UnboundedFamily::Combats,
        ResourceAxis::ExtraTurns => UnboundedFamily::Turns,
        ResourceAxis::Trigger(_)
        | ResourceAxis::LandfallTriggers
        | ResourceAxis::DeathTriggers
        | ResourceAxis::EtbTriggers
        | ResourceAxis::LtbTriggers
        | ResourceAxis::SacTriggers => UnboundedFamily::Triggers,
    }
}

/// CR 601.2g + CR 605.3a: display data for a manual mana ability's payment
/// window: the ability's source, its mana sub-cost and the pinned pool units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManaAbilityPaymentView {
    pub source_id: ObjectId,
    pub cost: ManaCost,
    pub pinned_pool_units: Vec<ManaPipId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanechaseView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_plane: Option<ObjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planar_controller: Option<PlayerId>,
    pub planar_deck_count: usize,
    pub current_roll_cost: ManaCost,
    pub can_roll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchenemyView {
    pub archenemy: PlayerId,
    pub scheme_deck_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_scheme_ids: Vec<ObjectId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hero_player_ids: Vec<PlayerId>,
    /// Every recorded set-in-motion, most recent first
    /// (`GameState::scheme_history` reversed). Includes the schemes still in
    /// `active_scheme_ids`. A game resumed from a save that predates the
    /// record starts it empty, so it is not claimed complete.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheme_history: Vec<crate::game::archenemy::SchemeHistoryEntry>,
}

/// Engine-authored Horde presentation state: which seats are the Horde, which
/// are survivors, and which Bosses are currently deployed. The frontend renders
/// this directly instead of selecting a Boss from command-zone objects or
/// classifying seats from the raw seat vector.
///
/// Every list is the game-state authority's answer, not a client re-derivation:
/// seats via `horde::horde_seats` (stored designation plus the archenemy
/// fallback, so a snapshot omitting the seat vector still resolves), survivors
/// as the remaining `seat_order` seats in seat order, Bosses via
/// `boss::bosses_in_command_zone` (face-up Boss cards in command-zone order —
/// the face-down Boss pile is excluded by construction, so no hidden identity
/// can leak through this view). Bosses have no CR section of their own (the
/// Turtle Team-Up product booklet is the rules authority); the representative
/// Boss a seat identity names is `deployed_boss_ids[0]`, the first in
/// command-zone order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HordeView {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub horde_seat_ids: Vec<PlayerId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hero_player_ids: Vec<PlayerId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deployed_boss_ids: Vec<ObjectId>,
    /// Per-Horde-seat census of phased-in creatures that seat controls
    /// (`horde::horde_creature_counts`): the creature clause of the defeat
    /// condition, which the defeat-clock renders. Sparse — a Horde seat with
    /// no phased-in creatures has no entry, and the key is omitted entirely
    /// when no Horde seat controls one. An older server/peer that omits this
    /// key deserializes to empty, which reads as zero everywhere.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub creature_counts: BTreeMap<PlayerId, u32>,
}

/// Display-only turn-order chip row. `turns_from_now == 0` is the current
/// turn; `1` is the next actual turn that would begin; larger values count
/// future turn starts after that. Duplicate players are intentional when an
/// extra turn causes the same player to appear in adjacent slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOrderSlotView {
    pub player: PlayerId,
    pub slot_index: u8,
    pub turns_from_now: u8,
    /// One-based display position in the projected turn order. Kept here so
    /// clients do not turn the engine's zero-based distance into an ordinal.
    pub turn_number: u8,
    /// Whether this row belongs to the viewing player. Clients consume this
    /// display classification rather than comparing player IDs themselves.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_viewer: bool,
}

/// CR 103.1 + CR 103.1a: whether the viewer's side takes the first turn of a
/// game with exactly two sides — the starting player's side ("on the play") or
/// the other side ("on the draw"). Display classification only; no rules path
/// reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayDrawPosition {
    OnThePlay,
    OnTheDraw,
}

/// A card identity deliberately exposed to the debug library browser. This
/// is separate from normal hidden-zone visibility: only the authorized viewer
/// receives their own library identities through this explicit debug surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugLibraryCardView {
    pub object_id: ObjectId,
    pub name: String,
    /// Oracle and face authority for owner art, authorized with the debug name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printed_ref: Option<PrintedCardRef>,
    /// The library card's printing, exposed only on this debug surface. Display-only:
    /// CR 203.1 + CR 206.1, a printing has no effect on game play, so no rules or AI path
    /// reads it. Absent from the wire when empty.
    #[serde(default, skip_serializing_if = "DisplayOnly::is_none")]
    pub printing: DisplayOnly<Option<SharedPrinting>>,
}

/// Engine-authored identity for a candidate in a legend-rule choice.
///
/// The frontend renders this value without inspecting token, copy-effect, or
/// face-down state. `TokenCopy` takes precedence when a copied permanent spell
/// resolved as a token; `Copy` is a live Layer 1a copy effect; `Original` is
/// every other face-up candidate; `Unknown` withholds affirmative identity for
/// a face-down candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LegendCandidateIdentity {
    Original,
    Copy,
    TokenCopy,
    Unknown,
}

/// CR 115.1: "The targets are object(s) and/or player(s) the spell or ability
/// will affect." What the live target announcement is asking the announcing
/// player to choose from, classified over that exact and/or axis — so a mixed
/// offer is a representable value rather than a case that falls through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
// Adjacently tagged, matching every other payload-carrying tagged enum in this
// module (`StackPaidFactView`, `PlayerConditionKind`)
// and the hand-written client mirrors that already read `data` for them. The
// mirror for this enum is hand-written too, with no generated binding to force
// agreement, so the representation a reader would assume from its neighbours
// has to be the representation that is true.
#[serde(tag = "type", content = "data")]
pub enum TargetChoiceKind {
    /// CR 102.1: every offered choice is a player.
    Players,
    /// CR 109.1: every offered choice is an object, of `category`.
    Objects { category: TargetObjectCategory },
    /// CR 115.1 + CR 115.4: the offer mixes objects of `category` with players
    /// — the "any target" shape.
    ObjectsAndPlayers { category: TargetObjectCategory },
}

/// CR 109.1 + CR 205.2a: the narrowest category of the CR object taxonomy that
/// is true of EVERY object in one announcement's offered choice set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetObjectCategory {
    /// CR 112.1: a spell — a card on the stack.
    Spell,
    /// CR 110.4: creature is one of the six permanent types.
    Creature,
    /// CR 110.4: planeswalker is one of the six permanent types.
    Planeswalker,
    /// CR 110.4: permanents, none of which is a land.
    NonlandPermanent,
    /// CR 110.1: a permanent, with no narrower category true of all of them.
    Permanent,
    /// CR 109.1 + CR 115.2: an object with no narrower true category — a card in
    /// a graveyard/exile/library/hand, an ability on the stack (CR 113.7a), a
    /// mixed-zone offer, or an object this projection cannot resolve.
    Object,
}

/// A copy-target keep control with its label and reducer action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopyRetargetKeepControl {
    pub label: CopyRetargetKeepLabel,
    pub action: CopyRetargetKeepAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyRetargetKeepLabel {
    Remaining,
    CurrentAndContinue,
    Current,
}

/// A copy-target keep intent encoded as its reducer action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "GameAction", try_from = "GameAction")]
pub enum CopyRetargetKeepAction {
    KeepCurrentTarget,
    KeepRemainingTargets,
}

impl From<CopyRetargetKeepAction> for GameAction {
    fn from(action: CopyRetargetKeepAction) -> Self {
        match action {
            CopyRetargetKeepAction::KeepCurrentTarget => Self::ChooseTarget { target: None },
            CopyRetargetKeepAction::KeepRemainingTargets => Self::KeepAllCopyTargets,
        }
    }
}

impl TryFrom<GameAction> for CopyRetargetKeepAction {
    type Error = &'static str;

    fn try_from(action: GameAction) -> Result<Self, Self::Error> {
        match action {
            GameAction::ChooseTarget { target: None } => Ok(Self::KeepCurrentTarget),
            GameAction::KeepAllCopyTargets => Ok(Self::KeepRemainingTargets),
            _ => Err("expected ChooseTarget with a null target or KeepAllCopyTargets"),
        }
    }
}

/// CR 309.4a-c: Where one player's venture marker currently sits, named.
///
/// `state.dungeon_progress` carries only `(DungeonId, room index)`; the room's
/// printed name (CR 309.4b) and its room ability's printed effect (CR 309.4c)
/// live in the static dungeon definitions, which the client has no copy of.
/// Projecting them here is what lets the dungeon HUD badge say which room the
/// marker is on and what that room did, instead of a bare index.
///
/// Built by `dungeon_rooms` from `game::dungeon`, the same authority the
/// venture prompts and the game log read, so no two surfaces can describe one
/// room differently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DungeonRoomView {
    pub dungeon: crate::game::dungeon::DungeonId,
    pub dungeon_name: String,
    pub room: crate::game::dungeon::RoomPreview,
    /// CR 309.4: total rooms on the dungeon card, so the badge can place the
    /// marker ("room 3 of 7") rather than showing a naked index.
    pub room_count: u8,
    /// The printed dungeon card's Scryfall identity, so the client can show the
    /// card the venture marker moves across.
    ///
    /// CR 309.2b: a dungeon card brought into the game is put into the command
    /// zone, so it is never a battlefield object and no `printed_ref`-carrying
    /// object exists for the client to resolve art from. (Matches the citation
    /// on `dungeon_rooms` below.) The ids themselves implement no rule.
    pub card: DungeonCardView,
    /// CR 309.4a-c: every room on the card, in printed order, each with the
    /// rooms it leads to and where it sits on the card face. This is what lets
    /// the client draw the venture marker in the right place and show the path
    /// taken; without it the frontend would need its own copy of the dungeon
    /// tables, which the display-layer rule forbids.
    pub rooms: Vec<DungeonRoomNodeView>,
}

/// Re-exported from `dungeon`, the canonical home of the wire shapes: the
/// venture-marker panel (`DungeonRoomView`) and the dungeon-choice preview
/// (`dungeon::DungeonPreview`) describe the same cards and rooms, so the types
/// live once, beside the static tables, rather than once per surface.
pub use crate::game::dungeon::{DungeonCardView, DungeonRoomNodeView};

/// CR 400.1 as modified by the format's shared-zone axis: which seat's
/// container stores each shared pile. A zone absent here is per-player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedPilesView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<PlayerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graveyard: Option<PlayerId>,
}

/// CR 121.1 + CR 702.24a: the resolved draw an unless-payment prompt asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlessDrawCostView {
    /// Cards one printed instruction draws (CR 107.1b: a negative count is 0).
    pub cards: u32,
    /// Printed instructions the payment performs, each drawing `cards`.
    pub instructions: u32,
    /// Whether the payer may still decline.
    pub stage: UnlessDrawPaymentStage,
}

/// CR 702.24a: where a draw unless-payment prompt stands. "Either the entire set
/// of costs is paid, or none of them is paid": once part of a repeated payment
/// is performed, the prompt only continues it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnlessDrawPaymentStage {
    /// The payer chooses whether to pay.
    #[default]
    Offered,
    /// The payer chose to pay and part of the payment is performed; the prompt
    /// continues the instructions still owed and cannot be declined.
    Continuing,
}

/// CR 510.1a + CR 702.4b + CR 120.3a/b: display-only projection, at the current
/// state, of what an attacker would do to an eligible target if it attacks
/// and is not blocked. Computed before replacement and prevention effects
/// (CR 614.1 / CR 615.1), which apply only as the damage event happens.
/// Not a game action; recomputed on every snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnblockedAttackPreview {
    /// CR 510.1a + CR 702.4b: combat damage across every damage step it would assign in.
    pub damage: u32,
    /// CR 120.3: projected life loss keyed by attack target (for example, Player-1).
    pub life_loss_by_target: BTreeMap<String, u32>,
}

/// CR 117.4: what consecutive passes would do, not a promise that the
/// viewer's individual pass resolves anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum PassDestination {
    Resolve,
    Step(crate::types::phase::Phase),
    NextTurn,
    /// Passing is legal, but a choice or cleanup settlement can intervene.
    Unknown,
}

/// CR 117.1 + CR 117.4: why the viewer's own Resolve All run is waiting on
/// the viewer's explicit pass at a window the viewer answers. The run's
/// overlay stays up, so the display offers the pass beside the run's cancel.
/// Whether that pass can be sent now is `DerivedViews::pass_destination`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StackRunPause {
    /// CR 117.1: the viewer holds Full Control, which no session passes for
    /// them, so each window they answer in the run takes their own pass.
    FullControl,
}

/// Why the viewer cannot arm an end-of-turn auto-pass from the published frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoPassRefusal {
    /// CR 733.2c: a shortened shortcut obliges the window's holder to act
    /// differently before passing, so the reducer rejects the request.
    ShortenedShortcut,
    /// The frame is an intermediate snapshot that carries no decision to answer.
    /// Set by a transport, never by the rules.
    NoDecision,
}

/// CR 810.9 + CR 810.9a: one displayed pool, retaining individual event attribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedLifeView {
    pub current: i32,
    /// `GameState::starting_life_total` for a pooled side: the team's whole
    /// configured total (CR 810.9a), also for a game dealt before the exact odd
    /// deal. The per-seat dealt share is not what a pooled side reads.
    pub starting: i32,
    /// Living seats in seat order. Clients never reconstruct this membership.
    pub members: Vec<PlayerId>,
}

/// The semantic owner of an established individual or shared-team turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum TurnOwner {
    /// CR 102.1: the active player is the player whose turn it is.
    Individual(PlayerId),
    /// CR 805.4a: the active team is the team whose turn it is.
    Team(Vec<PlayerId>),
}

/// CR 800.4j: a present turn can continue without an active player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnView {
    /// Required nullable field; absent pregame turn is a different state.
    pub owner: Option<TurnOwner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoicePresentation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_text: Option<ChoiceRulesText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_id: Option<InteractionId>,
    pub source: Option<ChoiceSourceView>,
    pub trigger_events: Vec<TriggerContextDisplay>,
    #[serde(default)]
    pub done_steps: Vec<DoneStep>,
    pub question: ChoiceQuestion,
    #[serde(default)]
    pub later_steps: Vec<LaterStep>,
    pub outcomes: Vec<ChoiceOutcomeView>,
    pub default_answer: Option<AutoMayChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceSourceView {
    pub object_id: Option<ObjectId>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceOutcomeView {
    pub answer: AutoMayChoice,
    pub label: ChoiceOutcomeLabel,
    pub remembered_label: Option<ChoiceOutcomeLabel>,
    pub tone: ChoiceOutcomeTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChoiceOutcomeTone {
    Safe,
    Neutral,
    Discards,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "id")]
pub enum PlayerRef {
    You,
    Player(PlayerId),
}

impl PlayerRef {
    fn relative(seat: PlayerId, viewer: PlayerId) -> Self {
        if seat == viewer {
            Self::You
        } else {
            Self::Player(seat)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DoneStep {
    /// CR 701.20e: the chooser privately looked at these cards.
    LookAtTop { library: PlayerRef, count: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ChoiceInstruction {
    /// CR 121.1: the next instruction calls for a draw.
    Draw {
        player: PlayerRef,
        count: u32,
    },
    GainLife {
        player: PlayerRef,
        amount: u32,
    },
    UntapSource,
    TransformSource,
    CreateToken {
        player: PlayerRef,
        count: u32,
        kind: PredefinedTokenKind,
    },
}

pub type LaterStep = ChoiceInstruction;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentConsequence {
    pub answer: AutoMayChoice,
    pub instruction: ChoiceInstruction,
}

/// CR 702.33b + CR 702.33c: independent and repeated declarations at this offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KickerFamily {
    Single,
    Independent {
        position: crate::types::ability::KickerVariant,
        retained: Option<ManaCost>,
    },
    Repeatable {
        declared: u32,
        next_total: u32,
    },
}

/// CR 601.2b: one-shot additions announced during casting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OnceKeywordCost {
    Buyback {
        cost: ManaCost,
    },
    Offspring {
        cost: ManaCost,
    },
    /// CR 702.166a: the canonical sacrifice has no variable operand.
    Bargain,
    /// CR 702.153a: minimum power for the printed sacrifice.
    Casualty {
        power: u32,
    },
    /// CR 702.194a: minimum total power for the printed tap cost.
    Teamwork {
        power: u32,
    },
    /// CR 702.78a: the two-creature cost has no variable operand.
    Conspire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KeywordCostFamily {
    Once {
        cost: OnceKeywordCost,
    },
    Repeatable {
        keyword: RepeatableCostKeyword,
        cost: ManaCost,
        declared: u32,
        next_total: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatableCostKeyword {
    /// CR 702.157a: one more squad declaration.
    Squad,
    /// CR 702.56a: one more replicate declaration.
    Replicate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum OtherwiseCost {
    ManaCost,
    NextAlternative,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CastingCostOperand {
    Mana {
        cost: ManaCost,
    },
    WithoutPayingManaCost,
    Life {
        amount: u32,
    },
    ExileFromHand {
        color: ManaColor,
        count: u32,
        life: Option<u32>,
    },
    Energy {
        amount: u32,
    },
    CollectEvidence {
        amount: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibleCard {
    pub object_id: ObjectId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MoveOrigin {
    /// CR 400.3: a card goes to its owner's graveyard.
    Graveyard { player: PlayerRef },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MoveDestination {
    /// CR 400.3: a card goes to its owner's hand.
    Hand { player: PlayerRef },
    /// CR 110.2a: the player putting the object onto the battlefield controls it unless stated otherwise.
    Battlefield { controller: PlayerRef },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SearchedCard {
    BasicLand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ChoiceQuestion {
    /// CR 701.23a: what the player may search for, regardless of what they can find.
    SearchLibrary {
        library: PlayerRef,
        find: Option<SearchedCard>,
    },
    /// CR 400.6: identify the proposed move between zones.
    MoveCard {
        card: VisibleCard,
        from: MoveOrigin,
        to: MoveDestination,
    },
    /// CR 118.9d + CR 601.2f: additional costs, increases and reductions apply to the alternative.
    /// Show the offered base cost before those adjustments.
    ChooseCastingCost {
        caster: PlayerRef,
        /// None when the offered price cannot be described in full.
        alternative: Option<CastingCostOperand>,
        otherwise: OtherwiseCost,
    },
    /// CR 603.5 + CR 608.2g: an optional mana payment offered during resolution.
    PayResolutionMana {
        consequence: Option<PaymentConsequence>,
        payer: PlayerRef,
        cost: ManaCost,
        description: String,
    },
    /// CR 601.2b: announce this addition before payment.
    PayKeywordCost {
        family: KeywordCostFamily,
    },
    /// CR 702.33a: the offered addition, before determining the total cost.
    PayKicker {
        cost: ManaCost,
        family: KickerFamily,
    },
    /// CR 119.4: optional life payment before entry.
    PayLifeForEntry {
        amount: i32,
        entry: Option<EtbTapState>,
    },
    /// CR 614.12a: the payment may itself need a selection.
    DiscardLandForEntry {
        destination: Option<Zone>,
    },
    /// CR 701.24a: randomize a library.
    ShuffleLibrary {
        library: PlayerRef,
    },
    /// CR 121.1: draw the indicated number of cards.
    DrawCards {
        player: PlayerRef,
        count: u32,
    },
    Generic {
        description: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedDamageInstruction {
    pub amount: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ChoiceOutcomeLabel {
    SearchLibrary {
        library: PlayerRef,
    },
    DontSearch,
    /// CR 603.5: choose whether to perform the move as the trigger resolves.
    MoveCard {
        answer: AutoMayChoice,
    },
    /// CR 118.12: The player chooses whether to pay at resolution.
    /// The label can include the instruction that depends on that choice.
    ResolutionPayment {
        answer: AutoMayChoice,
    },
    /// CR 702.33d: declare this kicker.
    Kick {
        family: KickerFamily,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damage_instruction: Option<FixedDamageInstruction>,
    },
    /// CR 702.33b + CR 702.33c: preserve prior declarations.
    DeclineKicker {
        family: KickerFamily,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damage_instruction: Option<FixedDamageInstruction>,
    },
    /// CR 118.11: show totals only when the payment loss is predictable.
    PayLifeForEntry {
        amount: i32,
        entry: Option<EtbTapState>,
        life: Option<PaymentLifeTotals>,
    },
    /// CR 616.2: a later replacement may change the destination.
    DiscardLandForEntry {
        destination: Option<Zone>,
    },
    KeepLibraryOrder,
    ShuffleLibrary {
        library: PlayerRef,
    },
    AlwaysShuffleLibrary {
        library: PlayerRef,
    },
    NeverShuffle,
    DrawCards {
        player: PlayerRef,
        count: u32,
    },
    DontDraw,
    AlwaysDraw {
        player: PlayerRef,
        count: u32,
    },
    NeverDraw,
    Accept,
    Decline,
    AlwaysAccept,
    AlwaysDecline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentLifeTotals {
    pub before: i32,
    pub after: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChoiceRulesText {
    pub before: String,
    pub highlighted: String,
    pub after: String,
}

impl ChoiceRulesText {
    fn locate(text: &str, fragment: &str) -> Option<Self> {
        let (before, after) = text.split_once(fragment)?;
        if fragment.is_empty() || text.rfind(fragment)? != before.len() {
            return None;
        }
        Some(Self {
            before: before.into(),
            highlighted: fragment.into(),
            after: after.into(),
        })
    }
}

pub(super) fn printed_face<'a>(
    state: &'a GameState,
    printed: &PrintedCardRef,
) -> Option<&'a crate::types::card::CardFace> {
    state
        .card_db
        .as_ref()
        .and_then(|db| db.arc().get_face_by_printed_ref(printed))
        .or_else(|| {
            state
                .card_face_registry
                .get(&printed.face_name.to_lowercase())
                .filter(|face| {
                    super::printed_cards::printed_ref_from_face(face).as_ref() == Some(printed)
                })
        })
}

fn printed_choice_text(
    state: &GameState,
    source: &GameObject,
    ability: &crate::types::ability::ResolvedAbility,
) -> Option<ChoiceRulesText> {
    use crate::types::ability::{
        CharacteristicSetRef, PrintedProducer, TriggerDefinitionOccurrenceRef,
    };
    let binding = ability.printed_clause.get().as_deref()?;
    let printed = source.printed_ref.as_ref()?;
    // CR 708.2: even a viewer allowed to inspect a face-down card must
    // not see its underlying instructions attributed to the current face.
    if source.face_down
        || source.is_copy
        || source.is_token
        || source.characteristic_set() != CharacteristicSetRef::Own
        || source.base_printed_ref.as_ref() != Some(printed)
        || printed.face_name != binding.face_name
        || source.name != binding.face_name
    {
        return None;
    }
    let face = printed_face(state, printed)?;
    let mut node = match binding.producer {
        PrintedProducer::Spell(index) => {
            let cast = ability.cast_occurrence?;
            if source.zone != crate::types::zones::Zone::Stack
                || ability.trigger_source.is_some()
                || ability.trigger_definition_ref.is_some()
                || source.cast_occurrence != Some(cast)
                || !super::ledger::cast_occurrence_is_current(state, cast, source.id)
            {
                return None;
            }
            face.abilities.get(index)?
        }
        PrintedProducer::Trigger(index) => {
            // CR 113.7a + CR 400.7: the trigger survives departure, but
            // neither a successor nor a copied slot proves printed ownership.
            let reference = ability.trigger_definition_ref.as_ref()?;
            let TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } =
                reference.occurrence
            else {
                return None;
            };
            if ability.trigger_source.is_none() || !source.carries_trigger_definition(reference) {
                return None;
            }
            let origin = crate::types::game_state::printed_trigger_origin(source, printed_index)?;
            if origin.printed_ref != *printed || origin.printed_occurrence != index {
                return None;
            }
            face.triggers.get(index)?.execute.as_deref()?
        }
    };
    for _ in 0..binding.depth {
        node = node.sub_ability.as_deref()?;
    }
    if node.printed_clause.get().as_deref() != Some(binding)
        || *node.effect != ability.effect
        || !node.optional
    {
        return None;
    }
    ChoiceRulesText::locate(face.oracle_text.as_deref()?, &binding.fragment)
}

fn choice_default(
    question: &ChoiceQuestion,
    outcomes: &[ChoiceOutcomeView; 2],
) -> Option<AutoMayChoice> {
    match question {
        ChoiceQuestion::SearchLibrary { .. }
        | ChoiceQuestion::MoveCard { .. }
        | ChoiceQuestion::PayResolutionMana { .. }
        | ChoiceQuestion::ChooseCastingCost { .. }
        | ChoiceQuestion::PayKeywordCost { .. }
        | ChoiceQuestion::PayKicker { .. }
        | ChoiceQuestion::Generic { .. }
        | ChoiceQuestion::PayLifeForEntry { .. } => None,
        ChoiceQuestion::DiscardLandForEntry { .. } => outcomes
            .iter()
            .find(|o| o.answer == AutoMayChoice::Accept && o.tone == ChoiceOutcomeTone::Safe)
            .map(|o| o.answer),
        ChoiceQuestion::ShuffleLibrary { .. } | ChoiceQuestion::DrawCards { .. } => Some(
            outcomes
                .iter()
                .find(|o| o.tone == ChoiceOutcomeTone::Safe)
                .unwrap_or(&outcomes[0])
                .answer,
        ),
    }
}

fn entry_payment_presentation(
    state: &GameState,
    filtered: &GameState,
    viewer: PlayerId,
) -> Option<ChoicePresentation> {
    use super::replacement::{EntryBranch, EntryPayment};
    use crate::types::game_state::ReplacementChoiceKind;
    let WaitingFor::ReplacementChoice {
        player,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        candidate_count: 2,
        remember_identity: None,
        ..
    } = &filtered.waiting_for
    else {
        return None;
    };
    let [first, second] = candidates.as_slice() else {
        return None;
    };
    let id = first.source_id;
    let name = &first.source_name;
    let entrant = state.objects.get(&id)?;
    // CR 400.2 + CR 400.7: a disclosed candidate name does not by itself
    // authorize inspection of the object or a later incarnation.
    if id == ObjectId(0)
        || name.is_empty()
        || name == super::visibility::HIDDEN_CARD_NAME
        || second.source_id != id
        || second.source_name != *name
        || entrant.name != *name
    {
        return None;
    }
    let payment = super::replacement::entry_payment(state, id, *player)?;
    let source = ChoiceSourceView {
        name: name.clone(),
        object_id: filtered
            .objects
            .get(&id)
            .filter(|o| {
                o.id == id
                    && o.incarnation == entrant.incarnation
                    && o.display_visible_to_viewer
                    && o.name == *name
                    && !o.face_down
            })
            .map(|o| o.id),
    };
    let outcome = |answer, label, tone| ChoiceOutcomeView {
        answer,
        label,
        tone,
        remembered_label: None,
    };
    let (question, outcomes) = match payment {
        EntryPayment::Life {
            amount,
            totals,
            paid,
            declined,
        } => {
            let rows = [
                (AutoMayChoice::Accept, paid),
                (AutoMayChoice::Decline, declined),
            ]
            .map(|(answer, entry)| {
                let life = totals.map(|(before, after)| PaymentLifeTotals {
                    before,
                    after: match answer {
                        AutoMayChoice::Accept => after,
                        AutoMayChoice::Decline => before,
                    },
                });
                outcome(
                    answer,
                    ChoiceOutcomeLabel::PayLifeForEntry {
                        amount,
                        entry,
                        life,
                    },
                    ChoiceOutcomeTone::Neutral,
                )
            });
            (
                ChoiceQuestion::PayLifeForEntry {
                    amount,
                    entry: paid,
                },
                rows,
            )
        }
        EntryPayment::DiscardLand { paid, declined } => {
            let (destination, tone) = match paid {
                EntryBranch::Proven(zone) => (Some(zone), ChoiceOutcomeTone::Safe),
                EntryBranch::Unknown => (None, ChoiceOutcomeTone::Safe),
                EntryBranch::Refused | EntryBranch::BlockedBeforePayment => {
                    (None, ChoiceOutcomeTone::Discards)
                }
            };
            (
                ChoiceQuestion::DiscardLandForEntry { destination },
                [
                    outcome(
                        AutoMayChoice::Accept,
                        ChoiceOutcomeLabel::DiscardLandForEntry { destination },
                        tone,
                    ),
                    outcome(
                        AutoMayChoice::Decline,
                        ChoiceOutcomeLabel::DiscardLandForEntry {
                            destination: declined,
                        },
                        ChoiceOutcomeTone::Discards,
                    ),
                ],
            )
        }
    };
    let default_answer = choice_default(&question, &outcomes);
    Some(ChoicePresentation {
        rules_text: None,
        interaction_id: super::interaction::single_prompt_id_for_viewer(state, *player, viewer),
        source: Some(source),
        trigger_events: vec![],
        done_steps: vec![],
        later_steps: vec![],
        question,
        outcomes: outcomes.into(),
        default_answer,
    })
}

fn positive_fixed(quantity: &crate::types::ability::QuantityExpr) -> Option<u32> {
    match quantity {
        crate::types::ability::QuantityExpr::Fixed { value } if *value > 0 => Some(*value as u32),
        _ => None,
    }
}

// CR 118.9: an alternative cost replaces the mana cost. Describe it only
// when the entire price and its restrictions can be represented.
impl CastingCostOperand {
    pub fn describe(cost: &AbilityCost) -> Option<Self> {
        use crate::types::ability::{ControllerRef, FilterProp, TypeFilter, TypedFilter};
        use CastingCostOperand as Operand;

        fn hand(cost: &AbilityCost, life: Option<u32>) -> Option<CastingCostOperand> {
            let AbilityCost::Exile {
                count: count @ (1 | 2),
                zone: Some(Zone::Hand),
                filter:
                    Some(TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller: Some(ControllerRef::You),
                        properties,
                    })),
            } = cost
            else {
                return None;
            };
            let (
                [TypeFilter::Card],
                [FilterProp::HasColor { color }, FilterProp::InZone { zone: Zone::Hand }],
            ) = (type_filters.as_slice(), properties.as_slice())
            else {
                return None;
            };
            Some(Operand::ExileFromHand {
                color: *color,
                count: *count,
                life,
            })
        }

        match cost {
            AbilityCost::Mana {
                cost: ManaCost::NoCost,
            } => Some(Operand::WithoutPayingManaCost),
            AbilityCost::Mana { .. } => {
                super::casting_costs::fixed_declaration_cost(cost).map(|price| Operand::Mana {
                    cost: price.clone(),
                })
            }
            AbilityCost::PayLife { amount } => {
                positive_fixed(amount).map(|amount| Operand::Life { amount })
            }
            AbilityCost::Exile { .. } => hand(cost, None),
            AbilityCost::Composite { costs } => match costs.as_slice() {
                [AbilityCost::PayLife { amount }, exile] => {
                    hand(exile, Some(positive_fixed(amount)?))
                }
                _ => None,
            },
            AbilityCost::PayEnergy { amount } => {
                positive_fixed(amount).map(|amount| Operand::Energy { amount })
            }
            AbilityCost::CollectEvidence { amount } => {
                (*amount > 0).then_some(Operand::CollectEvidence { amount: *amount })
            }
            AbilityCost::ManaDynamic { .. }
            | AbilityCost::Tap
            | AbilityCost::Untap
            | AbilityCost::Loyalty { .. }
            | AbilityCost::SayPhrase { .. }
            | AbilityCost::Sacrifice(_)
            | AbilityCost::Discard { .. }
            | AbilityCost::ExileMaterials { .. }
            | AbilityCost::ExileWithAggregate { .. }
            | AbilityCost::TapCreatures { .. }
            | AbilityCost::RemoveCounter { .. }
            | AbilityCost::PaySpeed { .. }
            | AbilityCost::ReturnToHand { .. }
            | AbilityCost::Unattach
            | AbilityCost::UnattachFrom { .. }
            | AbilityCost::Mill { .. }
            | AbilityCost::Exert
            | AbilityCost::Blight { .. }
            | AbilityCost::Reveal { .. }
            | AbilityCost::Behold { .. }
            | AbilityCost::OneOf { .. }
            | AbilityCost::Waterbend { .. }
            | AbilityCost::NinjutsuFamily { .. }
            | AbilityCost::EffectCost { .. }
            | AbilityCost::PerCounter { .. }
            | AbilityCost::KeywordCostOfCastSpell { .. }
            | AbilityCost::GetPlayerCounters { .. }
            | AbilityCost::Unimplemented { .. } => None,
        }
    }
}

fn optional_cost_presentation(
    state: &GameState,
    filtered: &GameState,
    viewer: PlayerId,
) -> Option<ChoicePresentation> {
    use crate::types::ability::{AdditionalCost, AdditionalCostOrigin};
    let WaitingFor::OptionalCostChoice {
        player,
        pending_cast,
        cost: offer,
        times_kicked,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let WaitingFor::OptionalCostChoice {
        player: seat,
        pending_cast: visible,
        cost: shown,
        times_kicked: count,
        origin,
        gift_kind,
    } = &filtered.waiting_for
    else {
        return None;
    };
    if player != seat || offer != shown || times_kicked != count {
        return None;
    }
    // CR 400.2 + CR 400.7: an offer alone does not disclose a name. Bind
    // inspection only to this live incarnation and its visible printed face.
    let visible_face = (|| {
        let id = pending_cast.object_id;
        let spell = state.objects.get(&id)?;
        let seen = filtered.objects.get(&id)?;
        let printed = spell.printed_ref.as_ref()?;
        (id != ObjectId(0)
            && visible.object_id == id
            && visible.card_id == pending_cast.card_id
            && seen.incarnation == spell.incarnation
            && seen.display_visible_to_viewer
            && !printed.face_name.is_empty()
            && printed.face_name != super::visibility::HIDDEN_CARD_NAME
            && [spell, seen].iter().all(|o| {
                o.id == id
                    && o.card_id == pending_cast.card_id
                    && o.zone == spell.zone
                    && !o.face_down
                    && !o.is_copy
                    && !o.is_token
                    && o.characteristic_set() == crate::types::ability::CharacteristicSetRef::Own
                    && o.printed_ref.as_ref() == Some(printed)
                    && o.name == printed.face_name
            }))
        .then_some((spell, seen, printed))
    })();
    let source = visible_face.and_then(|(spell, seen, printed)| {
        (spell.base_printed_ref.as_ref() == Some(printed)
            && seen.base_printed_ref.as_ref() == Some(printed))
        .then(|| ChoiceSourceView {
            name: seen.name.clone(),
            object_id: Some(seen.id),
        })
    });
    let outcome = |answer, label| ChoiceOutcomeView {
        answer,
        label,
        tone: ChoiceOutcomeTone::Neutral,
        remembered_label: None,
    };

    let interaction_id = super::interaction::single_prompt_id_for_viewer(state, *player, viewer);
    let neutral = || {
        [
            outcome(AutoMayChoice::Accept, ChoiceOutcomeLabel::Accept),
            outcome(AutoMayChoice::Decline, ChoiceOutcomeLabel::Decline),
        ]
    };
    let (question, outcomes) = if matches!(offer, AdditionalCost::Choice(_)) {
        source.as_ref()?;
        if *origin != AdditionalCostOrigin::Other
            || gift_kind.is_some()
            || visible.alternative_cost_election != pending_cast.alternative_cost_election
            || visible.alt_cost_grant_source != pending_cast.alt_cost_grant_source
            || !super::interaction::valid_single_prompt_binding(state, interaction_id.as_ref())
        {
            return None;
        }
        let (alternative, otherwise) = super::casting_costs::casting_cost_election(state)?;
        (
            ChoiceQuestion::ChooseCastingCost {
                caster: PlayerRef::relative(*player, viewer),
                alternative,
                otherwise,
            },
            neutral(),
        )
    } else if let AdditionalCost::Optional { cost: operand, .. } = offer {
        use super::casting_costs;
        let (_, seen, printed) = visible_face?;
        if gift_kind.is_some()
            || seen
                .base_printed_ref
                .as_ref()
                .is_some_and(|base| base != printed)
            || !super::interaction::valid_single_prompt_binding(state, interaction_id.as_ref())
        {
            return None;
        }
        let family = match origin {
            AdditionalCostOrigin::Other => {
                let price = casting_costs::buyback_declaration(state)?;
                casting_costs::unique_buyback(&seen.keywords, operand).then_some(())?;
                KeywordCostFamily::Once {
                    cost: OnceKeywordCost::Buyback { cost: price },
                }
            }
            AdditionalCostOrigin::Offspring => {
                let price = casting_costs::offspring_declaration(state)?;
                if visible.additional_cost_prompt != pending_cast.additional_cost_prompt
                    || visible.additional_cost_queue.first()
                        != pending_cast.additional_cost_queue.first()
                    || !casting_costs::unique_offspring(&seen.keywords, &price)
                {
                    return None;
                }
                KeywordCostFamily::Once {
                    cost: OnceKeywordCost::Offspring { cost: price },
                }
            }
            AdditionalCostOrigin::Squad | AdditionalCostOrigin::Replicate => {
                if visible.additional_cost_prompt != pending_cast.additional_cost_prompt
                    || visible.additional_cost_queue.first()
                        != pending_cast.additional_cost_queue.first()
                {
                    return None;
                }
                let (keyword, price, declared) =
                    casting_costs::repeatable_declaration(state, *origin, &seen.keywords)?;
                KeywordCostFamily::Repeatable {
                    keyword,
                    cost: price,
                    declared,
                    next_total: declared.checked_add(1)?,
                }
            }
            AdditionalCostOrigin::Bargain
            | AdditionalCostOrigin::Casualty
            | AdditionalCostOrigin::Teamwork
            | AdditionalCostOrigin::Conspire
                if visible.additional_cost_prompt != pending_cast.additional_cost_prompt
                    || visible.additional_cost_queue != pending_cast.additional_cost_queue =>
            {
                return None;
            }
            AdditionalCostOrigin::Bargain => {
                casting_costs::bargain_declaration(state, &seen.keywords)?;
                KeywordCostFamily::Once {
                    cost: OnceKeywordCost::Bargain,
                }
            }
            AdditionalCostOrigin::Casualty => KeywordCostFamily::Once {
                cost: OnceKeywordCost::Casualty {
                    power: casting_costs::casualty_declaration(state, &seen.keywords)?,
                },
            },
            AdditionalCostOrigin::Teamwork => KeywordCostFamily::Once {
                cost: OnceKeywordCost::Teamwork {
                    power: casting_costs::teamwork_declaration(state, &seen.keywords)?,
                },
            },
            AdditionalCostOrigin::Conspire => {
                casting_costs::conspire_declaration(state, &seen.keywords)?;
                KeywordCostFamily::Once {
                    cost: OnceKeywordCost::Conspire,
                }
            }
            AdditionalCostOrigin::Kicker
            | AdditionalCostOrigin::Gift
            | AdditionalCostOrigin::Printed => return None,
        };
        (ChoiceQuestion::PayKeywordCost { family }, neutral())
    } else {
        let (cost, family) = super::casting_costs::kicker_declaration(state)?;
        let damage = if source.is_some() && family == KickerFamily::Single {
            super::casting_costs::kicker_damage_instructions(state, pending_cast, &cost)
        } else {
            None
        };
        let outcomes = [
            outcome(
                AutoMayChoice::Accept,
                ChoiceOutcomeLabel::Kick {
                    damage_instruction: damage
                        .map(|pair| FixedDamageInstruction { amount: pair[0] }),
                    family: family.clone(),
                },
            ),
            outcome(
                AutoMayChoice::Decline,
                ChoiceOutcomeLabel::DeclineKicker {
                    damage_instruction: damage
                        .map(|pair| FixedDamageInstruction { amount: pair[1] }),
                    family: family.clone(),
                },
            ),
        ];
        let question = ChoiceQuestion::PayKicker { cost, family };
        (question, outcomes)
    };
    Some(ChoicePresentation {
        interaction_id,
        source,
        rules_text: None,
        trigger_events: vec![],
        done_steps: vec![],
        later_steps: vec![],
        default_answer: choice_default(&question, &outcomes),
        question,
        outcomes: outcomes.into(),
    })
}

fn choice_presentation(
    state: &GameState,
    filtered: &GameState,
    viewer: PlayerId,
) -> Option<ChoicePresentation> {
    use super::engine_payment_choices::{optional_prompt_owner, OptionalPromptOwner};
    use crate::types::resolution::OptionalEffectPromptOwner;

    let (player, source_id, name, description, remember, owner) = match &filtered.waiting_for {
        WaitingFor::OptionalCostChoice { .. } => {
            return optional_cost_presentation(state, filtered, viewer)
        }
        WaitingFor::ReplacementChoice { .. } => {
            return entry_payment_presentation(state, filtered, viewer)
        }
        WaitingFor::OptionalEffectChoice {
            player,
            source_id,
            source_display_name,
            description,
            may_trigger_key,
            ..
        } => (
            *player,
            *source_id,
            source_display_name.get(),
            description,
            may_trigger_key.is_some(),
            optional_prompt_owner(state),
        ),
        WaitingFor::OpponentMayChoice {
            player,
            source_id,
            source_display_name,
            description,
            ..
        } => (
            *player,
            *source_id,
            source_display_name.get(),
            description,
            false,
            state
                .active_optional_effect_frame()
                .map(OptionalPromptOwner::Frame),
        ),
        _ => return None,
    };
    // Only the decided frame can supply trigger events and a typed question.
    let (frame, unit) = match owner {
        Some(OptionalPromptOwner::Frame(frame))
            if frame.parked_poll.is_none()
                && frame.prompt_owner == OptionalEffectPromptOwner::Frame
                && frame.ability.source_id == source_id =>
        {
            (Some(frame), Some(frame.ability.as_ref()))
        }
        Some(
            OptionalPromptOwner::ScopedSearch(_, unit)
            | OptionalPromptOwner::RepeatedPayment(unit)
            | OptionalPromptOwner::ModalTrigger(unit),
        ) => (None, Some(unit)),
        Some(OptionalPromptOwner::Frame(_)) | None => (None, None),
    };
    let context = unit
        .filter(|unit| unit.source_id == source_id)
        .and_then(|unit| unit.trigger_source.as_ref());
    // CR 400.7: a zone change creates a new object. As on the stack, link
    // only the exact trigger source while it still discloses the captured name.
    let object = match context {
        Some(context) => match context.source_read(filtered) {
            TriggerSourceRead::ExactLive(object)
                if object.id == source_id && name.as_ref().is_none_or(|n| *n == object.name) =>
            {
                Some(object)
            }
            TriggerSourceRead::ExactLive(_) | TriggerSourceRead::Latched(_) => None,
        },
        None => filtered.objects.get(&source_id),
    }
    .filter(|_| super::visibility::interaction_object_identity_is_visible(filtered, source_id));
    let source = name
        .as_ref()
        .or_else(|| object.map(|obj| &obj.name))
        .map(|name| ChoiceSourceView {
            object_id: object.map(|_| source_id),
            name: name.clone(),
        });
    let trigger_events = frame
        .map(|frame| {
            let events = if frame.trigger_events.is_empty() {
                frame.trigger_event.as_slice()
            } else {
                &frame.trigger_events
            };
            let visible = super::visibility::filter_events_for_viewer(events, state, viewer);
            if visible.len() != events.len() {
                return Vec::new();
            }
            visible
                .iter()
                .zip(events)
                .map(|(event, recorded)| {
                    trigger_event_display_with_record(filtered, event, recorded)
                })
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let (question, outcomes) = frame
        .and_then(|frame| typed_choice(state, filtered, frame, viewer, remember, source.as_ref()))
        .unwrap_or_else(|| {
            use ChoiceOutcomeLabel as Label;
            (
                ChoiceQuestion::Generic {
                    description: description.clone(),
                },
                neutral_outcomes(
                    remember,
                    Label::Accept,
                    Label::AlwaysAccept,
                    Label::Decline,
                    Label::AlwaysDecline,
                ),
            )
        });
    let default_answer = choice_default(&question, &outcomes);
    let rules_text = match (&state.waiting_for, frame, &question) {
        (
            WaitingFor::OptionalEffectChoice { .. },
            Some(frame),
            ChoiceQuestion::ShuffleLibrary { .. } | ChoiceQuestion::DrawCards { .. },
        ) => object.and_then(|visible| printed_choice_text(state, visible, &frame.ability)),
        _ => None,
    };
    let mut done_steps = Vec::new();
    let mut later_steps = Vec::new();
    if let (
        WaitingFor::OptionalEffectChoice { .. },
        Some(frame),
        ChoiceQuestion::ShuffleLibrary { library },
    ) = (&state.waiting_for, frame, &question)
    {
        if let Some(look) = frame.completed_look.get() {
            if PlayerRef::relative(look.library, viewer) == *library && look.count > 0 {
                done_steps.push(DoneStep::LookAtTop {
                    library: *library,
                    count: look.count,
                });
            }
        }
        later_steps.extend(direct_draw(state, &frame.ability, viewer));
    }
    Some(ChoicePresentation {
        rules_text,
        interaction_id: super::interaction::single_prompt_id_for_viewer(state, player, viewer),
        source,
        trigger_events,
        done_steps,
        question,
        later_steps,
        outcomes: outcomes.into(),
        default_answer,
    })
}

fn neutral_outcomes(
    remember: bool,
    accept: ChoiceOutcomeLabel,
    always: ChoiceOutcomeLabel,
    decline: ChoiceOutcomeLabel,
    never: ChoiceOutcomeLabel,
) -> [ChoiceOutcomeView; 2] {
    [
        (AutoMayChoice::Accept, accept, always),
        (AutoMayChoice::Decline, decline, never),
    ]
    .map(|(answer, label, remembered)| ChoiceOutcomeView {
        answer,
        label,
        remembered_label: remember.then_some(remembered),
        tone: ChoiceOutcomeTone::Neutral,
    })
}

/// CR 608.2c + CR 614.6: preview the next written instruction on both
/// answers. A replacement can still change what the draw delivers.
fn direct_draw(
    state: &GameState,
    offer: &crate::types::ability::ResolvedAbility,
    viewer: PlayerId,
) -> Option<LaterStep> {
    use super::engine_resolution_choices::has_direct_execution;
    use crate::types::ability::{QuantityExpr, SubAbilityLink};
    let child = offer.sub_ability.as_deref()?;
    // Context-dependent recipients can acquire bindings only when the offer resumes.
    let Effect::Draw {
        count: QuantityExpr::Fixed { value },
        target: TargetFilter::Controller,
    } = &child.effect
    else {
        return None;
    };
    if !offer.optional
        || !has_direct_execution(offer)
        || !has_direct_execution(child)
        || offer.scoped_player.is_some()
        || offer.delayed_origin.is_some()
        || child.sub_link != SubAbilityLink::SequentialSibling
        || child.optional
        || child.optional_player.is_some()
        || child.condition.is_some()
        || child.delayed_origin.is_some()
        || child.scoped_player.is_some()
        || child.controller != offer.controller
        || child.source_id != offer.source_id
        || *value <= 0
        || !matches!(super::effects::optional_decline_branch(state,offer)?, Cow::Borrowed(selected) if std::ptr::eq(selected,child))
    {
        return None;
    }
    Some(LaterStep::Draw {
        player: PlayerRef::relative(child.controller, viewer),
        count: *value as u32,
    })
}

/// CR 603.5 + CR 608.2c–d: quote only the entire optional cost at this
/// instruction, in the ordinary suspended firing selected by the answer handler.
/// CR 118.3 + CR 608.2g: Payment requires sufficient resources, and players
/// may activate mana abilities first. Check the purpose on the current board
/// without testing affordability or simulating payment.
///
/// Refused shapes keep the generic question: a price that is scaled, contains
/// X or repeats, a payer other than the controller or triggering player (such
/// as Mtenda Lion's defending player), and a condition on the payment itself
/// (Springheart Nantuko).
fn resolution_payment(
    state: &GameState,
    filtered: &WaitingFor,
    frame: &crate::types::resolution::OptionalEffectFrame,
    payer: &TargetFilter,
    viewer: PlayerId,
    source: Option<&ChoiceSourceView>,
) -> Option<ChoiceQuestion> {
    use super::{effects, targeting};
    use crate::types::ability::TriggerConstraint;
    use crate::types::ability_visit::ability_tree_any;
    use crate::types::triggers::TriggerMode;

    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        description: Some(description),
        ..
    } = filtered
    else {
        return None;
    };
    let WaitingFor::OptionalEffectChoice {
        player: asked,
        source_id: asked_source,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    if player != asked || source_id != asked_source || description.trim().is_empty() {
        return None;
    }
    let head = &frame.ability;
    let captured = head.trigger_source.as_ref()?;
    let event = frame.trigger_event.as_ref()?;
    if frame.replacement_action.is_some()
        || head.delayed_origin.is_some()
        || !head.optional
        || !super::engine_resolution_choices::has_direct_execution(head)
        || effects::bound_to_a_player_by_an_instruction(head)
        || head.condition.is_some()
    {
        return None;
    }
    let cost = effects::synchronous_mana_operand(&head.effect)?;
    if !matches!(cost, ManaCost::Cost { .. }) {
        return None;
    }
    // CR 118.12: a conjoined step can require more than the quoted mana. An
    // unparsed one can hide part of the cost, such as "any number of times".
    if let Some(child) = head.sub_ability.as_deref() {
        if effects::is_step_of_optional_instruction(child)
            || matches!(child.effect, Effect::Unimplemented { .. })
        {
            return None;
        }
    }

    // CR 109.5: a phase binding alone cannot prove "your" turn. Descendants
    // inherit the occurrence stamp, so require a unique matching execute root.
    if matches!(
        event,
        GameEvent::PhaseChanged { .. } | GameEvent::PhaseChangedFor { .. }
    ) {
        if head.trigger_definition_ref.as_ref()?.source != captured.identity.reference {
            return None;
        }
        let definition = head.triggered_definition()?;
        let root = definition.execute.as_deref()?;
        if definition.mode != TriggerMode::Phase
            || definition.constraint != Some(TriggerConstraint::OnlyDuringYourTurn)
            || !root.optional
            || *root.effect != head.effect
            || ability_tree_any(root, &|node| {
                !std::ptr::eq(node, root) && node.effect == root.effect
            })
        {
            return None;
        }
    }

    // CR 724.5 + CR 724.5a: the submitter may decide for the payer and must use
    // that player's resources. Use the singular event restored on answer to
    // identify the payer.
    let seat = match payer {
        TargetFilter::Controller => targeting::resolve_effect_player_ref(state, head, payer)?,
        TargetFilter::TriggeringPlayer => {
            // allow-raw-event-referent: a player referent, read from the event the answer restores
            let TargetRef::Player(id) = targeting::resolve_event_context_target_for_event_or_state(
                state,
                payer,
                head.source_id,
                Some(event),
            )?
            else {
                return None;
            };
            id
        }
        _ => return None,
    };
    if seat != *player || !super::players::is_alive(state, seat) {
        return None;
    }
    Some(ChoiceQuestion::PayResolutionMana {
        payer: PlayerRef::relative(seat, viewer),
        cost: cost.clone(),
        description: description.clone(),
        consequence: payment_consequence(state, head, payer, seat, source, viewer),
    })
}

/// CR 118.12 + CR 608.2c: Follow instructions in order, checking the
/// optional payment choice at the conditional clause. Name only a single
/// gated instruction. CR 614.6: A replaced event never happens. Omit the
/// purpose when a replacement applies, even if it only changes the amount.
fn payment_consequence(
    state: &GameState,
    head: &crate::types::ability::ResolvedAbility,
    payer: &TargetFilter,
    seat: PlayerId,
    source: Option<&ChoiceSourceView>,
    viewer: PlayerId,
) -> Option<PaymentConsequence> {
    use super::{effects, engine_resolution_choices, replacement};
    use crate::types::ability::{
        EffectScope, PtValue, SubAbilityLink, TapStateChange, TokenAttackDestination,
    };
    use ChoiceInstruction as Instruction;

    let child = head.sub_ability.as_deref()?;
    if child.sub_link != SubAbilityLink::SequentialSibling
        || child.optional
        || child.optional_player.is_some()
        || child.delayed_origin.is_some()
        || child.sub_ability.is_some()
        || state.ability_continuation_at_top_or_parent().is_some()
        || child.controller != head.controller
        || child.source_id != head.source_id
        || !engine_resolution_choices::has_direct_execution(child)
        || effects::bound_to_a_player_by_an_instruction(child)
    {
        return None;
    }
    let condition = child.condition.as_ref()?;
    // CR 400.7 + CR 702.26b: zone changes normally create new objects and
    // phased-out permanents are normally treated as nonexistent. CR 113.7a:
    // a triggered ability exists independently of its source on the stack.
    // Require a disclosed, current link only to name an action on the source.
    let linked = || {
        state
            .objects
            .get(&source?.object_id?)
            .filter(|o| o.is_phased_in_permanent())
    };
    let player = PlayerRef::relative(seat, viewer);
    let has_replacement = |event| {
        !replacement::find_applicable_replacements(
            state,
            &event,
            replacement::replacement_registry(),
        )
        .is_empty()
    };
    let kind = PredefinedTokenKind::Treasure;
    let instruction = match &child.effect {
        // CR 109.5: "you" on an ordinary triggered ability refers to the
        // source's controller when it triggered. Our draw and life labels
        // name the payer, so require the same reference for the recipient.
        Effect::Draw { target, count } if target == payer => {
            use crate::types::proposed_event::{DrawEventStage, ProposedEvent};
            let count = positive_fixed(count)?;
            // CR 121.2a–b: Replacements can modify the instruction before
            // individual draws. Draw limits apply to the individual draws.
            let replaced = |stage, count| {
                has_replacement(ProposedEvent::Draw {
                    player_id: seat,
                    count,
                    stage,
                    applied: Default::default(),
                })
            };
            // CR 121.4: A player who attempts to draw from a library with no
            // cards in it loses the game, so name a draw only when the library
            // holds every card it promises.
            let delivered = effects::draw::select_cards_to_draw(state, seat, count as usize);
            if effects::draw::draw_choice_is_infeasible(state, seat, count)
                || delivered.len() < count as usize
                || replaced(DrawEventStage::Instruction, count)
                || replaced(DrawEventStage::Individual, 1)
            {
                return None;
            }
            Instruction::Draw { player, count }
        }
        Effect::GainLife {
            player: recipient,
            amount,
        } if recipient == payer => {
            let amount = positive_fixed(amount)?;
            // CR 119.7: A prohibited gain leaves no event to replace.
            let gain = effects::life::proposed_life_gain(state, seat, amount, Default::default())?;
            if has_replacement(gain) {
                return None;
            }
            Instruction::GainLife { player, amount }
        }
        // CR 701.26b + CR 122.1d: Only tapped permanents can untap.
        // A stun counter replaces untapping with removing one counter.
        Effect::SetTapState {
            target: TargetFilter::SelfRef,
            scope: EffectScope::Single,
            state: TapStateChange::Untap,
        } => {
            let object = linked()?;
            if child.self_ref_binding(state) != Some(object.id)
                || !object.tapped
                || effects::tap_untap::has_stun_counter(object)
                || !replacement::applicable_untap_replacements(state, object.id).is_empty()
            {
                return None;
            }
            Instruction::UntapSource
        }
        // CR 701.27g: use the generation captured when the ability was stacked.
        Effect::Transform {
            target: TargetFilter::SelfRef,
            scope: EffectScope::Single,
        } => {
            linked()?;
            if child.context.source_transformation_count.is_none()
                || effects::transform_effect::optional_self_transform_is_impossible(state, child)
            {
                return None;
            }
            Instruction::TransformSource
        }
        // CR 111.10a: only the unmodified predefined Treasure.
        // CR 800.4b: no token is created under a departed player's control.
        Effect::Token {
            attack_requirement: None,
            name,
            power: PtValue::Fixed(0),
            toughness: PtValue::Fixed(0),
            types,
            colors,
            keywords,
            tapped: false,
            count,
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: TokenAttackDestination::ControllerChooses,
            enters_blocking: None,
            supertypes,
            static_abilities,
            enter_with_counters,
            additional_members,
        } if condition.is_not_optional_effect_performed()
            && !effects::token::token_creator_has_left_game(state, child.controller)
            && name == kind.subtype_str()
            && types.as_slice() == ["Artifact", kind.subtype_str()]
            && colors.is_empty()
            && keywords.is_empty()
            && supertypes.is_empty()
            && static_abilities.is_empty()
            && enter_with_counters.is_empty()
            && additional_members.is_empty() =>
        {
            let count = positive_fixed(count)?;
            let creation = effects::token::propose_token_member(
                state,
                child,
                &child.effect,
                child.controller,
                crate::types::proposed_event::TokenHostRequest::NotRequested,
            );
            if has_replacement(creation) {
                return None;
            }
            return Some(PaymentConsequence {
                answer: AutoMayChoice::Decline,
                instruction: Instruction::CreateToken {
                    player: PlayerRef::relative(child.controller, viewer),
                    count,
                    kind,
                },
            });
        }
        _ => return None,
    };
    condition
        .is_optional_effect_performed()
        .then_some(PaymentConsequence {
            answer: AutoMayChoice::Accept,
            instruction,
        })
}

fn own_graveyard_target(target: &TargetFilter) -> bool {
    use crate::types::ability::{ControllerRef, FilterProp};
    let own_leaf = |filter: &TargetFilter| {
        matches!(filter, TargetFilter::Typed(t) if t.controller == Some(ControllerRef::You)
            && t.properties.contains(&FilterProp::InZone { zone: Zone::Graveyard }))
    };
    match target {
        TargetFilter::Or { filters } => filters.iter().all(own_leaf),
        TargetFilter::Typed(t) if t.controller.is_none() => {
            t.properties.contains(&FilterProp::InZone {
                zone: Zone::Graveyard,
            }) && t.properties.contains(&FilterProp::Owned {
                controller: ControllerRef::You,
            })
        }
        _ => own_leaf(target),
    }
}

// CR 120.1: a player can be the recipient of damage. Stack resolution
// stamps that recipient as scoped_player even on an unscoped instruction.
fn unscoped_return(
    state: &GameState,
    head: &crate::types::ability::ResolvedAbility,
    event: &GameEvent,
) -> bool {
    use super::effects::bound_to_a_player_by_an_instruction;
    if !bound_to_a_player_by_an_instruction(head) {
        return true;
    }
    let GameEvent::DamageDealt {
        target: TargetRef::Player(player),
        ..
    } = event
    else {
        return false;
    };
    let Some(entry) = &state.resolving_stack_entry else {
        return false;
    };
    let StackEntryKind::TriggeredAbility {
        ability,
        trigger_event: Some(saved),
        ..
    } = &entry.kind
    else {
        return false;
    };
    saved == event
        && ability.trigger_definition_ref == head.trigger_definition_ref
        && ability.effect == head.effect
        && ability.scoped_player.is_none()
        && head.scoped_player == Some(*player)
}

fn isolated_move_root(
    state: &GameState,
    head: &crate::types::ability::ResolvedAbility,
    trigger: &crate::types::ability::TriggerDefinition,
) -> bool {
    use super::engine_resolution_choices;
    let Some(root) = trigger.execute.as_deref() else {
        return false;
    };
    root.optional
        && *root.effect == head.effect
        && root.cost.is_none()
        && root.modal.is_none()
        && root.sub_ability.is_none()
        && root.else_ability.is_none()
        && root.multi_target.is_none()
        && !root.optional_targeting
        && root.optional_player.is_none()
        && root.player_scope.is_none()
        && root.condition.is_none()
        && !root.forward_result
        && root.duration.is_none()
        && root.target_choice_timing == head.target_choice_timing
        && head.optional
        && engine_resolution_choices::has_direct_execution_with_trigger(head, Some(trigger))
        && head.condition.is_none()
        && head.optional_player.is_none()
        && head.duration.is_none()
        && head.target_chooser.is_none()
        && head.target_selection_mode.is_chosen()
        && head.context.face_down_in_exile.is_public()
        && head.sub_ability.is_none()
        && !head.forward_result
        && head.multi_target.is_none()
        && !head.optional_targeting
        && state.ability_continuation_at_top_or_parent().is_none()
}

/// CR 603.5: the optional instruction is decided at resolution.
fn graveyard_return(
    state: &GameState,
    filtered: &GameState,
    frame: &crate::types::resolution::OptionalEffectFrame,
    viewer: PlayerId,
) -> Option<ChoiceQuestion> {
    use super::{effects, players, visibility};
    use crate::types::ability::ControllerRef;
    use crate::types::triggers::TriggerMode;
    let WaitingFor::OptionalEffectChoice {
        player,
        source_id,
        description: Some(description),
        decision_subject_id: Some(id),
        ..
    } = &filtered.waiting_for
    else {
        return None;
    };
    let WaitingFor::OptionalEffectChoice {
        player: asked,
        source_id: source,
        description: Some(original),
        decision_subject_id: Some(subject),
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let head = &frame.ability;
    let event = frame.trigger_event.as_ref()?;
    let captured = head.trigger_source.as_ref()?.identity.reference;
    let trigger = head.triggered_definition()?;
    if player != asked
        || source != source_id
        || subject != id
        || description.trim().is_empty()
        || original.trim().is_empty()
        // CR 608.2c + CR 608.2d: the controller follows an instruction that names no
        // other player, and announces its choice.
        || head.controller != *asked
        || !players::is_alive(state, *asked)
        || frame.replacement_action.is_some()
        || frame.return_result_occurrence.is_some()
        || frame.completed_look.get().is_some()
        || (!frame.trigger_events.is_empty()
            && frame.trigger_events.as_slice() != std::slice::from_ref(event))
        || frame.trigger_match_count.is_some_and(|n| n != 1)
        || captured.object_id != head.source_id
        || head.trigger_definition_ref.as_ref()?.source != captured
        || matches!(trigger.mode, TriggerMode::Unknown(_))
        || head.delayed_origin.is_some()
        || !unscoped_return(state, head, event)
        || !isolated_move_root(state, head, trigger)
    {
        return None;
    }

    let Effect::ChangeZone {
        destination,
        target,
        enters_under,
        ..
    } = &head.effect
    else {
        return None;
    };
    let object = state.objects.get(id)?;
    let visible = filtered.objects.get(id)?;
    let owner = object.owner;
    if state.shared_zone_holder(Zone::Graveyard).is_some()
        || !state.graveyard_of(owner).contains(id)
        || object.is_token
        || object.face_down
        || visible.face_down
        || visible.zone != object.zone
        || visible.id != *id
        || visible.incarnation != object.incarnation
        || visible.owner != owner
        || !visibility::interaction_object_identity_is_visible(filtered, *id)
        || visible.name.trim().is_empty()
    {
        return None;
    }

    let controller = if matches!(target, TargetFilter::SelfRef) {
        if !captured.is_current(state)
            || trigger.trigger_zones != [Zone::Graveyard]
            || trigger.mode == TriggerMode::TurnFaceUp
            || owner != head.controller
            || enters_under.is_some()
        {
            return None;
        }
        None
    } else {
        // CR 608.2b: a target that changed zones is illegal.
        if !super::ability_utils::node_has_stack_target_declaration(head)
            || head.targets != [TargetRef::Object(*id)]
            || head.target_pin_at(0).is_none()
            || !head.target_pin_is_current(*id, state)
        {
            return None;
        }
        match enters_under {
            None if owner == head.controller && own_graveyard_target(target) => None,
            Some(ControllerRef::You)
                if *destination == Zone::Battlefield
                    && owner != head.controller
                    && damaged_player_return(state, head, trigger, target, event, owner) =>
            {
                Some(head.controller)
            }
            _ => return None,
        }
    };
    let delivery = effects::change_zone::bound_return_delivery(state, head, *id, controller)?;
    let player = PlayerRef::relative(owner, viewer);
    let to = match delivery.destination {
        Zone::Hand => MoveDestination::Hand { player },
        Zone::Battlefield => MoveDestination::Battlefield {
            controller: PlayerRef::relative(delivery.controller, viewer),
        },
        Zone::Stack | Zone::Graveyard | Zone::Exile | Zone::Library | Zone::Command => return None,
    };
    Some(ChoiceQuestion::MoveCard {
        card: VisibleCard {
            object_id: visible.id,
            name: visible.name.clone(),
        },
        from: MoveOrigin::Graveyard { player },
        to,
    })
}

fn damaged_player_return(
    state: &GameState,
    head: &crate::types::ability::ResolvedAbility,
    trigger: &crate::types::ability::TriggerDefinition,
    target: &TargetFilter,
    event: &GameEvent,
    owner: PlayerId,
) -> bool {
    use crate::types::ability::{DamageKindFilter, FilterProp, TypeFilter};
    use crate::types::triggers::TriggerMode;
    let TargetFilter::Typed(filter) = target else {
        return false;
    };
    let GameEvent::DamageDealt {
        source_id,
        target: TargetRef::Player(_),
        is_combat: true,
        ..
    } = event
    else {
        return false;
    };
    filter.controller.is_none()
        && matches!(filter.type_filters.as_slice(), [TypeFilter::Creature | TypeFilter::Permanent])
        && filter.properties == [FilterProp::InZone { zone: Zone::Graveyard }]
        && trigger.mode == TriggerMode::DamageDone
        && trigger.damage_kind == DamageKindFilter::CombatOnly
        && trigger.valid_target == Some(TargetFilter::Player)
        && trigger.valid_source == Some(TargetFilter::SelfRef)
        && *source_id == head.source_id
        // allow-raw-event-referent: the damaged player from the event restored on answer
        && super::targeting::resolve_event_context_target_for_event_or_state(
            state, &TargetFilter::TriggeringPlayer, head.source_id, Some(event),
        ) == Some(TargetRef::Player(owner))
}

/// CR 701.23a + CR 603.5: the library the asked player may search, when this answer
/// decides whether they search it at all.
fn library_search(
    state: &GameState,
    filtered: &GameState,
    ability: &crate::types::ability::ResolvedAbility,
    viewer: PlayerId,
) -> Option<(PlayerRef, Option<SearchedCard>)> {
    use crate::types::ability::{FilterProp, SearchSelectionConstraint, TypeFilter};
    use crate::types::card_type::Supertype;
    let Effect::SearchLibrary {
        source_zones,
        filter,
        count,
        target_player,
        selection_constraint,
        split,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let (searcher, owner) =
        super::effects::search_library::offered_search_participants(state, ability)?;
    if !ability.optional
        || ability.player_scope.is_some()
        || ability.repeat_for.is_some()
        || ability.repeat_until.is_some()
        || source_zones.as_slice() != [Zone::Library]
        || state.shared_zone_holder(Zone::Library).is_some()
        || searcher != owner
        || !super::players::is_alive(state, searcher)
    {
        return None;
    }
    for wait in [&filtered.waiting_for, &state.waiting_for] {
        if !matches!(wait, WaitingFor::OptionalEffectChoice {
            player, source_id, decision_subject_id: None, description: Some(text), ..
        } if *player == searcher && *source_id == ability.source_id && !text.trim().is_empty())
        {
            return None;
        }
    }
    // CR 701.23h: a later instruction can add a card to a search already underway.
    match (target_player, &ability.optional_player) {
        (
            Some(TargetFilter::ParentTargetController),
            Some(TargetFilter::ParentTargetController),
        ) if !super::effects::bound_to_a_player_by_an_instruction(ability) => {}
        (None | Some(TargetFilter::Player), None) => {
            let context = ability.trigger_source.as_ref()?;
            let captured = context.identity.reference;
            let root = ability.triggered_definition()?.execute.as_deref()?;
            // CR 114.4: a nested emblem trigger has its own command-zone definition.
            if matches!(context.source_read(state), TriggerSourceRead::ExactLive(obj) if obj.is_emblem)
                || captured.object_id != ability.source_id
                || ability.trigger_definition_ref.as_ref()?.source != captured
                || !root.optional
                || *root.effect != ability.effect
                || root.optional_player.is_some()
                || root.player_scope.is_some()
                || root.repeat_for.is_some()
                || root.repeat_until.is_some()
                || root.condition.is_some()
                || ability.condition.is_some()
                || split.is_some()
                || ability.controller != searcher
            {
                return None;
            }
        }
        _ => return None,
    }
    let basic = positive_fixed(count) == Some(1)
        && matches!(selection_constraint, SearchSelectionConstraint::None)
        && split.is_none()
        && matches!(filter, TargetFilter::Typed(t) if t.controller.is_none()
            && t.type_filters == [TypeFilter::Land]
            && t.properties == [FilterProp::HasSupertype { value: Supertype::Basic }]);
    Some((
        PlayerRef::relative(owner, viewer),
        basic.then_some(SearchedCard::BasicLand),
    ))
}

fn typed_choice(
    state: &GameState,
    filtered: &GameState,
    frame: &crate::types::resolution::OptionalEffectFrame,
    viewer: PlayerId,
    remember: bool,
    source: Option<&ChoiceSourceView>,
) -> Option<(ChoiceQuestion, [ChoiceOutcomeView; 2])> {
    use crate::types::ability::QuantityExpr;
    use ChoiceOutcomeLabel as Label;
    let ability = &frame.ability;
    match &ability.effect {
        Effect::SearchLibrary { .. } => {
            let (library, find) = library_search(state, filtered, ability, viewer)?;
            Some((
                ChoiceQuestion::SearchLibrary { library, find },
                neutral_outcomes(
                    remember,
                    Label::SearchLibrary { library },
                    Label::AlwaysAccept,
                    Label::DontSearch,
                    Label::AlwaysDecline,
                ),
            ))
        }
        Effect::ChangeZone { .. } => Some((
            graveyard_return(state, filtered, frame, viewer)?,
            neutral_outcomes(
                remember,
                Label::MoveCard {
                    answer: AutoMayChoice::Accept,
                },
                Label::AlwaysAccept,
                Label::MoveCard {
                    answer: AutoMayChoice::Decline,
                },
                Label::AlwaysDecline,
            ),
        )),
        Effect::PayCost { payer, .. } => {
            let question =
                resolution_payment(state, &filtered.waiting_for, frame, payer, viewer, source)?;
            Some((
                question,
                neutral_outcomes(
                    remember,
                    Label::ResolutionPayment {
                        answer: AutoMayChoice::Accept,
                    },
                    Label::AlwaysAccept,
                    Label::ResolutionPayment {
                        answer: AutoMayChoice::Decline,
                    },
                    Label::AlwaysDecline,
                ),
            ))
        }
        Effect::Shuffle { target } if !matches!(target, TargetFilter::TrackedSet { .. }) => {
            let holder = super::effects::resolve_player_for_context_ref(state, ability, target)?;
            let library = PlayerRef::relative(holder, viewer);
            let [mut accept, mut decline] = neutral_outcomes(
                remember,
                Label::ShuffleLibrary { library },
                Label::AlwaysShuffleLibrary { library },
                Label::KeepLibraryOrder,
                Label::NeverShuffle,
            );
            // CR 701.24a + CR 701.24e: a shuffle of fewer than two cards
            // still happens but cannot discard a chosen order.
            let storage = state.zone_storage_seat(Zone::Library, holder);
            if state
                .arranged_libraries_this_resolution
                .get()
                .contains(&storage)
                && !super::effects::shuffle::library_shuffle_is_suppressed(state, holder)
                && state.library_of(holder).len() >= 2
            {
                accept.tone = ChoiceOutcomeTone::Discards;
                decline.tone = ChoiceOutcomeTone::Safe;
            }
            Some((
                ChoiceQuestion::ShuffleLibrary { library },
                [decline, accept],
            ))
        }
        Effect::Draw {
            count: QuantityExpr::Fixed { value },
            target,
        } if matches!(state.waiting_for, WaitingFor::OptionalEffectChoice { .. })
            && ability.sub_ability.is_none()
            && ability.else_ability.is_none()
            && ability.unless_pay.is_none()
            && state.ability_continuation_at_top_or_parent().is_none() =>
        {
            // CR 608.2: the response handler restores the suspended firing's
            // event before resolving a draw addressed to the triggering player.
            let player = PlayerRef::relative(
                match target {
                    TargetFilter::TriggeringPlayer => super::targeting::extract_player_from_event(
                        frame.trigger_event.as_ref()?,
                        state,
                    )?,
                    _ => super::effects::resolve_player_for_context_ref(state, ability, target)?,
                },
                viewer,
            );
            let count = u32::try_from(*value).ok()?;
            // CR 603.3d + CR 601.2c: each firing chooses its own targets.
            // Remember the answer, without promising a future recipient.
            let (always, never) = match target {
                TargetFilter::Controller => (Label::AlwaysDraw { player, count }, Label::NeverDraw),
                _ => (Label::AlwaysAccept, Label::AlwaysDecline),
            };
            Some((
                ChoiceQuestion::DrawCards { player, count },
                neutral_outcomes(
                    remember,
                    Label::DrawCards { player, count },
                    always,
                    Label::DontDraw,
                    never,
                ),
            ))
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeywordView {
    pub keyword: Keyword,
    pub origin: KeywordOriginView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeywordOriginView {
    Printed,
    Granted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_name: Option<String>,
    },
    Cloaked,
    Disguised,
    Unknown,
}

/// A display-only row, in the board's permanent status order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PermanentStatusView {
    Goaded {
        players: Vec<PlayerId>,
    },
    Suspected,
    Solved,
    Case,
    PhasedOut,
    RingBearer,
    CantBeBlocked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_name: Option<String>,
    },
    Paired {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partner_name: Option<String>,
    },
    ClassLevel {
        level: u8,
    },
}

/// The viewing player's own applied Un-card touch: the permanent incarnation
/// they touched and the board revision the engine began applying it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnTouchView {
    pub target: ObjectIncarnationRef,
    /// The board's revision when the engine began applying the touch. It
    /// equals the revision the player pressed on unless something changed the
    /// board in between, and then the press is refused.
    pub from_revision: u64,
}

/// Engine-authored projections used by the display layer. Keep this struct
/// small — every field becomes mandatory payload on every state snapshot
/// the client receives. Add a new field only when the frontend would
/// otherwise have to compute game logic (a CLAUDE.md violation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedViews {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_presentation: Option<ChoicePresentation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_source: Option<ChoiceSourceView>,
    /// Where the viewer's next pass leads. Serialized as an explicit `null` when
    /// the engine withholds it, so a display can tell "withheld" apart from an
    /// older writer that never carried the field.
    #[serde(default)]
    pub pass_destination: Option<PassDestination>,
    /// The same opaque pass as the exact choice, even if that list was omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_submission: Option<InteractionSubmission>,
    /// The viewer's engine-authored reaction-aware "Pass turn" install, bound by
    /// the engine to the semantic seat the reducer would store it under. It does
    /// not depend on the manual pass: a teammate who already passed has no pass
    /// left and may still arm the request. Omitted unless the live prompt admits
    /// the install for this viewer specifically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_turn_submission: Option<InteractionSubmission>,
    /// The viewer's own Resolve All run is paused at a window the viewer
    /// answers (their own seat, or a seat they control under CR 724.5) and
    /// waits on their explicit pass. Visibility only: whether the pass is
    /// offered now is `pass_destination`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_run_pause: Option<StackRunPause>,
    /// Why this viewer cannot arm an end-of-turn `SetAutoPass` on this frame. It
    /// is not the manual pass: a teammate who already passed has no pass left
    /// and may still arm the preference, so nothing is published for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_pass_refusal: Option<AutoPassRefusal>,
    /// Library pile keys for spells whose announcement starts before the card moves.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stack_library_pile_seats: BTreeMap<ObjectId, PlayerId>,
    /// Chooser-private ranking for an unrestricted creature-type prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named_choice_suggestions: Vec<String>,
    /// The sole player currently authorized to answer the live prompt. Omitted
    /// when there is no actor or multiple distinct authorized submitters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_authorized_submitter: Option<PlayerId>,
    /// CR 805.5a + CR 724.5: each living seat entitled to answer the live
    /// priority window that has not passed it yet — the parked representative
    /// plus every unpassed teammate on a shared-team window — paired with its
    /// authorized actor. Omitted on any non-priority window and whenever the
    /// owners would name only the holder (always so for individual seats),
    /// where consumers fall back to `WaitingFor::Priority`'s player. The
    /// browser AI scheduler drives the AI actors in this list so a teammate
    /// stays eligible while the window sits on its representative, and so an
    /// AI controller of humans is scheduled while a human controller of AI
    /// stays manual; it mirrors the headless driver's owner filter minus the
    /// AI membership check, which only the client knows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub priority_decision_bindings: Vec<DecisionBinding>,
    /// CR 805.10b + CR 724.5: each living seat entitled to submit the combined
    /// attack declaration — the parked representative plus every living
    /// teammate on a shared-turn window — paired with its authorized actor.
    /// Omitted on any non-declaration window and whenever the owners would
    /// name only the holder (always so for individual seats), where consumers
    /// fall back to `WaitingFor::DeclareAttackers`'s player. The client gates
    /// the attack-confirm controls off this list so a teammate stays eligible
    /// while the window sits on its representative; it mirrors the headless
    /// driver's owner filter minus the AI membership check, which only the
    /// client knows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declare_attackers_decision_bindings: Vec<DecisionBinding>,
    /// The authorized viewer's Scry identity, retained when the bounded
    /// interaction projection omits its opportunities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scry_prompt_id: Option<InteractionId>,
    /// Opaque canonical digest of this viewer's delivered prompt minus typed display data.
    /// CR 400.2 + CR 203.1 + CR 206.1: hidden information and printing cannot identify it.
    /// Serialization failure omits this field, selecting the client's legacy fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for_identity: Option<CanonicalDigest>,
    /// Identity of the current ordinary Priority window: one increment per applied boundary that
    /// opens a new ordinary Priority decision (a private write such as SetAutoPass counts only
    /// through the pass it causes; a fresh game state starts at 0; an auto-pass boundary that
    /// crosses several windows increments once), published only while
    /// `waiting_for` is ordinary Priority, identical for every viewer and spectator. Discloses
    /// only that a new Priority window opened, which every seat observes; never an interaction
    /// id, session, serial, action kind or actor, and nothing about prompts that are not
    /// Priority (a hidden-information prompt advances nothing; the window that follows it
    /// counts once). Unlike `state_revision` (which also bumps on preference writes) it stays
    /// put for display preferences and for boundaries that applied nothing, so a client can key
    /// its priority pause on it. Runtime-only: restarts at 0 for a restored game; clients key
    /// it with their session generation. Accepted disclosure: arming Auto-pass from the holder's
    /// own window (its pass moves the decision), a Priority-time TouchObject and a Debug action
    /// are observable as "a window opened"; a teammate's Auto-pass write while the holder keeps
    /// the window (Full Control) stays private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_window_identity: Option<u64>,
    /// Existing authoritative transition count, for equality comparisons only.
    /// Includes accepted state-changing actions and internal repairs, disclosing their
    /// occurrence/count, never contents. Fresh-engine restores may lower the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_revision: Option<u64>,
    /// The viewing player's own applied Un-card touch, present only while the
    /// board is still at the revision that touch produced. Absent for every
    /// other viewer and spectator, and whenever no touch receipt is current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_touch: Option<OwnTouchView>,
    /// Viewer-visible object ids in each player's shared exile pile. This is
    /// projected after face-down visibility filtering so the client can anchor
    /// rejection feedback without reimplementing private-information rules.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub visible_exile_object_ids: BTreeMap<PlayerId, Vec<ObjectId>>,
    /// Debug-only identities for the viewing player's own library. The normal
    /// `GameState` projection keeps those objects hidden; this capability is
    /// intentionally narrow so a debug browser can select a card by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub debug_library_cards: Vec<DebugLibraryCardView>,
    /// Present only for a format that shares a library or graveyard; names the
    /// seat whose `Player` container stores each shared pile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_piles: Option<SharedPilesView>,
    /// CR 121.1 + CR 702.24a: the draw an open unless-payment prompt asks the
    /// payer to perform — the resolved card count of one printed draw
    /// instruction and how many times it repeats (one per age counter for
    /// cumulative upkeep). Present only while that prompt is a draw cost, so
    /// the client renders these numbers instead of decoding the cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless_draw_cost: Option<UnlessDrawCostView>,
    /// Distinct, ordered keyword row lists, in first-use order (battlefield
    /// order, markers before preview-only). Both keyword maps index this table.
    ///
    /// Face-down permanents can have public keyword rows: their face-down
    /// profile (such as ward {2} from cloak or disguise) and external grants
    /// are public characteristics, not the hidden card's own text.
    /// `morph::apply_face_down_creature_characteristics` strips that text, and
    /// layer 1 reseeds the profile. Do not filter against `base_keywords` here:
    /// perpetual grants can legitimately be stored there too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyword_lists: Vec<Vec<KeywordView>>,
    /// Battlefield object ID to its board-marker list index in `keyword_lists`.
    /// Only keywords that matter to the object as a permanent get a marker.
    #[serde(
        default,
        skip_serializing_if = "HashMap::is_empty",
        serialize_with = "crate::types::deterministic_serde::hash_map"
    )]
    pub keyword_markers: HashMap<ObjectId, usize>,
    /// Battlefield object ID to its non-marker list index in `keyword_lists`.
    /// Includes casting and enters-only keywords; does not index cards off the battlefield.
    #[serde(
        default,
        skip_serializing_if = "HashMap::is_empty",
        serialize_with = "crate::types::deterministic_serde::hash_map"
    )]
    pub preview_only_keywords: HashMap<ObjectId, usize>,
    /// Ordered board statuses, keyed only by permanents with at least one row.
    ///
    /// `CantBeBlocked` covers an applicable bare static restriction or a live
    /// temporary grant: an until-end-of-turn modification that applied in
    /// layer 6. Only the first such grant can supply a source label. Its
    /// recorded public name can outlast the source leaving the battlefield;
    /// a concealed name does not suppress the row.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub battlefield_statuses: HashMap<ObjectId, Vec<PermanentStatusView>>,
    /// CR 400.7 + CR 607.2a: the cards currently exiled with each battlefield permanent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub linked_exile_ids: BTreeMap<ObjectId, Vec<ObjectId>>,

    /// CR 509.1g: public blocker-to-attacker relationships, flattened as
    /// `(blocker, attacker)` pairs for combat-line rendering. This is sorted
    /// deterministically so equivalent combat states have stable wire output.
    /// The filtered-view projection is explicitly derived from authoritative
    /// combat state because a transport filter may clear raw combat details.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocker_assignment_pairs: Vec<(ObjectId, ObjectId)>,

    /// CR 613.2a + CR 707.2: battlefield permanents whose copiable values are
    /// currently supplied by a copy effect (Layer 1a) — Clone, Phantasmal
    /// Image, Vesuvan Doppelganger, and every "enters as a copy" permanent.
    ///
    /// Such a permanent renders pixel-identical to what it copied (the copy
    /// effect overrides `printed_ref`, so even image lookup follows the copied
    /// card), leaving the player unable to tell the copy from the original on
    /// the board. Nothing already serialized distinguishes them: `is_copy`
    /// means "not represented by a card" (CR 707.10) and is cleared once a copy
    /// resolves onto the battlefield, and the copy modification lives on a
    /// transient continuous effect rather than the object. So the engine
    /// classifies it here rather than leaving the client to infer it.
    ///
    /// CR 708.2: face-down permanents are excluded — their characteristics are
    /// only those the face-down rules grant, so surfacing "copy" on one would
    /// leak hidden information.
    ///
    /// Sorted for stable serialization; absent when nothing is a copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copied_permanents: Vec<ObjectId>,

    /// CR 601.2h + CR 101.2: Only removable counters are offered for a distribution cost.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub counter_removal_cost_budgets: Vec<CounterRemovalBudget>,

    /// The engine-classified identity for every current legend-rule candidate.
    /// This is intentionally scoped to the active choice so the client can
    /// label each option without deriving copy status from raw object fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub legend_candidate_identities: BTreeMap<ObjectId, LegendCandidateIdentity>,

    /// CR 115.1 + CR 601.2c: what the LIVE target announcement is offering the
    /// announcing player, classified over CR 115.1's object/player axis. Derived
    /// from `TargetSelectionProgress::current_legal_targets` — deliberately the
    /// OFFERED set, not the slot's declared `legal_targets` or `TargetFilter`,
    /// which `legal_targets_for_slot` narrows by cross-slot constraint validation
    /// (CR 115.3) and completion feasibility; naming that superset would let the
    /// sentence and the clickable controls describe different populations.
    ///
    /// `game::interaction::target_sequence_projection` reads the same array and is
    /// the long-term home for this; fold it there and delete this field once
    /// `TargetingOverlay` consumes `viewerInteraction`. Absent unless a
    /// `TargetSelection` or `TriggerTargetSelection` prompt is live; where a viewer's
    /// characteristics are redacted (CR 400.2) it degrades to `Object` rather than
    /// answering confidently from the subset of the offer it can still resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_target_kind: Option<TargetChoiceKind>,

    /// Ordered keep controls and their reducer actions for the copy-target
    /// prompt's authorized submitter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy_retarget_keep_controls: Vec<CopyRetargetKeepControl>,

    /// Commander damage grouped by the attacking commander's current
    /// controller. Each inner entry preserves per-commander identity so
    /// partner commanders under one controller render as separate badges.
    /// Empty in non-Commander formats (see `derive_views` JIT short-circuit).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commander_damage_by_attacker: BTreeMap<PlayerId, Vec<CommanderDamageView>>,

    /// CR 309.4a-c: the named room each venturing player's marker sits on,
    /// keyed by that player. Absent for players with no dungeon in the command
    /// zone, and omitted entirely when nobody is venturing — which is every
    /// game without a dungeon card in it.
    ///
    /// CR 309.2b + CR 400.2 + CR 309.4: the dungeon card sits in the command
    /// zone, the command zone is a public zone, and the venture marker on it
    /// shows which room its owner is in. All of that is public, so this
    /// projection is not viewer-filtered.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dungeon_rooms: BTreeMap<PlayerId, DungeonRoomView>,

    /// CR 704.5c / CR 704.6b + CR 810.8d / CR 904.13c: the poison-loss rule each
    /// player with a nonzero poison-loss count is measured against, so the HUD
    /// states the threshold the SBA actually uses (a house-rule dial, or the
    /// shared fifteen) instead of a client literal. Keyed by PlayerId; omitted
    /// when nobody is poisoned. Poison counters and the format are public.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub poison_loss: BTreeMap<PlayerId, PoisonLossView>,

    /// Engine-authored coalesced view of the stack. Adjacent entries with
    /// the same (source, kind, description, targets) signature collapse
    /// into one `StackDisplayGroup` with a `count`. Empty when the stack
    /// is empty (JIT short-circuit). The frontend renders one card + ×N
    /// badge per group and never re-implements the grouping rule.
    /// Authoritative grouping lives in `game::stack::stack_display_groups`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stack_display_groups: Vec<StackDisplayGroup>,

    /// Display-ready facts for each stack entry: chosen targets, ability labels,
    /// paid cast facts, and public trigger context. Empty when the stack is empty.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub stack_entry_details: HashMap<ObjectId, StackEntryDisplay>,

    /// Display rows for offered copy-order spells that have left the stack.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub departed_copy_order_details: HashMap<ObjectId, DepartedCopyOrderDisplay>,

    /// CR 701.20a: the cards each stack entry keeps revealed ("If revealing a
    /// card causes a triggered ability to trigger, the card remains revealed
    /// until that triggered ability leaves the stack"), by name, keyed by the
    /// public stack entry id. Built from the authoritative lease map, so it
    /// disappears when the lease ends.
    ///
    /// CR 401.2: deliberately unindexed. A leased card that sits in a library
    /// stays a hidden object in the projected state, because naming that
    /// object would disclose its library position; this map is the only place
    /// its public identity appears, with no object id attached.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stack_revealed_cards: BTreeMap<ObjectId, Vec<String>>,

    /// Standalone back images keyed by the public pile card's display name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub public_pile_back_catalog_names: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_library_pile: Option<PrivateLibraryPileDisplay>,

    /// The staged arrangement prompt can order cards entering the graveyard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement_destination: Option<Zone>,

    /// CR 401.2 + CR 404.3: prompt-only identities for the arranger.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub graveyard_arrangement_names: BTreeMap<ObjectId, String>,

    /// CR 702.40a: the public number of copies the current Storm trigger will
    /// create, or that a newly cast Storm spell would create when no Storm
    /// trigger is pending. It is table-wide; spell copies never increment it.
    #[serde(default)]
    pub storm_count: u32,

    /// CR 702.40a: copy counts for Storm spells in the viewing player's hand.
    /// Keyed only by that viewer's hand object ids so hidden opponents' card
    /// abilities and the table-wide spell ledger cannot leak through the view.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub prospective_storm_counts: HashMap<ObjectId, u32>,

    /// CR 303.4 + CR 702.5: Auras attached to each player (Curse cycle,
    /// Faith's Fetters-class). Players have no `attachments` back-link
    /// because they aren't `GameObject`s — this projection is the engine's
    /// answer to "which Auras enchant player X" so the HUD can render them
    /// tucked next to each player's avatar without scanning the battlefield
    /// itself. Mirrors the Object-host case (`GameObject::attachments`)
    /// shape-for-shape: the value list contains battlefield ObjectIds whose
    /// `attached_to` resolves to the keyed PlayerId. Empty entries omitted
    /// — a player with no enchanting Auras simply has no key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auras_attached_to_player: BTreeMap<PlayerId, Vec<ObjectId>>,

    /// CR 702.188a + 604.1: web-slinging alt-cost the VIEWING player may pay for each
    /// qualifying card in their OWN hand. Keyed by hand ObjectId. Populated ONLY for
    /// the `viewer` passed to derive_views and ONLY from that viewer's hand — never
    /// another player's — so it cannot leak which opponent/AI cards qualify, even
    /// when derive_views is handed an unfiltered state. Empty when no viewer, no
    /// granting static, or no qualifying card.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub web_slinging_costs: HashMap<ObjectId, ManaCost>,

    /// CR 709.3 + CR 712.8b: for each card the VIEWER may cast whose player
    /// chooses a spell face at cast time (a split card such as a Room, or a
    /// spell//spell MDFC), the live cost of the OTHER face — the one the
    /// single-cost `spell_costs` sweep never reports, because that sweep
    /// prepares the live face only. Resolved by
    /// `casting::display_back_face_spell_cost`, so every cost-modifying static
    /// that shapes the live face's badge shapes this one too. Keyed by ObjectId.
    /// The cost badge renders both faces from this map; presence here is the
    /// engine's statement that the card has two payable spell faces, so the
    /// frontend never inspects layouts to decide.
    ///
    /// Viewer-scoped by the cast pipeline itself, the way `spell_costs` is:
    /// `display_spell_cost`'s eligibility admits another player's card only
    /// under a permission naming the viewer (CR 109.5), so no owner pre-filter
    /// sits here — the same warning `spell_costs` carries against one. (On
    /// the served path the viewer projection has already redacted a hidden
    /// foreign card's back face, so that permission matters for the public
    /// zones.) A face-down card is excluded (CR 406.3a: a card exiled face
    /// down has no characteristics). Computed only while the viewer holds priority, which
    /// is stricter than `spell_costs`'s binding to the priority holder; the
    /// frontend pairs a back cost only with a live front. Which zones offer the
    /// choice is the gate's question, not this map's. Cost: a state clone per
    /// card that passes the gate, plus the display preparation's own. Empty
    /// when no viewer or no such card.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub back_face_spell_costs: HashMap<ObjectId, ManaCost>,

    /// CR 202.3: nonzero results of `GameObject::effective_mana_value`, keyed by
    /// object ID, so a client never adds up a `mana_cost` itself. A split card
    /// with both halves loaded counts both off the stack, except a battlefield
    /// Room (CR 202.3d + CR 709.5). A transformed permanent uses its front face's
    /// cost (CR 202.3b). A finalized {X} spell on the stack uses its recorded X
    /// (CR 202.3e). The map omits objects marked face down in the supplied state
    /// and results of zero. It hides nothing itself: what a viewer may see is
    /// decided by the projection the caller supplies (CR 400.2).
    ///
    /// It inherits the gaps of `effective_mana_value`: the door costs of a
    /// battlefield Room, melded permanents, and spells cast with disturb while on
    /// the stack.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mana_values: BTreeMap<ObjectId, u32>,

    /// CR 709.5b + CR 709.5e + CR 707.2: both halves of each battlefield Room,
    /// resolved through `room::effective_room_halves` so a permanent that is a
    /// COPY of a Room reports the halves it COPIED. The unlock special action
    /// names a half and costs that half's mana cost, and for a copy neither is
    /// on the recipient's own printed card — its `back_face` is empty and its
    /// printed name is its own. Deriving printed order is engine work besides
    /// (`room::live_face_door` reads `modal_back_face`, the CR 709.5d mapping),
    /// so the frontend is handed the resolved pair and only formats it.
    ///
    /// Face-down permanents are excluded: CR 708.2a gives them no name or mana
    /// cost to publish.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub room_half_identities: HashMap<ObjectId, crate::types::ability::RoomCopiableHalves>,

    /// Preview text by object and live ability index. Supply full text for
    /// activations missing from the image and a compact Equip label when
    /// the image matches but the object has no stored ability at that index.
    /// Only legal ActivateAbility actions create rows in the preview.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub activation_preview_text: HashMap<ObjectId, BTreeMap<usize, String>>,

    /// Player-affecting continuous conditions (CR 104.2b / 119.7 / 119.8 /
    /// 118.3 / 101.2 / 702.50b) the HUD renders as status icons. Aggregates
    /// the statics-scanned `player_has_*` authorities and the stored
    /// `restrictions`/`epic_effects` so the frontend never re-scans static
    /// abilities to learn that a player "can't gain life" or "can't cast".
    /// Empty (and omitted) in the dominant case where no player is afflicted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub player_status: Vec<PlayerStatusView>,

    /// CR 118.3a + CR 601.2g: during the viewer's own manual mana payment for a
    /// spell or a manual mana ability, the portion of the locked cost still
    /// UNPAID by the pool units they have pinned (selected) so far — the cost
    /// reduced against a pool of ONLY those pinned units. Lets the payment UI
    /// show the cost shrinking as the player picks mana, and "covered"
    /// (`NoCost`) when their selection alone pays the whole cost. `None` outside
    /// a non-convoke spell `ManaPayment` or a manual `ManaAbilityManaPayment` the
    /// viewer controls. Viewer-scoped — one caster's private in-progress choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_payment_remaining: Option<ManaCost>,

    /// CR 601.2g + CR 602.2b + CR 605.3a: the viewer's own manual payment of a
    /// mana ability's mana cost — its source, the mana it costs (X announced)
    /// and the pool units they've directed. `None` outside that window.
    /// Viewer-scoped, like `pending_payment_remaining`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mana_ability_payment: Option<ManaAbilityPaymentView>,

    /// CR 605.3b + CR 724.5: the recorded manual mana taps the live prompt
    /// lets the viewer undo (`GameAction::UntapLandForMana`) — each seat's
    /// taps, published to that seat's authorized submitter (so a player
    /// controlling another player sees the controlled player's undos), and
    /// each passes the reducer's own check
    /// (`mana_sources::check_mana_tap_undoable`), so a land whose mana was
    /// already spent is not offered. The board renders its undo affordance
    /// from this list alone. Viewer-scoped, like `pending_payment_remaining`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undoable_mana_taps: Vec<ObjectId>,

    /// CR 901: Engine-authored Planechase presentation state. The frontend
    /// renders this directly instead of deriving the active plane from command
    /// zone objects or recomputing planar-die legality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planechase: Option<PlanechaseView>,

    /// CR 904: Engine-authored Archenemy presentation state. The frontend
    /// renders this directly instead of deriving active schemes from command
    /// zone objects or recomputing side membership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archenemy: Option<ArchenemyView>,

    /// Engine-authored Horde presentation state. The frontend renders this
    /// directly instead of selecting a deployed Boss from command-zone objects
    /// or classifying Horde and survivor seats itself. Present in every Horde
    /// game; the Boss list is empty before the first stage deploys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horde: Option<HordeView>,

    /// CR 101.4 + CR 103.1 + CR 500.7 + CR 614.10 + CR 805.4: Compact
    /// multiplayer turn-order slots. Empty for one-on-one games because the
    /// existing active-player ring is sufficient; populated by engine-owned
    /// projection so the frontend never computes extra/skipped/controlled turn
    /// order from raw state. Empty until the starting player is determined
    /// (CR 103.1: there is no turn order before the starting player).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_order: Vec<TurnOrderSlotView>,

    /// One-based projected turn position for the viewing player. This keeps
    /// player-specific turn-order interpretation in the engine while allowing
    /// the client to render "You take turn N" directly. Empty until the
    /// starting player is determined (CR 103.1: there is no turn order before
    /// the starting player).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_turn_number: Option<u8>,

    /// CR 103.1 + CR 103.1a + CR 805.3: the viewer's side relative to the starting
    /// side, for a game of exactly two sides that each take one turn per round
    /// (two-player, Two-Headed Giant, Archenemy, Horde). `None` for an unseated
    /// viewer, before the starting player is determined, and in every other
    /// multiplayer game — where `viewer_turn_number` carries the viewer's position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_play_draw: Option<PlayDrawPosition>,

    /// CR 733.2a: the `∞` HUD rows — one per (attributed player, pumped axis) of
    /// every unbounded-resource loop in `GameState::unbounded_resources`. The
    /// engine decides the axis identity, the player attribution
    /// ([`attribution_player`]) and the display family ([`family_of`], published as
    /// `unbounded_families` below); the frontend renders what it is handed.
    /// Empty (and omitted) in the dominant case where no loop is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unbounded_resources: Vec<UnboundedResourceView>,

    /// The `∞` badges: one row per `(attributed player, family)` of `unbounded_resources`
    /// ([`UnboundedFamilyView`]). Empty (and omitted) whenever `unbounded_resources` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unbounded_families: Vec<UnboundedFamilyView>,

    /// CR 733.2a / CR 110.1: the battlefield objects forming an accepted
    /// object-growth loop's "∞ pile" — the winning controller's tapped fodder-class
    /// members (projected from `GameState::unbounded_loop_pile`, filtered to objects
    /// still on the battlefield). The frontend renders `∞` (not `×N`) on any
    /// battlefield group whose members are all in this set. Public board state — no
    /// viewer filtering. Empty (and omitted) when no object-growth loop is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unbounded_pile: Vec<ObjectId>,

    /// CR 733.2a: the open loop-shortcut window's own repetition ceiling — the largest number of
    /// repetitions the proposal may specify. Absent whenever no such window is open, and absent for
    /// a window whose producer never narrowed the bound. Display surfaces state it; nothing
    /// re-derives or clamps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounded_loop_max_repetitions: Option<u32>,

    /// CR 122.1 + CR 733.2a: the COMPLETE per-object counter-display projection — every counter
    /// row every display surface renders, for EVERY object that has one, in ANY zone. The single
    /// authority for counter display: the client looks up its object's [`ObjectCounterDisplay`]
    /// and renders it, joining nothing, filtering nothing, sorting nothing, and interpreting no
    /// counter type. Produced by `counter_display_views`.
    ///
    /// TWO DISTINCT EXISTENCE GATES, and conflating them is the bug this shape exists to prevent:
    ///   - A FINITE row exists iff the object's own map carries that counter with a POSITIVE count
    ///     (`types::counter::positive_counter_entries` — CR 122.1, a zero map entry is not a
    ///     marker). It is NOT battlefield-gated. CR 122.2 already makes counters cease to exist on
    ///     a zone change, and `zones::counters_persist_on_move` is the SINGLE authority for the
    ///     CR 113.6b carve-out that overrides it (Skullbriar, Me the Immortal) — so a zone gate
    ///     here would be a second, weaker copy of that rule, and it would also delete a suspended
    ///     card's time counters in exile (CR 702.62b). The projection defers; it never re-derives.
    ///   - The `Unbounded` ANNOTATION exists iff the pair is registered in
    ///     `GameState::unbounded_counter_targets` AND the bearer is on the LIVE battlefield.
    ///     CR 110.1: a permanent is a card or token on the battlefield, and the CR 733.2a mark
    ///     claims a PERMANENT's counters are being pumped — off the battlefield there is no
    ///     permanent, so the annotation drops while a persisting finite row may survive.
    ///
    /// Cross-seat duplication is structurally impossible rather than deduplicated: the row key is
    /// `(ObjectId, CounterType)`, so the per-seat store holding one pair twice yields one row.
    ///
    /// ORDER: `Unbounded` rows lead, then `CounterType`'s declaration `Ord` inside each class.
    /// The lead is display salience under clipping — all five subscribed strips are fixed-size
    /// overlay stacks, so a row pushed past the fold is a row the player does not see, and the `∞`
    /// state is the exceptional one. The finite tie-break is `CounterType`'s `Ord` because that is
    /// already the order `counter_map_serde` puts `objects[*].counters` on the wire in, so the
    /// finite-only case — the dominant case — renders exactly as it did before.
    ///
    /// PAYLOAD: this field's population grew from `∞`-registered battlefield pairs (usually zero
    /// entries) to every counter-bearing object. Measured on the production dumps this PR drives:
    /// ONE entry on a 411-object board and ZERO on a 410-object one, and `HashMap::is_empty` still
    /// omits the channel entirely for a counterless board.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub counter_display: HashMap<ObjectId, ObjectCounterDisplay>,

    /// CR 119.3 + CR 733.2a: per-player life-readout magnitude — `Unbounded`
    /// while some marked `Life` axis for that seat is rising. CR 810.9a: a rising
    /// shared-life side marks every living member, because every member's plate
    /// reads the side's total. Only non-`Finite` entries are emitted.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub life_magnitude: BTreeMap<PlayerId, DisplayMagnitude>,

    /// The starting total the engine publishes for each individual seat —
    /// `GameState::starting_life_total` for a seat whose life is its own: the share
    /// it was dealt (config/roster plus the optional dealt-remainder receipt; no
    /// receipt means the deal carried no nonzero remainder, so the share is the
    /// floor value the seat received). Pooled and no-life seats are omitted; a
    /// pooled side's baseline is `shared_life[..].starting`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub starting_life: BTreeMap<PlayerId, i32>,
    /// Current exact field sums and `GameState::starting_life_total` baselines. A
    /// pooled side's baseline is the team's whole configured total (CR 810.9a), also
    /// for a game dealt before the exact odd deal, which read that same total.
    /// Members are collected once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_life: Vec<SharedLifeView>,
    /// Per-seat life projection (tier and bar numbers). Shared sides repeat the
    /// side's projection on each living member. Seats with no life total are
    /// absent; an unbounded seat, and a departed seat of a shared side, carries
    /// the tier and no bar.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub life_projections: BTreeMap<PlayerId, LifeProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnView>,

    /// CR 508.1a + CR 510.1a + CR 120.3a/b: per-candidate-attacker projection of unblocked
    /// damage, published only while the attack declaration prompt is open; keyed by attacker
    /// id. Display-only; before replacement and prevention effects (CR 614.1 / CR 615.1).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub unblocked_attack_previews: HashMap<ObjectId, UnblockedAttackPreview>,

    /// CR 506.4c: each attacking creature's current attack target, keyed by attacker id. An
    /// attacker whose relation has ended is absent: it is still an attacking creature, but it
    /// is not attacking any player, planeswalker, or battle.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub attack_targets: HashMap<ObjectId, AttackTarget>,

    /// CR 510.1c + CR 702.19b: the lethal-first default for the open
    /// `WaitingFor::AssignCombatDamage` prompt — lethal damage to each blocker in order, then
    /// the excess to whatever can currently receive it (CR 702.19c, CR 702.19e, CR 506.4c).
    /// Derived from live combat state on every delivery, so it follows a recipient that leaves
    /// while the prompt stays open. Advisory only: action validation never reads it. Absent
    /// outside that prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combat_damage_suggestion: Option<CombatDamageSplit>,

    /// CR 510.1c + CR 702.19b: the total for normal assignment on the open
    /// `WaitingFor::AssignCombatDamage` prompt, including zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combat_damage_normal_total: Option<u32>,

    /// CR 102.3 + CR 805.1: teammate membership per seat — the other seats on
    /// the seat's side of the team grouping (`topology::sides`), in side
    /// order. Departed seats stay listed (sides are stable across
    /// elimination); Eliminated display stays owned by existing `eliminated`
    /// styling. Seats with no mates are omitted, so formats without teams
    /// omit the field entirely. Computed for every snapshot,
    /// viewer-independent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub teammates: BTreeMap<PlayerId, Vec<PlayerId>>,

    /// Star brief rule 2: enemy membership per seat — the seats across the
    /// ring the seat must defeat (`star::star_enemies`), in `seat_order`
    /// iteration order. Departed seats stay listed (the ring never prunes);
    /// seats with no enemies are omitted, so non-Star formats omit the field
    /// entirely. Computed for every snapshot, viewer-independent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub enemies: BTreeMap<PlayerId, Vec<PlayerId>>,

    /// CR 104.2c + CR 810.8a: every player who won the ended game
    /// (`elimination::game_winners`), in side order — the whole winning team in a
    /// game between teams, including members who left earlier; the winner alone in
    /// an individual format. Empty, and omitted, while the game is in progress, on a
    /// draw, and between games of a match. Viewer-independent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub game_winners: Vec<PlayerId>,

    /// CR 104.1 + CR 104.3: who has left the game on the board, and the result of every
    /// finished game of the match. Absent until a player has left or a game has ended.
    /// Unlike `game_winners` it stays available between games. Viewer-independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_record: Option<std::sync::Arc<crate::types::game_record::GameRecord>>,

    /// The index in `game_record.finished` of the result to show for the game on the board.
    /// Absent during a game, and when a match forfeit or settlement decided the match. A
    /// settlement that agrees with a match its games already completed leaves it in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_result: Option<usize>,
}

/// CR 701.20a + CR 701.20e: The face assignment and unindexed display of the chooser's piles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateLibraryPileDisplay {
    pub faces: crate::types::ability::PileFaceAssignment,
    pub face_down_count: usize,
    pub face_up_names: Vec<String>,
}

fn private_library_pile_display(
    state: &GameState,
    waiting_for: &WaitingFor,
) -> Option<PrivateLibraryPileDisplay> {
    let frame = state.private_library_piles.as_ref()?;
    let (face_down_count, face_up_names) = match waiting_for {
        WaitingFor::SeparatePilesPartition { .. } => (0, Vec::new()),
        WaitingFor::SeparatePilesChoice { current, .. } => (
            current.pile_a.len(),
            super::effects::separate_piles::private_library::public_pile_names(
                state,
                &frame.face_up,
            ),
        ),
        WaitingFor::Priority { .. }
        | WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::DigChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::RevealChoice { .. }
        | WaitingFor::SearchChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::OutsideGameChoice { .. }
        | WaitingFor::ChooseFromZoneChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::DiscardChoice { .. }
        | WaitingFor::HeroEventChoice { .. }
        | WaitingFor::EffectZoneChoice { .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::NamedChoice { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::ModeChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::AlternativeCastChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::AbilityModeChoice { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::AuctionBid { .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::SectorAssignment { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. }
        | WaitingFor::PayAmountChoice { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. }
        | WaitingFor::PhyrexianPayment { .. } => return None,
    };
    Some(PrivateLibraryPileDisplay {
        faces: crate::types::ability::PileFaceAssignment::FaceDownFirst,
        face_down_count,
        face_up_names,
    })
}

/// Serialize-only wrapper. The wire shape is
/// `{ state: <GameState>, derived: <DerivedViews> }`.
#[derive(Debug)]
pub struct ClientGameStateRef<'a> {
    /// Owned when [`Self::wrap`] computed the projection, borrowed when a
    /// [`Self::wrap_filtered`] caller supplied it.
    state: Cow<'a, GameState>,
    derived: DerivedViews,
}

impl Serialize for ClientGameStateRef<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        #[derive(Serialize)]
        struct ClientGameStateEnvelope<'a> {
            state: &'a serde_json::Value,
            derived: &'a DerivedViews,
        }

        let state = client_state_wire_value(&self.state).map_err(serde::ser::Error::custom)?;
        ClientGameStateEnvelope {
            state: &state,
            derived: &self.derived,
        }
        .serialize(serializer)
    }
}

/// Produces the client-only state representation without changing the trusted
/// persistence schema of [`GameState`]. Delayed-trigger receipts and their
/// allocators authorize replay/transition handling; clients receive neither
/// those private capabilities nor the resolved journal that contains them.
/// The prompt identity shares both the typed paid-cast cleanup redaction and recursive
/// trigger-firing redaction below. Future private removals reaching `waiting_for` must
/// remain shared with [`delivered_prompt_identity`].
fn client_state_wire_value(state: &GameState) -> serde_json::Result<serde_json::Value> {
    let mut projected_state = crate::game::visibility::project_paid_cast_cleanup_authority(state);
    crate::game::visibility::redact_waiting_for_iteration_members(&mut projected_state.waiting_for);
    crate::game::visibility::redact_mana_recipient_prompt_authority(&mut projected_state);
    if let Some(pending) = projected_state.pending_replacement.as_mut() {
        pending.redact_terminal_spell_report();
    }
    let mut value =
        crate::types::ability::without_printed_clauses(|| serde_json::to_value(&projected_state))?;
    let Some(root) = value.as_object_mut() else {
        return Ok(value);
    };

    // This JSON-only marker records provenance for persistence ingress. It is
    // intentionally not a `GameState` field: client projections remain
    // transportable, but a projection must never be accepted as a trusted
    // restore authority. A positive marker avoids inferring provenance from
    // mutable redaction lists or from private execution carriers.
    root.insert("wire_projection".to_string(), serde_json::Value::Bool(true));

    root.remove("next_delayed_trigger_token");
    root.remove("next_delayed_trigger_instance");
    root.remove("loop_decision_tally");
    root.remove("next_resolution_cast_offer_id");
    root.remove("next_damage_delivery_owner_id");
    root.remove("next_attach_operation_id");
    root.remove("pending_trigger_firing");
    root.remove("stack_trigger_firings");
    root.remove("resolving_trigger_firing");
    root.remove("resolving_stack_outcome");
    root.remove("resolving_stack_metadata");
    root.remove("resolved_rules_journal");
    root.remove("stack_resolution_session");
    // The client never reads the reaction-aware Pass turn record; the engine
    // publishes only the derived `passTurnResponseTo` field.
    root.remove("pass_turn_shortcuts");
    // CR 605.4a + CR 117.3c: Defense in depth. Both are trusted persistence
    // authorities, never client schema.
    root.remove("pending_triggered_mana_resume");
    root.remove("pending_trigger_construction_priority_recipient");
    // Same defense in depth for the original Cube multiset: undealt entries and
    // their copy counts are pack-generation input the viewer filter also drops.
    root.remove("booster_pack_pool");

    redact_private_trigger_firing(&mut value);

    Ok(value)
}

/// Removes every private firing/provenance carrier recursively. Resolution
/// frames evolve frequently, so redacting only named queue paths would leak a
/// newly nested continuation without any compiler signal.
fn redact_private_trigger_firing(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            for key in [
                "provenance",
                "linked_exile",
                "firing",
                "firing_classification",
                "damage_delivery_owner",
                "revealed_cards_by_player",
                "copied_face",
                "trigger_firing",
                "stack_trigger_firings",
                "resolving_trigger_firing",
            ] {
                object.remove(key);
            }
            for child in object.values_mut() {
                redact_private_trigger_firing(child);
            }
        }
        serde_json::Value::Array(values) => {
            for child in values {
                redact_private_trigger_firing(child);
            }
        }
        _ => {}
    }
}

impl<'a> ClientGameStateRef<'a> {
    /// Wrap an unfiltered borrowed `GameState` with its derived projections.
    /// Viewer-filtered paths must use [`Self::wrap_filtered`] so redaction cannot
    /// erase an authoritative decision projection.
    pub fn wrap(state: &'a GameState, viewer: Option<PlayerId>) -> Self {
        // CR 601.2h + CR 608.2c: direct client snapshots must pass through the
        // same identity/knowledge redaction as the filtered-viewer path. An
        // unscoped wire has no authenticated actor, so it must keep the canonical
        // base and never materialize a staged shadow.
        let projection = match viewer {
            Some(viewer) => crate::game::visibility::filter_state_for_viewer(state, viewer),
            None => crate::game::visibility::filter_state_for_unseated_viewer(state),
        };
        Self::from_projection(state, Cow::Owned(projection), viewer)
    }

    /// [`Self::wrap`] for a seated viewer with an explicit hand-disclosure
    /// choice (the local "Show AI Hand" toggle). The engine decides whether the
    /// viewer may receive it; an unauthorized request yields the rules projection.
    pub fn wrap_with_hand_disclosure(
        state: &'a GameState,
        viewer: PlayerId,
        disclosure: crate::game::visibility::HandDisclosure,
    ) -> Self {
        let projection = crate::game::visibility::filter_state_for_viewer_with_hand_disclosure(
            state, viewer, disclosure,
        );
        Self::from_projection(state, Cow::Owned(projection), Some(viewer))
    }

    /// Wrap a viewer-filtered state while deriving rules-authoritative fields
    /// from the pre-filter state. Filtering may redact control/session records;
    /// it must not change who can submit the current decision.
    pub fn wrap_filtered(
        authoritative_state: &GameState,
        filtered_state: &'a GameState,
        viewer: Option<PlayerId>,
    ) -> Self {
        Self::from_projection(authoritative_state, Cow::Borrowed(filtered_state), viewer)
    }

    fn from_projection(
        authoritative_state: &GameState,
        projection: Cow<'a, GameState>,
        viewer: Option<PlayerId>,
    ) -> Self {
        let derived = derive_filtered_views(authoritative_state, &projection, viewer);
        Self {
            state: projection,
            derived,
        }
    }

    /// The state the envelope's `state` half is serialized from.
    pub fn state(&self) -> &GameState {
        &self.state
    }
}

/// Owned counterpart for deserialize paths. The JSON shape matches
/// `ClientGameStateRef` exactly — fields named identically, no
/// `#[serde(flatten)]` — so serialize/deserialize round-trip is lossless.
///
/// A [`ClientGameStateRef::wrap_filtered`] payload is a VIEWER PROJECTION: its
/// `state` half carries `viewer_projection: Some(..)`. That decodes fine here —
/// displaying a projection is exactly what this type is for.
///
/// What a projection may NOT do is come back as a saved game. A state-restore
/// flow must ingest an authoritative snapshot through the
/// `TrustedGameStateEnvelope` / `PersistedGameState` route, where
/// `reject_viewer_projection_as_authority` refuses a marked projection. That is
/// deliberate: a projection has had the RNG seed zeroed, the rules journal
/// cleared and every private resume cursor blanked while its public
/// `waiting_for` survives, so installing one leaves a prompt no player can
/// answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientGameState {
    pub state: GameState,
    pub derived: DerivedViews,
}

/// CR 118.3a + CR 601.2g: the cost still unpaid by `viewer`'s pinned pool units
/// during their own manual mana payment for a spell or a manual mana ability.
/// Reduces the locked cost against a pool containing ONLY the pinned units (so
/// the residual is exactly what the player has chosen to spend), under the same
/// spend-restriction context the finalize spend uses (`PaymentContext::Spell`
/// for a spell, the activation's context for a mana ability). Returns `None`
/// unless the viewer is mid (non-convoke) spell `ManaPayment` with a pending
/// cast, or mid their own manual `ManaAbilityManaPayment` — activated-ability
/// mana payment keeps its full-cost display, and convoke/improvise/delve pay
/// via board taps tracked by their own staged UI.
///
/// Uses the payment's typed mana-spend permission when matching pinned units to
/// colored or colorless requirements. This projection subtracts only pinned
/// mana units; it does not subtract life payments.
fn pending_payment_remaining(
    state: &GameState,
    authority: &GameState,
    viewer: PlayerId,
) -> Option<ManaCost> {
    if let Some(pending) = manual_mana_ability_payment(authority, viewer) {
        let cost =
            crate::game::mana_abilities::pending_mana_sub_cost(authority, pending).ok()??;
        // CR 602.2a + CR 609.4b: use the announced grant for the residual,
        // just as confirmation does. Viewer filtering clears that snapshot.
        let activation_context =
            crate::game::casting::pending_mana_ability_payment_context(authority, pending);
        return remaining_after_pins(
            authority,
            viewer,
            pending.source_id,
            &pending.pinned_pool_units,
            &cost,
            Some(&activation_context.as_payment_context()),
        );
    }

    let WaitingFor::ManaPayment {
        player,
        convoke_mode,
    } = &state.waiting_for
    else {
        return None;
    };
    if *player != viewer || convoke_mode.is_some() {
        return None;
    }

    let pending = state.pending_cast.as_ref()?;
    // The mana portion the spend funnel reduces is `pending.cost` for both spells
    // and activations; live-shrink is scoped to spell casts, where that cost is
    // exactly what the payment panel displays (no activated-ability cost mismatch).
    if pending.activation_ability_index.is_some() {
        return None;
    }

    // CR 106.6: reduce under the SAME spend-restriction context the finalize
    // spend uses, so restricted mana the spell can't accept stays in the residual.
    let spell_meta = crate::game::casting::build_spell_meta(state, viewer, pending.object_id);
    let ctx = spell_meta.as_ref().map(PaymentContext::Spell);
    remaining_after_pins(
        state,
        viewer,
        pending.object_id,
        &pending.pinned_pool_units,
        &pending.cost,
        ctx.as_ref(),
    )
}

/// CR 118.3a + CR 106.6: `cost` reduced against a scratch pool of ONLY
/// `viewer`'s pinned units (their current selection), under `ctx` and the
/// payment's mana-spend permission for `source`.
fn remaining_after_pins(
    state: &GameState,
    viewer: PlayerId,
    source: ObjectId,
    pins: &[ManaPipId],
    cost: &ManaCost,
    ctx: Option<&PaymentContext<'_>>,
) -> Option<ManaCost> {
    let player_obj = state.players.iter().find(|p| p.id == viewer)?;
    let selected = ManaPool::from_units(
        player_obj
            .mana_pool
            .units()
            .filter(|unit| pins.contains(&unit.pip_id)),
    );
    Some(crate::game::mana_payment::reduce_cost_by_pool(
        &selected,
        cost,
        ctx,
        crate::game::casting::player_mana_spend_permission_for_payment(
            state,
            viewer,
            Some(source),
            ctx,
        ),
        None,
    ))
}

/// CR 601.2g + CR 605.3a: the mana ability `viewer` is paying for by hand in
/// its own `ManaAbilityManaPayment` window. An automatic window is paid by
/// activating mana abilities alone, so it has nothing to display here.
fn manual_mana_ability_payment(state: &GameState, viewer: PlayerId) -> Option<&PendingManaAbility> {
    let WaitingFor::ManaAbilityManaPayment {
        player,
        pending_mana_ability,
    } = &state.waiting_for
    else {
        return None;
    };
    (*player == viewer
        && crate::game::casting::payment_mode_pays_mana_manually(pending_mana_ability.payment_mode))
    .then_some(pending_mana_ability.as_ref())
}

/// CR 601.2g + CR 602.2b + CR 605.3a: the viewer's own manual mana-ability
/// payment window — the source, its mana sub-cost (X announced) and the pins
/// still naming a unit in their pool.
fn mana_ability_payment_view(
    state: &GameState,
    viewer: PlayerId,
) -> Option<ManaAbilityPaymentView> {
    let pending = manual_mana_ability_payment(state, viewer)?;
    let cost = crate::game::mana_abilities::pending_mana_sub_cost(state, pending).ok()??;
    let pool = &state.players.iter().find(|p| p.id == viewer)?.mana_pool;
    Some(ManaAbilityPaymentView {
        source_id: pending.source_id,
        cost,
        pinned_pool_units: pending
            .pinned_pool_units
            .iter()
            .copied()
            .filter(|pip| pool.contains_pip(*pip))
            .collect(),
    })
}

/// CR 309.4a-c: name the room each venturing player's marker currently sits on.
///
/// `dungeon_progress` may keep an entry with `current_dungeon: None` after a
/// dungeon is completed (CR 309.7), so the active dungeon — not the presence of
/// an entry — is the projection's gate. Empty (and omitted from the wire) in
/// every game without a dungeon, which is the dominant case.
fn dungeon_rooms(state: &GameState) -> BTreeMap<PlayerId, DungeonRoomView> {
    state
        .dungeon_progress
        .iter()
        .filter_map(|(&player, progress)| {
            let dungeon = progress.current_dungeon?;
            Some((
                player,
                DungeonRoomView {
                    dungeon,
                    dungeon_name: crate::game::dungeon::get_definition(dungeon)
                        .name
                        .to_string(),
                    room: crate::game::dungeon::room_preview(dungeon, progress.current_room),
                    room_count: crate::game::dungeon::room_count(dungeon),
                    card: crate::game::dungeon::card_view(dungeon),
                    rooms: crate::game::dungeon::room_nodes(dungeon),
                },
            ))
        })
        .collect()
}

/// The poison-loss rule one player is measured against, projected from
/// `players::poison_loss_measure` — the authority the poison SBA reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoisonLossView {
    pub scope: PoisonLossScope,
    pub threshold: u32,
    pub proximity: PoisonLossProximity,
}

/// Display classification (no CR): how close a player's poison-loss count is
/// to its threshold, which the HUD badge styles from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PoisonLossProximity {
    /// More than `POISON_NEAR_LETHAL_MARGIN` counters short of the threshold.
    Normal,
    /// Within `POISON_NEAR_LETHAL_MARGIN` counters of the threshold.
    NearLethal,
}

/// Display-only: how many counters short of the loss threshold the HUD starts
/// warning. 2 reproduces the badge's pre-dial `value >= 8` at the CR default
/// of ten. No CR governs it.
const POISON_NEAR_LETHAL_MARGIN: u32 = 2;

/// CR 704.5c / CR 704.6b + CR 810.8d: the poison-loss rule for every player
/// with a nonzero poison-loss count, read from the same measure the SBA uses.
/// Empty (and omitted from the wire) when nobody is poisoned.
fn poison_loss(state: &GameState) -> BTreeMap<PlayerId, PoisonLossView> {
    state
        .players
        .iter()
        .filter_map(|player| {
            let measure = poison_loss_measure(state, player)?;
            (measure.count > 0).then(|| {
                let proximity = if measure.count.saturating_add(POISON_NEAR_LETHAL_MARGIN)
                    >= measure.threshold
                {
                    PoisonLossProximity::NearLethal
                } else {
                    PoisonLossProximity::Normal
                };
                (
                    player.id,
                    PoisonLossView {
                        scope: measure.scope,
                        threshold: measure.threshold,
                        proximity,
                    },
                )
            })
        })
        .collect()
}

/// CR 115.1 + CR 601.2c: classify what the LIVE target announcement is offering
/// the announcing player, so the client can name the choice instead of
/// re-deriving it from raw object fields.
///
/// `None` whenever no target announcement is live. Both gated variants carry
/// `selection: TargetSelectionProgress`, so one combined arm covers the whole
/// class: `TargetSelection` is the `PendingCast`-carrying path (spell casts,
/// activated abilities, loyalty abilities) and `TriggerTargetSelection` is the
/// trigger path.
fn current_target_kind(state: &GameState) -> Option<TargetChoiceKind> {
    let selection = match &state.waiting_for {
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => selection,
        _ => return None,
    };
    // The LIVE, NARROWED offer. Not `target_slots[..].legal_targets`:
    // `legal_targets_for_slot` filters the slot's declared set by cross-slot
    // constraint validation (CR 115.3) and completion feasibility, and it is
    // the narrowed array the client turns into clickable controls.
    target_choice_kind(state, &selection.current_legal_targets)
}

/// CR 707.10c + CR 724.5: project the retarget walk's keep permissions for
/// its authorized submitter. At the final position, either accepted keep
/// action completes the walk, so the view offers at most one control.
fn copy_retarget_keep_controls(
    state: &GameState,
    authority: &GameState,
    viewer: Option<PlayerId>,
) -> Vec<CopyRetargetKeepControl> {
    let (
        Some(viewer),
        WaitingFor::CopyRetarget {
            player,
            target_slots,
            current_slot,
            can_keep_rest,
            announcer_election: None,
            ..
        },
    ) = (viewer, &state.waiting_for)
    else {
        return Vec::new();
    };
    if super::interaction::interaction_submitter_for_owner(authority, *player) != viewer {
        return Vec::new();
    }
    let Some(slot) = target_slots.get(*current_slot) else {
        return Vec::new();
    };

    let has_later_slot = *current_slot + 1 < target_slots.len();
    let mut controls = Vec::new();
    if *can_keep_rest && (has_later_slot || !slot.can_keep) {
        controls.push(CopyRetargetKeepControl {
            label: if has_later_slot {
                CopyRetargetKeepLabel::Remaining
            } else {
                CopyRetargetKeepLabel::Current
            },
            action: CopyRetargetKeepAction::KeepRemainingTargets,
        });
    }
    if slot.can_keep {
        controls.push(CopyRetargetKeepControl {
            label: if has_later_slot {
                CopyRetargetKeepLabel::CurrentAndContinue
            } else {
                CopyRetargetKeepLabel::Current
            },
            action: CopyRetargetKeepAction::KeepCurrentTarget,
        });
    }
    controls
}

/// CR 115.1: fold one announcement's offered choice set onto the object/player
/// axis the rule names.
///
/// `TargetRef` has exactly two variants, so the fold is total and the match
/// over `(no objects, any player)` needs no wildcard arm.
fn target_choice_kind(state: &GameState, targets: &[TargetRef]) -> Option<TargetChoiceKind> {
    let mut object_ids: Vec<ObjectId> = Vec::new();
    let mut has_player = false;
    for target in targets {
        match target {
            TargetRef::Object(object_id) => object_ids.push(*object_id),
            TargetRef::Player(_) => has_player = true,
        }
    }

    match (object_ids.is_empty(), has_player) {
        (true, true) => Some(TargetChoiceKind::Players),
        // NO OFFER WAS MADE AT ALL: the announcement is live, but its current
        // slot offers nothing to choose. This is adjacent to, not identical
        // with, CR 115.6 ("A spell or ability that requires targets may allow
        // zero targets to be chosen") — that rule licenses an optional slot
        // taking no target, whereas here no choice was presented in the first
        // place. The absence of an offer is not a kind of choice, so the
        // projection is omitted rather than invented.
        //
        // This arm is reached, not merely total: the completion guard that the
        // incremental `choose_target` path applies has no counterpart on
        // `begin_target_selection`, so an all-optional announcement that
        // auto-skips to completion installs a progress whose
        // `current_legal_targets` is empty.
        (true, false) => None,
        (false, false) => Some(TargetChoiceKind::Objects {
            category: target_object_category(state, &object_ids),
        }),
        (false, true) => Some(TargetChoiceKind::ObjectsAndPlayers {
            category: target_object_category(state, &object_ids),
        }),
    }
}

/// CR 109.1 + CR 205.2a: the narrowest object category true of EVERY offered
/// object.
///
/// Only ever called with a non-empty `ids` — the empty case is the caller's
/// player-only and no-offer arms — so each `all` below is a real
/// quantification rather than a vacuous truth.
fn target_object_category(state: &GameState, ids: &[ObjectId]) -> TargetObjectCategory {
    // CR 400.2: library and hand are hidden zones, so a viewer-filtered state
    // can legitimately not contain an offered object. Degrade the whole answer
    // instead of classifying from the resolvable subset — a partial set could
    // confidently name a category that is false of the real offer.
    let Some(objects) = ids
        .iter()
        .map(|object_id| state.objects.get(object_id))
        .collect::<Option<Vec<_>>>()
    else {
        return TargetObjectCategory::Object;
    };

    // CR 112.1: a spell is a card on the stack. CR 113.7a: an activated or
    // triggered ability exists on the stack independently of its source and is
    // not a spell, so stack residency alone does not answer this — the stack
    // entry's own kind does.
    if objects.iter().all(|object| object.zone == Zone::Stack) {
        return if objects
            .iter()
            .all(|object| stack_entry_is_spell(state, object.id))
        {
            TargetObjectCategory::Spell
        } else {
            TargetObjectCategory::Object
        };
    }

    // CR 110.1 + CR 115.2: only a card or token ON THE BATTLEFIELD is a
    // permanent, and an object in another zone can still be a legal target.
    // This zone gate is what keeps a graveyard card from being called one.
    if objects
        .iter()
        .all(|object| object.zone == Zone::Battlefield)
    {
        let all_are = |core_type: CoreType| {
            objects
                .iter()
                .all(|object| object.card_types.core_types.contains(&core_type))
        };
        // CR 110.4 + CR 205.1b: Creature is tested BEFORE Planeswalker. An
        // effect can make a permanent a creature while it is "still a
        // planeswalker", and on such an object both guards hold; creature is
        // the narrower noun for the player answering the prompt.
        if all_are(CoreType::Creature) {
            return TargetObjectCategory::Creature;
        }
        if all_are(CoreType::Planeswalker) {
            return TargetObjectCategory::Planeswalker;
        }
        // CR 110.4: land is one of the six permanent types; a land in the
        // offer widens the answer to the bare permanent category.
        if objects
            .iter()
            .all(|object| !object.card_types.core_types.contains(&CoreType::Land))
        {
            return TargetObjectCategory::NonlandPermanent;
        }
        return TargetObjectCategory::Permanent;
    }

    // CR 109.1: an object, with no narrower category true of all of them — a
    // mixed-zone offer, or an offer wholly inside a zone that has no permanent
    // or spell category of its own.
    TargetObjectCategory::Object
}

/// CR 112.1 vs CR 113.7a: true only when `id` is on the stack AS A SPELL, not
/// as an activated or triggered ability.
///
/// `StackEntry.id` is the `ObjectId` of the stack object itself, which is what
/// makes comparing it against an offered `TargetRef::Object` sound.
fn stack_entry_is_spell(state: &GameState, id: ObjectId) -> bool {
    state
        .stack
        .iter()
        .any(|entry| entry.id == id && matches!(entry.kind, StackEntryKind::Spell { .. }))
}

/// CR 613.2a + CR 707.2: true when a live copy effect is currently supplying
/// `object_id`'s copiable values.
///
/// A copy of a permanent is expressed as a transient continuous effect carrying
/// `ContinuousModification::CopyValues`, applied in Layer 1a — never as a flag
/// on the object — so membership is decided by asking the same question the
/// layer engine asks: does this effect's `affected` filter match the object?
/// Reusing `matches_target_filter` (rather than special-casing the
/// `SpecificObject` filter copy effects usually carry) keeps the projection
/// correct for any filter shape a future copy effect might use.
fn object_has_copy_effect(state: &GameState, object_id: ObjectId) -> bool {
    let merge_layer_effect_id = state
        .objects
        .get(&object_id)
        .and_then(|object| object.merge_layer_effect_id);

    state.transient_continuous_effects.iter().any(|effect| {
        // A lapsed effect stays stored until it is swept, so "is it in the list"
        // is not the same question as "is it applying". Zygon Infiltrator's copy
        // ends the instant its target untaps while the effect remains stored —
        // badging that permanent would claim a copy the layer engine has already
        // stopped applying. Gated on the layer engine's own predicate so the two
        // cannot drift apart.
        crate::game::layers::transient_effect_is_live(state, effect)
            // CR 731.2a: merge uses a private Layer 1 `CopyValues` effect to
            // represent its top component, but a merged permanent is not a
            // copy. Exclude only that recorded representation: a merged object
            // may still acquire an independent copy effect.
            && Some(effect.id) != merge_layer_effect_id
            && effect
                .modifications
                .iter()
                .any(|m| matches!(m, ContinuousModification::CopyValues { .. }))
            && matches_target_filter(
                state,
                object_id,
                &effect.affected,
                &FilterContext::from_source(state, effect.source_id),
            )
    })
}

/// CR 509.1b + CR 611.2c + CR 613.1f: return the first live, until-end-of-turn
/// `CantBeBlocked` modification attributed to this recipient in the ability layer.
///
/// Attribution is the layer engine's authoritative record of modifications
/// that actually applied. Reading its indexed `EffectRef` avoids re-scanning
/// raw effect filters, which could disagree with the resolved layer recipient.
fn temporary_cant_be_blocked_effect<'a>(
    state: &'a GameState,
    transient_by_id: &mut Option<HashMap<u64, &'a TransientContinuousEffect>>,
    object_id: ObjectId,
) -> Option<&'a TransientContinuousEffect> {
    let effects = state
        .attribution
        .get(&object_id)?
        .by_layer
        .get(&Layer::Ability)?;
    effects.iter().find_map(|effect_ref| {
        let EffectRef::Transient { id, mod_index } = effect_ref else {
            return None;
        };
        let effect = transient_effect_by_id(state, transient_by_id, *id)?;
        (effect.duration == Duration::UntilEndOfTurn
            && crate::game::layers::transient_effect_is_live(state, effect)
            && {
                let modification = effect.modifications.get(*mod_index);
                matches!(
                    modification,
                    Some(ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantBeBlocked,
                    })
                ) || matches!(
                    modification,
                    Some(ContinuousModification::GrantStaticAbility { definition })
                        if definition.has_legacy_static_mode_shape()
                            && definition.mode == StaticMode::CantBeBlocked
                )
            })
        .then_some(effect)
    })
}

/// CR 810.9a: collect living pool members once, sharing the exact-sum authority.
fn life_views(state: &GameState) -> (BTreeMap<PlayerId, i32>, Vec<SharedLifeView>) {
    let mut individual = BTreeMap::new();
    let mut shared = Vec::<SharedLifeView>::new();
    for player in &state.players {
        if player.has_no_life_total {
            continue;
        }
        if !topology::has_shared_life(state, player.id) {
            individual.insert(player.id, state.starting_life_total(player.id));
        } else if crate::game::players::is_alive(state, player.id)
            && !shared.iter().any(|side| side.members.contains(&player.id))
        {
            let members = topology::shared_life_members(state, player.id);
            let current = crate::game::arithmetic::i64_to_i32_saturating(
                crate::game::players::life_fields_total(state, &members),
            );
            shared.push(SharedLifeView {
                current,
                starting: state.starting_life_total(player.id),
                members,
            });
        }
    }
    (individual, shared)
}

/// CR 119.3 + CR 733.2a: a seat reads ∞ while any controller's surviving
/// shortcut row marks its life or its shared life pool as rising.
pub(super) fn unbounded_life_seats(state: &GameState) -> impl Iterator<Item = PlayerId> + '_ {
    state
        .unbounded_resources
        .iter()
        .filter_map(move |(controller, axes)| {
            let rising = state.unbounded_rising.get(controller)?;
            Some(axes.intersection(rising))
        })
        .flatten()
        .filter_map(|axis| match *axis {
            ResourceAxis::Life(player) => Some(player),
            _ => None,
        })
        .flat_map(move |player| {
            if topology::has_shared_life(state, player) {
                topology::shared_life_members(state, player)
            } else {
                vec![player]
            }
        })
}

/// The life projection each seat's plate is drawn from, through the same
/// authority as `LifeChanged.new_total`. A seat marked unbounded in
/// `life_magnitude` has no finite total to measure.
fn life_projections(
    state: &GameState,
    life_magnitude: &BTreeMap<PlayerId, DisplayMagnitude>,
) -> BTreeMap<PlayerId, LifeProjection> {
    state
        .players
        .iter()
        .filter_map(|player| {
            let finite = match crate::game::players::reported_life(state, player.id)?.projection {
                Some(projection) => projection,
                // A departed seat of a shared side has no `shared_life` entry, so
                // its plate shows the seat's stored life: tier that number, no bar.
                None if !player.has_no_life_total => LifeProjection {
                    bar: None,
                    ..LifeProjection::of(player.life, state.starting_life_total(player.id))?
                },
                None => return None,
            };
            let projection = match life_magnitude.get(&player.id) {
                Some(DisplayMagnitude::Unbounded) => LifeProjection::UNBOUNDED,
                Some(DisplayMagnitude::Finite) | None => finite,
            };
            Some((player.id, projection))
        })
        .collect()
}

/// CR 102.1 + CR 103.1 + CR 103.8 + CR 805.4a + CR 800.4j: absent before the first turn
/// (including through the mulligans and opening-hand actions, CR 103.5 + CR 103.6),
/// then individual, shared (even singleton), or explicitly ownerless.
fn turn_view(state: &GameState) -> Option<TurnView> {
    determined_starting_player(state)?;
    // CR 103.5 + CR 103.6 + CR 103.8: the engine begins turn 1 when it assigns the
    // starter, but the first turn is only taken after the mulligans and opening-hand
    // actions, so no turn exists to own until the pregame procedure is over.
    if crate::game::mulligan::pregame_in_progress(state) {
        return None;
    }
    let owner = crate::game::players::active_player(state).map(|active| {
        if topology::side_takes_shared_turn(state, active) {
            TurnOwner::Team(crate::game::players::turn_players(state))
        } else {
            TurnOwner::Individual(active)
        }
    });
    Some(TurnView { owner })
}

fn activation_preview_text(
    state: &GameState,
    obj: &GameObject,
    db: Option<&CardDbHandle>,
) -> BTreeMap<usize, String> {
    fn ordinary_equip_label(definition: &AbilityDefinition) -> Option<String> {
        // CR 702.6a: render ordinary Equip identically for printed, granted
        // and synthesized instances. The lookup already resolved the cost.
        // CR 702.6c + CR 702.6e: preserve the text of other target restrictions.
        if let (
            Some(AbilityTag::Equip),
            Some(AbilityCost::Mana {
                cost: ManaCost::Cost { shards, generic },
            }),
            Effect::Attach { target, .. },
        ) = (
            definition.ability_tag,
            &definition.cost,
            definition.effect.as_ref(),
        ) {
            if *target == TargetFilter::equip_target()
                && definition.activation_restrictions == [ActivationRestriction::AsSorcery]
                && definition.cost_reduction.is_none()
            {
                // CR 107.4d: a zero cost still needs its {0} symbol.
                let generic = (*generic > 0 || shards.is_empty()).then(|| format!("{{{generic}}}"));
                let symbols = shards.iter().map(|shard| format!("{{{}}}", shard.symbol()));
                let cost = generic.into_iter().chain(symbols).collect::<String>();
                return Some(format!("Equip {cost}"));
            }
        }
        None
    }

    fn activated_text(definition: &AbilityDefinition) -> Option<Cow<'_, str>> {
        if definition.kind != AbilityKind::Activated {
            return None;
        }
        if let Some(mut label) = ordinary_equip_label(definition) {
            // CR 702.6a: include the target and timing when comparing the entire activation.
            label
                .push_str(": Attach ~ to target creature you control. Activate only as a sorcery.");
            return Some(Cow::Owned(label));
        }
        definition
            .description
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(Cow::Borrowed)
    }

    // Quoted grants can omit the final period of a standalone ability.
    fn comparable(text: &str) -> &str {
        let text = text.trim();
        text.strip_suffix('.').unwrap_or(text)
    }

    // Resolve art only for objects with a description to compare. A known
    // textless image is distinct from an image we could not look up.
    let image = LazyCell::new(|| {
        // CR 708.5: compare the underlying card only when the viewer may see it.
        if obj.face_down && !obj.display_visible_to_viewer {
            return None;
        }
        let identity = obj.display_identity();
        match identity.display_source {
            DisplaySource::Card => db?
                .get_face_by_printed_ref(identity.printed_ref.as_ref()?)
                .map(|face| Cow::Borrowed(face.abilities.as_slice())),
            DisplaySource::Token => known_token_preset_by_id(&identity.token_image_ref?.preset_id)
                .map(|preset| Cow::Owned(materialize_catalog_token_payload(preset).abilities)),
        }
    });

    let mut text = BTreeMap::new();
    let mut record = |index, definition: &AbilityDefinition| {
        let Some(description) = activated_text(definition) else {
            return;
        };
        // CR 602.1: compare the entire activation, including its effect and instructions.
        // CR 707.9a: a retained activation can be characteristic yet absent from the image.
        let missing = match image.as_deref() {
            Some(abilities) => !abilities
                .iter()
                .filter_map(activated_text)
                .any(|printed| comparable(&printed) == comparable(&description)),
            None => match obj.activated_ability_provenance(index) {
                AbilityProvenance::Granted => true,
                AbilityProvenance::Characteristic(CharacteristicSetRef::Own) => false,
                AbilityProvenance::Characteristic(CharacteristicSetRef::Copied(_)) => {
                    // CR 708.10 + CR 613.1f: face-down status masks copies, not later grants.
                    !obj.face_down && definition_retains_activated_this_ability(definition)
                }
            },
        };
        if missing {
            text.insert(index, description.into_owned());
        } else if obj.abilities.get(index).is_none() {
            // The preview has no stored ability to label this appended slot.
            if let Some(label) = ordinary_equip_label(definition) {
                text.insert(index, label);
            }
        }
    };
    // CR 702.6d: use the activation lookup's indices for all instances,
    // including the ones appended after the stored list. Only Equip can
    // append battlefield slots, so other permanents need no definition clones.
    if obj.has_keyword_kind(KeywordKind::Equip) {
        for (index, definition) in activated_ability_definitions(state, obj.id) {
            record(index, &definition);
        }
    } else {
        for (index, definition) in obj.abilities.iter().enumerate() {
            record(index, definition);
        }
    }
    text
}

fn transient_effect_by_id<'a>(
    state: &'a GameState,
    transient_by_id: &mut Option<HashMap<u64, &'a TransientContinuousEffect>>,
    id: u64,
) -> Option<&'a TransientContinuousEffect> {
    transient_by_id
        .get_or_insert_with(|| {
            state
                .transient_continuous_effects
                .iter()
                .map(|effect| (effect.id, effect))
                .collect()
        })
        .get(&id)
        .copied()
}

/// The viewer filter has already cleared any recorded name whose storage id
/// would identify a face-down source.
fn public_transient_grant_source_name<'a>(
    state: &'a GameState,
    recipient: &GameObject,
    effect: &'a TransientContinuousEffect,
) -> Option<&'a str> {
    if recipient.is_phased_out() || effect.source_id == recipient.id {
        return None;
    }
    effect.public_source_name.get().as_deref().or_else(|| {
        // A game saved before the name was recorded: read it from a source everyone
        // can see, if that permanent has been there since before the effect began
        // (CR 613.7). A pile with a face-down component may owe the effect to that card.
        state
            .objects
            .get(&effect.source_id)
            .filter(|source| {
                source.is_phased_in_permanent()
                    && !source.face_down
                    && source.component_face_down != Some(true)
                    && source.timestamp <= effect.timestamp
            })
            .map(|source| source.name.as_str())
    })
}

/// Read names only from a viewer projection. Static origins identify the exact
/// current object; transient origins carry the name recorded at installation.
fn public_grant_source_name<'a>(
    state: &'a GameState,
    transient_by_id: &mut Option<HashMap<u64, &'a TransientContinuousEffect>>,
    recipient: &GameObject,
    source: KeywordGrantSource,
) -> Option<&'a str> {
    if recipient.is_phased_out() {
        return None;
    }
    match source {
        KeywordGrantSource::Object(source) => {
            let object = state.objects.get(&source.object_id)?;
            (recipient.id != object.id
                && source.incarnation == object.incarnation
                && !object.face_down
                && object.zone.is_public()
                && !object.is_outside_game())
            .then_some(object.name.as_str())
        }
        KeywordGrantSource::Transient(id) => {
            let effect = transient_effect_by_id(state, transient_by_id, id)?;
            public_transient_grant_source_name(state, recipient, effect)
        }
        KeywordGrantSource::Unnamed | KeywordGrantSource::Unknown => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum BorrowedKeywordOrigin<'a> {
    Printed,
    Granted(Option<&'a str>),
    Cloaked,
    Disguised,
    Unknown,
}

impl<'a> From<&'a KeywordOriginView> for BorrowedKeywordOrigin<'a> {
    fn from(origin: &'a KeywordOriginView) -> Self {
        match origin {
            KeywordOriginView::Printed => Self::Printed,
            KeywordOriginView::Granted { source_name } => Self::Granted(source_name.as_deref()),
            KeywordOriginView::Cloaked => Self::Cloaked,
            KeywordOriginView::Disguised => Self::Disguised,
            KeywordOriginView::Unknown => Self::Unknown,
        }
    }
}

struct KeywordRow<'a> {
    keyword: &'a Keyword,
    origin: BorrowedKeywordOrigin<'a>,
}

impl KeywordRow<'_> {
    fn to_view(&self) -> KeywordView {
        use BorrowedKeywordOrigin::*;

        KeywordView {
            keyword: self.keyword.clone(),
            origin: match self.origin {
                Printed => KeywordOriginView::Printed,
                Granted(source) => KeywordOriginView::Granted {
                    source_name: source.map(str::to_owned),
                },
                Cloaked => KeywordOriginView::Cloaked,
                Disguised => KeywordOriginView::Disguised,
                Unknown => KeywordOriginView::Unknown,
            },
        }
    }
}

fn keyword_row<'a>(
    state: &'a GameState,
    transient_by_id: &mut Option<HashMap<u64, &'a TransientContinuousEffect>>,
    object: &GameObject,
    index: usize,
    keyword: &'a Keyword,
) -> KeywordRow<'a> {
    use crate::types::ability::FaceDownCause;
    use BorrowedKeywordOrigin::*;

    let origin = match object
        .keyword_origins
        .get()
        .origin_at(&object.keywords, index, keyword)
    {
        LiveKeywordOrigin::Characteristic => {
            // The face-down profile is not the hidden card's text.
            if object.face_down {
                match object.face_down_cause {
                    Some(FaceDownCause::Cloak) => Cloaked,
                    Some(FaceDownCause::Disguise) => Disguised,
                    Some(
                        FaceDownCause::Manifest
                        | FaceDownCause::Morph
                        | FaceDownCause::TurnedFaceDown,
                    )
                    | None => Granted(None),
                }
            } else {
                Printed
            }
        }
        LiveKeywordOrigin::Unknown | LiveKeywordOrigin::Granted(KeywordGrantSource::Unknown) => {
            Unknown
        }
        LiveKeywordOrigin::Granted(KeywordGrantSource::Unnamed) => Granted(None),
        LiveKeywordOrigin::Granted(source) => Granted(public_grant_source_name(
            state,
            transient_by_id,
            object,
            source,
        )),
    };
    KeywordRow { keyword, origin }
}

struct HashWriter<'a>(&'a mut FxHasher);

impl io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct KeywordListIndex(FxHashMap<u64, SmallVec<[usize; 1]>>);

impl KeywordListIndex {
    fn intern(
        &mut self,
        rows: &[KeywordRow<'_>],
        lists: &mut Vec<Vec<KeywordView>>,
        last: &mut Option<usize>,
    ) -> usize {
        let matches_rows = |list: &[KeywordView]| {
            list.len() == rows.len()
                && list.iter().zip(rows).all(|(stored, row)| {
                    &stored.keyword == row.keyword
                        && BorrowedKeywordOrigin::from(&stored.origin) == row.origin
                })
        };
        // Repeated tokens often hit the most recent list; skip hashing them.
        if let Some(index) = *last {
            if matches_rows(&lists[index]) {
                return index;
            }
        }
        let mut hasher = FxHasher::default();
        rows.len().hash(&mut hasher);
        for row in rows {
            // Keyword has no Hash implementation. Stream its complete wire
            // value (including the payload) without a string or byte buffer.
            serde_json::to_writer(HashWriter(&mut hasher), row.keyword)
                .expect("keyword row must be serializable");
            row.origin.hash(&mut hasher);
        }
        let bucket = self.0.entry(hasher.finish()).or_default();
        let index = bucket
            .iter()
            .copied()
            .find(|&index| matches_rows(&lists[index]))
            .unwrap_or_else(|| {
                let index = lists.len();
                lists.push(rows.iter().map(KeywordRow::to_view).collect());
                bucket.push(index);
                index
            });
        *last = Some(index);
        index
    }
}

fn permanent_status_rows(
    state: &GameState,
    object: &GameObject,
    goad_sources: &mut BattlefieldGoadSources<'_>,
    cant_be_blocked: bool,
    temporary: Option<&TransientContinuousEffect>,
) -> Vec<PermanentStatusView> {
    use PermanentStatusView::*;

    let mut rows = Vec::new();
    let players = goad_sources.display_players(state, object);
    if !players.is_empty() {
        rows.push(Goaded { players });
    }
    if object.is_suspected {
        rows.push(Suspected);
    }

    // CR 717.2b + CR 720.3b: levels and solved status can outlast the
    // visible Class or Case. Hidden components use the same gate as redaction.
    // CR 707.2a: a copy of a Case has the copied condition, not its own.
    let visible_face = !object.face_down && object.component_face_down != Some(true);
    if let Some(case) = effective_case_state(object) {
        if case.is_solved && (visible_face || object.public_case_solved()) {
            rows.push(Solved);
        } else if !case.is_solved && visible_face {
            rows.push(Case);
        }
    }
    if object.is_phased_out() {
        rows.push(PhasedOut);
    }
    if state.ring_bearer.get(&object.controller) == Some(&Some(object.id)) {
        rows.push(RingBearer);
    }
    if cant_be_blocked || temporary.is_some() {
        rows.push(CantBeBlocked {
            source_name: temporary
                .and_then(|effect| public_transient_grant_source_name(state, object, effect))
                .map(str::to_owned),
        });
    }
    if let Some(partner) = object.paired_with {
        // CR 708.2 + CR 708.5: neither the face-down permanent nor permission
        // to look at its card supplies a public partner name.
        rows.push(Paired {
            partner_name: state
                .objects
                .get(&partner)
                .filter(|partner| !partner.face_down)
                .map(|partner| partner.name.clone()),
        });
    }
    if let Some(level) = object
        .class_level
        .filter(|_| visible_face || object.public_class_level())
    {
        rows.push(ClassLevel { level });
    }
    rows
}

#[cfg(test)]
mod keyword_origin_tests {
    use super::*;
    use crate::types::identifiers::CardId;

    fn object(keywords: Vec<Keyword>) -> GameObject {
        let mut object = GameObject::new(
            ObjectId(1),
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".to_owned(),
            Zone::Battlefield,
        );
        object.keywords = keywords;
        object
    }

    fn rows(object: &GameObject) -> Vec<KeywordView> {
        let state = GameState::new_two_player(1);
        let mut transients = None;
        object
            .keywords
            .iter()
            .enumerate()
            .map(|(index, keyword)| {
                keyword_row(&state, &mut transients, object, index, keyword).to_view()
            })
            .collect()
    }

    #[test]
    fn equal_keywords_use_the_characteristic_count_then_the_grant_order() {
        let keyword = Keyword::Toxic(1);
        let mut object = object(vec![keyword.clone()]);
        object.push_granted_keyword(keyword.clone(), KeywordGrantSource::Unknown);
        object.capture_characteristic_keywords();
        object.grant_layer_keyword(keyword.clone(), KeywordGrantSource::Unnamed);
        assert_eq!(
            rows(&object),
            [
                KeywordView {
                    keyword: keyword.clone(),
                    origin: KeywordOriginView::Printed
                },
                KeywordView {
                    keyword: keyword.clone(),
                    origin: KeywordOriginView::Unknown
                },
                KeywordView {
                    keyword,
                    origin: KeywordOriginView::Granted { source_name: None }
                },
            ]
        );
    }

    #[test]
    fn equal_replacement_crew_drops_the_old_origin() {
        let crew = Keyword::Crew {
            power: 5,
            once_per_turn: None,
        };
        let mut object = object(vec![crew.clone()]);
        object.capture_characteristic_keywords();
        object.grant_layer_keyword(crew.clone(), KeywordGrantSource::Unknown);
        assert_eq!(
            rows(&object),
            [KeywordView {
                keyword: crew.clone(),
                origin: KeywordOriginView::Unknown,
            }]
        );
        object.grant_layer_keyword(crew.clone(), KeywordGrantSource::Unnamed);
        assert_eq!(
            rows(&object),
            [KeywordView {
                keyword: crew,
                origin: KeywordOriginView::Granted { source_name: None },
            }]
        );
    }

    #[test]
    fn lost_and_regranted_flying_does_not_restore_printed_origin() {
        let mut object = object(vec![Keyword::Flying]);
        object.capture_characteristic_keywords();
        object.retain_keywords(|keyword| !matches!(keyword, Keyword::Flying));
        assert!(rows(&object).is_empty());
        object.grant_layer_keyword(Keyword::Flying, KeywordGrantSource::Unnamed);
        assert_eq!(
            rows(&object),
            [KeywordView {
                keyword: Keyword::Flying,
                origin: KeywordOriginView::Granted { source_name: None },
            }]
        );
    }

    #[test]
    fn missing_capture_is_unknown_but_an_unrecorded_layer_write_is_unnamed() {
        let mut object = object(vec![Keyword::Flying]);
        object.base_keywords = object.keywords.clone();
        assert_eq!(
            rows(&object),
            [KeywordView {
                keyword: Keyword::Flying,
                origin: KeywordOriginView::Unknown,
            }]
        );
        object.capture_characteristic_keywords();
        object.keywords.push(Keyword::Flying);
        assert_eq!(
            rows(&object),
            [
                KeywordView {
                    keyword: Keyword::Flying,
                    origin: KeywordOriginView::Printed
                },
                KeywordView {
                    keyword: Keyword::Flying,
                    origin: KeywordOriginView::Granted { source_name: None }
                },
            ]
        );
        object.keywords.push(Keyword::Haste);
        object.retain_keywords(|keyword| !matches!(keyword, Keyword::Flying));
        assert_eq!(
            rows(&object),
            [KeywordView {
                keyword: Keyword::Haste,
                origin: KeywordOriginView::Granted { source_name: None },
            }]
        );
    }
}

/// Compute all engine-authored projections over `state`. Runs in O(objects + `∞`
/// targets + damage entries) per call; the JIT short-circuit for non-Commander
/// formats (where `commander_damage_threshold` is `None`) still keeps the
/// commander-damage grouping at exactly zero cost. The per-object counter walk
/// (`counter_display_views`) allocates nothing for the dominant counterless
/// object.
///
/// CR 903.10a: commander damage is public information tracked per commander
/// — no viewer-based redaction is applied here, and the grouping runs
/// unconditionally for every Commander-format game regardless of who is
/// viewing. Partner commanders under the same controller each get their
/// own `CommanderDamageView` entry, not a summed total.
pub fn derive_views(state: &GameState, viewer: Option<PlayerId>) -> DerivedViews {
    derive_views_with_authority(state, state, viewer)
}

/// `authority` is the unfiltered state. Viewer projections can clear the
/// interaction slots and control records used to authorize decisions.
fn derive_views_with_authority(
    state: &GameState,
    authority: &GameState,
    viewer: Option<PlayerId>,
) -> DerivedViews {
    let (priority_decision_bindings, pass_destination) = priority_window_view(authority, viewer);
    let (starting_life, shared_life) = life_views(state);
    let counter_removal_cost_budgets = if let WaitingFor::PayCost {
        kind:
            PayCostKind::RemoveCounter {
                counter_type,
                selection: CounterCostSelection::AmongObjects,
                ..
            },
        choices,
        ..
    } = &state.waiting_for
    {
        // The filtered board includes the payer's staged changes, just as
        // it does for the opaque counter-distribution interaction.
        super::effects::counters::counter_removal_budgets(
            state,
            choices.iter().copied(),
            counter_type,
        )
    } else {
        Vec::new()
    };
    let mut views = DerivedViews {
        counter_removal_cost_budgets,
        starting_life,
        shared_life,
        turn: turn_view(state),
        unique_authorized_submitter: unique_authorized_submitter(authority),
        priority_decision_bindings,
        declare_attackers_decision_bindings: declare_attackers_decision_bindings(authority),
        pass_destination,
        pass_submission: viewer
            .filter(|_| pass_destination.is_some())
            .and_then(|actor| super::interaction::pass_submission(authority, actor)),
        pass_turn_submission: viewer
            .and_then(|actor| super::interaction::pass_turn_submission(authority, actor)),
        stack_run_pause: viewer
            .and_then(|viewer| super::engine::stack_run_pause(authority, viewer)),
        auto_pass_refusal: viewer
            .and_then(|actor| super::engine::end_turn_auto_pass_refusal(authority, actor)),
        scry_prompt_id: viewer
            .and_then(|viewer| crate::game::interaction::scry_prompt_id_for_viewer(state, viewer)),
        blocker_assignment_pairs: blocker_assignment_pairs(state),
        mana_values: mana_values(state),
        debug_library_cards: debug_library_cards(state, viewer),
        shared_piles: shared_piles(state),
        unless_draw_cost: unless_draw_cost(state),
        current_target_kind: current_target_kind(state),
        copy_retarget_keep_controls: copy_retarget_keep_controls(state, authority, viewer),
        dungeon_rooms: dungeon_rooms(state),
        poison_loss: poison_loss(state),
        storm_count: storm_count(state),
        unblocked_attack_previews: unblocked_attack_previews(state),
        attack_targets: attack_targets(state),
        combat_damage_suggestion: combat_damage_suggestion(state),
        combat_damage_normal_total: match &state.waiting_for {
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                trample,
                ..
            } => Some(normal_assignment_total(*total_damage, blockers, *trample)),
            _ => None,
        },
        teammates: teammate_seats(state),
        enemies: enemy_seats(state),
        game_winners: crate::game::elimination::game_winners(authority),
        game_record: authority.game_record.get().clone(),
        shown_result: crate::game::game_record::result_on_board(authority),
        ..DerivedViews::default()
    };

    // JIT short-circuit: grouping an empty stack is free, but this also
    // avoids the per-entry allocation path entirely for the dominant case
    // (no spells/abilities in flight).
    if !state.stack.is_empty() {
        views.stack_display_groups = stack_display_groups(state);
        views.stack_entry_details = stack_entry_details(state);
    }
    views.stack_revealed_cards = stack_revealed_card_names(state);
    views.public_pile_back_catalog_names =
        super::effects::separate_piles::private_library::public_pile_back_catalog_names(state);
    views.private_library_pile = private_library_pile_display(state, &state.waiting_for);
    if let Some(arrangement) = super::zone_pipeline::offered_graveyard_arrangement(authority) {
        views.arrangement_destination = Some(Zone::Graveyard);
        if viewer.is_some_and(|viewer| {
            super::visibility::viewer_has_private_access_to_player(
                authority,
                viewer,
                arrangement.owner,
            )
        }) {
            views.graveyard_arrangement_names = arrangement
                .members
                .iter()
                .filter(|member| member.identity.is_current(authority))
                .filter_map(|member| {
                    let id = member.identity.object_id;
                    authority
                        .objects
                        .get(&id)
                        .map(|card| (id, card.name.clone()))
                })
                .collect();
        }
    }

    // CR 303.4 + CR 702.5: Walk the battlefield once and bucket Player-host
    // attachments by their host PlayerId. Object-host attachments are skipped
    // here — those are surfaced through `GameObject::attachments` on the host
    // itself and consumed by `PermanentCard`'s recursive render. The walk is
    // O(battlefield size); the BTreeMap stays empty (and `skip_serializing_if`
    // omits the field) when no Auras are enchanting any player, which is the
    // dominant case.
    let block_restrictions =
        crate::game::combat::collect_functioning_block_restriction_statics(state);
    let mut goad_sources = BattlefieldGoadSources::collect(state);
    let mut transient_by_id = None;
    let mut keyword_lists = KeywordListIndex::default();
    let mut markers = Vec::new();
    let mut preview = Vec::new();
    let mut last_markers = None;
    let mut last_preview = None;
    for &obj_id in &state.battlefield {
        let Some(obj) = state.objects.get(&obj_id) else {
            continue;
        };
        if obj.zone != Zone::Battlefield {
            continue;
        }
        markers.clear();
        preview.clear();
        // allow-raw-authority: This projection lists every keyword row of a battlefield permanent for display; no presence helper expresses that.
        for (index, keyword) in obj.keywords.iter().enumerate() {
            let row = keyword_row(state, &mut transient_by_id, obj, index, keyword);
            if keyword.is_battlefield_display_relevant() {
                markers.push(row);
            } else {
                preview.push(row);
            }
        }
        if !markers.is_empty() {
            let index = keyword_lists.intern(&markers, &mut views.keyword_lists, &mut last_markers);
            views.keyword_markers.insert(obj_id, index);
        }
        if !preview.is_empty() {
            let index = keyword_lists.intern(&preview, &mut views.keyword_lists, &mut last_preview);
            views.preview_only_keywords.insert(obj_id, index);
        }
        let linked: Vec<ObjectId> = crate::game::exile_links::live_links_for_source(state, obj_id)
            .map(|link| link.exiled_id)
            .collect();
        if !linked.is_empty() {
            views.linked_exile_ids.insert(obj_id, linked);
        }
        let temporary = temporary_cant_be_blocked_effect(state, &mut transient_by_id, obj_id);
        let text = activation_preview_text(state, obj, authority.card_db.as_ref());
        if !text.is_empty() {
            views.activation_preview_text.insert(obj_id, text);
        }
        // CR 709.5b + CR 708.2a: publish a Room's two halves for the unlock
        // offer. Room-ness is this caller's gate — `effective_room_halves` is a
        // pure projection and does not check it (see its doc).
        if !obj.face_down && obj.card_types.subtypes.iter().any(|s| s == "Room") {
            views
                .room_half_identities
                .insert(obj_id, crate::game::room::effective_room_halves(obj));
        }
        let cant_be_blocked = obj.card_types.core_types.contains(&CoreType::Creature)
            && crate::game::combat::has_cant_be_blocked_static_from_precomputed(
                state,
                obj_id,
                &block_restrictions,
            );
        let statuses =
            permanent_status_rows(state, obj, &mut goad_sources, cant_be_blocked, temporary);
        if !statuses.is_empty() {
            views.battlefield_statuses.insert(obj_id, statuses);
        }
        // CR 613.2a + CR 707.2 / CR 708.2: see `copied_permanents`. Matched
        // through the same `matches_target_filter` the layer engine uses to
        // pick a continuous effect's recipients, so this projection and the
        // effect that actually rewrote the object's characteristics can never
        // disagree about who is a copy.
        if !obj.face_down && object_has_copy_effect(state, obj_id) {
            views.copied_permanents.push(obj_id);
        }
        if let Some(AttachTarget::Player(host)) = obj.attached_to {
            views
                .auras_attached_to_player
                .entry(host)
                .or_default()
                .push(obj_id);
        }
    }
    // Collected in `state.battlefield` order above, which reorders as permanents
    // enter and leave; sort so the serialized payload depends only on WHICH
    // permanents are copies, not on battlefield churn that never changed the
    // answer.
    views.copied_permanents.sort_unstable();

    if let crate::types::game_state::WaitingFor::ChooseLegend { candidates, .. } =
        &state.waiting_for
    {
        for &candidate_id in candidates {
            let Some(candidate) = state.objects.get(&candidate_id) else {
                continue;
            };
            let identity = if candidate.face_down {
                LegendCandidateIdentity::Unknown
            } else if candidate.is_token && candidate.display_source != DisplaySource::Token {
                LegendCandidateIdentity::TokenCopy
            } else if object_has_copy_effect(state, candidate_id) {
                LegendCandidateIdentity::Copy
            } else {
                LegendCandidateIdentity::Original
            };
            views
                .legend_candidate_identities
                .insert(candidate_id, identity);
        }
    }

    // CR 702.40a: viewer-scoped prospective Storm copy counts (own hand only → leak-proof).
    if let Some(viewer) = viewer {
        if let Some(player) = state.players.iter().find(|player| player.id == viewer) {
            // `effective_spell_keywords` evaluates every keyword-grant source. Most
            // snapshots have neither a Storm card nor a possible Storm grant, so only
            // take that expensive path when one exists. The fallback remains necessary
            // for CR 604.1 / CR 611.2c / CR 601.2f grants.
            let may_have_granted_storm =
                (crate::game::functioning_abilities::static_kind_present(
                    state,
                    StaticModeKind::CastWithKeyword,
                ) && crate::game::functioning_abilities::game_active_statics(state).any(
                    |(_, definition)| {
                        matches!(
                            &definition.mode,
                            StaticMode::CastWithKeyword {
                                keyword: Keyword::Storm
                            }
                        )
                    },
                )) || state.transient_continuous_effects.iter().any(|effect| {
                    matches!(&effect.affected, TargetFilter::SpecificPlayer { id } if *id == viewer)
                        && effect.modifications.iter().any(|modification| {
                            matches!(
                                modification,
                                ContinuousModification::GrantStaticAbility { definition }
                                    if matches!(
                                        &definition.mode,
                                        StaticMode::CastWithKeyword {
                                            keyword: Keyword::Storm
                                        }
                                    )
                            )
                        })
                }) || state.pending_next_spell_modifiers.iter().any(|modifier| {
                    matches!(
                        modifier,
                        crate::types::game_state::PendingNextSpellModifier {
                            player,
                            modifier: crate::types::game_state::NextSpellModifier::HasKeyword {
                                keyword: Keyword::Storm
                            },
                            ..
                        } if *player == viewer
                    )
                });
            let mut copy_count = None;
            for &hand_id in player.hand.iter() {
                let has_printed_storm = state.objects.get(&hand_id).is_some_and(|object| {
                    object
                        .keywords
                        .iter()
                        .any(|keyword| matches!(keyword, Keyword::Storm))
                });
                if has_printed_storm
                    || (may_have_granted_storm
                        && crate::game::casting::effective_spell_keywords(state, viewer, hand_id)
                            .iter()
                            .any(|keyword| matches!(keyword, Keyword::Storm)))
                {
                    let copy_count =
                        *copy_count.get_or_insert_with(|| spells_cast_this_turn(state));
                    views.prospective_storm_counts.insert(hand_id, copy_count);
                }
            }
        }

        // CR 702.188a + 604.1: viewer-scoped web-slinging costs (own hand only → leak-proof).
        let has_web_slinging_static =
            crate::game::functioning_abilities::game_active_statics(state).any(|(_, def)| {
                matches!(
                    def.mode,
                    StaticMode::CastWithKeyword {
                        keyword: Keyword::WebSlinging(_)
                    }
                )
            });
        if has_web_slinging_static {
            if let Some(player) = state.players.iter().find(|p| p.id == viewer) {
                for &hand_id in player.hand.iter() {
                    if let Some(cost) =
                        crate::game::keywords::effective_web_slinging_cost(state, viewer, hand_id)
                    {
                        views.web_slinging_costs.insert(hand_id, cost);
                    }
                }
            }
        }

        // CR 709.3 + CR 712.8b: second-face costs, only while the viewer
        // holds priority. No owner or zone filter here: eligibility is the
        // cast pipeline's (`spell_costs` carries the same warning against an
        // owner pre-filter — a `CastFromZone`-style grant may admit another
        // player's card), and which zones offer a cast-time face choice is the
        // gate's inside `display_back_face_spell_cost`. Only a face-down card
        // is skipped outright (CR 406.3a).
        if matches!(state.waiting_for, WaitingFor::Priority { player } if player == viewer) {
            for obj in state.objects.values() {
                // Zone pre-filter is performance-only, as in the `spell_costs`
                // sweep in `ai_support`: a superset of the gate's zones, skipping the
                // battlefield/stack/library walk that cannot yield a face
                // choice. Eligibility stays the gate's.
                if !matches!(
                    obj.zone,
                    Zone::Hand | Zone::Command | Zone::Exile | Zone::Graveyard
                ) || obj.face_down
                {
                    continue;
                }
                if let Some(cost) =
                    crate::game::casting::display_back_face_spell_cost(state, viewer, obj.id)
                {
                    views.back_face_spell_costs.insert(obj.id, cost);
                }
            }
        }
    }

    // CR 118.3a + CR 601.2g: viewer-scoped remaining cost after the caster's
    // pinned (selected) pool mana — drives the payment UI's live-shrinking cost.
    if let Some(viewer) = viewer {
        views.pending_payment_remaining = pending_payment_remaining(state, authority, viewer);
        views.mana_ability_payment = mana_ability_payment_view(state, viewer);
        views.undoable_mana_taps =
            crate::game::interaction::undoable_mana_taps_for_submitter(state, viewer);
    }

    if state.format_config.format.is_planechase_family() {
        let roll_player = crate::game::turn_control::priority_seat(state);
        let can_viewer_roll = viewer.is_some_and(|viewer| {
            crate::game::turn_control::authorized_submitter_for_player(state, roll_player) == viewer
                && crate::game::planechase::can_roll_planar_die(state, roll_player)
        });
        views.planechase = Some(PlanechaseView {
            active_plane: crate::game::planechase::active_plane(state),
            planar_controller: state.planar_controller,
            planar_deck_count: state.planar_deck.len(),
            current_roll_cost: crate::game::planechase::planar_die_roll_cost(state, roll_player),
            can_roll: can_viewer_roll,
        });
    }

    if state.format_config.format.is_archenemy_family() {
        if let Some(archenemy) = crate::game::topology::archenemy(state) {
            let hero_player_ids = state
                .seat_order
                .iter()
                .copied()
                .find(|&player| player != archenemy)
                .map(|hero| crate::game::topology::team_members(state, hero))
                .unwrap_or_default();
            views.archenemy = Some(ArchenemyView {
                archenemy,
                scheme_deck_count: state.scheme_deck.len(),
                active_scheme_ids: crate::game::archenemy::active_schemes(state),
                hero_player_ids,
                scheme_history: state.scheme_history.get().iter().rev().cloned().collect(),
            });
        }
    }

    if state.format_config.format == GameFormat::Horde {
        views.horde = Some(horde_view(state));
    }

    // CR 104.2b / 119.7 / 119.8 / 118.3 / 101.2 / 702.50b: aggregate
    // player-affecting conditions so the HUD can render status icons without
    // re-scanning static abilities. Runs in every format (not gated by the
    // Commander short-circuit below).
    views.player_status = player_status_views(state);

    let (turn_order, viewer_turn_number) = turn_order_views(state, viewer);
    views.turn_order = turn_order;
    views.viewer_turn_number = viewer_turn_number;
    views.viewer_play_draw = viewer_play_draw(state, viewer);

    // CR 733.2a: project every unbounded-resource loop into per-(player, axis)
    // `∞` HUD rows, and the per-(player, family) badges they group into. Runs in every format (placed BEFORE the Commander
    // short-circuit below) and stays empty (both fields omitted) when no loop is
    // active — the dominant case. The engine owns attribution
    // (`attribution_player`) AND the display family (`family_of`).
    let mut families: BTreeSet<(PlayerId, UnboundedFamily)> = BTreeSet::new();
    for (&controller, axes) in &state.unbounded_resources {
        for &axis in axes {
            let player = attribution_player(axis, controller);
            families.insert((player, family_of(axis)));
            views
                .unbounded_resources
                .push(UnboundedResourceView { player, axis });
        }
    }
    // Emitted HERE, above the Commander short-circuit below, for the same reason the row loop is:
    // that `return` would drop this channel in every non-Commander format.
    views.unbounded_families = families
        .into_iter()
        .map(|(player, family)| UnboundedFamilyView { player, family })
        .collect();

    // CR 733.2a / CR 110.1: project the accepted object-growth loop's ∞ pile — the
    // winning controller's tapped fodder-class members — dropping any that have since
    // left the battlefield (stale member). Public board state (no viewer filtering);
    // the frontend renders `∞` on any group whose members are all pile members.
    for ids in state.unbounded_loop_pile.values() {
        for id in ids {
            if state.battlefield.contains(id) {
                views.unbounded_pile.push(*id);
            }
        }
    }

    // CR 122.1 + CR 733.2a: the COMPLETE per-object counter-display projection. Emitted HERE,
    // above the Commander short-circuit below, for the same reason the two loops above are: that
    // `return` would drop this channel in every non-Commander format.
    views.counter_display = counter_display_views(state);

    // CR 733.2a: an open shortcut window states the largest number of repetitions its proposal may
    // specify — the capacity the declare handler will accept, never the threshold its producer
    // measured. Publish that count; nothing downstream may re-derive it. The `is_bounded()` guard
    // is the single authority for "the producer measured a threshold"; an offer that measured none
    // publishes nothing. Emitted HERE, above the Commander short-circuit below, for the same
    // reason the channels above are.
    views.bounded_loop_max_repetitions = match &state.waiting_for {
        WaitingFor::LoopShortcut { schema, .. } if schema.is_bounded() => {
            Some(schema.deliverable_capacity)
        }
        _ => None,
    };

    views.life_magnitude = unbounded_life_seats(state)
        .map(|seat| (seat, DisplayMagnitude::Unbounded))
        .collect();
    views.life_projections = life_projections(state, &views.life_magnitude);

    if state.format_config.commander_damage_threshold.is_none() {
        return views;
    }
    for &victim in &state.seat_order {
        for (attacker, entries) in super::derived::commander_damage_received(state, victim) {
            views
                .commander_damage_by_attacker
                .entry(attacker)
                .or_default()
                .extend(
                    entries
                        .into_iter()
                        .map(|(commander, damage)| CommanderDamageView {
                            victim,
                            commander,
                            damage,
                        }),
                );
        }
    }
    views
}

/// CR 306.5c: route one row to the loyalty TOTAL or to the pill strip. A `Loyalty` counter drives
/// the total only on an object that HAS a loyalty characteristic; on anything else CR 306.5c says
/// nothing, so hiding the marker would be an over-DROP and the row stays a pill. CR 606.4's
/// loyalty ABILITY COST is a different game fact and is never projected here.
fn push_counter_row(display: &mut ObjectCounterDisplay, has_loyalty: bool, row: CounterRowView) {
    if has_loyalty && row.counter == CounterType::Loyalty {
        display.loyalty = Some(row);
    } else {
        display.pills.push(row);
    }
}

/// CR 122.1 + CR 733.2a: build the COMPLETE per-object counter-display projection — every counter
/// row every display surface renders, for every object that has one, in any zone.
///
/// TWO DISJOINT PASSES, so no `(ObjectId, CounterType)` key can be emitted twice and a duplicate
/// pill is structurally unrepresentable rather than removed by a step that could regress. CR 122.1
/// — a counter is a marker ON an object, so the pair IS the row key.
///
/// PASS 1, the `∞` ANNOTATION, driven from the registered target set:
///
/// CR 122.1 + CR 110.1 + CR 122.2: a counter is a marker placed ON an object, a permanent is a
/// card or token ON THE BATTLEFIELD, and counters cease to exist when their bearer changes zones
/// — so an off-battlefield bearer carries no `∞` ANNOTATION. Only the annotation is gated this
/// way; a FINITE row for the same bearer may still survive the move (pass 2).
///
/// CROSS-SEAT DEDUPE: the store is per-seat (`BTreeMap<PlayerId, BTreeSet<..>>`), so it dedupes
/// WITHIN a seat and never ACROSS seats. Two controllers whose accepted loops pump the same
/// (object, counter) pair each hold their own entry, and emitting both produced a duplicate row —
/// two identical pills sharing one React key, since every render site keys on the counter type
/// alone. The rows are byte-identical (`count` is keyed only by `(id, ct)`, with no seat input),
/// so collapsing at the source is a deduplication, not a choice of whose row wins. Flattening into
/// a `BTreeSet` keeps the wire order the single-seat case already had: sorted by
/// `(ObjectId, CounterType)`.
///
/// The `unwrap_or(0)` is the PROJECTOR/PRODUCER convention, not a rule: it mirrors
/// `analysis::resource::grown_beneficial_counter_deltas`, so both sides share one definition of
/// "absent".
///
/// PASS 2, the FINITE rows, driven from the objects themselves:
///
/// Admission is `types::counter::positive_counter_entries` — CR 122.1, an internal map entry with
/// count zero is not a marker. There is NO zone gate: CR 122.2 already makes counters cease to
/// exist on a zone change and `zones::counters_persist_on_move` is the SINGLE authority for the
/// CR 113.6b carve-out that overrides it, so a gate here would be a second, weaker copy of that
/// rule — one that would silently delete a persisting bearer's graveyard pills and a suspended
/// card's time counters in exile (CR 702.62b). The projection defers to that authority instead of
/// re-deriving it. Collecting into a `BTreeMap` is what makes the intra-class order
/// `CounterType`'s declaration `Ord`, which is the order `counter_map_serde` already puts
/// `objects[*].counters` on the wire in.
fn counter_display_views(state: &GameState) -> HashMap<ObjectId, ObjectCounterDisplay> {
    let mut display: HashMap<ObjectId, ObjectCounterDisplay> = HashMap::new();
    let mut annotated: HashMap<ObjectId, BTreeSet<&CounterType>> = HashMap::new();

    let targets: BTreeSet<&(ObjectId, CounterType)> =
        state.unbounded_counter_targets.values().flatten().collect();
    for (id, ct) in targets {
        if !state.battlefield.contains(id) {
            continue;
        }
        let object = state.objects.get(id);
        let count = object
            .and_then(|obj| obj.counters(Reader::Outside).get(ct).copied())
            .unwrap_or(0);
        // A battlefield id with no `state.objects` entry cannot answer the CR 306.5c question, so
        // the row goes to the pill strip — matching what this channel published before it widened.
        push_counter_row(
            display.entry(*id).or_default(),
            object.is_some_and(|obj| obj.loyalty(Reader::Outside).is_some()),
            CounterRowView {
                counter: ct.clone(),
                count,
                magnitude: DisplayMagnitude::Unbounded,
            },
        );
        annotated.entry(*id).or_default().insert(ct);
    }

    for (id, object) in &state.objects {
        let annotated_here = annotated.get(id);
        let finite: BTreeMap<&CounterType, u32> =
            positive_counter_entries(object.counters(Reader::Outside))
                .filter(|(counter, _)| !annotated_here.is_some_and(|set| set.contains(counter)))
                .collect();
        for (counter, count) in finite {
            push_counter_row(
                display.entry(*id).or_default(),
                object.loyalty(Reader::Outside).is_some(),
                CounterRowView {
                    counter: counter.clone(),
                    count,
                    magnitude: DisplayMagnitude::Finite,
                },
            );
        }
    }

    display
}

/// CR 202.3: the nonzero mana values `DerivedViews::mana_values` publishes.
fn mana_values(state: &GameState) -> BTreeMap<ObjectId, u32> {
    state
        .objects
        .iter()
        // CR 708.2a + CR 406.3a: a face-down object has no mana value to publish.
        .filter(|(_, object)| !object.face_down)
        .map(|(id, object)| (*id, object.effective_mana_value()))
        .filter(|(_, mana_value)| *mana_value > 0)
        .collect()
}

/// The viewer's own touch receipt, if it is still current and visible to them.
///
/// - Only the authenticated actor receives it: the receipt discloses who
///   touched what, and that is private to the toucher.
/// - Only while the authoritative board is still at the revision the touch
///   produced: any later action (a laugh, a pass, a repair, a takeback bump)
///   moved the board past the decision the touch opened, so the receipt must
///   not match a later decision.
/// - Only while the viewer's filtered board still names the touched
///   incarnation: a hidden or replaced object cannot be the card the player
///   pressed.
fn own_touch_view(
    authority: &GameState,
    filtered: &GameState,
    viewer: Option<PlayerId>,
) -> Option<OwnTouchView> {
    let viewer = viewer?;
    let receipt = authority.touch_receipt.as_ref()?;
    if receipt.actor != viewer || receipt.at_revision != authority.state_revision {
        return None;
    }
    filtered
        .objects
        .get(&receipt.target.object_id)
        .filter(|object| {
            object.incarnation == receipt.target.incarnation && object.zone == Zone::Battlefield
        })
        .map(|_| OwnTouchView {
            target: receipt.target,
            from_revision: receipt.from_revision,
        })
}

fn delivered_prompt_identity(filtered_state: &GameState) -> serde_json::Result<CanonicalDigest> {
    let projected = crate::game::visibility::project_paid_cast_cleanup_authority(filtered_state);
    let mut prompt = crate::types::display_only::rules_projection(&projected.waiting_for)?;
    redact_private_trigger_firing(&mut prompt);
    Ok(crate::types::display_only::canonical_digest(&prompt))
}

/// Derive a viewer-safe presentation from `filtered_state`, retaining only the
/// decision-authority projection from the pre-filter rules state. This keeps
/// rules state pure and makes repeated filtering idempotent.
pub fn derive_filtered_views(
    authoritative_state: &GameState,
    filtered_state: &GameState,
    viewer: Option<PlayerId>,
) -> DerivedViews {
    let mut views = derive_views_with_authority(filtered_state, authoritative_state, viewer);
    // The viewer filter clears `resolving_begin_game_abilities`, the only signal
    // of a beginning-of-game ability prompt (CR 103.6), so the turn owner is read
    // from the pre-filter state or a viewer would see it before the first turn.
    views.turn = turn_view(authoritative_state);
    if let Some(seat) = viewer.filter(|seat| Some(*seat) == views.unique_authorized_submitter) {
        views.choice_presentation = choice_presentation(authoritative_state, filtered_state, seat);
        views.choice_source = choice_source(authoritative_state, filtered_state);
    }
    views.departed_copy_order_details =
        departed_copy_order_details(authoritative_state, filtered_state, viewer);
    // CR 400.2: deck composition includes hidden library and hand information.
    // Derive only from authority, and disclose only to the prompt owner while
    // they submit their own choice. CR 724.4: under turn control, information
    // about cards outside the game stays visible only to the controlled
    // player, so a controller submitting for them gets no pool suggestions.
    views.named_choice_suggestions = match (&authoritative_state.waiting_for, viewer) {
        (
            WaitingFor::NamedChoice {
                player,
                choice_type: crate::types::ability::ChoiceType::CreatureType { options },
                options: legal_options,
                ..
            },
            Some(viewer),
        ) if options.is_empty()
            && *player == viewer
            && crate::game::interaction::interaction_submitter_for_owner(
                authoritative_state,
                *player,
            ) == viewer =>
        {
            crate::game::effects::choose::suggested_creature_types(
                authoritative_state,
                *player,
                legal_options,
            )
        }
        _ => Vec::new(),
    };
    // CR 605.3b + CR 724.5: whether the live prompt accepts an undo reads the
    // parked optional offer's payment (`optional_effect_pays_mana`), which the
    // viewer projection does not carry. The answer names only permanents whose
    // taps the viewer is authorized to undo, so it is read from authority like
    // the reducer reads it.
    views.undoable_mana_taps = viewer.map_or_else(Vec::new, |viewer| {
        crate::game::interaction::undoable_mana_taps_for_submitter(authoritative_state, viewer)
    });
    // CR 702.24a: whether the prompt continues a payment already begun is read
    // from the payment's parked owner, which the viewer projection drops.
    if let Some(draw) = views.unless_draw_cost.as_mut() {
        draw.stage = unless_draw_payment_stage(authoritative_state);
    }
    views.scry_prompt_id = viewer.and_then(|viewer| {
        crate::game::interaction::scry_prompt_id_for_viewer(authoritative_state, viewer)
    });
    if filtered_state
        .players
        .iter()
        .any(|seat| seat.sleeve.get().is_some())
        && filtered_state.shared_zone_holder(Zone::Library).is_none()
    {
        views.stack_library_pile_seats = filtered_state
            .stack
            .iter()
            .filter(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }))
            .filter_map(|entry| {
                let object = filtered_state.objects.get(&entry.id)?;
                let seat = if object.zone == Zone::Library && object.display_visible_to_viewer {
                    filtered_state.zone_storage_seat(Zone::Library, object.owner)
                } else if object.zone == Zone::Stack && object.cast_from_zone == Some(Zone::Library)
                {
                    // A cast can rebind ownership on arrival. Read the
                    // actual departure pile from the move's provenance.
                    let record = authoritative_state
                        .zone_changes_this_turn
                        .iter()
                        .rev()
                        .find(|record| {
                            record.object_id == entry.id && record.to_zone == Zone::Stack
                        })?;
                    authoritative_state
                        .library_knowledge_stamp_for_zone_change(record, true)?
                        .library_owner
                } else {
                    return None;
                };
                Some((entry.id, seat))
            })
            .collect();
    }
    views.waiting_for_identity = delivered_prompt_identity(filtered_state).ok();
    views.state_revision = Some(authoritative_state.state_revision);
    // Presentation receipt: only the actor who touched, only while the board
    // is still at the revision the touch produced, and only if the viewer's
    // filtered board still names that exact incarnation.
    views.own_touch = own_touch_view(authoritative_state, filtered_state, viewer);
    // Presentation identity: read from the authoritative state (never `filtered_state`, whose
    // in-process clone zeroes the count); the same value for every viewer and spectator.
    // CR 708.5: a viewer who is shown ordinary priority while another seat announces a
    // turn-up keeps the window's identity, so its absence does not reveal the prompt.
    views.priority_window_identity =
        matches!(filtered_state.waiting_for, WaitingFor::Priority { .. })
            .then_some(authoritative_state.priority_windows_opened);
    views.debug_library_cards = debug_library_cards(authoritative_state, viewer);
    views.visible_exile_object_ids = visible_exile_object_ids(filtered_state);
    // CR 509.1g: blocking relationships are public information. Preserve this
    // display projection even when a viewer-safe state intentionally omits raw
    // combat records unrelated to rendering.
    views.blocker_assignment_pairs = blocker_assignment_pairs(authoritative_state);
    // CR 701.20a: the viewer copy carries no lease map (it is a position
    // channel), so the public presentation is rebuilt from rules state, and
    // the stack grouping keeps entries with different reveals apart.
    views.stack_revealed_cards = stack_revealed_card_names(authoritative_state);
    views.public_pile_back_catalog_names =
        super::effects::separate_piles::private_library::public_pile_back_catalog_names(
            authoritative_state,
        );
    views.private_library_pile =
        private_library_pile_display(authoritative_state, &filtered_state.waiting_for);
    if !filtered_state.stack.is_empty() {
        views.stack_display_groups =
            stack_display_groups_revealing(filtered_state, &views.stack_revealed_cards);
    }
    views
}

/// Horde seat and Boss identity for the display layer. Seats come from the
/// single authority (`horde::horde_seats`, stored designation plus the
/// archenemy fallback); survivors are the remaining `seat_order` seats in seat
/// order; Bosses are the deployed set (`boss::bosses_in_command_zone`). Valid
/// on filtered state: seats are public topology and deployed Bosses are
/// face-up command-zone objects, so viewer redaction preserves everything this
/// reads. The creature census reads the public battlefield characteristics
/// (controller/phase_status/card_types) of the viewer's delivered snapshot,
/// which the viewer filter preserves (the `card_types` clearing in
/// `visibility.rs` is Command-zone-only). That snapshot can carry
/// viewer-specific staged payment state: the authorized payer receives the
/// staged battlefield and other viewers the canonical base
/// (`payment_transaction.rs`), so each census counts the board its viewer is
/// shown.
fn horde_view(state: &GameState) -> HordeView {
    let horde_seats = crate::game::horde::horde_seats(state);
    let hero_player_ids = state
        .seat_order
        .iter()
        .copied()
        .filter(|id| !horde_seats.contains(id))
        .collect();
    HordeView {
        horde_seat_ids: horde_seats,
        hero_player_ids,
        deployed_boss_ids: crate::game::boss::bosses_in_command_zone(state),
        creature_counts: crate::game::horde::horde_creature_counts(state),
    }
}

/// CR 702.40a: Storm counts each other spell cast before it this turn. A
/// pending Storm trigger carries the cast-time snapshot that the production
/// trigger uses, so it excludes its own spell even though that spell is already
/// in the cast ledger. With no pending Storm trigger, the ledger total is the
/// number a newly cast Storm spell would snapshot.
fn storm_count(state: &GameState) -> u32 {
    state
        .stack
        .iter()
        .rev()
        .find_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                provenance: Some(SyntheticTriggerProvenance::Storm { copy_count }),
                ..
            } => Some(*copy_count),
            StackEntryKind::Spell { .. }
            | StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::TriggeredAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => None,
        })
        .unwrap_or_else(|| spells_cast_this_turn(state))
}

/// CR 508.1a: one unblocked-attack projection per creature the open attack
/// declaration prompt lets attack; empty in every other state (just-in-time).
fn unblocked_attack_previews(state: &GameState) -> HashMap<ObjectId, UnblockedAttackPreview> {
    let WaitingFor::DeclareAttackers {
        valid_attacker_ids,
        valid_attack_targets,
        valid_attack_targets_by_attacker,
        ..
    } = &state.waiting_for
    else {
        return HashMap::new();
    };
    let mut forecast = CombatDamageForecast::new(state);
    valid_attacker_ids
        .iter()
        .filter_map(|&id| {
            state.objects.get(&id)?;
            // CR 510.1b + CR 702.4b: unblocked attacker's damage over both damage steps.
            let damage = combat_damage_to_defender(state, id, &[])?.max(0) as u32;
            let targets = match valid_attack_targets_by_attacker {
                Some(by_attacker) => by_attacker.get(&id).map_or(&[][..], Vec::as_slice),
                None => valid_attack_targets.as_slice(),
            };
            let life_loss_by_target = targets
                .iter()
                .map(|target| {
                    let (key, life_loss) = match *target {
                        // CR 120.3a + CR 120.3b: damage to a player results in life loss or poison.
                        AttackTarget::Player(player) => {
                            let loss = if forecast.results_in_counters(
                                id,
                                &TargetRef::Player(player),
                                None,
                            )? {
                                0
                            } else {
                                damage
                            };
                            (format!("Player-{}", player.0), loss)
                        }
                        // CR 120.3c + CR 120.3h: damage removes loyalty or defense.
                        AttackTarget::Planeswalker(id) => (format!("Planeswalker-{}", id.0), 0),
                        AttackTarget::Battle(id) => (format!("Battle-{}", id.0), 0),
                    };
                    Some((key, life_loss))
                })
                // Omit an unknown projection instead of publishing partial life loss.
                .collect::<Option<BTreeMap<_, _>>>()?;
            Some((
                id,
                UnblockedAttackPreview {
                    damage,
                    life_loss_by_target,
                },
            ))
        })
        .collect()
}

/// CR 510.1c + CR 702.19b: the excess route is read from live state exactly as the
/// `AssignCombatDamage` validator reads it — the current excess recipient (CR 506.4c) and the
/// planeswalker's effective loyalty (CR 702.19c, CR 702.19e) — so the published split is one
/// the validator accepts. `None` once the prompted attacker is no longer in combat, where
/// the validator rejects the action before looking at any split.
fn combat_damage_suggestion(state: &GameState) -> Option<CombatDamageSplit> {
    let WaitingFor::AssignCombatDamage {
        attacker_id,
        total_damage,
        blockers,
        trample,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let info = state
        .combat
        .as_ref()?
        .attackers
        .iter()
        .find(|info| info.object_id == *attacker_id)?;
    let route = match (trample, info.attack_target) {
        (None, _) => ExcessRoute::ToBlockers,
        (Some(TrampleKind::OverPlaneswalkers), AttackTarget::Planeswalker(_)) => {
            let (loyalty, _) = compute_pw_loyalty_threshold(state, info);
            ExcessRoute::OverPlaneswalker {
                loyalty: loyalty.unwrap_or(0),
            }
        }
        (Some(TrampleKind::Standard | TrampleKind::OverPlaneswalkers), _) => {
            if info.resolve_damage_target(state, false).is_some() {
                ExcessRoute::Trample
            } else {
                ExcessRoute::ToBlockers
            }
        }
    };
    Some(lethal_first_split(*total_damage, blockers, route))
}

/// CR 400.7 + CR 506.4c: each attacker's relation read through the combat authority, which
/// drops a planeswalker or battle removed from combat (CR 506.4) and a player who has left
/// the game; empty outside combat.
fn attack_targets(state: &GameState) -> HashMap<ObjectId, AttackTarget> {
    let Some(combat) = &state.combat else {
        return HashMap::new();
    };
    combat
        .attackers
        .iter()
        .filter_map(|info| {
            active_attack_target(state, info).map(|(target, _)| (info.object_id, target))
        })
        .collect()
}

/// The table-wide count of spells actually cast this turn. This is intentionally
/// private: public Storm presentation must use [`storm_count`] so an active
/// Storm trigger uses its cast-time snapshot rather than including itself.
fn spells_cast_this_turn(state: &GameState) -> u32 {
    state
        .spells_cast_this_turn_by_player
        .values()
        .fold(0, |count, records| {
            count.saturating_add(records.len() as u32)
        })
}

fn visible_exile_object_ids(state: &GameState) -> BTreeMap<PlayerId, Vec<ObjectId>> {
    state
        .players
        .iter()
        .filter_map(|player| {
            let object_ids: Vec<ObjectId> = state
                .exile
                .iter()
                .copied()
                .filter(|object_id| {
                    state.objects.get(object_id).is_some_and(|object| {
                        // CR 707.13 + CR 400.11: a copy created outside the game is
                        // staged in exile only as casting-pipeline bookkeeping; it is
                        // in no zone, so it is never part of the public exile pile.
                        !object.is_outside_game()
                            && object.owner == player.id
                            && (!object.face_down || object.display_visible_to_viewer)
                    })
                })
                .collect();
            (!object_ids.is_empty()).then_some((player.id, object_ids))
        })
        .collect()
}

/// CR 121.1 + CR 702.24a: the draw the open unless-payment prompt asks for,
/// with its count resolved against the pending ability as the payment would
/// resolve it, and its repetition.
fn unless_draw_cost(state: &GameState) -> Option<UnlessDrawCostView> {
    let WaitingFor::UnlessPayment {
        cost: AbilityCost::EffectCost { effect },
        pending_effect,
        repeat,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    let Effect::Draw { count, .. } = effect.as_ref() else {
        return None;
    };
    let resolved =
        crate::game::quantity::resolve_quantity_with_targets(state, count, pending_effect);
    Some(UnlessDrawCostView {
        cards: u32::try_from(resolved).unwrap_or(0),
        instructions: repeat.unwrap_or(1),
        stage: unless_draw_payment_stage(state),
    })
}

/// CR 702.24a: the stage of the open draw unless-payment prompt, read from the
/// rules state that holds the payment's parked owner.
fn unless_draw_payment_stage(state: &GameState) -> UnlessDrawPaymentStage {
    if crate::game::engine_payment_choices::awaits_payment_continuation(state) {
        UnlessDrawPaymentStage::Continuing
    } else {
        UnlessDrawPaymentStage::Offered
    }
}

fn shared_piles(state: &GameState) -> Option<SharedPilesView> {
    let view = SharedPilesView {
        library: state.shared_zone_holder(Zone::Library),
        graveyard: state.shared_zone_holder(Zone::Graveyard),
    };
    (view.library.is_some() || view.graveyard.is_some()).then_some(view)
}

/// CR 102.3 + CR 805.1: per-seat teammate lists from the team grouping.
/// Iterates `topology::sides` directly — NOT `team_members`, which is
/// living-only and would drop departed seats — emitting each side's mates
/// minus the seat itself, in side order. Empty lists are omitted so
/// individual formats carry no entries.
fn teammate_seats(state: &GameState) -> BTreeMap<PlayerId, Vec<PlayerId>> {
    let mut teammates = BTreeMap::new();
    for side in crate::game::topology::sides(state) {
        for &seat in &side.seats {
            let mates: Vec<PlayerId> = side
                .seats
                .iter()
                .copied()
                .filter(|&mate| mate != seat)
                .collect();
            if !mates.is_empty() {
                teammates.insert(seat, mates);
            }
        }
    }
    teammates
}

/// Star brief rule 2: per-seat enemy lists from the positional ring relation.
/// Reads `star::star_enemies` per seat — never re-derived — over every
/// `seat_order` seat including departed ones. Empty lists are omitted so
/// non-Star formats carry no entries.
fn enemy_seats(state: &GameState) -> BTreeMap<PlayerId, Vec<PlayerId>> {
    let mut enemies = BTreeMap::new();
    for &seat in &state.seat_order {
        let foes = super::star::star_enemies(state, seat);
        if !foes.is_empty() {
            enemies.insert(seat, foes);
        }
    }
    enemies
}

fn debug_library_cards(state: &GameState, viewer: Option<PlayerId>) -> Vec<DebugLibraryCardView> {
    let Some(viewer) = viewer else {
        return Vec::new();
    };
    if !crate::game::visibility::viewer_has_debug_identity_access(state, viewer) {
        return Vec::new();
    }
    let mut cards = state
        .players
        .iter()
        .find(|player| player.id == viewer)
        .into_iter()
        .flat_map(|player| state.library_of(player.id).iter())
        .filter_map(|object_id| {
            state
                .objects
                .get(object_id)
                .map(|object| DebugLibraryCardView {
                    object_id: *object_id,
                    name: object.name.clone(),
                    printed_ref: object.printed_ref.clone(),
                    // Beside the name this authorized row already exposes, from the
                    // authoritative object.
                    printing: object.printing.clone(),
                })
        })
        .collect::<Vec<_>>();
    // Keep the explicit identity capability independent of the library's
    // current order. The debug UI randomizes this stable list for display.
    cards.sort_by_key(|card| card.object_id);
    cards
}

/// CR 509.1g: flatten each blocking creature's chosen attacking creatures into
/// stable public display pairs. One blocker may legitimately appear more than
/// once when an effect permits it to block multiple attackers.
fn blocker_assignment_pairs(state: &GameState) -> Vec<(ObjectId, ObjectId)> {
    let mut pairs = state
        .combat
        .as_ref()
        .into_iter()
        .flat_map(|combat| {
            combat
                .blocker_to_attacker
                .iter()
                .flat_map(|(&blocker, attackers)| {
                    attackers
                        .iter()
                        .copied()
                        .map(move |attacker| (blocker, attacker))
                })
        })
        .filter(|&(blocker, attacker)| {
            is_live_battlefield_object(state, blocker)
                && is_live_battlefield_object(state, attacker)
        })
        .collect::<Vec<_>>();
    pairs.sort_unstable();
    pairs
}

fn is_live_battlefield_object(state: &GameState, object_id: ObjectId) -> bool {
    state.battlefield.contains(&object_id)
        && state
            .objects
            .get(&object_id)
            .is_some_and(|object| object.zone == Zone::Battlefield)
}

fn unique_authorized_submitter(state: &GameState) -> Option<PlayerId> {
    let mut submitters = crate::game::turn_control::authorized_submitters(state);
    submitters.sort_unstable_by_key(|player| player.0);
    submitters.dedup();
    (submitters.len() == 1).then(|| submitters[0])
}

/// CR 805.5a + CR 724.5: the living seats entitled to answer the live
/// priority window that have not passed it yet, each paired with its
/// authorized actor. A member who already passed has no new decision until
/// someone acts (which clears passes), so passed owners are excluded — the
/// same strict-pending authority the headless AI driver reads.
///
/// A list whose owners name only the holder adds nothing to
/// `WaitingFor::Priority`, and every consumer already falls back to the
/// holder, so it is left empty (and omitted from the wire). The collapse keys
/// on the OWNER projection, not the actors: a controlled holder-only window
/// still collapses, and consumers fall back to `priority_player`, which the
/// engine re-derives to the controller. The list is published only when a
/// teammate can act on the window, which keeps individual-seat updates
/// unchanged.
fn priority_window_view(
    state: &GameState,
    viewer: Option<PlayerId>,
) -> (Vec<DecisionBinding>, Option<PassDestination>) {
    let WaitingFor::Priority { player: holder } = state.waiting_for else {
        return (Vec::new(), None);
    };
    let mut bindings = crate::game::turn_control::pending_decision_bindings(state);
    // CR 117.4 + CR 724.5: the destination goes only to an actor with an
    // unpassed seat to answer for. A controller of several seats passes one
    // seat per snapshot; `pass_submission` targets the first passable slot.
    let destination = viewer
        .filter(|actor| {
            bindings.iter().any(|binding| {
                binding.authorized_actor == *actor
                    && super::priority::pass_offered(state, binding.semantic_owner)
            })
        })
        .map(|_| {
            if state.stack.is_empty() {
                super::turns::projected_pass_step(state)
            } else {
                PassDestination::Resolve
            }
        });
    if matches!(bindings.as_slice(), [only] if only.semantic_owner == holder) {
        bindings.clear();
    }
    (bindings, destination)
}

/// CR 805.10b + CR 724.5: the living seats entitled to submit the combined
/// attack declaration, each paired with its authorized actor. The declaration
/// has no passes, so every living member of the attacking team is listed —
/// unlike the priority projection above, nothing is ever excluded as
/// already-passed.
///
/// A list whose owners name only the holder adds nothing to
/// `WaitingFor::DeclareAttackers`, and every consumer already falls back to
/// the holder, so it is left empty (and omitted from the wire). The collapse
/// keys on the OWNER projection, not the actors: a controlled holder-only
/// window still collapses, and consumers fall back to `priority_player`,
/// which the engine re-derives to the controller. The list is published only
/// when a teammate can submit on the window, which keeps individual-seat
/// updates unchanged.
fn declare_attackers_decision_bindings(state: &GameState) -> Vec<DecisionBinding> {
    let WaitingFor::DeclareAttackers { player: holder, .. } = state.waiting_for else {
        return Vec::new();
    };
    let bindings = crate::game::turn_control::pending_decision_bindings(state);
    let owners: Vec<PlayerId> = bindings
        .iter()
        .map(|binding| binding.semantic_owner)
        .collect();
    if owners == [holder] {
        return Vec::new();
    }
    bindings
}

/// CR 103.1: the starting player of the game this state describes, once it has
/// been determined. `current_starting_player` alone cannot answer this: it is
/// non-optional and `GameState::new` seeds it with a format default before any
/// determination. Turn 1 is established in the same step that assigns the
/// starter (`engine::start_game_with_starting_player`,
/// `engine::start_game_skip_mulligan`), so a state still on turn 0 has none.
fn determined_starting_player(state: &GameState) -> Option<PlayerId> {
    (state.turn_number > 0).then_some(state.current_starting_player)
}

/// CR 103.1 + CR 103.1a + CR 805.4: the viewer's play/draw position — see
/// `DerivedViews::viewer_play_draw`. Sides come from `topology::sides`, which
/// includes departed seats, so the position stays fixed for the whole game.
fn viewer_play_draw(state: &GameState, viewer: Option<PlayerId>) -> Option<PlayDrawPosition> {
    let viewer = viewer?;
    let starter = determined_starting_player(state)?;
    let sides = crate::game::topology::sides(state);
    let [first, second] = sides.as_slice() else {
        return None;
    };
    // CR 805.4: a side takes one turn per round when it is a single seat or
    // takes shared team turns; any other side makes the game multiplayer-ordered.
    let one_turn_per_round = |side: &Side| {
        side.seats.len() == 1 || side.turn_structure == TurnStructure::SharedTeamTurns
    };
    if !(one_turn_per_round(first) && one_turn_per_round(second)) {
        return None;
    }
    let side_index = |player| sides.iter().position(|side| side.seats.contains(&player));
    Some(if side_index(viewer)? == side_index(starter)? {
        PlayDrawPosition::OnThePlay
    } else {
        PlayDrawPosition::OnTheDraw
    })
}

fn turn_order_views(
    state: &GameState,
    viewer: Option<PlayerId>,
) -> (Vec<TurnOrderSlotView>, Option<u8>) {
    // CR 103.1: no turn order exists before the starting player is determined.
    if determined_starting_player(state).is_none() {
        return (Vec::new(), None);
    }

    let representatives = crate::game::topology::turn_representatives(state);

    if representatives.len() <= 2 {
        return (Vec::new(), None);
    }

    let turn_order: Vec<_> = crate::game::turns::projected_turn_order(state, representatives.len())
        .into_iter()
        .enumerate()
        .map(|(index, player)| {
            let slot_index = index as u8;
            TurnOrderSlotView {
                player,
                slot_index,
                turns_from_now: slot_index,
                turn_number: slot_index + 1,
                is_viewer: viewer == Some(player),
            }
        })
        .collect();
    let viewer_turn_number = turn_order
        .iter()
        .find(|slot| slot.is_viewer)
        .map(|slot| slot.turn_number);

    (turn_order, viewer_turn_number)
}

/// The seat a resource axis LANDS ON, for each axis that names one — and `None` for every
/// axis that is a whole-game quantity with no seat at all.
///
/// **This is the SINGLE authority for that partition.** Both consumers derive from it rather
/// than restating it: [`attribution_player`] below (which resolves `None` to the loop's
/// controller for the HUD badge) and `game::interaction`'s CR 733.2a shortcut preview (which
/// publishes `None` as "no seat"). Two exhaustive matches over the same `ResourceAxis`
/// variants would force a future payload-keyed axis to make two decisions but not the SAME
/// decision, and the offer could then attribute a seat the HUD does not.
///
/// Exhaustive by design (no wildcard) — a new `ResourceAxis` variant must make a deliberate
/// seat choice here, never silently inherit a default.
///
/// A payload-keyed axis names the player it acts on, so the seat follows the payload, NOT
/// permanent control, and in particular is NOT keyed from the loop's proposer — a drain's
/// magnitude belongs to the player LOSING the life, which is exactly the key
/// `ResourceVector`'s per-player maps already use:
/// - CR 119.3 + CR 704.5a: `Life(p)` — CR 119.3 makes `p` the player whose life total the
///   effect adjusts, and CR 704.5a is why that matters (the afflicted player reaching 0 life
///   loses). A drain drives an opponent's total down and lifegain raises the controller's own;
///   either way it belongs to `p`.
/// - CR 120.1: `DamageDealt(p)` — damage accrues to the player it is dealt to, so an
///   opponent-burn loop lands on the victim.
/// - CR 401 + CR 704.5b: `LibraryDelta(p)` — a mill drives an opponent's library toward the
///   empty-draw loss and a self-mill the controller's own; the seat follows `p`.
/// - CR 704.5c: `Poison(p)` — a poison ∞ drives the afflicted player toward the
///   10-poison loss, so it belongs to the VICTIM.
/// - CR 107.14: `Energy(p)` — the reserve is `p`'s own, so it badges on its holder `p`, not on
///   a victim.
/// - CR 106.4: `Mana(p, _)` — mana is in `p`'s own pool, whoever controls the loop that adds it.
///
/// Every aggregate axis carries no victim `PlayerId` and therefore no seat.
pub(crate) fn payload_seat(axis: ResourceAxis) -> Option<PlayerId> {
    match axis {
        ResourceAxis::Life(p)
        | ResourceAxis::DamageDealt(p)
        | ResourceAxis::LibraryDelta(p)
        | ResourceAxis::Poison(p)
        | ResourceAxis::Energy(p)
        | ResourceAxis::Mana(p, _) => Some(p),
        ResourceAxis::Counter(_, _)
        | ResourceAxis::Trigger(_)
        | ResourceAxis::TokensCreated
        | ResourceAxis::CardsDrawn
        | ResourceAxis::Casts
        | ResourceAxis::LandfallTriggers
        | ResourceAxis::CombatPhases
        | ResourceAxis::ExtraTurns
        | ResourceAxis::DeathTriggers
        | ResourceAxis::EtbTriggers
        | ResourceAxis::LtbTriggers
        // A whole-game quantity: tokens on a board, triggers on a stack.
        // Nothing in the payload names a player, so there is no seat to report.
        | ResourceAxis::SacTriggers => None,
    }
}

/// CR 733.2a: which player's HUD a pumped `axis` belongs to, given the loop's `controller`.
///
/// A thin resolution of [`payload_seat`], which is the authority for the partition and carries
/// the per-axis CR citations: a payload-keyed axis badges on the seat it names, and every
/// aggregate axis badges on the loop's `controller` (the player generating the unbounded
/// resource). Deliberately NOT a second exhaustive match — see `payload_seat`.
fn attribution_player(axis: ResourceAxis, controller: PlayerId) -> PlayerId {
    payload_seat(axis).unwrap_or(controller)
}

/// Aggregate player-affecting conditions into render-ready rows.
///
/// Two sources, neither of which introduces new game logic:
/// 1. **Statics-scanned** life/cost conditions — delegate verbatim to the
///    single-authority `player_has_*` predicates in `static_abilities`
///    (CR 104.2b / 119.7 / 119.8 / 118.3). `source` is `None` because those
///    predicates return a bare `bool`.
/// 2. **Stored state** — read `restrictions` and `epic_effects` as-is
///    (CR 101.2 / 602.5 / 601.2a / 702.50b); `source` is the imposing card.
///
/// Deliberately excluded: `GameRestriction::DamagePreventionDisabled` has no
/// per-player axis (it scopes by source/target, CR 615.12) so it is not a
/// player condition; `player_ignores_hexproof` / `player_has_protection_from_everything`
/// are beneficial capabilities, not afflictions; `player_cant_sacrifice_as_cost`
/// is an object-parameterized per-payment query, not a player-level status.
fn player_status_views(state: &GameState) -> Vec<PlayerStatusView> {
    use crate::game::static_abilities::{
        player_cant_pay_life_as_cost, player_has_cant_gain_life, player_has_cant_lose_life,
        player_has_cant_win,
    };

    let mut views = Vec::new();

    // Source 1: statics-scanned, player-scoped life/cost conditions. Each
    // predicate is the sole authority for its CR rule; calling them keeps the
    // logic single-sourced. Cost is O(players × active statics) — bounded by
    // the (typically tiny) set of permanents with static abilities.
    for player in &state.players {
        let pid = player.id;
        let conditions = [
            (
                player_has_cant_win(state, pid),
                PlayerConditionKind::CantWin,
            ),
            (
                player_has_cant_gain_life(state, pid),
                PlayerConditionKind::CantGainLife,
            ),
            (
                player_has_cant_lose_life(state, pid),
                PlayerConditionKind::CantLoseLife,
            ),
            (
                player_cant_pay_life_as_cost(state, pid),
                PlayerConditionKind::CantPayLifeAsCost,
            ),
        ];
        for (active, kind) in conditions {
            if active {
                views.push(PlayerStatusView {
                    player: pid,
                    kind,
                    source: None,
                });
            }
        }
    }

    // Source 2a: stored activity prohibitions, read as-is from GameState.
    for restriction in &state.restrictions {
        let GameRestriction::ProhibitActivity {
            source,
            affected_players,
            activity,
            expiry,
        } = restriction
        else {
            // DamagePreventionDisabled has no per-player axis — see fn docs.
            continue;
        };
        // CR 514.2 + CR 500.7: suppress the HUD status badge while the expiry is
        // dormant — a pre-armed `UntilEndOfNextTurnOf` ban before its arming turn,
        // or a granted-turn window ("during that [extra] turn, power-up abilities
        // can't be activated" — Kang) on any other turn. `restriction_is_in_force`
        // is the same gate the activation enforcement reads, so the display seam
        // cannot disagree with it.
        if !super::turns::restriction_is_in_force(state, expiry) {
            continue;
        }
        let kind = match activity {
            ProhibitedActivity::CastSpells { .. } => PlayerConditionKind::CantCastSpells,
            ProhibitedActivity::ActivateAbilities { .. } => {
                PlayerConditionKind::CantActivateAbilities
            }
            ProhibitedActivity::CastOnlyFromZones { allowed_zones } => {
                PlayerConditionKind::CastOnlyFromZones {
                    allowed_zones: allowed_zones.clone(),
                }
            }
            // CR 508.1c: a "can't attack" prohibition is enforced only at the
            // declare-attackers gate. CR 509.1b: a "can't block with more than
            // N creatures" cap is enforced only at the declare-blockers gate.
            // Neither has a cast/activate HUD badge, so no player-status row is
            // produced for them.
            ProhibitedActivity::Attack { .. } | ProhibitedActivity::BlockWithMoreThan { .. } => {
                continue
            }
            // CR 116.2a: "can't play cards from <zone>" is enforced at the cast
            // and play-land gates; no dedicated HUD badge yet, so no status row.
            ProhibitedActivity::ProhibitPlayFromZone { .. } => continue,
            // CR 305.1: "can't play [matching] lands" is enforced at the
            // play-land gate; no dedicated HUD badge yet, so no status row —
            // mirrors `ProhibitPlayFromZone` above.
            ProhibitedActivity::PlayLands { .. } => continue,
        };
        for pid in restriction_affected_players(state, affected_players, *source) {
            views.push(PlayerStatusView {
                player: pid,
                kind: kind.clone(),
                source: Some(*source),
            });
        }
    }

    // Source 2b: CR 702.50b — a resolved Epic locks its controller out of casting.
    for epic in &state.epic_effects {
        views.push(PlayerStatusView {
            player: epic.controller,
            kind: PlayerConditionKind::CantCastSpells,
            source: Some(epic.prototype_id),
        });
    }

    views
}

/// Resolve a restriction's `RestrictionPlayerScope` to the concrete players it
/// afflicts at display time. The `TargetedPlayer` / `ParentTargetedPlayer`
/// placeholders are resolved to `SpecificPlayer` at resolution time
/// (CR 608.2c); if one survives to the display layer it can't be attributed,
/// so it contributes no rows.
fn restriction_affected_players(
    state: &GameState,
    scope: &RestrictionPlayerScope,
    source: ObjectId,
) -> Vec<PlayerId> {
    match scope {
        RestrictionPlayerScope::AllPlayers => state.players.iter().map(|p| p.id).collect(),
        RestrictionPlayerScope::SpecificPlayer(pid) => vec![*pid],
        RestrictionPlayerScope::OpponentsOfSourceController => {
            match state.objects.get(&source).map(|obj| obj.controller) {
                Some(controller) => state
                    .players
                    .iter()
                    .map(|p| p.id)
                    .filter(|&pid| pid != controller)
                    .collect(),
                None => Vec::new(),
            }
        }
        // CR 109.5: `add_restriction` resolves the scoped player to
        // `SpecificPlayer` when the restriction is created, so a stored
        // restriction never carries an unresolved placeholder scope here.
        // CR 109.4: `ParentObjectTargetController` is likewise resolved to
        // `SpecificPlayer` by `add_restriction` at creation time.
        // CR 611.2c: `SourceController` (Conduit of Worlds' "you") is likewise
        // lowered to `SpecificPlayer(original_controller)` at creation so the
        // affected player stays the activator independently of the source.
        RestrictionPlayerScope::TargetedPlayer
        | RestrictionPlayerScope::ParentTargetedPlayer
        | RestrictionPlayerScope::ParentObjectTarget { .. }
        | RestrictionPlayerScope::ScopedPlayer
        | RestrictionPlayerScope::SourceController => Vec::new(),
        // CR 508.5a: `add_restriction` resolves the defending player to
        // `SpecificPlayer` when the restriction is created, so a stored
        // restriction never carries an unresolved `DefendingPlayer` scope here.
        RestrictionPlayerScope::DefendingPlayer => Vec::new(),
    }
}

fn departed_copy_order_details(
    authoritative: &GameState,
    filtered: &GameState,
    viewer: Option<PlayerId>,
) -> HashMap<ObjectId, DepartedCopyOrderDisplay> {
    use crate::game::visibility::{
        identity_projection_for_unseated_viewer, identity_projection_for_viewer,
        IdentityProjection, HIDDEN_CARD_NAME,
    };

    let WaitingFor::MemberOrderChoice {
        purpose: MemberOrderPurpose::SpellCopies,
        choices,
        ..
    } = &filtered.waiting_for
    else {
        return HashMap::new();
    };
    let Some(frame) = authoritative.active_repeat_for() else {
        return HashMap::new();
    };
    let snapshots: Vec<_> = choices
        .iter()
        .filter(|id| !authoritative.stack.iter().any(|entry| entry.id == **id))
        .filter_map(|&id| DepartedStackSpell::find_source(&frame.spell_copy_sources, id))
        .collect();
    if snapshots.is_empty() {
        return HashMap::new();
    }
    let identity_projection = match viewer {
        Some(viewer) => identity_projection_for_viewer(authoritative, viewer),
        None => identity_projection_for_unseated_viewer(authoritative),
    };
    snapshots
        .into_iter()
        .map(|snapshot| {
            let id = snapshot.entry.id;
            // CR 400.2 + CR 708.5: apply the viewer’s identity redaction to the
            // snapshot as well. The filtered object covers staged-view redaction.
            let identity_hidden = snapshot.object.face_down
                || matches!(
                    identity_projection.get(&id),
                    Some(IdentityProjection::Hidden | IdentityProjection::FaceDownRedacted)
                )
                || filtered
                    .objects
                    .get(&id)
                    .is_some_and(|object| object.name == HIDDEN_CARD_NAME);
            let row = DepartedCopyOrderDisplay {
                source_name: if identity_hidden {
                    HIDDEN_CARD_NAME.to_owned()
                } else {
                    snapshot.object.name.clone()
                },
                kind_label: "Spell".to_owned(),
                ability_description: if identity_hidden {
                    None
                } else {
                    snapshot
                        .entry
                        .ability()
                        .and_then(|ability| ability.description.clone())
                },
            };
            (id, row)
        })
        .collect()
}

fn stack_entry_details(state: &GameState) -> HashMap<ObjectId, StackEntryDisplay> {
    state
        .stack
        .iter()
        .map(|entry| (entry.id, stack_entry_detail(state, entry)))
        .collect()
}

fn stack_entry_detail(state: &GameState, entry: &StackEntry) -> StackEntryDisplay {
    let source = stack_row_source(state, entry);
    let effective_ability = effective_stack_ability(state, entry);
    let (kind_label, ability_kind, ability_description) = match &entry.kind {
        StackEntryKind::Spell { ability, .. } => (
            "Spell".to_string(),
            None,
            ability
                .as_ref()
                .and_then(|ability| ability.description.clone()),
        ),
        StackEntryKind::ActivatedAbility { ability, .. } => {
            let kind = StackAbilityKindView::Activated {
                number: ability
                    .ability_index
                    .map(|idx| NonZeroUsize::MIN.saturating_add(idx)),
            };
            (
                kind.english_label(),
                Some(kind),
                ability.description.clone(),
            )
        }
        StackEntryKind::TriggeredAbility {
            ability,
            description,
            ..
        } => {
            let kind = StackAbilityKindView::Triggered;
            (
                kind.english_label(),
                Some(kind),
                description.clone().or_else(|| ability.description.clone()),
            )
        }
        StackEntryKind::KeywordAction { action } => (keyword_action_label(action), None, None),
        StackEntryKind::CombatDamage { sub_step, .. } => {
            (combat_damage_label(*sub_step), None, None)
        }
    };

    StackEntryDisplay {
        source_name: source.name,
        token_image_ref: stack_source_token_image_ref(state, entry),
        printing: source.printing,
        printed_ref: source.printed_ref,
        kind_label,
        ability_kind,
        ability_description,
        selected_mode_labels: effective_ability
            .ability
            .map(|ability| ability.selected_mode_labels.clone())
            .unwrap_or_default(),
        is_pending: effective_ability.is_pending,
        // CR 707.10 + CR 707.12: the same identity the display group key reads.
        is_copy: is_spell_copy(state, entry),
        targets: stack_entry_targets(state, entry),
        paid: stack_paid_facts(state.stack_paid_facts.get(&entry.id)),
        trigger_context: stack_trigger_context(state, entry),
        provenance: match &entry.kind {
            StackEntryKind::TriggeredAbility { provenance, .. } => provenance.clone(),
            StackEntryKind::Spell { .. }
            | StackEntryKind::ActivatedAbility { .. }
            | StackEntryKind::KeywordAction { .. }
            | StackEntryKind::CombatDamage { .. } => None,
        },
        // CR 109.4 + CR 601.2a: the live controller, EXCEPT during the
        // announcement window — see `stack::stack_display_controller`, the single
        // authority both this row and the display group key read.
        controller: stack_display_controller(state, entry),
    }
}

fn stack_source_token_image_ref(state: &GameState, entry: &StackEntry) -> Option<TokenImageRef> {
    state
        .objects
        .get(&entry.source_id)
        .and_then(|obj| obj.token_image_ref.clone())
        .or_else(|| {
            state
                .lki_cache
                .get(&entry.source_id)
                .and_then(|lki| lki.token_image_ref.clone())
        })
}

/// A stack row's source label and printing from its selected, viewer-filtered authority.
/// Ordinary printing follows the disclosed name. An emblem keeps its label but uses only
/// the creator provenance already delivered in that emblem's `emblem_source`.
struct StackRowSource<'a> {
    live: Option<&'a GameObject>,
    name: String,
    printing: DisplayOnly<Option<SharedPrinting>>,
    printed_ref: Option<PrintedCardRef>,
}

/// Mirrors image identity precedence without looking up the creator. Emblems without their
/// own printed identity use captured provenance, including authoritative absence. Ordinary
/// nameless sources (face-down objects and uncast Rooms) disclose no printing.
pub(super) fn live_source_printing(object: &GameObject) -> DisplayOnly<Option<SharedPrinting>> {
    if object.name.is_empty() {
        DisplayOnly::default()
    } else if object.printed_ref.is_none() && object.is_emblem {
        object
            .emblem_source
            .as_ref()
            .map(|source| source.printing.clone())
            .unwrap_or_default()
    } else {
        object.printing.clone()
    }
}

/// Uses the same own-card / captured-emblem authority as `live_source_printing`.
pub(super) fn live_source_printed_ref(object: &GameObject) -> Option<&PrintedCardRef> {
    if object.printed_ref.is_none() && object.is_emblem {
        object.emblem_source.as_ref()?.printed_ref.as_ref()
    } else {
        object.printed_ref.as_ref()
    }
}

fn choice_source(state: &GameState, filtered: &GameState) -> Option<ChoiceSourceView> {
    let entry = filtered.resolving_stack_entry.as_ref()?;
    let asking = match &state.waiting_for {
        WaitingFor::DiscardChoice { source_id, .. }
        | WaitingFor::EffectZoneChoice { source_id, .. }
        | WaitingFor::ChooseFromZoneChoice { source_id, .. } => *source_id,
        WaitingFor::DigChoice { source_id, .. } => (*source_id)?,
        // CR 701.23i: the scoped search owns each participant's selection.
        WaitingFor::SearchChoice { player, .. } => {
            use crate::types::game_state::ScopedLibrarySearchPhase::{
                CollectAcceptance, CollectSelections, Delivering,
            };
            let scoped = state.pending_scoped_library_search.as_ref();
            match scoped.map(|search| (&search.phase, search.ability.source_id)) {
                Some((CollectSelections { current_player, .. }, source))
                    if *current_player == Some(*player) =>
                {
                    source
                }
                // Any other search parks the continuation that takes its cards.
                Some((
                    CollectSelections { .. } | CollectAcceptance { .. } | Delivering { .. },
                    _,
                ))
                | None => state.active_ability_continuation()?.chain.source_id,
            }
        }
        WaitingFor::RevealChoice {
            pending_mana_ability: None,
            ..
        } => state.active_ability_continuation()?.chain.source_id,
        WaitingFor::RevealChoice {
            pending_mana_ability: Some(_),
            ..
        }
        | WaitingFor::Priority { .. }
        | WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. }
        | WaitingFor::ManaPayment { .. }
        | WaitingFor::ManaSourceSelection { .. }
        | WaitingFor::AssistChoosePlayer { .. }
        | WaitingFor::AssistPayment { .. }
        | WaitingFor::ChooseXValue { .. }
        | WaitingFor::TargetSelection { .. }
        | WaitingFor::DeclareAttackers { .. }
        | WaitingFor::DeclareBlockers { .. }
        | WaitingFor::UntapChoice { .. }
        | WaitingFor::ChooseUntapSubset { .. }
        | WaitingFor::ExertChoice { .. }
        | WaitingFor::EnlistChoice { .. }
        | WaitingFor::GameOver { .. }
        | WaitingFor::ReplacementChoice { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::EquipTarget { .. }
        | WaitingFor::CrewVehicle { .. }
        | WaitingFor::StationTarget { .. }
        | WaitingFor::SaddleMount { .. }
        | WaitingFor::LibraryTopArrangement { .. }
        | WaitingFor::ScryChoice { .. }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::RippleBottomOrder { .. }
        | WaitingFor::RevealUntilBottomOrder { .. }
        | WaitingFor::DigBottomOrder { .. }
        | WaitingFor::ArrangePlanarDeckTopChoice { .. }
        | WaitingFor::RedistributeLifeTotals { .. }
        | WaitingFor::CoinFlipKeepChoice { .. }
        | WaitingFor::DieKeepChoice { .. }
        | WaitingFor::DigRestSplitChoice { .. }
        | WaitingFor::SurveilChoice { .. }
        | WaitingFor::SearchPartitionChoice { .. }
        | WaitingFor::OutsideGameChoice { .. }
        | WaitingFor::BeholdChoice { .. }
        | WaitingFor::EmpowerJaceChoice { .. }
        | WaitingFor::MemberOrderChoice { .. }
        | WaitingFor::ChooseOneOfBranch { .. }
        | WaitingFor::ConniveDiscard { .. }
        | WaitingFor::HeroEventChoice { .. }
        | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::ManifestDreadChoice { .. }
        | WaitingFor::TriggerTargetSelection { .. }
        | WaitingFor::BetweenGamesSideboard { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::NamedChoice { .. }
        | WaitingFor::OpponentGuess { .. }
        | WaitingFor::SpellbookDraft { .. }
        | WaitingFor::DamageSourceChoice { .. }
        | WaitingFor::ModeChoice { .. }
        | WaitingFor::DiscardToHandSize { .. }
        | WaitingFor::OptionalCostChoice { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::SpliceOffer { .. }
        | WaitingFor::DefilerPayment { .. }
        | WaitingFor::OrderCostReductions { .. }
        | WaitingFor::CastOffer { .. }
        | WaitingFor::ModalFaceChoice { .. }
        | WaitingFor::AlternativeCastChoice { .. }
        | WaitingFor::MutateMergeChoice { .. }
        | WaitingFor::CipherEncodeChoice { .. }
        | WaitingFor::CastingVariantChoice { .. }
        | WaitingFor::ChoosePermanentTypeSlot { .. }
        | WaitingFor::MultiTargetSelection { .. }
        | WaitingFor::AbilityModeChoice { .. }
        | WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::ResolutionOptionalPaymentChoice { .. }
        | WaitingFor::PairChoice { .. }
        | WaitingFor::TributeChoice { .. }
        | WaitingFor::MiracleReveal { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::LoopShortcut { .. }
        | WaitingFor::RespondToShortcut { .. }
        | WaitingFor::PrecastCopyShortcutOffer { .. }
        | WaitingFor::RespondToPrecastCopyShortcut { .. }
        | WaitingFor::UnlessPayment { .. }
        | WaitingFor::UnlessPaymentChooseCost { .. }
        | WaitingFor::WardDiscardChoice { .. }
        | WaitingFor::UnlessBlightChoice { .. }
        | WaitingFor::WardSacrificeChoice { .. }
        | WaitingFor::UnlessBounceChoice { .. }
        | WaitingFor::ChooseRingBearer { .. }
        | WaitingFor::ChooseRoomDoor { .. }
        | WaitingFor::ChooseDungeon { .. }
        | WaitingFor::ChooseDungeonRoom { .. }
        | WaitingFor::SpecializeColor { .. }
        | WaitingFor::PayCost { .. }
        | WaitingFor::ActivationCostOneOfChoice { .. }
        | WaitingFor::CostTypeChoice { .. }
        | WaitingFor::BlightChoice { .. }
        | WaitingFor::PayManaAbilityMana { .. }
        | WaitingFor::ManaAbilityManaPayment { .. }
        | WaitingFor::ChooseManaColor { .. }
        | WaitingFor::CollectEvidenceChoice { .. }
        | WaitingFor::HarmonizeTapChoice { .. }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::PopulateChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::AuctionBid { .. }
        | WaitingFor::VoteChoice { .. }
        | WaitingFor::SeparatePilesChooseOpponent { .. }
        | WaitingFor::SeparatePilesPartition { .. }
        | WaitingFor::SeparatePilesChoice { .. }
        | WaitingFor::SecretAgendaChoice { .. }
        | WaitingFor::CompanionReveal { .. }
        | WaitingFor::ChooseLegend { .. }
        | WaitingFor::CommanderZoneChoice { .. }
        | WaitingFor::BattleProtectorChoice { .. }
        | WaitingFor::SectorAssignment { .. }
        | WaitingFor::ProliferateChoice { .. }
        | WaitingFor::TimeTravelChoice { .. }
        | WaitingFor::ChooseObjectsSelection { .. }
        | WaitingFor::CategoryChoice { .. }
        | WaitingFor::EachPlayerCopyChosenSelection { .. }
        | WaitingFor::KeepWithinTotalPowerChoice { .. }
        | WaitingFor::KeepExactPermanentsChoice { .. }
        | WaitingFor::CopyRetarget { .. }
        | WaitingFor::AssignCombatDamage { .. }
        | WaitingFor::AssignBlockerDamage { .. }
        | WaitingFor::DistributeAmong { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. }
        | WaitingFor::PayAmountChoice { .. }
        | WaitingFor::RetargetChoice { .. }
        | WaitingFor::CombatTaxPayment { .. }
        | WaitingFor::PhyrexianPayment { .. } => return None,
    };
    if asking == ObjectId(0) || asking != entry.source_id {
        return None;
    }
    // CR 708.2 + CR 708.5: a face-down source is nameless, even to the player who may look at it.
    if matches!(&entry.kind, StackEntryKind::ActivatedAbility { .. }) {
        super::filter::name_value(&state.objects.get(&asking)?.name)?;
    }
    let source = stack_row_source(filtered, entry);
    // CR 400.7 + CR 113.7a: a successor cannot stand in for the original source.
    match &entry.kind {
        StackEntryKind::TriggeredAbility {
            source_name,
            ability,
            ..
        } => {
            // CR 708.2: a nameless attacker may since have turned face up.
            let context = ability.trigger_source.as_ref()?;
            if source_name.is_empty() || context.identity.reference.object_id != asking {
                return None;
            }
        }
        StackEntryKind::ActivatedAbility { ability, .. } => {
            if source.live?.incarnation != ability.announced_source_incarnation? {
                return None;
            }
        }
        StackEntryKind::Spell { .. } => {
            if !super::stack::resolving_spell_is_still_on_the_stack(filtered, asking) {
                return None;
            }
        }
        StackEntryKind::KeywordAction { .. } | StackEntryKind::CombatDamage { .. } => return None,
    }
    source.into_choice()
}

impl StackRowSource<'_> {
    fn into_choice(self) -> Option<ChoiceSourceView> {
        let name = self.name;
        if name.trim().is_empty()
            || name == super::visibility::HIDDEN_CARD_NAME
            || self
                .live
                .is_some_and(|obj| obj.name == super::visibility::HIDDEN_CARD_NAME)
        {
            return None;
        }
        let object_id = self.live.filter(|obj| obj.name == name).map(|obj| obj.id);
        Some(ChoiceSourceView { name, object_id })
    }
}

fn stack_row_source<'a>(state: &'a GameState, entry: &StackEntry) -> StackRowSource<'a> {
    let mut live = None;
    let live_art = |object| {
        (
            live_source_printing(object),
            live_source_printed_ref(object),
        )
    };
    let (name, printing, printed_ref) = match &entry.kind {
        StackEntryKind::TriggeredAbility {
            source_name,
            ability,
            ..
        } if !source_name.is_empty() => {
            // Printing and identity follow one selected read and only while it still
            // discloses the latched name. Never borrow from a newer incarnation.
            let (printing, printed_ref) = match ability.trigger_source.as_ref() {
                Some(context) => match context.source_read(state) {
                    TriggerSourceRead::ExactLive(object) => {
                        live = Some(object);
                        if object.name == *source_name {
                            live_art(object)
                        } else {
                            (DisplayOnly::default(), None)
                        }
                    }
                    TriggerSourceRead::Latched(context) if context.lki.name == *source_name => {
                        (context.printing.clone(), context.printed_ref.as_ref())
                    }
                    TriggerSourceRead::Latched(_) => (DisplayOnly::default(), None),
                },
                // Legacy/synthetic rows read the live source; a departed source without a context has no latched
                // printing or printed identity, so the row discloses neither.
                None => match state.objects.get(&entry.source_id) {
                    Some(object) => live_art(object),
                    None => (DisplayOnly::default(), None),
                },
            };
            (source_name.clone(), printing, printed_ref)
        }
        StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::Spell { .. }
        | StackEntryKind::KeywordAction { .. }
        | StackEntryKind::CombatDamage { .. } => match state.objects.get(&entry.source_id) {
            Some(object) => {
                live = Some(object);
                let (printing, printed_ref) = live_art(object);
                (object.name.clone(), printing, printed_ref)
            }
            None => ("Unknown".to_string(), DisplayOnly::default(), None),
        },
    };
    // Retained contexts may keep identity after their printing is concealed.
    let printed_ref = printed_ref.filter(|_| printing.get().is_some()).cloned();
    StackRowSource {
        live,
        name,
        printing,
        printed_ref,
    }
}

fn keyword_action_label(action: &KeywordAction) -> String {
    match action {
        KeywordAction::Equip { .. } => "Equip".to_string(),
        KeywordAction::Crew { .. } => "Crew".to_string(),
        KeywordAction::Saddle { .. } => "Saddle".to_string(),
        KeywordAction::Station { .. } => "Station".to_string(),
    }
}

/// CR 510.4: the two combat damage steps are distinct steps, so the label names
/// which one this object belongs to. Engine-owned, like every other stack label
/// — the client renders `kind_label` and derives nothing.
fn combat_damage_label(sub_step: CombatDamageSubStep) -> String {
    match sub_step {
        CombatDamageSubStep::FirstStrike => "Combat damage — first strike".to_string(),
        CombatDamageSubStep::Regular => "Combat damage".to_string(),
    }
}

/// CR 115.9b + CR 400.7 + CR 608.2b: each declared target of a stack entry,
/// paired with whether its positional announcement pin still names the live
/// object. For an object target, this uses the same announcement-pin check as
/// `stack_entry_counted_targets`. A player target is always marked current here,
/// while that function also drops a player who left the game. Neither is a
/// resolution-legality check. Equip's chosen creature carries its pin on the
/// keyword-action payload; Crew, Saddle and Station declare no target. An
/// ordinary entry that declared no target falls back to the referents it holds,
/// checking each against the keyed pins on the node that holds it. Shared by
/// `stack_entry_targets` and the stack grouping key so the two surfaces cannot
/// disagree on target currency.
pub(crate) fn stack_entry_target_currency(
    state: &GameState,
    entry: &StackEntry,
) -> Vec<(TargetRef, bool)> {
    let declared = match &entry.kind {
        StackEntryKind::KeywordAction { action } => action.declared_target_entries(),
        StackEntryKind::Spell { .. }
        | StackEntryKind::ActivatedAbility { .. }
        | StackEntryKind::TriggeredAbility { .. }
        | StackEntryKind::CombatDamage { .. } => {
            let Some(ability) = effective_stack_ability(state, entry).ability else {
                return Vec::new();
            };
            let declared = declared_target_entries_in_chain(ability);
            if declared.is_empty() {
                return map_targets_in_chain(ability, |node, target| {
                    let current = match target {
                        TargetRef::Object(id) => {
                            keyed_target_pin_is_current(&node.target_incarnations, *id, state)
                        }
                        TargetRef::Player(_) => true,
                    };
                    (target.clone(), current)
                });
            }
            declared
        }
    };
    declared
        .into_iter()
        .map(|entry| {
            // CR 400.7 + CR 608.2b: a target whose announced incarnation is no
            // longer the live object names a new object; player and unpinned
            // targets are current.
            let current = entry.pin.is_none_or(|pin| pin.is_current(state));
            (entry.target, current)
        })
        .collect()
}

fn stack_entry_targets(state: &GameState, entry: &StackEntry) -> Vec<StackTargetDisplay> {
    stack_entry_target_currency(state, entry)
        .into_iter()
        .map(|(target, current)| StackTargetDisplay {
            label: target_label(state, &target),
            target,
            current,
        })
        .collect()
}

fn target_label(state: &GameState, target: &TargetRef) -> String {
    match target {
        TargetRef::Object(object_id) => state
            .objects
            .get(object_id)
            .map(|obj| obj.name.clone())
            .unwrap_or_else(|| format!("Object {}", object_id.0)),
        TargetRef::Player(player_id) => player_label(state, *player_id),
    }
}

fn player_label(state: &GameState, player: PlayerId) -> String {
    state
        .log_player_names
        .get(player.0 as usize)
        .filter(|name| !name.is_empty())
        .cloned()
        .unwrap_or_else(|| format!("Player {}", player.0))
}

fn stack_paid_facts(snapshot: Option<&StackPaidSnapshot>) -> Vec<StackPaidFactView> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    let mut facts = Vec::new();
    if let Some(value) = snapshot.x_value {
        facts.push(StackPaidFactView::XValue { value });
    }
    if snapshot.actual_mana_spent > 0 {
        facts.push(StackPaidFactView::ManaSpent {
            amount: snapshot.actual_mana_spent,
        });
    }
    if snapshot.distinct_colors_spent > 0 {
        facts.push(StackPaidFactView::ColorsSpent {
            distinct: snapshot.distinct_colors_spent,
        });
    }
    if snapshot.kickers_paid > 0 {
        facts.push(StackPaidFactView::Kicked {
            count: snapshot.kickers_paid,
        });
    }
    if snapshot.additional_cost_paid {
        facts.push(StackPaidFactView::AdditionalCostPaid);
    }
    if snapshot.casting_variant != CastingVariant::Normal {
        facts.push(StackPaidFactView::CastVariant {
            variant: format!("{:?}", snapshot.casting_variant),
        });
    }
    if snapshot.convoked_creatures > 0 {
        facts.push(StackPaidFactView::Convoked {
            count: snapshot.convoked_creatures,
        });
    }
    facts
}

fn stack_trigger_context(state: &GameState, entry: &StackEntry) -> Vec<TriggerContextDisplay> {
    let mut events: Vec<&GameEvent> = state
        .stack_trigger_event_batches
        .get(&entry.id)
        .map(|batch| batch.iter().collect())
        .unwrap_or_default();
    if events.is_empty() {
        if let StackEntryKind::TriggeredAbility {
            trigger_event: Some(event),
            ..
        } = &entry.kind
        {
            events.push(event);
        }
    }
    events
        .into_iter()
        .filter_map(|event| trigger_event_display(state, event))
        .collect()
}

fn trigger_event_display(state: &GameState, event: &GameEvent) -> Option<TriggerContextDisplay> {
    trigger_event_display_with_record(state, event, event)
}

fn trigger_event_display_with_record(
    state: &GameState,
    event: &GameEvent,
    recorded: &GameEvent,
) -> Option<TriggerContextDisplay> {
    // CR 400.7: a later object at the same storage ID did not cause this event.
    let current_object = |id| {
        super::targeting::event_recorded_pin(event, id)
            .filter(|pin| pin.is_current(state))
            .map(|pin| pin.object_id)
    };
    let visible_name = |id| match trigger_card_view(&state.objects.get(&id)?.name) {
        TriggerCardView::Named(name) => Some(name),
        TriggerCardView::Hidden | TriggerCardView::Unknown => None,
    };
    match event {
        GameEvent::LibraryPileDisclosed(_) | GameEvent::HiddenSearchViewed { .. } => None,
        // CR 120.1: identify the source and recipient using only viewer-visible labels.
        GameEvent::DamageDealt {
            source_id,
            target,
            amount,
            is_combat,
            ..
        } => {
            let source = current_object(*source_id);
            let (recipient, player) = match target {
                TargetRef::Player(player) => (DamageRecipientView::Player, Some(*player)),
                TargetRef::Object(id)
                    if super::targeting::event_target_incarnation_for_state(state, event, *id)
                        .is_some_and(|pin| pin.is_current(state)) =>
                {
                    (DamageRecipientView::Object(visible_name(*id)), None)
                }
                TargetRef::Object(_) => (DamageRecipientView::Object(None), None),
            };
            Some(TriggerContextDisplay {
                event: TriggerContextEvent::DamageDealt {
                    source: source.and_then(visible_name),
                    recipient,
                    amount: *amount,
                    kind: DamageKind::from_combat(*is_combat),
                },
                object_id: source,
                player,
            })
        }
        GameEvent::ZoneChanged {
            object_id,
            record,
            from,
            to,
        } => {
            let object_id = current_object(*object_id);
            Some(TriggerContextDisplay {
                event: TriggerContextEvent::ZoneChanged {
                    card: visible_zone_change_card(state, object_id, *from, *to),
                    from: *from,
                    to: *to,
                },
                object_id,
                player: Some(record.arrival.controller),
            })
        }
        // CR 701.17a: an action-worded mill trigger's event slot holds only
        // `Milled`, which always moves a card from the library.
        // CR 400.7: the destination alone cannot prove that the card
        // currently there is the same one that was milled.
        GameEvent::Milled { player_id, to, .. } => Some(TriggerContextDisplay {
            event: TriggerContextEvent::Milled { to: *to },
            object_id: None,
            player: Some(*player_id),
        }),
        GameEvent::CardsRevealed {
            player,
            card_ids,
            card_names,
            ..
        } => {
            // The viewer filter retains public names but strips hidden library IDs.
            let cards = match card_names.as_slice() {
                [] => return None,
                [name] if !name.trim().is_empty() => RevealedCardsView::Named(name.clone()),
                names => RevealedCardsView::Count(names.len()),
            };
            // CR 400.7: the viewer filter strips occurrence stamps. Check only
            // the first visible ID against the original stamps, by ID because
            // earlier cards may have been redacted. Legacy events have none.
            let GameEvent::CardsRevealed { occurrences, .. } = recorded else {
                return None;
            };
            let object_id = card_ids.first().copied().filter(|id| {
                occurrences.is_empty()
                    || occurrences
                        .iter()
                        .any(|pin| pin.object_id == *id && pin.is_current(state))
            });
            Some(TriggerContextDisplay {
                event: TriggerContextEvent::CardsRevealed { cards },
                object_id,
                player: Some(*player),
            })
        }
        GameEvent::SpellCast {
            object_id,
            controller,
            ..
        } => {
            let object_id = current_object(*object_id);
            Some(TriggerContextDisplay {
                event: TriggerContextEvent::SpellCast {
                    spell: object_id.and_then(visible_name),
                },
                object_id,
                player: Some(*controller),
            })
        }
        GameEvent::AbilityActivated {
            player_id,
            source_id,
            stack_entry,
            ..
        } => {
            // CR 602.2a + CR 400.7: only this activation's announcement
            // identifies the source before payment. A mana ability or a
            // departed stack entry offers no such proof here.
            let source = stack_entry.and_then(|id| {
                let entry = state.stack.iter().find(|entry| entry.id == id)?;
                let StackEntryKind::ActivatedAbility { ability, .. } = &entry.kind else {
                    return None;
                };
                let pin = crate::types::identifiers::ObjectIncarnationRef {
                    object_id: ability.source_id,
                    incarnation: ability.announced_source_incarnation?,
                };
                (pin.object_id == *source_id && pin.is_current(state)).then_some(*source_id)
            });
            Some(TriggerContextDisplay {
                event: TriggerContextEvent::AbilityActivated {
                    source: source.and_then(visible_name),
                },
                object_id: source,
                player: Some(*player_id),
            })
        }
        // CR 400.7: keep the display generic. The source pin identifies the original permanent, but the event stores no controller.
        GameEvent::VehicleCrewed {
            vehicle_id: id,
            creatures,
            ..
        }
        | GameEvent::Saddled {
            mount_id: id,
            creatures,
            ..
        } => {
            let subject = match id {
                Some(_) => PaymentSubjectView::Permanent,
                None => PaymentSubjectView::CostOnly,
            };
            let creatures = creatures.len();
            let event = if matches!(event, GameEvent::VehicleCrewed { .. }) {
                TriggerContextEvent::VehicleCrewed { creatures, subject }
            } else {
                TriggerContextEvent::Saddled { creatures, subject }
            };
            Some(TriggerContextDisplay {
                event,
                object_id: None,
                player: None,
            })
        }
        _ => None,
    }
}

fn trigger_card_view(name: &str) -> TriggerCardView {
    match name {
        super::visibility::HIDDEN_CARD_NAME => TriggerCardView::Hidden,
        name if name.trim().is_empty() => TriggerCardView::Unknown,
        name => TriggerCardView::Named(name.to_owned()),
    }
}

fn visible_zone_change_card(
    state: &GameState,
    object_id: Option<ObjectId>,
    from: Option<Zone>,
    to: Zone,
) -> TriggerCardView {
    if let Some(obj) = object_id.and_then(|id| state.objects.get(&id)) {
        return trigger_card_view(&obj.name);
    }
    if matches!(from, Some(Zone::Hand | Zone::Library)) || matches!(to, Zone::Hand | Zone::Library)
    {
        TriggerCardView::Hidden
    } else {
        TriggerCardView::Unknown
    }
}

pub(crate) fn zone_label(zone: Option<Zone>) -> &'static str {
    match zone {
        Some(Zone::Battlefield) => "battlefield",
        Some(Zone::Hand) => "hand",
        Some(Zone::Library) => "library",
        Some(Zone::Graveyard) => "graveyard",
        Some(Zone::Exile) => "exile",
        Some(Zone::Stack) => "stack",
        Some(Zone::Command) => "command",
        None => "nowhere",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_segments_require_one_exact_match_and_reproduce_unicode() {
        let text = "Épreuve 🂠. You may shuffle.\nDraw a card.";
        let segments = ChoiceRulesText::locate(text, "You may shuffle.").unwrap();
        assert_eq!(segments.before, "Épreuve 🂠. ");
        assert_eq!(segments.after, "\nDraw a card.");
        assert_eq!(
            format!(
                "{}{}{}",
                segments.before, segments.highlighted, segments.after
            ),
            text
        );
        for fragment in ["", "you may shuffle.", "~", "a"] {
            assert!(ChoiceRulesText::locate(text, fragment).is_none());
        }
        assert!(ChoiceRulesText::locate("aaa", "aa").is_none());
    }

    use crate::game::combat::CombatState;
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::game::triggers::{PendingTrigger, PendingTriggerContext};
    use crate::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
    use crate::game::zones::create_object;
    use crate::types::ability::{
        DelayedTriggerCondition, DelayedTriggerKind, Duration, Effect, EffectKind, ModalChoice,
        ResolvedAbility, RestrictionExpiry, StaticCondition, TargetFilter, TargetRef,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_printing::CardPrinting;
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        CastPaymentMode, CommanderDamageEntry, DelayedTrigger, DistributionScope, DistributionUnit,
        PendingCast, StackEntry, StackEntryKind, StackPaidSnapshot, TargetEffectDetail,
        TargetSelectionProgress, TargetSelectionSlot, TriggerOrderGroup, WaitingFor,
        ZoneChangeRecord,
    };
    use crate::types::identifiers::{
        CardId, DelayedTriggerInstanceId, DelayedTriggerOrigin, DelayedTriggerToken, TriggerFiring,
    };
    use crate::types::mana::{ManaCost, ManaType, ManaUnit};
    use crate::types::phase::Phase;
    use crate::types::statics::ActivationExemption;
    use crate::types::zones::Zone;
    use std::collections::HashMap;

    fn emblem_printing(collector: &str) -> SharedPrinting {
        SharedPrinting::new(CardPrinting::owner("owner", collector))
    }

    /// A synthetic emblem row fixture. No printed emblem carries an activated ability or empty
    /// ability lists; the nearest printed emblem shape is Daretti, Scrap Savant's [−10] emblem
    /// (MTGJSON, checked 2026-11-01: "You get an emblem with \"Whenever an artifact is put into
    /// your graveyard from the battlefield, return that card to the battlefield at the beginning
    /// of the next end step.\""), whose emblem is triggered. These tests exercise only a stack
    /// row's source authority — the display-only printing captured from the creator — so the
    /// fixture grants an empty emblem and names its source "Creator" rather than impersonating a
    /// printed card.
    fn emblem_row_fixture() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(42);
        let id = crate::game::effects::create_emblem::grant_emblem(
            &mut state,
            PlayerId(0),
            vec![],
            vec![],
            vec![],
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.emblem_source = Some(crate::game::game_object::EmblemSource {
            name: "Creator".into(),
            printed_ref: None,
            printing: DisplayOnly::new(Some(emblem_printing("A"))),
        });
        (state, id)
    }

    fn emblem_trigger_row(
        id: ObjectId,
        name: &str,
        context: Option<crate::types::game_state::TriggerSourceContext>,
    ) -> StackEntry {
        let mut ability = ResolvedAbility::new(Effect::NoOp, vec![], id, PlayerId(0));
        ability.trigger_source = context;
        StackEntry {
            id: ObjectId(900),
            source_id: id,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: id,
                ability: Box::new(ability),
                source_name: name.into(),
                condition: None,
                trigger_event: None,
                description: None,
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        }
    }

    fn owner_identity_fixture() -> (GameState, ObjectId, PrintedCardRef) {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Twin".into(),
            Zone::Battlefield,
        );
        let identity = PrintedCardRef {
            oracle_id: "oracle-b".into(),
            face_name: "Twin".into(),
        };
        let object = state.objects.get_mut(&id).unwrap();
        object.printed_ref = Some(identity.clone());
        object.printing = DisplayOnly::new(Some(emblem_printing("B")));
        (state, id, identity)
    }

    #[test]
    fn stack_owner_identity_follows_latched_read_and_requires_disclosed_printing() {
        let (state, id, identity) = owner_identity_fixture();
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        assert_eq!(context.printed_ref.as_ref(), Some(&identity));
        assert!(matches!(
            context.source_read(&state),
            TriggerSourceRead::ExactLive(_)
        ));
        let entry = emblem_trigger_row(id, "Twin", Some(context.clone()));
        assert_eq!(
            stack_entry_detail(&state, &entry).printed_ref,
            Some(identity.clone())
        );
        for stale in ["departed", "incarnation", "zone"] {
            let mut changed = state.clone();
            if stale == "departed" {
                changed.objects.remove(&id);
                changed.battlefield.retain(|object_id| *object_id != id);
            } else {
                let object = changed.objects.get_mut(&id).unwrap();
                if stale == "incarnation" {
                    object.incarnation += 1;
                } else {
                    object.zone = Zone::Exile;
                }
                object.printed_ref.as_mut().unwrap().oracle_id = "stale-live-a".into();
                object.printing = DisplayOnly::new(Some(emblem_printing("A")));
            }
            assert!(
                matches!(context.source_read(&changed), TriggerSourceRead::Latched(_)),
                "{stale}"
            );
            let row = stack_entry_detail(&changed, &entry);
            assert_eq!(row.printing.get(), &Some(emblem_printing("B")), "{stale}");
            assert_eq!(
                row.printed_ref,
                Some(identity.clone()),
                "latched identity survives {stale}"
            );
            for absent in ["name", "printing", "identity"] {
                let mut retained = context.clone();
                match absent {
                    "name" => retained.lki.name = "Changed".into(),
                    "printing" => retained.printing = DisplayOnly::default(),
                    "identity" => retained.printed_ref = None,
                    _ => unreachable!(),
                }
                assert!(matches!(
                    retained.source_read(&changed),
                    TriggerSourceRead::Latched(_)
                ));
                let row =
                    stack_entry_detail(&changed, &emblem_trigger_row(id, "Twin", Some(retained)));
                assert!(
                    row.printed_ref.is_none(),
                    "latched {absent} must not disclose identity"
                );
                assert_eq!(row.printing.get().is_some(), absent == "identity");
            }
        }
    }

    #[test]
    fn stack_owner_identity_live_emblem_and_lki_cache_authorities() {
        let (mut state, id, identity) = owner_identity_fixture();
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        for name in ["Twin", ""] {
            for retained in [None, Some(context.clone())] {
                let entry = emblem_trigger_row(id, name, retained);
                assert_eq!(
                    stack_entry_detail(&state, &entry).printed_ref,
                    Some(identity.clone())
                );
                let mut concealed = state.clone();
                concealed.objects.get_mut(&id).unwrap().printing = DisplayOnly::default();
                assert!(stack_entry_detail(&concealed, &entry).printed_ref.is_none());
            }
        }
        state
            .lki_cache
            .insert(id, state.objects[&id].snapshot_public_characteristics());
        state.objects.remove(&id);
        let cached = stack_entry_detail(&state, &emblem_trigger_row(id, "Twin", None));
        assert!(
            cached.printing.get().is_none(),
            "a context-free departed row carries no printing"
        );
        assert!(
            cached.printed_ref.is_none(),
            "LKI-only rows cannot synthesize identity"
        );
        let empty = stack_entry_detail(&state, &emblem_trigger_row(id, "", None));
        assert!(empty.printing.get().is_none());
        assert!(empty.printed_ref.is_none());

        let (mut emblems, emblem) = emblem_row_fixture();
        emblems
            .objects
            .get_mut(&emblem)
            .unwrap()
            .emblem_source
            .as_mut()
            .unwrap()
            .printed_ref = Some(identity.clone());
        let entry = emblem_trigger_row(emblem, "", None);
        let row = stack_entry_detail(&emblems, &entry);
        assert_eq!(row.printed_ref, Some(identity.clone()));
        assert_eq!(row.printing.get(), &Some(emblem_printing("A")));
        let object = emblems.objects.get_mut(&emblem).unwrap();
        object.printed_ref = Some(PrintedCardRef {
            oracle_id: "own".into(),
            face_name: "Emblem".into(),
        });
        object.printing = DisplayOnly::new(Some(emblem_printing("B")));
        assert_eq!(
            stack_entry_detail(&emblems, &entry).printed_ref,
            emblems.objects[&emblem].printed_ref
        );
        emblems.objects.get_mut(&emblem).unwrap().printed_ref = None;
        emblems
            .objects
            .get_mut(&emblem)
            .unwrap()
            .emblem_source
            .as_mut()
            .unwrap()
            .printed_ref = None;
        let row = stack_entry_detail(&emblems, &entry);
        assert!(row.printing.get().is_some());
        assert!(
            row.printed_ref.is_none(),
            "optional emblem identity is never synthesized"
        );
    }

    #[test]
    fn stack_owner_identity_viewer_filtering_and_wire_contract() {
        let (mut state, id, identity) = owner_identity_fixture();
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        state
            .stack
            .push_back(emblem_trigger_row(id, "Twin", Some(context)));
        for viewer in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
            let row = &wire["derived"]["stack_entry_details"]["900"];
            assert_eq!(row["printed_ref"], serde_json::to_value(&identity).unwrap());
            assert_eq!(
                row["printing"],
                serde_json::to_value(emblem_printing("B")).unwrap()
            );
        }
        // A hidden live source still reaches ExactLive; its retained identity must not leak.
        let id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Twin".into(),
            Zone::Hand,
        );
        let hidden = state.objects.get_mut(&id).unwrap();
        hidden.printed_ref = Some(identity.clone());
        hidden.printing = DisplayOnly::new(Some(emblem_printing("B")));
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        state.stack[0] = emblem_trigger_row(id, "Twin", Some(context));
        let owner_wire =
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0)))).unwrap();
        assert_eq!(
            owner_wire["derived"]["stack_entry_details"]["900"]["printed_ref"],
            serde_json::to_value(&identity).unwrap()
        );
        for viewer in [Some(PlayerId(1)), None] {
            let filtered = match viewer {
                Some(viewer) => crate::game::visibility::filter_state_for_viewer(&state, viewer),
                None => crate::game::visibility::filter_state_for_unseated_viewer(&state),
            };
            let StackEntryKind::TriggeredAbility { ability, .. } = &filtered.stack[0].kind else {
                unreachable!()
            };
            assert!(matches!(
                ability
                    .trigger_source
                    .as_ref()
                    .unwrap()
                    .source_read(&filtered),
                TriggerSourceRead::ExactLive(_)
            ));
            assert_ne!(filtered.objects[&id].name, state.objects[&id].name);
            assert!(filtered.objects[&id].printing.get().is_none());
            let wire =
                serde_json::to_value(ClientGameStateRef::wrap_filtered(&state, &filtered, viewer))
                    .unwrap();
            let row = &wire["derived"]["stack_entry_details"]["900"];
            assert!(row.get("printing").is_none());
            assert!(
                row.get("printed_ref").is_none(),
                "hidden ExactLive identity must be omitted"
            );
            let legacy: StackEntryDisplay = serde_json::from_value(row.clone()).unwrap();
            assert!(legacy.printed_ref.is_none());
        }
    }

    #[test]
    fn emblem_stack_owner_printing_trigger_authority_matrix() {
        let (mut state, id) = emblem_row_fixture();
        // Synthetic contradictory own printing: creator metadata remains the authority.
        state.objects.get_mut(&id).unwrap().printing = DisplayOnly::new(Some(emblem_printing("B")));
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        for name in ["Emblem", ""] {
            for context in [None, Some(context.clone())] {
                let entry = emblem_trigger_row(id, name, context);
                assert_eq!(stack_entry_detail(&state, &entry).source_name, "Emblem");
                assert_eq!(
                    stack_entry_detail(&state, &entry).printing.get(),
                    &Some(emblem_printing("A")),
                    "live emblem reads captured printing for latch {name:?}"
                );
                for metadata in [
                    Some(crate::game::game_object::EmblemSource {
                        name: "Creator".into(),
                        printed_ref: None,
                        printing: DisplayOnly::default(),
                    }),
                    None,
                ] {
                    let mut absent = state.clone();
                    absent.objects.get_mut(&id).unwrap().emblem_source = metadata;
                    assert!(
                        stack_entry_detail(&absent, &entry).printing.get().is_none(),
                        "explicit missing provenance must not recover own B"
                    );
                }
            }
        }
        // A synthetic emblem with its own printed identity stays on the ordinary image route.
        let mut printed = state.clone();
        printed.objects.get_mut(&id).unwrap().printed_ref =
            Some(crate::types::card::PrintedCardRef {
                oracle_id: "ordinary-oracle".into(),
                face_name: "Emblem".into(),
            });
        for context in [None, Some(context.clone())] {
            let entry = emblem_trigger_row(id, "Emblem", context);
            assert_eq!(
                stack_entry_detail(&printed, &entry).printing.get(),
                &Some(emblem_printing("B")),
                "own printed identity precedes emblem provenance"
            );
        }
        let mismatch = emblem_trigger_row(id, "Different source", Some(context));
        assert!(stack_entry_detail(&state, &mismatch)
            .printing
            .get()
            .is_none());
        let nameless = state.objects.get_mut(&id).unwrap();
        nameless.name.clear();
        nameless.is_emblem = false;
        assert!(
            stack_entry_detail(&state, &emblem_trigger_row(id, "", None))
                .printing
                .get()
                .is_none()
        );
    }

    #[test]
    fn emblem_stack_owner_printing_stale_zone_and_departure_fail_closed() {
        let (state, id) = emblem_row_fixture();
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        let entry = emblem_trigger_row(id, "Emblem", Some(context.clone()));
        assert_eq!(
            stack_entry_detail(&state, &entry).printing.get(),
            &Some(emblem_printing("A"))
        );
        let mut moved = state.clone();
        moved.objects.get_mut(&id).unwrap().zone = Zone::Exile;
        moved
            .objects
            .get_mut(&id)
            .unwrap()
            .emblem_source
            .as_mut()
            .unwrap()
            .printing = DisplayOnly::new(Some(emblem_printing("B")));
        assert!(matches!(
            context.source_read(&moved),
            crate::types::game_state::TriggerSourceRead::Latched(_)
        ));
        assert!(
            stack_entry_detail(&moved, &entry).printing.get().is_none(),
            "stale expected zone must not select same-ID live creator B"
        );
        let mut reincarnated = state.clone();
        let replacement = reincarnated.objects.get_mut(&id).unwrap();
        replacement.incarnation += 1;
        replacement.emblem_source.as_mut().unwrap().printing =
            DisplayOnly::new(Some(emblem_printing("B")));
        assert!(matches!(
            context.source_read(&reincarnated),
            crate::types::game_state::TriggerSourceRead::Latched(_)
        ));
        assert!(
            stack_entry_detail(&reincarnated, &entry)
                .printing
                .get()
                .is_none(),
            "stale incarnation must not select same-ID live creator B"
        );
        // Synthetic removal: this pins the LKI boundary, not multiplayer elimination.
        let mut gone = state.clone();
        gone.lki_cache
            .insert(id, state.objects[&id].snapshot_public_characteristics());
        gone.objects.remove(&id);
        for entry in [entry, emblem_trigger_row(id, "Emblem", None)] {
            let row = stack_entry_detail(&gone, &entry);
            assert_eq!(row.source_name, "Emblem");
            assert!(
                row.printing.get().is_none(),
                "emblem LKI has no creator provenance"
            );
        }
        let row = stack_entry_detail(&gone, &emblem_trigger_row(id, "", Some(context)));
        assert_eq!(row.source_name, "Unknown");
        assert!(row.printing.get().is_none());
    }

    #[test]
    fn emblem_stack_owner_printing_other_kinds_and_ordinary_authority() {
        let (mut state, id) = emblem_row_fixture();
        let ability = Box::new(ResolvedAbility::new(Effect::NoOp, vec![], id, PlayerId(0)));
        let kinds = [
            StackEntryKind::ActivatedAbility {
                source_id: id,
                ability: ability.clone(),
            },
            StackEntryKind::Spell {
                card_id: CardId(0),
                ability: Some(ability),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
            StackEntryKind::Spell {
                card_id: CardId(0),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
            StackEntryKind::KeywordAction {
                action: KeywordAction::equip(&state.objects[&id], &state.objects[&id]),
            },
            StackEntryKind::CombatDamage {
                sub_step: CombatDamageSubStep::Regular,
                assignments: vec![],
            },
        ];
        // Non-ability emblem kinds are synthetic branch boundaries, not playable emblems.
        for kind in kinds {
            let entry = StackEntry {
                id: ObjectId(900),
                source_id: id,
                controller: PlayerId(0),
                kind,
            };
            assert_eq!(
                stack_entry_detail(&state, &entry).printing.get(),
                &Some(emblem_printing("A"))
            );
            let mut ordinary = state.clone();
            ordinary.objects.get_mut(&id).unwrap().is_emblem = false;
            ordinary.objects.get_mut(&id).unwrap().printing =
                DisplayOnly::new(Some(emblem_printing("B")));
            assert_eq!(
                stack_entry_detail(&ordinary, &entry).printing.get(),
                &Some(emblem_printing("B"))
            );
            ordinary.objects.get_mut(&id).unwrap().printing = DisplayOnly::default();
            assert!(
                stack_entry_detail(&ordinary, &entry)
                    .printing
                    .get()
                    .is_none(),
                "live absence discloses no printing"
            );
            ordinary.objects.remove(&id);
            let row = stack_entry_detail(&ordinary, &entry);
            assert_eq!(row.source_name, "Unknown");
            assert!(row.printing.get().is_none());
        }
        state.objects.get_mut(&id).unwrap().is_emblem = false;
        state.objects.get_mut(&id).unwrap().printing = DisplayOnly::new(Some(emblem_printing("B")));
        let context =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&id]);
        let entry = emblem_trigger_row(id, "Emblem", Some(context));
        assert_eq!(
            stack_entry_detail(&state, &entry).printing.get(),
            &Some(emblem_printing("B"))
        );
        state.objects.get_mut(&id).unwrap().printing = DisplayOnly::default();
        assert!(stack_entry_detail(&state, &entry).printing.get().is_none());
    }

    #[test]
    fn emblem_stack_owner_printing_is_display_only() {
        use crate::types::display_only::rules_projection;
        use std::hash::{Hash, Hasher};
        let (mut state, id) = emblem_row_fixture();
        state
            .stack
            .push_back(emblem_trigger_row(id, "Emblem", None));
        let original = state.clone();
        let baseline = rules_projection(&state).unwrap();
        let mut projected = Vec::new();
        let mut hashes = Vec::new();
        for pair in [Some(emblem_printing("A")), Some(emblem_printing("B")), None] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .emblem_source
                .as_mut()
                .unwrap()
                .printing = DisplayOnly::new(pair.clone());
            let before = serde_json::to_value(&state).unwrap();
            let envelope =
                serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0)))).unwrap();
            let row = stack_entry_detail(&state, &state.stack[0]);
            assert_eq!(row.printing.get(), &pair);
            assert_eq!(row.source_name, "Emblem");
            assert_eq!(state, original);
            assert_eq!(rules_projection(&state).unwrap(), baseline);
            assert_eq!(
                serde_json::to_value(&state).unwrap(),
                before,
                "derivation cannot mutate authority"
            );
            assert_eq!(format!("{:?}", row.printing), "DisplayOnly(..)");
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            row.printing.hash(&mut hash);
            hashes.push(hash.finish());
            projected.push(envelope);
        }
        assert_eq!(hashes[0], hashes[1]);
        assert_eq!(hashes[1], hashes[2]);
        for value in &projected[1..] {
            assert_eq!(
                value["derived"]["waiting_for_identity"],
                projected[0]["derived"]["waiting_for_identity"]
            );
            assert_eq!(
                value["derived"]["state_revision"],
                projected[0]["derived"]["state_revision"]
            );
        }
        assert_ne!(
            projected[0]["derived"]["stack_entry_details"],
            projected[1]["derived"]["stack_entry_details"]
        );
        assert_ne!(
            projected[1]["derived"]["stack_entry_details"],
            projected[2]["derived"]["stack_entry_details"]
        );
    }

    #[test]
    fn prompt_fence_is_optional_in_base_and_authoritative_on_filtered_delivery() {
        let mut state = GameState::new_two_player(0);
        state.state_revision = 17;
        for base in [
            DerivedViews::default(),
            derive_views(&state, Some(PlayerId(0))),
        ] {
            let wire = serde_json::to_value(base).unwrap();
            assert!(wire.get("waiting_for_identity").is_none());
            assert!(wire.get("state_revision").is_none());
        }
        let legacy: DerivedViews = serde_json::from_str("{}").unwrap();
        assert!(legacy.waiting_for_identity.is_none());
        assert!(legacy.state_revision.is_none());
        for viewer in [Some(PlayerId(0)), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
            assert_eq!(wire["derived"]["state_revision"], 17);
            assert_eq!(
                wire["derived"]["waiting_for_identity"],
                "ae290362dc64d95b65ecb96ab3bd73cb33c820ddf926c06d687a9631c217bd1d"
            );
        }
    }

    /// The priority-window identity is optional in base views, published only on
    /// filtered delivery, only at ordinary Priority, and identical for every viewer.
    #[test]
    fn priority_window_identity_is_filtered_only_priority_only_and_viewer_independent() {
        let mut state = GameState::new_two_player(0);
        assert_eq!(
            state.waiting_for,
            WaitingFor::Priority {
                player: PlayerId(0)
            }
        );
        for base in [
            DerivedViews::default(),
            derive_views(&state, Some(PlayerId(0))),
        ] {
            let wire = serde_json::to_value(base).unwrap();
            assert!(wire.get("priority_window_identity").is_none());
        }
        let legacy: DerivedViews = serde_json::from_str("{}").unwrap();
        assert!(legacy.priority_window_identity.is_none());

        // The first Priority window of a game publishes Some(0), not an omission.
        for viewer in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
            assert_eq!(wire["derived"]["priority_window_identity"], 0);
        }

        state.priority_windows_opened = 5;
        for viewer in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
            assert_eq!(wire["derived"]["priority_window_identity"], 5, "{viewer:?}");
        }

        // Not at ordinary Priority: omitted (reach guard: the counter is still non-zero).
        state.waiting_for = WaitingFor::GameOver { winner: None };
        assert_eq!(state.priority_windows_opened, 5);
        for viewer in [Some(PlayerId(0)), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
            assert!(wire["derived"].get("priority_window_identity").is_none());
        }
    }

    /// CR 108.3 + CR 400.7: the player a zone-change trigger shows is the
    /// identity the move installed, not the one the card had when it left.
    #[test]
    fn a_zone_change_trigger_display_names_the_installed_controller() {
        let mut state = GameState::new(crate::types::format::FormatConfig::dandan(), 2, 42);
        let card = crate::game::zones::create_object(
            &mut state,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "Pile Card".to_string(),
            Zone::Library,
        );
        let record =
            state.objects[&card].snapshot_for_zone_change(card, Some(Zone::Library), Zone::Hand);
        let record = crate::game::zones::resolve_and_apply_zone_change(
            &mut state,
            card,
            Zone::Library,
            Zone::Hand,
            PlayerId(0),
            Some(PlayerId(1)),
            record,
        )
        .expect("the rebinding move applies")
        .zone_change_record;
        assert_eq!(
            (record.owner, record.controller),
            (PlayerId(0), PlayerId(0)),
            "reach: the departure snapshot is the pile's"
        );
        let display = trigger_event_display(
            &state,
            &GameEvent::ZoneChanged {
                object_id: card,
                from: Some(Zone::Library),
                to: Zone::Hand,
                record: Box::new(record),
            },
        )
        .expect("a zone change has a display");
        assert_eq!(display.player, Some(PlayerId(1)));
    }

    /// CR 701.17a: after the mill re-key, a `TriggerMode::Milled*` trigger's
    /// event slot holds only `Milled`, so `trigger_event_display` must answer for
    /// it or the stack tooltip disappears (`trigger_event_display` ends in
    /// `_ => None`, which the compiler never asks about).
    #[test]
    fn mill_context_preserves_only_the_player_and_destination() {
        let mut state = GameState::new_two_player(42);
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Milled Card".to_string(),
            Zone::Graveyard,
        );

        for to in [Zone::Graveyard, Zone::Exile] {
            let display = trigger_event_display(
                &state,
                &GameEvent::Milled {
                    player_id: P1,
                    object_id: card,
                    to,
                },
            )
            .expect("a mill trigger's context must render");
            assert_eq!(display.object_id, None);
            assert_eq!(display.player, Some(P1));
            assert_eq!(display.event, TriggerContextEvent::Milled { to });
            assert_eq!(
                serde_json::to_value(display).unwrap(),
                serde_json::json!({
                    "event": {"type":"Milled","data":{"to":to}}, "player":P1
                })
            );
        }

        // Live control: the zone-change surface this arm inherits from still
        // renders, and an explicit abstain still abstains — so a blanket `Some`
        // cannot pass this row.
        assert!(trigger_event_display(
            &state,
            &GameEvent::ZoneChanged {
                object_id: card,
                from: Some(Zone::Library),
                to: Zone::Graveyard,
                record: Box::new(ZoneChangeRecord::test_minimal(
                    card,
                    Some(Zone::Library),
                    Zone::Graveyard,
                )),
            },
        )
        .is_some());
        assert!(trigger_event_display(
            &state,
            &GameEvent::HiddenSearchViewed {
                searcher: PlayerId(1),
                cards: Vec::new(),
                audience: Vec::new(),
            },
        )
        .is_none());
    }

    fn setup_commander_game(num_players: u8) -> GameState {
        let mut state = GameState::new(FormatConfig::commander(), num_players, 42);
        for player_idx in 0..num_players {
            for i in 0..5 {
                create_object(
                    &mut state,
                    CardId((player_idx as u64) * 100 + i as u64),
                    PlayerId(player_idx),
                    format!("Card {} P{}", i, player_idx),
                    Zone::Library,
                );
            }
        }
        state
    }

    /// CR 309.4b-c: the HUD badge reads the room's name and printed effect off
    /// this projection, because `dungeon_progress` carries only a room index
    /// and the client has no copy of the dungeon definitions.
    #[test]
    fn dungeon_rooms_names_the_room_the_marker_is_on() {
        use crate::game::dungeon::{DungeonId, DungeonProgress};

        let mut state = GameState::new_two_player(42);
        state.dungeon_progress.insert(
            PlayerId(0),
            DungeonProgress {
                current_dungeon: Some(DungeonId::LostMineOfPhandelver),
                current_room: 2,
                ..Default::default()
            },
        );

        let views = derive_views(&state, None);
        let room = views
            .dungeon_rooms
            .get(&PlayerId(0))
            .expect("venturing player is projected");

        assert_eq!(room.dungeon, DungeonId::LostMineOfPhandelver);
        assert_eq!(room.dungeon_name, "Lost Mine of Phandelver");
        assert_eq!(room.room.index, 2);
        assert_eq!(room.room.name, "Mine Tunnels");
        assert_eq!(room.room.text, "Create a Treasure token.");
        assert_eq!(room.room_count, 7);

        // The card identity and the room graph are the two fields the client
        // cannot function without: the popover destructures `card` to resolve
        // the art and indexes `rooms` to place the venture marker. They are
        // also the fields that forced the protocol bump, so a silent
        // regression here is a wire break, not a cosmetic one.
        assert_eq!(room.card.oracle_id, "5c446a7f-0301-4343-b0df-146cf2db605b");
        assert_eq!(
            room.card.scryfall_id,
            "59b11ff8-f118-4978-87dd-509dc0c8c932"
        );
        assert_eq!(room.card.face_name, "Lost Mine of Phandelver");

        assert_eq!(
            room.rooms.len(),
            7,
            "the whole graph ships, not just the current room"
        );
        // CR 309.5a: Mine Tunnels (index 2) leads to Dark Pool and Fungi Cavern.
        let current = &room.rooms[2];
        assert_eq!(current.room.name, "Mine Tunnels");
        assert_eq!(current.next_rooms, vec![4, 5]);
        // The bottommost room has no outgoing arrows (CR 309.5).
        assert!(room.rooms[6].next_rooms.is_empty());
        // Every room carries a marker inside the card face.
        for node in &room.rooms {
            assert!(node.marker.x_permille <= 1000 && node.marker.y_permille <= 1000);
        }
    }

    /// The double-faced dungeon is the reason `DungeonCardView` carries two ids
    /// rather than one: `Undercity // The Initiative` is a `double_faced_token`,
    /// which `gen-scryfall-images.sh` excludes from `scryfall-data.json`, so the
    /// client resolves it through the token table by printing id. If this
    /// projection ever emitted only an oracle id, Undercity would render artless
    /// and nothing else would fail.
    #[test]
    fn dungeon_rooms_projects_the_double_faced_undercity_card_identity() {
        use crate::game::dungeon::{DungeonId, DungeonProgress};

        let mut state = GameState::new_two_player(42);
        state.dungeon_progress.insert(
            PlayerId(0),
            DungeonProgress {
                current_dungeon: Some(DungeonId::Undercity),
                current_room: 0,
                ..Default::default()
            },
        );

        let views = derive_views(&state, None);
        let room = views
            .dungeon_rooms
            .get(&PlayerId(0))
            .expect("venturing player is projected");

        assert_eq!(
            room.card.scryfall_id,
            "2c65185b-6cf0-451d-985e-56aa45d9a57d"
        );
        // Selects the dungeon half of `Undercity // The Initiative`.
        assert_eq!(room.card.face_name, "Undercity");
        assert_eq!(room.rooms.len(), 9);
    }

    /// The experimental 19-room dungeon projects the same shape the map panel
    /// reads: card identity for the art hook, the whole room graph, and one
    /// marker per room. Pinned separately from the generic marker-table tests
    /// because the badge renders `room_count` ("room 8 of 19") and the popover
    /// indexes `rooms` by the marker's room — a short or misordered graph here
    /// misplaces the marker with no other failure.
    #[test]
    fn dungeon_rooms_projects_baldurs_gate_wilderness_with_all_19_rooms() {
        use crate::game::dungeon::{DungeonId, DungeonProgress};

        let mut state = GameState::new_two_player(42);
        state.dungeon_progress.insert(
            PlayerId(0),
            DungeonProgress {
                current_dungeon: Some(DungeonId::BaldursGateWilderness),
                current_room: 7,
                ..Default::default()
            },
        );

        let views = derive_views(&state, None);
        let room = views
            .dungeon_rooms
            .get(&PlayerId(0))
            .expect("venturing player is projected");

        assert_eq!(room.dungeon, DungeonId::BaldursGateWilderness);
        assert_eq!(room.dungeon_name, "Baldur's Gate Wilderness");
        assert_eq!(room.room.index, 7);
        assert_eq!(room.room.name, "Grymforge");
        assert_eq!(
            room.room.text,
            "For each opponent, goad up to one target creature that player controls."
        );
        assert_eq!(room.room_count, 19);

        // `layout: "normal"`, so the card table carries it by oracle id (the
        // Undercity token-table fallback is not this dungeon's path).
        assert_eq!(room.card.oracle_id, "06b9590d-01bf-4fae-9837-352c9e04267a");
        assert_eq!(
            room.card.scryfall_id,
            "a9d56324-8293-4500-a9ad-fed351ccf966"
        );
        assert_eq!(room.card.face_name, "Baldur's Gate Wilderness");

        assert_eq!(
            room.rooms.len(),
            19,
            "the whole graph ships, not just the current room"
        );
        // CR 309.5a: Grymforge (index 7) leads to Last Light Inn and
        // Reithwin Tollhouse.
        let current = &room.rooms[7];
        assert_eq!(current.room.name, "Grymforge");
        assert_eq!(current.next_rooms, vec![9, 10]);
        // The card's bottom row holds three terminal rooms (CR 309.5).
        for bottommost in [16, 17, 18] {
            assert!(
                room.rooms[bottommost].next_rooms.is_empty(),
                "room {bottommost} is terminal on the printed card"
            );
        }
        assert_eq!(room.rooms[18].room.name, "Temple of Bhaal");
        // Every room carries a marker inside the card face.
        for node in &room.rooms {
            assert!(node.marker.x_permille <= 1000 && node.marker.y_permille <= 1000);
        }
    }

    /// CR 309.7: a completed dungeon leaves a `current_dungeon: None` entry
    /// behind. The active dungeon — not the presence of the entry — gates the
    /// projection, so a player who finished a dungeon shows no badge.
    #[test]
    fn dungeon_rooms_skips_players_with_no_active_dungeon() {
        use crate::game::dungeon::{DungeonId, DungeonProgress};

        let mut state = GameState::new_two_player(42);
        let mut progress = DungeonProgress::default();
        progress.completed.insert(DungeonId::TombOfAnnihilation);
        state.dungeon_progress.insert(PlayerId(0), progress);

        let views = derive_views(&state, None);
        assert!(views.dungeon_rooms.is_empty());
    }

    /// Minimal Horde game with one deployed Boss plus one Boss still waiting
    /// face down in the Boss pile: the engine-owned seat/Boss identity the
    /// Horde HUD renders instead of scanning command-zone objects itself.
    fn setup_horde_game_with_boss() -> (GameState, PlayerId, ObjectId) {
        use crate::types::format::{ChallengeDeck, FormatConfig};

        let mut state = GameState::new(
            FormatConfig::horde(ChallengeDeck::TurtleTeamUpHorde.default_ruleset()),
            3,
            42,
        );
        let horde = state.format_config.archenemy_player().expect("Horde seat");
        let boss = create_object(
            &mut state,
            CardId(9001),
            horde,
            "Shredder, Foot Clan Overlord".into(),
            Zone::Command,
        );
        let obj = state.objects.get_mut(&boss).expect("deployed Boss");
        obj.card_types.core_types.push(CoreType::Boss);
        obj.face_down = false;
        let pile_boss = create_object(
            &mut state,
            CardId(9002),
            horde,
            "Chrome Dome, Cyber-Ninja".into(),
            Zone::Command,
        );
        // The pile birth pattern (`create_boss_deck_card`): born into the
        // command zone face down, then held in the pile instead of the list.
        state.command_zone.retain(|id| *id != pile_boss);
        let pile = state.objects.get_mut(&pile_boss).expect("pile Boss");
        pile.card_types.core_types.push(CoreType::Boss);
        pile.face_down = true;
        state.boss_deck.push_back(pile_boss);
        (state, horde, boss)
    }

    /// The Horde view projects the engine's own answers: designated seats,
    /// survivors in seat order, and the deployed Boss set — while the
    /// face-down Boss pile stays out of the Boss list.
    #[test]
    fn horde_view_projects_seats_and_deployed_boss() {
        let (state, horde, boss) = setup_horde_game_with_boss();
        let views = derive_views(&state, None);
        let horde_view = views.horde.expect("Horde games project a Horde view");
        assert_eq!(
            horde_view.horde_seat_ids,
            vec![horde],
            "fresh setup designates the archenemy seat"
        );
        let expected_heroes: Vec<PlayerId> = state
            .seat_order
            .iter()
            .copied()
            .filter(|id| *id != horde)
            .collect();
        assert_eq!(expected_heroes.len(), 2, "two survivors in a 3-seat game");
        assert_eq!(
            horde_view.hero_player_ids, expected_heroes,
            "survivors are the non-Horde seats in seat order"
        );
        assert_eq!(
            horde_view.deployed_boss_ids,
            vec![boss],
            "only the face-up command-zone Boss deploys; the pile Boss is excluded"
        );
    }

    /// A compatible snapshot omitting the seat vector still resolves: the
    /// projection reads the stored designation plus the archenemy fallback,
    /// never the raw vector alone. Exercised through the delivered viewer
    /// path (`filter_state_for_viewer` + `derive_filtered_views`), with the
    /// omission asserted on the filtered state so the fallback conjunct — not
    /// the stored vec — is what answers.
    #[test]
    fn horde_view_resolves_horde_seat_with_omitted_seat_vector() {
        let (mut state, horde, boss) = setup_horde_game_with_boss();
        state.horde_seats.clear();
        let viewer = state
            .seat_order
            .iter()
            .copied()
            .find(|id| *id != horde)
            .expect("a survivor viewer");
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
        assert!(
            filtered.horde_seats.is_empty(),
            "precondition: the delivered snapshot omits the seat vector"
        );
        assert_eq!(
            crate::game::topology::archenemy(&filtered),
            Some(horde),
            "precondition: the archenemy fallback input survives filtering"
        );
        let views = derive_filtered_views(&state, &filtered, Some(viewer));
        let horde_view = views.horde.expect("Horde games project a Horde view");
        assert_eq!(
            horde_view.horde_seat_ids,
            vec![horde],
            "omitted vector falls back to the archenemy seat"
        );
        assert_eq!(
            horde_view.deployed_boss_ids,
            vec![boss],
            "the public deployed Boss survives viewer filtering"
        );
    }

    /// Non-Horde formats project no Horde view at all.
    #[test]
    fn horde_view_absent_outside_horde_format() {
        let state = GameState::new(FormatConfig::standard(), 2, 42);
        assert!(
            derive_views(&state, None).horde.is_none(),
            "no Horde view outside Horde games"
        );
    }

    /// The Horde view publishes the engine's per-seat phased-in creature
    /// census: Horde-controlled phased-in creatures count per seat, a
    /// survivor's creature and a Horde non-creature don't, production
    /// phase-outs decrement down to sparse-absent, and a two-Horde deck
    /// reports both seats' unequal counts.
    #[test]
    fn horde_view_publishes_per_seat_creature_census() {
        let (mut state, horde, _boss) = setup_horde_game_with_boss();
        let survivor = state
            .seat_order
            .iter()
            .copied()
            .find(|id| *id != horde)
            .expect("a survivor seat");

        // {horde: 2}: two phased-in Horde creatures, plus the exclusions — a
        // survivor creature and a Horde enchantment.
        let ooze = create_object(
            &mut state,
            CardId(9101),
            horde,
            "Horde Ooze".into(),
            Zone::Battlefield,
        );
        let beast = create_object(
            &mut state,
            CardId(9102),
            horde,
            "Horde Beast".into(),
            Zone::Battlefield,
        );
        for id in [ooze, beast] {
            state
                .objects
                .get_mut(&id)
                .expect("seeded Horde creature")
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        let elf = create_object(
            &mut state,
            CardId(9103),
            survivor,
            "Survivor Elf".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&elf)
            .expect("seeded survivor creature")
            .card_types
            .core_types
            .push(CoreType::Creature);
        let aura = create_object(
            &mut state,
            CardId(9104),
            horde,
            "Horde Aura".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&aura)
            .expect("seeded Horde enchantment")
            .card_types
            .core_types
            .push(CoreType::Enchantment);

        let census = |state: &GameState| {
            derive_views(state, None)
                .horde
                .expect("Horde games project a Horde view")
                .creature_counts
        };
        assert_eq!(
            census(&state).get(&horde),
            Some(&2),
            "two phased-in Horde creatures census as {{horde: 2}}"
        );
        assert_eq!(
            census(&state).len(),
            1,
            "the survivor's creature and the Horde enchantment are excluded"
        );

        // Production phase-outs walk the count 2 → 1 → sparse-absent.
        let mut events = Vec::new();
        crate::game::phasing::phase_out_object(
            &mut state,
            ooze,
            crate::game::game_object::PhaseOutCause::Directly,
            &mut events,
        );
        assert_eq!(
            census(&state).get(&horde),
            Some(&1),
            "phasing one of two creatures out decrements to 1"
        );
        crate::game::phasing::phase_out_object(
            &mut state,
            beast,
            crate::game::game_object::PhaseOutCause::Directly,
            &mut events,
        );
        assert!(
            !census(&state).contains_key(&horde),
            "no phased-in creatures leaves the seat sparsely absent"
        );

        // Two-Horde deck: each seat reports its own count (1 vs 3).
        let (mut two, first, _) = setup_horde_game_with_boss();
        let second = two
            .seat_order
            .iter()
            .copied()
            .find(|id| *id != first)
            .expect("a second seat");
        two.horde_seats = vec![first, second];
        for (index, seat) in [first, second, second, second].into_iter().enumerate() {
            let id = create_object(
                &mut two,
                CardId(9200 + index as u64),
                seat,
                format!("Two-seat creature {index}"),
                Zone::Battlefield,
            );
            two.objects
                .get_mut(&id)
                .expect("seeded two-seat creature")
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        let two_census = census(&two);
        assert_eq!(
            two_census.get(&first),
            Some(&1),
            "the first Horde seat censuses its own single creature"
        );
        assert_eq!(
            two_census.get(&second),
            Some(&3),
            "the second Horde seat censuses its own three creatures"
        );
    }

    /// Wire shape: the Horde view serializes through `ClientGameStateRef` →
    /// JSON → `ClientGameState`; the populated census key round-trips, and the
    /// empty Boss list and empty census omit their keys.
    #[test]
    fn horde_view_round_trip_through_wire() {
        let (mut state, horde, boss) = setup_horde_game_with_boss();
        for (index, card) in [CardId(9301), CardId(9302)].into_iter().enumerate() {
            let id = create_object(
                &mut state,
                card,
                horde,
                format!("Wire creature {index}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .expect("seeded wire creature")
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        let json =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
        assert!(
            json.contains("deployed_boss_ids"),
            "Boss key present when a Boss is deployed"
        );
        assert!(
            json.contains("creature_counts"),
            "census key present when a Horde seat controls creatures"
        );
        let round: ClientGameState = serde_json::from_str(&json).expect("deserialize");
        let horde_view = round.derived.horde.expect("Horde view survives the wire");
        assert_eq!(horde_view.horde_seat_ids, vec![horde]);
        assert_eq!(horde_view.deployed_boss_ids, vec![boss]);
        assert_eq!(
            horde_view.creature_counts.get(&horde),
            Some(&2),
            "the populated census round-trips as {{horde: 2}}"
        );

        // Pre-deploy: the view is present (seats are known at setup) but the
        // Boss list is empty, so its key is omitted. The board is empty too,
        // so the census key is omitted and round-trips empty.
        let (mut undeployed, undeployed_horde, _) = setup_horde_game_with_boss();
        undeployed.command_zone.clear();
        let empty_json = serde_json::to_string(&ClientGameStateRef::wrap(&undeployed, None))
            .expect("serialize pre-deploy");
        assert!(
            empty_json.contains("\"horde\":"),
            "the view itself is present before the first stage deploys"
        );
        assert!(
            !empty_json.contains("deployed_boss_ids"),
            "empty Boss list omits its key"
        );
        assert!(
            !empty_json.contains("creature_counts"),
            "empty census omits its key"
        );
        let empty_round: ClientGameState =
            serde_json::from_str(&empty_json).expect("deserialize pre-deploy");
        let empty_view = empty_round
            .derived
            .horde
            .expect("pre-deploy view survives the wire");
        assert_eq!(empty_view.horde_seat_ids, vec![undeployed_horde]);
        assert!(empty_view.deployed_boss_ids.is_empty());
        assert!(
            empty_view.creature_counts.is_empty(),
            "the omitted census round-trips empty"
        );
    }

    /// JIT short-circuit: non-Commander formats must return an empty view
    /// without walking `state.commander_damage`. Verifies the map is empty
    /// even when the flat list has entries (defensive; this shouldn't
    /// happen in practice, but the early-return must not depend on the
    /// data being empty).
    #[test]
    fn derive_views_empty_for_non_commander_format() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        // Push a phantom entry to prove the short-circuit doesn't inspect it.
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: ObjectId(1),
            damage: 21,
        });

        let views = derive_views(&state, None);
        assert!(
            views.commander_damage_by_attacker.is_empty(),
            "non-Commander format must short-circuit regardless of stored damage entries"
        );
    }

    #[test]
    fn blocker_assignment_pairs_are_sorted_and_exclude_stale_objects() {
        let mut state = GameState::new_two_player(42);
        let blocker = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Blocker".to_string(),
            Zone::Battlefield,
        );
        let first_attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "First Attacker".to_string(),
            Zone::Battlefield,
        );
        let second_attacker = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Second Attacker".to_string(),
            Zone::Battlefield,
        );
        let stale_blocker = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Stale Blocker".to_string(),
            Zone::Graveyard,
        );
        let stale_attacker = create_object(
            &mut state,
            CardId(5),
            PlayerId(0),
            "Stale Attacker".to_string(),
            Zone::Graveyard,
        );
        let absorbed_component = create_object(
            &mut state,
            CardId(6),
            PlayerId(1),
            "Absorbed Component".to_string(),
            Zone::Battlefield,
        );
        state.battlefield.retain(|&id| id != absorbed_component);
        state.combat = Some(CombatState {
            blocker_to_attacker: HashMap::from([
                (
                    blocker,
                    vec![second_attacker, stale_attacker, first_attacker],
                ),
                (stale_blocker, vec![first_attacker]),
                (absorbed_component, vec![second_attacker]),
            ]),
            ..CombatState::default()
        });
        let expected = vec![(blocker, first_attacker), (blocker, second_attacker)];

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(views.blocker_assignment_pairs, expected);
    }

    #[test]
    fn blocker_assignment_pairs_survive_filtered_client_wire_serialization() {
        let mut state = GameState::new_two_player(42);
        let blocker = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Blocker".to_string(),
            Zone::Battlefield,
        );
        let attacker = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        state.combat = Some(CombatState {
            blocker_to_attacker: HashMap::from([(blocker, vec![attacker])]),
            ..CombatState::default()
        });

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let json = serde_json::to_string(&ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(PlayerId(0)),
        ))
        .expect("serialize filtered client state");
        // A `wrap_filtered` payload is a viewer projection, which
        // `reject_viewer_projection_as_authority` refuses at decode — so decode the
        // `derived` half alone, which is what this test asserts on anyway.
        let wire: serde_json::Value =
            serde_json::from_str(&json).expect("deserialize filtered client wire");
        let derived: DerivedViews = serde_json::from_value(wire["derived"].clone())
            .expect("deserialize filtered derived views");
        assert_eq!(
            derived.blocker_assignment_pairs,
            vec![(blocker, attacker)],
            "the authoritative public blocking pair survives the filtered viewer wire path"
        );
    }

    #[test]
    fn client_wire_round_trip_projects_display_visibility_per_object() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let secret = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Known Opponent Hand Card".to_string(),
            Zone::Hand,
        );
        state.remember_card_identities([PlayerId(0)], &[secret]);

        let known_wire =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
                .expect("serialize viewer client state");
        let known: ClientGameState =
            serde_json::from_str(&known_wire).expect("round-trip viewer client state");
        assert!(known.state.objects[&secret].display_visible_to_viewer);

        let unknown_wire =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, Some(PlayerId(2))))
                .expect("serialize other viewer client state");
        let unknown: ClientGameState =
            serde_json::from_str(&unknown_wire).expect("round-trip other viewer client state");
        assert!(!unknown.state.objects[&secret].display_visible_to_viewer);
    }

    #[test]
    fn debug_library_projection_is_separate_from_filtered_library_visibility() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.debug_mode = true;
        state.debug_permitted.insert(PlayerId(0));
        let own = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Authorized Debug Card".to_string(),
            Zone::Library,
        );
        let another_own = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Second Authorized Debug Card".to_string(),
            Zone::Library,
        );
        let opponent = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opponent Library Card".to_string(),
            Zone::Library,
        );
        state.players[0].library.swap(0, 1);

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let wire = serde_json::to_string(&ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(PlayerId(0)),
        ))
        .expect("serialize filtered debug viewer state");
        // A `wrap_filtered` payload is a viewer projection and no longer decodes as a
        // whole `ClientGameState`. Neither claim below needs a `GameState` to exist: the
        // redaction claim is about the WIRE, so read it off the wire directly (the idiom
        // `temporary_cant_be_blocked_view.rs` already uses), and decode only `derived`.
        let wire: serde_json::Value =
            serde_json::from_str(&wire).expect("inspect filtered debug viewer wire");

        assert_eq!(
            wire["state"]["objects"][own.0.to_string()]["name"],
            "Hidden Card",
            "normal filtered library objects must remain hidden"
        );
        assert_eq!(
            wire["state"]["objects"][opponent.0.to_string()]["name"],
            "Hidden Card",
            "an opponent's library must remain hidden"
        );
        let derived: DerivedViews = serde_json::from_value(wire["derived"].clone())
            .expect("deserialize filtered debug derived views");
        assert_eq!(
            derived.debug_library_cards,
            vec![
                DebugLibraryCardView {
                    object_id: own,
                    name: "Authorized Debug Card".to_string(),
                    printed_ref: None,
                    printing: Default::default(),
                },
                DebugLibraryCardView {
                    object_id: another_own,
                    name: "Second Authorized Debug Card".to_string(),
                    printed_ref: None,
                    printing: Default::default(),
                },
            ],
            "the explicit debug surface must expose only the authorized viewer's own cards in a non-library order"
        );

        let local_wire =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
                .expect("serialize local debug viewer state");
        let local: ClientGameState =
            serde_json::from_str(&local_wire).expect("deserialize local debug viewer state");
        assert_eq!(
            local.derived.debug_library_cards,
            derived.debug_library_cards
        );

        let unauthorized = derive_views(&state, Some(PlayerId(1)));
        assert!(
            unauthorized.debug_library_cards.is_empty(),
            "a player without debug permission must not receive a debug library projection"
        );
    }

    #[test]
    fn debug_library_owner_identity_is_projected_only_with_authorization() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.debug_mode = true;
        state.debug_permitted.insert(PlayerId(0));
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Twin".to_string(),
            Zone::Library,
        );
        let printed_ref = PrintedCardRef {
            oracle_id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into(),
            face_name: "Twin".into(),
        };
        state.objects.get_mut(&id).unwrap().printed_ref = Some(printed_ref.clone());
        let rows = debug_library_cards(&state, Some(PlayerId(0)));
        let wire = serde_json::to_value(&rows).unwrap();
        assert_eq!(
            wire[0]["printed_ref"],
            serde_json::to_value(&printed_ref).unwrap(),
            "authorized debug owner art must receive the object's Oracle and face"
        );
        assert_eq!(rows[0].printed_ref, Some(printed_ref));
        assert!(debug_library_cards(&state, None).is_empty());
        assert!(debug_library_cards(&state, Some(PlayerId(1))).is_empty());
        state.debug_mode = false;
        assert!(debug_library_cards(&state, Some(PlayerId(0))).is_empty());
        state.debug_mode = true;
        state.objects.get_mut(&id).unwrap().printed_ref = None;
        let rows = debug_library_cards(&state, Some(PlayerId(0)));
        let wire = serde_json::to_value(&rows[0]).unwrap();
        assert!(wire.get("printed_ref").is_none());
        let legacy: DebugLibraryCardView = serde_json::from_value(wire).unwrap();
        assert_eq!(legacy.printed_ref, None);
        assert_eq!(legacy.object_id, id);
    }

    #[test]
    fn empty_blocker_assignment_pairs_omit_the_wire_key() {
        let empty_json =
            serde_json::to_string(&DerivedViews::default()).expect("empty derived views serialize");
        assert!(
            !empty_json.contains("blocker_assignment_pairs"),
            "empty blocker pairs omit their wire key"
        );
        let empty_round_trip: DerivedViews =
            serde_json::from_str(&empty_json).expect("empty derived views deserialize");
        assert!(empty_round_trip.blocker_assignment_pairs.is_empty());
    }

    #[test]
    fn derive_views_flags_a_permanent_under_a_live_copy_effect() {
        // CR 613.2a + CR 707.2: a copy of a permanent is expressed as a Layer 1a
        // `CopyValues` continuous effect, not a flag on the object — so the
        // projection has to read the effect list. Issue #5932: a Phantasmal
        // Image copying a Reveillark renders identically to the real one, and
        // nothing already serialized told the client which was which.
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let original = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Reveillark".into(),
            Zone::Battlefield,
        );
        let clone = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Phantasmal Image".into(),
            Zone::Battlefield,
        );
        let token_copy = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Reveillark".into(),
            Zone::Battlefield,
        );
        let hidden_copy = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Reveillark".into(),
            Zone::Battlefield,
        );
        {
            let token = state.objects.get_mut(&token_copy).unwrap();
            token.is_token = true;
            token.display_source = DisplaySource::Card;
            state.objects.get_mut(&hidden_copy).unwrap().face_down = true;
        }

        let values = crate::game::printed_cards::intrinsic_copiable_values(
            state.objects.get(&original).unwrap(),
        );
        state.add_transient_continuous_effect(
            clone,
            PlayerId(0),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: clone },
            vec![ContinuousModification::CopyValues {
                values: Box::new(values.clone()),
                display: Default::default(),
            }],
            None,
        );
        state.add_transient_continuous_effect(
            hidden_copy,
            PlayerId(0),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: hidden_copy },
            vec![ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            }],
            None,
        );
        state.waiting_for = crate::types::game_state::WaitingFor::ChooseLegend {
            player: PlayerId(0),
            legend_name: "Reveillark".into(),
            candidates: vec![original, clone, token_copy, hidden_copy],
        };

        let views = derive_views(&state, None);

        assert_eq!(
            views.copied_permanents,
            vec![clone],
            "only the permanent the copy effect applies to is a copy; the \
             original it copied is not"
        );
        assert_eq!(
            views.legend_candidate_identities,
            BTreeMap::from([
                (original, LegendCandidateIdentity::Original),
                (clone, LegendCandidateIdentity::Copy),
                (token_copy, LegendCandidateIdentity::TokenCopy),
                (hidden_copy, LegendCandidateIdentity::Unknown),
            ]),
            "face-down candidates receive no affirmative public identity"
        );
    }

    #[test]
    fn derive_views_drops_the_copy_flag_once_a_temporary_copy_effect_lapses() {
        // CR 611.2b: a `ForAsLongAs` copy ends the moment its condition goes
        // false, but the effect stays STORED until it is swept. Zygon
        // Infiltrator copies "for as long as that creature remains tapped", so
        // untapping the target ends the copy while the TCE is still in the list.
        // Reading membership alone would keep badging a permanent that is no
        // longer a copy, so the projection asks the layer engine's own
        // liveness predicate instead.
        use crate::types::ability::ObjectScope;

        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Tapped Bear".into(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&target).unwrap().tapped = true;
        let source = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Zygon".into(),
            Zone::Battlefield,
        );

        let values = crate::game::printed_cards::intrinsic_copiable_values(
            state.objects.get(&target).unwrap(),
        );
        let tce_id = state
            .add_transient_continuous_effect_with_bindings(
                source,
                PlayerId(0),
                Duration::ForAsLongAs {
                    condition: StaticCondition::IsTapped {
                        scope: ObjectScope::Target,
                    },
                },
                TargetFilter::SpecificObject { id: source },
                vec![ContinuousModification::CopyValues {
                    values: Box::new(values),
                    display: Default::default(),
                }],
                None,
                crate::types::game_state::TransientContinuousEffectBindings {
                    affected_recipient: Some(
                        crate::types::identifiers::ObjectIncarnationRef::from_object(
                            &state.objects[&source],
                        ),
                    ),
                    duration_subject: Some(
                        crate::types::identifiers::ObjectIncarnationRef::from_object(
                            &state.objects[&target],
                        ),
                    ),
                    granting_object: None,
                    fixed_affected_set: None,
                },
            )
            .expect("the fixture's duration begins");

        assert_eq!(
            derive_views(&state, None).copied_permanents,
            vec![source],
            "while the target is tapped the copy applies, so the badge shows"
        );

        // Untap the target: the duration ends and the copy lapses, but the
        // effect is still stored.
        state.objects.get_mut(&target).unwrap().tapped = false;
        assert!(
            state
                .transient_continuous_effects
                .iter()
                .any(|t| t.id == tce_id),
            "precondition: the lapsed effect is still stored, so this test is \
             exercising liveness rather than removal"
        );
        assert!(
            derive_views(&state, None).copied_permanents.is_empty(),
            "a lapsed copy must not keep the badge (CR 611.2b)"
        );
    }

    #[test]
    fn derive_views_does_not_flag_a_merged_permanent_as_a_copy() {
        // CR 731.2a: merge represents the top component with a private
        // `CopyValues` Layer-1 effect, but the resulting permanent is merged,
        // not a copy. The projection must exclude that exact effect while
        // continuing to admit independent copy effects on the same object.
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let host = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Host".into(),
            Zone::Battlefield,
        );
        let rider = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Rider".into(),
            Zone::Battlefield,
        );
        let mut events = Vec::new();
        crate::game::merge::merge_object_onto(
            &mut state,
            rider,
            host,
            crate::game::merge::MergeSide::Top,
            &mut events,
        );

        let merge_effect_id = state
            .objects
            .get(&host)
            .and_then(|object| object.merge_layer_effect_id);
        assert!(
            merge_effect_id.is_some(),
            "precondition: merge is represented by a CopyValues layer effect"
        );
        assert!(
            derive_views(&state, None).copied_permanents.is_empty(),
            "a merge representation must not produce a Copy badge"
        );

        // The exclusion is effect-scoped, not object-scoped: a merged
        // permanent can still acquire an independent copy effect.
        let values = crate::game::printed_cards::intrinsic_copiable_values(
            state.objects.get(&host).unwrap(),
        );
        let independent_copy_effect_id = state
            .add_transient_continuous_effect(
                host,
                PlayerId(0),
                Duration::Permanent,
                TargetFilter::SpecificObject { id: host },
                vec![ContinuousModification::CopyValues {
                    values: Box::new(values),
                    display: Default::default(),
                }],
                None,
            )
            .expect("the fixture's duration begins");
        assert_ne!(
            Some(independent_copy_effect_id),
            merge_effect_id,
            "precondition: the independent copy effect is distinct from merge's representation"
        );
        assert_eq!(
            derive_views(&state, None).copied_permanents,
            vec![host],
            "a later independent copy effect on a merged permanent must still produce a badge"
        );
    }

    #[test]
    fn derive_views_omits_copy_flag_for_a_face_down_permanent() {
        // CR 708.2: a face-down permanent's characteristics are only those the
        // face-down rules grant. Surfacing "copy" on one would leak hidden
        // information about what it really is.
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Face-Down Copy".into(),
            Zone::Battlefield,
        );
        let values = crate::game::printed_cards::intrinsic_copiable_values(
            state.objects.get(&hidden).unwrap(),
        );
        state.objects.get_mut(&hidden).unwrap().face_down = true;
        state.add_transient_continuous_effect(
            hidden,
            PlayerId(0),
            Duration::Permanent,
            TargetFilter::SpecificObject { id: hidden },
            vec![ContinuousModification::CopyValues {
                values: Box::new(values),
                display: Default::default(),
            }],
            None,
        );

        assert!(
            derive_views(&state, None).copied_permanents.is_empty(),
            "a face-down permanent must never be reported as a copy (CR 708.2)"
        );
    }

    #[test]
    fn derive_views_omits_copy_flag_when_no_copy_effect_is_live() {
        // Discriminating guard: an ordinary board must report nothing, so the
        // projection cannot degenerate into "every permanent is a copy".
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly Bears".into(),
            Zone::Battlefield,
        );
        assert!(derive_views(&state, None).copied_permanents.is_empty());
    }

    /// A cloak's ward is a characteristic of the face-down profile, not of
    /// the hidden card. It belongs on the strip with its own origin.
    #[test]
    fn a_face_down_profile_ward_is_badged_like_any_public_keyword() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let cloaked = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Cloaked Card".into(),
            Zone::Battlefield,
        );
        let profile = crate::types::ability::FaceDownProfile::cloaked_2_2();
        let object = state.objects.get_mut(&cloaked).unwrap();
        crate::game::morph::apply_face_down_creature_characteristics(object, &profile);
        object.face_down_cause = Some(crate::types::ability::FaceDownCause::Cloak);
        object.capture_characteristic_keywords();

        let expected = Keyword::Ward(
            profile
                .ward
                .clone()
                .expect("the cloaked profile is the warded one"),
        );
        let views = derive_views(&state, None);
        assert_eq!(
            views.keyword_lists[views.keyword_markers[&cloaked]],
            [KeywordView {
                keyword: expected,
                origin: KeywordOriginView::Cloaked,
            }],
            "the face-down profile's own ward is public and belongs on the strip",
        );
    }

    #[test]
    fn face_down_keyword_rows_carry_only_public_keywords() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let player = PlayerId(0);
        let hidden = create_object(
            &mut state,
            CardId(1),
            player,
            "Hidden Flyer".into(),
            Zone::Library,
        );
        {
            let obj = state.objects.get_mut(&hidden).unwrap();
            obj.set_power(Some(3));
            obj.set_toughness(Some(3));
            obj.card_types = crate::types::card_type::CardType {
                supertypes: vec![],
                core_types: vec![CoreType::Creature],
                subtypes: vec![],
            };
            obj.keywords = vec![Keyword::Flying];
            obj.base_keywords = obj.keywords.clone();
        }

        let mut events = Vec::new();
        crate::game::morph::manifest(&mut state, player, &mut events)
            .expect("manifest the top card face down");
        assert!(
            state.objects[&hidden].face_down,
            "the fixture must actually be face down",
        );

        // What layer 6 writes onto the permanent while an Aura grants menace.
        let object = state.objects.get_mut(&hidden).unwrap();
        object.capture_characteristic_keywords();
        object.push_granted_keyword(Keyword::Menace, KeywordGrantSource::Unnamed);

        let views = derive_views(&state, None);
        assert_eq!(
            views.keyword_lists[views.keyword_markers[&hidden]],
            [KeywordView {
                keyword: Keyword::Menace,
                origin: KeywordOriginView::Granted { source_name: None },
            }],
            "the granted keyword is public and belongs on the strip",
        );
        assert!(!views.preview_only_keywords.contains_key(&hidden));
        assert_eq!(
            state.objects[&hidden]
                .back_face
                .as_ref()
                .expect("the hidden card is kept for the turn-up")
                .keywords,
            vec![Keyword::Flying],
            "the hidden card's own keyword still exists — and stayed off the strip",
        );
    }

    #[test]
    fn derive_views_splits_battlefield_markers_from_preview_keywords() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let permanent = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Keyword Test Creature".into(),
            Zone::Battlefield,
        );
        let evoke = Keyword::Evoke(crate::types::keywords::EvokeCost::Mana(ManaCost::NoCost));
        let object = state.objects.get_mut(&permanent).unwrap();
        object.keywords = vec![
            Keyword::Flying,
            Keyword::Ravenous,
            evoke.clone(),
            Keyword::Fading(3),
        ];
        object.capture_characteristic_keywords();

        let hand_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Off-Battlefield Flyer".into(),
            Zone::Hand,
        );
        state.objects.get_mut(&hand_card).unwrap().keywords = vec![Keyword::Flying];

        let views = derive_views(&state, None);

        let printed = |keyword| KeywordView {
            keyword,
            origin: KeywordOriginView::Printed,
        };
        assert_eq!(
            views.keyword_lists[views.keyword_markers[&permanent]],
            [printed(Keyword::Flying), printed(Keyword::Fading(3))],
            "the strip keeps live battlefield abilities"
        );
        assert_eq!(
            views.keyword_lists[views.preview_only_keywords[&permanent]],
            [printed(Keyword::Ravenous), printed(evoke)],
            "casting and enters-only keywords remain available in the preview"
        );
        assert!(!views.keyword_markers.contains_key(&hand_card));
        assert!(!views.preview_only_keywords.contains_key(&hand_card));
    }

    #[test]
    fn turn_order_hidden_for_two_or_fewer_live_representatives() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        // A game in progress: the starting player is determined (CR 103.1), so
        // the representative count and not determination is what hides turn order.
        state.turn_number = 1;

        assert!(
            derive_views(&state, Some(PlayerId(0)))
                .viewer_play_draw
                .is_some(),
            "the determination guard passed, so the <= 2 branch hides turn order"
        );

        let views = derive_views(&state, None);

        assert!(
            views.turn_order.is_empty(),
            "one-on-one games should not emit redundant turn-order chips"
        );

        let json =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
        assert!(
            !json.contains("turn_order"),
            "empty turn order must be omitted from the wire payload"
        );
    }

    #[test]
    fn turn_order_duplicates_survive_wire_round_trip() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 4, 42);
        // A game in progress: the starting player is determined (CR 103.1).
        state.turn_number = 1;
        state.active_player = PlayerId(0);
        state.extra_turns.push(crate::types::game_state::ExtraTurn {
            player: PlayerId(2),
            anchor: PlayerId(0),
            id: crate::types::identifiers::ExtraTurnId(1),
        });
        state.extra_turns.push(crate::types::game_state::ExtraTurn {
            player: PlayerId(0),
            anchor: PlayerId(0),
            id: crate::types::identifiers::ExtraTurnId(2),
        });

        let views = derive_views(&state, None);

        assert_eq!(
            views.turn_order[..2],
            [
                TurnOrderSlotView {
                    player: PlayerId(0),
                    slot_index: 0,
                    turns_from_now: 0,
                    turn_number: 1,
                    is_viewer: false,
                },
                TurnOrderSlotView {
                    player: PlayerId(0),
                    slot_index: 1,
                    turns_from_now: 1,
                    turn_number: 2,
                    is_viewer: false,
                },
            ],
            "same player can be both NOW and NEXT when an extra turn is queued"
        );

        let viewer_views = derive_views(&state, Some(PlayerId(2)));
        assert_eq!(viewer_views.viewer_turn_number, Some(3));
        assert!(viewer_views.turn_order[2].is_viewer);
        assert_eq!(viewer_views.turn_order[2].turn_number, 3);

        let json =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
        assert!(
            json.contains("turn_order"),
            "multiplayer turn-order rows must serialize"
        );

        let round: ClientGameState = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(
            round.derived.turn_order[..2],
            views.turn_order[..2],
            "duplicate same-player rows must survive the JSON round-trip"
        );
    }

    /// Four-player pod: P0 receives damage from two different opponents'
    /// commanders. The view must key entries by the attacking commander's
    /// controller, preserving per-commander granularity for the HUD.
    #[test]
    fn derive_views_groups_by_attacker_in_four_player_pod() {
        let mut state = setup_commander_game(4);
        let cmd_p1 = create_object(
            &mut state,
            CardId(1001),
            PlayerId(1),
            "P1 Commander".into(),
            Zone::Command,
        );
        let cmd_p2 = create_object(
            &mut state,
            CardId(1002),
            PlayerId(2),
            "P2 Commander".into(),
            Zone::Command,
        );
        state.objects.get_mut(&cmd_p1).unwrap().is_commander = true;
        state.objects.get_mut(&cmd_p2).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: cmd_p1,
            damage: 7,
        });
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: cmd_p2,
            damage: 11,
        });

        let views = derive_views(&state, None);
        let from_p1 = views
            .commander_damage_by_attacker
            .get(&PlayerId(1))
            .expect("P1 should have an entry");
        let from_p2 = views
            .commander_damage_by_attacker
            .get(&PlayerId(2))
            .expect("P2 should have an entry");
        assert_eq!(from_p1.len(), 1);
        assert_eq!(from_p1[0].damage, 7);
        assert_eq!(from_p1[0].victim, PlayerId(0));
        assert_eq!(from_p1[0].commander, cmd_p1);
        assert_eq!(from_p2.len(), 1);
        assert_eq!(from_p2[0].damage, 11);
    }

    #[test]
    fn planechase_can_roll_view_uses_controlled_priority_seat() {
        let controller = PlayerId(0);
        let controlled = PlayerId(1);
        let mut state = GameState::new(FormatConfig::planechase(), 2, 7);
        state.active_player = controlled;
        state.priority_player = controller;
        state.turn_decision_controller = Some(controller);
        state.waiting_for = WaitingFor::Priority { player: controlled };
        state.phase = Phase::PreCombatMain;
        state.planar_controller = Some(controlled);
        state.planar_die_actions_this_turn.insert(controller, 2);

        let plane = create_object(
            &mut state,
            CardId(9000),
            controlled,
            "Controlled Turn Plane".to_string(),
            Zone::Command,
        );
        state
            .objects
            .get_mut(&plane)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Plane);
        state.command_zone.push_back(plane);

        let controller_view = derive_views(&state, Some(controller))
            .planechase
            .expect("Planechase view should be present");
        assert_eq!(
            controller_view.current_roll_cost,
            ManaCost::generic(0),
            "roll cost must be derived from the controlled active seat, not the submitter"
        );
        assert!(
            controller_view.can_roll,
            "authorized turn controller should see the planar-die action"
        );

        let controlled_view = derive_views(&state, Some(controlled))
            .planechase
            .expect("Planechase view should be present");
        assert!(
            !controlled_view.can_roll,
            "controlled seat is not the authorized human submitter during turn control"
        );
    }

    /// Partner commanders (two commanders under the same controller) must
    /// remain separate entries — CR 903.10a tracks commander damage per
    /// commander identity, so summing them would misreport the SBA-lethal
    /// progress when one partner is at 20 damage and the other at 5.
    #[test]
    fn derive_views_respects_partner_commanders() {
        let mut state = setup_commander_game(2);
        let partner_a = create_object(
            &mut state,
            CardId(2001),
            PlayerId(1),
            "Partner A".into(),
            Zone::Command,
        );
        let partner_b = create_object(
            &mut state,
            CardId(2002),
            PlayerId(1),
            "Partner B".into(),
            Zone::Command,
        );
        state.objects.get_mut(&partner_a).unwrap().is_commander = true;
        state.objects.get_mut(&partner_b).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: partner_a,
            damage: 20,
        });
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: partner_b,
            damage: 5,
        });

        let views = derive_views(&state, None);
        let from_p1 = views
            .commander_damage_by_attacker
            .get(&PlayerId(1))
            .expect("P1 should have an entry");
        assert_eq!(
            from_p1.len(),
            2,
            "partner commanders must stay as separate entries, not be summed"
        );
        let damages: Vec<u32> = from_p1.iter().map(|e| e.damage).collect();
        assert!(damages.contains(&20));
        assert!(damages.contains(&5));
    }

    /// Stack grouping rides alongside commander damage in the same derived
    /// view: one `derive_views` pass populates both. The detailed grouping
    /// behavior (coalescing rules, target-aware keys, keyword-action opt-
    /// outs) is covered by the dedicated tests in `game::stack`; this test
    /// only verifies wiring — that `derive_views` invokes the grouper when
    /// the stack is non-empty and short-circuits when it is.
    #[test]
    fn derive_views_wires_stack_display_groups() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{StackEntry, StackEntryKind};

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(4001),
            PlayerId(0),
            "Scute Swarm".into(),
            Zone::Battlefield,
        );
        let mk_effect = || Effect::Unimplemented {
            name: "test".into(),
            description: None,
        };
        for i in 0..2u64 {
            state.stack.push_back(StackEntry {
                id: ObjectId(9000 + i),
                source_id: source,
                controller: PlayerId(0),
                kind: StackEntryKind::TriggeredAbility {
                    source_id: source,
                    ability: Box::new(ResolvedAbility::new(
                        mk_effect(),
                        vec![],
                        source,
                        PlayerId(0),
                    )),
                    condition: None,
                    trigger_event: None,
                    description: Some("landfall".into()),
                    source_name: String::new(),
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
            });
        }

        let views = derive_views(&state, None);
        assert_eq!(
            views.stack_display_groups.len(),
            1,
            "identical adjacent triggers must coalesce into one group"
        );
        assert_eq!(views.stack_display_groups[0].count, 2);

        state.stack.clear();
        let empty = derive_views(&state, None);
        assert!(
            empty.stack_display_groups.is_empty(),
            "empty-stack short-circuit must leave the group vec empty"
        );
    }

    #[test]
    fn prospective_storm_counts_are_viewer_scoped() {
        use crate::types::identifiers::CardId;

        let mut state = GameState::new_two_player(42);
        let p0_storm = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grapeshot".to_string(),
            Zone::Hand,
        );
        let p1_storm = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Empty the Warrens".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&p0_storm)
            .unwrap()
            .keywords
            .push(Keyword::Storm);
        state
            .objects
            .get_mut(&p1_storm)
            .unwrap()
            .keywords
            .push(Keyword::Storm);
        state.players[0].hand.push_back(p0_storm);
        state.players[1].hand.push_back(p1_storm);
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(0),
            im::Vector::from(vec![
                crate::types::game_state::SpellCastRecord::default();
                2
            ]),
        );

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(views.prospective_storm_counts.get(&p0_storm), Some(&2));
        assert!(!views.prospective_storm_counts.contains_key(&p1_storm));
    }

    #[test]
    fn storm_count_uses_the_current_storm_trigger_snapshot_table_wide() {
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let p0_prior = scenario
            .add_spell_to_hand(P0, "P0 prior spell", true)
            .with_mana_cost(ManaCost::zero())
            .id();
        let p1_prior = scenario
            .add_spell_to_hand(P1, "P1 prior spell", true)
            .with_mana_cost(ManaCost::zero())
            .id();
        let storm_spell = scenario
            .add_spell_to_hand(P0, "Storm spell", true)
            .with_keyword(Keyword::Storm)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(p0_prior).resolve();
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        runner.cast(p1_prior).resolve();
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

        // This exercises the full cast pipeline: the current Storm spell is
        // already in the ledger when its production trigger snapshots the two
        // earlier table-wide casts.
        let committed = runner.cast(storm_spell).commit();
        let state = committed.state();
        assert_eq!(
            state
                .spells_cast_this_turn_by_player
                .get(&P0)
                .map_or(0, im::Vector::len),
            2,
            "the current Storm spell is recorded alongside P0's earlier cast"
        );
        assert_eq!(
            state
                .spells_cast_this_turn_by_player
                .get(&P1)
                .map_or(0, im::Vector::len),
            1,
            "an opponent's earlier cast contributes to Storm"
        );
        assert!(state.stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility {
                provenance: Some(SyntheticTriggerProvenance::Storm { copy_count: 2 }),
                ..
            }
        )));
        for viewer in [P0, P1, PlayerId(2)] {
            assert_eq!(derive_views(state, Some(viewer)).storm_count, 2);
        }
        assert_eq!(
            serde_json::to_value(derive_views(state, Some(PlayerId(2))))
                .expect("serialize public storm projection")["storm_count"],
            2,
        );

        let outcome = committed.resolve();
        assert_eq!(
            outcome
                .events()
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::SpellCopied { original_id, .. } if *original_id == storm_spell
                ))
                .count(),
            2,
            "the production Storm trigger creates one copy for each prior spell"
        );
        assert_eq!(
            outcome
                .state()
                .spells_cast_this_turn_by_player
                .values()
                .map(im::Vector::len)
                .sum::<usize>(),
            3,
            "the generated spell copies do not enter the cast ledger"
        );

        // The turn-transition authority clears the table-wide cast ledger.
        crate::game::turns::start_next_turn(runner.state_mut(), &mut Vec::new());
        assert!(runner.state().spells_cast_this_turn_by_player.is_empty());
        assert_eq!(
            derive_views(runner.state(), Some(PlayerId(2))).storm_count,
            0
        );
    }

    #[test]
    fn prospective_storm_counts_include_effectively_granted_storm() {
        use crate::types::ability::{ControllerRef, StaticDefinition, TypeFilter, TypedFilter};

        let mut state = GameState::new_two_player(42);
        let grantor = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Storm Grantor".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&grantor).unwrap().static_definitions =
            vec![StaticDefinition::new(StaticMode::CastWithKeyword {
                keyword: Keyword::Storm,
            })
            .affected(TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Instant).controller(ControllerRef::You),
            ))]
            .into();
        let spell = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Granted Storm Spell".to_string(),
            Zone::Hand,
        );
        state
            .objects
            .get_mut(&spell)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Instant);
        state.players[0].hand.push_back(spell);
        state.spells_cast_this_turn_by_player.insert(
            PlayerId(0),
            im::Vector::from(vec![crate::types::game_state::SpellCastRecord::default()]),
        );

        let views = derive_views(&state, Some(PlayerId(0)));

        assert_eq!(views.prospective_storm_counts.get(&spell), Some(&1));
    }

    #[test]
    fn prospective_storm_counts_include_next_spell_granted_storm() {
        let mut state = GameState::new_two_player(42);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Next Storm Spell".to_string(),
            Zone::Hand,
        );
        state.players[0].hand.push_back(spell);
        state.pending_next_spell_modifiers.push(
            crate::types::game_state::PendingNextSpellModifier {
                player: PlayerId(0),
                modifier: crate::types::game_state::NextSpellModifier::HasKeyword {
                    keyword: Keyword::Storm,
                },
                spell_filter: None,
                source_id: None,
            },
        );

        let views = derive_views(&state, Some(PlayerId(0)));

        assert_eq!(views.prospective_storm_counts.get(&spell), Some(&0));
    }

    /// SHAPE test (constructs `pending_cast`/pool directly, not via the cast
    /// pipeline): `pending_payment_remaining` is the locked cost reduced by ONLY
    /// the units the caster has pinned, so the payment UI's cost visibly shrinks
    /// as mana is selected and reads covered (`NoCost`) once the selection alone
    /// pays the whole cost. Also pins the viewer-scoping: an opponent never sees
    /// the caster's in-progress private selection.
    #[test]
    fn pending_payment_remaining_reflects_pinned_selection() {
        use crate::types::ability::{Effect, ResolvedAbility};
        use crate::types::game_state::{PendingCast, WaitingFor};
        use crate::types::mana::{ManaCost, ManaType, ManaUnit};

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let spell = create_object(&mut state, CardId(1), p0, "Test Spell".into(), Zone::Stack);

        // Three colorless pool units, each stamped with a distinct pip id.
        for _ in 0..3 {
            let _ = state.add_mana_to_pool(
                p0,
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            );
        }
        let pip_ids: Vec<_> = state.players[0]
            .mana_pool
            .units()
            .map(|u| u.pip_id)
            .collect();

        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "test".into(),
                description: None,
            },
            vec![],
            spell,
            p0,
        );
        state.pending_cast = Some(Box::new(PendingCast::new(
            spell,
            CardId(1),
            ability,
            ManaCost::generic(2),
        )));
        state.waiting_for = WaitingFor::ManaPayment {
            player: p0,
            convoke_mode: None,
        };

        // No selection → the whole {2} still has to be paid.
        assert_eq!(
            derive_views(&state, Some(p0)).pending_payment_remaining,
            Some(ManaCost::generic(2)),
        );

        // Pin one unit → {1} remains.
        state
            .pending_cast
            .as_mut()
            .unwrap()
            .pinned_pool_units
            .push(pip_ids[0]);
        assert_eq!(
            derive_views(&state, Some(p0)).pending_payment_remaining,
            Some(ManaCost::generic(1)),
        );

        // Pin a second → the selection alone covers the cost (NoCost).
        state
            .pending_cast
            .as_mut()
            .unwrap()
            .pinned_pool_units
            .push(pip_ids[1]);
        assert_eq!(
            derive_views(&state, Some(p0)).pending_payment_remaining,
            Some(ManaCost::NoCost),
        );

        // Viewer scoping: the opponent never sees the caster's private selection.
        assert_eq!(
            derive_views(&state, Some(PlayerId(1))).pending_payment_remaining,
            None,
        );
    }

    /// CR 601.2g + CR 602.2b + CR 605.3a: in the payer's own manual Rakdos
    /// Signet window (`{1}, {T}: Add {B}{R}.`) the engine publishes the Signet,
    /// its `{1}` and the pins, and the remaining cost shrinks with the pins.
    /// The opponent sees neither.
    #[test]
    fn mana_ability_payment_view_reflects_the_manual_window_for_its_payer_only() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let signet = scenario
            .add_artifact_from_oracle(P0, "Rakdos Signet", "{1}, {T}: Add {B}{R}.")
            .id();
        let mut runner = scenario.build();
        for color in [ManaType::Black, ManaType::Red] {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
        let red = runner.state().players[0]
            .mana_pool
            .units()
            .find(|unit| unit.color == ManaType::Red)
            .map(|unit| unit.pip_id)
            .expect("the floating {R}");
        let ability_index = runner.state().objects[&signet]
            .abilities
            .iter()
            .position(crate::game::mana_abilities::is_mana_ability)
            .expect("the Signet's mana ability");
        runner
            .act(GameAction::ActivateAbility {
                source_id: signet,
                ability_index,
                payment_mode: CastPaymentMode::Manual,
            })
            .expect("the manual activation opens its window");

        let views = derive_views(runner.state(), Some(P0));
        assert_eq!(
            views.mana_ability_payment,
            Some(ManaAbilityPaymentView {
                source_id: signet,
                cost: ManaCost::generic(1),
                pinned_pool_units: vec![],
            })
        );
        assert_eq!(views.pending_payment_remaining, Some(ManaCost::generic(1)));

        runner
            .act(GameAction::SpendPoolMana { pip_id: red })
            .expect("the {R} can pay the {1}");
        let views = derive_views(runner.state(), Some(P0));
        assert_eq!(
            views
                .mana_ability_payment
                .map(|view| view.pinned_pool_units),
            Some(vec![red])
        );
        assert_eq!(views.pending_payment_remaining, Some(ManaCost::NoCost));

        let opponent = derive_views(runner.state(), Some(P1));
        assert_eq!(opponent.mana_ability_payment, None);
        assert_eq!(opponent.pending_payment_remaining, None);
    }

    #[test]
    fn derive_views_wires_stack_entry_details() {
        let mut state = GameState::new_two_player(42);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Prismatic Ending".to_string(),
            Zone::Stack,
        );
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        let mut ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "exile".to_string(),
                description: None,
            },
            vec![TargetRef::Object(target)],
            spell,
            PlayerId(0),
        );
        ability.chosen_x = Some(1);
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 2,
            },
        });
        state.stack_paid_facts.insert(
            spell,
            StackPaidSnapshot {
                actual_mana_spent: 2,
                x_value: Some(1),
                distinct_colors_spent: 2,
                ..Default::default()
            },
        );

        let views = derive_views(&state, None);
        let details = views
            .stack_entry_details
            .get(&spell)
            .expect("stack details include the spell");
        assert_eq!(details.source_name, "Prismatic Ending");
        assert_eq!(details.targets[0].label, "Sol Ring");
        assert!(details
            .paid
            .iter()
            .any(|fact| matches!(fact, StackPaidFactView::XValue { value: 1 })));
        assert!(details
            .paid
            .iter()
            .any(|fact| matches!(fact, StackPaidFactView::ColorsSpent { distinct: 2 })));
    }

    #[test]
    fn stack_entry_details_projects_storm_provenance_to_the_client_wire() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grapeshot".to_string(),
            Zone::Stack,
        );
        let trigger = ObjectId(2);
        state.stack.push_back(StackEntry {
            id: trigger,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(ResolvedAbility::new(
                    Effect::Unimplemented {
                        name: "storm".to_string(),
                        description: None,
                    },
                    Vec::new(),
                    source,
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: Some("Storm".to_string()),
                source_name: "Grapeshot".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: Some(SyntheticTriggerProvenance::Storm { copy_count: 2 }),
            },
        });

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.stack_entry_details[&trigger].provenance,
            Some(SyntheticTriggerProvenance::Storm { copy_count: 2 }),
            "the stack detail projection carries typed Storm provenance"
        );

        let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
            .expect("serialize client game state");
        assert_eq!(
            wire["derived"]["stack_entry_details"][trigger.0.to_string()]["provenance"],
            serde_json::json!({"type": "Storm", "data": {"copy_count": 2}}),
            "the frontend's derived stack-detail wire retains Storm provenance",
        );
    }

    /// CR 601.2c + CR 400.7: pushes a spell whose targets were announced (pinned
    /// to the live incarnations) and returns its stack id.
    fn push_announced_spell(
        state: &mut GameState,
        card_id: CardId,
        name: &str,
        targets: Vec<TargetRef>,
    ) -> ObjectId {
        let spell = create_object(state, card_id, PlayerId(0), name.to_string(), Zone::Stack);
        let mut ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "fixture".to_string(),
                description: None,
            },
            targets,
            spell,
            PlayerId(0),
        );
        ability.announce_target_pins(state);
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id,
                ability: Some(Box::new(ability)),
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        spell
    }

    #[test]
    fn stack_target_stays_current_while_the_announced_incarnation_matches() {
        let mut state = GameState::new_two_player(42);
        let bears = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let bolt = push_announced_spell(
            &mut state,
            CardId(1),
            "Lightning Bolt",
            vec![TargetRef::Object(bears)],
        );

        let views = derive_views(&state, None);
        let slot = &views.stack_entry_details[&bolt].targets[0];
        assert_eq!(slot.label, "Grizzly Bears");
        assert!(
            slot.current,
            "the announced incarnation is still the live one"
        );

        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        let wire_slot = &wire["stack_entry_details"][bolt.0.to_string()]["targets"][0];
        assert_eq!(wire_slot["label"], "Grizzly Bears");
        assert!(
            wire_slot.get("current").is_none(),
            "the wire omits `current` when the target is current, got {wire_slot}"
        );
    }

    #[test]
    fn stack_target_turns_stale_when_the_object_becomes_a_new_incarnation() {
        let mut state = GameState::new_two_player(42);
        let bears = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let bolt = push_announced_spell(
            &mut state,
            CardId(1),
            "Lightning Bolt",
            vec![TargetRef::Object(bears)],
        );

        // CR 400.7: a blink returns a new object under the same storage id.
        state.objects.get_mut(&bears).unwrap().bump_incarnation();

        let views = derive_views(&state, None);
        let slot = &views.stack_entry_details[&bolt].targets[0];
        assert_eq!(slot.label, "Grizzly Bears");
        assert!(
            !slot.current,
            "the announced incarnation is no longer the live one"
        );

        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        assert_eq!(
            wire["stack_entry_details"][bolt.0.to_string()]["targets"][0]["current"],
            serde_json::json!(false),
        );
    }

    /// The omitted-when-true wire field round-trips: a payload without `current`
    /// reads as current, and a stale slot writes `"current": false` and reads back stale.
    #[test]
    fn stack_target_current_round_trips_through_the_wire() {
        let current = StackTargetDisplay {
            target: TargetRef::Player(PlayerId(1)),
            label: "Player 1".to_string(),
            current: true,
        };
        let wire = serde_json::to_value(&current).expect("a current slot serializes");
        assert!(
            wire.get("current").is_none(),
            "a current slot omits `current`, got {wire}"
        );
        let read: StackTargetDisplay =
            serde_json::from_value(wire).expect("the omitted field reads back");
        assert!(read.current, "an absent `current` reads as true");

        let stale = StackTargetDisplay {
            current: false,
            ..current
        };
        let wire = serde_json::to_value(&stale).expect("a stale slot serializes");
        assert_eq!(wire["current"], serde_json::json!(false));
        let read: StackTargetDisplay =
            serde_json::from_value(wire).expect("a stale slot reads back");
        assert!(!read.current, "`current: false` survives the round trip");
    }

    #[test]
    fn stack_player_target_stays_current() {
        let mut state = GameState::new_two_player(42);
        let thoughtseize = push_announced_spell(
            &mut state,
            CardId(1),
            "Thoughtseize",
            vec![TargetRef::Player(PlayerId(1))],
        );

        let views = derive_views(&state, None);
        let slot = &views.stack_entry_details[&thoughtseize].targets[0];
        assert_eq!(slot.label, "Player 1");
        assert_eq!(slot.target, TargetRef::Player(PlayerId(1)));
        assert!(
            slot.current,
            "a player target is never pinned to an incarnation"
        );

        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        let wire_slot = &wire["stack_entry_details"][thoughtseize.0.to_string()]["targets"][0];
        assert!(
            wire_slot.get("current").is_none(),
            "a current player target omits `current` on the wire, got {wire_slot}"
        );
    }

    #[test]
    fn stack_two_targets_only_the_blinked_slot_turns_stale() {
        let mut state = GameState::new_two_player(42);
        let bears = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let giant = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Hill Giant".to_string(),
            Zone::Battlefield,
        );
        let fork = push_announced_spell(
            &mut state,
            CardId(1),
            "Forked Bolt",
            vec![TargetRef::Object(bears), TargetRef::Object(giant)],
        );

        state.objects.get_mut(&bears).unwrap().bump_incarnation();

        let views = derive_views(&state, None);
        let targets = &views.stack_entry_details[&fork].targets;
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].label, "Grizzly Bears");
        assert_eq!(targets[1].label, "Hill Giant");
        assert!(!targets[0].current, "the blinked slot is stale");
        assert!(targets[1].current, "the untouched slot stays current");

        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        let wire_targets = &wire["stack_entry_details"][fork.0.to_string()]["targets"];
        assert_eq!(wire_targets[0]["current"], serde_json::json!(false));
        assert!(
            wire_targets[1].get("current").is_none(),
            "only the stale slot emits `current`, got {wire_targets}"
        );
    }

    /// CR 702.6a + CR 400.7: Equip's chosen creature carries its own
    /// announcement pin; the equipment source staying live does not keep the
    /// target current after the creature becomes a new object.
    #[test]
    fn stack_equip_target_turns_stale_when_the_creature_becomes_a_new_incarnation() {
        let mut state = GameState::new_two_player(42);
        let equipment = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bonesplitter".to_string(),
            Zone::Battlefield,
        );
        let creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );
        let entry_id = ObjectId(9_001);
        state.stack.push_back(StackEntry {
            id: entry_id,
            source_id: equipment,
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::equip(&state.objects[&equipment], &state.objects[&creature]),
            },
        });

        let before = derive_views(&state, Some(PlayerId(0)));
        let slot = &before.stack_entry_details[&entry_id].targets[0];
        assert_eq!(slot.target, TargetRef::Object(creature));
        assert_eq!(slot.label, "Grizzly Bears");
        assert!(slot.current, "the announced creature incarnation is live");
        let wire = serde_json::to_value(&before).expect("the derived views serialize");
        assert!(
            wire["stack_entry_details"][entry_id.0.to_string()]["targets"][0]
                .get("current")
                .is_none(),
            "a current Equip target omits `current` on the wire"
        );

        state.objects.get_mut(&creature).unwrap().bump_incarnation();

        let after = derive_views(&state, Some(PlayerId(0)));
        let slot = &after.stack_entry_details[&entry_id].targets[0];
        assert_eq!(slot.target, TargetRef::Object(creature));
        assert_eq!(slot.label, "Grizzly Bears");
        assert!(
            !slot.current,
            "the equipment's live pin must not stand in for the stale creature pin"
        );
        let wire = serde_json::to_value(&after).expect("the derived views serialize");
        assert_eq!(
            wire["stack_entry_details"][entry_id.0.to_string()]["targets"][0]["current"],
            serde_json::json!(false),
        );
    }

    /// `stack_entry_detail` publishes the typed template behind `kind_label`
    /// for ability entries, numbered exactly as the label is, and nothing for
    /// spells or keyword actions. The numbered entry is stamped by the real
    /// activation path (`GameAction::ActivateAbility`).
    #[test]
    fn stack_entry_details_publish_structured_ability_kind_beside_kind_label() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::actions::GameAction;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario
            .add_creature_from_oracle(
                P0,
                "Twin Pumper",
                2,
                2,
                "{0}: This creature gets +1/+1 until end of turn.\n{0}: This creature gets +0/+1 until end of turn.",
            )
            .id();
        let mut runner = scenario.build();
        let second = runner.state().objects[&source]
            .abilities
            .iter()
            .enumerate()
            .filter(|(_, ability)| ability.cost.is_some())
            .nth(1)
            .map(|(index, _)| index)
            .expect("the fixture has two activated abilities");
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: second,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .expect("activate the second ability");

        let activated = runner
            .state()
            .stack
            .back()
            .expect("the activation is on the stack")
            .clone();
        let StackEntryKind::ActivatedAbility { ability, .. } = &activated.kind else {
            panic!("the top stack entry is the activated ability");
        };
        assert_eq!(
            ability.ability_index,
            Some(second),
            "the activation path stamps the printed ability index"
        );

        let state = runner.state_mut();
        let inert = |source: ObjectId| {
            ResolvedAbility::new(
                Effect::unimplemented("inert", "inert fixture effect"),
                Vec::new(),
                source,
                PlayerId(0),
            )
        };
        let trigger = create_object(
            state,
            CardId(91),
            PlayerId(0),
            "Trigger".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: trigger,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: source,
                ability: Box::new(inert(source)),
                condition: None,
                trigger_event: None,
                description: None,
                source_name: "Twin Pumper".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });
        let unnumbered = create_object(
            state,
            CardId(92),
            PlayerId(0),
            "Unnumbered".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: unnumbered,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(inert(source)),
            },
        });
        let spell = create_object(
            state,
            CardId(93),
            PlayerId(0),
            "Spell".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(93),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let equipment = create_object(
            state,
            CardId(94),
            PlayerId(0),
            "Equipment".to_string(),
            Zone::Battlefield,
        );
        let equip = create_object(
            state,
            CardId(95),
            PlayerId(0),
            "Equip".to_string(),
            Zone::Stack,
        );
        state.stack.push_back(StackEntry {
            id: equip,
            source_id: equipment,
            controller: PlayerId(0),
            kind: StackEntryKind::KeywordAction {
                action: KeywordAction::equip(&state.objects[&equipment], &state.objects[&source]),
            },
        });

        let views = derive_views(runner.state(), Some(P0));
        let details = &views.stack_entry_details;

        let numbered = &details[&activated.id];
        assert_eq!(
            numbered.ability_kind,
            Some(StackAbilityKindView::Activated {
                number: NonZeroUsize::new(second + 1),
            }),
            "the numbered activated entry carries its 1-based printed position"
        );
        assert_eq!(
            numbered.kind_label,
            format!("Activated ability {}", second + 1)
        );

        assert_eq!(
            details[&trigger].ability_kind,
            Some(StackAbilityKindView::Triggered)
        );
        assert_eq!(details[&trigger].kind_label, "Triggered ability");

        assert_eq!(
            details[&unnumbered].ability_kind,
            Some(StackAbilityKindView::Activated { number: None }),
            "an activated ability with no printed index stays unnumbered"
        );
        assert_eq!(details[&unnumbered].kind_label, "Activated ability");

        assert_eq!(details[&spell].kind_label, "Spell");
        assert_eq!(details[&spell].ability_kind, None);
        assert_eq!(details[&equip].kind_label, "Equip");
        assert_eq!(
            details[&equip].ability_kind, None,
            "keyword actions are labelled by their keyword, not an ability template"
        );

        for detail in details.values() {
            if let Some(kind) = detail.ability_kind {
                assert_eq!(
                    kind.english_label(),
                    detail.kind_label,
                    "kind_label is derived from the typed ability kind"
                );
            }
        }

        let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P0)))
            .expect("serialize client game state");
        let wire_details = &wire["derived"]["stack_entry_details"];
        assert_eq!(
            wire_details[activated.id.0.to_string()]["ability_kind"],
            serde_json::json!({"type": "Activated", "data": {"number": second + 1}}),
        );
        assert_eq!(
            wire_details[unnumbered.0.to_string()]["ability_kind"],
            serde_json::json!({"type": "Activated", "data": {}}),
        );
        assert_eq!(
            wire_details[trigger.0.to_string()]["ability_kind"],
            serde_json::json!({"type": "Triggered"}),
        );
        let spell_wire = wire_details[spell.0.to_string()]
            .as_object()
            .expect("the spell has a stack detail");
        assert_eq!(spell_wire["kind_label"], "Spell");
        assert!(
            !spell_wire.contains_key("ability_kind"),
            "entries without an ability template omit the key"
        );

        let decoded: DerivedViews =
            serde_json::from_value(wire["derived"].clone()).expect("decode derived views");
        assert_eq!(
            decoded.stack_entry_details[&activated.id].ability_kind, numbered.ability_kind,
            "the structured kind round-trips through the client wire"
        );
    }

    #[test]
    fn pending_modal_spell_details_survive_filtering_and_client_wire_round_trip() {
        let mut state = GameState::new_two_player(42);
        let spell = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Brotherhood's End".to_string(),
            Zone::Stack,
        );
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Sol Ring".to_string(),
            Zone::Battlefield,
        );
        state.stack.push_back(StackEntry {
            id: spell,
            source_id: spell,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 0,
            },
        });
        let mut pending_ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "destroy".to_string(),
                description: None,
            },
            vec![TargetRef::Object(target)],
            spell,
            PlayerId(0),
        );
        pending_ability.selected_mode_labels = vec![
            "Brotherhood's End deals 3 damage to each creature and each planeswalker.".to_string(),
        ];
        state.waiting_for = WaitingFor::ModeChoice {
            player: PlayerId(0),
            modal: ModalChoice::default(),
            pending_cast: Box::new(PendingCast::new(
                spell,
                CardId(1),
                pending_ability,
                ManaCost::NoCost,
            )),
            unavailable_modes: Vec::new(),
        };

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        let json = serde_json::to_string(&ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(PlayerId(1)),
        ))
        .expect("serialize filtered opponent view");
        // A `wrap_filtered` payload is a viewer projection; decode only the `derived`
        // half, which is the half this test asserts on.
        let wire: serde_json::Value =
            serde_json::from_str(&json).expect("deserialize filtered client wire");
        let derived: DerivedViews = serde_json::from_value(wire["derived"].clone())
            .expect("deserialize filtered derived views");
        let details = derived
            .stack_entry_details
            .get(&spell)
            .expect("public pending spell has stack details");

        assert!(
            details.is_pending,
            "the engine marks the matching entry pending"
        );
        assert_eq!(
            details.selected_mode_labels,
            ["Brotherhood's End deals 3 damage to each creature and each planeswalker."],
            "the public selected mode reaches an opponent through filtering and the client wrapper",
        );
        assert_eq!(details.targets[0].label, "Sol Ring");
    }

    #[test]
    fn stack_entry_display_selected_modes_are_wire_compatible_and_cloneable() {
        let empty = StackEntryDisplay {
            source_name: "Spell".to_string(),
            token_image_ref: None,
            printing: Default::default(),
            printed_ref: None,
            kind_label: "Spell".to_string(),
            ability_kind: None,
            ability_description: None,
            selected_mode_labels: Vec::new(),
            is_pending: false,
            is_copy: false,
            targets: Vec::new(),
            paid: Vec::new(),
            trigger_context: Vec::new(),
            provenance: None,
            controller: PlayerId(0),
        };
        let empty_json = serde_json::to_string(&empty).expect("serialize empty display");
        assert!(
            !empty_json.contains("selected_mode_labels")
                && !empty_json.contains("is_pending")
                && !empty_json.contains("is_copy"),
            "empty additions must preserve the legacy wire shape",
        );
        assert!(
            !empty_json.contains("ability_kind"),
            "an entry without an ability template must not emit `ability_kind`",
        );
        let legacy: StackEntryDisplay =
            serde_json::from_str(r#"{"source_name":"Spell","kind_label":"Spell"}"#)
                .expect("legacy display payload deserializes");
        assert!(legacy.selected_mode_labels.is_empty());
        assert!(!legacy.is_pending);
        assert!(!legacy.is_copy);
        assert!(legacy.ability_kind.is_none());

        let mut selected = empty;
        selected.selected_mode_labels = vec!["Choose this mode.".to_string()];
        selected.is_pending = true;
        selected.is_copy = true;
        let copied = selected.clone();
        let selected_json = serde_json::to_string(&selected).expect("serialize selected modes");
        assert!(selected_json.contains("selected_mode_labels"));
        assert!(selected_json.contains("\"is_copy\":true"));
        assert_eq!(
            copied, selected,
            "derived display copies retain selected modes"
        );
    }

    #[test]
    fn damage_context_checks_both_incarnations_independently() {
        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            P0,
            "Prodigal Sorcerer".into(),
            Zone::Battlefield,
        );
        let target_id = create_object(
            &mut state,
            CardId(2),
            P1,
            "Grizzly Bears".into(),
            Zone::Battlefield,
        );
        let source_stamp = state.objects[&source_id].incarnation;
        let target_stamp = state.objects[&target_id].incarnation;
        state
            .damage_dealt_this_turn
            .push_back(crate::types::game_state::DamageRecord {
                source_id,
                source_incarnation: Some(source_stamp),
                target: TargetRef::Object(target_id),
                target_incarnation: Some(target_stamp),
                amount: 1,
                ..Default::default()
            });
        let damage = |source_incarnation, target_incarnation| GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            source_incarnation: Some(source_incarnation),
            target: TargetRef::Object(target_id),
            target_incarnation,
            amount: 1,
            is_combat: false,
            excess: 0,
        };
        for (source_incarnation, target_incarnation, source, recipient) in [
            (
                source_stamp,
                None,
                Some("Prodigal Sorcerer"),
                Some("Grizzly Bears"),
            ),
            (
                source_stamp + 1,
                Some(target_stamp),
                None,
                Some("Grizzly Bears"),
            ),
            (
                source_stamp,
                Some(target_stamp + 1),
                Some("Prodigal Sorcerer"),
                None,
            ),
            (source_stamp + 1, None, None, None),
        ] {
            let event = damage(source_incarnation, target_incarnation);
            assert_eq!(
                trigger_event_display(&state, &event),
                Some(TriggerContextDisplay {
                    event: TriggerContextEvent::DamageDealt {
                        source: source.map(str::to_owned),
                        recipient: DamageRecipientView::Object(recipient.map(str::to_owned)),
                        amount: 1,
                        kind: DamageKind::Noncombat,
                    },
                    object_id: source.map(|_| source_id),
                    player: None,
                })
            );
        }
        state.objects.get_mut(&source_id).unwrap().name.clear();
        state.objects.get_mut(&target_id).unwrap().name = "  ".into();
        let event = damage(source_stamp, Some(target_stamp));
        let row = trigger_event_display(&state, &event).unwrap();
        assert_eq!(row.object_id, Some(source_id));
        assert!(matches!(
            row.event,
            TriggerContextEvent::DamageDealt {
                source: None,
                recipient: DamageRecipientView::Object(None),
                ..
            }
        ));
    }

    #[test]
    fn hand_and_library_arrival_names_are_viewer_specific() {
        let mut state = GameState::new_two_player(42);
        let owner = PlayerId(1);
        let id = create_object(
            &mut state,
            CardId(2),
            owner,
            "Memnite".into(),
            Zone::Library,
        );
        let arrival = |state: &mut GameState, to| {
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(state, id, to, &mut events);
            events
                .into_iter()
                .find(|e| matches!(e, GameEvent::ZoneChanged { .. }))
                .unwrap()
        };
        let event = arrival(&mut state, Zone::Hand);
        for (viewer, card) in [
            (owner, TriggerCardView::Named("Memnite".into())),
            (PlayerId(0), TriggerCardView::Hidden),
        ] {
            let filtered = filter_state_for_viewer(&state, viewer);
            let row = trigger_event_display(&filtered, &event).unwrap();
            assert_eq!(
                row.event,
                TriggerContextEvent::ZoneChanged {
                    card,
                    from: Some(Zone::Library),
                    to: Zone::Hand
                }
            );
            assert_eq!(row.player, Some(owner));
        }

        arrival(&mut state, Zone::Graveyard);
        let event = arrival(&mut state, Zone::Library);
        let expected = TriggerContextEvent::ZoneChanged {
            card: TriggerCardView::Hidden,
            from: Some(Zone::Graveyard),
            to: Zone::Library,
        };
        for viewer in [Some(owner), Some(P0), None] {
            let filtered = match viewer {
                Some(player) => filter_state_for_viewer(&state, player),
                None => filter_state_for_unseated_viewer(&state),
            };
            assert_eq!(
                trigger_event_display(&filtered, &event).unwrap().event,
                expected
            );
        }

        // Once the card leaves, only the destination identifies this as a hidden arrival.
        arrival(&mut state, Zone::Graveyard);
        let row = trigger_event_display(&filter_state_for_viewer(&state, owner), &event).unwrap();
        assert_eq!(row.object_id, None);
        assert_eq!(row.event, expected);
    }

    #[test]
    fn derive_views_uses_filtered_names_for_trigger_context() {
        let mut state = GameState::new_two_player(42);
        let trigger_source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Watcher".to_string(),
            Zone::Battlefield,
        );
        let hidden_card = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Secret Card".to_string(),
            Zone::Library,
        );
        let trigger_event = GameEvent::ZoneChanged {
            object_id: hidden_card,
            from: Some(Zone::Library),
            to: Zone::Hand,
            record: Box::new(ZoneChangeRecord {
                departed_face_down: None,
                object_id: hidden_card,
                name: "Secret Card".to_string(),
                core_types: Vec::new(),
                subtypes: Vec::new(),
                supertypes: Vec::new(),
                keywords: Vec::new(),
                trigger_definitions: Vec::new(),
                trigger_source_context: None,
                departure_copy: None,
                pile_hand_controller: None,
                power: (None).into(),
                toughness: (None).into(),
                base_power: (None).into(),
                base_toughness: (None).into(),
                colors: Vec::new(),
                mana_value: 0,
                controller: PlayerId(1),
                owner: PlayerId(1),
                library_pile_seat: Default::default(),
                arrival: crate::types::game_state::ArrivalIdentity {
                    owner: PlayerId(1),
                    controller: PlayerId(1),
                },
                from_zone: Some(Zone::Library),
                cast_from_zone: None,
                played_from_zone: None,
                to_zone: Zone::Hand,
                attachments: Vec::new(),
                linked_exile_snapshot: Vec::new(),
                is_token: false,
                combat_status: Default::default(),
                block_pairs: Vec::new(),
                co_departed: Vec::new(),
                co_entered: Vec::new(),
                instruction_lead: None,
                attached_to: None,
                entered_incarnation: None,
                turn_zone_change_index: 0,
                recorded_turn_number: 0,
                is_suspected: false,
                was_prepared: false,
                departure: crate::types::game_state::ZoneDeparture::Moved,
            }),
        };
        let ability = ResolvedAbility::new(
            Effect::Unimplemented {
                name: "trigger".to_string(),
                description: None,
            },
            Vec::new(),
            trigger_source,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: ObjectId(900),
            source_id: trigger_source,
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: trigger_source,
                ability: Box::new(ability),
                condition: None,
                trigger_event: Some(trigger_event.clone()),
                description: Some("hidden-zone trigger".to_string()),
                source_name: "Watcher".to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        });

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let mut views = derive_views(&filtered, None);
        let details = views
            .stack_entry_details
            .remove(&ObjectId(900))
            .expect("trigger details are present");
        let expected = TriggerContextEvent::ZoneChanged {
            card: TriggerCardView::Hidden,
            from: Some(Zone::Library),
            to: Zone::Hand,
        };
        assert_eq!(details.trigger_context[0].event, expected);
        assert!(!serde_json::to_string(&details.trigger_context)
            .unwrap()
            .contains("Secret Card"));

        // CR 400.2 + CR 402.3: each serialized event carrier and its derived
        // display must honor the same hidden-object decision for seated and
        // unseated observers.
        let reveal = |card_names| GameEvent::CardsRevealed {
            player: P0,
            card_ids: vec![],
            card_names,
            occurrences: vec![],
        };
        for name in ["", "  "] {
            assert_eq!(trigger_card_view(name), TriggerCardView::Unknown);
            let row = trigger_event_display(&state, &reveal(vec![name.into()])).unwrap();
            assert_eq!(
                row.event,
                TriggerContextEvent::CardsRevealed {
                    cards: RevealedCardsView::Count(1),
                }
            );
        }
        state.stack_trigger_event_batches.insert(
            ObjectId(900),
            vec![
                trigger_event.clone(),
                reveal(vec![]),
                reveal(vec!["Memnite".into()]),
            ],
        );
        let rows = stack_trigger_context(&state, state.stack.front().unwrap());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].event, expected);
        assert_eq!(
            rows[1],
            TriggerContextDisplay {
                event: TriggerContextEvent::CardsRevealed {
                    cards: RevealedCardsView::Named("Memnite".into())
                },
                object_id: None,
                player: Some(P0),
            }
        );
        state.resolving_stack_entry = state.stack.front().cloned();
        state.current_trigger_event = Some(trigger_event.clone());
        state.current_trigger_events.push(trigger_event);
        for viewer in [None, Some(PlayerId(0))] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer))
                .expect("serialize client envelope");
            assert!(
                !wire.to_string().contains("Secret Card"),
                "client envelope must not reveal the library card to {viewer:?}"
            );
            assert_eq!(
                wire["derived"]["stack_entry_details"]["900"]["trigger_context"][0]["event"],
                serde_json::to_value(&expected).unwrap()
            );
        }
    }

    /// Wire-format round-trip: the JSON produced from `ClientGameStateRef`
    /// must deserialize cleanly into `ClientGameState`. This guarantees the
    /// frontend's hand-maintained TypeScript type can consume what the
    /// WASM boundary produces.
    #[test]
    fn client_game_state_roundtrips_through_json() {
        let mut state = setup_commander_game(2);
        let cmd = create_object(
            &mut state,
            CardId(3001),
            PlayerId(1),
            "Roundtrip Cmdr".into(),
            Zone::Command,
        );
        state.objects.get_mut(&cmd).unwrap().is_commander = true;
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(0),
            commander: cmd,
            damage: 14,
        });

        let wrapped = ClientGameStateRef::wrap(&state, None);
        let json = serde_json::to_string(&wrapped).expect("serialize");
        let round: ClientGameState = serde_json::from_str(&json).expect("deserialize");
        let from_p1 = round
            .derived
            .commander_damage_by_attacker
            .get(&PlayerId(1))
            .expect("P1 entry survives round-trip");
        assert_eq!(from_p1[0].damage, 14);
    }

    #[test]
    fn client_wire_omits_private_delayed_trigger_authority() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(3_002),
            PlayerId(0),
            "Delayed source".into(),
            Zone::Battlefield,
        );
        let provenance = DelayedTriggerOrigin {
            token: DelayedTriggerToken(17),
            instance: DelayedTriggerInstanceId(23),
            source_id: source,
            offer_id: None,
        };
        state.next_delayed_trigger_token = 18;
        state.next_delayed_trigger_instance = 24;
        state.delayed_triggers.push(DelayedTrigger {
            condition: DelayedTriggerCondition::AtNextPhase {
                phase: Phase::Upkeep,
            },
            ability: Box::new(ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "client-wire fixture".into(),
                    description: None,
                },
                Vec::new(),
                source,
                PlayerId(0),
            )),
            controller: PlayerId(0),
            source_id: source,
            one_shot: true,
            kind: DelayedTriggerKind::Ordinary,
            provenance: crate::types::identifiers::DelayedInstallIdentity::ReceiptEligible(
                provenance,
            ),
        });
        state
            .stack_trigger_firings
            .insert(ObjectId(999), TriggerFiring::ReceiptEligible(provenance));
        state.resolving_trigger_firing = Some(TriggerFiring::ReceiptEligible(provenance));
        let delayed_pending_context = || {
            PendingTriggerContext::delayed_for_test(
                PendingTrigger {
                    source_id: source,
                    controller: PlayerId(0),
                    condition: None,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::Unimplemented {
                            name: "delayed queue fixture".into(),
                            description: None,
                        },
                        Vec::new(),
                        source,
                        PlayerId(0),
                    )),
                    timestamp: 0,
                    target_constraints: Vec::new(),
                    distribute: None,
                    trigger_event: None,
                    modal: None,
                    mode_abilities: Vec::new(),
                    description: None,
                    may_trigger_origin: None,
                    subject_match_count: None,
                    damage_total: None,
                    die_result: None,
                    provenance: None,
                },
                provenance,
            )
        };
        state.pending_trigger = Some(Box::new(delayed_pending_context().pending));
        state.pending_trigger_firing = Some(TriggerFiring::ReceiptEligible(provenance));
        state.deferred_triggers.push(delayed_pending_context());
        state.pending_trigger_order = Some(crate::types::game_state::PendingTriggerOrder {
            groups: vec![TriggerOrderGroup {
                controller: PlayerId(0),
                triggers: vec![delayed_pending_context()],
                ordered: false,
            }],
            resume_after_ordering: None,
        });

        let persisted = serde_json::to_value(&state).expect("serialize trusted state");
        assert_eq!(persisted["next_delayed_trigger_token"], 18);
        assert_eq!(persisted["next_delayed_trigger_instance"], 24);
        assert_eq!(
            persisted["delayed_triggers"][0]["provenance"]["ReceiptEligible"]["token"],
            17
        );
        assert!(persisted["stack_trigger_firings"].is_object());
        assert_eq!(
            persisted["resolving_trigger_firing"]["ReceiptEligible"]["instance"],
            23,
        );
        assert_eq!(
            persisted["pending_trigger_firing"]["ReceiptEligible"]["token"], 17,
            "test precondition: trusted persistence retains active delayed authority"
        );
        assert_eq!(
            persisted["deferred_triggers"][0]["firing"]["ReceiptEligible"]["token"], 17,
            "test precondition: trusted persistence retains delayed queue authority"
        );
        assert_eq!(
            persisted["pending_trigger_order"]["groups"][0]["triggers"][0]["firing"]
                ["ReceiptEligible"]["instance"],
            23,
            "test precondition: trusted ordering queue retains delayed authority"
        );

        let client = serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
            .expect("serialize client state");
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let filtered_client = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(PlayerId(0)),
        ))
        .expect("serialize filtered client state");

        // BOTH wires are refused for the SAME reason: client redaction drops
        // `pending_trigger_firing` while `pending_trigger` stands. The
        // `viewer_projection` marker rides along on the filtered wire but does NOT
        // refuse here — this is the transport decode path, which carries projections
        // on purpose. The marker only refuses on the persistence ingress; see
        // `tests/integration/viewer_projection_ingest_gate.rs`.
        for client_state in [&client["state"], &filtered_client["state"]] {
            let error = serde_json::from_value::<GameState>(client_state.clone())
                .expect_err("redacted client state must not restore as trusted authority");
            assert!(
                error
                    .to_string()
                    .contains("pending trigger has no firing carrier"),
                "client redaction must fail only because it removes private trigger \
                 authority: {error}"
            );
            for private_field in [
                "next_delayed_trigger_token",
                "next_delayed_trigger_instance",
                "pending_trigger_firing",
                "stack_trigger_firings",
                "resolving_trigger_firing",
                "resolved_rules_journal",
            ] {
                assert!(
                    client_state.get(private_field).is_none(),
                    "client wire must omit {private_field}"
                );
            }
            assert!(
                client_state["delayed_triggers"][0]
                    .get("provenance")
                    .is_none(),
                "client wire must omit delayed-trigger provenance"
            );
            for contexts in [
                &client_state["deferred_triggers"],
                &client_state["pending_trigger_order"]["groups"][0]["triggers"],
            ] {
                let contexts = contexts.as_array().expect("nonempty trigger queue");
                assert!(
                    !contexts.is_empty(),
                    "test precondition: trigger queue must remain present"
                );
                for context in contexts {
                    assert!(
                        context.get("firing").is_none(),
                        "client wire must omit delayed firing classification"
                    );
                    let context = context.to_string();
                    assert!(
                        !context.contains("\"token\"") && !context.contains("\"instance\""),
                        "client queue must omit delayed authority: {context}"
                    );
                }
            }
        }
    }

    /// A paid cast during resolution is a public prompt, but its cleanup owner
    /// and delayed-trigger receipts are server-only capabilities. Both the
    /// direct WASM wire and the server viewer projection must drop them without
    /// changing the authoritative offer.
    #[test]
    fn paid_cast_cleanup_authority_never_reaches_direct_or_viewer_wires() {
        use crate::types::ability::{
            ResolutionCastCleanup, ResolutionCastDelayedTriggerReceipt, ResolutionCastFacePolicy,
            ResolutionCastSuccessAction, ResolutionMvRejectAction,
        };
        use crate::types::game_state::CastOfferKind;
        use crate::types::identifiers::ResolutionCastOfferId;

        let owner = PlayerId(0);
        let observer = PlayerId(1);
        let offer_id = ResolutionCastOfferId(73);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(3_003),
            owner,
            "Paid-cast source".into(),
            Zone::Battlefield,
        );
        let hit_card = create_object(
            &mut state,
            CardId(3_004),
            owner,
            "Paid-cast hit".into(),
            Zone::Graveyard,
        );
        state.next_resolution_cast_offer_id = 74;
        state.waiting_for = WaitingFor::CastOffer {
            player: owner,
            kind: CastOfferKind::GraveyardPaidCast {
                hit_card,
                mana_spend_permission: None,
                graveyard_replacement: None,
                enters_with_modifications: Default::default(),
                cast_transformed: false,
                additional_cost: None,
                cleanup: ResolutionCastCleanup {
                    source_id: source,
                    offer_id: Some(offer_id),
                    face_policy: ResolutionCastFacePolicy::new(
                        TargetFilter::Any,
                        source,
                        owner,
                        None,
                    ),
                    exiled_misses: Vec::new(),
                    reject_action: ResolutionMvRejectAction::RemainExiled,
                    success_action: ResolutionCastSuccessAction::BottomMisses,
                    delayed_trigger_receipts: vec![ResolutionCastDelayedTriggerReceipt {
                        offer_id,
                        token: DelayedTriggerToken(37),
                        instance: DelayedTriggerInstanceId(41),
                        source_id: source,
                    }],
                    indicated_action: None,
                },
                alternative_cost: None,
            },
        };

        let trusted = serde_json::to_value(&state).expect("trusted state serializes");
        let trusted_cleanup = &trusted["waiting_for"]["data"]["kind"]["cleanup"];
        assert_eq!(trusted["next_resolution_cast_offer_id"], 74);
        assert_eq!(trusted_cleanup["offer_id"], 73);
        assert_eq!(
            trusted_cleanup["delayed_trigger_receipts"][0]["offer_id"], 73,
            "test precondition: trusted state retains both cleanup authorities"
        );

        let owner_view = crate::game::visibility::filter_state_for_viewer(&state, owner);
        let observer_view = crate::game::visibility::filter_state_for_viewer(&state, observer);
        for (label, view) in [("owner", &owner_view), ("observer", &observer_view)] {
            assert_eq!(view.next_resolution_cast_offer_id, 0);
            let WaitingFor::CastOffer {
                player,
                kind:
                    CastOfferKind::GraveyardPaidCast {
                        hit_card: projected_hit,
                        cleanup,
                        ..
                    },
            } = &view.waiting_for
            else {
                panic!("{label} projection must retain the paid cast prompt");
            };
            assert_eq!(*player, owner);
            assert_eq!(*projected_hit, hit_card);
            assert_eq!(cleanup.offer_id, None);
            assert!(cleanup.delayed_trigger_receipts.is_empty());
        }

        let projections = [
            (
                "direct",
                serde_json::to_value(ClientGameStateRef::wrap(&state, None))
                    .expect("direct client wire serializes"),
            ),
            (
                "viewer owner",
                serde_json::to_value(ClientGameStateRef::wrap_filtered(
                    &state,
                    &owner_view,
                    Some(owner),
                ))
                .expect("owner viewer wire serializes"),
            ),
            (
                "viewer observer",
                serde_json::to_value(ClientGameStateRef::wrap_filtered(
                    &state,
                    &observer_view,
                    Some(observer),
                ))
                .expect("observer viewer wire serializes"),
            ),
        ];
        for (label, projection) in projections {
            let client_state = &projection["state"];
            let cleanup = &client_state["waiting_for"]["data"]["kind"]["cleanup"];
            assert_eq!(client_state["waiting_for"]["type"], "CastOffer");
            assert_eq!(client_state["waiting_for"]["data"]["player"], owner.0);
            assert_eq!(
                client_state["waiting_for"]["data"]["kind"]["hit_card"],
                hit_card.0
            );
            assert!(
                cleanup.get("offer_id").is_none()
                    && cleanup.get("delayed_trigger_receipts").is_none(),
                "{label} wire must not carry paid-offer cleanup authority: {cleanup}"
            );
            assert!(
                client_state.get("next_resolution_cast_offer_id").is_none(),
                "{label} client wire must not carry the paid-offer allocator"
            );
        }

        let WaitingFor::CastOffer {
            kind: CastOfferKind::GraveyardPaidCast { cleanup, .. },
            ..
        } = &state.waiting_for
        else {
            panic!("projection must not alter the authoritative offer");
        };
        assert_eq!(state.next_resolution_cast_offer_id, 74);
        assert_eq!(cleanup.offer_id, Some(offer_id));
        assert_eq!(cleanup.delayed_trigger_receipts.len(), 1);
    }

    /// The loop-decision tally is engine loop-detection authority, so neither
    /// the direct WASM wire nor the server transport's viewer projection carries it.
    #[test]
    fn loop_decision_tally_never_reaches_direct_or_viewer_wires() {
        let mut state = GameState::new_two_player(42);
        state.loop_decision_tally.optional = 3;
        state.loop_decision_tally.trigger_order = 2;

        let trusted = serde_json::to_value(&state).expect("trusted state serializes");
        assert!(
            trusted.get("loop_decision_tally").is_some(),
            "reach: the trusted state carries the tally"
        );
        let direct = client_state_wire_value(&state).expect("direct client wire serializes");
        assert!(
            direct.get("loop_decision_tally").is_none(),
            "the direct client wire must not carry the tally"
        );
        let server = serde_json::to_value(crate::game::visibility::filter_state_for_viewer(
            &state,
            PlayerId(1),
        ))
        .expect("the viewer projection serializes");
        assert!(
            server.get("loop_decision_tally").is_none(),
            "the server transport's projection must not carry the tally"
        );
    }

    /// A persisted state keeps a non-default tally across a reload and omits a default one.
    #[test]
    fn loop_decision_tally_round_trips_and_default_is_omitted() {
        let mut state = GameState::new_two_player(42);
        let fresh = serde_json::to_value(&state).expect("trusted state serializes");
        assert!(fresh.get("loop_decision_tally").is_none());
        let reloaded: GameState = serde_json::from_value(fresh).expect("default tally reloads");
        assert_eq!(reloaded.loop_decision_tally, Default::default());

        state.loop_decision_tally.decision = 5;
        state.loop_decision_tally.replacement_order = 1;
        let raw = serde_json::to_value(&state).expect("trusted state serializes");
        assert!(raw.get("loop_decision_tally").is_some());
        let reloaded: GameState = serde_json::from_value(raw).expect("tally reloads");
        assert_eq!(reloaded.loop_decision_tally, state.loop_decision_tally);
    }

    /// Once a paid resolution offer is accepted, its cleanup moves onto the
    /// card's temporary permission. It stays private through both the modal
    /// face election and the manual mana-payment continuation.
    #[test]
    fn paid_cast_cleanup_authority_never_reaches_continuation_wires() {
        use crate::types::ability::{
            CastingPermission, ExileGrantCostProvenance, ResolutionCastCleanup,
            ResolutionCastDelayedTriggerReceipt, ResolutionCastFacePolicy,
            ResolutionCastSuccessAction, ResolutionMvRejectAction,
        };
        use crate::types::game_state::{CastPaymentMode, CastingPermissionIndex};
        use crate::types::identifiers::ResolutionCastOfferId;

        let owner = PlayerId(0);
        let offer_id = ResolutionCastOfferId(74);
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(3_013),
            owner,
            "Paid-cast source".into(),
            Zone::Battlefield,
        );
        let hit_card = create_object(
            &mut state,
            CardId(3_014),
            owner,
            "Paid-cast hit".into(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&hit_card)
            .unwrap()
            .casting_permissions = vec![CastingPermission::ExileWithAltCost {
            cost: ManaCost::SelfManaCost,
            cost_provenance: ExileGrantCostProvenance::NormalCost,
            cast_transformed: false,
            constraint: None,
            granted_to: Some(owner),
            resolution_cleanup: Some(ResolutionCastCleanup {
                source_id: source,
                offer_id: Some(offer_id),
                face_policy: ResolutionCastFacePolicy::new(TargetFilter::Any, source, owner, None),
                exiled_misses: Vec::new(),
                reject_action: ResolutionMvRejectAction::RemainExiled,
                success_action: ResolutionCastSuccessAction::BottomMisses,
                delayed_trigger_receipts: vec![ResolutionCastDelayedTriggerReceipt {
                    offer_id,
                    token: DelayedTriggerToken(38),
                    instance: DelayedTriggerInstanceId(42),
                    source_id: source,
                }],
                indicated_action: None,
            }),
            duration: None,
            source_id: None,
            graveyard_replacement: None,
            enters_with_counter: None,
            enters_with_modifications: Default::default(),
            mana_spend_permission: None,
            cast_cost_modifier: None,
            single_use_group: None,
            alt_ability_cost: None,
        }];

        let mut modal_state = state.clone();
        modal_state.waiting_for = WaitingFor::ModalFaceChoice {
            player: owner,
            object_id: hit_card,
            card_id: CardId(3_014),
            payment_mode: CastPaymentMode::Manual,
            resolution_additional_cost: None,
        };
        let mut mana_payment_state = state;
        mana_payment_state.waiting_for = WaitingFor::ManaPayment {
            player: owner,
            convoke_mode: None,
        };
        let mut pending = PendingCast::new(
            hit_card,
            CardId(3_014),
            ResolvedAbility::new(Effect::NoOp, Vec::new(), hit_card, owner),
            ManaCost::SelfManaCost,
        )
        .with_payment_mode(CastPaymentMode::Manual);
        pending.origin_zone = Zone::Graveyard;
        pending.casting_permission_index = Some(CastingPermissionIndex(0));
        mana_payment_state.pending_cast = Some(Box::new(pending));

        for (stage, stage_state) in [
            ("modal face choice", modal_state),
            ("manual mana payment", mana_payment_state),
        ] {
            let authoritative =
                serde_json::to_value(&stage_state).expect("trusted continuation state serializes");
            let trusted_cleanup = &authoritative["objects"][hit_card.0.to_string()]
                ["casting_permissions"][0]["resolution_cleanup"];
            assert_eq!(trusted_cleanup["offer_id"], offer_id.0);
            assert_eq!(
                trusted_cleanup["delayed_trigger_receipts"][0]["offer_id"], offer_id.0,
                "{stage} precondition: authoritative permission retains cleanup authority"
            );

            let viewer_state =
                crate::game::visibility::filter_state_for_viewer(&stage_state, owner);
            let Some(CastingPermission::ExileWithAltCost {
                resolution_cleanup: Some(cleanup),
                ..
            }) = viewer_state.objects[&hit_card].casting_permissions.first()
            else {
                panic!("{stage} viewer projection must retain the continuation permission");
            };
            assert_eq!(cleanup.offer_id, None);
            assert!(cleanup.delayed_trigger_receipts.is_empty());

            for (wire, projection) in [
                (
                    "direct",
                    serde_json::to_value(ClientGameStateRef::wrap(&stage_state, None))
                        .expect("direct continuation wire serializes"),
                ),
                (
                    "viewer",
                    serde_json::to_value(ClientGameStateRef::wrap_filtered(
                        &stage_state,
                        &viewer_state,
                        Some(owner),
                    ))
                    .expect("viewer continuation wire serializes"),
                ),
                (
                    // `wrap_filtered` takes any `&GameState`; this entry hands it the unprojected one.
                    "unprojected wrap_filtered",
                    serde_json::to_value(ClientGameStateRef::wrap_filtered(
                        &stage_state,
                        &stage_state,
                        Some(owner),
                    ))
                    .expect("unprojected wrap_filtered wire serializes"),
                ),
            ] {
                let client_state = &projection["state"];
                let object = client_state["objects"]
                    .get(hit_card.0.to_string())
                    .expect("cast card remains projected");
                let cleanup = &object["casting_permissions"][0]["resolution_cleanup"];
                assert!(
                    cleanup.get("offer_id").is_none()
                        && cleanup.get("delayed_trigger_receipts").is_none(),
                    "{stage} {wire} wire must omit permission cleanup authority: {cleanup}"
                );
            }

            assert_eq!(
                serde_json::to_value(&stage_state).expect("authoritative state serializes"),
                authoritative,
                "{stage} projections must not alter authoritative state"
            );
        }
    }

    /// CR 303.4 + CR 702.5: A Player-attached Aura on the battlefield must
    /// surface in `auras_attached_to_player` keyed by the host player. The
    /// frontend has no other channel for this — the FE doesn't (and per
    /// CLAUDE.md, must not) scan the battlefield itself for player-host
    /// attachments. Object-host attachments must NOT appear here; those
    /// route through `GameObject::attachments` on the host.
    #[test]
    fn derive_views_surfaces_auras_attached_to_player() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let curse = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Curse of Opulence".into(),
            Zone::Battlefield,
        );
        // Only Auras may have a Player host (mirrors `attach_to_player`'s
        // CR 303.4 gate). Mark the subtype so a future tightening that
        // double-checks at the derive layer wouldn't yank this entry.
        state
            .objects
            .get_mut(&curse)
            .unwrap()
            .card_types
            .subtypes
            .push("Aura".to_string());
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));
        // `create_object` already added `curse` to `state.battlefield`
        // through `add_to_zone(Zone::Battlefield)` — no manual push needed
        // (a duplicate push would surface as duplicate entries in the
        // derived view's per-player Vec, which the assertion catches).

        // Object-host control: a hypothetical Aura attached to a creature
        // must NOT leak into the player map.
        let creature = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "A Creature".into(),
            Zone::Battlefield,
        );
        let aura_on_creature = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Some Aura".into(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&aura_on_creature)
            .unwrap()
            .card_types
            .subtypes
            .push("Aura".to_string());
        state
            .objects
            .get_mut(&aura_on_creature)
            .unwrap()
            .attached_to = Some(AttachTarget::Object(creature));
        // No manual battlefield pushes — `create_object` did it for both.

        let views = derive_views(&state, None);
        let p1_auras = views
            .auras_attached_to_player
            .get(&PlayerId(1))
            .expect("P1 should appear as an Aura host");
        assert_eq!(p1_auras, &vec![curse], "Curse must be the only entry");
        assert!(
            !views.auras_attached_to_player.contains_key(&PlayerId(0)),
            "P0 has no Aura host — must not get an empty entry",
        );
    }

    /// CR 101.2 / CR 615.12 / CR 702.50b: stored restrictions and epic locks
    /// project into per-player status rows; the scope is resolved to concrete
    /// players, kinds map correctly, and `DamagePreventionDisabled` (no
    /// per-player axis) contributes nothing.
    #[test]
    fn derive_views_projects_stored_player_conditions() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        // A source permanent controlled by P0 (imposes the restrictions).
        let source = create_object(
            &mut state,
            CardId(7),
            PlayerId(0),
            "Restrictor".into(),
            Zone::Battlefield,
        );

        // CR 101.2: P1 specifically can't cast spells.
        state.restrictions.push(GameRestriction::ProhibitActivity {
            source,
            affected_players: RestrictionPlayerScope::SpecificPlayer(PlayerId(1)),
            expiry: RestrictionExpiry::EndOfTurn,
            activity: ProhibitedActivity::CastSpells { spell_filter: None },
        });
        // CR 602.5: all players can't activate non-mana abilities.
        state.restrictions.push(GameRestriction::ProhibitActivity {
            source,
            affected_players: RestrictionPlayerScope::AllPlayers,
            expiry: RestrictionExpiry::EndOfTurn,
            activity: ProhibitedActivity::ActivateAbilities {
                exemption: ActivationExemption::ManaAbilities,
                only_tag: None,
            },
        });
        // CR 615.12: no per-player axis — must NOT produce a status row.
        state
            .restrictions
            .push(GameRestriction::DamagePreventionDisabled {
                source,
                expiry: RestrictionExpiry::EndOfTurn,
                scope: None,
            });

        let status = derive_views(&state, None).player_status;

        // P1 can't cast (SpecificPlayer), attributed to the source.
        assert!(
            status.contains(&PlayerStatusView {
                player: PlayerId(1),
                kind: PlayerConditionKind::CantCastSpells,
                source: Some(source),
            }),
            "P1's cast prohibition should project with its source",
        );
        // Both players can't activate abilities (AllPlayers).
        for pid in [PlayerId(0), PlayerId(1)] {
            assert!(
                status.contains(&PlayerStatusView {
                    player: pid,
                    kind: PlayerConditionKind::CantActivateAbilities,
                    source: Some(source),
                }),
                "AllPlayers scope should project to {pid:?}",
            );
        }
        // P0 is NOT cast-locked (the cast prohibition was P1-specific).
        assert!(
            !status
                .iter()
                .any(|v| v.player == PlayerId(0) && v.kind == PlayerConditionKind::CantCastSpells),
            "P0 must not inherit P1's specific cast prohibition",
        );
        // DamagePreventionDisabled contributes no rows.
        assert_eq!(
            status.len(),
            3,
            "exactly 3 rows: P1 can't-cast + both players can't-activate; \
             DamagePreventionDisabled excluded",
        );
    }

    /// CR 101.2: `OpponentsOfSourceController` resolves to every player except
    /// the source's controller.
    #[test]
    fn derive_views_resolves_opponents_of_source_controller() {
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);
        let source = create_object(
            &mut state,
            CardId(8),
            PlayerId(1),
            "Silence Engine".into(),
            Zone::Battlefield,
        );
        state.restrictions.push(GameRestriction::ProhibitActivity {
            source,
            affected_players: RestrictionPlayerScope::OpponentsOfSourceController,
            expiry: RestrictionExpiry::EndOfTurn,
            activity: ProhibitedActivity::CastSpells { spell_filter: None },
        });

        let afflicted: Vec<PlayerId> = derive_views(&state, None)
            .player_status
            .into_iter()
            .filter(|v| v.kind == PlayerConditionKind::CantCastSpells)
            .map(|v| v.player)
            .collect();

        assert!(
            !afflicted.contains(&PlayerId(1)),
            "the source's controller (P1) is not their own opponent",
        );
        assert!(
            afflicted.contains(&PlayerId(0)) && afflicted.contains(&PlayerId(2)),
            "both opponents (P0, P2) should be cast-locked",
        );
    }

    /// CR 709.5b + CR 707.2 + CR 708.2a: the published halves come from the
    /// EFFECTIVE form. A permanent that copies a Room has no `back_face` of its
    /// own, so a projection off its printed shape would report a single half
    /// named after the recipient — the copied pair is the only correct answer.
    /// A face-down permanent publishes nothing, and a non-Room is absent.
    ///
    /// Revert-failing assertions: the copy's two halves (drop
    /// `effective_room_halves` for `own_room_halves` and both names are wrong)
    /// and the face-down absence (drop the `face_down` guard and it appears).
    #[test]
    fn room_half_identities_report_the_copied_halves_and_skip_face_down() {
        use crate::types::ability::{RoomCopiableHalves, RoomHalfIdentity};
        use crate::types::mana::ManaCost;

        let mut state = GameState::new(FormatConfig::standard(), 2, 7);

        let halves = RoomCopiableHalves {
            left: RoomHalfIdentity {
                name: "Greenhouse".to_string(),
                mana_cost: ManaCost::default(),
            },
            right: Some(RoomHalfIdentity {
                name: "Rickety Gazebo".to_string(),
                mana_cost: ManaCost::default(),
            }),
        };

        // A Copy Enchantment that entered as a copy of a two-halved Room: its
        // OWN printed shape is a single-faced enchantment.
        let copy = create_object(
            &mut state,
            CardId(9100),
            PlayerId(0),
            "Copy Enchantment".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&copy).unwrap();
            obj.card_types.subtypes.push("Room".to_string());
            obj.back_face = None;
            obj.copied_room_halves = Some(halves.clone());
        }

        // Same shape, but face down (CR 708.2a).
        let hidden = create_object(
            &mut state,
            CardId(9101),
            PlayerId(0),
            "Copy Enchantment".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&hidden).unwrap();
            obj.card_types.subtypes.push("Room".to_string());
            obj.back_face = None;
            obj.copied_room_halves = Some(halves);
            obj.face_down = true;
        }

        // An ordinary permanent that is not a Room at all.
        let bear = create_object(
            &mut state,
            CardId(9102),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Battlefield,
        );

        let views = derive_views(&state, Some(PlayerId(0)));

        let published = views
            .room_half_identities
            .get(&copy)
            .expect("a battlefield Room publishes its halves");
        assert_eq!(published.left.name, "Greenhouse");
        assert_eq!(
            published.right.as_ref().map(|half| half.name.as_str()),
            Some("Rickety Gazebo"),
            "the right door exists through the COPIED halves, not through the \
             recipient's own (absent) back face"
        );

        assert!(
            !views.room_half_identities.contains_key(&hidden),
            "CR 708.2a: a face-down permanent has no name or mana cost to publish"
        );
        assert!(
            !views.room_half_identities.contains_key(&bear),
            "a non-Room permanent has no halves"
        );
    }

    /// CR 702.188a + CR 604.1: web-slinging costs are VIEWER-scoped. P0 controls
    /// the grantor; both P0 and P1 hold a qualifying spell. `derive_views` for P0
    /// must surface ONLY P0's card (never P1's) so `derive_views` over an
    /// unfiltered state can't leak opponent hand contents.
    /// `derive_views(_, None)` must surface nothing.
    #[test]
    fn web_slinging_costs_are_viewer_scoped_and_leak_proof() {
        use crate::types::ability::{
            Comparator, ControllerRef, FilterProp, StaticDefinition, TargetFilter, TypedFilter,
        };
        use crate::types::card_type::{CoreType, Supertype};
        use crate::types::keywords::Keyword;
        use crate::types::mana::{ManaColor, ManaCost, ManaCostShard};
        use crate::types::statics::StaticMode;

        let mut state = GameState::new(FormatConfig::standard(), 2, 7);

        // P0 controls the Amazing Spider-Man grantor static.
        let grantor = create_object(
            &mut state,
            CardId(8000),
            PlayerId(0),
            "Amazing Spider-Man".to_string(),
            Zone::Battlefield,
        );
        {
            let affected = TargetFilter::Typed(TypedFilter {
                type_filters: vec![],
                controller: Some(ControllerRef::You),
                properties: vec![
                    FilterProp::HasSupertype {
                        value: Supertype::Legendary,
                    },
                    FilterProp::ColorCount {
                        comparator: Comparator::GE,
                        count: 1,
                    },
                ],
            });
            let cost = ManaCost::Cost {
                shards: vec![
                    ManaCostShard::Green,
                    ManaCostShard::White,
                    ManaCostShard::Blue,
                ],
                generic: 0,
            };
            let def = StaticDefinition::new(StaticMode::CastWithKeyword {
                keyword: Keyword::WebSlinging(cost),
            })
            .affected(affected);
            state.objects.get_mut(&grantor).unwrap().static_definitions = vec![def].into();
        }

        // A qualifying legendary multicolored card in each player's hand.
        let add_qualifying = |state: &mut GameState, card: CardId, owner: PlayerId| -> ObjectId {
            let id = create_object(state, card, owner, "Legend".to_string(), Zone::Hand);
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.supertypes.push(Supertype::Legendary);
            obj.color = vec![ManaColor::Green, ManaColor::Blue];
            id
        };
        let p0_card = add_qualifying(&mut state, CardId(8001), PlayerId(0));
        let p1_card = add_qualifying(&mut state, CardId(8002), PlayerId(1));

        // Viewer = P0: only P0's card is surfaced.
        let p0_views = derive_views(&state, Some(PlayerId(0)));
        assert!(
            p0_views.web_slinging_costs.contains_key(&p0_card),
            "P0's own qualifying card must be surfaced for viewer P0"
        );
        assert!(
            !p0_views.web_slinging_costs.contains_key(&p1_card),
            "P1's card must NOT leak into P0's viewer-scoped web-slinging costs"
        );

        // No viewer: nothing surfaced.
        let none_views = derive_views(&state, None);
        assert!(
            none_views.web_slinging_costs.is_empty(),
            "derive_views(_, None) must not populate web-slinging costs"
        );
    }

    /// CR 709.3 + CR 712.8b: a card whose player chooses a spell face at cast
    /// time has a second payable cost the single-cost sweep never reports.
    /// `back_face_spell_costs` publishes the OTHER face's live cost for both
    /// members of the class — a split card (Room) and a spell//spell MDFC —
    /// VIEWER-scoped by the cast pipeline: P0 sees its own hand, never P1's
    /// hand or graveyard without a permission naming P0; P0's own face-down
    /// exiled card is excluded outright (CR 406.3a) even though its impulse
    /// permission would admit it to the pipeline;
    /// a single-faced card has no entry; no viewer surfaces nothing.
    ///
    /// Revert-failing assertions: the {3}{G} value (drop the back-face
    /// simulation in `display_back_face_spell_cost` and the live face's {2}{G}
    /// comes back), the face-down absence
    /// (drop the `face_down` guard), the bear's absence (drop the face-choice
    /// gate), and the MDFC entry (narrow the gate to `Split`).
    #[test]
    fn back_face_spell_costs_publish_the_other_face_viewer_scoped() {
        use crate::game::game_object::BackFaceData;
        use crate::types::ability::{
            CardPlayMode, CastingPermission, Duration, PlayFromExileProvenance,
        };
        use crate::types::card::LayoutKind;
        use crate::types::card_type::CardType;
        use crate::types::mana::ManaCostShard;
        use crate::types::statics::CastFrequency;

        let mut state = GameState::new(FormatConfig::standard(), 2, 7);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let room_types = || CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Room".to_string()],
        };
        let green = |generic: u32| ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic,
        };

        // Greenhouse {2}{G} // Rickety Gazebo {3}{G}: the live face is the left
        // half, the right half sits in the stored slot as a Split face.
        let add_room = |state: &mut GameState, card: CardId, owner: PlayerId, zone: Zone| {
            let id = create_object(state, card, owner, "Greenhouse".to_string(), zone);
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types = room_types();
            obj.base_card_types = room_types();
            obj.mana_cost = green(2);
            obj.base_mana_cost = green(2);
            obj.back_face = Some(BackFaceData {
                name: "Rickety Gazebo".to_string(),
                card_types: room_types(),
                mana_cost: green(3),
                layout_kind: Some(LayoutKind::Split),
                ..BackFaceData::default()
            });
            id
        };
        let p0_room = add_room(&mut state, CardId(9200), PlayerId(0), Zone::Hand);
        let p1_room = add_room(&mut state, CardId(9201), PlayerId(1), Zone::Hand);
        let p1_graveyard_room = add_room(&mut state, CardId(9203), PlayerId(1), Zone::Graveyard);
        // P0's own Room, exiled face down with an impulse-draw permission: the
        // cast pipeline WOULD admit it, so only the face-down guard keeps it out.
        let p0_hidden_room = add_room(&mut state, CardId(9204), PlayerId(0), Zone::Exile);
        {
            let obj = state.objects.get_mut(&p0_hidden_room).unwrap();
            obj.face_down = true;
            obj.casting_permissions
                .push(CastingPermission::PlayFromExile {
                    graveyard_replacement: None,
                    provenance: PlayFromExileProvenance::Impulse,
                    mode: CardPlayMode::Play,
                    duration: Duration::Permanent,
                    granted_to: PlayerId(0),
                    frequency: CastFrequency::Unlimited,
                    source_id: None,
                    invalidation: None,
                    source_name: None,
                    exiled_by_ability_controller: None,
                    mana_spend_permission: None,
                    card_filter: None,
                    single_use_group: None,
                    single_use: false,
                    cast_cost_modifier: None,
                    alt_ability_cost: None,
                    without_paying_mana_cost: false,
                    land_enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                    play_window: None,
                });
        }

        // Esika, God of the Tree {1}{G}{G} // The Prismatic Bridge {W}{U}{B}{R}{G}:
        // the spell//spell MDFC member of the class.
        let p0_mdfc = create_object(
            &mut state,
            CardId(9205),
            PlayerId(0),
            "Esika, God of the Tree".to_string(),
            Zone::Hand,
        );
        let bridge_cost = ManaCost::Cost {
            shards: vec![
                ManaCostShard::White,
                ManaCostShard::Blue,
                ManaCostShard::Black,
                ManaCostShard::Red,
                ManaCostShard::Green,
            ],
            generic: 0,
        };
        {
            let obj = state.objects.get_mut(&p0_mdfc).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 1,
            };
            obj.back_face = Some(BackFaceData {
                name: "The Prismatic Bridge".to_string(),
                card_types: CardType {
                    supertypes: vec![],
                    core_types: vec![CoreType::Enchantment],
                    subtypes: vec![],
                },
                mana_cost: bridge_cost.clone(),
                layout_kind: Some(LayoutKind::Modal),
                ..BackFaceData::default()
            });
        }
        let bear = create_object(
            &mut state,
            CardId(9202),
            PlayerId(0),
            "Grizzly Bears".to_string(),
            Zone::Hand,
        );

        let p0_views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            p0_views.back_face_spell_costs.get(&p0_room),
            Some(&green(3)),
            "P0's Room publishes its RIGHT half's cost, not the live face's {{2}}{{G}}"
        );
        assert_eq!(
            p0_views.back_face_spell_costs.get(&p0_mdfc),
            Some(&bridge_cost),
            "a spell//spell MDFC publishes its back face's cost"
        );
        assert!(
            !p0_views
                .back_face_spell_costs
                .contains_key(&p1_graveyard_room),
            "P1's graveyard is public, but P0 holds no permission to cast from it"
        );
        assert!(
            !p0_views.back_face_spell_costs.contains_key(&p1_room),
            "P1's hand card must NOT reach P0: the cast pipeline admits another \
             player's card only under a permission naming P0"
        );
        assert!(
            !p0_views.back_face_spell_costs.contains_key(&p0_hidden_room),
            "CR 406.3a: a face-down exiled card has no characteristics to publish, \
             even one the pipeline would admit through its impulse permission"
        );
        assert!(
            !p0_views.back_face_spell_costs.contains_key(&bear),
            "a single-faced card offers no face choice and has no entry"
        );

        let none_views = derive_views(&state, None);
        assert!(
            none_views.back_face_spell_costs.is_empty(),
            "derive_views(_, None) must not populate second-face costs"
        );
    }

    /// The published cost is the LIVE one: the same statics that shape the
    /// live face's `spell_costs` entry shape the back face's. Omniscience
    /// (CR 118.9: cast without paying its mana cost) turns a Room's {3}{G}
    /// right half into `NoCost`, and the map goes quiet once the viewer no
    /// longer holds priority — the authority `spell_costs` is reported under.
    ///
    /// Revert-failing assertions: `NoCost` (return `back_face.mana_cost`
    /// verbatim instead of preparing the swapped face and {3}{G} comes back),
    /// and the off-priority emptiness (drop the `WaitingFor::Priority` guard).
    #[test]
    fn back_face_spell_costs_are_live_and_priority_bound() {
        use crate::game::game_object::BackFaceData;
        use crate::types::ability::{StaticDefinition, TargetFilter};
        use crate::types::card::LayoutKind;
        use crate::types::card_type::CardType;
        use crate::types::mana::ManaCostShard;
        use crate::types::statics::{CastFreeOrigin, CastFrequency, StaticMode};

        let mut state = GameState::new(FormatConfig::standard(), 2, 7);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let room_types = || CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Room".to_string()],
        };
        let green = |generic: u32| ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic,
        };
        let room = create_object(
            &mut state,
            CardId(9300),
            PlayerId(0),
            "Greenhouse".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&room).unwrap();
            obj.card_types = room_types();
            obj.base_card_types = room_types();
            obj.mana_cost = green(2);
            obj.base_mana_cost = green(2);
            obj.back_face = Some(BackFaceData {
                name: "Rickety Gazebo".to_string(),
                card_types: room_types(),
                mana_cost: green(3),
                layout_kind: Some(LayoutKind::Split),
                ..BackFaceData::default()
            });
        }
        let omniscience = create_object(
            &mut state,
            CardId(9301),
            PlayerId(0),
            "Omniscience".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&omniscience).unwrap();
            obj.card_types.core_types.push(CoreType::Enchantment);
            obj.static_definitions = vec![StaticDefinition {
                origin: Default::default(),
                mode: StaticMode::CastFromHandFree {
                    frequency: CastFrequency::Unlimited,
                    origin: CastFreeOrigin::Hand,
                },
                affected: Some(TargetFilter::Any),
                modifications: vec![],
                condition: None,
                per_player_condition: None,
                affected_zone: None,
                effect_zone: None,
                active_zones: vec![],
                characteristic_defining: false,
                description: None,
                attack_defended: None,
                source_controller: None,
                source_object: None,
                bypass_beneficiary: None,
                protection_does_not_remove: None,
                room_door: None,
                granting_object: None,
                bound_actor: None,
            }]
            .into();
        }

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.back_face_spell_costs.get(&room),
            Some(&ManaCost::NoCost),
            "Omniscience zeroes the right half too — the published cost is live, not printed"
        );

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        let views = derive_views(&state, Some(PlayerId(0)));
        assert!(
            views.back_face_spell_costs.is_empty(),
            "off priority the map is empty, exactly as spell_costs is"
        );
    }

    /// PR-6 test 7: `attribution_player` is exhaustive and routes payload-keyed
    /// axes both directions — a controller-self payload stays on the controller, a
    /// victim payload routes to the named victim — while every aggregate axis stays
    /// on the controller.
    ///
    /// REVERT-PROBE: change the `Life | DamageDealt | LibraryDelta | Poison => p` arm to
    /// `=> controller` → the four victim assertions (`p1` expected) fail.
    #[test]
    fn attribution_player_routes_payload_axes_both_directions() {
        use crate::analysis::resource::{CounterClass, ObjectClass, TriggerKind};
        use crate::types::mana::ManaType;

        let p0 = PlayerId(0);
        let p1 = PlayerId(1);

        // Controller-self payload axes attribute to the controller.
        assert_eq!(attribution_player(ResourceAxis::Life(p0), p0), p0);
        assert_eq!(attribution_player(ResourceAxis::LibraryDelta(p0), p0), p0);
        assert_eq!(attribution_player(ResourceAxis::DamageDealt(p0), p0), p0);

        // Victim payload axes attribute to the NAMED victim, not the controller.
        assert_eq!(attribution_player(ResourceAxis::Life(p1), p0), p1);
        assert_eq!(attribution_player(ResourceAxis::DamageDealt(p1), p0), p1);
        assert_eq!(attribution_player(ResourceAxis::LibraryDelta(p1), p0), p1);
        // CR 704.5c: a poison ∞ belongs on the afflicted player's HUD, not the controller's.
        assert_eq!(attribution_player(ResourceAxis::Poison(p1), p0), p1);
        assert_eq!(attribution_player(ResourceAxis::Energy(p1), p0), p1);

        // CR 106.4: mana belongs on the HUD of the player whose pool holds it.
        assert_eq!(
            attribution_player(ResourceAxis::Mana(p1, ManaType::Red), p0),
            p1
        );

        // Aggregate axes (no victim PlayerId) attribute to the controller.
        assert_eq!(
            attribution_player(
                ResourceAxis::Counter(CounterClass::Plus1Plus1, ObjectClass::Creature),
                p0
            ),
            p0
        );
        assert_eq!(
            attribution_player(ResourceAxis::Trigger(TriggerKind::Proliferate), p0),
            p0
        );
        assert_eq!(attribution_player(ResourceAxis::TokensCreated, p0), p0);
    }

    /// PR-6 test 1: a REAL opponent-burn certificate's axes project into victim-HUD
    /// rows. The axis set is derived via the SAME authority `detect_loop` uses
    /// (`ResourceVector::unbounded_axes_for`) from the delta a damage pinger loop
    /// produces (positive damage to P1, P1's life driven negative), so it is the
    /// genuine `{DamageDealt(P1), Life(P1)}` cert — both on the victim P1, never a
    /// controller `Life(P0)`.
    ///
    /// REVERT-PROBE: delete the `derive_views` projection loop → `unbounded_resources`
    /// is empty → both `contains` assertions fail. Without the `mark_unbounded_loop`
    /// call the projection is also empty.
    #[test]
    fn real_certificate_axes_project_to_victim_hud() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);

        // The delta an opponent-burn pinger loop pumps each cycle.
        let mut delta = crate::analysis::ResourceVector::default();
        delta.damage_dealt.insert(PlayerId(1), 1);
        delta.life.insert(PlayerId(1), -1);
        // Same single authority that fills LoopCertificate.unbounded (loop_check.rs).
        let cert_axes = delta.unbounded_axes_for(PlayerId(0));
        assert!(cert_axes.contains(&ResourceAxis::DamageDealt(PlayerId(1))));
        assert!(cert_axes.contains(&ResourceAxis::Life(PlayerId(1))));
        assert!(
            !cert_axes.contains(&ResourceAxis::Life(PlayerId(0))),
            "the controller has no Life axis — the drain is on the victim P1"
        );

        state.mark_unbounded_loop(
            PlayerId(0),
            &cert_axes,
            &delta.rising_unbounded_axes_for(PlayerId(0), &state),
        );
        let views = derive_views(&state, None);
        assert!(
            views.unbounded_resources.contains(&UnboundedResourceView {
                player: PlayerId(1),
                axis: ResourceAxis::DamageDealt(PlayerId(1)),
            }),
            "opponent-burn ∞ damage must land on the victim P1's HUD"
        );
        assert!(
            views.unbounded_resources.contains(&UnboundedResourceView {
                player: PlayerId(1),
                axis: ResourceAxis::Life(PlayerId(1)),
            }),
            "opponent-drain ∞ life must land on the victim P1's HUD"
        );
    }

    /// PR-6 test 9 (hostile e2e): a hand-built `{DamageDealt(P1), Life(P1)}` cert
    /// where the VICTIM P1 ALSO controls a permanent. Attribution must follow the
    /// axis payload PlayerId, NOT permanent control — both rows land on P1's HUD,
    /// none on the loop controller P0.
    ///
    /// REVERT-PROBE: make `attribution_player` return `controller` for
    /// `DamageDealt`/`Life` → both rows move to P0 → the P1 assertions fail and the
    /// "no controller rows" assertion fails.
    #[test]
    fn attribution_hostile_victim_controls_permanent() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        // Hostile element: the victim P1 controls a battlefield permanent. If
        // attribution keyed off permanent control rather than the axis payload, the
        // routing could be fooled — it must not be.
        create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Victim's Permanent".into(),
            Zone::Battlefield,
        );

        // P0 is the loop controller; the cert names P1 (victim) on both axes.
        state.mark_unbounded_loop(
            PlayerId(0),
            &[
                ResourceAxis::DamageDealt(PlayerId(1)),
                ResourceAxis::Life(PlayerId(1)),
            ],
            &[ResourceAxis::DamageDealt(PlayerId(1))],
        );

        let views = derive_views(&state, None);
        assert!(
            views.unbounded_resources.contains(&UnboundedResourceView {
                player: PlayerId(1),
                axis: ResourceAxis::DamageDealt(PlayerId(1)),
            }),
            "damage ∞ belongs to the victim P1, not the controller"
        );
        assert!(
            views.unbounded_resources.contains(&UnboundedResourceView {
                player: PlayerId(1),
                axis: ResourceAxis::Life(PlayerId(1)),
            }),
            "drain ∞ belongs to the victim P1, not the controller"
        );
        assert!(
            !views
                .unbounded_resources
                .iter()
                .any(|v| v.player == PlayerId(0)),
            "no ∞ row may attribute to the controller P0 for victim-keyed axes"
        );
    }

    /// PR-6 test 3 (projection half): a NON-mana unbounded axis still projects an
    /// `∞` row attributed to its controller; the empty map yields no rows (field
    /// omitted). The mana-vs-non-mana refill gating half lives in
    /// `mana_payment::refill_infinite_mana_gated_on_mana_axis_only`.
    ///
    /// M-F3 EXTENSION — the FORMAT branch for `unbounded_families`. This is a
    /// `FormatConfig::standard()` game, so it runs past the Commander short-circuit that would
    /// swallow a channel emitted too late.
    ///
    /// REVERT-PROBE: delete the `derive_views` projection loop → the `TokensCreated`
    /// row is absent → the `contains` assertion fails. MOVE the `unbounded_families` emit below
    /// the `commander_damage_threshold.is_none()` return → assertion (a) fails HERE while
    /// every Commander test stays green.
    #[test]
    fn non_mana_axis_projects_to_controller_hud() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.mark_unbounded_loop(
            PlayerId(0),
            &[ResourceAxis::TokensCreated],
            &[ResourceAxis::TokensCreated],
        );

        let views = derive_views(&state, None);
        assert!(
            views.unbounded_resources.contains(&UnboundedResourceView {
                player: PlayerId(0),
                axis: ResourceAxis::TokensCreated,
            }),
            "a non-mana unbounded axis must still project an ∞ row on its controller"
        );
        // (a) nothing accepted yet ⇒ the badge promises nothing.
        assert!(
            views.unbounded_families.contains(&UnboundedFamilyView {
                player: PlayerId(0),
                family: UnboundedFamily::Tokens,
            }),
            "an ∞ tokens axis badges its controller in a non-Commander game, got {:?}",
            views.unbounded_families
        );

        // (c) the empty state: no loop ⇒ neither channel exists.
        let empty = GameState::new(FormatConfig::standard(), 2, 42);
        let empty_views = derive_views(&empty, None);
        assert!(
            empty_views.unbounded_resources.is_empty(),
            "no unbounded loop → no ∞ rows (field omitted)"
        );
        assert!(
            empty_views.unbounded_families.is_empty(),
            "no unbounded loop → no family rows either (field omitted)"
        );
    }

    /// M1-c (migrated from `PlayerHud.designations.test.tsx`, where the frontend used to do this
    /// fold): two distinct `Mana` axes collapse to ONE `mana` badge.
    /// Migrating the test IS the evidence the fold moved into the engine.
    ///
    /// MUTATION: key the accumulator by `axis` instead of `family` ⇒ two mana rows ⇒ RED.
    #[test]
    fn two_mana_axes_fold_to_one_family_row() {
        use crate::types::mana::ManaType;

        let p0 = PlayerId(0);
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        state.mark_unbounded_loop(
            p0,
            &[
                ResourceAxis::Mana(P0, ManaType::Green),
                ResourceAxis::Mana(P0, ManaType::White),
            ],
            &[
                ResourceAxis::Mana(P0, ManaType::Green),
                ResourceAxis::Mana(P0, ManaType::White),
            ],
        );
        let views = derive_views(&state, None);
        assert_eq!(
            views.unbounded_resources.len(),
            2,
            "reach: both mana axes must project rows, got {:?}",
            views.unbounded_resources
        );
        assert_eq!(
            views.unbounded_families,
            vec![UnboundedFamilyView {
                player: p0,
                family: UnboundedFamily::Mana,
            }],
            "two mana axes are ONE mana badge"
        );
    }

    /// F4: the cross-language family-grouping guard. Emits every `ResourceAxis` TAG paired with
    /// the family `family_of` puts it in, as the golden the client's
    /// `Record<ResourceAxisTag, UnboundedFamily>` is checked against. Without it the offer modal
    /// and the HUD badge could group the same axis differently in the two languages.
    ///
    /// WRITE-FIRST, per the golden-emitter ordering rule: both assertions sit BELOW the write, so
    /// a mutation that reds one can still regenerate the golden and let the client-side half of
    /// the same probe run. An assert panic aborts the test.
    ///
    /// COMPLETENESS is enforced by three independent breaks, with no scaffolding: an 18th
    /// `ResourceAxis` build-breaks `family_of` (no wildcard); it build-breaks the client's
    /// `Record<ResourceAxisTag, …>`; and until `AXIS_REPRESENTATIVES` is extended the golden
    /// carries 17 keys while TS carries 18, so the seam test's key-set equality reds.
    #[test]
    fn family_tag_table_matches_the_client_golden() {
        use crate::analysis::resource::{CounterClass, ObjectClass, TriggerKind};
        use crate::types::mana::ManaType;

        // One representative per tag. Payloads are arbitrary because `family_of` is
        // payload-independent by construction, exactly as the client's Record keys on the tag.
        const AXIS_REPRESENTATIVES: [ResourceAxis; 18] = [
            ResourceAxis::Mana(P0, ManaType::Colorless),
            ResourceAxis::Life(PlayerId(0)),
            ResourceAxis::DamageDealt(PlayerId(0)),
            ResourceAxis::LibraryDelta(PlayerId(0)),
            ResourceAxis::Counter(CounterClass::Plus1Plus1, ObjectClass::Creature),
            ResourceAxis::Trigger(TriggerKind::Proliferate),
            ResourceAxis::TokensCreated,
            ResourceAxis::CardsDrawn,
            ResourceAxis::Casts,
            ResourceAxis::LandfallTriggers,
            ResourceAxis::CombatPhases,
            ResourceAxis::ExtraTurns,
            ResourceAxis::DeathTriggers,
            ResourceAxis::EtbTriggers,
            ResourceAxis::LtbTriggers,
            ResourceAxis::SacTriggers,
            ResourceAxis::Poison(PlayerId(0)),
            ResourceAxis::Energy(PlayerId(0)),
        ];

        // Tag extraction uses the SAME rule as the client's `axisTag`: externally-tagged serde
        // gives a bare string for unit variants and a single-key object for data variants.
        let serde_tag = |axis: &ResourceAxis| -> String {
            match serde_json::to_value(axis).expect("ResourceAxis serializes") {
                serde_json::Value::String(s) => s,
                serde_json::Value::Object(map) => map
                    .keys()
                    .next()
                    .cloned()
                    .expect("a data variant serializes to exactly one key"),
                other => panic!("unexpected ResourceAxis encoding: {other}"),
            }
        };

        let table: BTreeMap<String, UnboundedFamily> = AXIS_REPRESENTATIVES
            .iter()
            .map(|a| (serde_tag(a), family_of(*a)))
            .collect();

        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../client/src/test/fixtures/unbounded-family-tags.json"
        );
        if std::env::var_os("UPDATE_WIRE_GOLDEN").is_some() {
            std::fs::create_dir_all(
                std::path::Path::new(path)
                    .parent()
                    .expect("golden has a parent"),
            )
            .expect("create the client wire-golden directory");
            std::fs::write(
                path,
                format!("{}\n", serde_json::to_string_pretty(&table).unwrap()),
            )
            .expect("write the family-tag golden");
        }

        assert_eq!(
            table.len(),
            18,
            "one entry per ResourceAxis tag — a duplicate representative silently shrinks this"
        );
        let committed: BTreeMap<String, UnboundedFamily> =
            serde_json::from_str(&std::fs::read_to_string(path).expect("committed family golden"))
                .expect("the family golden parses as tag -> UnboundedFamily");
        assert_eq!(
            table, committed,
            "the client's family-tag golden drifted — re-run with UPDATE_WIRE_GOLDEN=1"
        );
    }

    /// DESIGN STEP 4 (∞-pile projection): `GameState::unbounded_loop_pile` projects into
    /// `DerivedViews::unbounded_pile`, filtered to objects still on the battlefield — a
    /// registered member that has since left is dropped (stale).
    ///
    /// REVERT-PROBE: delete the `derive_views` projection loop → `unbounded_pile` is empty
    /// → the two positive `contains` assertions fail.
    #[test]
    fn derive_views_projects_unbounded_pile() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saproling".into(),
            Zone::Battlefield,
        );
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Saproling".into(),
            Zone::Battlefield,
        );
        // A registered id that is NOT on the battlefield (already left) — must be dropped.
        let gone = ObjectId(9999);
        state.register_unbounded_loop_pile(PlayerId(0), BTreeSet::from([a, b, gone]));

        let views = derive_views(&state, None);
        assert!(
            views.unbounded_pile.contains(&a),
            "on-battlefield pile member projects"
        );
        assert!(
            views.unbounded_pile.contains(&b),
            "on-battlefield pile member projects"
        );
        assert!(
            !views.unbounded_pile.contains(&gone),
            "a member no longer on the battlefield is dropped (stale)"
        );

        let empty = GameState::new(FormatConfig::standard(), 2, 42);
        assert!(
            derive_views(&empty, None).unbounded_pile.is_empty(),
            "no object-growth loop → no pile (field omitted)"
        );
    }

    /// DESIGN STEP 4 (serde wire shape + omission): `unbounded_pile` serializes through
    /// `ClientGameStateRef` → JSON → `ClientGameState` as an ObjectId array, and the empty
    /// case omits the key entirely (`skip_serializing_if = "Vec::is_empty"`).
    #[test]
    fn unbounded_pile_round_trip_through_wire() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Saproling".into(),
            Zone::Battlefield,
        );
        state.register_unbounded_loop_pile(PlayerId(0), BTreeSet::from([a]));

        let json =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
        assert!(
            json.contains("unbounded_pile"),
            "pile key present when non-empty"
        );

        let round: ClientGameState = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(
            round.derived.unbounded_pile,
            vec![a],
            "the pile ObjectId survives the wire round-trip"
        );

        // Empty case: skip_serializing_if omits the key entirely.
        let empty = GameState::new(FormatConfig::standard(), 2, 42);
        let empty_json = serde_json::to_string(&ClientGameStateRef::wrap(&empty, None))
            .expect("serialize empty");
        assert!(
            !empty_json.contains("unbounded_pile"),
            "empty pile → key omitted"
        );
    }

    /// PR-6 tests 4+5 (serde wire shape + round-trip): the `unbounded_resources`
    /// projection serializes through `ClientGameStateRef` → JSON → `ClientGameState`
    /// with the externally-tagged `ResourceAxis` shapes the TS mirror depends on
    /// (unit → bare string, `Mana` → `{"Mana":[0,"Red"]}`, PlayerId transparent
    /// `{"Life":1}` / `{"Poison":1}`, tuple → `{"Counter":["Energy","Player"]}`), and the empty case
    /// omits the key. Exercises the `Serialize`/`Deserialize` derives added to
    /// `ResourceAxis`/`CounterClass`/`ObjectClass`/`TriggerKind`.
    ///
    /// REVERT-PROBE: remove `Deserialize` from `ResourceAxis` → this test fails to
    /// compile (the wire round-trip can no longer deserialize the axis rows).
    #[test]
    fn unbounded_resources_round_trip_through_wire() {
        use crate::analysis::resource::{CounterClass, ObjectClass, TriggerKind};
        use crate::types::mana::ManaType;

        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let axes = [
            ResourceAxis::Mana(P0, ManaType::Red),
            ResourceAxis::Life(PlayerId(1)),
            // Victim-keyed poison axis (PlayerId-transparent wire shape).
            ResourceAxis::Poison(PlayerId(1)),
            // A non-poison Counter keeps the tuple externally-tagged wire shape covered.
            ResourceAxis::Counter(CounterClass::Energy, ObjectClass::Player),
            ResourceAxis::Trigger(TriggerKind::Proliferate),
            ResourceAxis::TokensCreated,
        ];
        let rising: Vec<ResourceAxis> = axes
            .into_iter()
            .filter(|axis| *axis != ResourceAxis::Life(PlayerId(1)))
            .collect();
        state.mark_unbounded_loop(PlayerId(0), &axes, &rising);

        let json =
            serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
        // The externally-tagged wire shapes the hand-maintained TS union mirrors.
        assert!(json.contains(r#"{"Mana":[0,"Red"]}"#), "`Mana` axis shape");
        assert!(json.contains(r#"{"Life":1}"#), "PlayerId transparent shape");
        assert!(
            json.contains(r#"{"Poison":1}"#),
            "poison PlayerId-transparent wire shape"
        );
        assert!(
            json.contains(r#"{"Counter":["Energy","Player"]}"#),
            "tuple axis shape"
        );
        assert!(
            json.contains(r#""TokensCreated""#),
            "unit axis bare-string shape"
        );

        let round: ClientGameState = serde_json::from_str(&json).expect("deserialize");
        let rows = &round.derived.unbounded_resources;
        assert_eq!(rows.len(), 6, "all six axis rows survive the round-trip");
        // CR 704.5c: the victim-keyed poison axis attributes to the afflicted P1, NOT the
        // controller P0 (the re-key discharge — see attribution_player).
        assert!(rows
            .iter()
            .any(|r| r.player == PlayerId(1) && r.axis == ResourceAxis::Poison(PlayerId(1))));
        // Victim-keyed life axis attributes to P1.
        assert!(rows
            .iter()
            .any(|r| r.player == PlayerId(1) && r.axis == ResourceAxis::Life(PlayerId(1))));
        // CR 119.3 + CR 733.2a: a victim-keyed Life axis under P0 marks neither seat's readout.
        assert!(round.derived.life_magnitude.is_empty());
        assert!(!json.contains("life_magnitude"));

        // Empty case: skip_serializing_if omits the key entirely.
        let empty = GameState::new(FormatConfig::standard(), 2, 42);
        let empty_json = serde_json::to_string(&ClientGameStateRef::wrap(&empty, None))
            .expect("serialize empty");
        assert!(
            !empty_json.contains("unbounded_resources"),
            "empty unbounded resources must omit the wire key"
        );
    }

    #[test]
    fn unique_submitter_projection_uses_search_latch_and_omits_no_actor() {
        use crate::types::ability::SearchSelectionConstraint;
        use crate::types::game_state::{
            ActiveSearchDecisionAuthority, ActiveSearchDecisionControl, WaitingFor,
        };

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: Some(PlayerId(0)),
            cards: Vec::new(),
            count: 0,
            reveal: false,
            up_to: true,
            allows_partial_find: true,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };
        state
            .active_search_decision_controls
            .insert(ActiveSearchDecisionControl {
                searcher: PlayerId(0),
                searched_zone_owner: PlayerId(0),
                authority: ActiveSearchDecisionAuthority::LatchedController {
                    controller: PlayerId(1),
                },
            });
        state.turn_decision_controller = Some(PlayerId(2));

        assert_eq!(
            derive_views(&state, None).unique_authorized_submitter,
            Some(PlayerId(1))
        );

        state.waiting_for = WaitingFor::GameOver { winner: None };
        assert_eq!(derive_views(&state, None).unique_authorized_submitter, None);
    }

    #[test]
    fn filtered_search_views_preserve_latched_submitter_for_every_audience_role() {
        use crate::types::ability::SearchSelectionConstraint;
        use crate::types::game_state::{
            ActiveLibrarySearch, ActiveSearchDecisionAuthority, ActiveSearchDecisionControl,
            WaitingFor,
        };

        let mut state = GameState::new(FormatConfig::free_for_all(), 3, 42);
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: Some(PlayerId(0)),
            cards: Vec::new(),
            count: 0,
            reveal: false,
            up_to: true,
            allows_partial_find: true,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };
        state.active_library_searches.insert(
            ActiveLibrarySearch::try_new(
                PlayerId(0),
                PlayerId(0),
                Some(PlayerId(0)),
                Vec::new(),
                Vec::new(),
            )
            .expect("valid search"),
        );
        state
            .active_search_decision_controls
            .insert(ActiveSearchDecisionControl {
                searcher: PlayerId(0),
                searched_zone_owner: PlayerId(0),
                authority: ActiveSearchDecisionAuthority::LatchedController {
                    controller: PlayerId(1),
                },
            });
        // Live turn control has changed since the search decision was latched.
        state.turn_decision_controller = Some(PlayerId(2));

        for viewer in [PlayerId(0), PlayerId(1), PlayerId(2)] {
            let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
            let filtered_twice =
                crate::game::visibility::filter_state_for_viewer(&filtered, viewer);
            assert_eq!(filtered_twice, filtered, "filtering must be idempotent");
            assert_eq!(
                derive_filtered_views(&state, &filtered, Some(viewer)).unique_authorized_submitter,
                Some(PlayerId(1)),
                "searcher, latched controller, and observer must share one authority projection"
            );
            let mut mutated_filtered = filtered.clone();
            mutated_filtered
                .active_search_decision_controls
                .remove(&PlayerId(0));
            mutated_filtered.turn_decision_controller = Some(PlayerId(2));
            assert_eq!(
                derive_filtered_views(&state, &mutated_filtered, Some(viewer))
                    .unique_authorized_submitter,
                Some(PlayerId(1)),
                "filtered-state mutation must not alter authoritative submission rights"
            );
            let wire = serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &filtered,
                Some(viewer),
            ))
            .expect("serialize filtered search view");
            assert_eq!(wire["derived"]["unique_authorized_submitter"], 1);
        }
    }

    // ---- `counter_display_views`: the COMPLETE per-object counter projection ----

    fn make_counter_bearer(
        state: &mut GameState,
        card: u64,
        zone: Zone,
        counters: &[(CounterType, u32)],
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            format!("Bearer {card}"),
            zone,
        );
        let obj = state
            .objects
            .get_mut(&id)
            .expect("the bearer was just created");
        for (counter, count) in counters {
            obj.counters_mut(Reader::Outside)
                .insert(counter.clone(), *count);
        }
        id
    }

    /// "Counters remain on this permanent as it moves to any zone other than a player's hand or
    /// library" (Skullbriar / Me, the Immortal). Rig mirrored from `zones`' own
    /// `CountersPersistAcrossZones` building-block tests, so this exercises the shipping shape.
    fn grant_counter_persistence(state: &mut GameState, id: ObjectId) {
        state
            .objects
            .get_mut(&id)
            .expect("the bearer exists")
            .static_definitions
            .push(
                crate::types::ability::StaticDefinition::new(
                    StaticMode::CountersPersistAcrossZones {
                        excluded_zones: vec![Zone::Hand, Zone::Library],
                    },
                )
                .affected(TargetFilter::SelfRef)
                .active_zones(vec![
                    Zone::Battlefield,
                    Zone::Graveyard,
                    Zone::Exile,
                    Zone::Command,
                    Zone::Stack,
                ]),
            );
    }

    /// CR 113.6b + CR 122.2: a FINITE row is NOT battlefield-gated. `zones::counters_persist_on_move`
    /// is the single authority for which counters survive a zone change; `counter_display_views`
    /// defers to it and never re-derives a zone rule of its own. Arm C is what proves the survival
    /// is that authority and not a zone-blind projection — without it, a projection that never
    /// cleared anything would pass arm B.
    #[test]
    fn counter_rows_survive_a_bearer_that_keeps_its_counters_off_the_battlefield() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let keeper = make_counter_bearer(
            &mut state,
            1,
            Zone::Battlefield,
            &[(CounterType::Plus1Plus1, 3)],
        );
        grant_counter_persistence(&mut state, keeper);
        let plain = make_counter_bearer(
            &mut state,
            2,
            Zone::Battlefield,
            &[(CounterType::Plus1Plus1, 3)],
        );

        let expected = ObjectCounterDisplay {
            pills: vec![CounterRowView {
                counter: CounterType::Plus1Plus1,
                count: 3,
                magnitude: DisplayMagnitude::Finite,
            }],
            loyalty: None,
        };

        // ARM A — MATCHED POSITIVE: on the battlefield both bearers render the same finite pill,
        // so arm C's later absence is a measured transition rather than a fixture that never had
        // a row.
        let before = derive_views(&state, None);
        assert_eq!(
            before.counter_display.get(&keeper),
            Some(&expected),
            "arm A: a battlefield bearer's own positive counters are finite pills"
        );
        assert_eq!(
            before.counter_display.get(&plain),
            Some(&expected),
            "arm A: the paired negative's bearer starts with the identical row"
        );

        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, keeper, Zone::Graveyard, &mut events);
        crate::game::zones::move_to_zone(&mut state, plain, Zone::Graveyard, &mut events);
        let after = derive_views(&state, None);

        // ARM B — THE ANSWER: CR 113.6b kept the counters, so the row must keep rendering.
        assert_eq!(
            after.counter_display.get(&keeper),
            Some(&expected),
            "arm B: a bearer whose counters persist off the battlefield keeps its FINITE row — \
             gating the finite pass on battlefield membership reds exactly here"
        );
        // ARM C — PAIRED NEGATIVE: the plain bearer's counters ceased to exist (CR 122.2), so it
        // has no row at all.
        assert!(
            !after.counter_display.contains_key(&plain),
            "arm C: an ordinary bearer's counters ceased to exist on the move, so the projection \
             must invent no row; got {:?}",
            after.counter_display.get(&plain)
        );
    }

    /// The `∞` ANNOTATION leads its object's rows and SHADOWS the finite row for the same pair —
    /// exactly two rows, never three. CR 122.1: the `(object, counter)` pair is the row key, so a
    /// duplicate pill is unrepresentable rather than deduplicated.
    #[test]
    fn unbounded_row_leads_and_shadows_the_same_pair() {
        let charge = CounterType::Generic("charge".to_string());
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let bearer = make_counter_bearer(
            &mut state,
            1,
            Zone::Battlefield,
            &[(charge.clone(), 4), (CounterType::Plus1Plus1, 2)],
        );
        state.register_unbounded_counter_targets(PlayerId(0), vec![(bearer, charge.clone())]);

        assert_eq!(
            derive_views(&state, None).counter_display.get(&bearer),
            Some(&ObjectCounterDisplay {
                pills: vec![
                    CounterRowView {
                        counter: charge,
                        count: 4,
                        magnitude: DisplayMagnitude::Unbounded,
                    },
                    CounterRowView {
                        counter: CounterType::Plus1Plus1,
                        count: 2,
                        magnitude: DisplayMagnitude::Finite,
                    },
                ],
                loyalty: None,
            }),
            "the registered pair renders ONCE, annotated and leading; the unregistered counter \
             follows as a finite row. A third row is a shadow regression; a flipped order is a \
             salience regression"
        );
    }

    /// CR 122.1: an internal map entry with count zero is not a marker, so it is not a finite row.
    /// An `Unbounded` row's existence comes from the `∞` store instead, so a zero-count one is
    /// real. The two arms break under OPPOSITE mutations, so neither is satisfiable by weakening
    /// the other.
    #[test]
    fn a_zero_count_entry_is_not_a_pill_but_a_zero_count_unbounded_pair_is() {
        let charge = CounterType::Generic("charge".to_string());
        let finite_row = CounterRowView {
            counter: CounterType::Plus1Plus1,
            count: 1,
            magnitude: DisplayMagnitude::Finite,
        };

        let mut unmarked = GameState::new(FormatConfig::standard(), 2, 42);
        let bearer = make_counter_bearer(
            &mut unmarked,
            1,
            Zone::Battlefield,
            &[(charge.clone(), 0), (CounterType::Plus1Plus1, 1)],
        );

        // ARM 1 — dropping `positive_counter_entries` grows a row here.
        assert_eq!(
            derive_views(&unmarked, None).counter_display.get(&bearer),
            Some(&ObjectCounterDisplay {
                pills: vec![finite_row.clone()],
                loyalty: None,
            }),
            "a zero-count map entry is not a marker, so it publishes no finite row"
        );

        // ARM 2 — the SAME map, the pair now registered: applying `positive_counter_entries` to
        // the `∞` pass too would lose this row.
        let mut marked = unmarked.clone();
        marked.register_unbounded_counter_targets(PlayerId(0), vec![(bearer, charge.clone())]);
        assert_eq!(
            derive_views(&marked, None).counter_display.get(&bearer),
            Some(&ObjectCounterDisplay {
                pills: vec![
                    CounterRowView {
                        counter: charge,
                        count: 0,
                        magnitude: DisplayMagnitude::Unbounded,
                    },
                    finite_row,
                ],
                loyalty: None,
            }),
            "a registered pair the bearer carries none of is still a real row"
        );
    }

    /// CR 306.5c speaks only of planeswalkers, so a `Loyalty` counter drives the TOTAL only on an
    /// object that has a loyalty characteristic. On anything else, hiding the marker would be an
    /// over-DROP — arm 2 is that hostile fixture, and it is a disclosed behavior change.
    #[test]
    fn loyalty_routes_to_the_total_only_when_the_object_has_one() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let walker = make_counter_bearer(
            &mut state,
            1,
            Zone::Battlefield,
            &[(CounterType::Loyalty, 4)],
        );
        state
            .objects
            .get_mut(&walker)
            .expect("the walker exists")
            .set_loyalty(Some(4));
        let creature = make_counter_bearer(
            &mut state,
            2,
            Zone::Battlefield,
            &[(CounterType::Loyalty, 1)],
        );
        assert!(
            state.objects[&creature].loyalty(Reader::Outside).is_none(),
            "reach-guard: arm 2's object must have NO loyalty characteristic, or it is arm 1 again"
        );

        let views = derive_views(&state, None);
        assert_eq!(
            views.counter_display.get(&walker),
            Some(&ObjectCounterDisplay {
                pills: vec![],
                loyalty: Some(CounterRowView {
                    counter: CounterType::Loyalty,
                    count: 4,
                    magnitude: DisplayMagnitude::Finite,
                }),
            }),
            "arm 1: a planeswalker's loyalty counters drive the TOTAL, never a stray pill"
        );
        assert_eq!(
            views.counter_display.get(&creature),
            Some(&ObjectCounterDisplay {
                pills: vec![CounterRowView {
                    counter: CounterType::Loyalty,
                    count: 1,
                    magnitude: DisplayMagnitude::Finite,
                }],
                loyalty: None,
            }),
            "arm 2: partitioning on the counter TYPE alone would hide this marker entirely"
        );
    }

    /// The cross-language discriminator `tsc` cannot see: the TS mirror types `magnitude` as
    /// optional, so an inverted `skip_serializing_if` would make every client row read `Finite`
    /// with no type error anywhere.
    #[test]
    fn finite_magnitude_is_omitted_on_the_wire_and_unbounded_is_not() {
        let finite = CounterRowView {
            counter: CounterType::Plus1Plus1,
            count: 2,
            magnitude: DisplayMagnitude::Finite,
        };
        let unbounded = CounterRowView {
            counter: CounterType::Plus1Plus1,
            count: 2,
            magnitude: DisplayMagnitude::Unbounded,
        };

        let finite_wire = serde_json::to_value(&finite).expect("the finite row serializes");
        assert!(
            finite_wire.get("magnitude").is_none(),
            "the dominant case stays off the wire, got {finite_wire}"
        );
        let unbounded_wire = serde_json::to_value(&unbounded).expect("the ∞ row serializes");
        assert_eq!(
            unbounded_wire.get("magnitude"),
            Some(&serde_json::json!("Unbounded")),
            "the exceptional case is always written, got {unbounded_wire}"
        );

        assert_eq!(
            serde_json::from_value::<CounterRowView>(finite_wire).expect("finite round-trip"),
            finite,
            "an absent `magnitude` deserializes back to the serde default"
        );
        assert_eq!(
            serde_json::from_value::<CounterRowView>(unbounded_wire).expect("∞ round-trip"),
            unbounded,
            "the ∞ annotation survives a round-trip"
        );
    }

    /// WHY THIS TEST EXISTS. `counter_display` projects EVERY object, including objects `hide_card`
    /// redacts — six call sites in `filter_state_for_viewer`, of which face-down exile (CR 406.3)
    /// can hold a counter-bearing object per `zones::counters_persist_on_move`. That widening
    /// publishes nothing new ONLY because `GameObject`'s `counters` is serialized unconditionally
    /// and `hide_card` does not clear it, so the projection is a pure function of data already on
    /// the same wire. Nothing in either function states that dependency. Clear `counters` in
    /// `hide_card`, or gate its serialization on anything that can omit a POPULATED map, and the
    /// projection silently becomes a real information leak — this test is what turns that into a
    /// red build.
    ///
    /// A fidelity note, not a leak: `hide_card` DOES clear `loyalty`, so on a redacted object a
    /// `Loyalty` counter routes to `pills` rather than to the total. That is still zero new
    /// information — arm 4 is exactly the assertion that a client reading the same filtered
    /// envelope computes the identical partition.
    #[test]
    fn counter_display_publishes_nothing_a_viewer_cannot_already_read() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let hidden = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Exiled Bearer".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&hidden).expect("the bearer exists");
            obj.face_down = true;
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 2);
        }
        let viewer = PlayerId(1);
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);

        // ARM 1 — REACH-GUARD (matched positive). Without it, arms 2-4 could pass on an
        // unredacted object and prove nothing. Compared against the original name rather than the
        // private redaction constant.
        assert_ne!(
            filtered.objects[&hidden].name, state.objects[&hidden].name,
            "reach-guard: `hide_card` must really have redacted this face-down exiled card in \
             this frame, or this test is measuring an unredacted object"
        );

        // ARM 2 — THE PIN: `hide_card` does not clear counters.
        assert_eq!(
            filtered.objects[&hidden].counters(Reader::Outside),
            state.objects[&hidden].counters(Reader::Outside),
            "`hide_card` must leave the counter map alone; clearing it there turns the widened \
             projection into a leak"
        );

        // ARM 3 — THE PIN: the counter map really reaches the wire beside the projection. Any
        // `skip_serializing_if` predicate that can omit a POPULATED map reds here.
        let wire = serde_json::to_value(&filtered.objects[&hidden])
            .expect("the filtered object serializes");
        assert_eq!(
            wire["counters"]["P1P1"],
            serde_json::json!(2),
            "the redacted object still carries its counters on the same wire the projection \
             rides, got {wire}"
        );

        // ARM 4 — THE CLAIM: the projection is recomputable from that same envelope, so it
        // publishes nothing new.
        assert_eq!(
            derive_filtered_views(&state, &filtered, Some(viewer))
                .counter_display
                .get(&hidden),
            Some(&ObjectCounterDisplay {
                pills: vec![CounterRowView {
                    counter: CounterType::Plus1Plus1,
                    count: 2,
                    magnitude: DisplayMagnitude::Finite,
                }],
                loyalty: None,
            }),
            "the rows are exactly what a client rebuilds from the filtered object's counters, its \
             loyalty, the battlefield set and the `∞` store — zero new information"
        );
    }

    /// CR 608.2d: `client_state_wire_value` redacts a paused resolution-time
    /// division's look-result provenance by itself. The fixture is the raw
    /// authoritative state — no viewer filter runs first — so this fails if the
    /// serializer's own `redact_waiting_for_iteration_members` call is removed.
    #[test]
    fn client_wire_redacts_resolution_division_provenance_without_viewer_filter() {
        use crate::types::ability::{QuantityExpr, TargetFilter};
        use crate::types::identifiers::DamageDeliveryOwnerId;

        let mut state = GameState::new_two_player(42);
        let mut pending = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(10),
            PlayerId(0),
        );
        pending.context.parent_target_iteration_members = Some(vec![ObjectId(1), ObjectId(2)]);
        pending.context.damage_delivery_owner = Some(DamageDeliveryOwnerId(12));
        state.next_damage_delivery_owner_id = 13;
        state.waiting_for = WaitingFor::DistributeAmong {
            player: PlayerId(0),
            total: 3,
            targets: vec![
                TargetRef::Object(ObjectId(1)),
                TargetRef::Object(ObjectId(2)),
            ],
            unit: DistributionUnit::Damage,
            scope: DistributionScope::ResolutionCandidates {
                pending_effect: Box::new(pending),
            },
        };

        let wire = client_state_wire_value(&state).expect("client projection serializes");
        let pending_effect = &wire["waiting_for"]["data"]["scope"]["data"]["pending_effect"];
        assert!(pending_effect.is_object(), "reach guard: {wire}");
        assert!(
            pending_effect["context"]
                .get("parent_target_iteration_members")
                .is_none(),
            "wire payload leaked iteration members: {pending_effect}"
        );
        assert!(pending_effect["context"]
            .get("damage_delivery_owner")
            .is_none());
        assert!(wire.get("next_damage_delivery_owner_id").is_none());

        let filtered = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(filtered.next_damage_delivery_owner_id, 0);
        let filtered_json = serde_json::to_value(&filtered).expect("filtered view serializes");
        let filtered_pending =
            &filtered_json["waiting_for"]["data"]["scope"]["data"]["pending_effect"];
        assert!(filtered_pending.is_object());
        assert!(filtered_pending["context"]
            .get("damage_delivery_owner")
            .is_none());
        let decoded: GameState =
            serde_json::from_value(filtered_json).expect("viewer state decodes");
        assert!(matches!(
            decoded.waiting_for,
            WaitingFor::DistributeAmong { .. }
        ));

        // Reach guard: the trusted serialization of the same state carries the
        // provenance, so its absence above is the projection's own redaction.
        let trusted = serde_json::to_value(&state).expect("trusted state serializes");
        assert!(
            trusted["waiting_for"]["data"]["scope"]["data"]["pending_effect"]["context"]
                .get("parent_target_iteration_members")
                .is_some()
        );
        assert_eq!(
            trusted["waiting_for"]["data"]["scope"]["data"]["pending_effect"]["context"]
                ["damage_delivery_owner"],
            12
        );
        assert_eq!(trusted["next_damage_delivery_owner_id"], 13);
    }

    /// CR 605.4a + CR 117.3c: `client_state_wire_value` is a defence-in-depth
    /// boundary.
    ///
    /// All four projections — direct `wrap` for the prompt owner and for an
    /// opponent, and `wrap_filtered` over both filtered states — must omit both
    /// root keys and every private sentinel, while the public prompt survives.
    /// The structural half fails if either field is renamed without updating
    /// `client_state_wire_value`: the trusted root must contain exactly the
    /// snake-case key, the client root must not.
    #[test]
    fn triggered_mana_sidecar_and_construction_recipient_never_reach_the_client_envelope() {
        use crate::types::ability::QuantityExpr;
        use crate::types::game_state::{
            ManaTriggerFixedPointResume, TriggeredManaResume, TriggeredManaStage,
        };
        use crate::types::resolved_commands::{RulesExecutionNodeRef, SettlementNodeOrdinal};

        const MARKER: &str = "WIRE-PRIVATE-ORACLE-SENTINEL";

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let hidden = create_object(
            &mut state,
            CardId(70_601),
            PlayerId(0),
            "Hidden Wire Source".to_string(),
            Zone::Battlefield,
        );
        let mut pending = PendingTrigger::ordinary(
            hidden,
            PlayerId(0),
            None,
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                hidden,
                PlayerId(0),
            )),
            1,
        );
        pending.description = Some(MARKER.to_string());
        state.pending_triggered_mana_resume = Some(Box::new(TriggeredManaResume {
            current: Box::new(PendingTriggerContext::single(pending)),
            current_override: None,
            rules_execution_node: RulesExecutionNodeRef::TriggeredMana(SettlementNodeOrdinal(5)),
            accepted_tail: Vec::new(),
            collected_batches: Vec::new(),
            outer_resume: ManaTriggerFixedPointResume::Parent,
            stage: TriggeredManaStage::ChoosingModes,
        }));
        state.pending_trigger_construction_priority_recipient = Some(PlayerId(1));
        state.waiting_for = WaitingFor::AbilityModeChoice {
            player: PlayerId(2),
            modal: ModalChoice {
                min_choices: 1,
                max_choices: 1,
                mode_count: 2,
                ..Default::default()
            },
            source_id: hidden,
            mode_abilities: Vec::new(),
            is_activated: false,
            ability_index: None,
            ability_cost: None,
            activation_cost_snapshot: None,
            unavailable_modes: Vec::new(),
            activation_payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };

        let trusted = serde_json::to_value(&state).expect("serialize trusted state");
        let trusted_root = trusted.as_object().expect("trusted root object");
        assert!(
            trusted_root.contains_key("pending_triggered_mana_resume")
                && trusted_root.contains_key("pending_trigger_construction_priority_recipient"),
            "test precondition: trusted persistence keeps both authorities under their exact \
             snake-case keys"
        );

        let owner_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(2));
        let opponent_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        let projections = [
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(2))))
                .expect("direct owner wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(1))))
                .expect("direct opponent wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &owner_view,
                Some(PlayerId(2)),
            ))
            .expect("filtered owner wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &opponent_view,
                Some(PlayerId(1)),
            ))
            .expect("filtered opponent wrap serializes"),
        ];

        for (index, projection) in projections.iter().enumerate() {
            let client_state = &projection["state"];
            assert!(
                client_state.get("pending_triggered_mana_resume").is_none(),
                "projection {index} leaked the triggered-mana continuation key"
            );
            assert!(
                client_state
                    .get("pending_trigger_construction_priority_recipient")
                    .is_none(),
                "projection {index} leaked the construction recipient key"
            );
            let text = serde_json::to_string(projection).expect("projection serializes");
            assert!(
                !text.contains(MARKER),
                "projection {index} leaked the private sidecar payload"
            );
            assert!(
                client_state["waiting_for"] != serde_json::Value::Null,
                "projection {index} must retain the public prompt"
            );
        }

        assert!(
            state.pending_triggered_mana_resume.is_some()
                && state.pending_trigger_construction_priority_recipient == Some(PlayerId(1)),
            "projection must not alter the authoritative carriers"
        );
    }

    /// A `ClientGameStateRef::wrap` envelope must not ship the original Cube
    /// multiset to a client.
    #[test]
    fn client_wire_omits_the_original_cube_booster_pool() {
        const SENTINEL: &str = "Undealt cube wire sentinel";
        let mut state = GameState::new_two_player(42);
        state.booster_pack_pool = Some(std::sync::Arc::new(vec![
            "Dealt cube card".to_string(),
            SENTINEL.to_string(),
            SENTINEL.to_string(),
        ]));
        let trusted = serde_json::to_value(&state).expect("serialize trusted state");
        assert!(
            trusted.get("booster_pack_pool").is_some(),
            "test precondition: trusted persistence keeps the source under its snake-case key"
        );

        for viewer in [None, Some(PlayerId(1))] {
            let projection = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer))
                .expect("client envelope serializes");
            assert!(
                projection["state"].get("booster_pack_pool").is_none(),
                "viewer {viewer:?} envelope leaked the booster source key"
            );
            assert!(
                !projection.to_string().contains(SENTINEL),
                "viewer {viewer:?} envelope leaked an undealt source entry"
            );
        }
        assert!(
            state.booster_pack_pool.is_some(),
            "projection must not alter the authoritative source"
        );
    }

    #[test]
    fn stack_resolution_session_never_reaches_any_client_envelope() {
        use crate::types::game_state::{
            StackResolutionAutoPassOverlay, StackResolutionBudget, StackResolutionEntryFence,
            StackResolutionPolicy, StackResolutionSession,
        };

        const MARKER: &str = "WIRE-PRIVATE-STACK-SESSION-SENTINEL";

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let entry = StackEntry {
            id: ObjectId(70_701),
            source_id: ObjectId(70_702),
            controller: PlayerId(0),
            kind: StackEntryKind::TriggeredAbility {
                source_id: ObjectId(70_702),
                ability: Box::new(ResolvedAbility::new(
                    Effect::NoOp,
                    Vec::new(),
                    ObjectId(70_702),
                    PlayerId(0),
                )),
                condition: None,
                trigger_event: None,
                description: Some(MARKER.to_string()),
                source_name: MARKER.to_string(),
                subject_match_count: None,
                damage_total: None,
                die_result: None,
                provenance: None,
            },
        };
        state.stack_resolution_session = Some(StackResolutionSession {
            entries: vec![StackResolutionEntryFence::capture(&entry)],
            cursor: 0,
            representatives: BTreeSet::from([PlayerId(0)]),
            verified_pass_owners: BTreeSet::new(),
            budget: StackResolutionBudget::from_legacy_max_resolutions(3),
            policy: StackResolutionPolicy::Committed,
            auto_pass_overlay: StackResolutionAutoPassOverlay {
                baseline: BTreeMap::new(),
            },
        });

        let trusted = serde_json::to_value(&state).expect("serialize trusted state");
        assert!(
            trusted
                .as_object()
                .expect("trusted state is an object")
                .contains_key("stack_resolution_session"),
            "test precondition: trusted persistence retains the exact private key"
        );

        let owner_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let opponent_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(1));
        let projections = [
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
                .expect("direct owner wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(1))))
                .expect("direct opponent wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &owner_view,
                Some(PlayerId(0)),
            ))
            .expect("filtered owner wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &opponent_view,
                Some(PlayerId(1)),
            ))
            .expect("filtered opponent wrap serializes"),
        ];

        for (index, projection) in projections.iter().enumerate() {
            assert!(
                projection["state"]
                    .get("stack_resolution_session")
                    .is_none(),
                "projection {index} leaked the private session key"
            );
            assert!(
                !serde_json::to_string(projection)
                    .expect("projection serializes")
                    .contains(MARKER),
                "projection {index} leaked private session provenance"
            );
        }

        assert!(
            state.stack_resolution_session.is_some(),
            "projection must not mutate the authoritative session"
        );
    }

    /// The reaction-aware Pass turn record is engine-private: the trusted state
    /// carries it, no client envelope does (the client reads only the derived
    /// `passTurnResponseTo`).
    #[test]
    fn pass_turn_shortcuts_never_reach_any_client_envelope() {
        use crate::types::game_state::{AutoPassMode, PassTurnShortcut, TurnBoundary};

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.pass_turn_shortcuts.insert(
            PlayerId(0),
            PassTurnShortcut {
                installer: PlayerId(0),
                mode: AutoPassMode::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                },
                consumed_step: None,
                held_for: None,
                passed_triggers: Vec::new(),
                released_window: None,
            },
        );
        let trusted = serde_json::to_value(&state).expect("serialize trusted state");
        assert!(
            trusted
                .as_object()
                .expect("trusted state is an object")
                .contains_key("pass_turn_shortcuts"),
            "test precondition: trusted persistence retains the record"
        );

        let owner_view = crate::game::visibility::filter_state_for_viewer(&state, PlayerId(0));
        let projections = [
            serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(0))))
                .expect("direct wrap serializes"),
            serde_json::to_value(ClientGameStateRef::wrap_filtered(
                &state,
                &owner_view,
                Some(PlayerId(0)),
            ))
            .expect("filtered wrap serializes"),
        ];
        for (index, projection) in projections.iter().enumerate() {
            assert!(
                projection["state"].get("pass_turn_shortcuts").is_none(),
                "projection {index} leaked the private Pass turn record"
            );
        }
    }

    // ---------------------------------------------------------------------
    // `current_target_kind` — the engine-classified target announcement.
    //
    // Every test below asserts through `derive_views` / `derive_filtered_views`,
    // never through the private classifier, so each one also covers the
    // projection wiring: no test here can pass while the field is left
    // unpopulated.
    // ---------------------------------------------------------------------

    fn two_player_state() -> GameState {
        GameState::new(FormatConfig::standard(), 2, 42)
    }

    /// An object in `zone` whose post-layer type line is exactly `core_types`.
    fn offered_object(
        state: &mut GameState,
        name: &str,
        zone: Zone,
        core_types: Vec<CoreType>,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, PlayerId(0), name.to_string(), zone);
        state
            .objects
            .get_mut(&id)
            .expect("the object was just created")
            .card_types
            .core_types = core_types;
        id
    }

    /// `TargetSelectionSlot` has no `Default`, so every field is spelled out.
    /// The classifier reads neither `effect_kind` nor `effect_detail`, so both
    /// carry the same inert filler in every fixture and a reader should not
    /// look for meaning in them.
    fn target_slot(legal_targets: Vec<TargetRef>) -> TargetSelectionSlot {
        TargetSelectionSlot {
            legal_targets,
            optional: false,
            chooser: None,
            effect_kind: EffectKind::DealDamage,
            effect_detail: TargetEffectDetail::None,
        }
    }

    /// A live `TriggerTargetSelection`. All ten fields are written out because
    /// this is a struct literal, not a deserialization — the variant's
    /// `serde(default)` attributes do not apply here.
    fn trigger_prompt(
        target_slots: Vec<TargetSelectionSlot>,
        selection: TargetSelectionProgress,
    ) -> WaitingFor {
        WaitingFor::TriggerTargetSelection {
            player: PlayerId(0),
            trigger_controller: None,
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots,
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection,
            source_id: None,
            description: None,
        }
    }

    /// The common fixture: a live trigger announcement whose current slot
    /// offers `offer`.
    fn offering(offer: Vec<TargetRef>) -> WaitingFor {
        trigger_prompt(
            Vec::new(),
            TargetSelectionProgress {
                current_legal_targets: offer,
                ..Default::default()
            },
        )
    }

    fn kind_of(state: &GameState) -> Option<TargetChoiceKind> {
        derive_views(state, Some(PlayerId(0))).current_target_kind
    }

    /// CR 115.1's targets are "object(s)
    /// and/or player(s)"; an offer holding both must name both halves rather
    /// than collapsing to whichever half the client happens to inspect.
    #[test]
    fn a_mixed_offer_names_both_objects_and_players() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![
            TargetRef::Object(bear),
            TargetRef::Player(PlayerId(1)),
        ]);

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.current_target_kind,
            Some(TargetChoiceKind::ObjectsAndPlayers {
                category: TargetObjectCategory::Creature
            }),
            "a mixed offer must name BOTH halves; naming only the object half is #7692 itself"
        );

        // THE WIRE CONTRACT for a payload-carrying variant. Unlike the
        // payload-free pin on the player-only offer, this one IS sensitive to
        // the tagging mode: dropping
        // `content = "data"` flattens the category alongside the tag and reds
        // here. The client mirror is hand-written with no generated binding to
        // force agreement, so this assertion is the only thing holding the two
        // hand-written sides of the contract together.
        assert_eq!(
            serde_json::to_value(&views).expect("the derived views serialize")
                ["current_target_kind"],
            serde_json::json!({
                "type": "ObjectsAndPlayers",
                "data": { "category": "Creature" }
            }),
            "the mixed variant's wire shape is what phase 2 renders the noun from"
        );
    }

    /// The mixed arm must not swallow the pure-player case.
    #[test]
    fn an_all_player_offer_names_players() {
        let mut state = two_player_state();
        state.waiting_for = offering(vec![
            TargetRef::Player(PlayerId(0)),
            TargetRef::Player(PlayerId(1)),
        ]);

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.current_target_kind,
            Some(TargetChoiceKind::Players),
            "an offer of players only is `Players`, not the mixed kind"
        );

        // The WIRE form of the payload-free variant — a different claim from
        // the classification above: that one pins the classifier, this one pins
        // what a player-only offer actually reaches the client as.
        //
        // WHAT THIS DOES NOT PIN, stated so nobody reads a guarantee into it:
        // `Players` carries no payload, so `content = "data"` has nothing to
        // wrap and its encoding is IDENTICAL under adjacent and internal
        // tagging. This assertion therefore cannot detect a change of tagging
        // mode. The variants that can are the payload-carrying ones, pinned by
        // `a_mixed_offer_names_both_objects_and_players` and
        // `a_creature_offer_is_narrowed_past_nonland_permanent`.
        assert_eq!(
            serde_json::to_value(&views).expect("the derived views serialize")
                ["current_target_kind"],
            serde_json::json!({ "type": "Players" }),
            "a payload-free variant reaches the wire as a bare tagged object, with no content key"
        );
    }

    /// CR 109.1 + CR 110.4: the narrowest true category wins, so a
    /// creature-only offer is a creature and not merely a nonland permanent.
    #[test]
    fn a_creature_offer_is_narrowed_past_nonland_permanent() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        let elf = offered_object(
            &mut state,
            "Elf",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![TargetRef::Object(bear), TargetRef::Object(elf)]);

        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.current_target_kind,
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "an all-creature offer narrows to Creature; stopping at NonlandPermanent means the \
             land test ran before the creature test"
        );

        // The SECOND tagging-sensitive encoding, pinned so neither payload-
        // carrying variant can move unobserved. Placed after the narrowing
        // claim above deliberately: a serialization failure must not fire first
        // and leave the row's primary claim unprobed.
        assert_eq!(
            serde_json::to_value(&views).expect("the derived views serialize")
                ["current_target_kind"],
            serde_json::json!({
                "type": "Objects",
                "data": { "category": "Creature" }
            }),
            "the object-only variant's wire shape"
        );
    }

    /// The same narrowing for CR 110.4's planeswalker permanent type.
    #[test]
    fn a_planeswalker_offer_is_narrowed_past_nonland_permanent() {
        let mut state = two_player_state();
        let jace = offered_object(
            &mut state,
            "Jace",
            Zone::Battlefield,
            vec![CoreType::Planeswalker],
        );
        state.waiting_for = offering(vec![TargetRef::Object(jace)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Planeswalker
            }),
            "an all-planeswalker offer narrows to Planeswalker"
        );
    }

    /// Narrowing did not eat the NonlandPermanent arm: a permanent
    /// that is neither creature nor planeswalker still reaches it.
    #[test]
    fn a_nonland_noncreature_permanent_offer_stays_nonland_permanent() {
        let mut state = two_player_state();
        let signet = offered_object(
            &mut state,
            "Signet",
            Zone::Battlefield,
            vec![CoreType::Artifact],
        );
        state.waiting_for = offering(vec![TargetRef::Object(signet)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::NonlandPermanent
            }),
            "a lone battlefield artifact is a nonland permanent — deleting that arm reds here"
        );
    }

    /// CR 110.4: a land in the offer widens the answer to the bare
    /// permanent category, because "nonland permanent" is then false of it.
    #[test]
    fn a_land_and_creature_offer_widens_to_permanent() {
        let mut state = two_player_state();
        let forest = offered_object(
            &mut state,
            "Forest",
            Zone::Battlefield,
            vec![CoreType::Land],
        );
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![TargetRef::Object(forest), TargetRef::Object(bear)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Permanent
            }),
            "a Land beside a Creature widens to Permanent; dropping the land test would call this \
             offer a nonland permanent, which is false of the Forest"
        );
    }

    /// The hostile fixture: a Land Planeswalker (the Wrenn
    /// and One shape, `core_types = [Land, Planeswalker]`) beside an ordinary
    /// creature must widen to Permanent rather than break the lattice.
    #[test]
    fn a_land_planeswalker_beside_a_creature_widens_to_permanent() {
        let mut state = two_player_state();
        let wrenn = offered_object(
            &mut state,
            "Wrenn and One",
            Zone::Battlefield,
            vec![CoreType::Land, CoreType::Planeswalker],
        );
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![TargetRef::Object(wrenn), TargetRef::Object(bear)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Permanent
            }),
            "a Land Planeswalker beside a Creature is neither all-creature nor all-planeswalker \
             nor land-free, so the honest answer is the bare permanent category"
        );
    }

    /// The same card offered ALONE narrows back to Planeswalker. Paired with
    /// `a_land_planeswalker_beside_a_creature_widens_to_permanent`: together they
    /// prove the lattice moves in both directions rather than defaulting one way.
    #[test]
    fn a_land_planeswalker_alone_is_named_a_planeswalker() {
        let mut state = two_player_state();
        let wrenn = offered_object(
            &mut state,
            "Wrenn and One",
            Zone::Battlefield,
            vec![CoreType::Land, CoreType::Planeswalker],
        );
        state.waiting_for = offering(vec![TargetRef::Object(wrenn)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Planeswalker
            }),
            "offered alone it IS all-planeswalker; moving the land guard above the planeswalker \
             guard would answer Permanent here"
        );
    }

    /// CR 110.1 + CR 115.2: a permanent is a card on the battlefield,
    /// and an off-battlefield object can still be a legal target. A creature
    /// card in a graveyard must not be called a permanent.
    #[test]
    fn a_graveyard_card_offer_is_not_called_a_permanent() {
        let mut state = two_player_state();
        let corpse = offered_object(
            &mut state,
            "Dead Bear",
            Zone::Graveyard,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![TargetRef::Object(corpse)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Object
            }),
            "a creature CARD in a graveyard is an object, not a permanent — dropping the zone \
             gate would call it a creature permanent"
        );
    }

    /// CR 112.1: a spell is a card on the stack. The paired positive for
    /// `an_ability_on_the_stack_is_not_called_a_spell`, so that row's negative
    /// cannot pass on a dead predicate.
    #[test]
    fn a_spell_offer_names_a_spell() {
        let mut state = two_player_state();
        let bolt = offered_object(
            &mut state,
            "Lightning Bolt",
            Zone::Stack,
            vec![CoreType::Instant],
        );
        state.stack.push_back(StackEntry {
            id: bolt,
            source_id: bolt,
            controller: PlayerId(0),
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 1,
            },
        });
        state.waiting_for = offering(vec![TargetRef::Object(bolt)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Spell
            }),
            "a stack object whose stack entry is a Spell is a spell"
        );
    }

    /// CR 113.7a: an activated ability exists on the stack
    /// independently of its source and is NOT a spell (CR 112.1). Stack
    /// residency alone must not answer this.
    #[test]
    fn an_ability_on_the_stack_is_not_called_a_spell() {
        let mut state = two_player_state();
        let source = offered_object(
            &mut state,
            "Prodigal Sorcerer",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        let ability_object = offered_object(&mut state, "Pinger Ability", Zone::Stack, vec![]);
        let ability = ResolvedAbility::new(
            Effect::unimplemented("ping", "inert fixture effect"),
            vec![],
            source,
            PlayerId(0),
        );
        state.stack.push_back(StackEntry {
            id: ability_object,
            source_id: source,
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: source,
                ability: Box::new(ability),
            },
        });
        state.waiting_for = offering(vec![TargetRef::Object(ability_object)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Object
            }),
            "an ability on the stack is an object but not a spell; answering Spell for any \
             Zone::Stack object reds here while row 10 still passes"
        );
    }

    /// CR 400.2: an offered object the projection cannot resolve
    /// degrades the WHOLE answer, rather than being dropped so the remainder
    /// can be classified confidently. The fixture deliberately mixes a
    /// resolvable creature with an unresolvable id: a `filter_map` drop would
    /// answer Creature here, which is false of the real offer.
    #[test]
    fn an_unresolvable_offered_object_degrades_to_object() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        let missing = ObjectId(9_999);
        assert!(
            !state.objects.contains_key(&missing),
            "reach-guard: the fixture id must really be absent from `state.objects`, or this test \
             is measuring an ordinary two-creature offer"
        );
        state.waiting_for = offering(vec![TargetRef::Object(bear), TargetRef::Object(missing)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Object
            }),
            "one unresolvable member degrades the whole classification; swapping the \
             all-or-nothing collect for a filter-map drop answers Creature and reds here"
        );
    }

    /// An empty offer on a LIVE prompt yields no kind. The absence of
    /// an offer is not a kind of choice. This state is reached, not merely
    /// total: an all-optional announcement can auto-skip to completion and
    /// install a progress whose `current_legal_targets` is empty.
    #[test]
    fn an_empty_offer_on_a_live_prompt_emits_no_kind() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );

        state.waiting_for = offering(vec![]);
        assert!(
            matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }),
            "reach-guard: the prompt must be LIVE, or this test merely repeats the no-prompt case"
        );
        assert_eq!(
            kind_of(&state),
            None,
            "an empty offer on a live prompt publishes no kind"
        );

        // PAIRED POSITIVE, same prompt shape: proves the `None` above is caused
        // by the empty offer and not by a fixture that failed to install a
        // classifiable prompt at all.
        state.waiting_for = offering(vec![TargetRef::Object(bear)]);
        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "the identical prompt shape with a non-empty offer DOES classify"
        );
    }

    /// No prompt means no wire key, AND the key is genuinely present when a
    /// prompt is live. Both halves live in one test on purpose: without the
    /// positive half, the negative passes even if the field is never populated
    /// at all. It is also the negative for the whole gate — every `WaitingFor`
    /// variant outside the two gated ones reaches the same arm.
    #[test]
    fn no_targeting_prompt_emits_no_kind() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );

        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.current_target_kind, None,
            "a non-targeting prompt publishes no kind"
        );
        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        assert!(
            wire.get("current_target_kind").is_none(),
            "the key must be absent from the wire at Priority, got {wire}"
        );

        state.waiting_for = offering(vec![TargetRef::Object(bear)]);
        let views = derive_views(&state, Some(PlayerId(0)));
        assert_eq!(
            views.current_target_kind,
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "the paired positive: a live prompt DOES populate the field"
        );
        let wire = serde_json::to_value(&views).expect("the derived views serialize");
        assert!(
            wire.get("current_target_kind").is_some(),
            "the key must reach the wire under a live prompt, got {wire}"
        );
    }

    /// The filtered projection agrees on a public offer. It must do so
    /// by delegating to `derive_views(filtered_state, ..)`, not by re-sourcing
    /// from authoritative state: re-sourcing would characterize an object the
    /// viewer is not entitled to characterize (CR 400.2).
    #[test]
    fn the_filtered_projection_agrees_on_a_public_offer() {
        let mut state = two_player_state();
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        state.waiting_for = offering(vec![
            TargetRef::Object(bear),
            TargetRef::Player(PlayerId(0)),
        ]);

        let viewer = PlayerId(1);
        let filtered = crate::game::visibility::filter_state_for_viewer(&state, viewer);
        assert!(
            matches!(
                filtered.waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
            "reach-guard: filtering must retain the public prompt, or the assertion below is \
             about a state with nothing to classify"
        );

        assert_eq!(
            derive_filtered_views(&state, &filtered, Some(viewer)).current_target_kind,
            Some(TargetChoiceKind::ObjectsAndPlayers {
                category: TargetObjectCategory::Creature
            }),
            "a public battlefield offer classifies identically through the filtered path"
        );
    }

    /// Provenance axis 1: the kind binds to the LIVE slot, not slot 0.
    /// The two slots classify differently on purpose, so reading
    /// `target_slots[0]` answers Permanent and reds.
    #[test]
    fn the_kind_binds_to_the_live_slot_not_the_first_slot() {
        let mut state = two_player_state();
        let forest = offered_object(
            &mut state,
            "Forest",
            Zone::Battlefield,
            vec![CoreType::Land],
        );
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );

        state.waiting_for = trigger_prompt(
            vec![
                target_slot(vec![TargetRef::Object(forest)]),
                target_slot(vec![TargetRef::Object(bear)]),
            ],
            TargetSelectionProgress {
                current_slot: 1,
                selected_slots: vec![Some(TargetRef::Object(forest))],
                current_legal_targets: vec![TargetRef::Object(bear)],
                repair: None,
            },
        );

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "slot 1 is live and offers a creature; reading slot 0's Land answers Permanent"
        );
    }

    /// BOTH gated variants are classified. Every other unit test here
    /// drives `TriggerTargetSelection`; dropping `TargetSelection` from the
    /// combined arm would leave every ordinary spell cast, activated ability
    /// and loyalty activation publishing nothing, with all of them still green.
    #[test]
    fn a_pending_cast_target_selection_is_classified_too() {
        let mut state = two_player_state();
        let spell = offered_object(&mut state, "Shock", Zone::Stack, vec![CoreType::Instant]);
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );
        let ability = ResolvedAbility::new(
            Effect::unimplemented("damage", "inert fixture effect"),
            vec![],
            spell,
            PlayerId(0),
        );

        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast: Box::new(PendingCast::new(
                spell,
                CardId(1),
                ability,
                ManaCost::NoCost,
            )),
            target_slots: vec![target_slot(vec![TargetRef::Object(bear)])],
            mode_labels: Vec::new(),
            selection: TargetSelectionProgress {
                current_legal_targets: vec![TargetRef::Object(bear)],
                ..Default::default()
            },
        };

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "the PendingCast-carrying variant is classified by the same combined arm"
        );
    }

    /// CR 205.1b: an effect can make a permanent a creature while it
    /// is "still a planeswalker", so both guards are true of this object. It is
    /// the ONLY input on which the guard ORDER is observable, and therefore the
    /// only fixture here that reds a swapped Creature/Planeswalker order — the
    /// Land Planeswalker fixtures never make both guards true.
    #[test]
    fn an_animated_planeswalker_is_named_a_creature_not_a_planeswalker() {
        let mut state = two_player_state();
        let gideon = offered_object(
            &mut state,
            "Gideon Blackblade",
            Zone::Battlefield,
            vec![CoreType::Planeswalker, CoreType::Creature],
        );
        state.waiting_for = offering(vec![TargetRef::Object(gideon)]);

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "both guards hold on an animated planeswalker; Creature is tested first, so swapping \
             the two guards answers Planeswalker and reds exactly here"
        );
    }

    /// Provenance axis 2: the kind reads the NARROWED offer, not the slot's
    /// declared set. Only one slot exists, so `current_slot` is 0 and
    /// `the_kind_binds_to_the_live_slot_not_the_first_slot` cannot catch this
    /// revert; reading
    /// `target_slots[current_slot].legal_targets` answers Permanent.
    #[test]
    fn the_kind_reads_the_narrowed_offer_not_the_slots_declared_set() {
        let mut state = two_player_state();
        let forest = offered_object(
            &mut state,
            "Forest",
            Zone::Battlefield,
            vec![CoreType::Land],
        );
        let bear = offered_object(
            &mut state,
            "Bear",
            Zone::Battlefield,
            vec![CoreType::Creature],
        );

        state.waiting_for = trigger_prompt(
            vec![target_slot(vec![
                TargetRef::Object(forest),
                TargetRef::Object(bear),
            ])],
            TargetSelectionProgress {
                current_slot: 0,
                selected_slots: Vec::new(),
                current_legal_targets: vec![TargetRef::Object(bear)],
                repair: None,
            },
        );

        assert_eq!(
            kind_of(&state),
            Some(TargetChoiceKind::Objects {
                category: TargetObjectCategory::Creature
            }),
            "the declared set holds a Land and would classify Permanent; the narrowed offer the \
             client actually renders holds only the creature"
        );
    }

    #[test]
    fn sleeves_change_recipient_payload_without_changing_rules_identity() {
        use crate::types::display_only::rules_projection;
        use crate::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};

        let state = GameState::new_two_player(42);
        let mut dressed = state.clone();
        dressed.players[0].set_setup_sleeve(Some(SleeveRef::Pattern {
            pattern: SleevePattern::Panel,
            color: SleeveColor::from_rgb(0x171e2a),
        }));

        assert_eq!(
            rules_projection(&state).unwrap(),
            rules_projection(&dressed).unwrap()
        );
        for viewer in [Some(P0), Some(P1), None] {
            let wire =
                |state| serde_json::to_value(ClientGameStateRef::wrap(state, viewer)).unwrap();
            let plain = wire(&state);
            let dressed = wire(&dressed);
            assert_ne!(plain, dressed);
            assert_eq!(dressed["state"]["players"][0]["sleeve"]["pattern"], "Panel");
            assert_eq!(
                plain["derived"]["waiting_for_identity"],
                dressed["derived"]["waiting_for_identity"]
            );
        }
    }

    #[test]
    fn sleeves_follow_owner_and_library_storage() {
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.state.players[0].set_setup_sleeve(Some(SleeveRef::Pattern {
            pattern: SleevePattern::Panel,
            color: SleeveColor::from_rgb(0x171e2a),
        }));
        scenario.state.players[1].set_setup_sleeve(Some(SleeveRef::Pattern {
            pattern: SleevePattern::Slash,
            color: SleeveColor::from_rgb(0x763137),
        }));
        let creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        scenario
            .state
            .objects
            .get_mut(&creature)
            .unwrap()
            .controller = P1;
        let copy = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let token = scenario.state.objects.get_mut(&copy).unwrap();
        token.is_token = true;
        token.controller = P1;
        token.face_down = true;
        let library_card = scenario.add_real_card(P0, "Walking Corpse", Zone::Library, db);

        let wire =
            serde_json::to_value(ClientGameStateRef::wrap(&scenario.state, Some(P1))).unwrap();
        assert_eq!(wire["state"]["card_back_seats"][creature.0.to_string()], 0);
        assert_eq!(wire["state"]["card_back_seats"][copy.0.to_string()], 0);
        let opponent_wire =
            serde_json::to_value(ClientGameStateRef::wrap(&scenario.state, Some(P0))).unwrap();
        assert_eq!(
            opponent_wire["state"]["card_back_seats"][copy.0.to_string()],
            0
        );
        assert!(wire["state"]["card_back_seats"][library_card.0.to_string()].is_null());
        assert_eq!(wire["state"]["players"][0]["sleeve"]["pattern"], "Panel");

        let mut shared = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
        shared.state.players[0].sleeve = scenario.state.players[0].sleeve;
        let card = shared.add_real_card(P0, "Dandân", Zone::Library, db);
        let wire = serde_json::to_value(ClientGameStateRef::wrap(&shared.state, Some(P1))).unwrap();
        assert_eq!(wire["derived"]["shared_piles"]["library"], 0);
        assert!(wire["state"]["card_back_seats"][card.0.to_string()].is_null());
    }

    #[test]
    fn library_move_events_expose_the_endpoint_pile_only_for_individual_libraries() {
        use crate::game::scenario_db::GameScenarioDbExt;

        let db = crate::test_support::shared_card_db();
        for (mut scenario, expected_key) in [
            (GameScenario::new(), Some(1)),
            (
                GameScenario::new_with_format(FormatConfig::dandan(), 2, 42),
                None,
            ),
        ] {
            let card = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
            for destination in [Zone::Graveyard, Zone::Library] {
                let mut events = Vec::new();
                crate::game::zones::move_to_zone(
                    &mut scenario.state,
                    card,
                    destination,
                    &mut events,
                );
                let event = events
                    .iter()
                    .find(|event| {
                        matches!(event,
                            GameEvent::ZoneChanged { object_id, .. } if *object_id == card
                        )
                    })
                    .expect("move emits a zone-change event");
                let wire = serde_json::to_value(event).unwrap();
                assert_eq!(
                    wire["data"]["record"]["library_pile_seat"].as_u64(),
                    expected_key
                );
            }
        }
    }

    #[test]
    fn face_down_back_depends_on_public_owner_for_tokens_and_cards() {
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::sleeve::{SleeveColor, SleevePattern, SleeveRef};

        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        let card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let token = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        for id in [card, token] {
            let object = scenario.state.objects.get_mut(&id).unwrap();
            object.face_down = true;
            object.controller = P1;
            object.is_token = id == token;
        }
        let sleeve = SleeveRef::Pattern {
            pattern: SleevePattern::Panel,
            color: SleeveColor::from_rgb(0x171e2a),
        };
        for dressed in [P0, P1] {
            scenario.state.players[0].set_setup_sleeve((dressed == P0).then_some(sleeve));
            scenario.state.players[1].set_setup_sleeve((dressed == P1).then_some(sleeve));
            let wire =
                serde_json::to_value(ClientGameStateRef::wrap(&scenario.state, Some(P0))).unwrap();
            let backs = &wire["state"]["card_back_seats"];
            let card_back = &backs[card.0.to_string()];
            assert_eq!(card_back, &backs[token.0.to_string()]);
            assert_eq!(card_back.as_u64(), (dressed == P0).then_some(0));
        }
    }

    fn shared_piles_wire(state: &GameState, viewer: Option<PlayerId>) -> serde_json::Value {
        let filtered = match viewer {
            Some(viewer) => crate::game::visibility::filter_state_for_viewer(state, viewer),
            None => state.clone(),
        };
        let wire =
            serde_json::to_value(ClientGameStateRef::wrap_filtered(state, &filtered, viewer))
                .expect("serialize client state");
        wire["derived"].clone()
    }

    #[test]
    fn shared_piles_names_the_holder_for_a_shared_zone_format() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        let both = Some(SharedPilesView {
            library: Some(PlayerId(0)),
            graveyard: Some(PlayerId(0)),
        });
        assert_eq!(derive_views(&state, None).shared_piles, both);
        let json = serde_json::to_value(derive_views(&state, None)).unwrap();
        assert_eq!(
            json["shared_piles"],
            serde_json::json!({"library": 0, "graveyard": 0})
        );

        // The descriptor and the storage accessor agree on the holder.
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Seat One Card".to_string(),
            Zone::Library,
        );
        state.library_of_mut(PlayerId(1)).push_back(card);
        assert!(state.players[0].library.contains(&card));
        assert!(state.players[1].library.is_empty());
    }

    /// CR 121.1 + CR 702.24a: the unless-payment draw view resolves the
    /// instruction's count against the pending ability (fixed, zero and
    /// dynamic) and carries the repetition; any other prompt has none.
    #[test]
    fn unless_draw_cost_resolves_the_count_and_repetition() {
        use crate::types::ability::{
            AbilityCost, Effect, PlayerScope, QuantityExpr, QuantityRef, ResolvedAbility,
        };
        let mut state = GameState::new_two_player(42);
        assert_eq!(derive_views(&state, None).unless_draw_cost, None);
        let draw = |count: QuantityExpr| AbilityCost::EffectCost {
            effect: Box::new(Effect::Draw {
                count,
                target: TargetFilter::Controller,
            }),
        };
        let prompt = |cost: AbilityCost, repeat: Option<u32>| WaitingFor::UnlessPayment {
            player: PlayerId(0),
            cost,
            pending_effect: Box::new(
                ResolvedAbility::new(Effect::NoOp, vec![], ObjectId(1), PlayerId(0)).into(),
            ),
            trigger_event: None,
            effect_description: None,
            remaining: Vec::new(),
            repeat,
            affected_object: None,
        };
        for (count, repeat, expected) in [
            (QuantityExpr::Fixed { value: 1 }, None, (1, 1)),
            (QuantityExpr::Fixed { value: 3 }, None, (3, 1)),
            (QuantityExpr::Fixed { value: 0 }, None, (0, 1)),
            (QuantityExpr::Fixed { value: -2 }, None, (0, 1)),
            (QuantityExpr::Fixed { value: 1 }, Some(65), (1, 65)),
        ] {
            state.waiting_for = prompt(draw(count), repeat);
            assert_eq!(
                derive_views(&state, None).unless_draw_cost,
                Some(UnlessDrawCostView {
                    cards: expected.0,
                    instructions: expected.1,
                    stage: UnlessDrawPaymentStage::Offered,
                })
            );
        }
        // A dynamic count is resolved by the engine, here P0's hand size.
        for _ in 0..4 {
            create_object(
                &mut state,
                CardId(0),
                PlayerId(0),
                "Hand Card".to_string(),
                Zone::Hand,
            );
        }
        state.waiting_for = prompt(
            draw(QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::Controller,
                },
            }),
            None,
        );
        assert_eq!(
            derive_views(&state, None).unless_draw_cost,
            Some(UnlessDrawCostView {
                cards: 4,
                instructions: 1,
                stage: UnlessDrawPaymentStage::Offered,
            })
        );
        // A non-draw unless cost has no draw view.
        state.waiting_for = prompt(
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 2 },
            },
            None,
        );
        assert_eq!(derive_views(&state, None).unless_draw_cost, None);
    }

    #[test]
    fn shared_piles_is_absent_for_per_player_formats() {
        let standard = GameState::new(FormatConfig::standard(), 2, 42);
        assert_eq!(derive_views(&standard, None).shared_piles, None);
        let json = serde_json::to_value(derive_views(&standard, None)).unwrap();
        assert!(json.get("shared_piles").is_none());
        let commander = GameState::new(FormatConfig::commander(), 2, 42);
        assert_eq!(derive_views(&commander, None).shared_piles, None);
        // Reach-guard: the same function answers `Some` for the shared format.
        assert!(
            derive_views(&GameState::new(FormatConfig::dandan(), 2, 42), None)
                .shared_piles
                .is_some()
        );
    }

    #[test]
    fn shared_piles_survives_every_viewer_projection() {
        let state = GameState::new(FormatConfig::dandan(), 2, 42);
        for viewer in [Some(PlayerId(0)), Some(PlayerId(1)), None] {
            assert_eq!(
                shared_piles_wire(&state, viewer)["shared_piles"],
                serde_json::json!({"library": 0, "graveyard": 0}),
                "viewer {viewer:?}"
            );
        }
        let local = serde_json::to_value(ClientGameStateRef::wrap(&state, Some(PlayerId(1))))
            .expect("serialize local client state");
        assert_eq!(
            local["derived"]["shared_piles"],
            serde_json::json!({"library": 0, "graveyard": 0})
        );
    }

    #[test]
    fn shared_piles_holder_is_the_lowest_seat_not_the_first_in_turn_order() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        state.seat_order = vec![PlayerId(1), PlayerId(0)];
        assert_eq!(
            derive_views(&state, None).shared_piles.unwrap().library,
            Some(PlayerId(0))
        );
    }

    #[test]
    fn debug_library_projection_reads_the_shared_pile_for_the_non_holder_seat() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        state.debug_mode = true;
        state.debug_permitted.insert(PlayerId(1));
        let card = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Shared Pile Card".to_string(),
            Zone::Library,
        );
        let views = derive_views(&state, Some(PlayerId(1)));
        assert_eq!(
            views.debug_library_cards,
            vec![DebugLibraryCardView {
                object_id: card,
                name: "Shared Pile Card".to_string(),
                printed_ref: None,
                printing: Default::default(),
            }]
        );
    }

    /// CR 805.5a: the browser scheduler's owner list names every living
    /// teammate on a parked shared-team window, minus seats that already
    /// passed — and collapses to the single holder in individual formats.
    #[test]
    fn priority_decision_bindings_list_unpassed_teammates_on_a_parked_window() {
        let binding = |semantic_owner: PlayerId, authorized_actor: PlayerId| DecisionBinding {
            semantic_owner,
            authorized_actor,
        };
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert_eq!(
            derive_views(&state, None).priority_decision_bindings,
            vec![
                binding(PlayerId(0), PlayerId(0)),
                binding(PlayerId(1), PlayerId(1))
            ]
        );

        // A passed member has no new decision until someone acts.
        state.priority_passes.insert(PlayerId(0));
        assert_eq!(
            derive_views(&state, None).priority_decision_bindings,
            vec![binding(PlayerId(1), PlayerId(1))]
        );

        // Only the holder left unpassed: the list would repeat the window's
        // player, so it is omitted and consumers fall back to the holder.
        state.priority_passes.clear();
        state.priority_passes.insert(PlayerId(1));
        assert!(derive_views(&state, None)
            .priority_decision_bindings
            .is_empty());

        // Non-priority windows carry no binding list.
        state.waiting_for = WaitingFor::GameOver { winner: None };
        assert!(derive_views(&state, None)
            .priority_decision_bindings
            .is_empty());

        // Individual formats never publish a list: the holder is the only
        // owner, which `WaitingFor::Priority` already names.
        let mut solo = GameState::new(FormatConfig::standard(), 2, 42);
        solo.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        assert!(derive_views(&solo, None)
            .priority_decision_bindings
            .is_empty());

        // A live non-Priority prompt with a non-empty authority still
        // publishes nothing: this pins the Priority gate, not vacuity.
        state.priority_passes.clear();
        state.waiting_for = WaitingFor::TargetSelection {
            player: PlayerId(0),
            pending_cast: Box::new(PendingCast::new(
                ObjectId(1),
                CardId(1),
                ResolvedAbility::new(
                    Effect::unimplemented("damage", "inert fixture effect"),
                    vec![],
                    ObjectId(1),
                    PlayerId(0),
                ),
                ManaCost::NoCost,
            )),
            target_slots: vec![target_slot(vec![])],
            mode_labels: Vec::new(),
            selection: TargetSelectionProgress::default(),
        };
        assert!(
            !crate::game::turn_control::pending_decision_bindings(&state).is_empty(),
            "reach: the authority is non-empty on this prompt, so [] proves the gate"
        );
        assert!(derive_views(&state, None)
            .priority_decision_bindings
            .is_empty());
    }

    /// CR 805.10b: the attack-confirm scheduler's owner list names every
    /// living teammate on a parked shared-team declaration — with no pass
    /// filter, since the declaration has no passes — and collapses to the
    /// single holder in individual formats.
    #[test]
    fn declare_attackers_bindings_list_the_whole_attacking_team() {
        let binding = |semantic_owner: PlayerId, authorized_actor: PlayerId| DecisionBinding {
            semantic_owner,
            authorized_actor,
        };
        let declare_window = || WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: Vec::new(),
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: Vec::new(),
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = declare_window();
        assert_eq!(
            derive_views(&state, None).declare_attackers_decision_bindings,
            vec![
                binding(PlayerId(0), PlayerId(0)),
                binding(PlayerId(1), PlayerId(1))
            ]
        );

        // A recorded pass is a Priority-window concept; the declaration lists
        // every living teammate regardless.
        state.priority_passes.insert(PlayerId(1));
        assert_eq!(
            derive_views(&state, None).declare_attackers_decision_bindings,
            vec![
                binding(PlayerId(0), PlayerId(0)),
                binding(PlayerId(1), PlayerId(1))
            ]
        );
        state.priority_passes.clear();

        // Non-declaration windows carry no binding list.
        state.waiting_for = WaitingFor::GameOver { winner: None };
        assert!(derive_views(&state, None)
            .declare_attackers_decision_bindings
            .is_empty());

        // Individual formats never publish a list: the holder is the only
        // owner, which `WaitingFor::DeclareAttackers` already names.
        let mut solo = GameState::new(FormatConfig::standard(), 2, 42);
        solo.waiting_for = declare_window();
        assert!(derive_views(&solo, None)
            .declare_attackers_decision_bindings
            .is_empty());

        // A live Priority window with a non-empty authority still publishes
        // nothing here: this pins the DeclareAttackers gate, not vacuity.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        assert!(
            !derive_views(&state, None)
                .priority_decision_bindings
                .is_empty(),
            "reach: the sibling authority is non-empty on this prompt, so [] proves the gate"
        );
        assert!(derive_views(&state, None)
            .declare_attackers_decision_bindings
            .is_empty());
    }

    /// VM-D2: a controlled holder-only window publishes an empty view while
    /// the authority stays non-empty — the collapse keys on the OWNER
    /// projection, not the actors. Labeled predicate pin: per-seat pass
    /// states under control are unreachable through the production pass
    /// boundary (a controller-submitted pass records the whole team).
    #[test]
    fn controlled_holder_only_window_collapses_to_submitter_fallback() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        // The engine re-derives `priority_player` to the controller on a
        // controlled window; the imperative fixture carries that value so the
        // fallback target the collapse relies on exists.
        state.priority_player = PlayerId(2);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turn_decision_controller = Some(PlayerId(2));
        state.priority_passes.insert(PlayerId(1));

        assert_eq!(
            state.priority_player,
            PlayerId(2),
            "reach: the re-derived submitter — the fallback target — exists"
        );
        assert_eq!(
            crate::game::turn_control::pending_decision_bindings(&state),
            vec![DecisionBinding {
                semantic_owner: PlayerId(0),
                authorized_actor: PlayerId(2),
            }],
            "the authority is non-empty: only the view collapses"
        );
        assert!(
            derive_views(&state, None)
                .priority_decision_bindings
                .is_empty(),
            "the holder-only view collapses even though the actor differs"
        );
        // The filtered-views site re-reads the same authoritative projection.
        for viewer in [None, Some(PlayerId(0)), Some(PlayerId(2))] {
            assert!(
                derive_filtered_views(&state, &state, viewer)
                    .priority_decision_bindings
                    .is_empty(),
                "filtered views collapse for viewer {viewer:?}"
            );
        }
    }

    // ---------------------------------------------------------------------
    // `teammates` — the engine-projected teammate membership.
    //
    // Every test below asserts through `derive_views` / `derive_filtered_views`
    // / `ClientGameStateRef::wrap`, never through the private projector, so
    // each one also covers the projection wiring: no test here can pass while
    // the field is left unpopulated.
    // ---------------------------------------------------------------------

    /// CR 102.3: in Two-Headed Giant each seat's teammates are the other seat
    /// on its side — both pairs, with no cross-team or self entries.
    #[test]
    fn teammates_pair_both_two_headed_giant_sides() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let expected: BTreeMap<PlayerId, Vec<PlayerId>> = [
            (PlayerId(0), vec![PlayerId(1)]),
            (PlayerId(1), vec![PlayerId(0)]),
            (PlayerId(2), vec![PlayerId(3)]),
            (PlayerId(3), vec![PlayerId(2)]),
        ]
        .into_iter()
        .collect();
        assert_eq!(derive_views(&state, None).teammates, expected);
    }

    /// CR 102.3: on an Archenemy board the heroes are each other's teammates
    /// and the archenemy seat stands alone.
    #[test]
    fn teammates_list_fellow_heroes_for_archenemy() {
        let state = GameState::new(FormatConfig::archenemy(), 6, 42);
        let teammates = derive_views(&state, None).teammates;
        assert!(
            !teammates.contains_key(&PlayerId(0)),
            "the archenemy stands alone"
        );
        for hero in 1..6u8 {
            let expected: Vec<PlayerId> = (1..6u8)
                .filter(|&mate| mate != hero)
                .map(PlayerId)
                .collect();
            assert_eq!(
                teammates.get(&PlayerId(hero)),
                Some(&expected),
                "hero {hero}"
            );
        }
    }

    /// Omission rule: formats without teams carry no `teammates` entry on the
    /// wire. Pinning row — it compiles and passes both before and after the
    /// projection lands.
    #[test]
    fn teammates_omitted_for_individual_formats() {
        for format in [FormatConfig::commander(), FormatConfig::freeform()] {
            let state = GameState::new(format, 4, 42);
            let json =
                serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
            assert!(
                !json.contains("teammates"),
                "individual formats must omit teammates from the wire payload"
            );
        }
    }

    /// Sides-stability: a departed seat stays listed as its side's mate — the
    /// projector reads `sides()`, not living-only `team_members()`.
    #[test]
    fn teammates_keep_a_departed_seat_listed() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.players[0].is_eliminated = true;
        state.eliminated_players.push(PlayerId(0));
        let teammates = derive_views(&state, None).teammates;
        assert_eq!(teammates.get(&PlayerId(0)), Some(&vec![PlayerId(1)]));
        assert_eq!(teammates.get(&PlayerId(1)), Some(&vec![PlayerId(0)]));
    }

    /// Membership is public seat information: every viewer receives the same
    /// projection.
    #[test]
    fn teammates_are_identical_for_every_viewer() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let expected = derive_views(&state, None).teammates;
        assert!(!expected.is_empty(), "reach: the team board projects mates");
        for viewer in [None, Some(PlayerId(0)), Some(PlayerId(2))] {
            assert_eq!(
                derive_filtered_views(&state, &state, viewer).teammates,
                expected,
                "filtered views agree for viewer {viewer:?}"
            );
        }
    }

    /// The envelope carries the projection to the client, and snapshots that
    /// predate the field still deserialize.
    #[test]
    fn teammates_survive_the_client_envelope() {
        let state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, None))
            .expect("serialize client state");
        assert_eq!(
            wire["derived"]["teammates"],
            serde_json::json!({"0": [1], "1": [0], "2": [3], "3": [2]})
        );
        // Legacy snapshots predate the field: `#[serde(default)]` keeps them
        // deserializing. Compares against `default()` rather than naming the
        // field so this row compiles both before and after the projection lands.
        let legacy: DerivedViews = serde_json::from_str("{}").expect("deserialize legacy");
        assert_eq!(legacy, DerivedViews::default());
    }

    // ---------------------------------------------------------------------
    // `enemies` — the engine-projected Star enemy membership.
    //
    // Same contract as `teammates` above: every test asserts through
    // `derive_views` / `derive_filtered_views` / `ClientGameStateRef::wrap`,
    // never through the private projector, so each one also covers the
    // projection wiring.
    // ---------------------------------------------------------------------

    /// Star brief rule 2: on a 5-seat ring each seat's enemies are the two
    /// seats across from it (offsets 2 and 3) — exact per-seat tables.
    #[test]
    fn enemies_pair_five_seat_star_offsets_two_and_three() {
        let state = GameState::new(FormatConfig::star(), 5, 42);
        let expected: BTreeMap<PlayerId, Vec<PlayerId>> = [
            (PlayerId(0), vec![PlayerId(2), PlayerId(3)]),
            (PlayerId(1), vec![PlayerId(3), PlayerId(4)]),
            (PlayerId(2), vec![PlayerId(0), PlayerId(4)]),
            (PlayerId(3), vec![PlayerId(0), PlayerId(1)]),
            (PlayerId(4), vec![PlayerId(1), PlayerId(2)]),
        ]
        .into_iter()
        .collect();
        assert_eq!(derive_views(&state, None).enemies, expected);
    }

    /// Star brief rule 2: on a 6-seat ring each seat's enemies are the three
    /// seats across from it (offsets 2, 3 and 4) — exact per-seat tables.
    #[test]
    fn enemies_pair_six_seat_star_offsets_two_three_and_four() {
        let state = GameState::new(FormatConfig::star(), 6, 42);
        let expected: BTreeMap<PlayerId, Vec<PlayerId>> = [
            (PlayerId(0), vec![PlayerId(2), PlayerId(3), PlayerId(4)]),
            (PlayerId(1), vec![PlayerId(3), PlayerId(4), PlayerId(5)]),
            (PlayerId(2), vec![PlayerId(0), PlayerId(4), PlayerId(5)]),
            (PlayerId(3), vec![PlayerId(0), PlayerId(1), PlayerId(5)]),
            (PlayerId(4), vec![PlayerId(0), PlayerId(1), PlayerId(2)]),
            (PlayerId(5), vec![PlayerId(1), PlayerId(2), PlayerId(3)]),
        ]
        .into_iter()
        .collect();
        assert_eq!(derive_views(&state, None).enemies, expected);
    }

    /// Omission rule: non-Star formats carry no `enemies` entry on the wire —
    /// the projector reads the Star-gated relation, so the field is
    /// structurally empty (never a stale Star projection on another format).
    #[test]
    fn enemies_omitted_for_non_star_formats() {
        for format in [
            FormatConfig::free_for_all(),
            FormatConfig::two_headed_giant(),
            FormatConfig::commander(),
        ] {
            let seats = if format.team_based { 4 } else { 5 };
            let state = GameState::new(format, seats, 42);
            let json =
                serde_json::to_string(&ClientGameStateRef::wrap(&state, None)).expect("serialize");
            assert!(
                !json.contains("enemies"),
                "non-Star formats must omit enemies from the wire payload"
            );
        }
    }

    /// Ring-stability: a departed seat stays listed as its enemies' foe — the
    /// projector reads the positional ring, not the living set. Both
    /// directions: the departed seat keeps its own list, and its enemies keep
    /// naming it.
    #[test]
    fn enemies_keep_a_departed_seat_listed() {
        let mut state = GameState::new(FormatConfig::star(), 5, 42);
        state.players[0].is_eliminated = true;
        state.eliminated_players.push(PlayerId(0));
        let enemies = derive_views(&state, None).enemies;
        assert_eq!(
            enemies.get(&PlayerId(0)),
            Some(&vec![PlayerId(2), PlayerId(3)])
        );
        assert_eq!(
            enemies.get(&PlayerId(2)),
            Some(&vec![PlayerId(0), PlayerId(4)])
        );
        assert_eq!(
            enemies.get(&PlayerId(3)),
            Some(&vec![PlayerId(0), PlayerId(1)])
        );
    }

    /// Membership is public seat information: every viewer receives the same
    /// projection.
    #[test]
    fn enemies_are_identical_for_every_viewer() {
        let state = GameState::new(FormatConfig::star(), 5, 42);
        let expected = derive_views(&state, None).enemies;
        assert!(!expected.is_empty(), "reach: the Star board projects foes");
        for viewer in [None, Some(PlayerId(0)), Some(PlayerId(2))] {
            assert_eq!(
                derive_filtered_views(&state, &state, viewer).enemies,
                expected,
                "filtered views agree for viewer {viewer:?}"
            );
        }
    }

    /// The envelope carries the projection to the client, and snapshots that
    /// predate the field still deserialize.
    #[test]
    fn enemies_survive_the_client_envelope() {
        let state = GameState::new(FormatConfig::star(), 5, 42);
        let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, None))
            .expect("serialize client state");
        assert_eq!(
            wire["derived"]["enemies"],
            serde_json::json!({"0": [2, 3], "1": [3, 4], "2": [0, 4], "3": [0, 1], "4": [1, 2]})
        );
        let legacy: DerivedViews = serde_json::from_str("{}").expect("deserialize legacy");
        assert_eq!(legacy, DerivedViews::default());
    }

    // ---------------------------------------------------------------------
    // `game_winners` — the engine-projected winning set of an ended game.
    //
    // Every test below asserts through `derive_views` / `derive_filtered_views`
    // / `ClientGameStateRef::wrap`, never through `elimination::game_winners`,
    // so each one also covers the projection wiring: no test here can pass
    // while the field is left unpopulated. The legacy `{}` row above already
    // covers deserializing payloads that predate the field.
    // ---------------------------------------------------------------------

    /// A Two-Headed Giant game that ended with seat 2 as the deciding winner.
    fn two_headed_giant_won_by_seat_2() -> GameState {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.waiting_for = WaitingFor::GameOver {
            winner: Some(PlayerId(2)),
        };
        state
    }

    /// CR 104.2c + CR 810.8a: the envelope carries the whole winning team, not
    /// only the deciding winner.
    #[test]
    fn game_winners_carry_the_whole_team_on_the_wire() {
        let state = two_headed_giant_won_by_seat_2();
        let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, None))
            .expect("serialize client state");
        assert_eq!(wire["derived"]["game_winners"], serde_json::json!([2, 3]));
    }

    /// The winning set is public: every viewer, seated or not, receives the
    /// same projection.
    #[test]
    fn game_winners_are_identical_for_every_viewer() {
        let state = two_headed_giant_won_by_seat_2();
        let expected = derive_views(&state, None).game_winners;
        assert!(
            !expected.is_empty(),
            "reach: the ended game projects winners"
        );
        assert_eq!(
            derive_filtered_views(&state, &filter_state_for_unseated_viewer(&state), None)
                .game_winners,
            expected,
            "the unseated viewer agrees"
        );
        for viewer in [PlayerId(0), PlayerId(2)] {
            assert_eq!(
                derive_filtered_views(
                    &state,
                    &filter_state_for_viewer(&state, viewer),
                    Some(viewer)
                )
                .game_winners,
                expected,
                "filtered views agree for viewer {viewer:?}"
            );
        }
    }

    /// Omission rule: a game in progress and a drawn game (CR 104.4d) have no
    /// winners, so the wire payload carries no `game_winners` key.
    #[test]
    fn game_winners_omitted_in_progress_and_on_a_draw() {
        let wire_of = |state: &GameState| {
            serde_json::to_value(ClientGameStateRef::wrap(state, None))
                .expect("serialize client state")
        };
        assert!(
            wire_of(&two_headed_giant_won_by_seat_2())["derived"]
                .get("game_winners")
                .is_some(),
            "reach: an ended game carries the key"
        );

        let in_progress = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        assert!(
            wire_of(&in_progress)["derived"]
                .get("game_winners")
                .is_none(),
            "a game in progress omits game_winners"
        );

        let mut drawn = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        drawn.waiting_for = WaitingFor::GameOver { winner: None };
        assert!(
            wire_of(&drawn)["derived"].get("game_winners").is_none(),
            "a drawn game omits game_winners"
        );
    }
}
