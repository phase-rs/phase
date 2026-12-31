use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};
use strum::EnumCount;

use super::ability::{
    AbilityCost, AbilityTag, CardPlayMode, CastTimingPermission, CombatDamageScope, ControllerRef,
    CostCategory, ManaSpendPermission, PlayerFilter, ProtectionSourceRead, QuantityExpr,
    QuantityRef, TargetFilter, TypeFilter, TypedFilter,
};
use super::event_kinds::ActivatedAbilityKind;
use super::identifiers::ObjectIncarnationRef;
use super::keywords::{Keyword, KeywordKind};
use super::mana::{ManaColor, ManaCost, SpecialAction, StepEndManaAction};
use super::phase::Phase;
use super::player::PlayerId;
use super::zones::Zone;

/// CR 109.5 + CR 102.1: The "who" axis of a continuous prohibition static.
///
/// Shared across the prohibition family (casting, drawing, searching, activating).
/// CR 109.5: The words "you" and "your" on an object refer to the object's controller.
/// CR 102.1: "opponent" is defined relative to a given player's controller.
/// Wire format (`Display` / `FromStr`) is preserved: `"opponents"`, `"all_players"`,
/// `"controller"`, `"enchanted_creature_controller"` — do NOT change these strings,
/// they are serialized into card-data JSON.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProhibitionScope {
    /// "your opponents" — only the controller's opponents are prohibited.
    Opponents,
    /// "players" / "each player" — all players are prohibited.
    AllPlayers,
    /// "you" — only the controller is prohibited.
    Controller,
    /// "enchanted creature's controller" — the controller of the creature this aura enchants.
    /// CR 303.4e: Used by auras that restrict the enchanted creature's controller.
    EnchantedCreatureController,
}

/// CR 112.1 + CR 113.3b-c: which targeting objects a source-quality targeting
/// prohibition names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProhibitedTargeter {
    /// "nongreen spells or abilities from nongreen sources" (Gaea's Revenge).
    SpellsAndAbilities,
    /// "abilities from artifact sources" (Species 8472, Artifact Ward).
    AbilitiesOnly,
}

/// The one reading of `StaticMode::CantBeTargeted::by`, shared by the parser, the
/// coverage fence and the targeting check so they can't drift. The quality's
/// `controller` is `None` or `Opponent` ("sources your opponents control"); the rest
/// is read from the source alone. `None` when the targeting check can't decide `by`.
pub fn targeting_source_quality(by: &TargetFilter) -> Option<(ProhibitedTargeter, &TypedFilter)> {
    let (targeter, quality) = match by {
        TargetFilter::Typed(quality) => (ProhibitedTargeter::SpellsAndAbilities, quality),
        TargetFilter::And { filters } => match filters.as_slice() {
            [TargetFilter::StackAbility {
                controller: None,
                tag: None,
                kind: None,
            }, TargetFilter::Typed(quality)] => (ProhibitedTargeter::AbilitiesOnly, quality),
            _ => return None,
        },
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::CastingSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::ChoiceResult
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => return None,
    };
    let source_only = TypedFilter {
        controller: None,
        ..quality.clone()
    };
    (matches!(quality.controller, None | Some(ControllerRef::Opponent))
        && source_only.protection_source_read() == ProtectionSourceRead::SourceIntrinsic)
        .then_some((targeter, quality))
}

/// CR 701.23 + CR 608.2c: Which participant the search prohibition scopes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchProhibitionSubject {
    /// "Your opponents can't search libraries."
    #[default]
    Searcher,
    /// "Spells and abilities your opponents control can't cause their controller
    /// to search their library."
    CauseController,
}

/// Legacy name retained as a type alias during the codebase-wide rename.
/// Prefer `ProhibitionScope` in new code.
pub type CastingProhibitionScope = ProhibitionScope;

fn default_prohibition_all_players() -> ProhibitionScope {
    ProhibitionScope::AllPlayers
}

impl fmt::Display for ProhibitionScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProhibitionScope::Opponents => write!(f, "opponents"),
            ProhibitionScope::AllPlayers => write!(f, "all_players"),
            ProhibitionScope::Controller => write!(f, "controller"),
            ProhibitionScope::EnchantedCreatureController => {
                write!(f, "enchanted_creature_controller")
            }
        }
    }
}

impl FromStr for ProhibitionScope {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "opponents" => Ok(ProhibitionScope::Opponents),
            "all_players" => Ok(ProhibitionScope::AllPlayers),
            "controller" => Ok(ProhibitionScope::Controller),
            "enchanted_creature_controller" => Ok(ProhibitionScope::EnchantedCreatureController),
            other => Err(format!("unknown ProhibitionScope: {other}")),
        }
    }
}

/// CR 101.2: When the casting prohibition applies.
///
/// The "pronoun-binding" axis is encoded by the choice of `NotDuringYourTurn`
/// vs `NotDuringAffectedPlayersTurn`. CR 109.5 binds the "you/your" pronoun to
/// the static's source controller, while the distributive "their own" reading
/// (from CR 102.1 plus the template structure of "[every player] can [action]
/// only during their own [time]") binds the predicate per-affected caster.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CastingProhibitionCondition {
    /// "during your turn" — prohibition active on controller's turn.
    DuringYourTurn,
    /// "during combat" — prohibition active during any combat phase.
    DuringCombat,
    /// CR 117.1a + CR 604.1: "only during your turn" ≡ "can't cast when it's not your turn"
    /// — prohibition active when it is NOT the controller's turn.
    /// E.g., Fires of Invention: "You can cast spells only during your turn."
    NotDuringYourTurn,
    /// CR 102.1 + CR 117.1a + CR 604.1: "only during their own turn(s)" —
    /// distributive per-affected-player binding. The prohibition is active
    /// whenever it is NOT the *affected* player's turn.
    ///
    /// Contrasts with `NotDuringYourTurn` which binds to the static's source
    /// controller (CR 109.5 — "your turn" on Fires of Invention).
    ///
    /// **Why a separate variant, not a re-use of `NotDuringYourTurn`:**
    /// `NotDuringYourTurn` says "blocked when it is NOT the source-controller's
    /// turn" (CR 109.5). For Dosan ("Players can cast spells only during their
    /// own turns.") the binding is per-affected-caster, not per-source: when
    /// Alice has Dosan on the battlefield and Bob has priority on Alice's turn,
    /// Bob is blocked because it's not *Bob's* turn — Alice's possessive doesn't
    /// reach. The CompRules don't carve out a specific pronoun-binding rule for
    /// "their" the way CR 109.5 governs "you/your"; the distributive reading
    /// follows from CR 102.1 (active player definition) + the template structure
    /// of "[every player] can [action] only during their own [time]".
    NotDuringAffectedPlayersTurn,
    /// CR 117.1: "only any time they could cast a sorcery" — prohibition active when it is
    /// not sorcery speed (main phase + active player's turn + empty stack).
    /// E.g., Teferi, Time Raveler: "Each opponent can cast spells only any time they could
    /// cast a sorcery."
    NotSorcerySpeed,
}

impl fmt::Display for CastingProhibitionCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CastingProhibitionCondition::DuringYourTurn => write!(f, "your_turn"),
            CastingProhibitionCondition::DuringCombat => write!(f, "combat"),
            CastingProhibitionCondition::NotDuringYourTurn => write!(f, "not_your_turn"),
            CastingProhibitionCondition::NotDuringAffectedPlayersTurn => {
                write!(f, "not_their_own_turn")
            }
            CastingProhibitionCondition::NotSorcerySpeed => write!(f, "not_sorcery_speed"),
        }
    }
}

impl FromStr for CastingProhibitionCondition {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "your_turn" => Ok(CastingProhibitionCondition::DuringYourTurn),
            "combat" => Ok(CastingProhibitionCondition::DuringCombat),
            "not_your_turn" => Ok(CastingProhibitionCondition::NotDuringYourTurn),
            "not_their_own_turn" => Ok(CastingProhibitionCondition::NotDuringAffectedPlayersTurn),
            "not_sorcery_speed" => Ok(CastingProhibitionCondition::NotSorcerySpeed),
            other => Err(format!("unknown CastingProhibitionCondition: {other}")),
        }
    }
}

/// CR 603.2g + CR 603.6a + CR 700.4: A trigger event whose triggered-ability
/// firing can be suppressed by a `StaticMode::SuppressTriggers` effect.
///
/// Distinct from `GameEvent` (the raw engine event) — this is the narrow set of
/// events for which the MTG rules recognize "enters"/"dies" as a bound category.
/// Other zone-change events (leaves-battlefield, exile, bounce) are not expressed
/// here because no printed card prohibits those specifically in this shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SuppressedTriggerEvent {
    /// CR 603.6a: Enters-the-battlefield triggered abilities.
    /// Does NOT include CR 603.6d static "enters tapped" / "enters with counters"
    /// / "as X enters" effects — those are static, not triggered.
    EntersBattlefield,
    /// CR 700.4: "Dies" means moving from the battlefield to the graveyard.
    /// Narrower than "leaves the battlefield" — does not catch exile or bounce.
    Dies,
    /// CR 702.21a + CR 611.3 + CR 613.11: A permanent becoming the target of a
    /// spell or ability — the ward trigger event (CR 702.21a). Used to suppress
    /// the becomes-target *ward* triggered ability (Nowhere to Run: "Ward
    /// abilities of those creatures don't trigger") via a continuous effect that
    /// turns the ability off (CR 611.3 / 613.11), NOT a CR 603.2g event
    /// prevention — the event still occurs. Consumed at the inline ward-trigger
    /// creation gate in `triggers.rs`, not the ETB/Dies
    /// `event_is_suppressed_by_static_triggers` path, so non-ward becomes-target
    /// triggers on the same creature are unaffected.
    BecomesTargeted,
}

impl fmt::Display for SuppressedTriggerEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SuppressedTriggerEvent::EntersBattlefield => write!(f, "EntersBattlefield"),
            SuppressedTriggerEvent::Dies => write!(f, "Dies"),
            SuppressedTriggerEvent::BecomesTargeted => write!(f, "BecomesTargeted"),
        }
    }
}

/// CR 402.2: How a static ability modifies the maximum hand size.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandSizeModification {
    /// "Your maximum hand size is N." — overrides the base hand size.
    SetTo(u32),
    /// "Your maximum hand size is increased/reduced by N." — adjusts the base hand size.
    AdjustedBy(i32),
    /// "Your maximum hand size is equal to [quantity]." — dynamic quantity from game state.
    EqualTo(QuantityExpr),
}

impl fmt::Display for HandSizeModification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandSizeModification::SetTo(n) => write!(f, "SetTo({n})"),
            HandSizeModification::AdjustedBy(n) => write!(f, "AdjustedBy({n})"),
            HandSizeModification::EqualTo(_) => write!(f, "EqualTo(qty)"),
        }
    }
}

/// CR 605.1a: Exemption applied to a `CantBeActivated` prohibition.
///
/// Encodes the "unless they're mana abilities" suffix that appears on
/// activation prohibitions like Pithing Needle. Modeled as a typed enum
/// (not a bool) so the design space is self-documenting and extensible if
/// a future card introduces a new exemption kind — do not add variants
/// until a real card needs them.
///
/// CR 605.1a: A mana ability is an activated ability that has no target, could
/// add mana to a player's mana pool when it resolves, and is not a loyalty
/// ability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ActivationExemption {
    /// No exemption — every matching activated ability is prohibited.
    #[default]
    None,
    /// "unless they're mana abilities" — activations classified as mana abilities
    /// (CR 605.1a) bypass the prohibition.
    ManaAbilities,
}

impl fmt::Display for ActivationExemption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActivationExemption::None => write!(f, "none"),
            ActivationExemption::ManaAbilities => write!(f, "mana"),
        }
    }
}

/// CR 118.3 + CR 119.4b + CR 601.2h + CR 602.2b: A non-mana cost payment
/// category prohibited by a static ability.
///
/// This is intentionally cost-scoped. `PayLife` blocks paying life as a cost
/// without preventing damage or other life loss, unlike `CantLoseLife`.
/// `Sacrifice` carries the object filter for the permanents that can't be
/// sacrificed as costs, allowing "sacrifice a permanent" costs to remain
/// payable with legal permanents outside the forbidden filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostPaymentProhibition {
    PayLife,
    Sacrifice { filter: TargetFilter },
}

impl fmt::Display for CostPaymentProhibition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CostPaymentProhibition::PayLife => write!(f, "PayLife"),
            CostPaymentProhibition::Sacrifice { .. } => write!(f, "Sacrifice"),
        }
    }
}

/// CR 601.2a + CR 601.2b: How often a casting-permission static may be used per turn.
///
/// Replaces the older `once_per_turn: bool` flag on `GraveyardCastPermission` and
/// parameterizes `CastFromHandFree` so every "cast from zone X for free / via alt
/// cost" permission shares a single frequency axis.
///
/// - `Unlimited` — any number of casts per turn from this source (Conduit of Worlds,
///   Crucible of Worlds, Omniscience).
/// - `OncePerTurn` — at most one cast per turn from this source, tracked by the
///   source's `ObjectId` in the corresponding per-turn used-set. CR 400.7: the
///   source's entry ends when it leaves the battlefield
///   (`zones::apply_zone_exit_cleanup`), so an object that returns has its own.
/// - `OncePerTurnPerPermanentType` — at most one cast/play per turn from this
///   source **for each permanent type** the consumed card has (CR 110.4 lists
///   the six permanent types). Tracked by the source's `ObjectId` plus the
///   `CoreType` slot consumed in `state.graveyard_cast_permissions_used_per_type`.
///   Muldrotha, the Gravetide is the canonical card: a player may play a land
///   and cast a permanent spell of each permanent type from their graveyard each
///   turn, so each permanent type acts as an independent per-turn slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CastFrequency {
    /// No per-turn limit — Omniscience, Conduit of Worlds, Crucible of Worlds.
    #[default]
    Unlimited,
    /// At most one cast per turn from this source — Lurrus, Karador, Zaffai.
    OncePerTurn,
    /// CR 110.4 + CR 305.1 + CR 601.2a: Once per turn per permanent type from this
    /// source — Muldrotha, the Gravetide. Lands, creatures, artifacts, enchantments,
    /// planeswalkers, and battles each have an independent per-turn slot tracked
    /// by `(source_id, CoreType)` in `graveyard_cast_permissions_used_per_type`.
    OncePerTurnPerPermanentType,
}

impl CastFrequency {
    pub fn is_unlimited(&self) -> bool {
        matches!(self, CastFrequency::Unlimited)
    }
}

/// CR 109.5 + CR 404.1: Whose graveyards a `GraveyardCastPermission` reaches.
///
/// CR 404.1 gives each player their own graveyard, and CR 109.5 makes "your"
/// the permission holder's. "From your graveyard" (Lurrus, Karador, Yawgmoth's
/// Will) reaches only the caster's own graveyard; "from any graveyard" (The
/// Great Work) reaches every player's.
///
/// An axis of its own rather than a reading of `StaticDefinition.affected`:
/// most printed permissions lower their "your graveyard" pool with no
/// controller on the filter, so the filter alone cannot tell the two pools
/// apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum GraveyardPermissionPool {
    /// "From your graveyard": only cards in the graveyard the caster reads.
    #[default]
    OwnGraveyard,
    /// "From any graveyard": cards in every player's graveyard.
    AnyGraveyard,
}

impl GraveyardPermissionPool {
    pub fn is_own_graveyard(&self) -> bool {
        matches!(self, GraveyardPermissionPool::OwnGraveyard)
    }
}

/// How many casts a resolution-created graveyard permission (CR 601.3: "a
/// rule or effect allows that player to cast it") authorizes over its whole
/// duration.
///
/// The Oracle wording decides it, not a rule; its article does: "you may cast Zombie SPELLS from your graveyard
/// this turn" (Liliana, Untouched by Death) is `Unlimited`; "you may cast A
/// creature SPELL from your graveyard this turn" (Chainer, Nightmare Adept; The
/// Tomb of Aclazotz; Whispersteel Dagger) is `Single`. A `Single` grant ends
/// with the cast it authorizes, so a second creature card in the same graveyard
/// is no longer castable through it; each resolution grants its own cast.
///
/// An axis of its own rather than a [`CastFrequency`]: a frequency is a
/// per-turn slot of the permission's SOURCE that resets each turn,
/// while this is the lifetime of one GRANT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PermissionCastLimit {
    /// Any number of casts while the permission lasts.
    #[default]
    Unlimited,
    /// One cast; the grant ends when the spell cast through it is cast.
    Single,
}

impl PermissionCastLimit {
    pub fn is_unlimited(&self) -> bool {
        matches!(self, PermissionCastLimit::Unlimited)
    }
}

impl fmt::Display for CastFrequency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CastFrequency::Unlimited => write!(f, "unlimited"),
            CastFrequency::OncePerTurn => write!(f, "once_per_turn"),
            CastFrequency::OncePerTurnPerPermanentType => {
                write!(f, "once_per_turn_per_permanent_type")
            }
        }
    }
}

impl FromStr for CastFrequency {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unlimited" => Ok(CastFrequency::Unlimited),
            "once_per_turn" => Ok(CastFrequency::OncePerTurn),
            "once_per_turn_per_permanent_type" => Ok(CastFrequency::OncePerTurnPerPermanentType),
            // CR 601.2a: Legacy bool-encoded wire format from pre-CastFrequency
            // migration — "true" meant once_per_turn, "false" meant unlimited.
            "true" => Ok(CastFrequency::OncePerTurn),
            "false" => Ok(CastFrequency::Unlimited),
            other => Err(format!("unknown CastFrequency: {other}")),
        }
    }
}

/// CR 601.2a + CR 903.8: Which origin zones a continuous free-cast permission
/// may replace the mana cost from.
///
/// The axis is separate from `CastFrequency`: Omniscience/Zaffai explicitly say
/// "from your hand", while Dracogenesis omits a zone qualifier and therefore
/// also reaches command-zone roles that are already authorized by CR 903.8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CastFreeOrigin {
    /// Explicit "from your hand" permissions.
    #[default]
    Hand,
    /// No explicit origin qualifier. This does not create a new zone permission;
    /// runtime casting still has to prove the object is in a built-in cast zone
    /// (hand, or an already-authorized command-zone role).
    DefaultCastPermission,
}

impl fmt::Display for CastFreeOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CastFreeOrigin::Hand => write!(f, "hand"),
            CastFreeOrigin::DefaultCastPermission => write!(f, "default_cast_permission"),
        }
    }
}

impl FromStr for CastFreeOrigin {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "hand" => Ok(CastFreeOrigin::Hand),
            "default_cast_permission" | "implicit_cast_zone" | "otherwise_castable" => {
                Ok(CastFreeOrigin::DefaultCastPermission)
            }
            other => Err(format!("unknown CastFreeOrigin: {other}")),
        }
    }
}

/// CR 118.9 + CR 601.2a: The cost axis for `StaticMode::ExileCastPermission`.
///
/// Sibling to `CastFrequency` and `CardPlayMode` — each axis of the exile-cast
/// permission is a typed enum rather than a `bool` so the design space stays
/// open. `bool` fields cannot grow to accommodate future cost shapes (e.g. an
/// alternative life cost analogous to Bolas's Citadel).
///
/// - `PayNormalCost` — cast at the spell's normal mana cost. No shipping
///   printing uses this shape today, but it is the natural default; if a future
///   card prints "Once each turn, you may cast a spell from among cards exiled
///   with ~ this turn." (no "without paying" rider), this is the variant.
/// - `WithoutPayingManaCost` — CR 118.9a: cast without paying the printed mana
///   cost. Maralen, Fae Ascendant ("...without paying its mana cost.") is the
///   type specimen and the only shipping printing today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ExileCastCost {
    /// Cast at the spell's normal mana cost — no alternative cost applied.
    PayNormalCost,
    /// CR 118.9a: Cast without paying the spell's printed mana cost
    /// (Maralen, Fae Ascendant).
    #[default]
    WithoutPayingManaCost,
}

impl fmt::Display for ExileCastCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExileCastCost::PayNormalCost => write!(f, "pay_normal_cost"),
            ExileCastCost::WithoutPayingManaCost => write!(f, "without_paying_mana_cost"),
        }
    }
}

impl FromStr for ExileCastCost {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pay_normal_cost" => Ok(ExileCastCost::PayNormalCost),
            "without_paying_mana_cost" => Ok(ExileCastCost::WithoutPayingManaCost),
            other => Err(format!("unknown ExileCastCost: {other}")),
        }
    }
}

/// CR 113.6b + CR 406.6: Which exile-link pool a `StaticMode::ExileCastPermission`
/// draws from. A typed axis (not a `bool`) so the open-ended design space — e.g.
/// a future "this game" or windowed pool — slots in without a refactor.
///
/// - `ThisTurn` — the per-turn rolling list
///   (`GameState::cards_exiled_with_source_this_turn`). The card's reference is
///   scoped by the "this turn" suffix (Maralen, Fae Ascendant: "...exiled with ~
///   *this turn*..."). Cards exiled on a prior turn are no longer eligible.
/// - `Persistent` — the lifetime `GameState::exile_links` pool, queried through
///   `linked_exile_cards_for_source` (the same source-keyed set that backs
///   `TargetFilter::ExiledBySource`). The card's reference has no turn bound
///   ("...from among cards exiled with ~." — The Matrix of Time, the
///   Prosper/Tibalt impulse-commander class). Every card still linked to the
///   source remains eligible across turns.
/// - `CounterLinked` — CR 406.2 + CR 611.3a + CR 122.1: the counter-keyed,
///   source-agnostic pool — every card in exile carrying a counter the matcher
///   counts (Tinybones, Bauble Burglar: "...cards you don't own with stash
///   counters on them from exile"). Unlike the source-keyed pools above, no
///   exile-link record is consulted: which permanent put the counter there is
///   irrelevant (CR 400.1: exile is one shared zone), and the pool is a live
///   read recomputed at every gate (CR 611.3a), so a removed counter exits the
///   pool immediately. Clone-only: the `CounterMatch` payload cannot be `Copy`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ExileCardPool {
    /// Per-turn rolling pool (`cards_exiled_with_source_this_turn`).
    #[default]
    ThisTurn,
    /// Lifetime per-source `exile_links` pool (`linked_exile_cards_for_source`).
    Persistent,
    /// Counter-keyed, source-agnostic pool (live `state.exile` scan).
    CounterLinked {
        matcher: super::counter::CounterMatch,
    },
}

impl fmt::Display for ExileCardPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExileCardPool::ThisTurn => write!(f, "this_turn"),
            ExileCardPool::Persistent => write!(f, "persistent"),
            ExileCardPool::CounterLinked { matcher } => match matcher {
                // CR 122.1: the colon form carries the counter type word;
                // `counter_any` stays colon-less so a future `Generic("any")`
                // counter can never collide with the `Any` encoding.
                super::counter::CounterMatch::OfType(counter_type) => {
                    write!(f, "counter:{}", counter_type.as_str())
                }
                super::counter::CounterMatch::Any => write!(f, "counter_any"),
            },
        }
    }
}

impl FromStr for ExileCardPool {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "this_turn" => Ok(ExileCardPool::ThisTurn),
            "persistent" => Ok(ExileCardPool::Persistent),
            "counter_any" => Ok(ExileCardPool::CounterLinked {
                matcher: super::counter::CounterMatch::Any,
            }),
            other => match other.strip_prefix("counter:") {
                // CR 122.1: `parse_counter_type` is total — an unknown name
                // falls back to `Generic`, so the matcher stays able to match
                // the counters the exile pipeline actually writes.
                Some(name) => Ok(ExileCardPool::CounterLinked {
                    matcher: super::counter::CounterMatch::OfType(
                        super::counter::parse_counter_type(name),
                    ),
                }),
                None => Err(format!("unknown ExileCardPool: {other}")),
            },
        }
    }
}

/// CR 117.1c + CR 305.1: When a `StaticMode::ExileCastPermission` is active. A
/// typed axis (not a `bool`) so other timing windows (e.g. "during combat")
/// extend without a refactor.
///
/// - `AnyTime` — the permission functions whenever its other gates pass
///   (Maralen, Fae Ascendant: the per-turn cast slot is not turn-restricted).
/// - `YourTurnOnly` — CR 117.1c: the permission functions only while it is the
///   source controller's turn ("*During your turn*, you may play lands and cast
///   spells from among cards exiled with ~." — The Matrix of Time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ExileCastTiming {
    /// No turn restriction.
    #[default]
    AnyTime,
    /// CR 117.1c: Active only during the source controller's turn.
    YourTurnOnly,
}

impl fmt::Display for ExileCastTiming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExileCastTiming::AnyTime => write!(f, "any_time"),
            ExileCastTiming::YourTurnOnly => write!(f, "your_turn_only"),
        }
    }
}

impl FromStr for ExileCastTiming {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "any_time" => Ok(ExileCastTiming::AnyTime),
            "your_turn_only" => Ok(ExileCastTiming::YourTurnOnly),
            other => Err(format!("unknown ExileCastTiming: {other}")),
        }
    }
}

/// CR 406.6 + CR 607.1: Who a `StaticMode::ExileCastPermission` grants its
/// play permission to, and which cards of the source's pool each grantee may
/// use. A typed axis (not a `bool`) so further grantee shapes (e.g. "each
/// opponent") slot in without a refactor.
///
/// - `SourceController` — "*You* may play … from among cards exiled with ~."
///   The source's controller may use every card in the pool (Maralen, The
///   Matrix of Time, the Prosper/Tibalt impulse class).
/// - `EachPlayerOwnExiles` — "*Each player* may play lands and cast spells from
///   among cards *they* exiled with ~" (Uba Mask). Every player is a grantee,
///   but each may use only the pool cards they themselves exiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ExileCastGrantee {
    /// Only the source's controller; the whole pool is eligible.
    #[default]
    SourceController,
    /// Each player, restricted to the pool cards that player exiled.
    ///
    /// RUNTIME: the pool stays the source-linked set (CR 406.6 + CR 607.2b);
    /// each player's share is the pool cards whose recorded exiling player
    /// (`GameObject::exiled_by`) is that player. Ownership plays no part — a
    /// player who exiled an opponent's card may use it, and its owner may not.
    /// A pool card with no recorded exiling player is usable by nobody.
    EachPlayerOwnExiles,
}

impl fmt::Display for ExileCastGrantee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExileCastGrantee::SourceController => write!(f, "source_controller"),
            ExileCastGrantee::EachPlayerOwnExiles => write!(f, "each_player_own_exiles"),
        }
    }
}

impl FromStr for ExileCastGrantee {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "source_controller" => Ok(ExileCastGrantee::SourceController),
            "each_player_own_exiles" => Ok(ExileCastGrantee::EachPlayerOwnExiles),
            other => Err(format!("unknown ExileCastGrantee: {other}")),
        }
    }
}

fn is_default_exile_cast_grantee(grantee: &ExileCastGrantee) -> bool {
    *grantee == ExileCastGrantee::default()
}

/// CR 118.9 + CR 601.2f: Whether a non-mana cost rider on a graveyard/exile
/// cast-permission static is an *alternative* cost (paid in lieu of the spell's
/// mana cost, which is zeroed — CR 118.9) or an *additional* cost (paid on top
/// of the normal mana cost, which is still due — CR 601.2f).
///
/// A typed enum rather than a `bool` so the design space stays open and each
/// shape is self-documenting at its match sites:
/// - `Alternative` — Valgavoth, Terror Eater: "If you cast a spell this way, pay
///   life equal to its mana value rather than pay its mana cost." The static's
///   `extra_cost.cost` replaces the mana cost (CR 118.9a — exactly one
///   alternative cost applies).
/// - `Additional` — Festival of Embers ("by paying 1 life in addition to their
///   other costs"), Dawnhand Dissident ("by removing three counters … in
///   addition to paying their other costs"). The mana cost is still paid; the
///   static's `extra_cost.cost` is added on top (CR 601.2f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CastCostMode {
    /// CR 118.9: Replaces the spell's mana cost (the mana cost is zeroed).
    Alternative,
    /// CR 601.2f: Paid on top of the spell's normal mana cost.
    Additional,
}

impl fmt::Display for CastCostMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CastCostMode::Alternative => write!(f, "alternative"),
            CastCostMode::Additional => write!(f, "additional"),
        }
    }
}

impl FromStr for CastCostMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "alternative" => Ok(CastCostMode::Alternative),
            "additional" => Ok(CastCostMode::Additional),
            other => Err(format!("unknown CastCostMode: {other}")),
        }
    }
}

/// CR 118.9 + CR 601.2f: A non-mana cost rider carried by a graveyard/exile
/// cast-permission static. Pairs the `AbilityCost` to pay with the `mode`
/// (`Alternative` vs `Additional`) that decides whether the spell's mana cost is
/// replaced or still due. The single building block covering the whole
/// "cast-from-zone for a non-mana cost" class (Valgavoth alternative pay-life;
/// Festival of Embers additional pay-life; Dawnhand Dissident additional
/// remove-counters). Mirrors `TopOfLibraryCastPermission.alt_cost`, which is
/// always `Alternative` and so needs no `mode` axis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CastExtraCost {
    /// CR 118.9 / CR 601.2f: The cost to pay. Routed through
    /// `pay_additional_cost` (the single non-mana cost-payment authority) so
    /// dynamic refs (`QuantityRef::SelfManaValue`) resolve against the spell at
    /// cast time, exactly as the per-card `ExileWithAltAbilityCost` flow does.
    pub cost: AbilityCost,
    /// CR 118.9 vs CR 601.2f: Alternative (replaces mana cost) vs Additional
    /// (paid on top of the mana cost).
    pub mode: CastCostMode,
}

/// CR 603.2d: The cause-predicate axis for trigger-doubling static abilities.
///
/// "An effect that states a triggered ability of an object triggers additional
/// times" may be restricted to triggers caused by specific events
/// (Panharmonicon: artifact/creature entering the battlefield; Isshin:
/// creature attacking). A wildcard `Any` cause covers hypothetical unrestricted
/// doublers.
///
/// This is a typed enum rather than a boolean because the design space is
/// open-ended: new cards routinely introduce novel cause predicates, and
/// `bool` fields cannot grow to accommodate them.
///
/// CR 603.6a + CR 603.6c: Disjunctive qualifier on the permanent whose
/// battlefield transition caused a trigger (Gandalf the White-class). The
/// causing object matches if it satisfies ANY listed qualifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ZoneChangeQualifier {
    CoreType(super::card_type::CoreType),
    Supertype(super::card_type::Supertype),
}

/// CR 603.2d: the event of a creature you control that causes a trigger, for
/// `TriggerCause::ControlledCreature`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlledCreatureEvent {
    /// CR 120.3: the creature is dealt damage (Wayta, Trainer Prodigy).
    DealtDamage,
    /// CR 115.1: the creature becomes the target of a spell or ability
    /// (Valiant Emberkin).
    BecameTarget,
    /// CR 510.2 + CR 120.1: the creature deals combat damage to a player
    /// (Felix Five-Boots).
    DealsCombatDamageToPlayer,
}

/// CR 603.2d: which object a trigger doubler's cause event may be about,
/// relative to the doubler. "If another permanent entering the battlefield
/// causes ..." (The Fish Brewer) excludes the doubler's own entering; the
/// unqualified form ("a permanent entering") includes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CausingObject {
    #[default]
    Any,
    /// The causing object is not the doubler ("another").
    OtherThanDoubler,
}

impl CausingObject {
    #[allow(clippy::trivially_copy_pass_by_ref)]
    pub fn is_any(value: &Self) -> bool {
        matches!(value, CausingObject::Any)
    }
}

/// CR 603.2d: the player action that causes a trigger, for
/// `TriggerCause::PlayerAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlayerCauseAction {
    /// CR 119.3: the player gains life.
    GainedLife,
    /// CR 121.1: the player draws a card.
    DrewCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "TriggerCauseWire")]
pub enum TriggerCause {
    /// Unrestricted doubler — matches any trigger cause.
    Any,
    /// CR 603.6a: Trigger was caused by a permanent entering the battlefield
    /// (Panharmonicon-class). `entrant_filter` is the printed entrant phrase
    /// as one type phrase, evaluated against the doubler: "an artifact or
    /// creature" (Panharmonicon), "a land or Bird you control" (Traveling
    /// Chocobo, CR 205.3 + CR 109.5), "a permanent" (Yarok, the Desecrated).
    /// `entrant` excludes the doubler's own entering for "another permanent
    /// entering" (The Fish Brewer).
    EntersBattlefield {
        entrant_filter: TargetFilter,
        #[serde(default, skip_serializing_if = "CausingObject::is_any")]
        entrant: CausingObject,
    },
    /// CR 508.1 + CR 308.1: Trigger was caused by a creature attacking
    /// (Isshin-class). Matches `GameEvent::AttackersDeclared` regardless of
    /// attack target (player, planeswalker, or battle).
    CreatureAttacking,
    /// CR 603.6c + CR 700.4: Trigger was caused by a creature dying — a
    /// creature moving from the battlefield to the graveyard
    /// (Drivnod-class). Matches `GameEvent::ZoneChanged` from `Battlefield`
    /// to `Graveyard` for an object whose snapshot included `Creature` in
    /// its core types.
    CreatureDying,
    /// CR 603.2d: Trigger was caused by an event of a creature the doubler's
    /// controller controls ("a creature you control being dealt damage",
    /// "... becoming the target of a spell or ability", "... dealing combat
    /// damage to a player").
    ControlledCreature { event: ControlledCreatureEvent },
    /// CR 601.2 + CR 707.10: Trigger was caused by the doubler's controller
    /// casting or copying a spell (Veyran, Voice of Duality-class: "If you
    /// casting or copying an instant or sorcery spell causes ..."). Matches
    /// `GameEvent::SpellCast` and `GameEvent::SpellCopied` events whose
    /// controller is the doubler's controller. The `core_types` list narrows
    /// the spell's type — for Veyran this is `[Instant, Sorcery]`; an empty
    /// list means any spell.
    ControllerCastOrCopiedSpell {
        #[serde(default)]
        core_types: Vec<super::card_type::CoreType>,
    },
    /// CR 309.4c: Trigger was caused by entering a dungeon room
    /// (Hama Pashar-class). Matches `GameEvent::RoomEntered` events.
    RoomEntered,
    /// CR 603.2d: Trigger was caused by a player's action ("If you gaining
    /// life causes ..." — Dr. Beverly Crusher; "If a player drawing a card
    /// causes ..." — Krang, the All-Powerful). `player` is relative to the
    /// doubler's controller (CR 109.5).
    PlayerAction {
        player: super::ability::PlayerRelation,
        action: PlayerCauseAction,
    },
    /// CR 116.2b + CR 708.8: Trigger was caused by turning a face-down
    /// permanent face up (Panoptic Projektor).
    TurnedFaceUp,
    /// CR 603.6a + CR 603.6c: Trigger was caused by a permanent entering
    /// and/or leaving the battlefield (Gandalf the White-class). `enter` /
    /// `leave` select which directions qualify; when both are true, either
    /// direction matches. `qualifiers` narrows the causing permanent against
    /// its zone-change snapshot (CR 603.10a LKI) — empty means any permanent;
    /// Gandalf uses `[Supertype(Legendary), CoreType(Artifact)]` (disjunctive).
    BattlefieldTransition {
        #[serde(default = "default_true")]
        enter: bool,
        #[serde(default)]
        leave: bool,
        #[serde(default)]
        qualifiers: Vec<ZoneChangeQualifier>,
    },
}

fn default_true() -> bool {
    true
}

/// Deserialize-only mirror of [`TriggerCause`] that also reads the entering
/// cause's pre-filter `core_types` list, which persisted games and older card
/// exports still carry. Tripwired by `_LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4`;
/// see docs/LEGACY-COMPAT.md.
#[derive(Deserialize)]
#[serde(rename = "TriggerCause")]
enum TriggerCauseWire {
    Any,
    EntersBattlefield {
        entrant_filter: Option<TargetFilter>,
        /// LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4: the shape before `entrant_filter`.
        core_types: Option<Vec<super::card_type::CoreType>>,
        #[serde(default)]
        entrant: CausingObject,
    },
    CreatureAttacking,
    CreatureDying,
    ControlledCreature {
        event: ControlledCreatureEvent,
    },
    ControllerCastOrCopiedSpell {
        #[serde(default)]
        core_types: Vec<super::card_type::CoreType>,
    },
    RoomEntered,
    PlayerAction {
        player: super::ability::PlayerRelation,
        action: PlayerCauseAction,
    },
    TurnedFaceUp,
    BattlefieldTransition {
        #[serde(default = "default_true")]
        enter: bool,
        #[serde(default)]
        leave: bool,
        #[serde(default)]
        qualifiers: Vec<ZoneChangeQualifier>,
    },
}

impl TryFrom<TriggerCauseWire> for TriggerCause {
    type Error = String;

    fn try_from(wire: TriggerCauseWire) -> Result<Self, String> {
        Ok(match wire {
            TriggerCauseWire::Any => TriggerCause::Any,
            TriggerCauseWire::EntersBattlefield {
                entrant_filter,
                core_types,
                entrant,
            } => {
                TriggerCause::EntersBattlefield {
                    entrant_filter: match (entrant_filter, core_types) {
                        (Some(entrant_filter), None) => entrant_filter,
                        (None, Some(core_types)) => legacy_entrant_filter(&core_types)?,
                        _ => return Err(
                            "EntersBattlefield needs exactly one of entrant_filter and core_types"
                                .to_string(),
                        ),
                    },
                    entrant,
                }
            }
            TriggerCauseWire::CreatureAttacking => TriggerCause::CreatureAttacking,
            TriggerCauseWire::CreatureDying => TriggerCause::CreatureDying,
            TriggerCauseWire::ControlledCreature { event } => {
                TriggerCause::ControlledCreature { event }
            }
            TriggerCauseWire::ControllerCastOrCopiedSpell { core_types } => {
                TriggerCause::ControllerCastOrCopiedSpell { core_types }
            }
            TriggerCauseWire::RoomEntered => TriggerCause::RoomEntered,
            TriggerCauseWire::PlayerAction { player, action } => {
                TriggerCause::PlayerAction { player, action }
            }
            TriggerCauseWire::TurnedFaceUp => TriggerCause::TurnedFaceUp,
            TriggerCauseWire::BattlefieldTransition {
                enter,
                leave,
                qualifiers,
            } => TriggerCause::BattlefieldTransition {
                enter,
                leave,
                qualifiers,
            },
        })
    }
}

/// LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4: the old list matched an entrant
/// having any listed type, and an empty list matched any permanent. The parser
/// that wrote it emitted only these five types, so any other is refused.
fn legacy_entrant_filter(
    core_types: &[super::card_type::CoreType],
) -> Result<TargetFilter, String> {
    use super::card_type::CoreType;
    let mut types = core_types
        .iter()
        .map(|core_type| match core_type {
            CoreType::Artifact => Ok(TypeFilter::Artifact),
            CoreType::Creature => Ok(TypeFilter::Creature),
            CoreType::Enchantment => Ok(TypeFilter::Enchantment),
            CoreType::Land => Ok(TypeFilter::Land),
            CoreType::Planeswalker => Ok(TypeFilter::Planeswalker),
            other => Err(format!(
                "EntersBattlefield core_types never carried {other:?}"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let type_filter = match types.len() {
        0 => TypeFilter::Permanent,
        1 => types.remove(0),
        _ => TypeFilter::AnyOf(types),
    };
    Ok(TargetFilter::Typed(TypedFilter::new(type_filter)))
}

/// Tripwire: fails to compile once the workspace ships past 0.162.x, the
/// removal point for the legacy `EntersBattlefield { core_types }` shape.
#[allow(dead_code)]
const _LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4: () = {
    let major = super::ability::parse_version_component(env!("CARGO_PKG_VERSION_MAJOR"));
    let minor = super::ability::parse_version_component(env!("CARGO_PKG_VERSION_MINOR"));
    assert!(
        major == 0 && minor <= 162,
        "LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4: remove the legacy core_types arm of TriggerCauseWire and this tripwire; see docs/LEGACY-COMPAT.md"
    );
};

/// `TargetFilter` does not implement `Hash`, so `EntersBattlefield` hashes its
/// `entrant` alone; causes that compare equal still hash equally.
impl Hash for TriggerCause {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            TriggerCause::EntersBattlefield { entrant, .. } => entrant.hash(state),
            TriggerCause::ControlledCreature { event } => event.hash(state),
            TriggerCause::ControllerCastOrCopiedSpell { core_types } => core_types.hash(state),
            TriggerCause::PlayerAction { player, action } => {
                player.hash(state);
                action.hash(state);
            }
            TriggerCause::BattlefieldTransition {
                enter,
                leave,
                qualifiers,
            } => {
                enter.hash(state);
                leave.hash(state);
                qualifiers.hash(state);
            }
            TriggerCause::Any
            | TriggerCause::CreatureAttacking
            | TriggerCause::CreatureDying
            | TriggerCause::RoomEntered
            | TriggerCause::TurnedFaceUp => {}
        }
    }
}

impl fmt::Display for TriggerCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TriggerCause::Any => write!(f, "Any"),
            TriggerCause::EntersBattlefield {
                entrant_filter,
                entrant,
            } => match entrant {
                CausingObject::Any => write!(f, "EntersBattlefield({entrant_filter:?})"),
                CausingObject::OtherThanDoubler => {
                    write!(f, "EntersBattlefield(another,{entrant_filter:?})")
                }
            },
            TriggerCause::CreatureAttacking => write!(f, "CreatureAttacking"),
            TriggerCause::CreatureDying => write!(f, "CreatureDying"),
            TriggerCause::ControlledCreature { event } => {
                write!(f, "ControlledCreature({event:?})")
            }
            TriggerCause::ControllerCastOrCopiedSpell { core_types } => {
                let names: Vec<String> = core_types.iter().map(|ct| format!("{ct:?}")).collect();
                write!(f, "ControllerCastOrCopiedSpell([{}])", names.join(","))
            }
            TriggerCause::RoomEntered => write!(f, "RoomEntered"),
            TriggerCause::PlayerAction { player, action } => {
                write!(f, "PlayerAction({player:?},{action:?})")
            }
            TriggerCause::TurnedFaceUp => write!(f, "TurnedFaceUp"),
            TriggerCause::BattlefieldTransition {
                enter,
                leave,
                qualifiers,
            } => {
                let qual_names: Vec<String> = qualifiers
                    .iter()
                    .map(|q| match q {
                        ZoneChangeQualifier::CoreType(ct) => format!("{ct:?}"),
                        ZoneChangeQualifier::Supertype(st) => format!("{st:?}"),
                    })
                    .collect();
                write!(
                    f,
                    "BattlefieldTransition(enter={enter},leave={leave},[{}])",
                    qual_names.join(",")
                )
            }
        }
    }
}

/// CR 509.1b: An attacker's "can't be blocked except by ..." restriction.
/// Two structural shapes share this CR sub-rule:
///  - `Quality`: each blocker must individually match a `TargetFilter`
///    (e.g. "artifact creatures").
///  - `MinBlockers`: the attacker must be blocked by `min` or more creatures
///    total, or not at all — the generalization of Menace (CR 702.111b, min = 2).
///
/// NOTE: this enum is deliberately NOT `#[derive(Hash)]` — `TargetFilter` does
/// not implement `Hash`. `StaticMode::hash` handles it manually (discriminant
/// for `Quality`, `min` for `MinBlockers`), mirroring the `CantBeBlockedBy`
/// precedent.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub enum BlockExceptionKind {
    Quality(TargetFilter),
    MinBlockers { min: u32 },
}

/// CR 601.2f: Direction/semantic axis for mana-cost modification statics.
/// All three modes are applied in the CR 601.2f cost-locking step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CostModifyMode {
    /// Subtractive — reduce generic mana (floor: 0).
    #[default]
    Reduce,
    /// Additive — increase generic mana. Thalia, Guardian of Thraben class.
    Raise,
    /// Floor — cost cannot fall below `amount` after all Reduce/Raise settle.
    /// CR 601.2f last-step floor. Trinisphere class.
    Minimum,
}

/// Serde default for the `mode` field on activation-cost statics: the original
/// subtractive (`Reduce`) form, so card-data serialized before the directional
/// field was added still deserializes as a reduction (CR 118.7).
fn cost_modify_mode_reduce() -> CostModifyMode {
    CostModifyMode::Reduce
}

/// Serde `skip_serializing_if` for [`CostModifyMode::Reduce`] defaults on
/// directional cost-modification fields (self `CostReduction`, ability statics).
pub(crate) fn is_cost_modify_mode_reduce(mode: &CostModifyMode) -> bool {
    matches!(mode, CostModifyMode::Reduce)
}

/// CR 118.7b/c/d: How far a mana-cost REDUCTION reaches when one of its colored
/// or colorless units finds no matching component left in the cost being reduced.
///
/// Orthogonal to [`CostModifyMode`], which is the direction axis. This is the
/// reach axis, and it is meaningful only for [`CostModifyMode::Reduce`] — a
/// `Raise` only ever adds mana, and `Minimum` is a floor, so neither can strand
/// a unit that needs a spillover decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CostReductionReach {
    /// CR 118.7b/c/d (the rules default): a reduction unit whose color/colorless
    /// component is absent from the cost (118.7b), or that exceeds what that
    /// component had left (118.7c/d), reduces GENERIC mana instead. Aang, Master
    /// of Elements — "Spells you cast cost {W}{U}{B}{R}{G} less to cast. (This
    /// can reduce generic costs.)" — is the card that makes this visible.
    #[default]
    SpillsToGeneric,
    /// "This effect reduces only the amount of colored mana you pay." The card
    /// overrides CR 118.7b/c/d: an unmatched or excess unit is simply lost and
    /// never touches the generic component. Morophon, the Boundless (whose
    /// ruling spells it out: {4}{R}{W}{W} becomes {4}{W}), Edgewalker and
    /// Ragemonger (whose reminder text gives worked examples), Bard Class,
    /// Head of the Class, Nekrataal Avatar, Vorthos, Steward of Myth, and the
    /// Defiler cycle ("... only the amount of blue mana you pay").
    ColoredManaOnly,
}

impl CostReductionReach {
    /// Serde `skip_serializing_if` for the CR 118.7b default, so card data that
    /// predates this axis round-trips byte-identically.
    pub fn is_spills_to_generic(&self) -> bool {
        matches!(self, CostReductionReach::SpillsToGeneric)
    }
}

/// CR 116.2: Stable registry string for a [`SpecialAction`], used by the
/// `StaticMode::ReduceActionCost` Display/FromStr round-trip.
fn special_action_registry_str(action: SpecialAction) -> &'static str {
    match action {
        SpecialAction::CompanionToHand => "CompanionToHand",
        SpecialAction::Plot => "Plot",
        SpecialAction::UnlockDoor => "UnlockDoor",
        SpecialAction::TurnFaceUp => "TurnFaceUp",
        SpecialAction::RollPlanarDie => "RollPlanarDie",
        SpecialAction::EndContinuousEffect => "EndContinuousEffect",
        SpecialAction::Foretell => "Foretell",
        SpecialAction::Suspend => "Suspend",
    }
}

/// Inverse of [`special_action_registry_str`].
fn special_action_from_registry_str(s: &str) -> Option<SpecialAction> {
    match s {
        "CompanionToHand" => Some(SpecialAction::CompanionToHand),
        "Plot" => Some(SpecialAction::Plot),
        "UnlockDoor" => Some(SpecialAction::UnlockDoor),
        "TurnFaceUp" => Some(SpecialAction::TurnFaceUp),
        "RollPlanarDie" => Some(SpecialAction::RollPlanarDie),
        // CR 116.2c: this arm is NOT compiler-forced (`_ => None` below) —
        // omitting it silently breaks the registry string round-trip.
        "EndContinuousEffect" => Some(SpecialAction::EndContinuousEffect),
        // CR 116.2h: same non-compiler-forced registry round-trip obligation.
        "Foretell" => Some(SpecialAction::Foretell),
        "Suspend" => Some(SpecialAction::Suspend),
        _ => None,
    }
}

/// CR 601.2f: Whether a static-imposed additional cost applies to spell casting.
/// Distinct from [`CostModifyMode`], which only adjusts the mana component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AdditionalCostTaxAction {
    /// "... cost an additional N life to cast."
    Cast,
}

/// CR 702.122a / CR 702.171a / CR 702.184c: How a creature's contributed power
/// is modified when it crews a Vehicle, saddles a Mount, or stations a permanent.
/// (Station's modifier is explicit in CR 702.184c; Crew/Saddle modify the
/// "total power N" threshold of CR 702.122a / CR 702.171a.)
/// See [`StaticMode::CrewContribution`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CrewContributionKind {
    /// "as though its power were N greater" — contribute `power + delta`.
    PowerDelta { delta: i32 },
    /// "using its toughness rather than its power" — contribute `toughness`.
    ToughnessInsteadOfPower,
}

/// The keyword action being performed. `StaticMode::CrewContribution` stores the
/// exact named actions it modifies. CR 702.122 / 702.171 / 702.184.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CrewAction {
    Crew,
    Saddle,
    Station,
}

/// Which combat action the `CombatAlone` restriction governs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CombatAloneAction {
    Attack,
    Block,
}

/// Which CR 704.5 state-based action is exempted by a rule-modification mode.
///
/// CR 704.5j: the "legend rule" (same-name legendary permanents).
/// CR 704.5i: the zero-loyalty state-based action for planeswalkers.
/// CR 704.5a + CR 704.6a: the zero-life loss for a player or a shared-life team.
/// CR 704.5b: the loss for drawing from an empty library.
///
/// The two loss actions exempt the affected players; the others exempt the
/// affected permanents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RuleModExemptionAction {
    /// CR 704.5j: "the 'legend rule' doesn't apply" exemption.
    LegendRule,
    /// CR 704.5i: "aren't put into their owners' graveyards for having 0 loyalty" exemption.
    ZeroLoyalty,
    /// CR 704.5a + CR 704.6a: "don't lose the game for having 0 or less life" exemption.
    ZeroLife,
    /// CR 704.5b: "don't lose the game for drawing from an empty library" exemption.
    EmptyLibraryDraw,
}

/// The polarity of a `CombatAlone` static.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CombatAloneRequirement {
    /// "can't X alone" — the creature must NOT be the sole attacker/blocker.
    NeedsCompanion,
    /// "can only X alone" — the creature must BE the sole attacker; companions are prohibited.
    MustBeSole,
}

/// CR 508.5 + CR 802.1: Which defending player a `MaxAttackersEachCombat` cap
/// restricts. `MaxAttackersEachCombat { defender: None }` is a global cap;
/// `Some(_)` narrows the cap to attacks declared against a specific defending
/// player, leaving attacks against other players unrestricted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttackDefenderScope {
    /// CR 109.5: "you" — the controller of the permanent carrying this static
    /// (Judoon Enforcers: "No more than one creature can attack you each
    /// combat"). Resolved against the static source's controller at the
    /// declare-attackers step.
    Controller,
    /// CR 508.5: the specific permanent (planeswalker or battle) carrying this
    /// static, as opposed to any other permanent its controller happens to
    /// defend (The Eternal Wanderer: "No more than one creature can attack
    /// ~ each combat"). Unlike `Controller`, this does NOT restrict attacks
    /// against the source's controller directly or against that controller's
    /// other planeswalkers/battles — only attacks declared against THIS
    /// object. Resolved against the static source's live `ObjectId` at the
    /// declare-attackers step (re-scanned each combat via
    /// `battlefield_active_statics`, so no snapshot is needed even if the
    /// permanent leaves and re-enters the battlefield between combats).
    ThisPermanent,
}

/// CR 508.1d + CR 611.2 / CR 604.2: how the required defending player of a
/// [`StaticMode::MustAttackDefender`] requirement is determined. Struct variants
/// (NOT tuple/newtype) so internal `#[serde(tag = "type")]` tagging stays valid
/// — this mirrors [`super::ability::QuantityExpr`] (`Fixed { value }` |
/// `Ref { qty }`), which uses struct variants for the same serde reason: a
/// newtype variant wrapping a `#[serde(transparent)]` scalar (`PlayerId(u8)`)
/// or an already-`#[serde(tag)]` map (`PlayerFilter`) cannot be internally
/// tagged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum RequiredDefender {
    /// CR 611.2: the specific player determined during the resolution of the
    /// spell/ability that generates the continuous effect (`Effect::ForceAttack`,
    /// Encore) and stored as a literal. Not re-evaluated — contrast the static
    /// form below (CR 611.2c: "this works differently than a continuous effect
    /// from a static ability").
    Fixed { player: PlayerId },
    /// CR 604.1 / CR 604.2 + CR 508.1d: a player CLASS re-evaluated each
    /// declare-attackers step against live game state (Galactus, "an opponent
    /// with the most life among your opponents"). A static-ability continuous
    /// effect is continuously applied; the requirement is re-checked each
    /// declare-attackers step. Resolved via `game::effects::matches_player_scope`.
    Matching { filter: PlayerFilter },
    /// CR 506.3 + CR 508.1 + CR 611.2: a specific PERMANENT defender. CR 506.3
    /// makes "a player, a planeswalker, or a battle" one defender category, and
    /// the engine already models that category as one type
    /// (`combat::AttackTarget`), so the required-defender axis spans it rather
    /// than forking a parallel player-only/permanent-only static pair. Gideon
    /// Jura: "+2: During target opponent's next turn, creatures that player
    /// controls attack Gideon Jura if able."
    ///
    /// The permanent is snapshotted at resolution (CR 611.2) as an
    /// [`ObjectIncarnationRef`], NOT a bare `ObjectId` — CR 400.7: a permanent
    /// that leaves and re-enters the battlefield is a new object, and the engine
    /// reuses `ObjectId` as storage identity, so a bare id would let a
    /// re-entered Gideon inherit a requirement aimed at the old one. Mirrors
    /// [`StaticMode::MustBlockAttacker`]'s identical pin.
    ///
    /// Which `AttackTarget` kind the permanent presents is derived LIVE at each
    /// declare-attackers step from its current card types, never pre-committed
    /// here: a Gideon that animated itself is still a planeswalker (CR 306.1)
    /// and still attackable, while one that has left the battlefield is not
    /// attackable at all. CR 508.1d then simply drops the unobeyable
    /// requirement — matching the official ruling: "If a creature controlled by
    /// the affected player can't attack Gideon Jura (because he's no longer on
    /// the battlefield, for example), that player may have it attack you,
    /// another one of your planeswalkers, or nothing at all."
    Permanent { permanent: ObjectIncarnationRef },
}

impl From<PlayerId> for RequiredDefender {
    fn from(player: PlayerId) -> Self {
        Self::Fixed { player }
    }
}

/// CR 611.2 / CR 604.2: Back-compatible `Deserialize` for [`RequiredDefender`].
/// Accepts BOTH the canonical tagged struct form (`{"type":"Fixed","player":N}`
/// / `{"type":"Matching","filter":{…}}`) and the legacy bare `PlayerId` integer
/// (`N`) that pre-`RequiredDefender` `MustAttackPlayer` snapshots stored when the
/// field was a plain `PlayerId`. Mirrors the `QuantityExpr` migration so every
/// serialized static round-trips without regenerating captured data. `Serialize`
/// stays derived (tagged) so new writes are canonical. Struct variants keep this
/// sound: `{"type":"Matching","filter":{"type":"PlayerAttribute",…}}` nests the
/// `PlayerFilter` map under `filter`, so the inner `type` never collides with the
/// outer tag — the exact failure a newtype variant would have.
impl<'de> Deserialize<'de> for RequiredDefender {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match &value {
            // Legacy: a bare integer is the old concrete `PlayerId`.
            serde_json::Value::Number(n) => {
                let raw = n.as_u64().ok_or_else(|| {
                    serde::de::Error::custom("expected u8 PlayerId for RequiredDefender")
                })?;
                let id = u8::try_from(raw).map_err(|_| {
                    serde::de::Error::custom("RequiredDefender PlayerId out of u8 range")
                })?;
                Ok(RequiredDefender::Fixed {
                    player: PlayerId(id),
                })
            }
            // Canonical tagged form — delegate to a derived mirror.
            serde_json::Value::Object(_) => {
                #[derive(Deserialize)]
                #[serde(tag = "type")]
                enum Tagged {
                    Fixed { player: PlayerId },
                    Matching { filter: PlayerFilter },
                    Permanent { permanent: ObjectIncarnationRef },
                }
                let tagged: Tagged =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Ok(match tagged {
                    Tagged::Fixed { player } => RequiredDefender::Fixed { player },
                    Tagged::Matching { filter } => RequiredDefender::Matching { filter },
                    Tagged::Permanent { permanent } => RequiredDefender::Permanent { permanent },
                })
            }
            _ => Err(serde::de::Error::custom(
                "expected an integer or a tagged object for RequiredDefender",
            )),
        }
    }
}

/// CR 120.3b + CR 120.3d: Source keywords that substitute counters for a damage result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, strum::EnumCount)]
pub enum DamageResultKeyword {
    Wither,
    Infect,
}

/// All static ability modes from Forge's static ability registry.
/// Matched case-sensitively against Forge mode strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaticMode {
    Continuous,
    /// CR 514.2: Normally all damage marked on permanents is removed as a
    /// turn-based action during the cleanup step. This static suppresses that
    /// removal for the permanents matched by the definition's `affected` filter
    /// ("Damage isn't removed from [filter] during cleanup steps" — Ancient
    /// Adamantoise, Patient Zero, Uthgardt Fury, …), so their marked damage
    /// persists across turns.
    DamageNotRemovedDuringCleanup,
    /// CR 615.12: Damage within the specified scope can't be prevented.
    /// An absent combat scope covers both kinds of damage. The definition’s
    /// affected filter selects damage sources, or every source when absent.
    DamagePreventionDisabled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        combat_scope: Option<CombatDamageScope>,
    },
    /// CR 120.6 + CR 704.5g + CR 613.11: "Lethal damage dealt to [filter] is determined by
    /// their power rather than their toughness" (Zilortha, Strength Incarnate). A rule
    /// modification read at query time: for creatures matched by the definition's `affected`
    /// filter, marked damage is checked against power instead of toughness wherever the game
    /// checks for lethal damage. Reader: `game::lethal_damage::lethal_damage_basis`.
    LethalDamageDeterminedByPower,
    /// CR 609.4 + CR 120.3b + CR 120.3d: Treat damage to the recipients in `affected`
    /// as though its source had this keyword, for damage results only.
    DamageAsThoughSourceHad {
        keyword: DamageResultKeyword,
    },
    CantAttack,
    CantBlock,
    CantAttackOrBlock,
    /// CR 508.1c: Directional attack restriction (Pramikon, Sky Rampart; Mystic
    /// Barrier; Teyo, Geometric Tactician). "Each player may attack only the
    /// nearest opponent in the [last] chosen direction and planeswalkers
    /// controlled by that opponent." A nullary marker static — the chosen
    /// direction is stored on the source's `chosen_attributes`
    /// (`ChosenAttribute::Direction`, CR 607.2d linked ability), or, for a grant
    /// a player holds, on the transient effect; runtime enforcement is the
    /// attacker-declaration gate in `combat.rs`.
    AttackOnlyNeighbor,
    /// CR 701.60a + CR 701.60d: The affected permanent can't become suspected
    /// (Airtight Alibi: "Enchanted creature ... can't become suspected"). A
    /// nullary marker static — the `affected` filter scopes which permanents are
    /// protected, and runtime enforcement is the suspect resolver's gate
    /// (`suspect::resolve`), which refuses to designate a permanent carrying this
    /// static. Distinct from CR 701.60d's intrinsic "a suspected permanent can't
    /// become suspected again": this prohibits the designation even while the
    /// permanent is NOT suspected.
    CantBecomeSuspected,
    /// CR 506.3 + CR 508.1b/c: The affected permanent cannot be chosen
    /// as a destination when attackers are declared.
    CantBeAttacked,
    /// CR 508.1c: No more than `max` creatures can be declared as attackers
    /// each combat. `defender` scopes *which declarations* the cap restricts:
    /// `None` is a global per-combat cap (no more than `max` creatures can
    /// attack at all); `Some(AttackDefenderScope::Controller)` is a
    /// defending-player cap ("no more than `max` creatures can attack *you*
    /// each combat" — Judoon Enforcers), restricting only attackers whose
    /// defending player (CR 508.5) is this static's controller, so opponents
    /// may still be attacked freely (CR 802.1 multiplayer range of influence);
    /// `Some(AttackDefenderScope::ThisPermanent)` is a defending-PERMANENT cap
    /// ("no more than `max` creatures can attack ~ each combat" — The Eternal
    /// Wanderer), restricting only attackers declared against this static's
    /// own source object, leaving the source's controller and every other
    /// permanent freely attackable.
    MaxAttackersEachCombat {
        max: u32,
        #[serde(default)]
        defender: Option<AttackDefenderScope>,
    },
    /// CR 509.1c: No more than `max` creatures can be declared as blockers
    /// each combat.
    MaxBlockersEachCombat {
        max: u32,
    },
    /// CR 702.18a / CR 702.11b / CR 109.5: Descriptive targeting prohibition ("can't be the target of spells or abilities [your opponents control]").
    /// `who` scopes which players are prohibited from targeting the affected object:
    /// - `AllPlayers`: blanket Shroud (CR 702.18a).
    /// - `Opponents`: opponents of the static ability source's controller (CR 109.5).
    CantBeTargeted {
        // The default only fills a missing `who` inside the struct form
        // (`{"CantBeTargeted": {}}`). `StaticMode` is externally tagged, so the
        // former unit form (bare `"CantBeTargeted"`) does NOT deserialize into
        // this variant; that break is carried by the protocol bump and the
        // regenerated card data, not by this default.
        #[serde(default = "default_prohibition_all_players")]
        who: ProhibitionScope,
        /// CR 115.1 + CR 113.7: the quality a spell, or an ability's source, must have for
        /// the prohibition to apply (Species 8472, Gaea's Revenge); `None` = every spell and
        /// ability. The only shapes are those [`targeting_source_quality`] reads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<TargetFilter>,
    },
    /// CR 101.2: Blanket casting prohibition — prevents the scoped player(s) from casting spells.
    /// E.g., Steel Golem: "You can't cast creature spells." (Controller scope + creature filter)
    CantBeCast {
        who: ProhibitionScope,
    },
    /// CR 602.5: "A player can't begin to activate an ability that's prohibited from being activated."
    /// CR 603.2a: Activation-prohibition effects do **not** affect triggered abilities —
    /// use `SuppressTriggers` for the triggered-ability side of the prohibition family.
    ///
    /// `who` = activator-axis (which player is blocked from activating).
    /// `source_filter` = which permanent's activated abilities are blocked.
    ///
    /// - Chalice of Life ("this permanent's activated abilities can't be activated"):
    ///   `who = AllPlayers, source_filter = SelfRef`.
    /// - Clarion Conqueror ("Activated abilities of artifacts, creatures, and planeswalkers
    ///   your opponents control can't be activated"):
    ///   `who = AllPlayers, source_filter = AnyOf(Artifact,Creature,Planeswalker) + ControllerRef::Opponent`.
    /// - Karn, the Great Creator ("Activated abilities of artifacts your opponents control
    ///   can't be activated"): `who = AllPlayers, source_filter = Artifact + ControllerRef::Opponent`.
    ///
    /// `who = AllPlayers` is correct on Clarion/Karn: CR 602.5 prohibitions block the
    /// ability itself, not a specific activator. Opponent-ness rides on the filter's
    /// `ControllerRef`, which survives control-swap effects like Act of Treason.
    ///
    /// `exemption` carries the optional "unless they're mana abilities" clause
    /// (CR 605.1a). Pithing Needle emits `ActivationExemption::ManaAbilities`;
    /// Phyrexian Revoker, Sorcerous Spyglass, and the standard Chalice/Karn
    /// family use `ActivationExemption::None`.
    ///
    /// `kind` narrows by the ability-KIND axis (CR 606.2), orthogonal to
    /// `exemption`'s "unless it's a mana ability" bypass axis:
    /// - `None` — any activated ability (Chalice/Karn/Pithing Needle class).
    /// - `Some(Loyalty)` — only loyalty abilities (The Immortal Sun,
    ///   "Players can't activate planeswalkers' loyalty abilities").
    /// - `Some(Normal)` — only ordinary activated abilities (symmetric future
    ///   class). Classification routes through the single-authority
    ///   `is_loyalty_ability_cost` (CR 606.2: loyalty symbol in the cost).
    CantBeActivated {
        who: ProhibitionScope,
        source_filter: TargetFilter,
        #[serde(default)]
        exemption: ActivationExemption,
        #[serde(default)]
        kind: Option<ActivatedAbilityKind>,
    },
    /// CR 701.23 + CR 101.2 + CR 609.3: Prohibit a library search, scoping
    /// either the searcher ("Your opponents can't search libraries.") or the
    /// controller of the spell or ability causing them to search their own
    /// library (Ashiok, Dream Render). A prohibited search does nothing.
    CantSearchLibrary {
        cause: ProhibitionScope,
        // Older Opponents definitions are ambiguous between the two bindings.
        // Require the subject even when it is Searcher.
        subject: SearchProhibitionSubject,
    },
    /// CR 701.23f + CR 614.1a: "If an opponent would search a library, that
    /// player searches the top N cards of that library instead." (Aven
    /// Mindcensor). Replaces searching a library with searching the top
    /// `count` cards. `who` scopes which SEARCHER is restricted
    /// (controller-relative; Aven = Opponents). Runtime enforcement lives in
    /// game/effects/search_library.rs (library_search_top_limit), consulted
    /// inline in resolve(); search-triggers and per-turn tracking still fire
    /// and the whole library still shuffles (CR 701.23f).
    RestrictLibrarySearchToTop {
        who: ProhibitionScope,
        count: u32,
    },
    /// CR 724.1a + CR 724.5: The newest applicable player-controlling effect
    /// makes decisions for scoped players while they search their own
    /// libraries. This is a non-layer static consumed when a library search is
    /// prepared, before hidden information and decision authority are latched.
    ControlPlayersDuringOwnLibrarySearch {
        who: ProhibitionScope,
    },
    /// CR 603.2 + CR 609.3: "Triggered abilities <scope> can't cause you to
    /// sacrifice or exile <affected>." E.g., The Master, Multiplied — triggered
    /// abilities you control can't cause you to sacrifice or exile creature
    /// tokens you control. When a muzzled trigger would move an affected object
    /// to exile or its controller's graveyard via sacrifice, that object is
    /// skipped (CR 609.3: do as much as possible). Scope of muzzled abilities
    /// rides on `cause`; scope of protected objects rides on `affected`.
    CantCauseSacrificeOrExile {
        cause: ProhibitionScope,
    },
    /// CR 701.9a (discard) + CR 701.21a (sacrifice) + CR 609.3 + CR 109.5:
    /// "Spells and abilities <cause> can't cause you to <action list>." Sigarda,
    /// Host of Herons / Tajuru Preserver ("... sacrifice permanents") and
    /// Tamiyo, Collector of Tales ("... discard cards or sacrifice
    /// permanents"). Unlike `CantCauseSacrificeOrExile` (triggered abilities
    /// ONLY, and filtered to a specific `StaticDefinition::affected` object
    /// subset), this protects the player wholesale against ANY spell or
    /// ability controlled by a player matching `cause` — not just triggered
    /// abilities — and is not filtered by which permanent/card would be
    /// affected. When a muzzled spell/ability would force the protected
    /// player to perform a listed action, that action is treated as
    /// impossible for them and produces no game-state change for that player
    /// (CR 609.3: an effect that can't do something does only as much as
    /// possible) — a scoped multi-player instruction (e.g. "each player
    /// sacrifices/discards") still affects every OTHER player normally.
    ///
    /// `actions` reuses [`CostCategory`] — already the single-authority
    /// classifier over "what kind of action is this" for ability costs (see
    /// its doc comment) — rather than a parallel enum for the same set of
    /// keyword actions (CR 701.9 discard, CR 701.21 sacrifice). A future
    /// forced action (e.g. "can't cause you to pay life") slots in as an
    /// additional `CostCategory` variant rather than a new architecture.
    CantCauseForcedAction {
        cause: ProhibitionScope,
        actions: Vec<CostCategory>,
    },
    CastWithFlash,
    /// CR 701.38d: While voting, the controller of this permanent may vote an
    /// additional time. Each active source grants +1 to the votes its controller
    /// still has to cast (Tivit, Seller of Secrets — "While voting, you may vote
    /// an additional time.").
    ///
    /// The vote-effect resolver scans the battlefield for permanents with this
    /// static when the vote opens and again when a player leaves the game during
    /// it (CR 701.38d: extra votes happen at the same time the player would
    /// otherwise have voted). It does *not* feed into layer 7 — there is no
    /// continuous P/T or keyword grant.
    GrantsExtraVote,
    /// CR 701.55c: A replacement effect causes an opponent who would face a
    /// villainous choice to face that choice some number of additional times
    /// (The Valeyard — "If an opponent would face a villainous choice, they face
    /// that choice an additional time."). Each active source controlled by an
    /// opponent of the facing player adds +1 additional villainous-choice
    /// instance for that player; the whole CR 701.55a process is then performed
    /// that many additional times, one at a time (CR 701.55c). Parallel to
    /// `GrantsExtraVote` (CR 701.38d), but counts a different keyword action read
    /// by a different resolver (`choose_one_of`), so the two are not unifiable
    /// (categorical-boundary rule: CR 701.55 vs CR 701.38 are separate sections).
    /// Like `GrantsExtraVote`, it does not feed into layer 7 — there is no
    /// continuous P/T or keyword grant.
    GrantsExtraVillainousChoice,
    /// CR 702.51a: Grants a keyword to spells during casting.
    /// Generalized version of CastWithFlash — the `spell_filter` on the StaticDefinition
    /// determines which spells are affected (e.g., "Creature spells you cast have convoke").
    CastWithKeyword {
        keyword: Keyword,
    },
    /// CR 118.9 + CR 601.2f: A permanent grants its controller a wholesale
    /// alternative cost for spells matching `StaticDefinition::affected` that
    /// the controller casts — they may pay `cost` rather than the spell's mana
    /// cost. Parallel to `CastWithKeyword`. Distinct from
    /// `ModifyCost { mode: Reduce, .. }` (subtractive, CR 601.2f) — this
    /// REPLACES the mana cost wholesale (CR 118.9) and is mutually exclusive
    /// with other alternative costs (CR 118.9a). Rooftop Storm ({0}, Zombie
    /// creature spells), Fist of Suns ({WUBRG}, any spell), Jodah (MV 5+),
    /// Primal Prayers ({E}, creature MV ≤ 3, with an alternative-cost timing
    /// permission).
    CastWithAlternativeCost {
        cost: AbilityCost,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timing_permission: Option<CastTimingPermission>,
        /// CR 118.9 + CR 601.2b: how often per turn the controller may apply this
        /// alternative cost. `Unlimited` (default) covers Fist of Suns / Jodah /
        /// Rooftop Storm / Primal Prayers. `OncePerTurn` covers As Foretold,
        /// tracked per-source in `GameState::alt_cost_grant_permissions_used`.
        #[serde(default, skip_serializing_if = "CastFrequency::is_unlimited")]
        frequency: CastFrequency,
    },
    /// CR 118.9 + CR 702.29a + CR 702.122a: Controller may pay `cost` instead
    /// of the printed cost for `keyword` ability activations. Covers New
    /// Perspectives (cycling, {0}), Heart of Kiran (crew, remove-loyalty),
    /// Gavi Nest Warden (cycling, {0}, first-per-turn).
    ///
    /// `frequency`: None = all activations; Some(OncePerTurn) = first per turn.
    ///
    /// Runtime: `casting::activation_cost_with_alternative_keyword_costs` folds
    /// active grants into an `AbilityCost::OneOf` for Equip and Cycling
    /// activations, substituting only the keyword cost and keeping the
    /// discard-self leg; Crew remains a coverage gap. CR 702.29a, CR 702.122a,
    /// CR 118.9.
    AlternativeKeywordCost {
        keyword: KeywordKind,
        cost: AbilityCost,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frequency: Option<CastFrequency>,
    },
    /// CR 601.2f: Modifies the mana cost of spells matching `spell_filter`
    /// (or all spells when `None`) by `amount`, in the direction described by `mode`.
    /// `Reduce` subtracts generic mana (floor: 0), `Raise` adds generic mana,
    /// `Minimum` floors the total cost after all Reduce/Raise settle.
    ModifyCost {
        mode: CostModifyMode,
        amount: ManaCost,
        spell_filter: Option<TargetFilter>,
        /// Dynamic multiplier (e.g. "for each [thing] you control").
        /// Only meaningful for `Reduce` and `Raise` — always `None` for `Minimum`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "super::ability::deserialize_optional_quantity_ref_compat"
        )]
        dynamic_count: Option<QuantityRef>,
        /// CR 118.7b/c/d: whether an unmatched colored/colorless reduction unit
        /// spills over into generic mana. Only meaningful for `Reduce`.
        /// `#[serde(default)]` keeps card data serialized before this axis
        /// existed reading as the CR 118.7b default.
        #[serde(
            default,
            skip_serializing_if = "CostReductionReach::is_spills_to_generic"
        )]
        reach: CostReductionReach,
    },
    /// CR 601.2f + CR 118.8: Imposes an additional non-mana cost on spells or
    /// spells matching `spell_filter`. Distinct from [`StaticMode::ModifyCost`],
    /// which adjusts only the mana component. Terror of the Peaks class:
    /// "Spells your opponents cast that target this creature cost an additional
    /// 3 life to cast."
    ImposeAdditionalCost {
        cost: super::ability::AbilityCost,
        spell_filter: Option<TargetFilter>,
        action: AdditionalCostTaxAction,
    },
    /// CR 601.2f + CR 118.7: Modifies the generic mana cost of activated abilities
    /// matching a keyword type, in the direction given by `mode`.
    /// E.g., "Ninjutsu abilities you activate cost {1} less to activate." (`Reduce`)
    /// or "Activated abilities of sources with the chosen name cost {2} more to
    /// activate." (`Raise`, Skyseer's Chariot).
    /// `keyword` identifies which ability type is modified — `"activated"` matches
    /// every activated ability, or a tagged keyword (e.g. "ninjutsu", "equip",
    /// "cycling", "power-up") matches the activating ability's `AbilityTag`.
    /// `amount` is the fixed generic mana adjustment per activation.
    ///
    /// Directional parameterization (not a `Raise`-only sibling): the
    /// `CostModifyMode` axis is shared with [`StaticMode::ModifyCost`] (the
    /// cast-cost analogue). `Minimum` is not meaningful here — only `Reduce`
    /// (CR 118.7) and `Raise` (CR 118.7 increase) are emitted/applied.
    ReduceAbilityCost {
        /// CR 118.7: Direction of the adjustment. `#[serde(default)]` keeps
        /// already-serialized card-data (which predates this field) reading as
        /// the original subtractive form.
        #[serde(default = "cost_modify_mode_reduce")]
        mode: CostModifyMode,
        keyword: String,
        amount: u32,
        /// "This effect can't reduce the mana in that cost to less than one mana."
        /// Only meaningful for `Reduce` — `Raise` never floors.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minimum_mana: Option<u32>,
        /// CR 601.2f: Dynamic multiplier for the adjustment (e.g., "for each Dragon you control").
        /// When present, the total adjustment is `amount * resolve_quantity(dynamic_count)`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "super::ability::deserialize_optional_quantity_ref_compat"
        )]
        dynamic_count: Option<QuantityRef>,
        /// CR 605.1a: "unless they're mana abilities" / "that aren't mana abilities"
        /// exemption (Suppression Field, Zirda the Dawnwaker). Reuses the same
        /// [`ActivationExemption`] axis as [`StaticMode::CantBeActivated`] rather
        /// than a bool. `ManaAbilities` excludes activations classified as mana
        /// abilities (CR 605.1a) from the adjustment; `None` (the default, kept
        /// back-compatible for already-serialized card-data) adjusts every match.
        #[serde(default)]
        exemption: ActivationExemption,
        /// CR 602.2: Activator scope — *who is activating* the ability, evaluated
        /// relative to the static's controller (NOT who controls the ability's
        /// source). `Some(PlayerFilter::Controller)` is the "abilities **you**
        /// activate" form (Zirda, the Dawnwaker; Fluctuator): the discount applies
        /// only when the static's controller is the activating player, even for an
        /// ability on a permanent that player doesn't control. `None` (the default,
        /// back-compatible for already-serialized card-data) applies no activator
        /// gate — the global form (Suppression Field) and the source-scoped
        /// "abilities **of** <subject>" forms, whose scope lives in `affected`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activator: Option<PlayerFilter>,
        /// CR 115.9b + CR 602.2b: optional "that targets <filter>" gate for
        /// activated-ability cost modifiers. This is evaluated against the
        /// activation's committed targets, not against the ability source.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        targets: Option<TargetFilter>,
        /// CR 118.7 + CR 602.2b: how often qualifying activations can use this
        /// adjustment. `None` = unlimited; `Some(OncePerTurn)` applies only to
        /// the turn's first activation that satisfies every gate of this
        /// modifier, read from the turn's activation journal (CR 611.3a: an
        /// activation made before the modifier's source existed still counts).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frequency: Option<CastFrequency>,
    },
    /// CR 116.2 + CR 118.7a: Modifies the generic mana cost of a *special action*
    /// (plot per CR 116.2k / 702.170, unlock per CR 116.2m / 709.5e), in the
    /// direction given by `mode`. Doc Aurlock ("Plotting cards from your hand
    /// costs {2} less") and Inquisitive Glimmer ("Unlock costs you pay cost {1}
    /// less").
    ///
    /// Parameterized over [`SpecialAction`] rather than proliferating one variant
    /// per action — any future "[special action] costs you pay cost {N} less"
    /// lands without a new variant. Distinct from [`StaticMode::ReduceAbilityCost`]
    /// (which keys on an `AbilityTag` and never matches a special action, since
    /// plot/unlock payments carry no tag) and from [`StaticMode::ModifyCost`]
    /// (spell costs, CR 601.2f). `amount` is generic mana only (CR 118.7a — a
    /// generic cost reduction can't touch colored/colorless components).
    /// `Minimum` is not meaningful here — only `Reduce` and `Raise` are
    /// emitted/applied.
    ReduceActionCost {
        action: SpecialAction,
        /// CR 118.7: Direction of the adjustment.
        mode: CostModifyMode,
        /// Generic mana adjustment per the special action (CR 118.7a).
        amount: u32,
    },
    /// CR 702.142b: Modifies the per-turn activation limit for abilities matching
    /// a keyword tag. E.g., "Creatures you control can boast twice during each of
    /// your turns rather than once" → overrides `OnlyOnceEachTurn` to `MaxTimesEachTurn(2)`
    /// for boast-tagged abilities on affected permanents.
    ///
    /// CR 606.3 loyalty reading: with `keyword: "loyalty"`, raises the
    /// per-permanent loyalty-ability cap (Oath of Teferi class — "You may
    /// activate the loyalty abilities of planeswalkers you control twice each
    /// turn rather than only once"). Matched by the loyalty legality gate
    /// against `is_loyalty_ability_cost`, not by `AbilityTag`.
    ModifyActivationLimit {
        /// The keyword tag whose activation limit is modified.
        keyword: String,
        /// The new per-turn activation count.
        new_limit: u8,
    },
    /// CR 602.5e + CR 611.3a: Static permission allowing affected permanents'
    /// activated abilities in the specified cost category to be activated at
    /// instant timing. The affected permanent filter lives on `StaticDefinition`.
    /// Canonical class: The Wandering Emperor's same-turn loyalty permission.
    ///
    /// `cost_category` alone is coarse: a mana-cost ability class (equip,
    /// fortify, reconfigure — all `CostCategory::ManaOnly`) would over-grant
    /// instant-speed permission to every mana-only-cost ability on the
    /// affected permanent, mana abilities included, and would wrongly *deny*
    /// the permission to a same-tag ability with a non-mana cost (a
    /// sacrifice-cost equip-like ability still carries `AbilityTag::Equip`
    /// per CR 702.6a). `keyword`, when present, replaces the cost-category
    /// match with an `AbilityTag` match (e.g. `"equip"`) — the tagged class
    /// is defined by what the ability *is*, not what it costs — mirroring
    /// `ReduceAbilityCost`'s tag-keyed matching. `cost_category` is then an
    /// unused placeholder (kept non-`Option` for the untagged case's
    /// back-compat serialization). `None` keeps the original
    /// cost-category-only match (Wandering Emperor's loyalty permission,
    /// where `PaysLoyalty` is already unambiguous). Leonin Shikari's class:
    /// "You may activate equip abilities any time you could cast an
    /// instant."
    ActivateAsInstant {
        cost_category: CostCategory,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keyword: Option<AbilityTag>,
    },
    /// CR 118.3 + CR 601.2h + CR 602.2b: The scoped player can't pay a
    /// matching non-mana cost to cast spells or activate abilities.
    ///
    /// Yasharn's class: "Players can't pay life or sacrifice nonland
    /// permanents to cast spells or activate abilities." This does not stop
    /// life loss or effect-driven sacrifices; it is enforced only at cost
    /// payability/payment boundaries.
    CantPayCost {
        who: ProhibitionScope,
        cost: CostPaymentProhibition,
    },
    /// CR 701.21a + CR 101.2: The scoped player(s) can't sacrifice permanents
    /// matching `filter`, whether as a cost or during an effect's resolution.
    ///
    /// Quark, Humble Proprietor's class: "You can't sacrifice Treasure tokens."
    /// Unlike [`StaticMode::CantPayCost`] this is not cost-scoped; the sacrifice
    /// simply doesn't happen. `filter` is evaluated per candidate permanent.
    CantSacrifice {
        who: ProhibitionScope,
        filter: TargetFilter,
    },
    CantGainLife,
    CantLoseLife,
    /// CR 702.16: The scoped player(s) have protection from a quality —
    /// e.g. Serra's Emissary's "You ... have protection from the chosen card
    /// type." Player scope rides on `StaticDefinition::affected` (identical to
    /// `CantGainLife`); `ProtectionTarget` is the canonical protection-quality
    /// axis. Data-carrying variant — not registry-registered (see
    /// `coverage::is_data_carrying_static`); consumed by direct pattern-match
    /// in `player_protection_from`. Only the `ChosenCardType` arm is
    /// runtime-implemented; other arms are inert.
    PlayerProtection(super::keywords::ProtectionTarget),
    MustAttack,
    /// CR 508.1d: This creature must attack a *specific* defender if able. Per
    /// CR 506.3 a defender is "a player, a planeswalker, or a battle"; the
    /// required one is a [`RequiredDefender`]:
    /// - `Fixed { player }` — a resolution-time snapshot id (Alluring Siren,
    ///   Dulcet Sirens, Encore; grafted via `Effect::ForceAttack`), CR 611.2.
    /// - `Matching { filter }` — a printed static's live player class re-evaluated
    ///   each declare-attackers step (Galactus, "an opponent with the most life
    ///   among your opponents"), CR 604.1 / CR 604.2.
    /// - `Permanent { permanent }` — a snapshotted planeswalker/battle (Gideon
    ///   Jura's "+2: … creatures that player controls attack Gideon Jura if
    ///   able"), CR 611.2 + CR 400.7.
    ///
    /// Unlike the generic [`MustAttack`] (attack any defender), this narrows the
    /// requirement to specific defenders. Data-carrying variant — not
    /// registry-registered (see `coverage::is_data_carrying_static`); enforced by
    /// direct pattern-match in `combat.rs` declare-attackers validation (the
    /// resolver at `must_attack_defender_directives_for_creature` resolves the
    /// `RequiredDefender` to concrete `AttackTarget`s).
    /// Mirrors [`MustBlockAttacker`].
    ///
    /// `serde(alias)`: pre-widening snapshots (game-state saves, P2P resume,
    /// undo journals) wrote this variant as `MustAttackPlayer` with a `player`
    /// field, so both the variant name and the field keep a read alias. New
    /// writes emit the canonical names.
    #[serde(alias = "MustAttackPlayer")]
    MustAttackDefender {
        #[serde(alias = "player")]
        defender: RequiredDefender,
    },
    MustBlock,
    /// CR 702.39a / CR 509.1c: This creature must block a *specific* attacker if
    /// able (Provoke; "target creature blocks ~ this turn if able"). Unlike the
    /// generic [`MustBlock`] (block *any* attacker), this carries the `ObjectId`
    /// of the attacker that must be blocked. Data-carrying variant — not
    /// registry-registered (see `coverage::is_data_carrying_static`); enforced by
    /// direct pattern-match in `combat.rs` declare-blockers validation. The
    /// incarnation reference prevents an attacker that left and re-entered from
    /// inheriting the old combat requirement (CR 400.7).
    MustBlockAttacker {
        attacker: ObjectIncarnationRef,
    },
    CantDraw {
        who: ProhibitionScope,
    },
    /// CR 121.1 + CR 613.11: Rule-modifying continuous effect — affected players
    /// draw cards from the BOTTOM of their library rather than the top (River
    /// Song, "Meet in Reverse"). Data-carrying / non-registry; the top-vs-bottom
    /// decision is enforced by `game/effects/draw.rs::select_cards_to_draw`,
    /// which EVERY draw-delivery path consults. `who` scopes the affected
    /// players via `ProhibitionScope` (River Song = `Controller`).
    DrawFromBottom {
        who: ProhibitionScope,
    },
    /// CR 603.2d: "If [cause], a triggered ability of a permanent you control
    /// triggers an additional time." Panharmonicon, Isshin Two Heavens as One,
    /// and the class of trigger-doublers. The `cause` predicate narrows which
    /// trigger-spawning events qualify.
    DoubleTriggers {
        cause: TriggerCause,
    },
    IgnoreHexproof,
    /// CR 509.1a + CR 509.1b: This creature can block additional creatures.
    /// `None` = any number, `Some(n)` = n additional creatures beyond the default 1.
    ExtraBlockers {
        count: Option<u32>,
    },
    /// CR 400.2: Play with the top card of your library revealed.
    /// Variants: "your library" (controller only) or "their libraries" (all players).
    RevealTopOfLibrary {
        all_players: bool,
    },
    /// CR 400.2 + CR 701.20a: Play with hands revealed.
    /// `who` identifies whose hand is public: controller, opponents, or all players.
    RevealHand {
        who: ProhibitionScope,
    },
    /// CR 604.2 + CR 305.1: Static ability granting permission to play/cast
    /// matching cards from the graveyards its `pool` names. A self-referential
    /// permission's castable zones are its `active_zones`, which may include
    /// `Exile`.
    GraveyardCastPermission {
        /// CR 601.2a: Per-turn cast frequency. `OncePerTurn` = "once during each of
        /// your turns" (Lurrus, Karador). `Unlimited` = no per-turn cap (Conduit).
        frequency: CastFrequency,
        /// Play (lands+spells) vs Cast (spells only)
        play_mode: CardPlayMode,
        /// CR 614.1a: "If a spell cast this way would be put into your
        /// graveyard, exile it instead." This is narrower than flashback: it
        /// replaces only stack-to-graveyard destinations produced by this
        /// permission.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        graveyard_destination_replacement: Option<Zone>,
        /// CR 118.9 + CR 601.2f: Optional non-mana cost rider paid when casting
        /// a spell via this permission. `Additional` is paid on top of the
        /// normal mana cost (Festival of Embers: "by paying 1 life in addition
        /// to their other costs"); `Alternative` would replace the mana cost.
        /// `None` (default) preserves the existing graveyard-cast shapes
        /// (Lurrus, Karador, Conduit). Routed through `pay_additional_cost`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_cost: Option<CastExtraCost>,
        /// CR 122.1 + CR 614.1c + CR 607.1: Optional enters-with counter rider
        /// linked to the "cast a spell this way" permission — "If you cast a
        /// spell this way, that <permanent> enters with a [counter] counter on
        /// it." (Noctis, Prince of Lucis; Leonardo, Sewer Samurai — both
        /// finality). `None` (default) preserves the existing graveyard-cast
        /// shapes. Placed at the shared `finalize_cast` seam via
        /// `casting::selected_static_permission_entry_riders`. Mirrors
        /// `Effect::CastFromZone.enters_with_counter`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enters_with_counter: Option<super::counter::CounterType>,
        /// CR 614.1d + CR 110.5b + CR 607.1c: Optional enters-tapped rider linked
        /// to the "cast a spell this way" permission — "If you cast a spell this
        /// way, that artifact enters tapped." (Edgar, Master Machinist).
        /// `Unspecified` (default) is no rider. Latched at announcement, carried
        /// on the spell object, and offered at its entry as a CR 616.1
        /// replacement candidate (`replacement.rs`, cast-permission enter-tapped).
        #[serde(
            default,
            skip_serializing_if = "super::zones::EtbTapState::is_unspecified"
        )]
        enter_tapped: super::zones::EtbTapState,
        /// CR 118.9b: "An effect that allows you to cast a spell may require a
        /// certain alternative cost to be paid." The casting method this
        /// permission restricts the cast to ("You may cast this card from your
        /// graveyard using its blitz ability.": Sabin, Master Monk; Tenacious
        /// Underdog; Detective's Phoenix with bestow). `None` (default) leaves
        /// the method open, including the printed cost. Separate from
        /// `StaticDefinition.affected`, which only selects cards.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        required_cast_keyword: Option<super::keywords::KeywordKind>,
        /// CR 109.5 + CR 404.1: whose graveyards the permission reaches.
        /// `OwnGraveyard` (default) is "from your graveyard"; `AnyGraveyard` is
        /// "from any graveyard" (The Great Work). Read by
        /// `casting::GraveyardPermissionSource::admits_card`. The land surface
        /// (`casting::graveyard_lands_playable_by_permission`) walks only the
        /// player's own graveyard; the parser builds `AnyGraveyard` only for a
        /// `Cast` permission, and the play-mode cross-graveyard printings
        /// (Shaman's Trance, Coram, the Undertaker) are not lowered to it.
        #[serde(
            default,
            skip_serializing_if = "GraveyardPermissionPool::is_own_graveyard"
        )]
        pool: GraveyardPermissionPool,
        /// How many casts the grant authorizes, as its Oracle wording says.
        /// `Single` is built only for a resolution-created grant ("you may cast
        /// a creature spell from your graveyard this turn"); casting through it
        /// ends the granting effect (`casting_costs` at finalization). A printed
        /// static never carries it, and one that did is refused by
        /// `casting::graveyard_permission_sources` (it has no effect to end).
        #[serde(default, skip_serializing_if = "PermissionCastLimit::is_unlimited")]
        cast_limit: PermissionCastLimit,
        /// CR 609.4b: "you may spend mana as though it were mana of any color to
        /// cast that spell" riding on the grant (Whispersteel Dagger). Applies
        /// only to a spell cast through this permission; latched at announcement
        /// and read by `casting::player_mana_spend_permission_for_optional_spell`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mana_spend_permission: Option<crate::types::ability::ManaSpendPermission>,
        /// CR 614.1c + CR 205.1b + CR 613.1d: "If you do, it … is a Vampire in
        /// addition to its other types" (The Tomb of Aclazotz) — modifications
        /// the spell cast through this permission keeps as a permanent.
        /// Latched at announcement and applied at finalization beside
        /// `enters_with_counter`, as the exile-cast grant's rider is.
        #[serde(
            default,
            skip_serializing_if = "crate::types::ability::PendingEntersModifications::is_empty"
        )]
        enters_modifications: crate::types::ability::PendingEntersModifications,
    },
    /// CR 401.5 + CR 118.9 + CR 601.2a: Static ability granting permission to
    /// play/cast the top card of the controller's library when it matches
    /// `StaticDefinition.affected`. Class members: Realmwalker (creature spells
    /// of the chosen type), Future Sight + Magus of the Future (any spell or
    /// land), Bolas's Citadel (any, with `alt_cost = pay life equal to its mana
    /// value`), Vivien on the Hunt static, etc.
    ///
    /// Distinct from `GraveyardCastPermission`: the source object is the
    /// continually-changing top of `Player.library`, not a graveyard card.
    /// Filter eligibility is therefore re-evaluated each priority window
    /// because `casting::spell_objects_available_to_cast` is called fresh.
    ///
    /// Casting a card via this permission moves it `Library → Stack` directly
    /// (CR 601.2a: "moves that card from where it is to the stack"); there is
    /// NO exile step. This separates the class cleanly from the impulse-draw
    /// class (`Effect::CastFromZone` → `CastingPermission::ExileWithAltCost`),
    /// which exiles the card before granting a permission.
    TopOfLibraryCastPermission {
        #[serde(default = "super::ability::default_controller_ref_you")]
        library: ControllerRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mana_spend_permission: Option<ManaSpendPermission>,
        /// CR 305.1: `Play` covers both lands (played as a land drop) and
        /// non-land spells (cast as a spell). `Cast` covers only spells.
        /// Realmwalker = `Cast`; Future Sight + Bolas's Citadel = `Play`.
        play_mode: CardPlayMode,
        /// CR 601.2a: Per-turn cast frequency, the same axis carried by the
        /// sibling `GraveyardCastPermission` / `ExileCastPermission` permissions.
        /// `Unlimited` (default) preserves the Realmwalker / Future Sight /
        /// Bolas's Citadel shape (no per-turn cap). `OncePerTurn` gates the
        /// permission to one cast per turn from this source — "Once each turn,
        /// you may cast … from the top of your library." (Assemble the Players,
        /// Johann, Apprentice Sorcerer). Tracked by the source's `ObjectId` in
        /// `GameState::top_of_library_cast_permissions_used`.
        #[serde(default)]
        frequency: CastFrequency,
        /// CR 118.9 + CR 119.4: Optional alternative cost paid in lieu of the
        /// spell's mana cost when cast via this permission. Bolas's Citadel
        /// uses `Some(AbilityCost::PayLife { amount: SelfManaValue })`.
        /// `None` for permissions that pay the normal mana cost
        /// (Realmwalker, Future Sight). When `Some(_)`, the casting pipeline
        /// zeros the spell's mana cost and routes this cost through
        /// `pay_additional_cost` (mirrors the `ExileWithAltAbilityCost` flow).
        alt_cost: Option<AbilityCost>,
        /// CR 611.3d + CR 400.7b + CR 400.7h: "If you cast a <quality> spell this way,
        /// it gains <modifications> [<duration>]" (Thundermane Dragon). Latched at
        /// announcement and applied at finalization by the same rider loop as
        /// `GraveyardCastPermission::enters_modifications`.
        #[serde(
            default,
            skip_serializing_if = "crate::types::ability::PendingEntersModifications::is_empty"
        )]
        enters_modifications: crate::types::ability::PendingEntersModifications,
    },
    /// CR 702.170a + CR 702.170f: GRANT half of plot-from-library — "The top
    /// card of your library has plot." The top card of the controller's library
    /// *has* the plot ability (with plot cost equal to its mana cost). This is
    /// only the grant that the card carries plot; it does NOT by itself permit
    /// plotting from the library — per CR 702.170a a plot ability functions in
    /// the hand, so a separate `TopOfLibraryPlotPermission` (the CR 702.170f
    /// "function in a zone other than hand" effect) is required to actually take
    /// the special action from the library. `affected` scopes which top cards are
    /// granted plot (`TargetFilter::Any` for Fblthp's L3).
    ///
    /// The plot cost ("equal to its mana cost") needs no stored parameter: it is
    /// the live top card's `mana_cost`, computed at activation synthesis time
    /// (the defining invariant of the mechanic), not data carried on the static.
    ///
    /// Categorically distinct from `TopOfLibraryCastPermission` (CR 601.2a:
    /// `Library → Stack` cast, NO exile, one zone change). Plot is CR 702.170 — a
    /// special action (CR 702.170b) that moves `Library → Exile` face up now,
    /// then `Exile → Stack` free on a later turn (two zone changes, a different
    /// CR section). Unifying them at the leaf reference layer would conflate the
    /// two against the categorical-boundary rule.
    ///
    /// Class specimen: Fblthp, Lost on the Range ("The top card of your library
    /// has plot. The plot cost is equal to its mana cost.").
    TopOfLibraryHasPlot,
    /// CR 702.170f: PERMISSION half of plot-from-library — "You may plot [filter]
    /// cards from the top of your library." This is the CR 702.170f effect that
    /// allows a plot ability to function in a zone other than the hand (here, the
    /// top of the library), and authorizes the player to take the plot special
    /// action there for cards matching `affected` ("nonland" for Fblthp's L4).
    ///
    /// Split from `TopOfLibraryHasPlot` because the two encode distinct CR roles:
    /// the grant says the card *has* plot; this permission says the player *may
    /// plot it from the library*. The runtime requires BOTH (an active grant
    /// matching the top card AND an active permission matching it), so the
    /// eligible set is `(union of grant filters) ∩ (union of permission
    /// filters)`. Modeling each line as its own static means two INDEPENDENT
    /// plot-from-top sources UNION correctly (each independently authorizes its
    /// own eligibility), which a single conflated static could not express.
    ///
    /// The nonland scope rides `StaticDefinition.affected` (Fblthp's printed L4
    /// text — CR 702.170f itself has no land/nonland clause), exactly as
    /// `TopOfLibraryHasPlot` carries its grant scope.
    TopOfLibraryPlotPermission,
    /// CR 601.2b + CR 118.9a: Static ability granting permission to cast matching
    /// spells without paying their mana costs. `Unlimited` = Omniscience,
    /// Tamiyo emblem, Dracogenesis. `OncePerTurn` = Zaffai and the Tempests.
    CastFromHandFree {
        /// CR 601.2b: Per-turn cast frequency.
        frequency: CastFrequency,
        /// CR 601.2a + CR 903.8: Whether the permission is explicitly hand-only
        /// or applies to built-in cast zones that already authorize the spell.
        #[serde(default)]
        origin: CastFreeOrigin,
    },
    /// CR 601.2a + CR 113.6b + CR 118.9: Static ability granting permission to
    /// cast cards exiled with this source — restricted to cards exiled *this
    /// turn* — typically without paying the mana cost. Maralen, Fae Ascendant
    /// is the type specimen ("Once each turn, you may cast a spell with mana
    /// value less than or equal to the number of Elves and Faeries you control
    /// from among cards exiled with Maralen this turn without paying its mana
    /// cost.").
    ///
    /// The source pool is the per-turn list
    /// `GameState::cards_exiled_with_source_this_turn[source_id]`. The static's
    /// `affected: TargetFilter` constrains the eligible cards (type, mana
    /// value, etc.). Per-turn frequency tracking is keyed on `source_id` in
    /// `GameState::exile_cast_permissions_used` for `OncePerTurn`; `Unlimited`
    /// skips tracking.
    ///
    /// Distinct from `GraveyardCastPermission`: the source pool is exile
    /// (per-turn-scoped), not the controller's graveyard. Distinct from
    /// `TopOfLibraryCastPermission`: the eligible cards are a tracked exile
    /// set carved out by a prior exile-with-source effect, not the live top
    /// of library. Distinct from `Effect::CastFromZone` (Idol of Endurance,
    /// Mizzix's Mastery): that is a one-shot effect that grants per-card
    /// permissions; this is a continuous static that grants the controller a
    /// recurring per-turn cast slot.
    ExileCastPermission {
        /// CR 601.2a: Per-turn cast frequency. `OncePerTurn` consumes a slot
        /// in `exile_cast_permissions_used`; `Unlimited` does not.
        frequency: CastFrequency,
        /// CR 305.1: Play (lands + spells) vs Cast (spells only). All current
        /// printings of this class are `Cast` (Maralen, Fae Ascendant); the
        /// axis is retained for symmetry with the graveyard / top-of-library
        /// permission classes.
        play_mode: CardPlayMode,
        /// CR 118.9a: How the spell's mana cost is paid when cast via this
        /// permission. `WithoutPayingManaCost` zeroes the printed mana cost
        /// (mirrors the Omniscience / `CastFromHandFree` flow — Maralen, Fae
        /// Ascendant). `PayNormalCost` casts at the spell's normal cost (no
        /// published printings today, but the axis keeps the static composable
        /// with future patterns).
        #[serde(default)]
        cost: ExileCastCost,
        /// CR 113.6b + CR 406.6: Which exile-link pool the permission draws
        /// from. `ThisTurn` (default) preserves the Maralen shape (per-turn
        /// rolling list); `Persistent` reads the lifetime `exile_links` set for
        /// the open-ended "cards exiled with ~" class (The Matrix of Time,
        /// Prosper/Tibalt impulse commanders).
        #[serde(default)]
        pool: ExileCardPool,
        /// CR 117.1c: When the permission functions. `AnyTime` (default)
        /// preserves the Maralen shape; `YourTurnOnly` gates the grant to the
        /// source controller's turn ("During your turn, you may play lands and
        /// cast spells from among cards exiled with ~.").
        #[serde(default)]
        timing: ExileCastTiming,
        /// CR 609.4b: Optional payment concession riding alongside the cast
        /// permission — "Mana of any type can be spent to cast those spells."
        /// (Azula, Cunning Usurper). `None` (default) preserves the existing
        /// shapes (Maralen, The Matrix of Time). `AnyColor` and
        /// `AnyTypeOrColor` remain distinct while sharing the colored-payment
        /// relaxation for spells cast via this permission, mirroring
        /// the per-card `CastingPermission::PlayFromExile.mana_spend_permission`
        /// for the persistent-static seam. Consulted in
        /// `casting::player_can_spend_as_any_color_for_spell`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mana_spend_permission: Option<crate::types::ability::ManaSpendPermission>,
        /// CR 601.3b + CR 702.8a: When `true`, spells cast via this permission
        /// may be cast "as though they had flash" — i.e. at instant speed
        /// regardless of their normal timing (Azula, Cunning Usurper: "you may
        /// cast them as though they had flash"). `false` (default) leaves the
        /// normal sorcery-speed timing rules in force. Consulted by the
        /// cast-timing check in `casting::prepare_spell_cast`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        grants_flash: bool,
        /// CR 118.9 + CR 601.2f: Optional non-mana cost rider paid when casting
        /// a spell via this permission. `Alternative` replaces the spell's mana
        /// cost (Valgavoth, Terror Eater: "pay life equal to its mana value
        /// rather than pay its mana cost"); `Additional` is paid on top of the
        /// normal mana cost (Dawnhand Dissident: "by removing three counters …
        /// in addition to paying their other costs"). `None` (default)
        /// preserves the existing shapes (Maralen, The Matrix of Time, Azula).
        /// Routed through `pay_additional_cost` at cast time (mirrors
        /// `TopOfLibraryCastPermission.alt_cost`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_cost: Option<CastExtraCost>,
        /// CR 122.1 + CR 614.1c + CR 607.1: Optional enters-with counter rider
        /// linked to the "cast a spell this way" permission — "If you cast a
        /// spell this way, that <permanent> enters with a [counter] counter on
        /// it." (Intrepid Paleontologist — finality). `None` (default)
        /// preserves the existing exile-cast shapes (Maralen, The Matrix of
        /// Time, Azula, Valgavoth). Placed at the shared `finalize_cast` seam
        /// via `casting::selected_static_permission_entry_riders`.
        /// Mirrors `Effect::CastFromZone.enters_with_counter`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enters_with_counter: Option<super::counter::CounterType>,
        /// CR 406.6 + CR 607.1: Who the permission is granted to and which pool
        /// cards each grantee may use. `SourceController` (default) preserves
        /// every "you may …" shape; `EachPlayerOwnExiles` is the Uba Mask
        /// "each player may … from among cards they exiled with ~" shape.
        #[serde(default, skip_serializing_if = "is_default_exile_cast_grantee")]
        grantee: ExileCastGrantee,
    },
    /// CR 113.6 + CR 601.2a: Marker static identifying a source whose linked
    /// "play a card from exile with a collection counter on it" permission is
    /// live (Evelyn, the Covetous). Per CR 113.6, that play permission is a
    /// static ability of the source and functions only while the source is on
    /// the battlefield under the player's control; this marker is what
    /// `casting.rs::source_has_collection_counter_play_permission` consults so
    /// the per-card `CastingPermission::PlayFromExile` (collection-counter +
    /// controller provenance) is honored only while a live source remains.
    /// CR 601.2a: the permission authorizes moving a matching exiled card to
    /// the stack / battlefield (playing it).
    ///
    /// Distinct from `ExileCastPermission`: that static is self-contained and
    /// grants the cast itself, keyed on a source-identity exile pool. This is a
    /// nullary marker; the actual permission lives on each exiled card as a
    /// `CastingPermission::PlayFromExile`, linked by the collection counter
    /// (not source identity), so the authority winks out if every source
    /// leaves but the counter persists.
    ///
    /// RUNTIME: handled by direct match in
    /// `casting.rs::source_has_collection_counter_play_permission`; coverage
    /// support is via `is_data_carrying_static()` (mirrors the cast-permission
    /// cluster, which is also runtime-by-direct-match, not registry-keyed).
    LinkedCollectionCounterPlayPermission,
    /// CR 122.2 + CR 113.6b: Override the default rule that counters cease to
    /// exist when an object changes zones. This source's counters *remain* as
    /// it moves to any zone NOT listed in `excluded_zones`; moves into an
    /// excluded zone follow the normal CR 122.2 clear.
    ///
    /// Class members (verbatim "Counters remain on [self] as it moves to any
    /// zone other than a player's hand or library"): Me, the Immortal and
    /// Skullbriar, the Walking Grave. Both encode
    /// `excluded_zones = [Hand, Library]` — counters persist into the
    /// battlefield, graveyard, exile, and command zone, but are cleared into a
    /// hand or library (CR 122.2 still applies there).
    ///
    /// CR 113.6b: This ability states the zones it functions from implicitly —
    /// per Me's official ruling ("only works if it has that ability in the zone
    /// it's moving from"), the persistence is read from the object's state in
    /// the *from*-zone at the moment of the move, not the destination.
    CountersPersistAcrossZones {
        /// CR 122.2: Destination zones where counters still cease to exist
        /// (the "any zone other than" exclusions). `[Hand, Library]` for both
        /// current class members. Typed `Vec<Zone>` so future "other than
        /// [zones]" variants compose without a new variant.
        excluded_zones: Vec<Zone>,
    },
    /// CR 101.2: This spell/permanent can't be countered.
    CantBeCountered,
    /// CR 101.2 + CR 707.10: This spell can't be copied by spells or abilities.
    /// Enforced in `copy_spell::resolve` when selecting the spell to copy.
    CantBeCopied,
    /// CR 604.3: Cards in specified zones can't enter the battlefield.
    CantEnterBattlefieldFrom,
    /// CR 601.3 + CR 101.2 + CR 109.5: The scoped player(s) can't cast spells from
    /// the zones encoded in `StaticDefinition::affected` (via `FilterProp::InAnyZone`).
    /// CR 601.3: a player can cast a spell only if no effect prohibits it; CR 101.2:
    /// this "can't" overrides any cast-from-zone permission (escape, flashback,
    /// foretell, commander).
    ///
    /// Two phrasings collapse onto this one variant:
    /// - Grafdigger's Cage ("Players can't cast spells from graveyards or
    ///   libraries"): `who = AllPlayers`, `affected = InAnyZone { [Graveyard, Library] }`.
    /// - Drannith Magistrate ("Your opponents can't cast spells from anywhere
    ///   other than their hands"): `who = Opponents`, `affected = InAnyZone {
    ///   [Graveyard, Library, Exile, Command] }` — every cast-capable zone except
    ///   the hand. The parser inverts "anywhere other than [hand]" into the
    ///   explicit prohibited-zone list so the runtime check stays a single
    ///   `InAnyZone` membership test.
    ///
    /// `who` rides the player axis (CR 109.5); the prohibited zones ride the
    /// `affected` filter. Enforcement is in
    /// `casting.rs::is_blocked_from_casting_from_zone`.
    CantCastFrom {
        who: ProhibitionScope,
    },
    /// CR 101.2: Continuous casting prohibition — prevents players from casting
    /// spells under specified conditions (turn/phase-scoped).
    /// E.g., "Your opponents can't cast spells during your turn."
    CantCastDuring {
        who: ProhibitionScope,
        when: CastingProhibitionCondition,
    },
    /// CR 602.5 + CR 117.1b: Continuous activation prohibition — prevents the
    /// scoped player(s) from activating activated abilities during the specified
    /// turn condition.
    ///
    /// E.g., City of Solitude: "Players can cast spells and activate abilities
    /// only during their own turns." (Activation half — the cast half is emitted
    /// as a sibling `CantCastDuring`.)
    ///
    /// Distinct from `CantBeActivated`:
    /// - `CantBeActivated` narrows by **permanent** (which permanent's abilities
    ///   are blocked) and has no time axis.
    /// - `CantActivateDuring` narrows by **time** (which turn or phase condition
    ///   the prohibition is active under). Optional permanent/zone narrowing
    ///   rides `StaticDefinition.affected` (e.g., Grand Abolisher / Myrel, Shield
    ///   of Argive carrying `Artifact | Creature | Enchantment` with CR 109.2
    ///   `FilterProp::InZone { zone: Zone::Battlefield }`), while `affected: None`
    ///   prohibits activating any ability regardless of source or zone (City of
    ///   Solitude, Yuriko, Blade of the Mighty, Hand to Hand).
    ///
    /// `exemption: ActivationExemption` carries CR 605.1a's "unless they're mana
    /// abilities" exemption. City of Solitude per its 2009-10-01 ruling
    /// ("This stops players from activating mana abilities") emits
    /// `ActivationExemption::None`. Field is present for structural parallelism
    /// with `CantBeActivated` and `GameRestriction::ProhibitActivity::ActivateAbilities`.
    ///
    /// CR 605.3a permits mana ability activation at priority generally, but
    /// per-card prohibitions override that general permission per CR 101.1.
    CantActivateDuring {
        who: ProhibitionScope,
        when: CastingProhibitionCondition,
        #[serde(default)]
        exemption: ActivationExemption,
    },
    /// CR 101.2 + CR 604.1: Per-turn casting limit — static ability generating a
    /// continuous "can't" effect that restricts how many spells a player may cast.
    /// E.g., Rule of Law: "Each player can't cast more than one spell each turn."
    /// E.g., Deafening Silence: "Each player can't cast more than one noncreature spell each turn."
    PerTurnCastLimit {
        who: ProhibitionScope,
        max: u32,
        spell_filter: Option<TargetFilter>,
    },
    /// CR 101.2: Per-turn draw limit — restricts how many cards a player may draw.
    /// E.g., Spirit of the Labyrinth: "Each player can't draw more than one card each turn."
    /// E.g., Narset, Parter of Veils: "Each opponent can't draw more than one card each turn."
    PerTurnDrawLimit {
        who: ProhibitionScope,
        max: u32,
    },
    /// CR 603.2g: "An event that's prevented or replaced won't trigger anything."
    /// Generalizes this rule into a typed prohibition: for a permanent matching
    /// `source_filter`, declare that the listed trigger events (ETB / Dies) never
    /// register, so no triggered ability fires in response to them.
    ///
    /// This is NOT a replacement effect (CR 614) — the event still happens, it simply
    /// does not cause any triggered abilities. Replacement effects that key on the
    /// same event (e.g., ETB tapped) are unaffected. Per CR 603.6d, static "enters with"
    /// / "enters tapped" / "as X enters" effects are also unaffected — they are
    /// static abilities, not triggered.
    ///
    /// `source_filter` matches the **subject of the trigger event** (the entering /
    /// dying permanent) — NOT the trigger-source permanent. A creature entering
    /// suppresses every ETB trigger caused by that entry, including observer triggers
    /// on other permanents (e.g., Soul Warden's "whenever another creature enters").
    /// Reading confirmed by official Torpor Orb rulings.
    ///
    /// - Torpor Orb: `source_filter = creatures, events = [EntersBattlefield]`.
    /// - Hushbringer: `source_filter = creatures, events = [EntersBattlefield, Dies]`.
    ///
    /// `events` is a unique-invariant Vec treated as a set. Parser constructs in the
    /// canonical order `[EntersBattlefield, Dies]`. Promote to a typed set newtype
    /// only if the variant population grows beyond two.
    SuppressTriggers {
        source_filter: TargetFilter,
        /// Optional filter over the permanent whose triggered ability would
        /// fire. `None` retains Torpor Orb's event-wide suppression; `Some`
        /// models Elesh Norn's controller-scoped restriction.
        #[serde(default)]
        trigger_source_filter: Option<TargetFilter>,
        events: Vec<SuppressedTriggerEvent>,
    },

    // -- Tier 1: Keyword/evasion statics with dedicated handlers --
    /// CR 509.1b: This creature can't be blocked.
    CantBeBlocked,
    /// CR 509.1b: This creature can't be blocked except by blockers satisfying `kind`.
    CantBeBlockedExceptBy {
        kind: BlockExceptionKind,
    },
    /// CR 509.1b: This creature can't be blocked by creatures matching filter.
    /// Inverse of CantBeBlockedExceptBy — blockers matching the filter are prohibited.
    CantBeBlockedBy {
        filter: TargetFilter,
    },
    /// CR 509.1b: This creature can't be blocked by more than `max` creatures
    /// (Stalking Tiger, Outland Colossus). A per-creature blocker *maximum* — the
    /// inverse of menace (`CantBeBlockedExceptBy { MinBlockers }`, a minimum) and
    /// distinct from `MaxBlockersEachCombat` (a global per-combat cap). Enforced
    /// in `combat.rs` declare-blockers validation.
    CantBeBlockedByMoreThan {
        max: u32,
    },
    /// CR 509.1b: This creature can't be blocked unless all creatures the
    /// defending player controls block it (Tromokratis). A structural blocking
    /// restriction enforced in `validate_blockers_for_player`: if any creature
    /// is declared as a blocker of this attacker, then EVERY creature the
    /// defending player controls that is able to block it must also be declared
    /// as a blocker. Partial blocks are illegal.
    CantBeBlockedUnlessAllBlock,
    /// CR 301.5 + CR 303.4 + CR 701.3a: Positive attachment restriction — this
    /// Aura/Equipment "can be attached only to" a permanent matching `filter`.
    /// The complement of the negative `Other("CantBeEquipped" | "CantBeEnchanted"
    /// | "CantBeAttached")` host-prohibition family: those live on the *host* and
    /// refuse any attachment, whereas this lives on the *attachment* and whitelists
    /// the legal hosts it may attach to. CR 701.3a folds equip/enchant legality
    /// into one attach gate, so a single typed variant covers both Equipment
    /// (CR 301.5) and Aura (CR 303.4) — the `filter` (a reused `TargetFilter`)
    /// expresses "a creature with power N or greater", "a legendary creature",
    /// "an {type}", etc. Corpus: O-Naginata, Gate Smasher ("a creature with
    /// power/toughness N or greater"), Konda's Banner ("a legendary creature").
    ///
    /// Data-carrying variant (holds `TargetFilter`) — not registry-registered
    /// (see `coverage::is_data_carrying_static`); enforced via the attachment's
    /// active static definitions in `game/effects/attach.rs::attachment_illegality`.
    /// A candidate host that does not match `filter` is an illegal attach/equip
    /// target (CR 301.5b / CR 303.4j: the attachment doesn't move).
    AttachmentRestriction {
        filter: TargetFilter,
    },
    /// CR 702.16: Protection prevents targeting, blocking, damage, and attachment.
    Protection,
    /// CR 702.12: Indestructible — prevents destruction by lethal damage and destroy effects.
    Indestructible,
    /// Permanent cannot be destroyed (distinct from Indestructible).
    CantBeDestroyed,
    /// CR 701.19c: "[Permanent] can't be regenerated [this turn]." This does not
    /// stop regeneration abilities from being activated or shields from being
    /// created; rather, it causes regeneration shields to not be applied the
    /// next time the affected permanent would be destroyed. The per-target
    /// `StaticDefinition::affected` filter carries which permanent is marked;
    /// runtime enforcement bypasses the regen shield in
    /// `replacement.rs::destroy_applier` (CR 701.19). Distinct from
    /// `CantBeDestroyed` (which prevents destruction outright) and the inline
    /// `Effect::Destroy { cant_regenerate }` (the "Destroy X. It can't be
    /// regenerated." one-shot) — this is the standalone, until-end-of-turn form
    /// (Hurr Jackal, Furnace Brood, Lim-Dûl's Cohort).
    CantBeRegenerated,
    /// CR 701.32a + CR 904.9: "Schemes can't be set in motion" (All in Good
    /// Time). A rule-mod marker, not a layer modification; enforcement lives
    /// in `archenemy.rs`'s set-in-motion gate. Always transient (the extra
    /// turn), installed via `Effect::GenericEffect`.
    CantSetSchemeInMotion,
    /// CR 702.34: Flashback — allows casting from graveyard, exiled after resolution.
    FlashBack,
    /// CR 702.18: Shroud — permanent cannot be the target of spells or abilities.
    Shroud,
    /// CR 702.11: Hexproof — affected player/permanent cannot be the target of
    /// spells or abilities an opponent controls. Applied at the player scope
    /// ("You have hexproof.") mirroring `Shroud`; permanent-scope hexproof
    /// grants flow through `ContinuousModification::AddKeyword` instead.
    Hexproof,
    /// CR 702.20: Vigilance — attacking doesn't cause this creature to tap.
    Vigilance,
    /// CR 702.111: Menace — can't be blocked except by two or more creatures.
    Menace,
    /// CR 702.17: Reach — can block creatures with flying.
    Reach,
    /// CR 702.9: Flying — can't be blocked except by creatures with flying or reach.
    Flying,
    /// CR 702.19: Trample — excess combat damage is assigned to the defending player.
    Trample,
    /// CR 702.2: Deathtouch — any amount of damage dealt is lethal.
    Deathtouch,
    /// CR 702.15: Lifelink — damage dealt also causes controller to gain that much life.
    Lifelink,

    // -- Tier 2: Rule-modification statics --
    /// CR 701.26a: "This permanent can't become tapped." Enforced at every place a
    /// permanent would become tapped — both effect-driven taps
    /// (`effects::tap_untap::process_one_tap`) and every cost-driven tap, which all
    /// route through the single authority `restrictions::tap_permanent_for_cost`
    /// ({T} activation costs, convoke, crew, station, saddle, harmonize, tap-N
    /// additional costs, and {T} mana abilities). CR 508.1f is the one exemption:
    /// tapping a creature as it's declared an attacker isn't a cost, so a
    /// can't-become-tapped creature still taps by attacking. Queried via
    /// `restrictions::object_cant_tap`.
    CantTap,
    CantUntap,
    /// CR 509.1c: This creature must be blocked if able. `by == None` ⇒ any
    /// blocker satisfies the requirement (the bare "must be blocked if able"
    /// form — the defending player must assign at least one legal blocker to
    /// it). `by == Some(filter)` ⇒ the requirement is obeyed only by assigning
    /// a blocker matching `filter` (Ace's Baseball Bat: "must be blocked by a
    /// Dalek if able"; Slayer's Cleaver: "…by an Eldrazi…"). Data-carrying
    /// (holds `TargetFilter`) — not registry-keyed (see
    /// `coverage::is_data_carrying_static`); enforced by direct pattern-match in
    /// combat.rs declare-blockers validation. Positive mirror of
    /// `CantBeBlockedBy { filter }`.
    MustBeBlocked {
        by: Option<TargetFilter>,
    },
    /// CR 509.1c: "All creatures able to block this creature do so" (Lure,
    /// Prized Unicorn, Breaker of Armies, …). Unlike [`MustBeBlocked`], this
    /// places a block requirement on *every* creature able to block it: each
    /// such untapped defender must be declared as a blocker of this attacker,
    /// not merely one.
    // CR 509.1c: like MustBeBlocked but forces *every* matching idle able creature to block; blockers None = all creatures (Lure), Some = only matching creatures (Talruum Piper flying, Marble Priest Walls).
    MustBeBlockedByAll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blockers: Option<TargetFilter>,
    },
    /// CR 701.15b: This creature is goaded for as long as the static applies.
    /// The source controller is the goading player for the "attack another
    /// player if able" requirement.
    Goaded,
    /// CR 508.1d + CR 701.15b: This creature attacks each combat if able AND
    /// attacks a player other than the *granting effect's* controller if able —
    /// the two combat requirements CR 701.15b attaches to goad, WITHOUT the
    /// goaded designation.
    ///
    /// CR 701.15a: only a spell or ability that *goads* a creature makes it
    /// goaded, so a card that prints the requirements in full creates no
    /// designation. Official Maximum Carnage ruling (2025-09-19): "Although the
    /// effects of the first chapter ability are the same as the goad keyword
    /// action, that ability doesn't cause any creatures to become goaded.
    /// Effects that refer to 'goaded creatures' won't apply." Kardur,
    /// Doomscourge and Maximum Carnage chapter I are the two printed members.
    ///
    /// The avoided player is `StaticDefinition::source_controller`, snapshotted
    /// at graft time: CR 109.5 fixes "you" in a resolving ability to that
    /// ability's controller. Nullary and registry-registered (mirrors [`Goaded`]);
    /// runtime enforcement lives in `combat.rs`.
    MustAttackAwayFromSource,
    /// CR 506.5 + CR 508.1c + CR 509.1b: Parameterized "alone" combat
    /// restriction.  `action` selects whether it applies to attacking or
    /// blocking; `requirement` selects the polarity:
    /// - `NeedsCompanion` → "can't attack/block alone" (Bonded Construct,
    ///   Mogg Flunkies) — the creature must NOT be the sole attacker/blocker.
    /// - `MustBeSole` → "can only attack alone" (Master of Cruelties) — the
    ///   creature must BE the sole attacker; no companions allowed.
    CombatAlone {
        action: CombatAloneAction,
        requirement: CombatAloneRequirement,
    },
    /// CR 702.122d: This creature can't crew Vehicles.
    CantCrew,
    /// CR 702.26a + CR 101.2: A continuous restriction that prevents the named
    /// permanent from phasing in (The Pandorica: "It can't phase in for as long
    /// as ~ remains tapped"). CR 702.26a makes phasing-in a turn-based action at
    /// the controller's untap step; this restriction is the CR 101.2 "can't"
    /// that overrides it. Consulted by `execute_untap_step_phasing` (the
    /// CR 702.26a TBA) and by `resolve_phase_in` (an explicit "phase in" effect
    /// can't override an active "can't"). Granted as a `SpecificObject` transient
    /// continuous effect carrying the rules-text `ForAsLongAs { SourceIsTapped }`
    /// duration, so it self-expires (CR 611.2b) exactly when the source untaps or
    /// leaves the battlefield (CR 110.5d).
    CantPhaseIn,
    /// CR 702.122a / CR 702.171a / CR 702.184c: This creature contributes to a
    /// crew/saddle/station cost as though its power were modified (Reckoner
    /// Bankbuster: "as though its power were 2 greater") or using its toughness
    /// instead of its power (Giant Ox). `actions` records which keyword actions
    /// the modifier applies to, since a card may name only some of them.
    CrewContribution {
        kind: CrewContributionKind,
        actions: Vec<CrewAction>,
    },
    /// CR 401.5 + CR 701.20e: The grantee may privately look at the top card
    /// of the library belonging to the player named by `library`.
    MayLookAtTopOfLibrary {
        library: ControllerRef,
    },
    /// CR 708.5: Static permission to look at face-down permanents the
    /// controller would otherwise not be allowed to see. The default rule lets
    /// you look only at face-down permanents you control; this static lifts that
    /// for the permanents matched by `StaticDefinition::affected` (resolved from
    /// the static's source controller). Parameterized by scope on the affected
    /// filter — "your opponents control" (Found Footage → `controller: Opponent`)
    /// and "you don't control" (Lumbering Laundry → `Not { controller: You }`)
    /// are the same permission, differing only in the filter. The look-permission
    /// is enforced in `visibility.rs` (face-down identity redaction) and surfaced
    /// to the controller, not via layer 7.
    MayLookAtFaceDown,
    /// CR 116.2b + CR 708.7: Prohibition preventing the permanents matched by
    /// `StaticDefinition::affected` from being turned face up. Turning a
    /// face-down permanent face up is a special action (CR 116.2b) that the
    /// rules allowing it normally permit (CR 708.7); this static blocks it for
    /// the affected permanents. The optional timing window rides on
    /// `StaticDefinition::condition` (Karlov Watchdog: `DuringYourTurn` —
    /// "Permanents your opponents control can't be turned face up during your
    /// turn"). The affected filter is resolved from the static's source
    /// controller, so `controller: Opponent` means the source controller's
    /// opponents' permanents. Enforced in `morph::turn_face_up`.
    CantBeTurnedFaceUp,

    // -- Tier 3: Parser-produced statics --
    /// CR 502.3: You may choose not to untap this permanent during your untap step.
    MayChooseNotToUntap,
    /// CR 305.2: Player may play additional lands on each of their turns.
    /// `count` is the number of extra land drops granted (e.g., 1 for Exploration, 2 for Azusa).
    AdditionalLandDrop {
        count: u8,
    },
    EmblemStatic,
    /// CR 509.1b: Blocker-side restriction — this creature can block only
    /// attackers matching `filter` (Cloud Sprite, Pinnacle Emissary Drone).
    BlockRestriction {
        filter: super::ability::TargetFilter,
    },
    /// CR 402.2: No maximum hand size.
    NoMaximumHandSize,
    /// CR 402.2 + CR 514.1: Maximum hand size modification.
    /// Applied during cleanup to determine the discard threshold.
    MaximumHandSize {
        modification: HandSizeModification,
    },
    MayPlayAdditionalLand,

    /// CR 702: Creatures can't have or gain a specific keyword (Archetype cycle).
    /// Prevents both existing instances and future grants of the keyword.
    CantHaveKeyword {
        keyword: Keyword,
    },

    /// CR 104.3a: This player can't win the game (Platinum Angel effect).
    CantWinTheGame,
    /// CR 104.3b: This player can't lose the game (Platinum Angel effect).
    CantLoseTheGame,
    /// CR 704.5i / CR 704.5j: The affected permanents are exempted from the
    /// selected CR 704.5 state-based action (`RuleModExemptionAction::ZeroLoyalty`
    /// for Sanctum Lurker; `RuleModExemptionAction::LegendRule` for Mirror
    /// Gallery / Sakashima / Hall of Echoes class). Scope rides on
    /// `StaticDefinition::affected`: `None` = global, or a controller/type/
    /// subtype/token/commander filter evaluated per permanent in `sba.rs` via
    /// `check_static_ability` with the candidate as target object; transient
    /// `AddStaticMode` exemptions are matched by exact mode in
    /// `static_abilities::transient_object_rule_effects`.
    ///
    /// CR 704.5a / CR 704.5b: `ZeroLife` (Phyrexian Unlife class) and
    /// `EmptyLibraryDraw` (Mine, Mine, Mine!) exempt the affected players from
    /// that one loss, and `sba.rs` evaluates them per player. Every other way to
    /// lose stays open, unlike `CantLoseTheGame`.
    RuleModExemption {
        action: RuleModExemptionAction,
    },
    /// Speed may increase beyond 4, and 4+ still counts as max speed for that player.
    SpeedCanIncreaseBeyondFour,
    /// CR 118.8 + CR 118.8b: Defiler cycle — "As an additional cost to cast [color]
    /// permanent spells, you may pay [N] life. Those spells cost {C} less to cast."
    /// The life payment is an OPTIONAL additional cost (CR 118.8b), announced per
    /// CR 601.2b, with the conditional mana reduction constrained by CR 118.7b/c/d.
    DefilerCostReduction {
        /// The color of permanent spells this applies to
        color: ManaColor,
        /// Life cost to pay (e.g., 2 for the Defiler cycle)
        life_cost: u32,
        /// Mana cost reduction if life is paid
        mana_reduction: ManaCost,
        /// CR 118.7b/c/d: all five printed Defilers close with "This effect
        /// reduces only the amount of [color] mana you pay", which is carried
        /// here rather than assumed. The parser accepts the template without
        /// that rider too — MTGJSON sometimes splits the Oracle text across
        /// lines — and such a shape correctly keeps the CR 118.7b default.
        #[serde(
            default,
            skip_serializing_if = "CostReductionReach::is_spills_to_generic"
        )]
        reach: CostReductionReach,
    },
    /// CR 614.1b + CR 614.10: "Skip your [step] step" — replacement effect that replaces
    /// the named step with nothing. Parameterized by Phase to cover draw/untap/upkeep.
    SkipStep {
        step: Phase,
    },
    /// CR 609.4b: "You may spend mana as though it were mana of any color" /
    /// "You may spend mana of any type to cast [filtered] spells." Allows the
    /// controller to pay colored mana costs with mana of any color — and, when
    /// `concession` is `AnyTypeOrColor` ("mana of any type", CR 118.14), a
    /// colorless (`{C}`) requirement too.
    ///
    /// `spell_filter` is the leaf parameterization of the spell-class axis (same
    /// CR 609.4b section, so a field, not a sibling variant):
    /// - `spell_filter: None, activation_source_filter: None` — board-wide
    ///   (Chromatic Orrery): the concession applies to every cost the controller
    ///   pays (spell casts, effect payments, activations).
    /// - `Some(filter)` — scoped to spells the controller casts that match the
    ///   filter (Vizier of the Menagerie: "creature spells"). The concession is
    ///   re-derived against the spell object at spend time and never applies to
    ///   non-spell payments. Consulted by
    ///   `casting::player_mana_spend_permission_for_optional_spell`.
    /// - `activation_source_filter: Some(filter)` — scoped to activated abilities
    ///   whose source permanent matches the filter (Agatha's Soul Cauldron /
    ///   Joiner Adept: "to activate abilities of creatures you control"). The
    ///   concession is re-derived against the activating permanent at spend time
    ///   and never applies to spell casts or effect payments. Consulted by
    ///   `static_abilities::player_mana_spend_permission_for_activation_source`.
    ///
    /// `concession` is the printed word after "mana of any": "color" →
    /// `AnyColor` (the default, omitted on the wire), "type" → `AnyTypeOrColor`
    /// (Vizier of the Menagerie).
    SpendManaAsAnyColor {
        /// CR 609.4b: The actual mana type covered by the concession. None covers every type.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_type: Option<crate::types::mana::ManaType>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spell_filter: Option<TargetFilter>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activation_source_filter: Option<TargetFilter>,
        #[serde(
            default,
            skip_serializing_if = "crate::types::ability::ManaSpendPermission::is_any_color"
        )]
        concession: crate::types::ability::ManaSpendPermission,
    },
    /// CR 107.4f: "For each {C} in a cost, you may pay 2 life rather than pay
    /// that mana." Player-scope payment substitution; the indicated color may
    /// be paid as 2 life instead of 1 colored mana, with the same 1-color-or-2-life
    /// shape Phyrexian mana symbols define. Canonical card: K'rrik, Son of
    /// Yawgmoth (color = Black). `ManaColor` parameterization admits future
    /// printings for any other single color without enum proliferation.
    ///
    /// **Scope note**: wired through spell-cast and activated-ability mana payment
    /// via `effective_shard_requirement` promotion and the shared Phyrexian pause
    /// infrastructure (`maybe_pause_for_phyrexian_choice`).
    PayLifeAsColoredMana {
        color: ManaColor,
    },
    /// CR 106.4 + CR 500.5 + CR 703.4q + CR 614.1a: How the affected player's
    /// unspent mana is handled as steps and phases end. `filter` selects which
    /// mana the rule applies to (`None` = every color including colorless;
    /// `Some(color)` = only matching units); `action` is what happens to a
    /// matching unit at the would-be-empty event.
    ///
    /// Unified across the retention family (Upwelling, Electro, Omnath Locus
    /// of Mana, The Last Agni Kai) and the transformation family (Horizon
    /// Stone, Kruphix, Omnath Locus of All, Ozai) per the parameterization
    /// rule — both differ only on what happens at the CR 703.4q event, not on
    /// which event they react to.
    StepEndUnspentMana {
        filter: Option<ManaColor>,
        action: StepEndManaAction,
    },
    /// CR 106.4 + CR 119.3: If an affected player loses unspent mana as a
    /// step or phase ends, that player loses that much life.
    ///
    /// This is a boolean rule modification: multiple active instances do not
    /// multiply the life loss caused by a single mana-loss event.
    UnspentManaLossCausesLifeLoss,
    /// CR 705.3 + CR 109.5: The first set of coins an affected player flips each
    /// turn comes up heads and that player wins those flips, ignoring the coins'
    /// actual results (Edgar, King of Figaro). A set is the coins one instruction
    /// flips at once ("flip five coins"); a flip made before this ability began
    /// to apply still spends the turn's window.
    ///
    /// This is a boolean rule modification, not a CR 614 replacement: multiple
    /// active instances fix the same set once and never order against Krark's
    /// Thumb.
    WinFirstCoinFlipSetEachTurn,
    /// CR 702.3b: Allows creatures with defender to attack despite having the keyword.
    /// "can attack as though it didn't have defender" overrides the defender restriction.
    CanAttackWithDefender,
    /// CR 509.1b + CR 609.4 + CR 702.14c: Globally cancel the landwalk blocking
    /// restriction for the named qualifier. The attacker still has the keyword
    /// (CR 609.4: "as though" is scoped to the stated effect); only its
    /// blocking-restriction consequence is suppressed. Per CR 702.14d, qualifiers
    /// cancel independently: a swampwalk canceller leaves a co-present islandwalk
    /// intact.
    ///
    /// INVARIANT: `qualifier` MUST match `Keyword::Landwalk`'s canonical capitalized
    /// form (e.g. "Swamp", "Island", "Plains", "Mountain", "Forest"). `None` reserved
    /// for a hypothetical "all landwalk" global canceller; no printed card currently
    /// requires this, but the option preserves room for that class.
    ///
    /// Class: the Portal/Legends "creatures with Xwalk can be blocked as though
    /// they didn't have Xwalk" cycle (Ur-Drago and four siblings — one per basic
    /// land subtype). Global rule modification (`affected: None`); enforced inside
    /// `is_landwalk_unblockable` rather than as a layer-6 ability removal.
    IgnoreLandwalkForBlocking {
        qualifier: Option<String>,
    },
    /// CR 602.5a: Bypasses the summoning-sickness gate on a creature's `{T}`/`{Q}`
    /// activated abilities — "You may activate abilities of creatures you control as
    /// though those creatures had haste." This is NOT `AddKeyword(Haste)`: only the
    /// CR 602.5a activation restriction is lifted, combat attacker validation
    /// (CR 508.1a) is untouched. Canonical card: Tyvar, Jubilant Brawler.
    CanActivateAbilitiesAsThoughHaste,
    /// CR 509.1b + CR 609.4 + CR 702.28b: Per-source block permission that lifts
    /// the shadow blocker-side restriction for the affected creature only — it may
    /// block creatures with shadow despite not having shadow itself. Shadow is the
    /// unique evasion keyword (CR 702.28b) with a symmetric "without-shadow can't
    /// block with-shadow" pairing, so this is keyword-specific (mirrors
    /// `CanAttackWithDefender`) rather than a generic keyword-parameterized form,
    /// which would cross keyword CR sections with distinct runtime resolvers.
    ///
    /// Captures both printed phrasings of the same CR 509.1b outcome: "can block
    /// creatures with shadow as though they didn't have shadow" (Heartwood Dryad)
    /// and "can block creatures with shadow as though it had shadow" (Wall of
    /// Diffusion). `affected: SelfRef` (per-source, not the global rule
    /// modification `IgnoreLandwalkForBlocking` uses). Enforced inside the shadow
    /// block-legality seam in `combat.rs`, not as a layer-6 keyword grant.
    CanBlockShadow,
    /// CR 509.1a + CR 609.4: Affected creatures can be declared as blockers while
    /// tapped (Masako the Humorless, Siege Elemental). Lifts only the untapped
    /// requirement for blocking; the creatures stay tapped for every other purpose.
    CanBlockWhileTapped,
    /// CR 510.1a: This creature assigns no combat damage.
    /// Used for creatures like Ornithopter of Paradise and various Walls that can
    /// attack/block but deal 0 combat damage.
    AssignNoCombatDamage,
    /// CR 502.3 + CR 113.6: Continuous static that adds the source controller's
    /// permanents matching `StaticDefinition.affected` to the untap of each
    /// untap step that is not that controller's own (CR 805.4a: on a shared
    /// team turn the step belongs to every member of the active team). Canonical
    /// card: Seedborn Muse ("Untap all permanents you control during each other
    /// player's untap step.").
    ///
    /// CR 102.3: the printed "each opponent's untap step" form (Teferi, Who
    /// Slows the Sunset's emblem) is this mode gated by
    /// `StaticCondition::DuringOpponentsTurn`, so a teammate's untap step is
    /// excluded while "each other player's" keeps it.
    /// Runtime: `turns::untap_permanents` folds these grants into the single
    /// CR 502.3 untap together with the active player's own permanents.
    UntapsDuringEachOtherPlayersUntapStep,
    /// CR 504.1 + CR 113.6: Continuous static that makes its controller draw a
    /// card during each draw step that is not that controller's own.
    /// CR 102.3: the printed "each opponent's draw step" form (Teferi, Who
    /// Slows the Sunset's emblem) is this mode gated by
    /// `StaticCondition::DuringOpponentsTurn`, the same scope axis as
    /// `UntapsDuringEachOtherPlayersUntapStep`.
    /// Runtime: `turns::execute_draw` queues each granted draw after the active
    /// player's (team's) draws, in turn order (CR 121.2c + CR 805.6a).
    DrawsDuringEachOtherPlayersDrawStep,
    /// CR 502.3: "Players can't untap more than `max` `filter` during their
    /// untap steps." A continuous restriction on the untap turn-based action:
    /// while any source with this static is on the battlefield, the active
    /// player may untap at most `max` permanents matching `filter` during their
    /// untap step. CR 502.3 makes the untap a player-determined choice ("the
    /// active player determines which permanents they control will untap"), so
    /// when more than `max` matching permanents are tapped the active player
    /// chooses which `max` untap; the rest stay tapped.
    ///
    /// Built for the class — `filter` carries the permanent type (creature,
    /// artifact, nonbasic land, …) and `max` the cap, covering Smoke /
    /// Stoic Angel (creature), Damping Field / Imi Statue (artifact), and the
    /// Winter Orb / nonbasic-land family in one variant. The restriction is a
    /// global rule modification keyed on the active player, not on the source's
    /// controller — Smoke restricts every player — so the affected-permanent
    /// scope rides inline on `filter` rather than `StaticDefinition::affected`
    /// (mirroring `BlockRestriction` / `CantBeBlockedBy`). Runtime enforcement
    /// is in `turns::execute_untap_with_choices`, which clamps each matching
    /// group to `max`, and `turns::untap_choice_candidates`, which surfaces the
    /// over-cap members for the CR 502.3 player determination.
    MaxUntapPerType {
        filter: TargetFilter,
        max: u32,
    },
    /// CR 614.1c + CR 122.1: Continuous "enters with an additional counter"
    /// replacement static. A permanent matching `StaticDefinition::affected`
    /// (e.g. "Other creatures you control", "Legendary creatures you control",
    /// "Nontoken creatures you control") that would enter the battlefield does
    /// so with `count` additional counters of `counter_type` on it.
    ///
    /// Per CR 614.1c these "enters with …" effects are replacement effects, not
    /// triggered abilities; the affected-permanent scope rides on
    /// `StaticDefinition::affected` (the controller-scoped "you control" plus any
    /// Other/Legendary/Nontoken qualifier), exactly like the anthem statics.
    /// Runtime integration lives in the battlefield-entry counter hook in
    /// `effects/change_zone.rs`, which scans active statics whose `affected`
    /// filter matches the entering object and folds `count` `counter_type`
    /// counters into the entry's counter list.
    ///
    /// Class members (fixed-count form): Kalain, Reclusive Painter; Bard Class;
    /// Gorma the Gullet; Master Chef. The dynamically *scaled* distributive form
    /// (Gev, Scaled Scorch — "enter with … counter on them for each opponent who
    /// lost life this turn") is NOT modeled here (this mode carries a fixed
    /// `count`); it routes instead to the dynamic-capable
    /// `ReplacementEvent::ChangeZone` + `Effect::PutCounter { count: QuantityExpr }`
    /// path via the enters-with-counter replacement parser.
    EntersWithAdditionalCounters {
        counter_type: super::counter::CounterType,
        count: u32,
    },
    /// CR 122.1d + CR 101.2: Counters of the specified type cannot be removed
    /// from permanents matching the `StaticDefinition::affected` filter. The
    /// runtime gate lives in `turns.rs` (untap-step stun-counter removal) and
    /// generalizes to any `CounterType` axis (Fear of Sleep Paralysis = Stun). Runtime
    /// enforcement prevents the counter from being removed during the untap step;
    /// the creature stays tapped.
    CountersCantBeRemoved {
        counter_type: super::counter::CounterType,
    },
    /// Odyssey Burst-cycle graveyard name-aliasing (no general CR governs this
    /// templating; name-matching semantics per CR 201.2a). While this card is in
    /// a graveyard, effects that count "cards named X" treat it as having the
    /// given name.
    CountsAsNamed {
        name: String,
    },
    /// Fallback for unrecognized static mode strings.
    Other(String),
}

/// Fieldless discriminant mirror of [`StaticMode`], used for O(1) discriminant-only
/// existence queries (see [`StaticModePresence`]) without touching each variant's payload.
///
/// No-wildcard contract: every [`StaticMode`] variant MUST have a matching arm here and in
/// [`StaticMode::kind`]. The exhaustive, wildcard-free match in `kind()` is the compile-time
/// gate — adding a `StaticMode` variant without a `StaticModeKind` arm fails to compile.
/// Precedent: `KeywordKind` / `Keyword::kind` (types/keywords.rs) — a hand-authored fieldless
/// mirror plus a manual match is the established idiom here (not `strum::EnumDiscriminants`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::EnumCount)]
pub enum StaticModeKind {
    Continuous,
    DamageNotRemovedDuringCleanup,
    DamagePreventionDisabled,
    LethalDamageDeterminedByPower,
    DamageAsThoughSourceHad,
    CantAttack,
    CantBlock,
    CantAttackOrBlock,
    CantBecomeSuspected,
    CantBeAttacked,
    MaxAttackersEachCombat,
    MaxBlockersEachCombat,
    CantBeTargeted,
    CantBeCast,
    CantBeActivated,
    CantSearchLibrary,
    RestrictLibrarySearchToTop,
    ControlPlayersDuringOwnLibrarySearch,
    CantCauseSacrificeOrExile,
    CantCauseForcedAction,
    CastWithFlash,
    GrantsExtraVote,
    GrantsExtraVillainousChoice,
    CastWithKeyword,
    CastWithAlternativeCost,
    AlternativeKeywordCost,
    ModifyCost,
    ImposeAdditionalCost,
    ReduceAbilityCost,
    ReduceActionCost,
    ModifyActivationLimit,
    ActivateAsInstant,
    CantPayCost,
    CantSacrifice,
    CantGainLife,
    CantLoseLife,
    PlayerProtection,
    MustAttack,
    MustAttackDefender,
    MustBlock,
    MustBlockAttacker,
    CantDraw,
    DrawFromBottom,
    DoubleTriggers,
    IgnoreHexproof,
    ExtraBlockers,
    RevealTopOfLibrary,
    RevealHand,
    GraveyardCastPermission,
    TopOfLibraryCastPermission,
    TopOfLibraryHasPlot,
    TopOfLibraryPlotPermission,
    CastFromHandFree,
    ExileCastPermission,
    LinkedCollectionCounterPlayPermission,
    CountersPersistAcrossZones,
    CantBeCountered,
    CantBeCopied,
    CantEnterBattlefieldFrom,
    CantCastFrom,
    CantCastDuring,
    CantActivateDuring,
    PerTurnCastLimit,
    PerTurnDrawLimit,
    SuppressTriggers,
    CantBeBlocked,
    CantBeBlockedExceptBy,
    CantBeBlockedBy,
    CantBeBlockedByMoreThan,
    CantBeBlockedUnlessAllBlock,
    AttachmentRestriction,
    Protection,
    Indestructible,
    CantBeDestroyed,
    CantBeRegenerated,
    CantSetSchemeInMotion,
    FlashBack,
    Shroud,
    Hexproof,
    Vigilance,
    Menace,
    Reach,
    Flying,
    Trample,
    Deathtouch,
    Lifelink,
    CantTap,
    CantUntap,
    MustBeBlocked,
    MustBeBlockedByAll,
    Goaded,
    MustAttackAwayFromSource,
    CombatAlone,
    CantCrew,
    CantPhaseIn,
    CrewContribution,
    MayLookAtTopOfLibrary,
    MayLookAtFaceDown,
    CantBeTurnedFaceUp,
    MayChooseNotToUntap,
    AdditionalLandDrop,
    EmblemStatic,
    BlockRestriction,
    NoMaximumHandSize,
    MaximumHandSize,
    MayPlayAdditionalLand,
    CantHaveKeyword,
    CantWinTheGame,
    CantLoseTheGame,
    RuleModExemption,
    SpeedCanIncreaseBeyondFour,
    DefilerCostReduction,
    SkipStep,
    SpendManaAsAnyColor,
    PayLifeAsColoredMana,
    StepEndUnspentMana,
    UnspentManaLossCausesLifeLoss,
    WinFirstCoinFlipSetEachTurn,
    CanAttackWithDefender,
    AttackOnlyNeighbor,
    IgnoreLandwalkForBlocking,
    CanActivateAbilitiesAsThoughHaste,
    CanBlockShadow,
    CanBlockWhileTapped,
    AssignNoCombatDamage,
    UntapsDuringEachOtherPlayersUntapStep,
    DrawsDuringEachOtherPlayersDrawStep,
    MaxUntapPerType,
    EntersWithAdditionalCounters,
    CountersCantBeRemoved,
    CountsAsNamed,
    Other,
}

/// CR 508.1c + CR 702.3b: which DIRECTION an attack-legality static defers when
/// its gate names a defending player that no creature-level query can supply.
///
/// Not a bool: the two arms are two different rules that happen to defer in
/// opposite directions, and the deferred verdict for each is the one that leaves
/// the creature OFFERED so the per-pairing authority
/// (`combat::attacker_can_attack_target`) can decide.
///
/// CR 508.1c checks restrictions against the
/// DECLARATION, so an unanchored restriction is not yet disobeyed.
/// CR 702.3b is excepted by a permission, so an unanchored permission is
/// not yet spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefendingPlayerAnchorPolarity {
    /// CR 508.1c: "can't attack" — a restriction. Deferred verdict: the static
    /// does NOT apply at creature level (the creature is not prohibited yet).
    Prohibition,
    /// CR 702.3b: "can attack ... as though it didn't have defender" — a
    /// permission. Deferred verdict: the static DOES apply at creature level
    /// (the creature is offered, and each pairing is judged on its own).
    Permission,
}

impl StaticMode {
    /// Maps this [`StaticMode`] to its fieldless [`StaticModeKind`] discriminant.
    ///
    /// Wildcard-free exhaustive match — see the no-wildcard contract on [`StaticModeKind`].
    pub fn kind(&self) -> StaticModeKind {
        match self {
            StaticMode::Continuous => StaticModeKind::Continuous,
            StaticMode::DamagePreventionDisabled { combat_scope: _ } => {
                StaticModeKind::DamagePreventionDisabled
            }
            StaticMode::DamageNotRemovedDuringCleanup => {
                StaticModeKind::DamageNotRemovedDuringCleanup
            }
            StaticMode::LethalDamageDeterminedByPower => {
                StaticModeKind::LethalDamageDeterminedByPower
            }
            StaticMode::DamageAsThoughSourceHad { .. } => StaticModeKind::DamageAsThoughSourceHad,
            StaticMode::CantAttack => StaticModeKind::CantAttack,
            StaticMode::CantBlock => StaticModeKind::CantBlock,
            StaticMode::CantAttackOrBlock => StaticModeKind::CantAttackOrBlock,
            StaticMode::CantBecomeSuspected => StaticModeKind::CantBecomeSuspected,
            StaticMode::CantBeAttacked => StaticModeKind::CantBeAttacked,
            StaticMode::MaxAttackersEachCombat { .. } => StaticModeKind::MaxAttackersEachCombat,
            StaticMode::MaxBlockersEachCombat { .. } => StaticModeKind::MaxBlockersEachCombat,
            StaticMode::CantBeTargeted { .. } => StaticModeKind::CantBeTargeted,
            StaticMode::CantBeCast { .. } => StaticModeKind::CantBeCast,
            StaticMode::CantBeActivated { .. } => StaticModeKind::CantBeActivated,
            StaticMode::CantSearchLibrary { .. } => StaticModeKind::CantSearchLibrary,
            StaticMode::RestrictLibrarySearchToTop { .. } => {
                StaticModeKind::RestrictLibrarySearchToTop
            }
            StaticMode::ControlPlayersDuringOwnLibrarySearch { .. } => {
                StaticModeKind::ControlPlayersDuringOwnLibrarySearch
            }
            StaticMode::CantCauseSacrificeOrExile { .. } => {
                StaticModeKind::CantCauseSacrificeOrExile
            }
            StaticMode::CantCauseForcedAction { .. } => StaticModeKind::CantCauseForcedAction,
            StaticMode::CastWithFlash => StaticModeKind::CastWithFlash,
            StaticMode::GrantsExtraVote => StaticModeKind::GrantsExtraVote,
            StaticMode::GrantsExtraVillainousChoice => StaticModeKind::GrantsExtraVillainousChoice,
            StaticMode::CastWithKeyword { .. } => StaticModeKind::CastWithKeyword,
            StaticMode::CastWithAlternativeCost { .. } => StaticModeKind::CastWithAlternativeCost,
            StaticMode::AlternativeKeywordCost { .. } => StaticModeKind::AlternativeKeywordCost,
            StaticMode::ModifyCost { .. } => StaticModeKind::ModifyCost,
            StaticMode::ImposeAdditionalCost { .. } => StaticModeKind::ImposeAdditionalCost,
            StaticMode::ReduceAbilityCost { .. } => StaticModeKind::ReduceAbilityCost,
            StaticMode::ReduceActionCost { .. } => StaticModeKind::ReduceActionCost,
            StaticMode::ModifyActivationLimit { .. } => StaticModeKind::ModifyActivationLimit,
            StaticMode::ActivateAsInstant { .. } => StaticModeKind::ActivateAsInstant,
            StaticMode::CantPayCost { .. } => StaticModeKind::CantPayCost,
            StaticMode::CantSacrifice { .. } => StaticModeKind::CantSacrifice,
            StaticMode::CantGainLife => StaticModeKind::CantGainLife,
            StaticMode::CantLoseLife => StaticModeKind::CantLoseLife,
            StaticMode::PlayerProtection(..) => StaticModeKind::PlayerProtection,
            StaticMode::MustAttack => StaticModeKind::MustAttack,
            StaticMode::MustAttackDefender { .. } => StaticModeKind::MustAttackDefender,
            StaticMode::MustBlock => StaticModeKind::MustBlock,
            StaticMode::MustBlockAttacker { .. } => StaticModeKind::MustBlockAttacker,
            StaticMode::CantDraw { .. } => StaticModeKind::CantDraw,
            StaticMode::DrawFromBottom { .. } => StaticModeKind::DrawFromBottom,
            StaticMode::DoubleTriggers { .. } => StaticModeKind::DoubleTriggers,
            StaticMode::IgnoreHexproof => StaticModeKind::IgnoreHexproof,
            StaticMode::ExtraBlockers { .. } => StaticModeKind::ExtraBlockers,
            StaticMode::RevealTopOfLibrary { .. } => StaticModeKind::RevealTopOfLibrary,
            StaticMode::RevealHand { .. } => StaticModeKind::RevealHand,
            StaticMode::GraveyardCastPermission { .. } => StaticModeKind::GraveyardCastPermission,
            StaticMode::TopOfLibraryCastPermission { .. } => {
                StaticModeKind::TopOfLibraryCastPermission
            }
            StaticMode::TopOfLibraryHasPlot => StaticModeKind::TopOfLibraryHasPlot,
            StaticMode::TopOfLibraryPlotPermission => StaticModeKind::TopOfLibraryPlotPermission,
            StaticMode::CastFromHandFree { .. } => StaticModeKind::CastFromHandFree,
            StaticMode::ExileCastPermission { .. } => StaticModeKind::ExileCastPermission,
            StaticMode::LinkedCollectionCounterPlayPermission => {
                StaticModeKind::LinkedCollectionCounterPlayPermission
            }
            StaticMode::CountersPersistAcrossZones { .. } => {
                StaticModeKind::CountersPersistAcrossZones
            }
            StaticMode::CantBeCountered => StaticModeKind::CantBeCountered,
            StaticMode::CantBeCopied => StaticModeKind::CantBeCopied,
            StaticMode::CantEnterBattlefieldFrom => StaticModeKind::CantEnterBattlefieldFrom,
            StaticMode::CantCastFrom { .. } => StaticModeKind::CantCastFrom,
            StaticMode::CantCastDuring { .. } => StaticModeKind::CantCastDuring,
            StaticMode::CantActivateDuring { .. } => StaticModeKind::CantActivateDuring,
            StaticMode::PerTurnCastLimit { .. } => StaticModeKind::PerTurnCastLimit,
            StaticMode::PerTurnDrawLimit { .. } => StaticModeKind::PerTurnDrawLimit,
            StaticMode::SuppressTriggers { .. } => StaticModeKind::SuppressTriggers,
            StaticMode::CantBeBlocked => StaticModeKind::CantBeBlocked,
            StaticMode::CantBeBlockedExceptBy { .. } => StaticModeKind::CantBeBlockedExceptBy,
            StaticMode::CantBeBlockedBy { .. } => StaticModeKind::CantBeBlockedBy,
            StaticMode::CantBeBlockedByMoreThan { .. } => StaticModeKind::CantBeBlockedByMoreThan,
            StaticMode::CantBeBlockedUnlessAllBlock => StaticModeKind::CantBeBlockedUnlessAllBlock,
            StaticMode::AttachmentRestriction { .. } => StaticModeKind::AttachmentRestriction,
            StaticMode::Protection => StaticModeKind::Protection,
            StaticMode::Indestructible => StaticModeKind::Indestructible,
            StaticMode::CantBeDestroyed => StaticModeKind::CantBeDestroyed,
            StaticMode::CantBeRegenerated => StaticModeKind::CantBeRegenerated,
            StaticMode::CantSetSchemeInMotion => StaticModeKind::CantSetSchemeInMotion,
            StaticMode::FlashBack => StaticModeKind::FlashBack,
            StaticMode::Shroud => StaticModeKind::Shroud,
            StaticMode::Hexproof => StaticModeKind::Hexproof,
            StaticMode::Vigilance => StaticModeKind::Vigilance,
            StaticMode::Menace => StaticModeKind::Menace,
            StaticMode::Reach => StaticModeKind::Reach,
            StaticMode::Flying => StaticModeKind::Flying,
            StaticMode::Trample => StaticModeKind::Trample,
            StaticMode::Deathtouch => StaticModeKind::Deathtouch,
            StaticMode::Lifelink => StaticModeKind::Lifelink,
            StaticMode::CantTap => StaticModeKind::CantTap,
            StaticMode::CantUntap => StaticModeKind::CantUntap,
            StaticMode::MustBeBlocked { .. } => StaticModeKind::MustBeBlocked,
            StaticMode::MustBeBlockedByAll { .. } => StaticModeKind::MustBeBlockedByAll,
            StaticMode::Goaded => StaticModeKind::Goaded,
            StaticMode::MustAttackAwayFromSource => StaticModeKind::MustAttackAwayFromSource,
            StaticMode::CombatAlone { .. } => StaticModeKind::CombatAlone,
            StaticMode::CantCrew => StaticModeKind::CantCrew,
            StaticMode::CantPhaseIn => StaticModeKind::CantPhaseIn,
            StaticMode::CrewContribution { .. } => StaticModeKind::CrewContribution,
            StaticMode::MayLookAtTopOfLibrary { .. } => StaticModeKind::MayLookAtTopOfLibrary,
            StaticMode::MayLookAtFaceDown => StaticModeKind::MayLookAtFaceDown,
            StaticMode::CantBeTurnedFaceUp => StaticModeKind::CantBeTurnedFaceUp,
            StaticMode::MayChooseNotToUntap => StaticModeKind::MayChooseNotToUntap,
            StaticMode::AdditionalLandDrop { .. } => StaticModeKind::AdditionalLandDrop,
            StaticMode::EmblemStatic => StaticModeKind::EmblemStatic,
            StaticMode::BlockRestriction { .. } => StaticModeKind::BlockRestriction,
            StaticMode::NoMaximumHandSize => StaticModeKind::NoMaximumHandSize,
            StaticMode::MaximumHandSize { .. } => StaticModeKind::MaximumHandSize,
            StaticMode::MayPlayAdditionalLand => StaticModeKind::MayPlayAdditionalLand,
            StaticMode::CantHaveKeyword { .. } => StaticModeKind::CantHaveKeyword,
            StaticMode::CantWinTheGame => StaticModeKind::CantWinTheGame,
            StaticMode::CantLoseTheGame => StaticModeKind::CantLoseTheGame,
            StaticMode::RuleModExemption { .. } => StaticModeKind::RuleModExemption,
            StaticMode::SpeedCanIncreaseBeyondFour => StaticModeKind::SpeedCanIncreaseBeyondFour,
            StaticMode::DefilerCostReduction { .. } => StaticModeKind::DefilerCostReduction,
            StaticMode::SkipStep { .. } => StaticModeKind::SkipStep,
            StaticMode::SpendManaAsAnyColor { .. } => StaticModeKind::SpendManaAsAnyColor,
            StaticMode::PayLifeAsColoredMana { .. } => StaticModeKind::PayLifeAsColoredMana,
            StaticMode::StepEndUnspentMana { .. } => StaticModeKind::StepEndUnspentMana,
            StaticMode::UnspentManaLossCausesLifeLoss => {
                StaticModeKind::UnspentManaLossCausesLifeLoss
            }
            StaticMode::WinFirstCoinFlipSetEachTurn => StaticModeKind::WinFirstCoinFlipSetEachTurn,
            StaticMode::CanAttackWithDefender => StaticModeKind::CanAttackWithDefender,
            StaticMode::AttackOnlyNeighbor => StaticModeKind::AttackOnlyNeighbor,
            StaticMode::IgnoreLandwalkForBlocking { .. } => {
                StaticModeKind::IgnoreLandwalkForBlocking
            }
            StaticMode::CanActivateAbilitiesAsThoughHaste => {
                StaticModeKind::CanActivateAbilitiesAsThoughHaste
            }
            StaticMode::CanBlockShadow => StaticModeKind::CanBlockShadow,
            StaticMode::CanBlockWhileTapped => StaticModeKind::CanBlockWhileTapped,
            StaticMode::AssignNoCombatDamage => StaticModeKind::AssignNoCombatDamage,
            StaticMode::UntapsDuringEachOtherPlayersUntapStep => {
                StaticModeKind::UntapsDuringEachOtherPlayersUntapStep
            }
            StaticMode::DrawsDuringEachOtherPlayersDrawStep => {
                StaticModeKind::DrawsDuringEachOtherPlayersDrawStep
            }
            StaticMode::MaxUntapPerType { .. } => StaticModeKind::MaxUntapPerType,
            StaticMode::EntersWithAdditionalCounters { .. } => {
                StaticModeKind::EntersWithAdditionalCounters
            }
            StaticMode::CountersCantBeRemoved { .. } => StaticModeKind::CountersCantBeRemoved,
            StaticMode::CountsAsNamed { .. } => StaticModeKind::CountsAsNamed,
            StaticMode::Other(..) => StaticModeKind::Other,
        }
    }

    /// CR 508.1c + CR 702.3b: this mode's anchored-deferral polarity, or `None`
    /// when the mode has no defending-player-anchored semantics at all.
    ///
    /// EXHAUSTIVE and wildcard-free, mirroring [`StaticMode::as_keyword`] in this
    /// file: a future combat-legality mode is a COMPILE ERROR here and must be
    /// classified deliberately. `None` is the FAIL-CLOSED default — an unclassified
    /// mode never defers and behaves exactly as it does today — and it is a LISTED
    /// default, not a `_` wildcard, so the default can never be reached by accident.
    ///
    /// EVERY ARM ALTERNATIVE NAMES A `StaticMode` VARIANT EXPLICITLY. That is the
    /// durable property, and it is asserted structurally by
    /// `defending_player_anchor_polarity_names_every_arm` in `tests/integration/types_statics.rs`: no
    /// `_`, and no bare-binding catch-all (`other => None`) either. Sub-patterns
    /// INSIDE a variant (`StaticMode::Other(_)`, `StaticMode::Foo { .. }`) are
    /// deliberately fine — they name the variant.
    pub fn defending_player_anchor_polarity(&self) -> Option<DefendingPlayerAnchorPolarity> {
        match self {
            StaticMode::CantAttack | StaticMode::CantAttackOrBlock => {
                Some(DefendingPlayerAnchorPolarity::Prohibition)
            }
            StaticMode::CanAttackWithDefender => Some(DefendingPlayerAnchorPolarity::Permission),
            StaticMode::Indestructible
            | StaticMode::Shroud
            | StaticMode::Hexproof
            | StaticMode::Flying
            | StaticMode::Vigilance
            | StaticMode::Menace
            | StaticMode::Reach
            | StaticMode::Trample
            | StaticMode::Deathtouch
            | StaticMode::Lifelink
            | StaticMode::Continuous
            | StaticMode::CantBlock
            | StaticMode::AttackOnlyNeighbor
            | StaticMode::CantBecomeSuspected
            | StaticMode::CantBeAttacked
            | StaticMode::MaxAttackersEachCombat { .. }
            | StaticMode::MaxBlockersEachCombat { .. }
            | StaticMode::CantBeTargeted { .. }
            | StaticMode::CantBeCast { .. }
            | StaticMode::CantBeActivated { .. }
            | StaticMode::CantSearchLibrary { .. }
            | StaticMode::RestrictLibrarySearchToTop { .. }
            | StaticMode::ControlPlayersDuringOwnLibrarySearch { .. }
            | StaticMode::CantCauseSacrificeOrExile { .. }
            | StaticMode::CantCauseForcedAction { .. }
            | StaticMode::CastWithFlash
            | StaticMode::GrantsExtraVote
            | StaticMode::GrantsExtraVillainousChoice
            | StaticMode::CastWithKeyword { .. }
            | StaticMode::CastWithAlternativeCost { .. }
            | StaticMode::AlternativeKeywordCost { .. }
            | StaticMode::ModifyCost { .. }
            | StaticMode::ImposeAdditionalCost { .. }
            | StaticMode::ReduceAbilityCost { .. }
            | StaticMode::ReduceActionCost { .. }
            | StaticMode::ModifyActivationLimit { .. }
            | StaticMode::ActivateAsInstant { .. }
            | StaticMode::CantPayCost { .. }
            | StaticMode::CantSacrifice { .. }
            | StaticMode::CantGainLife
            | StaticMode::CantLoseLife
            | StaticMode::PlayerProtection(_)
            | StaticMode::MustAttack
            | StaticMode::MustAttackDefender { .. }
            | StaticMode::MustBlock
            | StaticMode::MustBlockAttacker { .. }
            | StaticMode::CantDraw { .. }
            | StaticMode::DrawFromBottom { .. }
            | StaticMode::DoubleTriggers { .. }
            | StaticMode::IgnoreHexproof
            | StaticMode::ExtraBlockers { .. }
            | StaticMode::RevealTopOfLibrary { .. }
            | StaticMode::RevealHand { .. }
            | StaticMode::GraveyardCastPermission { .. }
            | StaticMode::TopOfLibraryCastPermission { .. }
            | StaticMode::TopOfLibraryHasPlot
            | StaticMode::TopOfLibraryPlotPermission
            | StaticMode::CastFromHandFree { .. }
            | StaticMode::ExileCastPermission { .. }
            | StaticMode::CountersPersistAcrossZones { .. }
            | StaticMode::CantBeCountered
            | StaticMode::CantBeCopied
            | StaticMode::CantEnterBattlefieldFrom
            | StaticMode::CantCastFrom { .. }
            | StaticMode::CantCastDuring { .. }
            | StaticMode::CantActivateDuring { .. }
            | StaticMode::PerTurnCastLimit { .. }
            | StaticMode::PerTurnDrawLimit { .. }
            | StaticMode::SuppressTriggers { .. }
            | StaticMode::CantBeBlocked
            | StaticMode::CantBeBlockedExceptBy { .. }
            | StaticMode::CantBeBlockedBy { .. }
            | StaticMode::CantBeBlockedByMoreThan { .. }
            | StaticMode::CantBeBlockedUnlessAllBlock
            | StaticMode::AttachmentRestriction { .. }
            | StaticMode::Protection
            | StaticMode::CantBeDestroyed
            | StaticMode::CantBeRegenerated
            | StaticMode::FlashBack
            | StaticMode::CantTap
            | StaticMode::CantUntap
            | StaticMode::MustBeBlocked { .. }
            | StaticMode::MustBeBlockedByAll { .. }
            | StaticMode::Goaded
            | StaticMode::MustAttackAwayFromSource
            | StaticMode::CombatAlone { .. }
            | StaticMode::CantCrew
            | StaticMode::CantPhaseIn
            | StaticMode::CrewContribution { .. }
            | StaticMode::MayLookAtTopOfLibrary { .. }
            | StaticMode::MayLookAtFaceDown
            | StaticMode::CantBeTurnedFaceUp
            | StaticMode::MayChooseNotToUntap
            | StaticMode::AdditionalLandDrop { .. }
            | StaticMode::EmblemStatic
            | StaticMode::BlockRestriction { .. }
            | StaticMode::NoMaximumHandSize
            | StaticMode::MaximumHandSize { .. }
            | StaticMode::MayPlayAdditionalLand
            | StaticMode::CantHaveKeyword { .. }
            | StaticMode::CantWinTheGame
            | StaticMode::CantLoseTheGame
            | StaticMode::RuleModExemption { .. }
            | StaticMode::SpeedCanIncreaseBeyondFour
            | StaticMode::DefilerCostReduction { .. }
            | StaticMode::SkipStep { .. }
            | StaticMode::SpendManaAsAnyColor { .. }
            | StaticMode::PayLifeAsColoredMana { .. }
            | StaticMode::StepEndUnspentMana { .. }
            | StaticMode::UnspentManaLossCausesLifeLoss
            | StaticMode::WinFirstCoinFlipSetEachTurn
            | StaticMode::IgnoreLandwalkForBlocking { .. }
            | StaticMode::CanActivateAbilitiesAsThoughHaste
            | StaticMode::CanBlockShadow
            | StaticMode::CanBlockWhileTapped
            | StaticMode::AssignNoCombatDamage
            | StaticMode::UntapsDuringEachOtherPlayersUntapStep
            | StaticMode::DrawsDuringEachOtherPlayersDrawStep
            | StaticMode::MaxUntapPerType { .. }
            | StaticMode::EntersWithAdditionalCounters { .. }
            | StaticMode::CountersCantBeRemoved { .. }
            | StaticMode::CountsAsNamed { .. }
            | StaticMode::LinkedCollectionCounterPlayPermission
            | StaticMode::DamagePreventionDisabled { combat_scope: _ }
            | StaticMode::DamageNotRemovedDuringCleanup
            | StaticMode::LethalDamageDeterminedByPower
            | StaticMode::DamageAsThoughSourceHad { .. }
            | StaticMode::CantSetSchemeInMotion
            | StaticMode::Other(_) => None,
        }
    }
}

/// O(1) presence index over [`StaticModeKind`] discriminants, populated as a byproduct of the
/// layers pipeline. Answers "does any functioning static of kind K exist?" without an
/// O(battlefield) scan. Backed by a fixed-size `bool` array indexed by `kind as usize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaticModePresence {
    kinds: [bool; StaticModeKind::COUNT],
    damage_keywords: [bool; DamageResultKeyword::COUNT],
}

impl StaticModePresence {
    /// All-false. Only used inside the layers-pipeline refresh fold, which rebuilds the index
    /// wholesale from the same iterator its consumers would scan.
    pub fn empty() -> Self {
        Self {
            kinds: [false; StaticModeKind::COUNT],
            damage_keywords: [false; DamageResultKeyword::COUNT],
        }
    }

    /// All-true conservative default. Used before the first layers flush makes the index
    /// precise (e.g. immediately after `GameState::new` or deserialize). Every consumer falls
    /// through to its exact per-object check when a kind reports present, so a false positive
    /// costs at most one redundant scan; a false negative would be a correctness bug and is
    /// impossible in the all-true state.
    pub fn all_present() -> Self {
        Self {
            kinds: [true; StaticModeKind::COUNT],
            damage_keywords: [true; DamageResultKeyword::COUNT],
        }
    }

    /// Record both the mode and the keyword that can affect damage results.
    pub fn insert_mode(&mut self, mode: &StaticMode) {
        self.insert(mode.kind());
        if let StaticMode::DamageAsThoughSourceHad { keyword } = mode {
            self.damage_keywords[*keyword as usize] = true;
        }
    }

    pub fn contains_damage_keyword(&self, keyword: DamageResultKeyword) -> bool {
        self.damage_keywords[keyword as usize]
    }

    /// Marks `kind` as present.
    pub fn insert(&mut self, kind: StaticModeKind) {
        self.kinds[kind as usize] = true;
    }

    /// Returns whether any functioning static of `kind` is currently indexed as present.
    pub fn contains(&self, kind: StaticModeKind) -> bool {
        self.kinds[kind as usize]
    }
}

/// Manual Hash impl because `ModifyCost` contains `TargetFilter` and `QuantityRef`
/// which don't implement `Hash`. Most data-carrying variants hash only the
/// discriminant (+ simple fields where present); those are never used as
/// HashMap keys and are handled by `is_data_carrying_static` in coverage.rs.
/// Keyed data-carrying variants such as `RuleModExemption { action }` are used
/// as static-registry keys and also hash their key fields (`action`), so
/// distinct actions hash distinctly.
impl Hash for StaticMode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            StaticMode::DamageAsThoughSourceHad { keyword } => keyword.hash(state),
            StaticMode::DamagePreventionDisabled { combat_scope } => combat_scope.hash(state),
            StaticMode::ReduceAbilityCost {
                mode,
                keyword,
                amount,
                minimum_mana,
                ..
            } => {
                mode.hash(state);
                keyword.hash(state);
                amount.hash(state);
                minimum_mana.hash(state);
            }
            StaticMode::ModifyActivationLimit { keyword, new_limit } => {
                keyword.hash(state);
                new_limit.hash(state);
            }
            StaticMode::ActivateAsInstant {
                cost_category,
                keyword,
            } => {
                cost_category.hash(state);
                keyword.hash(state);
            }
            StaticMode::CrewContribution { kind, actions } => {
                kind.hash(state);
                actions.hash(state);
            }
            StaticMode::ExtraBlockers { count } => count.hash(state),
            StaticMode::MustBlockAttacker { attacker } => attacker.hash(state),
            // CR 508.1d: `RequiredDefender::Matching` wraps a non-Hash
            // `PlayerFilter`; hash the discriminant for every arm and the
            // concrete id only for the hashable ones (precedent: the non-Hash
            // TargetFilter arms below). Equal values still hash equal.
            StaticMode::MustAttackDefender { defender } => {
                std::mem::discriminant(defender).hash(state);
                match defender {
                    RequiredDefender::Fixed { player } => player.hash(state),
                    // CR 400.7: the incarnation pin is fully hashable, so a
                    // permanent defender contributes its exact identity.
                    RequiredDefender::Permanent { permanent } => permanent.hash(state),
                    RequiredDefender::Matching { .. } => {}
                }
            }
            StaticMode::MaxAttackersEachCombat { max, defender } => {
                max.hash(state);
                defender.hash(state);
            }
            StaticMode::MaxBlockersEachCombat { max } => max.hash(state),
            // CR 502.3: filter is a non-Hash TargetFilter; hash the enum
            // discriminant alongside the cap so creature/artifact/land caps
            // with the same max don't collide.
            StaticMode::MaxUntapPerType { filter, max } => {
                std::mem::discriminant(filter).hash(state);
                max.hash(state);
            }
            StaticMode::RevealTopOfLibrary { all_players } => all_players.hash(state),
            StaticMode::RevealHand { who } => who.hash(state),
            StaticMode::CantBeBlockedExceptBy { kind } => match kind {
                // TargetFilter does not implement Hash; discriminant only.
                BlockExceptionKind::Quality(_) => {}
                BlockExceptionKind::MinBlockers { min } => min.hash(state),
            },
            StaticMode::CantBeBlockedBy { .. } => {} // TargetFilter does not implement Hash; discriminant only
            StaticMode::MustBeBlocked { .. } => {} // optional TargetFilter does not implement Hash; discriminant only
            StaticMode::CantBeTargeted { .. } => {} // optional TargetFilter does not implement Hash; discriminant only
            StaticMode::MustBeBlockedByAll { .. } => {} // optional TargetFilter does not implement Hash; discriminant only
            StaticMode::BlockRestriction { .. } => {} // TargetFilter does not implement Hash; discriminant only
            StaticMode::AttachmentRestriction { .. } => {} // TargetFilter does not implement Hash; discriminant only
            StaticMode::CantBeBlockedByMoreThan { max } => max.hash(state),
            StaticMode::AdditionalLandDrop { count } => count.hash(state),
            StaticMode::StepEndUnspentMana { filter, action } => {
                filter.hash(state);
                action.hash(state);
            }
            StaticMode::UnspentManaLossCausesLifeLoss => {}
            StaticMode::WinFirstCoinFlipSetEachTurn => {}
            StaticMode::IgnoreLandwalkForBlocking { qualifier } => qualifier.hash(state),
            StaticMode::Other(s) => s.hash(state),
            StaticMode::GraveyardCastPermission {
                frequency,
                play_mode,
                graveyard_destination_replacement,
                extra_cost,
                required_cast_keyword,
                pool,
                cast_limit,
                mana_spend_permission,
                // `CounterType` derives Hash but is collision-safe to skip: the
                // enters-with rider never distinguishes two otherwise-equal
                // permissions in the interned set (mirrors `extra_cost` below);
                // the enters-tapped and enters-modifications riders likewise.
                ..
            } => {
                frequency.hash(state);
                play_mode.hash(state);
                graveyard_destination_replacement.hash(state);
                required_cast_keyword.hash(state);
                pool.hash(state);
                cast_limit.hash(state);
                mana_spend_permission.hash(state);
                // `AbilityCost` (inside `CastExtraCost`) lacks `Hash` — hash the
                // mode marker only (mirrors the `alt_cost` treatment) so the
                // alternative/additional shapes don't collide.
                extra_cost.as_ref().map(|e| e.mode).hash(state);
            }
            StaticMode::TopOfLibraryCastPermission {
                play_mode,
                frequency,
                ..
            } => {
                // alt_cost contains AbilityCost which lacks Hash; discriminant +
                // play_mode + frequency only.
                play_mode.hash(state);
                frequency.hash(state);
            }
            StaticMode::CastFromHandFree { frequency, origin } => {
                frequency.hash(state);
                origin.hash(state);
            }
            StaticMode::ExileCastPermission {
                frequency,
                play_mode,
                cost,
                pool,
                timing,
                mana_spend_permission,
                grants_flash,
                extra_cost,
                grantee,
                // Collision-safe skip of the enters-with rider (see the
                // `GraveyardCastPermission` note above).
                ..
            } => {
                grantee.hash(state);
                frequency.hash(state);
                play_mode.hash(state);
                pool.hash(state);
                timing.hash(state);
                cost.hash(state);
                // CR 609.4b: Hash the typed concession so None, AnyColor, and
                // AnyTypeOrColor remain distinct static definitions.
                mana_spend_permission.hash(state);
                grants_flash.hash(state);
                // `AbilityCost` (inside `CastExtraCost`) lacks `Hash` — hash the
                // mode marker only so the alternative/additional shapes differ.
                extra_cost.as_ref().map(|e| e.mode).hash(state);
            }
            // CR 122.2: Zone derives Hash; hash the excluded-zone list so
            // [Hand, Library] does not collide with other zone sets.
            StaticMode::CountersPersistAcrossZones { excluded_zones } => {
                excluded_zones.hash(state);
            }
            StaticMode::SkipStep { step } => step.hash(state),
            StaticMode::DoubleTriggers { cause } => cause.hash(state),
            // CR 107.4f: Parameterized by ManaColor — hash the color so distinct
            // grants (Black vs Red) don't collide.
            StaticMode::PayLifeAsColoredMana { color } => color.hash(state),
            // CR 118.9: Parameterized by KeywordKind — hash the keyword so
            // distinct grants (Cycling vs Crew) don't collide. The `cost` and
            // `frequency` fields are non-Hash / discriminant-covered.
            StaticMode::AlternativeKeywordCost { keyword, .. } => {
                keyword.hash(state);
            }
            // CR 701.23f: Parameterized by scope + count — hash both so distinct
            // top-N search restrictions (Opponents/top-4 vs AllPlayers/top-2)
            // don't collide.
            StaticMode::RestrictLibrarySearchToTop { who, count } => {
                who.hash(state);
                count.hash(state);
            }
            // Data-carrying variants with non-Hash fields: discriminant only.
            // These are never used as HashMap keys (handled by is_data_carrying_static).
            StaticMode::ModifyCost { .. }
            | StaticMode::ImposeAdditionalCost { .. }
            | StaticMode::CantPayCost { .. }
            | StaticMode::CantSacrifice { .. }
            | StaticMode::DefilerCostReduction { .. }
            | StaticMode::CantDraw { .. }
            | StaticMode::DrawFromBottom { .. }
            | StaticMode::PerTurnCastLimit { .. }
            | StaticMode::PerTurnDrawLimit { .. }
            | StaticMode::MaximumHandSize { .. }
            | StaticMode::CastWithKeyword { .. }
            | StaticMode::CastWithAlternativeCost { .. }
            | StaticMode::CantBeActivated { .. }
            | StaticMode::CantActivateDuring { .. }
            | StaticMode::CantSearchLibrary { .. }
            | StaticMode::ControlPlayersDuringOwnLibrarySearch { .. }
            | StaticMode::CantCauseSacrificeOrExile { .. }
            // CR 701.9a + CR 701.21a: data-carrying (`actions: Vec<CostCategory>`
            // is not Hash-collision-safe to enumerate); consumed by direct match
            // in game/static_abilities.rs::forced_action_muzzled, never used as a
            // HashMap key.
            | StaticMode::CantCauseForcedAction { .. }
            // CR 614.1c: data-carrying (CounterType + count); consumed by direct
            // match in change_zone.rs, never used as a HashMap key.
            | StaticMode::EntersWithAdditionalCounters { .. }
            // CR 122.1d: data-carrying (CounterType); consumed by direct match
            // in turns.rs counter_removal_blocked, never used as a HashMap key.
            | StaticMode::CountersCantBeRemoved { .. }
            // Odyssey Burst-cycle (CR 201.2a): data-carrying (name alias);
            // consumed by direct match in filter.rs, never used as a HashMap key.
            | StaticMode::CountsAsNamed { .. }
            // CR 116.2 + CR 118.7a: data-carrying (SpecialAction is not Hash);
            // consumed by direct match in the special-action cost-reduction
            // resolver, never used as a HashMap key.
            | StaticMode::ReduceActionCost { .. }
            | StaticMode::SuppressTriggers { .. } => {}
            // CR 704.5i / CR 704.5j: keyed data-carrying variant used as a
            // static-registry key; hash the action so distinct actions differ.
            StaticMode::RuleModExemption { action } => action.hash(state),
            // All other variants are unit variants — discriminant suffices.
            _ => {}
        }
    }
}

impl StaticMode {
    /// Map bare keyword static modes onto their corresponding keyword identity.
    pub fn as_keyword(&self) -> Option<Keyword> {
        match self {
            StaticMode::Indestructible => Some(Keyword::Indestructible),
            StaticMode::Shroud => Some(Keyword::Shroud),
            StaticMode::Hexproof => Some(Keyword::Hexproof),
            StaticMode::Flying => Some(Keyword::Flying),
            StaticMode::Vigilance => Some(Keyword::Vigilance),
            StaticMode::Menace => Some(Keyword::Menace),
            StaticMode::Reach => Some(Keyword::Reach),
            StaticMode::Trample => Some(Keyword::Trample),
            StaticMode::Deathtouch => Some(Keyword::Deathtouch),
            StaticMode::Lifelink => Some(Keyword::Lifelink),
            StaticMode::Continuous
            | StaticMode::CantAttack
            | StaticMode::CantBlock
            | StaticMode::CantAttackOrBlock
            | StaticMode::AttackOnlyNeighbor
            | StaticMode::CantBecomeSuspected
            | StaticMode::CantBeAttacked
            | StaticMode::MaxAttackersEachCombat { .. }
            | StaticMode::MaxBlockersEachCombat { .. }
            | StaticMode::CantBeTargeted { .. }
            | StaticMode::CantBeCast { .. }
            | StaticMode::CantBeActivated { .. }
            | StaticMode::CantSearchLibrary { .. }
            | StaticMode::RestrictLibrarySearchToTop { .. }
            | StaticMode::ControlPlayersDuringOwnLibrarySearch { .. }
            | StaticMode::CantCauseSacrificeOrExile { .. }
            | StaticMode::CantCauseForcedAction { .. }
            | StaticMode::CastWithFlash
            | StaticMode::GrantsExtraVote
            | StaticMode::GrantsExtraVillainousChoice
            | StaticMode::CastWithKeyword { .. }
            | StaticMode::CastWithAlternativeCost { .. }
            | StaticMode::AlternativeKeywordCost { .. }
            | StaticMode::ModifyCost { .. }
            | StaticMode::ImposeAdditionalCost { .. }
            | StaticMode::ReduceAbilityCost { .. }
            | StaticMode::ReduceActionCost { .. }
            | StaticMode::ModifyActivationLimit { .. }
            | StaticMode::ActivateAsInstant { .. }
            | StaticMode::CantPayCost { .. }
            | StaticMode::CantSacrifice { .. }
            | StaticMode::CantGainLife
            | StaticMode::CantLoseLife
            | StaticMode::PlayerProtection(_)
            | StaticMode::MustAttack
            | StaticMode::MustAttackDefender { .. }
            | StaticMode::MustBlock
            | StaticMode::MustBlockAttacker { .. }
            | StaticMode::CantDraw { .. }
            | StaticMode::DrawFromBottom { .. }
            | StaticMode::DoubleTriggers { .. }
            | StaticMode::IgnoreHexproof
            | StaticMode::ExtraBlockers { .. }
            | StaticMode::RevealTopOfLibrary { .. }
            | StaticMode::RevealHand { .. }
            | StaticMode::GraveyardCastPermission { .. }
            | StaticMode::TopOfLibraryCastPermission { .. }
            | StaticMode::TopOfLibraryHasPlot
            | StaticMode::TopOfLibraryPlotPermission
            | StaticMode::CastFromHandFree { .. }
            | StaticMode::ExileCastPermission { .. }
            | StaticMode::CountersPersistAcrossZones { .. }
            | StaticMode::CantBeCountered
            | StaticMode::CantBeCopied
            | StaticMode::CantEnterBattlefieldFrom
            | StaticMode::CantCastFrom { .. }
            | StaticMode::CantCastDuring { .. }
            | StaticMode::CantActivateDuring { .. }
            | StaticMode::PerTurnCastLimit { .. }
            | StaticMode::PerTurnDrawLimit { .. }
            | StaticMode::SuppressTriggers { .. }
            | StaticMode::CantBeBlocked
            | StaticMode::CantBeBlockedExceptBy { .. }
            | StaticMode::CantBeBlockedBy { .. }
            | StaticMode::CantBeBlockedByMoreThan { .. }
            | StaticMode::CantBeBlockedUnlessAllBlock
            | StaticMode::AttachmentRestriction { .. }
            | StaticMode::Protection
            | StaticMode::CantBeDestroyed
            | StaticMode::CantBeRegenerated
            | StaticMode::FlashBack
            | StaticMode::CantTap
            | StaticMode::CantUntap
            | StaticMode::MustBeBlocked { .. }
            | StaticMode::MustBeBlockedByAll { .. }
            | StaticMode::Goaded
            | StaticMode::MustAttackAwayFromSource
            | StaticMode::CombatAlone { .. }
            | StaticMode::CantCrew
            | StaticMode::CantPhaseIn
            | StaticMode::CrewContribution { .. }
            | StaticMode::MayLookAtTopOfLibrary { .. }
            | StaticMode::MayLookAtFaceDown
            | StaticMode::CantBeTurnedFaceUp
            | StaticMode::MayChooseNotToUntap
            | StaticMode::AdditionalLandDrop { .. }
            | StaticMode::EmblemStatic
            | StaticMode::BlockRestriction { .. }
            | StaticMode::NoMaximumHandSize
            | StaticMode::MaximumHandSize { .. }
            | StaticMode::MayPlayAdditionalLand
            | StaticMode::CantHaveKeyword { .. }
            | StaticMode::CantWinTheGame
            | StaticMode::CantLoseTheGame
            | StaticMode::RuleModExemption { .. }
            | StaticMode::SpeedCanIncreaseBeyondFour
            | StaticMode::DefilerCostReduction { .. }
            | StaticMode::SkipStep { .. }
            | StaticMode::SpendManaAsAnyColor { .. }
            | StaticMode::PayLifeAsColoredMana { .. }
            | StaticMode::StepEndUnspentMana { .. }
            | StaticMode::UnspentManaLossCausesLifeLoss
            | StaticMode::WinFirstCoinFlipSetEachTurn
            | StaticMode::CanAttackWithDefender
            | StaticMode::IgnoreLandwalkForBlocking { .. }
            | StaticMode::CanActivateAbilitiesAsThoughHaste
            | StaticMode::CanBlockShadow
            | StaticMode::CanBlockWhileTapped
            | StaticMode::AssignNoCombatDamage
            | StaticMode::UntapsDuringEachOtherPlayersUntapStep
            | StaticMode::DrawsDuringEachOtherPlayersDrawStep
            | StaticMode::MaxUntapPerType { .. }
            | StaticMode::EntersWithAdditionalCounters { .. }
            | StaticMode::CountersCantBeRemoved { .. }
            | StaticMode::CountsAsNamed { .. }
            | StaticMode::LinkedCollectionCounterPlayPermission
            | StaticMode::DamagePreventionDisabled { combat_scope: _ }
            | StaticMode::DamageNotRemovedDuringCleanup
            | StaticMode::LethalDamageDeterminedByPower
            | StaticMode::DamageAsThoughSourceHad { .. }
            | StaticMode::CantSetSchemeInMotion
            | StaticMode::Other(_) => None,
        }
    }

    /// Whether this mode restricts a player: can't gain or lose life (CR 119.7,
    /// CR 119.8), can't win or lose the game (CR 101.2), can't play lands
    /// (CR 101.2 + CR 305.1). These modes carry no player of their own, so they
    /// bind to the player their subject names.
    pub fn is_player_restriction(&self) -> bool {
        matches!(
            self,
            StaticMode::CantGainLife
                | StaticMode::CantLoseLife
                | StaticMode::CantLoseTheGame
                | StaticMode::CantWinTheGame
        ) || matches!(self, StaticMode::Other(name) if name == "CantPlayLand")
    }
}

impl fmt::Display for StaticMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StaticMode::Continuous => write!(f, "Continuous"),
            StaticMode::DamagePreventionDisabled { combat_scope: _ } => {
                write!(f, "DamagePreventionDisabled")
            }
            StaticMode::DamageNotRemovedDuringCleanup => {
                write!(f, "DamageNotRemovedDuringCleanup")
            }
            StaticMode::LethalDamageDeterminedByPower => {
                write!(f, "LethalDamageDeterminedByPower")
            }
            StaticMode::DamageAsThoughSourceHad { keyword } => {
                write!(f, "DamageAsThoughSourceHad({keyword:?})")
            }
            StaticMode::CantAttack => write!(f, "CantAttack"),
            StaticMode::CantBlock => write!(f, "CantBlock"),
            StaticMode::CantAttackOrBlock => write!(f, "CantAttackOrBlock"),
            StaticMode::AttackOnlyNeighbor => write!(f, "AttackOnlyNeighbor"),
            StaticMode::CantBecomeSuspected => write!(f, "CantBecomeSuspected"),
            StaticMode::CantBeAttacked => write!(f, "CantBeAttacked"),
            StaticMode::MaxAttackersEachCombat { max, defender } => match defender {
                None => write!(f, "MaxAttackersEachCombat({max})"),
                Some(AttackDefenderScope::Controller) => {
                    write!(f, "MaxAttackersEachCombat({max},Controller)")
                }
                Some(AttackDefenderScope::ThisPermanent) => {
                    write!(f, "MaxAttackersEachCombat({max},ThisPermanent)")
                }
            },
            StaticMode::MaxBlockersEachCombat { max } => {
                write!(f, "MaxBlockersEachCombat({max})")
            }
            StaticMode::CantBeTargeted { who, by: None } => match who {
                ProhibitionScope::AllPlayers => write!(f, "CantBeTargeted"),
                _ => write!(f, "CantBeTargeted({who})"),
            },
            // TargetFilter has no parseable string form: one-way Debug format
            // (mirrors MustBeBlocked).
            StaticMode::CantBeTargeted { who, by: Some(by) } => {
                write!(f, "CantBeTargeted:By({who},{by:?})")
            }
            StaticMode::CantBeCast { who } => write!(f, "CantBeCast({who})"),
            StaticMode::CantBeActivated { who, .. } => write!(f, "CantBeActivated({who})"),
            StaticMode::CantSearchLibrary { cause, subject } => match subject {
                SearchProhibitionSubject::Searcher => write!(f, "CantSearchLibrary({cause})"),
                SearchProhibitionSubject::CauseController => {
                    write!(f, "CantSearchLibrary({cause},cause_controller)")
                }
            },
            StaticMode::RestrictLibrarySearchToTop { who, count } => {
                write!(f, "RestrictLibrarySearchToTop({who},{count})")
            }
            StaticMode::ControlPlayersDuringOwnLibrarySearch { who } => {
                write!(f, "ControlPlayersDuringOwnLibrarySearch({who})")
            }
            StaticMode::CantCauseSacrificeOrExile { cause } => {
                write!(f, "CantCauseSacrificeOrExile({cause})")
            }
            StaticMode::CantCauseForcedAction { cause, actions } => {
                let parts: Vec<String> = actions.iter().map(|a| format!("{a:?}")).collect();
                write!(f, "CantCauseForcedAction({cause},{})", parts.join("+"))
            }
            StaticMode::SuppressTriggers { events, .. } => {
                let parts: Vec<String> = events.iter().map(|e| e.to_string()).collect();
                write!(f, "SuppressTriggers({})", parts.join("+"))
            }
            StaticMode::CastWithFlash => write!(f, "CastWithFlash"),
            StaticMode::GrantsExtraVote => write!(f, "GrantsExtraVote"),
            StaticMode::GrantsExtraVillainousChoice => {
                write!(f, "GrantsExtraVillainousChoice")
            }
            StaticMode::CastWithKeyword { keyword } => {
                write!(f, "CastWithKeyword({keyword:?})")
            }
            StaticMode::CastWithAlternativeCost { cost, .. } => {
                write!(f, "CastWithAlternativeCost({cost:?})")
            }
            StaticMode::AlternativeKeywordCost { keyword, .. } => {
                write!(f, "AlternativeKeywordCost({keyword:?})")
            }
            StaticMode::ModifyCost { mode, .. } => match mode {
                CostModifyMode::Reduce => write!(f, "ReduceCost"),
                CostModifyMode::Raise => write!(f, "RaiseCost"),
                CostModifyMode::Minimum => write!(f, "MinimumCost"),
            },
            StaticMode::ImposeAdditionalCost { action, .. } => match action {
                AdditionalCostTaxAction::Cast => write!(f, "ImposeAdditionalCastCost"),
            },
            StaticMode::ReduceAbilityCost {
                mode,
                keyword,
                amount,
                minimum_mana,
                ..
            } => {
                // CR 118.7: Encode the direction so the registry round-trip is
                // lossless. A leading "+"/"-" marks Raise/Reduce; legacy strings
                // with no marker default to Reduce in `from_str` for back-compat.
                let sign = match mode {
                    CostModifyMode::Raise => "+",
                    _ => "-",
                };
                if let Some(minimum_mana) = minimum_mana {
                    write!(
                        f,
                        "ReduceAbilityCost({sign}{keyword},{amount},{minimum_mana})"
                    )
                } else {
                    write!(f, "ReduceAbilityCost({sign}{keyword},{amount})")
                }
            }
            StaticMode::ReduceActionCost {
                action,
                mode,
                amount,
            } => {
                // CR 118.7: Encode direction lossless ("+"/"-"); legacy default
                // is Reduce in `from_str`.
                let sign = match mode {
                    CostModifyMode::Raise => "+",
                    _ => "-",
                };
                write!(
                    f,
                    "ReduceActionCost({},{sign}{amount})",
                    special_action_registry_str(*action)
                )
            }
            StaticMode::ModifyActivationLimit { keyword, new_limit } => {
                write!(f, "ModifyActivationLimit({keyword},{new_limit})")
            }
            StaticMode::ActivateAsInstant {
                cost_category,
                keyword,
            } => match keyword {
                Some(kw) => write!(
                    f,
                    "ActivateAsInstant({cost_category:?},{})",
                    kw.keyword_str()
                ),
                None => write!(f, "ActivateAsInstant({cost_category:?})"),
            },
            StaticMode::CantPayCost { who, cost } => write!(f, "CantPayCost({who},{cost})"),
            StaticMode::CantSacrifice { who, filter: _ } => write!(f, "CantSacrifice({who})"),
            StaticMode::CantGainLife => write!(f, "CantGainLife"),
            StaticMode::CantLoseLife => write!(f, "CantLoseLife"),
            StaticMode::PlayerProtection(target) => {
                write!(f, "PlayerProtection({target:?})")
            }
            StaticMode::MustAttack => write!(f, "MustAttack"),
            StaticMode::MustAttackDefender { defender } => {
                write!(f, "MustAttackDefender({defender:?})")
            }
            StaticMode::MustBlock => write!(f, "MustBlock"),
            StaticMode::MustBlockAttacker { attacker } => {
                write!(f, "MustBlockAttacker({attacker:?})")
            }
            StaticMode::CantDraw { who } => write!(f, "CantDraw({who})"),
            StaticMode::DrawFromBottom { who } => write!(f, "DrawFromBottom({who})"),
            StaticMode::DoubleTriggers { cause } => write!(f, "DoubleTriggers({cause})"),
            StaticMode::IgnoreHexproof => write!(f, "IgnoreHexproof"),
            StaticMode::GraveyardCastPermission {
                frequency,
                play_mode,
                graveyard_destination_replacement,
                extra_cost,
                pool,
                cast_limit,
                mana_spend_permission,
                // CR 122.1: the enters-with counter, enters-tapped and
                // enters-modifications payloads ride on serde, not the Display
                // round-trip (mirrors `extra_cost`); FromStr defaults them to
                // empty.
                ..
            } => {
                write!(f, "GraveyardCastPermission({play_mode},{frequency}")?;
                if matches!(pool, GraveyardPermissionPool::AnyGraveyard) {
                    write!(f, ",pool=any_graveyard")?;
                }
                if matches!(cast_limit, PermissionCastLimit::Single) {
                    write!(f, ",single")?;
                }
                match mana_spend_permission {
                    Some(crate::types::ability::ManaSpendPermission::AnyColor) => {
                        write!(f, ",anycolor")?;
                    }
                    Some(crate::types::ability::ManaSpendPermission::AnyTypeOrColor) => {
                        write!(f, ",anymana")?;
                    }
                    None => {}
                }
                if matches!(graveyard_destination_replacement, Some(Zone::Exile)) {
                    write!(f, ",exile_on_graveyard")?;
                }
                // CR 601.2f: the extra_cost payload is preserved through serde,
                // not the Display round-trip; emit only a tagged marker so the
                // historical 2-/3-segment forms keep parsing unchanged.
                if let Some(extra) = extra_cost {
                    write!(f, ",extra_cost={}", extra.mode)?;
                }
                write!(f, ")")
            }
            StaticMode::TopOfLibraryCastPermission {
                play_mode,
                frequency,
                alt_cost,
                library,
                mana_spend_permission,
                // CR 611.3d: the gains-rider payload rides on serde, not the
                // Display round-trip (mirrors `GraveyardCastPermission`'s
                // `enters_modifications`); FromStr defaults it to empty.
                enters_modifications: _,
            } => {
                if *library != ControllerRef::You || mana_spend_permission.is_some() {
                    let payload = serde_json::to_string(&(
                        play_mode,
                        frequency,
                        library,
                        mana_spend_permission,
                        alt_cost,
                    ))
                    .map_err(|_| fmt::Error)?;
                    return write!(f, "TopOfLibraryCastPermission(data={payload})");
                }
                // CR 601.2a: `frequency` is appended as a tagged segment only
                // when non-default (`OncePerTurn`) so the historical
                // 1-/2-segment Unlimited forms keep parsing unchanged.
                let freq_seg = if frequency.is_unlimited() {
                    String::new()
                } else {
                    format!(",freq={frequency}")
                };
                if alt_cost.is_some() {
                    write!(
                        f,
                        "TopOfLibraryCastPermission({play_mode}{freq_seg},alt_cost)"
                    )
                } else {
                    write!(f, "TopOfLibraryCastPermission({play_mode}{freq_seg})")
                }
            }
            // CR 702.170a grant + CR 702.170f permission markers; both nullary —
            // the grant/permission scope rides `StaticDefinition.affected`, not
            // the Display payload.
            StaticMode::TopOfLibraryHasPlot => write!(f, "TopOfLibraryHasPlot"),
            StaticMode::TopOfLibraryPlotPermission => write!(f, "TopOfLibraryPlotPermission"),
            StaticMode::CastFromHandFree { frequency, origin } => {
                if matches!(origin, CastFreeOrigin::Hand) {
                    write!(f, "CastFromHandFree({frequency})")
                } else {
                    write!(f, "CastFromHandFree({frequency},{origin})")
                }
            }
            StaticMode::ExileCastPermission {
                frequency,
                play_mode,
                cost,
                pool,
                timing,
                mana_spend_permission,
                grants_flash,
                extra_cost,
                grantee,
                // CR 122.1: enters-with counter payload rides on serde, not the
                // Display round-trip (see `GraveyardCastPermission` above).
                ..
            } => {
                // Positional, lossless round-trip. Segments 1-2 (play_mode,
                // frequency) are always present; the optional "free" cost
                // marker, the pool scope, the timing scope, the any-type-mana
                // spend marker, the flash-grant marker, and the extra-cost
                // marker are appended as tagged segments only when non-default
                // so the historical 2-/3-segment Maralen forms keep parsing
                // unchanged.
                write!(f, "ExileCastPermission({play_mode},{frequency}")?;
                if matches!(cost, ExileCastCost::WithoutPayingManaCost) {
                    write!(f, ",free")?;
                }
                // CR 406.2: every non-default pool scope (`Persistent`,
                // `CounterLinked`) is emitted; the `ThisTurn` default stays
                // elided so the historical 2-/3-segment forms round-trip.
                if !matches!(pool, ExileCardPool::ThisTurn) {
                    write!(f, ",pool={pool}")?;
                }
                if matches!(timing, ExileCastTiming::YourTurnOnly) {
                    write!(f, ",timing={timing}")?;
                }
                match mana_spend_permission {
                    Some(crate::types::ability::ManaSpendPermission::AnyColor) => {
                        write!(f, ",anycolor")?;
                    }
                    Some(crate::types::ability::ManaSpendPermission::AnyTypeOrColor) => {
                        write!(f, ",anymana")?;
                    }
                    None => {}
                }
                if *grants_flash {
                    write!(f, ",flash")?;
                }
                if matches!(grantee, ExileCastGrantee::EachPlayerOwnExiles) {
                    write!(f, ",grantee={grantee}")?;
                }
                // CR 118.9 + CR 601.2f: extra_cost payload preserved through
                // serde; emit only the mode marker here.
                if let Some(extra) = extra_cost {
                    write!(f, ",extra_cost={}", extra.mode)?;
                }
                write!(f, ")")
            }
            // CR 122.2: Diagnostic Display lists the excluded destination zones.
            StaticMode::CountersPersistAcrossZones { excluded_zones } => {
                let zones: Vec<String> = excluded_zones.iter().map(|z| format!("{z:?}")).collect();
                write!(f, "CountersPersistAcrossZones({})", zones.join("+"))
            }
            StaticMode::CantBeCountered => write!(f, "CantBeCountered"),
            StaticMode::CantBeCopied => write!(f, "CantBeCopied"),
            StaticMode::CantEnterBattlefieldFrom => write!(f, "CantEnterBattlefieldFrom"),
            StaticMode::CantCastFrom { who } => write!(f, "CantCastFrom({who})"),
            StaticMode::CantCastDuring { who, when } => {
                write!(f, "CantCastDuring({who},{when})")
            }
            // CR 602.5 + CR 117.1b: Diagnostic-only Display; `exemption` is data-carrying
            // and omitted (mirrors `CantBeActivated`'s Display which also drops
            // `source_filter` + `exemption`).
            StaticMode::CantActivateDuring { who, when, .. } => {
                write!(f, "CantActivateDuring({who},{when})")
            }
            StaticMode::PerTurnCastLimit { who, max, .. } => {
                write!(f, "PerTurnCastLimit({who},{max})")
            }
            StaticMode::PerTurnDrawLimit { who, max } => {
                write!(f, "PerTurnDrawLimit({who},{max})")
            }
            StaticMode::ExtraBlockers { count } => match count {
                None => write!(f, "ExtraBlockers(any)"),
                Some(n) => write!(f, "ExtraBlockers({n})"),
            },
            StaticMode::RevealTopOfLibrary { all_players } => {
                if *all_players {
                    write!(f, "RevealTopOfLibrary(all)")
                } else {
                    write!(f, "RevealTopOfLibrary(you)")
                }
            }
            StaticMode::RevealHand { who } => write!(f, "RevealHand({who})"),
            // Tier 1
            StaticMode::CantBeBlocked => write!(f, "CantBeBlocked"),
            StaticMode::CantBeBlockedExceptBy { kind } => match kind {
                BlockExceptionKind::MinBlockers { min } => {
                    write!(f, "CantBeBlockedExceptBy:Min:{min}")
                }
                // TargetFilter has no parseable string form — Debug format, one-way
                // (mirrors CantBeBlockedBy above). No from_str reconstruction.
                BlockExceptionKind::Quality(filter) => {
                    write!(f, "CantBeBlockedExceptBy:Quality({filter:?})")
                }
            },
            StaticMode::CantBeBlockedBy { filter } => {
                write!(f, "CantBeBlockedBy({filter:?})")
            }
            // CR 301.5 + CR 303.4: TargetFilter has no parseable string form —
            // Debug format, one-way (mirrors CantBeBlockedBy). No from_str
            // reconstruction; the variant is data-carrying.
            StaticMode::AttachmentRestriction { filter } => {
                write!(f, "AttachmentRestriction({filter:?})")
            }
            StaticMode::CantBeBlockedByMoreThan { max } => {
                write!(f, "CantBeBlockedByMoreThan({max})")
            }
            StaticMode::CantBeBlockedUnlessAllBlock => {
                write!(f, "CantBeBlockedUnlessAllBlock")
            }
            StaticMode::Protection => write!(f, "Protection"),
            StaticMode::Indestructible => write!(f, "Indestructible"),
            StaticMode::CantBeDestroyed => write!(f, "CantBeDestroyed"),
            StaticMode::CantBeRegenerated => write!(f, "CantBeRegenerated"),
            StaticMode::CantSetSchemeInMotion => write!(f, "CantSetSchemeInMotion"),
            StaticMode::FlashBack => write!(f, "FlashBack"),
            StaticMode::Shroud => write!(f, "Shroud"),
            StaticMode::Hexproof => write!(f, "Hexproof"),
            StaticMode::Vigilance => write!(f, "Vigilance"),
            StaticMode::Menace => write!(f, "Menace"),
            StaticMode::Reach => write!(f, "Reach"),
            StaticMode::Flying => write!(f, "Flying"),
            StaticMode::Trample => write!(f, "Trample"),
            StaticMode::Deathtouch => write!(f, "Deathtouch"),
            StaticMode::Lifelink => write!(f, "Lifelink"),
            // Tier 2
            StaticMode::CantTap => write!(f, "CantTap"),
            StaticMode::CantUntap => write!(f, "CantUntap"),
            StaticMode::MustBeBlocked { by: None } => write!(f, "MustBeBlocked"),
            // CR 509.1c: TargetFilter has no parseable string form — Debug
            // format, one-way (mirrors CantBeBlockedBy). No from_str
            // reconstruction; the Some form is parse-time only.
            StaticMode::MustBeBlocked { by: Some(filter) } => {
                write!(f, "MustBeBlocked:By({filter:?})")
            }
            StaticMode::CantPhaseIn => write!(f, "CantPhaseIn"),
            StaticMode::MustBeBlockedByAll { blockers: None } => write!(f, "MustBeBlockedByAll"),
            // CR 509.1c: TargetFilter has no parseable string form — Debug
            // format, one-way (mirrors MustBeBlocked). No from_str
            // reconstruction; the Some form is parse-time only.
            StaticMode::MustBeBlockedByAll {
                blockers: Some(filter),
            } => {
                write!(f, "MustBeBlockedByAll:By({filter:?})")
            }
            StaticMode::Goaded => write!(f, "Goaded"),
            StaticMode::MustAttackAwayFromSource => write!(f, "MustAttackAwayFromSource"),
            StaticMode::CombatAlone {
                action,
                requirement,
            } => {
                let a = match action {
                    CombatAloneAction::Attack => "Attack",
                    CombatAloneAction::Block => "Block",
                };
                let r = match requirement {
                    CombatAloneRequirement::NeedsCompanion => "NeedsCompanion",
                    CombatAloneRequirement::MustBeSole => "MustBeSole",
                };
                write!(f, "CombatAlone({a},{r})")
            }
            StaticMode::CantCrew => write!(f, "CantCrew"),
            // Debug format, one-way (mirrors CantBeBlockedBy). No from_str reconstruction.
            StaticMode::CrewContribution { kind, actions } => {
                write!(f, "CrewContribution({kind:?},{actions:?})")
            }
            StaticMode::MayLookAtTopOfLibrary {
                library: ControllerRef::You,
            } => {
                write!(f, "MayLookAtTopOfLibrary")
            }
            StaticMode::MayLookAtTopOfLibrary { library } => {
                let payload = serde_json::to_string(library).map_err(|_| fmt::Error)?;
                write!(f, "MayLookAtTopOfLibrary({payload})")
            }
            StaticMode::MayLookAtFaceDown => write!(f, "MayLookAtFaceDown"),
            StaticMode::CantBeTurnedFaceUp => write!(f, "CantBeTurnedFaceUp"),
            // Tier 3
            StaticMode::MayChooseNotToUntap => write!(f, "MayChooseNotToUntap"),
            StaticMode::AdditionalLandDrop { count } => {
                write!(f, "AdditionalLandDrop({count})")
            }
            StaticMode::EmblemStatic => write!(f, "EmblemStatic"),
            StaticMode::BlockRestriction { filter } => {
                if *filter == block_only_creatures_with_flying_filter() {
                    write!(f, "BlockRestriction")
                } else {
                    write!(f, "BlockRestriction:Quality({filter:?})")
                }
            }
            StaticMode::NoMaximumHandSize => write!(f, "NoMaximumHandSize"),
            StaticMode::MaximumHandSize { modification } => {
                write!(f, "MaximumHandSize({modification})")
            }
            StaticMode::MayPlayAdditionalLand => write!(f, "MayPlayAdditionalLand"),
            StaticMode::CantHaveKeyword { keyword } => {
                write!(f, "CantHaveKeyword({keyword:?})")
            }
            StaticMode::CantWinTheGame => write!(f, "CantWinTheGame"),
            StaticMode::CantLoseTheGame => write!(f, "CantLoseTheGame"),
            StaticMode::RuleModExemption { action } => match action {
                RuleModExemptionAction::LegendRule => write!(f, "LegendRuleDoesntApply"),
                RuleModExemptionAction::ZeroLoyalty => {
                    write!(f, "ZeroLoyaltyGraveyardExemption")
                }
                RuleModExemptionAction::ZeroLife => write!(f, "ZeroLifeLossExemption"),
                RuleModExemptionAction::EmptyLibraryDraw => {
                    write!(f, "EmptyLibraryDrawLossExemption")
                }
            },
            StaticMode::SpeedCanIncreaseBeyondFour => write!(f, "SpeedCanIncreaseBeyondFour"),
            StaticMode::DefilerCostReduction { color, .. } => {
                write!(f, "DefilerCostReduction({color:?})")
            }
            StaticMode::SkipStep { step } => write!(f, "SkipStep({step:?})"),
            StaticMode::SpendManaAsAnyColor { .. } => write!(f, "SpendManaAsAnyColor"),
            // CR 107.4f: K'rrik-class life-for-color payment substitution.
            StaticMode::PayLifeAsColoredMana { color } => {
                write!(f, "PayLifeAsColoredMana({color:?})")
            }
            StaticMode::StepEndUnspentMana { filter, action } => {
                write!(f, "StepEndUnspentMana({filter:?},{action})")
            }
            StaticMode::UnspentManaLossCausesLifeLoss => {
                write!(f, "UnspentManaLossCausesLifeLoss")
            }
            StaticMode::WinFirstCoinFlipSetEachTurn => write!(f, "WinFirstCoinFlipSetEachTurn"),
            StaticMode::CanAttackWithDefender => write!(f, "CanAttackWithDefender"),
            // CR 509.1b + CR 609.4 + CR 702.14c: Display follows the existing
            // parenthesized-payload pattern. `None` = all-landwalk canceller.
            StaticMode::IgnoreLandwalkForBlocking { qualifier } => match qualifier {
                None => write!(f, "IgnoreLandwalkForBlocking"),
                Some(q) => write!(f, "IgnoreLandwalkForBlocking({q})"),
            },
            StaticMode::CanActivateAbilitiesAsThoughHaste => {
                write!(f, "CanActivateAbilitiesAsThoughHaste")
            }
            StaticMode::CanBlockShadow => write!(f, "CanBlockShadow"),
            StaticMode::CanBlockWhileTapped => write!(f, "CanBlockWhileTapped"),
            StaticMode::AssignNoCombatDamage => write!(f, "AssignNoCombatDamage"),
            StaticMode::UntapsDuringEachOtherPlayersUntapStep => {
                write!(f, "UntapsDuringEachOtherPlayersUntapStep")
            }
            StaticMode::DrawsDuringEachOtherPlayersDrawStep => {
                write!(f, "DrawsDuringEachOtherPlayersDrawStep")
            }
            // CR 502.3: Debug format, one-way (mirrors BlockRestriction). The
            // `filter` carries a TargetFilter, so no from_str reconstruction.
            StaticMode::MaxUntapPerType { filter, max } => {
                write!(f, "MaxUntapPerType({max},{filter:?})")
            }
            // CR 614.1c + CR 122.1: "enters with an additional [counter] counter"
            // — Display carries both the counter type and the fixed count.
            StaticMode::EntersWithAdditionalCounters {
                counter_type,
                count,
            } => {
                write!(f, "EntersWithAdditionalCounters({counter_type:?},{count})")
            }
            StaticMode::CountersCantBeRemoved { ref counter_type } => {
                write!(f, "CountersCantBeRemoved({counter_type:?})")
            }
            StaticMode::LinkedCollectionCounterPlayPermission => {
                write!(f, "LinkedCollectionCounterPlayPermission")
            }
            // Odyssey Burst-cycle graveyard name alias (CR 201.2a).
            StaticMode::CountsAsNamed { ref name } => {
                write!(f, "CountsAsNamed({name})")
            }
            // Fallback
            StaticMode::Other(s) => write!(f, "{s}"),
        }
    }
}

impl FromStr for StaticMode {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mode = match s {
            "Continuous" => StaticMode::Continuous,
            "LethalDamageDeterminedByPower" => StaticMode::LethalDamageDeterminedByPower,
            "DamageAsThoughSourceHad(Wither)" => StaticMode::DamageAsThoughSourceHad {
                keyword: DamageResultKeyword::Wither,
            },
            "DamageAsThoughSourceHad(Infect)" => StaticMode::DamageAsThoughSourceHad {
                keyword: DamageResultKeyword::Infect,
            },
            "CantAttack" => StaticMode::CantAttack,
            "CantBlock" => StaticMode::CantBlock,
            "CantAttackOrBlock" => StaticMode::CantAttackOrBlock,
            "AttackOnlyNeighbor" => StaticMode::AttackOnlyNeighbor,
            "CantBecomeSuspected" => StaticMode::CantBecomeSuspected,
            "CantBeAttacked" => StaticMode::CantBeAttacked,
            "LinkedCollectionCounterPlayPermission" => {
                StaticMode::LinkedCollectionCounterPlayPermission
            }
            s if parse_max_attackers_each_combat_args(s).is_some() => {
                let (max, defender) = parse_max_attackers_each_combat_args(s).unwrap();
                StaticMode::MaxAttackersEachCombat { max, defender }
            }
            s if parse_static_mode_u32_arg(s, "MaxBlockersEachCombat").is_some() => {
                StaticMode::MaxBlockersEachCombat {
                    max: parse_static_mode_u32_arg(s, "MaxBlockersEachCombat").unwrap(),
                }
            }
            s if parse_static_mode_u32_arg(s, "CantBeBlockedByMoreThan").is_some() => {
                StaticMode::CantBeBlockedByMoreThan {
                    max: parse_static_mode_u32_arg(s, "CantBeBlockedByMoreThan").unwrap(),
                }
            }
            "CantBeBlockedUnlessAllBlock" => StaticMode::CantBeBlockedUnlessAllBlock,
            "CantBeTargeted" => StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: None,
            },
            "CantBeCast" => StaticMode::CantBeCast {
                who: ProhibitionScope::Controller,
            },
            // CR 602.5: Legacy unit-string defaults to the self-reference case
            // (Chalice-of-Life-class): `who = AllPlayers, source_filter = SelfRef`.
            // This preserves backward compatibility for the Forge DB constructor and
            // any card-data JSON that serialized the pre-widening form.
            "CantBeActivated" => StaticMode::CantBeActivated {
                who: ProhibitionScope::AllPlayers,
                source_filter: TargetFilter::SelfRef,
                // CR 605.1a: Default to no exemption — legacy serialized form predates
                // the mana-ability exemption field.
                exemption: ActivationExemption::None,
                // CR 606.2: Legacy serialized form predates the ability-kind axis;
                // `None` = any activated ability, preserving pre-widening behavior.
                kind: None,
            },
            "CastWithFlash" => StaticMode::CastWithFlash,
            "ReduceCost" => StaticMode::ModifyCost {
                mode: CostModifyMode::Reduce,
                amount: ManaCost::zero(),
                spell_filter: None,
                dynamic_count: None,
                reach: CostReductionReach::SpillsToGeneric,
            },
            s if s.starts_with("ReduceAbilityCost(") => {
                // Parse "ReduceAbilityCost([+|-]keyword,amount[,minimum_mana])".
                // CR 118.7: a leading "+"/"-" on the keyword marks Raise/Reduce;
                // legacy strings without a marker default to Reduce.
                let inner = s
                    .strip_prefix("ReduceAbilityCost(")
                    .and_then(|s| s.strip_suffix(')'));
                if let Some(inner) = inner {
                    let mut parts = inner.split(',');
                    if let (Some(kw), Some(amt), extra) = (parts.next(), parts.next(), parts.next())
                    {
                        let (mode, keyword) = if let Some(rest) = kw.strip_prefix('+') {
                            (CostModifyMode::Raise, rest)
                        } else if let Some(rest) = kw.strip_prefix('-') {
                            (CostModifyMode::Reduce, rest)
                        } else {
                            (CostModifyMode::Reduce, kw)
                        };
                        StaticMode::ReduceAbilityCost {
                            mode,
                            keyword: keyword.to_string(),
                            amount: amt.parse().unwrap_or(1),
                            minimum_mana: extra.and_then(|value| value.parse().ok()),
                            dynamic_count: None,
                            exemption: ActivationExemption::None,
                            // Activator scope is carried by serde JSON, not this
                            // compact signature form (as with dynamic_count /
                            // exemption); reconstitutes to the no-gate default here.
                            activator: None,
                            targets: None,
                            frequency: None,
                        }
                    } else {
                        StaticMode::Other(s.to_string())
                    }
                } else {
                    StaticMode::Other(s.to_string())
                }
            }
            s if s.starts_with("ReduceActionCost(") => {
                // CR 116.2 + CR 118.7: Parse "ReduceActionCost(Action,[+|-]amount)".
                // A leading "+"/"-" on the amount marks Raise/Reduce; legacy
                // strings without a marker default to Reduce.
                let parsed = s
                    .strip_prefix("ReduceActionCost(")
                    .and_then(|inner| inner.strip_suffix(')'))
                    .and_then(|inner| inner.split_once(','))
                    .and_then(|(action_str, amt_str)| {
                        let action = special_action_from_registry_str(action_str)?;
                        let (mode, amount_str) = if let Some(rest) = amt_str.strip_prefix('+') {
                            (CostModifyMode::Raise, rest)
                        } else if let Some(rest) = amt_str.strip_prefix('-') {
                            (CostModifyMode::Reduce, rest)
                        } else {
                            (CostModifyMode::Reduce, amt_str)
                        };
                        Some(StaticMode::ReduceActionCost {
                            action,
                            mode,
                            amount: amount_str.parse().ok()?,
                        })
                    });
                parsed.unwrap_or_else(|| StaticMode::Other(s.to_string()))
            }
            s if s.starts_with("ModifyActivationLimit(") => {
                let inner = s
                    .strip_prefix("ModifyActivationLimit(")
                    .and_then(|s| s.strip_suffix(')'));
                if let Some(inner) = inner {
                    let mut parts = inner.split(',');
                    if let (Some(kw), Some(limit)) = (parts.next(), parts.next()) {
                        StaticMode::ModifyActivationLimit {
                            keyword: kw.to_string(),
                            new_limit: limit.parse().unwrap_or(2),
                        }
                    } else {
                        StaticMode::Other(s.to_string())
                    }
                } else {
                    StaticMode::Other(s.to_string())
                }
            }
            s if s.starts_with("ActivateAsInstant(") => {
                let inner = s
                    .strip_prefix("ActivateAsInstant(")
                    .and_then(|s| s.strip_suffix(')'));
                match inner {
                    Some("PaysLoyalty") => StaticMode::ActivateAsInstant {
                        cost_category: CostCategory::PaysLoyalty,
                        keyword: None,
                    },
                    Some(other) => {
                        if let Some((category, kw)) = other.split_once(',') {
                            match (category, AbilityTag::from_keyword_str(kw)) {
                                ("ManaOnly", Some(tag)) => StaticMode::ActivateAsInstant {
                                    cost_category: CostCategory::ManaOnly,
                                    keyword: Some(tag),
                                },
                                _ => StaticMode::Other(s.to_string()),
                            }
                        } else {
                            StaticMode::Other(s.to_string())
                        }
                    }
                    None => StaticMode::Other(s.to_string()),
                }
            }
            "RaiseCost" => StaticMode::ModifyCost {
                mode: CostModifyMode::Raise,
                amount: ManaCost::zero(),
                spell_filter: None,
                dynamic_count: None,
                reach: CostReductionReach::SpillsToGeneric,
            },
            // CR 601.2f: Cost-floor static (Trinisphere class). Legacy unit-string
            // defaults to a zero floor — meaningful instances are constructed via
            // the parser with the printed amount.
            "MinimumCost" => StaticMode::ModifyCost {
                mode: CostModifyMode::Minimum,
                amount: ManaCost::zero(),
                spell_filter: None,
                dynamic_count: None,
                reach: CostReductionReach::SpillsToGeneric,
            },
            "CantPayCost" => StaticMode::CantPayCost {
                who: ProhibitionScope::AllPlayers,
                cost: CostPaymentProhibition::PayLife,
            },
            "CantGainLife" => StaticMode::CantGainLife,
            "CantLoseLife" => StaticMode::CantLoseLife,
            "MustAttack" => StaticMode::MustAttack,
            "MustBlock" => StaticMode::MustBlock,
            // CR 603.2d: Legacy name for backward-compat with any already-serialized
            // card data. Canonical form is `DoubleTriggers(EntersBattlefield(...))`.
            "Panharmonicon" => StaticMode::DoubleTriggers {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: TargetFilter::Typed(TypedFilter::new(TypeFilter::AnyOf(vec![
                        TypeFilter::Artifact,
                        TypeFilter::Creature,
                    ]))),
                    entrant: CausingObject::Any,
                },
            },
            "IgnoreHexproof" => StaticMode::IgnoreHexproof,
            "GraveyardCastPermission" => StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::OncePerTurn,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            },
            s if s.starts_with("GraveyardCastPermission(") => {
                let inner = s
                    .strip_prefix("GraveyardCastPermission(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or("");
                let parts = inner.split(',').collect::<Vec<_>>();
                if let [pm, freq, rest @ ..] = parts.as_slice() {
                    StaticMode::GraveyardCastPermission {
                        play_mode: pm.parse().unwrap_or(CardPlayMode::Cast),
                        frequency: freq.parse().unwrap_or(CastFrequency::OncePerTurn),
                        graveyard_destination_replacement: rest
                            .contains(&"exile_on_graveyard")
                            .then_some(Zone::Exile),
                        // CR 601.2f: the extra_cost payload is preserved through
                        // serde, not the FromStr round-trip, so FromStr defaults
                        // to None.
                        extra_cost: None,
                        enters_with_counter: None,
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        required_cast_keyword: None,
                        pool: if rest.contains(&"pool=any_graveyard") {
                            GraveyardPermissionPool::AnyGraveyard
                        } else {
                            GraveyardPermissionPool::OwnGraveyard
                        },
                        cast_limit: if rest.contains(&"single") {
                            PermissionCastLimit::Single
                        } else {
                            PermissionCastLimit::Unlimited
                        },
                        mana_spend_permission: if rest.contains(&"anymana") {
                            Some(crate::types::ability::ManaSpendPermission::AnyTypeOrColor)
                        } else if rest.contains(&"anycolor") {
                            Some(crate::types::ability::ManaSpendPermission::AnyColor)
                        } else {
                            None
                        },
                        enters_modifications: Default::default(),
                    }
                } else {
                    StaticMode::GraveyardCastPermission {
                        frequency: CastFrequency::OncePerTurn,
                        play_mode: CardPlayMode::Cast,
                        graveyard_destination_replacement: None,
                        extra_cost: None,
                        enters_with_counter: None,
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        required_cast_keyword: None,
                        pool: GraveyardPermissionPool::OwnGraveyard,
                        cast_limit: PermissionCastLimit::Unlimited,
                        mana_spend_permission: None,
                        enters_modifications: Default::default(),
                    }
                }
            }
            // CR 401.5 + CR 118.9: Top-of-library cast permission. The Display
            // form omits the alt_cost payload (it's preserved through serde,
            // not the FromStr round-trip), so FromStr defaults alt_cost to None.
            "TopOfLibraryCastPermission" => StaticMode::TopOfLibraryCastPermission {
                library: ControllerRef::You,
                mana_spend_permission: None,
                play_mode: CardPlayMode::Cast,
                frequency: CastFrequency::Unlimited,
                alt_cost: None,
                enters_modifications: Default::default(),
            },
            s if s.starts_with("TopOfLibraryCastPermission(") => {
                // Display form: "TopOfLibraryCastPermission(<play_mode>
                // [,freq=<frequency>][,alt_cost])". The first segment is
                // positional; the tagged freq= segment and the "alt_cost"
                // marker are present only when non-default, so the historical
                // 1-/2-segment forms round-trip unchanged.
                let inner = s
                    .strip_prefix("TopOfLibraryCastPermission(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or("");
                if let Some(payload) = inner.strip_prefix("data=") {
                    return Ok(serde_json::from_str(payload).map_or_else(
                        |_| StaticMode::Other(s.to_owned()),
                        |(play_mode, frequency, library, mana_spend_permission, alt_cost)| {
                            StaticMode::TopOfLibraryCastPermission {
                                play_mode,
                                frequency,
                                library,
                                mana_spend_permission,
                                alt_cost,
                                enters_modifications: Default::default(),
                            }
                        },
                    ));
                }
                let mut parts = inner.split(',');
                let play_mode = parts
                    .next()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(CardPlayMode::Cast);
                let frequency = parts
                    .clone()
                    .find_map(|p| p.strip_prefix("freq="))
                    .and_then(|f| f.parse().ok())
                    .unwrap_or(CastFrequency::Unlimited);
                StaticMode::TopOfLibraryCastPermission {
                    library: ControllerRef::You,
                    mana_spend_permission: None,
                    play_mode,
                    frequency,
                    // CR 118.9: the alt_cost payload is preserved through serde,
                    // not the FromStr round-trip, so FromStr defaults to None.
                    alt_cost: None,
                    enters_modifications: Default::default(),
                }
            }
            // CR 702.170a grant + CR 702.170f permission markers; both nullary —
            // the scope rides `StaticDefinition.affected`, so there is no Display
            // payload to parse.
            "TopOfLibraryHasPlot" => StaticMode::TopOfLibraryHasPlot,
            "TopOfLibraryPlotPermission" => StaticMode::TopOfLibraryPlotPermission,
            "CastFromHandFree" => StaticMode::CastFromHandFree {
                frequency: CastFrequency::Unlimited,
                origin: CastFreeOrigin::Hand,
            },
            s if s.starts_with("CastFromHandFree(") => {
                let inner = s
                    .strip_prefix("CastFromHandFree(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or("unlimited");
                let mut parts = inner.split(',');
                let freq = parts.next().unwrap_or("unlimited");
                let origin = parts
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(CastFreeOrigin::Hand);
                StaticMode::CastFromHandFree {
                    frequency: freq.parse().unwrap_or(CastFrequency::Unlimited),
                    origin,
                }
            }
            "ExileCastPermission" => StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::ThisTurn,
                timing: ExileCastTiming::AnyTime,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            s if s.starts_with("ExileCastPermission(") => {
                // Display form: "ExileCastPermission(<play_mode>,<frequency>[,free]
                // [,pool=<scope>][,timing=<scope>])". The first two segments are
                // positional; the optional "free" cost marker and the tagged
                // pool=/timing= segments are present only when non-default, so
                // the historical 2-/3-segment Maralen forms round-trip unchanged.
                let inner = s
                    .strip_prefix("ExileCastPermission(")
                    .and_then(|s| s.strip_suffix(')'))
                    .unwrap_or("");
                let mut parts = inner.split(',');
                let play_mode = parts
                    .next()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(CardPlayMode::Cast);
                let frequency = parts
                    .next()
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(CastFrequency::Unlimited);
                let mut cost = ExileCastCost::PayNormalCost;
                let mut pool = ExileCardPool::ThisTurn;
                let mut timing = ExileCastTiming::AnyTime;
                let mut mana_spend_permission = None;
                let mut grants_flash = false;
                let mut grantee = ExileCastGrantee::SourceController;
                for seg in parts {
                    if seg == "free" {
                        cost = ExileCastCost::WithoutPayingManaCost;
                    } else if seg == "anymana" {
                        // CR 609.4b: any-type-mana spend concession.
                        mana_spend_permission =
                            Some(crate::types::ability::ManaSpendPermission::AnyTypeOrColor);
                    } else if seg == "anycolor" {
                        // CR 609.4b: any-color-only spend concession.
                        mana_spend_permission =
                            Some(crate::types::ability::ManaSpendPermission::AnyColor);
                    } else if seg == "flash" {
                        // CR 601.3b: cast-as-though-flash concession.
                        grants_flash = true;
                    } else if let Some(scope) = seg.strip_prefix("pool=") {
                        if let Ok(p) = scope.parse() {
                            pool = p;
                        }
                    } else if let Some(scope) = seg.strip_prefix("timing=") {
                        if let Ok(t) = scope.parse() {
                            timing = t;
                        }
                    } else if let Some(scope) = seg.strip_prefix("grantee=") {
                        if let Ok(g) = scope.parse() {
                            grantee = g;
                        }
                    }
                    // CR 118.9 + CR 601.2f: the extra_cost payload rides on serde,
                    // not the Display round-trip — the "extra_cost=<mode>" marker
                    // is diagnostic-only, so FromStr defaults the field to None.
                }
                StaticMode::ExileCastPermission {
                    frequency,
                    play_mode,
                    cost,
                    pool,
                    timing,
                    mana_spend_permission,
                    grants_flash,
                    extra_cost: None,
                    enters_with_counter: None,
                    grantee,
                }
            }
            "CantBeCountered" => StaticMode::CantBeCountered,
            "CantBeCopied" => StaticMode::CantBeCopied,
            "CantEnterBattlefieldFrom" => StaticMode::CantEnterBattlefieldFrom,
            // Tier 1
            "CantBeBlocked" => StaticMode::CantBeBlocked,
            "Protection" => StaticMode::Protection,
            "Indestructible" => StaticMode::Indestructible,
            "CantBeDestroyed" => StaticMode::CantBeDestroyed,
            // CR 701.19c: "[Permanent] can't be regenerated."
            "CantBeRegenerated" => StaticMode::CantBeRegenerated,
            // CR 701.32a + CR 904.9: "Schemes can't be set in motion."
            "CantSetSchemeInMotion" => StaticMode::CantSetSchemeInMotion,
            "FlashBack" => StaticMode::FlashBack,
            "Shroud" => StaticMode::Shroud,
            "Hexproof" => StaticMode::Hexproof,
            "Vigilance" => StaticMode::Vigilance,
            "Menace" => StaticMode::Menace,
            "Reach" => StaticMode::Reach,
            "Flying" => StaticMode::Flying,
            "Trample" => StaticMode::Trample,
            "Deathtouch" => StaticMode::Deathtouch,
            "Lifelink" => StaticMode::Lifelink,
            // Tier 2
            "CantTap" => StaticMode::CantTap,
            "CantUntap" => StaticMode::CantUntap,
            "MustBeBlocked" => StaticMode::MustBeBlocked { by: None },
            "CantPhaseIn" => StaticMode::CantPhaseIn,
            "MustBeBlockedByAll" => StaticMode::MustBeBlockedByAll { blockers: None },
            "Goaded" => StaticMode::Goaded,
            "MustAttackAwayFromSource" => StaticMode::MustAttackAwayFromSource,
            "CombatAlone(Attack,NeedsCompanion)" => StaticMode::CombatAlone {
                action: CombatAloneAction::Attack,
                requirement: CombatAloneRequirement::NeedsCompanion,
            },
            "CombatAlone(Block,NeedsCompanion)" => StaticMode::CombatAlone {
                action: CombatAloneAction::Block,
                requirement: CombatAloneRequirement::NeedsCompanion,
            },
            "CombatAlone(Attack,MustBeSole)" => StaticMode::CombatAlone {
                action: CombatAloneAction::Attack,
                requirement: CombatAloneRequirement::MustBeSole,
            },
            "CantCrew" => StaticMode::CantCrew,
            "MayLookAtTopOfLibrary" => StaticMode::MayLookAtTopOfLibrary {
                library: ControllerRef::You,
            },
            s if s.starts_with("MayLookAtTopOfLibrary(") => s
                .strip_prefix("MayLookAtTopOfLibrary(")
                .and_then(|s| s.strip_suffix(')'))
                .and_then(|payload| serde_json::from_str(payload).ok())
                .map_or_else(
                    || StaticMode::Other(s.to_owned()),
                    |library| StaticMode::MayLookAtTopOfLibrary { library },
                ),
            "MayLookAtFaceDown" => StaticMode::MayLookAtFaceDown,
            "CantBeTurnedFaceUp" => StaticMode::CantBeTurnedFaceUp,
            // Tier 3
            "MayChooseNotToUntap" => StaticMode::MayChooseNotToUntap,
            // AdditionalLandDrop is parameterized — parsed in the `other` branch below
            "EmblemStatic" => StaticMode::EmblemStatic,
            "BlockRestriction" => StaticMode::BlockRestriction {
                filter: block_only_creatures_with_flying_filter(),
            },
            "NoMaximumHandSize" => StaticMode::NoMaximumHandSize,
            s if s.starts_with("MaximumHandSize(") => {
                // MaximumHandSize is data-carrying; FromStr round-trip not required.
                // Display output is for diagnostics only.
                StaticMode::Other(s.to_string())
            }
            "MayPlayAdditionalLand" => StaticMode::MayPlayAdditionalLand,
            "CantWinTheGame" => StaticMode::CantWinTheGame,
            "CantLoseTheGame" => StaticMode::CantLoseTheGame,
            "LegendRuleDoesntApply" => StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            },
            "ZeroLoyaltyGraveyardExemption" => StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLoyalty,
            },
            "ZeroLifeLossExemption" => StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLife,
            },
            "EmptyLibraryDrawLossExemption" => StaticMode::RuleModExemption {
                action: RuleModExemptionAction::EmptyLibraryDraw,
            },
            "CanAttackWithDefender" => StaticMode::CanAttackWithDefender,
            // CR 509.1b + CR 609.4 + CR 702.14c: bare form = all-landwalk canceller.
            "IgnoreLandwalkForBlocking" => {
                StaticMode::IgnoreLandwalkForBlocking { qualifier: None }
            }
            "CanActivateAbilitiesAsThoughHaste" => StaticMode::CanActivateAbilitiesAsThoughHaste,
            "CanBlockShadow" => StaticMode::CanBlockShadow,
            "CanBlockWhileTapped" => StaticMode::CanBlockWhileTapped,
            s if s.starts_with("StepEndUnspentMana(") => StaticMode::Other(s.to_string()),
            "UnspentManaLossCausesLifeLoss" => StaticMode::UnspentManaLossCausesLifeLoss,
            "WinFirstCoinFlipSetEachTurn" => StaticMode::WinFirstCoinFlipSetEachTurn,
            "UntapsDuringEachOtherPlayersUntapStep" => {
                StaticMode::UntapsDuringEachOtherPlayersUntapStep
            }
            "DrawsDuringEachOtherPlayersDrawStep" => {
                StaticMode::DrawsDuringEachOtherPlayersDrawStep
            }
            // CR 701.38d: "While voting, you may vote an additional time."
            "GrantsExtraVote" => StaticMode::GrantsExtraVote,
            // CR 701.55c: "If an opponent would face a villainous choice, they
            // face that choice an additional time." (The Valeyard)
            "GrantsExtraVillainousChoice" => StaticMode::GrantsExtraVillainousChoice,
            // Parameterized
            other => {
                if let Some(inner) = other
                    .strip_prefix("CantBeTargeted(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // An unknown scope is preserved as `Other` rather than
                    // widened to the strongest (`AllPlayers`) rule.
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantBeTargeted { who, by: None });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantDraw(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantDraw { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("DrawFromBottom(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::DrawFromBottom { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantBeCast(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantBeCast { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantCastFrom(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 601.3 + CR 109.5: Round-trip of the scope identifier;
                    // the prohibited-zone list is data-carrying (`affected`).
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantCastFrom { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantBeActivated(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 602.5: Round-trip of the parameterized form is diagnostic-only;
                    // `source_filter` is data-carrying and defaults to `SelfRef`.
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantBeActivated {
                            who,
                            source_filter: TargetFilter::SelfRef,
                            // CR 605.1a: Display round-trip is diagnostic-only; the
                            // exemption field is data-carrying and defaults to `None`.
                            exemption: ActivationExemption::None,
                            // CR 606.2: Display round-trip is diagnostic-only; the
                            // kind field is data-carrying and defaults to `None`.
                            kind: None,
                        });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantSearchLibrary(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let (scope, subject) = inner
                        .strip_suffix(",cause_controller")
                        .map_or((inner, SearchProhibitionSubject::Searcher), |scope| {
                            (scope, SearchProhibitionSubject::CauseController)
                        });
                    if let Ok(cause) = ProhibitionScope::from_str(scope) {
                        return Ok(StaticMode::CantSearchLibrary { cause, subject });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("RestrictLibrarySearchToTop(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 701.23f + CR 614.1a: Round-trip of scope + count.
                    if let Some((who_str, count_str)) = inner.split_once(',') {
                        if let (Ok(who), Ok(count)) = (
                            ProhibitionScope::from_str(who_str),
                            count_str.parse::<u32>(),
                        ) {
                            return Ok(StaticMode::RestrictLibrarySearchToTop { who, count });
                        }
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("ControlPlayersDuringOwnLibrarySearch(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 724.5: Round-trip of the controlled-player scope.
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::ControlPlayersDuringOwnLibrarySearch { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantCauseSacrificeOrExile(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 603.2 + CR 609.3: Round-trip of the scope identifier.
                    if let Ok(cause) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::CantCauseSacrificeOrExile { cause });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if other.starts_with("CantCauseForcedAction(") {
                    // CR 701.9a + CR 701.21a: Data-carrying — `actions` has no
                    // `CostCategory` FromStr inverse, so round-trip preserves the
                    // discriminant only. Mirrors SuppressTriggers.
                    return Ok(StaticMode::Other(other.to_string()));
                } else if other.starts_with("SuppressTriggers(") {
                    // CR 603.2g: Data-carrying — round-trip preserves discriminant only.
                    // Callers that need the full filter/events read from the typed field.
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CountsAsNamed(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // Odyssey Burst-cycle graveyard name alias (CR 201.2a).
                    return Ok(StaticMode::CountsAsNamed {
                        name: inner.to_string(),
                    });
                } else if other.starts_with("EntersWithAdditionalCounters(") {
                    // CR 614.1c: Data-carrying (CounterType + count). The Display
                    // form uses the Debug rendering of `CounterType`, which has no
                    // FromStr inverse; round-trip is diagnostic-only and callers
                    // read the typed field. Mirrors MaximumHandSize / SuppressTriggers.
                    return Ok(StaticMode::Other(other.to_string()));
                } else if other.starts_with("CountersCantBeRemoved(") {
                    // CR 122.1d: Data-carrying (CounterType). Same diagnostic-only
                    // round-trip as EntersWithAdditionalCounters above.
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantCastDuring(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Some((who_str, when_str)) = inner.split_once(',') {
                        if let (Ok(who), Ok(when)) = (
                            ProhibitionScope::from_str(who_str),
                            CastingProhibitionCondition::from_str(when_str),
                        ) {
                            return Ok(StaticMode::CantCastDuring { who, when });
                        }
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("CantActivateDuring(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 602.5 + CR 117.1b: Round-trip preserves the (who, when) axes;
                    // `exemption` is data-carrying and defaults to `None` (mirrors the
                    // `CantBeActivated` round-trip above — diagnostic-only).
                    if let Some((who_str, when_str)) = inner.split_once(',') {
                        if let (Ok(who), Ok(when)) = (
                            ProhibitionScope::from_str(who_str),
                            CastingProhibitionCondition::from_str(when_str),
                        ) {
                            return Ok(StaticMode::CantActivateDuring {
                                who,
                                when,
                                exemption: ActivationExemption::None,
                            });
                        }
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("PerTurnCastLimit(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Some((who_str, max_str)) = inner.split_once(',') {
                        if let (Ok(who), Ok(max)) =
                            (ProhibitionScope::from_str(who_str), max_str.parse::<u32>())
                        {
                            return Ok(StaticMode::PerTurnCastLimit {
                                who,
                                max,
                                spell_filter: None,
                            });
                        }
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(inner) = other
                    .strip_prefix("PerTurnDrawLimit(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Some((who_str, max_str)) = inner.split_once(',') {
                        if let (Ok(who), Ok(max)) =
                            (ProhibitionScope::from_str(who_str), max_str.parse::<u32>())
                        {
                            return Ok(StaticMode::PerTurnDrawLimit { who, max });
                        }
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(rest) = other.strip_prefix("CantBeBlockedExceptBy:Min:") {
                    match rest.parse::<u32>() {
                        Ok(min) => StaticMode::CantBeBlockedExceptBy {
                            kind: BlockExceptionKind::MinBlockers { min },
                        },
                        Err(_) => StaticMode::Other(other.to_string()),
                    }
                } else if let Some(rest) = other.strip_prefix("ExtraBlockers(") {
                    let rest = rest.strip_suffix(')').unwrap_or(rest);
                    if rest == "any" {
                        StaticMode::ExtraBlockers { count: None }
                    } else {
                        StaticMode::ExtraBlockers {
                            count: rest.parse().ok(),
                        }
                    }
                } else if let Some(rest) = other.strip_prefix("RevealTopOfLibrary(") {
                    let rest = rest.strip_suffix(')').unwrap_or(rest);
                    StaticMode::RevealTopOfLibrary {
                        all_players: rest == "all",
                    }
                } else if let Some(inner) = other
                    .strip_prefix("RevealHand(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    if let Ok(who) = ProhibitionScope::from_str(inner) {
                        return Ok(StaticMode::RevealHand { who });
                    }
                    return Ok(StaticMode::Other(other.to_string()));
                } else if let Some(rest) = other.strip_prefix("AdditionalLandDrop(") {
                    let rest = rest.strip_suffix(')').unwrap_or(rest);
                    StaticMode::AdditionalLandDrop {
                        count: rest.parse().unwrap_or(1),
                    }
                } else if let Some(inner) = other
                    .strip_prefix("CastWithKeyword(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let keyword = Keyword::from_str(inner).unwrap();
                    StaticMode::CastWithKeyword { keyword }
                } else if let Some(inner) = other
                    .strip_prefix("IgnoreLandwalkForBlocking(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    // CR 509.1b + CR 609.4 + CR 702.14c: parameterized form carries
                    // the canonical capitalized land subtype (e.g. "Swamp").
                    StaticMode::IgnoreLandwalkForBlocking {
                        qualifier: Some(inner.to_string()),
                    }
                } else if let Some(inner) = other
                    .strip_prefix("SkipStep(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let step = match inner {
                        "Draw" => Phase::Draw,
                        "Untap" => Phase::Untap,
                        "Upkeep" => Phase::Upkeep,
                        _ => return Ok(StaticMode::Other(other.to_string())),
                    };
                    StaticMode::SkipStep { step }
                } else {
                    StaticMode::Other(other.to_string())
                }
            }
        };
        Ok(mode)
    }
}

fn parse_static_mode_u32_arg(s: &str, prefix: &str) -> Option<u32> {
    s.strip_prefix(prefix)?
        .strip_prefix('(')?
        .strip_suffix(')')?
        .parse()
        .ok()
}

/// Round-trip the `MaxAttackersEachCombat(max[,Controller|ThisPermanent])`
/// Display form back to its `(max, defender)` arguments. Mirrors the three
/// `fmt::Display` branches.
fn parse_max_attackers_each_combat_args(s: &str) -> Option<(u32, Option<AttackDefenderScope>)> {
    let args = s
        .strip_prefix("MaxAttackersEachCombat")?
        .strip_prefix('(')?
        .strip_suffix(')')?;
    match args.split_once(',') {
        None => Some((args.parse().ok()?, None)),
        Some((max, "Controller")) => {
            Some((max.parse().ok()?, Some(AttackDefenderScope::Controller)))
        }
        Some((max, "ThisPermanent")) => {
            Some((max.parse().ok()?, Some(AttackDefenderScope::ThisPermanent)))
        }
        Some(_) => None,
    }
}

/// CR 509.1b: Canonical attacker filter for "can block only creatures with flying."
pub fn block_only_creatures_with_flying_filter() -> TargetFilter {
    use super::ability::{FilterProp, TypedFilter};
    TargetFilter::Typed(
        TypedFilter::creature().properties(vec![FilterProp::WithKeyword {
            value: Keyword::Flying,
        }]),
    )
}

/// Forward-compatible deserializer for `StaticMode` fields in persisted JSON
/// (card-data.json). Handles the common case where a new unit-variant is added
/// to the engine but an older WASM binary tries to load card data that contains
/// that variant: instead of a hard error, the variant is silently mapped to
/// `StaticMode::Other(name)` and the card continues to load.
///
/// Usage: `#[serde(deserialize_with = "crate::types::statics::deserialize_static_mode_fwd")]`
///
/// # How it avoids infinite recursion
/// For both string and object values, the function delegates to
/// `serde_json::from_value::<StaticMode>`, which invokes the **derived**
/// `StaticMode::Deserialize` impl — not this field-level helper. For unknown
/// unit variants (string values that the derived impl rejects), the fallback
/// wraps the raw string in `Other(s)`. No cycle is possible.
///
/// # Why not `FromStr`?
/// `FromStr` for `StaticMode` does not enumerate every unit variant by its
/// exact Rust identifier (it's a separate parser for human-facing strings).
/// Using `FromStr` would map known variants like `"Flying"` to
/// `Other("Flying")` whenever they aren't explicitly listed,
/// breaking coverage and registry lookups for those cards.
pub fn deserialize_static_mode_fwd<'de, D>(d: D) -> Result<StaticMode, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: serde_json::Value = serde_json::Value::deserialize(d)?;
    match raw {
        serde_json::Value::String(ref s) => {
            // Unit variant path. Handle legacy cost-modify unit variants first.
            if let Some(mode) = deserialize_legacy_cost_modify_string(s) {
                return Ok(mode);
            }
            if s == "MayLookAtTopOfLibrary" {
                return Ok(StaticMode::MayLookAtTopOfLibrary {
                    library: ControllerRef::You,
                });
            }
            if s == "BlockRestriction" {
                return Ok(StaticMode::BlockRestriction {
                    filter: block_only_creatures_with_flying_filter(),
                });
            }
            // CR 702.18a + CR 115.1: released writers persisted the blanket
            // targeting prohibition as the bare unit string "CantBeTargeted",
            // which the struct variant's derive cannot read. Restore it as the
            // blanket (`AllPlayers`) prohibition it always meant so a saved
            // copy token keeps an executable restriction instead of an inert
            // `Other`. The persisted `affected` filter is deliberately NOT
            // re-derived. That is an application save-compatibility decision:
            // the migration repairs only the mode the released writer could not
            // round-trip and leaves the rest of the saved game as it was, so an
            // old copy of Silent Gravestone still protects only itself, as it
            // did when saved. No CR rule requires keeping the released parser's
            // erroneous subject; the card's Oracle text protects "Cards in
            // graveyards".
            if s == "CantBeTargeted" {
                return Ok(StaticMode::CantBeTargeted {
                    who: ProhibitionScope::AllPlayers,
                    by: None,
                });
            }
            // Legacy definitions/saves persisted the two SBA-exemption modes as bare
            // unit-variant strings. Restore each to its concrete action; the object
            // form {"RuleModExemption":{"action":"..."}} falls through to the derived
            // deserializer in the `other` branch, and unknown strings still fall back
            // to Other(s) below.
            if s == "LegendRuleDoesntApply" {
                return Ok(StaticMode::RuleModExemption {
                    action: RuleModExemptionAction::LegendRule,
                });
            }
            if s == "ZeroLoyaltyGraveyardExemption" {
                return Ok(StaticMode::RuleModExemption {
                    action: RuleModExemptionAction::ZeroLoyalty,
                });
            }
            // Try the derived deserializer so all known unit variants
            // (e.g. "CantTap", "Flying", …) round-trip correctly. Struct/
            // parameterized variants (e.g. the now-struct `SpendManaAsAnyColor`)
            // are serialized as objects; a bare string for them legitimately
            // falls through to `Other(s)` below.
            // If the derived impl rejects the string (unknown variant from a newer
            // engine build), fall back to Other(s) so the card still loads.
            match serde_json::from_value::<StaticMode>(serde_json::Value::String(s.clone())) {
                Ok(mode) => Ok(mode),
                Err(_) => Ok(StaticMode::Other(s.clone())),
            }
        }
        other => {
            if other
                .get("CantSearchLibrary")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|fields| !fields.contains_key("subject"))
            {
                return Err(serde::de::Error::custom(
                    "RESTORE_INCOMPATIBLE_SEARCH_PROHIBITION: Incompatible CantSearchLibrary definition: required field `subject` is missing",
                ));
            }
            if let Some(mode) = deserialize_legacy_modify_cost_object(&other) {
                return mode.map_err(serde::de::Error::custom);
            }
            // Data-carrying variant path. Delegate to the derived Deserialize
            // which handles all struct/newtype variants correctly.
            serde_json::from_value::<StaticMode>(other).map_err(serde::de::Error::custom)
        }
    }
}

/// Write-side counterpart to [`deserialize_static_mode_fwd`] for persisted
/// `mode` fields: emits the legacy bare-string names for the two
/// rule-modification SBA exemption actions that had one, so existing
/// saves/fixtures and readers that predate the parameterization keep the same
/// JSON shape. All other modes delegate to the derived `StaticMode` serializer.
///
/// Usage: `#[serde(serialize_with = "crate::types::statics::serialize_static_mode_compat")]`
pub fn serialize_static_mode_compat<S>(mode: &StaticMode, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match mode {
        StaticMode::RuleModExemption { action } => match action {
            RuleModExemptionAction::LegendRule => serializer.serialize_str("LegendRuleDoesntApply"),
            RuleModExemptionAction::ZeroLoyalty => {
                serializer.serialize_str("ZeroLoyaltyGraveyardExemption")
            }
            RuleModExemptionAction::ZeroLife | RuleModExemptionAction::EmptyLibraryDraw => {
                mode.serialize(serializer)
            }
        },
        other => other.serialize(serializer),
    }
}

fn deserialize_legacy_cost_modify_string(s: &str) -> Option<StaticMode> {
    let mode = match s {
        "ReduceCost" => CostModifyMode::Reduce,
        "RaiseCost" => CostModifyMode::Raise,
        "MinimumCost" => CostModifyMode::Minimum,
        _ => return None,
    };
    Some(StaticMode::ModifyCost {
        mode,
        amount: ManaCost::zero(),
        spell_filter: None,
        dynamic_count: None,
        reach: CostReductionReach::SpillsToGeneric,
    })
}

#[derive(Deserialize)]
struct LegacyModifyCostPayload {
    #[serde(default)]
    amount: ManaCost,
    #[serde(default)]
    spell_filter: Option<TargetFilter>,
    #[serde(
        default,
        deserialize_with = "super::ability::deserialize_optional_quantity_ref_compat"
    )]
    dynamic_count: Option<QuantityRef>,
    /// CR 118.7b: absent in every legacy payload (the axis postdates this
    /// shape), so it defaults to the rules-default spillover.
    #[serde(default)]
    reach: CostReductionReach,
}

fn deserialize_legacy_modify_cost_object(
    raw: &serde_json::Value,
) -> Option<serde_json::Result<StaticMode>> {
    let map = raw.as_object()?;
    if map.len() != 1 {
        return None;
    }

    let (name, payload) = map.iter().next()?;
    let mode = match name.as_str() {
        "ReduceCost" => CostModifyMode::Reduce,
        "RaiseCost" => CostModifyMode::Raise,
        "MinimumCost" => CostModifyMode::Minimum,
        _ => return None,
    };

    Some(
        serde_json::from_value::<LegacyModifyCostPayload>(payload.clone()).map(|payload| {
            StaticMode::ModifyCost {
                mode,
                amount: payload.amount,
                spell_filter: payload.spell_filter,
                dynamic_count: payload.dynamic_count,
                reach: payload.reach,
            }
        }),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn library_look_mode_loads_legacy_and_explicit_owner() {
        #[derive(Deserialize)]
        struct PersistedMode {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }

        let legacy: PersistedMode =
            serde_json::from_str(r#"{"mode":"MayLookAtTopOfLibrary"}"#).unwrap();
        assert_eq!(
            legacy.mode,
            StaticMode::MayLookAtTopOfLibrary {
                library: ControllerRef::You
            },
        );
        let explicit: PersistedMode = serde_json::from_str(
            r#"{"mode":{"MayLookAtTopOfLibrary":{"library":{"SpecificPlayer":{"id":1}}}}}"#,
        )
        .unwrap();
        assert_eq!(
            explicit.mode,
            StaticMode::MayLookAtTopOfLibrary {
                library: ControllerRef::SpecificPlayer { id: PlayerId(1) },
            },
        );
        assert_eq!(
            explicit.mode.to_string().parse::<StaticMode>().unwrap(),
            explicit.mode
        );
        let play = StaticMode::TopOfLibraryCastPermission {
            library: ControllerRef::SpecificPlayer { id: PlayerId(1) },
            play_mode: CardPlayMode::Play,
            frequency: CastFrequency::Unlimited,
            alt_cost: None,
            mana_spend_permission: Some(ManaSpendPermission::AnyColor),
            enters_modifications: Default::default(),
        };
        assert_eq!(play.to_string().parse::<StaticMode>().unwrap(), play);
    }

    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    /// Every current `TriggerCause` shape round-trips through the deserializer, the pre-0.131
    /// unit `ControlledCreatureDealtDamage` is refused, and the entering cause's pre-filter
    /// `core_types` list decodes to the meaning it had when it was saved.
    #[test]
    fn trigger_cause_round_trips_every_shape_and_refuses_the_pre_parameterization_tag() {
        assert_eq!(
            serde_json::from_str::<TriggerCause>(
                r#"{"ControlledCreature":{"event":"DealtDamage"}}"#
            )
            .unwrap(),
            TriggerCause::ControlledCreature {
                event: ControlledCreatureEvent::DealtDamage
            }
        );
        assert!(
            serde_json::from_str::<TriggerCause>("\"ControlledCreatureDealtDamage\"").is_err(),
            "the pre-parameterization unit tag is no longer accepted"
        );
        for cause in [
            TriggerCause::Any,
            TriggerCause::EntersBattlefield {
                entrant_filter: TargetFilter::Typed(TypedFilter::land()),
                entrant: CausingObject::OtherThanDoubler,
            },
            // Traveling Chocobo: "a land or Bird you control entering".
            TriggerCause::EntersBattlefield {
                entrant_filter: TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::AnyOf(vec![
                        TypeFilter::Land,
                        TypeFilter::Subtype("Bird".to_string()),
                    ]))
                    .controller(ControllerRef::You),
                ),
                entrant: CausingObject::Any,
            },
            TriggerCause::CreatureAttacking,
            TriggerCause::CreatureDying,
            TriggerCause::ControlledCreature {
                event: ControlledCreatureEvent::DealsCombatDamageToPlayer,
            },
            TriggerCause::ControllerCastOrCopiedSpell {
                core_types: vec![super::super::card_type::CoreType::Instant],
            },
            TriggerCause::RoomEntered,
            TriggerCause::PlayerAction {
                player: crate::types::ability::PlayerRelation::Controller,
                action: PlayerCauseAction::GainedLife,
            },
            TriggerCause::PlayerAction {
                player: crate::types::ability::PlayerRelation::All,
                action: PlayerCauseAction::DrewCard,
            },
            TriggerCause::TurnedFaceUp,
            TriggerCause::BattlefieldTransition {
                enter: true,
                leave: false,
                qualifiers: vec![ZoneChangeQualifier::Supertype(
                    super::super::card_type::Supertype::Legendary,
                )],
            },
        ] {
            let json = serde_json::to_string(&cause).unwrap();
            assert_eq!(
                serde_json::from_str::<TriggerCause>(&json).unwrap(),
                cause,
                "{json}"
            );
        }
        let decode = |json: &str| serde_json::from_str::<TriggerCause>(json);
        let legacy = |json: &str, type_filter: TypeFilter, entrant: CausingObject| {
            assert_eq!(
                decode(json).unwrap(),
                TriggerCause::EntersBattlefield {
                    entrant_filter: TargetFilter::Typed(TypedFilter::new(type_filter)),
                    entrant,
                },
                "{json}"
            );
        };
        legacy(
            r#"{"EntersBattlefield":{"core_types":[]}}"#,
            TypeFilter::Permanent,
            CausingObject::Any,
        );
        legacy(
            r#"{"EntersBattlefield":{"core_types":[],"entrant":"OtherThanDoubler"}}"#,
            TypeFilter::Permanent,
            CausingObject::OtherThanDoubler,
        );
        legacy(
            r#"{"EntersBattlefield":{"core_types":["Land"]}}"#,
            TypeFilter::Land,
            CausingObject::Any,
        );
        legacy(
            r#"{"EntersBattlefield":{"core_types":["Artifact","Creature"]}}"#,
            TypeFilter::AnyOf(vec![TypeFilter::Artifact, TypeFilter::Creature]),
            CausingObject::Any,
        );
        for refused in [
            r#"{"EntersBattlefield":{}}"#,
            r#"{"EntersBattlefield":{"core_types":["Instant"]}}"#,
            r#"{"EntersBattlefield":{"core_types":[],"entrant_filter":{"type":"Any"}}}"#,
        ] {
            assert!(decode(refused).is_err(), "{refused}");
        }
    }

    // ===== ROW C — the polarity-typed deferral rule, STRUCTURAL half =====

    fn static_mode_hash(mode: &StaticMode) -> u64 {
        let mut hasher = DefaultHasher::new();
        mode.hash(&mut hasher);
        hasher.finish()
    }

    fn exile_cast_mode_with_spend_permission(
        mana_spend_permission: Option<crate::types::ability::ManaSpendPermission>,
    ) -> StaticMode {
        StaticMode::ExileCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Cast,
            cost: ExileCastCost::PayNormalCost,
            pool: ExileCardPool::Persistent,
            timing: ExileCastTiming::YourTurnOnly,
            mana_spend_permission,
            grants_flash: false,
            extra_cost: None,
            enters_with_counter: None,
            grantee: ExileCastGrantee::SourceController,
        }
    }

    /// CR 609.4b + CR 106.1a + CR 106.1b: diagnostic static strings preserve the narrow
    /// `anycolor` marker while the historical `anymana` marker remains mapped
    /// to the broader `AnyTypeOrColor` concession.
    #[test]
    fn exile_cast_permission_spend_markers_roundtrip_distinctly() {
        let any_color = exile_cast_mode_with_spend_permission(Some(
            crate::types::ability::ManaSpendPermission::AnyColor,
        ));
        let any_type_or_color = exile_cast_mode_with_spend_permission(Some(
            crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
        ));

        let any_color_text = any_color.to_string();
        let any_type_text = any_type_or_color.to_string();
        assert!(any_color_text.contains(",anycolor"), "{any_color_text}");
        assert!(any_type_text.contains(",anymana"), "{any_type_text}");
        assert_eq!(StaticMode::from_str(&any_color_text).unwrap(), any_color);
        assert_eq!(
            StaticMode::from_str(&any_type_text).unwrap(),
            any_type_or_color
        );

        let legacy_anymana =
            "ExileCastPermission(Cast,unlimited,pool=persistent,timing=your_turn_only,anymana)";
        assert_eq!(
            StaticMode::from_str(legacy_anymana).unwrap(),
            any_type_or_color,
            "the historical anymana marker must remain backward-compatible"
        );
    }

    /// CR 609.4b: custom static hashing must distinguish absent, any-color,
    /// and any-type-or-color concessions so state-analysis keys cannot collide.
    #[test]
    fn exile_cast_permission_hash_distinguishes_spend_permission() {
        let none = exile_cast_mode_with_spend_permission(None);
        let any_color = exile_cast_mode_with_spend_permission(Some(
            crate::types::ability::ManaSpendPermission::AnyColor,
        ));
        let any_type_or_color = exile_cast_mode_with_spend_permission(Some(
            crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
        ));

        assert_ne!(static_mode_hash(&none), static_mode_hash(&any_color));
        assert_ne!(
            static_mode_hash(&none),
            static_mode_hash(&any_type_or_color)
        );
        assert_ne!(
            static_mode_hash(&any_color),
            static_mode_hash(&any_type_or_color)
        );
    }

    #[test]
    fn legacy_block_restriction_string_deserializes_with_flying_filter() {
        use super::super::ability::StaticDefinition;

        let def: StaticDefinition = serde_json::from_str(
            r#"{"mode":"BlockRestriction","modifications":[],"affected":{"type":"SelfRef"}}"#,
        )
        .expect("legacy card-data unit variant");
        assert_eq!(
            def.mode,
            StaticMode::BlockRestriction {
                filter: block_only_creatures_with_flying_filter(),
            }
        );
    }

    /// CR 702.18a: the bare unit string a released writer persisted for the
    /// blanket targeting prohibition restores as the executable struct variant
    /// (not `Other`), preserving the persisted `affected` filter.
    #[test]
    fn legacy_cant_be_targeted_unit_string_restores_blanket_prohibition() {
        use super::super::ability::StaticDefinition;

        let def: StaticDefinition = serde_json::from_str(
            r#"{"mode":"CantBeTargeted","modifications":[],"affected":{"type":"SelfRef"}}"#,
        )
        .expect("released unit-form CantBeTargeted");
        assert_eq!(
            def.mode,
            StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: None,
            }
        );
        assert_eq!(def.affected, Some(TargetFilter::SelfRef));
    }

    #[test]
    fn parse_known_static_modes() {
        assert_eq!(
            StaticMode::from_str("Continuous").unwrap(),
            StaticMode::Continuous
        );
        assert_eq!(
            StaticMode::from_str("CantAttack").unwrap(),
            StaticMode::CantAttack
        );
        // CR 603.2d: Legacy "Panharmonicon" string rehydrates to the canonical
        // typed form with the Panharmonicon cause predicate.
        assert_eq!(
            StaticMode::from_str("Panharmonicon").unwrap(),
            StaticMode::DoubleTriggers {
                cause: TriggerCause::EntersBattlefield {
                    entrant_filter: crate::types::ability::TargetFilter::Typed(
                        crate::types::ability::TypedFilter::new(
                            crate::types::ability::TypeFilter::AnyOf(vec![
                                crate::types::ability::TypeFilter::Artifact,
                                crate::types::ability::TypeFilter::Creature
                            ])
                        )
                    ),
                    entrant: CausingObject::Any,
                },
            }
        );
        assert_eq!(
            StaticMode::from_str("IgnoreHexproof").unwrap(),
            StaticMode::IgnoreHexproof
        );
        // CR 701.55c: GrantsExtraVillainousChoice (The Valeyard) must round-trip
        // through Display/FromStr so card data persists the variant across the
        // WASM serde boundary, mirroring its CR 701.38d twin GrantsExtraVote.
        assert_eq!(
            StaticMode::from_str("GrantsExtraVillainousChoice").unwrap(),
            StaticMode::GrantsExtraVillainousChoice
        );
        assert_eq!(
            StaticMode::GrantsExtraVillainousChoice.to_string(),
            "GrantsExtraVillainousChoice"
        );
        assert_eq!(
            StaticMode::from_str("DrawsDuringEachOtherPlayersDrawStep").unwrap(),
            StaticMode::DrawsDuringEachOtherPlayersDrawStep
        );
        assert_eq!(
            StaticMode::DrawsDuringEachOtherPlayersDrawStep.to_string(),
            "DrawsDuringEachOtherPlayersDrawStep"
        );
    }

    #[test]
    fn parse_promoted_static_modes() {
        assert_eq!(
            StaticMode::from_str("CantBeBlocked").unwrap(),
            StaticMode::CantBeBlocked
        );
        assert_eq!(StaticMode::from_str("Flying").unwrap(), StaticMode::Flying);
        assert_eq!(
            StaticMode::from_str("MustBeBlocked").unwrap(),
            StaticMode::MustBeBlocked { by: None }
        );
        assert_eq!(
            StaticMode::from_str("NoMaximumHandSize").unwrap(),
            StaticMode::NoMaximumHandSize
        );
    }

    #[test]
    fn static_mode_as_keyword_maps_bare_keyword_modes() {
        let cases = [
            (StaticMode::Indestructible, Keyword::Indestructible),
            (StaticMode::Shroud, Keyword::Shroud),
            (StaticMode::Hexproof, Keyword::Hexproof),
            (StaticMode::Flying, Keyword::Flying),
            (StaticMode::Vigilance, Keyword::Vigilance),
            (StaticMode::Menace, Keyword::Menace),
            (StaticMode::Reach, Keyword::Reach),
            (StaticMode::Trample, Keyword::Trample),
            (StaticMode::Deathtouch, Keyword::Deathtouch),
            (StaticMode::Lifelink, Keyword::Lifelink),
        ];
        for (mode, keyword) in cases {
            assert_eq!(mode.as_keyword(), Some(keyword));
        }
        assert_eq!(StaticMode::Protection.as_keyword(), None);
        assert_eq!(StaticMode::CantBeBlocked.as_keyword(), None);
    }

    #[test]
    fn parse_unknown_static_mode() {
        assert_eq!(
            StaticMode::from_str("FakeMode").unwrap(),
            StaticMode::Other("FakeMode".to_string())
        );
    }

    #[test]
    fn display_roundtrips() {
        let modes = vec![
            // Pre-existing variants
            StaticMode::Continuous,
            StaticMode::CantAttack,
            StaticMode::AttackOnlyNeighbor,
            StaticMode::ExtraBlockers { count: None },
            StaticMode::ExtraBlockers { count: Some(1) },
            StaticMode::MaxAttackersEachCombat {
                max: 2,
                defender: None,
            },
            StaticMode::MaxAttackersEachCombat {
                max: 1,
                defender: Some(AttackDefenderScope::Controller),
            },
            StaticMode::MaxAttackersEachCombat {
                max: 1,
                defender: Some(AttackDefenderScope::ThisPermanent),
            },
            StaticMode::MaxBlockersEachCombat { max: 3 },
            StaticMode::CantBeBlockedByMoreThan { max: 2 },
            StaticMode::RevealTopOfLibrary { all_players: false },
            StaticMode::RevealTopOfLibrary { all_players: true },
            StaticMode::RevealHand {
                who: ProhibitionScope::Opponents,
            },
            StaticMode::RevealHand {
                who: ProhibitionScope::AllPlayers,
            },
            // Tier 1: keyword/evasion statics
            StaticMode::CantBeBlocked,
            StaticMode::CantBeBlockedExceptBy {
                kind: BlockExceptionKind::MinBlockers { min: 3 },
            },
            StaticMode::Protection,
            StaticMode::Indestructible,
            StaticMode::CantBeDestroyed,
            StaticMode::FlashBack,
            StaticMode::Shroud,
            StaticMode::Hexproof,
            StaticMode::Vigilance,
            StaticMode::Menace,
            StaticMode::Reach,
            StaticMode::Flying,
            StaticMode::Trample,
            StaticMode::Deathtouch,
            StaticMode::Lifelink,
            // Tier 2: rule-mod statics
            StaticMode::CanBlockWhileTapped,
            StaticMode::CantTap,
            StaticMode::CantUntap,
            StaticMode::MustBeBlocked { by: None },
            StaticMode::CantPhaseIn,
            // CR 704.5i / CR 704.5j: unified SBA-exemption actions keep their
            // legacy display names and round-trip through FromStr.
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLoyalty,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLife,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::EmptyLibraryDraw,
            },
            StaticMode::CombatAlone {
                action: CombatAloneAction::Attack,
                requirement: CombatAloneRequirement::NeedsCompanion,
            },
            StaticMode::CombatAlone {
                action: CombatAloneAction::Block,
                requirement: CombatAloneRequirement::NeedsCompanion,
            },
            StaticMode::CombatAlone {
                action: CombatAloneAction::Attack,
                requirement: CombatAloneRequirement::MustBeSole,
            },
            // CR 508.1d + CR 701.15b: nullary requirement leaf — `Display` and
            // `FromStr` must stay symmetric (Kardur, Doomscourge; Maximum
            // Carnage chapter I).
            StaticMode::MustAttackAwayFromSource,
            StaticMode::CantCrew,
            StaticMode::MayLookAtTopOfLibrary {
                library: ControllerRef::You,
            },
            // CR 702.170a grant + CR 702.170f permission — nullary plot-from-
            // library markers (Fblthp). Scope rides `StaticDefinition.affected`,
            // not the Display payload, so the bare markers round-trip cleanly.
            StaticMode::TopOfLibraryHasPlot,
            StaticMode::TopOfLibraryPlotPermission,
            StaticMode::MayLookAtFaceDown,
            StaticMode::CantBeTurnedFaceUp,
            // Tier 3: parser-produced statics
            StaticMode::MayChooseNotToUntap,
            StaticMode::AdditionalLandDrop { count: 1 },
            StaticMode::AdditionalLandDrop { count: 2 },
            StaticMode::EmblemStatic,
            StaticMode::BlockRestriction {
                filter: block_only_creatures_with_flying_filter(),
            },
            StaticMode::NoMaximumHandSize,
            StaticMode::MayPlayAdditionalLand,
            // Graveyard cast/play permissions
            StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::OncePerTurn,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            },
            StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Play,
                graveyard_destination_replacement: None,
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            },
            StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: Some(Zone::Exile),
                extra_cost: None,
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::AnyGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            },
            // CR 601.2f: Festival of Embers — graveyard cast with an additional
            // pay-life cost. NOTE: `extra_cost`-bearing variants are NOT in this
            // Display round-trip list — the `AbilityCost` payload rides on serde,
            // not Display (FromStr defaults `extra_cost` to None, mirroring
            // `TopOfLibraryCastPermission.alt_cost`). The payload round-trip is
            // covered by `serde_roundtrip` instead.
            // Cast-from-hand-free permissions (Omniscience; Zaffai).
            StaticMode::CastFromHandFree {
                frequency: CastFrequency::Unlimited,
                origin: CastFreeOrigin::Hand,
            },
            StaticMode::CastFromHandFree {
                frequency: CastFrequency::OncePerTurn,
                origin: CastFreeOrigin::Hand,
            },
            StaticMode::CastFromHandFree {
                frequency: CastFrequency::Unlimited,
                origin: CastFreeOrigin::DefaultCastPermission,
            },
            // Exile-cast permission (Maralen, Fae Ascendant).
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::OncePerTurn,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::WithoutPayingManaCost,
                pool: ExileCardPool::ThisTurn,
                timing: ExileCastTiming::AnyTime,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::ThisTurn,
                timing: ExileCastTiming::AnyTime,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            // Persistent, your-turn-only exile-play permission
            // (The Matrix of Time; Prosper/Tibalt impulse-commander class).
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Play,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::Persistent,
                timing: ExileCastTiming::YourTurnOnly,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            // CR 609.4b + CR 702.8a: Azula, Cunning Usurper — Cast mode from a
            // persistent pool, your-turn-only, granting any-type mana and flash.
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::Persistent,
                timing: ExileCastTiming::YourTurnOnly,
                mana_spend_permission: Some(
                    crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
                ),
                grants_flash: true,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            // NOTE: Valgavoth (alternative pay-life) and Dawnhand (additional
            // remove-counters) `extra_cost`-bearing exile permissions are
            // covered by `serde_roundtrip`, not this Display list — see the
            // note on `GraveyardCastPermission` above.
            // Casting prohibitions
            StaticMode::CantBeCast {
                who: ProhibitionScope::Controller,
            },
            StaticMode::CantBeCast {
                who: ProhibitionScope::Opponents,
            },
            StaticMode::CantCastDuring {
                who: ProhibitionScope::Opponents,
                when: CastingProhibitionCondition::DuringYourTurn,
            },
            StaticMode::CantCastDuring {
                who: ProhibitionScope::AllPlayers,
                when: CastingProhibitionCondition::DuringCombat,
            },
            StaticMode::CantCastDuring {
                who: ProhibitionScope::Controller,
                when: CastingProhibitionCondition::NotDuringYourTurn,
            },
            StaticMode::CantDraw {
                who: ProhibitionScope::AllPlayers,
            },
            StaticMode::CantDraw {
                who: ProhibitionScope::Opponents,
            },
            // Per-turn casting limits
            StaticMode::PerTurnCastLimit {
                who: ProhibitionScope::AllPlayers,
                max: 1,
                spell_filter: None,
            },
            StaticMode::PerTurnCastLimit {
                who: ProhibitionScope::Controller,
                max: 2,
                spell_filter: None,
            },
            // Fallback
            StaticMode::Other("Custom".to_string()),
        ];
        for mode in modes {
            let s = mode.to_string();
            assert_eq!(StaticMode::from_str(&s).unwrap(), mode);
        }
    }

    /// CR 406.2 + CR 122.1 (V-pool-type): the counter-keyed pool scope
    /// round-trips through Display/FromStr, the `Any` matcher keeps its
    /// colon-less encoding, unknown `counter:` names fall back to `Generic`
    /// (still matchable), and the historical 2-segment Maralen form keeps
    /// parsing with the `ThisTurn` default elided.
    #[test]
    fn exile_card_pool_counter_linked_round_trips() {
        use crate::types::counter::{CounterMatch, CounterType};

        let stash = ExileCardPool::CounterLinked {
            matcher: CounterMatch::OfType(CounterType::Generic("stash".to_string())),
        };
        assert_eq!(stash.to_string(), "counter:stash");
        assert_eq!(ExileCardPool::from_str(&stash.to_string()).unwrap(), stash);

        let any = ExileCardPool::CounterLinked {
            matcher: CounterMatch::Any,
        };
        assert_eq!(any.to_string(), "counter_any");
        assert_eq!(ExileCardPool::from_str("counter_any").unwrap(), any);

        // Unknown counter names stay matchable via the `Generic` fallback.
        assert_eq!(
            ExileCardPool::from_str("counter:bauble").unwrap(),
            ExileCardPool::CounterLinked {
                matcher: CounterMatch::OfType(CounterType::Generic("bauble".to_string())),
            }
        );

        // Reach-guard: the historical 2-segment Maralen form still parses with
        // the default pool elided.
        assert_eq!(
            StaticMode::from_str("ExileCastPermission(Cast,unlimited)").unwrap(),
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::ThisTurn,
                timing: ExileCastTiming::AnyTime,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: None,
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            }
        );

        // The counter-linked scope rides the `pool=` segment of the mode form.
        let mode = StaticMode::ExileCastPermission {
            frequency: CastFrequency::Unlimited,
            play_mode: CardPlayMode::Play,
            cost: ExileCastCost::PayNormalCost,
            pool: stash,
            timing: ExileCastTiming::YourTurnOnly,
            mana_spend_permission: None,
            grants_flash: false,
            extra_cost: None,
            enters_with_counter: None,
            grantee: ExileCastGrantee::SourceController,
        };
        let rendered = mode.to_string();
        assert!(
            rendered.contains("pool=counter:stash"),
            "the non-default pool must be emitted, got {rendered}"
        );
        assert_eq!(StaticMode::from_str(&rendered).unwrap(), mode);
    }

    #[test]
    fn cant_be_targeted_scope_string_round_trips_and_preserves_unknown() {
        for who in [
            ProhibitionScope::Opponents,
            ProhibitionScope::AllPlayers,
            ProhibitionScope::Controller,
            ProhibitionScope::EnchantedCreatureController,
        ] {
            let mode = StaticMode::CantBeTargeted { who, by: None };
            assert_eq!(StaticMode::from_str(&mode.to_string()).unwrap(), mode);
        }
        // Bare form stays the explicit AllPlayers rule.
        assert_eq!(
            StaticMode::from_str("CantBeTargeted").unwrap(),
            StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: None,
            }
        );
        // An unknown scope must not be widened to AllPlayers.
        assert_eq!(
            StaticMode::from_str("CantBeTargeted(bogus_scope)").unwrap(),
            StaticMode::Other("CantBeTargeted(bogus_scope)".to_string())
        );
    }

    /// The source-quality axis round-trips, and today's `by`-less JSON is unchanged.
    #[test]
    fn cant_be_targeted_source_quality_serialization() {
        use super::super::ability::FilterProp;

        let artifact = TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::Opponent);
        let nongreen = TypedFilter::default().properties(vec![FilterProp::NotColor {
            color: ManaColor::Green,
        }]);
        for (by, targeter) in [
            // Species 8472.
            (
                TargetFilter::And {
                    filters: vec![
                        TargetFilter::StackAbility {
                            controller: None,
                            tag: None,
                            kind: None,
                        },
                        TargetFilter::Typed(artifact),
                    ],
                },
                ProhibitedTargeter::AbilitiesOnly,
            ),
            // Gaea's Revenge.
            (
                TargetFilter::Typed(nongreen),
                ProhibitedTargeter::SpellsAndAbilities,
            ),
        ] {
            assert_eq!(targeting_source_quality(&by).unwrap().0, targeter);
            let mode = StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: Some(by),
            };
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(serde_json::from_str::<StaticMode>(&json).unwrap(), mode);
        }

        let unqualified = StaticMode::CantBeTargeted {
            who: ProhibitionScope::Opponents,
            by: None,
        };
        let old_json = r#"{"CantBeTargeted":{"who":"Opponents"}}"#;
        assert_eq!(serde_json::to_string(&unqualified).unwrap(), old_json);
        assert_eq!(
            serde_json::from_str::<StaticMode>(old_json).unwrap(),
            unqualified
        );
    }

    #[test]
    fn serde_roundtrip() {
        let modes = vec![
            StaticMode::Continuous,
            StaticMode::CantBeTargeted {
                who: ProhibitionScope::AllPlayers,
                by: None,
            },
            StaticMode::CantBeTargeted {
                who: ProhibitionScope::Opponents,
                by: None,
            },
            StaticMode::CantBeBlocked,
            StaticMode::Flying,
            StaticMode::MustBeBlocked { by: None },
            StaticMode::MustAttackAwayFromSource,
            StaticMode::GrantsExtraVote,
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::LegendRule,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLoyalty,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::ZeroLife,
            },
            StaticMode::RuleModExemption {
                action: RuleModExemptionAction::EmptyLibraryDraw,
            },
            // CR 118.9: data-carrying ManaCost — serde must preserve {0} and {WUBRG}.
            StaticMode::CastWithAlternativeCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::zero(),
                },
                timing_permission: None,
                frequency: CastFrequency::Unlimited,
            },
            StaticMode::CastWithAlternativeCost {
                cost: AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![
                            super::super::mana::ManaCostShard::White,
                            super::super::mana::ManaCostShard::Blue,
                            super::super::mana::ManaCostShard::Black,
                            super::super::mana::ManaCostShard::Red,
                            super::super::mana::ManaCostShard::Green,
                        ],
                        generic: 0,
                    },
                },
                timing_permission: None,
                frequency: CastFrequency::Unlimited,
            },
            // CR 118.9 + CR 601.2f: `CastExtraCost` riders ride on serde (not the
            // Display round-trip). Cover all three shapes of the building block:
            // Valgavoth alternative pay-life, Festival additional pay-life,
            // Dawnhand additional remove-counters.
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Play,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::Persistent,
                timing: ExileCastTiming::YourTurnOnly,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: Some(CastExtraCost {
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Ref {
                            qty: QuantityRef::SelfManaValue,
                        },
                    },
                    mode: CastCostMode::Alternative,
                }),
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                graveyard_destination_replacement: None,
                extra_cost: Some(CastExtraCost {
                    cost: AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: 1 },
                    },
                    mode: CastCostMode::Additional,
                }),
                enters_with_counter: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                required_cast_keyword: None,
                pool: GraveyardPermissionPool::OwnGraveyard,
                cast_limit: crate::types::statics::PermissionCastLimit::Unlimited,
                mana_spend_permission: None,
                enters_modifications: Default::default(),
            },
            StaticMode::ExileCastPermission {
                frequency: CastFrequency::Unlimited,
                play_mode: CardPlayMode::Cast,
                cost: ExileCastCost::PayNormalCost,
                pool: ExileCardPool::Persistent,
                timing: ExileCastTiming::YourTurnOnly,
                mana_spend_permission: None,
                grants_flash: false,
                extra_cost: Some(CastExtraCost {
                    cost: AbilityCost::RemoveCounter {
                        count: 3,
                        counter_type: crate::types::counter::CounterMatch::Any,
                        target: Some(TargetFilter::Any),
                        selection: crate::types::ability::CounterCostSelection::AmongObjects,
                    },
                    mode: CastCostMode::Additional,
                }),
                enters_with_counter: None,
                grantee: ExileCastGrantee::SourceController,
            },
            StaticMode::Other("Custom".to_string()),
        ];
        let json = serde_json::to_string(&modes).unwrap();
        let deserialized: Vec<StaticMode> = serde_json::from_str(&json).unwrap();
        assert_eq!(modes, deserialized);
    }

    /// CR 704.5j / CR 704.5i: the unified `RuleModExemption` mode keeps the
    /// legacy bare-string wire names for both actions on all three persisted
    /// `mode` fields, accepts the derived object form, hashes its action, and
    /// preserves the unknown-string `Other` fallback.
    ///
    /// CR 704.5a / CR 704.5b: the two loss actions have no legacy name, so they
    /// are written in the derived object form.
    #[test]
    fn rule_mod_exemption_legacy_wire_names_and_hash() {
        use super::super::ability::{
            ContinuousModification, PerpetualGrantModification, StaticDefinition,
        };

        let legend = StaticMode::RuleModExemption {
            action: RuleModExemptionAction::LegendRule,
        };
        let zero = StaticMode::RuleModExemption {
            action: RuleModExemptionAction::ZeroLoyalty,
        };
        assert_eq!(legend.to_string(), "LegendRuleDoesntApply");
        assert_eq!(zero.to_string(), "ZeroLoyaltyGraveyardExemption");
        assert_eq!(
            StaticMode::from_str("LegendRuleDoesntApply").unwrap(),
            legend
        );
        assert_eq!(
            StaticMode::from_str("ZeroLoyaltyGraveyardExemption").unwrap(),
            zero
        );
        assert_eq!(legend.kind(), StaticModeKind::RuleModExemption);
        assert_eq!(zero.kind(), StaticModeKind::RuleModExemption);

        let mut set = std::collections::HashSet::new();
        set.insert(legend.clone());
        set.insert(zero.clone());
        assert_eq!(set.len(), 2, "both actions stay distinct set members");
        assert_ne!(
            static_mode_hash(&legend),
            static_mode_hash(&zero),
            "RuleModExemption must hash its action so the two actions hash distinctly"
        );

        let zero_life = StaticMode::RuleModExemption {
            action: RuleModExemptionAction::ZeroLife,
        };
        let empty_draw = StaticMode::RuleModExemption {
            action: RuleModExemptionAction::EmptyLibraryDraw,
        };
        set.insert(zero_life.clone());
        set.insert(empty_draw.clone());
        set.insert(StaticMode::CantLoseTheGame);
        assert_eq!(set.len(), 5, "the loss actions stay distinct set members");
        let hashes: std::collections::HashSet<_> = set.iter().map(static_mode_hash).collect();
        assert_eq!(hashes.len(), 5, "the loss actions hash distinctly");

        #[derive(serde::Deserialize)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }

        for (mode, legacy_name, action_name) in [
            (legend.clone(), "LegendRuleDoesntApply", "LegendRule"),
            (zero.clone(), "ZeroLoyaltyGraveyardExemption", "ZeroLoyalty"),
        ] {
            // StaticDefinition: legacy bare-string write, bare-string read, and
            // derived object-form read.
            let def = StaticDefinition::new(mode.clone());
            let value = serde_json::to_value(&def).unwrap();
            assert_eq!(value["mode"], serde_json::json!(legacy_name));
            let back: StaticDefinition = serde_json::from_value(value).unwrap();
            assert_eq!(back.mode, mode);

            let object_wrapper: Wrapper = serde_json::from_value(serde_json::json!({
                "mode": {"RuleModExemption": {"action": action_name}}
            }))
            .unwrap();
            assert_eq!(object_wrapper.mode, mode);

            // ContinuousModification::AddStaticMode
            let modification = ContinuousModification::AddStaticMode { mode: mode.clone() };
            let value = serde_json::to_value(&modification).unwrap();
            assert_eq!(value["type"], "AddStaticMode");
            assert_eq!(value["mode"], serde_json::json!(legacy_name));
            let back: ContinuousModification = serde_json::from_value(value).unwrap();
            assert_eq!(back, modification);
            let legacy_mod: ContinuousModification = serde_json::from_value(serde_json::json!({
                "type": "AddStaticMode",
                "mode": legacy_name
            }))
            .unwrap();
            assert_eq!(legacy_mod, modification);

            // PerpetualGrantModification::AddStaticMode
            let grant = PerpetualGrantModification::AddStaticMode { mode: mode.clone() };
            let value = serde_json::to_value(&grant).unwrap();
            assert_eq!(value["type"], "AddStaticMode");
            assert_eq!(value["mode"], serde_json::json!(legacy_name));
            let back: PerpetualGrantModification = serde_json::from_value(value).unwrap();
            assert_eq!(back, grant);
            let legacy_grant: PerpetualGrantModification =
                serde_json::from_value(serde_json::json!({
                    "type": "AddStaticMode",
                    "mode": legacy_name
                }))
                .unwrap();
            assert_eq!(legacy_grant, grant);
            let object_grant: PerpetualGrantModification =
                serde_json::from_value(serde_json::json!({
                    "type": "AddStaticMode",
                    "mode": {"RuleModExemption": {"action": action_name}}
                }))
                .unwrap();
            assert_eq!(object_grant, grant);
        }

        for (mode, name, action_name) in [
            (zero_life, "ZeroLifeLossExemption", "ZeroLife"),
            (
                empty_draw,
                "EmptyLibraryDrawLossExemption",
                "EmptyLibraryDraw",
            ),
        ] {
            assert_eq!(mode.to_string(), name);
            assert_eq!(StaticMode::from_str(name).unwrap(), mode);
            assert_eq!(mode.kind(), StaticModeKind::RuleModExemption);
            let object_form = serde_json::json!({"RuleModExemption": {"action": action_name}});

            let def = StaticDefinition::new(mode.clone());
            let value = serde_json::to_value(&def).unwrap();
            assert_eq!(value["mode"], object_form);
            let back: StaticDefinition = serde_json::from_value(value).unwrap();
            assert_eq!(back.mode, mode);

            let modification = ContinuousModification::AddStaticMode { mode: mode.clone() };
            let value = serde_json::to_value(&modification).unwrap();
            assert_eq!(value["mode"], object_form);
            let back: ContinuousModification = serde_json::from_value(value).unwrap();
            assert_eq!(back, modification);

            let grant = PerpetualGrantModification::AddStaticMode { mode };
            let value = serde_json::to_value(&grant).unwrap();
            assert_eq!(value["mode"], object_form);
            let back: PerpetualGrantModification = serde_json::from_value(value).unwrap();
            assert_eq!(back, grant);
        }

        // Saves written before the loss actions existed still load.
        let broad: Wrapper =
            serde_json::from_value(serde_json::json!({"mode": "CantLoseTheGame"})).unwrap();
        assert_eq!(broad.mode, StaticMode::CantLoseTheGame);

        // Positive control: a non-exemption mode still serializes bare.
        let cant_attack = StaticDefinition::new(StaticMode::CantAttack);
        let value = serde_json::to_value(&cant_attack).unwrap();
        assert_eq!(value["mode"], serde_json::json!("CantAttack"));
        let back: StaticDefinition = serde_json::from_value(value).unwrap();
        assert_eq!(back.mode, StaticMode::CantAttack);

        // Unknown legacy strings still map to Other; Other round-trips via the hook.
        let unknown: Wrapper =
            serde_json::from_value(serde_json::json!({"mode": "FutureUnknownVariant"})).unwrap();
        assert_eq!(
            unknown.mode,
            StaticMode::Other("FutureUnknownVariant".to_string())
        );
        let custom = StaticDefinition::new(StaticMode::Other("Custom".to_string()));
        let value = serde_json::to_value(&custom).unwrap();
        assert_eq!(value["mode"], serde_json::json!({"Other": "Custom"}));
        let back: StaticDefinition = serde_json::from_value(value).unwrap();
        assert_eq!(back.mode, StaticMode::Other("Custom".to_string()));
    }

    /// Regression test for forward-compat: card-data.json produced by a newer
    /// engine (containing a unit variant the current binary doesn't know) must
    /// deserialize as `Other(name)` rather than failing hard.
    ///
    /// Simulates an old WASM reading card data that has `"GrantsExtraVote"` (or
    /// any future unit variant not yet in the enum). `deserialize_static_mode_fwd`
    /// routes the string through `FromStr`, which maps unknown names to `Other`.
    #[test]
    fn fwd_compat_unknown_unit_variant_maps_to_other() {
        #[derive(serde::Deserialize, PartialEq, Debug)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }
        // A variant name the binary wouldn't know in the pre-GrantsExtraVote world.
        let json = r#"{"mode":"FutureUnknownVariant"}"#;
        let w: Wrapper = serde_json::from_str(json).unwrap();
        assert_eq!(
            w.mode,
            StaticMode::Other("FutureUnknownVariant".to_string())
        );
        // Known variant still deserializes correctly.
        let json2 = r#"{"mode":"GrantsExtraVote"}"#;
        let w2: Wrapper = serde_json::from_str(json2).unwrap();
        assert_eq!(w2.mode, StaticMode::GrantsExtraVote);
    }

    /// CR 611.2: the grafted `Fixed` required defender serializes to the canonical
    /// tagged struct form and round-trips.
    #[test]
    fn required_defender_fixed_round_trips_tagged() {
        let d = RequiredDefender::Fixed {
            player: PlayerId(2),
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, r#"{"type":"Fixed","player":2}"#);
        let back: RequiredDefender = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }

    /// CR 604.1: the `Matching` required defender nests its `#[serde(tag="type")]`
    /// `PlayerFilter` under `filter`, so the inner `type` never collides with the
    /// outer tag — the exact serde failure a newtype variant would have hit.
    #[test]
    fn required_defender_matching_round_trips_without_tag_collision() {
        let d = RequiredDefender::Matching {
            filter: PlayerFilter::Opponent,
        };
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, r#"{"type":"Matching","filter":{"type":"Opponent"}}"#);
        let back: RequiredDefender = serde_json::from_str(&json).unwrap();
        assert_eq!(back, d);
    }

    /// Pre-`RequiredDefender` `MustAttackPlayer` snapshots stored a bare `PlayerId`
    /// integer; the custom `Deserialize` must load it as `Fixed { player }`.
    #[test]
    fn required_defender_deserializes_legacy_bare_player_id() {
        let back: RequiredDefender = serde_json::from_str("3").unwrap();
        assert_eq!(
            back,
            RequiredDefender::Fixed {
                player: PlayerId(3)
            }
        );
    }

    /// A malformed tagged object errors rather than silently defaulting.
    #[test]
    fn required_defender_rejects_malformed_tag() {
        assert!(serde_json::from_str::<RequiredDefender>(r#"{"type":"Bogus"}"#).is_err());
    }

    /// The production serde path: `MustAttackDefender` carries a
    /// `RequiredDefender`, and EVERY form must round-trip through the derived
    /// `StaticMode` (de)serialization (card-data export + game-state snapshots).
    ///
    /// `Permanent` is the one with a hand-rolled `Deserialize` on both sides —
    /// `RequiredDefender`'s custom impl plus `ObjectIncarnationRef`'s
    /// legacy-integer shim — so a missed arm in either would surface only here.
    #[test]
    fn must_attack_defender_round_trips_through_static_mode() {
        for mode in [
            StaticMode::MustAttackDefender {
                defender: RequiredDefender::Fixed {
                    player: PlayerId(1),
                },
            },
            StaticMode::MustAttackDefender {
                defender: RequiredDefender::Matching {
                    filter: PlayerFilter::Opponent,
                },
            },
            // CR 506.3 + CR 400.7: the permanent defender, pinned by incarnation.
            StaticMode::MustAttackDefender {
                defender: RequiredDefender::Permanent {
                    permanent: ObjectIncarnationRef::of(crate::types::identifiers::ObjectId(7), 3),
                },
            },
        ] {
            let json = serde_json::to_string(&mode).unwrap();
            let back: StaticMode = serde_json::from_str(&json).unwrap();
            assert_eq!(mode, back);
        }
    }

    /// Legacy `MustAttackPlayer` snapshots serialized the `player` field as a bare
    /// `PlayerId` integer; the derived `StaticMode` deser must materialize it as
    /// `Fixed { player }` via `RequiredDefender`'s back-compat `Deserialize`.
    #[test]
    fn must_attack_player_deserializes_legacy_bare_player_field() {
        let legacy = r#"{"MustAttackPlayer":{"player":1}}"#;
        let mode: StaticMode = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            mode,
            StaticMode::MustAttackDefender {
                defender: RequiredDefender::Fixed {
                    player: PlayerId(1)
                },
            }
        );
    }

    /// CR 609.4b: `SpendManaAsAnyColor` widened from a unit variant to a struct
    /// variant carrying `spell_filter: Option<TargetFilter>` (Vizier of the
    /// Menagerie spell-class scoping). This pins three serde behaviors:
    ///
    /// (a) the board-wide `None` shape serializes to the externally-tagged
    ///     struct form `{"SpendManaAsAnyColor":{}}` (the `spell_filter` field is
    ///     `skip_serializing_if = "Option::is_none"`) and round-trips;
    /// (b) the spell-filtered `Some(Typed(creature))` shape round-trips;
    /// (c) a LEGACY bare string `"SpendManaAsAnyColor"` (serialized by a
    ///     pre-widening binary that wrote a unit variant) can no longer be read
    ///     as a struct variant — the derived deserializer rejects the string and
    ///     `deserialize_static_mode_fwd` DOWNGRADES it to
    ///     `Other("SpendManaAsAnyColor")`. This is asserted explicitly so the
    ///     downgrade is documented and intentional, not a silent surprise.
    #[test]
    fn spend_mana_as_any_color_struct_serde_and_legacy_downgrade() {
        use super::super::ability::{TargetFilter, TypedFilter};

        // (a) board-wide None: exact serialized form + round-trip.
        let board_wide = StaticMode::SpendManaAsAnyColor {
            spell_filter: None,
            activation_source_filter: None,
            input_type: None,
            concession: crate::types::ability::ManaSpendPermission::AnyColor,
        };
        let json = serde_json::to_string(&board_wide).unwrap();
        assert_eq!(
            json, r#"{"SpendManaAsAnyColor":{}}"#,
            "the None shape must serialize as the externally-tagged struct form with the \
             skipped-if-None spell_filter field omitted"
        );
        let back: StaticMode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, board_wide);

        // (b) spell-filtered Some(Typed(creature)): round-trip preserves the filter.
        let filtered = StaticMode::SpendManaAsAnyColor {
            spell_filter: Some(TargetFilter::Typed(TypedFilter::creature())),
            activation_source_filter: None,
            input_type: None,
            concession: crate::types::ability::ManaSpendPermission::AnyTypeOrColor,
        };
        let json = serde_json::to_string(&filtered).unwrap();
        assert!(
            json.contains(r#""concession":"AnyTypeOrColor""#),
            "a non-default concession is written: {json}"
        );
        let back: StaticMode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, filtered, "the spell-filtered shape must round-trip");

        // (b2) a payload written before `concession` existed reads as the
        // any-color default it always meant.
        let pre_concession = json.replace(r#","concession":"AnyTypeOrColor""#, "");
        assert_ne!(pre_concession, json);
        let back: StaticMode = serde_json::from_str(&pre_concession).unwrap();
        assert_eq!(
            back,
            StaticMode::SpendManaAsAnyColor {
                spell_filter: Some(TargetFilter::Typed(TypedFilter::creature())),
                activation_source_filter: None,
                input_type: None,
                concession: crate::types::ability::ManaSpendPermission::AnyColor,
            }
        );

        let input_filtered = StaticMode::SpendManaAsAnyColor {
            spell_filter: None,
            activation_source_filter: Some(TargetFilter::SelfRef),
            input_type: Some(crate::types::mana::ManaType::Blue),
            concession: crate::types::ability::ManaSpendPermission::AnyColor,
        };
        let json = serde_json::to_string(&input_filtered).unwrap();
        assert!(json.contains(r#""input_type":"Blue""#));
        let back: StaticMode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, input_filtered);

        // (c) legacy bare string downgrades to Other through the fwd-compat path.
        #[derive(serde::Deserialize, PartialEq, Debug)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }
        let legacy = r#"{"mode":"SpendManaAsAnyColor"}"#;
        let w: Wrapper = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            w.mode,
            StaticMode::Other("SpendManaAsAnyColor".to_string()),
            "a legacy bare-string SpendManaAsAnyColor must DOWNGRADE to Other now that the \
             variant is a struct — the derived deserializer cannot read a struct variant from a \
             plain string, so deserialize_static_mode_fwd falls back to Other"
        );
    }

    #[test]
    fn fwd_compat_legacy_cost_modify_objects_map_to_modify_cost() {
        #[derive(serde::Deserialize, PartialEq, Debug)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }

        let cases = [
            ("ReduceCost", CostModifyMode::Reduce),
            ("RaiseCost", CostModifyMode::Raise),
            ("MinimumCost", CostModifyMode::Minimum),
        ];

        for (legacy_name, expected_mode) in cases {
            let json = format!(
                r#"{{"mode":{{"{legacy_name}":{{"amount":{{"type":"Cost","shards":[],"generic":2}},"spell_filter":null,"dynamic_count":null}}}}}}"#
            );
            let wrapper: Wrapper = serde_json::from_str(&json).unwrap();
            assert_eq!(
                wrapper.mode,
                StaticMode::ModifyCost {
                    mode: expected_mode,
                    amount: ManaCost::generic(2),
                    spell_filter: None,
                    dynamic_count: None,
                    reach: crate::types::statics::CostReductionReach::SpillsToGeneric,
                }
            );
        }
    }

    #[test]
    fn cost_modifiers_migrate_legacy_dynamic_aggregates_and_emit_canonical_non_null_values() {
        #[derive(serde::Deserialize)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }

        let aggregate = r#"{"type":"Aggregate","function":"Sum","property":"Power","filter":{"type":"Typed","type_filters":["Creature"],"properties":[]}}"#;
        let tracked = r#"{"type":"TrackedSetAggregate","function":"Max","property":"ManaValue","source":"TriggeringBatch"}"#;
        let current_modify = format!(
            r#"{{"ModifyCost":{{"mode":"Reduce","amount":{{"type":"Cost","shards":[],"generic":1}},"spell_filter":null,"dynamic_count":{aggregate}}}}}"#
        );
        let current_ability = format!(
            r#"{{"ReduceAbilityCost":{{"keyword":"activated","amount":2,"dynamic_count":{tracked}}}}}"#
        );
        let legacy_reduce = format!(
            r#"{{"mode":{{"ReduceCost":{{"amount":{{"type":"Cost","shards":[],"generic":3}},"spell_filter":null,"dynamic_count":{aggregate}}}}}}}"#
        );

        let modes = [
            serde_json::from_str::<StaticMode>(&current_modify).unwrap(),
            serde_json::from_str::<StaticMode>(&current_ability).unwrap(),
            serde_json::from_str::<Wrapper>(&legacy_reduce)
                .unwrap()
                .mode,
        ];

        for mode in modes {
            let dynamic_count = match &mode {
                StaticMode::ModifyCost { dynamic_count, .. }
                | StaticMode::ReduceAbilityCost { dynamic_count, .. } => dynamic_count,
                other => panic!("expected a cost modifier, got {other:?}"),
            };
            assert!(matches!(
                dynamic_count,
                Some(QuantityRef::PropertyAggregate(_))
            ));

            let canonical = serde_json::to_string(&mode).unwrap();
            assert!(canonical.contains(r#""dynamic_count":{"type":"PropertyAggregate""#));
            assert!(!canonical.contains(r#""dynamic_count":null"#));
            assert!(!canonical.contains(r#""type":"Aggregate""#));
            assert!(!canonical.contains("TrackedSetAggregate"));
        }
    }

    #[test]
    fn fwd_compat_legacy_cost_modify_strings_map_to_modify_cost() {
        #[derive(serde::Deserialize, PartialEq, Debug)]
        struct Wrapper {
            #[serde(deserialize_with = "deserialize_static_mode_fwd")]
            mode: StaticMode,
        }

        let cases = [
            ("ReduceCost", CostModifyMode::Reduce),
            ("RaiseCost", CostModifyMode::Raise),
            ("MinimumCost", CostModifyMode::Minimum),
        ];

        for (legacy_name, expected_mode) in cases {
            let json = format!(r#"{{"mode":"{legacy_name}"}}"#);
            let wrapper: Wrapper = serde_json::from_str(&json).unwrap();
            assert_eq!(
                wrapper.mode,
                StaticMode::ModifyCost {
                    mode: expected_mode,
                    amount: ManaCost::zero(),
                    spell_filter: None,
                    dynamic_count: None,
                    reach: crate::types::statics::CostReductionReach::SpillsToGeneric,
                }
            );
        }
    }

    #[test]
    fn prohibition_family_display_includes_scope() {
        // CR 602.5: CantBeActivated display carries the scope identifier.
        let mode = StaticMode::CantBeActivated {
            who: ProhibitionScope::AllPlayers,
            source_filter: TargetFilter::SelfRef,
            exemption: ActivationExemption::None,
            kind: None,
        };
        assert_eq!(mode.to_string(), "CantBeActivated(all_players)");

        // CR 701.23: Both forms round-trip with their search prohibition subject.
        for (subject, text) in [
            (
                SearchProhibitionSubject::Searcher,
                "CantSearchLibrary(opponents)",
            ),
            (
                SearchProhibitionSubject::CauseController,
                "CantSearchLibrary(opponents,cause_controller)",
            ),
        ] {
            let mode = StaticMode::CantSearchLibrary {
                cause: ProhibitionScope::Opponents,
                subject,
            };
            assert_eq!(mode.to_string(), text);
            assert_eq!(StaticMode::from_str(text).unwrap(), mode);
            let json = serde_json::to_value(&mode).unwrap();
            assert_eq!(
                json["CantSearchLibrary"]["subject"],
                serde_json::to_value(subject).unwrap(),
            );
            assert_eq!(serde_json::from_value::<StaticMode>(json).unwrap(), mode);
        }

        // CR 701.23f + CR 614.1a: RestrictLibrarySearchToTop display + FromStr
        // round-trip carries both the searcher scope and the count.
        let mode = StaticMode::RestrictLibrarySearchToTop {
            who: ProhibitionScope::Opponents,
            count: 4,
        };
        assert_eq!(mode.to_string(), "RestrictLibrarySearchToTop(opponents,4)");
        assert_eq!(
            StaticMode::from_str("RestrictLibrarySearchToTop(opponents,4)").unwrap(),
            mode
        );

        // CR 603.2g: SuppressTriggers display enumerates the event set.
        let mode = StaticMode::SuppressTriggers {
            source_filter: TargetFilter::SelfRef,
            trigger_source_filter: None,
            events: vec![SuppressedTriggerEvent::EntersBattlefield],
        };
        assert_eq!(mode.to_string(), "SuppressTriggers(EntersBattlefield)");

        let mode = StaticMode::SuppressTriggers {
            source_filter: TargetFilter::SelfRef,
            trigger_source_filter: None,
            events: vec![
                SuppressedTriggerEvent::EntersBattlefield,
                SuppressedTriggerEvent::Dies,
            ],
        };
        assert_eq!(mode.to_string(), "SuppressTriggers(EntersBattlefield+Dies)");
    }

    #[test]
    fn cant_be_activated_legacy_string_deserializes_to_self_ref() {
        // CR 602.5: The legacy unit-string `"CantBeActivated"` (from pre-widening
        // serialized data) must still parse, yielding the self-reference default.
        let parsed = StaticMode::from_str("CantBeActivated").unwrap();
        assert_eq!(
            parsed,
            StaticMode::CantBeActivated {
                who: ProhibitionScope::AllPlayers,
                source_filter: TargetFilter::SelfRef,
                exemption: ActivationExemption::None,
                kind: None,
            }
        );
    }

    #[test]
    fn ignore_landwalk_for_blocking_display_fromstr_roundtrip() {
        // CR 509.1b + CR 609.4 + CR 702.14c: round-trip the `None` (all-landwalk)
        // form and each of the five basic-land qualifier forms.
        let cases = [
            StaticMode::IgnoreLandwalkForBlocking { qualifier: None },
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some("Plains".to_string()),
            },
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some("Island".to_string()),
            },
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some("Swamp".to_string()),
            },
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some("Mountain".to_string()),
            },
            StaticMode::IgnoreLandwalkForBlocking {
                qualifier: Some("Forest".to_string()),
            },
        ];
        for case in cases {
            let s = case.to_string();
            let parsed = StaticMode::from_str(&s).unwrap();
            assert_eq!(parsed, case, "round-trip failed for {s}");
        }
    }

    #[test]
    fn static_mode_equality_with_string_comparison() {
        // Verify Display output matches the expected Forge string
        assert_eq!(StaticMode::Continuous.to_string(), "Continuous");
        assert_eq!(StaticMode::CantBlock.to_string(), "CantBlock");
        assert_eq!(StaticMode::CantBeBlocked.to_string(), "CantBeBlocked");
        assert_eq!(StaticMode::Flying.to_string(), "Flying");
        assert_eq!(
            StaticMode::Other("NewMode".to_string()).to_string(),
            "NewMode"
        );
    }

    /// C25b + C26 (#9770): a `GraveyardCastPermission` written before
    /// `enter_tapped` existed (Muldrotha's card-data shape, and a populated
    /// permission with counter, pool and destination riders) loads as
    /// `Unspecified` with its other terms intact; a permission carrying the
    /// rider round-trips.
    #[test]
    fn graveyard_cast_permission_enter_tapped_legacy_and_round_trip() {
        use super::super::zones::EtbTapState;

        let muldrotha: StaticMode = serde_json::from_str(
            r#"{"GraveyardCastPermission":{"frequency":"OncePerTurnPerPermanentType","play_mode":"Play"}}"#,
        )
        .expect("card-data shape loads");
        assert!(matches!(
            muldrotha,
            StaticMode::GraveyardCastPermission {
                frequency: CastFrequency::OncePerTurnPerPermanentType,
                enter_tapped: EtbTapState::Unspecified,
                ..
            }
        ));

        let permission = |enter_tapped: EtbTapState| StaticMode::GraveyardCastPermission {
            frequency: CastFrequency::OncePerTurn,
            play_mode: CardPlayMode::Cast,
            graveyard_destination_replacement: Some(Zone::Exile),
            extra_cost: None,
            enters_with_counter: Some(super::super::counter::CounterType::Finality),
            enter_tapped,
            required_cast_keyword: None,
            pool: GraveyardPermissionPool::AnyGraveyard,
            cast_limit: PermissionCastLimit::Unlimited,
            mana_spend_permission: None,
            enters_modifications: Default::default(),
        };
        let legacy = serde_json::to_value(permission(EtbTapState::Unspecified)).unwrap();
        let fields = legacy["GraveyardCastPermission"].as_object().unwrap();
        assert!(
            !fields.contains_key("enter_tapped"),
            "pre-field shape: {legacy}"
        );
        assert!(
            fields.contains_key("enters_with_counter")
                && fields.contains_key("pool")
                && fields.contains_key("graveyard_destination_replacement"),
            "reach guard: a populated permission, {legacy}"
        );
        let loaded: StaticMode = serde_json::from_value(legacy).unwrap();
        assert_eq!(loaded, permission(EtbTapState::Unspecified));

        let populated = permission(EtbTapState::Tapped);
        let json = serde_json::to_string(&populated).unwrap();
        assert!(json.contains("\"enter_tapped\":\"Tapped\""), "{json}");
        assert_eq!(
            serde_json::from_str::<StaticMode>(&json).unwrap(),
            populated
        );
    }
}
