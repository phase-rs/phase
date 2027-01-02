//! Evaluates typed conditions using only the source object’s zone.

use super::ability::{FilterProp, StaticCondition, TargetFilter};
use super::zones::Zone;

/// The zones a condition's source-zone tests name, in written order.
pub fn collect_named_zones(cond: &StaticCondition, out: &mut Vec<Zone>) {
    match ZoneConditionNode::of(cond) {
        ZoneConditionNode::SourceInZone(zone) => out.push(zone),
        ZoneConditionNode::SourceMatchesFilter(filter) => out.extend(filter.extract_zones()),
        ZoneConditionNode::And(conditions) | ZoneConditionNode::Or(conditions) => {
            for c in conditions {
                collect_named_zones(c, out);
            }
        }
        ZoneConditionNode::Not(condition) => collect_named_zones(condition, out),
        ZoneConditionNode::NonZoneLeaf => {}
    }
}

/// The structural role a `StaticCondition` node plays in zone inference
/// (CR 113.6b / CR 113.6c): a test of the source's current zone, a source
/// filter (which may constrain that zone), a connective, or a leaf that does
/// not test the source's zone. [`ZoneConditionNode::of`] is the single
/// exhaustive classification, so every new `StaticCondition` variant forces an
/// explicit zone-inference decision.
enum ZoneConditionNode<'a> {
    SourceInZone(Zone),
    SourceMatchesFilter(&'a TargetFilter),
    And(&'a [StaticCondition]),
    Or(&'a [StaticCondition]),
    Not(&'a StaticCondition),
    NonZoneLeaf,
}

impl<'a> ZoneConditionNode<'a> {
    fn of(cond: &'a StaticCondition) -> Self {
        match cond {
            StaticCondition::SourceInZone { zone } => Self::SourceInZone(*zone),
            StaticCondition::And { conditions } => Self::And(conditions),
            StaticCondition::Or { conditions } => Self::Or(conditions),
            StaticCondition::Not { condition } => Self::Not(condition),
            StaticCondition::SourceMatchesFilter { filter } => Self::SourceMatchesFilter(filter),
            // `WasCast { zone }` names the zone a spell was cast FROM, not the
            // zone the source is in now; `RecipientMatchesFilter` and
            // `TopOfLibraryMatches` filter other objects.
            StaticCondition::DevotionGE { .. }
            | StaticCondition::IsPresent { .. }
            | StaticCondition::ChosenColorIs { .. }
            | StaticCondition::ChosenLabelIs { .. }
            | StaticCondition::QuantityComparison { .. }
            | StaticCondition::QuantityQuality { .. }
            | StaticCondition::HasMaxSpeed
            | StaticCondition::SpeedGE { .. }
            | StaticCondition::DayNightIs { .. }
            | StaticCondition::HasCounters { .. }
            | StaticCondition::CastVariantPaid { .. }
            | StaticCondition::RecipientHasCounters { .. }
            | StaticCondition::ClassLevelGE { .. }
            | StaticCondition::DefendingPlayerControls { .. }
            | StaticCondition::SourceAttackingAlone
            | StaticCondition::SourceIsAttacking
            | StaticCondition::SourceIsBlocking
            | StaticCondition::SourceIsBlocked
            | StaticCondition::IsMonarch { .. }
            | StaticCondition::IsDefendingPlayer { .. }
            | StaticCondition::HasBoon { .. }
            | StaticCondition::IsInitiative
            | StaticCondition::NoMonarch
            | StaticCondition::HasCityBlessing
            | StaticCondition::HasEnduringStory
            | StaticCondition::CompletedADungeon
            | StaticCondition::WasStartingPlayer { .. }
            | StaticCondition::SpellCastWithVariantThisTurn { .. }
            | StaticCondition::AnyPlayerAttackedYouLastTurn { .. }
            | StaticCondition::PlayerAttackedPlayer { .. }
            | StaticCondition::OpponentPoisonAtLeast { .. }
            | StaticCondition::PlayerIsPoisoned { .. }
            | StaticCondition::UnlessPay { .. }
            | StaticCondition::Unrecognized { .. }
            | StaticCondition::DuringYourTurn
            | StaticCondition::CurrentPhaseIs { .. }
            | StaticCondition::FirstCombatPhaseOfTurn
            | StaticCondition::DuringOpponentsTurn
            | StaticCondition::SharesColorWithMostCommonColorAmongPermanents
            | StaticCondition::SourceEnteredThisTurn
            | StaticCondition::SourceHasDealtDamage { .. }
            | StaticCondition::WasCast { .. }
            | StaticCondition::IsRingBearer
            | StaticCondition::RingLevelAtLeast { .. }
            | StaticCondition::ControlsCommander { .. }
            | StaticCondition::SourceIsTapped
            | StaticCondition::SourceExertedThisTurn
            | StaticCondition::IsTapped { .. }
            | StaticCondition::SourceIsFaceUp
            | StaticCondition::SourceIsSaddled
            | StaticCondition::SourceControllerEquals { .. }
            | StaticCondition::SourceIsEquipped
            | StaticCondition::SourceIsEnchanted
            | StaticCondition::SourceIsMonstrous
            | StaticCondition::SourceIsHarnessed
            | StaticCondition::SourceIsSolved
            | StaticCondition::SourceAttachedToCreature
            | StaticCondition::TopOfLibraryMatches { .. }
            | StaticCondition::RecipientMatchesFilter { .. }
            | StaticCondition::RecipientAttackingOwnerTarget { .. }
            | StaticCondition::SourceIsPaired
            | StaticCondition::EnchantedIsFaceDown
            | StaticCondition::AdditionalCostPaid
            | StaticCondition::CastingAsVariant { .. }
            | StaticCondition::None => Self::NonZoneLeaf,
        }
    }
}

/// What the source's zone alone says about a condition, with three-valued
/// (Kleene) connectives: definitely true, definitely false, or undetermined
/// because the answer also depends on a leaf that does not test that zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceZoneTruth {
    True,
    False,
    Undetermined,
}

impl SourceZoneTruth {
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::False, _) | (_, Self::False) => Self::False,
            (Self::True, Self::True) => Self::True,
            (Self::Undetermined, _) | (_, Self::Undetermined) => Self::Undetermined,
        }
    }

    fn or(self, other: Self) -> Self {
        self.negate().and(other.negate()).negate()
    }

    fn negate(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Undetermined => Self::Undetermined,
        }
    }
}

/// Whether the source-zone tests alone establish that this condition holds
/// outside the game, where the card is in none of the game's zones.
pub fn source_zone_condition_holds_outside_game(condition: &StaticCondition) -> bool {
    source_zone_truth(condition, None) == SourceZoneTruth::True
}

/// CR 113.6b + CR 113.6c + CR 400.1: the truth of `cond` for a source in `zone`,
/// as far as its source-zone tests decide it. CR 400.11: `None` means
/// outside the game. An empty `And` is true and an
/// empty `Or` is false (their identities).
pub fn source_zone_truth(cond: &StaticCondition, zone: Option<Zone>) -> SourceZoneTruth {
    match ZoneConditionNode::of(cond) {
        ZoneConditionNode::SourceInZone(tested) if Some(tested) == zone => SourceZoneTruth::True,
        ZoneConditionNode::SourceInZone(_) => SourceZoneTruth::False,
        ZoneConditionNode::And(conditions) => {
            conditions.iter().fold(SourceZoneTruth::True, |acc, c| {
                acc.and(source_zone_truth(c, zone))
            })
        }
        ZoneConditionNode::Or(conditions) => {
            conditions.iter().fold(SourceZoneTruth::False, |acc, c| {
                acc.or(source_zone_truth(c, zone))
            })
        }
        ZoneConditionNode::Not(condition) => source_zone_truth(condition, zone).negate(),
        ZoneConditionNode::SourceMatchesFilter(filter) => filter_zone_truth(filter, zone),
        ZoneConditionNode::NonZoneLeaf => SourceZoneTruth::Undetermined,
    }
}

/// CR 400.1: whether an object in `zone` has `prop`, as far as its zone decides
/// it. `InZone` / `InAnyZone` are decided by the zone; `Not` and `AnyOf` compose
/// three-valued; every other property is undetermined by the zone.
pub fn prop_zone_truth(prop: &FilterProp, zone: Option<Zone>) -> SourceZoneTruth {
    let decided = |holds: bool| {
        if holds {
            SourceZoneTruth::True
        } else {
            SourceZoneTruth::False
        }
    };
    match prop {
        FilterProp::InZone { zone: required } => decided(Some(*required) == zone),
        FilterProp::InAnyZone { zones } => decided(zone.is_some_and(|zone| zones.contains(&zone))),
        FilterProp::Not { prop } => prop_zone_truth(prop, zone).negate(),
        FilterProp::AnyOf { props } => props.iter().fold(SourceZoneTruth::False, |acc, p| {
            acc.or(prop_zone_truth(p, zone))
        }),
        FilterProp::Token
        | FilterProp::NonToken
        | FilterProp::RepresentedByCard
        | FilterProp::ControllerChoseLabel { .. }
        | FilterProp::TopmostInGraveyard { .. }
        | FilterProp::ControllerMatches { .. }
        | FilterProp::WasPlayed
        | FilterProp::CastFromZone { .. }
        | FilterProp::CastThisTurn { .. }
        | FilterProp::Attacking { .. }
        | FilterProp::Blocking
        | FilterProp::BlockingSource
        | FilterProp::CombatRelation { .. }
        | FilterProp::BlockStatus { .. }
        | FilterProp::AttackingAlone
        | FilterProp::BlockingAlone
        | FilterProp::Tapped
        | FilterProp::Untapped
        | FilterProp::IsSaddled
        | FilterProp::SaddledSource
        | FilterProp::CrewedThisTurn { .. }
        | FilterProp::ConvokedSource
        | FilterProp::ProtectorMatches { .. }
        | FilterProp::HasHasteOrControlledSinceTurnBegan
        | FilterProp::WithKeyword { .. }
        | FilterProp::HasKeywordKind { .. }
        | FilterProp::WithoutKeyword { .. }
        | FilterProp::WithoutKeywordKind { .. }
        | FilterProp::CanEnchant { .. }
        | FilterProp::Counters { .. }
        | FilterProp::Cmc { .. }
        | FilterProp::ManaValueParity { .. }
        | FilterProp::ManaCostIn { .. }
        | FilterProp::Owned { .. }
        | FilterProp::Foretold
        | FilterProp::HasAdventure
        | FilterProp::EnchantedBy
        | FilterProp::EquippedBy
        | FilterProp::AttachedTo { .. }
        | FilterProp::HasAttachment { .. }
        | FilterProp::HasAnyAttachmentOf { .. }
        | FilterProp::Another
        | FilterProp::Unpaired
        | FilterProp::OtherThanEarlierTargets
        | FilterProp::OtherThanTriggerObject
        | FilterProp::HasColor { .. }
        | FilterProp::PtComparison { .. }
        | FilterProp::PowerGTSource
        | FilterProp::ColorCount { .. }
        | FilterProp::CardTypeCount { .. }
        | FilterProp::ManaSymbolCount { .. }
        | FilterProp::HasSupertype { .. }
        | FilterProp::IsChosenCreatureType { .. }
        | FilterProp::MostPrevalentCreatureTypeIn { .. }
        | FilterProp::IsChosenColor { .. }
        | FilterProp::IsChosenCardType
        | FilterProp::MatchesLastChosenCardPredicate
        | FilterProp::HasSingleTarget
        | FilterProp::Modal
        | FilterProp::PrepareSpell
        | FilterProp::NotColor { .. }
        | FilterProp::NotSupertype { .. }
        | FilterProp::Suspected
        | FilterProp::Renowned
        | FilterProp::Goaded
        | FilterProp::Prepared
        | FilterProp::ToughnessGTPower
        | FilterProp::PowerExceedsBase
        | FilterProp::InTrackedSet { .. }
        | FilterProp::Modified
        | FilterProp::Historic
        | FilterProp::NotHistoric
        | FilterProp::DifferentNameFrom { .. }
        | FilterProp::DistinctFrom { .. }
        | FilterProp::SharesQuality { .. }
        | FilterProp::WasDealtDamageThisTurn
        | FilterProp::DealtDamageThisTurn { .. }
        | FilterProp::EnteredThisTurn
        | FilterProp::ControlledContinuouslySinceTurnBegan
        | FilterProp::ZoneChangedThisTurn { .. }
        | FilterProp::AttackedThisTurn { .. }
        | FilterProp::BlockedThisTurn
        | FilterProp::FoughtThisTurn
        | FilterProp::HadToAttackThisCombat
        | FilterProp::AttackedOrBlockedThisTurn
        | FilterProp::CountersPutOnThisTurn { .. }
        | FilterProp::FaceDown
        | FilterProp::Transformed
        | FilterProp::TargetsOnly { .. }
        | FilterProp::AbilitySource { .. }
        | FilterProp::CastWithManaFrom { .. }
        | FilterProp::Targets { .. }
        | FilterProp::CouldBeTargetedByTriggeringSpell
        | FilterProp::HasXInManaCost
        | FilterProp::HasXInActivationCost
        | FilterProp::WasKicked
        | FilterProp::HasManaAbility
        | FilterProp::HasNoAbilities
        | FilterProp::Named { .. }
        | FilterProp::SameName
        | FilterProp::SameNameAsParentTarget
        | FilterProp::SameNameAsExiledBySource
        | FilterProp::NameMatchesAnyPermanent { .. }
        | FilterProp::IsCommander
        | FilterProp::SharesCreatureTypeWithCommander
        | FilterProp::Other { .. } => SourceZoneTruth::Undetermined,
    }
}

/// CR 400.1: whether the source can match `filter` while in `zone`, as far as
/// the filter's zone constraints decide it. A `FilterProp::InZone` /
/// `InAnyZone` property (conjoined with the rest of a typed filter), a stack
/// spell/ability reference, or an exiled-with-source reference rules out every other
/// zone; anything else leaves the answer undetermined.
fn filter_zone_truth(filter: &TargetFilter, zone: Option<Zone>) -> SourceZoneTruth {
    let unless_required = |allowed: bool| {
        if allowed {
            SourceZoneTruth::Undetermined
        } else {
            SourceZoneTruth::False
        }
    };
    match filter {
        // A typed filter's properties are conjoined with its type and controller
        // constraints, which the source's zone never decides.
        TargetFilter::Typed(typed) => typed
            .properties
            .iter()
            .fold(SourceZoneTruth::Undetermined, |acc, prop| {
                acc.and(prop_zone_truth(prop, zone))
            }),
        TargetFilter::And { filters } => filters.iter().fold(SourceZoneTruth::True, |acc, f| {
            acc.and(filter_zone_truth(f, zone))
        }),
        TargetFilter::Or { filters } => filters.iter().fold(SourceZoneTruth::False, |acc, f| {
            acc.or(filter_zone_truth(f, zone))
        }),
        TargetFilter::Not { filter } => filter_zone_truth(filter, zone).negate(),
        // CR 405.1: spells and activated or triggered abilities go on the stack.
        TargetFilter::StackSpell | TargetFilter::StackAbility { .. } => {
            unless_required(zone == Some(Zone::Stack))
        }
        // CR 607.2a: the cards exiled with the source (mirrors `extract_in_zone`).
        TargetFilter::ExiledBySource => unless_required(zone == Some(Zone::Exile)),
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
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::TriggeringSpellController
        | TargetFilter::TriggeringSpellOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::DeclaredPlayer { .. }
        | TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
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
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. }
        | TargetFilter::Owner
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::AllPlayers => SourceZoneTruth::Undetermined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_BATTLEFIELD: StaticCondition = StaticCondition::SourceInZone {
        zone: Zone::Battlefield,
    };

    #[test]
    fn positive_zone_requirement_is_false_outside_game() {
        // CR 400.11: A card outside the game occupies none of its zones.
        assert_eq!(
            source_zone_truth(&ON_BATTLEFIELD, None),
            SourceZoneTruth::False
        );
    }

    #[test]
    fn negated_battlefield_requirement_is_true_outside_game() {
        let condition = StaticCondition::Not {
            condition: Box::new(ON_BATTLEFIELD),
        };
        // CR 113.6c: Grist's restriction excludes only the battlefield.
        assert_eq!(source_zone_truth(&condition, None), SourceZoneTruth::True);
        assert!(source_zone_condition_holds_outside_game(&condition));
    }

    #[test]
    fn negated_zone_and_game_state_are_undetermined_outside_game() {
        let condition = StaticCondition::And {
            conditions: vec![
                StaticCondition::Not {
                    condition: Box::new(ON_BATTLEFIELD),
                },
                StaticCondition::DuringYourTurn,
            ],
        };
        assert_eq!(
            source_zone_truth(&condition, None),
            SourceZoneTruth::Undetermined
        );
        assert!(!source_zone_condition_holds_outside_game(&condition));
    }
}
