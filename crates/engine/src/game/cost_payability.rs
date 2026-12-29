//! CR 118.3 + CR 601.2h: Cost-payability pre-gate.
//!
//! A single predicate over `AbilityCost` that answers "can this cost be paid
//! right now, given the current game state?" — CR 118.3 ("A player can't pay a
//! cost without having the necessary resources to pay it fully") and CR 601.2h
//! ("Partial payments are not allowed. Unpayable costs can't be paid"). It
//! covers costs that require the player to *choose an object* where no legal
//! object exists, and hard resource checks (life, energy, counters). (The prior
//! attribution to CR 601.2b was wrong: 601.2b is modal/X *announcement*, not
//! resource payability.)
//!
//! This is the authoritative gate consulted before:
//!   - Offering an `OptionalCostChoice` prompt (if unpayable, the prompt is skipped).
//!   - Paying a `Required` additional cost (if unpayable, the spell cannot be cast).
//!   - Choosing which `AdditionalCost::Choice` branches to offer (a sole payable
//!     branch that pays no life is applied without a prompt).
//!   - Activating an ability whose cost requires a choice-of-object.
//!
//! The predicate is pure: it reads `&GameState` and never mutates. Delegate to
//! existing eligibility helpers in sibling modules rather than reimplementing
//! the enumerations.

use crate::game::object_reads::Reader;
use crate::types::ability::{
    is_variable_remove_counter_cost_count, AbilityCost, CardSelectionMode,
    ChosenCardsToLibraryCost, Comparator, CostObjectCount, CounterCostSelection, DiscardSelfScope,
    FilterProp, NinjutsuVariant, PlayerFilter, PlayerRecipientCost, QuantityExpr, QuantityRef,
    SacrificeCost, SacrificeRequirement, SharedQuality, SpellEffectCost, TapCreaturesAggregateStat,
    TapCreaturesRequirement, TapStateChange, TargetFilter, TypedFilter, EXILE_COST_ANY_NUMBER,
    EXILE_COST_X,
};
use crate::types::game_state::{CostResume, PayCostKind, WaitingFor};
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;
use crate::types::GameState;

use self::SpellCostSupport::{Supported, Unsupported};
use super::filter::{matches_target_filter, matches_target_filter_in_owner_zone, FilterContext};
use super::mana_abilities::ManaActivationPurpose;

fn is_x_mana_value_constraint(prop: &FilterProp) -> bool {
    matches!(
        prop,
        FilterProp::Cmc {
            comparator: Comparator::EQ,
            value: QuantityExpr::Ref {
                qty: QuantityRef::Variable { name },
            },
        } if name == "X"
    )
}

/// True when a cost filter contains a variable mana-value equality.
pub(crate) fn target_filter_has_x_mana_value_constraint(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf.properties.iter().any(is_x_mana_value_constraint),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters
                .iter()
                .any(target_filter_has_x_mana_value_constraint)
        }
        TargetFilter::Not { filter } | TargetFilter::TrackedSetFiltered { filter, .. } => {
            target_filter_has_x_mana_value_constraint(filter)
        }
        // A recursive carrier, not a leaf — see
        // `player_filter_has_x_mana_value_constraint`.
        TargetFilter::PlayerMatching { player } => {
            player_filter_has_x_mana_value_constraint(player)
        }
        TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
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
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — carries no
        // pitch-bound X.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        // CR 201.5a: a granter self-ref carries no pitch-bound X.
        | TargetFilter::GrantingObject { .. }
        // CR 608.2c: source-relative object ref carries no pitch-bound X.
        | TargetFilter::OriginalSource
        | TargetFilter::AllPlayers => false,
    }
}

/// `TargetFilter::PlayerMatching` is a recursive carrier, not a leaf —
/// its nested `PlayerFilter` graph can hold object populations that themselves
/// carry an `X` mana-value constraint ("a player who controls a permanent with
/// mana value X"). Treating it as a leaf let such a constraint survive
/// pre-announcement, when `X` is not yet chosen.
///
/// `ability_scan::scan_player_filter` is the reference traversal. This mirrors
/// its reach over nested `TargetFilter`s and the `AllExcept` chain, and stops
/// where the enclosing walker stops — neither descends into `QuantityExpr`.
fn player_filter_has_x_mana_value_constraint(player: &PlayerFilter) -> bool {
    match player {
        PlayerFilter::AllExcept { exclude, .. } => {
            player_filter_has_x_mana_value_constraint(exclude)
        }
        PlayerFilter::AnyOf { filters } => filters
            .iter()
            .any(player_filter_has_x_mana_value_constraint),
        PlayerFilter::OpponentDealtDamage { source, .. } => source
            .as_deref()
            .is_some_and(target_filter_has_x_mana_value_constraint),
        PlayerFilter::ControlsCount { filter, .. }
        | PlayerFilter::TrackedSetPossessor { filter, .. } => {
            target_filter_has_x_mana_value_constraint(filter)
        }
        // Player-identity roles, ledger reads, and the quantity-comparison axis
        // name no object population this walker descends into.
        PlayerFilter::Controller
        | PlayerFilter::Opponent
        | PlayerFilter::DefendingPlayer
        | PlayerFilter::OpponentLostLife
        | PlayerFilter::OpponentGainedLife
        | PlayerFilter::HasLostTheGame
        | PlayerFilter::OpponentAttacked { .. }
        | PlayerFilter::OpponentAttackingEnchantedPlayer
        | PlayerFilter::All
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
        | PlayerFilter::ParentObjectTargetOwner
        | PlayerFilter::GrantingObjectCaster
        | PlayerFilter::TargetPlayer
        | PlayerFilter::DeclaredPlayers { .. }
        | PlayerFilter::PlayerAttribute { .. }
        | PlayerFilter::ChosenPlayer { .. } => false,
    }
}

/// Rewriting counterpart of [`player_filter_has_x_mana_value_constraint`]:
/// rebuilds the nested populations with their `X` mana-value constraints
/// rewritten as [`rewrite_x_mana_value_constraint`] says, leaving every other
/// axis untouched.
fn rewrite_x_mana_value_constraint_player(
    player: &PlayerFilter,
    announced_x: Option<u32>,
) -> PlayerFilter {
    match player {
        PlayerFilter::AllExcept { exclude, relation } => PlayerFilter::AllExcept {
            exclude: Box::new(rewrite_x_mana_value_constraint_player(exclude, announced_x)),
            relation: *relation,
        },
        PlayerFilter::AnyOf { filters } => PlayerFilter::AnyOf {
            filters: filters
                .iter()
                .map(|f| rewrite_x_mana_value_constraint_player(f, announced_x))
                .collect(),
        },
        PlayerFilter::OpponentDealtDamage {
            window,
            source,
            kind,
            min_sources,
            relation,
        } => PlayerFilter::OpponentDealtDamage {
            window: *window,
            source: source
                .as_deref()
                .map(|s| Box::new(rewrite_x_mana_value_constraint(s, announced_x))),
            kind: *kind,
            min_sources: *min_sources,
            relation: *relation,
        },
        PlayerFilter::ControlsCount {
            filter,
            count,
            relation,
            comparator,
        } => PlayerFilter::ControlsCount {
            filter: rewrite_x_mana_value_constraint(filter, announced_x),
            count: count.clone(),
            relation: *relation,
            comparator: *comparator,
        },
        PlayerFilter::TrackedSetPossessor {
            filter,
            relation,
            possession,
            caused_by,
        } => PlayerFilter::TrackedSetPossessor {
            filter: rewrite_x_mana_value_constraint(filter, announced_x),
            relation: *relation,
            possession: *possession,
            caused_by: *caused_by,
        },
        // No nested object population to rewrite.
        other => other.clone(),
    }
}

/// Drops every `X` mana-value equality from a cost filter.
pub(crate) fn relax_x_mana_value_constraint(filter: &TargetFilter) -> TargetFilter {
    rewrite_x_mana_value_constraint(filter, None)
}

/// CR 107.3a + CR 601.2b: once X is announced, every `X` mana-value equality in
/// a cost filter asks for exactly that mana value.
pub(crate) fn bind_x_mana_value_constraint(filter: &TargetFilter, x: u32) -> TargetFilter {
    rewrite_x_mana_value_constraint(filter, Some(x))
}

/// Rebuilds a cost filter with each `X` mana-value equality dropped (`None`: X
/// is not announced yet) or fixed at the announced value (`Some`).
fn rewrite_x_mana_value_constraint(
    filter: &TargetFilter,
    announced_x: Option<u32>,
) -> TargetFilter {
    match filter {
        TargetFilter::Typed(tf) => TargetFilter::Typed(TypedFilter {
            properties: tf
                .properties
                .iter()
                .filter_map(|p| {
                    if !is_x_mana_value_constraint(p) {
                        return Some(p.clone());
                    }
                    announced_x.map(|x| FilterProp::Cmc {
                        comparator: Comparator::EQ,
                        value: QuantityExpr::Fixed {
                            value: i32::try_from(x).unwrap_or(i32::MAX),
                        },
                    })
                })
                .collect(),
            ..tf.clone()
        }),
        TargetFilter::ExiledCardByIndex { .. } => filter.clone(),
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters.iter().map(|f| rewrite_x_mana_value_constraint(f, announced_x)).collect(),
        },
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters.iter().map(|f| rewrite_x_mana_value_constraint(f, announced_x)).collect(),
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(rewrite_x_mana_value_constraint(filter, announced_x)),
        },
        TargetFilter::TrackedSetFiltered {
            id,
            filter,
            caused_by,
        } => TargetFilter::TrackedSetFiltered {
            id: *id,
            filter: Box::new(rewrite_x_mana_value_constraint(filter, announced_x)),
            caused_by: *caused_by,
        },
        // Rewrite the nested populations too, or an `X` constraint
        // inside "a player who controls ..." survives cost pre-announcement.
        TargetFilter::PlayerMatching { player } => TargetFilter::PlayerMatching {
            player: Box::new(rewrite_x_mana_value_constraint_player(player, announced_x)),
        },
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::Player
        | TargetFilter::Controller
        | TargetFilter::SourceController
        | TargetFilter::Opponent
        | TargetFilter::SelfRef
        | TargetFilter::SourceOrPaired
        | TargetFilter::StackAbility { .. }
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
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        // CR 108.3 + CR 508.1d: per-member owner anchor — no X constraint to
        // rewrite, identity like the neighboring anchors.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::SourceChosenPlayer
        | TargetFilter::OriginalController
        | TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::AttackedPlayerOrPlaneswalker
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        // CR 201.5a: no pitch-bound X constraint to rewrite.
        | TargetFilter::GrantingObject { .. }
        // CR 608.2c: source-relative object ref — nothing to rewrite.
        | TargetFilter::OriginalSource
        | TargetFilter::AllPlayers => filter.clone(),
    }
}

/// CR 107.3a + CR 601.2b: Before X is announced, relax its equality constraint
/// when checking which cards can pay a cost.
pub(crate) fn cost_filter_before_x_announcement(
    filter: Option<&TargetFilter>,
) -> Option<TargetFilter> {
    filter.map(|f| {
        if target_filter_has_x_mana_value_constraint(f) {
            relax_x_mana_value_constraint(f)
        } else {
            f.clone()
        }
    })
}

/// CR 118.3 + CR 601.2h + CR 701.9a: Joint payability of a cost's chosen
/// hand-discard legs ("discard an Island card and another card"). A per-leg
/// "enough eligible cards" check lets one physical card satisfy two legs, so
/// the cost is offered and then dead-ends mid-payment.
///
/// The engine pays legs in printed order (CR 601.2h permits any order), and the
/// player freely chooses which eligible cards each leg discards. The cost is
/// therefore jointly payable only when EVERY possible sequence of choices leaves
/// every later leg payable, so this fails closed for an order that lets an early,
/// less-restrictive leg take a card a later, more-restrictive leg needs
/// (`[Any, Island]` over hand `[Island, Forest]` is not payable;
/// `[Island, Any]` is). Only `Fixed` positive-count `Chosen` `FromHand` legs are
/// modeled; every other leg kind is ignored here and keeps its own per-leg gate.
pub(crate) fn discard_legs_jointly_payable(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    costs: &[AbilityCost],
) -> bool {
    let Some(player_state) = state.players.get(player.0 as usize) else {
        return true;
    };
    // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
    // activated ability).
    let ctx = FilterContext::from_source_with_controller(source, player)
        .with_granting_object(granting_object);
    let legs: Vec<(usize, Vec<ObjectId>)> = costs
        .iter()
        .filter_map(|cost| {
            let count = printed_order_discard_count(cost)?;
            let AbilityCost::Discard { filter, .. } = cost else {
                return None;
            };
            {
                let effective_filter = cost_filter_before_x_announcement(filter.as_ref());
                let eligible = player_state
                    .hand
                    .iter()
                    .copied()
                    .filter(|&id| {
                        id != source
                            && !super::casting::is_spell_being_cast(state, id)
                            && !super::casting::is_held_by_payment_probe(state, id)
                            && effective_filter
                                .as_ref()
                                .is_none_or(|f| matches_target_filter(state, id, f, &ctx))
                    })
                    .collect();
                Some((count, eligible))
            }
        })
        .collect();
    discard_legs_payable_for_every_choice(&legs, &[])
}

/// The legs [`discard_legs_jointly_payable`] models: a `Fixed` positive-count
/// `Chosen` `FromHand` discard, given as a direct child of the composite being
/// checked. Returns its count.
fn printed_order_discard_count(cost: &AbilityCost) -> Option<usize> {
    match cost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value },
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
            ..
        } if *value > 0 => Some(*value as usize),
        _ => None,
    }
}

/// Every choice of `count` cards for the first leg (from those not already
/// `used`) must leave the remaining legs payable.
fn discard_legs_payable_for_every_choice(
    legs: &[(usize, Vec<ObjectId>)],
    used: &[ObjectId],
) -> bool {
    let Some(((count, eligible), later)) = legs.split_first() else {
        return true;
    };
    let available: Vec<ObjectId> = eligible
        .iter()
        .copied()
        .filter(|id| !used.contains(id))
        .collect();
    if available.len() < *count {
        return false;
    }
    let mut picked = Vec::with_capacity(*count);
    every_combination_leaves_later_payable(&available, *count, 0, &mut picked, later, used)
}

fn every_combination_leaves_later_payable(
    available: &[ObjectId],
    count: usize,
    from: usize,
    picked: &mut Vec<ObjectId>,
    later: &[(usize, Vec<ObjectId>)],
    used: &[ObjectId],
) -> bool {
    if picked.len() == count {
        let mut now_used = used.to_vec();
        now_used.extend_from_slice(picked);
        return discard_legs_payable_for_every_choice(later, &now_used);
    }
    for index in from..available.len() {
        picked.push(available[index]);
        let ok = every_combination_leaves_later_payable(
            available,
            count,
            index + 1,
            picked,
            later,
            used,
        );
        picked.pop();
        if !ok {
            return false;
        }
    }
    true
}

/// Whether the payment step guides a composite cost's object-using legs, which
/// decides how much overlap between legs the pre-gate may accept. This is a
/// property of the payment pipeline, threaded explicitly by each caller; it is
/// not inferred from whether an ability index is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectLegPayment {
    /// The activated-ability pipeline: its cost dispatcher
    /// (`casting_costs::surface_next_unpaid_interactive_activation_cost`)
    /// offers each leg only the objects that still let every other unpaid leg
    /// be paid ([`restrict_activation_prompt_to_joint_payment`]). Two
    /// single-object legs may then share candidates; the dispatcher keeps the
    /// player on a joint assignment.
    GuidedActivation,
    /// Spell costs and mana-ability costs (both readiness and source planning):
    /// legs are prompted one at a time without that look-ahead, so two legs that
    /// could compete for one object fail closed. Resolution-time costs have
    /// their own authority (`costs::can_pay` in resolution scope) and don't
    /// read this.
    Unguided,
}

/// What the `source` of a priced cost is, threaded explicitly by each gate
/// entry point. It decides whether `source` can itself be chosen to pay the
/// cost from its own zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CostSourceRole {
    /// `source` is the spell whose cast is being priced. CR 601.2a: the card
    /// is moved to the stack before its costs are paid, so it can't pay them
    /// from the zone it is cast from, though it is still there while its cast
    /// is priced (before announcement, `casting::is_spell_being_cast` can't
    /// see it yet).
    SpellBeingCast,
    /// `source` is the object an activated ability belongs to, or an object
    /// offering a cost outside casting. CR 602.2a: only the ability is put on
    /// the stack; the object stays where it is.
    AbilitySource,
}

/// CR 118.1 + CR 614.12a: which zone population an exile cost leg may draw its
/// candidates from. Casting/activation costs use the payer's own zones; a
/// replacement cost is paid during resolution and may exile an unrestricted
/// card from any graveyard.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExileCostPopulation {
    PayerZones,
    ResolutionZones,
}

impl CostSourceRole {
    /// The spell whose cast is being priced, when `source` is one.
    pub(crate) fn spell_being_cast(self, source: ObjectId) -> Option<ObjectId> {
        match self {
            Self::SpellBeingCast => Some(source),
            Self::AbilitySource => None,
        }
    }
}

/// How many objects one object-using leg needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectLegDemand {
    /// Exactly this many distinct objects, chosen by the player.
    Exactly(usize),
    /// CR 701.9b + CR 601.2h: exactly this many distinct cards the game selects
    /// at random. CR 601.2h pays a random cost in its second group, after the
    /// costs without random elements, so the leg is payable when this many
    /// eligible cards remain once the chosen legs have taken theirs: the joint
    /// assignment reserves this many slots for it. The
    /// player can't steer which cards it takes, so it still fails closed when
    /// it shares a candidate with another leg under the overlap policy.
    AtRandom(usize),
    /// CR 107.3a + CR 601.2b + CR 601.2h: a count the player chooses, of at
    /// least this many objects: an X not yet announced (X=0 is legal), "any
    /// number", "one or more". The player can always choose the minimum, so
    /// the leg is payable when this many objects remain for it beside the
    /// other legs: the joint assignment reserves exactly the minimum. Once X is
    /// announced the leg is [`Self::Exactly`]. The activation overlap policy
    /// still fails closed when such a leg shares a candidate, since its prompt
    /// isn't narrowed to a joint completion. A "sacrifice all" leg also has a
    /// minimum of zero: it takes whatever the other legs leave.
    ChosenAtLeast(usize),
    /// CR 701.59a: cards with total mana value at least this much (collect
    /// evidence). It takes no slot.
    TotalManaValueAtLeast(u32),
    /// A count the joint model doesn't represent: an aggregate threshold, a
    /// dynamic quantity, or an unchosen `OneOf` branch. Such a leg may never
    /// compete with another leg for an object (it fails closed instead).
    Unmodeled,
}

impl ObjectLegDemand {
    /// How many distinct objects the joint assignment must reserve for the
    /// leg; `None` for a count the model can't represent.
    fn assignment_slots(self) -> Option<usize> {
        match self {
            Self::Exactly(count) | Self::AtRandom(count) | Self::ChosenAtLeast(count) => {
                Some(count)
            }
            Self::TotalManaValueAtLeast(_) | Self::Unmodeled => None,
        }
    }
}

/// CR 118.3 + CR 601.2h: one leg of a composite cost that is paid with chosen
/// objects the payment uses up (CR 701.21a sacrifice, CR 701.13a exile,
/// CR 701.9a discard, or a return to hand). An object used to pay one such leg
/// is gone (or has become a new object, CR 400.7) and can't pay another.
#[derive(Debug, Clone)]
struct ObjectCostLeg<'a> {
    leaf: &'a AbilityCost,
    demand: ObjectLegDemand,
    candidates: Vec<ObjectId>,
    coverage: ObjectLegCoverage,
}

/// Which check vouches for a leg that shares candidates with another leg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectLegCoverage {
    /// A direct child of the composite being checked that
    /// [`discard_legs_jointly_payable`] models
    /// ([`printed_order_discard_count`]). That check, run by the same authority
    /// over the same children, accepts only when every printed-order selection
    /// set leaves every later modeled discard leg payable.
    PrintedOrderDiscardSequence,
    /// Only the overlap policy and the assignment model cover this leg.
    AssignmentOnly,
}

/// The object-using leaf kinds, carrying exactly what their projection reads.
enum ObjectLegKind<'a> {
    Sacrifice(&'a SacrificeCost),
    Discard {
        count: &'a QuantityExpr,
        filter: Option<&'a TargetFilter>,
        selection: CardSelectionMode,
        self_scope: DiscardSelfScope,
    },
    Exile {
        count: u32,
        zone: Option<Zone>,
        filter: Option<&'a TargetFilter>,
    },
    PutIntoLibrary(ChosenCardsToLibraryCost<'a>),
    ReturnToHand {
        count: u32,
        filter: Option<&'a TargetFilter>,
    },
    ExileMaterials {
        materials: &'a TargetFilter,
    },
    ExileWithAggregate {
        filter: &'a TargetFilter,
        zone: Zone,
    },
    CollectEvidence {
        amount: u32,
    },
    Ninjutsu {
        variant: &'a NinjutsuVariant,
    },
}

/// One cost node, as the joint model sees it.
enum ObjectCostNode<'a> {
    /// `Composite`: every child is paid.
    AllOf(&'a [AbilityCost]),
    /// `OneOf`: one child is chosen later.
    OneOf(&'a [AbilityCost]),
    /// A leaf paid with chosen objects that the payment uses up.
    ObjectLeg(ObjectLegKind<'a>),
    /// A leaf that uses no object up: tapping, revealing, beholding, removing
    /// counters, unattaching and blighting choose objects without using them
    /// up, and mill is not a choice.
    NoObjectLeg,
}

/// The single classification authority for the joint model. Exhaustive, so a
/// new `AbilityCost` variant must be classified here, and an object-using kind
/// can't be classified without its projection data.
fn object_cost_node(cost: &AbilityCost) -> ObjectCostNode<'_> {
    match cost {
        AbilityCost::Composite { costs } => ObjectCostNode::AllOf(costs),
        AbilityCost::OneOf { costs } => ObjectCostNode::OneOf(costs),
        AbilityCost::Sacrifice(cost) => ObjectCostNode::ObjectLeg(ObjectLegKind::Sacrifice(cost)),
        AbilityCost::Discard {
            count,
            filter,
            selection,
            self_scope,
        } => ObjectCostNode::ObjectLeg(ObjectLegKind::Discard {
            count,
            filter: filter.as_ref(),
            selection: *selection,
            self_scope: *self_scope,
        }),
        AbilityCost::Exile {
            count,
            zone,
            filter,
        } => ObjectCostNode::ObjectLeg(ObjectLegKind::Exile {
            count: *count,
            zone: *zone,
            filter: filter.as_ref(),
        }),
        AbilityCost::ReturnToHand { count, filter, .. } => {
            ObjectCostNode::ObjectLeg(ObjectLegKind::ReturnToHand {
                count: *count,
                filter: filter.as_ref(),
            })
        }
        AbilityCost::ExileMaterials { materials, .. } => {
            ObjectCostNode::ObjectLeg(ObjectLegKind::ExileMaterials { materials })
        }
        AbilityCost::ExileWithAggregate { filter, zone, .. } => {
            ObjectCostNode::ObjectLeg(ObjectLegKind::ExileWithAggregate {
                filter,
                zone: *zone,
            })
        }
        AbilityCost::CollectEvidence { amount } => {
            ObjectCostNode::ObjectLeg(ObjectLegKind::CollectEvidence { amount: *amount })
        }
        AbilityCost::NinjutsuFamily { variant, .. } => {
            ObjectCostNode::ObjectLeg(ObjectLegKind::Ninjutsu { variant })
        }
        // CR 118.3 + CR 400.7: a card put into the library is used up; every
        // other effect performed as a cost uses no chosen object up.
        AbilityCost::EffectCost { .. } => match cost.chosen_cards_to_library_cost() {
            Some(leg) => ObjectCostNode::ObjectLeg(ObjectLegKind::PutIntoLibrary(leg)),
            None => ObjectCostNode::NoObjectLeg,
        },
        AbilityCost::Mana { .. }
        | AbilityCost::ManaDynamic { .. }
        | AbilityCost::SayPhrase { .. }
        | AbilityCost::Tap
        | AbilityCost::Untap
        | AbilityCost::Loyalty { .. }
        | AbilityCost::PayLife { .. }
        | AbilityCost::TapCreatures { .. }
        | AbilityCost::RemoveCounter { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::PaySpeed { .. }
        | AbilityCost::Unattach
        | AbilityCost::UnattachFrom { .. }
        | AbilityCost::Mill { .. }
        | AbilityCost::Exert
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::PerCounter { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::GetPlayerCounters { .. }
        | AbilityCost::Unimplemented { .. } => ObjectCostNode::NoObjectLeg,
    }
}

/// Number of object-using legs, counted without reading the game state. A
/// `OneOf` holding any such leg counts once.
fn object_cost_leg_count(cost: &AbilityCost) -> usize {
    match object_cost_node(cost) {
        ObjectCostNode::AllOf(costs) => costs.iter().map(object_cost_leg_count).sum(),
        ObjectCostNode::OneOf(costs) => {
            usize::from(costs.iter().any(|branch| object_cost_leg_count(branch) > 0))
        }
        ObjectCostNode::ObjectLeg(_) => 1,
        ObjectCostNode::NoObjectLeg => 0,
    }
}

/// The demand and candidate objects of one object-using leaf, read with the
/// same eligibility helpers as the leaf's own per-leg gate and payment prompt.
fn object_leg_demand_and_candidates(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    kind: &ObjectLegKind<'_>,
    role: CostSourceRole,
    population: ExileCostPopulation,
) -> (ObjectLegDemand, Vec<ObjectId>) {
    let source_in = |zone: Zone| -> Vec<ObjectId> {
        state
            .objects
            .get(&source)
            .is_some_and(|o| o.zone == zone)
            .then_some(source)
            .into_iter()
            .collect()
    };
    match kind {
        ObjectLegKind::Sacrifice(cost) => {
            let candidates = if matches!(cost.target, TargetFilter::SelfRef) {
                if super::static_abilities::player_cant_sacrifice_as_cost(state, player, source) {
                    Vec::new()
                } else {
                    source_in(Zone::Battlefield)
                }
            } else {
                super::casting::find_eligible_sacrifice_targets(
                    state,
                    player,
                    source,
                    granting_object,
                    &cost.target,
                )
            };
            let demand = match &cost.requirement {
                SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::Exactly { count },
                } => ObjectLegDemand::Exactly(*count as usize),
                // CR 107.3a: the X sentinel is announced later, and X=0 is
                // legal. A ranged payment ("one or more") needs its minimum.
                SacrificeRequirement::Variable => ObjectLegDemand::ChosenAtLeast(0),
                SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::AtLeast { count },
                } => ObjectLegDemand::ChosenAtLeast(*count as usize),
                // CR 601.2h: costs can be paid in any order, so "sacrifice all"
                // can be paid with whatever the other legs leave, even nothing.
                SacrificeRequirement::All => ObjectLegDemand::ChosenAtLeast(0),
                SacrificeRequirement::Aggregate { .. } => ObjectLegDemand::Unmodeled,
            };
            (demand, candidates)
        }
        ObjectLegKind::Discard {
            count,
            filter,
            selection,
            self_scope,
        } => {
            if self_scope.is_source_card() {
                return (ObjectLegDemand::Exactly(1), source_in(Zone::Hand));
            }
            let candidates = super::casting::find_eligible_discard_targets(
                state,
                player,
                source,
                granting_object,
                *filter,
            );
            let demand = match (count, selection) {
                (QuantityExpr::Fixed { value }, CardSelectionMode::Chosen) => {
                    ObjectLegDemand::Exactly((*value).max(0) as usize)
                }
                // CR 701.9b + CR 601.2h: "discard a card at random" takes a
                // fixed number of cards, paid after the costs without random
                // elements.
                (QuantityExpr::Fixed { value }, CardSelectionMode::Random) => {
                    ObjectLegDemand::AtRandom((*value).max(0) as usize)
                }
                // CR 107.3a: an unannounced X may be 0; announcement fixes the count.
                (
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { name },
                    },
                    CardSelectionMode::Chosen,
                ) if name == "X" => ObjectLegDemand::ChosenAtLeast(0),
                (
                    QuantityExpr::Ref {
                        qty: QuantityRef::Variable { name },
                    },
                    CardSelectionMode::Random,
                ) if name == "X" => ObjectLegDemand::AtRandom(0),
                _ => ObjectLegDemand::Unmodeled,
            };
            (demand, candidates)
        }
        ObjectLegKind::Exile {
            count,
            zone,
            filter,
        } => {
            if matches!(filter, Some(TargetFilter::SelfRef)) {
                // Mirrors the per-leg gate: an explicit zone is authoritative,
                // otherwise the source pays from wherever it is.
                let candidates = match zone {
                    Some(z) => source_in(*z),
                    None => state
                        .objects
                        .contains_key(&source)
                        .then_some(source)
                        .into_iter()
                        .collect(),
                };
                return (ObjectLegDemand::Exactly(1), candidates);
            }
            let effective_zone = exile_cost_effective_zone(*zone, *filter);
            let effective_filter = cost_filter_before_x_announcement(*filter);
            // CR 118.1 + CR 614.12a: an unrestricted graveyard leg paid during
            // resolution may use any player's graveyard, exactly like the
            // per-leg replacement gate. Activation/casting keep the payer's
            // population.
            let candidates = match population {
                ExileCostPopulation::ResolutionZones => super::costs::find_eligible_exile_targets(
                    state,
                    player,
                    source,
                    granting_object,
                    effective_zone,
                    effective_filter.as_ref(),
                ),
                ExileCostPopulation::PayerZones => eligible_exile_cost_objects(
                    state,
                    player,
                    source,
                    granting_object,
                    effective_zone,
                    effective_filter.as_ref(),
                    *count,
                ),
            };
            // CR 107.3a + CR 601.2b: an unannounced X and "any number" both
            // admit zero, mirroring the per-leg gate.
            let demand = if *count == EXILE_COST_X || *count == EXILE_COST_ANY_NUMBER {
                ObjectLegDemand::ChosenAtLeast(0)
            } else {
                ObjectLegDemand::Exactly(*count as usize)
            };
            (demand, candidates)
        }
        ObjectLegKind::PutIntoLibrary(leg) => (
            ObjectLegDemand::Exactly(leg.count as usize),
            super::casting::find_eligible_exile_for_cost_targets(
                state,
                player,
                source,
                super::casting::ExileCostSource::Ability,
                granting_object,
                leg.zone,
                Some(leg.filter),
            ),
        ),
        ObjectLegKind::ReturnToHand { count, filter } => (
            ObjectLegDemand::Exactly(*count as usize),
            super::casting::find_eligible_return_to_hand_targets(
                state,
                player,
                source,
                granting_object,
                *filter,
            ),
        ),
        ObjectLegKind::ExileMaterials { materials } => (
            ObjectLegDemand::Unmodeled,
            eligible_craft_materials(state, player, source, materials),
        ),
        ObjectLegKind::ExileWithAggregate { filter, zone } => (
            ObjectLegDemand::Unmodeled,
            eligible_exile_with_aggregate_objects(state, player, source, filter, *zone),
        ),
        // CR 701.59a: collect evidence exiles cards of the player's choice from
        // their graveyard.
        ObjectLegKind::CollectEvidence { amount } => (
            ObjectLegDemand::TotalManaValueAtLeast(*amount),
            super::effects::collect_evidence::evidence_candidates(
                state,
                player,
                role.spell_being_cast(source),
            ),
        ),
        // CR 702.49a: ninjutsu returns an unblocked attacker the player controls.
        ObjectLegKind::Ninjutsu { variant } => (
            ObjectLegDemand::Unmodeled,
            super::keywords::returnable_creatures_for_variant(state, player, variant),
        ),
    }
}

/// Collects the object-using legs of `cost` in the same depth-first order the
/// activation cost walkers (`casting::find_non_self_sacrifice_cost` and its
/// siblings) use to pick the next leg to pay. A `OneOf` that holds such legs
/// becomes one unmodeled leg over the union of its branches' candidates.
// The shared state/player/source/granting-object quartet already exceeds the
// lint's width; `costs.rs` allows the same shape for this helper family.
#[allow(clippy::too_many_arguments)]
fn collect_object_cost_legs<'a>(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    cost: &'a AbilityCost,
    role: CostSourceRole,
    population: ExileCostPopulation,
    legs: &mut Vec<ObjectCostLeg<'a>>,
) {
    match object_cost_node(cost) {
        ObjectCostNode::AllOf(costs) => {
            for leg in costs {
                collect_object_cost_legs(
                    state,
                    player,
                    source,
                    granting_object,
                    leg,
                    role,
                    population,
                    legs,
                );
            }
        }
        ObjectCostNode::OneOf(costs) => {
            let mut branch_legs = Vec::new();
            for branch in costs {
                collect_object_cost_legs(
                    state,
                    player,
                    source,
                    granting_object,
                    branch,
                    role,
                    population,
                    &mut branch_legs,
                );
            }
            if branch_legs.is_empty() {
                return;
            }
            let mut candidates: Vec<ObjectId> = branch_legs
                .into_iter()
                .flat_map(|leg| leg.candidates)
                .collect();
            candidates.sort_unstable();
            candidates.dedup();
            legs.push(ObjectCostLeg {
                leaf: cost,
                demand: ObjectLegDemand::Unmodeled,
                candidates,
                coverage: ObjectLegCoverage::AssignmentOnly,
            });
        }
        ObjectCostNode::ObjectLeg(kind) => {
            let (demand, candidates) = object_leg_demand_and_candidates(
                state,
                player,
                source,
                granting_object,
                &kind,
                role,
                population,
            );
            legs.push(ObjectCostLeg {
                leaf: cost,
                demand,
                candidates,
                coverage: ObjectLegCoverage::AssignmentOnly,
            });
        }
        ObjectCostNode::NoObjectLeg => {}
    }
}

/// CR 118.3 + CR 601.2h: Can every modeled leg be paid with its own distinct
/// objects? A bipartite matching of objects to leg slots (each leg expanded to
/// its demand), found with augmenting paths. Unmodeled legs take no slot; the
/// overlap policy has already refused any overlap they could cause.
fn object_legs_have_joint_assignment(legs: &[ObjectCostLeg<'_>]) -> bool {
    let mut slots: Vec<&[ObjectId]> = Vec::new();
    for leg in legs {
        if let Some(demand) = leg.demand.assignment_slots() {
            if leg.candidates.len() < demand {
                return false;
            }
            slots.extend(std::iter::repeat_n(leg.candidates.as_slice(), demand));
        }
    }
    let mut owner: std::collections::HashMap<ObjectId, usize> = std::collections::HashMap::new();
    for slot in 0..slots.len() {
        let mut visited = std::collections::HashSet::new();
        if !augment_object_slot(slot, &slots, &mut owner, &mut visited) {
            return false;
        }
    }
    true
}

fn augment_object_slot(
    slot: usize,
    slots: &[&[ObjectId]],
    owner: &mut std::collections::HashMap<ObjectId, usize>,
    visited: &mut std::collections::HashSet<ObjectId>,
) -> bool {
    for &candidate in slots[slot] {
        if !visited.insert(candidate) {
            continue;
        }
        let free = match owner.get(&candidate).copied() {
            None => true,
            Some(other) => augment_object_slot(other, slots, owner, visited),
        };
        if free {
            owner.insert(candidate, slot);
            return true;
        }
    }
    false
}

/// CR 118.3 + CR 601.2h: the overlap policy plus the joint assignment.
///
/// Two legs that share a candidate fail closed unless both are single-object
/// legs under guided activation payment (the dispatcher narrows each one-object
/// prompt to a joint completion, which is exact per pick). A multi-object leg
/// that overlaps another leg fails closed even when guided: per-candidate
/// narrowing can't stop a selected *set* from stranding a later leg. The only
/// exemption is a pair of legs that both carry
/// [`ObjectLegCoverage::PrintedOrderDiscardSequence`]: the same authority runs
/// [`discard_legs_jointly_payable`] over exactly those legs, which checks every
/// printed-order selection set. Any other discard leg (a nested one, a dynamic
/// count, a random selection) gets no exemption.
fn object_legs_jointly_payable(legs: &[ObjectCostLeg<'_>], payment: ObjectLegPayment) -> bool {
    for (index, leg) in legs.iter().enumerate() {
        for other in &legs[index + 1..] {
            if !leg
                .candidates
                .iter()
                .any(|id| other.candidates.contains(id))
            {
                continue;
            }
            if leg.coverage == ObjectLegCoverage::PrintedOrderDiscardSequence
                && other.coverage == ObjectLegCoverage::PrintedOrderDiscardSequence
            {
                continue;
            }
            // A zero-count leg takes no object, so it competes with nothing.
            if leg.demand == ObjectLegDemand::Exactly(0)
                || other.demand == ObjectLegDemand::Exactly(0)
            {
                continue;
            }
            // Two discard legs that compete for a card are admitted only with
            // the printed-order evidence above; a nested or dynamic discard
            // leg gets no guided fallback, because the discard payment path
            // removes its paid leg by its own (direct-child) traversal.
            if matches!(leg.leaf, AbilityCost::Discard { .. })
                && matches!(other.leaf, AbilityCost::Discard { .. })
            {
                return false;
            }
            let guided_single_objects = payment == ObjectLegPayment::GuidedActivation
                && leg.demand == ObjectLegDemand::Exactly(1)
                && other.demand == ObjectLegDemand::Exactly(1);
            if !guided_single_objects {
                return false;
            }
        }
    }
    object_legs_have_joint_assignment(legs)
}

/// CR 118.3 + CR 601.2h + CR 602.2b: Joint payability of a composite cost's
/// object-using legs ("Sacrifice a Swamp and a Forest"). Each leg's own gate
/// counts eligible objects against the whole board, so one Swamp Forest
/// satisfies both legs; but one object can pay only one leg, because paying
/// uses it up. The cost is payable only if every leg can be given its own
/// distinct objects at once, under the overlap policy for `payment`.
///
/// This is the single joint authority for a composite's direct children: it
/// also runs [`discard_legs_jointly_payable`] over the same children, which is
/// the evidence behind [`ObjectLegCoverage::PrintedOrderDiscardSequence`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn object_cost_legs_jointly_payable(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    costs: &[AbilityCost],
    payment: ObjectLegPayment,
    role: CostSourceRole,
    population: ExileCostPopulation,
) -> bool {
    if costs.iter().map(object_cost_leg_count).sum::<usize>() < 2 {
        return true;
    }
    let mut legs = Vec::new();
    for cost in costs {
        let first = legs.len();
        collect_object_cost_legs(
            state,
            player,
            source,
            granting_object,
            cost,
            role,
            population,
            &mut legs,
        );
        if printed_order_discard_count(cost).is_some() {
            for leg in &mut legs[first..] {
                leg.coverage = ObjectLegCoverage::PrintedOrderDiscardSequence;
            }
        }
    }
    discard_legs_jointly_payable(state, player, source, granting_object, costs)
        && object_legs_jointly_payable(&legs, payment)
}

/// CR 118.3 + CR 118.10 + CR 601.2h: whether all object-using legs across
/// `costs` (each required for the same spell cast, such as an additional-cost
/// branch alongside a cast-variant residual like Escape's graveyard exile)
/// admit a disjoint assignment of distinct objects.
///
/// Unlike [`object_cost_legs_jointly_payable`] under [`ObjectLegPayment::Unguided`],
/// which fails closed whenever two legs share any candidate, this asks only
/// whether *some* valid disjoint assignment exists across the complete total
/// (e.g., 6 Swamps cover Forage's 3 + Escape's 3, while 5 Swamps do not).
/// Any `OneOf` inside `costs` is satisfied if at least one of its branches
/// admits a disjoint assignment with the rest. A random discard reserves its
/// fixed count after the chosen legs (Retrace's land discard beside Sonic
/// Seizure's "discard a card at random" needs two cards). A leg whose count the
/// player chooses reserves its minimum: before `announced_x` is known, Skeletal
/// Scrying's "exile X cards from your graveyard" beside Escape's three needs
/// three cards (X=0), and once X is announced it needs X + 3. A collect-evidence
/// leg is paid from what the other legs leave; any other leg whose count the
/// model can't represent fails closed if it shares a candidate.
pub(crate) fn spell_costs_have_disjoint_object_assignment(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    costs: &[&AbilityCost],
    announced_x: Option<u32>,
) -> bool {
    spell_costs_have_disjoint_object_assignment_holding(
        state,
        player,
        source,
        costs,
        announced_x,
        &[],
    )
}

/// [`spell_costs_have_disjoint_object_assignment`] with `held` objects
/// unavailable to every leg (a selection already made for another cost).
pub(crate) fn spell_costs_have_disjoint_object_assignment_holding(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    costs: &[&AbilityCost],
    announced_x: Option<u32>,
    held: &[ObjectId],
) -> bool {
    spell_costs_joint_evidence(state, player, source, costs, announced_x, held).is_some()
}

/// `Some` when the costs are jointly payable with `held` unavailable, holding
/// an evidence selection those legs leave free whose total mana value meets
/// the collect-evidence amount (empty with no such leg).
pub(crate) fn spell_costs_joint_evidence(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    costs: &[&AbilityCost],
    announced_x: Option<u32>,
    held: &[ObjectId],
) -> Option<Vec<ObjectId>> {
    let mut evidence = None;
    let mut leaves = Vec::new();
    expand_spell_cost_disjunctions(costs, &mut leaves, &mut |flat| {
        // CR 107.3a + CR 601.2b: an announced X fixes the count of every leg
        // that reads it.
        let flat: Vec<std::borrow::Cow<'_, AbilityCost>> = flat
            .iter()
            .map(|&leaf| match announced_x {
                Some(x) => {
                    std::borrow::Cow::Owned(super::casting_costs::concretize_chosen_x_cost(leaf, x))
                }
                None => std::borrow::Cow::Borrowed(leaf),
            })
            .collect();
        // No `spell_cost_support` here: an announced count is already in the
        // leaf, and the table judges a cost as printed. The offer and the
        // payment head judge each printed cost.
        if !flat.iter().all(|leaf| {
            leaf.is_payable_in(
                state,
                player,
                source,
                None,
                ObjectLegPayment::Unguided,
                CostSourceRole::SpellBeingCast,
                ManaActivationPurpose::Planning,
            )
        }) {
            return false;
        }
        let mut legs = Vec::new();
        for leaf in &flat {
            collect_object_cost_legs(
                state,
                player,
                source,
                None,
                leaf,
                CostSourceRole::SpellBeingCast,
                ExileCostPopulation::PayerZones,
                &mut legs,
            );
        }
        if let Some(pending) = state.pending_cast.as_deref() {
            if !pending.deferred_sacrificed_permanents.is_empty()
                || !pending.deferred_exiled_objects.is_empty()
            {
                for leg in &mut legs {
                    leg.candidates.retain(|&id| {
                        !pending.holds_deferred_sacrifice(id) && !pending.holds_deferred_exile(id)
                    });
                }
            }
        }
        if !held.is_empty() {
            for leg in &mut legs {
                leg.candidates.retain(|id| !held.contains(id));
            }
        }
        evidence = spell_legs_joint_evidence(state, &mut legs);
        evidence.is_some()
    });
    evidence
}

/// CR 118.3 + CR 601.2h + CR 701.59a: the joint assignment beside at most one
/// collect-evidence leg, which is paid from what the counted legs leave. The
/// sets the counted legs can leave unused are the independent sets of a matroid
/// (the dual of their transversal matroid), so freeing candidates in descending
/// mana value, each only while an assignment survives, frees the largest total.
fn spell_legs_joint_evidence(
    state: &GameState,
    legs: &mut [ObjectCostLeg<'_>],
) -> Option<Vec<ObjectId>> {
    if unmodeled_leg_competes(legs) || !object_legs_have_joint_assignment(legs) {
        return None;
    }
    let mut evidence = legs.iter().filter_map(|leg| match leg.demand {
        ObjectLegDemand::TotalManaValueAtLeast(amount) => Some((amount, leg.candidates.clone())),
        ObjectLegDemand::Exactly(_)
        | ObjectLegDemand::AtRandom(_)
        | ObjectLegDemand::ChosenAtLeast(_)
        | ObjectLegDemand::Unmodeled => None,
    });
    let Some((amount, mut pool)) = evidence.next() else {
        return Some(Vec::new());
    };
    if evidence.next().is_some() {
        return None;
    }
    use super::effects::collect_evidence::total_mana_value;
    pool.sort_by_key(|&id| std::cmp::Reverse(total_mana_value(state, &[id])));
    let mut freed = Vec::new();
    let mut total = 0;
    for id in pool {
        if total >= amount {
            break;
        }
        let holders: Vec<usize> = (0..legs.len())
            .filter(|&index| legs[index].candidates.contains(&id))
            .collect();
        for &index in &holders {
            legs[index].candidates.retain(|&candidate| candidate != id);
        }
        if object_legs_have_joint_assignment(legs) {
            total += total_mana_value(state, &[id]);
            freed.push(id);
        } else {
            for &index in &holders {
                legs[index].candidates.push(id);
            }
        }
    }
    (total >= amount).then_some(freed)
}

/// CR 118.3 + CR 601.2h: the overlap guard for legs the joint assignment can't
/// represent. An [`ObjectLegDemand::Unmodeled`] leg reserves no slot, so the
/// assignment alone would let it count an object another leg also needs; such
/// a leg fails closed whenever it shares a candidate with any other leg.
fn unmodeled_leg_competes(legs: &[ObjectCostLeg<'_>]) -> bool {
    legs.iter().enumerate().any(|(index, leg)| {
        leg.demand == ObjectLegDemand::Unmodeled
            && legs.iter().enumerate().any(|(other_index, other)| {
                other_index != index
                    && other.demand != ObjectLegDemand::Exactly(0)
                    && other
                        .candidates
                        .iter()
                        .any(|id| leg.candidates.contains(id))
            })
    })
}

fn expand_spell_cost_disjunctions<'a>(
    pending: &[&'a AbilityCost],
    acc: &mut Vec<&'a AbilityCost>,
    check: &mut impl FnMut(&[&'a AbilityCost]) -> bool,
) -> bool {
    let Some((&first, rest)) = pending.split_first() else {
        return check(acc);
    };
    match object_cost_node(first) {
        // Branches are as printed, so the table can be asked about each.
        ObjectCostNode::OneOf(branches) => branches
            .iter()
            .filter(|branch| spell_cost_support(branch) == SpellCostSupport::Supported)
            .any(|branch| {
                let mut next = Vec::with_capacity(1 + rest.len());
                next.push(branch);
                next.extend_from_slice(rest);
                expand_spell_cost_disjunctions(&next, acc, check)
            }),
        ObjectCostNode::AllOf(children) => {
            let mut next = Vec::with_capacity(children.len() + rest.len());
            next.extend(children.iter());
            next.extend_from_slice(rest);
            expand_spell_cost_disjunctions(&next, acc, check)
        }
        ObjectCostNode::ObjectLeg(_) | ObjectCostNode::NoObjectLeg => {
            acc.push(first);
            let ok = expand_spell_cost_disjunctions(rest, acc, check);
            acc.pop();
            ok
        }
    }
}

/// CR 118.3 + CR 601.2h + CR 602.2b: Whether an activation's unpaid residual
/// cost can still be paid in full with distinct objects. The guided dispatcher
/// checks this before every prompt, so a selection that would leave a later leg
/// unpayable is refused before anything is paid for that selection.
pub(crate) fn activation_residual_jointly_payable(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    residual: &AbilityCost,
) -> bool {
    // The residual's top level plays the role of the gate's composite, so its
    // direct children carry the same coverage they had at the gate.
    let children = match residual {
        AbilityCost::Composite { costs } => costs.as_slice(),
        leaf => std::slice::from_ref(leaf),
    };
    object_cost_legs_jointly_payable(
        state,
        player,
        source,
        granting_object,
        children,
        ObjectLegPayment::GuidedActivation,
        CostSourceRole::AbilitySource,
        ExileCostPopulation::PayerZones,
    )
}

/// CR 118.3 + CR 601.2h: Validate a complete selected tap set against
/// the other unpaid object legs without staging any mutations.
pub(super) fn activation_tap_selection_leaves_joint_payment(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    residual: &AbilityCost,
    selected: &[ObjectId],
) -> bool {
    fn collect_tap_legs<'a>(
        cost: &'a AbilityCost,
        tap_legs: &mut Vec<(&'a AbilityCost, usize, &'a TargetFilter, TapStateChange)>,
    ) {
        match cost {
            AbilityCost::Composite { costs } => {
                for leg in costs {
                    collect_tap_legs(leg, tap_legs);
                }
            }
            AbilityCost::TapCreatures {
                requirement: TapCreaturesRequirement::Count { count },
                filter,
                direction,
            } if *count > 0 => tap_legs.push((cost, *count as usize, filter, *direction)),
            _ => {}
        }
    }
    let mut legs = Vec::new();
    collect_object_cost_legs(
        state,
        player,
        source,
        granting_object,
        residual,
        CostSourceRole::AbilitySource,
        ExileCostPopulation::PayerZones,
        &mut legs,
    );
    let mut tap_legs = Vec::new();
    collect_tap_legs(residual, &mut tap_legs);
    if !super::casting::activation_cost_source_rotation_payable(state, player, source, residual) {
        return false;
    }
    for (leaf, count, filter, direction) in tap_legs {
        let exclude_source =
            super::casting::tap_creatures_cost_excludes_source(state, source, residual, direction);
        legs.push(ObjectCostLeg {
            leaf,
            demand: ObjectLegDemand::Exactly(count),
            coverage: ObjectLegCoverage::AssignmentOnly,
            candidates: tap_creature_candidates(
                state,
                player,
                source,
                granting_object,
                filter,
                direction,
                exclude_source,
                ManaActivationPurpose::Planning,
            )
            .collect(),
        });
    }
    for leg in &mut legs {
        leg.candidates.retain(|id| !selected.contains(id));
    }
    object_legs_have_joint_assignment(&legs)
}

/// CR 118.3 + CR 601.2h + CR 602.2b: Narrows a surfaced activation-cost prompt
/// to the objects that still let every other unpaid object-using leg be paid
/// with distinct objects. With one Overgrown Tomb and one basic Swamp, "Sacrifice
/// a Swamp and a Forest" offers only the basic Swamp to the Swamp leg; the
/// Tomb must be kept for the Forest leg.
///
/// The prompt's own `choices` stay the authority for the leg being paid; this
/// only removes choices. The overlap policy admits only single-object legs
/// here, so narrowing each pick is exact. Prompts for kinds that the
/// dispatcher removes from the residual before surfacing, or that don't use
/// objects up, pass through.
pub(crate) fn restrict_activation_prompt_to_joint_payment(
    state: &GameState,
    mut waiting_for: WaitingFor,
) -> WaitingFor {
    let WaitingFor::PayCost {
        player,
        kind,
        choices,
        resume: CostResume::Spell { spell },
        ..
    } = &mut waiting_for
    else {
        return waiting_for;
    };
    let is_current_leg: fn(&AbilityCost) -> bool = match kind {
        PayCostKind::Sacrifice => |c| super::casting::find_non_self_sacrifice_cost(c).is_some(),
        PayCostKind::Discard => |c| super::casting::find_non_self_discard(c).is_some(),
        PayCostKind::ExileFromZone { .. } => |c| super::casting::find_non_self_exile(c).is_some(),
        PayCostKind::PutIntoLibrary { .. } => |c| c.chosen_cards_to_library_cost().is_some(),
        PayCostKind::ExilePermanent { .. } => {
            |c| super::casting::find_battlefield_exile_cost(c).is_some()
        }
        PayCostKind::ReturnToHand => |c| super::casting::find_return_to_hand_cost(c).is_some(),
        PayCostKind::Reveal { .. }
        | PayCostKind::ExileMaterials { .. }
        | PayCostKind::ExileFromManaZone { .. }
        | PayCostKind::UnattachFrom { .. }
        | PayCostKind::RemoveCounter { .. }
        | PayCostKind::PutCounters { .. }
        | PayCostKind::TapCreatures { .. }
        | PayCostKind::Behold { .. }
        | PayCostKind::ExileAggregate { .. } => return waiting_for,
    };
    let Some(residual) = spell.activation_cost.as_ref() else {
        return waiting_for;
    };
    if object_cost_leg_count(residual) < 2 {
        return waiting_for;
    }
    let mut legs = Vec::new();
    collect_object_cost_legs(
        state,
        *player,
        spell.object_id,
        spell.ability.context.granting_object,
        residual,
        CostSourceRole::AbilitySource,
        ExileCostPopulation::PayerZones,
        &mut legs,
    );
    let Some(current) = legs.iter().position(|leg| is_current_leg(leg.leaf)) else {
        return waiting_for;
    };
    let ObjectLegDemand::Exactly(demand) = legs[current].demand else {
        return waiting_for;
    };
    if demand == 0 {
        return waiting_for;
    }
    legs[current].candidates = choices.clone();
    choices.retain(|&choice| {
        let mut rest = legs.clone();
        rest[current].demand = ObjectLegDemand::Exactly(demand - 1);
        for leg in &mut rest {
            leg.candidates.retain(|&id| id != choice);
        }
        object_legs_have_joint_assignment(&rest)
    });
    waiting_for
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpellCostSupport {
    Supported,
    /// A short fixed reason. Coverage prints it, so it names no card.
    Unsupported(&'static str),
}

/// CR 601.2h: whether the engine has a payment for `cost` on a spell. Asked by
/// the offer, by payment and by coverage. It says nothing about whether the
/// player can afford it.
///
/// **The table is asked about a cost as printed, before X is replaced by its
/// chosen value.** `Exile { count: 0 }` as printed is a misparse, but the same
/// shape is legal when the engine made it, from an announced X of 0 or as the
/// low end of an any-number bound.
pub(crate) fn spell_cost_support(cost: &AbilityCost) -> SpellCostSupport {
    match cost {
        AbilityCost::Mana { .. }
        | AbilityCost::KeywordCostOfCastSpell { .. }
        | AbilityCost::Waterbend { .. }
        | AbilityCost::PayLife { .. }
        | AbilityCost::CollectEvidence { .. }
        | AbilityCost::PayEnergy { .. }
        | AbilityCost::Blight { .. }
        | AbilityCost::Reveal { .. }
        | AbilityCost::Behold { .. } => Supported,
        AbilityCost::ManaDynamic { printed: None, .. } => Supported,
        AbilityCost::ManaDynamic {
            printed: Some(_), ..
        } => Unsupported("dynamic mana with printed symbols"),
        AbilityCost::Discard {
            self_scope: DiscardSelfScope::SourceCard,
            ..
        } => Unsupported("discard the spell itself"),
        AbilityCost::Discard {
            selection: CardSelectionMode::Random,
            filter: Some(_),
            ..
        } => Unsupported("filtered random discard"),
        AbilityCost::Discard { .. } => Supported,
        AbilityCost::ReturnToHand {
            from_zone: None | Some(Zone::Battlefield),
            ..
        } => Supported,
        AbilityCost::ReturnToHand { .. } => Unsupported("return from another zone"),
        AbilityCost::Sacrifice(cost) => match cost.requirement {
            SacrificeRequirement::Aggregate { .. } => Unsupported("sacrifice by total"),
            SacrificeRequirement::ObjectCount {
                bounds: CostObjectCount::AtLeast { .. },
            } if matches!(cost.target, TargetFilter::SelfRef) => {
                Unsupported("repeated self sacrifice")
            }
            SacrificeRequirement::ObjectCount { .. }
            | SacrificeRequirement::Variable
            | SacrificeRequirement::All => Supported,
        },
        AbilityCost::TapCreatures { requirement, .. } => match requirement {
            TapCreaturesRequirement::Count { .. }
            | TapCreaturesRequirement::AnyNumber
            | TapCreaturesRequirement::Aggregate { .. } => Supported,
            TapCreaturesRequirement::AnnouncedX | TapCreaturesRequirement::ResolutionX => {
                Unsupported("unbound tap count")
            }
        },
        AbilityCost::Exile {
            count,
            zone,
            filter,
        } => {
            let hand_or_graveyard = matches!(zone, Some(Zone::Hand | Zone::Graveyard));
            if *count == 0 {
                Unsupported("exile zero cards")
            } else if matches!(filter, Some(TargetFilter::SelfRef)) {
                Unsupported("exile the spell itself")
            } else if *count == EXILE_COST_X {
                if matches!(zone, Some(Zone::Graveyard)) {
                    Supported
                } else {
                    Unsupported("exile X outside the graveyard")
                }
            } else if *count == EXILE_COST_ANY_NUMBER {
                if hand_or_graveyard {
                    Supported
                } else {
                    Unsupported("exile any number from that zone")
                }
            } else if exile_cost_effective_zone(*zone, filter.as_ref()) == Zone::Battlefield
                || hand_or_graveyard
            {
                Supported
            } else {
                Unsupported("exile from that zone")
            }
        }
        AbilityCost::RemoveCounter {
            target: Some(_), ..
        } => Supported,
        AbilityCost::RemoveCounter { target: None, .. } => {
            Unsupported("counters from among permanents")
        }
        AbilityCost::Composite { costs } => costs
            .iter()
            .map(spell_cost_support)
            .find(|support| *support != Supported)
            .unwrap_or(Supported),
        AbilityCost::OneOf { costs } => {
            if costs.iter().any(|c| spell_cost_support(c) == Supported) {
                Supported
            } else {
                costs
                    .first()
                    .map_or(Unsupported("empty choice"), spell_cost_support)
            }
        }
        AbilityCost::EffectCost { .. } if cost.counters_on_chosen_permanent_cost().is_some() => {
            Supported
        }
        AbilityCost::EffectCost { .. } => match cost.spell_effect_cost() {
            Some(SpellEffectCost::RevealHand | SpellEffectCost::PlayerRecipient(_)) => Supported,
            Some(SpellEffectCost::Unrecognized) | None => Unsupported("instruction cost"),
        },
        AbilityCost::Tap => Unsupported("tap symbol"),
        AbilityCost::Untap => Unsupported("untap symbol"),
        AbilityCost::Loyalty { .. } => Unsupported("loyalty"),
        AbilityCost::SayPhrase { .. } => Unsupported("say a phrase"),
        AbilityCost::ExileMaterials { .. } => Unsupported("craft materials"),
        AbilityCost::ExileWithAggregate { .. } => Unsupported("exile by total"),
        AbilityCost::PaySpeed { .. } => Unsupported("pay speed"),
        AbilityCost::Unattach | AbilityCost::UnattachFrom { .. } => Unsupported("unattach"),
        AbilityCost::Mill { .. } => Unsupported("mill"),
        AbilityCost::Exert => Unsupported("exert"),
        AbilityCost::NinjutsuFamily { .. } => Unsupported("ninjutsu"),
        AbilityCost::PerCounter { .. } => Unsupported("cost per counter"),
        AbilityCost::GetPlayerCounters { .. } => Unsupported("get player counters"),
        AbilityCost::Unimplemented { .. } => Unsupported("unreadable cost"),
    }
}

/// The payability gates on [`AbilityCost`]. They read the live game state, so
/// they are defined here beside the payment authority.
pub trait AbilityCostPayability {
    /// CR 605.3a + CR 602.2b + CR 601.2g-h: Payability gate for ACTIVATED
    /// MANA ABILITIES specifically. Unlike [`Self::is_payable_for_spell`] (which defers mana
    /// affordability to the normal spell/ability payment step), a mana ability
    /// resolves immediately after its activation cost is paid. If that cost
    /// includes mana, CR 117.1d and CR 118.2 still allow activating other mana
    /// abilities while paying it, so affordability is checked through the
    /// activation mana-payment building block rather than requiring mana to
    /// already be floating.
    fn is_payable_for_mana_ability(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: usize,
        purpose: ManaActivationPurpose,
    ) -> bool;

    /// CR 118.3 + CR 601.2h: Returns true if this cost can be paid given the
    /// current game state. Returns false only when the cost requires a choice of
    /// object and no legal object exists, or a hard resource check fails (e.g.,
    /// life total) — CR 118.3 "necessary resources to pay it fully" / CR 601.2h
    /// "unpayable costs can't be paid". (CR 601.2b is modal/X announcement, not
    /// resource payability.)
    ///
    /// Mana affordability is NOT checked here; CR 601.2g handles the mana step
    /// separately through the mana-payment flow.
    ///
    /// Entry point for spell costs: `source` is the spell whose cast is being
    /// priced ([`CostSourceRole::SpellBeingCast`]), which CR 601.2a moves to
    /// the stack before its costs are paid. Delegates to
    /// `AbilityCostLegPayability::is_payable_in` with no activation index and
    /// [`ObjectLegPayment::Unguided`] object legs.
    ///
    /// There is deliberately no role-less entry point: every caller names what
    /// `source` is. An activated ability's cost uses
    /// [`Self::is_payable_for_activation`] (CR 106.6 tag-scoped mana is then
    /// judged the way the real payment step judges it) or
    /// [`Self::is_payable_for_mana_ability`]; a replacement's "you may pay"
    /// uses [`Self::is_payable_for_replacement`].
    fn is_payable_for_spell(&self, state: &GameState, player: PlayerId, source: ObjectId) -> bool;

    /// CR 614.1c + CR 118.3: [`Self::is_payable_for_spell`] for a cost a
    /// replacement effect offers ("As this enters, you may pay ..."). Its
    /// `source` isn't being cast, so it stays where it is and can be used to
    /// pay ([`CostSourceRole::AbilitySource`]).
    fn is_payable_for_replacement(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
    ) -> bool;

    /// CR 118.3 + CR 601.2h + CR 106.6: [`Self::is_payable_for_spell`] for the
    /// activated-ability pipeline, with the activated ability's exact index in
    /// hand. That pipeline pays object-using legs through its guided dispatcher
    /// ([`ObjectLegPayment::GuidedActivation`]).
    ///
    /// Only sub-costs that consult a `PaymentContext` care about the index
    /// today: `Waterbend`, whose affordability probe funds a mana cost. The
    /// index must reach it because `PaymentContext::Activation` derives the
    /// exact ability tag from the same definition. Otherwise,
    /// `ManaRestriction::OnlyForTaggedActivation` could hide mana that the real
    /// payment step may spend, suppressing a legally activatable ability.
    fn is_payable_for_activation(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: Option<usize>,
    ) -> bool;
}

/// The shared body of the [`AbilityCostPayability`] gates. A separate trait
/// because its signature names the crate-private [`ObjectLegPayment`].
pub(crate) trait AbilityCostLegPayability {
    /// The single body behind [`AbilityCostPayability::is_payable_for_spell`],
    /// [`AbilityCostPayability::is_payable_for_activation`] and the mana-ability gates, so the
    /// composite/disjunctive traversal is not duplicated. `ability_index` is the
    /// ability's identity (granting object, CR 106.6 tagged mana); `payment` is
    /// how the caller's payment pipeline surfaces object-using legs; `role` is
    /// what `source` is (a spell being cast or an ability's source). The three
    /// are independent. `purpose` decides whether a permanent held for the
    /// in-flight spell's deferred tap cost can pay a tap-creatures leg.
    #[allow(clippy::too_many_arguments)]
    fn is_payable_in(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: Option<usize>,
        payment: ObjectLegPayment,
        role: CostSourceRole,
        purpose: ManaActivationPurpose,
    ) -> bool;
}

impl AbilityCostPayability for AbilityCost {
    fn is_payable_for_mana_ability(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: usize,
        purpose: ManaActivationPurpose,
    ) -> bool {
        let granter =
            super::casting::activated_ability_granting_object(state, source, Some(ability_index));
        match self {
            AbilityCost::Discard {
                count,
                filter,
                self_scope,
                ..
            } => {
                let reserved = state
                    .pending_cast
                    .as_ref()
                    .filter(|pending| pending.ability.controller == player)
                    .and_then(|pending| {
                        pending
                            .deferred_hand_discard_cost
                            .as_ref()
                            .and_then(|cost| {
                                cost.reserved_count()
                                    .map(|count| (pending.object_id, count))
                            })
                    });
                if reserved.is_none() {
                    return self.is_payable_in(
                        state,
                        player,
                        source,
                        Some(ability_index),
                        ObjectLegPayment::Unguided,
                        CostSourceRole::AbilitySource,
                        purpose,
                    );
                }
                let (pending_spell, reserved_count) = reserved.expect("checked reservation");
                let Some(p) = state.players.get(player.0 as usize) else {
                    return false;
                };
                if self_scope.is_source_card() {
                    return p.hand.contains(&source)
                        && p.hand
                            .iter()
                            .filter(|&&id| {
                                id != source
                                    && id != pending_spell
                                    && !super::casting::is_held_by_payment_probe(state, id)
                            })
                            .count()
                            >= reserved_count;
                }
                let resolved =
                    super::quantity::resolve_quantity(state, count, player, source).max(0) as usize;
                let effective_filter = cost_filter_before_x_announcement(filter.as_ref());
                // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
                // activated ability).
                let ctx = FilterContext::from_source_with_controller(source, player)
                    .with_granting_object(granter);
                p.hand
                    .iter()
                    .filter(|&&id| {
                        id != source
                            && id != pending_spell
                            && !super::casting::is_held_by_payment_probe(state, id)
                            && effective_filter
                                .as_ref()
                                .is_none_or(|f| matches_target_filter(state, id, f, &ctx))
                    })
                    .count()
                    >= resolved + reserved_count
            }
            AbilityCost::Mana { cost } => {
                let excluded_sources = std::collections::HashSet::from([source]);
                super::casting::can_pay_ability_mana_cost_after_auto_tap_excluding(
                    state,
                    player,
                    source,
                    Some(ability_index),
                    cost,
                    &excluded_sources,
                )
            }
            // Same {T}+TapCreatures source-exclusion logic as `is_payable_in`'s
            // Composite arm, but Mana sub-costs use the mana-specific check.
            // CR 118.3 + CR 601.2h: the mana-ability payment path prompts its
            // object-using legs without look-ahead, so they are checked
            // `Unguided`.
            //
            // EXCLUSION (fail closed): the mana-ability payment path resolves a
            // chosen hand-discard through `find_non_self_discard`, which returns
            // only the FIRST such leg, so a composite holding two or more of them
            // would pay one discard and silently drop the rest (CR 601.2h forbids
            // partial payment). Such a mana ability is therefore never offered;
            // supporting it needs a multi-leg discard prompt in `mana_abilities`.
            AbilityCost::Composite { costs }
                if costs
                    .iter()
                    .filter(|c| {
                        matches!(
                            c,
                            AbilityCost::Discard {
                                selection: CardSelectionMode::Chosen,
                                self_scope: DiscardSelfScope::FromHand,
                                ..
                            }
                        )
                    })
                    .count()
                    >= 2 =>
            {
                false
            }
            AbilityCost::Composite { costs } => {
                costs.iter().all(|c| match c {
                    AbilityCost::TapCreatures {
                        requirement,
                        filter,
                        direction,
                    } => has_enough_tap_creatures(
                        state,
                        player,
                        source,
                        granter,
                        requirement,
                        filter,
                        *direction,
                        super::casting::tap_creatures_cost_excludes_source(
                            state, source, self, *direction,
                        ),
                        purpose,
                        false,
                    ),
                    other => other.is_payable_for_mana_ability(
                        state,
                        player,
                        source,
                        ability_index,
                        purpose,
                    ),
                }) && object_cost_legs_jointly_payable(
                    state,
                    player,
                    source,
                    granter,
                    costs,
                    ObjectLegPayment::Unguided,
                    CostSourceRole::AbilitySource,
                    ExileCostPopulation::PayerZones,
                )
            }
            // Every other kind has no mana-pool component — defer to the
            // generic 601.2b gate, which already handles it correctly.
            other => other.is_payable_in(
                state,
                player,
                source,
                Some(ability_index),
                ObjectLegPayment::Unguided,
                CostSourceRole::AbilitySource,
                purpose,
            ),
        }
    }

    fn is_payable_for_spell(&self, state: &GameState, player: PlayerId, source: ObjectId) -> bool {
        if spell_cost_support(self) != SpellCostSupport::Supported {
            return false;
        }
        self.is_payable_in(
            state,
            player,
            source,
            None,
            ObjectLegPayment::Unguided,
            CostSourceRole::SpellBeingCast,
            ManaActivationPurpose::Planning,
        )
    }

    fn is_payable_for_replacement(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
    ) -> bool {
        match self {
            // CR 118.3 + CR 614.12a: replacement costs are paid during
            // resolution. Their preview must use the same zone population as
            // payment, including unrestricted cards from all graveyards.
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } if !matches!(filter, Some(TargetFilter::SelfRef)) => {
                super::costs::find_eligible_exile_targets(
                    state,
                    player,
                    source,
                    None,
                    zone.unwrap_or(Zone::Graveyard),
                    filter.as_ref(),
                )
                .len()
                    >= *count as usize
            }
            AbilityCost::Composite { costs } => {
                costs.iter().all(|cost| match cost {
                    AbilityCost::TapCreatures {
                        requirement,
                        filter,
                        direction,
                    } => has_enough_tap_creatures(
                        state,
                        player,
                        source,
                        None,
                        requirement,
                        filter,
                        *direction,
                        super::casting::tap_creatures_cost_excludes_source(
                            state, source, self, *direction,
                        ),
                        ManaActivationPurpose::Planning,
                        false,
                    ),
                    other => other.is_payable_for_replacement(state, player, source),
                }) && object_cost_legs_jointly_payable(
                    state,
                    player,
                    source,
                    None,
                    costs,
                    ObjectLegPayment::Unguided,
                    CostSourceRole::AbilitySource,
                    ExileCostPopulation::ResolutionZones,
                )
            }
            _ => self.is_payable_in(
                state,
                player,
                source,
                None,
                ObjectLegPayment::Unguided,
                CostSourceRole::AbilitySource,
                ManaActivationPurpose::Planning,
            ),
        }
    }

    fn is_payable_for_activation(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: Option<usize>,
    ) -> bool {
        self.is_payable_in(
            state,
            player,
            source,
            ability_index,
            ObjectLegPayment::GuidedActivation,
            CostSourceRole::AbilitySource,
            ManaActivationPurpose::Planning,
        )
            // CR 614.17b + CR 121.2b: the whole cost's draws, per drawer, before
            // any leg is paid (each `EffectCost` leaf is admitted on its own above).
            && super::costs::activation_draw_legs_are_drawable(state, player, source, self)
    }
}

impl AbilityCostLegPayability for AbilityCost {
    fn is_payable_in(
        &self,
        state: &GameState,
        player: PlayerId,
        source: ObjectId,
        ability_index: Option<usize>,
        payment: ObjectLegPayment,
        role: CostSourceRole,
        purpose: ManaActivationPurpose,
    ) -> bool {
        let granting_object =
            super::casting::activated_ability_granting_object(state, source, ability_index);
        match self {
            // CR 601.2g: Mana affordability is checked by the mana payment step,
            // not the 601.2b choice-of-object gate.
            AbilityCost::Mana { .. } => true,
            // Un-card: saying a phrase requires that the player has opted in.
            AbilityCost::SayPhrase { .. } => state.un_actions.is_enabled(player),
            // CR 118.3: Tap/Untap availability is enforced at payment time
            // (the object must be in the correct state). This gate only concerns
            // choice-of-object eligibility.
            AbilityCost::Tap | AbilityCost::Untap => true,
            // CR 606.4: Positive loyalty is always payable. Negative loyalty
            // requires at least |amount| loyalty counters currently on source.
            AbilityCost::Loyalty { amount } => {
                if *amount >= 0 {
                    true
                } else {
                    let current = state
                        .objects
                        .get(&source)
                        .and_then(|o| o.loyalty(Reader::Rule))
                        .unwrap_or(0);
                    current as i32 >= -*amount
                }
            }
            // CR 601.2b: Sacrifice requires a choice of permanent; self-sacrifice
            // is always payable so long as the source exists on the battlefield.
            AbilityCost::Sacrifice(cost) => match &cost.requirement {
                SacrificeRequirement::ObjectCount {
                    bounds: CostObjectCount::Exactly { .. },
                }
                | SacrificeRequirement::Variable => {
                    if matches!(cost.target, TargetFilter::SelfRef) {
                        return state
                            .objects
                            .get(&source)
                            .is_some_and(|o| o.zone == Zone::Battlefield)
                            && !super::static_abilities::player_cant_sacrifice_as_cost(
                                state, player, source,
                            );
                    }
                    let eligible = super::casting::find_eligible_sacrifice_targets(
                        state,
                        player,
                        source,
                        granting_object,
                        &cost.target,
                    );
                    let (min_count, _) = super::casting::sacrifice_cost_bounds(
                        &cost.requirement,
                        eligible.len(),
                        None,
                    )
                    .expect("exact and variable sacrifices have selection bounds");
                    eligible.len() >= min_count
                }
                SacrificeRequirement::ObjectCount {
                    bounds: bounds @ CostObjectCount::AtLeast { .. },
                } => {
                    if role != CostSourceRole::SpellBeingCast
                        || matches!(cost.target, TargetFilter::SelfRef)
                    {
                        return false;
                    }
                    let eligible = super::casting::find_eligible_sacrifice_targets(
                        state,
                        player,
                        source,
                        granting_object,
                        &cost.target,
                    );
                    eligible.len() >= bounds.min_count()
                }
                SacrificeRequirement::Aggregate {
                    stat,
                    comparator,
                    value,
                } => {
                    let eligible = super::casting::find_eligible_sacrifice_targets(
                        state,
                        player,
                        source,
                        granting_object,
                        &cost.target,
                    );
                    let total_positive_power: i32 = match stat {
                        crate::types::ability::SacrificeAggregateStat::TotalPower => {
                            crate::game::arithmetic::sum_saturating_i32(
                                eligible
                                    .iter()
                                    .filter_map(|id| state.objects.get(id))
                                    .map(|obj| obj.power(Reader::Ability).unwrap_or(0))
                                    .filter(|&p| p > 0),
                            )
                        }
                    };
                    comparator.evaluate(total_positive_power, *value)
                }
                // CR 601.2g + CR 601.2h: membership and each member's permission are read when the cost is paid, after mana abilities may change them.
                SacrificeRequirement::All => true,
            },
            // CR 119.4 + CR 119.8 + CR 903.4: Life cost is payable iff life >= amount
            // and "can't lose life" locks do not apply. `amount` is a QuantityExpr
            // so dynamic refs (e.g. commander color identity count) resolve at
            // activation time against the current game state.
            AbilityCost::PayLife { amount } => {
                let resolved =
                    super::quantity::resolve_quantity(state, amount, player, source).max(0) as u32;
                super::life_costs::can_pay_life_cast_or_activation_cost(state, player, resolved)
            }
            // CR 601.2b: Discard requires a choice of card from hand.
            // For `self_ref`, the source card itself must still be in hand.
            AbilityCost::Discard {
                count,
                filter,
                self_scope,
                ..
            } => {
                let Some(p) = state.players.get(player.0 as usize) else {
                    return false;
                };
                if self_scope.is_source_card() {
                    return p.hand.contains(&source);
                }
                let resolved =
                    super::quantity::resolve_quantity(state, count, player, source).max(0) as usize;
                let effective_filter = cost_filter_before_x_announcement(filter.as_ref());
                // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
                // activated ability).
                let ctx = FilterContext::from_source_with_controller(source, player)
                    .with_granting_object(granting_object);
                p.hand
                    .iter()
                    .filter(|&&id| {
                        id != source
                            && !super::casting::is_spell_being_cast(state, id)
                            && !super::casting::is_held_by_payment_probe(state, id)
                            && effective_filter
                                .as_ref()
                                .is_none_or(|f| matches_target_filter(state, id, f, &ctx))
                    })
                    .count()
                    >= resolved
            }
            // CR 601.2b: Exile requires a choice of card from the specified zone.
            // Self-ref exile (e.g., Scavenge: "Exile this card from your
            // graveyard") is payable iff the source is currently in the
            // specified zone. For non-self exile costs, when the parser emits
            // `zone: None` because the filter implies battlefield permanents
            // (CR 117.1: "Exile a creature you control" — Food Chain class),
            // default to `Battlefield`. Otherwise default to `Hand` per the
            // legacy parser convention for non-typed-permanent exile costs.
            AbilityCost::Exile {
                count,
                zone,
                filter,
            } => {
                // CR 107.3a + CR 601.2b: X in this cost is chosen during
                // announcement. X=0 is legal, so the pre-announcement
                // affordability gate must not treat its compact sentinel as a
                // literal count that can never be met. "Any number" (March
                // cycle, Gorex) likewise always admits zero.
                if *count == EXILE_COST_X || *count == EXILE_COST_ANY_NUMBER {
                    return true;
                }
                if matches!(filter, Some(TargetFilter::SelfRef)) {
                    // CR 118.3 + CR 602.1a: "Exile this <self>" as an
                    // activation cost needs the source available to pay that
                    // cost. An explicit zone ("from your graveyard/hand")
                    // gates payability on that zone; a missing zone means the
                    // source's current zone — the ability is only active where
                    // the source functions (e.g. a land's "Exile this land"
                    // is paid from the battlefield), NOT the hand.
                    return match zone {
                        Some(z) => state.objects.get(&source).is_some_and(|o| o.zone == *z),
                        None => state.objects.contains_key(&source),
                    };
                }
                let zone = exile_cost_effective_zone(*zone, filter.as_ref());
                let effective_filter = cost_filter_before_x_announcement(filter.as_ref());
                eligible_exile_cost_objects(
                    state,
                    player,
                    source,
                    granting_object,
                    zone,
                    effective_filter.as_ref(),
                    *count,
                )
                .len()
                    >= *count as usize
            }
            // CR 702.167a/b: Craft's materials cost — payable iff enough
            // eligible objects exist across the battlefield/graveyard union
            // (excluding the source, whose self-exile is a separate cost).
            AbilityCost::ExileMaterials { materials, count } => {
                eligible_craft_materials(state, player, source, materials).len()
                    >= count.min_count()
            }
            // CR 701.59b: Can't collect evidence if the total mana value of the
            // graveyard cards that can be exiled as evidence is less than N.
            // CR 601.2a vs CR 602.2a: a spell being priced is one of them only
            // until announced, an ability's source stays one.
            AbilityCost::CollectEvidence { amount } => {
                super::effects::collect_evidence::can_collect_evidence(
                    state,
                    player,
                    role.spell_being_cast(source),
                    *amount,
                )
            }
            // CR 118.3 + CR 601.2b: An "exile any number of [filter] with
            // [aggregate] [cmp] N" cost is payable iff the aggregate over EVERY
            // eligible object (the maximal chosen set) satisfies the comparator.
            // For a `Sum`/`GE` threshold (Baron Helmut Zemo: ≥15 black symbols),
            // "exile all" is the maximal value, so this is the correct ceiling.
            AbilityCost::ExileWithAggregate {
                filter,
                function,
                property,
                comparator,
                value,
                zone,
            } => {
                let ids =
                    eligible_exile_with_aggregate_objects(state, player, source, filter, *zone);
                let total =
                    super::quantity::aggregate_property_over(state, &ids, *function, *property);
                comparator.evaluate(total, *value)
            }
            // CR 601.2b: Tapping N creatures requires N untapped creatures
            // matching the filter. The source is excluded only when a {T} cost
            // is also present (handled by the Composite arm); otherwise the
            // source is a valid choice (e.g. Morcant's "Tap three untapped
            // Elves" has no {T}, so Morcant herself is eligible).
            AbilityCost::TapCreatures {
                requirement,
                filter,
                direction,
            } => has_enough_tap_creatures(
                state,
                player,
                source,
                granting_object,
                requirement,
                filter,
                *direction,
                false,
                purpose,
                false,
            ),
            // CR 601.2b: RemoveCounter requires counters on the implied target.
            // If `target` is None, the source must have the required counters.
            // Otherwise, at least one matching permanent must carry N counters.
            // CR 107.2 / CR 107.3a: variable remove-counter costs are payable
            // before the final count is known.
            AbilityCost::RemoveCounter {
                count,
                counter_type,
                target,
                selection,
            } => {
                if is_variable_remove_counter_cost_count(*count) {
                    return true;
                }
                match target {
                    None => {
                        counter_on_object_for_selection(state, source, counter_type, *selection)
                            >= *count
                    }
                    Some(tf) => {
                        // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
                        // activated ability).
                        let ctx = FilterContext::from_source_with_controller(source, player)
                            .with_granting_object(granting_object);
                        let matching_counts = state.battlefield.iter().filter_map(|&id| {
                            state.objects.get(&id).and_then(|o| {
                                (o.controller == player
                                    && matches_target_filter(state, id, tf, &ctx))
                                .then(|| {
                                    counter_on_object_for_selection(
                                        state,
                                        id,
                                        counter_type,
                                        *selection,
                                    )
                                })
                            })
                        });
                        match selection {
                            CounterCostSelection::SingleObject => matching_counts
                                .into_iter()
                                .any(|available| available >= *count),
                            CounterCostSelection::AmongObjects => {
                                matching_counts.fold(0, u32::saturating_add) >= *count
                            }
                        }
                    }
                }
            }
            // CR 107.14: A player can pay {E} only if they have enough energy.
            // CR 107.3c: Resolve the `QuantityExpr` so dynamic amounts read game
            // state. `Variable("X")` resolves to 0 — always payable, which
            // triggers the variable-payment flow (mirrors `PaySpeed` below).
            AbilityCost::PayEnergy { amount } => {
                let resolved =
                    super::quantity::resolve_quantity(state, amount, player, source).max(0);
                super::restrictions::energy_available_for_payment(state, player) >= resolved as u32
            }
            // CR 702.179f: Pay-speed resolves the quantity, then checks against
            // current speed. `QuantityExpr::Ref(Variable)` resolves to 0, which
            // is always payable and triggers the variable-payment flow.
            AbilityCost::PaySpeed { amount } => {
                let resolved =
                    super::quantity::resolve_quantity(state, amount, player, source).max(0);
                let current = super::speed::effective_speed(state, player) as i32;
                resolved <= current
            }
            // CR 601.2b: Returning N permanents to hand requires N permanents
            // controlled by player matching filter. The `from_zone` axis is
            // only consumed by the unless-payment path, never by activation
            // costs — the standard battlefield-source check is correct here.
            AbilityCost::ReturnToHand {
                count,
                filter,
                from_zone: _,
            } => {
                super::casting::find_eligible_return_to_hand_targets(
                    state,
                    player,
                    source,
                    granting_object,
                    filter.as_ref(),
                )
                .len()
                    >= *count as usize
            }
            // CR 701.3d: An explicit unattach cost is payable only while the
            // source is an attached battlefield permanent controlled by player.
            AbilityCost::Unattach => state.objects.get(&source).is_some_and(|obj| {
                obj.zone == Zone::Battlefield
                    && obj.controller == player
                    && obj
                        .card_types
                        .subtypes
                        .iter()
                        .any(|subtype| subtype == "Equipment")
                    && obj.attached_to.is_some()
            }),
            // CR 701.3d + CR 601.2b: An unattach-from cost is payable iff the
            // source controls >= `count` battlefield attachments matching `filter`
            // currently attached to it. The generic eligibility count uses `n = 0`
            // (no mana-value floor); the divided-damage MV>=N narrowing lives in
            // the interactive detour (`find_eligible_unattach_for_cost_targets`).
            AbilityCost::UnattachFrom { filter, count } => {
                super::casting::find_eligible_unattach_for_cost_targets(
                    state,
                    player,
                    source,
                    granting_object,
                    filter,
                    0,
                )
                .len()
                    >= *count as usize
            }
            // CR 701.17b: "the player can't pay a cost that includes milling a
            // number of cards greater than the number of cards in their
            // library." The same rule's "if instructed to do so, they mill as
            // many as possible" allowance governs milling as an *effect* and
            // must not be read onto a cost. `count` is a plain `u32`, so no
            // quantity resolution is needed.
            AbilityCost::Mill { count } => state
                .players
                .get(player.0 as usize)
                .is_some_and(|p| state.library_of(p.id).len() >= *count as usize),
            // CR 701.43b: A permanent can be exerted even if it's not tapped
            // or has already been exerted; the cost itself is always payable.
            // CR 701.43c (off-battlefield) is enforced at payment time.
            AbilityCost::Exert => true,
            // CR 701.68b: Blight requires one creature that can receive the
            // total placement. Before X is announced only the zero minimum
            // is necessary for this proposal check.
            AbilityCost::Blight { count } => {
                if matches!(count, crate::types::ability::BlightCount::AnnouncedX { .. })
                    && role != CostSourceRole::SpellBeingCast
                {
                    return false;
                }
                super::effects::blight::can_pay_blight(state, player, count.with_announced_x(0))
            }
            // CR 601.2b: Reveal N matching cards requires them to exist in hand.
            // Filter-less reveal (self-reveal) is always payable — you can always
            // reveal the source spell you're casting.
            // CR 701.20a: A shared-quality constraint additionally requires a
            // count-sized subset of those cards to share the quality.
            AbilityCost::Reveal {
                count,
                filter,
                shared_quality,
            } => match filter {
                None => true,
                Some(f) => {
                    // CR 107.3a: X = 0 is a legal announcement, so before X is
                    // announced a symbolic count reads 0 (mirrors Discard).
                    let count = super::quantity::resolve_quantity(state, count, player, source)
                        .max(0) as usize;
                    let eligible = super::casting::find_eligible_reveal_targets(
                        state,
                        player,
                        source,
                        granting_object,
                        f,
                    );
                    reveal_cost_has_legal_selection(
                        state,
                        &eligible,
                        count,
                        shared_quality.as_ref(),
                    )
                }
            },
            AbilityCost::Behold {
                count,
                filter,
                type_choice,
                ..
            } => match type_choice {
                // Fixed-quality behold: >= count candidates of the fixed filter.
                None => {
                    super::casting_costs::eligible_behold_choices(state, player, source, filter)
                        .len()
                        >= *count as usize
                }
                // CR 601.2h: pre-choice behold — payable iff SOME creature type is
                // feasible (∃ a type with >= count beholdable creatures of it).
                Some(_) => !super::filter::feasible_behold_creature_types(
                    state, player, source, filter, *count,
                )
                .is_empty(),
            },
            // CR 601.2b: Every sub-cost must be payable. When the composite
            // includes {T}, the source is committed to the tap cost and must be
            // excluded from any TapCreatures eligibility count — it will be
            // tapped before TapCreatures is paid. CR 118.3 + CR 601.2h: legs
            // that use up chosen objects must also be payable together, each
            // with its own objects.
            AbilityCost::Composite { costs } => {
                costs.iter().all(|c| match c {
                    AbilityCost::TapCreatures {
                        requirement,
                        filter,
                        direction,
                    } => {
                        let exclude_source = super::casting::tap_creatures_cost_excludes_source(
                            state, source, self, *direction,
                        );
                        let project_source = *direction == TapStateChange::Untap
                            && !exclude_source
                            && super::casting::cost_has_direct_source_tap_leg(self)
                            && source_projects_tapped_into_untap_leg(
                                state,
                                player,
                                source,
                                granting_object,
                                filter,
                            );
                        has_enough_tap_creatures(
                            state,
                            player,
                            source,
                            granting_object,
                            requirement,
                            filter,
                            *direction,
                            exclude_source,
                            purpose,
                            project_source,
                        )
                    }
                    other => other.is_payable_in(
                        state,
                        player,
                        source,
                        ability_index,
                        payment,
                        role,
                        purpose,
                    ),
                }) && object_cost_legs_jointly_payable(
                    state,
                    player,
                    source,
                    granting_object,
                    costs,
                    payment,
                    role,
                    ExileCostPopulation::PayerZones,
                )
            }
            // CR 118.12a: Disjunctive — payable if **any** sub-cost is
            // payable. The interactive choice is surfaced at resolution via
            // `WaitingFor::UnlessPaymentChooseCost`; the activation-time
            // gate only needs at least one branch to be reachable.
            AbilityCost::OneOf { costs } => costs.iter().any(|c| {
                // CR 601.2h: on a spell, a branch without a payment can't be chosen.
                (role != CostSourceRole::SpellBeingCast
                    || spell_cost_support(c) == SpellCostSupport::Supported)
                    && c.is_payable_in(state, player, source, ability_index, payment, role, purpose)
            }),
            // CR 601.2b + CR 701.67a: Waterbend composes a mana cost with a
            // tap-creature-or-artifact-to-help option (the whole point of the
            // keyword). The plain auto-tap pre-check (`can_pay_cost_after_auto_tap`)
            // only considers real mana-producing sources (lands, mana rocks) and
            // has no notion of Waterbend's own tap-to-help mechanic, so it wrongly
            // rejected activation whenever the player lacked N generic mana from
            // real mana sources even with plenty of untapped eligible creatures to
            // tap (issue #4966) — silently suppressing the ability (and its
            // effect) before the player ever got a chance to pay via tapping.
            // `can_feasibly_pay_activation_mana_cost_with_tap_payment_mode` is
            // the ACTIVATION-context sibling of the helper the spell-cast
            // "additional cost: you may waterbend N" path uses; it falls back
            // to the plain auto-tap check first, so payment from a mana
            // pool/sources alone is unaffected. The activation context matters
            // for CR 106.6 restricted mana: this gate is probing an activated
            // ability's cost, so activation-only mana
            // (`ManaRestriction::OnlyForActivation`) must count toward
            // affordability and spell-only mana must not — a spell context
            // here would disagree with the actual payment step
            // (`PaymentContext::Activation`) in both directions. The
            // activation's own exact index is threaded through for the same
            // reason: the real payment step resolves its tag and color rider
            // from that same definition (`casting.rs`), so CR 106.6 tag-scoped mana
            // (`ManaRestriction::OnlyForTaggedActivation`, Quinjet's power-up
            // mana) must be visible to this gate too — otherwise a Waterbend
            // cost fundable only by that mana is suppressed before the player
            // is offered the ability.
            AbilityCost::Waterbend { cost } => {
                super::casting::can_feasibly_pay_activation_mana_cost_with_tap_payment_mode(
                    state,
                    player,
                    source,
                    cost,
                    crate::types::game_state::ConvokeMode::Waterbend,
                    ability_index,
                )
            }
            // CR 702.49: Ninjutsu requires at least one returnable creature for
            // the variant. Mana affordability is deferred to payment (per CR 601.2g).
            AbilityCost::NinjutsuFamily { variant, .. } => {
                !super::keywords::returnable_creatures_for_variant(state, player, variant)
                    .is_empty()
            }
            // CR 118.3: a chosen-permanent counter cost needs a permanent that
            // can receive its counters, and a library cost needs enough eligible
            // cards. A life-gain cost needs an eligible recipient (the spell
            // offer can account for a lock a mana ability removes). Spells pass
            // `spell_cost_support` first. Activations and replacements treat
            // an unrecognized instruction as payable, except life gain with no payer.
            AbilityCost::EffectCost { effect } => {
                if let Some(leg) = self.counters_on_chosen_permanent_cost() {
                    return super::effects::counters::counter_cost_recipients(
                        state,
                        player,
                        source,
                        granting_object,
                        leg,
                    )
                    .next()
                    .is_some();
                }
                if let Some(leg) = self.chosen_cards_to_library_cost() {
                    return super::casting::find_eligible_exile_for_cost_targets(
                        state,
                        player,
                        source,
                        super::casting::ExileCostSource::Ability,
                        granting_object,
                        leg.zone,
                        Some(leg.filter),
                    )
                    .len()
                        >= leg.count as usize;
                }
                match self.spell_effect_cost() {
                    Some(SpellEffectCost::PlayerRecipient(PlayerRecipientCost::GainLife {
                        recipient,
                        selection,
                        ..
                    })) => !matches!(
                        super::life_costs::life_gain_cost_recipients(
                            state, player, source, recipient, selection,
                        ),
                        super::life_costs::LifeGainCostRecipients::Unpayable
                    ),
                    Some(SpellEffectCost::RevealHand) => true,
                    Some(SpellEffectCost::Unrecognized) | None => !matches!(
                        effect.as_ref(),
                        crate::types::ability::Effect::GainLife { .. }
                    ),
                }
            }
            // CR 601.2b: Unimplemented costs are conservatively treated as payable
            // so the existing `Unimplemented` fallback paths are not further gated.
            AbilityCost::Unimplemented { .. } => true,
            // CR 118.4 + CR 107.3c: Dynamic-generic mana primarily appears in
            // unless-pay contexts. The activation-time payability check
            // resolves the quantity to a fixed amount and treats the cost as
            // mana — same as `AbilityCost::Mana { .. }` (whose mana
            // affordability is delegated to CR 601.2g per the comment above).
            AbilityCost::ManaDynamic { .. } => true,
            // CR 702.24a: `PerCounter` is used today only in unless-payment
            // flows (cumulative upkeep), where Task 6's runtime expansion
            // resolves the multiplier against game state and re-runs payability
            // on the expanded base. Treat as conservatively payable here so
            // the activation-time 601.2b gate doesn't reject the wrapper
            // unseen — actual payability is decided post-expansion.
            AbilityCost::PerCounter { .. } => true,
            // CR 118.9 + CR 601.2g: a borrowed keyword cost resolves to a concrete
            // `ManaCost` at cast time; like `Mana`/`ManaDynamic`, mana
            // affordability is decided by the separate mana-payment step, not this
            // choice-of-object gate.
            AbilityCost::KeywordCostOfCastSpell { .. } => true,
            // CR 702.21a + CR 122.1: Ward's player-counter cost is never paid
            // as an activation cost (only at resolution, via the unless-pay
            // round trip), and it has no affordability limit — always payable.
            AbilityCost::GetPlayerCounters { .. } => true,
        }
    }
}

/// CR 701.20a: Whether every object in `cards` has at least one value of
/// `quality` in common with all the others ("two cards that share a color").
/// The single authority for reveal-cost shared-quality checks, used by both the
/// payability probe and the payment validator. Colorless cards share no color,
/// so a set whose running intersection is empty never qualifies.
///
/// For fewer than two cards, this returns `false` because a reveal cost
/// requiring shared quality cannot be satisfied with fewer than the required
/// number of cards. The group-check authority in `filter::objects_have_common_quality_value`
/// treats fewer than two as vacuously true for target validation, so we handle
/// the reveal-specific cardinality requirement here before delegating.
pub(crate) fn cards_share_quality(
    state: &GameState,
    cards: &[ObjectId],
    quality: &SharedQuality,
) -> bool {
    // Reveal costs require at least 2 cards to share a quality.
    // This differs from target validation which is vacuously true for < 2.
    if cards.len() < 2 {
        return false;
    }
    super::filter::objects_have_common_quality_value(state, cards, quality)
}

/// CR 701.20a: Size of the largest subset of `cards` that satisfies
/// `cards_share_quality` — the most cards sharing one value of `quality`.
pub(crate) fn largest_shared_quality_group(
    state: &GameState,
    cards: &[ObjectId],
    quality: &SharedQuality,
) -> usize {
    let mut tally: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for id in cards {
        let Some(obj) = state.objects.get(id) else {
            continue;
        };
        for value in super::filter::object_shared_quality_values_public(
            obj,
            quality,
            &state.all_creature_types,
        ) {
            *tally.entry(value).or_default() += 1;
        }
    }
    super::extremum::greatest(tally.into_values()).unwrap_or(0)
}

/// CR 601.2b + CR 701.20a: Whether a reveal cost has a legal selection —
/// `count` of the `eligible` cards, all sharing `shared_quality` when the cost
/// carries one. Single payability authority for every reveal-cost route.
pub(crate) fn reveal_cost_has_legal_selection(
    state: &GameState,
    eligible: &[ObjectId],
    count: usize,
    shared_quality: Option<&SharedQuality>,
) -> bool {
    let Some(quality) = shared_quality else {
        return eligible.len() >= count;
    };
    // CR 107.3a: X = 0 is a legal announcement. Revealing 0 cards trivially
    // satisfies any shared-quality constraint (vacuous truth).
    if count == 0 {
        return true;
    }
    if count > eligible.len() {
        return false;
    }
    if count < 2 {
        // Reveal costs with shared quality require at least 2 cards to share.
        // If count < 2 (and not 0), the constraint cannot be satisfied.
        return false;
    }
    // CR 701.20a: A selection of `count` cards that share `quality` exists iff
    // the largest subset sharing any single value of `quality` is at least `count`.
    largest_shared_quality_group(state, eligible, quality) >= count
}

/// CR 601.2h + CR 701.26b: whether the cost's own written `{T}` symbol makes
/// the source available to a later Untap-direction `TapCreatures` leg. The
/// source must be an untapped, payer-controlled permanent that can be tapped,
/// match the untap filter, and be able to become untapped once tapped.
pub(super) fn source_projects_tapped_into_untap_leg(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    filter: &TargetFilter,
) -> bool {
    let ctx = FilterContext::from_source_with_controller(source, player)
        .with_granting_object(granting_object);
    state.objects.get(&source).is_some_and(|object| {
        object.zone == Zone::Battlefield
            && object.controller == player
            && !object.tapped
            && !super::restrictions::object_cant_tap(state, source)
            && !super::replacement::untap_would_be_prevented(state, source)
            && matches_target_filter(state, source, filter, &ctx)
    })
}

/// CR 601.2b: A `TapCreatures` cost is payable iff the untapped, filter-matching
/// creatures the player controls satisfy its `requirement`: at least `count` of
/// them for `Count`, or aggregate total positive power meeting the comparator
/// for `Aggregate` (Crew CR 702.122a / Saddle CR 702.171a / Teamwork). CR 208.1:
/// power is the aggregate axis; negative powers contribute 0 (mirrors the
/// sacrifice-aggregate payability check).
#[allow(clippy::too_many_arguments)]
fn has_enough_tap_creatures(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    requirement: &TapCreaturesRequirement,
    filter: &TargetFilter,
    direction: TapStateChange,
    exclude_source: bool,
    purpose: ManaActivationPurpose,
    project_source_after_own_tap: bool,
) -> bool {
    let mut eligible: Vec<ObjectId> = tap_creature_candidates(
        state,
        player,
        source,
        granting_object,
        filter,
        direction,
        exclude_source,
        purpose,
    )
    .collect();
    if project_source_after_own_tap && !eligible.contains(&source) {
        eligible.push(source);
    }
    match requirement {
        TapCreaturesRequirement::Count { count } => eligible.len() >= *count as usize,
        // CR 107.3a + CR 601.2b: the offer precedes the announcement.
        TapCreaturesRequirement::AnnouncedX => true,
        // CR 107.1c: "any number" includes zero, so no board refuses it.
        TapCreaturesRequirement::AnyNumber => true,
        TapCreaturesRequirement::ResolutionX => false,
        TapCreaturesRequirement::Aggregate {
            stat: TapCreaturesAggregateStat::TotalPower,
            comparator,
            value,
            // Activation pays singular; `collective` is a resolution-only
            // flag the parser never stamps on activatable costs.
            ..
        } => {
            let total_positive_power = crate::game::arithmetic::sum_saturating_i32(
                eligible
                    .into_iter()
                    .filter_map(|id| state.objects.get(&id))
                    .map(|obj| obj.power(Reader::Ability).unwrap_or(0))
                    .filter(|&p| p > 0),
            );
            comparator.evaluate(total_positive_power, *value)
        }
    }
}

/// CR 601.2b + CR 701.26a + CR 701.26b: the permanents a `TapCreatures` cost
/// can act on in `direction`. `Tap` requires untapped, payer-controlled,
/// filter-matching permanents that can become tapped (CR 701.26a); `Untap`
/// requires tapped, filter-matching permanents whose untap isn't prevented
/// (CR 701.26b + CR 614.17b) without imposing payer control beyond the filter.
/// "You" in a cost is the cost's payer (CR 109.5).
#[allow(clippy::too_many_arguments)]
pub(super) fn tap_creature_candidates<'a>(
    state: &'a GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    filter: &'a TargetFilter,
    direction: TapStateChange,
    exclude_source: bool,
    purpose: ManaActivationPurpose,
) -> impl Iterator<Item = ObjectId> + 'a {
    let ctx = FilterContext::from_source_with_controller(source, player)
        .with_granting_object(granting_object);
    state.battlefield.iter().copied().filter(move |&id| {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_tap_creature_cost_visit();
        if exclude_source && id == source {
            return false;
        }
        !purpose.excludes_held(state, id)
            && super::casting::tap_state_change_cost_eligible(
                state, id, player, filter, &ctx, direction,
            )
    })
}

/// CR 118.3 + CR 601.2h: one object leg of a spell's cost whose objects must
/// stay available beside the mana payment (battlefield objects, or hand and
/// graveyard cards a mana ability's cost could consume): exactly `count` of
/// `candidates`, held for the leg's `reserved_use`.
#[derive(Debug, Clone)]
pub(super) struct ReservableLeg {
    pub(super) reserved_use: super::casting::ReservedUse,
    pub(super) count: usize,
    pub(super) candidates: Vec<ObjectId>,
}

/// CR 118.3 + CR 601.2h: the legs of a spell's cost `legs` that hold
/// battlefield objects beside its mana: a counted `TapCreatures` leg (the
/// objects must stay untapped, CR 118.3), and each counted sacrifice, exile or
/// return leg over battlefield objects (CR 601.2g: they may be tapped for mana
/// first, but must still be there). Hand and graveyard legs are
/// [`reservable_card_legs`]'s; a leg whose count the joint model doesn't
/// represent isn't reserved.
pub(super) fn reservable_battlefield_legs(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    legs: &[AbilityCost],
) -> Vec<ReservableLeg> {
    let mut reservable = Vec::new();
    for leg in legs {
        if let AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::Count { count },
            filter,
            direction,
        } = leg
        {
            let reserved_use = if direction.is_tap() {
                super::casting::ReservedUse::Untapped
            } else {
                // CR 701.26b: an untap-cost candidate is already tapped, so the
                // reservation only keeps it present for the selected set.
                super::casting::ReservedUse::Present
            };
            reservable.push(ReservableLeg {
                reserved_use,
                count: *count as usize,
                candidates: tap_creature_candidates(
                    state,
                    player,
                    source,
                    None,
                    filter,
                    *direction,
                    false,
                    ManaActivationPurpose::Planning,
                )
                .collect(),
            });
            continue;
        }
        let mut object_legs = Vec::new();
        collect_object_cost_legs(
            state,
            player,
            source,
            None,
            leg,
            CostSourceRole::SpellBeingCast,
            ExileCostPopulation::PayerZones,
            &mut object_legs,
        );
        for object_leg in object_legs {
            let ObjectLegDemand::Exactly(count) = object_leg.demand else {
                continue;
            };
            let candidates: Vec<ObjectId> = object_leg
                .candidates
                .into_iter()
                .filter(|id| state.battlefield.contains(id))
                .collect();
            if !candidates.is_empty() {
                reservable.push(ReservableLeg {
                    reserved_use: super::casting::ReservedUse::Present,
                    count,
                    candidates,
                });
            }
        }
    }
    reservable
}

/// CR 118.3 + CR 601.2h: the hand and graveyard legs of a spell's cost whose
/// cards a mana ability's cost could also consume. `fodder` is the set of cards
/// such abilities can spend ([`super::mana_sources::mana_ability_card_fodder`]);
/// a counted leg none of whose candidates is in it changes no mana probe and
/// isn't reserved. The spell itself is never a candidate: it is on the stack
/// when its costs are paid (CR 601.2a).
pub(super) fn reservable_card_legs(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    legs: &[AbilityCost],
    fodder: &std::collections::HashSet<ObjectId>,
) -> Vec<ReservableLeg> {
    let mut reservable = Vec::new();
    for leg in legs {
        if matches!(leg, AbilityCost::TapCreatures { .. }) {
            continue;
        }
        let mut object_legs = Vec::new();
        collect_object_cost_legs(
            state,
            player,
            source,
            None,
            leg,
            CostSourceRole::SpellBeingCast,
            ExileCostPopulation::PayerZones,
            &mut object_legs,
        );
        for object_leg in object_legs {
            let ObjectLegDemand::Exactly(count) = object_leg.demand else {
                continue;
            };
            let candidates: Vec<ObjectId> = object_leg
                .candidates
                .into_iter()
                .filter(|id| *id != source && !state.battlefield.contains(id))
                .collect();
            if candidates.iter().any(|id| fodder.contains(id)) {
                reservable.push(ReservableLeg {
                    reserved_use: super::casting::ReservedUse::Present,
                    count,
                    candidates,
                });
            }
        }
    }
    reservable
}

/// CR 118.3: every object `cost`, a cost of an ability of `source`, could be
/// paid with: the candidates of each of its object-using legs.
pub(super) fn object_cost_candidates(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    cost: &AbilityCost,
) -> Vec<ObjectId> {
    let mut legs = Vec::new();
    collect_object_cost_legs(
        state,
        player,
        source,
        None,
        cost,
        CostSourceRole::AbilitySource,
        ExileCostPopulation::PayerZones,
        &mut legs,
    );
    legs.into_iter().flat_map(|leg| leg.candidates).collect()
}

/// CR 117.1 + CR 118.3: Infer the source zone for a non-self
/// `AbilityCost::Exile`. Explicit zones are authoritative. A missing zone
/// keeps the existing parser convention: permanent-implying filters mean
/// battlefield, otherwise hand.
pub(super) fn exile_cost_effective_zone(zone: Option<Zone>, filter: Option<&TargetFilter>) -> Zone {
    zone.unwrap_or_else(|| match filter {
        // CR 201.5a + CR 113.6: a zone-less cost naming its granter exiles the
        // granter, whose granting ability functions only on the battlefield.
        Some(TargetFilter::GrantingObject { .. }) => Zone::Battlefield,
        Some(f) if crate::game::filter::filter_implies_battlefield_permanent(f) => {
            Zone::Battlefield
        }
        _ => Zone::Hand,
    })
}

/// CR 117.1 + CR 118.3: Objects in `zone` (`player`'s own for hand/graveyard/library) that
/// can be exiled to pay a non-self `AbilityCost::Exile`, excluding `source` and,
/// CR 601.2a, any spell being cast (`casting::is_spell_being_cast`).
///
/// `Zone::Library` is deterministic top-of-library payment, not a choice. Only
/// the top `count` cards are eligible, and filtered library exile costs are not
/// surfaced because the existing AST shape represents "exile the top N cards".
pub(super) fn eligible_exile_cost_objects(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    granting_object: Option<ObjectIncarnationRef>,
    zone: Zone,
    filter: Option<&TargetFilter>,
    count: u32,
) -> Vec<ObjectId> {
    let Some(p) = state.players.get(player.0 as usize) else {
        return Vec::new();
    };
    let ids: Box<dyn Iterator<Item = ObjectId> + '_> = match zone {
        Zone::Hand => Box::new(p.hand.iter().copied()),
        Zone::Graveyard => Box::new(state.graveyard_of(p.id).iter().copied()),
        Zone::Library => {
            if filter.is_some() {
                return Vec::new();
            }
            return state
                .library_of(p.id)
                .iter()
                .copied()
                .filter(|id| *id != source)
                .take(count as usize)
                .collect();
        }
        // Battlefield exile/etc. — fall back to iterating the object set by zone.
        // CR 701.13a + CR 109.5: exiling needs no control; the cost's "you" is the payer.
        _ => {
            let ctx = FilterContext::from_source_with_controller(source, player)
                .with_granting_object(granting_object);
            // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
            let pile = filter.and_then(|f| crate::game::filter::scan_linked_pile(state, f, &ctx));
            let ctx = ctx.scoped_to(&pile);
            return state
                .objects
                .values()
                .filter(|o| {
                    o.zone == zone
                        && o.id != source
                        // CR 118.3: a permanent held for another leg of this cast's
                        // cost can't pay this one.
                        && !super::casting::is_held_by_payment_probe(state, o.id)
                        && filter.is_none_or(|f| matches_target_filter(state, o.id, f, &ctx))
                })
                .map(|o| o.id)
                .collect();
        }
    };
    let effective_filter = cost_filter_before_x_announcement(filter);
    let filter_ref = effective_filter.as_ref();
    // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
    // activated ability).
    let ctx = FilterContext::from_source_with_controller(source, player)
        .with_granting_object(granting_object);
    ids.filter(|&id| {
        id != source
            && !super::casting::is_spell_being_cast(state, id)
            && !super::casting::is_held_by_payment_probe(state, id)
            && filter_ref.is_none_or(|f| matches_target_filter_in_owner_zone(state, id, f, &ctx))
    })
    .collect()
}

/// CR 117.1 + CR 601.2b: Objects eligible to be exiled for an
/// `AbilityCost::ExileWithAggregate` — cards in `zone` matching `filter`,
/// excluding the ability source. Single source of truth for both the payability
/// ceiling (aggregate over ALL eligible) and the interactive payment prompt's
/// `choices`. Uses the owner-zone matcher so `controller: You` / `InZone` /
/// `Owned` predicates resolve against non-battlefield cards (CR 400.3: a card in
/// a graveyard is owned by, and controlled relative to, its owner). The filter's
/// `controller: You` binds to `player` via the source-controller override.
pub(crate) fn eligible_exile_with_aggregate_objects(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    filter: &TargetFilter,
    zone: Zone,
) -> Vec<ObjectId> {
    let ctx = FilterContext::from_source_with_controller(source, player);
    // CR 607.2a: a pile filter's direct `ExiledBySource` membership reads the link store once for this scan, not per candidate.
    let pile = crate::game::filter::scan_linked_pile(state, filter, &ctx);
    let ctx = ctx.scoped_to(&pile);
    let zone_ids: Vec<ObjectId> = match (zone, state.players.get(player.0 as usize)) {
        (Zone::Graveyard, Some(p)) => state.graveyard_of(p.id).iter().copied().collect(),
        (Zone::Hand, Some(p)) => p.hand.iter().copied().collect(),
        // Other zones (battlefield/exile) — scan the object table by zone.
        _ => state
            .objects
            .values()
            .filter(|o| o.zone == zone)
            .map(|o| o.id)
            .collect(),
    };
    zone_ids
        .into_iter()
        .filter(|&id| {
            id != source
                // CR 601.2a: a spell being cast is on the stack, not in `zone`.
                && !super::casting::is_spell_being_cast(state, id)
                && !super::casting::is_held_by_payment_probe(state, id)
                && matches_target_filter_in_owner_zone(state, id, filter, &ctx)
        })
        .collect()
}

/// CR 702.167a/b: Objects eligible to be exiled as the materials of a craft
/// ability — the union of (a) permanents on the battlefield the player controls
/// and (b) cards in the player's graveyard, in both cases matching `materials`
/// and excluding `source` (whose self-exile is a separate cost component;
/// excluding it is required for "craft with artifact" on an artifact source).
///
/// `materials` is the dual-zone `TargetFilter::Or` produced by
/// `craft_materials_filter`; the battlefield leg is evaluated with the normal
/// filter evaluator while the graveyard leg uses the owner-zone evaluator so
/// `InZone`/`Owned` predicates resolve against non-battlefield cards. Returns
/// every eligible object; the caller enforces the materials count via
/// `len() >= count`.
pub(crate) fn eligible_craft_materials(
    state: &GameState,
    player: PlayerId,
    source: ObjectId,
    materials: &TargetFilter,
) -> Vec<ObjectId> {
    // "You" in a cost is the cost's payer (CR 109.5 when paying for a spell or an
    // activated ability).
    let ctx = FilterContext::from_source_with_controller(source, player);
    let mut out: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|&id| {
            id != source
                && state
                    .objects
                    .get(&id)
                    .is_some_and(|o| o.controller == player)
                && matches_target_filter(state, id, materials, &ctx)
        })
        .collect();
    if let Some(p) = state.players.get(player.0 as usize) {
        out.extend(state.graveyard_of(p.id).iter().copied().filter(|&id| {
            id != source && matches_target_filter_in_owner_zone(state, id, materials, &ctx)
        }));
    }
    out
}

/// Count counters of the given kind on an object.
/// CR 122.1 + CR 118.3: Count counters on `id` matching `kind`. `Any` sums
/// across every counter type currently on the object (Loch Mare's untyped
/// "remove a counter" cost — CR 118.3: the ability is payable iff the object
/// has at least one counter of any kind); `OfType(t)` reads the specific
/// entry. CR 122.1: counters of the same kind are interchangeable.
fn counter_on_object(
    state: &GameState,
    id: ObjectId,
    kind: &crate::types::counter::CounterMatch,
) -> u32 {
    let Some(obj) = state.objects.get(&id) else {
        return 0;
    };
    match kind {
        // CR 122.1: exact total clamped to u32. The count feeds only "can remove
        // at least N" availability checks, so clamping preserves every such answer.
        crate::types::counter::CounterMatch::Any => {
            u32::try_from(kind.count_in(obj.counters(Reader::Ability))).unwrap_or(u32::MAX)
        }
        crate::types::counter::CounterMatch::OfType(t) => {
            obj.counters(Reader::Ability).get(t).copied().unwrap_or(0)
        }
    }
}

fn counter_on_object_for_selection(
    state: &GameState,
    id: ObjectId,
    kind: &crate::types::counter::CounterMatch,
    selection: CounterCostSelection,
) -> u32 {
    match (kind, selection) {
        #[expect(clippy::disallowed_methods, reason = "bounds an announced X")]
        (crate::types::counter::CounterMatch::Any, CounterCostSelection::SingleObject) => state
            .objects
            .get(&id)
            .and_then(|obj| obj.counters(Reader::Ability).values().copied().max())
            .unwrap_or(0),
        _ => counter_on_object(state, id, kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::GameScenario;
    use crate::types::ability::{
        AggregateFunction, ControllerRef, DamageKindFilter, FilterProp, ObjectProperty,
        PlayerRelation, PossessionAxis, QuantityExpr, SacrificeCost, TargetFilter, TypeFilter,
        TypedFilter,
    };
    use crate::types::mana::ManaCost;

    const P0: PlayerId = PlayerId(0);

    #[test]
    fn exact_and_minimum_sacrifices_have_distinct_payment_roles() {
        let mut scenario = GameScenario::new();
        let source = scenario
            .add_artifact_from_oracle(P0, "Ability source", "")
            .id();
        scenario.add_creature(P0, "First creature", 1, 1);
        let cost = |bounds| {
            AbilityCost::Sacrifice(SacrificeCost::new(
                TypedFilter::creature().into(),
                SacrificeRequirement::ObjectCount { bounds },
            ))
        };
        let exact = cost(CostObjectCount::exactly(2));
        let minimum = cost(CostObjectCount::at_least(2));
        assert!(!exact.is_payable_for_activation(&scenario.state, P0, source, None));
        assert!(!exact.is_payable_for_spell(&scenario.state, P0, source));
        assert!(!minimum.is_payable_for_spell(&scenario.state, P0, source));

        scenario.add_creature(P0, "Second creature", 1, 1);
        assert!(exact.is_payable_for_activation(&scenario.state, P0, source, None));
        assert!(exact.is_payable_for_spell(&scenario.state, P0, source));
        assert!(minimum.is_payable_for_spell(&scenario.state, P0, source));
        assert!(!minimum.is_payable_for_activation(&scenario.state, P0, source, None));
    }

    /// CR 701.20a: "Cards that share a color" needs one color common to EVERY
    /// revealed card. Blue-red + blue + red pairwise-overlap with the first card
    /// but share nothing as a set; and the payability probe finds a legal pair
    /// only when one exists in the eligible pool.
    #[test]
    fn shared_quality_reveal_intersects_across_every_card() {
        use crate::types::mana::{ManaColor, ManaCost};
        let mut scenario = GameScenario::new();
        let mut card = |name: &str, colors: Vec<ManaColor>| {
            scenario
                .add_creature_to_hand(P0, name, 1, 1)
                .with_mana_cost(ManaCost::generic(1))
                .with_color(colors)
                .id()
        };
        let blue_red = card("Blue Red", vec![ManaColor::Blue, ManaColor::Red]);
        let blue = card("Blue", vec![ManaColor::Blue]);
        let red = card("Red", vec![ManaColor::Red]);
        let green = card("Green", vec![ManaColor::Green]);
        let runner = scenario.build();
        let state = runner.state();
        let color = SharedQuality::Color;

        assert!(cards_share_quality(state, &[blue_red, blue], &color));
        assert!(cards_share_quality(state, &[blue_red, red], &color));
        assert!(
            !cards_share_quality(state, &[blue_red, blue, red], &color),
            "blue-red, blue, red share no single color"
        );

        assert!(reveal_cost_has_legal_selection(
            state,
            &[green, blue, blue_red],
            2,
            Some(&color)
        ));
        assert!(!reveal_cost_has_legal_selection(
            state,
            &[green, blue, red],
            2,
            Some(&color)
        ));
        assert!(!reveal_cost_has_legal_selection(
            state,
            &[blue_red, blue, red],
            3,
            Some(&color)
        ));
        // Largest group sharing one color bounds a symbolic reveal count.
        assert_eq!(
            largest_shared_quality_group(state, &[blue_red, blue, red, green], &color),
            2
        );
        assert_eq!(largest_shared_quality_group(state, &[], &color), 0);
        assert!(!reveal_cost_has_legal_selection(
            state,
            &[blue_red, blue],
            3,
            Some(&color)
        ));
        assert!(reveal_cost_has_legal_selection(
            state,
            &[green, blue, red],
            2,
            None
        ));

        // CR 601.2h: 30 cards (29 blue, 1 red) with reveal count 30.
        // Cardinality check passes (30 == 30), but largest shared group is 29 < 30.
        // Must reject in O(N) without exponential search.
        let mut large_scenario = GameScenario::new();
        let mut large_pool = Vec::new();
        for i in 1..=29 {
            large_pool.push(
                large_scenario
                    .add_creature_to_hand(PlayerId(0), &format!("Blue {i}"), 1, 1)
                    .with_color(vec![ManaColor::Blue])
                    .id(),
            );
        }
        // Create red card in the SAME scenario to avoid ObjectId collision
        large_pool.push(
            large_scenario
                .add_creature_to_hand(PlayerId(0), "Red", 1, 1)
                .with_color(vec![ManaColor::Red])
                .id(),
        );
        let runner = large_scenario.build();
        let state = runner.state();
        assert!(!reveal_cost_has_legal_selection(
            state,
            &large_pool,
            30,
            Some(&color)
        ));
        assert!(reveal_cost_has_legal_selection(
            state,
            &large_pool[..29],
            29,
            Some(&color)
        ));
    }

    /// CR 109.2 + CR 118.3: the zone a zone-less exile cost reads from is
    /// decided by whether its filter describes a permanent. A description
    /// that only SOMETIMES names a permanent does not: "creature or instant"
    /// (`AnyOf` / `Or`) and "nonland" (`Non`) keep the hand default, while
    /// "artifact or creature" and "creature" mean the battlefield. Pinned at
    /// this seam (issue #8795 review): with existential aggregation over a
    /// disjunction, or `Non` read through to its inner type, the first three
    /// rows answered `Battlefield`.
    #[test]
    fn exile_cost_zone_default_treats_only_an_unambiguous_permanent_description_as_battlefield() {
        fn typed(types: Vec<TypeFilter>) -> TargetFilter {
            TargetFilter::Typed(TypedFilter {
                type_filters: types,
                ..Default::default()
            })
        }
        let rows: [(&str, TargetFilter, Zone); 7] = [
            (
                "the granter",
                TargetFilter::GrantingObject { bound: None },
                Zone::Battlefield,
            ),
            (
                "creature or instant (AnyOf)",
                typed(vec![TypeFilter::AnyOf(vec![
                    TypeFilter::Creature,
                    TypeFilter::Instant,
                ])]),
                Zone::Hand,
            ),
            (
                "creature or instant (Or)",
                TargetFilter::Or {
                    filters: vec![
                        typed(vec![TypeFilter::Creature]),
                        typed(vec![TypeFilter::Instant]),
                    ],
                },
                Zone::Hand,
            ),
            (
                "nonland card",
                typed(vec![
                    TypeFilter::Card,
                    TypeFilter::Non(Box::new(TypeFilter::Land)),
                ]),
                Zone::Hand,
            ),
            (
                "artifact or creature (AnyOf)",
                typed(vec![TypeFilter::AnyOf(vec![
                    TypeFilter::Artifact,
                    TypeFilter::Creature,
                ])]),
                Zone::Battlefield,
            ),
            (
                "artifact creature (conjunctive terms)",
                typed(vec![TypeFilter::Artifact, TypeFilter::Creature]),
                Zone::Battlefield,
            ),
            (
                "creature",
                typed(vec![TypeFilter::Creature]),
                Zone::Battlefield,
            ),
        ];
        for (label, filter, expected) in rows {
            assert_eq!(
                exile_cost_effective_zone(None, Some(&filter)),
                expected,
                "{label}"
            );
        }
        assert_eq!(
            exile_cost_effective_zone(
                Some(Zone::Graveyard),
                Some(&typed(vec![TypeFilter::Creature]))
            ),
            Zone::Graveyard,
            "an explicit zone is authoritative"
        );
    }

    /// `TargetFilter::PlayerMatching` is a recursive carrier. Each of
    /// the three nested-object-population payloads must be reached by BOTH the
    /// detector and the relaxer, or an `X` mana-value constraint survives cost
    /// pre-announcement (when `X` is not yet chosen) inside a player predicate.
    ///
    /// Discriminating by construction: every row is `PlayerMatching` wrapping a
    /// nested filter that carries `Cmc == X`. Treating the wrapper as a leaf —
    /// the previous behaviour — returns `false` for detection and returns the
    /// filter unchanged from relaxation, failing both halves of each row.
    #[test]
    fn player_matching_x_mana_value_reaches_every_nested_population() {
        fn cmc_x() -> TargetFilter {
            TargetFilter::Typed(TypedFilter {
                properties: vec![FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::Variable {
                            name: "X".to_string(),
                        },
                    },
                }],
                ..Default::default()
            })
        }
        fn wrap(player: PlayerFilter) -> TargetFilter {
            TargetFilter::PlayerMatching {
                player: Box::new(player),
            }
        }

        let controls_count = wrap(PlayerFilter::ControlsCount {
            filter: cmc_x(),
            count: Box::new(QuantityExpr::Fixed { value: 1 }),
            relation: PlayerRelation::All,
            comparator: Comparator::GE,
        });
        let dealt_damage = wrap(PlayerFilter::OpponentDealtDamage {
            window: crate::types::ability::HistoryWindow::ThisTurn,
            source: Some(Box::new(cmc_x())),
            kind: DamageKindFilter::Any,
            min_sources: 1,
            relation: crate::types::ability::PlayerRelation::Opponent,
        });
        let tracked_set = wrap(PlayerFilter::TrackedSetPossessor {
            filter: cmc_x(),
            relation: PlayerRelation::All,
            possession: PossessionAxis::Controller,
            caused_by: None,
        });
        // The `AllExcept` chain must not hide a nested population either.
        let nested_all_except = wrap(PlayerFilter::AllExcept {
            exclude: Box::new(PlayerFilter::ControlsCount {
                filter: cmc_x(),
                count: Box::new(QuantityExpr::Fixed { value: 1 }),
                relation: PlayerRelation::All,
                comparator: Comparator::GE,
            }),
            relation: PlayerRelation::All,
        });
        // Nor may an `AnyOf` union hide one behind a constraint-free member.
        let nested_any_of = wrap(PlayerFilter::AnyOf {
            filters: vec![
                PlayerFilter::Controller,
                PlayerFilter::ControlsCount {
                    filter: cmc_x(),
                    count: Box::new(QuantityExpr::Fixed { value: 1 }),
                    relation: PlayerRelation::All,
                    comparator: Comparator::GE,
                },
            ],
        });

        for (label, filter) in [
            ("ControlsCount.filter", &controls_count),
            ("OpponentDealtDamage.source", &dealt_damage),
            ("TrackedSetPossessor.filter", &tracked_set),
            ("AllExcept -> ControlsCount.filter", &nested_all_except),
            ("AnyOf -> ControlsCount.filter", &nested_any_of),
        ] {
            assert!(
                target_filter_has_x_mana_value_constraint(filter),
                "{label}: the nested `Cmc == X` must be detected through the \
                 PlayerMatching wrapper"
            );
            let relaxed = relax_x_mana_value_constraint(filter);
            assert!(
                !target_filter_has_x_mana_value_constraint(&relaxed),
                "{label}: relaxation must strip the nested `Cmc == X`, got \
                 {relaxed:?}"
            );
            assert_ne!(
                &relaxed, filter,
                "{label}: relaxation must actually rebuild the nested payload"
            );
        }

        // Negative: a player predicate with no `X` constraint is untouched, so
        // the rows above cannot pass by relaxing everything unconditionally.
        let no_x = wrap(PlayerFilter::ControlsCount {
            filter: TargetFilter::Typed(TypedFilter::default()),
            count: Box::new(QuantityExpr::Fixed { value: 1 }),
            relation: PlayerRelation::All,
            comparator: Comparator::GE,
        });
        assert!(!target_filter_has_x_mana_value_constraint(&no_x));
        assert_eq!(
            relax_x_mana_value_constraint(&no_x),
            no_x,
            "a predicate with no X constraint must round-trip unchanged"
        );

        // Binding walks the same tree: every `Cmc == X` becomes `Cmc == 3`, and
        // no other property moves.
        let typed = |value| {
            TargetFilter::Typed(TypedFilter::card().properties(vec![
                FilterProp::InZone {
                    zone: Zone::Graveyard,
                },
                FilterProp::Cmc {
                    comparator: Comparator::EQ,
                    value,
                },
            ]))
        };
        let x = typed(QuantityExpr::Ref {
            qty: QuantityRef::Variable {
                name: "X".to_string(),
            },
        });
        let three = typed(QuantityExpr::Fixed { value: 3 });
        let shapes: [fn(TargetFilter) -> TargetFilter; 3] = [
            |leaf| leaf,
            |leaf| TargetFilter::Or {
                filters: vec![TargetFilter::Typed(TypedFilter::default()), leaf],
            },
            |leaf| TargetFilter::Not {
                filter: Box::new(leaf),
            },
        ];
        for shape in shapes {
            assert_eq!(
                bind_x_mana_value_constraint(&shape(x.clone()), 3),
                shape(three.clone())
            );
        }
        assert_eq!(bind_x_mana_value_constraint(&no_x, 3), no_x);
    }

    fn new_state() -> GameState {
        GameScenario::new().state
    }

    fn mark_elf(state: &mut GameState, id: ObjectId) {
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .subtypes
            .push("Elf".to_string());
    }

    fn elf_filter() -> TargetFilter {
        TargetFilter::Typed(
            TypedFilter::creature()
                .with_type(TypeFilter::Subtype("Elf".to_string()))
                .controller(ControllerRef::You),
        )
    }

    #[test]
    fn mana_cost_always_payable_at_this_layer() {
        let state = new_state();
        let cost = AbilityCost::Mana {
            cost: ManaCost::NoCost,
        };
        assert!(cost.is_payable_for_spell(&state, P0, ObjectId(0)));
    }

    #[test]
    fn tap_untap_always_payable() {
        let state = new_state();
        assert!(AbilityCost::Tap.is_payable_for_activation(&state, P0, ObjectId(0), None));
        assert!(AbilityCost::Untap.is_payable_for_activation(&state, P0, ObjectId(0), None));
    }

    #[test]
    fn pay_life_requires_sufficient_life() {
        let mut state = new_state();
        state.players[0].life = 5;
        assert!(AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 5 }
        }
        .is_payable_for_spell(&state, P0, ObjectId(0)));
        assert!(!AbilityCost::PayLife {
            amount: QuantityExpr::Fixed { value: 6 }
        }
        .is_payable_for_spell(&state, P0, ObjectId(0)));
    }

    #[test]
    fn pay_energy_requires_sufficient_energy() {
        let mut state = new_state();
        state.players[0].energy = 3;
        assert!(AbilityCost::PayEnergy {
            amount: QuantityExpr::Fixed { value: 3 }
        }
        .is_payable_for_spell(&state, P0, ObjectId(0)));
        assert!(!AbilityCost::PayEnergy {
            amount: QuantityExpr::Fixed { value: 4 }
        }
        .is_payable_for_spell(&state, P0, ObjectId(0)));
    }

    /// CR 118.3 + CR 602.1a: a self-exile cost with no explicit zone ("Exile
    /// this land") is paid from the source's current zone — the battlefield —
    /// not the hand. This previously defaulted to `Zone::Hand`, so a
    /// permanent's "Exile this <self>" activated-ability cost was wrongly
    /// reported unpayable from play.
    #[test]
    fn self_exile_cost_without_zone_payable_from_battlefield() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Ominous Cemetery", 0, 0).id();
        let self_exile = AbilityCost::Exile {
            count: 1,
            zone: None,
            filter: Some(TargetFilter::SelfRef),
        };
        assert!(
            self_exile.is_payable_for_activation(&scenario.state, P0, src, None),
            "self-exile cost with no zone must be payable from the battlefield"
        );
        // Within the Ominous Cemetery composite ({5}, {T}, Exile this land) the
        // exile component stays payable.
        assert!(AbilityCost::Composite {
            costs: vec![AbilityCost::Tap, self_exile],
        }
        .is_payable_for_activation(&scenario.state, P0, src, None));
        // An EXPLICIT zone still gates: a battlefield source cannot pay a
        // "from your graveyard" self-exile cost (Scavenge class).
        assert!(!AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::SelfRef),
        }
        .is_payable_for_activation(&scenario.state, P0, src, None));
    }

    /// CR 601.2b: Standalone TapCreatures (no {T}) includes the source itself
    /// in the eligible count. Morcant shape: "Tap three untapped Elves you control"
    /// — the card itself counts as one of the three.
    #[test]
    fn tap_creatures_standalone_includes_source() {
        let mut scenario = GameScenario::new();
        let cost = AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::count(3),
            filter: elf_filter(),
            direction: TapStateChange::Tap,
        };
        // Place exactly 3 Elves controlled by P0 — including the source.
        let src = scenario.add_creature(P0, "Morcant", 4, 4).id();
        mark_elf(&mut scenario.state, src);
        let elf_a = scenario.add_creature(P0, "Elf A", 1, 1).id();
        mark_elf(&mut scenario.state, elf_a);
        let elf_b = scenario.add_creature(P0, "Elf B", 1, 1).id();
        mark_elf(&mut scenario.state, elf_b);
        // 3 Elves total including source → payable.
        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, src),
            "source counts among the 3 Elves"
        );
        // With 2 OTHER Elves + source, must still be payable (source is the 3rd).
        // Remove elf_b — now only source + elf_a = 2 Elves → unpayable.
        scenario.state.battlefield.retain(|id| *id != elf_b);
        scenario.state.objects.remove(&elf_b);
        assert!(
            !cost.is_payable_for_spell(&scenario.state, P0, src),
            "only 2 Elves (source + elf_a) < 3"
        );
    }

    /// CR 601.2b: Composite({T}, TapCreatures) still excludes the source from
    /// TapCreatures eligibility — source is committed to {T}.
    #[test]
    fn tap_creatures_composite_with_tap_excludes_source() {
        let mut scenario = GameScenario::new();
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::count(2),
                    filter: elf_filter(),
                    direction: TapStateChange::Tap,
                },
            ],
        };
        let src = scenario.add_creature(P0, "Lathril", 2, 2).id();
        mark_elf(&mut scenario.state, src);
        let elf_a = scenario.add_creature(P0, "Elf A", 1, 1).id();
        mark_elf(&mut scenario.state, elf_a);
        let elf_b = scenario.add_creature(P0, "Elf B", 1, 1).id();
        mark_elf(&mut scenario.state, elf_b);
        // Source committed to {T} — 2 OTHER Elves available → payable.
        assert!(
            cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "2 other Elves satisfy TapCreatures(2)"
        );
        // Remove elf_b — only 1 other Elf → unpayable.
        scenario.state.battlefield.retain(|id| *id != elf_b);
        scenario.state.objects.remove(&elf_b);
        assert!(
            !cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "only 1 other Elf < 2"
        );
    }

    #[test]
    fn blight_requires_creatures() {
        let mut scenario = GameScenario::new();
        // No creatures on battlefield yet.
        assert!(!AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(1)
        }
        .is_payable_for_spell(&scenario.state, P0, ObjectId(0)));

        let _id = scenario.add_creature(P0, "Bear", 2, 2).id();
        assert!(AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(1)
        }
        .is_payable_for_spell(&scenario.state, P0, ObjectId(0)));
        // CR 701.68b: N > 1 no longer requires N creatures — all N counters go on
        // the single chosen creature, so one controlled creature suffices.
        assert!(AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(2)
        }
        .is_payable_for_spell(&scenario.state, P0, ObjectId(0)));
        assert!(AbilityCost::Blight {
            count: crate::types::ability::BlightCount::Fixed(3)
        }
        .is_payable_for_spell(&scenario.state, P0, ObjectId(0)));
    }

    fn chosen_hand_discard(filter: Option<TargetFilter>) -> AbilityCost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter,
            selection: CardSelectionMode::Chosen,
            self_scope: DiscardSelfScope::FromHand,
        }
    }

    fn island_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().subtype("Island".to_string()))
    }

    /// Hand of (name, is_island) cards for `P0`, plus the source card id.
    fn joint_discard_state(hand: &[bool]) -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new();
        let source = scenario.add_card_to_hand(P0, "Source Spell");
        for (i, &is_island) in hand.iter().enumerate() {
            let id = scenario.add_card_to_hand(P0, &format!("Hand Card {i}"));
            if is_island {
                scenario
                    .state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .card_types
                    .subtypes
                    .push("Island".to_string());
            }
        }
        (scenario.state, source)
    }

    /// CR 118.3 + CR 601.2h: one physical card cannot satisfy two discard legs.
    #[test]
    fn joint_discard_legs_need_distinct_cards() {
        let legs = [
            chosen_hand_discard(Some(island_filter())),
            chosen_hand_discard(None),
        ];
        // Reach guard: an Island plus any other card pays both legs.
        let (state, source) = joint_discard_state(&[true, false]);
        assert!(discard_legs_jointly_payable(
            &state, P0, source, None, &legs
        ));
        // Hostile: the lone Island would have to serve both legs.
        let (state, source) = joint_discard_state(&[true]);
        assert!(!discard_legs_jointly_payable(
            &state, P0, source, None, &legs
        ));
        // Hostile: no Island at all.
        let (state, source) = joint_discard_state(&[false, false]);
        assert!(!discard_legs_jointly_payable(
            &state, P0, source, None, &legs
        ));
        // The source spell never counts as a card to discard.
        let (state, source) = joint_discard_state(&[]);
        assert!(!discard_legs_jointly_payable(
            &state, P0, source, None, &legs
        ));
    }

    /// CR 118.3 + CR 601.2h: a card discarded for one part of a cost can't also be
    /// put into the library for another. No printed card has both parts; the
    /// nearest is Leashling ("Put a card from your hand on top of your library").
    #[test]
    fn a_card_cannot_pay_a_discard_and_a_put_into_library_leg() {
        let cost = AbilityCost::Composite {
            costs: vec![
                chosen_hand_discard(None),
                AbilityCost::EffectCost {
                    effect: Box::new(crate::types::ability::Effect::PutAtLibraryPosition {
                        target: TypedFilter::new(TypeFilter::Card)
                            .controller(ControllerRef::You)
                            .properties(vec![FilterProp::InZone { zone: Zone::Hand }])
                            .into(),
                        count: QuantityExpr::Fixed { value: 1 },
                        position: crate::types::ability::LibraryPosition::Top,
                        arranger: None,
                    }),
                },
            ],
        };
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Source", 1, 1).id();
        scenario.add_card_to_hand(P0, "First Card");
        assert!(!cost.is_payable_for_activation(&scenario.state, P0, source, None));
        scenario.add_card_to_hand(P0, "Second Card");
        assert!(cost.is_payable_for_activation(&scenario.state, P0, source, None));
    }

    /// Payment is in printed order with free choice, so a less-restrictive leg
    /// before a more-restrictive one fails closed (B3).
    #[test]
    fn joint_discard_legs_fail_closed_for_unsafe_order() {
        let (state, source) = joint_discard_state(&[true, false]);
        let typed_first = [
            chosen_hand_discard(Some(island_filter())),
            chosen_hand_discard(None),
        ];
        let any_first = [
            chosen_hand_discard(None),
            chosen_hand_discard(Some(island_filter())),
        ];
        assert!(discard_legs_jointly_payable(
            &state,
            P0,
            source,
            None,
            &typed_first
        ));
        assert!(!discard_legs_jointly_payable(
            &state, P0, source, None, &any_first
        ));
        // With two Islands every choice sequence works in either order.
        let (state, source) = joint_discard_state(&[true, true]);
        assert!(discard_legs_jointly_payable(
            &state, P0, source, None, &any_first
        ));
    }

    /// Legs the helper does not model (and a lone leg) keep their per-leg gate.
    #[test]
    fn joint_discard_helper_ignores_unmodeled_legs() {
        let (state, source) = joint_discard_state(&[false]);
        let random = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Random,
            self_scope: DiscardSelfScope::FromHand,
        };
        let legs = [random, chosen_hand_discard(None)];
        assert!(discard_legs_jointly_payable(
            &state, P0, source, None, &legs
        ));
        assert!(discard_legs_jointly_payable(
            &state,
            P0,
            source,
            None,
            &[chosen_hand_discard(None)]
        ));
    }

    /// CR 702.81a + CR 701.9b + CR 601.2h: a spell's chosen Island discard
    /// beside a random discard needs a card for each: the random discard is
    /// paid after the chosen one, from whatever is left.
    #[test]
    fn spell_joint_assignment_reserves_a_random_discard() {
        let random = AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: CardSelectionMode::Random,
            self_scope: DiscardSelfScope::FromHand,
        };
        let chosen_island = chosen_hand_discard(Some(island_filter()));
        let costs = [&random, &chosen_island];
        let (state, source) = joint_discard_state(&[true]);
        assert!(!spell_costs_have_disjoint_object_assignment(
            &state, P0, source, &costs, None
        ));
        let (state, source) = joint_discard_state(&[true, false]);
        assert!(spell_costs_have_disjoint_object_assignment(
            &state, P0, source, &costs, None
        ));
    }

    /// `cards` graveyard cards of mana value 1 for P0 and a source spell in
    /// hand.
    fn graveyard_cards_state(cards: usize) -> (GameState, ObjectId) {
        let mut scenario = GameScenario::new();
        let source = scenario.add_card_to_hand(P0, "Source Spell");
        for i in 0..cards {
            scenario
                .add_creature_to_graveyard(P0, &format!("Graveyard Card {i}"), 1, 1)
                .with_mana_cost(ManaCost::Cost {
                    generic: 1,
                    shards: vec![],
                });
        }
        (scenario.state, source)
    }

    fn graveyard_exile(count: u32) -> AbilityCost {
        AbilityCost::Exile {
            count,
            zone: Some(Zone::Graveyard),
            filter: None,
        }
    }

    /// CR 107.3a + CR 118.9d + CR 601.2b + CR 601.2h: Skeletal Scrying's
    /// "exile X cards from your graveyard" beside Escape's "exile three other
    /// cards". Before X is announced the player may still choose X=0, so the
    /// X leg reserves nothing and three cards suffice; two don't. Once X is
    /// announced the leg needs exactly X cards of its own.
    #[test]
    fn spell_joint_assignment_reserves_an_x_legs_minimum_then_its_announced_count() {
        let (exile_x, escape) = (graveyard_exile(EXILE_COST_X), graveyard_exile(3));
        let costs = [&exile_x, &escape];
        for (cards, announced_x, payable) in [
            (2, None, false),
            (3, None, true),
            (3, Some(0), true),
            (3, Some(1), false),
            (4, Some(1), true),
            (4, Some(2), false),
        ] {
            let (state, source) = graveyard_cards_state(cards);
            assert_eq!(
                spell_costs_have_disjoint_object_assignment(
                    &state,
                    P0,
                    source,
                    &costs,
                    announced_x
                ),
                payable,
                "{cards} cards, X = {announced_x:?}"
            );
        }
    }

    /// CR 601.2h: "any number" and a "one or more" sacrifice are counts the
    /// player chooses; each reserves its minimum beside a fixed leg instead of
    /// refusing the shared candidates.
    #[test]
    fn spell_joint_assignment_reserves_chosen_count_minimums() {
        let any_number = graveyard_exile(EXILE_COST_ANY_NUMBER);
        let escape = graveyard_exile(3);
        let (state, source) = graveyard_cards_state(3);
        assert!(spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&any_number, &escape],
            None
        ));
        let mut scenario = GameScenario::new();
        let source = scenario.add_card_to_hand(P0, "Source Spell");
        for i in 0..2 {
            scenario.add_creature(P0, &format!("Creature {i}"), 1, 1);
        }
        let state = scenario.state;
        let sacrifice = |requirement| {
            AbilityCost::Sacrifice(SacrificeCost {
                target: TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You)),
                requirement,
            })
        };
        let one_or_more = sacrifice(SacrificeRequirement::ObjectCount {
            bounds: CostObjectCount::AtLeast { count: 1 },
        });
        let one = sacrifice(SacrificeRequirement::ObjectCount {
            bounds: CostObjectCount::Exactly { count: 1 },
        });
        let two = sacrifice(SacrificeRequirement::ObjectCount {
            bounds: CostObjectCount::Exactly { count: 2 },
        });
        assert!(spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&one_or_more, &one],
            None
        ));
        assert!(!spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&one_or_more, &two],
            None
        ));
        // Soulblast's "sacrifice all creatures you control" beside casualty takes
        // the creatures the other sacrifice leaves, which may be none.
        let all = sacrifice(SacrificeRequirement::All);
        let three = sacrifice(SacrificeRequirement::ObjectCount {
            bounds: CostObjectCount::Exactly { count: 3 },
        });
        for (fixed, payable) in [(&one, true), (&two, true), (&three, false)] {
            assert_eq!(
                spell_costs_have_disjoint_object_assignment(
                    &state,
                    P0,
                    source,
                    &[&all, fixed],
                    None
                ),
                payable
            );
        }
    }

    /// CR 118.3 + CR 601.2h + CR 701.59a: no printed spell pairs collect
    /// evidence with a type-filtered graveyard exile plus a second exile (the
    /// nearest is Conspiracy Unraveler's evidence 10 beside Corpse Lunge), so
    /// this board separates the orders: freeing ascending frees the land and
    /// strands the artifact.
    #[test]
    fn spell_joint_assignment_leaves_evidence_the_largest_total() {
        for (artifact_value, payable) in [(8, true), (7, false)] {
            let mut scenario = GameScenario::new();
            let source = scenario.add_card_to_hand(P0, "Source Spell");
            scenario
                .add_creature_to_graveyard(P0, "Creature A", 8, 8)
                .with_mana_cost(ManaCost::Cost {
                    generic: 8,
                    shards: vec![],
                });
            scenario.add_land_to_graveyard(P0, "Land B");
            scenario
                .add_artifact_to_graveyard(P0, "Artifact C")
                .with_mana_cost(ManaCost::Cost {
                    generic: artifact_value,
                    shards: vec![],
                });
            let state = scenario.state;
            let evidence = AbilityCost::CollectEvidence { amount: 8 };
            let creature = AbilityCost::Exile {
                count: 1,
                zone: Some(Zone::Graveyard),
                filter: Some(TargetFilter::Typed(TypedFilter::creature())),
            };
            let any = graveyard_exile(1);
            assert_eq!(
                spell_costs_have_disjoint_object_assignment(
                    &state,
                    P0,
                    source,
                    &[&evidence, &creature, &any],
                    None
                ),
                payable,
                "artifact mana value {artifact_value}"
            );
        }

        let (state, source) = graveyard_cards_state(6);
        let evidence = AbilityCost::CollectEvidence { amount: 1 };
        assert!(!spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&evidence, &evidence],
            None
        ));
        assert!(spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&evidence],
            None
        ));
    }

    /// CR 118.3 + CR 601.2h: a leg whose count the joint model can't represent
    /// (an aggregate threshold) reserves no slot, so it fails closed when it
    /// could take a card another leg needs, however many cards there are.
    #[test]
    fn spell_joint_assignment_fails_closed_on_unmodeled_overlap() {
        let (state, source) = graveyard_cards_state(6);
        let (aggregate, exile_one) = (
            AbilityCost::ExileWithAggregate {
                filter: TargetFilter::Any,
                function: AggregateFunction::Sum,
                property: ObjectProperty::ManaValue,
                comparator: Comparator::GE,
                value: 1,
                zone: Zone::Graveyard,
            },
            graveyard_exile(1),
        );
        assert!(!spell_costs_have_disjoint_object_assignment(
            &state,
            P0,
            source,
            &[&aggregate, &exile_one],
            None
        ));
        // Reach: each leg alone is payable, so only the overlap refuses.
        for leg in [&aggregate, &exile_one] {
            assert!(spell_costs_have_disjoint_object_assignment(
                &state,
                P0,
                source,
                &[leg],
                None
            ));
        }
    }

    /// Mana-ability exclusion (fail closed): the mana-ability payment path pays
    /// only the first chosen hand-discard leg, so a composite with two such legs
    /// is never offered, even when the hand could cover both.
    ///
    /// Reverting the exclusion arm flips the two-leg assertion to `true`.
    #[test]
    fn mana_ability_composite_with_two_discard_legs_is_not_offered() {
        // Hand of three cards: every per-leg and joint check would pass.
        let (state, source) = joint_discard_state(&[true, false, false]);
        let two_legs = AbilityCost::Composite {
            costs: vec![
                chosen_hand_discard(Some(island_filter())),
                chosen_hand_discard(None),
            ],
        };
        let one_leg = AbilityCost::Composite {
            costs: vec![chosen_hand_discard(Some(island_filter()))],
        };
        // Positive reach guard: a single chosen-discard leg is still offered.
        assert!(one_leg.is_payable_for_mana_ability(
            &state,
            P0,
            source,
            0,
            ManaActivationPurpose::Planning
        ));
        assert!(!two_legs.is_payable_for_mana_ability(
            &state,
            P0,
            source,
            0,
            ManaActivationPurpose::Planning
        ));
        // The ordinary gate is unaffected by the mana-ability exclusion.
        assert!(two_legs.is_payable_for_spell(&state, P0, source));
    }

    fn object_leg<'a>(
        leaf: &'a AbilityCost,
        demand: ObjectLegDemand,
        candidates: &[u64],
    ) -> ObjectCostLeg<'a> {
        ObjectCostLeg {
            leaf,
            demand,
            candidates: candidates.iter().copied().map(ObjectId).collect(),
            coverage: ObjectLegCoverage::AssignmentOnly,
        }
    }

    fn sequenced_discard_leg<'a>(
        leaf: &'a AbilityCost,
        demand: ObjectLegDemand,
        candidates: &[u64],
    ) -> ObjectCostLeg<'a> {
        ObjectCostLeg {
            coverage: ObjectLegCoverage::PrintedOrderDiscardSequence,
            ..object_leg(leaf, demand, candidates)
        }
    }

    fn sacrifice_leaf() -> AbilityCost {
        AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::Any, 1))
    }

    /// CR 118.3 + CR 601.2h: one object pays at most one leg; the assignment
    /// search must re-route an earlier pick (augmenting path) and honour counts.
    #[test]
    fn object_legs_need_a_distinct_object_per_slot() {
        let leaf = sacrifice_leaf();
        let assign = |legs: &[ObjectCostLeg<'_>]| object_legs_have_joint_assignment(legs);
        // One dual land for a Swamp leg and a Forest leg.
        assert!(!assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1]),
        ]));
        // Dual land + basic Swamp: the Swamp leg must give the dual land up.
        assert!(assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1, 2]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1]),
        ]));
        // Three Herald legs over a two-colour creature plus one other.
        assert!(!assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1, 2]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[2]),
        ]));
        // Counts: "two lands and a permanent".
        assert!(assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(2), &[1, 2]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1, 2, 3]),
        ]));
        assert!(!assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(2), &[1, 2]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1, 2]),
        ]));
        // A zero-count leg takes nothing.
        assert!(assign(&[
            object_leg(&leaf, ObjectLegDemand::Exactly(0), &[]),
            object_leg(&leaf, ObjectLegDemand::Exactly(1), &[1]),
        ]));
    }

    /// Without guided prompts any overlap fails closed (except two chosen
    /// hand-discards, which the printed-order discard check governs); an
    /// unmodeled leg may never overlap another leg.
    #[test]
    fn object_leg_overlap_policy() {
        let sacrifice = sacrifice_leaf();
        let discard = chosen_hand_discard(None);
        let overlapping = [
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1, 2]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &overlapping,
            ObjectLegPayment::GuidedActivation
        ));
        assert!(!object_legs_jointly_payable(
            &overlapping,
            ObjectLegPayment::Unguided
        ));
        // A multi-object leg overlapping another fails closed even when guided:
        // narrowing one pick at a time can't stop a selected set from
        // stranding the other leg.
        let multi_overlapping = [
            object_leg(&sacrifice, ObjectLegDemand::Exactly(2), &[1, 2, 3]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_have_joint_assignment(&multi_overlapping));
        assert!(!object_legs_jointly_payable(
            &multi_overlapping,
            ObjectLegPayment::GuidedActivation
        ));
        let multi_disjoint = [
            object_leg(&sacrifice, ObjectLegDemand::Exactly(2), &[2, 3]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &multi_disjoint,
            ObjectLegPayment::GuidedActivation
        ));
        assert!(object_legs_jointly_payable(
            &multi_disjoint,
            ObjectLegPayment::Unguided
        ));
        // A zero-count leg takes nothing, so its overlap is harmless.
        let zero_overlapping = [
            object_leg(&sacrifice, ObjectLegDemand::Exactly(0), &[1]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &zero_overlapping,
            ObjectLegPayment::Unguided
        ));
        let disjoint = [
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[2]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &disjoint,
            ObjectLegPayment::Unguided
        ));
        let discards = [
            sequenced_discard_leg(&discard, ObjectLegDemand::Exactly(2), &[1, 2, 3]),
            sequenced_discard_leg(&discard, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &discards,
            ObjectLegPayment::Unguided
        ));
        // Without the printed-order evidence (a nested or dynamic-count
        // discard), a discard pair gets no exemption.
        let unsequenced_discards = [
            sequenced_discard_leg(&discard, ObjectLegDemand::Exactly(2), &[1, 2, 3]),
            object_leg(&discard, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(!object_legs_jointly_payable(
            &unsequenced_discards,
            ObjectLegPayment::GuidedActivation
        ));
        // Two single-card discard legs without that evidence (a nested leg)
        // get no guided fallback either.
        let nested_single_discards = [
            object_leg(&discard, ObjectLegDemand::Exactly(1), &[1]),
            sequenced_discard_leg(&discard, ObjectLegDemand::Exactly(1), &[1, 2]),
        ];
        assert!(!object_legs_jointly_payable(
            &nested_single_discards,
            ObjectLegPayment::GuidedActivation
        ));
        let unmodeled_overlap = [
            object_leg(&sacrifice, ObjectLegDemand::Unmodeled, &[1, 2]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(!object_legs_jointly_payable(
            &unmodeled_overlap,
            ObjectLegPayment::GuidedActivation
        ));
        let unmodeled_disjoint = [
            object_leg(&sacrifice, ObjectLegDemand::Unmodeled, &[2]),
            object_leg(&sacrifice, ObjectLegDemand::Exactly(1), &[1]),
        ];
        assert!(object_legs_jointly_payable(
            &unmodeled_disjoint,
            ObjectLegPayment::GuidedActivation
        ));
    }

    /// The gate reads the board: two sacrifice legs over one permanent that
    /// matches both filters are unpayable, while distinct permanents pay them.
    #[test]
    fn composite_gate_refuses_one_permanent_for_two_sacrifice_legs() {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Source", 1, 1).id();
        let dual = scenario.add_creature(P0, "Dual", 1, 1).id();
        scenario
            .state
            .objects
            .get_mut(&dual)
            .unwrap()
            .card_types
            .subtypes = vec!["Swamp".to_string(), "Forest".to_string()];
        let subtype = |name: &str| {
            AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::Typed(TypedFilter::default().subtype(name.to_string())),
                1,
            ))
        };
        let cost = AbilityCost::Composite {
            costs: vec![subtype("Swamp"), subtype("Forest")],
        };
        // Reach guard: each leg alone is payable by the dual.
        assert!(subtype("Swamp").is_payable_for_spell(&scenario.state, P0, source));
        assert!(subtype("Forest").is_payable_for_spell(&scenario.state, P0, source));
        assert!(!cost.is_payable_for_activation(&scenario.state, P0, source, Some(0)));
        assert!(!cost.is_payable_for_spell(&scenario.state, P0, source));

        let swamp = scenario.add_creature(P0, "Swamp Creature", 1, 1).id();
        scenario
            .state
            .objects
            .get_mut(&swamp)
            .unwrap()
            .card_types
            .subtypes = vec!["Swamp".to_string()];
        assert!(cost.is_payable_for_activation(&scenario.state, P0, source, Some(0)));
        // The payment policy is threaded, not inferred from the index: the
        // activation pipeline is guided with or without an index, and the
        // mana-source planning probe (an index, unguided payment) is not.
        assert!(cost.is_payable_for_activation(&scenario.state, P0, source, None));
        assert!(!cost.is_payable_in(
            &scenario.state,
            P0,
            source,
            Some(0),
            ObjectLegPayment::Unguided,
            CostSourceRole::AbilitySource,
            ManaActivationPurpose::Planning,
        ));
        // Unguided (spell) payment would let the Swamp leg strand the Forest
        // leg, so the overlapping shape fails closed there, and on the
        // mana-ability path, which prompts its legs the same way.
        assert!(!cost.is_payable_for_spell(&scenario.state, P0, source));
        assert!(!cost.is_payable_for_mana_ability(
            &scenario.state,
            P0,
            source,
            0,
            ManaActivationPurpose::Planning
        ));
        // Reach guard: the mana-ability arm still offers a lone leg.
        let lone = AbilityCost::Composite {
            costs: vec![subtype("Forest")],
        };
        assert!(lone.is_payable_for_mana_ability(
            &scenario.state,
            P0,
            source,
            0,
            ManaActivationPurpose::Planning
        ));
    }

    #[test]
    fn discard_requires_cards_in_hand() {
        let mut state = new_state();
        state.players[0].hand.clear();
        assert!(!AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        }
        .is_payable_for_spell(&state, P0, ObjectId(0)));
    }

    #[test]
    fn sacrifice_self_ref_requires_battlefield() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Bear", 2, 2).id();
        let cost = AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1));
        assert!(cost.is_payable_for_spell(&scenario.state, P0, src));
        // Move source off battlefield.
        scenario.state.objects.get_mut(&src).unwrap().zone = Zone::Graveyard;
        assert!(!cost.is_payable_for_spell(&scenario.state, P0, src));
    }

    #[test]
    fn sacrifice_non_self_requires_eligible_permanent() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Source", 0, 1).id();
        let cost = AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::creature()),
            1,
        ));
        assert!(cost.is_payable_for_spell(&scenario.state, P0, src));

        let another_cost = AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Another])),
            1,
        ));
        assert!(!another_cost.is_payable_for_spell(&scenario.state, P0, src));

        scenario.add_creature(P0, "Bear", 2, 2);
        assert!(cost.is_payable_for_spell(&scenario.state, P0, src));
        assert!(another_cost.is_payable_for_spell(&scenario.state, P0, src));
    }

    #[test]
    fn variable_sacrifice_cost_is_payable_with_zero_or_more_matches() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Chatterfang", 3, 3).id();
        let cost = AbilityCost::Sacrifice(SacrificeCost::new(
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype("Squirrel".into()))),
            SacrificeRequirement::Variable,
        ));

        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, src),
            "X sacrifice costs should be payable at X=0 even with no eligible permanents"
        );

        scenario
            .add_creature(P0, "Squirrel Token", 1, 1)
            .with_subtypes(vec!["Squirrel"]);
        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, src),
            "X sacrifice costs should stay payable once eligible permanents exist"
        );
    }

    #[test]
    fn variable_exile_cost_is_payable_at_x_zero() {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Harvest Pyre", 0, 1).id();
        let cost = AbilityCost::Exile {
            count: EXILE_COST_X,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant))),
        };

        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, source),
            "X exile costs are payable at X=0 before any eligible card is selected"
        );

        scenario.add_spell_to_graveyard(P0, "Lightning Bolt", true);
        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, source),
            "X exile costs stay payable when eligible cards can set X above zero"
        );
    }

    #[test]
    fn loyalty_positive_is_always_payable() {
        let state = new_state();
        assert!(
            AbilityCost::Loyalty { amount: 1 }.is_payable_for_activation(
                &state,
                P0,
                ObjectId(0),
                None
            )
        );
        assert!(
            AbilityCost::Loyalty { amount: 0 }.is_payable_for_activation(
                &state,
                P0,
                ObjectId(0),
                None
            )
        );
    }

    #[test]
    fn loyalty_negative_requires_counters() {
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "PW", 0, 0).id();
        scenario
            .state
            .objects
            .get_mut(&src)
            .unwrap()
            .set_loyalty(Some(3));
        assert!(
            AbilityCost::Loyalty { amount: -3 }.is_payable_for_activation(
                &scenario.state,
                P0,
                src,
                None
            )
        );
        assert!(
            !AbilityCost::Loyalty { amount: -4 }.is_payable_for_activation(
                &scenario.state,
                P0,
                src,
                None
            )
        );
    }

    #[test]
    fn composite_all_must_be_payable() {
        let mut state = new_state();
        state.players[0].life = 3;
        let payable = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 3 },
                },
            ],
        };
        assert!(payable.is_payable_for_activation(&state, P0, ObjectId(0), None));
        let unpayable = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 10 },
                },
            ],
        };
        assert!(!unpayable.is_payable_for_activation(&state, P0, ObjectId(0), None));
    }

    #[test]
    fn replacement_exile_payability_uses_resolution_population_in_each_cost_leg() {
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Replacement Source", 2, 2).id();
        scenario.add_creature_to_graveyard(P0, "Own Creature", 2, 2);
        scenario.add_creature_to_graveyard(PlayerId(1), "Other Creature", 3, 3);
        scenario.add_creature_to_hand(PlayerId(1), "Other Hand Creature", 4, 4);
        let state = &scenario.state;
        let exile = |count, zone, filter| AbilityCost::Exile {
            count,
            zone: Some(zone),
            filter: Some(filter),
        };
        let creatures = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));
        let unrestricted_creatures = creatures.clone();
        let unrestricted = exile(2, Zone::Graveyard, creatures.clone());
        assert!(unrestricted.is_payable_for_replacement(state, P0, source));
        assert!(!unrestricted.is_payable_for_activation(state, P0, source, Some(0)));
        assert!(!exile(3, Zone::Graveyard, creatures.clone())
            .is_payable_for_replacement(state, P0, source));
        assert!(!exile(1, Zone::Hand, creatures).is_payable_for_replacement(state, P0, source));
        let own_creatures = TargetFilter::Typed(
            TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You),
        );
        let joint_own_creatures = own_creatures.clone();
        assert!(exile(1, Zone::Graveyard, own_creatures.clone())
            .is_payable_for_replacement(state, P0, source));
        assert!(
            !exile(2, Zone::Graveyard, own_creatures).is_payable_for_replacement(state, P0, source)
        );
        assert!(!exile(1, Zone::Graveyard, TargetFilter::SelfRef)
            .is_payable_for_replacement(state, P0, source));
        for life in [1, 21] {
            let composite = AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Composite {
                        costs: vec![unrestricted.clone()],
                    },
                    AbilityCost::PayLife {
                        amount: QuantityExpr::Fixed { value: life },
                    },
                ],
            };
            assert_eq!(
                composite.is_payable_for_replacement(state, P0, source),
                life == 1,
            );
        }
        // CR 118.3 + CR 614.12a: the joint distinct-object gate must use the same
        // resolution population as the per-leg gate. Two creatures exist across
        // all graveyards but only one in the payer's own, so the composite is
        // payable for a replacement and not for an activation.
        let split_composite = AbilityCost::Composite {
            costs: vec![
                exile(2, Zone::Graveyard, unrestricted_creatures.clone()),
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                },
            ],
        };
        assert!(split_composite.is_payable_for_replacement(state, P0, source));
        assert!(!split_composite.is_payable_for_activation(state, P0, source, Some(0)));

        // Two object legs force the joint distinct-object gate. Only the
        // resolution population can fill the unrestricted leg from the other
        // graveyard while the own-graveyard leg keeps the payer's card.
        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Joint Source", 2, 2).id();
        scenario.add_creature_to_graveyard(P0, "Payer Graveyard Creature", 2, 2);
        scenario.add_creature_to_graveyard(PlayerId(1), "Other Graveyard A", 2, 2);
        scenario.add_creature_to_graveyard(PlayerId(1), "Other Graveyard B", 2, 2);
        scenario.add_creature(P0, "Own Board Creature", 2, 2);
        let state = &scenario.state;
        let joint = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Exile {
                    count: 2,
                    zone: Some(Zone::Graveyard),
                    filter: Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature))),
                },
                AbilityCost::ReturnToHand {
                    count: 1,
                    filter: Some(joint_own_creatures),
                    from_zone: Some(Zone::Battlefield),
                },
            ],
        };
        assert!(
            joint.is_payable_for_replacement(state, P0, source),
            "the joint gate must see every eligible graveyard during resolution"
        );
        assert!(
            !joint.is_payable_for_activation(state, P0, source, Some(0)),
            "activation keeps the payer-only population for the unrestricted leg"
        );
    }

    /// CR 701.17b: a Mill cost is payable iff the library holds at least
    /// `count` cards. The predicate is swept across its whole input range
    /// against one fixed 4-card library so the boundary is pinned from both
    /// sides: below it, at it, and above it. The previous behaviour returned
    /// `true` unconditionally and is falsified by every `count > 4` row.
    ///
    /// The empty-library row is the case the old comment got backwards — it
    /// claimed a short library still pays "as many as possible", which is the
    /// rule for milling as an *effect*, not as a cost.
    #[test]
    fn mill_payable_iff_library_holds_count() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["Top A", "Top B", "Top C", "Top D"]);
        let state = &scenario.state;

        for count in 0..=4 {
            assert!(
                AbilityCost::Mill { count }.is_payable_for_activation(state, P0, ObjectId(0), None),
                "mill {count} must be payable from a 4-card library"
            );
        }
        for count in 5..=8 {
            assert!(
                !AbilityCost::Mill { count }.is_payable_for_activation(
                    state,
                    P0,
                    ObjectId(0),
                    None
                ),
                "mill {count} exceeds a 4-card library and must be unpayable"
            );
        }

        // Empty library: only the degenerate zero-card mill remains payable.
        let empty = new_state();
        assert!(AbilityCost::Mill { count: 0 }.is_payable_for_activation(
            &empty,
            P0,
            ObjectId(0),
            None
        ));
        assert!(!AbilityCost::Mill { count: 1 }.is_payable_for_activation(
            &empty,
            P0,
            ObjectId(0),
            None
        ));
    }

    /// CR 701.43b: exert is payable regardless of the source's tapped state,
    /// so an empty library (which now blocks a Mill cost) leaves it untouched.
    #[test]
    fn exert_always_payable() {
        let state = new_state();
        assert!(AbilityCost::Exert.is_payable_for_activation(&state, P0, ObjectId(0), None));
    }

    /// CR 601.2a + CR 701.59b: collect evidence, alone or inside a composite
    /// (Detective's Phoenix's "{R}, Collect evidence 6"), never counts a spell
    /// whose cast it prices: that spell is on the stack by the time the cost is
    /// paid. CR 602.2a: an activated ability's source stays where it is, so a
    /// graveyard source counts toward its own ability's collect evidence, as
    /// does a source that isn't in the graveyard.
    #[test]
    fn collect_evidence_payable_excludes_only_a_spell_being_cast() {
        use crate::types::mana::ManaCost;
        let mut scenario = GameScenario::new();
        let source = scenario
            .add_creature_to_graveyard(P0, "Graveyard Card", 2, 2)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        scenario
            .add_creature_to_graveyard(P0, "Evidence", 2, 2)
            .with_mana_cost(ManaCost::generic(3));
        let elsewhere = scenario.add_creature(P0, "Battlefield Source", 2, 2).id();
        let state = &scenario.state;

        let alone = AbilityCost::CollectEvidence { amount: 6 };
        let composite = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                },
                alone.clone(),
            ],
        };
        for cost in [&alone, &composite] {
            assert!(
                cost.is_payable_for_spell(state, P0, elsewhere),
                "reach: both graveyard cards total mana value 6: {cost:?}"
            );
            assert!(
                !cost.is_payable_for_spell(state, P0, source),
                "a spell being cast isn't its own evidence: {cost:?}"
            );
            assert!(
                cost.is_payable_for_activation(state, P0, source, Some(0)),
                "an activation's graveyard source is evidence: {cost:?}"
            );
        }
        // The mana-ability gate prices mana legs for real, so only the bare
        // collect-evidence cost is probed there.
        assert!(
            alone.is_payable_for_mana_ability(
                state,
                P0,
                source,
                0,
                ManaActivationPurpose::Planning
            ),
            "a mana ability's graveyard source is evidence"
        );
        assert!(
            alone.is_payable_for_replacement(state, P0, source),
            "a replacement's graveyard source is evidence"
        );
        assert!(AbilityCost::CollectEvidence { amount: 3 }.is_payable_for_spell(state, P0, source));
    }

    /// CR 118.3: #542 Loch Mare — `RemoveCounter` with `CounterMatch::Any`
    /// (the untyped "remove a counter" form) must be payable iff the object
    /// has at least one counter of ANY type. Without summing across kinds,
    /// Loch Mare's `{1}{U}, Remove a counter from ~: Draw a card.` reads zero
    /// counters and the activation is forever grayed out.
    #[test]
    fn remove_counter_untyped_any_sums_all_kinds() {
        use crate::types::counter::CounterType;
        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Loch Mare", 0, 0).id();
        scenario
            .state
            .objects
            .get_mut(&src)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 3);
        let cost = AbilityCost::RemoveCounter {
            count: 1,
            counter_type: crate::types::counter::CounterMatch::Any,
            target: None,
            selection: CounterCostSelection::SingleObject,
        };
        assert!(
            cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "untyped 'remove a counter' must be payable when the object has -1/-1 counters",
        );

        // With no counters at all, the cost must be unpayable.
        scenario
            .state
            .objects
            .get_mut(&src)
            .unwrap()
            .counters_mut(Reader::Outside)
            .clear();
        assert!(
            !cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "untyped 'remove a counter' must be unpayable when no counters of any kind are present",
        );
    }

    #[test]
    fn remove_counter_single_object_any_uses_one_concrete_stack_for_counts_above_one() {
        use crate::types::counter::CounterType;

        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Mixed Counters", 0, 0).id();
        {
            let obj = scenario.state.objects.get_mut(&src).unwrap();
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Generic("charge".to_string()), 1);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Generic("quest".to_string()), 1);
        }

        let cost = AbilityCost::RemoveCounter {
            count: 2,
            counter_type: crate::types::counter::CounterMatch::Any,
            target: None,
            selection: CounterCostSelection::SingleObject,
        };

        assert!(
            !cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "single-object untyped counter costs must align with payment, which removes one concrete counter type"
        );
    }

    /// CR 107.2: "Remove any number of" counters is always payable — the
    /// player may choose zero, so no minimum counter count is required.
    #[test]
    fn remove_counter_any_number_always_payable() {
        use crate::types::ability::REMOVE_COUNTER_COST_ANY_NUMBER;
        use crate::types::counter::CounterType;

        let mut scenario = GameScenario::new();
        let src = scenario.add_creature(P0, "Mage-Ring Network", 0, 0).id();
        let cost = AbilityCost::RemoveCounter {
            count: REMOVE_COUNTER_COST_ANY_NUMBER,
            counter_type: crate::types::counter::CounterMatch::OfType(CounterType::Generic(
                "storage".to_string(),
            )),
            target: None,
            selection: CounterCostSelection::SingleObject,
        };
        // Payable even with zero counters.
        assert!(
            cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "'remove any number of' must be payable even with zero counters",
        );
        // Still payable with some counters.
        scenario
            .state
            .objects
            .get_mut(&src)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("storage".to_string()), 3);
        assert!(
            cost.is_payable_for_activation(&scenario.state, P0, src, None),
            "'remove any number of' must be payable with counters present",
        );
    }

    /// Issue #2372 — Nourishing Shoal: CMC=X is defined by the pitched card, so
    /// payability must not require a pre-announced X.
    #[test]
    fn shoal_pitch_exile_cost_payable_with_any_green_hand_card() {
        use crate::game::zones::create_object;
        use crate::parser::oracle_cost::parse_oracle_cost;
        use crate::types::card_type::CoreType;
        use crate::types::identifiers::CardId;
        use crate::types::mana::{ManaColor, ManaCost};

        let mut state = GameState::new_two_player(42);
        let caster = PlayerId(0);
        let shoal = create_object(
            &mut state,
            CardId(700),
            caster,
            "Nourishing Shoal".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&shoal).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
            obj.mana_cost = ManaCost::Cost {
                shards: vec![
                    crate::types::mana::ManaCostShard::X,
                    crate::types::mana::ManaCostShard::Green,
                    crate::types::mana::ManaCostShard::Green,
                ],
                generic: 0,
            };
        }

        let green_two_drop = create_object(
            &mut state,
            CardId(701),
            caster,
            "Green Two Drop".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&green_two_drop).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.color.push(ManaColor::Green);
            obj.mana_cost = ManaCost::generic(2);
        }

        let cost = parse_oracle_cost("exile a green card with mana value X from your hand");
        assert!(
            cost.is_payable_for_spell(&state, caster, shoal),
            "Shoal pitch cost must be payable when any green card can set X"
        );

        let AbilityCost::Exile { filter, .. } = cost else {
            panic!("expected Exile cost");
        };
        let eligible = super::eligible_exile_cost_objects(
            &state,
            caster,
            shoal,
            None,
            Zone::Hand,
            filter.as_ref(),
            1,
        );
        assert!(
            eligible.contains(&green_two_drop),
            "green hand card must be eligible regardless of CMC before X is chosen: {eligible:?}"
        );
        assert!(
            !eligible.contains(&shoal),
            "cast source must be excluded from pitch eligibility"
        );
    }

    /// CR 702.138a (#3281): Uro's escape additional cost uses a typed graveyard
    /// filter (`card` + `you` + `another` + `in graveyard`). Payability must
    /// match the simpler `filter: None` escape cards (Phlage class).
    #[test]
    fn escape_exile_five_other_graveyard_cards_with_typed_filter() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::ControllerRef;

        let mut scenario = GameScenario::new();
        let uro = scenario
            .add_creature_to_graveyard(P0, "Uro, Titan of Nature's Wrath", 6, 6)
            .id();
        let cost = AbilityCost::Exile {
            count: 5,
            zone: Some(Zone::Graveyard),
            filter: Some(TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![
                        FilterProp::Another,
                        FilterProp::InZone {
                            zone: Zone::Graveyard,
                        },
                    ]),
            )),
        };

        for idx in 0..4 {
            scenario.add_creature_to_graveyard(P0, &format!("Filler {idx}"), 1, 1);
        }
        assert!(
            !cost.is_payable_for_spell(&scenario.state, P0, uro),
            "four other graveyard cards is not enough to escape"
        );

        scenario.add_creature_to_graveyard(P0, "Filler 4", 1, 1);
        assert!(
            cost.is_payable_for_spell(&scenario.state, P0, uro),
            "five other graveyard cards must satisfy Uro's escape exile cost"
        );

        let eligible = super::eligible_exile_cost_objects(
            &scenario.state,
            P0,
            uro,
            None,
            Zone::Graveyard,
            Some(&TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::You)
                    .properties(vec![
                        FilterProp::Another,
                        FilterProp::InZone {
                            zone: Zone::Graveyard,
                        },
                    ]),
            )),
            5,
        );
        assert!(
            !eligible.contains(&uro),
            "the escape card itself must not be eligible exile material"
        );
        assert_eq!(eligible.len(), 5, "exactly five other cards are eligible");
    }

    /// CR 106.6 + CR 601.2g (issue #4966 follow-up): the Waterbend affordability
    /// probe must judge tag-scoped mana with the ACTIVATION'S OWN tag.
    ///
    /// `ManaRestriction::OnlyForTaggedActivation(PowerUp)` (Quinjet's power-up
    /// mana) is spendable at the real payment step, which receives
    /// `ability_def.ability_tag`. If the early gate probes without that tag,
    /// the mana is invisible and a legally activatable Waterbend ability is
    /// suppressed before it is ever offered — the same class of false
    /// unactivatable verdict issue #4966 reported.
    ///
    /// The scenario deliberately leaves too few untapped permanents to fund
    /// the {4} by tap-to-help alone (one source creature pays at most {1}), so
    /// the restricted mana is the ONLY funding route and the assertions
    /// discriminate purely on the tag.
    #[test]
    fn waterbend_payability_sees_tag_scoped_activation_mana() {
        use crate::types::ability::AbilityTag;
        use crate::types::mana::{ManaRestriction, ManaType, ManaUnit};

        let mut scenario = GameScenario::new();
        let source = scenario
            .add_creature(P0, "Waterbender Ascension", 0, 0)
            .as_enchantment()
            .from_oracle_text(
                "Power-up — Waterbend {4}: Target creature can't be blocked this turn.\n{4}: Draw a card.",
            )
            .id();
        let abilities = std::sync::Arc::make_mut(
            &mut scenario
                .state
                .objects
                .get_mut(&source)
                .expect("Waterbender source exists")
                .abilities,
        );
        abilities[0].ability_tag = Some(AbilityTag::PowerUp);
        abilities[1].ability_tag = Some(AbilityTag::Equip);
        // Four colorless mana usable ONLY for a Power-up-tagged activation.
        for _ in 0..4 {
            scenario.state.add_mana_to_pool(
                P0,
                ManaUnit::new(
                    ManaType::Colorless,
                    ObjectId(9_999),
                    false,
                    vec![ManaRestriction::OnlyForTaggedActivation(
                        AbilityTag::PowerUp,
                    )],
                ),
            );
        }
        let cost = AbilityCost::Waterbend {
            cost: ManaCost::generic(4),
        };

        assert!(
            cost.is_payable_for_activation(&scenario.state, P0, source, Some(0)),
            "power-up-restricted mana must fund a Power-up-tagged Waterbend activation"
        );
        assert!(
            !cost.is_payable_for_activation(&scenario.state, P0, source, Some(1)),
            "a DIFFERENT tag must not unlock power-up-restricted mana (CR 106.6)"
        );
        assert!(
            !cost.is_payable_for_activation(&scenario.state, P0, source, None),
            "an untagged activation must not spend power-up-restricted mana"
        );
        assert!(
            !cost.is_payable_for_spell(&scenario.state, P0, source),
            "the tag-agnostic entry point stays conservative"
        );
    }

    /// CR 601.2h: one case per row of the spell-cost table.
    #[test]
    fn spell_cost_support_answers_every_shape() {
        use crate::types::ability::{
            BlightCount, CardSelectionMode, DiscardSelfScope, TapCreaturesRequirement,
        };

        let discard = |selection, filter, self_scope| AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter,
            selection,
            self_scope,
        };
        let plain_discard = discard(CardSelectionMode::Chosen, None, DiscardSelfScope::FromHand);
        let mill = AbilityCost::Mill { count: 1 };
        let return_from = |from_zone| AbilityCost::ReturnToHand {
            count: 1,
            filter: None,
            from_zone,
        };
        let remove = |target| AbilityCost::RemoveCounter {
            count: 1,
            counter_type: crate::types::counter::CounterMatch::Any,
            target,
            selection: CounterCostSelection::SingleObject,
        };
        let tap = |requirement| AbilityCost::TapCreatures {
            requirement,
            filter: elf_filter(),
            direction: TapStateChange::Tap,
        };
        let exile = |count, zone, filter| AbilityCost::Exile {
            count,
            zone,
            filter,
        };
        let creature = || Some(TargetFilter::Typed(TypedFilter::creature()));
        let instant = Some(TargetFilter::Typed(TypedFilter::new(TypeFilter::Instant)));

        let supported = [
            AbilityCost::Mana {
                cost: ManaCost::zero(),
            },
            AbilityCost::ManaDynamic {
                quantity: QuantityExpr::Fixed { value: 1 },
                printed: None,
            },
            AbilityCost::PayLife {
                amount: QuantityExpr::Fixed { value: 1 },
            },
            AbilityCost::CollectEvidence { amount: 1 },
            AbilityCost::Blight {
                count: BlightCount::Fixed(1),
            },
            plain_discard.clone(),
            discard(CardSelectionMode::Random, None, DiscardSelfScope::FromHand),
            return_from(None),
            return_from(Some(Zone::Battlefield)),
            AbilityCost::Sacrifice(SacrificeCost::count(TargetFilter::SelfRef, 1)),
            tap(TapCreaturesRequirement::count(1)),
            tap(TapCreaturesRequirement::Aggregate {
                stat: TapCreaturesAggregateStat::TotalPower,
                comparator: Comparator::GE,
                value: 1,
                collective: false,
            }),
            exile(EXILE_COST_X, Some(Zone::Graveyard), None),
            exile(EXILE_COST_ANY_NUMBER, Some(Zone::Hand), None),
            exile(1, None, creature()),
            remove(Some(TargetFilter::SelfRef)),
            AbilityCost::OneOf {
                costs: vec![plain_discard.clone(), mill.clone()],
            },
            AbilityCost::Composite {
                costs: vec![plain_discard.clone()],
            },
        ];
        for cost in supported {
            assert_eq!(
                spell_cost_support(&cost),
                SpellCostSupport::Supported,
                "{cost:?}"
            );
        }

        let unsupported = [
            mill.clone(),
            AbilityCost::Tap,
            AbilityCost::ManaDynamic {
                quantity: QuantityExpr::Fixed { value: 1 },
                printed: Some(ManaCost::zero()),
            },
            discard(
                CardSelectionMode::Chosen,
                None,
                DiscardSelfScope::SourceCard,
            ),
            discard(
                CardSelectionMode::Random,
                creature(),
                DiscardSelfScope::FromHand,
            ),
            return_from(Some(Zone::Graveyard)),
            tap(TapCreaturesRequirement::AnnouncedX),
            tap(TapCreaturesRequirement::ResolutionX),
            exile(0, Some(Zone::Graveyard), None),
            exile(1, Some(Zone::Graveyard), Some(TargetFilter::SelfRef)),
            exile(EXILE_COST_X, None, None),
            exile(EXILE_COST_ANY_NUMBER, None, creature()),
            exile(1, None, instant.clone()).clone(),
            remove(None),
            AbilityCost::Composite {
                costs: vec![
                    AbilityCost::Mana {
                        cost: ManaCost::zero(),
                    },
                    mill.clone(),
                ],
            },
            AbilityCost::OneOf { costs: vec![] },
        ];
        for cost in unsupported {
            // A zone-less instant filter means the hand, which no payer reads
            // without a zone.
            assert!(
                matches!(spell_cost_support(&cost), SpellCostSupport::Unsupported(_)),
                "{cost:?}"
            );
        }
    }

    /// CR 601.2h: a branch without a payment can't make a spell cost payable.
    #[test]
    fn an_unsupported_branch_inside_a_composite_is_not_payable_for_a_spell() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["Top"]);
        let cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::PayLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                },
                AbilityCost::OneOf {
                    costs: vec![AbilityCost::Mill { count: 1 }, one_card_discard()],
                },
            ],
        };
        assert!(!cost.is_payable_for_spell(&scenario.state, P0, ObjectId(0)));
        assert!(cost.is_payable_for_activation(&scenario.state, P0, ObjectId(0), None));
        scenario.add_card_to_hand(P0, "Card");
        assert!(cost.is_payable_for_spell(&scenario.state, P0, ObjectId(0)));
        assert!(cost.is_payable_for_activation(&scenario.state, P0, ObjectId(0), None));
    }

    /// CR 118.3: the joint assignment never picks a branch without a payment.
    #[test]
    fn a_joint_assignment_skips_an_unsupported_branch() {
        let mut scenario = GameScenario::new();
        scenario.with_library_top(P0, &["Top"]);
        scenario.with_graveyard(P0, &["Buried"]);
        let spell = scenario.add_card_to_hand(P0, "Spell");
        let either = AbilityCost::OneOf {
            costs: vec![AbilityCost::Mill { count: 1 }, one_card_discard()],
        };
        let exile = AbilityCost::Exile {
            count: 1,
            zone: Some(Zone::Graveyard),
            filter: None,
        };
        let payable = |state: &GameState| {
            spell_costs_have_disjoint_object_assignment(state, P0, spell, &[&either, &exile], None)
        };
        assert!(!payable(&scenario.state));
        scenario.add_card_to_hand(P0, "Card");
        assert!(payable(&scenario.state));
    }

    fn one_card_discard() -> AbilityCost {
        AbilityCost::Discard {
            count: QuantityExpr::Fixed { value: 1 },
            filter: None,
            selection: crate::types::ability::CardSelectionMode::Chosen,
            self_scope: crate::types::ability::DiscardSelfScope::FromHand,
        }
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::{TypeFilter, TypedFilter};
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::CardId;

    const P1: PlayerId = PlayerId(1);

    /// CR 118.3 + CR 400.1: every exile-cost enumerator reads the shared pile
    /// for the non-canonical seat.
    #[test]
    fn exile_cost_enumerators_read_the_shared_pile() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 7);
        let source = create_object(
            &mut state,
            CardId(1),
            P1,
            "Source".into(),
            Zone::Battlefield,
        );
        let dead = create_object(&mut state, CardId(2), P1, "Dead".into(), Zone::Graveyard);
        state
            .objects
            .get_mut(&dead)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let top = create_object(&mut state, CardId(3), P1, "Top".into(), Zone::Library);
        create_object(&mut state, CardId(4), P1, "Next".into(), Zone::Library);
        let any_card = TargetFilter::Typed(TypedFilter::new(TypeFilter::Card));
        let creature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));

        assert_eq!(
            eligible_exile_cost_objects(&state, P1, source, None, Zone::Graveyard, None, 1),
            vec![dead]
        );
        assert_eq!(
            eligible_exile_cost_objects(&state, P1, source, None, Zone::Library, None, 1),
            vec![top]
        );
        assert_eq!(
            eligible_exile_with_aggregate_objects(&state, P1, source, &any_card, Zone::Graveyard),
            vec![dead]
        );
        assert_eq!(
            eligible_craft_materials(&state, P1, source, &creature),
            vec![dead]
        );
    }
}

#[cfg(test)]
mod untap_direction_payability_tests {
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::types::ability::{
        ControllerRef, TapCreaturesRequirement, TapStateChange, TargetFilter, TypeFilter,
        TypedFilter,
    };
    use crate::types::mana::ManaColor;
    use crate::types::phase::Phase;

    const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";

    fn set_tapped(runner: &mut GameRunner, id: ObjectId, tapped: bool) {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
    }

    fn opponent_land_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Land).controller(ControllerRef::Opponent))
    }

    fn controlled_creature_filter() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature).controller(ControllerRef::You))
    }

    /// R4 unit eligibility: the shared direction-aware candidates require a
    /// tapped, filter-matching, un-prevented permanent; own tapped and opponent
    /// untapped lands and a prevented tapped creature are excluded.
    #[test]
    fn untap_direction_candidates_respect_tapped_filter_and_prevention() {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let own = scenario.add_basic_land(P0, ManaColor::Green);
        let opp_tapped = scenario.add_basic_land(P1, ManaColor::Blue);
        let opp_untapped = scenario.add_basic_land(P1, ManaColor::Red);
        let mut runner = scenario.build();
        set_tapped(&mut runner, own, true);
        set_tapped(&mut runner, opp_tapped, true);

        let filter = opponent_land_filter();
        let candidates: Vec<ObjectId> = tap_creature_candidates(
            runner.state(),
            P0,
            source,
            None,
            &filter,
            TapStateChange::Untap,
            false,
            ManaActivationPurpose::Planning,
        )
        .collect();
        assert_eq!(candidates, vec![opp_tapped]);
        assert!(!candidates.contains(&own));
        assert!(!candidates.contains(&opp_untapped));
        assert!(has_enough_tap_creatures(
            runner.state(),
            P0,
            source,
            None,
            &TapCreaturesRequirement::count(1),
            &filter,
            TapStateChange::Untap,
            false,
            ManaActivationPurpose::Planning,
            false,
        ));
        assert!(!has_enough_tap_creatures(
            runner.state(),
            P0,
            source,
            None,
            &TapCreaturesRequirement::count(2),
            &filter,
            TapStateChange::Untap,
            false,
            ManaActivationPurpose::Planning,
            false,
        ));

        // CR 614.17b: a tapped creature that can't become untapped is not a
        // candidate. Dryad Arbor is a real printed land creature so Blossombind
        // (verbatim Oracle text) can enchant the land.
        let mut prevented_scenario = GameScenario::new();
        prevented_scenario.at_phase(Phase::PreCombatMain);
        let artifact_source = prevented_scenario
            .add_artifact_from_oracle(P0, "Powerstone", "")
            .id();
        let plain = prevented_scenario.add_creature(P0, "Plain Bear", 2, 2).id();
        let blocked = prevented_scenario
            .add_creature(P0, "Dryad Arbor", 1, 1)
            .with_subtypes(vec!["Forest", "Dryad"])
            .id();
        let aura = prevented_scenario
            .add_enchantment_from_oracle(P0, "Blossombind", BLOSSOMBIND_ORACLE)
            .id();
        let mut prevented_runner = prevented_scenario.build();
        {
            let state = prevented_runner.state_mut();
            let object = state.objects.get_mut(&blocked).unwrap();
            object
                .card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
            object
                .base_card_types
                .core_types
                .push(crate::types::card_type::CoreType::Land);
        }
        set_tapped(&mut prevented_runner, plain, true);
        set_tapped(&mut prevented_runner, blocked, true);
        {
            let state = prevented_runner.state_mut();
            state
                .objects
                .get_mut(&blocked)
                .unwrap()
                .attachments
                .push(aura);
            state.objects.get_mut(&aura).unwrap().attached_to = Some(blocked.into());
        }
        crate::game::layers::flush_layers(prevented_runner.state_mut());
        let creature_filter = controlled_creature_filter();
        let creature_candidates: Vec<ObjectId> = tap_creature_candidates(
            prevented_runner.state(),
            P0,
            artifact_source,
            None,
            &creature_filter,
            TapStateChange::Untap,
            false,
            ManaActivationPurpose::Planning,
        )
        .collect();
        assert_eq!(
            creature_candidates,
            vec![plain],
            "CR 614.17b excludes only the prevented permanent"
        );
    }

    /// R4 unit joint-payment/source-reservation: two Untap legs need distinct
    /// tapped permanents, and a source committed to `{Q}` (or `{T}` in the Tap
    /// direction) is reserved and excluded from the matching selected-set leg.
    #[test]
    fn untap_joint_payment_and_source_reservation_cover_both_directions() {
        let untap_leg = || AbilityCost::TapCreatures {
            requirement: TapCreaturesRequirement::count(1),
            filter: opponent_land_filter(),
            direction: TapStateChange::Untap,
        };

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_artifact_from_oracle(P0, "Powerstone", "").id();
        let land_a = scenario.add_basic_land(P1, ManaColor::Blue);
        let land_b = scenario.add_basic_land(P1, ManaColor::Red);
        let mut runner = scenario.build();
        set_tapped(&mut runner, land_a, true);
        set_tapped(&mut runner, land_b, true);
        let two_legs = AbilityCost::Composite {
            costs: vec![untap_leg(), untap_leg()],
        };
        assert!(activation_tap_selection_leaves_joint_payment(
            runner.state(),
            P0,
            source,
            None,
            &two_legs,
            &[],
        ));
        // The prompt receives the residual legs still unpaid after the current
        // leg is removed; selected cards come out of those residual legs.
        assert!(!activation_tap_selection_leaves_joint_payment(
            runner.state(),
            P0,
            source,
            None,
            &two_legs,
            &[land_a],
        ));
        assert!(activation_tap_selection_leaves_joint_payment(
            runner.state(),
            P0,
            source,
            None,
            &untap_leg(),
            &[land_a],
        ));
        // With only one tapped opponent land, two legs cannot be paid distinctly.
        {
            let state = runner.state_mut();
            state.battlefield.retain(|id| *id != land_b);
            state.objects.remove(&land_b);
        }
        assert!(!activation_tap_selection_leaves_joint_payment(
            runner.state(),
            P0,
            source,
            None,
            &two_legs,
            &[],
        ));
        assert!(!activation_tap_selection_leaves_joint_payment(
            runner.state(),
            P0,
            source,
            None,
            &untap_leg(),
            &[land_a],
        ));

        // Reservable Untap legs reserve presence, not untapped state.
        let mut reserve_scenario = GameScenario::new();
        reserve_scenario.at_phase(Phase::PreCombatMain);
        let reserve_source = reserve_scenario
            .add_artifact_from_oracle(P0, "Powerstone", "")
            .id();
        let reserve_land = reserve_scenario.add_basic_land(P1, ManaColor::Blue);
        let mut reserve_runner = reserve_scenario.build();
        set_tapped(&mut reserve_runner, reserve_land, true);
        let reservable =
            reservable_battlefield_legs(reserve_runner.state(), P0, reserve_source, &[untap_leg()]);
        assert_eq!(reservable.len(), 1);
        assert!(matches!(
            reservable[0].reserved_use,
            crate::game::casting::ReservedUse::Present
        ));
        assert_eq!(reservable[0].candidates, vec![reserve_land]);

        // Source reservation: {Q} source must be tapped and is excluded from
        // the Untap selected-set leg.
        let mut source_scenario = GameScenario::new();
        source_scenario.at_phase(Phase::PreCombatMain);
        let source_creature = source_scenario
            .add_creature(P0, "Crackleburr source", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .id();
        let other_creature = source_scenario
            .add_creature(P0, "Other Blue", 2, 2)
            .with_color(vec![ManaColor::Blue])
            .id();
        let mut source_runner = source_scenario.build();
        set_tapped(&mut source_runner, source_creature, true);
        set_tapped(&mut source_runner, other_creature, true);
        let untap_direction_cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Untap,
                AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::count(1),
                    filter: controlled_creature_filter(),
                    direction: TapStateChange::Untap,
                },
            ],
        };
        assert!(activation_tap_selection_leaves_joint_payment(
            source_runner.state(),
            P0,
            source_creature,
            None,
            &untap_direction_cost,
            &[],
        ));
        // Only the source is left tapped: excluded by {Q} source reservation.
        set_tapped(&mut source_runner, other_creature, false);
        assert!(!activation_tap_selection_leaves_joint_payment(
            source_runner.state(),
            P0,
            source_creature,
            None,
            &untap_direction_cost,
            &[],
        ));
        // Untapped source cannot pay {Q} at all, even with another tapper.
        set_tapped(&mut source_runner, other_creature, true);
        set_tapped(&mut source_runner, source_creature, false);
        assert!(!activation_tap_selection_leaves_joint_payment(
            source_runner.state(),
            P0,
            source_creature,
            None,
            &untap_direction_cost,
            &[],
        ));

        // Tap direction sibling: {T} source must be untapped and is excluded
        // from the Tap selected-set leg.
        set_tapped(&mut source_runner, source_creature, true);
        set_tapped(&mut source_runner, other_creature, false);
        let tap_direction_cost = AbilityCost::Composite {
            costs: vec![
                AbilityCost::Tap,
                AbilityCost::TapCreatures {
                    requirement: TapCreaturesRequirement::count(1),
                    filter: controlled_creature_filter(),
                    direction: TapStateChange::Tap,
                },
            ],
        };
        assert!(!activation_tap_selection_leaves_joint_payment(
            source_runner.state(),
            P0,
            source_creature,
            None,
            &tap_direction_cost,
            &[],
        ));
        set_tapped(&mut source_runner, source_creature, false);
        assert!(activation_tap_selection_leaves_joint_payment(
            source_runner.state(),
            P0,
            source_creature,
            None,
            &tap_direction_cost,
            &[],
        ));
    }
}
