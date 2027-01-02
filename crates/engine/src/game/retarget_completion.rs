//! CR 115.7d + CR 115.7e + CR 115.3 + CR 707.10c: completion search for a
//! "choose new targets" walk.
//!
//! A position-by-position choice (a copy's CR 707.10c walk, or any surface that
//! asks which picks remain answerable) must never offer a pick that leaves no
//! legal FINAL target set (CR 115.7e: "only the final set of targets is
//! evaluated"). This module answers, for a decided prefix of picks
//! (`None` = keep, `Some(t)` = choose `t`), whether some completion of the
//! remaining positions is accepted by the stack payload's retarget validator.
//! Ordinary abilities use [`validate_retarget_submission`]. Equip uses the same
//! targeting check as resolution.
//!
//! # Witnesses come only from the validator (W1)
//! The seed is "keep every target" (post == pre), confirmed by the validator
//! like any other vector. Every witness this module returns has been accepted
//! by the validator as a whole vector. Nothing is persisted: each query is
//! re-solved from the confirmed seed.
//!
//! # Components (W3)
//! Positions are coupled only by what the validator evaluates across positions:
//! CR 115.3 distinctness inside a multi-target run, and filters that read
//! another declared slot or exclude all earlier occurrences. A per-player
//! fanout also allows one target per player of its population (CR 115.7e); its
//! positions already share one run.
//! [`retarget_dependencies`] classifies target-dependent filter reads
//! exhaustively; any read it does not name
//! (`SharesQuality`, target-dependent quantities, target-relative
//! controllers/owners, ...) returns [`RetargetDeps::AllPositions`], which joins
//! every position into one combined component. Because "keep everything" is a
//! valid vector and the validator's verdict is the conjunction of per-component
//! verdicts, a component's assignment is checked with every OTHER position
//! kept; the assembled witness is then validated whole, with an exact combined
//! search as the fallback if that ever disagrees.
//!
//! # Solvers (W2')
//! A pure distinctness run whose announced identities are all different is
//! solved by bipartite matching (augmenting paths): there, W2's "no changed
//! pair repeats an identity" equals "the final vector is all-different". A
//! fanout run matches positions to seats instead, which every legal final set
//! must do, whatever else its filter reads. Every other component (a run that
//! already repeats an identity, a declared-slot dependency, the combined
//! component) is solved by validator-checked depth-first search, pruned only by
//! fixed pairs that already violate W2.
//!
//! A fanout target kept under one seat may now belong to another player of the
//! population, whose seat it could then be elected for. The seats can match
//! while that object is named twice, so the validator can refuse a fanout
//! matching. Where the positions read no other target, the search that follows
//! offers each open one a single object per seat, or the announced objects of a
//! seat that has no other ([`RetargetSearch::completing_candidates`]), which
//! bounds it by the number of players rather than the number of permanents.
//!
//! # Prompts that ask for every position at once
//! [`RetargetSearch::completable_pools`] narrows only the positions no other
//! position's filter and no group restriction reads. The rest would need the
//! depth-first search, whose cost is exponential in the number of targets.
//! Targets the validator cannot tell apart share one answer
//! ([`RetargetSearch::equivalent_positions`]), so a run of different targets
//! needs the same few answers however many targets it has.

use std::cell::Cell;

use crate::game::ability_utils::{
    chain_retarget_slots, declared_position_addresses, fanout_positions_of_bindings,
    retarget_final_identities, retarget_keep_is_distinct, retarget_positions_changed,
    FanoutPosition, SlotEnforcement,
};
use crate::game::effects::change_targets::retarget_pool_controller;
use crate::game::engine::{validate_retarget_submission, EngineError, RetargetProposal};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::game::target_occurrences::OccurrenceIdentity;
use crate::game::{keywords, targeting};
use crate::types::ability::{
    AttachmentReferent, CombatRelationSubject, ControllerRef, FilterProp, KeywordAction,
    QuantityExpr, ResolvedAbility, TargetFilter, TargetRef, TypeFilter, TypedFilter,
};
use crate::types::game_state::{
    GameState, RetargetScope, RetargetSlotAddress, StackEntry, StackEntryKind,
};
use crate::types::identifiers::ObjectIncarnationRef;
use crate::types::player::PlayerId;

/// What a retarget position's legality reads of the OTHER positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RetargetDeps {
    /// Reads no other target: decided by its own pool alone.
    Independent,
    /// Reads exactly these declared slots (`AttachedTo { DeclaredTarget }`).
    Slots(Vec<usize>),
    /// Reads the targets in a way the exact solvers do not model; joins the
    /// combined, validator-searched component. Dominates every combination.
    AllPositions,
}

impl RetargetDeps {
    fn or(self, other: RetargetDeps) -> RetargetDeps {
        match (self, other) {
            (RetargetDeps::AllPositions, _) | (_, RetargetDeps::AllPositions) => {
                RetargetDeps::AllPositions
            }
            (RetargetDeps::Independent, other) | (other, RetargetDeps::Independent) => other,
            (RetargetDeps::Slots(mut a), RetargetDeps::Slots(b)) => {
                for slot in b {
                    if !a.contains(&slot) {
                        a.push(slot);
                    }
                }
                RetargetDeps::Slots(a)
            }
        }
    }

    fn all<I: IntoIterator<Item = RetargetDeps>>(deps: I) -> RetargetDeps {
        deps.into_iter()
            .fold(RetargetDeps::Independent, RetargetDeps::or)
    }
}

/// CR 115.7d + CR 608.2b: what `filter` reads of the ability's other targets.
/// Exhaustive with no wildcard on every traversed surface, so a new variant
/// fails the build until it is classified. Types it does not descend into
/// (`QuantityRef`, `PlayerFilter`) are classified `AllPositions`, the
/// fail-closed direction: a misclassified `AllPositions` only costs search
/// time, while a misclassified `Independent` could offer a pick with no legal
/// completion.
pub(crate) fn retarget_dependencies(filter: &TargetFilter) -> RetargetDeps {
    match filter {
        TargetFilter::Typed(typed) => typed_filter_deps(typed),
        TargetFilter::Not { filter } => retarget_dependencies(filter),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            RetargetDeps::all(filters.iter().map(retarget_dependencies))
        }
        TargetFilter::StackAbility { controller, .. } => controller
            .as_ref()
            .map_or(RetargetDeps::Independent, controller_deps),
        TargetFilter::TrackedSetFiltered { filter, .. } => retarget_dependencies(filter),
        TargetFilter::ChosenDamageSource { filter } => filter
            .as_deref()
            .map_or(RetargetDeps::Independent, retarget_dependencies),
        // Untraversed payload: fail closed.
        TargetFilter::PlayerMatching { .. } => RetargetDeps::AllPositions,
        // CR 608.2c: these read the resolving ability's own targets; a declared player
        // names the player an earlier clause announced.
        TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3: the per-member owner anchor reads owners of the objects
        // this ability affected — a target-derived member set shifts when
        // another target position is re-picked, so fail closed.
        | TargetFilter::AffectedObjectOwner => RetargetDeps::AllPositions,
        // Read the source, the event, a resolution-time binding or nothing:
        // never another target position.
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
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::SpecificPlayer { .. }
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::Neighbor { .. }
        | TargetFilter::ScopedPlayer
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::OriginalSource
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AllPlayers => RetargetDeps::Independent,
    }
}

fn typed_filter_deps(typed: &TypedFilter) -> RetargetDeps {
    let TypedFilter {
        type_filters,
        controller,
        properties,
    } = typed;
    RetargetDeps::all(
        type_filters
            .iter()
            .map(type_filter_deps)
            .chain(controller.iter().map(controller_deps))
            .chain(properties.iter().map(filter_prop_deps)),
    )
}

fn type_filter_deps(filter: &TypeFilter) -> RetargetDeps {
    match filter {
        TypeFilter::Non(inner) => type_filter_deps(inner),
        TypeFilter::AnyOf(inner) => RetargetDeps::all(inner.iter().map(type_filter_deps)),
        TypeFilter::Creature
        | TypeFilter::Land
        | TypeFilter::Artifact
        | TypeFilter::Enchantment
        | TypeFilter::Instant
        | TypeFilter::Sorcery
        | TypeFilter::Planeswalker
        | TypeFilter::Battle
        | TypeFilter::Kindred
        | TypeFilter::Permanent
        | TypeFilter::Card
        | TypeFilter::Scheme
        | TypeFilter::Any
        | TypeFilter::Subtype(_) => RetargetDeps::Independent,
    }
}

/// CR 115.10: a controller/owner reference that names the ability's target
/// player or a target's controller/owner reads another target position.
fn controller_deps(controller: &ControllerRef) -> RetargetDeps {
    match controller {
        ControllerRef::TargetPlayer
        | ControllerRef::TargetOpponent
        | ControllerRef::DeclaredPlayer { .. }
        | ControllerRef::ParentTargetController
        | ControllerRef::ParentTargetOwner => RetargetDeps::AllPositions,
        ControllerRef::You
        | ControllerRef::Opponent
        | ControllerRef::ScopedPlayer
        | ControllerRef::EventTargetController
        | ControllerRef::DefendingPlayer { .. }
        | ControllerRef::ChosenPlayer { .. }
        | ControllerRef::SourceChosenPlayer
        | ControllerRef::TriggeringPlayer
        | ControllerRef::EnchantedPlayer
        | ControllerRef::ActivePlayer
        | ControllerRef::SpecificPlayer { .. } => RetargetDeps::Independent,
    }
}

/// Every quantity READ is in the conservative set: `QuantityRef` is not
/// traversed, so any reference fails closed to `AllPositions`.
fn quantity_deps(quantity: &QuantityExpr) -> RetargetDeps {
    match quantity {
        QuantityExpr::Fixed { .. } => RetargetDeps::Independent,
        QuantityExpr::Ref { .. } => RetargetDeps::AllPositions,
        QuantityExpr::DivideRounded { inner, .. }
        | QuantityExpr::Offset { inner, .. }
        | QuantityExpr::ClampMin { inner, .. }
        | QuantityExpr::Multiply { inner, .. } => quantity_deps(inner),
        QuantityExpr::UpTo { max } => quantity_deps(max),
        QuantityExpr::Power { exponent, .. } => quantity_deps(exponent),
        QuantityExpr::Difference { left, right } => quantity_deps(left).or(quantity_deps(right)),
        QuantityExpr::Sum { exprs } | QuantityExpr::Max { exprs } => {
            RetargetDeps::all(exprs.iter().map(quantity_deps))
        }
    }
}

fn filter_prop_deps(prop: &FilterProp) -> RetargetDeps {
    match prop {
        FilterProp::AttachedTo { to } => match to {
            AttachmentReferent::DeclaredTarget { slot } => RetargetDeps::Slots(vec![*slot]),
            AttachmentReferent::Player { player } => controller_deps(player),
            // CR 701.3a: the filter-matched host axis reads the parent referent
            // (any announced position), not a numbered slot; the mass child that
            // carries it owns no slot of its own, so no class card routes through
            // this dependency — the conservative all-positions answer is exact.
            AttachmentReferent::Host { .. } => RetargetDeps::AllPositions,
            AttachmentReferent::Source | AttachmentReferent::Recipient => RetargetDeps::Independent,
        },
        FilterProp::CombatRelation { subject, .. } => match subject {
            // CR 115.7e: both read a declared target. The anaphor owns no slot of its own,
            // so no class card routes through this dependency, as with the attachment host
            // above; the conservative all-positions answer is exact.
            CombatRelationSubject::ParentTarget | CombatRelationSubject::AnaphoricTarget => {
                RetargetDeps::AllPositions
            }
            // Neither reads a declared slot: the resolving object, and the
            // unannounced event narrowing.
            CombatRelationSubject::Source | CombatRelationSubject::EventParentTarget => {
                RetargetDeps::Independent
            }
        },
        FilterProp::Attacking { defender, .. } => defender
            .as_ref()
            .map_or(RetargetDeps::Independent, controller_deps),
        FilterProp::CastThisTurn { caster: controller }
        | FilterProp::ProtectorMatches { controller }
        | FilterProp::Owned { controller } => controller_deps(controller),
        FilterProp::HasAttachment { controller, .. } => controller
            .as_ref()
            .map_or(RetargetDeps::Independent, controller_deps),
        FilterProp::CanEnchant { target } => retarget_dependencies(target),
        FilterProp::Counters { count, .. } => quantity_deps(count),
        FilterProp::Cmc { value, .. } => quantity_deps(value),
        // CR 109.5: "you (don't) control" reads no target.
        prop if prop.is_controlled_by_you() => RetargetDeps::Independent,
        FilterProp::ControllerMatches { .. } => RetargetDeps::AllPositions,
        FilterProp::HasAnyAttachmentOf { controller, .. }
        | FilterProp::AttackedThisTurn {
            defender: controller,
        }
        | FilterProp::CastFromZone {
            owner: controller, ..
        }
        | FilterProp::NameMatchesAnyPermanent { controller } => controller
            .as_ref()
            .map_or(RetargetDeps::Independent, controller_deps),
        FilterProp::MostPrevalentCreatureTypeIn { scope, .. } => controller_deps(scope),
        FilterProp::PtComparison { value, .. } => quantity_deps(value),
        FilterProp::AnyOf { props } => RetargetDeps::all(props.iter().map(filter_prop_deps)),
        FilterProp::Not { prop } => filter_prop_deps(prop),
        FilterProp::DifferentNameFrom { filter }
        | FilterProp::TargetsOnly { filter }
        | FilterProp::CastWithManaFrom { filter }
        | FilterProp::Targets { filter } => retarget_dependencies(filter),
        FilterProp::DistinctFrom { reference } => retarget_dependencies(reference),
        // CR 115.7e: a shared-quality or same-name read against another
        // object is not modeled precisely; it routes to the validator-checked
        // combined search (the deferred Daring Thief gap stays with the
        // validator's own domain).
        FilterProp::SharesQuality { .. } | FilterProp::SameNameAsParentTarget => {
            RetargetDeps::AllPositions
        }
        FilterProp::DealtDamageThisTurn { recipient, .. } => match recipient {
            Some(_) => RetargetDeps::AllPositions,
            None => RetargetDeps::Independent,
        },
        // An unclassified fallback property fails closed.
        FilterProp::Other { .. } => RetargetDeps::AllPositions,
        FilterProp::Another
        | FilterProp::Unpaired
        | FilterProp::OtherThanEarlierTargets
        | FilterProp::OtherThanTriggerObject
        | FilterProp::HasColor { .. }
        | FilterProp::NotColor { .. }
        | FilterProp::PowerGTSource
        | FilterProp::ColorCount { .. }
        | FilterProp::CardTypeCount { .. }
        | FilterProp::ManaSymbolCount { .. }
        | FilterProp::HasSupertype { .. }
        | FilterProp::NotSupertype { .. }
        | FilterProp::IsChosenCreatureType { .. }
        | FilterProp::IsChosenColor { .. }
        | FilterProp::IsChosenCardType
        | FilterProp::MatchesLastChosenCardPredicate
        | FilterProp::HasSingleTarget
        | FilterProp::Modal
        | FilterProp::PrepareSpell
        | FilterProp::Suspected
        | FilterProp::Prepared
        | FilterProp::Renowned
        | FilterProp::Goaded
        | FilterProp::ToughnessGTPower
        | FilterProp::PowerExceedsBase
        | FilterProp::InTrackedSet { .. }
        | FilterProp::Modified
        | FilterProp::Historic
        | FilterProp::NotHistoric
        | FilterProp::InAnyZone { .. }
        | FilterProp::WasDealtDamageThisTurn
        | FilterProp::EnteredThisTurn
        | FilterProp::ControlledContinuouslySinceTurnBegan
        | FilterProp::ZoneChangedThisTurn { .. }
        | FilterProp::BlockedThisTurn
        | FilterProp::FoughtThisTurn
        | FilterProp::HadToAttackThisCombat
        | FilterProp::AttackedOrBlockedThisTurn
        | FilterProp::CountersPutOnThisTurn { .. }
        | FilterProp::FaceDown
        | FilterProp::Transformed
        | FilterProp::CouldBeTargetedByTriggeringSpell
        | FilterProp::HasXInManaCost
        | FilterProp::HasXInActivationCost
        | FilterProp::WasKicked
        | FilterProp::HasManaAbility
        | FilterProp::HasNoAbilities
        | FilterProp::Named { .. }
        | FilterProp::SameName
        | FilterProp::SameNameAsExiledBySource
        | FilterProp::IsCommander
        | FilterProp::SharesCreatureTypeWithCommander => RetargetDeps::Independent,
        FilterProp::Token
        | FilterProp::NonToken
        | FilterProp::RepresentedByCard
        | FilterProp::ControllerChoseLabel { .. }
        | FilterProp::TopmostInGraveyard { .. }
        | FilterProp::WasPlayed
        | FilterProp::Blocking
        | FilterProp::BlockingSource
        | FilterProp::BlockStatus { .. }
        | FilterProp::AttackingAlone
        | FilterProp::BlockingAlone
        | FilterProp::Tapped
        | FilterProp::Untapped
        | FilterProp::IsSaddled
        | FilterProp::SaddledSource
        | FilterProp::CrewedThisTurn { .. }
        | FilterProp::ConvokedSource
        | FilterProp::HasHasteOrControlledSinceTurnBegan
        | FilterProp::WithKeyword { .. }
        | FilterProp::HasKeywordKind { .. }
        | FilterProp::WithoutKeyword { .. }
        | FilterProp::WithoutKeywordKind { .. }
        | FilterProp::ManaValueParity { .. }
        | FilterProp::ManaCostIn { .. }
        | FilterProp::InZone { .. }
        | FilterProp::Foretold
        | FilterProp::HasAdventure
        | FilterProp::EnchantedBy
        | FilterProp::EquippedBy => RetargetDeps::Independent,
    }
}

/// One picked value per position: `None` keeps, `Some(t)` chooses `t`.
pub(crate) type RetargetPick = Option<TargetRef>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComponentSolver {
    /// A pure distinctness run with all-different announced identities, or a
    /// fanout run with all-different announced seats.
    Matching,
    /// Validator-checked depth-first search.
    Search,
}

/// What the positions of one run must not share in a final set.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MatchKey {
    /// CR 115.3: one object may not be chosen twice for one instance of "target".
    Object(OccurrenceIdentity),
    /// A per-player fanout declares at most one target for each player, and only
    /// the final set is judged (CR 115.7e).
    Seat(PlayerId),
}

impl MatchKey {
    fn collides(&self, other: &MatchKey) -> bool {
        match (self, other) {
            (MatchKey::Object(a), MatchKey::Object(b)) => a.same_object(b),
            (MatchKey::Seat(a), MatchKey::Seat(b)) => a == b,
            (MatchKey::Object(_), MatchKey::Seat(_)) | (MatchKey::Seat(_), MatchKey::Object(_)) => {
                false
            }
        }
    }
}

/// What decides whether a target completes at an interchangeable position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetClass {
    /// No position it is searched with announced it. At a fanout, each seat is
    /// a class.
    Free(Option<PlayerId>),
    /// This position announced it.
    Own,
    /// This other position announced it, or one equivalent to it.
    Announced(usize),
}

#[derive(Debug, Clone)]
struct Component {
    positions: Vec<usize>,
    solver: ComponentSolver,
}

/// The engine-derived answer for one position of a walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OfferedPicks {
    /// The targets that may be chosen here and still complete.
    pub(crate) alternatives: Vec<TargetRef>,
    /// Keeping this position's target still completes.
    pub(crate) can_keep: bool,
}

/// The validated target writeback for one stack entry.
pub(crate) enum RetargetCompletion {
    Ability(Box<ResolvedAbility>),
    EquipTarget(ObjectIncarnationRef),
}

impl RetargetCompletion {
    pub(crate) fn write_to(self, entry: &mut StackEntry) -> Result<(), EngineError> {
        match self {
            Self::Ability(ability) => {
                if let Some(current) = entry.ability_mut() {
                    *current = *ability;
                    return Ok(());
                }
            }
            Self::EquipTarget(pin) => {
                if let StackEntryKind::KeywordAction {
                    action:
                        KeywordAction::Equip {
                            target_creature, ..
                        },
                } = &mut entry.kind
                {
                    *target_creature = pin;
                    return Ok(());
                }
            }
        }
        Err(EngineError::InvalidAction(
            "Target completion does not match the stack entry".to_string(),
        ))
    }
}

/// A completion search over one stack entry's declared retarget positions.
pub(crate) struct RetargetSearch<'s> {
    state: &'s GameState,
    entry: &'s StackEntry,
    current_targets: Vec<TargetRef>,
    slots: Vec<RetargetSlotAddress>,
    slot_pools: Vec<Vec<TargetRef>>,
    legal_new_targets: Vec<TargetRef>,
    keep_is_distinct: Vec<bool>,
    runs: Vec<Option<usize>>,
    /// The seats of each per-player fanout position; `None` for every other.
    fanout: Vec<Option<FanoutPosition>>,
    /// Whether the targets no position announced are interchangeable at a
    /// position (at a fanout position, those of one seat): nothing the validator
    /// evaluates across positions can tell them apart.
    interchangeable: Vec<bool>,
    components: Vec<Component>,
    validator_calls: Cell<usize>,
}

impl<'s> RetargetSearch<'s> {
    /// Build the search for the stack entry at `stack_entry_index`; `None`
    /// when it has no addressed position.
    pub(crate) fn for_stack_entry(state: &'s GameState, stack_entry_index: usize) -> Option<Self> {
        Self::for_entry(state, state.stack.get(stack_entry_index)?)
    }

    pub(crate) fn for_entry(state: &'s GameState, entry: &'s StackEntry) -> Option<Self> {
        if let StackEntryKind::KeywordAction { action } = &entry.kind {
            return Self::for_keyword_action(state, entry, action);
        }
        let pre = entry.ability()?;
        let bindings = chain_retarget_slots(pre);
        if bindings.is_empty() {
            return None;
        }
        let trigger_context = Some(crate::game::targeting::StackTriggerContext::for_entry(
            state, entry,
        ));
        let slot_pools = crate::game::effects::change_targets::derive_slot_pools(
            state,
            entry,
            pre,
            &bindings,
            trigger_context,
        );
        let mut legal_new_targets: Vec<TargetRef> = Vec::new();
        for target in slot_pools.iter().flatten() {
            if !legal_new_targets.contains(target) {
                legal_new_targets.push(target.clone());
            }
        }
        let slots: Vec<RetargetSlotAddress> = bindings
            .iter()
            .map(|binding| binding.address.clone())
            .collect();
        let current_targets = bindings
            .iter()
            .map(|binding| binding.current.clone())
            .collect();
        let keep_is_distinct = retarget_keep_is_distinct(state, pre, &slots);
        let runs: Vec<Option<usize>> = bindings.iter().map(|binding| binding.run).collect();
        let fanout = fanout_positions_of_bindings(
            state,
            pre,
            &bindings,
            retarget_pool_controller(state, entry, pre),
            trigger_context,
        );

        // CR 115.7e: the coupling graph — runs, earlier-target exclusions,
        // and declared-slot reads.
        let n = bindings.len();
        let declared = declared_position_addresses(pre);
        let position_of_declared = |slot: usize| -> Option<usize> {
            let address = declared.get(slot)?.as_ref()?;
            slots.iter().position(|candidate| candidate == address)
        };
        let deps: Vec<RetargetDeps> = bindings
            .iter()
            .map(|binding| match &binding.enforcement {
                SlotEnforcement::Filtered(filter) => retarget_dependencies(filter),
                SlotEnforcement::Legacy => RetargetDeps::Independent,
            })
            .collect();
        let combined = deps.contains(&RetargetDeps::AllPositions);
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(parent: &mut [usize], x: usize) -> usize {
            let mut root = x;
            while parent[root] != root {
                root = parent[root];
            }
            parent[x] = root;
            root
        }
        let union = |parent: &mut Vec<usize>, a: usize, b: usize| {
            let (ra, rb) = (find(parent, a), find(parent, b));
            if ra != rb {
                parent[ra] = rb;
            }
        };
        let mut dependent = vec![false; n];
        for i in 0..n {
            if combined {
                union(&mut parent, i, 0);
                dependent[i] = true;
                continue;
            }
            for j in 0..i {
                if runs[i].is_some() && runs[i] == runs[j] {
                    union(&mut parent, i, j);
                }
            }
            if bindings[i].excludes_earlier_targets() {
                dependent[i] = true;
                for (j, earlier_dependent) in dependent[..i].iter_mut().enumerate() {
                    *earlier_dependent = true;
                    union(&mut parent, i, j);
                }
            }
            if let RetargetDeps::Slots(read) = &deps[i] {
                dependent[i] = true;
                for slot in read {
                    if let Some(j) = position_of_declared(*slot) {
                        dependent[j] = true;
                        union(&mut parent, i, j);
                    }
                }
            }
        }
        let mut components: Vec<Component> = Vec::new();
        let mut root_index: Vec<Option<usize>> = vec![None; n];
        for i in 0..n {
            let root = find(&mut parent, i);
            let k = *root_index[root].get_or_insert_with(|| {
                components.push(Component {
                    positions: Vec::new(),
                    solver: ComponentSolver::Search,
                });
                components.len() - 1
            });
            components[k].positions.push(i);
        }
        // CR 601.2c: a group restriction ("controlled by the same player") reads
        // every target of the chain.
        let interchangeable = (0..n)
            .map(|i| !dependent[i] && pre.target_constraints.is_empty())
            .collect();
        let mut search = RetargetSearch {
            state,
            entry,
            current_targets,
            slots,
            slot_pools,
            legal_new_targets,
            keep_is_distinct,
            runs,
            fanout,
            interchangeable,
            components,
            validator_calls: Cell::new(0),
        };
        for k in 0..search.components.len() {
            let positions = &search.components[k].positions;
            let pure_run = positions.len() > 1
                && positions
                    .iter()
                    .all(|&i| !dependent[i] || search.fanout[i].is_some())
                && positions.iter().all(|&i| {
                    search.runs[i].is_some() && search.runs[i] == search.runs[positions[0]]
                });
            let announced: Vec<Option<MatchKey>> = positions
                .iter()
                .map(|&i| search.match_key(i, &None))
                .collect();
            let all_different = announced.iter().enumerate().all(|(a, x)| {
                x.as_ref().is_some_and(|x| {
                    announced[..a]
                        .iter()
                        .flatten()
                        .all(|earlier| !x.collides(earlier))
                })
            });
            search.components[k].solver = if pure_run && all_different {
                ComponentSolver::Matching
            } else {
                ComponentSolver::Search
            };
        }
        Some(search)
    }

    fn for_keyword_action(
        state: &'s GameState,
        entry: &'s StackEntry,
        action: &KeywordAction,
    ) -> Option<Self> {
        match action {
            KeywordAction::Equip {
                equipment,
                target_creature,
            } => {
                let source = keywords::protection_source(
                    state,
                    Some(equipment.object_id),
                    Some(equipment.incarnation),
                );
                let legal_new_targets: Vec<_> = state
                    .battlefield
                    .iter()
                    .filter_map(|id| state.objects.get(id))
                    .map(ObjectIncarnationRef::from_object)
                    .filter(|&pin| {
                        targeting::equip_target_is_legal(
                            state,
                            pin,
                            entry.controller,
                            *equipment,
                            source,
                        )
                    })
                    .map(|pin| TargetRef::Object(pin.object_id))
                    .collect();

                Some(Self {
                    state,
                    entry,
                    current_targets: vec![TargetRef::Object(target_creature.object_id)],
                    slots: vec![RetargetSlotAddress {
                        path: Vec::new(),
                        slot: 0,
                    }],
                    slot_pools: vec![legal_new_targets.clone()],
                    legal_new_targets,
                    keep_is_distinct: vec![!target_creature.is_current(state)],
                    runs: vec![None],
                    fanout: vec![None],
                    interchangeable: vec![false],
                    components: vec![Component {
                        positions: vec![0],
                        solver: ComponentSolver::Search,
                    }],
                    validator_calls: Cell::new(0),
                })
            }
            // CR 702.122a + CR 702.171a + CR 702.184a: these pay costs with
            // creatures and declare no targets.
            KeywordAction::Crew { .. }
            | KeywordAction::Saddle { .. }
            | KeywordAction::Station { .. } => None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn slots(&self) -> &[RetargetSlotAddress] {
        &self.slots
    }

    pub(crate) fn current_targets(&self) -> &[TargetRef] {
        &self.current_targets
    }

    pub(crate) fn slot_pools(&self) -> &[Vec<TargetRef>] {
        &self.slot_pools
    }

    /// The number of whole-vector validator calls made so far (measurement).
    #[cfg(test)]
    pub(crate) fn validator_calls(&self) -> usize {
        self.validator_calls.get()
    }

    /// The number of components, and how many use matching (measurement).
    #[cfg(test)]
    pub(crate) fn component_census(&self) -> (usize, usize) {
        (
            self.components.len(),
            self.components
                .iter()
                .filter(|component| component.solver == ComponentSolver::Matching)
                .count(),
        )
    }

    /// Validate the whole pick vector against the copied payload's targeting authority.
    pub(crate) fn validate(
        &self,
        picks: &[RetargetPick],
    ) -> Result<RetargetCompletion, EngineError> {
        self.validator_calls.set(self.validator_calls.get() + 1);
        if let StackEntryKind::KeywordAction {
            action: KeywordAction::Equip {
                target_creature, ..
            },
        } = &self.entry.kind
        {
            // CR 707.10c + CR 400.7: keeping preserves the old pin even if it
            // is illegal. Choosing a legal replacement captures its current incarnation.
            let pin = match picks {
                [None] => *target_creature,
                [Some(target @ TargetRef::Object(id))]
                    if self.legal_new_targets.contains(target) =>
                {
                    ObjectIncarnationRef::from_object(&self.state.objects[id])
                }
                _ => {
                    return Err(EngineError::InvalidAction(
                        "Illegal Equip retarget".to_string(),
                    ))
                }
            };
            return Ok(RetargetCompletion::EquipTarget(pin));
        }
        validate_retarget_submission(
            self.state,
            self.entry,
            &RetargetProposal {
                scope: &RetargetScope::All,
                current_targets: &self.current_targets,
                slots: &self.slots,
                slot_pools: &self.slot_pools,
                legal_new_targets: &self.legal_new_targets,
                new_targets: picks,
            },
        )
        .map(|ability| RetargetCompletion::Ability(Box::new(ability)))
    }

    /// W1: the seed — keep every target — confirmed by the validator.
    pub(crate) fn confirm_seed(&self) -> Result<(), EngineError> {
        self.validate(&vec![None; self.len()]).map(|_| ())
    }

    /// The picks a position can take: keep, then each pool member, skipping a
    /// re-choice of the announced object that is not a distinct election.
    fn candidates(&self, position: usize) -> Vec<RetargetPick> {
        let mut out = vec![None];
        for target in self.slot_pools.get(position).into_iter().flatten() {
            if self.current_targets.get(position) == Some(target)
                && !self
                    .keep_is_distinct
                    .get(position)
                    .copied()
                    .unwrap_or(false)
            {
                continue;
            }
            out.push(Some(target.clone()));
        }
        out
    }

    /// The picks an undecided position needs to try for a completion. At an
    /// interchangeable position the targets of one run differ (CR 115.3), so no
    /// more of those no position announced are needed than there are positions.
    /// At a fanout one of them serves for its seat: another position could name
    /// it only by filling that seat itself. Without one, each announced object
    /// of the seat is tried, since the position that announced it may keep it.
    fn completing_candidates(&self, position: usize) -> Vec<RetargetPick> {
        let picks = self.candidates(position);
        if !self.interchangeable[position] {
            return picks;
        }
        let (announced, free): (Vec<_>, Vec<_>) = picks
            .into_iter()
            .flatten()
            .partition(|target| self.current_targets.contains(target));
        if self.fanout[position].is_none() {
            return std::iter::once(None)
                .chain(free.into_iter().take(self.len()).map(Some))
                .chain(announced.into_iter().map(Some))
                .collect();
        }
        let mut seats: Vec<MatchKey> = Vec::new();
        let mut out = vec![None];
        for target in free {
            let pick = Some(target);
            match self.match_key(position, &pick) {
                Some(seat) if !seats.contains(&seat) => {
                    seats.push(seat);
                    out.push(pick);
                }
                Some(_) | None => {}
            }
        }
        for target in announced {
            let pick = Some(target);
            if self
                .match_key(position, &pick)
                .is_some_and(|seat| !seats.contains(&seat))
            {
                out.push(pick);
            }
        }
        out
    }

    fn changed(&self, position: usize, pick: &RetargetPick) -> bool {
        retarget_positions_changed(
            self.state,
            self.entry
                .ability()
                .expect("coupled positions belong to an ordinary ability"),
            std::slice::from_ref(&self.slots[position]),
            std::slice::from_ref(pick),
        )
        .first()
        .copied()
        .unwrap_or(false)
    }

    fn identity(&self, position: usize, pick: &RetargetPick) -> OccurrenceIdentity {
        let changed = self.changed(position, pick);
        retarget_final_identities(
            self.state,
            self.entry
                .ability()
                .expect("coupled positions belong to an ordinary ability"),
            std::slice::from_ref(&self.slots[position]),
            std::slice::from_ref(pick),
            &[changed],
        )
        .pop()
        .expect("one identity per position")
    }

    /// What `pick` takes from the other positions of its run; `None` for a
    /// fanout target that belongs to no player of the population.
    fn match_key(&self, position: usize, pick: &RetargetPick) -> Option<MatchKey> {
        match &self.fanout[position] {
            Some(fanout) => {
                let new_target = pick.as_ref().filter(|_| self.changed(position, pick));
                fanout.seat_after(new_target).map(MatchKey::Seat)
            }
            None => Some(MatchKey::Object(self.identity(position, pick))),
        }
    }

    /// W2 (CR 115.3 + CR 115.7e): whether two positions' picks are an
    /// admissible pair — different runs, both unchanged, or different objects
    /// (for different players in a fanout).
    fn pair_admissible(
        &self,
        a: usize,
        pick_a: &RetargetPick,
        b: usize,
        pick_b: &RetargetPick,
    ) -> bool {
        if self.runs[a].is_none() || self.runs[a] != self.runs[b] {
            return true;
        }
        if !self.changed(a, pick_a) && !self.changed(b, pick_b) {
            return true;
        }
        if self
            .identity(a, pick_a)
            .same_object(&self.identity(b, pick_b))
        {
            return false;
        }
        match (self.match_key(a, pick_a), self.match_key(b, pick_b)) {
            (Some(key_a), Some(key_b)) => !key_a.collides(&key_b),
            (None, _) | (_, None) => false,
        }
    }

    /// Validate `assignment` with every other position kept.
    fn locally_accepted(&self, assignment: &[(usize, RetargetPick)]) -> bool {
        let mut picks = vec![None; self.len()];
        for (position, pick) in assignment {
            picks[*position] = pick.clone();
        }
        self.validate(&picks).is_ok()
    }

    fn solve_component(
        &self,
        k: usize,
        fixed: &[Option<RetargetPick>],
    ) -> Option<Vec<(usize, RetargetPick)>> {
        let component = &self.components[k];
        if component.solver == ComponentSolver::Matching {
            // Every legal completion of such a run is an all-different
            // matching, so a failed matching is conclusive and never escalates
            // to search. Only a matching the validator refuses locally falls
            // back to search.
            let assignment = self.solve_matching(&component.positions, fixed)?;
            if self.locally_accepted(&assignment) {
                return Some(assignment);
            }
        }
        self.solve_search(&component.positions, fixed)
    }

    /// Augmenting-path bipartite matching of positions to their match keys.
    fn solve_matching(
        &self,
        positions: &[usize],
        fixed: &[Option<RetargetPick>],
    ) -> Option<Vec<(usize, RetargetPick)>> {
        let options: Vec<Vec<(RetargetPick, MatchKey)>> = positions
            .iter()
            .map(|&position| {
                let picks = match fixed.get(position).cloned().flatten() {
                    Some(pick) => vec![pick],
                    None => self.completing_candidates(position),
                };
                picks
                    .into_iter()
                    .filter_map(|pick| {
                        let key = self.match_key(position, &pick)?;
                        Some((pick, key))
                    })
                    .collect()
            })
            .collect();
        let mut keys: Vec<MatchKey> = Vec::new();
        for (_, key) in options.iter().flatten() {
            if !keys.iter().any(|known| known.collides(key)) {
                keys.push(key.clone());
            }
        }
        let key_of = |key: &MatchKey| {
            keys.iter()
                .position(|known| known.collides(key))
                .expect("every option has a key")
        };
        let edges: Vec<Vec<(usize, usize)>> = options
            .iter()
            .map(|option| {
                option
                    .iter()
                    .enumerate()
                    .map(|(choice, (_, key))| (key_of(key), choice))
                    .collect()
            })
            .collect();
        let mut owner: Vec<Option<(usize, usize)>> = vec![None; keys.len()];
        fn augment(
            left: usize,
            edges: &[Vec<(usize, usize)>],
            owner: &mut [Option<(usize, usize)>],
            seen: &mut [bool],
        ) -> bool {
            for &(key, choice) in &edges[left] {
                if seen[key] {
                    continue;
                }
                seen[key] = true;
                let free = match owner[key] {
                    None => true,
                    Some((other, _)) => augment(other, edges, owner, seen),
                };
                if free {
                    owner[key] = Some((left, choice));
                    return true;
                }
            }
            false
        }
        for left in 0..positions.len() {
            let mut seen = vec![false; keys.len()];
            if !augment(left, &edges, &mut owner, &mut seen) {
                return None;
            }
        }
        let mut assignment: Vec<(usize, RetargetPick)> = owner
            .iter()
            .flatten()
            .map(|&(left, choice)| (positions[left], options[left][choice].0.clone()))
            .collect();
        assignment.sort_by_key(|(position, _)| *position);
        Some(assignment)
    }

    /// Validator-checked depth-first search over the undecided positions.
    fn solve_search(
        &self,
        positions: &[usize],
        fixed: &[Option<RetargetPick>],
    ) -> Option<Vec<(usize, RetargetPick)>> {
        let mut assignment: Vec<(usize, RetargetPick)> = positions
            .iter()
            .filter_map(|&position| {
                fixed
                    .get(position)
                    .cloned()
                    .flatten()
                    .map(|pick| (position, pick))
            })
            .collect();
        let open: Vec<usize> = positions
            .iter()
            .copied()
            .filter(|&position| fixed.get(position).cloned().flatten().is_none())
            .collect();
        if self.search(&open, &mut assignment) {
            assignment.sort_by_key(|(position, _)| *position);
            Some(assignment)
        } else {
            None
        }
    }

    fn search(&self, open: &[usize], assignment: &mut Vec<(usize, RetargetPick)>) -> bool {
        let Some((&position, rest)) = open.split_first() else {
            return self.locally_accepted(assignment);
        };
        for pick in self.completing_candidates(position) {
            let admissible = assignment.iter().all(|(other, other_pick)| {
                self.pair_admissible(position, &pick, *other, other_pick)
            });
            if !admissible {
                continue;
            }
            assignment.push((position, pick));
            if self.search(rest, assignment) {
                return true;
            }
            assignment.pop();
        }
        false
    }

    /// CR 115.7e: a complete pick vector extending `prefix` that the validator
    /// accepts, or `None` when none exists.
    pub(crate) fn completion(&self, prefix: &[RetargetPick]) -> Option<Vec<RetargetPick>> {
        // W2 (CR 115.3): a decided prefix that already names one object twice
        // inside a run (with a changed position) has no completion; no search
        // over the open positions can repair a fixed pair.
        let decided = &prefix[..prefix.len().min(self.len())];
        for (a, pick_a) in decided.iter().enumerate() {
            for (b, pick_b) in decided[..a].iter().enumerate() {
                if !self.pair_admissible(a, pick_a, b, pick_b) {
                    return None;
                }
            }
        }
        let mut fixed: Vec<Option<RetargetPick>> = vec![None; self.len()];
        for (position, pick) in prefix.iter().enumerate().take(self.len()) {
            fixed[position] = Some(pick.clone());
        }
        let mut picks: Vec<RetargetPick> = vec![None; self.len()];
        for k in 0..self.components.len() {
            for (position, pick) in self.solve_component(k, &fixed)? {
                picks[position] = pick;
            }
        }
        if self.validate(&picks).is_ok() {
            return Some(picks);
        }
        // Exact combined fallback: one search over every open position.
        let all: Vec<usize> = (0..self.len()).collect();
        let assignment = self.solve_search_whole(&all, &fixed)?;
        let mut picks: Vec<RetargetPick> = vec![None; self.len()];
        for (position, pick) in assignment {
            picks[position] = pick;
        }
        Some(picks)
    }

    fn solve_search_whole(
        &self,
        positions: &[usize],
        fixed: &[Option<RetargetPick>],
    ) -> Option<Vec<(usize, RetargetPick)>> {
        // `locally_accepted` keeps every unassigned position, so with every
        // position assigned it is the whole-vector validator.
        self.solve_search(positions, fixed)
    }

    /// The picks offered at position `prefix.len()`.
    pub(crate) fn offered(&self, prefix: &[RetargetPick]) -> OfferedPicks {
        let position = prefix.len();
        if position >= self.len() {
            return OfferedPicks::default();
        }
        let mut offered = OfferedPicks::default();
        for pick in self.candidates(position) {
            let mut extended = prefix.to_vec();
            extended.push(pick.clone());
            if self.completion(&extended).is_some() {
                match pick {
                    None => offered.can_keep = true,
                    Some(target) => offered.alternatives.push(target),
                }
            }
        }
        offered
    }

    /// CR 115.7e: for each position, the targets a prompt that asks for every
    /// position at once offers there: those some legal final set holds. A target
    /// that needs another position to change stays on offer when it can change.
    ///
    /// A position whose target another one reads (Dwell on the Past: "target
    /// player" and cards "from their graveyard") or that shares a group
    /// restriction keeps its whole pool. Deciding those takes a search over every
    /// combination of targets, and the reducer judges the answer.
    pub(crate) fn completable_pools(&self) -> Vec<Vec<TargetRef>> {
        let equivalent = self.equivalent_positions();
        let mut known: Vec<((usize, TargetClass), bool)> = Vec::new();
        (0..self.len())
            .map(|position| {
                let pool = &self.slot_pools[position];
                if !self.interchangeable[position] {
                    return pool.clone();
                }
                pool.iter()
                    .filter(|&target| {
                        let class = (
                            equivalent[position],
                            self.target_class(position, target, &equivalent),
                        );
                        if let Some(&(_, answer)) = known.iter().find(|(known, _)| *known == class)
                        {
                            return answer;
                        }
                        let answer = self.completable(position, target);
                        known.push((class, answer));
                        answer
                    })
                    .cloned()
                    .collect()
            })
            .collect()
    }

    /// For each position, the first one the validator cannot tell it from. In a
    /// run of different targets with one pool, two positions can trade places
    /// together with the targets they announced when both of those are in the
    /// pool or neither is, both are still the announced object or neither is, and
    /// no other position announced either. Every other position stands for itself.
    fn equivalent_positions(&self) -> Vec<usize> {
        let mut equivalent: Vec<usize> = (0..self.len()).collect();
        for component in &self.components {
            let positions = &component.positions;
            let pool = &self.slot_pools[positions[0]];
            let one_pool = component.solver == ComponentSolver::Matching
                && positions.iter().all(|&position| {
                    self.fanout[position].is_none() && self.slot_pools[position] == *pool
                });
            if !one_pool {
                continue;
            }
            let mut kinds: Vec<((bool, bool), usize)> = Vec::new();
            for &position in positions {
                let announced = &self.current_targets[position];
                let announced_once = positions
                    .iter()
                    .filter(|&&other| self.current_targets[other] == *announced)
                    .count()
                    == 1;
                if !announced_once {
                    continue;
                }
                let kind = (pool.contains(announced), self.keep_is_distinct[position]);
                match kinds.iter().find(|(known, _)| *known == kind) {
                    Some(&(_, first)) => equivalent[position] = first,
                    None => kinds.push((kind, position)),
                }
            }
        }
        equivalent
    }

    fn target_class(
        &self,
        position: usize,
        target: &TargetRef,
        equivalent: &[usize],
    ) -> TargetClass {
        if self.current_targets[position] == *target {
            return TargetClass::Own;
        }
        let announcer = self.component_of(position).and_then(|k| {
            self.components[k]
                .positions
                .iter()
                .find(|&&other| self.current_targets[other] == *target)
        });
        match announcer {
            Some(&other) => TargetClass::Announced(equivalent[other]),
            None => TargetClass::Free(
                self.fanout[position]
                    .as_ref()
                    .and_then(|fanout| fanout.seat_after(Some(target))),
            ),
        }
    }

    fn component_of(&self, position: usize) -> Option<usize> {
        self.components
            .iter()
            .position(|component| component.positions.contains(&position))
    }

    /// Whether some legal final set holds `target` at the interchangeable
    /// `position`. Only its own component is searched: nothing the validator
    /// evaluates joins it to the others, so they can be kept (W3).
    fn completable(&self, position: usize, target: &TargetRef) -> bool {
        let pick = Some(target.clone());
        if self.locally_accepted(&[(position, pick.clone())]) {
            return true;
        }
        let mut fixed: Vec<Option<RetargetPick>> = vec![None; self.len()];
        fixed[position] = Some(pick);
        self.component_of(position)
            .is_some_and(|k| self.solve_component(k, &fixed).is_some())
    }

    /// CR 707.10c: keeping every remaining target completes.
    pub(crate) fn can_keep_rest(&self, prefix: &[RetargetPick]) -> bool {
        let mut picks = prefix.to_vec();
        picks.resize(self.len(), None);
        self.validate(&picks).is_ok()
    }

    /// Whether `pick` at position `prefix.len()` is answerable.
    pub(crate) fn admits(&self, prefix: &[RetargetPick], pick: &RetargetPick) -> bool {
        let mut extended = prefix.to_vec();
        extended.push(pick.clone());
        self.completion(&extended).is_some()
    }
}

#[cfg(test)]
#[path = "retarget_completion_tests.rs"]
mod tests;

/// CR 701.3a: P23 (retarget half) — the filter-matched host axis reads the
/// parent referent, so a retarget completion compares all positions.
#[cfg(test)]
mod attached_set_retarget_tests {
    use super::*;
    use crate::types::ability::{AttachmentReferent, FilterProp, TargetFilter};

    #[test]
    fn p23_host_attachment_deps_are_all_positions() {
        let prop = FilterProp::AttachedTo {
            to: AttachmentReferent::Host {
                filter: Box::new(TargetFilter::ParentTarget),
            },
        };
        assert_eq!(filter_prop_deps(&prop), RetargetDeps::AllPositions);
        assert!(!AttachmentReferent::Host {
            filter: Box::new(TargetFilter::ParentTarget)
        }
        .reads_declared_slot());
        assert!(AttachmentReferent::DeclaredTarget { slot: 0 }.reads_declared_slot());
    }

    /// CR 109.5: "you don't control" reads no target, so its slot is completed on its own.
    #[test]
    fn you_dont_control_reads_no_other_target() {
        let prop = FilterProp::not_controlled_by_you();
        assert_eq!(filter_prop_deps(&prop), RetargetDeps::Independent);
    }

    /// CR 115.7e: a target subject reads the final target set, in either form, and
    /// a `Source` subject reads none of it. No board reaches the `AnaphoricTarget`
    /// row: the arm runs only for a slot's filter, and a slot filter with this
    /// subject has no legal target at announcement.
    #[test]
    fn combat_relation_subject_decides_retarget_dependencies() {
        for (subject, deps) in [
            (
                CombatRelationSubject::AnaphoricTarget,
                RetargetDeps::AllPositions,
            ),
            (
                CombatRelationSubject::ParentTarget,
                RetargetDeps::AllPositions,
            ),
            (CombatRelationSubject::Source, RetargetDeps::Independent),
        ] {
            let prop = FilterProp::CombatRelation {
                relation: crate::types::ability::CombatRelation::BlockPairing {
                    direction: crate::types::ability::BlockPairDirection::Either,
                    scope: Some(crate::types::ability::CombatHistoryScope::ThisTurn),
                },
                subject,
            };
            assert_eq!(filter_prop_deps(&prop), deps, "{subject:?}");
        }
    }
}
