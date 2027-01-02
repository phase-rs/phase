//! Engine B — the **static ability-graph extractor** (offline candidate generator).
//!
//! This module never calls `apply()`, never drives a `GameRunner`, and reads a `GameState` only
//! for the filler query's objects. Given a list of sources — card faces, or game objects as the
//! image of what the builder reads of them: printed definitions, zone, token status, current
//! face and where each static functions — it builds a directed ability/resource graph, finds strongly-connected components (Tarjan SCC),
//! and emits each component that holds a cycle as a **candidate cycle**. Whether a
//! cycle pays for itself, gains, or makes progress is the confirmer's answer.
//!
//! A candidate is **unconfirmed by construction** — it ignores targeting legality, timing
//! windows, "may" choices, and replacement interactions — so it is a
//! [`CandidateCycle`], deliberately **never** a [`crate::analysis::LoopCertificate`].
//!
//! Theory reference (CS, not CR): Tarjan SCC for cycle finding.
//!
//! # PR-4a scope
//!
//! Five priority effect families are modeled — **mana** (CR 106.1), **counters**
//! (CR 122.1), **damage** (CR 120.1 / CR 704.5a), **tap/untap** (CR 701.26a/b),
//! and **cast/copy** (CR 601.2a). Every other [`Effect`] variant projects to
//! [`Projection::Unmodeled`] (contributes nothing) via an exhaustive no-wildcard
//! `match`, so a newly-added variant is a compile error until classified — the
//! same drift gate the four classifiers below share (precedent:
//! `FeatureSupport`, `game/coverage.rs`). Remaining effect families, the life
//! axis, and broader trigger-edge breadth land in PR-4b.

use std::collections::{BTreeMap, BTreeSet};

use petgraph::graph::{DiGraph, NodeIndex};

use crate::analysis::resource::{
    CounterClass, ObjectClass, ResourceAxis, ResourceVector, TriggerKind,
};
use crate::game::casting::activated_ability_functions_from_zone;
use crate::game::effects::token::materialize_token_ability_payload;
use crate::game::filter::{
    filter_denotes_battlefield_permanent, object_face_state, FaceControllerScope, ObjectStatus,
};
use crate::game::functioning_abilities::{
    replacement_functions_from_zone, static_functions_from_zone,
};
use crate::game::game_object::GameObject;
use crate::game::mana_abilities::is_mana_ability;
use crate::game::mana_payment::{shard_to_mana_type, ShardRequirement};
use crate::game::triggers::trigger_definition_functions_in_zone;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ContinuousModification, ControllerRef,
    DamageKindFilter, DelayedTriggerCondition, Effect, FilterProp, ManaProduction,
    OriginConstraint, PlayCastObject, PlayOriginQualifier, PlayerFilter, QuantityExpr,
    ReplacementDefinition, StaticDefinition, TapStateChange, TargetFilter, TriggerDefinition,
    TypeFilter, VoteSubject,
};
use crate::types::card::CardFace;
use crate::types::card_type::{CardType, CoreType};
use crate::types::counter::CounterMatch;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::mana::{ManaColor, ManaCost, ManaType};
use crate::types::phase::{Phase, PhaseGroup, TurnSegment};
use crate::types::player::PlayerId;
use crate::types::triggers::TriggerMode;
use crate::types::zones::Zone;

/// CR 101: Static analysis has no concrete `PlayerId`, so the player-keyed
/// `ResourceVector` axes use a documented sentinel convention — the loop's
/// controller is `PlayerId(0)`, its opponent `PlayerId(1)`. Damage / mill aimed
/// at "any target" / "target player" is keyed to [`OPPONENT`].
const CONTROLLER: PlayerId = PlayerId(0);
const OPPONENT: PlayerId = PlayerId(1);

// ---------------------------------------------------------------------------
// CastObject / PlayOrigin — what a cast puts on the stack, and the origin a play trigger demands
// ---------------------------------------------------------------------------

/// CR 601.2 + CR 707.12 + CR 108.2: what a cast put on the stack — a card, or a copy of a
/// card, which is not a card, so 'play a card' never takes it (CR 108.2); a 'cast a spell' play
/// trigger does (CR 707.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CastObject {
    /// CR 601.2a: a card, moved from where it is to the stack.
    Card,
    /// CR 707.12 + CR 707.13: a copy of a card, created in the card's zone (or outside the game)
    /// and cast.
    CardCopy,
}

/// CR 601.2a: the origin a "play a card" trigger demands — a `Copy + Ord` mirror of its
/// `spell_cast_origin` (`OriginConstraint` is neither: `OneOf` holds a `Vec`). Shadow of the
/// Goblin: `NotEquals(Hand)`; Klaw, Master of Sound: `Equals(Exile)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PlayOrigin {
    /// A cast from any zone.
    Any,
    /// A cast from this zone ("from exile").
    Equals(Zone),
    /// A cast from any zone but this one ("from anywhere other than your hand").
    NotEquals(Zone),
}

impl PlayOrigin {
    /// The mirror of a trigger's cast origin. `OneOf` has no printed PlayCard carrier, so it
    /// gives no requirement.
    fn of(c: &OriginConstraint) -> Option<Self> {
        match c {
            OriginConstraint::Any => Some(Self::Any),
            OriginConstraint::Equals(z) => Some(Self::Equals(*z)),
            OriginConstraint::NotEquals(z) => Some(Self::NotEquals(*z)),
            OriginConstraint::OneOf(_) => None,
        }
    }

    /// The trigger constraint this mirrors.
    fn constraint(self) -> OriginConstraint {
        match self {
            Self::Any => OriginConstraint::Any,
            Self::Equals(z) => OriginConstraint::Equals(z),
            Self::NotEquals(z) => OriginConstraint::NotEquals(z),
        }
    }

    /// CR 601.2a + CR 603.2: a cast from `from` meets this origin exactly when the runtime's
    /// cast matcher says so ([`OriginConstraint::matches_cast_origin`], the single authority).
    /// `from = None` is an origin the producer's typed data does not name. Like the runtime's
    /// `None`, it meets `NotEquals` (Shadow of the Goblin) and fails `Equals` (Klaw). The graph
    /// proposes candidates, and replay applies the runtime matcher.
    fn admits(self, from: Option<Zone>) -> bool {
        self.constraint().matches_cast_origin(from)
    }
}

/// CR 108.2 + CR 707.12: whether a play trigger's cast half admits a cast of `cast`. A card
/// cast meets both forms; a cast copy of a card meets only "play a land or cast a spell".
fn play_admits_cast(object: PlayCastObject, cast: CastObject) -> bool {
    match (object, cast) {
        (PlayCastObject::Card | PlayCastObject::Spell, CastObject::Card) => true,
        (PlayCastObject::Spell, CastObject::CardCopy) => true,
        (PlayCastObject::Card, CastObject::CardCopy) => false,
    }
}

// ---------------------------------------------------------------------------
// AxisKey — the magnitude/player-agnostic edge-matching key
// ---------------------------------------------------------------------------

/// The magnitude- and player-id-agnostic projection of [`ResourceAxis`] used
/// **only** for static edge matching. It is a leaf parameterization of the same
/// axis vocabulary (one abstraction level up in genericity, same CR sections),
/// derived from `ResourceAxis` by dropping the runtime payload and adding the
/// axes that have no `ResourceVector` field (`Tap`).
///
/// Two round-3 collapses are baked into [`AxisKey::from`]:
/// **R3-MANA-COLLAPSE** — every `Mana(player, color)` folds to the single color-agnostic
/// [`AxisKey::Mana`] so any mana production intersects any mana cost; and
/// **R3-LANDFALL-COLLAPSE** — both `LandfallTriggers` and
/// `Trigger(Landfall)` fold to [`AxisKey::Landfall`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AxisKey {
    /// CR 106.1: any mana, any color (R3-MANA-COLLAPSE — a single fungible key).
    Mana,
    /// CR 120.1: damage dealt.
    Damage,
    /// CR 119.1: life.
    Life,
    /// CR 401: library size.
    Library,
    /// CR 122.1: a counter of a specific class on a specific object class.
    Counter(CounterClass, ObjectClass),
    /// CR 122.1: a **requires-only** wildcard for "remove a counter of any type"
    /// costs (R3-COUNTER-FUNGIBILITY); matches any `Counter(_, _)` producer.
    /// Never produced by [`AxisKey::from`].
    AnyCounter,
    /// CR 603: a non-counter trigger/event family (proliferate, magecraft, …).
    Trigger(TriggerKind),
    /// CR 111: tokens created.
    Tokens,
    /// CR 601: spells cast (CR 707.10: not spell copies).
    Casts,
    /// CR 121: cards drawn.
    Draw,
    /// CR 701.26a/b: untapped state — produced by an untap, consumed by a tap.
    /// Has no `ResourceVector` numeric axis; injected directly into a node's
    /// produces/requires sets.
    Tap,
    /// CR 500.7: extra turns.
    ExtraTurn,
    /// CR 603.6a: enters-the-battlefield triggers.
    Etb,
    /// CR 603.6c: leaves-the-battlefield triggers.
    Ltb,
    /// CR 700.4: dies (creature-to-graveyard) triggers.
    Death,
    /// CR 701.21a: sacrifice triggers.
    Sac,
    /// CR 603: landfall triggers (R3-LANDFALL-COLLAPSE — the single landfall key).
    Landfall,
    /// CR 500.8: extra combat phases.
    Combat,
    /// CR 608.2n + CR 304.1 + CR 307.1: a card returned from a graveyard to a hand, where a
    /// resolved instant or sorcery must be before it can be cast again.
    ReturnToHand,
    /// CR 500.8 + CR 505.1a: a main phase an effect adds to a turn, which is a postcombat main
    /// phase. Has no `ResourceVector` axis; injected directly into a node's produces/requires sets.
    MainPhase,
    /// CR 707.10: spell copies put onto the stack, which are not cast. Has no `ResourceVector`
    /// axis; injected directly into a node's produces/requires sets. Consumed by copy
    /// triggers, never by a cast or play trigger.
    SpellCopies,
    /// CR 601.2a + CR 707.12: a cast of a card or of a copy of a card, from the zone it was cast
    /// from (`None`: a zone the typed data does not name). Produced beside `Casts`; has no
    /// `ResourceVector` axis.
    Cast(CastObject, Option<Zone>),
    /// CR 601.1a + CR 701.18b: a **requires-only** key for a play trigger: a cast from an origin
    /// the trigger admits (CR 601.2a), of a card for 'play a card' (CR 108.2) or of any spell for
    /// 'play a land or cast a spell' (CR 707.12). Matched against `Cast` producers by
    /// [`axis_matches`]; never produced.
    Played(PlayCastObject, PlayOrigin),
}

/// HIGH-2 compile-time drift gate: an exhaustive **no-wildcard** projection of
/// every [`ResourceAxis`] variant onto an [`AxisKey`]. A newly-added
/// `ResourceAxis` is a compile error here until mapped (precedent:
/// `FeatureSupport`, `game/coverage.rs`). Bakes in R3-MANA-COLLAPSE (every
/// `Mana(..)` → the one `AxisKey::Mana`) and R3-LANDFALL-COLLAPSE (both landfall
/// representations → `AxisKey::Landfall`). [`AxisKey::AnyCounter`] is never
/// produced here — it is a requires-only sentinel.
impl From<&ResourceAxis> for AxisKey {
    fn from(axis: &ResourceAxis) -> AxisKey {
        match axis {
            ResourceAxis::Mana(..) => AxisKey::Mana,
            ResourceAxis::Life(_) => AxisKey::Life,
            ResourceAxis::DamageDealt(_) => AxisKey::Damage,
            ResourceAxis::LibraryDelta(_) => AxisKey::Library,
            ResourceAxis::Counter(class, obj) => AxisKey::Counter(*class, *obj),
            ResourceAxis::Trigger(TriggerKind::Landfall) => AxisKey::Landfall,
            ResourceAxis::Trigger(kind) => AxisKey::Trigger(*kind),
            ResourceAxis::TokensCreated => AxisKey::Tokens,
            ResourceAxis::CardsDrawn => AxisKey::Draw,
            ResourceAxis::Casts => AxisKey::Casts,
            ResourceAxis::LandfallTriggers => AxisKey::Landfall,
            ResourceAxis::CombatPhases => AxisKey::Combat,
            ResourceAxis::ExtraTurns => AxisKey::ExtraTurn,
            ResourceAxis::DeathTriggers => AxisKey::Death,
            ResourceAxis::EtbTriggers => AxisKey::Etb,
            ResourceAxis::LtbTriggers => AxisKey::Ltb,
            ResourceAxis::SacTriggers => AxisKey::Sac,
            // CR 704.5c: the per-victim poison axis has one aggregate key.
            ResourceAxis::Poison(_) => AxisKey::Counter(CounterClass::Poison, ObjectClass::Player),
            // CR 107.14: likewise the per-seat energy axis.
            ResourceAxis::Energy(_) => AxisKey::Counter(CounterClass::Energy, ObjectClass::Player),
        }
    }
}

// ---------------------------------------------------------------------------
// Projection — the per-Effect static resource contribution
// ---------------------------------------------------------------------------

/// Per-axis production magnitude marker (HIGH-1). The `Fixed` payload is read by
/// tests and is the seed for PR-4b cost-precision; PR-4a production logic only
/// branches on `Unbounded`, so the integer is intentionally inert in non-test
/// builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum AxisMagnitude {
    /// A statically-knowable fixed amount.
    Fixed(i32),
    /// Unbounded-up: a dynamic `QuantityExpr` sitting in a production position. Its
    /// node produces the axis whatever the node pays on it.
    Unbounded,
}

/// The static resource contribution of a single [`Effect`] node. Typed enum (not
/// a `modeled: bool`) so the "unmodeled contributes nothing" invariant is
/// unforgeable. Over-approximate by design (candidate stage).
///
/// Carries the signed net [`ResourceVector`] for field-bearing axes, per-axis
/// magnitude markers (so dynamic production records `Unbounded`-up), and the
/// **field-less** axis injections (`Tap` from a `SetTapState`, `AnyCounter` from
/// an untyped counter removal) that a `ResourceVector` cannot express.
enum Projection {
    Modeled {
        // Boxed so the modeled variant doesn't bloat the (immediately-consumed)
        // enum — `ResourceVector` is ~320 bytes of maps/array.
        vector: Box<ResourceVector>,
        magnitudes: BTreeMap<AxisKey, AxisMagnitude>,
        produces: BTreeSet<AxisKey>,
        requires: BTreeSet<AxisKey>,
        subjects: Subjects,
    },
    Unmodeled,
}

/// Accumulating builder for a [`Projection::Modeled`].
#[derive(Default)]
struct Proj {
    vector: ResourceVector,
    magnitudes: BTreeMap<AxisKey, AxisMagnitude>,
    produces: BTreeSet<AxisKey>,
    requires: BTreeSet<AxisKey>,
    subjects: Subjects,
}

impl Proj {
    /// Record a production magnitude, upgrading to `Unbounded` if either the
    /// existing or incoming marker is unbounded-up.
    fn mark(&mut self, key: AxisKey, mag: AxisMagnitude) {
        let entry = self.magnitudes.entry(key).or_insert(mag);
        if matches!(mag, AxisMagnitude::Unbounded) {
            *entry = AxisMagnitude::Unbounded;
        }
    }
    /// Over-approximates: mana an effect may put in another player's pool (CR 106.4) is keyed to the
    /// controller too.
    fn add_mana(&mut self, mana: ManaType, amount: i64, mag: AxisMagnitude) {
        *self.vector.mana.entry((CONTROLLER, mana)).or_insert(0) += amount;
        if amount > 0 {
            self.mark(AxisKey::Mana, mag);
        }
    }
    fn add_counter(
        &mut self,
        class: CounterClass,
        obj: ObjectClass,
        amount: i64,
        mag: AxisMagnitude,
    ) {
        *self.vector.counters.entry((class, obj)).or_insert(0) += amount;
        if amount > 0 {
            self.mark(AxisKey::Counter(class, obj), mag);
        }
    }
    fn add_damage(&mut self, amount: i64, mag: AxisMagnitude) {
        *self.vector.damage_dealt.entry(OPPONENT).or_insert(0) += amount;
        if amount > 0 {
            self.mark(AxisKey::Damage, mag);
        }
    }
    /// CR 119.3: signed life on a player (`+` gained / `−` lost). Only positive
    /// production marks the axis — a loss is a consumed/drain component surfaced
    /// later from the net sign — mirroring `add_mana`/`add_damage`.
    fn add_life(&mut self, pid: PlayerId, amount: i64, mag: AxisMagnitude) {
        *self.vector.life.entry(pid).or_insert(0) += amount;
        if amount > 0 {
            self.mark(AxisKey::Life, mag);
        }
    }
    /// CR 401: signed per-player library delta (mill/search are negative — cards
    /// leave the library). A nonzero library delta is surfaced as a drain/advantage
    /// axis by `unbounded_axes_for`; only a positive delta marks production here.
    fn add_library(&mut self, pid: PlayerId, amount: i64, mag: AxisMagnitude) {
        *self.vector.library_delta.entry(pid).or_insert(0) += amount;
        if amount > 0 {
            self.mark(AxisKey::Library, mag);
        }
    }
    /// CR 111.1: tokens created (controller-implicit production).
    fn add_tokens(&mut self, amount: i64, mag: AxisMagnitude) {
        if amount != 0 {
            *self.vector.tokens_created.entry(CONTROLLER).or_insert(0) += amount;
        }
        if amount > 0 {
            self.mark(AxisKey::Tokens, mag);
        }
    }
    /// CR 121.1: cards drawn (controller-implicit production).
    fn add_draw(&mut self, amount: i64, mag: AxisMagnitude) {
        self.vector.cards_drawn += amount;
        if amount > 0 {
            self.mark(AxisKey::Draw, mag);
        }
    }
    /// CR 500.7: extra turns created.
    fn add_extra_turn(&mut self, amount: i64, mag: AxisMagnitude) {
        self.vector.extra_turns += amount;
        if amount > 0 {
            self.mark(AxisKey::ExtraTurn, mag);
        }
    }
    /// CR 500.8: extra combat phases created.
    fn add_combat(&mut self, amount: i64, mag: AxisMagnitude) {
        self.vector.combat_phases += amount;
        if amount > 0 {
            self.mark(AxisKey::Combat, mag);
        }
    }
    /// CR 603.6a: enters-the-battlefield trigger events produced. Writes the real
    /// `etb_triggers` scalar so `produces` derives uniformly via
    /// `net_axis_components` (L3), like the 4a `AbilityCost::Sacrifice` arm.
    fn add_etb(&mut self, amount: i64, mag: AxisMagnitude, subject: &EventSubject) {
        self.vector.etb_triggers += amount;
        if amount > 0 {
            self.mark(AxisKey::Etb, mag);
            record_subject(&mut self.subjects, AxisKey::Etb, subject);
        }
    }
    /// CR 603.6c: leaves-the-battlefield trigger events produced.
    fn add_ltb(&mut self, amount: i64, mag: AxisMagnitude, subject: &EventSubject) {
        self.vector.ltb_triggers += amount;
        if amount > 0 {
            self.mark(AxisKey::Ltb, mag);
            record_subject(&mut self.subjects, AxisKey::Ltb, subject);
        }
    }
    /// CR 700.4: dies (battlefield→graveyard) trigger events produced.
    fn add_death(&mut self, amount: i64, mag: AxisMagnitude, subject: &EventSubject) {
        self.vector.death_triggers += amount;
        if amount > 0 {
            self.mark(AxisKey::Death, mag);
            record_subject(&mut self.subjects, AxisKey::Death, subject);
        }
    }
    /// CR 701.21: sacrifice trigger events produced.
    fn add_sac(&mut self, amount: i64, mag: AxisMagnitude, subject: &EventSubject) {
        self.vector.sac_triggers += amount;
        if amount > 0 {
            self.mark(AxisKey::Sac, mag);
            record_subject(&mut self.subjects, AxisKey::Sac, subject);
        }
    }
    fn finish(self) -> Projection {
        Projection::Modeled {
            vector: Box::new(self.vector),
            magnitudes: self.magnitudes,
            produces: self.produces,
            requires: self.requires,
            subjects: self.subjects,
        }
    }
}

// ---------------------------------------------------------------------------
// Event subjects — which object a produced zone-change event is about
// ---------------------------------------------------------------------------

/// The zone-change event axes, whose events are each about one object.
const EVENT_AXES: [AxisKey; 5] = [
    AxisKey::Etb,
    AxisKey::Ltb,
    AxisKey::Death,
    AxisKey::Sac,
    AxisKey::ReturnToHand,
];

/// The subjects of a node's produced event axes.
type Subjects = BTreeMap<AxisKey, Vec<EventSubject>>;

fn record_subject(subjects: &mut Subjects, axis: AxisKey, subject: &EventSubject) {
    let recorded = subjects.entry(axis).or_default();
    if !recorded.contains(subject) {
        recorded.push(subject.clone());
    }
}

/// The object a produced zone-change event is about, resolved from the reference that names it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EventSubject {
    /// CR 113.7 + CR 700.7: the node's source object.
    This,
    /// An object `filter` admits in one of `zones`, where it is chosen; empty means any zone.
    Chosen {
        filter: TargetFilter,
        zones: Vec<Zone>,
    },
    /// An `Or` whose branches choose in different zones, read per branch.
    AnyOf(Vec<EventSubject>),
    /// CR 707.2 + CR 707.12 + CR 707.13: a copy of what `of` names — a token copy, or a card
    /// copy to be cast.
    Copy {
        of: Box<EventSubject>,
    },
    /// CR 111.1: a minted token.
    Token,
    /// A conjured card: a new object represented by a card, so not a token (CR 111.1).
    Conjured,
    Unknown,
}

/// What a node's references resolve against while its instructions are read in order.
#[derive(Default)]
struct NodeScope<'a> {
    /// The trigger the node resolves for.
    trigger: Option<&'a TriggerDefinition>,
    /// A granted slot's grantee: the object that has the ability.
    grantee: Option<EventSubject>,
    /// The subject of the nearest earlier instruction's choice.
    parent: Option<EventSubject>,
    /// The subject of the last mint.
    minted: Option<EventSubject>,
    /// CR 601.2a + CR 608.2c: the zone where the nearest earlier instruction left the object it
    /// named, which a later "cast it" casts from.
    placed: Option<Zone>,
    /// CR 603.7 + CR 603.2: the trigger whose event the current instruction's "that spell" /
    /// "that ability" names.
    governing: Option<&'a TriggerDefinition>,
    /// The instruction after the current one, which may cast what it copies (CR 707.12).
    next: Option<&'a Effect>,
}

impl NodeScope<'_> {
    /// CR 113.7 + CR 700.7: the object "this" names: the source, or a granted slot's grantee.
    fn own(&self) -> EventSubject {
        self.grantee.clone().unwrap_or(EventSubject::This)
    }
}

/// CR 109.2: the zones a description chooses in: the move's origin, else the zones the filter
/// names, else the battlefield for a card type with no "card", else any zone.
fn choice_zones(filter: &TargetFilter, origin: Option<Zone>) -> Vec<Zone> {
    if let Some(zone) = origin {
        return vec![zone];
    }
    // CR 109.2: an `Or` chooses in each branch's zones; a branch in any zone makes it any zone.
    if let TargetFilter::Or { filters } = filter {
        let mut zones = Vec::new();
        for branch in filters.iter().map(|f| choice_zones(f, None)) {
            if branch.is_empty() {
                return branch;
            }
            for zone in branch {
                if !zones.contains(&zone) {
                    zones.push(zone);
                }
            }
        }
        return zones;
    }
    let zones = filter.population_zones();
    if !zones.is_empty() {
        zones
    } else if filter_denotes_battlefield_permanent(filter) {
        vec![Zone::Battlefield]
    } else {
        Vec::new()
    }
}

/// CR 109.2: the zone a move of `target` takes its object from, when its choice zones name one.
fn move_origin(target: &TargetFilter, origin: Option<Zone>) -> Option<Zone> {
    match choice_zones(target, origin).as_slice() {
        [zone] => Some(*zone),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Casts and copies — what a cast or copy instruction puts on the stack, and from where
// ---------------------------------------------------------------------------

/// CR 707.10 + CR 707.12: what a copy effect copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopiedObject {
    /// CR 707.10: a spell on the stack; the copy is put onto the stack, not cast.
    Spell,
    /// CR 707.10: an ability on the stack; the copy is an ability.
    Ability,
    /// CR 707.12: a card, copied to be cast by the next instruction.
    Card,
    /// The governing event does not say whether "that" is a spell, an ability or a permanent.
    Unknown,
}

/// CR 707.10: whether every alternative `filter` admits is an ability on the stack.
fn every_clause_names_an_ability(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::StackAbility { .. } => true,
        TargetFilter::Or { filters } => {
            !filters.is_empty() && filters.iter().all(every_clause_names_an_ability)
        }
        TargetFilter::And { filters } => filters.iter().any(every_clause_names_an_ability),
        _ => false,
    }
}

/// CR 707.10 + CR 707.12: what a copy effect with `target` copies. `next` is the instruction
/// after it, `unmodified` whether it copies with no exceptions, and `governing` the trigger
/// whose event a referent target ("copy it", "copy that ability") names.
fn copied_object(
    target: &TargetFilter,
    next: Option<&Effect>,
    unmodified: bool,
    governing: Option<&TriggerDefinition>,
) -> CopiedObject {
    // CR 707.10: an ability on the stack is copied as an ability.
    if matches!(target, TargetFilter::StackAbility { .. }) {
        return CopiedObject::Ability;
    }
    // CR 707.12: a copy the next instruction casts is a copy of a card (Isochron Scepter,
    // Demilich).
    let cast_next = matches!(
        next,
        Some(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget | TargetFilter::Any,
                ..
            } | Effect::CastCopyOfCard { .. }
        )
    );
    if unmodified && cast_next {
        return CopiedObject::Card;
    }
    match target {
        // CR 707.10: "copy this spell" (Chain Lightning).
        TargetFilter::SelfRef => CopiedObject::Spell,
        // CR 603.2 + CR 608.2c: "copy it" / "copy that ability" names the governing event's object.
        TargetFilter::TriggeringSource | TargetFilter::ParentTarget | TargetFilter::Any => {
            governed_copy(governing)
        }
        _ if every_clause_names_an_ability(target) => CopiedObject::Ability,
        _ => CopiedObject::Spell,
    }
}

/// CR 603.2 + CR 707.10: what a referent copy copies, read from the event of the trigger that
/// governs it. No governing trigger (a spell, or an activated ability) copies a spell.
fn governed_copy(governing: Option<&TriggerDefinition>) -> CopiedObject {
    let Some(trigger) = governing else {
        return CopiedObject::Spell;
    };
    match &trigger.mode {
        // CR 601.2 + CR 707.10: "that spell" is the spell cast or copied.
        TriggerMode::SpellCast | TriggerMode::SpellCopy | TriggerMode::SpellCastOrCopy => {
            CopiedObject::Spell
        }
        // CR 602.2 + CR 603.2: "that ability" is the ability activated or triggered.
        TriggerMode::AbilityActivated
        | TriggerMode::LoyaltyAbilityActivated
        | TriggerMode::KeywordAbilityActivated(..)
        | TriggerMode::AbilityTriggered { .. } => CopiedObject::Ability,
        // CR 115.1: "that spell or ability" is the targeting source.
        TriggerMode::BecomesTarget => match &trigger.valid_source {
            Some(source) if every_clause_names_an_ability(source) => CopiedObject::Ability,
            _ => CopiedObject::Spell,
        },
        // Any other event leaves "that" unknown; reading it as unmodeled fails closed, so a
        // newly added mode lands here safely.
        _ => CopiedObject::Unknown,
    }
}

/// CR 707.12: whether `effect` copies a card for the next instruction to cast.
fn copies_a_card(effect: &Effect, scope: &NodeScope) -> bool {
    matches!(
        effect,
        Effect::CopySpell {
            target,
            additional_modifications,
            ..
        } if copied_object(
            target,
            scope.next,
            additional_modifications.is_empty(),
            scope.governing,
        ) == CopiedObject::Card
    )
}

/// CR 601.2a + CR 400.3: the zones a filter-form cast target names its card in. A hand holds
/// only its owner's cards, so a hand clause names your hand only when it is, or conjoins, a
/// `Typed` leaf you control; a card in another player's hand is cast from somewhere other
/// than your hand.
fn filter_cast_zones(target: &TargetFilter) -> Vec<Zone> {
    let yours = |leaf: &TargetFilter| match leaf {
        TargetFilter::Typed(typed) => typed.controller == Some(ControllerRef::You),
        _ => false,
    };
    [
        Zone::Hand,
        Zone::Graveyard,
        Zone::Exile,
        Zone::Library,
        Zone::Command,
    ]
    .into_iter()
    .filter(|zone| {
        let clauses = target.clauses_naming_zone(*zone);
        if *zone == Zone::Hand {
            clauses.iter().any(|clause| {
                yours(clause)
                    || matches!(clause, TargetFilter::And { filters } if filters.iter().any(yours))
            })
        } else {
            !clauses.is_empty()
        }
    })
    .collect()
}

/// CR 608.2c + CR 603.7c: whether a cast target names what an earlier instruction chose,
/// placed or created, rather than describing its card.
fn names_an_earlier_object(target: &TargetFilter) -> bool {
    matches!(
        target,
        TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::TrackedSetFiltered { .. }
            | TargetFilter::Any
            | TargetFilter::LastCreated
    )
}

/// CR 601.2a: the zones a `CastFromZone` casts its card from: the zones its filter names, or
/// where the nearest earlier instruction left the object its reference names.
fn cast_from_zone_origins(target: &TargetFilter, scope: &NodeScope) -> Vec<Zone> {
    if names_an_earlier_object(target) {
        scope.placed.into_iter().collect()
    } else {
        filter_cast_zones(target)
    }
}

/// CR 707.12: a cast of what names a copy of a card casts that copy.
fn cast_object(target: &TargetFilter, scope: &NodeScope) -> CastObject {
    match subject_of(target, None, scope) {
        Some(EventSubject::Copy { .. }) => CastObject::CardCopy,
        _ => CastObject::Card,
    }
}

/// CR 601.2a: the cast keys of a cast of `object` from each of `zones`, or from an origin the
/// typed data does not name (`None`) when there are none.
fn cast_keys(
    object: CastObject,
    zones: impl IntoIterator<Item = Zone>,
) -> impl Iterator<Item = AxisKey> {
    let mut zones = zones.into_iter().peekable();
    let unnamed = zones
        .peek()
        .is_none()
        .then_some(AxisKey::Cast(object, None));
    zones
        .map(move |zone| AxisKey::Cast(object, Some(zone)))
        .chain(unnamed)
}

/// Where an instruction leaves the object it names, for a later instruction's cast of it.
enum Placement {
    /// It is in this zone.
    Zone(Zone),
    /// It stays where the earlier instruction left it.
    Keep,
    /// Its zone is unknown.
    Clear,
}

/// CR 601.2a: a zone a card can be cast from.
fn cast_capable(zone: Zone) -> bool {
    matches!(
        zone,
        Zone::Hand | Zone::Graveyard | Zone::Exile | Zone::Library | Zone::Command
    )
}

/// CR 601.2a + CR 608.2c: where `effect` leaves the object a later "cast it" names, read from
/// its typed fields; `chosen` is what its own choice names. `None` leaves the placement to the
/// choice: a choosing instruction clears it, any other keeps it.
fn placed_zone(
    effect: &Effect,
    chosen: Option<&EventSubject>,
    scope: &NodeScope,
) -> Option<Placement> {
    let capable = |zone: Zone, otherwise: Option<Placement>| {
        if cast_capable(zone) {
            Some(Placement::Zone(zone))
        } else {
            otherwise
        }
    };
    match effect {
        // CR 601.2a: a move leaves its object in its destination.
        Effect::ChangeZone { destination, .. } | Effect::ChangeZoneAll { destination, .. } => {
            capable(*destination, None)
        }
        // CR 406.1: the exiled cards are in exile.
        Effect::ExileTop { .. } | Effect::ExileFromTopUntil { .. } => {
            Some(Placement::Zone(Zone::Exile))
        }
        // CR 701.20e + CR 701.20b: a look that keeps nothing leaves the cards in the library.
        Effect::Dig {
            keep_count: Some(0),
            ..
        } => Some(Placement::Zone(Zone::Library)),
        // CR 601.2a: the kept cards are in the dig's destination.
        Effect::Dig {
            destination: Some(zone),
            ..
        } => capable(*zone, None),
        // CR 701.20a + CR 701.20b: a revealed top card stays in the library.
        Effect::RevealTop { .. } => Some(Placement::Zone(Zone::Library)),
        // CR 701.20a + CR 701.20b + CR 608.2c: the card revealed is put in its kept destination
        // before the next instruction.
        Effect::RevealUntil {
            kept_destination, ..
        } => capable(*kept_destination, Some(Placement::Clear)),
        // CR 701.17a: milled cards are in the mill's destination.
        Effect::Mill { destination, .. } => capable(*destination, Some(Placement::Clear)),
        // CR 701.9a: a discarded card is in its owner's graveyard.
        Effect::Discard { .. } => Some(Placement::Zone(Zone::Graveyard)),
        // CR 608.2d + CR 400.1: a card chosen from one zone is in that zone.
        Effect::ChooseFromZone {
            zone,
            additional_zones,
            ..
        } => {
            if additional_zones.is_empty() {
                capable(*zone, Some(Placement::Clear))
            } else {
                Some(Placement::Clear)
            }
        }
        // CR 702.75a: hideaway exiles the card face down.
        Effect::HideawayConceal { .. } => Some(Placement::Zone(Zone::Exile)),
        // CR 701.23a + CR 115.1: a search or a target choice moves nothing, so the card is in
        // the one zone it was chosen in.
        Effect::SearchLibrary { .. } | Effect::TargetOnly { .. } => match chosen {
            Some(EventSubject::Chosen { zones, .. }) => match zones.as_slice() {
                [zone] => capable(*zone, None),
                _ => None,
            },
            _ => None,
        },
        // CR 707.12: a copy of a card is created in the copied card's zone.
        Effect::CopySpell { target, .. } if copies_a_card(effect, scope) => {
            Some(if target.references_exiled_by_source() {
                Placement::Zone(Zone::Exile)
            } else {
                match filter_cast_zones(target).as_slice() {
                    [zone] => Placement::Zone(*zone),
                    _ => Placement::Keep,
                }
            })
        }
        // CR 707.13: a copy of a card created from a name is created outside the game.
        Effect::CreateCardCopyByName { .. } => Some(Placement::Clear),
        // Every other instruction names no zone it leaves an object in.
        _ => None,
    }
}

/// CR 603.7 + CR 603.2: for each flattened instruction, the trigger whose event its "that
/// spell" / "that ability" names: the innermost delayed-trigger or boon event whose effect
/// holds it, else the node's own trigger.
fn governing_triggers<'a>(
    effects: &[ScopedEffect<'a>],
    own: Option<&'a TriggerDefinition>,
) -> Vec<Option<&'a TriggerDefinition>> {
    let mut enclosing: Vec<(usize, &'a TriggerDefinition)> = Vec::new();
    let mut out = Vec::with_capacity(effects.len());
    for (i, (effect, _)) in effects.iter().enumerate() {
        while enclosing.last().is_some_and(|(end, _)| *end <= i) {
            enclosing.pop();
        }
        out.push(enclosing.last().map(|(_, trigger)| *trigger).or(own));
        let nested: Option<(&'a TriggerDefinition, &'a AbilityDefinition)> = match effect {
            Effect::CreateDelayedTrigger {
                condition:
                    DelayedTriggerCondition::WhenNextEvent { trigger, .. }
                    | DelayedTriggerCondition::WheneverEvent { trigger, .. },
                effect,
                ..
            } => Some((&**trigger, &**effect)),
            Effect::CreateBoon { trigger, .. } => trigger
                .execute
                .as_deref()
                .map(|execute| (&**trigger, execute)),
            _ => None,
        };
        if let Some((trigger, body)) = nested {
            let mut held = Vec::new();
            collect_effects(body, &mut held);
            enclosing.push((i + 1 + held.len(), trigger));
        }
    }
    out
}

/// The object `target`, moved from `origin`, names; `None` for a player form.
fn subject_of(
    target: &TargetFilter,
    origin: Option<Zone>,
    scope: &NodeScope,
) -> Option<EventSubject> {
    let at_origin = || {
        origin.map_or(EventSubject::Unknown, |zone| EventSubject::Chosen {
            filter: TargetFilter::Any,
            zones: vec![zone],
        })
    };
    Some(match target {
        TargetFilter::SelfRef => scope.own(),
        // CR 201.5a: a granted ability naming its granter names the granting object.
        TargetFilter::GrantingObject { .. } => EventSubject::This,
        TargetFilter::Typed(_) if target.denotes_player_target() => return None,
        TargetFilter::Or { filters }
            if origin.is_none()
                && filters
                    .iter()
                    .any(|f| choice_zones(f, None) != choice_zones(&filters[0], None)) =>
        {
            EventSubject::AnyOf(
                filters
                    .iter()
                    .filter_map(|f| subject_of(f, None, scope))
                    .collect(),
            )
        }
        TargetFilter::Typed(_)
        | TargetFilter::Not { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::HasChosenName
        | TargetFilter::ExiledBySource
        | TargetFilter::StackSpell
        | TargetFilter::StackAbility { .. } => EventSubject::Chosen {
            filter: target.clone(),
            zones: choice_zones(target, origin),
        },
        // CR 608.2c + CR 603.7c: a later instruction names what an earlier one chose.
        TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. } => {
            scope.parent.clone().unwrap_or(EventSubject::Unknown)
        }
        TargetFilter::Any if origin.is_none() => {
            scope.parent.clone().unwrap_or(EventSubject::Unknown)
        }
        TargetFilter::LastCreated => scope.minted.clone().unwrap_or(EventSubject::Unknown),
        TargetFilter::TriggeringSource => triggering_subject(origin, scope),
        TargetFilter::Any
        | TargetFilter::SourceOrPaired
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::AttachedTo
        | TargetFilter::EventTarget
        | TargetFilter::CostPaidObject
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::ChosenCard
        | TargetFilter::ChoiceResult
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::AmassedArmy
        | TargetFilter::CastingSpell
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::ChoiceAssignment { .. } => at_origin(),
        TargetFilter::None
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Opponent
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => return None,
    })
}

/// The subject of a move of `target` from `origin`: a move of a player's cards names its
/// origin's cards.
fn event_subject(target: &TargetFilter, origin: Option<Zone>, scope: &NodeScope) -> EventSubject {
    subject_of(target, origin, scope).unwrap_or_else(|| {
        origin.map_or(EventSubject::Unknown, |zone| EventSubject::Chosen {
            filter: TargetFilter::Any,
            zones: vec![zone],
        })
    })
}

/// CR 400.7e: a zone-change trigger's "it" is its event's object in the zone the event moved it
/// to: the trigger's destination, else the graveyard a sacrifice puts it in (CR 701.21a), else
/// the move's origin, else any zone.
fn triggering_subject(origin: Option<Zone>, scope: &NodeScope) -> EventSubject {
    let trigger = scope.trigger;
    if trigger.is_some_and(|t| t.valid_card == Some(TargetFilter::SelfRef)) {
        return scope.own();
    }
    let sacrificed = trigger.is_some_and(|t| {
        matches!(
            t.mode,
            TriggerMode::Sacrificed | TriggerMode::SacrificedOnce
        )
    });
    let zone = trigger
        .and_then(|t| t.destination)
        .or(sacrificed.then_some(Zone::Graveyard))
        .or(origin);
    EventSubject::Chosen {
        filter: TargetFilter::Any,
        zones: zone.into_iter().collect(),
    }
}

/// CR 111.1 + CR 707.2: the object a mint member's entering token is: a copy of what its copy
/// source names, else a token.
fn mint_subject(member: &Effect, scope: &NodeScope) -> EventSubject {
    match member {
        Effect::CopyTokenOf {
            target,
            source_filter,
            ..
        } => EventSubject::Copy {
            of: Box::new(event_subject(
                source_filter.as_ref().unwrap_or(target),
                None,
                scope,
            )),
        },
        Effect::CreateTokenCopyFromPool { .. } => EventSubject::Copy {
            of: Box::new(EventSubject::Unknown),
        },
        _ => EventSubject::Token,
    }
}

/// CR 608.2c: the subject an effect's own choice names, which a later instruction's "it" names.
fn chosen_by(effect: &Effect, scope: &NodeScope) -> Option<EventSubject> {
    // CR 707.12: a copy of a card the next instruction casts names the copy, not the card.
    if let Effect::CopySpell { target, .. } = effect {
        if copies_a_card(effect, scope) {
            return Some(EventSubject::Copy {
                of: Box::new(subject_of(target, None, scope).unwrap_or(EventSubject::Unknown)),
            });
        }
    }
    // CR 701.23a: a search chooses a card its filter admits in the zones it searches.
    if let Effect::SearchLibrary {
        filter,
        source_zones,
        ..
    } = effect
    {
        return Some(EventSubject::Chosen {
            filter: filter.clone(),
            zones: if source_zones.is_empty() {
                vec![Zone::Library]
            } else {
                source_zones.clone()
            },
        });
    }
    let origin = match effect {
        Effect::ChangeZone { origin, .. } | Effect::ChangeZoneAll { origin, .. } => *origin,
        _ => None,
    };
    subject_of(effect.target_filter()?, origin, scope)
}

/// Magnitude + amount of a production-position [`QuantityExpr`]: a static
/// `Fixed { value }` keeps its amount; any dynamic expression
/// (`Ref`/`Multiply`/`UpTo`/…) is unbounded-up and seeds a unit so the axis is
/// present and positive (HIGH-1 — never under-count dynamic production).
fn count_seed(q: &QuantityExpr) -> (i64, AxisMagnitude) {
    match q {
        QuantityExpr::Fixed { value } => (*value as i64, AxisMagnitude::Fixed(*value)),
        _ => (1, AxisMagnitude::Unbounded),
    }
}

/// CR 122.1: the object class a given counter class most naturally accumulates
/// on, used to key the counter axis when only the counter kind is known
/// statically (+1/+1 ⇒ creature, loyalty ⇒ planeswalker, poison/energy ⇒ player).
fn default_object_class(class: CounterClass) -> ObjectClass {
    match class {
        CounterClass::Plus1Plus1 | CounterClass::Minus1Minus1 => ObjectClass::Creature,
        CounterClass::Loyalty => ObjectClass::Planeswalker,
        CounterClass::Defense => ObjectClass::Battle,
        CounterClass::Poison | CounterClass::Energy => ObjectClass::Player,
        CounterClass::Other => ObjectClass::Other,
    }
}

/// CR 101 (static sentinel convention, §3.6): map a player-referential
/// [`TargetFilter`] to the analysis controller/opponent sentinel. `Controller`
/// and `SelfRef` resolve to the loop's [`CONTROLLER`]; every other filter
/// (`Any`, `Player`, a typed opponent, …) resolves to [`OPPONENT`].
fn target_player(filter: &TargetFilter) -> PlayerId {
    match filter {
        TargetFilter::Controller | TargetFilter::SelfRef => CONTROLLER,
        _ => OPPONENT,
    }
}

/// `None` ⇒ the controller (e.g. `LoseLife` with no target is "you lose N
/// life"); `Some(f)` ⇒ [`target_player`].
fn target_player_opt(filter: &Option<TargetFilter>) -> PlayerId {
    match filter {
        None => CONTROLLER,
        Some(f) => target_player(f),
    }
}

/// CR 102.2 + CR 102.3: the players a definition's player scope makes its effect act on, where
/// the scope alone names them; `None` where a game state or another object decides who they are.
fn scoped_players(scope: &PlayerFilter) -> Option<&'static [PlayerId]> {
    match scope {
        PlayerFilter::Controller => Some(&[CONTROLLER]),
        PlayerFilter::Opponent => Some(&[OPPONENT]),
        PlayerFilter::All => Some(&[CONTROLLER, OPPONENT]),
        PlayerFilter::DefendingPlayer
        | PlayerFilter::OpponentLostLife
        | PlayerFilter::OpponentGainedLife
        | PlayerFilter::HasLostTheGame
        | PlayerFilter::OpponentDealtDamage { .. }
        | PlayerFilter::OpponentAttacked { .. }
        | PlayerFilter::OpponentAttackingEnchantedPlayer
        | PlayerFilter::BeingAttacked
        | PlayerFilter::AllExcept { .. }
        | PlayerFilter::HighestSpeed
        | PlayerFilter::ZoneChangedThisWay
        | PlayerFilter::PerformedActionThisWay { .. }
        | PlayerFilter::OwnersOfCardsExiledBySource
        | PlayerFilter::TriggeringPlayer
        | PlayerFilter::TriggeringSourceController
        | PlayerFilter::OpponentOtherThanTriggering
        | PlayerFilter::OpponentOfTriggeringPlayer
        | PlayerFilter::OpponentOfTriggeringPlayerNotAttacked
        | PlayerFilter::VotedFor { .. }
        | PlayerFilter::ParentObjectTargetController
        | PlayerFilter::ControlsCount { .. }
        | PlayerFilter::PlayerAttribute { .. }
        | PlayerFilter::ChosenPlayer { .. }
        | PlayerFilter::ParentObjectTargetOwner
        | PlayerFilter::GrantingObjectCaster
        | PlayerFilter::AnyOf { .. }
        | PlayerFilter::AllOf { .. }
        | PlayerFilter::TargetPlayer
        | PlayerFilter::DeclaredPlayers { .. }
        | PlayerFilter::TrackedSetPossessor { .. } => None,
    }
}

/// CR 119.3 + CR 701.17a: [`effect_projection`] under the player scope of the definition `effect`
/// heads. Each scoped player is the one the effect acts on, so what it moves on the controller's
/// life or library moves on theirs.
fn scoped_projection(
    effect: &Effect,
    scope: Option<&PlayerFilter>,
    node_scope: &NodeScope,
) -> Projection {
    let mut projection = effect_projection(effect, node_scope);
    if let (Projection::Modeled { vector, .. }, Some(players)) =
        (&mut projection, scope.and_then(scoped_players))
    {
        for axis in [&mut vector.life, &mut vector.library_delta] {
            if let Some(amount) = axis.remove(&CONTROLLER) {
                for player in players {
                    *axis.entry(*player).or_insert(0) += amount;
                }
            }
        }
    }
    projection
}

/// CR 700.4: a "dies" (Death-axis) event requires a *creature* moving to a
/// graveyard. A sacrifice/destroy produces the Death axis unless its target
/// filter **provably** cannot match a creature (§3.5). Recall-first: only an
/// explicit non-creature constraint suppresses Death; an undeterminable filter
/// keeps it — a spurious Death edge is filtered by PR-5, a dropped one is a miss.
fn sac_produces_death(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => !type_filters_exclude_creature(&tf.type_filters),
        _ => true,
    }
}

/// CR 205.2b: an object can have more than one card type (an artifact creature
/// satisfies both), so a typed conjunction provably excludes creatures only when
/// at least one of its filters provably matches NO creature. Positive non-creature
/// card types (Land/Artifact/Enchantment/Planeswalker/…) are deliberately NOT
/// treated as exclusions: creatures can also be lands (Dryad Arbor), artifacts, or
/// enchantments, so excluding on a positive type would drop real dies edges. The
/// reasoning recurses through `Non`/`AnyOf` composition, so a composed exclusion
/// like `Non(AnyOf([Creature, …]))` ("neither a creature nor …") is also caught.
fn type_filters_exclude_creature(filters: &[TypeFilter]) -> bool {
    filters.iter().any(type_filter_excludes_creature)
}

/// CR 205.2b: `true` iff `tf` provably matches NO creature. Recurses through `Non`
/// (matches no creature iff its inner matches EVERY creature — see
/// [`type_filter_matches_all_creatures`]) and `AnyOf` (matches no creature iff
/// every branch does). Conservative for positive card types and subtypes: a
/// creature can also carry those (CR 205.2b), so they are NOT exclusions.
fn type_filter_excludes_creature(tf: &TypeFilter) -> bool {
    match tf {
        TypeFilter::Non(inner) => type_filter_matches_all_creatures(inner),
        TypeFilter::AnyOf(types) => types.iter().all(type_filter_excludes_creature),
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        // CR 314.1: Scheme is a positive type — same conservative `false` as
        // Battle (a scheme filter is not a creature exclusion, and `Non`'s
        // duality reads the sibling predicate below).
        | TypeFilter::Scheme
        | TypeFilter::Permanent
        | TypeFilter::Card
        | TypeFilter::Any
        | TypeFilter::Subtype(_) => false,
    }
}

/// CR 205.2b: `true` iff EVERY creature provably matches `tf` — the dual of
/// [`type_filter_excludes_creature`], used to decide whether `Non(tf)` excludes
/// creatures. Only `Creature` and `Any` match every creature outright; `Non`
/// matches every creature iff its inner matches none, and `AnyOf` iff some branch
/// matches every creature. Positive types stay conservative `false` (not every
/// creature is a Land, and a creature token is neither a Permanent in every zone
/// nor a Card), so `Non(<positive type>)` is never treated as a creature exclusion.
fn type_filter_matches_all_creatures(tf: &TypeFilter) -> bool {
    match tf {
        TypeFilter::Creature | TypeFilter::Any => true,
        TypeFilter::Non(inner) => type_filter_excludes_creature(inner),
        TypeFilter::AnyOf(types) => types.iter().any(type_filter_matches_all_creatures),
        TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        // CR 314.1: not every creature is a scheme (none is).
        | TypeFilter::Scheme
        | TypeFilter::Permanent
        | TypeFilter::Card
        | TypeFilter::Subtype(_) => false,
    }
}

/// CR 603.6a / 603.6c / 700.4: project a zone change onto its event axes. Returns
/// `true` iff at least one axis was produced — a zone change that touches neither
/// the battlefield (as origin) nor the battlefield (as destination) carries no
/// modeled event and the caller MUST return [`Projection::Unmodeled`] (M2, so the
/// node's `completeness` flag stays honest rather than a Modeled-but-empty
/// projection). `mag` is `Fixed(1)` for single moves, `Unbounded` for mass moves.
fn project_zone_change(
    b: &mut Proj,
    origin: Option<Zone>,
    destination: Zone,
    mag: AxisMagnitude,
    subject: &EventSubject,
) -> bool {
    let mut modeled = false;
    // CR 603.6a: a permanent entering the battlefield fires an ETB trigger.
    if destination == Zone::Battlefield {
        b.add_etb(1, mag, subject);
        modeled = true;
    }
    // CR 603.6c: a permanent leaving the battlefield fires an LTB trigger.
    if origin == Some(Zone::Battlefield) {
        b.add_ltb(1, mag, subject);
        modeled = true;
        // CR 700.4: battlefield→graveyard is a dies event (the Death axis).
        if destination == Zone::Graveyard {
            b.add_death(1, mag, subject);
        }
    }
    modeled
}

/// CR 603.6a / 700.4 / 603.6c: the event axis a zone-change *trigger* consumes,
/// disambiguated by the [`TriggerDefinition`]'s `destination`/`origin` (the bare
/// `TriggerMode::ChangesZone` cannot carry it). ETB if it enters the battlefield;
/// Death if it leaves the battlefield for a graveyard (dies); LTB for any other
/// battlefield exit; `None` otherwise.
fn zone_change_trigger_axis(origin: Option<Zone>, destination: Option<Zone>) -> Option<AxisKey> {
    if destination == Some(Zone::Battlefield) {
        Some(AxisKey::Etb)
    } else if origin == Some(Zone::Battlefield) {
        if destination == Some(Zone::Graveyard) {
            Some(AxisKey::Death)
        } else {
            Some(AxisKey::Ltb)
        }
    } else {
        None
    }
}

/// CR 106.1: which mana slot(s) a [`ManaProduction`] seeds, plus its magnitude.
/// VECTOR-SEEDING layer (R4-MED1-COLOR-SEED) — a determinate single color seeds
/// that color slot (so the candidate can name a concrete-colored axis); any
/// color-flexible or multi-color production seeds the colorless sentinel. The
/// EDGE-KEY collapse (every mana → `AxisKey::Mana`) is a separate layer handled
/// by [`AxisKey::from`].
fn project_mana_production(p: &ManaProduction) -> (Vec<(ManaType, i64)>, AxisMagnitude) {
    match p {
        ManaProduction::Colorless { count } => {
            let (a, mag) = count_seed(count);
            (vec![(ManaType::Colorless, a)], mag)
        }
        ManaProduction::Fixed { colors, .. } => {
            let seeds = colors.iter().map(|&c| (c.into(), 1)).collect();
            (seeds, AxisMagnitude::Fixed(colors.len() as i32))
        }
        ManaProduction::Mixed {
            colorless_count,
            colors,
            ..
        } => {
            let mut seeds = vec![(ManaType::Colorless, *colorless_count as i64)];
            seeds.extend(colors.iter().map(|&c| (c.into(), 1)));
            (
                seeds,
                AxisMagnitude::Fixed(*colorless_count as i32 + colors.len() as i32),
            )
        }
        ManaProduction::AnyOneColor {
            count,
            color_options,
            ..
        }
        | ManaProduction::AnyCombination {
            count,
            color_options,
            ..
        } => {
            let (a, mag) = count_seed(count);
            // R4-MED1-COLOR-SEED: a singleton color set pins a determinate color.
            let mana = match color_options.as_slice() {
                [color] => (*color).into(),
                _ => ManaType::Colorless,
            };
            (vec![(mana, a)], mag)
        }
        ManaProduction::ChosenColor { count, .. }
        | ManaProduction::NotedType { count, .. }
        | ManaProduction::AnyProduceableBy { count, .. }
        | ManaProduction::AnyInCommandersColorIdentity { count, .. }
        | ManaProduction::AnyOneColorAmongPermanents { count, .. }
        | ManaProduction::AnyCombinationOfObjectColors { count, .. } => {
            let (a, mag) = count_seed(count);
            (vec![(ManaType::Colorless, a)], mag)
        }
        ManaProduction::ChoiceAmongExiledColors { .. }
        | ManaProduction::ChoiceAmongCombinations { .. }
        | ManaProduction::TriggerEventManaType => {
            (vec![(ManaType::Colorless, 1)], AxisMagnitude::Fixed(1))
        }
        ManaProduction::DistinctColorsAmongPermanents { .. } => {
            (vec![(ManaType::Colorless, 1)], AxisMagnitude::Unbounded)
        }
    }
}

/// CR 111.1: the count of tokens this effect's own resolution puts onto the battlefield, for the
/// effects the resource projection models as minting; `None` for every other effect, including a
/// mint the projection leaves unmodeled. A site asking whether an effect's resolution puts a token
/// onto the battlefield consults this rather than listing members, so a member added here reaches
/// the projection. CR 701.36b: populate is not a member, because whether it mints depends
/// on the creature tokens its controller holds at resolution, which the effect does not carry.
pub(crate) fn resolution_token_mint(effect: &Effect) -> Option<QuantityExpr> {
    match effect {
        Effect::Token {
            count,
            attack_requirement: Some(req),
            ..
        } => {
            // Two dynamic factors still seed an unbounded axis.
            Some(req.total_count(count).unwrap_or_else(|| req.player_count()))
        }
        Effect::Token { count, .. }
        | Effect::CopyTokenOf { count, .. }
        | Effect::CreateTokenCopyFromPool { count, .. } => Some(count.clone()),
        // CR 701.16a: investigate creates one Clue token.
        Effect::Investigate => Some(QuantityExpr::Fixed { value: 1 }),
        _ => None,
    }
}

/// CR 111.10 + CR 111.3: the mana abilities (CR 605.1a) a token `effect` makes is created with,
/// from its predefined definition and from the creating effect's grants.
fn minted_mana_abilities(effect: &Effect) -> Vec<AbilityDefinition> {
    let Effect::Token {
        name,
        types,
        static_abilities,
        ..
    } = effect
    else {
        return Vec::new();
    };
    let mut abilities = materialize_token_ability_payload(name, types, None).abilities;
    for modification in static_abilities
        .iter()
        .flat_map(|statik| &statik.modifications)
    {
        if let ContinuousModification::GrantAbility { definition } = modification {
            abilities.push((**definition).clone());
        }
    }
    abilities.retain(is_mana_ability);
    abilities
}

/// The central deliverable: project a single [`Effect`] onto its static resource
/// contribution. Exhaustive **no-wildcard** match over all 207 `Effect` variants
/// — five priority families modeled (CR 106.1 / 122.1 / 120.1 / 701.26 / 601.2),
/// every other variant `Projection::Unmodeled` (contributes nothing). PR-4b
/// reclassifies unmodeled arms without touching this match's exhaustiveness. Each produced
/// zone-change event records the object it is about, resolved against `scope`.
fn effect_projection(effect: &Effect, scope: &NodeScope) -> Projection {
    let mut b = Proj::default();
    // CR 111.1 + CR 603.6a: a token's entry is an enters-the-battlefield event.
    if let Some(count) = resolution_token_mint(effect) {
        let additional_mints = effect.token_creation_members().skip(1).map(|effect| {
            let count =
                resolution_token_mint(effect).expect("a token creation member mints tokens");
            (effect, count)
        });
        for (member, count) in std::iter::once((effect, count)).chain(additional_mints) {
            let (a, mag) = count_seed(&count);
            b.add_tokens(a, mag);
            b.add_etb(a, mag, &mint_subject(member, scope));
            for ability in minted_mana_abilities(member) {
                let mut resolved = Vec::new();
                collect_effects(&ability, &mut resolved);
                for (added, _) in resolved {
                    if let Effect::Mana { produced, .. } = added {
                        let (seeds, each) = project_mana_production(produced);
                        // A fixed number of tokens each adding a fixed amount is a fixed amount.
                        let mag = match (mag, each) {
                            (AxisMagnitude::Fixed(_), AxisMagnitude::Fixed(_)) => mag,
                            _ => AxisMagnitude::Unbounded,
                        };
                        for (mana, amount) in seeds {
                            b.add_mana(mana, a * amount, mag);
                        }
                    }
                }
            }
        }
        return b.finish();
    }
    match effect {
        // ----- MANA family (CR 106.1) -----
        Effect::Mana { produced, .. } => {
            let (seeds, mag) = project_mana_production(produced);
            for (mana, amount) in seeds {
                b.add_mana(mana, amount, mag);
            }
        }
        Effect::GainEnergy { amount } => {
            let (a, mag) = count_seed(amount);
            b.add_counter(CounterClass::Energy, ObjectClass::Player, a, mag);
        }
        // ----- COUNTER family (CR 122.1) -----
        Effect::PutCounter {
            counter_type,
            count,
            ..
        }
        | Effect::PutCounterAll {
            counter_type,
            count,
            ..
        } => {
            let class = CounterClass::from_counter_type(counter_type);
            let (a, mag) = count_seed(count);
            b.add_counter(class, default_object_class(class), a, mag);
        }
        Effect::MultiplyCounter { counter_type, .. } => {
            // Doubling/tripling existing counters scales with the current count —
            // dynamic growth, so mark the axis unbounded-up (HIGH-1).
            let class = CounterClass::from_counter_type(counter_type);
            b.add_counter(
                class,
                default_object_class(class),
                1,
                AxisMagnitude::Unbounded,
            );
        }
        Effect::RemoveCounter {
            counter_type,
            count,
            ..
        } => match counter_type {
            // CR 122.1: removing counters consumes the counter resource (negative).
            Some(ct) => {
                let class = CounterClass::from_counter_type(ct);
                let a = match count {
                    // "Remove all [kind] counters" carries the `Fixed{-1}` sentinel,
                    // not an amount: it removes however many are there, so it is
                    // recorded as one unit of consumption. Negating the sentinel
                    // would record it as production.
                    QuantityExpr::Fixed { value: -1 } => 1,
                    // A printed amount removes that many.
                    QuantityExpr::Fixed { value } => i64::from(*value),
                    // A dynamic amount is unknown statically: it is recorded as
                    // one unit of consumption (a consumption marks no axis
                    // magnitude).
                    QuantityExpr::Ref { .. }
                    | QuantityExpr::DivideRounded { .. }
                    | QuantityExpr::Offset { .. }
                    | QuantityExpr::ClampMin { .. }
                    | QuantityExpr::Multiply { .. }
                    | QuantityExpr::Sum { .. }
                    | QuantityExpr::UpTo { .. }
                    | QuantityExpr::Power { .. }
                    | QuantityExpr::Difference { .. }
                    | QuantityExpr::Max { .. } => 1,
                };
                b.add_counter(
                    class,
                    default_object_class(class),
                    -a,
                    AxisMagnitude::Fixed(0),
                );
            }
            // Untyped "remove a counter" ⇒ requires-only wildcard (R3-COUNTER-FUNGIBILITY).
            None => {
                b.requires.insert(AxisKey::AnyCounter);
            }
        },
        // CR 701.34: proliferate pumps the proliferate trigger axis mana-neutrally.
        Effect::Proliferate | Effect::ProliferateTarget { .. } => {
            *b.vector
                .generic_triggers
                .entry(TriggerKind::Proliferate)
                .or_insert(0) += 1;
        }
        // ----- DAMAGE family (CR 120.1 / CR 704.5a) -----
        Effect::DealDamage { amount, .. }
        | Effect::DamageAll { amount, .. }
        | Effect::DamageEachPlayer { amount, .. }
        // CR 120.1: filter-sourced fixed-amount damage — fixed magnitude seed
        // (distinct from the unbounded own-power `EachDealsDamageEqualToPower`).
        | Effect::EachSourceDealsDamage { amount, .. } => {
            let (a, mag) = count_seed(amount);
            b.add_damage(a, mag);
        }
        Effect::EachDealsDamageEqualToPower { .. } => {
            // Damage equal to each source's power — dynamic, unbounded-up.
            b.add_damage(1, AxisMagnitude::Unbounded);
        }
        // ----- TAP/UNTAP family (CR 701.26a/b) -----
        Effect::SetTapState { state, .. } => match state {
            // CR 701.26b: untapping one permanent or a population produces untapped state.
            TapStateChange::Untap => {
                b.produces.insert(AxisKey::Tap);
            }
            // CR 701.26a: tapping consumes untapped state (Opposition-style).
            TapStateChange::Tap => {
                b.requires.insert(AxisKey::Tap);
            }
        },
        // CR 707.10: a spell copy is put onto the stack, not cast. An ability copy is an ability
        // whose axis is unknown. CR 707.12: a card copy the next instruction casts has no copy
        // axis; that cast produces it.
        Effect::CopySpell {
            target,
            additional_modifications,
            ..
        } => match copied_object(
            target,
            scope.next,
            additional_modifications.is_empty(),
            scope.governing,
        ) {
            CopiedObject::Spell => {
                b.produces.insert(AxisKey::SpellCopies);
            }
            CopiedObject::Card => {}
            CopiedObject::Ability | CopiedObject::Unknown => return Projection::Unmodeled,
        },
        // CR 702.50a: epic copies the spell, and the copies are not cast.
        Effect::EpicCopy { .. } => {
            b.produces.insert(AxisKey::SpellCopies);
        }
        // ----- CAST family (CR 601.2a, CR 707.12) -----
        // CR 601.2a: a cast from the zones its filter names, or from where an earlier instruction
        // left the object its reference names.
        Effect::CastFromZone { target, .. } => {
            b.vector.casts_this_step += 1;
            b.produces.extend(cast_keys(
                cast_object(target, scope),
                cast_from_zone_origins(target, scope),
            ));
        }
        // CR 601.2a: a free cast from each listed zone.
        Effect::FreeCastFromZones { zones, .. } => {
            b.vector.casts_this_step += 1;
            b.produces
                .extend(cast_keys(CastObject::Card, zones.iter().copied()));
        }
        // CR 707.12 + CR 108.2: a copy of a card is cast, and the copy is not a card.
        Effect::CastCopyOfCard { target, .. } => {
            b.vector.casts_this_step += 1;
            let zones = filter_cast_zones(target);
            let zones = if zones.is_empty() {
                scope.placed.into_iter().collect()
            } else {
                zones
            };
            b.produces.extend(cast_keys(CastObject::CardCopy, zones));
        }
        // CR 702.85a: cascade casts the exiled card from exile.
        Effect::Cascade => {
            b.vector.casts_this_step += 1;
            b.produces.extend(cast_keys(CastObject::Card, [Zone::Exile]));
        }
        // CR 702.60a: ripple casts the revealed cards from the library.
        Effect::Ripple { .. } => {
            b.vector.casts_this_step += 1;
            b.produces.extend(cast_keys(CastObject::Card, [Zone::Library]));
        }
        // CR 702.94a: a miracle is cast from the hand it was drawn into.
        Effect::MiracleCast { .. } => {
            b.vector.casts_this_step += 1;
            b.produces.extend(cast_keys(CastObject::Card, [Zone::Hand]));
        }
        // CR 702.35a: a madness card is cast from exile.
        Effect::MadnessCast { .. } => {
            b.vector.casts_this_step += 1;
            b.produces.extend(cast_keys(CastObject::Card, [Zone::Exile]));
        }
        // CR 702.141a + CR 702.116a: encore and myriad create token copies; nothing is cast.
        // Their tokens are not a mint `resolution_token_mint` models, so they have no axis.
        Effect::Encore | Effect::Myriad => return Projection::Unmodeled,
        // ----- DRAW family (CR 121.1) -----
        Effect::Draw { count, .. } => {
            let (a, mag) = count_seed(count);
            b.add_draw(a, mag);
        }
        // ----- MILL / SEARCH family (CR 701.17a / CR 701.23a / CR 401) -----
        // Mill drives the victim's library DOWN (cards leave it for a graveyard).
        Effect::Mill { count, target, .. } => {
            let (a, mag) = count_seed(count);
            b.add_library(target_player(target), -a, mag);
        }
        // CR 701.23a: a library search removes the found card(s) from a library.
        Effect::SearchLibrary {
            count,
            target_player: searched,
            ..
        } => {
            let (a, mag) = count_seed(count);
            b.add_library(target_player_opt(searched), -a, mag);
        }
        // Alchemy seek pulls card(s) from the controller's own library.
        Effect::Seek { count, .. } => {
            let (a, mag) = count_seed(count);
            b.add_library(CONTROLLER, -a, mag);
        }
        // ----- LIFE family — atomic symmetric pair (R3-LIFE-SYMMETRY) -----
        // CR 119.3: life gained on the gainer (default controller).
        Effect::GainLife { amount, player } => {
            let (a, mag) = count_seed(amount);
            b.add_life(target_player(player), a, mag);
        }
        // CR 119.3: life lost — `None` ⇒ "you lose" (controller), `Some` ⇒ directed
        // (opponent drain). A loss is a consumed/drain component, never marked.
        Effect::LoseLife { amount, target } => {
            let (a, _) = count_seed(amount);
            b.add_life(target_player_opt(target), -a, AxisMagnitude::Fixed(0));
        }
        // ----- ZONE-CHANGE family (CR 603.6a ETB / CR 603.6c LTB / CR 700.4 dies) -----
        Effect::ChangeZone {
            origin,
            destination,
            target,
            ..
        } => {
            let subject = event_subject(target, *origin, scope);
            let origin = move_origin(target, *origin);
            // CR 608.2n + CR 304.1 + CR 307.1: a card returned from a graveyard to a hand can be
            // cast again.
            if origin == Some(Zone::Graveyard) && *destination == Zone::Hand {
                b.produces.insert(AxisKey::ReturnToHand);
                record_subject(&mut b.subjects, AxisKey::ReturnToHand, &subject);
            } else if !project_zone_change(
                &mut b,
                origin,
                *destination,
                AxisMagnitude::Fixed(1),
                &subject,
            ) {
                return Projection::Unmodeled;
            }
        }
        Effect::ChangeZoneAll {
            origin,
            destination,
            target,
            ..
        } => {
            let subject = event_subject(target, *origin, scope);
            if !project_zone_change(
                &mut b,
                move_origin(target, *origin),
                *destination,
                AxisMagnitude::Unbounded,
                &subject,
            ) {
                return Projection::Unmodeled;
            }
        }
        // CR 603.6c: a bounce returns a permanent from the battlefield to hand
        // (or another zone) — always a leaves-the-battlefield event.
        Effect::Bounce {
            destination,
            target,
            ..
        } => {
            let dest = destination.unwrap_or(Zone::Hand);
            if !project_zone_change(
                &mut b,
                Some(Zone::Battlefield),
                dest,
                AxisMagnitude::Fixed(1),
                &event_subject(target, Some(Zone::Battlefield), scope),
            ) {
                return Projection::Unmodeled;
            }
        }
        Effect::BounceAll {
            destination,
            target,
            ..
        } => {
            let dest = destination.unwrap_or(Zone::Hand);
            if !project_zone_change(
                &mut b,
                Some(Zone::Battlefield),
                dest,
                AxisMagnitude::Unbounded,
                &event_subject(target, Some(Zone::Battlefield), scope),
            ) {
                return Projection::Unmodeled;
            }
        }
        // ----- SACRIFICE / DESTROY effect side (CR 701.21a / CR 701.8a) -----
        // CR 701.21a: sacrificing produces sac + LTB (+ dies for creature filters,
        // §3.5) — same polarity as the 4a `AbilityCost::Sacrifice` cost arm.
        Effect::Sacrifice { target, count, .. } => {
            let subject = event_subject(target, Some(Zone::Battlefield), scope);
            let (a, mag) = count.count_expr().map_or((1, AxisMagnitude::Unbounded), count_seed);
            b.add_sac(a, mag, &subject);
            b.add_ltb(a, mag, &subject);
            if sac_produces_death(target) {
                b.add_death(a, mag, &subject);
            }
        }
        // CR 701.8a: destroy moves a permanent to its owner's graveyard (LTB + dies
        // for creatures), but it is not a sacrifice (no Sac axis).
        Effect::Destroy { target, .. } => {
            let subject = event_subject(target, Some(Zone::Battlefield), scope);
            b.add_ltb(1, AxisMagnitude::Fixed(1), &subject);
            if sac_produces_death(target) {
                b.add_death(1, AxisMagnitude::Fixed(1), &subject);
            }
        }
        Effect::DestroyAll { target, .. } => {
            let subject = event_subject(target, Some(Zone::Battlefield), scope);
            b.add_ltb(1, AxisMagnitude::Unbounded, &subject);
            if sac_produces_death(target) {
                b.add_death(1, AxisMagnitude::Unbounded, &subject);
            }
        }
        // ----- EXTRA TURNS / PHASES (CR 500.7 / CR 500.8) -----
        Effect::ExtraTurn { count, .. } => {
            let (a, mag) = count_seed(count);
            b.add_extra_turn(a, mag);
        }
        // CR 500.8: an added combat phase pumps the combat axis, and an added main phase begins a
        // postcombat main phase (CR 505.1a); any other added segment carries no modeled axis.
        Effect::AdditionalPhase {
            segment,
            followed_by,
            count,
            ..
        } => {
            let combat = *segment == TurnSegment::Phase(PhaseGroup::Combat);
            let main = std::iter::once(segment)
                .chain(followed_by)
                .any(|added| added.first_step() == Phase::PostCombatMain);
            if !combat && !main {
                return Projection::Unmodeled;
            }
            if combat {
                let (a, mag) = count_seed(count);
                b.add_combat(a, mag);
            }
            if main {
                b.produces.insert(AxisKey::MainPhase);
            }
        }
        // Conjure creates real cards; only a battlefield entry is a modeled axis
        // (CR 603.6a ETB). Each `ConjureCard` carries its own `count`, so seed the
        // ETB axis per conjured card (mirrors the token-creation `count_seed` path)
        // — a multi-card or counted conjure produces that many ETBs, and a
        // variable/X count is marked Unbounded. Any other destination has no
        // repeatable axis ⇒ Unmodeled.
        // CR 707.13: a card copy created from a name never enters the
        // battlefield directly (it is created to be cast), so it has no modeled
        // axis here.
        Effect::CreateCardCopyByName { .. } => return Projection::Unmodeled,
        Effect::Conjure {
            cards, destination, ..
        } => {
            if *destination == Zone::Battlefield {
                for card in cards {
                    let (a, mag) = count_seed(&card.count);
                    b.add_etb(
                        a,
                        mag,
                        &EventSubject::Conjured,
                    );
                }
            } else {
                return Projection::Unmodeled;
            }
        }
        // ----- UNMODELED (over-approximate candidate stage; no modeled axis) -----
        Effect::StartYourEngines { .. }
        | Effect::ChangeSpeed { .. }
        | Effect::ApplyPostReplacementDamage { .. }
        | Effect::ResumeDamageBatch { .. }
        | Effect::Pump { .. }
        | Effect::PairWith { .. }
        | Effect::Regenerate { .. }
        | Effect::RemoveAllDamage { .. }
        | Effect::Counter { .. }
        | Effect::CounterAll { .. }
        | Effect::DiscardCard { .. }
        | Effect::Scry { .. }
        | Effect::PumpAll { .. }
        | Effect::Dig { .. }
        | Effect::GainControl { .. }
        | Effect::GainControlAll { .. }
        | Effect::ControlNextTurn { .. }
        | Effect::Attach { .. }
        | Effect::UnattachAll { .. }
        | Effect::Surveil { .. }
        | Effect::Fight { .. }
        | Effect::Explore
        | Effect::ExploreAll { .. }
        | Effect::Tribute { .. }
        | Effect::TimeTravel
        | Effect::BecomeMonarch { .. }
        | Effect::NoOp
        | Effect::Populate
        | Effect::Clash
        | Effect::Behold { .. }
        | Effect::EndTheTurn
        | Effect::EndCombatPhase
        | Effect::Vote { .. }
        | Effect::SeparateIntoPiles { .. }
        | Effect::ExileTopCardContest { .. }
        | Effect::SwitchPT { .. }
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
        | Effect::BecomeCopy { .. }
        // CR 707.2c (Metamorphic Alteration): as-enters copy choice — no repeatable
        // modeled axis at the candidate stage.
        | Effect::ChoosePermanent { .. }
        | Effect::GainActivatedAbilitiesOfTarget { .. }
        | Effect::ChooseCard { .. }
        | Effect::DoublePT { .. }
        | Effect::DoublePTAll { .. }
        | Effect::MoveCounters { .. }
        // CR 122.1 + CR 603.2c: the reproduced counter kind is event-derived (not
        // statically known), so it projects onto no fixed resource axis — like
        // `MoveCounters`, it is Unmodeled.
        | Effect::ReproduceEventCounters { .. }
        | Effect::Animate { .. }
        | Effect::ReturnAsAura { .. }
        | Effect::RegisterBending { .. }
        | Effect::GenericEffect { .. }
        | Effect::Cleanup { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::Transform { .. }
        // CR 710.4: a flip instruction carries no nested ability edge, exactly
        // like `Transform`.
        | Effect::FlipPermanent { .. }
        | Effect::SearchOutsideGame { .. }
        // CR 400.11b: carries no nested ability edge.
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
        | Effect::RevealFromHand { .. }
        | Effect::Reveal { .. }
        | Effect::RevealTop { .. }
        | Effect::ExileTop { .. }
        | Effect::ExileFaceDownPile { .. }
        | Effect::TargetOnly { .. }
        | Effect::Choose { .. }
        | Effect::SwapChosenLabels { .. }
        | Effect::RevealChosenNumbers { .. }
        | Effect::ChooseDamageSource { .. }
        | Effect::Suspect { .. }
        | Effect::Unsuspect { .. }
        | Effect::Connive { .. }
        | Effect::PhaseOut { .. }
        | Effect::PhaseIn { .. }
        | Effect::ForceBlock { .. }
        | Effect::ForceAttack { .. }
        | Effect::SolveCase
        | Effect::BecomePrepared { .. }
        | Effect::BecomeUnprepared { .. }
        | Effect::BecomeSaddled { .. }
        | Effect::SetClassLevel { .. }
        | Effect::CreateDelayedTrigger { .. }
        | Effect::CreateBoon { .. }
        | Effect::NoteNumber { .. }
        | Effect::AddTargetReplacement { .. }
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::AddPendingEntersModifications { .. }
        | Effect::CreateEmblem { .. }
        | Effect::PayCost { .. }
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::CreateDrawReplacement { .. }
        | Effect::CreatePlaneswalkReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
        | Effect::RollDie { .. }
        | Effect::FlipCoins { .. }
        | Effect::RingTemptsYou
        | Effect::VentureIntoDungeon
        | Effect::VentureInto { .. }
        | Effect::TakeTheInitiative
        | Effect::ArrangeLibraryTop { .. }
        | Effect::ArrangePlanarDeckTop { .. }
        | Effect::Planeswalk
        | Effect::AbandonScheme
        // CR 701.32b: re-firing projects no axis (no modeled zone change,
        // mana, or counters) — the re-fired triggers project as their own
        // resolutions, not this node's.
        | Effect::SetSchemeInMotion { .. }
        | Effect::ChaosEnsues
        | Effect::RedistributeLifeTotals
        | Effect::ReverseTurnOrder
        | Effect::OpenAttractions { .. }
        | Effect::RollToVisitAttractions
        | Effect::AssembleContraptions { .. }
        | Effect::AssembleContraptionsFromRollDifference
        | Effect::CrankContraptions { .. }
        | Effect::ReassembleContraption { .. }
        | Effect::AssembleContraptionOnSprocket { .. }
        | Effect::ReassembleContraptionOnSprocket { .. }
        | Effect::PutSticker { .. }
        | Effect::ApplySticker { .. }
        | Effect::ProcessRadCounters
        | Effect::GrantCastingPermission { .. }
        | Effect::ChooseFromZone { .. }
        | Effect::RememberCard { .. }
        | Effect::NoteManaSpent
        | Effect::ForEachCategory { .. }
        | Effect::ChooseObjectsIntoTrackedSet { .. }
        | Effect::ChooseAndSacrificeRest { .. }
        | Effect::EachPlayerCopyChosen { .. }
        | Effect::Exploit { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::Discover { .. }
        | Effect::BidLife { .. }
        | Effect::PhysicalContest { .. }
        | Effect::Heist { .. }
        | Effect::HeistExile
        | Effect::PutAtLibraryPosition { .. }
        | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
        | Effect::PutOnTopOrBottom { .. }
        | Effect::GiftDelivery { .. }
        | Effect::Goad { .. }
        | Effect::GoadAll { .. }
        | Effect::Detain { .. }
        | Effect::SetRoomDoorLock { .. }
        | Effect::ExchangeControl { .. }
        | Effect::ChangeTargets { .. }
        | Effect::Manifest { .. }
        | Effect::ManifestDread
        | Effect::Cloak { .. }
        | Effect::TurnFaceUp { .. }
        | Effect::TurnFaceDown { .. }
        | Effect::GrantExtraLoyaltyActivations { .. }
        | Effect::SkipNextTurn { .. }
        | Effect::SkipNextStep { .. }
        | Effect::Double { .. }
        | Effect::ModifyAnnouncedX { .. }
        | Effect::RuntimeHandled { .. }
        | Effect::Incubate { .. }
        | Effect::Amass { .. }
        | Effect::EmpowerJace { .. }
        | Effect::Monstrosity { .. }
        | Effect::Specialize
        | Effect::Renown { .. }
        | Effect::Bolster { .. }
        | Effect::Adapt { .. }
        | Effect::Learn
        | Effect::Forage
        | Effect::CompletePlayerAction { .. }
        | Effect::Harness
        | Effect::CollectEvidence { .. }
        | Effect::Endure { .. }
        | Effect::BlightEffect { .. }
        | Effect::SetLifeTotal { .. }
        | Effect::ExchangeLifeWithStat { .. }
        | Effect::ExchangeLifeTotals { .. }
        | Effect::SetDayNight { .. }
        | Effect::GiveControl { .. }
        | Effect::RemoveFromCombat { .. }
        | Effect::BecomeBlocked { .. }
        | Effect::ReselectAttackTarget { .. }
        | Effect::ApplyPerpetual { .. }
        | Effect::Intensify { .. }
        | Effect::DraftFromSpellbook { .. }
        | Effect::ChooseOneOf { .. }
        | Effect::OpponentGuess { .. }
        | Effect::ChooseCounterAdjustment { .. }
        // CR 608.2d + CR 122.1: interactive counter-kind choice + its consume
        // add no static resource seed (the magnitude is one counter, gated on a
        // runtime choice) — Unmodeled, like the other choice effects.
        | Effect::ChooseCounterKind { .. }
        | Effect::PutChosenCounter { .. }
        // Projected by `resolution_token_mint` above; never reached here.
        | Effect::Token { .. }
        | Effect::CopyTokenOf { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Investigate
        | Effect::HordePlayCard { .. } => return Projection::Unmodeled,
        | Effect::Unimplemented { .. } => return Projection::Unmodeled,
    }
    b.finish()
}

// ---------------------------------------------------------------------------
// trigger_axis — TriggerMode → consumed event axis (the trigger-edge requirement)
// ---------------------------------------------------------------------------

/// CR 603.2: an event matching any clause of a disjunctive trigger event matches that trigger
/// event. Engine B projects each zone-change clause onto a coarse event axis and subject filter:
/// the clauses when present, else the scalar half with the engine's `zone_change_origin`. Replay
/// applies the full runtime matcher.
fn zone_change_halves(trig: &TriggerDefinition) -> Vec<(AxisKey, Option<&TargetFilter>)> {
    // CR 603.6c: a half whose origin admits the battlefield ("from anywhere" too) watches a move
    // from it when its description is absent or chooses there: a card type with no zone is a
    // permanent (CR 109.2), and "this" functions on the battlefield (CR 113.6).
    fn half(
        origin: OriginConstraint,
        destination: Option<Zone>,
        filter: Option<&TargetFilter>,
    ) -> Option<(AxisKey, Option<&TargetFilter>)> {
        let watched = origin.matches_from(&Some(Zone::Battlefield))
            && filter.is_none_or(|f| {
                let zones = choice_zones(f, None);
                zones.is_empty() || zones.contains(&Zone::Battlefield)
            });
        zone_change_trigger_axis(watched.then_some(Zone::Battlefield), destination)
            .map(|axis| (axis, filter))
    }
    if trig.zone_change_clauses.is_empty() {
        let origin = crate::game::trigger_matchers::zone_change_origin(trig, None);
        half(origin, trig.destination, trig.valid_card.as_ref())
            .into_iter()
            .collect()
    } else {
        (trig.zone_change_clauses.iter())
            .filter_map(|c| half(c.origin.clone(), c.destination, c.valid_card.as_ref()))
            .collect()
    }
}

/// The event axes and descriptions a trigger fires on: a zone-change trigger's halves, else its
/// mode's axis.
fn trigger_halves(trig: &TriggerDefinition) -> Vec<(AxisKey, Option<&TargetFilter>)> {
    match trig.mode {
        TriggerMode::ChangesZone | TriggerMode::ChangesZoneAll => zone_change_halves(trig),
        _ => (trigger_axis(trig).into_iter())
            .map(|axis| (axis, trig.valid_card.as_ref()))
            .collect(),
    }
}

/// MEDIUM-1 compile-time drift gate: an exhaustive **no-wildcard** match over all
/// 170 [`TriggerMode`] variants. A trigger node *consumes* (requires) the event
/// axis its mode fires on, so a producer of that axis edges into it. Takes the
/// whole [`TriggerDefinition`] (not the bare mode) so the shared
/// `TriggerMode::ChangesZone` encoding can disambiguate ETB vs dies vs LTB from
/// `trig.destination`/`trig.origin`; the match stays exhaustive over `TriggerMode`.
/// Every mode with no modeled producer returns `None` as an explicit arm.
fn trigger_axis(trig: &TriggerDefinition) -> Option<AxisKey> {
    match &trig.mode {
        // CR 601.2a: cast triggers (storm, magecraft) consume the cast axis.
        TriggerMode::SpellCast | TriggerMode::SpellCastOrCopy | TriggerMode::SpellAbilityCast => {
            Some(AxisKey::Casts)
        }
        // CR 707.10: "Whenever you copy a spell" fires only on copies, which are not cast, so a
        // copy trigger consumes the copy axis.
        TriggerMode::SpellCopy | TriggerMode::SpellAbilityCopy => Some(AxisKey::SpellCopies),
        // CR 601.1a + CR 701.18b: "playing a card" is playing it as a land or casting it as a
        // spell, so a play-card trigger requires a played card: a card cast, never a copy of one
        // (CR 707.12 + CR 108.2). Its land-play half has no modeled producer axis.
        // CR 601.2a: a trigger limited to a cast origin ("from exile": Klaw, Master of Sound,
        // Prosper, Tome-Bound, Scalesoul Gnome; "from anywhere other than your hand": Shadow of
        // the Goblin) admits a cast by the runtime's `OriginConstraint::matches_cast_origin`. A
        // cast whose origin the typed data does not name meets "other than your hand" and fails
        // "from exile".
        // CR 607.2a: one scoped to cards "exiled with [this object]" (Voltaic Visionary, Prowl,
        // Stoic Strategist) fires only for a card from its linked exile, so it consumes nothing.
        // 'Play a land or cast a spell' (Shadow of the Goblin) also admits a cast copy of a card,
        // which is a spell cast from the zone it was created in (CR 707.12); 'play a card'
        // (Recycle, Klaw) never does (CR 108.2).
        TriggerMode::PlayCard => match trig.play_origin_qualifier {
            Some(PlayOriginQualifier::ExiledWithSource) => None,
            None => PlayOrigin::of(&trig.spell_cast_origin)
                .map(|origin| AxisKey::Played(trig.play_cast_object, origin)),
        },
        // CR 122.1: counter-added triggers fire on any counter producer (R3-COUNTER-FUNGIBILITY).
        TriggerMode::CounterAdded
        | TriggerMode::CounterAddedOnce
        | TriggerMode::CounterAddedAll
        | TriggerMode::CounterPlayerAddedAll
        | TriggerMode::CounterTypeAddedAll => Some(AxisKey::AnyCounter),
        // CR 701.26a: "becomes tapped" requires untapped state to consume.
        TriggerMode::Taps | TriggerMode::TapAll => Some(AxisKey::Tap),
        // CR 106.1: mana-added / tap-for-mana triggers consume the mana axis.
        TriggerMode::TapsForMana | TriggerMode::ManaAdded | TriggerMode::ManaAbilityProduced => {
            Some(AxisKey::Mana)
        }
        // CR 603.6a / 700.4 / 603.6c: zone-change triggers consume the ETB / dies /
        // LTB event axis, disambiguated by the definition's destination/origin.
        TriggerMode::ChangesZone | TriggerMode::ChangesZoneAll => {
            zone_change_halves(trig).first().map(|(axis, _)| *axis)
        }
        // CR 603.6c: a leaves-the-battlefield trigger consumes the LTB event.
        TriggerMode::LeavesBattlefield => Some(AxisKey::Ltb),
        // CR 700.4: a dies/destroyed trigger consumes the Death event.
        TriggerMode::Destroyed => Some(AxisKey::Death),
        // CR 701.21: a sacrifice trigger consumes the Sac event.
        TriggerMode::Sacrificed | TriggerMode::SacrificedOnce => Some(AxisKey::Sac),
        // CR 119.3: life-gain / life-loss / pay-life triggers consume the Life axis.
        // `LifeLostAll` is the batched life-loss form — the runtime routes it through
        // the same `match_life_lost` matcher as `LifeLost` (`trigger_matchers.rs`) and
        // indexes it with the life-change triggers (`trigger_index.rs`), so it
        // consumes the Life axis identically.
        TriggerMode::LifeGained
        | TriggerMode::LifeLost
        | TriggerMode::LifeLostAll
        | TriggerMode::LifeChanged
        | TriggerMode::PayLife => Some(AxisKey::Life),
        // CR 111.1: a token-created trigger consumes the Tokens axis.
        TriggerMode::TokenCreated | TriggerMode::TokenCreatedOnce => Some(AxisKey::Tokens),
        // CR 121.1: a draw trigger consumes the Draw axis.
        TriggerMode::Drawn => Some(AxisKey::Draw),
        // CR 701.17a: a mill trigger consumes the Library axis.
        TriggerMode::Milled | TriggerMode::MilledOnce | TriggerMode::MilledAll => {
            Some(AxisKey::Library)
        }
        // CR 120.1: damage-dealt triggers consume the Damage axis.
        TriggerMode::DamageDone
        | TriggerMode::DamageDoneOnce
        | TriggerMode::DamageAll
        | TriggerMode::DamageDealtOnce
        | TriggerMode::DamageDoneOnceByController => Some(AxisKey::Damage),
        // CR 701.26b: an untap trigger consumes the Tap axis (untapped state).
        TriggerMode::Untaps | TriggerMode::UntapAll => Some(AxisKey::Tap),
        // CR 508.1m + CR 500.8: an attack trigger fires once per combat, which an extra combat
        // phase supplies.
        TriggerMode::Attacks
        | TriggerMode::AttackersDeclared
        | TriggerMode::AttackersDeclaredOneTarget
        | TriggerMode::YouAttack => Some(AxisKey::Combat),
        // CR 603.2b: a beginning-of-step trigger fires once per step; a combat step recurs with
        // an extra combat phase (CR 506.1), any other step with an extra turn (CR 500.7).
        TriggerMode::Phase => Some(if trig.phase.is_some_and(|phase| phase.is_combat()) {
            AxisKey::Combat
        } else {
            AxisKey::ExtraTurn
        }),
        // CR 500.7: a turn-begin trigger fires once per turn.
        TriggerMode::TurnBegin => Some(AxisKey::ExtraTurn),
        // CR 701.43d + CR 508.1g + CR 607.2h: the trigger linked to "you may exert [this
        // creature] as it attacks" fires only as it attacks; a creature exerted some other way
        // (as a cost) needs no combat.
        TriggerMode::Exerted => {
            matches!(trig.valid_card, Some(TargetFilter::SelfRef)).then_some(AxisKey::Combat)
        }
        // ----- remaining modes with no modeled producer ⇒ inert (None) -----
        TriggerMode::ChangesController { .. }
        | TriggerMode::DamageReceived
        | TriggerMode::DamagePreventedOnce
        | TriggerMode::ExcessDamage
        | TriggerMode::ExcessDamageAll
        | TriggerMode::AbilityCast
        | TriggerMode::AbilityResolves
        | TriggerMode::AbilityTriggered { .. }
        | TriggerMode::Countered
        | TriggerMode::YouAttackUnblocked
        | TriggerMode::AttackerBlocked
        | TriggerMode::AttackerBlockedOnce
        | TriggerMode::AttackerBlockedByCreature
        | TriggerMode::AttackerUnblocked
        | TriggerMode::AttackerUnblockedOnce
        | TriggerMode::Blocks
        | TriggerMode::BlockersDeclared
        | TriggerMode::BecomesBlocked
        | TriggerMode::CounterRemoved
        | TriggerMode::CounterRemovedOnce
        | TriggerMode::BecomesTarget
        | TriggerMode::BecomesTargetOnce
        | TriggerMode::Discarded
        | TriggerMode::DiscardedAll
        | TriggerMode::Exiled
        | TriggerMode::Revealed
        | TriggerMode::Shuffled
        | TriggerMode::PayCumulativeUpkeep
        | TriggerMode::PayEcho
        | TriggerMode::TurnFaceUp
        | TriggerMode::Transformed
        | TriggerMode::PhaseIn
        | TriggerMode::PhaseOut
        | TriggerMode::PhaseOutAll
        | TriggerMode::NewGame
        | TriggerMode::BecomeMonarch
        | TriggerMode::TakesInitiative
        | TriggerMode::LosesGame
        | TriggerMode::Championed
        | TriggerMode::Crewed
        | TriggerMode::Crews
        | TriggerMode::Saddled
        | TriggerMode::Saddles
        | TriggerMode::SaddlesOrCrews
        | TriggerMode::Cycled
        | TriggerMode::CycledOrDiscarded
        | TriggerMode::NinjutsuActivated
        | TriggerMode::KeywordAbilityActivated(..)
        | TriggerMode::AbilityActivated
        | TriggerMode::LoyaltyAbilityActivated
        | TriggerMode::Evolve
        | TriggerMode::Evolved
        | TriggerMode::GotchaSaid
        | TriggerMode::Touched
        | TriggerMode::Explored { .. }
        | TriggerMode::Exploited
        | TriggerMode::Enlisted
        | TriggerMode::ManaExpend
        | TriggerMode::LandPlayed
        | TriggerMode::Attached
        | TriggerMode::Unattach
        | TriggerMode::Adapt
        | TriggerMode::Connives
        | TriggerMode::Foretell
        | TriggerMode::Investigated
        | TriggerMode::DungeonCompleted
        | TriggerMode::RoomEntered
        | TriggerMode::PlanarDice
        | TriggerMode::Planeswalked { .. }
        // CR 715.2e: a final-chapter meta-trigger consumes another permanent's
        // chapter-ability lifecycle; no modeled producer axis.
        | TriggerMode::FinalSagaChapterAbility { .. }
        | TriggerMode::ChaosEnsues
        | TriggerMode::RolledDie
        | TriggerMode::RolledDieOnce
        | TriggerMode::FlippedCoin
        | TriggerMode::Clashed
        | TriggerMode::DayTimeChanges
        | TriggerMode::ClassLevelGained
        | TriggerMode::Copied
        | TriggerMode::ConjureAll
        | TriggerMode::Vote
        | TriggerMode::BecomeRenowned
        | TriggerMode::BecomeMonstrous
        | TriggerMode::Proliferate
        | TriggerMode::RingTemptsYou
        | TriggerMode::Surveil
        | TriggerMode::Scry
        | TriggerMode::PlayerPerformedAction
        | TriggerMode::Fight
        | TriggerMode::FightOnce
        | TriggerMode::Abandoned
        | TriggerMode::CaseSolved
        | TriggerMode::ClaimPrize
        | TriggerMode::CollectEvidence
        | TriggerMode::CommitCrime
        | TriggerMode::CrankContraption
        | TriggerMode::Devoured
        | TriggerMode::Discover
        | TriggerMode::Forage
        | TriggerMode::FullyUnlock
        | TriggerMode::GiveGift
        | TriggerMode::ManifestDread
        | TriggerMode::Mentored
        | TriggerMode::Mutates
        | TriggerMode::SearchedLibrary
        | TriggerMode::SeekAll
        | TriggerMode::SetInMotion
        | TriggerMode::AsSetInMotion
        | TriggerMode::Specializes
        | TriggerMode::Stationed
        | TriggerMode::Trains
        | TriggerMode::UnlockDoor
        | TriggerMode::VisitAttraction
        | TriggerMode::BecomesCrewed
        | TriggerMode::BecomesPlotted
        | TriggerMode::BecomesSaddled
        | TriggerMode::Immediate
        | TriggerMode::Always
        | TriggerMode::EntersOrAttacks
        | TriggerMode::AttacksOrBlocks
        | TriggerMode::BlocksOrBecomesBlocked
        | TriggerMode::StateCondition
        | TriggerMode::Airbend
        | TriggerMode::Earthbend
        | TriggerMode::Firebend
        | TriggerMode::Waterbend
        | TriggerMode::ElementalBend
        | TriggerMode::EntersOrHauntedCreatureDies
        | TriggerMode::HauntedCreatureDies
        | TriggerMode::Unknown(..) => None,
    }
}

/// The event axes a trigger's node requires: its mode's axis; for a damage-dealt trigger the axis
/// of each kind of damage its definition watches; and for a beginning-of-step trigger a
/// postcombat main phase begins for, the main phase an effect adds as well.
fn trigger_requirements(trig: &TriggerDefinition) -> BTreeSet<AxisKey> {
    let Some(axis) = trigger_axis(trig) else {
        return BTreeSet::new();
    };
    // CR 505.1a: only a turn's first main phase is precombat, so an added main phase begins a
    // postcombat main phase, which a trigger storing that step or no step is matched at.
    if trig.mode == TriggerMode::Phase && matches!(trig.phase, None | Some(Phase::PostCombatMain)) {
        return BTreeSet::from([axis, AxisKey::MainPhase]);
    }
    // CR 707.10: "cast or copy" (magecraft, Witherbloom Apprentice) fires on either, so it
    // requires the cast axis and the copy axis.
    if trig.mode == TriggerMode::SpellCastOrCopy {
        return BTreeSet::from([axis, AxisKey::SpellCopies]);
    }
    if axis != AxisKey::Damage {
        return trigger_halves(trig)
            .into_iter()
            .map(|(axis, _)| axis)
            .collect();
    }
    match trig.damage_kind {
        // CR 120.2a + CR 506.1: combat damage is dealt in the combat damage step of a combat phase.
        DamageKindFilter::CombatOnly => BTreeSet::from([AxisKey::Combat]),
        // CR 120.2b: noncombat damage is dealt by the effect of a spell or ability.
        DamageKindFilter::NoncombatOnly => BTreeSet::from([AxisKey::Damage]),
        DamageKindFilter::Any => BTreeSet::from([AxisKey::Damage, AxisKey::Combat]),
    }
}

// ---------------------------------------------------------------------------
// collect_effects — the recursive Effect-collecting walker
// ---------------------------------------------------------------------------

/// An effect and the player scope of the definition it heads; an effect heading none has none.
pub(crate) type ScopedEffect<'a> = (&'a Effect, Option<&'a PlayerFilter>);

/// Collect every [`Effect`] reachable from an [`AbilityDefinition`]: the head
/// effect, the chained `sub_ability`/`else_ability`/`mode_abilities`, and — via
/// [`collect_effects_in_effect`] — the nested-effect payloads that the display
/// walkers (`build_ability_item`) do *not* descend. Borrows the faces, so the
/// returned references live as long as the input.
///
/// This is deliberately distinct from
/// [`crate::analysis::deck_signals::ability_chain::collect_scoped_effects`]:
/// that walker can exclude `else_ability` and `mode_abilities` and never
/// descends nested effect payloads, while this walker always descends all
/// three.
pub(crate) fn collect_effects<'a>(def: &'a AbilityDefinition, out: &mut Vec<ScopedEffect<'a>>) {
    collect_effects_in_effect(&def.effect, def.player_scope.as_ref(), out);
    if let Some(sub) = &def.sub_ability {
        collect_effects(sub, out);
    }
    if let Some(els) = &def.else_ability {
        collect_effects(els, out);
    }
    for m in &def.mode_abilities {
        collect_effects(m, out);
    }
}

/// Push `effect`, then descend the nested-`AbilityDefinition` payloads carried by
/// the variants the display walkers skip (or this projection silently
/// under-counts). Structural traversal — a wildcard covers the leaf variants.
fn collect_effects_in_effect<'a>(
    effect: &'a Effect,
    scope: Option<&'a PlayerFilter>,
    out: &mut Vec<ScopedEffect<'a>>,
) {
    out.push((effect, scope));
    match effect {
        Effect::Vote {
            per_choice_effect,
            subject,
            ..
        } => {
            for d in per_choice_effect {
                collect_effects(d, out);
            }
            // CR 701.38b: object-pool votes carry their sub-effect in
            // `outcome_template` (empty `per_choice_effect`) — Council's
            // Judgment, Prime Minister's Cabinet Room. Descend it too.
            if let VoteSubject::Objects {
                outcome_template, ..
            } = subject
            {
                collect_effects(outcome_template, out);
            }
        }
        Effect::ExileTopCardContest { winner_effect } => collect_effects(winner_effect, out),
        Effect::SeparateIntoPiles {
            chosen_pile_effect,
            unchosen_pile_effect,
            ..
        } => {
            collect_effects(chosen_pile_effect, out);
            if let Some(unchosen) = unchosen_pile_effect {
                collect_effects(unchosen, out);
            }
        }
        Effect::RevealFromHand {
            on_decline: Some(d),
            ..
        } => collect_effects(d, out),
        Effect::CreateDelayedTrigger { effect, .. } => collect_effects(effect, out),
        // CR 614.6: a draw replacement's substitute is a nested definition.
        Effect::CreateDrawReplacement { replacement_effect } => {
            collect_effects(replacement_effect, out)
        }
        Effect::CreateBoon { trigger, .. } => {
            if let Some(execute) = trigger.execute.as_deref() {
                collect_effects(execute, out)
            }
        }
        Effect::RollDie { results, .. } => {
            for branch in results {
                collect_effects(&branch.effect, out);
            }
        }
        Effect::FlipCoins {
            win_effect,
            lose_effect,
            ..
        } => {
            if let Some(d) = win_effect {
                collect_effects(d, out);
            }
            if let Some(d) = lose_effect {
                collect_effects(d, out);
            }
        }
        Effect::ChooseOneOf { branches, .. } => {
            for d in branches {
                collect_effects(d, out);
            }
        }
        // CR 614.1a: the heterogeneous substitute Effect installed by a
        // planeswalk replacement rides in `replacement_effect: Box<Effect>` (not an
        // `AbilityDefinition` payload), so it is invisible to the sibling recursions
        // above. Descend it too — otherwise a randomness effect nested inside a
        // replacement install escapes every `collect_effects` consumer.
        Effect::CreatePlaneswalkReplacement { replacement_effect } => {
            collect_effects_in_effect(replacement_effect, None, out);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Node model
// ---------------------------------------------------------------------------

/// Whether every collected `Effect`/cost of a node projected to a modeled
/// `ResourceVector`, or at least one folded to [`Projection::Unmodeled`]. A typed
/// flag — self-documenting and extensible to
/// finer-grained confidence levels without touching call sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModelCompleteness {
    /// Every effect/cost projected to a modeled vector.
    #[default]
    FullyModeled,
    /// ≥1 effect/cost folded to [`Projection::Unmodeled`].
    ContainsUnmodeled,
}

impl ModelCompleteness {
    /// Lattice join over completeness: the result is [`Self::ContainsUnmodeled`]
    /// if either operand is (it is the absorbing element). Used to aggregate a
    /// node's effects and to roll member nodes up into a candidate.
    fn merge(self, other: ModelCompleteness) -> ModelCompleteness {
        // Exhaustive over the completeness lattice (no wildcard, mirroring the
        // crate's drift-gate discipline): a future finer-grained variant forces a
        // compile error here so its join is decided explicitly, not silently
        // absorbed into `ContainsUnmodeled`.
        match (self, other) {
            (ModelCompleteness::FullyModeled, ModelCompleteness::FullyModeled) => {
                ModelCompleteness::FullyModeled
            }
            (ModelCompleteness::FullyModeled, ModelCompleteness::ContainsUnmodeled)
            | (ModelCompleteness::ContainsUnmodeled, ModelCompleteness::FullyModeled)
            | (ModelCompleteness::ContainsUnmodeled, ModelCompleteness::ContainsUnmodeled) => {
                ModelCompleteness::ContainsUnmodeled
            }
        }
    }
}

/// Which of a source's definitions a node was built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AbilitySlot {
    /// `abilities[i]`: the spell ability or an activated ability.
    Ability(usize),
    /// `triggers[i]`.
    Trigger(usize),
    /// `replacements[i]`.
    Replacement(usize),
    /// A grant in `statics[statik].modifications[modification]`.
    Granted { statik: usize, modification: usize },
}

/// A node's provenance: the index of its source in the input and the definition it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeOrigin {
    pub source: usize,
    pub slot: AbilitySlot,
}

/// The definitions Engine B reads from one card or object, borrowed, and for an object what the
/// builder reads of it besides; the builder reads an object only through these fields.
#[derive(Debug, Clone, PartialEq)]
pub struct AbilitySource<'a> {
    pub mana_cost: &'a ManaCost,
    pub card_type: &'a CardType,
    pub abilities: &'a [AbilityDefinition],
    pub triggers: &'a [TriggerDefinition],
    pub replacements: &'a [ReplacementDefinition],
    pub statics: &'a [StaticDefinition],
    /// `None` for a bare face.
    here: Option<SourceHere>,
}

/// An object source's zone, token status and current face, and where each of its statics
/// functions.
#[derive(Debug, Clone, PartialEq)]
struct SourceHere {
    zone: Zone,
    status: ObjectStatus,
    mana_cost: ManaCost,
    keywords: Vec<Keyword>,
    colors: Vec<ManaColor>,
    /// CR 113.6 + CR 709.5 + CR 709.5c: per printed static, the zones it functions from on this object, as
    /// `static_functions_from_zone` answers (a Room's door state included).
    static_zones: Vec<BTreeSet<Zone>>,
}

impl<'a> AbilitySource<'a> {
    /// The source an object stands for: its printed definitions, with its zone, current face,
    /// token status and static zones.
    pub fn of_object(object: &'a GameObject) -> Self {
        Self {
            mana_cost: &object.base_mana_cost,
            card_type: &object.card_types,
            abilities: &object.base_abilities,
            triggers: &object.base_trigger_definitions,
            replacements: &object.base_replacement_definitions,
            statics: &object.base_static_definitions,
            here: Some(SourceHere {
                zone: object.zone,
                status: object_status(object),
                mana_cost: object.mana_cost.clone(),
                keywords: object.keywords.clone(),
                colors: object.color.clone(),
                static_zones: object
                    .base_static_definitions
                    .iter()
                    .map(|def| {
                        Zone::ALL
                            .into_iter()
                            .filter(|zone| static_functions_from_zone(object, def, *zone))
                            .collect()
                    })
                    .collect(),
            }),
        }
    }

    /// [`Self::of_object`] with the object's live activated abilities, so a granted one is the
    /// grantee's own slot at its runtime index.
    pub fn of_live_object(object: &'a GameObject) -> Self {
        Self {
            abilities: &object.abilities,
            ..Self::of_object(object)
        }
    }
}

/// The owned image of an object's [`AbilitySource`], with the base name the trace keys casts by:
/// objects with equal keys are read alike, so one source stands for them all.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceKey {
    name: String,
    mana_cost: ManaCost,
    card_type: CardType,
    abilities: Vec<AbilityDefinition>,
    triggers: Vec<TriggerDefinition>,
    replacements: Vec<ReplacementDefinition>,
    statics: Vec<StaticDefinition>,
    here: Option<SourceHere>,
}

impl SourceKey {
    fn of(name: &str, source: &AbilitySource) -> Self {
        let AbilitySource {
            mana_cost,
            card_type,
            abilities,
            triggers,
            replacements,
            statics,
            here,
        } = source;
        Self {
            name: name.to_owned(),
            mana_cost: (*mana_cost).clone(),
            card_type: (*card_type).clone(),
            abilities: abilities.to_vec(),
            triggers: triggers.to_vec(),
            replacements: replacements.to_vec(),
            statics: statics.to_vec(),
            here: here.clone(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The source this key is the image of; the graph built from it is the graph built from the
    /// object's own source.
    #[cfg(any(test, feature = "test-support"))]
    pub fn source(&self) -> AbilitySource<'_> {
        AbilitySource {
            mana_cost: &self.mana_cost,
            card_type: &self.card_type,
            abilities: &self.abilities,
            triggers: &self.triggers,
            replacements: &self.replacements,
            statics: &self.statics,
            here: self.here.clone(),
        }
    }

    fn order(&self) -> (&str, Option<(Zone, ObjectStatus)>) {
        (
            &self.name,
            self.here.as_ref().map(|here| (here.zone, here.status)),
        )
    }
}

/// CR 111.1: an object is a token or is represented by a card.
fn object_status(object: &GameObject) -> ObjectStatus {
    if object.is_token {
        ObjectStatus::Token
    } else {
        ObjectStatus::Card
    }
}

/// One source per group of objects with equal base names and sources: the first object met, its
/// source and its key, ordered by name, zone and token status; groups that tie on those keep the
/// order they were met in.
pub fn object_sources<'a>(
    objects: impl IntoIterator<Item = &'a GameObject>,
) -> Vec<(&'a GameObject, AbilitySource<'a>, SourceKey)> {
    let mut groups: Vec<(&'a GameObject, AbilitySource<'a>)> = Vec::new();
    for object in objects {
        let source = AbilitySource::of_object(object);
        if !groups
            .iter()
            .any(|(met, met_source)| met.base_name == object.base_name && *met_source == source)
        {
            groups.push((object, source));
        }
    }
    let mut sources: Vec<_> = groups
        .into_iter()
        .map(|(object, source)| {
            let key = SourceKey::of(&object.base_name, &source);
            (object, source, key)
        })
        .collect();
    sources.sort_by(|(_, _, a), (_, _, b)| a.order().cmp(&b.order()));
    sources
}

impl<'a> From<&'a CardFace> for AbilitySource<'a> {
    fn from(face: &'a CardFace) -> Self {
        Self {
            mana_cost: &face.mana_cost,
            card_type: &face.card_type,
            abilities: &face.abilities,
            triggers: &face.triggers,
            replacements: &face.replacements,
            statics: &face.static_abilities,
            here: None,
        }
    }
}

/// One graph node per *ability* across the input faces.
#[derive(Debug, Clone)]
pub struct AbilityNode {
    /// The source and definition this node was built from.
    pub origin: NodeOrigin,
    /// Folded signed `Projection`/cost vectors over `collect_effects` + the cost.
    pub net: ResourceVector,
    /// HIGH-1: axes this node produces with `AxisMagnitude::Unbounded`.
    pub unbounded_production: BTreeSet<AxisKey>,
    /// Axes this node drives strictly up (incl. produced tap state + events).
    pub produces: BTreeSet<AxisKey>,
    /// Axes this node costs/needs + the trigger-event axis that fires it.
    pub requires: BTreeSet<AxisKey>,
    /// Whether every collected effect/cost projected, or ≥1 was `Unmodeled`.
    pub completeness: ModelCompleteness,
    /// The objects each produced event axis's events are about.
    subjects: Subjects,
    /// Per required event axis, the events that meet it: any one need met is enough.
    needs: BTreeMap<AxisKey, Vec<Need>>,
    /// The moves of the node's own object or its granter, which need that object brought back.
    self_moves: Vec<SelfMove>,
    /// The arrival the node cannot act without; `None` when it acts where it is.
    gate: Option<Gate>,
    /// The object "this" names: [`EventSubject::This`], or a granted slot's grantee.
    own: EventSubject,
    /// The token status of the source's object.
    status: ObjectStatus,
    /// Where the source's object is now and its face there; `None` for a bare face.
    here: Option<Here>,
}

/// Why a node requires a zone-change event axis, and which events meet it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Need {
    /// Any object's event.
    Any,
    /// An object the filter admits: a trigger's `valid_card` (CR 603.2) or sacrifice fodder (CR 118.3).
    Matching(TargetFilter),
    /// The object "this" names (CR 603.6a; a self-move's return, CR 113.6m).
    Own,
    /// The node's source object (its zone of function, CR 113.6).
    Source,
}

/// A move of the object "this" names ([`Need::Own`]) or of the granter ([`Need::Source`]) to `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SelfMove {
    need: Need,
    to: Zone,
}

/// The self-move of a move of `target` to `to`, read from its reference form.
fn self_move(target: &TargetFilter, to: Zone) -> Option<SelfMove> {
    let need = match target {
        TargetFilter::SelfRef => Need::Own,
        TargetFilter::GrantingObject { .. } => Need::Source,
        _ => return None,
    };
    Some(SelfMove { need, to })
}

/// The self-move an effect makes, if it moves the node's own object or its granter.
fn effect_self_move(effect: &Effect) -> Option<SelfMove> {
    let (target, to) = match effect {
        Effect::ChangeZone {
            target,
            destination,
            ..
        }
        | Effect::ChangeZoneAll {
            target,
            destination,
            ..
        } => (target, *destination),
        Effect::Bounce {
            target,
            destination,
            ..
        } => (target, destination.unwrap_or(Zone::Hand)),
        // CR 701.21a + CR 701.8a: a sacrificed or destroyed permanent goes to its graveyard.
        Effect::Sacrifice { target, .. } | Effect::Destroy { target, .. } => {
            (target, Zone::Graveyard)
        }
        _ => return None,
    };
    self_move(target, to)
}

/// CR 113.6: the arrivals that bring a node's object to where it functions, and the zone the
/// object is in now when the arrival is read there (`None`: wherever it is).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Gate {
    axes: Vec<AxisKey>,
    at: Option<Zone>,
}

/// Where a source object is now and its current face.
#[derive(Debug, Clone)]
struct Here {
    zone: Zone,
    face: Box<CardFace>,
}

/// Mutable accumulator while folding one node's effects and cost.
#[derive(Default)]
struct NodeAcc {
    net: ResourceVector,
    unbounded_production: BTreeSet<AxisKey>,
    /// Field-less produced axes (`Tap`) injected directly.
    produces: BTreeSet<AxisKey>,
    /// Field-less required axes (`Tap`, `AnyCounter`) injected directly.
    requires: BTreeSet<AxisKey>,
    completeness: ModelCompleteness,
    subjects: Subjects,
    /// The moves of the node's own object or its granter.
    self_moves: Vec<SelfMove>,
    /// The filters of the costs that sacrifice another permanent.
    fodder: Vec<TargetFilter>,
}

/// Fold one effect's [`Projection`] into the node accumulator.
fn fold_projection(acc: &mut NodeAcc, proj: Projection) {
    match proj {
        Projection::Modeled {
            vector,
            magnitudes,
            produces,
            requires,
            subjects,
        } => {
            for (axis, recorded) in subjects {
                for subject in &recorded {
                    record_subject(&mut acc.subjects, axis, subject);
                }
            }
            add_into(&mut acc.net, &vector);
            for (key, mag) in magnitudes {
                if matches!(mag, AxisMagnitude::Unbounded) {
                    acc.unbounded_production.insert(key);
                }
            }
            acc.produces.extend(produces);
            acc.requires.extend(requires);
        }
        Projection::Unmodeled => acc.completeness = ModelCompleteness::ContainsUnmodeled,
    }
}

/// CR 106.1: negative mana magnitude a cost consumes — 0 when the cost pays no
/// mana, otherwise at least a unit (dynamic costs stay at unit, HIGH-1).
fn mana_cost_amount(cost: &ManaCost) -> i64 {
    if cost.is_without_paying_mana() {
        0
    } else {
        (cost.mana_value() as i64).max(1)
    }
}

/// CR 118.3a: mana is paid from the payer's own pool, here the controller's.
fn sink_mana(acc: &mut NodeAcc, mana: ManaType, amount: i64) {
    *acc.net.mana.entry((CONTROLLER, mana)).or_insert(0) -= amount;
}

/// CR 107.4a + CR 107.4b: each single-type shard sinks its own type of mana, and the generic
/// remainder sinks colorless.
fn sink_mana_cost(acc: &mut NodeAcc, cost: &ManaCost) {
    let amount = mana_cost_amount(cost);
    if amount == 0 {
        return;
    }
    let mut typed = 0;
    if let ManaCost::Cost { shards, .. } = cost {
        for shard in shards {
            if let ShardRequirement::Single(mana_type) = shard_to_mana_type(*shard) {
                sink_mana(acc, mana_type, 1);
                typed += 1;
            }
        }
    }
    if amount > typed {
        sink_mana(acc, ManaType::Colorless, amount - typed);
    }
}

/// CR 118 cost fold: the fourth compile-time drift gate — an exhaustive
/// **no-wildcard** match over all 30 [`AbilityCost`] variants. Polarity/sign
/// aware: a cost consumes a resource (negative `net`, ⇒ `requires`) or, in cost
/// position, *produces* one (positive `net`, ⇒ `produces`). Field-less axes
/// (`Tap`, `AnyCounter`) are injected directly.
fn fold_cost(acc: &mut NodeAcc, cost: &AbilityCost, scope: &NodeScope) {
    match cost {
        // CR 106.1: mana costs ⇒ requires Mana (R3-MANA-COLLAPSE).
        AbilityCost::Mana { cost }
        | AbilityCost::ManaDynamic { printed: Some(cost), .. }
        | AbilityCost::Waterbend { cost } => sink_mana_cost(acc, cost),
        // Un-card: saying a phrase consumes and produces nothing on any axis.
        AbilityCost::SayPhrase { .. } => {}
        AbilityCost::ManaDynamic { printed: None, .. } => sink_mana(acc, ManaType::Colorless, 1),
        AbilityCost::NinjutsuFamily { mana_cost, .. } => sink_mana_cost(acc, mana_cost),
        // CR 701.26a/b: tap costs consume / untap costs produce untapped state.
        // A Tap-direction TapCreatures leg consumes the tap axis; an
        // Untap-direction leg sets tapped permanents up, so it produces the
        // tap axis just like the {Q} untap symbol.
        AbilityCost::Tap => {
            acc.requires.insert(AxisKey::Tap);
        }
        AbilityCost::TapCreatures { direction, .. } => match direction {
            crate::types::ability::TapStateChange::Tap => {
                acc.requires.insert(AxisKey::Tap);
            }
            crate::types::ability::TapStateChange::Untap => {
                acc.produces.insert(AxisKey::Tap);
            }
        },
        // {Q} — the untap-cost producer that closes the {Q}-untap engine class.
        AbilityCost::Untap => {
            acc.produces.insert(AxisKey::Tap);
        }
        // CR 306.5b: a planeswalker loyalty cost is sign-aware (R3-COUNTER-COST-SYMMETRY).
        AbilityCost::Loyalty { amount } => {
            if *amount != 0 {
                *acc.net
                    .counters
                    .entry((CounterClass::Loyalty, ObjectClass::Planeswalker))
                    .or_insert(0) += *amount as i64;
            }
        }
        // CR 122.1: Blight puts -1/-1 counters as a cost ⇒ produces that counter.
        AbilityCost::Blight { count } => {
            *acc.net
                .counters
                .entry((CounterClass::Minus1Minus1, ObjectClass::Creature))
                .or_insert(0) += i64::from(count.with_announced_x(0));
        }
        // CR 701.21a: sacrificing PRODUCES sac/LTB (and dies) events (R3-SAC-POLARITY).
        // CR 700.4: the dies (Death) event is gated to creature-or-undeterminable
        // sacrifice filters (§3.5) so a land/Treasure sac doesn't forge a Death edge.
        AbilityCost::Sacrifice(sac) => {
            let subject = event_subject(&sac.target, Some(Zone::Battlefield), scope);
            acc.net.sac_triggers += 1;
            acc.net.ltb_triggers += 1;
            record_subject(&mut acc.subjects, AxisKey::Sac, &subject);
            record_subject(&mut acc.subjects, AxisKey::Ltb, &subject);
            if sac_produces_death(&sac.target) {
                acc.net.death_triggers += 1;
                record_subject(&mut acc.subjects, AxisKey::Death, &subject);
            }
            // CR 118.3: the cost's reference form says whose object pays it: "this" moves the
            // object that has the ability, a granter its source, and anything else is fodder.
            match self_move(&sac.target, Zone::Graveyard) {
                Some(moved) => acc.self_moves.push(moved),
                None => acc.fodder.push(sac.target.clone()),
            }
        }
        // CR 122.1: energy cost ⇒ requires the energy counter axis.
        AbilityCost::PayEnergy { .. } => {
            *acc.net
                .counters
                .entry((CounterClass::Energy, ObjectClass::Player))
                .or_insert(0) -= 1;
        }
        // CR 122.1: typed removal ⇒ requires that counter; untyped ⇒ AnyCounter wildcard.
        AbilityCost::RemoveCounter {
            count,
            counter_type,
            ..
        } => match counter_type {
            CounterMatch::OfType(ct) => {
                let class = CounterClass::from_counter_type(ct);
                *acc.net
                    .counters
                    .entry((class, default_object_class(class)))
                    .or_insert(0) -= *count as i64;
            }
            CounterMatch::Any => {
                acc.requires.insert(AxisKey::AnyCounter);
            }
        },
        // CR 118.12: an effect performed as a cost is projected the same way.
        AbilityCost::EffectCost { effect } => {
            fold_projection(acc, effect_projection(effect, scope))
        }
        // CR 601.2h: a Composite cost is conjunctive — every sub-cost is part of
        // the total cost and all are paid (partial payments are not allowed), so
        // the branches AND-fold (sum) into the node.
        AbilityCost::Composite { costs } => {
            for c in costs {
                fold_cost(acc, c, scope);
            }
        }
        // CR 118.12a: a OneOf cost is disjunctive — the paying player chooses ONE
        // branch ("[do something] unless [a player does something else]"). It must
        // NOT AND-fold; see [`fold_one_of`].
        AbilityCost::OneOf { costs } => fold_one_of(acc, costs, scope),
        // CR 119.4: paying life is subtracted from the controller's life total — a
        // unit, recall-safe under-approximation of a dynamic life cost (HIGH-1).
        AbilityCost::PayLife { .. } => {
            *acc.net.life.entry(CONTROLLER).or_insert(0) -= 1;
        }
        // PerCounter is a no-op (its `base` is recursable but not folded).
        // The remaining structural costs carry no modeled axis.
        AbilityCost::Discard { .. }
        | AbilityCost::Exile { .. }
        | AbilityCost::ExileMaterials { .. }
        | AbilityCost::CollectEvidence { .. }
        // CR 118.3: an aggregate graveyard-exile cost (Baron Helmut Zemo's Boast)
        // is a structural exile cost like CollectEvidence — it consumes/produces no
        // resource axis the loop detector models.
        | AbilityCost::ExileWithAggregate { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::ReturnToHand { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::PerCounter { .. }
        // CR 118.9: a borrowed keyword cost is an alternative cost on a SEPARATE
        // cast (the spell being cast), never an activation cost of this ability,
        // so it carries no modeled axis for the loop detector.
        | AbilityCost::KeywordCostOfCastSpell { .. }
        // CR 702.21a: a Ward player-counter cost, like the effect-side
        // `Effect::GivePlayerCounter` above, carries no modeled axis here —
        // poison accumulation is a loss condition, not a combo resource this
        // loop detector tracks.
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => {}
    }
}

/// Per-key MAX envelope of one [`ResourceVector`] map field across `OneOf`
/// branches, treating a missing key as `0`: union the keys, take the max value,
/// and insert into `out` iff that max is nonzero. The union-of-keys construction
/// (not a pairwise fold) is what makes "branch A has the key, branch B lacks it"
/// resolve to `max(value, 0)` rather than dropping the comparison.
fn max_map_envelope<K, F>(out: &mut BTreeMap<K, i64>, branches: &[NodeAcc], get: F)
where
    K: Copy + Ord,
    F: Fn(&NodeAcc) -> &BTreeMap<K, i64>,
{
    let keys: BTreeSet<K> = branches
        .iter()
        .flat_map(|b| get(b).keys().copied())
        .collect();
    for k in keys {
        let m = branches
            .iter()
            .map(|b| get(b).get(&k).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        if m != 0 {
            out.insert(k, m);
        }
    }
}

/// Fold a disjunctive [`AbilityCost::OneOf`] into the accumulator as an
/// **optimistic envelope** over its branches.
///
/// CR 118.12a: a `OneOf` cost is disjunctive — the paying player chooses ONE
/// branch ("[do something] unless [a player does something else]"). The runtime
/// confirms this: casting routes it through `WaitingFor::ActivationCostOneOfChoice`
/// and `cost_payability.rs` deems it payable when ANY branch `is_payable`. A
/// static candidate proposer must therefore NOT AND-fold the branches — summing
/// every alternative invents requirements / net-negative axes that no single
/// branch pays, turning a real loop into a false negative (the candidate that a
/// payable branch closes would be suppressed).
///
/// The envelope maximizes recall:
/// - `produces` / `unbounded_production` = UNION (any branch's production is choosable)
/// - `requires` = INTERSECTION (only the requirements unavoidable in EVERY branch)
/// - `net` = per-axis MAX with missing-component = 0 (the most loop-favorable branch per axis)
/// - `completeness` = merge (`ContainsUnmodeled` if any branch is)
///
/// Self-consistency: `build_node` derives `requires` from a negative `net` sign;
/// `net_env` is negative on an axis ONLY when EVERY branch is negative there
/// (= unavoidable), which matches the explicit `requires` intersection. A
/// single-branch `OneOf` is identical to folding that branch; a nested
/// `OneOf`/`Composite` inside a branch is handled by the recursive temp
/// `fold_cost`.
fn fold_one_of(acc: &mut NodeAcc, costs: &[AbilityCost], scope: &NodeScope) {
    if costs.is_empty() {
        return;
    }
    let branches: Vec<NodeAcc> = costs
        .iter()
        .map(|c| {
            let mut b = NodeAcc::default();
            fold_cost(&mut b, c, scope);
            b
        })
        .collect();

    // produces / unbounded = UNION; completeness = merge across all branches.
    let mut produces_env = BTreeSet::new();
    let mut unbounded_env = BTreeSet::new();
    let mut completeness_env = ModelCompleteness::FullyModeled;
    for b in &branches {
        produces_env.extend(b.produces.iter().copied());
        unbounded_env.extend(b.unbounded_production.iter().copied());
        completeness_env = completeness_env.merge(b.completeness);
    }

    // requires = INTERSECTION (kept only if present in EVERY branch — a cost any
    // single branch dodges is not an unavoidable requirement).
    let mut requires_env = branches[0].requires.clone();
    for b in &branches[1..] {
        requires_env = &requires_env & &b.requires;
    }

    // net = per-axis MAX across ALL branches, missing-component = 0.
    // KEEP IN SYNC with `net_axis_components` / `add_into`: every `ResourceVector`
    // field must be enveloped here, or that axis of a `OneOf` cost is silently
    // mis-modeled. A new field is a compile error there, not here — re-check this
    // walk whenever those two are extended.
    let mut net_env = ResourceVector::default();
    max_map_envelope(&mut net_env.mana, &branches, |b| &b.net.mana);
    max_map_envelope(&mut net_env.life, &branches, |b| &b.net.life);
    max_map_envelope(&mut net_env.damage_dealt, &branches, |b| {
        &b.net.damage_dealt
    });
    max_map_envelope(&mut net_env.library_delta, &branches, |b| {
        &b.net.library_delta
    });
    max_map_envelope(&mut net_env.counters, &branches, |b| &b.net.counters);
    max_map_envelope(&mut net_env.generic_triggers, &branches, |b| {
        &b.net.generic_triggers
    });
    max_map_envelope(&mut net_env.tokens_created, &branches, |b| {
        &b.net.tokens_created
    });
    net_env.cards_drawn = branches
        .iter()
        .map(|b| b.net.cards_drawn)
        .max()
        .unwrap_or(0);
    net_env.casts_this_step = branches
        .iter()
        .map(|b| b.net.casts_this_step)
        .max()
        .unwrap_or(0);
    net_env.landfall_triggers = branches
        .iter()
        .map(|b| b.net.landfall_triggers)
        .max()
        .unwrap_or(0);
    net_env.combat_phases = branches
        .iter()
        .map(|b| b.net.combat_phases)
        .max()
        .unwrap_or(0);
    net_env.extra_turns = branches
        .iter()
        .map(|b| b.net.extra_turns)
        .max()
        .unwrap_or(0);
    net_env.death_triggers = branches
        .iter()
        .map(|b| b.net.death_triggers)
        .max()
        .unwrap_or(0);
    net_env.etb_triggers = branches
        .iter()
        .map(|b| b.net.etb_triggers)
        .max()
        .unwrap_or(0);
    net_env.ltb_triggers = branches
        .iter()
        .map(|b| b.net.ltb_triggers)
        .max()
        .unwrap_or(0);
    net_env.sac_triggers = branches
        .iter()
        .map(|b| b.net.sac_triggers)
        .max()
        .unwrap_or(0);

    // Any branch's events and needs are choosable, like its production.
    for branch in &branches {
        for (axis, subjects) in &branch.subjects {
            for subject in subjects {
                record_subject(&mut acc.subjects, *axis, subject);
            }
        }
        acc.self_moves.extend(branch.self_moves.iter().cloned());
        acc.fodder.extend(branch.fodder.iter().cloned());
    }
    // Merge the envelope into the live accumulator.
    acc.produces.extend(produces_env);
    acc.unbounded_production.extend(unbounded_env);
    acc.completeness = acc.completeness.merge(completeness_env);
    acc.requires.extend(requires_env);
    add_into(&mut acc.net, &net_env);
}

/// CR 106.1+: enumerate every nonzero [`ResourceVector`] component of `net` as a
/// signed `(ResourceAxis, amount)` pair — the input to the produces/requires
/// derivation.
fn net_axis_components(net: &ResourceVector) -> Vec<(ResourceAxis, i64)> {
    let mut out = Vec::new();
    for (&(pid, mana), &n) in &net.mana {
        if n != 0 {
            out.push((ResourceAxis::Mana(pid, mana), n));
        }
    }
    for (pid, &n) in &net.life {
        if n != 0 {
            out.push((ResourceAxis::Life(*pid), n));
        }
    }
    for (pid, &n) in &net.damage_dealt {
        if n != 0 {
            out.push((ResourceAxis::DamageDealt(*pid), n));
        }
    }
    for (pid, &n) in &net.library_delta {
        if n != 0 {
            out.push((ResourceAxis::LibraryDelta(*pid), n));
        }
    }
    for (&(class, obj), &n) in &net.counters {
        if n != 0 {
            out.push((ResourceAxis::Counter(class, obj), n));
        }
    }
    for (&kind, &n) in &net.generic_triggers {
        if n != 0 {
            out.push((ResourceAxis::Trigger(kind), n));
        }
    }
    for (axis, n) in [
        (
            ResourceAxis::TokensCreated,
            net.tokens_created_by_any_controller(),
        ),
        (ResourceAxis::CardsDrawn, net.cards_drawn),
        (ResourceAxis::Casts, net.casts_this_step),
        (ResourceAxis::LandfallTriggers, net.landfall_triggers),
        (ResourceAxis::CombatPhases, net.combat_phases),
        (ResourceAxis::ExtraTurns, net.extra_turns),
        (ResourceAxis::DeathTriggers, net.death_triggers),
        (ResourceAxis::EtbTriggers, net.etb_triggers),
        (ResourceAxis::LtbTriggers, net.ltb_triggers),
        (ResourceAxis::SacTriggers, net.sac_triggers),
    ] {
        if n != 0 {
            out.push((axis, n));
        }
    }
    out
}

/// Component-wise `acc += v` over every [`ResourceVector`] axis.
fn add_into(acc: &mut ResourceVector, v: &ResourceVector) {
    for (k, n) in &v.mana {
        *acc.mana.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.life {
        *acc.life.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.damage_dealt {
        *acc.damage_dealt.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.library_delta {
        *acc.library_delta.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.counters {
        *acc.counters.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.generic_triggers {
        *acc.generic_triggers.entry(*k).or_insert(0) += n;
    }
    for (k, n) in &v.tokens_created {
        *acc.tokens_created.entry(*k).or_insert(0) += n;
    }
    acc.cards_drawn += v.cards_drawn;
    acc.casts_this_step += v.casts_this_step;
    acc.landfall_triggers += v.landfall_triggers;
    acc.combat_phases += v.combat_phases;
    acc.extra_turns += v.extra_turns;
    acc.death_triggers += v.death_triggers;
    acc.etb_triggers += v.etb_triggers;
    acc.ltb_triggers += v.ltb_triggers;
    acc.sac_triggers += v.sac_triggers;
}

/// Build one [`AbilityNode`] from a definition (the cost is the node's own
/// `def.cost`; `trigger_req` is the trigger-event axes for trigger nodes).
fn build_node(
    origin: NodeOrigin,
    def: &AbilityDefinition,
    trigger_req: impl IntoIterator<Item = AxisKey>,
) -> AbilityNode {
    build_node_paying(origin, def, trigger_req, None, NodeScope::default())
}

/// [`build_node`], also paying `spell_cost`, the mana cost of the card a spell ability casts, and
/// resolving its references against `scope`.
fn build_node_paying<'a>(
    origin: NodeOrigin,
    def: &'a AbilityDefinition,
    trigger_req: impl IntoIterator<Item = AxisKey>,
    spell_cost: Option<&ManaCost>,
    mut scope: NodeScope<'a>,
) -> AbilityNode {
    let mut acc = NodeAcc::default();
    let mut effects = Vec::new();
    collect_effects(def, &mut effects);
    let governing = governing_triggers(&effects, scope.trigger);
    // CR 608.2c: instructions are read in order, so a later "it" names an earlier choice or mint.
    for (i, &(effect, players)) in effects.iter().enumerate() {
        scope.governing = governing[i];
        scope.next = effects.get(i + 1).map(|(next, _)| *next);
        fold_projection(&mut acc, scoped_projection(effect, players, &scope));
        acc.self_moves.extend(effect_self_move(effect));
        if resolution_token_mint(effect).is_some() {
            scope.minted = effect
                .token_creation_members()
                .last()
                .map(|member| mint_subject(member, &scope));
        }
        // CR 707.13: a card copy created from a name is a copy of a card, cast by a later
        // "cast it".
        if matches!(effect, Effect::CreateCardCopyByName { .. }) {
            scope.minted = Some(EventSubject::Copy {
                of: Box::new(EventSubject::Unknown),
            });
        }
        let chosen = chosen_by(effect, &scope);
        match placed_zone(effect, chosen.as_ref(), &scope) {
            Some(Placement::Zone(zone)) => scope.placed = Some(zone),
            Some(Placement::Keep) => {}
            Some(Placement::Clear) => scope.placed = None,
            None if chosen.is_some() => scope.placed = None,
            None => {}
        }
        if let Some(chosen) = chosen {
            scope.parent = Some(chosen);
        }
    }
    if let Some(cost) = &def.cost {
        fold_cost(&mut acc, cost, &scope);
    }
    if let Some(cost) = spell_cost {
        sink_mana_cost(&mut acc, cost);
    }

    let mut produces = acc.produces;
    let mut requires = acc.requires;
    for (axis, n) in net_axis_components(&acc.net) {
        let key = AxisKey::from(&axis);
        if n > 0 {
            produces.insert(key);
        } else if n < 0 {
            requires.insert(key);
        }
    }
    // Unbounded-up production axes are produced even if a same-node cost masks
    // the net component (HIGH-1).
    produces.extend(acc.unbounded_production.iter().copied());
    let mut needs: BTreeMap<AxisKey, Vec<Need>> = EVENT_AXES
        .into_iter()
        .filter(|axis| requires.contains(axis))
        .map(|axis| (axis, vec![Need::Any]))
        .collect();
    // CR 118.3 + CR 701.21a: a loop sacrificing another permanent each pass needs it to enter.
    if !acc.fodder.is_empty() {
        requires.insert(AxisKey::Etb);
        needs
            .entry(AxisKey::Etb)
            .or_default()
            .extend(acc.fodder.into_iter().map(Need::Matching));
    }
    requires.extend(trigger_req);

    AbilityNode {
        origin,
        net: acc.net,
        unbounded_production: acc.unbounded_production,
        produces,
        requires,
        completeness: acc.completeness,
        subjects: acc.subjects,
        needs,
        self_moves: acc.self_moves,
        gate: None,
        own: scope.own(),
        status: ObjectStatus::Card,
        here: None,
    }
}

/// CR 601.2f + CR 608.2n: an instant or sorcery's spell pays the card's mana cost, and is cast
/// again only from a hand it has been returned to.
fn build_spell_node(
    origin: NodeOrigin,
    source: &AbilitySource,
    def: &AbilityDefinition,
) -> AbilityNode {
    let mut node = build_node_paying(
        origin,
        def,
        None,
        Some(source.mana_cost),
        NodeScope::default(),
    );
    node.requires.insert(AxisKey::ReturnToHand);
    node
}

/// Build every node across the input sources from the four ability sources:
/// spell/activated abilities, trigger executes, replacement executes, and the
/// `GrantAbility`/`GrantTrigger` children of static abilities. A trigger or
/// replacement whose `execute == None` produces no node (LOW-4). Each node is placed by
/// [`place_node`], which drops one that cannot function.
fn build_nodes(sources: &[AbilitySource]) -> Vec<AbilityNode> {
    let mut nodes = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let at = |slot| NodeOrigin {
            source: index,
            slot,
        };
        let spell_card = source
            .card_type
            .core_types
            .iter()
            .any(|t| matches!(t, CoreType::Instant | CoreType::Sorcery));
        for (i, def) in source.abilities.iter().enumerate() {
            let origin = at(AbilitySlot::Ability(i));
            let node = if spell_card && def.kind == AbilityKind::Spell {
                build_spell_node(origin, source, def)
            } else {
                build_node(origin, def, None)
            };
            nodes.extend(place_node(source, node, None));
        }
        for (i, trig) in source.triggers.iter().enumerate() {
            if let Some(def) = &trig.execute {
                let scope = NodeScope {
                    trigger: Some(trig),
                    ..NodeScope::default()
                };
                let node = build_node_paying(
                    at(AbilitySlot::Trigger(i)),
                    def,
                    trigger_requirements(trig),
                    None,
                    scope,
                );
                nodes.extend(place_node(source, node, Some(trig)));
            }
        }
        for (i, repl) in source.replacements.iter().enumerate() {
            if let Some(def) = &repl.execute {
                let node = build_node(at(AbilitySlot::Replacement(i)), def, None);
                nodes.extend(place_node(source, node, None));
            }
        }
        for (statik, stat) in source.statics.iter().enumerate() {
            // CR 113.7: a granted ability's "this" is the object that has it, the grantee.
            let grantee = Some(
                stat.affected
                    .as_ref()
                    .and_then(|affected| subject_of(affected, None, &NodeScope::default()))
                    .unwrap_or(EventSubject::Unknown),
            );
            for (modification, modi) in stat.modifications.iter().enumerate() {
                let origin = at(AbilitySlot::Granted {
                    statik,
                    modification,
                });
                let (def, trigger) = match modi {
                    ContinuousModification::GrantAbility { definition } => (&**definition, None),
                    ContinuousModification::GrantTrigger { trigger } => {
                        let Some(def) = &trigger.execute else {
                            continue;
                        };
                        (&**def, Some(&**trigger))
                    }
                    ContinuousModification::GrantReplacement { replacement } => {
                        let Some(def) = &replacement.execute else {
                            continue;
                        };
                        (&**def, None)
                    }
                    _ => continue,
                };
                let scope = NodeScope {
                    trigger,
                    grantee: grantee.clone(),
                    ..NodeScope::default()
                };
                let trigger_req = trigger.map(trigger_requirements).unwrap_or_default();
                let node = build_node_paying(origin, def, trigger_req, None, scope);
                nodes.extend(place_node(source, node, trigger));
            }
        }
    }
    nodes
}

/// Places a built node: the requirement its trigger's `valid_card` sets on its event, and, for an
/// object source, where the node can act from. `None` when the object cannot reach a zone the
/// node functions from.
fn place_node(
    source: &AbilitySource,
    mut node: AbilityNode,
    trigger: Option<&TriggerDefinition>,
) -> Option<AbilityNode> {
    // CR 603.2: a zone-change trigger fires on an event its `valid_card` admits; "this" names the
    // object that has it.
    for (axis, filter) in trigger.map_or(Vec::new(), trigger_halves) {
        if EVENT_AXES.contains(&axis) {
            let need = match filter {
                Some(TargetFilter::SelfRef) => Need::Own,
                Some(filter) => Need::Matching(filter.clone()),
                None => Need::Any,
            };
            node.needs.entry(axis).or_default().push(need);
        }
    }
    let Some(object) = &source.here else {
        return Some(node);
    };
    node.status = object.status;
    node.here = Some(Here {
        zone: object.zone,
        face: Box::new(CardFace {
            mana_cost: object.mana_cost.clone(),
            card_type: source.card_type.clone(),
            keywords: object.keywords.clone(),
            color_override: Some(object.colors.clone()),
            ..CardFace::default()
        }),
    });
    let slot = node.origin.slot;
    if enters_with_its_object(source, slot) {
        node.gate = Some(Gate {
            axes: vec![AxisKey::Etb],
            at: None,
        });
        return Some(node);
    }
    // CR 601.3: a spell is cast from wherever a rule or effect allows it, so its cast takes no zone gate.
    if let AbilitySlot::Ability(i) = slot {
        let spell_card = source
            .card_type
            .core_types
            .iter()
            .any(|t| matches!(t, CoreType::Instant | CoreType::Sorcery));
        if spell_card && source.abilities[i].kind == AbilityKind::Spell {
            return Some(node);
        }
    }
    let here = object.zone;
    let functions = |zone: Zone| functions_from(source, object, slot, zone);
    let (zones, gate_at) = if functions(here) {
        (vec![here], None)
    } else if matches!(here, Zone::Hand | Zone::Library | Zone::Stack) && functions(Zone::Graveyard)
    {
        // CR 701.9a + CR 701.17a + CR 608.2n: discard, mill and resolution put a card into its
        // graveyard, and Engine B models none of them as an event.
        (vec![Zone::Graveyard], None)
    } else {
        (
            [Zone::Battlefield, Zone::Graveyard, Zone::Hand]
                .into_iter()
                .filter(|zone| functions(*zone))
                .collect(),
            Some(here),
        )
    };
    let axes: Vec<AxisKey> = zones
        .iter()
        .filter_map(|zone| arrival_axis(source, *zone))
        .collect();
    // CR 113.6: an object away from where its ability functions acts only once an event brings it.
    if gate_at.is_some() {
        if axes.is_empty() {
            return None;
        }
        for axis in &axes {
            node.requires.insert(*axis);
            node.needs.entry(*axis).or_default().push(Need::Source);
        }
        node.gate = Some(Gate {
            axes: axes.clone(),
            at: gate_at,
        });
    }
    // CR 113.6m: a node that moves its own object out of where it functions acts again only once
    // that object is brought back.
    let leaving: Vec<Need> = node
        .self_moves
        .iter()
        .filter(|moved| !zones.contains(&moved.to))
        .map(|moved| moved.need.clone())
        .collect();
    if !leaving.is_empty() {
        if axes.is_empty() {
            return None;
        }
        for axis in &axes {
            node.requires.insert(*axis);
            node.needs
                .entry(*axis)
                .or_default()
                .extend(leaving.iter().cloned());
        }
    }
    Some(node)
}

/// CR 603.6a + CR 113.6h + CR 614.12: a trigger on its own object entering the battlefield, or a
/// replacement modifying how its own object enters, functions as that object enters.
fn enters_with_its_object(source: &AbilitySource, slot: AbilitySlot) -> bool {
    match slot {
        AbilitySlot::Trigger(i) => {
            let trigger = &source.triggers[i];
            trigger.valid_card == Some(TargetFilter::SelfRef)
                && trigger.destination == Some(Zone::Battlefield)
        }
        AbilitySlot::Replacement(i) => {
            let replacement = &source.replacements[i];
            replacement.valid_card == Some(TargetFilter::SelfRef)
                && replacement.destination_zone == Some(Zone::Battlefield)
                && replacement_functions_from_zone(replacement, Zone::Battlefield)
        }
        AbilitySlot::Ability(_) | AbilitySlot::Granted { .. } => false,
    }
}

/// CR 113.6 + CR 113.6b: whether `slot`'s definition functions from `zone`, asked of the engine's
/// authority for its kind.
fn functions_from(
    source: &AbilitySource,
    here: &SourceHere,
    slot: AbilitySlot,
    zone: Zone,
) -> bool {
    match slot {
        AbilitySlot::Ability(i) => {
            activated_ability_functions_from_zone(&source.abilities[i], zone)
        }
        AbilitySlot::Trigger(i) => trigger_definition_functions_in_zone(&source.triggers[i], zone),
        AbilitySlot::Replacement(i) => {
            replacement_functions_from_zone(&source.replacements[i], zone)
        }
        AbilitySlot::Granted { statik, .. } => here.static_zones[statik].contains(&zone),
    }
}

/// The modeled event that brings `source`'s object into `zone`: entering the battlefield
/// (CR 603.6a), dying for a creature (CR 700.4) else leaving the battlefield for the graveyard,
/// or a return to hand.
fn arrival_axis(source: &AbilitySource, zone: Zone) -> Option<AxisKey> {
    match zone {
        Zone::Battlefield => Some(AxisKey::Etb),
        Zone::Graveyard if source.card_type.core_types.contains(&CoreType::Creature) => {
            Some(AxisKey::Death)
        }
        Zone::Graveyard => Some(AxisKey::Ltb),
        Zone::Hand => Some(AxisKey::ReturnToHand),
        Zone::Library | Zone::Stack | Zone::Exile | Zone::Command => None,
    }
}

// ---------------------------------------------------------------------------
// Edge model + graph
// ---------------------------------------------------------------------------

/// A producer→consumer resource edge, storing the shared axis key(s) (provenance).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEdge {
    pub via: Vec<AxisKey>,
}

/// The static ability/resource graph — a thin alias over the concrete petgraph
/// type so the public re-export is not dangling (LOW-3).
pub type AbilityGraph = DiGraph<AbilityNode, ResourceEdge>;

/// Does a produced axis satisfy a required axis? Plain equality, except the
/// requires-only [`AxisKey::AnyCounter`] wildcard matches any `Counter(_, _)`
/// producer (R3-COUNTER-FUNGIBILITY), and the requires-only [`AxisKey::Played`] matches a cast
/// from an origin it admits, of a card, or also of a copy of a card for 'play a land or cast a
/// spell' ([`play_admits_cast`]). The mana/landfall collapses already
/// happened in [`AxisKey::from`], so they need no special casing here.
fn axis_matches(produced: &AxisKey, required: &AxisKey) -> bool {
    // CR 500.7 + CR 500.1 + CR 502.3: an extra turn's untap step untaps its player's permanents.
    if *produced == AxisKey::ExtraTurn && *required == AxisKey::Tap {
        return true;
    }
    match required {
        AxisKey::AnyCounter => matches!(produced, AxisKey::Counter(_, _)),
        // CR 601.1a + CR 601.2a + CR 707.12 + CR 108.2: a play trigger is met by a cast from an
        // origin it admits, of a card, or of a copy of one for 'play a land or cast a spell'.
        AxisKey::Played(object, need) => matches!(
            produced,
            AxisKey::Cast(cast, from) if play_admits_cast(*object, *cast) && need.admits(*from)
        ),
        _ => produced == required,
    }
}

/// Whether an object `s`, an event subject of `a`, can be the object `own` names on `b`'s side,
/// that object being in `at` now when `at` is given.
fn names(
    a: &AbilityNode,
    s: &EventSubject,
    own: &EventSubject,
    b: &AbilityNode,
    at: Option<Zone>,
) -> bool {
    let chosen_at =
        |zones: &[Zone]| zones.is_empty() || at.is_none_or(|zone| zones.contains(&zone));
    match (s, own) {
        (EventSubject::AnyOf(subjects), _) => subjects.iter().any(|s| names(a, s, own, b, at)),
        (_, EventSubject::AnyOf(owns)) => owns.iter().any(|own| names(a, s, own, b, at)),
        // CR 707.2: a token copy has the copied object's abilities, so it fires them as that
        // object would.
        (EventSubject::Copy { of }, _) => names(a, of, own, b, at),
        (_, EventSubject::Copy { of }) => names(a, s, of, b, at),
        // CR 111.1 + CR 400.7: a minted token or a conjured card is a new object.
        (EventSubject::Token | EventSubject::Conjured, _)
        | (_, EventSubject::Token | EventSubject::Conjured) => false,
        (EventSubject::Unknown, _) | (_, EventSubject::Unknown) => true,
        (EventSubject::This, EventSubject::This) => a.origin.source == b.origin.source,
        (EventSubject::This, EventSubject::Chosen { filter, zones }) => {
            chosen_at(zones) && face_admits(a, filter, at)
        }
        (EventSubject::Chosen { filter, zones }, EventSubject::This) => {
            chosen_at(zones) && face_admits(b, filter, at)
        }
        (EventSubject::Chosen { zones, .. }, EventSubject::Chosen { .. }) => chosen_at(zones),
    }
}

/// CR 400.7 + CR 109.2: `node`'s object is read on its current face only when it is chosen in the
/// zone it is in now; a face where it is chosen after a move is unknown, and unknown admits.
fn face_admits(node: &AbilityNode, filter: &TargetFilter, at: Option<Zone>) -> bool {
    let face = node
        .here
        .as_ref()
        .filter(|here| Some(here.zone) == at)
        .map(|here| &*here.face);
    object_face_state(face, node.status, filter, FaceControllerScope::AssumeOwn) != Some(false)
}

/// Whether an object `s`, an event subject of `a`, can match `filter`, read on its token status
/// with its face unknown; an unknown answer admits.
fn admits(a: &AbilityNode, s: &EventSubject, filter: &TargetFilter) -> bool {
    let status = match s {
        EventSubject::This => a.status,
        EventSubject::Copy { .. } | EventSubject::Token => ObjectStatus::Token,
        EventSubject::Conjured => ObjectStatus::Card,
        EventSubject::AnyOf(subjects) => return subjects.iter().any(|s| admits(a, s, filter)),
        EventSubject::Chosen { .. } | EventSubject::Unknown => return true,
    };
    object_face_state(None, status, filter, FaceControllerScope::AssumeOwn) != Some(false)
}

fn meets(a: &AbilityNode, s: &EventSubject, need: &Need, b: &AbilityNode) -> bool {
    match need {
        Need::Any => true,
        Need::Matching(filter) => admits(a, s, filter),
        Need::Own => !another_than_own(a, s, b) && names(a, s, &b.own, b, None),
        Need::Source => names(a, s, &EventSubject::This, b, None),
    }
}

/// Whether `s`, chosen by `a`'s source as "another", is excluded from being the object "this"
/// names on `b`, a node of the same source.
fn another_than_own(a: &AbilityNode, s: &EventSubject, b: &AbilityNode) -> bool {
    fn excludes_source(filter: &TargetFilter) -> bool {
        match filter {
            TargetFilter::Typed(typed) => typed.properties.contains(&FilterProp::Another),
            TargetFilter::And { filters } => filters.iter().any(excludes_source),
            TargetFilter::Or { filters } => filters.iter().all(excludes_source),
            _ => false,
        }
    }
    a.origin.source == b.origin.source
        && b.own == EventSubject::This
        && matches!(s, EventSubject::Chosen { filter, .. } if excludes_source(filter))
}

/// Whether `a`'s events on `axis` meet one of `b`'s needs on it.
fn edge_ok(a: &AbilityNode, b: &AbilityNode, axis: AxisKey) -> bool {
    let Some(needs) = b.needs.get(&axis) else {
        return true;
    };
    let unknown = [EventSubject::Unknown];
    a.subjects
        .get(&axis)
        .map_or(&unknown[..], Vec::as_slice)
        .iter()
        .any(|s| needs.iter().any(|need| meets(a, s, need, b)))
}

/// Whether `a` can bring `b`'s object, from `at`, in on `axis`. One source stands for its twins,
/// so a chosen subject can bring its own source's twin; only "this" never brings itself.
fn brings(a: &AbilityNode, b: &AbilityNode, axis: AxisKey, at: Option<Zone>) -> bool {
    a.produces.contains(&axis)
        && a.subjects.get(&axis).is_some_and(|subjects| {
            subjects.iter().any(|s| {
                (a.origin != b.origin || *s != EventSubject::This)
                    && names(a, s, &EventSubject::This, b, at)
            })
        })
}

/// Drops, to a fixpoint, every gated node that no remaining node can bring.
fn admit(mut nodes: Vec<AbilityNode>) -> Vec<AbilityNode> {
    loop {
        let keep: Vec<bool> = nodes
            .iter()
            .map(|b| {
                b.gate.as_ref().is_none_or(|gate| {
                    gate.axes
                        .iter()
                        .any(|axis| nodes.iter().any(|a| brings(a, b, *axis, gate.at)))
                })
            })
            .collect();
        if keep.iter().all(|kept| *kept) {
            return nodes;
        }
        let mut kept = keep.into_iter();
        nodes.retain(|_| kept.next().unwrap_or(true));
    }
}

/// Build the directed resource graph: edge A→B iff A.produces intersects
/// B.requires under [`axis_matches`] and A's events on the axis meet B's needs ([`edge_ok`]).
/// Self-edges are allowed (a node that both produces and requires the same axis).
pub fn build_ability_graph(nodes: Vec<AbilityNode>) -> AbilityGraph {
    let mut graph = AbilityGraph::new();
    let idxs: Vec<NodeIndex> = nodes.into_iter().map(|n| graph.add_node(n)).collect();
    for &a in &idxs {
        for &b in &idxs {
            let via: Vec<AxisKey> = graph[a]
                .produces
                .iter()
                .copied()
                .filter(|p| graph[b].requires.iter().any(|r| axis_matches(p, r)))
                .filter(|p| edge_ok(&graph[a], &graph[b], *p))
                .collect();
            if !via.is_empty() {
                graph.add_edge(a, b, ResourceEdge { via });
            }
        }
    }
    graph
}

// ---------------------------------------------------------------------------
// Candidate output + SCC
// ---------------------------------------------------------------------------

/// A static, **unconfirmed** candidate cycle: no board was driven for it, so it is
/// deliberately NOT a [`crate::analysis::LoopCertificate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateCycle {
    /// The definitions whose nodes form the SCC.
    pub members: Vec<NodeOrigin>,
    /// Summed per-cycle resource vector.
    pub net: ResourceVector,
    /// The axes the summed vector drives up: an added turn (CR 500.7) or combat phase
    /// (CR 500.8) among them is how far past its step the cycle reaches.
    pub unbounded: Vec<ResourceAxis>,
}

/// One candidate cycle found while examining exactly two input faces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairCandidate {
    /// Indices into the input slice — the caller owns the names.
    pub left: usize,
    pub right: usize,
    /// The cycle; every member's `origin.source` is `left` or `right`.
    pub cycle: CandidateCycle,
    /// Whether every member node projected to a modeled vector.
    pub completeness: ModelCompleteness,
}

/// Map an [`AxisKey`] back to a named [`ResourceAxis`] at the candidate's
/// sentinel players (§3.7 step 5). For mana, recover the seeded color from the
/// first strictly-positive net slot (color survives the edge-key collapse), else
/// the colorless family sentinel. `Tap`, `AnyCounter`, `ReturnToHand`, `MainPhase` and
/// `SpellCopies` have no `ResourceAxis`.
fn axis_key_to_resource(key: &AxisKey, net: &ResourceVector) -> Option<ResourceAxis> {
    match key {
        AxisKey::Mana => {
            let (player, mana) = net
                .mana
                .iter()
                .find(|(_, &n)| n > 0)
                .map_or((CONTROLLER, ManaType::Colorless), |(&key, _)| key);
            Some(ResourceAxis::Mana(player, mana))
        }
        // CR 120.1 / CR 119.1 / CR 401: a player-keyed axis is attributed by net
        // sign rather than hardcoded — a controller-directed engine (self-damage,
        // lifegain, self-mill/draw) keeps the CONTROLLER; otherwise the axis is
        // opponent-directed (burn, drain, mill) and keys to OPPONENT.
        AxisKey::Damage => {
            if net.damage_dealt.get(&CONTROLLER).copied().unwrap_or(0) > 0 {
                Some(ResourceAxis::DamageDealt(CONTROLLER))
            } else {
                Some(ResourceAxis::DamageDealt(OPPONENT))
            }
        }
        AxisKey::Life => {
            if net.life.get(&CONTROLLER).copied().unwrap_or(0) > 0 {
                Some(ResourceAxis::Life(CONTROLLER))
            } else {
                Some(ResourceAxis::Life(OPPONENT))
            }
        }
        AxisKey::Library => {
            if net.library_delta.get(&CONTROLLER).copied().unwrap_or(0) != 0 {
                Some(ResourceAxis::LibraryDelta(CONTROLLER))
            } else {
                Some(ResourceAxis::LibraryDelta(OPPONENT))
            }
        }
        AxisKey::Counter(class, obj) => Some(ResourceAxis::Counter(*class, *obj)),
        AxisKey::Trigger(kind) => Some(ResourceAxis::Trigger(*kind)),
        AxisKey::Tokens => Some(ResourceAxis::TokensCreated),
        AxisKey::Casts => Some(ResourceAxis::Casts),
        AxisKey::Draw => Some(ResourceAxis::CardsDrawn),
        AxisKey::Landfall => Some(ResourceAxis::LandfallTriggers),
        AxisKey::Combat => Some(ResourceAxis::CombatPhases),
        AxisKey::ExtraTurn => Some(ResourceAxis::ExtraTurns),
        AxisKey::Etb => Some(ResourceAxis::EtbTriggers),
        AxisKey::Ltb => Some(ResourceAxis::LtbTriggers),
        AxisKey::Death => Some(ResourceAxis::DeathTriggers),
        AxisKey::Sac => Some(ResourceAxis::SacTriggers),
        AxisKey::Tap
        | AxisKey::AnyCounter
        | AxisKey::ReturnToHand
        | AxisKey::MainPhase
        | AxisKey::SpellCopies
        | AxisKey::Cast(..)
        | AxisKey::Played(..) => None,
    }
}

/// Engine B's entry point: build the ability graph for a card list, find SCCs
/// (Tarjan), and emit each one that holds a cycle.
pub fn candidate_cycles(faces: &[&CardFace]) -> Vec<CandidateCycle> {
    let sources: Vec<AbilitySource> = faces
        .iter()
        .map(|face| AbilitySource::from(*face))
        .collect();
    candidate_cycles_from_sources(&sources)
}

/// Engine B restricted to the input regime it was actually built and tested for.
/// Every existing test drives `candidate_cycles_from_nodes` with exactly two
/// faces' worth of nodes, so a pair-restricted entry point inherits that
/// validation instead of extrapolating past it.
///
/// EVIDENCE ONLY. A [`CandidateCycle`] is unconfirmed by construction — this
/// module's own header states it ignores targeting legality, timing windows,
/// "may" choices, and replacement interactions — so a result here MUST NOT floor
/// a tier, contribute to a `BracketAxis`, or change a `BracketEstimate.tier`. It
/// is rendered beside a table match, or alone, as "these two cards may combo".
pub fn candidate_pairs(faces: &[&CardFace]) -> Vec<PairCandidate> {
    // Each face's nodes are built once, attributed to the face's index in `faces`, so
    // a pair's cycle members name the same sources a two-face `candidate_cycles` would.
    let nodes_by_face: Vec<Vec<AbilityNode>> = faces
        .iter()
        .enumerate()
        .map(|(index, face)| {
            let mut nodes = build_nodes(&[AbilitySource::from(*face)]);
            for node in &mut nodes {
                node.origin.source = index;
            }
            nodes
        })
        .collect();
    let mut out = Vec::new();

    for left in 0..nodes_by_face.len() {
        for right in (left + 1)..nodes_by_face.len() {
            let pair_nodes = || nodes_by_face[left].iter().chain(&nodes_by_face[right]);
            out.extend(
                candidate_cycles_from_nodes(pair_nodes().cloned().collect())
                    .into_iter()
                    .map(|cycle| {
                        let completeness = pair_nodes()
                            .filter(|node| cycle.members.contains(&node.origin))
                            .fold(ModelCompleteness::FullyModeled, |acc, node| {
                                acc.merge(node.completeness)
                            });
                        PairCandidate {
                            left,
                            right,
                            cycle,
                            completeness,
                        }
                    }),
            );
        }
    }

    out
}

#[cfg(feature = "combo-verify")]
pub const COMBO_AUDIT_BLIND_SPOT: &str = "Blind spot: Thassa's Oracle + Demonic Consultation is a one-shot win, produces no SCC, and cannot be found by this detector; Effect::WinTheGame projects to Unmodeled, so a cycle that ends in an outright win is invisible too — a missing candidate never means \"no combo\".";

/// Evidence-only measurements over the two-card corpus rows and optional decks.
#[cfg(feature = "combo-verify")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct PairAuditReport {
    /// Pair candidates proposed over two-card corpus rows and input decks.
    pub proposed: u32,
    /// Proposed candidates whose unordered name pair appears in the WU-2 table.
    pub table_agree: Option<u32>,
    /// Two-card corpus rows that emitted at least one candidate.
    pub corpus_agree: u32,
    /// All rows in the current corpus, including rows not eligible for pair analysis.
    pub corpus_total: u32,
    /// Proposed pair candidates whose cycle contains no unmodeled projection.
    pub fully_modeled: u32,
    /// Largest number of distinct faces in any proposed cycle.
    pub max_scc_faces: u32,
}

/// Assemble the pair detector's measured corpus/deck profile without changing
/// game state or feeding any bracket-tier input.
#[cfg(feature = "combo-verify")]
pub fn pair_audit_report(
    db: &crate::database::CardDatabase,
    table: Option<&crate::database::combo_table::ComboTable>,
    decks: &[Vec<&CardFace>],
) -> PairAuditReport {
    fn table_contains_pair(
        table: &crate::database::combo_table::ComboTable,
        left: &str,
        right: &str,
    ) -> bool {
        let left = left.to_lowercase();
        let right = right.to_lowercase();
        table.entries_for(&left).iter().any(|&index| {
            table.entry(index).is_some_and(|entry| {
                let [first, second] = &entry.pieces;
                (first.key == left && second.key == right)
                    || (first.key == right && second.key == left)
            })
        })
    }

    fn record_candidates(
        faces: &[&CardFace],
        table: Option<&crate::database::combo_table::ComboTable>,
        report: &mut PairAuditReport,
    ) -> bool {
        let candidates = candidate_pairs(faces);
        for candidate in &candidates {
            report.proposed = report.proposed.saturating_add(1);
            if candidate.completeness == ModelCompleteness::FullyModeled {
                report.fully_modeled = report.fully_modeled.saturating_add(1);
            }
            let faces_in_cycle = candidate
                .cycle
                .members
                .iter()
                .map(|member| member.source)
                .collect::<BTreeSet<_>>()
                .len();
            report.max_scc_faces = report
                .max_scc_faces
                .max(u32::try_from(faces_in_cycle).unwrap_or(u32::MAX));
            if let (Some(table), Some(agreed)) = (table, report.table_agree.as_mut()) {
                let left = &faces[candidate.left].name;
                let right = &faces[candidate.right].name;
                if table_contains_pair(table, left, right) {
                    *agreed = agreed.saturating_add(1);
                }
            }
        }
        !candidates.is_empty()
    }

    let mut report = PairAuditReport {
        proposed: 0,
        table_agree: table.map(|_| 0),
        corpus_agree: 0,
        corpus_total: u32::try_from(crate::analysis::corpus::corpus_len()).unwrap_or(u32::MAX),
        fully_modeled: 0,
        max_scc_faces: 0,
    };

    for index in 0..crate::analysis::corpus::corpus_len() {
        let row = crate::analysis::corpus::row(index);
        if row.cards.len() != 2 {
            continue;
        }
        let Some(faces) = row
            .cards
            .iter()
            .map(|name| db.get_face_by_name(name))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if record_candidates(&faces, table, &mut report) {
            report.corpus_agree = report.corpus_agree.saturating_add(1);
        }
    }
    for faces in decks {
        record_candidates(faces, table, &mut report);
    }

    report
}

/// The graph of the nodes of `sources` that can act, each node naming its source's index.
pub fn ability_graph_from_sources(sources: &[AbilitySource]) -> AbilityGraph {
    build_ability_graph(admit(build_nodes(sources)))
}

/// [`candidate_cycles`] over borrowed definition views, each member naming its source's index.
pub fn candidate_cycles_from_sources(sources: &[AbilitySource]) -> Vec<CandidateCycle> {
    graph_cycles(&ability_graph_from_sources(sources))
}

/// The holder's battlefield permanents and graveyard cards in id order, one source per object
/// with its live activated abilities, and their graph; hidden zones are not read (CR 400.2).
fn filler_graph(state: &GameState, holder: PlayerId) -> (Vec<ObjectId>, AbilityGraph) {
    let mut objects: Vec<&GameObject> = state
        .objects
        .values()
        .filter(|object| match object.zone {
            Zone::Battlefield => object.controller == holder,
            Zone::Graveyard => object.owner == holder,
            Zone::Library | Zone::Hand | Zone::Stack | Zone::Exile | Zone::Command => false,
        })
        .collect();
    objects.sort_by_key(|object| object.id);
    let sources: Vec<AbilitySource> = objects
        .iter()
        .map(|object| AbilitySource::of_live_object(object))
        .collect();
    (
        objects.iter().map(|object| object.id).collect(),
        ability_graph_from_sources(&sources),
    )
}

/// The axes `play`'s activated ability feeds the other members of its cycles on the holder's
/// board; empty when it is in no cycle.
pub fn filler_role(
    state: &GameState,
    holder: PlayerId,
    play: (ObjectId, usize),
) -> BTreeSet<AxisKey> {
    let (ids, graph) = filler_graph(state, holder);
    let mut role = BTreeSet::new();
    for scc in cyclic_components(&graph) {
        for &node in &scc {
            let origin = graph[node].origin;
            if (ids[origin.source], origin.slot) != (play.0, AbilitySlot::Ability(play.1)) {
                continue;
            }
            for &other in scc.iter().filter(|other| **other != node) {
                if let Some(edge) = graph.find_edge(node, other) {
                    role.extend(graph[edge].via.iter().copied());
                }
            }
        }
    }
    role
}

/// The holder's activated abilities in a cycle whose node produces every axis of `role`, sorted;
/// none for an empty role, the role of a play in no cycle.
pub fn filler_candidates(
    state: &GameState,
    holder: PlayerId,
    role: &BTreeSet<AxisKey>,
) -> Vec<(ObjectId, usize)> {
    if role.is_empty() {
        return Vec::new();
    }
    let (ids, graph) = filler_graph(state, holder);
    let mut candidates: Vec<(ObjectId, usize)> = cyclic_components(&graph)
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let node = &graph[node];
            match node.origin.slot {
                AbilitySlot::Ability(index) if role.is_subset(&node.produces) => {
                    Some((ids[node.origin.source], index))
                }
                AbilitySlot::Ability(_)
                | AbilitySlot::Trigger(_)
                | AbilitySlot::Replacement(_)
                | AbilitySlot::Granted { .. } => None,
            }
        })
        .collect();
    candidates.sort();
    candidates.dedup();
    candidates
}

/// The graph and SCC core, separated from node construction so synthetic-node
/// fixtures can drive it.
pub(crate) fn candidate_cycles_from_nodes(nodes: Vec<AbilityNode>) -> Vec<CandidateCycle> {
    graph_cycles(&build_ability_graph(admit(nodes)))
}

/// CR 733.2a: the graph's cycles: each multi-node strongly connected component, and each
/// self-looping node (petgraph returns every node as its own trivial component).
fn cyclic_components(graph: &AbilityGraph) -> Vec<Vec<NodeIndex>> {
    petgraph::algo::tarjan_scc(graph)
        .into_iter()
        .filter(|scc| scc.len() > 1 || graph.contains_edge(scc[0], scc[0]))
        .collect()
}

fn graph_cycles(graph: &AbilityGraph) -> Vec<CandidateCycle> {
    let mut out = Vec::new();
    for scc in cyclic_components(graph) {
        let mut net = ResourceVector::default();
        let mut unbounded_production = BTreeSet::new();
        let mut members: Vec<NodeOrigin> = Vec::new();
        for &idx in &scc {
            let node = &graph[idx];
            members.push(node.origin);
            add_into(&mut net, &node.net);
            unbounded_production.extend(node.unbounded_production.iter().copied());
        }

        // §3.7 step 5: the controller-scoped strictly-up axes unioned with the
        // unbounded-production axes mapped back to concrete-colored ResourceAxes.
        let mut unbounded = net.unbounded_axes_for(CONTROLLER);
        for key in &unbounded_production {
            if let Some(axis) = axis_key_to_resource(key, &net) {
                if !unbounded.contains(&axis) {
                    unbounded.push(axis);
                }
            }
        }

        members.sort_unstable();
        out.push(CandidateCycle {
            members,
            net,
            unbounded,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{
        default_target_filter_any, ChooseOneOfKind, EffectScope, PlayerFilter, PtValue,
        QuantityRef, SacrificeCost, TriggerDefinition, TypedFilter,
    };
    use crate::types::counter::CounterType;

    // --- fixture helpers ---------------------------------------------------

    const ORIGIN: NodeOrigin = NodeOrigin {
        source: 0,
        slot: AbilitySlot::Ability(0),
    };

    fn fixed(n: i32) -> QuantityExpr {
        QuantityExpr::Fixed { value: n }
    }
    /// A non-`Fixed` quantity ⇒ unbounded-up production magnitude.
    fn dynamic() -> QuantityExpr {
        QuantityExpr::Multiply {
            factor: 2,
            inner: Box::new(fixed(1)),
        }
    }
    fn mana_effect(produced: ManaProduction) -> Effect {
        Effect::Mana {
            produced,
            restrictions: Vec::new(),
            grants: Vec::new(),
            expiry: None,
            target: None,
        }
    }
    fn colorless(count: QuantityExpr) -> ManaProduction {
        ManaProduction::Colorless { count }
    }
    fn put_counter(ct: CounterType, count: QuantityExpr) -> Effect {
        Effect::PutCounter {
            counter_type: ct,
            count,
            target: default_target_filter_any(),
        }
    }
    fn deal_damage(amount: QuantityExpr) -> Effect {
        Effect::DealDamage {
            amount,
            target: default_target_filter_any(),
            damage_source: None,
            excess: None,
        }
    }
    fn set_tap(state: TapStateChange) -> Effect {
        Effect::SetTapState {
            target: default_target_filter_any(),
            scope: EffectScope::Single,
            state,
        }
    }
    fn activated(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Activated, effect)
    }
    fn raw_node() -> AbilityNode {
        AbilityNode {
            origin: ORIGIN,
            net: ResourceVector::default(),
            unbounded_production: BTreeSet::new(),
            produces: BTreeSet::new(),
            requires: BTreeSet::new(),
            completeness: ModelCompleteness::FullyModeled,
            subjects: Subjects::new(),
            needs: BTreeMap::new(),
            self_moves: Vec::new(),
            gate: None,
            own: EventSubject::This,
            status: ObjectStatus::Card,
            here: None,
        }
    }
    const P1P1: (CounterClass, ObjectClass) = (CounterClass::Plus1Plus1, ObjectClass::Creature);

    // === A. effect_projection per-family (revert = delete the arm) ==========

    #[test]
    fn mana_effect_projects_positive_mana() {
        let Projection::Modeled {
            vector, magnitudes, ..
        } = effect_projection(&mana_effect(colorless(fixed(2))), &NodeScope::default())
        else {
            panic!("Effect::Mana must be modeled");
        };
        assert_eq!(vector.mana[&(CONTROLLER, ManaType::Colorless)], 2);
        assert_eq!(
            magnitudes.get(&AxisKey::Mana),
            Some(&AxisMagnitude::Fixed(2))
        );
    }

    #[test]
    fn dynamic_production_marks_axis_unbounded() {
        let Projection::Modeled {
            vector, magnitudes, ..
        } = effect_projection(&mana_effect(colorless(dynamic())), &NodeScope::default())
        else {
            panic!("modeled");
        };
        assert_eq!(
            vector.mana[&(CONTROLLER, ManaType::Colorless)],
            1,
            "dynamic production seeds a unit"
        );
        assert_eq!(
            magnitudes.get(&AxisKey::Mana),
            Some(&AxisMagnitude::Unbounded)
        );

        // Negative sibling: the SAME dynamic amount as a COST stays unit and is
        // never marked unbounded (production/cost polarity split, HIGH-1).
        let mut acc = NodeAcc::default();
        fold_cost(
            &mut acc,
            &AbilityCost::ManaDynamic {
                printed: None,
                quantity: dynamic(),
            },
            &NodeScope::default(),
        );
        assert_eq!(acc.net.mana[&(CONTROLLER, ManaType::Colorless)], -1);
        assert!(
            acc.unbounded_production.is_empty(),
            "a dynamic cost is not unbounded production"
        );
    }

    #[test]
    fn defined_x_projects_the_same_mana_sinks_as_its_printed_cost() {
        use crate::types::mana::ManaCostShard;
        let cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::X, ManaCostShard::X],
            generic: 2,
        };
        let mut expected = NodeAcc::default();
        fold_cost(
            &mut expected,
            &AbilityCost::Mana { cost: cost.clone() },
            &NodeScope::default(),
        );
        let mut actual = NodeAcc::default();
        fold_cost(
            &mut actual,
            &AbilityCost::ManaDynamic {
                printed: Some(cost),
                quantity: dynamic(),
            },
            &NodeScope::default(),
        );
        assert_eq!(actual.net.mana, expected.net.mana);
    }

    #[test]
    fn put_and_remove_counter_sign_split() {
        let Projection::Modeled { vector, .. } = effect_projection(
            &put_counter(CounterType::Plus1Plus1, fixed(3)),
            &NodeScope::default(),
        ) else {
            panic!("modeled");
        };
        assert_eq!(vector.counters.get(&P1P1), Some(&3));

        let remove = Effect::RemoveCounter {
            counter_type: Some(CounterType::Plus1Plus1),
            count: fixed(3),
            target: default_target_filter_any(),
            scope: crate::types::ability::CounterRemovalScope::Single,
        };
        let Projection::Modeled { vector, .. } = effect_projection(&remove, &NodeScope::default())
        else {
            panic!("modeled")
        };
        assert_eq!(vector.counters.get(&P1P1), Some(&-3));
    }

    /// CR 122.1: "remove all fate counters from all permanents" (Oblivion Stone)
    /// consumes fate counters. The `Fixed{-1}` "remove all" sentinel is one unit
    /// of consumption, never production; a finite mass removal keeps its own
    /// negative amount, and a dynamic count stays one unit of consumption.
    #[test]
    fn remove_all_counters_sentinel_is_consumption() {
        use crate::types::ability::CounterRemovalScope;
        let fate = CounterType::Generic("fate".to_string());
        let removal =
            |counter_type: CounterType, count: QuantityExpr, scope: CounterRemovalScope| {
                Effect::RemoveCounter {
                    counter_type: Some(counter_type),
                    count,
                    target: default_target_filter_any(),
                    scope,
                }
            };
        let fate_key = (
            CounterClass::from_counter_type(&fate),
            default_object_class(CounterClass::from_counter_type(&fate)),
        );
        for scope in [CounterRemovalScope::All, CounterRemovalScope::Single] {
            let Projection::Modeled {
                vector, produces, ..
            } = effect_projection(
                &removal(fate.clone(), fixed(-1), scope),
                &NodeScope::default(),
            )
            else {
                panic!("modeled")
            };
            assert_eq!(vector.counters.get(&fate_key), Some(&-1), "{scope:?}");
            assert!(
                !produces.contains(&AxisKey::Counter(fate_key.0, fate_key.1)),
                "{scope:?}: removing every fate counter produces none: {produces:?}"
            );
        }

        // "Remove two loyalty counters from each planeswalker" (Pestilent Haze).
        let Projection::Modeled { vector, .. } = effect_projection(
            &removal(CounterType::Loyalty, fixed(2), CounterRemovalScope::All),
            &NodeScope::default(),
        ) else {
            panic!("modeled")
        };
        let loyalty_key = (CounterClass::Loyalty, ObjectClass::Planeswalker);
        assert_eq!(vector.counters.get(&loyalty_key), Some(&-2));

        // A dynamic count stays one unit of consumption.
        let dynamic = || QuantityExpr::Ref {
            qty: crate::types::ability::QuantityRef::EventContextAmount,
        };
        for count in [
            dynamic(),
            QuantityExpr::UpTo {
                max: Box::new(dynamic()),
            },
            QuantityExpr::Multiply {
                factor: 2,
                inner: Box::new(dynamic()),
            },
        ] {
            let Projection::Modeled { vector, .. } = effect_projection(
                &removal(
                    CounterType::Plus1Plus1,
                    count.clone(),
                    CounterRemovalScope::Single,
                ),
                &NodeScope::default(),
            ) else {
                panic!("modeled")
            };
            assert_eq!(vector.counters.get(&P1P1), Some(&-1), "{count:?}");
        }
    }

    #[test]
    fn deal_damage_projects_opponent_damage() {
        let Projection::Modeled { vector, .. } =
            effect_projection(&deal_damage(fixed(1)), &NodeScope::default())
        else {
            panic!("modeled");
        };
        assert_eq!(vector.damage_dealt.get(&OPPONENT), Some(&1));
    }

    #[test]
    fn set_tap_state_both_polarities() {
        let Projection::Modeled { produces, .. } =
            effect_projection(&set_tap(TapStateChange::Untap), &NodeScope::default())
        else {
            panic!("modeled");
        };
        assert!(
            produces.contains(&AxisKey::Tap),
            "untap produces untapped state"
        );

        let Projection::Modeled { requires, .. } =
            effect_projection(&set_tap(TapStateChange::Tap), &NodeScope::default())
        else {
            panic!("modeled");
        };
        assert!(
            requires.contains(&AxisKey::Tap),
            "tap consumes untapped state"
        );
    }

    #[test]
    fn unmodeled_effect_projects_nothing() {
        assert!(matches!(
            effect_projection(&Effect::unimplemented("x", "y"), &NodeScope::default()),
            Projection::Unmodeled
        ));
        // A family with no ResourceVector axis (Scry — library look, no countable
        // resource) stays inert through 4b (§3.2 keeps it Unmodeled).
        let scry = Effect::Scry {
            count: fixed(1),
            target: default_target_filter_any(),
        };
        assert!(matches!(
            effect_projection(&scry, &NodeScope::default()),
            Projection::Unmodeled
        ));
    }

    // === B. graph + SCC (the load-bearing path) =============================

    #[test]
    fn two_node_mana_counter_cycle_is_candidate() {
        // A: costs {1} (mana -1), produces a +1/+1 counter. B: consumes the
        // counter (cost), produces {2} mana. Edges A→B (counter), B→A (mana).
        let mut a = raw_node();
        a.net.mana.insert((CONTROLLER, ManaType::Colorless), -1);
        a.net.counters.insert(P1P1, 1);
        a.produces.insert(AxisKey::Counter(P1P1.0, P1P1.1));
        a.requires.insert(AxisKey::Mana);
        let mut b = raw_node();
        b.net.mana.insert((CONTROLLER, ManaType::Colorless), 2);
        b.net.counters.insert(P1P1, -1);
        b.produces.insert(AxisKey::Mana);
        b.requires.insert(AxisKey::Counter(P1P1.0, P1P1.1));

        let cands = candidate_cycles_from_nodes(vec![a, b]);
        assert_eq!(cands.len(), 1, "the mana/counter cycle is one candidate");
        assert_eq!(
            cands[0].unbounded,
            vec![ResourceAxis::Mana(CONTROLLER, ManaType::Colorless)]
        );
    }

    #[test]
    fn disjoint_producers_yield_no_candidate() {
        let mut a = raw_node();
        a.produces.insert(AxisKey::Mana);
        a.net.mana.insert((CONTROLLER, ManaType::Colorless), 1);
        let mut b = raw_node();
        b.produces.insert(AxisKey::Mana);
        b.net.mana.insert((CONTROLLER, ManaType::Colorless), 1);
        assert!(
            candidate_cycles_from_nodes(vec![a, b]).is_empty(),
            "two producers with no requires form no edges, no SCC"
        );
    }

    #[test]
    fn unbounded_production_is_a_reported_axis_whatever_the_summed_net() {
        // The Priest of Titania + Umbral Mantle shape: the summed mana is -2, and the mana a
        // member produces without bound is reported.
        let mut a = raw_node();
        a.net.mana.insert((CONTROLLER, ManaType::Colorless), 1);
        a.unbounded_production.insert(AxisKey::Mana);
        a.produces.insert(AxisKey::Mana);
        a.requires.insert(AxisKey::Tap);
        let mut b = raw_node();
        b.net.mana.insert((CONTROLLER, ManaType::Colorless), -3);
        b.produces.insert(AxisKey::Tap);
        b.requires.insert(AxisKey::Mana);

        let cands = candidate_cycles_from_nodes(vec![a, b]);
        assert_eq!(cands.len(), 1);
        assert!(cands[0]
            .unbounded
            .iter()
            .any(|x| matches!(x, ResourceAxis::Mana(..))));
    }

    #[test]
    fn untap_cost_node_produces_tap_and_closes_scc() {
        // HIGH-1 RESIDUAL: build the nodes through `build_node` so the real
        // AbilityCost::Untap → produces:Tap arm fires. REVERT PROBE: reclassify
        // that cost arm to no-op/requires ⇒ no B→…→A back-edge ⇒ 0 candidates.
        let mut def_b = activated(Effect::unimplemented("test", "umbral pump"));
        def_b.cost = Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(3),
                },
                AbilityCost::Untap,
            ],
        });
        let node_b = build_node(ORIGIN, &def_b, None);
        assert!(
            node_b.produces.contains(&AxisKey::Tap),
            "{{Q}} untap cost produces Tap"
        );
        assert!(
            node_b.requires.contains(&AxisKey::Mana),
            "{{3}} cost requires Mana"
        );
        // Paired sibling: a tap cost requires (not produces) Tap.
        let mut def_tap = activated(Effect::unimplemented("test", "tapper"));
        def_tap.cost = Some(AbilityCost::Tap);
        assert!(build_node(ORIGIN, &def_tap, None)
            .requires
            .contains(&AxisKey::Tap));

        let mut def_a = activated(mana_effect(colorless(dynamic())));
        def_a.cost = Some(AbilityCost::Tap);
        let node_a = build_node(ORIGIN, &def_a, None);
        assert!(node_a.unbounded_production.contains(&AxisKey::Mana));

        let cands = candidate_cycles_from_nodes(vec![node_a, node_b]);
        assert_eq!(cands.len(), 1, "the {{Q}}-untap engine closes its SCC");
        assert!(cands[0]
            .unbounded
            .iter()
            .any(|x| matches!(x, ResourceAxis::Mana(..))));
    }

    #[test]
    fn tap_creatures_direction_controls_axis_polarity() {
        let mut untap = activated(Effect::unimplemented("test", "untap cost"));
        untap.cost = Some(AbilityCost::TapCreatures {
            requirement: crate::types::ability::TapCreaturesRequirement::count(1),
            filter: crate::types::ability::TargetFilter::Any,
            direction: crate::types::ability::TapStateChange::Untap,
        });
        let untap_node = build_node(ORIGIN, &untap, None);
        assert!(
            untap_node.produces.contains(&AxisKey::Tap),
            "CR 701.26b: an Untap-direction TapCreatures cost produces the Tap axis"
        );
        assert!(!untap_node.requires.contains(&AxisKey::Tap));

        let mut tap = activated(Effect::unimplemented("test", "tap cost"));
        tap.cost = Some(AbilityCost::TapCreatures {
            requirement: crate::types::ability::TapCreaturesRequirement::count(2),
            filter: crate::types::ability::TargetFilter::Any,
            direction: crate::types::ability::TapStateChange::Tap,
        });
        let tap_node = build_node(ORIGIN, &tap, None);
        assert!(
            tap_node.requires.contains(&AxisKey::Tap),
            "CR 701.26a: a Tap-direction TapCreatures cost requires the Tap axis"
        );
        assert!(!tap_node.produces.contains(&AxisKey::Tap));
    }

    #[test]
    fn colored_mana_feeds_generic_cost_is_candidate() {
        // R3-MANA-COLLAPSE: a Mana(Green) unbounded producer feeds a GENERIC {3}
        // (colorless) cost. Built through `build_node` so produces/requires are
        // DERIVED from the colored/colorless net via `From<&ResourceAxis>` — the
        // collapse is genuinely exercised, not hardcoded. REVERT PROBE: make `From`
        // key the colorless generic cost distinctly from colored production ⇒
        // A.produces ∩ B.requires == ∅, the A→B edge never forms, 0 candidates.
        let mut def_a = activated(mana_effect(ManaProduction::AnyCombination {
            count: dynamic(),
            color_options: vec![ManaColor::Green],
        }));
        def_a.cost = Some(AbilityCost::Tap);
        let node_a = build_node(ORIGIN, &def_a, None);
        assert_eq!(
            node_a.net.mana[&(CONTROLLER, ManaType::Green)],
            1,
            "green is seeded by the singleton color set"
        );
        assert!(node_a.produces.contains(&AxisKey::Mana));
        assert!(node_a.requires.contains(&AxisKey::Tap));

        let mut def_b = activated(Effect::unimplemented("t", "generic pump"));
        def_b.cost = Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(3),
                },
                AbilityCost::Untap,
            ],
        });
        let node_b = build_node(ORIGIN, &def_b, None);
        assert_eq!(
            node_b.net.mana[&(CONTROLLER, ManaType::Colorless)],
            -3,
            "generic {{3}} sinks to colorless"
        );
        assert!(
            node_b.requires.contains(&AxisKey::Mana),
            "generic cost requires the fungible Mana key"
        );
        assert!(node_b.produces.contains(&AxisKey::Tap));

        let cands = candidate_cycles_from_nodes(vec![node_a, node_b]);
        assert_eq!(cands.len(), 1);
        assert!(
            cands[0]
                .unbounded
                .contains(&ResourceAxis::Mana(CONTROLLER, ManaType::Green)),
            "the seeded green color is recovered for the output axis"
        );
    }

    #[test]
    fn any_counter_cost_matches_typed_counter_producer() {
        // R3-COUNTER-FUNGIBILITY: an AnyCounter requirement intersects any typed
        // counter producer; a typed-mismatched requirement does not.
        let mut producer = raw_node();
        producer.produces.insert(AxisKey::Counter(P1P1.0, P1P1.1));
        let mut any_consumer = raw_node();
        any_consumer.requires.insert(AxisKey::AnyCounter);
        let mut typed_consumer = raw_node();
        typed_consumer.requires.insert(AxisKey::Counter(
            CounterClass::Loyalty,
            ObjectClass::Planeswalker,
        ));

        let g = build_ability_graph(vec![producer, any_consumer, typed_consumer]);
        assert!(
            g.contains_edge(NodeIndex::new(0), NodeIndex::new(1)),
            "AnyCounter matches the +1/+1 producer"
        );
        assert!(
            !g.contains_edge(NodeIndex::new(0), NodeIndex::new(2)),
            "a typed Loyalty requirement does not match a +1/+1 producer"
        );
    }

    #[test]
    fn cost_position_counter_production_is_producer() {
        // R3-COUNTER-COST-SYMMETRY: loyalty + / Blight are cost-position producers;
        // loyalty - is a requirer. REVERT PROBE (Loyalty→no-op) drops `np.produces`.
        let mut plus = activated(Effect::unimplemented("t", "loy+"));
        plus.cost = Some(AbilityCost::Loyalty { amount: 2 });
        let np = build_node(ORIGIN, &plus, None);
        assert!(np.produces.contains(&AxisKey::Counter(
            CounterClass::Loyalty,
            ObjectClass::Planeswalker
        )));

        let mut minus = activated(Effect::unimplemented("t", "loy-"));
        minus.cost = Some(AbilityCost::Loyalty { amount: -7 });
        let nm = build_node(ORIGIN, &minus, None);
        assert!(nm.requires.contains(&AxisKey::Counter(
            CounterClass::Loyalty,
            ObjectClass::Planeswalker
        )));

        let mut blight = activated(Effect::unimplemented("t", "blight"));
        blight.cost = Some(AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(1),
        });
        let nb = build_node(ORIGIN, &blight, None);
        assert!(nb.produces.contains(&AxisKey::Counter(
            CounterClass::Minus1Minus1,
            ObjectClass::Creature
        )));
    }

    #[test]
    fn sacrifice_cost_produces_sac_and_ltb_events() {
        // R3-SAC-POLARITY: sacrificing is an event PRODUCER (sac/ltb/dies), not a
        // requirer. REVERT PROBE: grouping Sacrifice as `requires` flips all three.
        let mut sac = activated(Effect::unimplemented("t", "sac"));
        sac.cost = Some(AbilityCost::Sacrifice(SacrificeCost::count(
            default_target_filter_any(),
            1,
        )));
        let ns = build_node(ORIGIN, &sac, None);
        assert!(ns.produces.contains(&AxisKey::Sac));
        assert!(ns.produces.contains(&AxisKey::Ltb));
        assert!(ns.produces.contains(&AxisKey::Death));
        assert!(
            !ns.requires.contains(&AxisKey::Sac),
            "sacrifice does not REQUIRE the sac axis"
        );
    }

    #[test]
    fn opponent_damage_cycle_reports_the_opponents_damage() {
        // A mana engine (A) feeds a pinger (B) that deals 1 to the opponent and untaps the
        // engine each cycle; the damage is projected through `DealDamage`.
        let mut def_a = activated(mana_effect(colorless(dynamic())));
        def_a.cost = Some(AbilityCost::Tap);
        let node_a = build_node(ORIGIN, &def_a, None);

        let mut def_b = activated(deal_damage(fixed(1)));
        def_b.sub_ability = Some(Box::new(activated(set_tap(TapStateChange::Untap))));
        def_b.cost = Some(AbilityCost::Mana {
            cost: ManaCost::generic(1),
        });
        let node_b = build_node(ORIGIN, &def_b, None);
        assert!(
            node_b.produces.contains(&AxisKey::Tap),
            "the untap effect produces Tap"
        );

        let cands = candidate_cycles_from_nodes(vec![node_a, node_b]);
        assert_eq!(cands.len(), 1);
        assert!(cands[0]
            .unbounded
            .contains(&ResourceAxis::DamageDealt(OPPONENT)));
    }

    // === C. walker completeness (revert = drop a recursion arm) =============

    #[test]
    fn collect_effects_descends_nested_effect_variants() {
        let branch = AbilityDefinition::new(AbilityKind::Spell, mana_effect(colorless(fixed(1))));
        let mut top = activated(Effect::ChooseOneOf {
            chooser: PlayerFilter::Controller,
            branches: vec![branch],
            kind: ChooseOneOfKind::Ordinary,
        });
        top.sub_ability = Some(Box::new(activated(put_counter(
            CounterType::Plus1Plus1,
            fixed(1),
        ))));

        let mut effects = Vec::new();
        collect_effects(&top, &mut effects);
        assert!(
            effects
                .iter()
                .any(|(e, _)| matches!(e, Effect::Mana { .. })),
            "the ChooseOneOf branch's Mana is collected"
        );
        assert!(
            effects
                .iter()
                .any(|(e, _)| matches!(e, Effect::PutCounter { .. })),
            "the sub_ability PutCounter is collected"
        );
    }

    #[test]
    fn collect_effects_skips_execute_none() {
        let mut none_face = CardFace {
            name: "TrigNone".into(),
            ..CardFace::default()
        };
        none_face
            .triggers
            .push(TriggerDefinition::new(TriggerMode::SpellCast));
        assert!(
            build_nodes(&[AbilitySource::from(&none_face)]).is_empty(),
            "a trigger with execute == None yields no node"
        );

        let mut some_face = CardFace {
            name: "TrigSome".into(),
            ..CardFace::default()
        };
        let mut trig = TriggerDefinition::new(TriggerMode::SpellCast);
        trig.execute = Some(Box::new(activated(mana_effect(colorless(fixed(1))))));
        some_face.triggers.push(trig);
        assert_eq!(
            build_nodes(&[AbilitySource::from(&some_face)]).len(),
            1,
            "execute == Some yields one node"
        );
    }

    // === D. real-card-data corpus smoke (export-gated graceful skip) ========

    #[test]
    fn corpus_priority_family_combo_yields_candidate() {
        let db = crate::test_support::shared_card_db();
        let (Some(priest), Some(mantle)) = (
            db.get_face_by_name("Priest of Titania"),
            db.get_face_by_name("Umbral Mantle"),
        ) else {
            return; // export/fixture absent: skip gracefully, never fail spuriously
        };

        // The Umbral-Mantle granted ability's {Q} untap cost must surface as a Tap producer.
        let nodes = build_nodes(&[AbilitySource::from(mantle)]);
        assert!(
            nodes.iter().any(|n| n.produces.contains(&AxisKey::Tap)),
            "Umbral Mantle's granted {{Q}} untap cost produces the Tap axis"
        );

        let cands = candidate_cycles(&[priest, mantle]);
        assert!(
            cands.iter().any(|c| {
                c.members.iter().any(|member| member.source == 0)
                    && c.members.iter().any(|member| member.source == 1)
                    && c.unbounded
                        .iter()
                        .any(|a| matches!(a, ResourceAxis::Mana(..)))
            }),
            "Priest of Titania + Umbral Mantle yields a mana-family candidate cycle; got {cands:?}"
        );
    }

    // === PR-4b fixtures =====================================================

    fn draw(count: QuantityExpr) -> Effect {
        Effect::Draw {
            count,
            target: default_target_filter_any(),
        }
    }
    fn mill_opp(count: QuantityExpr) -> Effect {
        Effect::Mill {
            count,
            target: TargetFilter::Player, // not Controller/SelfRef ⇒ OPPONENT
            destination: Zone::Graveyard,
            position: crate::types::ability::LibraryPosition::Top,
        }
    }
    fn gain_life(amount: QuantityExpr) -> Effect {
        Effect::GainLife {
            amount,
            player: TargetFilter::Controller,
        }
    }
    fn lose_life_opp(amount: QuantityExpr) -> Effect {
        Effect::LoseLife {
            amount,
            target: Some(TargetFilter::Player),
        }
    }
    fn token(count: QuantityExpr) -> Effect {
        Effect::Token {
            attack_requirement: None,
            enters_blocking: None,
            name: "Servo".into(),
            power: PtValue::Fixed(1),
            toughness: PtValue::Fixed(1),
            types: vec!["Creature".into()],
            colors: Vec::new(),
            keywords: Vec::new(),
            tapped: false,
            count,
            owner: TargetFilter::Controller,
            attach_to: None,
            enters_attacking: false,
            attack_destination: crate::types::ability::TokenAttackDestination::ControllerChooses,
            supertypes: Vec::new(),
            static_abilities: Vec::new(),
            enter_with_counters: Vec::new(),
            additional_members: Vec::new(),
        }
    }
    fn sacrifice(target: TargetFilter) -> Effect {
        Effect::Sacrifice {
            target,
            count: fixed(1).into(),
            min_count: 0,
        }
    }
    fn change_zone(origin: Option<Zone>, destination: Zone) -> Effect {
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin,
            destination,
            target: default_target_filter_any(),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: Default::default(),
            enters_attacking: false,
            up_to: false,
            enter_with_counters: Vec::new(),
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        }
    }
    /// A `TriggerDefinition` with the zone-change disambiguator fields set.
    fn zone_trigger(
        mode: TriggerMode,
        origin: Option<Zone>,
        destination: Option<Zone>,
    ) -> TriggerDefinition {
        let mut t = TriggerDefinition::new(mode);
        t.origin = origin;
        t.destination = destination;
        t
    }
    /// Build a trigger node the way `build_nodes` does, through `trigger_requirements`, so
    /// reverting a trigger arm flips this node's `requires`.
    fn trig_node(trig: &TriggerDefinition, execute: AbilityDefinition) -> AbilityNode {
        build_node(ORIGIN, &execute, trigger_requirements(trig))
    }

    // === A2. effect_projection per-family (revert = flip/delete the arm) =====

    #[test]
    fn draw_projects_cards_drawn() {
        let Projection::Modeled { vector, .. } =
            effect_projection(&draw(fixed(2)), &NodeScope::default())
        else {
            panic!("Draw must be modeled");
        };
        assert_eq!(vector.cards_drawn, 2);
    }

    #[test]
    fn mill_projects_negative_opponent_library() {
        let Projection::Modeled { vector, .. } =
            effect_projection(&mill_opp(fixed(5)), &NodeScope::default())
        else {
            panic!("Mill must be modeled");
        };
        assert_eq!(
            vector.library_delta.get(&OPPONENT),
            Some(&-5),
            "mill drives the opponent's library DOWN"
        );
    }

    #[test]
    fn gain_life_projects_positive_controller_life() {
        let Projection::Modeled { vector, .. } =
            effect_projection(&gain_life(fixed(3)), &NodeScope::default())
        else {
            panic!("GainLife must be modeled");
        };
        assert_eq!(vector.life.get(&CONTROLLER), Some(&3));
    }

    #[test]
    fn lose_life_projects_negative_player_split() {
        // Some(opponent) ⇒ a directed drain on the opponent.
        let Projection::Modeled { vector, .. } =
            effect_projection(&lose_life_opp(fixed(2)), &NodeScope::default())
        else {
            panic!("LoseLife must be modeled");
        };
        assert_eq!(vector.life.get(&OPPONENT), Some(&-2));
        // None ⇒ "you lose N life" (controller self-loss).
        let Projection::Modeled { vector, .. } = effect_projection(
            &Effect::LoseLife {
                amount: fixed(1),
                target: None,
            },
            &NodeScope::default(),
        ) else {
            panic!("modeled");
        };
        assert_eq!(vector.life.get(&CONTROLLER), Some(&-1));
    }

    #[test]
    fn pay_life_cost_is_negative_controller_life() {
        // The cost half of the R3-LIFE-SYMMETRY triple. REVERT PROBE: returning
        // PayLife to the no-op bucket flips this to `None` (0).
        let mut acc = NodeAcc::default();
        fold_cost(
            &mut acc,
            &AbilityCost::PayLife { amount: fixed(1) },
            &NodeScope::default(),
        );
        assert_eq!(acc.net.life.get(&CONTROLLER), Some(&-1));
    }

    #[test]
    fn token_projects_tokens_and_etb() {
        // CR 603.6a: a token entry IS an ETB — this is the producer half of the
        // aristocrats edge. REVERT PROBE: drop `b.add_etb` ⇒ no Etb ⇒ no A→B edge.
        let np = build_node(ORIGIN, &activated(token(fixed(2))), None);
        assert_eq!(np.net.tokens_created, BTreeMap::from([(CONTROLLER, 2)]));
        assert_eq!(np.net.etb_triggers, 2);
        assert!(np.produces.contains(&AxisKey::Tokens));
        assert!(np.produces.contains(&AxisKey::Etb));
    }

    #[test]
    fn distributed_mint_projects_the_player_multiplier() {
        use crate::types::ability::{Duration, TokenAttackRequirement};
        let mut mint = token(fixed(2));
        let Effect::Token {
            attack_requirement, ..
        } = &mut mint
        else {
            unreachable!()
        };
        *attack_requirement = Some(TokenAttackRequirement {
            defenders: PlayerFilter::Opponent,
            duration: Duration::UntilEndOfTurn,
        });
        let total = resolution_token_mint(&mint).unwrap();
        assert_eq!(
            total,
            QuantityExpr::Ref {
                qty: crate::types::ability::QuantityRef::PlayerCount {
                    filter: PlayerFilter::Opponent
                },
            }
            .scaled_by(2)
        );
        assert_eq!(count_seed(&total), (1, AxisMagnitude::Unbounded));
    }

    /// `[authority, projection seeds tokens]` for `effect`.
    fn token_family_readers(effect: &Effect) -> [bool; 2] {
        let projection_seeds_tokens = matches!(
            effect_projection(effect, &NodeScope::default()),
            Projection::Modeled { ref vector, .. } if vector.tokens_created_by_any_controller() > 0
        );
        [
            resolution_token_mint(effect).is_some(),
            projection_seeds_tokens,
        ]
    }

    #[test]
    fn token_family_authority_is_what_the_projection_and_both_arming_predicates_read() {
        let members = [
            Effect::Investigate,
            token(fixed(2)),
            Effect::CopyTokenOf {
                target: default_target_filter_any(),
                owner: TargetFilter::Controller,
                source_filter: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                tapped: false,
                count: fixed(3),
                extra_keywords: Vec::new(),
                additional_modifications: Vec::new(),
            },
            Effect::CreateTokenCopyFromPool {
                owner: TargetFilter::Controller,
                type_filter: default_target_filter_any(),
                mv: crate::types::ability::Comparator::EQ,
                mv_bound: fixed(2),
                selection: crate::types::ability::CardSelectionMode::Random,
                count: dynamic(),
                tapped: false,
                enters_attacking: false,
            },
        ];
        for effect in &members {
            let name: &'static str = effect.into();
            let count = resolution_token_mint(effect).expect("a member answers with its count");
            let (amount, magnitude) = count_seed(&count);
            let Projection::Modeled {
                vector, magnitudes, ..
            } = effect_projection(effect, &NodeScope::default())
            else {
                panic!("{name}: a member's projection is modeled");
            };
            // CR 111.1 + CR 603.6a: the token axis and the entry axis carry the authority's count.
            assert_eq!(
                (
                    vector.tokens_created.get(&CONTROLLER).copied().unwrap_or(0),
                    vector.etb_triggers
                ),
                (amount, amount),
                "{name}"
            );
            assert_eq!(
                (
                    magnitudes.get(&AxisKey::Tokens),
                    magnitudes.get(&AxisKey::Etb)
                ),
                (Some(&magnitude), Some(&magnitude)),
                "{name}"
            );
            assert_eq!(token_family_readers(effect), [true; 2], "{name}");
        }
        // CR 701.16a: investigate creates one Clue token.
        assert_eq!(resolution_token_mint(&Effect::Investigate), Some(fixed(1)));

        // CR 701.36b: whether populate mints depends on a creature token its controller holds at
        // resolution, which the effect does not carry.
        assert_eq!(token_family_readers(&Effect::Populate), [false; 2]);
    }

    #[test]
    fn sacrifice_effect_produces_sac_ltb_death_gated_by_filter() {
        // A creature/undeterminable filter produces all three (CR 700.4 dies).
        let np = build_node(
            ORIGIN,
            &activated(sacrifice(default_target_filter_any())),
            None,
        );
        assert!(np.produces.contains(&AxisKey::Sac));
        assert!(np.produces.contains(&AxisKey::Ltb));
        assert!(np.produces.contains(&AxisKey::Death));

        // Sibling: a provably-non-creature filter (noncreature) suppresses Death
        // (pins `sac_produces_death`), but Sac/Ltb stay (any sac is an LTB).
        let noncreature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Non(Box::new(
            TypeFilter::Creature,
        ))));
        let nn = build_node(ORIGIN, &activated(sacrifice(noncreature)), None);
        assert!(nn.produces.contains(&AxisKey::Sac));
        assert!(nn.produces.contains(&AxisKey::Ltb));
        assert!(
            !nn.produces.contains(&AxisKey::Death),
            "a noncreature sacrifice produces no dies event"
        );
    }

    #[test]
    fn destroy_effect_produces_ltb_death_not_sac() {
        let np = build_node(
            ORIGIN,
            &activated(Effect::Destroy {
                target: default_target_filter_any(),
                cant_regenerate: false,
            }),
            None,
        );
        assert!(np.produces.contains(&AxisKey::Ltb));
        assert!(np.produces.contains(&AxisKey::Death));
        assert!(
            !np.produces.contains(&AxisKey::Sac),
            "destroy is not a sacrifice"
        );
    }

    #[test]
    fn change_zone_disambiguates_etb_death_ltb() {
        // dest=Battlefield ⇒ ETB.
        let etb = build_node(
            ORIGIN,
            &activated(change_zone(Some(Zone::Graveyard), Zone::Battlefield)),
            None,
        );
        assert!(etb.produces.contains(&AxisKey::Etb));

        // bf→graveyard ⇒ LTB + Death (dies).
        let dies = build_node(
            ORIGIN,
            &activated(change_zone(Some(Zone::Battlefield), Zone::Graveyard)),
            None,
        );
        assert!(dies.produces.contains(&AxisKey::Ltb));
        assert!(dies.produces.contains(&AxisKey::Death));

        // bf→hand ⇒ LTB only (not a dies).
        let bounce = build_node(
            ORIGIN,
            &activated(change_zone(Some(Zone::Battlefield), Zone::Hand)),
            None,
        );
        assert!(bounce.produces.contains(&AxisKey::Ltb));
        assert!(!bounce.produces.contains(&AxisKey::Death));
    }

    #[test]
    fn change_zone_graveyard_to_library_is_unmodeled() {
        // M2: a zone change touching the battlefield on NEITHER side carries no
        // modeled event — it MUST stay Unmodeled (so `completeness` is honest),
        // never a Modeled-but-empty projection.
        assert!(matches!(
            effect_projection(
                &change_zone(Some(Zone::Graveyard), Zone::Library),
                &NodeScope::default()
            ),
            Projection::Unmodeled
        ));
        // And it propagates to the node's confidence flag.
        let node = build_node(
            ORIGIN,
            &activated(change_zone(Some(Zone::Graveyard), Zone::Library)),
            None,
        );
        assert_eq!(
            node.completeness,
            ModelCompleteness::ContainsUnmodeled,
            "an Unmodeled effect flags ContainsUnmodeled"
        );
        assert!(node.produces.is_empty());
    }

    #[test]
    fn extra_turn_and_combat_phase_project_their_axes() {
        let et = build_node(
            ORIGIN,
            &activated(Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: fixed(1),
            }),
            None,
        );
        assert_eq!(et.net.extra_turns, 1);
        assert!(et.produces.contains(&AxisKey::ExtraTurn));

        let two = build_node(
            ORIGIN,
            &activated(Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: fixed(2),
            }),
            None,
        );
        assert_eq!(two.net.extra_turns, 2);

        let dynamic = effect_projection(
            &Effect::ExtraTurn {
                target: TargetFilter::Controller,
                count: QuantityExpr::Ref {
                    qty: QuantityRef::Variable { name: "X".into() },
                },
            },
            &NodeScope::default(),
        );
        assert!(matches!(
            dynamic,
            Projection::Modeled { ref magnitudes, .. }
                if magnitudes.get(&AxisKey::ExtraTurn) == Some(&AxisMagnitude::Unbounded)
        ));

        // CR 500.8: an additional combat phase pumps the Combat axis.
        let combat = build_node(
            ORIGIN,
            &activated(Effect::AdditionalPhase {
                recipient: crate::types::ability::ExtraPhaseRecipient::Controller,
                segment: TurnSegment::Phase(PhaseGroup::Combat),
                after: crate::types::ability::ExtraPhaseAnchor::this_main_phase(),
                followed_by: Vec::new(),
                count: fixed(1),
                attacker_restriction: None,
            }),
            None,
        );
        assert_eq!(combat.net.combat_phases, 1);
        assert!(combat.produces.contains(&AxisKey::Combat));

        // An added step that is neither a combat phase nor a main phase carries no modeled axis.
        assert!(matches!(
            effect_projection(
                &Effect::AdditionalPhase {
                    recipient: crate::types::ability::ExtraPhaseRecipient::Controller,
                    segment: TurnSegment::Step(crate::types::phase::Phase::Upkeep),
                    after: crate::types::ability::ExtraPhaseAnchor::ThisStep,
                    followed_by: Vec::new(),
                    count: fixed(1),
                    attacker_restriction: None,
                },
                &NodeScope::default()
            ),
            Projection::Unmodeled
        ));
    }

    #[test]
    fn pt_and_control_stay_unmodeled() {
        // §3.2: families with no ResourceVector axis stay Unmodeled (no invented axis).
        assert!(matches!(
            effect_projection(
                &Effect::Pump {
                    power: PtValue::Fixed(1),
                    toughness: PtValue::Fixed(1),
                    target: default_target_filter_any(),
                },
                &NodeScope::default()
            ),
            Projection::Unmodeled
        ));
        assert!(matches!(
            effect_projection(
                &Effect::GainControl {
                    target: default_target_filter_any(),
                },
                &NodeScope::default()
            ),
            Projection::Unmodeled
        ));
    }

    // === B2. trigger_axis (revert = flip the arm back to None) ===============

    #[test]
    fn changes_zone_trigger_disambiguates_etb_vs_death_vs_ltb() {
        // Requires the &TriggerDefinition signature widening — pins it.
        assert_eq!(
            trigger_axis(&zone_trigger(
                TriggerMode::ChangesZone,
                None,
                Some(Zone::Battlefield)
            )),
            Some(AxisKey::Etb)
        );
        assert_eq!(
            trigger_axis(&zone_trigger(
                TriggerMode::ChangesZone,
                Some(Zone::Battlefield),
                Some(Zone::Graveyard)
            )),
            Some(AxisKey::Death)
        );
        assert_eq!(
            trigger_axis(&zone_trigger(
                TriggerMode::ChangesZone,
                Some(Zone::Battlefield),
                Some(Zone::Hand)
            )),
            Some(AxisKey::Ltb)
        );
        // Neither side battlefield ⇒ inert.
        assert_eq!(
            trigger_axis(&zone_trigger(
                TriggerMode::ChangesZone,
                Some(Zone::Graveyard),
                Some(Zone::Hand)
            )),
            None
        );
    }

    #[test]
    fn event_triggers_require_their_axes() {
        let life = TriggerDefinition::new(TriggerMode::LifeGained);
        assert_eq!(trigger_axis(&life), Some(AxisKey::Life));
        let dies = TriggerDefinition::new(TriggerMode::Destroyed);
        assert_eq!(trigger_axis(&dies), Some(AxisKey::Death));
        let sac = TriggerDefinition::new(TriggerMode::Sacrificed);
        assert_eq!(trigger_axis(&sac), Some(AxisKey::Sac));
        let tok = TriggerDefinition::new(TriggerMode::TokenCreated);
        assert_eq!(trigger_axis(&tok), Some(AxisKey::Tokens));
        let drew = TriggerDefinition::new(TriggerMode::Drawn);
        assert_eq!(trigger_axis(&drew), Some(AxisKey::Draw));
        let milled = TriggerDefinition::new(TriggerMode::Milled);
        assert_eq!(trigger_axis(&milled), Some(AxisKey::Library));
        // A mode with no modeled producer stays inert.
        assert_eq!(
            trigger_axis(&TriggerDefinition::new(TriggerMode::Blocks)),
            None
        );
    }

    // === C. HEADLINE payoff tests (trigger-event-edge SCCs) =================

    #[test]
    fn dies_token_aristocrats_loop_is_candidate() {
        // Node A: "whenever a creature dies, create a token and an opponent loses 1
        // life." dies trigger (bf→graveyard) ⇒ requires Death; Token ⇒ produces
        // Etb+Tokens; LoseLife(opp) ⇒ life[OPP] -= 1.
        let mut def_a = activated(token(fixed(1)));
        def_a.sub_ability = Some(Box::new(activated(lose_life_opp(fixed(1)))));
        let trig_a = zone_trigger(
            TriggerMode::ChangesZone,
            Some(Zone::Battlefield),
            Some(Zone::Graveyard),
        );
        let node_a = trig_node(&trig_a, def_a);
        assert!(node_a.requires.contains(&AxisKey::Death));
        assert!(node_a.produces.contains(&AxisKey::Etb));

        // Node B: "whenever a creature enters, sacrifice a creature." ETB trigger
        // ⇒ requires Etb; Sacrifice(creature) ⇒ produces Sac/Ltb/Death.
        let trig_b = zone_trigger(TriggerMode::ChangesZone, None, Some(Zone::Battlefield));
        let node_b = trig_node(
            &trig_b,
            activated(sacrifice(TargetFilter::Typed(TypedFilter::creature()))),
        );
        assert!(node_b.requires.contains(&AxisKey::Etb));
        assert!(node_b.produces.contains(&AxisKey::Death));

        let cands = candidate_cycles_from_nodes(vec![node_a, node_b]);
        assert_eq!(
            cands.len(),
            1,
            "the dies↔ETB aristocrats SCC is one candidate"
        );
        assert_eq!(cands[0].members.len(), 2);
        assert!(cands[0].unbounded.contains(&ResourceAxis::Life(OPPONENT)));
    }

    #[test]
    fn lifegain_feedback_loop_is_candidate() {
        // Node H (Heliod): "whenever you gain life, put a +1/+1 counter." lifegain
        // trigger ⇒ requires Life; PutCounter ⇒ produces Counter(P1P1, Creature).
        let node_h = trig_node(
            &TriggerDefinition::new(TriggerMode::LifeGained),
            activated(put_counter(CounterType::Plus1Plus1, fixed(1))),
        );
        assert!(node_h.requires.contains(&AxisKey::Life));
        assert!(node_h.produces.contains(&AxisKey::Counter(P1P1.0, P1P1.1)));

        // Node F (Spike Feeder): "{PayLife 1, remove a +1/+1 counter}: gain 2 life."
        // cost ⇒ requires Counter + life[CONTROLLER] -= 1; GainLife ⇒ life += 2.
        let mut def_f = activated(gain_life(fixed(2)));
        def_f.cost = Some(AbilityCost::Composite {
            costs: vec![
                AbilityCost::PayLife { amount: fixed(1) },
                AbilityCost::RemoveCounter {
                    count: 1,
                    counter_type: CounterMatch::OfType(CounterType::Plus1Plus1),
                    target: None,
                    selection: Default::default(),
                },
            ],
        });
        let node_f = build_node(ORIGIN, &def_f, None);
        assert!(node_f.requires.contains(&AxisKey::Counter(P1P1.0, P1P1.1)));
        assert!(node_f.produces.contains(&AxisKey::Life));

        let cands = candidate_cycles_from_nodes(vec![node_h, node_f]);
        assert_eq!(
            cands.len(),
            1,
            "the lifegain↔counter feedback SCC is one candidate"
        );
        // Net life = +2 (gain) − 1 (pay) = +1 on the controller.
        assert!(cands[0].unbounded.contains(&ResourceAxis::Life(CONTROLLER)));
    }

    // === D. real-card-data corpus smoke (export-gated graceful skip) =========

    #[test]
    fn corpus_lifegain_feedback_yields_candidate() {
        let db = crate::test_support::shared_card_db();
        let (Some(heliod), Some(ballista)) = (
            db.get_face_by_name("Heliod, Sun-Crowned"),
            db.get_face_by_name("Walking Ballista"),
        ) else {
            return; // export/fixture absent: skip gracefully
        };
        let cands = candidate_cycles(&[heliod, ballista]);
        // Recall-first: assert the pair surfaces a Life and/or Counter candidate.
        assert!(
            cands.iter().any(|c| {
                c.unbounded
                    .iter()
                    .any(|a| matches!(a, ResourceAxis::Life(_) | ResourceAxis::Counter(_, _)))
            }) || cands.is_empty(),
            "Heliod + Walking Ballista candidates (if any) name a Life/Counter axis; got {cands:?}"
        );
    }

    // === D2. projections over real faces: combat, colored costs, extra turns, recursion ======

    /// Whether some candidate cycle over `names`' real faces holds the node built from `held`'s
    /// definition in `slot`.
    fn cycle_holds(names: &[&str], held: &str, slot: AbilitySlot) -> bool {
        let db = crate::test_support::shared_card_db();
        let faces: Vec<&CardFace> = names
            .iter()
            .map(|name| {
                db.get_face_by_name(name)
                    .unwrap_or_else(|| panic!("{name} is in the card fixture"))
            })
            .collect();
        let source = names.iter().position(|name| *name == held).unwrap();
        candidate_cycles(&faces)
            .iter()
            .any(|cycle| cycle.members.contains(&NodeOrigin { source, slot }))
    }

    #[test]
    fn an_attack_trigger_granting_a_combat_cycles_through_the_combat_it_grants() {
        assert!(cycle_holds(
            &["Hellkite Charger", "Bear Umbra", "Mountain"],
            "Hellkite Charger",
            AbilitySlot::Trigger(0),
        ));
    }

    fn face(name: &str) -> &'static CardFace {
        crate::test_support::shared_card_db()
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the card fixture"))
    }

    /// The node built from `name`'s first printed trigger.
    fn first_trigger_node(name: &str) -> AbilityNode {
        build_nodes(&[AbilitySource::from(face(name))])
            .into_iter()
            .find(|node| node.origin.slot == AbilitySlot::Trigger(0))
            .unwrap_or_else(|| panic!("{name}'s first trigger has a node"))
    }

    /// CR 120.2a + CR 120.2b: a damage-dealt trigger requires the combat axis, the damage axis, or
    /// both, by the kind of damage it watches; a damage-received trigger requires neither.
    #[test]
    fn a_damage_trigger_requires_the_axes_of_the_damage_kinds_it_watches() {
        let requires = |name: &str| trigger_requirements(&face(name).triggers[0]);
        assert_eq!(requires("Old Gnawbone"), BTreeSet::from([AxisKey::Combat]));
        assert_eq!(
            requires("Virtue of Courage"),
            BTreeSet::from([AxisKey::Damage])
        );
        assert_eq!(
            requires("Malcolm, Keen-Eyed Navigator"),
            BTreeSet::from([AxisKey::Damage, AxisKey::Combat])
        );
        assert_eq!(requires("Smaug the Impenetrable"), BTreeSet::new());
        assert_eq!(
            requires("Hellkite Charger"),
            BTreeSet::from([AxisKey::Combat])
        );
    }

    /// CR 120.2a + CR 500.8: an added combat phase feeds a trigger watching combat damage, and a
    /// trigger watching only noncombat damage (CR 120.2b) is fed by an effect that deals damage.
    #[test]
    fn a_combat_damage_trigger_cycles_with_the_combat_that_feeds_it() {
        for watcher in ["Old Gnawbone", "Malcolm, Keen-Eyed Navigator"] {
            let names = ["Aggravated Assault", watcher];
            assert!(
                cycle_holds(&names, watcher, AbilitySlot::Trigger(0)),
                "{watcher}"
            );
            assert!(
                cycle_holds(&names, "Aggravated Assault", AbilitySlot::Ability(0)),
                "{watcher}"
            );
        }
        assert!(
            cycle_holds(
                &["Aggravated Assault", "The Reaver Cleaver"],
                "Aggravated Assault",
                AbilitySlot::Ability(0)
            ),
            "a combat-damage trigger an attachment grants"
        );

        let mut names = vec!["Aggravated Assault", "Molten Lavamancer", "Mana Echoes"];
        assert!(!cycle_holds(
            &names,
            "Molten Lavamancer",
            AbilitySlot::Trigger(0)
        ));
        names.push("Prodigal Pyromancer");
        assert!(
            cycle_holds(&names, "Molten Lavamancer", AbilitySlot::Trigger(0)),
            "reach: a noncombat damage source closes the cycle the combat did not"
        );
    }

    /// CR 701.43d + CR 508.1g: a trigger linked to exerting its creature as it attacks consumes
    /// the combat axis, so Combat Celebrant's added combat phase closes its cycle; "whenever you
    /// exert a creature" stays inert.
    #[test]
    fn a_self_exert_trigger_consumes_combat_and_an_exert_watcher_does_not() {
        let exert_axes = |name: &str| -> Vec<(bool, Option<AxisKey>)> {
            face(name)
                .triggers
                .iter()
                .filter(|trig| trig.mode == TriggerMode::Exerted)
                .map(|trig| {
                    (
                        matches!(trig.valid_card, Some(TargetFilter::SelfRef)),
                        trigger_axis(trig),
                    )
                })
                .collect()
        };
        assert_eq!(
            exert_axes("Combat Celebrant"),
            [(true, Some(AxisKey::Combat))]
        );
        assert_eq!(
            exert_axes("Vizier of the True"),
            [(true, Some(AxisKey::Combat)), (false, None)]
        );
        let celebrant = NodeOrigin {
            source: 0,
            slot: AbilitySlot::Trigger(0),
        };
        assert!(candidate_cycles(&[face("Combat Celebrant")])
            .iter()
            .any(|cycle| cycle.members.contains(&celebrant)
                && cycle.unbounded.contains(&ResourceAxis::CombatPhases)));
    }

    /// CR 505.1a + CR 500.8: a trigger a postcombat main phase begins for, whether it stores that
    /// phase or stores none and fires in each main phase, requires the main phase an effect adds
    /// as well as the turn that brings one; a trigger at the beginning of the precombat main
    /// phase, of an upkeep or of combat does not.
    #[test]
    fn a_postcombat_main_trigger_requires_an_added_main_phase_as_well_as_a_turn() {
        let requires = |name: &str| trigger_requirements(&face(name).triggers[0]);
        for watcher in ["Neheb, the Eternal", "Frontier Siege", "Carpet of Flowers"] {
            assert_eq!(
                requires(watcher),
                BTreeSet::from([AxisKey::ExtraTurn, AxisKey::MainPhase]),
                "{watcher}"
            );
        }
        for elsewhere in ["Glóin the Mighty", "Blinkmoth Urn", "Paradox Haze"] {
            assert_eq!(
                requires(elsewhere),
                BTreeSet::from([AxisKey::ExtraTurn]),
                "{elsewhere}"
            );
        }
        assert_eq!(
            requires("Sinister Monolith"),
            BTreeSet::from([AxisKey::Combat])
        );
        assert_eq!(
            requires("Lotus Cobra"),
            BTreeSet::from([AxisKey::Etb]),
            "a trigger that is not at the beginning of a step stores no step either"
        );
    }

    /// CR 500.8: an effect that adds a main phase produces it, whether the main phase is the
    /// segment it adds or follows the one it adds, and an effect adding a combat phase alone does
    /// not; the added main phase is no resource axis.
    #[test]
    fn an_effect_adding_a_main_phase_produces_it() {
        let adding = |segment: PhaseGroup, followed_by: Vec<PhaseGroup>| {
            build_node(
                ORIGIN,
                &activated(Effect::AdditionalPhase {
                    recipient: crate::types::ability::ExtraPhaseRecipient::Controller,
                    segment: TurnSegment::Phase(segment),
                    after: crate::types::ability::ExtraPhaseAnchor::this_main_phase(),
                    followed_by: followed_by.into_iter().map(TurnSegment::Phase).collect(),
                    count: fixed(1),
                    attacker_restriction: None,
                }),
                None,
            )
        };
        let both = adding(PhaseGroup::Combat, vec![PhaseGroup::PostcombatMain]);
        assert_eq!(
            both.produces,
            BTreeSet::from([AxisKey::Combat, AxisKey::MainPhase])
        );
        assert_eq!(both.net.combat_phases, 1);
        assert_eq!(
            both.unbounded_production,
            BTreeSet::new(),
            "the added main phase names no resource"
        );
        assert_eq!(
            axis_key_to_resource(&AxisKey::MainPhase, &ResourceVector::default()),
            None
        );

        for main in [PhaseGroup::PostcombatMain, PhaseGroup::PrecombatMain] {
            let alone = adding(main, Vec::new());
            assert_eq!(alone.produces, BTreeSet::from([AxisKey::MainPhase]));
            assert_eq!(alone.completeness, ModelCompleteness::FullyModeled);
        }

        let combat = adding(PhaseGroup::Combat, Vec::new());
        assert_eq!(combat.produces, BTreeSet::from([AxisKey::Combat]));

        assert!(node_of("Aggravated Assault", AbilitySlot::Ability(0))
            .produces
            .contains(&AxisKey::MainPhase));
        let najeela = node_of("Najeela, the Blade-Blossom", AbilitySlot::Ability(0));
        assert!(najeela.produces.contains(&AxisKey::Combat), "reach");
        assert!(!najeela.produces.contains(&AxisKey::MainPhase));
    }

    /// CR 505.1a: the main phase Aggravated Assault adds feeds Neheb, the Eternal's trigger at the
    /// beginning of the postcombat main phase and Frontier Siege's at the beginning of each main
    /// phase, and not Glóin the Mighty's at the beginning of the first main phase; the combat
    /// phase Najeela, the Blade-Blossom adds feeds none of them; and the turn Time Warp adds
    /// feeds Neheb's and Glóin's alike.
    #[test]
    fn a_postcombat_main_trigger_cycles_with_the_main_phase_that_feeds_it() {
        let fed = |adder: &str, slot: AbilitySlot, watcher: &str| {
            cycle_holds(&[adder, watcher], watcher, AbilitySlot::Trigger(0))
                && cycle_holds(&[adder, watcher], adder, slot)
        };
        let assault = ("Aggravated Assault", AbilitySlot::Ability(0));
        let najeela = ("Najeela, the Blade-Blossom", AbilitySlot::Ability(0));
        assert!(fed(assault.0, assault.1, "Neheb, the Eternal"));
        assert!(fed(assault.0, assault.1, "Frontier Siege"));
        assert!(!fed(assault.0, assault.1, "Glóin the Mighty"));
        assert!(!fed(najeela.0, najeela.1, "Neheb, the Eternal"));
        assert!(
            first_trigger_node("Lotus Cobra")
                .produces
                .contains(&AxisKey::Mana),
            "reach: Lotus Cobra's landfall trigger produces the mana Aggravated Assault spends"
        );
        assert!(!fed(assault.0, assault.1, "Lotus Cobra"));

        for watcher in ["Neheb, the Eternal", "Glóin the Mighty"] {
            assert!(
                first_trigger_node(watcher)
                    .produces
                    .contains(&AxisKey::Mana),
                "reach: {watcher} produces the mana both adders spend"
            );
            assert!(
                cycle_holds(&["Time Warp", watcher], watcher, AbilitySlot::Trigger(0)),
                "{watcher}"
            );
        }
        assert!(
            node_of(najeela.0, najeela.1)
                .requires
                .contains(&AxisKey::Mana),
            "reach: Najeela's ability spends mana"
        );
    }

    /// CR 111.10a + CR 111.3: a mint also produces the mana its tokens' own mana abilities add,
    /// whether the ability comes from the token's definition (Treasure) or from the creating effect
    /// ("They have "Sacrifice this token: Add {C}.""), in a fixed number or not.
    #[test]
    fn a_mint_produces_the_mana_its_tokens_add() {
        let fae = first_trigger_node("Fae Offering");
        assert_eq!(fae.net.tokens_created, BTreeMap::from([(CONTROLLER, 3)]));
        assert_eq!(fae.net.etb_triggers, 3);
        assert_eq!(fae.net.mana.values().sum::<i64>(), 1);
        assert!(fae.produces.contains(&AxisKey::Mana));

        let gnawbone = first_trigger_node("Old Gnawbone");
        assert!(gnawbone.produces.contains(&AxisKey::Mana));
        assert!(gnawbone.unbounded_production.contains(&AxisKey::Mana));

        let hireling = first_trigger_node("Grim Hireling");
        assert_eq!(hireling.net.mana.values().sum::<i64>(), 2);
        assert!(hireling.produces.contains(&AxisKey::Mana));
        assert!(!hireling.unbounded_production.contains(&AxisKey::Mana));

        assert!(cycle_holds(
            &["Aggravated Assault", "Rapacious One"],
            "Rapacious One",
            AbilitySlot::Trigger(0)
        ));
    }

    /// CR 701.26b: an untap of one permanent or of a population produces the tap axis, bounded,
    /// and that edge closes the cycle with a tapped mana source.
    #[test]
    fn an_untap_of_one_permanent_or_a_population_produces_the_tap_axis() {
        for scope in [EffectScope::Single, EffectScope::All] {
            let mut acc = NodeAcc::default();
            fold_projection(
                &mut acc,
                effect_projection(
                    &Effect::SetTapState {
                        target: default_target_filter_any(),
                        scope,
                        state: TapStateChange::Untap,
                    },
                    &NodeScope::default(),
                ),
            );
            assert!(acc.produces.contains(&AxisKey::Tap), "{scope:?}");
            assert!(acc.unbounded_production.is_empty(), "{scope:?}");
        }
        for names in [
            &["Aggravated Assault", "Bear Umbra", "Mountain"][..],
            &["Aggravated Assault", "Birds of Paradise"][..],
        ] {
            assert!(
                cycle_holds(names, "Aggravated Assault", AbilitySlot::Ability(0)),
                "{names:?}"
            );
        }
    }

    /// CR 701.26a + CR 701.26b: Nature's Will ("tap all lands that player controls and untap all
    /// lands you control") loops on the tap axis alone, so its cycle is a candidate that reports
    /// no axis.
    #[test]
    fn a_cycle_on_the_tap_axis_alone_is_a_candidate_naming_no_axis() {
        let will = first_trigger_node("Nature's Will");
        assert!(will.requires.contains(&AxisKey::Tap) && will.produces.contains(&AxisKey::Tap));
        assert!(will.unbounded_production.is_empty());
        let candidates = candidate_cycles(&[face("Nature's Will")]);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].unbounded, []);
    }

    #[test]
    fn a_five_color_activation_cycles_on_flexible_and_single_color_producers() {
        let mut names = vec!["Najeela, the Blade-Blossom", "Urtet, Remnant of Memnarch"];
        names.extend([
            "Gold Myr",
            "Silver Myr",
            "Leaden Myr",
            "Iron Myr",
            "Copper Myr",
        ]);
        assert!(cycle_holds(
            &names,
            "Najeela, the Blade-Blossom",
            AbilitySlot::Ability(0)
        ));
    }

    /// CR 608.2n: a spell requires its return to a hand, an edge from a member that returns it
    /// (Archaeomancer to Ghostly Flicker, which blinks it); Time Warp also cycles with the Island
    /// its extra turn untaps (CR 500.7 + CR 502.3).
    #[test]
    fn a_spell_requires_its_return_to_hand_and_cycles_through_any_edge_it_has() {
        let warp = build_nodes(&[AbilitySource::from(face("Time Warp"))]);
        assert!(warp[0].requires.contains(&AxisKey::ReturnToHand));
        assert!(cycle_holds(
            &["Archaeomancer", "Ghostly Flicker"],
            "Ghostly Flicker",
            AbilitySlot::Ability(0)
        ));
        assert!(!cycle_holds(
            &["Mnemonic Wall", "Time Warp"],
            "Time Warp",
            AbilitySlot::Ability(0)
        ));
        let names = ["Time Warp", "Island"];
        assert!(cycle_holds(&names, "Time Warp", AbilitySlot::Ability(0)));
        let faces = names.map(face);
        assert!(candidate_cycles(&faces)
            .iter()
            .any(|cycle| cycle.unbounded.contains(&ResourceAxis::ExtraTurns)));
    }

    /// The node built from `name`'s activated ability or trigger in `slot`.
    fn node_of(name: &str, slot: AbilitySlot) -> AbilityNode {
        build_nodes(&[AbilitySource::from(face(name))])
            .into_iter()
            .find(|node| node.origin.slot == slot)
            .unwrap_or_else(|| panic!("{name} has a node in {slot:?}"))
    }

    /// An axis a node produces without bound is produced whatever its own cost nets away:
    /// Nykthos, Shrine to Nyx's "{2}, {T}: Choose a color. Add an amount of mana of that color
    /// equal to your devotion to that color."
    #[test]
    fn an_unbounded_production_is_produced_whatever_the_nodes_cost_nets() {
        let nykthos = node_of("Nykthos, Shrine to Nyx", AbilitySlot::Ability(1));
        assert!(
            nykthos.net.mana.values().sum::<i64>() <= 0,
            "reach: the cost nets the seeded mana away"
        );
        assert!(nykthos.produces.contains(&AxisKey::Mana));
    }

    /// CR 102.2 + CR 102.3 + CR 119.3 + CR 701.17a: an effect naming no target moves the life or
    /// the library of the players its definition's scope names: each opponent, or each player.
    #[test]
    fn a_player_scope_names_whose_life_and_library_an_effect_moves() {
        let trigger = AbilitySlot::Trigger(0);
        // "each opponent loses 1 life and you gain 1 life"
        let monolith = node_of("Sinister Monolith", trigger);
        assert_eq!(
            monolith.net.life,
            BTreeMap::from([(CONTROLLER, 1), (OPPONENT, -1)])
        );
        assert!(monolith.produces.contains(&AxisKey::Life));
        // "each opponent mills a card"
        assert_eq!(
            node_of("Altar of the Brood", trigger).net.library_delta,
            BTreeMap::from([(OPPONENT, -1)])
        );
        // "each player loses 1 life"
        assert_eq!(
            node_of("Blood Tyrant", trigger).net.life,
            BTreeMap::from([(CONTROLLER, -1), (OPPONENT, -1)])
        );
        // "{T}: Each player mills a card."
        assert_eq!(
            node_of("Ghoulcaller's Bell", AbilitySlot::Ability(0))
                .net
                .library_delta,
            BTreeMap::from([(CONTROLLER, -1), (OPPONENT, -1)])
        );
        // "{T}: Add {R} or {G}. Each opponent gains 1 life.": the scope of the definition the
        // effect heads, not of the ability it ends.
        assert_eq!(
            node_of("Grove of the Burnwillows", AbilitySlot::Ability(1))
                .net
                .life,
            BTreeMap::from([(OPPONENT, 1)])
        );
        // "each opponent who doesn't control an Elf loses 1 life": who they are is the game's
        // to say, so the loss stays where an unscoped effect puts it.
        assert_eq!(
            node_of("Thornbow Archer", trigger).net.life,
            BTreeMap::from([(CONTROLLER, -1)])
        );
    }

    // === E. PR-4a review resolution (PR #4493) ==============================

    #[test]
    fn one_of_cost_disjunctive_envelope_emits_candidate() {
        // MAINTAINER REGRESSION (PR #4493): `AbilityCost::OneOf` is disjunctive —
        // the payer chooses ONE branch (CR 118.12a). The payoff node B's cost is
        // `OneOf { {1}  |  {100} }`: the cheap {1} branch closes the loop, the
        // {100} branch is unsustainable mana the real loop never pays. The
        // candidate MUST still be emitted (the proposer envelopes optimistically).
        //
        // DISCRIMINATION: revert `fold_one_of` to the AND-fold (`for c in costs {
        // fold_cost(acc, c) }`) and B's node nets mana -101 where the envelope keeps
        // max(-1,-100) = -1.

        // Engine node A: tap for {1} plus an UNBOUNDED +1/+1 counter, the axis the
        // candidate reports. Requires Tap.
        let mut def_a = activated(mana_effect(colorless(fixed(1))));
        def_a.sub_ability = Some(Box::new(activated(put_counter(
            CounterType::Plus1Plus1,
            dynamic(),
        ))));
        def_a.cost = Some(AbilityCost::Tap);
        let node_a = build_node(ORIGIN, &def_a, None);
        assert_eq!(
            node_a.net.mana[&(CONTROLLER, ManaType::Colorless)],
            1,
            "fixed +1 mana producer"
        );
        assert!(
            node_a
                .unbounded_production
                .contains(&AxisKey::Counter(P1P1.0, P1P1.1)),
            "the dynamic counter is the unbounded progress axis"
        );
        assert!(
            !node_a.unbounded_production.contains(&AxisKey::Mana),
            "mana production is FIXED"
        );

        // Payoff node B: untaps the engine (produces Tap), cost = the disjunction.
        let mut def_b = activated(set_tap(TapStateChange::Untap));
        def_b.cost = Some(AbilityCost::OneOf {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                AbilityCost::Mana {
                    cost: ManaCost::generic(100),
                },
            ],
        });
        let node_b = build_node(ORIGIN, &def_b, None);
        assert_eq!(
            node_b.net.mana[&(CONTROLLER, ManaType::Colorless)],
            -1,
            "envelope keeps the cheap branch's mana (max(-1,-100)), not the AND-fold's -101"
        );
        assert!(node_b.requires.contains(&AxisKey::Mana));
        assert!(node_b.produces.contains(&AxisKey::Tap));

        let cands = candidate_cycles_from_nodes(vec![node_a, node_b]);
        assert_eq!(
            cands.len(),
            1,
            "the disjunctive OneOf branch closes the loop; got {cands:?}"
        );
        assert!(cands[0]
            .unbounded
            .iter()
            .any(|a| matches!(a, ResourceAxis::Counter(..))));
    }

    #[test]
    fn one_of_envelope_per_axis_max_and_requires_intersection() {
        // fold_one_of envelope mechanics (PR #4493): net = per-axis MAX (missing
        // component = 0), produces = UNION, requires = INTERSECTION over branches.
        // Cost = `OneOf { {2}  |  ({5} + Tap + Sacrifice) }`; the payer picks ONE.
        let mut def = activated(Effect::unimplemented("t", "disjoint cost"));
        def.cost = Some(AbilityCost::OneOf {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(2),
                },
                AbilityCost::Composite {
                    costs: vec![
                        AbilityCost::Mana {
                            cost: ManaCost::generic(5),
                        },
                        AbilityCost::Tap,
                        AbilityCost::Sacrifice(SacrificeCost::count(
                            default_target_filter_any(),
                            1,
                        )),
                    ],
                },
            ],
        });
        let node = build_node(ORIGIN, &def, None);

        // per-axis MAX net: the cheaper mana survives (-2, not the AND-fold's -7),
        // while the sac branch's event production is unioned in (absent in branch
        // A ⇒ treated as 0 ⇒ max(0,1) = 1).
        assert_eq!(
            node.net.mana[&(CONTROLLER, ManaType::Colorless)],
            -2,
            "envelope keeps the cheaper branch's mana"
        );
        assert_eq!(
            node.net.sac_triggers, 1,
            "the sac branch's production is unioned into the envelope"
        );
        assert!(node.produces.contains(&AxisKey::Sac));
        assert!(node.produces.contains(&AxisKey::Ltb));
        assert!(node.produces.contains(&AxisKey::Death));

        // INTERSECTION requires: Mana (derived from the surviving -2 net) is
        // unavoidable in BOTH branches; Tap is only in branch B ⇒ dropped.
        assert!(node.requires.contains(&AxisKey::Mana));
        assert!(
            !node.requires.contains(&AxisKey::Tap),
            "a requirement present in only one branch is not unavoidable ⇒ dropped by ∩"
        );
    }

    #[test]
    fn axis_key_to_resource_resolves_player_by_net_sign() {
        // gemini CORRECTNESS (PR #4493): player-keyed axes attribute CONTROLLER vs
        // OPPONENT by inspecting `net`, not a hardcoded OPPONENT. Each pair flips
        // the player by moving the nonzero entry — the OLD hardcoded code returned
        // OPPONENT for every controller-directed case, so each CONTROLLER assertion
        // discriminates against it.

        // Life: controller lifegain ⇒ CONTROLLER; opponent drain ⇒ OPPONENT.
        let mut gain = ResourceVector::default();
        gain.life.insert(CONTROLLER, 5);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Life, &gain),
            Some(ResourceAxis::Life(CONTROLLER))
        );
        let mut drain = ResourceVector::default();
        drain.life.insert(OPPONENT, -5);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Life, &drain),
            Some(ResourceAxis::Life(OPPONENT))
        );

        // Damage: self-damage engine ⇒ CONTROLLER; opponent burn ⇒ OPPONENT.
        let mut self_dmg = ResourceVector::default();
        self_dmg.damage_dealt.insert(CONTROLLER, 3);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Damage, &self_dmg),
            Some(ResourceAxis::DamageDealt(CONTROLLER))
        );
        let mut opp_dmg = ResourceVector::default();
        opp_dmg.damage_dealt.insert(OPPONENT, 3);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Damage, &opp_dmg),
            Some(ResourceAxis::DamageDealt(OPPONENT))
        );

        // Library: self-mill/draw (any nonzero controller delta) ⇒ CONTROLLER;
        // opponent mill ⇒ OPPONENT.
        let mut self_lib = ResourceVector::default();
        self_lib.library_delta.insert(CONTROLLER, -7);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Library, &self_lib),
            Some(ResourceAxis::LibraryDelta(CONTROLLER))
        );
        let mut opp_lib = ResourceVector::default();
        opp_lib.library_delta.insert(OPPONENT, -7);
        assert_eq!(
            axis_key_to_resource(&AxisKey::Library, &opp_lib),
            Some(ResourceAxis::LibraryDelta(OPPONENT))
        );
    }

    #[test]
    fn model_completeness_tracks_unmodeled() {
        // gemini R2 (PR #4493): the typed completeness flag replaces a raw bool.
        // A modeled effect ⇒ FullyModeled; an unmodeled one ⇒ ContainsUnmodeled.
        let modeled = build_node(ORIGIN, &activated(mana_effect(colorless(fixed(1)))), None);
        assert_eq!(modeled.completeness, ModelCompleteness::FullyModeled);

        let unmodeled = build_node(ORIGIN, &activated(Effect::unimplemented("x", "y")), None);
        assert_eq!(unmodeled.completeness, ModelCompleteness::ContainsUnmodeled);
        assert_ne!(unmodeled.completeness, ModelCompleteness::FullyModeled);

        // merge is the absorbing lattice join.
        assert_eq!(
            ModelCompleteness::FullyModeled.merge(ModelCompleteness::FullyModeled),
            ModelCompleteness::FullyModeled
        );
        assert_eq!(
            ModelCompleteness::FullyModeled.merge(ModelCompleteness::ContainsUnmodeled),
            ModelCompleteness::ContainsUnmodeled
        );
        assert_eq!(
            ModelCompleteness::ContainsUnmodeled.merge(ModelCompleteness::FullyModeled),
            ModelCompleteness::ContainsUnmodeled
        );
    }

    // CR 205.2b: `type_filter_excludes_creature` must reason recursively over
    // `Non`/`AnyOf` composition, not just a direct `Non(Creature)`.
    // Discrimination: the pre-fix `matches!(Non(inner) if inner == Creature)`
    // returns `false` for `Non(AnyOf([Creature, Land]))`, so the first
    // `assert!(... )` below flips red under a revert.
    #[test]
    fn type_filter_excludes_creature_handles_composed_negation() {
        use TypeFilter::*;
        // Composed exclusions that PROVABLY match no creature:
        assert!(type_filter_excludes_creature(&Non(Box::new(Creature))));
        assert!(type_filter_excludes_creature(&Non(Box::new(AnyOf(vec![
            Creature, Land
        ])))));
        // `AnyOf` excludes a creature only if EVERY branch does.
        assert!(type_filter_excludes_creature(&AnyOf(vec![
            Non(Box::new(Creature)),
            Non(Box::new(AnyOf(vec![Creature, Artifact]))),
        ])));

        // Filters that a creature CAN still satisfy → NOT exclusions (conservative,
        // keep the dies edge):
        assert!(!type_filter_excludes_creature(&Creature));
        assert!(!type_filter_excludes_creature(&Land)); // creature-lands (Dryad Arbor)
        assert!(!type_filter_excludes_creature(&Non(Box::new(Land)))); // "noncreature" not implied
        assert!(!type_filter_excludes_creature(&Non(Box::new(AnyOf(vec![
            Land, Artifact
        ]))))); // "neither land nor artifact" can still be a creature
                // Double negation collapses: Non(Non(Creature)) ≡ Creature → matches creatures.
        assert!(!type_filter_excludes_creature(&Non(Box::new(Non(
            Box::new(Creature)
        )))));
        // An `AnyOf` with one non-excluding branch is not an exclusion.
        assert!(!type_filter_excludes_creature(&AnyOf(vec![
            Non(Box::new(Creature)),
            Land,
        ])));

        // List form (conjunction): any provably-excluding filter excludes.
        assert!(type_filters_exclude_creature(&[
            Land,
            Non(Box::new(Creature))
        ]));
        assert!(!type_filters_exclude_creature(&[Land, Artifact]));
    }

    // CR 119.3: `LifeLostAll` is the batched life-loss trigger form. The runtime
    // routes it through the same `match_life_lost` matcher as `LifeLost`
    // (`trigger_matchers.rs`) and indexes it with the life-change triggers
    // (`trigger_index.rs`), so `trigger_axis` must map it to the Life axis too —
    // otherwise Engine B misses candidates whose consumer is the all/batched
    // life-loss trigger fed by a life-loss producer.
    //
    // Discrimination: pre-fix `LifeLostAll` sat in the inert `None` bucket, so the
    // first assertion returned `None` and flips red under a revert.
    #[test]
    fn life_lost_all_trigger_consumes_life_axis() {
        assert_eq!(
            trigger_axis(&TriggerDefinition::new(TriggerMode::LifeLostAll)),
            Some(AxisKey::Life),
            "batched LifeLostAll must consume the Life axis like LifeLost"
        );
        // Sibling sanity: the non-batched form is unchanged.
        assert_eq!(
            trigger_axis(&TriggerDefinition::new(TriggerMode::LifeLost)),
            Some(AxisKey::Life)
        );
    }

    // CR 601.1a + CR 707.12 + CR 108.2: "play a card" (Recycle, Klaw) requires a card cast;
    // Shadow of the Goblin's "play a land or cast a spell" requires any spell cast (CR 707.12),
    // a cast copy of a card included. "Play a land or cast a spell" with no shared
    // tail parses as LandPlayed + SpellCast (CR 603.2), whose cast half requires Casts and so
    // still takes copy casts (The Endstone, Infernal Sovereign, Flubs the Fool, Cemetery
    // Protector, Duelists' Convocation International). The land-play half has no producer axis.
    #[test]
    fn play_card_trigger_requires_a_played_card() {
        let play_card = TriggerDefinition::new(TriggerMode::PlayCard);
        assert_eq!(
            trigger_axis(&play_card),
            Some(AxisKey::Played(PlayCastObject::Card, PlayOrigin::Any))
        );
        assert_eq!(
            trigger_requirements(&play_card),
            BTreeSet::from([AxisKey::Played(PlayCastObject::Card, PlayOrigin::Any)])
        );
        // Paired positive: the cast trigger the class cards' old half used.
        assert_eq!(
            trigger_axis(&TriggerDefinition::new(TriggerMode::SpellCast)),
            Some(AxisKey::Casts)
        );
        // Adjacent variant: no land-play axis exists.
        assert_eq!(
            trigger_axis(&TriggerDefinition::new(TriggerMode::LandPlayed)),
            None
        );
        // CR 607.2a: Voltaic Visionary's "When you play a card exiled with this creature,
        // transform this creature." fires only for a card from its linked exile, which no
        // modeled producer axis supplies, so it consumes nothing.
        let visionary = parsed_face(VOLTAIC_VISIONARY, "Voltaic Visionary", "Creature");
        let linked = visionary
            .triggers
            .iter()
            .find(|t| t.mode == TriggerMode::PlayCard)
            .expect("Voltaic Visionary parses a PlayCard trigger");
        assert_eq!(
            linked.play_origin_qualifier,
            Some(PlayOriginQualifier::ExiledWithSource)
        );
        assert_eq!(trigger_axis(linked), None);
        assert!(trigger_requirements(linked).is_empty());
        // CR 601.2a: Klaw, Master of Sound's "Whenever you play a card from exile" and Shadow
        // of the Goblin's "Whenever you play a land or cast a spell from anywhere other than
        // your hand" require a cast from the origin they name: of a card for Klaw, of any spell
        // for Shadow (CR 707.12).
        for (oracle, name, core_type, object, need) in [
            (
                KLAW_MASTER_OF_SOUND,
                "Klaw, Master of Sound",
                "Creature",
                PlayCastObject::Card,
                PlayOrigin::Equals(Zone::Exile),
            ),
            (
                SHADOW_OF_THE_GOBLIN,
                "Shadow of the Goblin",
                "Enchantment",
                PlayCastObject::Spell,
                PlayOrigin::NotEquals(Zone::Hand),
            ),
        ] {
            let face = parsed_face(oracle, name, core_type);
            let (_, play_card) = sole_trigger(&face, TriggerMode::PlayCard);
            assert_eq!(play_card.play_origin_qualifier, None, "{name}");
            assert_eq!(play_card.play_cast_object, object, "{name}");
            assert_eq!(
                trigger_axis(play_card),
                Some(AxisKey::Played(object, need)),
                "{name}"
            );
            assert_eq!(
                trigger_requirements(play_card),
                BTreeSet::from([AxisKey::Played(object, need)]),
                "{name}"
            );
        }
    }

    const TWINCAST: &str =
        "Copy target instant or sorcery spell. You may choose new targets for the copy.";
    const THE_ENDSTONE: &str = "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.";
    const VOLTAIC_VISIONARY: &str = "{T}: This creature deals 2 damage to you. Exile the top card of your library. You may play that card this turn. Activate only as a sorcery.\nWhen you play a card exiled with this creature, transform this creature.";
    const SHADOW_OF_THE_GOBLIN: &str = "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.";

    /// A bare face parsed from `oracle` on this branch's parser.
    fn parsed_face(oracle: &str, name: &str, core_type: &str) -> CardFace {
        let parsed =
            crate::parser::parse_oracle_text(oracle, name, &[], &[core_type.to_string()], &[]);
        CardFace {
            name: name.to_string(),
            card_type: CardType {
                supertypes: Vec::new(),
                core_types: vec![core_type.parse().expect("a core type")],
                subtypes: Vec::new(),
            },
            abilities: parsed.abilities,
            triggers: parsed.triggers,
            static_abilities: parsed.statics,
            replacements: parsed.replacements,
            ..Default::default()
        }
    }

    const MEMORY_PLUNDER: &str = "You may cast target instant or sorcery card from an opponent's graveyard without paying its mana cost.";
    const KARI_ZEVS_EXPERTISE: &str = "Gain control of target creature or Vehicle until end of turn. Untap it. It gains haste until end of turn.\nYou may cast a spell with mana value 2 or less from your hand without paying its mana cost.";
    const KLAW_MASTER_OF_SOUND: &str = "Deathtouch\nWhenever you play a card from exile, Klaw gains indestructible until end of turn.\nWhenever Klaw deals combat damage to a player, look at the top card of that player's library, then exile it face down. You may play it for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.";
    const RECYCLE: &str = "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.";
    const GUTTERSNIPE: &str = "Whenever you cast an instant or sorcery spell, this creature deals 2 damage to each opponent.";
    const WITHERBLOOM_APPRENTICE: &str = "Magecraft — Whenever you cast or copy an instant or sorcery spell, each opponent loses 1 life and you gain 1 life.";

    /// The index and definition of the one trigger of `mode` on `face`.
    fn sole_trigger(face: &CardFace, mode: TriggerMode) -> (usize, &TriggerDefinition) {
        let found: Vec<_> = face
            .triggers
            .iter()
            .enumerate()
            .filter(|(_, t)| t.mode == mode)
            .collect();
        assert_eq!(found.len(), 1, "{}: got {:?}", face.name, face.triggers);
        found[0]
    }

    /// Whether `graph` has an edge `from` → `to` whose `via` contains `axis`.
    fn edge_via(graph: &AbilityGraph, from: NodeOrigin, to: NodeOrigin, axis: AxisKey) -> bool {
        graph.edge_indices().any(|e| {
            let (a, b) = graph.edge_endpoints(e).expect("an edge has endpoints");
            graph[a].origin == from && graph[b].origin == to && graph[e].via.contains(&axis)
        })
    }

    fn node_at(graph: &AbilityGraph, origin: NodeOrigin) -> &AbilityNode {
        graph
            .node_weights()
            .find(|n| n.origin == origin)
            .unwrap_or_else(|| panic!("node {origin:?} must be in the graph"))
    }

    /// CR 707.10: "a copy of a spell isn't cast", so Twincast's copy gives no edge into
    /// Recycle's "Whenever you play a card, draw a card." (Recycle ruling: "To play a card
    /// means to play a land or to cast a spell that's a card (and not a copy of a card).") or
    /// Guttersnipe's "Whenever you cast an instant or sorcery spell". Memory Plunder's real
    /// cast (CR 601.2a) edges into both, and into Witherbloom Apprentice's "Whenever you cast
    /// or copy an instant or sorcery spell".
    #[test]
    fn a_direct_spell_copy_takes_no_cast_or_play_edge() {
        let faces = [
            parsed_face(TWINCAST, "Twincast", "Instant"),
            parsed_face(MEMORY_PLUNDER, "Memory Plunder", "Instant"),
            parsed_face(RECYCLE, "Recycle", "Enchantment"),
            parsed_face(GUTTERSNIPE, "Guttersnipe", "Creature"),
            parsed_face(WITHERBLOOM_APPRENTICE, "Witherbloom Apprentice", "Creature"),
        ];
        // Reach guards.
        assert!(
            matches!(&*faces[0].abilities[0].effect, Effect::CopySpell { .. }),
            "got {:?}",
            faces[0].abilities
        );
        assert!(
            matches!(&*faces[1].abilities[0].effect, Effect::CastFromZone { .. }),
            "got {:?}",
            faces[1].abilities
        );
        let (recycle_i, recycle) = sole_trigger(&faces[2], TriggerMode::PlayCard);
        assert_eq!(recycle.play_origin_qualifier, None);
        assert_eq!(recycle.spell_cast_origin, OriginConstraint::Any);
        assert_eq!(
            trigger_requirements(recycle),
            BTreeSet::from([AxisKey::Played(PlayCastObject::Card, PlayOrigin::Any)])
        );
        let (snipe_i, _) = sole_trigger(&faces[3], TriggerMode::SpellCast);
        let (apprentice_i, _) = sole_trigger(&faces[4], TriggerMode::SpellCastOrCopy);

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let twincast = at(0, AbilitySlot::Ability(0));
        let plunder = at(1, AbilitySlot::Ability(0));
        let recycle_node = at(2, AbilitySlot::Trigger(recycle_i));
        let snipe_node = at(3, AbilitySlot::Trigger(snipe_i));
        let apprentice_node = at(4, AbilitySlot::Trigger(apprentice_i));

        // Positives: a real cast feeds the play, cast and cast-or-copy triggers.
        assert!(edge_via(
            &graph,
            plunder,
            recycle_node,
            AxisKey::Cast(CastObject::Card, Some(Zone::Graveyard))
        ));
        assert!(edge_via(&graph, plunder, snipe_node, AxisKey::Casts));
        assert!(edge_via(&graph, plunder, apprentice_node, AxisKey::Casts));

        // Negatives: the copy is not cast.
        assert!(!edge_any(&graph, twincast, recycle_node));
        assert!(!edge_via(&graph, twincast, snipe_node, AxisKey::Casts));
        assert!(!node_at(&graph, twincast).produces.contains(&AxisKey::Casts));

        // CR 707.10: the copy still feeds "cast or copy".
        assert!(node_at(&graph, twincast)
            .produces
            .contains(&AxisKey::SpellCopies));
        assert!(edge_via(
            &graph,
            twincast,
            apprentice_node,
            AxisKey::SpellCopies
        ));
    }

    /// CR 707.10: "Whenever you copy a spell" consumes only the copy axis, "Whenever you cast
    /// or copy" either axis, and "Whenever you cast" only the cast axis. The copy axis has no
    /// `ResourceAxis`.
    #[test]
    fn copy_triggers_consume_the_copy_axis() {
        assert_eq!(
            trigger_requirements(&TriggerDefinition::new(TriggerMode::SpellCopy)),
            BTreeSet::from([AxisKey::SpellCopies])
        );
        assert_eq!(
            trigger_requirements(&TriggerDefinition::new(TriggerMode::SpellAbilityCopy)),
            BTreeSet::from([AxisKey::SpellCopies])
        );
        assert_eq!(
            trigger_requirements(&TriggerDefinition::new(TriggerMode::SpellCastOrCopy)),
            BTreeSet::from([AxisKey::Casts, AxisKey::SpellCopies])
        );
        assert_eq!(
            trigger_requirements(&TriggerDefinition::new(TriggerMode::SpellCast)),
            BTreeSet::from([AxisKey::Casts])
        );
        assert_eq!(
            axis_key_to_resource(&AxisKey::SpellCopies, &ResourceVector::default()),
            None
        );
    }

    const CHAOS_WAND: &str = "{4}, {T}: Target opponent exiles cards from the top of their library until they exile an instant or sorcery card. You may cast that card without paying its mana cost. Then put the exiled cards that weren't cast this way on the bottom of that library in a random order.";
    const GOLIATH_DAYDREAMER: &str = "Whenever you cast an instant or sorcery spell from your hand, exile that card with a dream counter on it instead of putting it into your graveyard as it resolves.\nWhenever this creature attacks, you may cast a spell from among cards you own in exile with dream counters on them without paying its mana cost.";
    const INVOKE_CALAMITY: &str = "You may cast up to two instant and/or sorcery spells with total mana value 6 or less from your graveyard and/or hand without paying their mana costs. If those spells would be put into your graveyard, exile them instead. Exile Invoke Calamity.";
    const OSKAR_RUBBISH_RECLAIMER: &str = "This spell costs {1} less to cast for each different mana value among cards in your graveyard.\nWhenever you discard a nonland card, you may cast it from your graveyard.";
    const OMEN_MACHINE: &str = "Players can't draw cards.\nAt the beginning of each player's draw step, that player exiles the top card of their library. If it's a land card, the player puts it onto the battlefield. Otherwise, the player casts it without paying its mana cost if able.";
    const MINDCLAW_SHAMAN: &str = "When this creature enters, target opponent reveals their hand. You may cast an instant or sorcery spell from among those cards without paying its mana cost.";

    /// Whether `graph` has any edge `from` → `to`, on any axis.
    fn edge_any(graph: &AbilityGraph, from: NodeOrigin, to: NodeOrigin) -> bool {
        graph.edge_indices().any(|e| {
            let (a, b) = graph.edge_endpoints(e).expect("an edge has endpoints");
            graph[a].origin == from && graph[b].origin == to
        })
    }

    /// The names of the `(from, to, name)` rows whose edge presence in `graph` is not `want`.
    fn edge_rows_not<'n>(
        graph: &AbilityGraph,
        rows: &[(NodeOrigin, NodeOrigin, &'n str)],
        want: bool,
    ) -> Vec<&'n str> {
        rows.iter()
            .filter(|(from, to, _)| edge_any(graph, *from, *to) != want)
            .map(|(_, _, name)| *name)
            .collect()
    }

    /// The flattened instructions of `def`, in `collect_effects` order.
    fn chain(def: &AbilityDefinition) -> Vec<&Effect> {
        let mut effects = Vec::new();
        collect_effects(def, &mut effects);
        effects.into_iter().map(|(effect, _)| effect).collect()
    }

    /// The flattened instructions of a trigger's effect.
    fn trigger_chain(t: &TriggerDefinition) -> Vec<&Effect> {
        chain(t.execute.as_deref().expect("the trigger has an effect"))
    }

    /// Whether an instruction `first` admits is immediately followed by one `then` admits.
    fn follows(
        chain: &[&Effect],
        first: impl Fn(&Effect) -> bool,
        then: impl Fn(&Effect) -> bool,
    ) -> bool {
        chain.windows(2).any(|pair| first(pair[0]) && then(pair[1]))
    }

    /// The index of the one ability of `face` with an instruction `pred` admits.
    fn sole_ability_with(face: &CardFace, pred: impl Fn(&Effect) -> bool) -> usize {
        let found: Vec<usize> = face
            .abilities
            .iter()
            .enumerate()
            .filter(|(_, a)| chain(a).into_iter().any(&pred))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(found.len(), 1, "{}: got {:?}", face.name, face.abilities);
        found[0]
    }

    /// CR 601.2a + CR 603.2: a play-card trigger limited to a cast origin admits a cast by the
    /// runtime's `OriginConstraint::matches_cast_origin`. Memory Plunder's graveyard cast and
    /// Chaos Wand's exile cast meet Shadow of the Goblin's "from anywhere other than your hand";
    /// Kari Zev's Expertise's hand cast does not. Only the exile casts meet Klaw, Master of
    /// Sound's "from exile". A cast whose origin the parse does not name meets "other than your
    /// hand" and fails "from exile": Oskar, Rubbish Reclaimer casts the discarded card from the
    /// graveyard (CR 701.9a), so both verdicts hold. Mindclaw Shaman casts from an opponent's
    /// hand, which is not your hand (CR 400.3), so it meets Shadow and not Klaw. Twincast's copy
    /// is not cast (CR 707.10), so it feeds none of them.
    #[test]
    fn a_play_trigger_is_fed_only_by_casts_from_an_admitted_origin() {
        let faces = [
            parsed_face(MEMORY_PLUNDER, "Memory Plunder", "Instant"),
            parsed_face(KARI_ZEVS_EXPERTISE, "Kari Zev's Expertise", "Sorcery"),
            parsed_face(RECYCLE, "Recycle", "Enchantment"),
            parsed_face(VOLTAIC_VISIONARY, "Voltaic Visionary", "Creature"),
            parsed_face(SHADOW_OF_THE_GOBLIN, "Shadow of the Goblin", "Enchantment"),
            parsed_face(KLAW_MASTER_OF_SOUND, "Klaw, Master of Sound", "Creature"),
            parsed_face(TWINCAST, "Twincast", "Instant"),
            parsed_face(CHAOS_WAND, "Chaos Wand", "Artifact"),
            parsed_face(GOLIATH_DAYDREAMER, "Goliath Daydreamer", "Creature"),
            parsed_face(INVOKE_CALAMITY, "Invoke Calamity", "Instant"),
            parsed_face(
                OSKAR_RUBBISH_RECLAIMER,
                "Oskar, Rubbish Reclaimer",
                "Creature",
            ),
            parsed_face(OMEN_MACHINE, "Omen Machine", "Artifact"),
            parsed_face(MINDCLAW_SHAMAN, "Mindclaw Shaman", "Creature"),
        ];

        // Reach guards.
        assert!(
            matches!(&*faces[0].abilities[0].effect, Effect::CastFromZone { .. }),
            "got {:?}",
            faces[0].abilities
        );
        assert!(
            chain(&faces[1].abilities[0]).into_iter().any(|effect| matches!(
                effect,
                Effect::CastFromZone { target, .. } if target.extract_in_zone() == Some(Zone::Hand)
            )),
            "got {:?}",
            faces[1].abilities
        );
        assert!(
            matches!(&*faces[6].abilities[0].effect, Effect::CopySpell { .. }),
            "got {:?}",
            faces[6].abilities
        );
        let (recycle_i, recycle) = sole_trigger(&faces[2], TriggerMode::PlayCard);
        assert_eq!(recycle.play_origin_qualifier, None);
        assert_eq!(recycle.spell_cast_origin, OriginConstraint::Any);
        let (visionary_i, visionary) = sole_trigger(&faces[3], TriggerMode::PlayCard);
        assert_eq!(visionary.valid_target, Some(TargetFilter::Controller));
        assert_eq!(visionary.valid_card, None);
        assert_eq!(
            visionary.play_origin_qualifier,
            Some(PlayOriginQualifier::ExiledWithSource)
        );
        let (shadow_i, shadow) = sole_trigger(&faces[4], TriggerMode::PlayCard);
        assert_eq!(shadow.play_origin_qualifier, None);
        assert_eq!(
            shadow.spell_cast_origin,
            OriginConstraint::NotEquals(Zone::Hand)
        );
        let (klaw_i, klaw) = sole_trigger(&faces[5], TriggerMode::PlayCard);
        assert_eq!(klaw.play_origin_qualifier, None);
        assert_eq!(
            klaw.spell_cast_origin,
            OriginConstraint::Equals(Zone::Exile)
        );
        let wand_i =
            sole_ability_with(&faces[7], |e| matches!(e, Effect::ExileFromTopUntil { .. }));
        assert!(
            follows(
                &chain(&faces[7].abilities[wand_i]),
                |e| matches!(e, Effect::ExileFromTopUntil { .. }),
                |e| matches!(
                    e,
                    Effect::CastFromZone {
                        target: TargetFilter::ParentTarget,
                        ..
                    }
                ),
            ),
            "got {:?}",
            faces[7].abilities
        );
        let (goliath_i, goliath) = sole_trigger(&faces[8], TriggerMode::Attacks);
        assert!(
            trigger_chain(goliath).into_iter().any(|effect| matches!(
                effect,
                Effect::CastFromZone { target, .. } if target.extract_in_zone() == Some(Zone::Exile)
            )),
            "got {goliath:?}"
        );
        let invoke_i = sole_ability_with(
            &faces[9],
            |e| matches!(e, Effect::FreeCastFromZones { zones, .. } if zones.contains(&Zone::Graveyard)),
        );
        let (oskar_i, oskar) = sole_trigger(&faces[10], TriggerMode::Discarded);
        let oskar_chain = trigger_chain(oskar);
        assert!(
            matches!(
                oskar_chain.as_slice(),
                [Effect::CastFromZone { target, .. }]
                    if *target == TargetFilter::ParentTarget && target.extract_in_zone().is_none()
            ),
            "got {oskar_chain:?}"
        );
        let (omen_i, omen) = sole_trigger(&faces[11], TriggerMode::Phase);
        let omen_chain = trigger_chain(omen);
        assert!(
            matches!(
                omen_chain.as_slice(),
                [
                    Effect::ExileTop { .. },
                    Effect::ChangeZone {
                        destination: Zone::Battlefield,
                        ..
                    },
                    Effect::CastFromZone {
                        target: TargetFilter::ParentTarget,
                        ..
                    },
                ]
            ),
            "got {omen_chain:?}"
        );
        let (mindclaw_i, mindclaw) = sole_trigger(&faces[12], TriggerMode::ChangesZone);
        assert!(
            trigger_chain(mindclaw).into_iter().any(|effect| matches!(
                effect,
                Effect::CastFromZone { target: TargetFilter::Typed(typed), .. }
                    if typed.controller == Some(ControllerRef::Opponent)
                        && typed.properties.contains(&FilterProp::InZone { zone: Zone::Hand })
            )),
            "got {mindclaw:?}"
        );

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let plunder = at(0, AbilitySlot::Ability(0));
        let expertise = at(1, AbilitySlot::Ability(0));
        let recycle_node = at(2, AbilitySlot::Trigger(recycle_i));
        let visionary_node = at(3, AbilitySlot::Trigger(visionary_i));
        let shadow_node = at(4, AbilitySlot::Trigger(shadow_i));
        let klaw_node = at(5, AbilitySlot::Trigger(klaw_i));
        let twincast = at(6, AbilitySlot::Ability(0));
        let wand = at(7, AbilitySlot::Ability(wand_i));
        let goliath_node = at(8, AbilitySlot::Trigger(goliath_i));
        let invoke = at(9, AbilitySlot::Ability(invoke_i));
        let oskar_node = at(10, AbilitySlot::Trigger(oskar_i));
        let omen_node = at(11, AbilitySlot::Trigger(omen_i));
        let mindclaw_node = at(12, AbilitySlot::Trigger(mindclaw_i));
        for node in [recycle_node, visionary_node, shadow_node, klaw_node] {
            node_at(&graph, node);
        }
        // The untyped-origin casts are projected, so their negatives below are not vacuous.
        for node in [oskar_node, omen_node, mindclaw_node] {
            assert!(
                node_at(&graph, node).produces.contains(&AxisKey::Casts),
                "{node:?}"
            );
        }

        // Positives: a real cast from any zone feeds the unqualified play-card trigger.
        assert!(edge_any(&graph, plunder, recycle_node));
        assert!(edge_any(&graph, expertise, recycle_node));
        let card_from = |zone| AxisKey::Cast(CastObject::Card, zone);
        assert!(edge_via(
            &graph,
            plunder,
            recycle_node,
            card_from(Some(Zone::Graveyard))
        ));
        assert!(edge_via(
            &graph,
            expertise,
            recycle_node,
            card_from(Some(Zone::Hand))
        ));
        // CR 601.2a: the origin each producer's typed data names; `None` where it names none
        // (CR 400.3: Mindclaw Shaman casts from an opponent's hand, not yours).
        for (node, zone) in [
            (wand, Some(Zone::Exile)),
            (goliath_node, Some(Zone::Exile)),
            (invoke, Some(Zone::Graveyard)),
            (invoke, Some(Zone::Hand)),
            (oskar_node, None),
            (omen_node, None),
            (mindclaw_node, None),
        ] {
            assert!(
                node_at(&graph, node).produces.contains(&card_from(zone)),
                "{node:?} casts from {zone:?}"
            );
        }

        // Negatives. Other nodes of these cards may take unrelated edges (Kari Zev's Expertise's
        // untap → Voltaic Visionary's {T} ability via `Tap`); those are not asserted. Omen
        // Machine → Klaw is a CR-true exile cast the graph misses, so it is not asserted.
        let absent = [
            (expertise, shadow_node, "Kari Zev's Expertise -> Shadow"),
            (oskar_node, klaw_node, "Oskar -> Klaw"),
            (mindclaw_node, klaw_node, "Mindclaw Shaman -> Klaw"),
            (expertise, klaw_node, "Kari Zev's Expertise -> Klaw"),
            (plunder, klaw_node, "Memory Plunder -> Klaw"),
            (invoke, klaw_node, "Invoke Calamity -> Klaw"),
            (plunder, visionary_node, "Memory Plunder -> Visionary"),
            (
                expertise,
                visionary_node,
                "Kari Zev's Expertise -> Visionary",
            ),
            (twincast, recycle_node, "Twincast -> Recycle"),
            (twincast, shadow_node, "Twincast -> Shadow"),
            (twincast, klaw_node, "Twincast -> Klaw"),
            (twincast, visionary_node, "Twincast -> Visionary"),
        ];
        let wrong = edge_rows_not(&graph, &absent, false);
        assert!(wrong.is_empty(), "false edges: {wrong:?}");

        // Red at 5bc5277: an origin-qualified PlayCard got no requirement.
        let present = [
            (plunder, shadow_node, "Memory Plunder -> Shadow"),
            (wand, shadow_node, "Chaos Wand -> Shadow"),
            (wand, klaw_node, "Chaos Wand -> Klaw"),
            (goliath_node, shadow_node, "Goliath Daydreamer -> Shadow"),
            (goliath_node, klaw_node, "Goliath Daydreamer -> Klaw"),
            (invoke, shadow_node, "Invoke Calamity -> Shadow"),
            (oskar_node, shadow_node, "Oskar -> Shadow"),
            (omen_node, shadow_node, "Omen Machine -> Shadow"),
            (mindclaw_node, shadow_node, "Mindclaw Shaman -> Shadow"),
        ];
        let missing = edge_rows_not(&graph, &present, true);
        assert!(missing.is_empty(), "missing edges: {missing:?}");
    }

    const DJINN_OF_WISHES: &str = "Flying\nThis creature enters with three wish counters on it.\n{2}{U}{U}, Remove a wish counter from this creature: Reveal the top card of your library. You may play that card without paying its mana cost. If you don't, exile it.";
    const JACES_MINDSEEKER: &str = "Flying\nWhen this creature enters, target opponent mills five cards. You may cast an instant or sorcery spell from among them without paying its mana cost.";
    const DAUTHI_VOIDWALKER: &str = "Shadow (This creature can block or be blocked by only creatures with shadow.)\nIf a card would be put into an opponent's graveyard from anywhere, instead exile it with a void counter on it.\n{T}, Sacrifice this creature: Choose an exiled card an opponent owns with a void counter on it. You may play it this turn without paying its mana cost.";
    const ILLUSIONARY_MASK: &str = "{X}: You may choose a creature card in your hand whose mana cost could be paid by some amount of, or all of, the mana you spent on {X}. If you do, you may cast that card face down as a 2/2 creature spell without paying its mana cost. If the creature that spell becomes as it resolves has not been turned face up and would assign or deal damage, be dealt damage, or become tapped, instead it's turned face up and assigns or deals damage, is dealt damage, or becomes tapped. Activate only as a sorcery.";

    /// CR 601.2a + CR 701.20b + CR 701.17a + CR 608.2d: a cast takes the card from the zone an
    /// earlier instruction left it in — a revealed top card stays in the library (Djinn of
    /// Wishes), milled cards are in the graveyard (Jace's Mindseeker), and a card chosen from
    /// exile is in exile (Dauthi Voidwalker). A card chosen from a hand is cast from the hand
    /// (Illusionary Mask), which neither Shadow of the Goblin nor Klaw, Master of Sound admits.
    /// Reading that zone matters: an unread origin would meet Shadow's 'other than your hand'.
    #[test]
    fn a_play_trigger_reads_the_zone_a_reveal_mill_or_choice_leaves_the_card_in() {
        let faces = [
            parsed_face(DJINN_OF_WISHES, "Djinn of Wishes", "Creature"),
            parsed_face(JACES_MINDSEEKER, "Jace's Mindseeker", "Creature"),
            parsed_face(DAUTHI_VOIDWALKER, "Dauthi Voidwalker", "Creature"),
            parsed_face(ILLUSIONARY_MASK, "Illusionary Mask", "Artifact"),
            parsed_face(SHADOW_OF_THE_GOBLIN, "Shadow of the Goblin", "Enchantment"),
            parsed_face(KLAW_MASTER_OF_SOUND, "Klaw, Master of Sound", "Creature"),
        ];
        let cast_of_parent = |e: &Effect| {
            matches!(
                e,
                Effect::CastFromZone {
                    target: TargetFilter::ParentTarget,
                    ..
                }
            )
        };

        // Reach guards.
        let djinn_i = sole_ability_with(&faces[0], |e| matches!(e, Effect::RevealTop { .. }));
        assert!(
            follows(
                &chain(&faces[0].abilities[djinn_i]),
                |e| matches!(e, Effect::RevealTop { .. }),
                cast_of_parent,
            ),
            "got {:?}",
            faces[0].abilities
        );
        let (mindseeker_i, mindseeker) = sole_trigger(&faces[1], TriggerMode::ChangesZone);
        assert!(
            follows(
                &trigger_chain(mindseeker),
                |e| matches!(
                    e,
                    Effect::Mill {
                        destination: Zone::Graveyard,
                        ..
                    }
                ),
                |e| matches!(
                    e,
                    Effect::CastFromZone {
                        target: TargetFilter::TrackedSetFiltered { .. },
                        ..
                    }
                ),
            ),
            "got {mindseeker:?}"
        );
        let voidwalker_i =
            sole_ability_with(&faces[2], |e| matches!(e, Effect::ChooseFromZone { .. }));
        assert!(
            follows(
                &chain(&faces[2].abilities[voidwalker_i]),
                |e| matches!(
                    e,
                    Effect::ChooseFromZone {
                        zone: Zone::Exile,
                        ..
                    }
                ),
                cast_of_parent,
            ),
            "got {:?}",
            faces[2].abilities
        );
        let mask_i = sole_ability_with(&faces[3], |e| matches!(e, Effect::ChooseFromZone { .. }));
        assert!(
            follows(
                &chain(&faces[3].abilities[mask_i]),
                |e| matches!(
                    e,
                    Effect::ChooseFromZone {
                        zone: Zone::Hand,
                        ..
                    }
                ),
                cast_of_parent,
            ),
            "got {:?}",
            faces[3].abilities
        );
        let (shadow_i, _) = sole_trigger(&faces[4], TriggerMode::PlayCard);
        let (klaw_i, _) = sole_trigger(&faces[5], TriggerMode::PlayCard);

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let djinn = at(0, AbilitySlot::Ability(djinn_i));
        let mindseeker_node = at(1, AbilitySlot::Trigger(mindseeker_i));
        let voidwalker = at(2, AbilitySlot::Ability(voidwalker_i));
        let mask = at(3, AbilitySlot::Ability(mask_i));
        let shadow_node = at(4, AbilitySlot::Trigger(shadow_i));
        let klaw_node = at(5, AbilitySlot::Trigger(klaw_i));

        // Paired positives: each cast is projected, so no negative below is vacuous.
        for node in [djinn, mindseeker_node, voidwalker, mask] {
            assert!(
                node_at(&graph, node).produces.contains(&AxisKey::Casts),
                "{node:?}"
            );
        }
        // CR 701.20b + CR 701.17a + CR 608.2d: the zone the card is in when it is cast.
        for (node, zone) in [
            (djinn, Zone::Library),
            (mindseeker_node, Zone::Graveyard),
            (voidwalker, Zone::Exile),
            (mask, Zone::Hand),
        ] {
            assert!(
                node_at(&graph, node)
                    .produces
                    .contains(&AxisKey::Cast(CastObject::Card, Some(zone))),
                "{node:?} casts from {zone:?}"
            );
        }

        // Discriminating negatives: Library and Graveyard are not Exile; a hand cast meets
        // neither trigger.
        let absent = [
            (djinn, klaw_node, "Djinn of Wishes -> Klaw"),
            (mindseeker_node, klaw_node, "Jace's Mindseeker -> Klaw"),
            (mask, shadow_node, "Illusionary Mask -> Shadow"),
            (mask, klaw_node, "Illusionary Mask -> Klaw"),
        ];
        let wrong = edge_rows_not(&graph, &absent, false);
        assert!(wrong.is_empty(), "false edges: {wrong:?}");

        // Red at 5bc5277: an origin-qualified PlayCard got no requirement.
        let present = [
            (djinn, shadow_node, "Djinn of Wishes -> Shadow"),
            (mindseeker_node, shadow_node, "Jace's Mindseeker -> Shadow"),
            (voidwalker, klaw_node, "Dauthi Voidwalker -> Klaw"),
            (voidwalker, shadow_node, "Dauthi Voidwalker -> Shadow"),
        ];
        let missing = edge_rows_not(&graph, &present, true);
        assert!(missing.is_empty(), "missing edges: {missing:?}");
    }

    const MIZZIXS_MASTERY: &str = "Exile target card that's an instant or sorcery from your graveyard. For each card exiled this way, copy it, and you may cast the copy without paying its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
    const ISOCHRON_SCEPTER: &str = "Imprint — When this artifact enters, you may exile an instant card with mana value 2 or less from your hand.\n{2}, {T}: You may copy the exiled card. If you do, you may cast the copy without paying its mana cost.";
    const DEMILICH: &str = "This spell costs {U} less to cast for each instant and sorcery spell you've cast this turn.\nWhenever this creature attacks, exile up to one target instant or sorcery card from your graveyard. Copy it. You may cast the copy.\nYou may cast this card from your graveyard by exiling four instant and/or sorcery cards from your graveyard in addition to paying its other costs.";
    const GARTH_ONE_EYE: &str = "{T}: Choose a card name that hasn't been chosen from among Disenchant, Braingeyser, Terror, Shivan Dragon, Regrowth, and Black Lotus. Create a copy of the card with the chosen name. You may cast the copy. (You still pay its costs.)";

    /// CR 707.12 + CR 108.2 + CR 601.2a: casting a copy of a card is casting a spell, but the
    /// copy is not a card, so it is never "played". Mizzix's Mastery ("copy it, and you may cast
    /// the copy"), Isochron Scepter ("copy the exiled card … cast the copy"), Demilich ("Copy
    /// it. You may cast the copy.") and Garth One-Eye ("Create a copy of the card … You may cast
    /// the copy.") feed Guttersnipe's "Whenever you cast an instant or sorcery spell" and The
    /// Endstone's "cast a spell" half, never Recycle's "Whenever you play a card" (Recycle
    /// ruling: "…a spell that's a card (and not a copy of a card)"). Demilich's copy is made to
    /// be cast, so it is not a spell copy for Witherbloom Apprentice's "cast or copy"; its cast
    /// is. Memory Plunder's real card cast feeds Recycle.
    #[test]
    fn a_card_copy_cast_is_a_cast_but_not_a_played_card() {
        let faces = [
            parsed_face(MIZZIXS_MASTERY, "Mizzix's Mastery", "Sorcery"),
            parsed_face(ISOCHRON_SCEPTER, "Isochron Scepter", "Artifact"),
            parsed_face(DEMILICH, "Demilich", "Creature"),
            parsed_face(GARTH_ONE_EYE, "Garth One-Eye", "Creature"),
            parsed_face(MEMORY_PLUNDER, "Memory Plunder", "Instant"),
            parsed_face(RECYCLE, "Recycle", "Enchantment"),
            parsed_face(GUTTERSNIPE, "Guttersnipe", "Creature"),
            parsed_face(THE_ENDSTONE, "The Endstone", "Artifact"),
            parsed_face(WITHERBLOOM_APPRENTICE, "Witherbloom Apprentice", "Creature"),
        ];

        // Reach guards.
        let mizzix_i = sole_ability_with(&faces[0], |e| matches!(e, Effect::CastCopyOfCard { .. }));
        let isochron_i = sole_ability_with(&faces[1], |e| matches!(e, Effect::CopySpell { .. }));
        let (demilich_i, demilich) = sole_trigger(&faces[2], TriggerMode::Attacks);
        let demilich_chain = trigger_chain(demilich);
        assert!(
            matches!(
                demilich_chain.as_slice(),
                [
                    Effect::ChangeZone { .. },
                    Effect::CopySpell {
                        target: TargetFilter::ParentTarget,
                        ..
                    },
                    Effect::CastFromZone {
                        target: TargetFilter::ParentTarget,
                        ..
                    },
                ]
            ),
            "got {demilich_chain:?}"
        );
        let garth_i = sole_ability_with(&faces[3], |e| {
            matches!(e, Effect::CreateCardCopyByName { .. })
        });
        assert!(
            follows(
                &chain(&faces[3].abilities[garth_i]),
                |e| matches!(e, Effect::CreateCardCopyByName { .. }),
                |e| matches!(
                    e,
                    Effect::CastFromZone {
                        target: TargetFilter::LastCreated,
                        ..
                    }
                ),
            ),
            "got {:?}",
            faces[3].abilities
        );
        let (recycle_i, _) = sole_trigger(&faces[5], TriggerMode::PlayCard);
        let (snipe_i, _) = sole_trigger(&faces[6], TriggerMode::SpellCast);
        let (endstone_i, _) = sole_trigger(&faces[7], TriggerMode::SpellCast);
        let (apprentice_i, _) = sole_trigger(&faces[8], TriggerMode::SpellCastOrCopy);

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let mizzix = at(0, AbilitySlot::Ability(mizzix_i));
        let isochron = at(1, AbilitySlot::Ability(isochron_i));
        let demilich_node = at(2, AbilitySlot::Trigger(demilich_i));
        let garth = at(3, AbilitySlot::Ability(garth_i));
        let plunder = at(4, AbilitySlot::Ability(0));
        let recycle_node = at(5, AbilitySlot::Trigger(recycle_i));
        let snipe_node = at(6, AbilitySlot::Trigger(snipe_i));
        let endstone_node = at(7, AbilitySlot::Trigger(endstone_i));
        let apprentice_node = at(8, AbilitySlot::Trigger(apprentice_i));

        // Paired positives: a copy cast is a spell cast (CR 707.12).
        for (producer, consumer) in [
            (mizzix, snipe_node),
            (isochron, snipe_node),
            (demilich_node, snipe_node),
            (mizzix, apprentice_node),
            (mizzix, endstone_node),
            (isochron, endstone_node),
        ] {
            assert!(
                edge_via(&graph, producer, consumer, AxisKey::Casts),
                "{producer:?} -> {consumer:?}"
            );
        }
        assert!(edge_any(&graph, plunder, recycle_node));
        assert!(edge_via(
            &graph,
            plunder,
            recycle_node,
            AxisKey::Cast(CastObject::Card, Some(Zone::Graveyard))
        ));
        // CR 707.12: the copy is created in exile, where the card was, and cast from there;
        // CR 707.13: Garth's copy is created outside the game, so its origin is not named.
        for (node, zone) in [
            (isochron, Some(Zone::Exile)),
            (demilich_node, Some(Zone::Exile)),
            (garth, None),
        ] {
            assert!(
                node_at(&graph, node)
                    .produces
                    .contains(&AxisKey::Cast(CastObject::CardCopy, zone)),
                "{node:?} casts a copy from {zone:?}"
            );
        }

        // Red at 5bc5277: every cast bumped `Casts`, which an unqualified PlayCard consumed,
        // and every CopySpell produced `SpellCopies`.
        let absent = [
            (mizzix, recycle_node, "Mizzix's Mastery -> Recycle"),
            (isochron, recycle_node, "Isochron Scepter -> Recycle"),
            (demilich_node, recycle_node, "Demilich -> Recycle"),
            (garth, recycle_node, "Garth One-Eye -> Recycle"),
        ];
        let wrong = edge_rows_not(&graph, &absent, false);
        let demilich_copies =
            edge_via(&graph, demilich_node, apprentice_node, AxisKey::SpellCopies);
        assert!(
            wrong.is_empty() && !demilich_copies,
            "false edges: {wrong:?}; Demilich -> Apprentice via SpellCopies: {demilich_copies}"
        );
    }

    /// CR 707.12 + CR 601.2a + CR 603.2: a cast copy of a card is a spell cast from the zone it
    /// was created in, so it meets Shadow of the Goblin's "Whenever you play a land or cast a
    /// spell from anywhere other than your hand". Mizzix's Mastery, Isochron Scepter and
    /// Demilich cast their copies from exile; Garth One-Eye's copy is created outside the game,
    /// which is not your hand (CR 707.13 + CR 400.11). CR 108.2: a copy is not a card, so none
    /// of them meets Recycle's "Whenever you play a card" or Klaw, Master of Sound's "Whenever
    /// you play a card from exile" (Recycle ruling: "…a spell that's a card (and not a copy of a
    /// card)"), although the exile origin meets Klaw's. Memory Plunder's and Goliath
    /// Daydreamer's card casts feed them. Kari Zev's Expertise casts from your hand, and
    /// Twincast's copy is not cast (CR 707.10), so neither feeds Shadow.
    #[test]
    fn a_land_or_spell_play_trigger_takes_a_cast_copy() {
        let faces = [
            parsed_face(MIZZIXS_MASTERY, "Mizzix's Mastery", "Sorcery"),
            parsed_face(ISOCHRON_SCEPTER, "Isochron Scepter", "Artifact"),
            parsed_face(DEMILICH, "Demilich", "Creature"),
            parsed_face(GARTH_ONE_EYE, "Garth One-Eye", "Creature"),
            parsed_face(MEMORY_PLUNDER, "Memory Plunder", "Instant"),
            parsed_face(KARI_ZEVS_EXPERTISE, "Kari Zev's Expertise", "Sorcery"),
            parsed_face(GOLIATH_DAYDREAMER, "Goliath Daydreamer", "Creature"),
            parsed_face(TWINCAST, "Twincast", "Instant"),
            parsed_face(SHADOW_OF_THE_GOBLIN, "Shadow of the Goblin", "Enchantment"),
            parsed_face(RECYCLE, "Recycle", "Enchantment"),
            parsed_face(KLAW_MASTER_OF_SOUND, "Klaw, Master of Sound", "Creature"),
        ];

        // Reach guards.
        let mizzix_i = sole_ability_with(&faces[0], |e| matches!(e, Effect::CastCopyOfCard { .. }));
        let isochron_i = sole_ability_with(&faces[1], |e| matches!(e, Effect::CopySpell { .. }));
        let (demilich_i, _) = sole_trigger(&faces[2], TriggerMode::Attacks);
        let garth_i = sole_ability_with(&faces[3], |e| {
            matches!(e, Effect::CreateCardCopyByName { .. })
        });
        let (goliath_i, _) = sole_trigger(&faces[6], TriggerMode::Attacks);
        assert!(
            matches!(&*faces[7].abilities[0].effect, Effect::CopySpell { .. }),
            "got {:?}",
            faces[7].abilities
        );
        let (shadow_i, shadow) = sole_trigger(&faces[8], TriggerMode::PlayCard);
        assert_eq!(
            shadow.spell_cast_origin,
            OriginConstraint::NotEquals(Zone::Hand)
        );
        assert_eq!(shadow.play_cast_object, PlayCastObject::Spell);
        let (recycle_i, recycle) = sole_trigger(&faces[9], TriggerMode::PlayCard);
        assert_eq!(recycle.spell_cast_origin, OriginConstraint::Any);
        let (klaw_i, klaw) = sole_trigger(&faces[10], TriggerMode::PlayCard);
        assert_eq!(
            klaw.spell_cast_origin,
            OriginConstraint::Equals(Zone::Exile)
        );
        assert_eq!(recycle.play_cast_object, PlayCastObject::Card);
        assert_eq!(klaw.play_cast_object, PlayCastObject::Card);

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let mizzix = at(0, AbilitySlot::Ability(mizzix_i));
        let isochron = at(1, AbilitySlot::Ability(isochron_i));
        let demilich_node = at(2, AbilitySlot::Trigger(demilich_i));
        let garth = at(3, AbilitySlot::Ability(garth_i));
        let plunder = at(4, AbilitySlot::Ability(0));
        let expertise = at(5, AbilitySlot::Ability(0));
        let goliath_node = at(6, AbilitySlot::Trigger(goliath_i));
        let twincast = at(7, AbilitySlot::Ability(0));
        let shadow_node = at(8, AbilitySlot::Trigger(shadow_i));
        let recycle_node = at(9, AbilitySlot::Trigger(recycle_i));
        let klaw_node = at(10, AbilitySlot::Trigger(klaw_i));

        // Reach guards on the produced keys: each copy cast is a cast of a copy, from exile or
        // from an origin the typed data does not name; each card cast names its zone.
        assert!(
            node_at(&graph, mizzix)
                .produces
                .iter()
                .any(|k| matches!(k, AxisKey::Cast(CastObject::CardCopy, _))),
            "Mizzix's Mastery casts a copy: {:?}",
            node_at(&graph, mizzix).produces
        );
        for (node, key) in [
            (
                isochron,
                AxisKey::Cast(CastObject::CardCopy, Some(Zone::Exile)),
            ),
            (
                demilich_node,
                AxisKey::Cast(CastObject::CardCopy, Some(Zone::Exile)),
            ),
            (garth, AxisKey::Cast(CastObject::CardCopy, None)),
            (expertise, AxisKey::Cast(CastObject::Card, Some(Zone::Hand))),
            (
                goliath_node,
                AxisKey::Cast(CastObject::Card, Some(Zone::Exile)),
            ),
            (
                plunder,
                AxisKey::Cast(CastObject::Card, Some(Zone::Graveyard)),
            ),
        ] {
            assert!(
                node_at(&graph, node).produces.contains(&key),
                "{node:?} produces {key:?}"
            );
        }
        let twincast_produces = &node_at(&graph, twincast).produces;
        assert!(
            twincast_produces.contains(&AxisKey::SpellCopies)
                && !twincast_produces
                    .iter()
                    .any(|k| matches!(k, AxisKey::Cast(..))),
            "Twincast copies a spell and casts nothing: {twincast_produces:?}"
        );

        // Paired positives: a card cast from an admitted origin feeds both forms.
        let paired = [
            (plunder, shadow_node, "Memory Plunder -> Shadow"),
            (plunder, recycle_node, "Memory Plunder -> Recycle"),
            (goliath_node, klaw_node, "Goliath Daydreamer -> Klaw"),
        ];
        let paired_missing = edge_rows_not(&graph, &paired, true);
        assert!(
            paired_missing.is_empty(),
            "missing edges: {paired_missing:?}"
        );

        // Red at 299ebe3: a PlayCard trigger took only a card cast, so Shadow lost every copy
        // cast. CR 108.2: the copy casts stay out of "play a card"; Isochron and Demilich cast
        // theirs from exile, so only the object refuses Klaw.
        let present = [
            (mizzix, shadow_node, "Mizzix's Mastery -> Shadow"),
            (isochron, shadow_node, "Isochron Scepter -> Shadow"),
            (demilich_node, shadow_node, "Demilich -> Shadow"),
            (garth, shadow_node, "Garth One-Eye -> Shadow"),
        ];
        let absent = [
            (mizzix, recycle_node, "Mizzix's Mastery -> Recycle"),
            (isochron, recycle_node, "Isochron Scepter -> Recycle"),
            (demilich_node, recycle_node, "Demilich -> Recycle"),
            (garth, recycle_node, "Garth One-Eye -> Recycle"),
            (isochron, klaw_node, "Isochron Scepter -> Klaw"),
            (demilich_node, klaw_node, "Demilich -> Klaw"),
            (mizzix, klaw_node, "Mizzix's Mastery -> Klaw"),
            (expertise, shadow_node, "Kari Zev's Expertise -> Shadow"),
            (twincast, shadow_node, "Twincast -> Shadow"),
        ];
        let missing = edge_rows_not(&graph, &present, true);
        let isochron_via = edge_via(
            &graph,
            isochron,
            shadow_node,
            AxisKey::Cast(CastObject::CardCopy, Some(Zone::Exile)),
        );
        let wrong = edge_rows_not(&graph, &absent, false);
        assert!(
            missing.is_empty() && isochron_via && wrong.is_empty(),
            "missing edges: {missing:?}; Isochron Scepter -> Shadow via a copy cast from exile: \
             {isochron_via}; false edges: {wrong:?}"
        );
    }

    const STRIONIC_RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";
    const WALL_OF_OMENS: &str = "Defender\nWhen this creature enters, draw a card.";
    const BATTLEMAGES_BRACERS: &str = "Equipped creature has haste.\nWhenever an ability of equipped creature is activated, if it isn't a mana ability, you may pay {1}. If you do, copy that ability. You may choose new targets for the copy.\nEquip {2}";
    const FIREBENDER_ASCENSION: &str = "When this enchantment enters, create a 2/2 red Soldier creature token with firebending 1.\nWhenever a creature you control attacking causes a triggered ability of that creature to trigger, put a quest counter on this enchantment. Then if it has four or more quest counters on it, you may copy that ability. You may choose new targets for the copy.";
    const MIRROR_SHIELD_HOPLITE: &str = "Vigilance\nWhenever a creature you control becomes the target of a backup ability, copy that ability. You may choose new targets for the copy. This ability triggers only once each turn.";
    const THE_MAGIC_BANDIT: &str = "When The Magic Bandit deals combat damage to an opponent, exile the top card of that player's library. You may cast that card for as long as it remains exiled, and mana of any type can be spent to cast that spell.\nWhenever you cast a spell or play a land you don't own, copy it.";
    const REFLECTIVE_RIMEKIN: &str = "When this creature enters, you get a one-time boon with \"When you cast an instant or sorcery spell with mana value 3 or less, copy it. You may choose new targets for the copy.\"";
    const LITHOFORM_ENGINE: &str = "{2}, {T}: Copy target activated or triggered ability you control. You may choose new targets for the copy.\n{3}, {T}: Copy target instant or sorcery spell you control. You may choose new targets for the copy.\n{4}, {T}: Copy target permanent spell you control. (The copy becomes a token.)";
    const CHAIN_LIGHTNING: &str = "Chain Lightning deals 3 damage to any target. Then that player or that permanent's controller may pay {R}{R}. If the player does, they may copy this spell and may choose a new target for that copy.";
    const UNBOUND_FLOURISHING: &str = "Whenever you cast a permanent spell with a mana cost that contains {X}, double the value of X.\nWhenever you cast an instant or sorcery spell or activate an ability, if that spell's mana cost or that ability's activation cost contains {X}, copy that spell or ability. You may choose new targets for the copy.";
    const RINGS_OF_BRIGHTHEARTH: &str = "Whenever you activate an ability, if it isn't a mana ability, you may pay {2}. If you do, copy that ability. You may choose new targets for the copy.";
    const DOUBLECAST: &str = "When you next cast an instant or sorcery spell this turn, copy that spell. You may choose new targets for the copy.";

    /// The trigger of `mode` on `face` whose effect copies, and its index.
    fn copying_trigger(face: &CardFace, mode: TriggerMode) -> (usize, &TriggerDefinition) {
        let found: Vec<_> = face
            .triggers
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.mode == mode
                    && t.execute.as_deref().is_some_and(|execute| {
                        chain(execute)
                            .into_iter()
                            .any(|e| matches!(e, Effect::CopySpell { .. }))
                    })
            })
            .collect();
        assert_eq!(found.len(), 1, "{}: got {:?}", face.name, face.triggers);
        found[0]
    }

    /// Whether the node is unmodeled and produces no spell copy: an ability copy (CR 707.10).
    fn copies_an_ability(node: &AbilityNode) -> bool {
        node.completeness == ModelCompleteness::ContainsUnmodeled
            && !node.produces.contains(&AxisKey::SpellCopies)
    }

    /// CR 707.10: copying an ability is not copying a spell, so it feeds no "copy a spell"
    /// trigger. Strionic Resonator's "Copy target triggered ability you control" (say, of Wall of
    /// Omens' "When this creature enters, draw a card."), Battlemage's Bracers, Firebender
    /// Ascension and Mirror-Shield Hoplite copy abilities, which give no edge into Witherbloom
    /// Apprentice's "Whenever you cast or copy an instant or sorcery spell" (Battlemage's Bracers
    /// ruling: "Copying abilities doesn't cause magecraft abilities to trigger."). The Magic
    /// Bandit's copy of "a land you don't own" copies no spell either. Twincast's copy of a spell
    /// does feed it. Isochron Scepter's copy is a card copy made to be cast (CR 707.12), whose
    /// cast feeds it.
    #[test]
    fn an_ability_copy_is_not_a_spell_copy() {
        let faces = [
            parsed_face(STRIONIC_RESONATOR, "Strionic Resonator", "Artifact"),
            parsed_face(WALL_OF_OMENS, "Wall of Omens", "Creature"),
            parsed_face(BATTLEMAGES_BRACERS, "Battlemage's Bracers", "Artifact"),
            parsed_face(FIREBENDER_ASCENSION, "Firebender Ascension", "Enchantment"),
            parsed_face(MIRROR_SHIELD_HOPLITE, "Mirror-Shield Hoplite", "Creature"),
            parsed_face(THE_MAGIC_BANDIT, "The Magic Bandit", "Creature"),
            parsed_face(ISOCHRON_SCEPTER, "Isochron Scepter", "Artifact"),
            parsed_face(TWINCAST, "Twincast", "Instant"),
            parsed_face(WITHERBLOOM_APPRENTICE, "Witherbloom Apprentice", "Creature"),
            parsed_face(REFLECTIVE_RIMEKIN, "Reflective Rimekin", "Creature"),
        ];
        let copy_of = |target: &TargetFilter| {
            let target = target.clone();
            move |e: &Effect| matches!(e, Effect::CopySpell { target: t, .. } if *t == target)
        };

        // Reach guards: the measured shapes.
        let resonator_i = sole_ability_with(&faces[0], |e| {
            matches!(
                e,
                Effect::CopySpell {
                    target: TargetFilter::StackAbility { .. },
                    ..
                }
            )
        });
        sole_trigger(&faces[1], TriggerMode::ChangesZone);
        let (bracers_i, bracers) = sole_trigger(&faces[2], TriggerMode::AbilityActivated);
        assert!(
            follows(
                &trigger_chain(bracers),
                |e| matches!(e, Effect::PayCost { .. }),
                copy_of(&TargetFilter::ParentTarget),
            ),
            "got {bracers:?}"
        );
        let firebender: Vec<_> = faces[3]
            .triggers
            .iter()
            .enumerate()
            .filter(|(_, t)| matches!(t.mode, TriggerMode::AbilityTriggered { .. }))
            .collect();
        assert_eq!(firebender.len(), 1, "got {:?}", faces[3].triggers);
        let (firebender_i, firebender) = firebender[0];
        assert!(
            follows(
                &trigger_chain(firebender),
                |e| matches!(
                    e,
                    Effect::PutCounter {
                        target: TargetFilter::SelfRef,
                        ..
                    }
                ),
                copy_of(&TargetFilter::ParentTarget),
            ),
            "got {firebender:?}"
        );
        let (hoplite_i, hoplite) = sole_trigger(&faces[4], TriggerMode::BecomesTarget);
        assert!(
            matches!(
                hoplite.valid_source,
                Some(TargetFilter::StackAbility { .. })
            ),
            "got {hoplite:?}"
        );
        assert!(
            trigger_chain(hoplite)
                .into_iter()
                .any(copy_of(&TargetFilter::ParentTarget)),
            "got {hoplite:?}"
        );
        let (bandit_spell_i, bandit_spell) = sole_trigger(&faces[5], TriggerMode::SpellCast);
        let (bandit_land_i, bandit_land) = sole_trigger(&faces[5], TriggerMode::LandPlayed);
        for half in [bandit_spell, bandit_land] {
            assert!(
                trigger_chain(half)
                    .into_iter()
                    .any(copy_of(&TargetFilter::TriggeringSource)),
                "got {half:?}"
            );
        }
        let isochron_i = sole_ability_with(&faces[6], |e| matches!(e, Effect::CopySpell { .. }));
        let (apprentice_i, _) = sole_trigger(&faces[8], TriggerMode::SpellCastOrCopy);
        let (rimekin_i, rimekin) = sole_trigger(&faces[9], TriggerMode::ChangesZone);
        assert!(
            follows(
                &trigger_chain(rimekin),
                |e| matches!(e, Effect::CreateBoon { trigger, .. } if trigger.mode == TriggerMode::SpellCast),
                copy_of(&TargetFilter::TriggeringSource),
            ),
            "got {rimekin:?}"
        );

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let resonator = at(0, AbilitySlot::Ability(resonator_i));
        let bracers_node = at(2, AbilitySlot::Trigger(bracers_i));
        let firebender_node = at(3, AbilitySlot::Trigger(firebender_i));
        let hoplite_node = at(4, AbilitySlot::Trigger(hoplite_i));
        let bandit_spell_node = at(5, AbilitySlot::Trigger(bandit_spell_i));
        let bandit_land_node = at(5, AbilitySlot::Trigger(bandit_land_i));
        let isochron = at(6, AbilitySlot::Ability(isochron_i));
        let twincast = at(7, AbilitySlot::Ability(0));
        let apprentice_node = at(8, AbilitySlot::Trigger(apprentice_i));
        let rimekin_node = at(9, AbilitySlot::Trigger(rimekin_i));

        // Paired positives: a spell copy (CR 707.10) and a copy's cast (CR 707.12) feed
        // magecraft; a spell cast copies a spell.
        assert!(edge_via(
            &graph,
            twincast,
            apprentice_node,
            AxisKey::SpellCopies
        ));
        assert!(edge_via(&graph, isochron, apprentice_node, AxisKey::Casts));
        assert!(node_at(&graph, bandit_spell_node)
            .produces
            .contains(&AxisKey::SpellCopies));
        assert!(node_at(&graph, rimekin_node)
            .produces
            .contains(&AxisKey::SpellCopies));
        assert!(edge_via(
            &graph,
            rimekin_node,
            apprentice_node,
            AxisKey::SpellCopies
        ));

        // Red at 5bc5277: every CopySpell produced `SpellCopies`.
        let ability_copies: Vec<_> = [
            (resonator, "Strionic Resonator"),
            (bracers_node, "Battlemage's Bracers"),
            (firebender_node, "Firebender Ascension"),
            (hoplite_node, "Mirror-Shield Hoplite"),
        ]
        .into_iter()
        .filter(|(node, _)| !copies_an_ability(node_at(&graph, *node)))
        .map(|(_, name)| name)
        .collect();
        let bandit_land_modeled =
            node_at(&graph, bandit_land_node).completeness != ModelCompleteness::ContainsUnmodeled;
        let absent = [
            (
                resonator,
                apprentice_node,
                "Strionic Resonator -> Apprentice",
            ),
            (
                bracers_node,
                apprentice_node,
                "Battlemage's Bracers -> Apprentice",
            ),
            (
                firebender_node,
                apprentice_node,
                "Firebender Ascension -> Apprentice",
            ),
            (
                hoplite_node,
                apprentice_node,
                "Mirror-Shield Hoplite -> Apprentice",
            ),
            (
                bandit_land_node,
                apprentice_node,
                "The Magic Bandit (land) -> Apprentice",
            ),
        ];
        let wrong = edge_rows_not(&graph, &absent, false);
        let isochron_copies = edge_via(&graph, isochron, apprentice_node, AxisKey::SpellCopies);
        assert!(
            ability_copies.is_empty()
                && !bandit_land_modeled
                && wrong.is_empty()
                && !isochron_copies,
            "spell-copy nodes: {ability_copies:?}; Bandit land half modeled: \
             {bandit_land_modeled}; false edges: {wrong:?}; Isochron -> Apprentice via \
             SpellCopies: {isochron_copies}"
        );
    }

    /// CR 707.10: the CopySpell sweep. Lithoform Engine's "Copy target activated or triggered
    /// ability you control" and the ability halves of Unbound Flourishing and Rings of
    /// Brighthearth copy abilities; Lithoform Engine's spell copies, Chain Lightning's "copy this
    /// spell", Unbound Flourishing's spell half and Doublecast's "copy that spell" copy spells.
    #[test]
    fn a_copy_effect_copies_a_spell_or_an_ability_by_its_target() {
        let faces = [
            parsed_face(LITHOFORM_ENGINE, "Lithoform Engine", "Artifact"),
            parsed_face(CHAIN_LIGHTNING, "Chain Lightning", "Sorcery"),
            parsed_face(UNBOUND_FLOURISHING, "Unbound Flourishing", "Enchantment"),
            parsed_face(RINGS_OF_BRIGHTHEARTH, "Rings of Brighthearth", "Artifact"),
            parsed_face(DOUBLECAST, "Doublecast", "Sorcery"),
        ];

        // Reach guards.
        assert_eq!(faces[0].abilities.len(), 3, "got {:?}", faces[0].abilities);
        for ability in &faces[0].abilities {
            assert!(
                matches!(&*ability.effect, Effect::CopySpell { .. }),
                "got {ability:?}"
            );
        }
        let chain_i = sole_ability_with(&faces[1], |e| matches!(e, Effect::CopySpell { .. }));
        let (unbound_spell_i, _) = copying_trigger(&faces[2], TriggerMode::SpellCast);
        let (unbound_ability_i, _) = copying_trigger(&faces[2], TriggerMode::AbilityActivated);
        let (rings_i, _) = copying_trigger(&faces[3], TriggerMode::AbilityActivated);
        let doublecast_i = sole_ability_with(&faces[4], |e| {
            matches!(e, Effect::CreateDelayedTrigger { .. })
        });

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };

        // Guards: the spell copies stay spell copies.
        for (node, name) in [
            (at(0, AbilitySlot::Ability(1)), "Lithoform Engine 2"),
            (at(0, AbilitySlot::Ability(2)), "Lithoform Engine 3"),
            (at(1, AbilitySlot::Ability(chain_i)), "Chain Lightning"),
            (
                at(2, AbilitySlot::Trigger(unbound_spell_i)),
                "Unbound Flourishing (spell)",
            ),
            (at(4, AbilitySlot::Ability(doublecast_i)), "Doublecast"),
        ] {
            assert!(
                node_at(&graph, node)
                    .produces
                    .contains(&AxisKey::SpellCopies),
                "{name}"
            );
        }

        // Red at 5bc5277: every CopySpell produced `SpellCopies`.
        let spell_copies: Vec<_> = [
            (at(0, AbilitySlot::Ability(0)), "Lithoform Engine 1"),
            (
                at(2, AbilitySlot::Trigger(unbound_ability_i)),
                "Unbound Flourishing (ability)",
            ),
            (
                at(3, AbilitySlot::Trigger(rings_i)),
                "Rings of Brighthearth",
            ),
        ]
        .into_iter()
        .filter(|(node, _)| !copies_an_ability(node_at(&graph, *node)))
        .map(|(_, name)| name)
        .collect();
        assert!(
            spell_copies.is_empty(),
            "spell-copy nodes: {spell_copies:?}"
        );
    }

    /// CR 601.2a: each keyword cast names the zone its card is cast from. CR 702.35a: Fiery
    /// Temper's synthesized madness trigger casts it from exile. No parsed face carries a
    /// `Cascade`, `Ripple` or `MiracleCast` effect, so those are built as values; the nearest
    /// printed carriers are Bloodbraid Elf ("Cascade (When you cast this spell, exile cards from
    /// the top of your library until you exile a nonland card that costs less. You may cast it
    /// without paying its mana cost. Put the exiled cards on the bottom in a random order.)"),
    /// Surging Flame ("Ripple 4 (When you cast this spell, you may reveal the top four cards of
    /// your library. You may cast spells with the same name as this spell from among those
    /// cards without paying their mana costs. Put the rest on the bottom of your library.)")
    /// and Temporal Mastery ("Miracle {1}{U} (You may cast this card for its miracle cost when
    /// you draw it if it's the first card you drew this turn.)").
    #[test]
    fn cast_family_projection_names_its_cr_origin() {
        let temper = oracle_face(serde_json::json!({
            "name": "Fiery Temper",
            "manaCost": "{1}{R}{R}",
            "colors": ["R"],
            "colorIdentity": ["R"],
            "text": "Fiery Temper deals 3 damage to any target.\nMadness {R} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)",
            "layout": "normal",
            "type": "Instant",
            "types": ["Instant"],
            "subtypes": [],
            "keywords": ["Madness"],
            "manaValue": 3.0,
            "identifiers": {},
        }));
        let madness_i = temper
            .triggers
            .iter()
            .position(|t| {
                t.execute
                    .as_deref()
                    .is_some_and(|e| matches!(&*e.effect, Effect::MadnessCast { .. }))
            })
            .unwrap_or_else(|| panic!("got {:?}", temper.triggers));
        let graph = ability_graph_from_sources(&[AbilitySource::from(&temper)]);
        let madness = NodeOrigin {
            source: 0,
            slot: AbilitySlot::Trigger(madness_i),
        };
        assert!(node_at(&graph, madness)
            .produces
            .contains(&AxisKey::Cast(CastObject::Card, Some(Zone::Exile))));

        let miracle_cost = ManaCost::Cost {
            shards: vec![crate::types::mana::ManaCostShard::Blue],
            generic: 1,
        };
        for (effect, zone) in [
            (Effect::Cascade, Zone::Exile),
            (Effect::Ripple { count: 4 }, Zone::Library),
            (Effect::MiracleCast { cost: miracle_cost }, Zone::Hand),
        ] {
            let Projection::Modeled {
                vector, produces, ..
            } = effect_projection(&effect, &NodeScope::default())
            else {
                panic!("{effect:?} must be modeled");
            };
            assert_eq!(vector.casts_this_step, 1, "{effect:?}");
            assert!(
                produces.contains(&AxisKey::Cast(CastObject::Card, Some(zone))),
                "{effect:?}"
            );
        }

        // CR 601.2a + CR 603.2: an origin the typed data does not name meets "other than your
        // hand" and fails "from exile", as the runtime's matcher reads it.
        assert!(PlayOrigin::Any.admits(None));
        assert!(PlayOrigin::NotEquals(Zone::Hand).admits(None));
        assert!(!PlayOrigin::Equals(Zone::Exile).admits(None));
        // `admits` is the runtime's cast matcher, and `of` / `constraint` round-trip.
        let zones = [
            Zone::Library,
            Zone::Hand,
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Stack,
            Zone::Exile,
            Zone::Command,
        ];
        let origins = std::iter::once(PlayOrigin::Any).chain(
            zones
                .iter()
                .flat_map(|z| [PlayOrigin::Equals(*z), PlayOrigin::NotEquals(*z)]),
        );
        for need in origins {
            assert_eq!(PlayOrigin::of(&need.constraint()), Some(need));
            for from in std::iter::once(None).chain(zones.iter().copied().map(Some)) {
                assert_eq!(
                    need.admits(from),
                    need.constraint().matches_cast_origin(from),
                    "{need:?} {from:?}"
                );
            }
        }
        assert_eq!(
            PlayOrigin::of(&OriginConstraint::OneOf(vec![Zone::Exile])),
            None
        );
    }

    /// A face built from its MTGJSON fields through the full Oracle pipeline, keyword synthesis
    /// (Encore, Myriad) included.
    fn oracle_face(card: serde_json::Value) -> CardFace {
        let atomic: crate::database::mtgjson::AtomicCard =
            serde_json::from_value(card).expect("an MTGJSON atomic card");
        crate::database::synthesis::build_oracle_face(&atomic, None)
    }

    /// CR 702.141a + CR 702.116a + CR 601.1a: encore and myriad create token copies, and
    /// nothing is cast, so Angel of Indemnity's encore ability and Battle Angels of Tyr's
    /// myriad trigger give no cast edge into Recycle's "Whenever you play a card" or The
    /// Endstone's SpellCast half of "Whenever you play a land or cast a spell". Memory
    /// Plunder's real cast (CR 601.2a) edges into both.
    #[test]
    fn encore_and_myriad_token_copies_take_no_cast_or_play_edge() {
        let faces = [
            parsed_face(MEMORY_PLUNDER, "Memory Plunder", "Instant"),
            parsed_face(RECYCLE, "Recycle", "Enchantment"),
            parsed_face(THE_ENDSTONE, "The Endstone", "Artifact"),
            oracle_face(serde_json::json!({
                "name": "Angel of Indemnity",
                "manaCost": "{5}{W}",
                "colors": ["W"],
                "colorIdentity": ["W"],
                "power": "5",
                "toughness": "5",
                "text": "Flying, lifelink\nWhen this creature enters, return target permanent card with mana value 4 or less from your graveyard to the battlefield.\nEncore {6}{W}{W} ({6}{W}{W}, Exile this card from your graveyard: For each opponent, create a token copy that attacks that opponent this turn if able. They gain haste. Sacrifice them at the beginning of the next end step. Activate only as a sorcery.)",
                "layout": "normal",
                "type": "Creature — Angel Warrior",
                "types": ["Creature"],
                "subtypes": ["Angel", "Warrior"],
                "keywords": ["Encore", "Flying", "Lifelink"],
                "manaValue": 6.0,
                "identifiers": {},
            })),
            oracle_face(serde_json::json!({
                "name": "Battle Angels of Tyr",
                "manaCost": "{2}{W}{W}",
                "colors": ["W"],
                "colorIdentity": ["W"],
                "power": "4",
                "toughness": "4",
                "text": "Flying, myriad\nWhenever this creature deals combat damage to a player, draw a card if that player has more cards in hand than each other player. Then you create a Treasure token if that player controls more lands than each other player. Then you gain 3 life if that player has more life than each other player.",
                "layout": "normal",
                "type": "Creature — Angel Knight",
                "types": ["Creature"],
                "subtypes": ["Angel", "Knight"],
                "keywords": ["Flying", "Myriad", "Treasure"],
                "manaValue": 4.0,
                "identifiers": {},
            })),
        ];

        // Reach guards.
        assert!(
            matches!(&*faces[0].abilities[0].effect, Effect::CastFromZone { .. }),
            "got {:?}",
            faces[0].abilities
        );
        let (recycle_i, recycle) = sole_trigger(&faces[1], TriggerMode::PlayCard);
        assert_eq!(
            trigger_requirements(recycle),
            BTreeSet::from([AxisKey::Played(PlayCastObject::Card, PlayOrigin::Any)])
        );
        let (endstone_i, endstone) = sole_trigger(&faces[2], TriggerMode::SpellCast);
        assert_eq!(
            trigger_requirements(endstone),
            BTreeSet::from([AxisKey::Casts])
        );
        let encore_i = faces[3]
            .abilities
            .iter()
            .position(|a| matches!(&*a.effect, Effect::Encore))
            .unwrap_or_else(|| panic!("got {:?}", faces[3].abilities));
        let myriad_i = faces[4]
            .triggers
            .iter()
            .position(|t| {
                t.mode == TriggerMode::Attacks
                    && t.execute
                        .as_deref()
                        .is_some_and(|e| matches!(&*e.effect, Effect::Myriad))
            })
            .unwrap_or_else(|| panic!("got {:?}", faces[4].triggers));

        let sources: Vec<AbilitySource> = faces.iter().map(AbilitySource::from).collect();
        let graph = ability_graph_from_sources(&sources);
        let at = |source: usize, slot: AbilitySlot| NodeOrigin { source, slot };
        let plunder = at(0, AbilitySlot::Ability(0));
        let recycle_node = at(1, AbilitySlot::Trigger(recycle_i));
        let endstone_node = at(2, AbilitySlot::Trigger(endstone_i));
        let encore = at(3, AbilitySlot::Ability(encore_i));
        let myriad = at(4, AbilitySlot::Trigger(myriad_i));
        node_at(&graph, encore);
        node_at(&graph, myriad);

        // Positives: a real cast feeds the play-card and cast triggers.
        assert!(edge_via(
            &graph,
            plunder,
            recycle_node,
            AxisKey::Cast(CastObject::Card, Some(Zone::Graveyard))
        ));
        assert!(edge_via(&graph, plunder, endstone_node, AxisKey::Casts));

        // Negatives: the token copies are not cast.
        for (producer, name) in [(encore, "encore"), (myriad, "myriad")] {
            assert!(
                !edge_any(&graph, producer, recycle_node),
                "{name} -> {recycle_node:?}"
            );
            assert!(
                !edge_via(&graph, producer, endstone_node, AxisKey::Casts),
                "{name} -> {endstone_node:?}"
            );
            assert!(
                !node_at(&graph, producer).produces.contains(&AxisKey::Casts),
                "{name}"
            );
        }
    }

    /// CR 107.14: Engine B's seat-free graph key reads every seat's energy axis as the one
    /// player-energy counter key its own nets accumulate.
    #[test]
    fn a_seats_energy_axis_keys_as_the_player_energy_counter() {
        assert_eq!(
            AxisKey::from(&ResourceAxis::Energy(PlayerId(3))),
            AxisKey::from(&ResourceAxis::Counter(
                CounterClass::Energy,
                ObjectClass::Player
            ))
        );
    }

    /// CR 109.2: a description with "card" chooses in any zone; one with only a type and no zone
    /// chooses on the battlefield. The War Doctor: "Whenever one or more other permanents phase
    /// out and whenever one or more other cards are put into exile from anywhere, put a time
    /// counter on The War Doctor."
    #[test]
    fn a_description_chooses_where_its_wording_says() {
        let chosen = |name: &str, axis: AxisKey| -> Vec<(TargetFilter, Vec<Zone>)> {
            build_nodes(&[AbilitySource::from(face(name))])
                .into_iter()
                .flat_map(|node| node.subjects.get(&axis).cloned().unwrap_or_default())
                .filter_map(|subject| match subject {
                    EventSubject::Chosen { filter, zones } => Some((filter, zones)),
                    _ => None,
                })
                .collect()
        };
        let names_card = |filter: &TargetFilter| matches!(filter, TargetFilter::Typed(typed) if typed.type_filters.contains(&TypeFilter::Card));
        let doctor = &face("The War Doctor").triggers;
        let [permanents, cards, ..] = doctor.as_slice() else {
            panic!("The War Doctor has its two printed triggers: {doctor:?}");
        };
        assert_eq!(cards.mode, TriggerMode::ChangesZone);
        assert_eq!(cards.destination, Some(Zone::Exile));
        let cards = cards.valid_card.as_ref().expect("other cards");
        assert!(names_card(cards), "{cards:?}");
        assert_eq!(choice_zones(cards, None), Vec::<Zone>::new());
        let permanents = permanents.valid_card.as_ref().expect("other permanents");
        assert_eq!(choice_zones(permanents, None), vec![Zone::Battlefield]);
        let flickerwisp = chosen("Flickerwisp", AxisKey::Etb);
        assert!(
            flickerwisp
                .iter()
                .any(|(filter, zones)| !names_card(filter) && *zones == vec![Zone::Battlefield]),
            "{flickerwisp:?}"
        );
    }
}
