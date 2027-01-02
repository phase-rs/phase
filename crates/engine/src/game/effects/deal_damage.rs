use crate::game::game_record::{
    DamageAttribution, DamageNoteDealer, FanoutAttribution, ShownDamageDealers,
};
use crate::game::object_reads::Reader;
use std::collections::{HashMap, HashSet};

use super::{
    current_damage_delivery_owner, damage_deliveries_since, damage_delivery_mark,
    fold_snapshots_into_chain_awaiting_delivery, fold_snapshots_into_stack_awaiting_delivery,
    new_awaiting_damage_result_from_snapshots, record_damage_delivery, RecordedDamageDealt,
};
use crate::game::ability_utils::{append_to_sub_chain, build_resolved_from_def_with_targets};
use crate::game::effects::counters;
use crate::game::effects::player_counter;
use crate::game::effects::{append_to_pending_continuation, mark_pending_continuation_parent};
use crate::game::engine::{self, EngineError};
use crate::game::filter;
use crate::game::game_object::{GameObject, ObjectIncarnationRefExt};
use crate::game::keywords;
use crate::game::quantity::{
    resolve_amount_with_targets, resolve_quantity_with_targets,
    resolve_quantity_with_targets_and_recipient, resolve_quantity_with_targets_slice,
};
use crate::game::replacement::{self, ReplacementResult};
use crate::game::targeting::source_attachment_host_as_last_existed;
use crate::types::ability::AttackRelationReading;
use crate::types::ability::{
    names_resolution_chosen_recipient, quantity_expr_uses_recipient, AwaitedDamageRecipient,
    CommittedDamageRecipient, DamageBatchOrigin, DamageBatchSchedule, DamageBatchSplit,
    DamageConsult, DamageContextSnapshot, DamageDecision, DamageInstructionResult,
    DamageKindFilter, DamageOccurrence, DamageOperation, DamagePauseObservers, DamagePortionGate,
    DamageSource, DeferredDamageChoice, EachDamageRecipient, Effect, EffectError, EffectKind,
    EventOutcomes, ExcessRecipient, JoinedDamageRunIdentity, NamedDamageSource, ParkedDamageBatch,
    PendingDamageRiderChoice, PendingDamageRiderChoices, PlayerFilter, PostReplacementContinuation,
    QuantityExpr, RawDamagePortion, ReplacedDamagePortion, ResolvedAbility, SplitDamagePortion,
    SplitLifelinkResults, SubAbilityLink, TargetChoiceTiming, TargetDamageSourceBinding,
    TargetFilter, TargetRef,
};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::display_only::DisplayOnly;
use crate::types::events::PreventedHit;
use crate::types::events::{DamageResultSource, GameEvent};
use crate::types::game_state::{
    prevented_shares, CombatPreventionTally, DamageIntercept, DamageRecord, DistributionScope,
    DrainStatus, EventLosses, GameState, HeldBatchRider, LKISnapshot, PendingContinuation,
    PendingDamagePostCounter, PendingLifelinkGain, PendingPlayerScopeSacrificeCompletion,
    PreventedDamageEntry, ReplacementChoiceKind, ResidentDrainPolicy, RiderTiming, StackEntryKind,
    TriggerSourceRead, WaitingFor,
};
use crate::types::identifiers::{DamageDeliveryOwnerId, ObjectId, ObjectIncarnationRef};
use crate::types::keywords::{Keyword, KeywordKind, MatchedProtectionQuality};
use crate::types::player::{PlayerCounterKind, PlayerId};
use crate::types::proposed_event::{CounterCause, CounterPlacement, ProposedEvent};
use crate::types::resolution::ChildStackDepth;
use crate::types::resolved_commands::ResolvedObjectStatus;
use crate::types::statics::{DamageResultKeyword, StaticMode, StaticModeKind};
use crate::types::zones::Zone;

/// Source attributes needed for damage application (CR 120.3).
/// Read from the source object before the mutable damage phase to avoid borrow conflicts.
#[derive(Clone)]
pub(crate) struct DamageContext {
    pub(crate) source_id: ObjectId,
    /// CR 400.7: The source incarnation observed before the damage event is
    /// applied. This remains authoritative if the source changes zones while a
    /// replacement effect pauses the event.
    pub(crate) source_incarnation: Option<u64>,
    pub(crate) controller: PlayerId,
    pub(crate) source_is_creature: bool,
    pub(crate) has_deathtouch: bool,
    pub(crate) has_lifelink: bool,
    pub(crate) has_wither: bool,
    pub(crate) has_infect: bool,
    pub(crate) combat_damage_poison: u32,
    /// CR 120.4a: excess-redirect rider, attached in `resolve()` from
    /// `Effect::DealDamage { excess }`. `None` for combat damage and for every
    /// path that does not parse this rider.
    pub(crate) excess_recipient: Option<ExcessRecipient>,
    /// CR 702.15b + CR 120.4a: lifelink already-dealt bonus deferred from an
    /// earlier leg of the same CR 120.4a-modified damage event. When the excess is
    /// redirected, the creature leg gains no lifelink itself; instead the redirect
    /// leg carries `lifelink_bonus = <creature lethal>` and gains the combined
    /// total (its own dealt + the bonus) when it resolves — inline OR after its own
    /// replacement pause+resume (the bonus is threaded through the snapshot and
    /// `PendingReplacement`). `0` on every ordinary damage leg.
    pub(crate) lifelink_bonus: u32,
    /// CR 702.16 + CR 608.2h: Source name projection, used for
    /// `ProtectionTarget::ChosenCardName`. Set from captured LKI name when
    /// the source has departed its observed zone (e.g. Clone in graveyard or ceased token).
    pub(crate) source_name: Option<String>,
    /// Recipient retained when a split batch deals its damage before processing results.
    committed_recipient: Option<CommittedDamageRecipient>,
}

/// A player-recipient filter's outcome; `NoReferent` must not fall through to the
/// node's object targets.
enum PlayerRecipient {
    Bound(TargetRef),
    NoReferent,
}

/// `None` means "not a player-recipient filter".
fn player_context_target(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Option<PlayerRecipient> {
    if matches!(
        target_filter,
        TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::DefendingPlayer {
                reading: AttackRelationReading::AsDeclared
            }
    ) {
        // CR 608.2b: a declared player with no legal referent is dealt nothing.
        // CR 508.7a: likewise the player an attack was declared against, once
        // absent.
        return Some(
            match super::resolve_player_for_context_ref(state, ability, target_filter) {
                Some(player) => PlayerRecipient::Bound(TargetRef::Player(player)),
                None => PlayerRecipient::NoReferent,
            },
        );
    }
    if matches!(target_filter, TargetFilter::AttackedPlayerOrPlaneswalker) {
        // CR 506.3 + CR 608.2h: "the player or planeswalker it's attacking" is read from
        // combat at resolution by the single combat authority. No referent (a battle, a
        // creature that is no longer attacking, a planeswalker that is gone) is dealt
        // nothing: it must not fall through to the node's targets, nor to a controller
        // via `bound_player_context_target`'s `resolve_player_for_context_ref` tail.
        return Some(
            match crate::game::combat::resolve_attacked_player_or_planeswalker(
                state,
                ability.source_id,
                ability.trigger_source.as_ref(),
            ) {
                Some(recipient) => PlayerRecipient::Bound(recipient),
                None => PlayerRecipient::NoReferent,
            },
        );
    }
    bound_player_context_target(state, ability, target_filter).map(PlayerRecipient::Bound)
}

/// CR 108.3 + CR 109.4 + CR 608.2h: in "enchanted creature deals 1 damage to its
/// owner", "its" is the clause's subject, so the recipient is read from the same
/// incarnation that deals the damage. `None` when the clause has another dealer or
/// another recipient. `dealer` is that incarnation where the caller already bound it.
fn attached_dealer_player(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    dealer: Option<ObjectIncarnationRef>,
) -> Option<PlayerRecipient> {
    if named_damage_dealer(&ability.effect) != Some(Some(DamageSource::AttachedHost)) {
        return None;
    }
    let read = |live: fn(&GameObject) -> PlayerId, departed: fn(&LKISnapshot) -> PlayerId| {
        dealer
            .or_else(|| attached_damage_dealer(state, ability))
            .and_then(|pin| {
                filter::read_pinned_permanent(
                    state,
                    pin,
                    |object| Some(live(object)),
                    |lki| Some(departed(lki)),
                )
            })
    };
    let player = match target_filter {
        TargetFilter::ParentTargetOwner => read(|object| object.owner, |lki| lki.owner),
        TargetFilter::ParentTargetController => {
            read(|object| object.controller, |lki| lki.controller)
        }
        _ => return None,
    };
    Some(player.map_or(PlayerRecipient::NoReferent, |player| {
        PlayerRecipient::Bound(TargetRef::Player(player))
    }))
}

fn bound_player_context_target(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Option<TargetRef> {
    if matches!(target_filter, TargetFilter::SourceChosenPlayer) {
        // CR 607.2d + CR 608.2c: Resolve "the chosen player" from the
        // source's linked persisted choice.
        return crate::game::game_object::source_chosen_player(state, ability.source_id)
            .map(TargetRef::Player);
    }

    // CR 608.2c + CR 109.4: A "that player" / "its controller" anaphor bound to a
    // chosen parent target (e.g. Star Athlete's "choose up to one target nonland
    // permanent. Its controller may sacrifice it. If they don't, this creature
    // deals 5 damage to that player.") has no referent when no target was chosen
    // — "up to one target" with zero chosen. The damage must then do nothing.
    // Resolve strictly from the chosen parent target so an absent referent yields
    // `None` (no damage), rather than routing through `resolve_player_for_context_ref`
    // whose event-context fallback would mis-deal the damage to the trigger
    // source's own controller. The normal (target-chosen) path is unchanged:
    // `resolve_player_for_context_ref` already resolves this case via
    // `parent_target_controller` first. `ParentTargetOwner` is intentionally NOT
    // routed here: it goes through `resolve_player_for_context_ref`. Enslave
    // ("enchanted creature deals 1 damage to its owner") never gets here: its dealer
    // is the attachment host, see `attached_dealer_player`.
    if matches!(target_filter, TargetFilter::ParentTargetController) {
        return crate::game::ability_utils::parent_target_controller(ability, state)
            .map(TargetRef::Player);
    }

    // CR 120.1 + CR 109.4: The damage RECIPIENT's controller. Resolved strictly
    // through the event-context authority and returned as an `Option`, for the
    // same reason `ParentTargetController` is handled above rather than being
    // added to the `resolve_player_for_context_ref` list below: that resolver
    // ends in an `ability.controller` fallback, and here that fallback IS the
    // defect this variant exists to prevent — Bellowing Fiend would deal its
    // "that creature's controller" damage to its own controller, on top of the
    // "and 3 damage to you" clause. An unresolvable recipient must deal no
    // damage (CR 608.2b), not damage the wrong player.
    if matches!(target_filter, TargetFilter::EventTargetController) {
        return crate::game::targeting::resolve_effect_player_ref(state, ability, target_filter)
            .map(TargetRef::Player);
    }

    if matches!(
        target_filter,
        TargetFilter::Controller
            | TargetFilter::OriginalController
            | TargetFilter::ScopedPlayer
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringPlayer
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::ParentTargetOwner
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageTargetOwner
    ) {
        super::resolve_player_for_context_ref(state, ability, target_filter).map(TargetRef::Player)
    } else {
        None
    }
}

/// CR 120.1 + CR 608.2c + CR 109.4: Single authority for resolving the recipients
/// of a non-distributed damage effect from its `target` filter. Shared by
/// `DealDamage::resolve` and `EachSourceDealsDamage`'s `Shared` recipient so both
/// resolve `SelfRef` (the printed-name anaphor → the source object), player
/// context anaphors (`ParentTargetController`, `Controller`, … via
/// `player_context_target`), announced or hydrated context-ref targets
/// (`ability.targets`), and the `Controller` fallback identically.
///
/// `skip_first_target` encodes the single-source `DamageSource::Target`
/// precedence: when the FIRST object target is the damage *source* (CR 120.1) and
/// more than one target was chosen, the recipients are `ability.targets[1..]`.
/// Effects with no `Target` damage source (including every `EachSourceDealsDamage`)
/// pass `false`.
///
/// `dealer` is the incarnation the caller already bound as an `AttachedHost` clause's
/// dealer, or `None` to look it up (see `attached_dealer_player`).
fn resolve_effect_recipients(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    skip_first_target: bool,
    dealer: Option<ObjectIncarnationRef>,
) -> Vec<TargetRef> {
    // `SelfRef` is the printed-name anaphor (`~`) — always the source object,
    // short-circuited before the `ability.targets` fallback so chained
    // `DealDamage { target: SelfRef }` sub-abilities don't inherit the parent's
    // targets via chain propagation (issue #323 class).
    //
    // CR 702.26b: a phased-out permanent "can't affect or be affected by
    // anything else in the game", so it takes no damage here either — phasing
    // out changes neither the object's id nor its zone, so the self-reference
    // binding alone cannot see it. Mirrors the source-side gate in
    // `damage_source_eligible` (a phased-out subject deals no damage).
    if matches!(target_filter, TargetFilter::SelfRef) {
        return ability
            .self_ref_binding(state)
            .filter(|id| state.objects.get(id).is_some_and(|obj| obj.is_phased_in()))
            .map(TargetRef::Object)
            .into_iter()
            .collect();
    }
    // CR 615.5 + CR 120.1: the prevented event's damage source object (Comeuppance
    // reflecting to "that creature"). An OBJECT context ref — resolved here (not
    // via `player_context_target`, which only projects players) before the
    // `ability.targets` fallback, since the reflection rider carries no targets.
    if matches!(target_filter, TargetFilter::PostReplacementDamageSource) {
        return state
            .post_replacement_event_source()
            .map(|id| vec![TargetRef::Object(id)])
            .unwrap_or_default();
    }
    if let Some(recipient) = attached_dealer_player(state, ability, target_filter, dealer) {
        return match recipient {
            PlayerRecipient::Bound(target) => vec![target],
            PlayerRecipient::NoReferent => Vec::new(),
        };
    }
    match player_context_target(state, ability, target_filter) {
        Some(PlayerRecipient::Bound(target)) => return vec![target],
        Some(PlayerRecipient::NoReferent) => return Vec::new(),
        None => {}
    }
    // CR 608.2c: An inherited target-slot anaphor belongs to the flattened
    // resolving root, not this local damage node.  Resolve it before the local
    // target fallback because a chained node can carry propagated recipient
    // targets while still referring to an earlier slot (Self-Destruct class).
    if let TargetFilter::ParentTargetSlot { index } = target_filter {
        return crate::game::targeting::resolve_live_parent_slot_from_root(state, ability, *index)
            .into_iter()
            .collect();
    }
    // CR 400.7 + CR 603.7c: a delayed damage effect whose pinned referent became
    // a new object deals it no damage. This is a RAW read that never reaches
    // `resolved_targets`, so the targeting chokepoint cannot see this pin.
    //
    // THE `is_empty()` GATE STAYS RAW, AND THAT IS LOAD-BEARING — it is the
    // reason no early return is needed here. "Targets were declared" and
    // "declared targets are still live" are different questions. Gating on the
    // raw list means an all-stale ability still ENTERS this branch and returns
    // an empty recipient list, an inert no-op. Substituting the gate itself
    // would make it fall through to the `Controller` fallback below and deal
    // the damage to a PLAYER instead — precisely the `searing blood` shape the
    // Tier C exclusion list warns about (its 14 Controller/Owner-only cards are
    // additionally denied pins upstream, so this can only ever fail safe).
    if !ability.targets.is_empty() {
        // CR 115.1 + CR 601.2c (MED1): a separately announced quantity slot
        // serves the magnitude, not receipt — the count-source takes no
        // damage. Absolute announced index, so the exclusion composes with the
        // positional `[1..]` split below (never the other way round, per the
        // pin-ordering rule there). `None` for every shape without a separate
        // player-typed quantity slot, leaving all existing callers unchanged.
        let excluded = crate::game::ability_utils::quantity_slot_player_ordinal(
            &ability.targets,
            Some(ability),
        )
        .and_then(|ordinal| {
            ability
                .targets
                .iter()
                .enumerate()
                .filter(|(_, target)| matches!(target, TargetRef::Player(_)))
                .nth(ordinal)
                .map(|(index, _)| index)
        });
        if skip_first_target && ability.targets.len() > 1 {
            // The positional split runs on the RAW list and the pin filter is
            // applied AFTER it — never the other way round. `[1..]` encodes slot
            // identity (`[source_0, …, recipient]`), so filtering first could
            // renumber a live recipient into the source position. This is the
            // same constraint as §5.4(b)'s `ParentTargetSlot` carve-out, applied
            // to this file's own positional convention.
            return ability.targets[1..]
                .iter()
                .enumerate()
                .filter(|(offset, target)| {
                    Some(offset + 1) != excluded
                        && match target {
                            TargetRef::Object(id) => ability.target_pin_is_current(*id, state),
                            TargetRef::Player(_) => true,
                        }
                })
                .map(|(_, target)| target.clone())
                .collect();
        }
        return ability.live_object_targets_excluding(state, excluded);
    }
    match target_filter {
        TargetFilter::Controller => vec![TargetRef::Player(ability.controller)],
        _ => vec![],
    }
}

/// CR 120.1 + CR 608.2b: The single authority for which object deals the damage
/// of a `DamageSource::Target` clause ("Target creature you control deals
/// damage equal to its power to any target").
///
/// `None` means no object deals it, and the caller must deal NO damage at all —
/// in particular it must NOT fall back to the spell as the source, which is what
/// let a subject-less clause still deal damage. CR 120.1: "An object that deals
/// damage is the source of that damage"; with no such object there is nothing
/// to be the source. CR 608.2b: "If part of the effect requires information
/// about an illegal target, it fails to determine any such information. Any
/// part of the effect that requires that information won't happen." Both the
/// subject's identity and its power are that information.
///
/// Only a subject BOUND by the chain descent is gated this way. A clause that
/// names its own subject keeps the historical lookup — see the `None` arm.
///
/// This mirrors `fight::fight_eligible` (CR 701.14b — "If one or both creatures
/// instructed to fight are no longer on the battlefield or are no longer
/// creatures, neither of them fights or deals damage"). A one-sided fight is
/// half a fight and must gate identically.
fn target_damage_source(state: &GameState, ability: &ResolvedAbility) -> Option<DamageContext> {
    match ability.context.target_damage_source {
        // CR 608.2b: the chain descent saw the declared subject pruned.
        Some(TargetDamageSourceBinding::Illegal) => None,
        Some(TargetDamageSourceBinding::Bound) => {
            DamageContext::from_source(state, bound_damage_source_id(state, ability)?)
        }
        // No binding means this clause's target subject is local to the node,
        // rather than inherited from an earlier effect. It is not subject to
        // the battlefield-creature precondition used for a source bound through
        // chain descent; this arm keeps the local-target lookup — first object
        // anywhere in the list, ability source as the last resort — unchanged.
        None => Some(
            ability
                .targets
                .iter()
                .find_map(|target| match target {
                    TargetRef::Object(id) => DamageContext::from_source(state, *id),
                    TargetRef::Player(_) => None,
                })
                .unwrap_or_else(|| DamageContext::fallback(ability.source_id, ability.controller)),
        ),
    }
}

fn bound_damage_source_id(state: &GameState, ability: &ResolvedAbility) -> Option<ObjectId> {
    // The descent prepended the subject, so targets[0] is the subject.
    let Some(TargetRef::Object(bound_id)) = ability.targets.first() else {
        return None;
    };

    let bound_id = *bound_id;

    // CR 400.7 + CR 608.2b: a pinned referent that became a new object is not
    // the object that was chosen, so it deals nothing.
    if !ability.target_pin_is_current(bound_id, state)
        || !ability.target_occurrence_is_current(0, state)
    {
        return None;
    }

    // A bound subject was chosen by a one-sided-fight parent, whose filter is a
    // creature filter by construction, so CR 701.14b's battlefield-and-still-a-
    // creature precondition applies to it specifically.
    if !damage_source_eligible(state, bound_id) {
        return None;
    }

    Some(bound_id)
}

/// CR 120.1 + CR 701.14b + CR 702.26b: whether an object named as the SUBJECT of
/// a "<creature> deals damage equal to its power" clause can actually deal it —
/// still on the battlefield, still a creature, still phased in. A phased-out
/// permanent is treated as though it does not exist. Same predicate as
/// `fight::fight_eligible`, asked on the one-sided form.
fn damage_source_eligible(state: &GameState, source_id: ObjectId) -> bool {
    state.objects.get(&source_id).is_some_and(|obj| {
        obj.zone == crate::types::zones::Zone::Battlefield
            && obj.card_types.core_types.contains(&CoreType::Creature)
            && obj.is_phased_in()
    })
}

/// CR 608.2b: Announce that a `DamageSource::Target` clause resolved without a
/// subject and therefore dealt nothing, so downstream observers see the no-op
/// resolution. Mirrors `fight::resolve`'s subject-less `EffectResolved`.
fn no_damage_source_resolved(ability: &ResolvedAbility, events: &mut Vec<GameEvent>) {
    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });
}

impl DamageContext {
    fn named_source(&self) -> NamedDamageSource {
        NamedDamageSource {
            snapshot: DamageContextSnapshot::from(self),
            name: self.source_name.clone(),
        }
    }

    pub(crate) fn from_named_source(source: NamedDamageSource) -> Self {
        Self {
            source_name: source.name,
            ..Self::from(source.snapshot)
        }
    }

    pub(crate) fn capped_child_source(&self) -> NamedDamageSource {
        let mut source = self.named_source();
        source.snapshot.excess_recipient = None;
        source.snapshot.lifelink_bonus = 0;
        source
    }

    /// Build context by reading keywords from the source object.
    /// Returns None if source doesn't exist in state.
    pub(crate) fn from_source(state: &GameState, source_id: ObjectId) -> Option<Self> {
        state.objects.get(&source_id).map(|obj| Self {
            source_id,
            source_incarnation: Some(obj.incarnation),
            controller: obj.controller,
            source_is_creature: obj.card_types.core_types.contains(&CoreType::Creature),
            // CR 613.1f + CR 702.2 + CR 702.15 + CR 702.80 + CR 702.90:
            // Off-battlefield keyword grants (e.g. Judith's "that spell gains
            // deathtouch and lifelink") live in transient continuous effects and
            // are visible via `object_has_effective_keyword_kind`, not printed
            // `obj.keywords`.
            has_deathtouch: keywords::object_has_effective_keyword_kind(
                state,
                source_id,
                KeywordKind::Deathtouch,
            ),
            has_lifelink: keywords::object_has_effective_keyword_kind(
                state,
                source_id,
                KeywordKind::Lifelink,
            ),
            has_wither: keywords::object_has_effective_keyword_kind(
                state,
                source_id,
                KeywordKind::Wither,
            ),
            has_infect: keywords::object_has_effective_keyword_kind(
                state,
                source_id,
                KeywordKind::Infect,
            ),
            // CR 702.164b: total toxic value = sum of N over ALL effective toxic
            // instances (printed + granted, on/off battlefield), matching the
            // sibling effective-keyword flags above rather than reading printed
            // `obj.keywords` directly.
            combat_damage_poison: keywords::effective_total_toxic_value(state, source_id),
            // CR 120.4a: attached later in `resolve()` from the effect's rider.
            excess_recipient: None,
            // CR 702.15b: set only on a redirect leg; from_source rebuilds the base
            // context, so the resume restores the bonus from the parked record.
            lifelink_bonus: 0,
            source_name: Some(obj.name.clone()),
            committed_recipient: None,
        })
    }

    /// Fallback context when source no longer exists (all keyword flags false).
    /// CR 702.15c: last known information should be used for lifelink, but if the
    /// source is truly gone with no LKI available, defaulting to false is safe.
    pub(crate) fn fallback(source_id: ObjectId, controller: PlayerId) -> Self {
        Self {
            source_id,
            source_incarnation: None,
            controller,
            source_is_creature: false,
            has_deathtouch: false,
            has_lifelink: false,
            has_wither: false,
            has_infect: false,
            combat_damage_poison: 0,
            // CR 120.4a: no excess redirect on the source-gone fallback path.
            excess_recipient: None,
            lifelink_bonus: 0,
            source_name: None,
            committed_recipient: None,
        }
    }
}

impl From<DamageContextSnapshot> for DamageContext {
    fn from(snapshot: DamageContextSnapshot) -> Self {
        Self {
            source_id: snapshot.source_id,
            source_incarnation: snapshot.source_incarnation,
            controller: snapshot.controller,
            source_is_creature: snapshot.source_is_creature,
            has_deathtouch: snapshot.has_deathtouch,
            has_lifelink: snapshot.has_lifelink,
            has_wither: snapshot.has_wither,
            has_infect: snapshot.has_infect,
            combat_damage_poison: snapshot.combat_damage_poison,
            // CR 120.4a: restore the excess-redirect rider on resume.
            excess_recipient: snapshot.excess_recipient,
            // CR 702.15b: restore the deferred lifelink bonus so a redirect leg
            // resumed from a snapshot still gains the combined total.
            lifelink_bonus: snapshot.lifelink_bonus,
            source_name: None,
            committed_recipient: None,
        }
    }
}

impl From<&DamageContext> for DamageContextSnapshot {
    fn from(ctx: &DamageContext) -> Self {
        Self {
            source_id: ctx.source_id,
            source_incarnation: ctx.source_incarnation,
            controller: ctx.controller,
            source_is_creature: ctx.source_is_creature,
            has_deathtouch: ctx.has_deathtouch,
            has_lifelink: ctx.has_lifelink,
            has_wither: ctx.has_wither,
            has_infect: ctx.has_infect,
            combat_damage_poison: ctx.combat_damage_poison,
            // CR 120.4a: preserve the excess-redirect rider into the snapshot.
            excess_recipient: ctx.excess_recipient,
            // CR 702.15b: preserve the deferred lifelink bonus into the snapshot.
            lifelink_bonus: ctx.lifelink_bonus,
        }
    }
}

/// Outcome of applying damage through the replacement pipeline.
pub(crate) enum DamageResult {
    /// Damage applied (possibly modified/prevented). Contains post-replacement amount dealt.
    Applied(u32),
    /// A replacement effect requires a player choice before damage resolves.
    NeedsChoice,
}

/// CR 120.3 + CR 120.4b: Apply damage from a single source to a single target through
/// the full replacement/prevention pipeline.
///
/// Handles: protection (CR 702.16b), replacement effects (CR 120.4b), damage marking
/// (CR 120.3e), planeswalker loyalty (CR 120.3c / CR 306.8), wither (CR 702.80),
/// infect (CR 702.90), toxic (CR 702.164c), deathtouch (CR 702.2b),
/// lifelink (CR 702.15b), and
/// DamageDealt event emission.
///
/// Event ordering: DamageDealt is emitted before lifelink LifeChanged.
/// EffectResolved is NOT emitted — that remains the caller's responsibility.
///
/// Returns `DamageResult::Applied(actual_amount)` or `DamageResult::NeedsChoice`.
/// CR 120.2 + CR 120.8 + CR 702.16: Pre-replacement damage gate. Applies the
/// "would deal 0", source-side `CantDealDamage`, target-side `CantBeDealtDamage`,
/// object protection, and player protection-from-everything checks that run
/// *before* the CR 614/615 replacement pipeline.
///
/// Classifies the damage without emitting: `Proposed` proceeds into the
/// replacement pipeline (protections included — the pipeline publishes one
/// virtual candidate per applicable quality and lets materiality choose or
/// auto-apply, Matt R14-MED), and `Gated` drops fully gated damage silently.
/// Shared by the single-source `apply_damage_to_target` path and the
/// combat-damage batch path so both run identical pre-pipeline gating.
///
/// `Proposed` carries the event inline: every caller destructures the outcome
/// immediately and feeds the event to the replacement pipeline, so boxing it
/// would add an allocation per damage event without saving retained state.
#[allow(clippy::large_enum_variant)]
pub(crate) enum DamageGateOutcome {
    Proposed(ProposedEvent),
    Gated,
}

pub(crate) fn pre_replacement_damage_gate(
    state: &GameState,
    ctx: &DamageContext,
    target: &TargetRef,
    amount: u32,
    is_combat: bool,
) -> DamageGateOutcome {
    // CR 104.1: "A game ends immediately when a player wins": once an earlier recipient of the
    // same instruction ended the game (Flame Rift's 4 to its caster under Nefarious Lich, "If
    // you can't, you lose the game"), no later damage event exists to replace or deal.
    if state.game_end.is_some() {
        return DamageGateOutcome::Gated;
    }
    // CR 120.8: If a source would deal 0 damage, it does not deal damage at all.
    if amount == 0 {
        return DamageGateOutcome::Gated;
    }

    // CR 120.2: Source-side "can't deal damage" prohibition. The source deals
    // zero damage of any kind, regardless of target.
    if ctx.source_incarnation.is_none_or(|incarnation| {
        state
            .objects
            .get(&ctx.source_id)
            .is_some_and(|source| source.incarnation == incarnation)
    }) && crate::game::static_abilities::object_has_static_other(
        state,
        ctx.source_id,
        "CantDealDamage",
    ) {
        return DamageGateOutcome::Gated;
    }

    // CR 120.1: Target-side "can't be dealt damage" prohibition (objects only;
    // `CantBeDealtDamage` in the static registry is object-scoped).
    if let TargetRef::Object(target_obj_id) = target {
        if crate::game::static_abilities::object_has_static_other(
            state,
            *target_obj_id,
            "CantBeDealtDamage",
        ) {
            return DamageGateOutcome::Gated;
        }
    }

    // CR 616.1 (Matt R10-F1, R11-F1, R14-MED): applicable protections —
    // one quality or many — route through the replacement-candidate/choice
    // authority in combat exactly as out of it; the gate never claims a
    // protection directly. A lone quality used to return `Protected` here,
    // which silently defeated a competing amount-changer (Furnace of Rath
    // never got its CR 616.1 order against a single protection). Now the
    // event always proposes and the pipeline publishes one virtual
    // candidate per applicable quality: a lone quality with no competitors
    // auto-applies through the same prevention emission, while a crowded
    // field parks an ordering choice. A CR 616.1 ordering choice is not a
    // priority window, so CR 510.2 simultaneity is not violated by pausing
    // the batch: the combat driver parks its remaining events, prompts the
    // affected player, and resumes through the same choice authority as
    // the noncombat path.

    DamageGateOutcome::Proposed(ProposedEvent::Damage {
        source_id: ctx.source_id,
        target: target.clone(),
        amount,
        is_combat,
        source_name: ctx.source_name.clone(),
        source_incarnation: ctx.source_incarnation,
        applied: HashSet::new(),
    })
}

/// CR 702.16e + CR 615.13 (Matt F4, keyed by ability in R8-F1): publish
/// one protection prevention the gate classified. Inside a simultaneous
/// batch (live tally) it joins the batch aggregate under the protection key
/// for the matched quality, so one application per (quality, recipient)
/// publishes at the boundary; sequential damage (no live tally) keeps its
/// immediate per-event emission so "when damage is prevented" triggers still
/// observe the event.
pub(crate) fn emit_or_accumulate_protection_prevention(
    state: &mut GameState,
    source_id: ObjectId,
    target: &TargetRef,
    amount: u32,
    is_combat: bool,
    quality: MatchedProtectionQuality,
    events: &mut Vec<GameEvent>,
) {
    if state.combat_prevention_tally.is_some() {
        super::super::replacement::accumulate_batch_prevention(
            state,
            crate::types::proposed_event::AppliedReplacementKey::Protection { quality },
            source_id,
            target,
            amount,
            0,
            is_combat,
        );
    } else {
        events.push(GameEvent::DamagePrevented {
            damage_batch_id: DisplayOnly::new(state.current_damage_batch_id()),
            source_id,
            target: target.clone(),
            amount,
            hits: PreventedHit::alone(source_id, amount, 0, is_combat),
            is_combat: DisplayOnly::new(Some(is_combat)),
        });
    }
}

/// CR 120.4b + CR 614.6: a gated or replaceable event does not guarantee
/// delivery of the proposed amount to this recipient.
pub(crate) fn damage_is_not_fixed(
    replacements: &replacement::PreparedDamageReplacements<'_>,
    context: &DamageContext,
    target: &TargetRef,
    amount: u32,
    is_combat: bool,
) -> bool {
    if amount == 0 {
        return false;
    }

    let DamageGateOutcome::Proposed(proposed) =
        pre_replacement_damage_gate(replacements.board(), context, target, amount, is_combat)
    else {
        return true;
    };

    replacements.damage_has_replacement(&proposed)
}

fn event_has_replacement(state: &GameState, proposed: &ProposedEvent) -> bool {
    !replacement::find_applicable_replacements(state, proposed, replacement::replacement_registry())
        .is_empty()
}

/// CR 120.4b + CR 614.6 + CR 616.1: run a noncombat hit through the
/// resolver's replacements without consuming shields or answering choices.
/// Return the final recipient and amount, or no forecast for a choice or
/// a substitute event whose results cannot be valued as damage.
fn forecast_damage_delivery(
    replacements: &mut replacement::PreparedDamageReplacements<'_>,
    probes_left: &mut usize,
    source: &DamageContext,
    target: &TargetRef,
    amount: u32,
) -> Option<(TargetRef, u32)> {
    let state = replacements.board();
    let DamageGateOutcome::Proposed(proposed) =
        pre_replacement_damage_gate(state, source, target, amount, false)
    else {
        return Some((target.clone(), 0));
    };
    if !replacements.damage_has_replacement(&proposed) {
        return Some((target.clone(), amount));
    }
    // try_forecast admits an uncached hit only with a probe in reserve.
    *probes_left -= 1;
    let mut events = Vec::new();
    match replacements.probe(proposed, &mut events) {
        ReplacementResult::Execute(ProposedEvent::Damage { target, amount, .. }) => {
            Some((target, amount))
        }
        // CR 615.6: prevention leaves no damage. Cross-event substitutions
        // also stop the pipeline, but do not emit a prevention event.
        ReplacementResult::Prevented
            if events
                .iter()
                .any(|event| matches!(event, GameEvent::DamagePrevented { .. })) =>
        {
            Some((target.clone(), 0))
        }
        ReplacementResult::Execute(_)
        | ReplacementResult::Prevented
        | ReplacementResult::NeedsChoice(_) => None,
    }
}

pub(crate) fn apply_damage_to_target(
    state: &mut GameState,
    ctx: &DamageContext,
    target: TargetRef,
    amount: u32,
    is_combat: bool,
    events: &mut Vec<GameEvent>,
) -> Result<DamageResult, EffectError> {
    let mut naming = DamageAttribution::Unnamed.for_recipients(state, 1);
    apply_damage_to_target_naming(state, ctx, target, amount, is_combat, &mut naming, events)
}

fn apply_damage_to_target_naming(
    state: &mut GameState,
    ctx: &DamageContext,
    target: TargetRef,
    amount: u32,
    is_combat: bool,
    attribution: &mut FanoutAttribution,
    events: &mut Vec<GameEvent>,
) -> Result<DamageResult, EffectError> {
    let proposed = match pre_replacement_damage_gate(state, ctx, &target, amount, is_combat) {
        DamageGateOutcome::Proposed(proposed) => proposed,
        DamageGateOutcome::Gated => return Ok(DamageResult::Applied(0)),
    };

    match replacement::replace_event(state, proposed, events) {
        ReplacementResult::Execute(event) => {
            let excess_to_player = ctx.excess_recipient.is_some()
                && matches!(
                    &event,
                    ProposedEvent::Damage {
                        target: TargetRef::Object(_),
                        ..
                    }
                );
            if excess_to_player {
                // The creature leg has no player-target dealer; hand the fresh
                // attribution to the whole redirect's player leg instead.
                let _ = attribution.dealer(state, &event, ctx);
                Ok(apply_damage_after_replacement_with_redirect(
                    state,
                    ctx,
                    &event,
                    is_combat,
                    None,
                    Some(attribution),
                    events,
                ))
            } else {
                let dealer = attribution.dealer(state, &event, ctx);
                Ok(apply_damage_after_replacement_with_dealer(
                    state, ctx, &event, is_combat, dealer, events,
                ))
            }
        }
        ReplacementResult::Prevented => {
            // CR 615.5: A prevention effect's additional effect (e.g.
            // Phyrexian Hydra's "Put a -1/-1 counter on ~ for each 1 damage
            // prevented this way") is stashed as `post_replacement_continuation`
            // by the prevention applier. Resolve it inline here so the follow-up
            // takes place "immediately afterward" as the rule requires. The
            // applier already stamped `state.last_effect_count` with the
            // prevented amount so `EventContextAmount` resolves correctly.
            //
            // CR 510.2 + CR 615.13: Combat damage is exempt from this inline
            // path — combat damage resolves as a simultaneous batch, and its
            // prevention riders fire once post-batch in `combat_damage.rs`
            // against the aggregate prevented amount. Firing inline here would
            // re-fire the rider once per attacker against a fragmented count.
            if !is_combat && state.has_post_replacement_drain() {
                // CR 615.5 + CR 609.7: leave `post_replacement_event_source`
                // populated for the call so `TargetFilter::PostReplacementSourceController`
                // can resolve against the prevented event's damage source. Clear
                // after the call to prevent leakage into unrelated later
                // replacements.
                crate::game::replacement::drain_damage_rider(state, events);
            }
            Ok(DamageResult::Applied(0))
        }
        ReplacementResult::NeedsChoice(player) => {
            park_damage_context(state, ctx);
            // Only set waiting_for for non-combat damage; combat damage cannot pause mid-resolution.
            if !is_combat {
                state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
            }
            Ok(DamageResult::NeedsChoice)
        }
    }
}

/// CR 120.4a + CR 702.15b + CR 400.7: Stash the paused source's `DamageContext`
/// riders on the `ProposedEvent::Damage` record the replacement pipeline just
/// parked. The resume (`handle_replacement_choice`) rebuilds the ctx from the
/// source and cannot re-derive the excess-redirect rider, the deferred lifelink
/// bonus, or the incarnation that dealt the damage (the rebuild would read the
/// live, possibly new, object). Every non-combat damage park calls this before
/// surfacing the prompt, so the capture lives in one place.
fn park_damage_context(state: &mut GameState, ctx: &DamageContext) {
    if let Some(pending) = state
        .pending_replacement
        .as_mut()
        .filter(|pending| matches!(pending.proposed, ProposedEvent::Damage { .. }))
    {
        pending.excess_recipient = ctx.excess_recipient;
        pending.lifelink_bonus = ctx.lifelink_bonus;
        pending.source_incarnation = ctx.source_incarnation;
        pending.damage_delivery_owner = current_damage_delivery_owner();
    }
}

/// CR 120.10: Compute excess damage beyond lethal/loyalty/defense for one
/// damage leg. If a permanent has multiple card types among creature,
/// planeswalker, and battle, its excess damage is the greatest calculated
/// amount among those types.
///
/// Called before any result of this damage is applied, so every axis reads the
/// permanent before the damage (CR 120.4a / CR 120.10).
fn damage_excess_beyond_lethal(
    state: &GameState,
    target: &TargetRef,
    actual_amount: u32,
    context: &DamageContext,
) -> u32 {
    damage_excess_with_siblings(
        state,
        target,
        actual_amount,
        context,
        DamageSiblingTotals::default(),
    )
}

#[derive(Clone, Copy, Default)]
struct DamageSiblingTotals {
    /// Damage already counted toward this recipient's lethal threshold.
    amount: u32,
    /// Deathtouch damage in the same event sets the creature threshold.
    deathtouch_amount: u32,
}

fn damage_excess_with_siblings(
    state: &GameState,
    target: &TargetRef,
    actual_amount: u32,
    context: &DamageContext,
    siblings: DamageSiblingTotals,
) -> u32 {
    match target {
        TargetRef::Object(obj_id) => {
            state
                .objects
                .get(obj_id)
                .map(|obj| {
                    let mut excess = 0;

                    if obj.card_types.core_types.contains(&CoreType::Creature)
                        && obj.toughness(Reader::Rule).is_some()
                    {
                        // CR 120.4a: lethal counts damage already marked, and is 1 from a deathtouch source.
                        let lethal = crate::game::combat_damage::lethal_damage_needed(
                            state,
                            *obj_id,
                            context.has_deathtouch || siblings.deathtouch_amount > 0,
                        );
                        let remaining = lethal.saturating_sub(siblings.amount);
                        excess = excess.max(actual_amount.saturating_sub(remaining));
                    }

                    if obj.card_types.core_types.contains(&CoreType::Planeswalker) {
                        // CR 120.10: Excess for a planeswalker = damage beyond the
                        // loyalty it had before the damage was dealt.
                        excess = excess.max(
                            actual_amount.saturating_sub(
                                obj.loyalty(Reader::Rule)
                                    .unwrap_or(0)
                                    .saturating_sub(siblings.amount),
                            ),
                        );
                    }

                    if obj.card_types.core_types.contains(&CoreType::Battle) {
                        // CR 120.10: Excess for a battle = damage beyond the defense it
                        // had before the damage was dealt.
                        excess = excess.max(
                            actual_amount.saturating_sub(
                                obj.defense(Reader::Rule)
                                    .unwrap_or(0)
                                    .saturating_sub(siblings.amount),
                            ),
                        );
                    }

                    excess
                })
                .unwrap_or(0)
        }
        TargetRef::Player(_) => 0,
    }
}

/// CR 120.4a: only a creature with the instruction's explicit excess rider
/// divides its damage. The primary's reported excess excludes that division.
fn partition_intrinsic_excess(
    context: &DamageContext,
    recipient: Option<&crate::game::game_object::GameObject>,
    amount: u32,
    excess: u32,
) -> (u32, u32, u32) {
    let redirected = if recipient
        .is_some_and(|object| object.card_types.core_types.contains(&CoreType::Creature))
        && matches!(
            context.excess_recipient,
            Some(ExcessRecipient::TargetController {
                source_keyword: None
            })
        ) {
        excess
    } else {
        0
    };
    (
        amount.saturating_sub(redirected),
        redirected,
        excess.saturating_sub(redirected),
    )
}

/// Caller is responsible for emitting `EffectResolved`. This helper only emits
/// `DamageDealt` (and downstream `LifeChanged` via the life helpers).
pub(crate) fn apply_damage_after_replacement(
    state: &mut GameState,
    ctx: &DamageContext,
    event: ProposedEvent,
    is_combat: bool,
    events: &mut Vec<GameEvent>,
) -> DamageResult {
    apply_damage_after_replacement_with_dealer(state, ctx, &event, is_combat, None, events)
}

/// CR 120.4c: process the results without re-running damage replacements.
/// The caller may opt in to naming a source only on an uninterrupted delivery.
pub(in crate::game) fn apply_damage_after_replacement_with_dealer(
    state: &mut GameState,
    ctx: &DamageContext,
    event: &ProposedEvent,
    is_combat: bool,
    dealer: Option<DamageNoteDealer<'_>>,
    events: &mut Vec<GameEvent>,
) -> DamageResult {
    apply_damage_after_replacement_with_redirect(state, ctx, event, is_combat, dealer, None, events)
}

/// [`apply_damage_after_replacement_with_dealer`], plus the fresh attribution
/// an unscheduled whole excess redirect hands to its player leg.
fn apply_damage_after_replacement_with_redirect(
    state: &mut GameState,
    ctx: &DamageContext,
    event: &ProposedEvent,
    is_combat: bool,
    dealer: Option<DamageNoteDealer<'_>>,
    redirect_attribution: Option<&mut FanoutAttribution>,
    events: &mut Vec<GameEvent>,
) -> DamageResult {
    let ProposedEvent::Damage {
        target: t, amount, ..
    } = event
    else {
        debug_assert!(
            false,
            "apply_damage_after_replacement called with non-Damage ProposedEvent"
        );
        return DamageResult::Applied(0);
    };
    let actual_amount = *amount;

    let counter_result = damage_results_in_counters(state, ctx, t);
    let recipient = match t {
        TargetRef::Object(object) => state.objects.get(object),
        TargetRef::Player(_) => None,
    };
    let is_creature =
        recipient.is_some_and(|object| object.card_types.core_types.contains(&CoreType::Creature));
    let is_planeswalker = recipient.is_some_and(|object| {
        object
            .card_types
            .core_types
            .contains(&CoreType::Planeswalker)
    });
    let is_battle =
        recipient.is_some_and(|object| object.card_types.core_types.contains(&CoreType::Battle));

    // CR 120.4a + CR 120.10: use the simultaneous batch's allocation when
    // present. An independent hit computes its excess before its own results.
    let excess = ctx
        .committed_recipient
        .map(|recipient| recipient.excess)
        .unwrap_or_else(|| damage_excess_beyond_lethal(state, t, actual_amount, ctx));

    // CR 120.4a: an excess-redirect rider modifies the damage event so that only
    // the lethal portion is dealt to the permanent and the excess is dealt to its
    // controller *instead* (redirected below), NOT on top. Without this, a 4-damage
    // hit on a 2-toughness creature would mark 4 on the creature AND deal 2 to the
    // controller (6 total); the rules-correct outcome is 2 marked + 2 redirected
    // (4 total). Reduce the primary hit to the lethal portion for the creature's
    // marked damage, DamageDealt event, and damage record; lifelink and the return
    // value keep `actual_amount` because the total damage dealt is unchanged.
    // CR 120.4a "that creature's controller": the rider only redirects when the
    // damaged permanent is a creature (real class cards all read "target creature").
    let (primary_amount, redirect_excess, primary_excess) =
        partition_intrinsic_excess(ctx, recipient, actual_amount, excess);

    match t {
        TargetRef::Object(obj_id) => {
            if is_planeswalker {
                // CR 120.3c + CR 306.8: Damage to a planeswalker removes that
                // many loyalty counters. Routed through the single-authority
                // resolver so replacement effects apply and obj.loyalty stays
                // in sync with counters[Loyalty] (CR 306.5b).
                super::counters::remove_counter_with_replacement(
                    state,
                    *obj_id,
                    CounterType::Loyalty,
                    actual_amount,
                    events,
                );
            }

            if is_battle {
                // CR 120.3h + CR 310.6: Damage to a battle removes that many
                // defense counters. Routed through the single-authority resolver
                // so obj.defense stays in sync with counters[Defense] (CR 310.4c).
                super::counters::remove_counter_with_replacement(
                    state,
                    *obj_id,
                    CounterType::Defense,
                    actual_amount,
                    events,
                );
            }

            if counter_result {
                // CR 120.3d + CR 702.80a / CR 702.90c: Wither and infect
                // damage causes the source's controller to PUT -1/-1 counters
                // on the creature — a put-counters event, so it routes
                // through `add_counter_with_replacement` like every other
                // placement: AddCounter replacements (Solemnity-class
                // preventions, Constrictor-class modifiers) apply, a
                // `CounterAdded` event is emitted for triggers, and layers
                // are marked by the authority. A parked replacement choice
                // propagates as `NeedsChoice`, as in the infect-to-player
                // arm below — but unlike that arm, the current leg's
                // remainder rides `pending_damage_post_counter` so the resume
                // still owes the deathtouch flag, the CR 120.1 record, and
                // lifelink exactly once.
                if !counters::add_counter_with_replacement(
                    state,
                    ctx.controller,
                    *obj_id,
                    CounterType::Minus1Minus1,
                    primary_amount,
                    // CR 614.16: combat wither/infect is a turn-based-action
                    // placement (`Other`); non-combat is a resolving effect.
                    if is_combat {
                        CounterCause::Other
                    } else {
                        CounterCause::ResolvingEffect
                    },
                    events,
                ) {
                    // CR 120.3d + CR 616.1: stash the post-counter remainder
                    // (the target, amount, context snapshot, and the excess
                    // computed above) so the resume runs it exactly once.
                    // Combat-flagged for the batch remnant, which the combat
                    // resume consumes; the shared funnel drain skips combat
                    // stashes.
                    state.pending_damage_post_counter = Some(Box::new(PendingDamagePostCounter {
                        damage_batch_id: DisplayOnly::new(state.current_damage_batch_id()),
                        damage_delivery_owner: (!is_combat)
                            .then(current_damage_delivery_owner)
                            .flatten(),
                        ctx: DamageContextSnapshot::from(ctx),
                        target: (*t).clone(),
                        committed_recipient: ctx.committed_recipient,
                        actual_amount,
                        excess,
                        is_combat,
                    }));
                    return DamageResult::NeedsChoice;
                }
                // Inline success runs core + lifelink (the F1 split: the
                // combat remnant resume runs the core ONLY, since the paused
                // leg's lifelink share was already folded at park time).
                match wither_infect_post_counter_core(
                    state,
                    ctx,
                    t,
                    actual_amount,
                    excess,
                    is_combat,
                    events,
                ) {
                    PostCounterFlow::Paused => return DamageResult::NeedsChoice,
                    PostCounterFlow::Continue {
                        primary_amount,
                        redirected,
                    } => {
                        if !redirected {
                            let lifelink_amount = primary_amount + ctx.lifelink_bonus;
                            if gain_lifelink_for_damage_leg(
                                state,
                                ctx.has_lifelink,
                                lifelink_amount,
                                ctx.controller,
                                ctx.source_id,
                                events,
                            ) {
                                // CR 616.1: two or more co-applicable life-gain
                                // replacements — the gaining player must choose
                                // which applies first. All damage has already
                                // been dealt; only this final lifelink gain is
                                // deferred.
                                return DamageResult::NeedsChoice;
                            }
                        }
                        return DamageResult::Applied(actual_amount);
                    }
                }
            } else if is_creature {
                if let Some(marked) = state
                    .objects
                    .get(obj_id)
                    .map(|obj| obj.damage_marked(Reader::Bookkeeping))
                {
                    // CR 120.3e: damage dealt to a creature is marked on it. The
                    // engine saturates the marked total at u32::MAX instead of
                    // overflowing.
                    crate::game::object_state::resolve_and_apply_marked_damage(
                        state,
                        *obj_id,
                        marked.saturating_add(primary_amount),
                    )
                    .expect("a present creature accepts its marked damage");
                    // CR 702.2b + CR 120.8: only nonzero damage from a deathtouch source is recorded for CR 704.5h.
                    if ctx.has_deathtouch && actual_amount > 0 {
                        crate::game::object_state::resolve_and_apply_object_edit(
                            state,
                            *obj_id,
                            ResolvedObjectStatus::DealtDeathtouchDamage,
                            true,
                        )
                        .expect("a present creature accepts the deathtouch flag");
                    }
                }
            }
        }
        TargetRef::Player(player_id) => {
            // Player-phasing exclusion: a phased-out player can't be affected
            // by damage (mirrors CR 702.26b for permanents). The damage is
            // simply not applied — no life loss, no poison counters, no
            // DamageDealt event for this routing pass.
            if state
                .players
                .iter()
                .find(|p| p.id == *player_id)
                .is_some_and(|p| p.is_phased_out())
            {
                return DamageResult::Applied(0);
            }
            if counter_result {
                // CR 120.3b + CR 614.17: Infect deals damage to players as poison
                // counters. Route through the player-counter replacement pipeline
                // so "players can't get poison counters" / poison-doublers apply;
                // the actor is the source's controller.
                if player_counter::add_player_counter_with_replacement(
                    state,
                    ctx.controller,
                    *player_id,
                    PlayerCounterKind::Poison,
                    actual_amount,
                    // CR 614.16: combat infect is a turn-based-action
                    // placement (`Other`); non-combat is a resolving effect.
                    if is_combat {
                        CounterCause::Other
                    } else {
                        CounterCause::ResolvingEffect
                    },
                    events,
                ) == player_counter::PlayerCounterAdditionOutcome::NeedsChoice
                {
                    record_player_damage_at_counter_pause(
                        state,
                        ctx,
                        *player_id,
                        actual_amount,
                        is_combat,
                        events,
                    );
                    // CR 120.3f and CR 120.3g (702.164c): lifelink and toxic
                    // each happen in addition to the damage's other results;
                    // CR 120.3a/b give the life loss or poison result; CR
                    // 120.4c: the dealt damage is processed into its results,
                    // as modified by replacement effects that interact with
                    // them. The order below (loss or infect, toxic, record,
                    // lifelink) is the engine's existing synchronous order,
                    // preserved across the pause. The fact is recorded above
                    // (CR 120.4b), so only toxic (combat) or lifelink
                    // (non-combat) can still be owed; park them with the
                    // occurrence when any is (CR 616.1: the answer settles the
                    // poison result first). Nothing owed parks nothing.
                    let toxic_poison = owed_toxic_poison(ctx, actual_amount, is_combat);
                    let lifelink_owed = ctx.has_lifelink && actual_amount + ctx.lifelink_bonus > 0;
                    if toxic_poison > 0 || lifelink_owed {
                        park_player_damage_results(
                            state,
                            ctx,
                            *player_id,
                            actual_amount,
                            is_combat,
                            crate::types::game_state::DamagePostLossStage::LifelinkGain,
                            toxic_poison,
                        );
                    }
                    return DamageResult::NeedsChoice;
                }
            } else {
                // CR 120.3a: Damage to a player causes life loss.
                if super::life::apply_attributed_damage_life_loss(
                    state,
                    *player_id,
                    ctx.source_id,
                    dealer,
                    actual_amount,
                    events,
                )
                .is_err()
                {
                    // CR 616.1: the loss paused — co-applicable life-loss
                    // replacements, or the Horde damage→mill redirect parking a
                    // mill/batch choice. The damage event, the record, any toxic
                    // (combat) and any lifelink for this target are deferred
                    // until the resume. Both combat and non-combat legs park
                    // their owed results (combat-flagged for the batch remnant,
                    // which the combat resume consumes; the shared drain skips
                    // combat stashes). An infect counter pause parks only when
                    // a result is still owed behind it; a toxic counter pause
                    // never parks (the combat Phase C runner relies on a fresh
                    // stash meaning "results parked", folding the same amount).
                    park_player_damage_results(
                        state,
                        ctx,
                        *player_id,
                        actual_amount,
                        is_combat,
                        crate::types::game_state::DamagePostLossStage::EmitAndRecord,
                        owed_toxic_poison(ctx, actual_amount, is_combat),
                    );
                    return DamageResult::NeedsChoice;
                }
            }
            let toxic_poison = owed_toxic_poison(ctx, actual_amount, is_combat);
            if toxic_poison > 0
                && give_toxic_poison(state, ctx.controller, *player_id, toxic_poison, events)
                    == player_counter::PlayerCounterAdditionOutcome::NeedsChoice
            {
                // The loss or infect result above already ran
                // synchronously; only the toxic poison result is parked
                // (owned by the pending replacement), so the fact is
                // recorded once here. Nothing else is owed: toxic is
                // combat-only and a combat leg owes no lifelink here, so
                // nothing is stashed behind this pause.
                record_player_damage_at_counter_pause(
                    state,
                    ctx,
                    *player_id,
                    actual_amount,
                    is_combat,
                    events,
                );
                return DamageResult::NeedsChoice;
            }
        }
    }

    // CR 120.4a + CR 120.8: the permanent leg is the post-redirect `primary_amount`;
    // a redirect that took the whole hit dealt the permanent nothing, so it raises no
    // event and leaves no record.
    emit_damage_dealt_at_recipient(
        state,
        ctx.source_id,
        ctx.source_incarnation,
        ctx.controller,
        t,
        primary_amount,
        primary_excess,
        if is_combat {
            DamageKindFilter::CombatOnly
        } else {
            DamageKindFilter::NoncombatOnly
        },
        ctx.committed_recipient,
        events,
    );

    // CR 120.4a treats the redirect as ONE modified damage event. The excess is
    // dealt to the controller by a redirect leg that carries `lifelink_bonus` (this
    // creature's lethal `primary_amount`) plus the source's real lifelink, so THAT
    // leg gains the COMBINED lifelink (its own dealt + the bonus) when it resolves —
    // inline OR after its own replacement pause+resume (the bonus is threaded through
    // the snapshot / PendingReplacement). `redirected` records that the excess and
    // this leg's lifelink were handed off, so the creature leg gains nothing here.
    let mut redirected = false;
    if let (
        Some(ExcessRecipient::TargetController {
            source_keyword: None,
        }),
        TargetRef::Object(obj_id),
    ) = (ctx.excess_recipient, t)
    {
        if redirect_excess > 0 {
            if let Some(controller) = state.objects.get(obj_id).map(|o| o.controller) {
                // CR 120.7: same source object as the primary damage (source_id /
                // controller / keywords reused). `excess_recipient: None` is a
                // re-entrancy guard; `lifelink_bonus: primary_amount` hands this
                // creature leg's lethal to the redirect leg so the combined lifelink
                // is gained even if the redirected damage itself pauses on a
                // replacement choice.
                let redirect_ctx = DamageContext {
                    excess_recipient: None,
                    lifelink_bonus: primary_amount,
                    ..ctx.clone()
                };
                redirected = true;
                // Route through the same non-combat single-target pipeline the
                // primary player-damage path uses (gate + CR 614/615 replacement).
                // A pause here propagates NeedsChoice; the redirect leg carries
                // `lifelink_bonus`, so the combined lifelink is still gained on resume.
                // Only a whole redirect keeps the fresh naming attribution: a true
                // split stays unnamed and conservative.
                let naming = if primary_amount == 0 {
                    redirect_attribution
                } else {
                    None
                };
                match deliver_legacy_excess(
                    state,
                    redirect_ctx,
                    controller,
                    redirect_excess,
                    naming,
                    events,
                ) {
                    Ok(ExcessLifelinkHandoff::Delivered) => {}
                    Ok(ExcessLifelinkHandoff::Paused) => return DamageResult::NeedsChoice,
                    Ok(ExcessLifelinkHandoff::NoDamage) | Err(_) => redirected = false,
                }
            }
        }
    }

    // CR 702.15b / CR 120.3f: Lifelink — the source's controller gains life for the
    // damage THIS leg actually dealt (`primary_amount`, the lethal portion after any
    // rider reduction) plus any `lifelink_bonus` deferred from an earlier leg of the
    // same CR 120.4a-modified event. Skipped when the excess and this leg's lifelink
    // were handed to the redirect leg (which gains the combined total instead). For a
    // redirect leg this fires with `primary_amount` = the excess it dealt and
    // `lifelink_bonus` = the creature's lethal, so it gains the combined total —
    // inline or on resume; a prevented redirect leg deals 0 and gains only the
    // deferred lethal bonus. Without the rider `lifelink_bonus == 0`, the ordinary
    // gain.
    if !redirected {
        let lifelink_amount = primary_amount + ctx.lifelink_bonus;
        if gain_lifelink_for_damage_leg(
            state,
            ctx.has_lifelink,
            lifelink_amount,
            ctx.controller,
            ctx.source_id,
            events,
        ) {
            // CR 616.1: two or more co-applicable life-gain replacements — the gaining
            // player must choose which applies first. All damage has
            // already been dealt; only this final lifelink gain is deferred.
            return DamageResult::NeedsChoice;
        }
    }

    DamageResult::Applied(actual_amount)
}

/// CR 120.4b + CR 120.4c: a player leg whose poison-counter result (infect,
/// CR 120.3b; toxic, CR 120.3g) paused on a CR 616.1 replacement ordering
/// choice has already been DEALT — only its result is still being processed.
/// Record the damage fact now, through the single damage-history authority,
/// using the context captured at damage time (CR 400.7), so the choice cannot
/// un-deal it. Nothing on the counter-answer resume path records damage, so the
/// fact is written exactly once. Players have no excess (CR 120.10 is
/// permanent-only), so dealt = recorded = `actual_amount`, excess 0.
fn record_player_damage_at_counter_pause(
    state: &mut GameState,
    ctx: &DamageContext,
    target: PlayerId,
    actual_amount: u32,
    is_combat: bool,
    events: &mut Vec<GameEvent>,
) {
    emit_damage_dealt_and_record(
        state,
        ctx.source_id,
        ctx.source_incarnation,
        ctx.controller,
        &TargetRef::Player(target),
        actual_amount,
        0,
        is_combat,
        events,
    );
}

/// CR 120.3g + CR 702.164c: the toxic poison count a player-damage leg owes —
/// the source's snapshotted toxic total when a creature dealt nonzero combat
/// damage, else 0. The single predicate shared by the synchronous toxic step
/// and the park sites, so a parked leg owes exactly what the unpaused leg
/// would give.
pub(crate) fn owed_toxic_poison(ctx: &DamageContext, actual_amount: u32, is_combat: bool) -> u32 {
    if is_combat && actual_amount > 0 && ctx.source_is_creature {
        ctx.combat_damage_poison
    } else {
        0
    }
}

/// CR 609.4 + CR 120.3b + CR 120.3d: predict whether damage to this recipient
/// produces poison or -1/-1 counters. A projected object supplies hypothetical
/// characteristics when it is the source or recipient, as for an animated land.
pub fn damage_would_result_in_counters(
    state: &GameState,
    source: ObjectId,
    target: &TargetRef,
    projected_object: Option<&crate::game::game_object::GameObject>,
) -> bool {
    damage_would_result_in_counters_with_statics(state, source, target, projected_object, None)
}

fn damage_would_result_in_counters_with_statics(
    state: &GameState,
    source: ObjectId,
    target: &TargetRef,
    projected_object: Option<&crate::game::game_object::GameObject>,
    statics: Option<&[replacement::DamageStatic<'_>]>,
) -> bool {
    let projected_source = projected_object.filter(|object| object.id == source);
    classify_damage_result(state, target, projected_object, statics, |keyword| {
        let kind = match keyword {
            DamageResultKeyword::Infect => KeywordKind::Infect,
            DamageResultKeyword::Wither => KeywordKind::Wither,
        };
        projected_source.map_or_else(
            || keywords::object_has_effective_keyword_kind(state, source, kind),
            |object| keywords::has_keyword_kind(object, kind),
        )
    })
}

/// CR 120.3d: classify pending damage. An unknown dealer supplies no source
/// keywords, but statics can still change the result for the recipient.
pub fn stack_damage_would_result_in_counters(
    state: &GameState,
    source: Option<DamageContextSnapshot>,
    target: &TargetRef,
) -> bool {
    stack_damage_with_statics(state, source, target, None)
}

fn stack_damage_with_statics(
    state: &GameState,
    source: Option<DamageContextSnapshot>,
    target: &TargetRef,
    statics: Option<&[replacement::DamageStatic<'_>]>,
) -> bool {
    source.map_or_else(
        || classify_damage_result(state, target, None, statics, |_| false),
        |snapshot| {
            damage_results_in_counters_with_statics(state, &snapshot.into(), target, statics)
        },
    )
}

pub(crate) fn damage_results_in_counters(
    state: &GameState,
    ctx: &DamageContext,
    target: &TargetRef,
) -> bool {
    damage_results_in_counters_with_statics(state, ctx, target, None)
}

fn damage_results_in_counters_with_statics(
    state: &GameState,
    ctx: &DamageContext,
    target: &TargetRef,
    statics: Option<&[replacement::DamageStatic<'_>]>,
) -> bool {
    classify_damage_result(state, target, None, statics, |kind| {
        ctx.has_damage_result_keyword(kind)
    })
}

impl DamageContext {
    fn has_damage_result_keyword(&self, kind: DamageResultKeyword) -> bool {
        match kind {
            DamageResultKeyword::Infect => self.has_infect,
            DamageResultKeyword::Wither => self.has_wither,
        }
    }

    /// CR 702.90b: infect on the source guarantees poison instead of life loss.
    /// Conditional statics still have to be evaluated at delivery.
    pub(crate) fn guarantees_player_poison(&self) -> bool {
        source_deals_counters(false, |kind| self.has_damage_result_keyword(kind))
    }
}

/// CR 120.3b + CR 120.3d: infect applies to players and creatures, wither only to creatures.
fn source_deals_counters(
    creature: bool,
    source_has_keyword: impl Fn(DamageResultKeyword) -> bool,
) -> bool {
    source_has_keyword(DamageResultKeyword::Infect)
        || (creature && source_has_keyword(DamageResultKeyword::Wither))
}

/// CR 120.3a + CR 120.3b + CR 120.3d: only infect can replace player
/// life loss with poison. Wither changes damage results only for creatures.
fn damage_result_static_may_apply(state: &GameState, target: &TargetRef) -> bool {
    let presence = &state.static_mode_presence;
    presence.contains_damage_keyword(DamageResultKeyword::Infect)
        || (matches!(target, TargetRef::Object(_))
            && presence.contains_damage_keyword(DamageResultKeyword::Wither))
}

/// CR 609.4 + CR 120.3b + CR 120.3d: read functioning statics against the
/// final recipient, using each static's own source to anchor its filter.
fn classify_damage_result(
    state: &GameState,
    target: &TargetRef,
    projected_object: Option<&crate::game::game_object::GameObject>,
    statics: Option<&[replacement::DamageStatic<'_>]>,
    source_has_keyword: impl Fn(DamageResultKeyword) -> bool,
) -> bool {
    let projected_recipient =
        projected_object.filter(|object| *target == TargetRef::Object(object.id));
    // CR 120.3c + CR 120.3e: a noncreature permanent never takes counters here.
    let creature = match target {
        TargetRef::Object(id)
            if !projected_recipient
                .or_else(|| state.objects.get(id))
                .is_some_and(|object| {
                    object.card_types.core_types.contains(&CoreType::Creature)
                }) =>
        {
            return false;
        }
        TargetRef::Object(_) => true,
        TargetRef::Player(_) => false,
    };
    if source_deals_counters(creature, source_has_keyword) {
        return true;
    }
    if !damage_result_static_may_apply(state, target) {
        return false;
    }

    replacement::any_damage_static(
        state,
        statics,
        StaticModeKind::DamageAsThoughSourceHad,
        |(source, definition)| {
            let StaticMode::DamageAsThoughSourceHad { keyword } = definition.mode else {
                return false;
            };
            let changes_result = match keyword {
                DamageResultKeyword::Wither => creature,
                DamageResultKeyword::Infect => true,
            };
            if !changes_result {
                return false;
            }
            definition
                .affected
                .as_ref()
                .is_none_or(|affected| match target {
                    TargetRef::Object(id) => {
                        let ctx = filter::FilterContext::from_source(state, source.id);
                        projected_recipient.map_or_else(
                            || filter::matches_target_filter(state, *id, affected, &ctx),
                            |object| {
                                filter::matches_target_filter_on_object(
                                    state, object, affected, &ctx,
                                )
                            },
                        )
                    }
                    TargetRef::Player(player) => filter::player_matches_target_filter_in_state(
                        state,
                        affected,
                        *player,
                        Some(source.controller),
                        Some(source.id),
                    ),
                })
        },
    )
}

/// CR 120.3d + CR 120.4c: infect or wither damage to a creature
/// proposes a counter placement by the damage source's controller.
fn creature_damage_counter_proposal(
    state: &GameState,
    ctx: &DamageContext,
    object_id: ObjectId,
    amount: u32,
    cause: CounterCause,
) -> Option<ProposedEvent> {
    if amount == 0 || !damage_results_in_counters(state, ctx, &TargetRef::Object(object_id)) {
        return None;
    }
    Some(damage_counter_placement(
        ctx.controller,
        object_id,
        amount,
        cause,
    ))
}

fn damage_counter_placement(
    actor: PlayerId,
    object_id: ObjectId,
    count: u32,
    cause: CounterCause,
) -> ProposedEvent {
    ProposedEvent::AddCounter {
        placement: CounterPlacement::Object {
            actor,
            object_id,
            counter_type: CounterType::Minus1Minus1,
            cause,
            ability_tag: None,
        },
        count,
        applied: HashSet::new(),
    }
}

/// CR 120.3d + CR 614.1 + CR 614.17: can a replacement or prohibition
/// alter the proposed placement of damage's -1/-1 counters?
pub fn damage_counter_placement_can_change(
    state: &GameState,
    actor: Option<PlayerId>,
    object_id: ObjectId,
    count: u32,
    cause: CounterCause,
) -> bool {
    if count == 0 {
        return false;
    }
    let has_candidate = |actor| {
        let event = damage_counter_placement(actor, object_id, count, cause);
        !replacement::find_applicable_replacements(
            state,
            &event,
            replacement::replacement_registry(),
        )
        .is_empty()
    };
    match actor {
        Some(actor) => has_candidate(actor),
        None => state.players.iter().any(|player| has_candidate(player.id)),
    }
}

/// Bound expensive misses across all passes of one combat decision. Small
/// static lists and empty placement buckets need neither a probe nor a memo.
const MAX_COMBAT_PROBES: usize = 32;

/// The stack entry binds the resolution context, including last-known information.
/// Two instructions on it may deal different amounts to the same recipient.
#[derive(Hash, PartialEq, Eq)]
struct StackHit {
    entry: ObjectId,
    dealer: Option<ObjectId>,
    recipient: ObjectId,
    amount: u32,
}

/// Independent combat hits on one immutable board. Only costly queries are
/// cached, so storage stays bounded even for a full attacker × blocker matrix.
pub struct CombatDamageForecast<'a> {
    replacements: replacement::PreparedDamageReplacements<'a>,
    probes_left: usize,
    stack_hits: HashMap<StackHit, CreatureDamageForecast>,
    results: HashMap<(ObjectId, TargetRef), bool>,
    placements: HashMap<(PlayerId, ObjectId, u32), bool>,
}

impl<'a> CombatDamageForecast<'a> {
    pub fn new(state: &'a GameState) -> Self {
        Self {
            replacements: replacement::PreparedDamageReplacements::new(state),
            probes_left: MAX_COMBAT_PROBES,
            stack_hits: HashMap::new(),
            results: HashMap::new(),
            placements: HashMap::new(),
        }
    }

    pub fn original(&self) -> &'a GameState {
        self.replacements.original()
    }

    pub(crate) fn prepare(&mut self) -> &replacement::PreparedDamageReplacements<'a> {
        self.replacements.prepare();
        &self.replacements
    }

    /// Charge a hypothetical board before cloning it for animation or combat resolution.
    pub fn reserve_projection(&mut self) -> Option<()> {
        self.probes_left = self.probes_left.checked_sub(1)?;
        Some(())
    }

    /// CR 608.2h + CR 702.16e + CR 120.3d: use the bound dealer, including
    /// last-known keywords. One miss covers prevention, result and placement.
    /// Exhaustion returns `None`; prevented damage is a known zero hit.
    pub fn stack_hit(
        &mut self,
        entry: ObjectId,
        source: Option<DamageContextSnapshot>,
        recipient: ObjectId,
        amount: u32,
    ) -> Option<CreatureDamageForecast> {
        let object = self.original().objects.get(&recipient)?;
        let target = TargetRef::Object(recipient);
        let deathtouch = source.is_some_and(|dealer| dealer.has_deathtouch);
        // CR 120.3e: ordinary marked damage needs no discovery or memo, even
        // after all probes have been spent on other hits.
        if keywords::protection_qualities(object).next().is_none()
            && !damage_result_static_may_apply(self.original(), &target)
            && !stack_damage_with_statics(self.original(), source, &target, Some(&[]))
        {
            return Some(CreatureDamageForecast {
                marked: amount,
                minus_counters: Some(0),
                deathtouch: amount > 0 && deathtouch,
            });
        }
        let key = StackHit {
            entry,
            dealer: source.map(|dealer| dealer.source_id),
            recipient,
            amount,
        };
        if let Some(&hit) = self.stack_hits.get(&key) {
            return Some(hit);
        }
        self.reserve_projection()?;
        let statics = Some(self.replacements.damage_statics());
        let prevented = replacement::protection_prevents_stack_damage_with_statics(
            self.original(),
            source.map(|dealer| dealer.source_id),
            object,
            statics,
        );
        let delivered = if prevented { 0 } else { amount };
        let counters =
            delivered > 0 && stack_damage_with_statics(self.original(), source, &target, statics);
        let uncertain = counters
            && damage_counter_placement_can_change(
                self.replacements.prepare(),
                source.map(|dealer| dealer.controller),
                recipient,
                delivered,
                CounterCause::ResolvingEffect,
            );
        let hit = CreatureDamageForecast {
            marked: if counters { 0 } else { delivered },
            minus_counters: (!uncertain).then_some(if counters { delivered } else { 0 }),
            deathtouch: delivered > 0 && deathtouch,
        };
        self.stack_hits.insert(key, hit);
        Some(hit)
    }

    /// CR 609.4 + CR 120.3b + CR 120.3d: hypothetical characteristics are
    /// specific to this exchange and must never alias a live-object memo.
    pub fn results_in_counters(
        &mut self,
        source: ObjectId,
        target: &TargetRef,
        projected: Option<&crate::game::game_object::GameObject>,
    ) -> Option<bool> {
        let statics = if damage_result_static_may_apply(self.replacements.board(), target) {
            self.replacements.damage_statics()
        } else {
            &[]
        };
        let costly = statics.len() > MAX_COMBAT_PROBES;
        let key = (costly && projected.is_none()).then(|| (source, target.clone()));
        if let Some(&result) = key.as_ref().and_then(|key| self.results.get(key)) {
            return Some(result);
        }
        if costly {
            self.probes_left = self.probes_left.checked_sub(1)?;
        }
        let result = damage_would_result_in_counters_with_statics(
            self.replacements.board(),
            source,
            target,
            projected,
            Some(statics),
        );
        if let Some(key) = key {
            self.results.insert(key, result);
        }
        Some(result)
    }

    /// CR 120.3d + CR 120.4c: the actor, recipient and amount fully specify
    /// a combat -1/-1 placement. An exhausted miss is unknown, never a veto
    /// or a guarantee that the counters land.
    pub fn counter_placement_can_change(
        &mut self,
        actor: PlayerId,
        recipient: ObjectId,
        count: u32,
    ) -> Option<bool> {
        use crate::types::replacements::ReplacementEvent;

        if count == 0 {
            return Some(false);
        }
        let board = self.replacements.prepare();
        // CR 702.150a: the only virtual AddCounter candidate modifies loyalty counters.
        if !board
            .replacement_index
            .by_event
            .contains_key(&ReplacementEvent::AddCounter)
            && board.pending_damage_replacements.is_empty()
        {
            return Some(false);
        }
        let key = (actor, recipient, count);
        if let Some(&result) = self.placements.get(&key) {
            return Some(result);
        }
        self.probes_left = self.probes_left.checked_sub(1)?;
        let result = damage_counter_placement_can_change(
            board,
            Some(actor),
            recipient,
            count,
            CounterCause::Other,
        );
        self.placements.insert(key, result);
        Some(result)
    }
}

/// CR 616.1 + CR 120.3d: ordering replacements for combat damage's creature
/// counters belongs to the affected creature's controller, who may differ
/// from the source controller putting them on it.
pub(crate) fn combat_object_damage_result_chooser(
    state: &GameState,
    ctx: &DamageContext,
    survivor: &ProposedEvent,
) -> Option<PlayerId> {
    let ProposedEvent::Damage {
        target: TargetRef::Object(object),
        amount,
        ..
    } = survivor
    else {
        return None;
    };
    let event =
        creature_damage_counter_proposal(state, ctx, *object, *amount, CounterCause::Other)?;
    let mut chooser = None;
    replacement::visit_proposed_event_choosers(state, &event, &mut |player| chooser = Some(player));
    chooser
}

/// CR 616.1 + CR 120.3 + CR 120.4c: can applying this combat damage survivor
/// open a replacement choice over one of its RESULTS? A read-only mirror of
/// the player arm of [`apply_damage_after_replacement`]: infect gives a poison
/// `AddCounter` (CR 120.3b; actor = the source's controller), otherwise the
/// life loss (CR 120.3a; a Horde seat's loss is redirected to a `Mill`, the
/// event `horde::mill_from_loss` proposes), and owed toxic adds a second
/// poison `AddCounter` (CR 120.3g). True on the same pair of causes the
/// lifelink gain reads (`ReplacementPromptCauses::may_open_player_choice`).
/// Creature infect and wither choices use the counter replacement authority
/// above. Phased-out players and `0` amounts answer false. Not probed: the
/// per-card `Moved` choices a Horde mill raises
/// later (CR 614.6, e.g. Rest in Peace with Leyline of the Void); a leg whose
/// only prompt is one of those does not settle an earlier player's gain first.
/// "May", not "will": the candidate authority is consulted, not the answer.
pub(crate) fn combat_leg_may_prompt(
    state: &GameState,
    ctx: &DamageContext,
    survivor: &ProposedEvent,
) -> bool {
    damage_result_may_prompt(state, ctx, survivor, CounterCause::Other)
}

fn damage_result_may_prompt(
    state: &GameState,
    ctx: &DamageContext,
    survivor: &ProposedEvent,
    cause: CounterCause,
) -> bool {
    let ProposedEvent::Damage { target, amount, .. } = survivor else {
        return false;
    };
    let amount = *amount;
    if amount == 0 {
        return false;
    }
    let may_prompt = |event: &ProposedEvent| {
        replacement::proposed_event_prompt_cause(state, event, replacement::replacement_registry())
            .may_open_player_choice()
    };
    let is_combat = cause == CounterCause::Other;
    let player_id = match *target {
        TargetRef::Player(player) => player,
        TargetRef::Object(_) if is_combat => {
            return combat_object_damage_result_chooser(state, ctx, survivor).is_some();
        }
        TargetRef::Object(object_id) => {
            return creature_damage_counter_proposal(state, ctx, object_id, amount, cause)
                .is_some_and(|event| may_prompt(&event));
        }
    };
    if state
        .players
        .iter()
        .find(|p| p.id == player_id)
        .is_some_and(|p| p.is_phased_out())
    {
        return false;
    }
    // The same event `player_counter::add_player_counter_with_replacement`
    // proposes for infect and toxic; that builder is fused with its mutation,
    // so the read-only shape is rebuilt here.
    let poison = |count: u32| ProposedEvent::AddCounter {
        placement: crate::types::proposed_event::CounterPlacement::Player {
            actor: ctx.controller,
            player_id,
            counter_kind: PlayerCounterKind::Poison,
            // CR 614.16: combat infect and toxic are turn-based-action placements.
            cause,
        },
        count,
        applied: HashSet::new(),
    };
    let result_may_prompt = if damage_results_in_counters(state, ctx, target) {
        may_prompt(&poison(amount))
    } else {
        super::life::life_loss_may_prompt(state, player_id, amount)
            || (crate::game::horde::player_has_no_life_total(state, player_id)
                && may_prompt(&ProposedEvent::Mill {
                    player_id,
                    count: amount,
                    destination: crate::types::zones::Zone::Graveyard,
                    applied: HashSet::new(),
                }))
    };
    let toxic = owed_toxic_poison(ctx, amount, is_combat);
    result_may_prompt || (toxic > 0 && may_prompt(&poison(toxic)))
}

/// CR 120.3g + CR 702.164c + CR 614.17: toxic gives the damaged player poison
/// counters in addition to the damage's other results. Routed through the
/// player-counter replacement pipeline (prevention/doublers); the actor is the
/// source's controller. Shared by the synchronous path and the parked-results
/// settle.
fn give_toxic_poison(
    state: &mut GameState,
    controller: PlayerId,
    target: PlayerId,
    count: u32,
    events: &mut Vec<GameEvent>,
) -> player_counter::PlayerCounterAdditionOutcome {
    player_counter::add_player_counter_with_replacement(
        state,
        controller,
        target,
        PlayerCounterKind::Poison,
        count,
        // CR 614.16: combat toxic is a turn-based-action placement.
        CounterCause::Other,
        events,
    )
}

/// CR 616.1 + CR 400.7: park the results a player-damage leg still owes after
/// one of its results paused, with the context captured at damage time (see
/// [`crate::types::game_state::PendingDamagePostLoss`]). Exactly one leg can be
/// paused at a time, so the slot must be empty.
fn park_player_damage_results(
    state: &mut GameState,
    ctx: &DamageContext,
    target: PlayerId,
    actual_amount: u32,
    is_combat: bool,
    stage: crate::types::game_state::DamagePostLossStage,
    toxic_poison: u32,
) {
    debug_assert!(
        state.pending_damage_post_loss.is_none(),
        "a player-damage leg parked its results over another parked leg"
    );
    state.pending_damage_post_loss =
        Some(Box::new(crate::types::game_state::PendingDamagePostLoss {
            damage_batch_id: DisplayOnly::new(state.current_damage_batch_id()),
            damage_delivery_owner: (!is_combat).then(current_damage_delivery_owner).flatten(),
            source_id: ctx.source_id,
            source_incarnation: ctx.source_incarnation,
            controller: ctx.controller,
            target,
            actual_amount,
            has_lifelink: ctx.has_lifelink,
            lifelink_bonus: ctx.lifelink_bonus,
            stage,
            is_combat,
            toxic_poison,
        }));
}

/// CR 120.1: the parked leg's `DamageDealt` event and record. Players have no
/// excess and the excess-redirect rider is creature-only, so the dealt,
/// recorded, and excess figures are the post-replacement amount, that same
/// amount, and zero.
fn emit_parked_player_damage(
    state: &mut GameState,
    stashed: &crate::types::game_state::PendingDamagePostLoss,
    events: &mut Vec<GameEvent>,
) {
    emit_damage_dealt_and_record(
        state,
        stashed.source_id,
        stashed.source_incarnation,
        stashed.controller,
        &TargetRef::Player(stashed.target),
        stashed.actual_amount,
        0,
        stashed.is_combat,
        events,
    );
}

/// CR 120.1: push the `DamageDealt` event and record the damage for "was
/// dealt damage by" condition queries. `dealt_amount` is the damage this leg
/// actually dealt to `target` (after any CR 120.4a excess redirect) and gates
/// both (CR 120.8); `dealt_excess` is the excess the record carries. Shared by
/// the synchronous path, the post-loss resume drain, and the combat batch
/// remnant resume so a paused-then-resumed leg emits and records exactly what
/// the never-paused leg would. This is the single damage-history authority:
/// the per-kind latch (`GameObject::dealt_damage_kinds`) is written here too,
/// so every path (synchronous, replacement-choice resume, post-loss drain,
/// combat Phase C remnant) updates it identically. Both sticky stores are
/// written only for the source incarnation captured in `source_incarnation`
/// (CR 400.7): a source that left and returned since is a new object.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_damage_dealt_and_record(
    state: &mut GameState,
    source_id: ObjectId,
    source_incarnation: Option<u64>,
    controller: PlayerId,
    target: &TargetRef,
    dealt_amount: u32,
    dealt_excess: u32,
    is_combat: bool,
    events: &mut Vec<GameEvent>,
) {
    emit_damage_dealt_at_recipient(
        state,
        source_id,
        source_incarnation,
        controller,
        target,
        dealt_amount,
        dealt_excess,
        if is_combat {
            DamageKindFilter::CombatOnly
        } else {
            DamageKindFilter::NoncombatOnly
        },
        None,
        events,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_damage_dealt_at_recipient(
    state: &mut GameState,
    source_id: ObjectId,
    source_incarnation: Option<u64>,
    controller: PlayerId,
    target: &TargetRef,
    dealt_amount: u32,
    dealt_excess: u32,
    kind: DamageKindFilter,
    committed: Option<CommittedDamageRecipient>,
    events: &mut Vec<GameEvent>,
) {
    let is_combat = kind == DamageKindFilter::CombatOnly;
    // CR 120.8: damage reduced to 0 is not dealt, so it raises no event and leaves no
    // record. That includes a permanent whose whole hit an excess redirect sent to its
    // controller instead (CR 120.4a).
    if dealt_amount > 0 {
        // CR 400.7 + CR 608.2h: Snapshot the target's incarnation at damage time
        // so subsequent zone-change look-backs and recipient-sourced triggers
        // (e.g., Pain for All / Arcbond after a blink and repeat hit) identify
        // the exact damaged incarnation rather than a later object at the same id.
        let target_incarnation = committed.map_or_else(
            || match target {
                TargetRef::Object(object_id) => state
                    .objects
                    .get(object_id)
                    .map(|object| object.incarnation),
                TargetRef::Player(_) => None,
            },
            |recipient| recipient.incarnation,
        );
        events.push(GameEvent::DamageDealt {
            damage_batch_id: DisplayOnly::new(state.current_damage_batch_id()),
            source_id,
            target: target.clone(),
            amount: dealt_amount,
            is_combat,
            excess: dealt_excess,
            // CR 400.7: the incarnation captured with the damage context, as the
            // damage record below uses.
            source_incarnation,
            target_incarnation,
        });

        // CR 120.1: Record damage for "was dealt damage by" condition queries.
        let target_controller = committed.map_or_else(
            || match target {
                TargetRef::Player(player_id) => *player_id,
                TargetRef::Object(object_id) => state
                    .objects
                    .get(object_id)
                    .map(|object| object.controller)
                    .unwrap_or(controller),
            },
            |recipient| recipient.controller,
        );
        if !is_combat {
            record_damage_delivery(RecordedDamageDealt {
                target: target.clone(),
                amount: dealt_amount,
                excess: dealt_excess,
                object_pin: match target {
                    TargetRef::Object(id) => target_incarnation
                        .map(|incarnation| ObjectIncarnationRef::of(*id, incarnation)),
                    TargetRef::Player(_) => None,
                },
            });
        }
        // CR 608.2i + CR 608.2h + CR 400.7: Snapshot the damage source's
        // characteristics at damage time from the EXACT incarnation that dealt
        // the damage so look-back source-filter queries ("opponents who were
        // dealt combat damage by ~ or a Dragon this turn") evaluate against the
        // source as it was when the damage was dealt — never against a later
        // incarnation sharing `source_id` (e.g., countered Stomp whose live
        // object is now Bonecrusher Giant in the graveyard, or a blinked
        // creature).
        let exact_live = state
            .objects
            .get(&source_id)
            .filter(|obj| source_incarnation.is_none_or(|inc| obj.incarnation == inc));
        // CR 400.7: Use the incarnation captured with the damage context, not
        // a post-application live lookup. The latter can name a later object
        // after a replacement pause or zone change.
        let mut record = DamageRecord {
            source_id,
            source_controller: controller,
            target: target.clone(),
            target_controller,
            target_incarnation,
            source_incarnation,
            // CR 120.4a: the permanent was dealt only the lethal portion; the
            // excess is recorded against the controller by the redirect below.
            amount: dealt_amount,
            is_combat,
            // CR 120.10: Record excess so "was dealt excess damage this turn"
            // intervening-if conditions can query without re-computing lethal.
            // Redirected excess is recorded against the controller by the redirect
            // leg below, so the creature's record reports `primary_excess` (zero
            // when the rider redirected it).
            excess: dealt_excess,
            // CR 608.2i + CR 608.2h: the obj- or LKI-derived source snapshot
            // below overwrites these when the exact incarnation exists; the
            // empty/default tail covers the source-already-gone case.
            source_controller_snapshot: controller,
            source_owner: controller,
            ..Default::default()
        };
        if let Some(obj) = exact_live {
            record.source_name = obj.name.clone();
            record.source_core_types = obj.card_types.core_types.clone();
            record.source_subtypes = obj.card_types.subtypes.clone();
            record.source_supertypes = obj.card_types.supertypes.clone();
            record.source_keywords = obj.keywords.clone();
            record.source_power = obj.power(Reader::Bookkeeping).into();
            record.source_toughness = obj.toughness(Reader::Bookkeeping).into();
            // CR 202.3d + CR 702.102b: snapshot the source's colors / mana value
            // through the split-aware authority so a FUSED split spell freezes its
            // COMBINED colors and mana value for damage-history source filters. For
            // permanents and non-fused spells these are byte-identical to the prior
            // `obj.color` / `mana_value_with_x(zone, cost_x_paid)` reads (CR 202.3e:
            // the non-fused mana-value arm includes the chosen X).
            record.source_colors = obj.spell_colors();
            record.source_mana_value = obj.spell_mana_value();
            record.source_controller_snapshot = obj.controller;
            record.source_owner = obj.owner;
            // CR 608.2i: snapshot the source's zone (Stack for a spell,
            // Battlefield for a permanent) so a zone-discriminating look-back
            // source filter evaluates against the zone as it was at damage time.
            record.source_zone = obj.zone;
        } else if let Some(inc) = source_incarnation {
            if let Some(lki) = crate::game::filter::exit_lki_for_incarnation(state, source_id, inc)
            {
                record.source_name = lki.name.clone();
                record.source_core_types = lki.card_types.clone();
                record.source_subtypes = lki.subtypes.clone();
                record.source_supertypes = lki.supertypes.clone();
                record.source_keywords = lki.keywords.clone();
                record.source_power = lki.power.read(Reader::Bookkeeping).into();
                record.source_toughness = lki.toughness.read(Reader::Bookkeeping).into();
                record.source_colors = lki.colors.clone();
                record.source_mana_value = lki.mana_value;
                record.source_controller_snapshot = lki.controller;
                record.source_owner = lki.owner;
                // CR 608.2i + CR 400.7: recover the exact zone this incarnation
                // exited from (e.g., `Zone::Stack` for a countered spell like
                // Stomp, `Zone::Battlefield` for a departed permanent).
                if let Some(zone) = state.zone_changes_this_turn.iter().rev().find_map(|zc| {
                    let matches_inc = zc.trigger_source_context.as_ref().is_some_and(|ctx| {
                        ctx.identity.reference.object_id == source_id
                            && ctx.identity.reference.incarnation == inc
                    });
                    matches_inc.then_some(zc.from_zone).flatten()
                }) {
                    record.source_zone = zone;
                } else if lki
                    .card_types
                    .iter()
                    .any(|t| matches!(t, CoreType::Instant | CoreType::Sorcery))
                {
                    record.source_zone = crate::types::zones::Zone::Stack;
                }
            }
        }
        // CR 120.3 + CR 120.6: gated on damage actually dealt (`dealt_amount > 0`),
        // not CR 120.1a's would-be amount.
        let expected_len = u32::try_from(state.damage_dealt_this_turn.len())
            .expect("a turn's damage history fits in u32");
        crate::game::ledger::resolve_and_apply_ledger_edit(
            state,
            crate::types::resolved_commands::ResolvedLedgerEdit::DamageDealt {
                record: Box::new(record),
                expected_len,
            },
        )
        .expect("damage history length is read from the live ledger");
    }
}

/// CR 120.2a + CR 120.2b + CR 611.3a + CR 707.2a + CR 400.11b: whether anything
/// the game can bring into play has a static condition for which `reads` holds.
/// Every object in any zone counts, and so does every card outside the game that
/// an effect can fetch (a Wish from the sideboard, a companion): those live as
/// `DeckEntry`s in `deck_pools`, not in `state.objects`. Reads the saved faces
/// only (`outside: None`): the decode-time restore runs before any card
/// database exists, and the loop-analysis caller keeps its earlier behaviour.
pub(crate) fn game_has_damage_history_reader(
    state: &GameState,
    reads: fn(&crate::types::ability::StaticCondition) -> bool,
) -> bool {
    game_has_history_reader(
        state,
        HistoryReaderProbe {
            static_condition: Some(reads),
            trigger_condition: None,
            outside: None,
        },
    )
}

/// The live game's authorities for cards it can bring in from outside it
/// (CR 400.11b), read after card-database rehydration. A recovery checkpoint
/// board is probed with the live game's authorities, since its own are not
/// rebuilt until the restore finishes.
#[derive(Clone, Copy)]
pub(crate) struct OutsideCards<'a> {
    /// Where an outside card's current faces are looked up; `None` reads only
    /// the faces the cards were saved with.
    pub(crate) db: Option<&'a crate::database::CardDatabase>,
    /// The sealed-booster stock `Effect::OpenBoosterPack` takes cards from.
    pub(crate) shelf: &'a crate::types::game_state::BoosterShelf,
    /// The faces conjure-style effects create cards from.
    pub(crate) registry: &'a HashMap<String, crate::types::card::CardFace>,
}

/// The conditions that read one recorded history, one optional predicate per
/// condition kind. [`game_has_history_reader`] looks for a condition the set
/// predicate holds for; an unset kind is not looked for.
#[derive(Clone, Copy)]
pub(crate) struct HistoryReaderProbe<'a> {
    /// Holds for a static condition that reads the history.
    pub(crate) static_condition: Option<fn(&crate::types::ability::StaticCondition) -> bool>,
    /// Holds for a trigger condition LEAF that reads the history; it is tested
    /// against every leaf of a trigger's condition tree.
    pub(crate) trigger_condition: Option<fn(&crate::types::ability::TriggerCondition) -> bool>,
    /// The outside-card authorities to read besides the pool entries' saved
    /// faces; `None` reads only `deck_pools` as saved.
    pub(crate) outside: Option<OutsideCards<'a>>,
}

/// CR 611.3a + CR 707.2a + CR 400.11b: whether anything the game can bring
/// into play has a condition that reads the history `probe` names. Every
/// object in any zone counts, and so does every card outside the game that an
/// effect can fetch (a Wish from the sideboard, a companion): those live as
/// `DeckEntry`s in `deck_pools`, not in `state.objects`. A pool entry is read
/// as its saved face, plus its current faces when `probe.outside` carries a
/// database; with `probe.outside` set, the unused revealed companions, the
/// pending outside-game choices, the booster shelf and the conjure registry
/// are read the same way.
///
/// Static conditions are read from each object's static definitions and the
/// outside cards' static abilities. Trigger conditions are read from every
/// definition an object, an outside card or an active continuous effect
/// carries (both faces, granted definitions included), through the one
/// definition walk (`ability_visit::granter_symbols::each_node`), so a trigger
/// granted by a static ability ("Creatures you control have ...") is found.
/// With a database in `probe.outside`, an ability that creates a random copy
/// from the database's pool counts as a trigger reader.
pub(crate) fn game_has_history_reader(state: &GameState, probe: HistoryReaderProbe<'_>) -> bool {
    probe
        .static_condition
        .is_some_and(|reads| game_has_static_history_reader(state, reads, probe.outside))
        || probe
            .trigger_condition
            .is_some_and(|reads| game_has_trigger_history_reader(state, reads, probe.outside))
}

/// CR 400.11b: calls `visit` with every face of every card the game can bring
/// in from outside it, each read through
/// [`crate::game::printed_cards::outside_card_faces`]. Without `outside`, only
/// the `deck_pools` entries' saved faces.
fn for_each_outside_card_face(
    state: &GameState,
    outside: Option<OutsideCards<'_>>,
    visit: &mut impl FnMut(&crate::types::card::CardFace),
) {
    use crate::game::printed_cards::outside_card_faces;
    use crate::types::game_state::{BoosterShelf, OutsideGameChoiceSource, WaitingFor};

    let db = outside.and_then(|outside| outside.db);
    let mut read = |saved: &crate::types::card::CardFace| {
        for face in outside_card_faces(saved, db) {
            visit(face);
        }
    };
    // CR 400.11a: cards in a sideboard are outside the game, where a Wish
    // searches. The companion list is read as well, so the scan is conservative.
    for entry in state.deck_pools.iter().flat_map(|pool| {
        pool.current_sideboard
            .iter()
            .chain(pool.current_companion.iter())
    }) {
        read(&entry.card);
    }
    let Some(outside) = outside else {
        return;
    };
    // CR 702.139a + CR 702.139c: a revealed companion stays outside the game
    // until it is put into its owner's hand.
    for companion in state
        .players
        .iter()
        .filter_map(|player| player.companion.as_ref())
        .filter(|companion| !companion.used)
    {
        read(&companion.card.card);
    }
    if let WaitingFor::OutsideGameChoice { choices, .. } = &state.waiting_for {
        for choice in choices {
            match &choice.source {
                // CR 400.11b: an opened pack's cards remain selectable.
                OutsideGameChoiceSource::BoosterPack { card, .. }
                | OutsideGameChoiceSource::Companion { card }
                | OutsideGameChoiceSource::LimitedBasicLand { card, .. } => read(card),
                // Selecting a sideboard choice takes the pool entry, read
                // above; a face-up exiled card is an object.
                OutsideGameChoiceSource::Sideboard { .. }
                | OutsideGameChoiceSource::FaceUpExile { .. } => {}
            }
        }
    }
    // CR 400.11b: `Effect::OpenBoosterPack` takes a card from the shelf.
    match outside.shelf {
        BoosterShelf::Cube(cards) => cards.iter().for_each(&mut read),
        BoosterShelf::Products(products) => {
            for product in products {
                product
                    .commons
                    .iter()
                    .chain(&product.uncommons)
                    .chain(&product.rares)
                    .chain(&product.mythics)
                    .for_each(&mut read);
            }
        }
    }
    outside.registry.values().for_each(read);
}

fn game_has_static_history_reader(
    state: &GameState,
    reads: fn(&crate::types::ability::StaticCondition) -> bool,
    outside: Option<OutsideCards<'_>>,
) -> bool {
    let def_reads =
        |def: &crate::types::ability::StaticDefinition| def.condition.as_ref().is_some_and(reads);
    if state.objects.values().any(|obj| {
        obj.static_definitions.iter_all().any(def_reads)
            || obj.base_static_definitions.iter().any(def_reads)
    }) {
        return true;
    }
    let mut found = false;
    for_each_outside_card_face(state, outside, &mut |face| {
        found |= face.static_abilities.iter().any(def_reads);
    });
    found
}

fn game_has_trigger_history_reader(
    state: &GameState,
    reads: fn(&crate::types::ability::TriggerCondition) -> bool,
    outside: Option<OutsideCards<'_>>,
) -> bool {
    use crate::types::ability::CardSelectionMode;
    use crate::types::ability_visit::{granter_symbols, DefinitionNode};

    // CR 707.2a: a random pool producer (the Momir emblem) creates a copy of a
    // card the database admits, and the copy acquires that card's abilities.
    // No index of the database's history readers exists, so with a database
    // the producer counts as a reader.
    let random_pool = outside.and_then(|outside| outside.db).is_some();
    let mut found = false;
    let mut visit = |node: DefinitionNode<'_>| match node {
        DefinitionNode::Trigger(def) => {
            found |= def
                .condition
                .as_ref()
                .is_some_and(|condition| condition.any_leaf(reads));
        }
        DefinitionNode::Ability(def) => {
            found |= random_pool
                && matches!(
                    *def.effect,
                    Effect::CreateTokenCopyFromPool {
                        selection: CardSelectionMode::Random,
                        ..
                    }
                );
        }
        DefinitionNode::Static(_) | DefinitionNode::Replacement(_) => {}
    };
    for obj in state.objects.values() {
        let roots = obj
            .abilities
            .iter()
            .chain(obj.base_abilities.iter())
            .map(DefinitionNode::Ability)
            .chain(
                obj.trigger_definitions
                    .iter_all()
                    .map(|entry| DefinitionNode::Trigger(&entry.definition)),
            )
            .chain(
                obj.base_trigger_definitions
                    .iter()
                    .map(DefinitionNode::Trigger),
            )
            .chain(
                obj.static_definitions
                    .iter_all()
                    .chain(obj.base_static_definitions.iter())
                    .map(DefinitionNode::Static),
            )
            .chain(
                obj.replacement_definitions
                    .iter_all()
                    .chain(obj.base_replacement_definitions.iter())
                    .map(DefinitionNode::Replacement),
            );
        for root in roots {
            granter_symbols::each_node(root, &mut visit);
        }
        // CR 712.1: a double-faced card's other face is part of the same card.
        if let Some(face) = &obj.back_face {
            let roots = face
                .abilities
                .iter()
                .map(DefinitionNode::Ability)
                .chain(
                    face.trigger_definitions
                        .iter_all()
                        .map(DefinitionNode::Trigger),
                )
                .chain(
                    face.static_definitions
                        .iter_all()
                        .map(DefinitionNode::Static),
                )
                .chain(
                    face.replacement_definitions
                        .iter_all()
                        .map(DefinitionNode::Replacement),
                );
            for root in roots {
                granter_symbols::each_node(root, &mut visit);
            }
        }
    }
    for effect in state.transient_continuous_effects.iter() {
        for modification in &effect.modifications {
            granter_symbols::each_node_in(modification, &mut visit);
        }
    }
    for_each_outside_card_face(state, outside, &mut |card| {
        let roots = card
            .abilities
            .iter()
            .map(DefinitionNode::Ability)
            .chain(card.triggers.iter().map(DefinitionNode::Trigger))
            .chain(card.static_abilities.iter().map(DefinitionNode::Static))
            .chain(card.replacements.iter().map(DefinitionNode::Replacement));
        for root in roots {
            granter_symbols::each_node(root, &mut visit);
        }
    });
    found
}

/// Restore-time reconstruction of `GameObject::dealt_damage_kinds` for a save
/// written before the per-kind latch existed. Called once from
/// `PersistedGameState::prepare_for_restore`, before printed-face reapply and
/// the finalizing layer flush, so the restored layer-6 grant (CR 613.1f;
/// CR 611.3a: a static's condition is read continuously) sees the recovered
/// latch. Returns whether any latch changed.
///
/// Trigger (idempotence): an object on the battlefield, in
/// `objects_that_dealt_damage` (the Any set), with an EMPTY latch. The ledger's
/// `DamageDealt` applier sets both stores under one guard and retirement clears both
/// (CR 400.7), so a current-format state never matches and this is a no-op on it;
/// the recovered latch serializes as an ordinary latch, so a second restore is
/// a no-op too.
///
/// Recovery: the this-turn `damage_dealt_this_turn` records whose
/// `source_id` is the object AND whose `source_incarnation` is
/// `Some(obj.incarnation)` are this incarnation's damage (CR 400.7); each
/// records its kind (CR 120.2a combat, CR 120.2b noncombat). `amount` is NOT
/// filtered: a record exists only for a nonzero dealt amount, and its
/// `amount` is the recorded lethal portion, which can differ from the amount
/// dealt. A record with `source_incarnation: None` cannot be proven to belong
/// to this incarnation and is not trusted. The history is complete only when
/// the incarnation entered the battlefield this turn and at least one trusted
/// record matched (records are cleared at the start of each turn, so an
/// earlier entrant may have dealt damage of unknown kind before this turn).
///
/// Ambiguous remainder: when the history is not complete and no trusted combat
/// record exists, the save cannot prove whether the incarnation dealt combat
/// damage in an earlier turn. Nothing is invented: the restore is refused
/// ([`PersistedRestoreError::AmbiguousLegacyDamageHistory`]) whatever the
/// object's current statics, because a later copy or grant can give it a
/// kind-reading ability (CR 707.2a + CR 611.3a: a static's effect is not
/// locked in).
///
/// The direct `GameState` serde path (`GameStateDecodeMode::DirectCurrentRaw`)
/// is deliberately not migrated: it is limited to the current canonical
/// representation.
pub(crate) fn recover_legacy_dealt_damage_kinds(
    state: &mut GameState,
) -> Result<bool, crate::types::game_state::PersistedRestoreError> {
    let candidates: Vec<ObjectId> = state.objects_that_dealt_damage.iter().copied().collect();
    // CR 120.2a + CR 120.2b: unprovable history only matters when the game can
    // read the damage kind. CR 611.3a + CR 707.2a: an object may gain such an
    // ability later (a copy of Ruric Thar), but the source must already be in
    // the game (any zone), so one pass over every object decides for the whole
    // restore. A game with no kind reader loads as it always did.
    let kind_reader_in_game = game_has_damage_history_reader(
        state,
        crate::types::ability::StaticCondition::reads_damage_kind,
    );
    let mut changed = false;
    for id in candidates {
        let Some(obj) = state.objects.get(&id) else {
            continue;
        };
        if obj.zone != crate::types::zones::Zone::Battlefield || !obj.dealt_damage_kinds.is_empty()
        {
            continue;
        }
        // CR 400.7: only this incarnation's records are this object's history.
        let incarnation = obj.incarnation;
        let mut recovered = crate::game::game_object::DealtDamageKinds::default();
        let mut matched = 0usize;
        for record in state
            .damage_dealt_this_turn
            .iter()
            .filter(|r| r.source_id == id && r.source_incarnation == Some(incarnation))
        {
            recovered.record(record.is_combat);
            matched += 1;
        }
        let complete = obj.entered_battlefield_turn == Some(state.turn_number) && matched > 0;
        if !recovered.has(DamageKindFilter::CombatOnly) && !complete {
            // Earlier-turn history is unprovable: never attribute it to a kind,
            // and refuse when the game contains something that reads the kind.
            if kind_reader_in_game {
                return Err(
                    crate::types::game_state::PersistedRestoreError::AmbiguousLegacyDamageHistory {
                        object_id: id,
                    },
                );
            }
        }
        if let Some(obj) = state.objects.get_mut(&id) {
            obj.dealt_damage_kinds = recovered;
            changed = true;
        }
    }
    if changed {
        state.layers_dirty.mark_full();
    }
    Ok(changed)
}

/// CR 702.15b / CR 120.3f: gain the lifelink life for one damage leg, naming
/// `source_id`, the source that dealt the damage. Returns whether the gain
/// parked on co-applicable life-gain replacements (the prompt is already in
/// `waiting_for`; the LifeGain arm resumes it). Shared by the synchronous path
/// and the post-loss resume drain.
fn gain_lifelink_for_damage_leg(
    state: &mut GameState,
    has_lifelink: bool,
    lifelink_amount: u32,
    controller: PlayerId,
    source_id: ObjectId,
    events: &mut Vec<GameEvent>,
) -> bool {
    has_lifelink
        && lifelink_amount > 0
        && super::life::apply_damage_lifelink_gain(
            state,
            controller,
            source_id,
            lifelink_amount,
            events,
        )
        .is_err()
}

/// Outcome of [`settle_parked_player_damage_results`] (and
/// [`drain_pending_damage_post_loss`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DamagePostLossDrainOutcome {
    /// The stashed work fully settled (or nothing was stashed).
    Settled,
    /// A counter or gain result parked the rest: the toxic poison or the
    /// lifelink gain parked on a replacement choice. Nothing is re-stashed:
    /// the parked result is owned by `state.pending_replacement` and its answer
    /// arm settles it — re-stashing would re-propose it on the next answer.
    PausedForReplacement,
}

/// CR 120.3f + CR 120.3g + CR 120.1 + CR 616.1: run a non-combat
/// player-damage leg's parked results once the paused result settles. Called
/// from the post-replacement funnel (and the Prevented answer) after the batch
/// drain retires with no re-park; delegates to
/// [`settle_parked_player_damage_results`].
pub(crate) fn drain_pending_damage_post_loss(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DamagePostLossDrainOutcome {
    let Some(stashed) = state.pending_damage_post_loss.take() else {
        return DamagePostLossDrainOutcome::Settled;
    };
    settle_parked_player_damage_results(state, *stashed, events)
}

/// CR 120.3f and CR 120.3g (702.164c): lifelink and toxic each happen in
/// addition to the damage's other results; CR 120.3a/b give the life loss or
/// poison result; CR 120.4c: the dealt damage is processed into its results,
/// as modified by replacement effects that interact with them. The order
/// below (loss or infect, toxic, record, lifelink) is the engine's existing
/// synchronous order, preserved across the pause; the loss or infect result
/// was already settled by the answered choice (CR 616.1). The stash is
/// already taken by the caller (the non-combat drain or the combat Phase C
/// remnant), and the context it carries was captured at damage time
/// (CR 400.7).
///
/// A toxic or lifelink result that parks on its own replacement choice hands
/// ownership to the pending replacement (matching `PendingCombatLifelink`,
/// whose paused source is deliberately absent from `remaining`) instead of
/// re-stashing, so the answer never proposes it twice.
pub(crate) fn settle_parked_player_damage_results(
    state: &mut GameState,
    stashed: crate::types::game_state::PendingDamagePostLoss,
    events: &mut Vec<GameEvent>,
) -> DamagePostLossDrainOutcome {
    use crate::types::game_state::DamagePostLossStage;
    debug_assert!(
        !stashed.is_combat || !stashed.has_lifelink,
        "combat lifelink folds per source; a combat stash never owes lifelink"
    );
    debug_assert!(
        stashed.is_combat || stashed.toxic_poison == 0,
        "toxic is combat damage only; a non-combat stash never owes toxic"
    );
    let record_owed = matches!(stashed.stage, DamagePostLossStage::EmitAndRecord);
    if stashed.toxic_poison > 0
        && give_toxic_poison(
            state,
            stashed.controller,
            stashed.target,
            stashed.toxic_poison,
            events,
        ) == player_counter::PlayerCounterAdditionOutcome::NeedsChoice
    {
        // CR 120.4b + CR 120.4c: the damage is already dealt; only its toxic
        // result is being processed, so write the fact now if still owed. A
        // toxic stash is combat and owes no lifelink, so nothing follows; the
        // pending replacement owns the poison result.
        if record_owed {
            emit_parked_player_damage(state, &stashed, events);
        }
        return DamagePostLossDrainOutcome::PausedForReplacement;
    }
    if record_owed {
        emit_parked_player_damage(state, &stashed, events);
    }
    if gain_lifelink_for_damage_leg(
        state,
        stashed.has_lifelink,
        stashed.actual_amount + stashed.lifelink_bonus,
        stashed.controller,
        stashed.source_id,
        events,
    ) {
        // CR 616.1: the gaining player must choose which replacement applies
        // first. Nothing was applied for this gain. `state.pending_replacement`
        // is left populated ON PURPOSE — it is the resume's authority, and
        // this leg is deliberately NOT re-stashed (that would gain the life
        // twice) — mirroring `drain_combat_lifelink`'s handoff.
        return DamagePostLossDrainOutcome::PausedForReplacement;
    }
    DamagePostLossDrainOutcome::Settled
}

/// Outcome of running a wither/infect leg's post-counter remainder up to (but
/// not including) its own lifelink gain.
pub(crate) enum PostCounterFlow {
    /// A downstream leg of the remainder (the CR 120.4a redirect leg) parked
    /// its own replacement choice; ownership rides that leg's own stash or
    /// pending replacement.
    Paused,
    /// The remainder ran. The caller still owes this leg's lifelink gain for
    /// `primary_amount` (plus the context bonus) unless `redirected` handed
    /// both the excess and this leg's lifelink to the redirect leg.
    Continue {
        primary_amount: u32,
        redirected: bool,
    },
}

/// CR 120.3d + CR 702.80a / CR 702.90c + CR 702.2b + CR 120.1 + CR 120.10 +
/// CR 120.4a: everything a wither/infect-to-creature leg owes AFTER its
/// `-1/-1` counter placement settles — the deathtouch flag, excess, the
/// `DamageDealt` event + CR 120.1 record, and the redirect-leg passthrough.
/// Shared by the inline success path, the non-combat funnel drain (which adds
/// lifelink after), and the combat remnant resume (which runs the core ONLY —
/// the F1 split — since the paused leg's lifelink share was already folded
/// into `lifelink_by_source` at park time and drains via the lifelink tail;
/// running the inline lifelink here would gain twice).
///
/// CR 120.10: `excess` was computed before the counters were placed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wither_infect_post_counter_core(
    state: &mut GameState,
    ctx: &DamageContext,
    target: &TargetRef,
    actual_amount: u32,
    excess: u32,
    is_combat: bool,
    events: &mut Vec<GameEvent>,
) -> PostCounterFlow {
    // The creature axis needs only the live type flag here (types cannot
    // change mid-leg: no priority window opens during a replacement answer).
    let is_creature = match target {
        TargetRef::Object(obj_id) => state
            .objects
            .get(obj_id)
            .is_some_and(|obj| obj.card_types.core_types.contains(&CoreType::Creature)),
        TargetRef::Player(_) => false,
    };

    if let TargetRef::Object(obj_id) = target {
        // CR 702.2b + CR 120.8: only nonzero damage from a deathtouch source is recorded for CR 704.5h.
        if is_creature && ctx.has_deathtouch && actual_amount > 0 {
            crate::game::object_state::resolve_and_apply_object_edit(
                state,
                *obj_id,
                ResolvedObjectStatus::DealtDeathtouchDamage,
                true,
            )
            .expect("a present creature accepts the deathtouch flag");
        }
    }

    // CR 120.4a: an excess-redirect rider modifies the damage event so that only
    // the lethal portion is dealt to the permanent and the excess is dealt to its
    // controller *instead* (redirected below), NOT on top. Without this, a 4-damage
    // hit on a 2-toughness creature would mark 4 on the creature AND deal 2 to the
    // controller (6 total); the rules-correct outcome is 2 marked + 2 redirected
    // (4 total). Reduce the primary hit to the lethal portion for the creature's
    // marked damage, DamageDealt event, and damage record; lifelink and the return
    // value keep `actual_amount` because the total damage dealt is unchanged.
    // CR 120.4a "that creature's controller": the rider only redirects when the
    // damaged permanent is a creature (real class cards all read "target creature").
    let (primary_amount, redirect_excess, primary_excess) = partition_intrinsic_excess(
        ctx,
        match target {
            TargetRef::Object(object) => state.objects.get(object),
            TargetRef::Player(_) => None,
        },
        actual_amount,
        excess,
    );

    // CR 120.4a + CR 120.8: as in `apply_damage_after_replacement`, the creature leg
    // is the post-redirect `primary_amount`.
    emit_damage_dealt_at_recipient(
        state,
        ctx.source_id,
        ctx.source_incarnation,
        ctx.controller,
        target,
        primary_amount,
        primary_excess,
        if is_combat {
            DamageKindFilter::CombatOnly
        } else {
            DamageKindFilter::NoncombatOnly
        },
        ctx.committed_recipient,
        events,
    );

    // CR 120.4a treats the redirect as ONE modified damage event. The excess is
    // dealt to the controller by a redirect leg that carries `lifelink_bonus` (this
    // creature's lethal `primary_amount`) plus the source's real lifelink, so THAT
    // leg gains the COMBINED lifelink (its own dealt + the bonus) when it resolves —
    // inline OR after its own replacement pause+resume (the bonus is threaded through
    // the snapshot / PendingReplacement). `redirected` records that the excess and
    // this leg's lifelink were handed off, so the creature leg gains nothing here.
    let mut redirected = false;
    if let (
        Some(ExcessRecipient::TargetController {
            source_keyword: None,
        }),
        TargetRef::Object(obj_id),
    ) = (ctx.excess_recipient, target)
    {
        if redirect_excess > 0 {
            if let Some(controller) = state.objects.get(obj_id).map(|o| o.controller) {
                // CR 120.7: same source object as the primary damage (source_id /
                // controller / keywords reused). `excess_recipient: None` is a
                // re-entrancy guard; `lifelink_bonus: primary_amount` hands this
                // creature leg's lethal to the redirect leg so the combined lifelink
                // is gained even if the redirected damage itself pauses on a
                // replacement choice.
                let redirect_ctx = DamageContext {
                    excess_recipient: None,
                    lifelink_bonus: primary_amount,
                    ..ctx.clone()
                };
                redirected = true;
                // Route through the same non-combat single-target pipeline the
                // primary player-damage path uses (gate + CR 614/615 replacement).
                // A pause here propagates NeedsChoice; the redirect leg carries
                // `lifelink_bonus`, so the combined lifelink is still gained on resume.
                // The post-counter tail stays unnamed.
                match deliver_legacy_excess(
                    state,
                    redirect_ctx,
                    controller,
                    redirect_excess,
                    None,
                    events,
                ) {
                    Ok(ExcessLifelinkHandoff::Delivered) => {}
                    Ok(ExcessLifelinkHandoff::Paused) => return PostCounterFlow::Paused,
                    Ok(ExcessLifelinkHandoff::NoDamage) | Err(_) => redirected = false,
                }
            }
        }
    }

    PostCounterFlow::Continue {
        primary_amount,
        redirected,
    }
}

/// Outcome of [`drain_pending_damage_post_counter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DamagePostCounterDrainOutcome {
    /// The stashed work fully settled (or nothing was stashed).
    Settled,
    /// The lifelink gain parked on a life-gain replacement choice. Nothing is
    /// re-stashed: the gain is owned by `state.pending_replacement` and the
    /// LifeGain arm settles it — re-stashing would re-propose a second gain.
    PausedForReplacement,
}

/// CR 120.3d + CR 120.1 + CR 616.1: run a non-combat wither/infect leg's
/// stashed post-counter work (deathtouch flag, excess, the `DamageDealt`
/// event, the CR 120.1 record, the lifelink gain) once the counter event fully
/// settles. Called from the post-replacement funnel after the batch drain
/// retires with no re-park, before outer continuations (matching sync order:
/// each damage target completes before later targets resume). A lifelink gain
/// that parks hands ownership to the pending replacement (mirroring `:1275`),
/// never re-stashing.
pub(crate) fn drain_pending_damage_post_counter(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> DamagePostCounterDrainOutcome {
    let Some(stashed) = state.pending_damage_post_counter.take() else {
        return DamagePostCounterDrainOutcome::Settled;
    };
    let ctx = DamageContext {
        committed_recipient: stashed.committed_recipient,
        ..DamageContext::from(stashed.ctx)
    };
    // CR 120.10: the resume passes the stashed excess, never a recompute.
    match wither_infect_post_counter_core(
        state,
        &ctx,
        &stashed.target,
        stashed.actual_amount,
        stashed.excess,
        stashed.is_combat,
        events,
    ) {
        PostCounterFlow::Paused => DamagePostCounterDrainOutcome::PausedForReplacement,
        PostCounterFlow::Continue {
            primary_amount,
            redirected,
        } => {
            if redirected {
                return DamagePostCounterDrainOutcome::Settled;
            }
            if gain_lifelink_for_damage_leg(
                state,
                ctx.has_lifelink,
                primary_amount + ctx.lifelink_bonus,
                ctx.controller,
                ctx.source_id,
                events,
            ) {
                // CR 616.1: the gaining player must choose which replacement
                // applies first. Nothing was applied for this leg.
                // `state.pending_replacement` is left populated ON PURPOSE —
                // it is the resume's authority, and this leg is deliberately
                // NOT re-stashed (that would gain the life twice) — mirroring
                // `drain_pending_damage_post_loss` above.
                return DamagePostCounterDrainOutcome::PausedForReplacement;
            }
            DamagePostCounterDrainOutcome::Settled
        }
    }
}

/// CR 120.3 + CR 616.1e: Build a one-shot, single-target non-combat `DealDamage`
/// node for a remaining-target damage continuation. The node's `source_id` is set
/// to the original damage-source id so `DamageContext::from_source` reproduces the
/// original source's keywords at resume time; `amount` is captured as `Fixed` so
/// it does not re-resolve against mutated state.
fn build_remaining_damage_node(
    ability: &ResolvedAbility,
    damage_source_id: ObjectId,
    target: TargetRef,
    amount: u32,
) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed {
                value: amount as i32,
            },
            target: TargetFilter::Any,
            damage_source: None,
            // CR 120.4a: every current excess-redirect class member (Flame Spill,
            // Gandalf's Sanction, Ravenous Tyrannosaurus) is single-target, so a
            // remaining-target resume node never carries an outstanding primary
            // hit whose excess still needs redirecting. `None` is correct here;
            // multi-target excess redirect is out of scope for this class.
            excess: None,
        },
        vec![target],
        damage_source_id,
        ability.controller,
    )
}

/// CR 608.2c: who owns the parent's next instruction (`sub_ability`) after a
/// damage instruction returns. Every pause that stashes remaining work stashes
/// the tail at the end of that same chain — remaining recipients first, then
/// the tail — so the stash is its ONE owner and `resolve_ability_chain` must
/// not place it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DamageTail {
    /// The instruction completed, or paused without stashing anything (its
    /// last recipient's replacement continuation is still open): the chain
    /// driver places the tail.
    Caller,
    /// The instruction paused and stashed its remaining work followed by the
    /// tail.
    Stashed,
}

/// CR 608.2c: every instruction that deals damage through the replacement
/// pipeline, including a fight's two directions (CR 701.14a), a parked
/// two-phase batch (`ResumeDamageBatch`, a carrier with no tail rule of its
/// own) and an already-replaced portion — exactly the effects
/// [`resolve_instruction`] dispatches. When one of them returns
/// [`DamageTail::Caller`] with child work pending (its last recipient's
/// substitute raised a prompt, its rider paused, or its batch parked),
/// `resolve_ability_chain` places the tail outside the whole child stack.
pub(crate) fn is_multi_event_damage_instruction(effect: &Effect) -> bool {
    multi_event_damage_resolver(effect).is_some()
}

type DamageInstructionResolver =
    fn(&mut GameState, &ResolvedAbility, &mut Vec<GameEvent>) -> Result<DamageTail, EffectError>;

/// The single list of multi-event damage instructions and their resolvers:
/// every instruction that deals damage through the replacement pipeline,
/// including a fight's two directions (CR 701.14a), a parked two-phase batch
/// (`ResumeDamageBatch`, a carrier with no tail rule of its own) and an
/// already-replaced portion.
fn multi_event_damage_resolver(effect: &Effect) -> Option<DamageInstructionResolver> {
    match effect {
        Effect::DealDamage { .. } => Some(|state, ability, events| {
            resolve_damage(
                state,
                ability,
                RemainingDamageSplice::AfterContinuation,
                events,
            )
        }),
        Effect::DamageAll { .. } => Some(resolve_all_damage),
        Effect::DamageEachPlayer { .. } => Some(resolve_each_player_damage),
        Effect::EachDealsDamageEqualToPower { .. } => Some(resolve_each_deals_power_damage),
        Effect::EachSourceDealsDamage { .. } => Some(resolve_each_source_damage),
        Effect::Fight { .. } => Some(super::fight::resolve_fight_damage),
        Effect::ResumeDamageBatch { .. } => Some(resolve_resume_damage_batch),
        Effect::ApplyPostReplacementDamage { .. } => Some(|state, ability, events| {
            resolve_post_replacement(state, ability, events).map(|()| DamageTail::Caller)
        }),
        _ => None,
    }
}

/// CR 608.2c: resolve one multi-event damage instruction, reporting who owns
/// the parent's tail; `None` when `ability` is not one.
pub(crate) fn resolve_instruction(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Option<Result<DamageTail, EffectError>> {
    multi_event_damage_resolver(&ability.effect).map(|resolve| resolve(state, ability, events))
}

/// CR 120.3 + CR 616.1e: Build a linked sub_ability chain from a sequence of
/// (target, amount) pairs and stash it as `pending_continuation`. If the parent
/// ability has an existing `sub_ability` chain, it is appended to the tail so
/// downstream effects still fire after the batch completes. `damage_source_id`
/// controls which object's keywords/LKI drive each resumed damage event.
///
/// `dealt_before_pause` is the instruction's own events up to the pause, which
/// decide what the stashed tail can learn of its result ([`stashed_tail`]).
fn stash_remaining_damage_chain(
    state: &mut GameState,
    ability: &ResolvedAbility,
    damage_source_id: ObjectId,
    remaining: impl IntoIterator<Item = (TargetRef, u32)>,
    dealt_before_pause: &[RecordedDamageDealt],
) {
    if ability.sub_ability.is_none() && crate::game::effects::is_damage_continuation_node(ability) {
        if let Some(owner) = current_damage_delivery_owner() {
            fold_snapshots_into_stack_awaiting_delivery(state, owner, dealt_before_pause);
        }
    }
    if let Some(head) = remaining_damage_head(
        state,
        ability,
        damage_source_id,
        remaining,
        dealt_before_pause,
    ) {
        append_to_pending_continuation(state, Some(Box::new(head)));
    }
}

/// CR 608.2c + CR 616.1: a rider of this instruction left its prompt standing (Nefarious
/// Lich's exile, Dralnu, Lich Lord's sacrifice), so the instruction's remaining recipients wait
/// behind that answer instead of raising a prompt over it ("If two or more players have to
/// make these choices at the same time, choices are made in APNAP order."). Each remaining
/// portion keeps its own damage source (CR 120.1). They wait beneath
/// the paused rider's frames, the child stack raised since `boundary` (captured as the
/// instruction began), and ahead of the spell's later instructions, which the chain parks
/// beneath them. Each recipient waits in its own frame, so a rider one of them pauses waits
/// beneath that recipient's frame and ahead of the next recipient's. The instruction's
/// `EffectResolved` follows the last. `false` when no recipient is left.
fn park_recipients_behind_paused_rider(
    state: &mut GameState,
    ability: &ResolvedAbility,
    remaining: impl IntoIterator<Item = (ObjectId, TargetRef, u32)>,
    boundary: ChildStackDepth,
) -> Result<bool, EffectError> {
    let nodes: Vec<ResolvedAbility> = remaining
        .into_iter()
        .filter_map(|(damage_source_id, target, amount)| {
            remaining_damage_chain(
                state,
                ability,
                damage_source_id,
                std::iter::once((target, amount)),
            )
        })
        .collect();
    park_portions_behind_paused_rider(state, ability, nodes, boundary)
}

/// [`park_recipients_behind_paused_rider`] for portions already built: a two-phase batch's
/// already-replaced portions (`ApplyPostReplacementDamage`) as well as its raw ones.
fn park_portions_behind_paused_rider(
    state: &mut GameState,
    ability: &ResolvedAbility,
    nodes: Vec<ResolvedAbility>,
    boundary: ChildStackDepth,
) -> Result<bool, EffectError> {
    let last = nodes.len().checked_sub(1);
    for (index, node) in nodes.into_iter().enumerate() {
        let mut pending = PendingContinuation::new(Box::new(node), state);
        if Some(index) == last {
            pending.parent_kind = Some(EffectKind::from(&ability.effect));
        }
        // Each insert lands beneath the frames already parked here, so the first portion
        // stays on top.
        state
            .insert_ability_continuation_parent_at_child_boundary(pending, boundary)
            .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
    }
    Ok(last.is_some())
}

/// One portion of a two-phase damage batch before its replacement (CR 120.4b): already
/// through the pre-replacement gate, or not yet.
#[expect(
    clippy::large_enum_variant,
    reason = "portions already live in a Vec; keep the gated event inline to avoid a heap allocation per portion"
)]
enum BatchPortion {
    Gated {
        ctx: DamageContext,
        event: ProposedEvent,
    },
    Ungated {
        ctx: DamageContext,
        target: TargetRef,
        amount: u32,
    },
}

impl BatchPortion {
    /// CR 120.1: the portion's own source, recipient and amount, as a parked batch keeps it.
    fn raw(&self) -> Option<RawDamagePortion> {
        match self {
            BatchPortion::Gated {
                event:
                    ProposedEvent::Damage {
                        source_id,
                        target,
                        amount,
                        ..
                    },
                ..
            } => Some(RawDamagePortion {
                source: *source_id,
                target: target.clone(),
                amount: *amount,
            }),
            BatchPortion::Gated { .. } => None,
            BatchPortion::Ungated {
                ctx,
                target,
                amount,
            } => Some(RawDamagePortion {
                source: ctx.source_id,
                target: target.clone(),
                amount: *amount,
            }),
        }
    }
}

/// CR 120.4b + CR 120.4c + CR 608.2c: run a two-phase damage batch, each source to its
/// recipient (Rakdos Charm's "Each creature deals 1 damage to its controller.", Master of the
/// Wild Hunt's Wolves). Every portion goes through replacement and prevention first ("as
/// modified by replacement and prevention effects that interact with damage"), then every
/// survivor is delivered and processed into its results, and the instruction's
/// `EffectResolved` (`kind`) follows the last. When a player's answer is needed (a rider's
/// prompt or a CR 616.1 order choice in replacement, a choice in delivery) the rest of the batch
/// is parked as one `Effect::ResumeDamageBatch` that resumes here, so the phases keep their
/// order through every pause.
///
/// CR 608.2c: reports who places the instruction's tail (`DamageTail`): the park decides it,
/// and completion leaves it to the chain.
fn run_damage_batch(
    state: &mut GameState,
    ability: &ResolvedAbility,
    kind: EffectKind,
    replaced: Vec<(DamageContext, ProposedEvent)>,
    portions: Vec<BatchPortion>,
    parked: ParkedDamageBatch,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    // CR 104.4a: this batch owns how an effect-stated loss settles while it runs; an enclosing
    // batch's answer is restored when it returns.
    let enclosing = state.damage_event_losses.replace(EventLosses::Immediate);
    // CR 615.13: so does its prevention tally (opened in Phase B); a batch nested in this one
    // (a rider's damage) aggregates on its own, and the enclosing tally is restored.
    let enclosing_tally = state.combat_prevention_tally.take();
    let result = run_damage_batch_phases(state, ability, kind, replaced, portions, parked, events);
    state.combat_prevention_tally = enclosing_tally;
    state.damage_event_losses = enclosing;
    result
}

/// CR 615.13: open a noncombat batch's prevention tally on what it has prevented so far.
fn open_batch_prevention_tally(state: &mut GameState, entries: &[PreventedDamageEntry]) {
    state.combat_prevention_tally = Some(tally_map_from_record_entries(entries));
}

/// CR 615.13: close the batch's prevention tally, as the entries a park carries or the
/// publication fires.
fn take_batch_prevention_tally(state: &mut GameState) -> Vec<PreventedDamageEntry> {
    state
        .combat_prevention_tally
        .take()
        .map(crate::game::combat_damage::sorted_prevention_entries)
        .unwrap_or_default()
}

/// CR 615.13: fold parked entries back into a live tally, summing duplicate pairs. A resumed
/// batch re-accumulates onto its parked prefix through this.
pub(crate) fn tally_map_from_record_entries(
    entries: &[PreventedDamageEntry],
) -> CombatPreventionTally {
    let mut map = CombatPreventionTally::new();
    for entry in entries {
        let prevented = crate::types::game_state::PreventedDamage {
            amount: entry.amount,
            damage_source: entry.damage_source,
            runtime_execute: entry.runtime_execute,
            hits: DisplayOnly::new(prevented_shares(entry.hits.get())),
            is_combat: entry.is_combat,
        };
        match map.entry((entry.key, entry.recipient.clone())) {
            std::collections::hash_map::Entry::Occupied(mut previous) => {
                previous.get_mut().merge(prevented)
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(prevented);
            }
        }
    }
    map
}

/// CR 608.2f + CR 700.1: the parked run includes whole-instance applications
/// since the instruction began. Restore that copy for every re-entry.
fn damage_resume_parts(ability: &ResolvedAbility) -> (ResolvedAbility, ParkedDamageBatch) {
    let mut owner = ability.clone();
    let parked = *owner.context.parked_damage_batch.take().unwrap_or_default();
    if let Some(run) = &parked.joined_damage_run {
        owner.context.joined_damage_run = Some(run.clone());
    }
    (owner, parked)
}

/// CR 120.4b + CR 615.12: even read-only discovery needs the instruction's
/// rider policy. Only scratch discovery starts without the owner's held riders.
fn open_damage_replacements(
    state: &mut GameState,
    result: Option<DamageInstructionResult>,
    held: Vec<HeldBatchRider>,
    consult: Option<DamageIntercept>,
) {
    if let Some(ledger) = state.damage_batch_ledger.as_mut() {
        ledger.held_riders = Some(held);
        ledger.split_portions = Some(Vec::new());
        ledger.damage_instruction_result = result;
        ledger.consult = consult;
    }
}

pub(in crate::game) fn damage_recipient_pin(
    state: &GameState,
    target: &TargetRef,
) -> Option<ObjectIncarnationRef> {
    match target {
        TargetRef::Player(_) => None,
        TargetRef::Object(id) => state.objects.get(id).map(ObjectIncarnationRef::from_object),
    }
}

/// CR 614.5 + CR 614.9: give each admitted hit its own identity, even if
/// several arrive at the same recipient. Only a split child gets a new id.
pub(in crate::game) fn admit_damage(
    state: &GameState,
    consult: &mut DamageConsult,
    target: &TargetRef,
) -> Result<DamageOccurrence, EffectError> {
    let id = consult.next_id;
    consult.next_id = id
        .checked_add(1)
        .ok_or_else(|| EffectError::InvalidParam("damage occurrence id overflow".into()))?;
    Ok(DamageOccurrence {
        id,
        origin: target.clone(),
        additional_origins: Vec::new(),
        via: Vec::new(),
        recipient: damage_recipient_pin(state, target),
    })
}

/// CR 400.7 + CR 800.4a: a departed recipient's new incarnation cannot
/// inherit its old proposal.
pub(in crate::game) fn live_damage_leg(state: &GameState, leg: &DeferredDamageChoice) -> bool {
    leg.amount > 0
        && recipient_present(state, &leg.target)
        && leg
            .occurrence
            .as_ref()
            .is_none_or(|hit| hit.recipient == damage_recipient_pin(state, &leg.target))
}

/// CR 614.9: an ordinary redirect may have moved this event before the
/// pipeline found another question. Record its route while both proposals
/// are still available. Capped children already carry their parent's route.
pub(in crate::game) fn follow_damage_redirect(
    state: &GameState,
    occurrence: &mut DamageOccurrence,
    previous: &ProposedEvent,
) {
    let (
        ProposedEvent::Damage {
            target: from,
            applied: prior,
            ..
        },
        Some(ProposedEvent::Damage {
            target, applied, ..
        }),
    ) = (
        previous,
        state
            .pending_replacement
            .as_ref()
            .map(|pending| &pending.proposed),
    )
    else {
        return;
    };
    if target == from {
        return;
    }
    occurrence.recipient = damage_recipient_pin(state, target);
    let mut redirects: Vec<_> = applied
        .difference(prior)
        .map(|key| key.as_replacement_id())
        .filter(|rid| {
            matches!(
                replacement::shield_kind_for_rid(state, *rid),
                Some(crate::types::ability::ShieldKind::Redirection { .. })
            )
        })
        .collect();
    redirects.sort_unstable_by_key(|rid| (rid.source, rid.index));
    occurrence.via.extend(redirects);
}

pub(in crate::game) fn damage_leg_index(
    legs: &[DeferredDamageChoice],
    id: u32,
) -> Result<usize, EffectError> {
    legs.iter()
        .position(|leg| leg.occurrence.as_ref().is_some_and(|hit| hit.id == id))
        .ok_or_else(|| EffectError::InvalidParam("missing damage occurrence".into()))
}

/// CR 616.1f: a selected redirect owns the next application, even when it
/// still needs shares. A fresh order must never replace that allocation.
pub(in crate::game) fn next_damage_decision(
    state: &GameState,
    legs: &[DeferredDamageChoice],
    consult: &mut DamageConsult,
) -> Result<Option<DamageDecision>, EffectError> {
    match consult.decision.take() {
        Some(DamageDecision::Selected(chosen)) if chosen.destination.is_some() => {
            if let Some(decision) = replacement::damage_decision(state, legs, Some(&chosen))? {
                return Ok(Some(decision));
            }
        }
        Some(input @ (DamageDecision::Assigned { .. } | DamageDecision::Selected(_))) => {
            return Ok(Some(input));
        }
        Some(DamageDecision::Order { .. } | DamageDecision::Allocate { .. }) => {
            return Err(EffectError::InvalidParam(
                "unanswered damage decision".into(),
            ));
        }
        None => {}
    }
    replacement::damage_decision(state, legs, None)
}

/// CR 616.1: a local answer (including a remembered pick) may select the
/// intercepted shield. Save its unspent operation and leg-local replay tail.
pub(in crate::game) fn take_damage_intercept(state: &mut GameState) -> Option<DamageIntercept> {
    let ledger = state.damage_batch_ledger.as_mut()?;
    ledger.consult.as_ref()?;
    ledger.consult.replace(DamageIntercept::Collect)
}

/// CR 616.1f: scan only this prefix, in its existing order. A swap removal
/// at the end of the prefix can move only a previously scanned leg, so new
/// questions stay outside the scan until the next operation.
fn begin_damage_rescan(legs: &mut [DeferredDamageChoice]) -> usize {
    legs.reverse();
    legs.len()
}

/// CR 616.1f: collect a new or changed proposal, ask an ordinary question,
/// replay a local order, or apply a single operation selected across legs.
enum DamageStep {
    Collect,
    Ask,
    Local,
    Apply(DamageOperation),
}

/// The phases of [`run_damage_batch`].
fn run_damage_batch_phases(
    state: &mut GameState,
    ability: &ResolvedAbility,
    kind: EffectKind,
    mut replaced: Vec<(DamageContext, ProposedEvent)>,
    portions: Vec<BatchPortion>,
    parked: ParkedDamageBatch,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let ParkedDamageBatch {
        mut redirect,
        mut deferred,
        held,
        split,
        outcomes,
        prevention_tally,
        mut schedule,
        awaited_context: _,
        mut lifelink,
        joined_damage_run: _,
        pending_rider_choices,
    } = parked;
    // CR 614.9: older saves kept ordinary waiting portions in `remaining` and
    // only capped children in `split`. New ordinary queued portions have context.
    // Restore the split before a child's damage gate can drop it.
    if split.iter().any(|portion| portion.context.is_none()) {
        schedule.split = DamageBatchSplit::Split;
    }
    let mut split = prepare_queued_portions(state, ability.controller, split);
    // CR 104.1: "A game ends immediately when a player wins": a batch resumed after the game
    // ended has nothing left to replace, deal or complete.
    if state.game_end.is_some() {
        return Ok(DamageTail::Caller);
    }
    let boundary = state.resolution_stack.capture_child_boundary();
    // CR 615.13 + CR 120.3: a prevention effect applying to the batch's simultaneous damage is
    // one application, so Phase B accumulates what each shield prevents for each recipient
    // instead of publishing it per portion. A resumed batch reopens the tally it parked.
    open_batch_prevention_tally(state, &prevention_tally);
    // CR 614.6 + CR 615.5 + CR 616.1: while the batch settles its original replacement choices,
    // a replacement's action or rider is held in the batch's ledger, not run between them.
    let hits = portions.iter().filter_map(|portion| {
        let (BatchPortion::Gated { ctx, .. } | BatchPortion::Ungated { ctx, .. }) = portion;
        let hit = portion.raw()?;
        Some((hit.source, ctx.source_incarnation, hit.target))
    });
    if redirect.is_none() && replacement::damage_batch_needs_consult(state, hits) {
        redirect = Some(Box::default());
    }
    open_damage_replacements(
        state,
        ability.context.direct_damage_result.clone(),
        held,
        redirect.as_ref().map(|_| DamageIntercept::Collect),
    );
    // CR 616.1f: rescan a saved prefix once, never the questions just
    // appended by that scan. A validated answer is already at this boundary.
    deferred.retain(|leg| live_damage_leg(state, leg));
    let mut rescan = if redirect.as_ref().is_some_and(|owner| {
        owner.decision.is_none()
            || deferred
                .iter()
                .any(|leg| leg.occurrence.is_none() || leg.context.is_none())
    }) {
        begin_damage_rescan(&mut deferred)
    } else {
        0
    };
    let order = crate::game::players::apnap_order(state);
    let mut portions: std::collections::VecDeque<BatchPortion> =
        in_apnap_order(state, portions).into();
    // CR 615.7 + CR 616.1: portions waiting for an outstanding choice whose shield they would
    // otherwise spend first (`replacement::damage_event_shares_spendable_shield`).
    let mut waiting: std::collections::VecDeque<(DamageContext, ProposedEvent)> =
        std::collections::VecDeque::new();
    // Phase B: replacement (CR 120.4b + CR 614 + CR 615). CR 616.1 + CR 101.4: every portion
    // is first carried through its automatic replacements (a sole Pariah's redirect) up to the
    // choice it needs, which waits in `deferred`; only then is a choice asked, the outstanding
    // one whose player comes first in APNAP order. So who chooses is known for every portion
    // before anyone is asked.
    loop {
        // CR 614.9: a capped redirect's split-off part (`SplitDamagePortion`) is a portion too,
        // carried through its automatic replacements before any choice is asked.
        let next = portions.pop_front().or_else(|| split.pop_front());
        let mut step = DamageStep::Collect;
        let (portion, parked_choice) = if let Some(portion) = next {
            (portion, None)
        } else if rescan > 0 {
            rescan -= 1;
            let leg = deferred.swap_remove(rescan);
            (deferred_portion(state, ability, &leg), Some(leg))
        } else {
            // CR 615.7 + CR 616.1: a previous pick can free a waiting leg.
            // Carry it through its automatic changes before counting members.
            if redirect.is_some() {
                if let Some(index) = waiting.iter().position(|(_, event)| {
                    !shield_is_still_choosable(state, event, &deferred, &portions, &split)
                }) {
                    let (ctx, event) = waiting.remove(index).expect("located waiting damage");
                    portions.push_back(BatchPortion::Gated { ctx, event });
                    continue;
                }
            }
            let mut selected_index = None;
            if let Some(consult) = redirect.as_mut() {
                deferred.sort_by_key(|leg| leg.occurrence.as_ref().map(|hit| hit.id));
                match next_damage_decision(state, &deferred, consult)? {
                    Some(DamageDecision::Assigned { chosen, shares }) => {
                        replacement::commit_redirect(
                            state,
                            &mut deferred,
                            consult,
                            &chosen,
                            &shares,
                        )?;
                        schedule.split = DamageBatchSplit::Split;
                        // CR 614.5 + CR 616.2: children are gated and retain
                        // their own histories. No delivery until all settle.
                        rescan = begin_damage_rescan(&mut deferred);
                        continue;
                    }
                    Some(DamageDecision::Selected(chosen)) => {
                        if !replacement::commit_group_prevention(
                            state,
                            &mut deferred,
                            &chosen,
                            events,
                        )?
                        .is_empty()
                        {
                            // CR 614.9 + CR 120.4b: a whole redirect can also
                            // bring separate portions together for delivery.
                            if chosen.destination.is_some() {
                                schedule.split = DamageBatchSplit::Split;
                            }
                            // CR 120.8 + CR 616.1f: retire prevented damage
                            // before rediscovering any surviving member.
                            deferred.retain(|leg| leg.amount > 0);
                            rescan = begin_damage_rescan(&mut deferred);
                            continue;
                        }
                        selected_index = Some(damage_leg_index(&deferred, chosen.occurrence)?);
                        step = DamageStep::Apply(chosen);
                    }
                    Some(
                        decision @ (DamageDecision::Order { .. } | DamageDecision::Allocate { .. }),
                    ) => {
                        if let Some(id) =
                            replacement::local_damage_order(state, &deferred, &decision)
                        {
                            selected_index = Some(damage_leg_index(&deferred, id)?);
                            step = DamageStep::Local;
                        } else {
                            let prompt =
                                replacement::damage_decision_prompt(state, &deferred, &decision)?;
                            consult.decision = Some(decision);
                            state.set_waiting_for(prompt);
                            let held = take_held_riders(state);
                            let prevention_tally = take_batch_prevention_tally(state);
                            return park_damage_batch(
                                state,
                                ability,
                                kind,
                                &replaced,
                                Vec::new(),
                                None,
                                ParkedDamageBatch {
                                    redirect,
                                    deferred,
                                    held,
                                    split: park_waiting(portions, waiting, split),
                                    outcomes,
                                    prevention_tally,
                                    schedule,
                                    lifelink,
                                    pending_rider_choices,
                                    ..ParkedDamageBatch::default()
                                },
                                boundary,
                                &[],
                            );
                        }
                    }
                    None => {}
                }
            }
            #[expect(clippy::disallowed_methods, reason = "player order rank")]
            let index = selected_index.or_else(|| {
                deferred
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, choice)| player_rank(&order, choice.chooser))
                    .map(|(index, _)| index)
            });
            if let Some(index) = index {
                if selected_index.is_none() {
                    step = DamageStep::Ask;
                }
                let leg = deferred.remove(index);
                (deferred_portion(state, ability, &leg), Some(leg))
            } else if let Some((ctx, event)) = waiting.pop_front() {
                (BatchPortion::Gated { ctx, event }, None)
            } else {
                break;
            }
        };
        // CR 800.4a: damage to a player who left the game, or to an object that is gone, is not
        // dealt; the batch goes on for the rest.
        if portion
            .raw()
            .is_some_and(|raw| !recipient_present(state, &raw.target))
        {
            continue;
        }
        let (ctx, proposed) = match portion {
            BatchPortion::Gated { ctx, event } => (ctx, event),
            BatchPortion::Ungated {
                ctx,
                target,
                amount,
            } => {
                // CR 120.8 / CR 702.16: the per-portion pre-replacement gate.
                // CR 702.16e + CR 615.13 (Matt F4, R14-MED): protections propose
                // into the pipeline, whose applier joins the live batch tally.
                let proposed =
                    match pre_replacement_damage_gate(state, &ctx, &target, amount, false) {
                        DamageGateOutcome::Proposed(proposed) => proposed,
                        DamageGateOutcome::Gated => continue,
                    };
                (ctx, proposed)
            }
        };
        // CR 615.7 + CR 616.1: the player chooses which damage a shield prevents. A portion that
        // would spend a limited shield (Mending Hands' "the next 4 damage") on its own waits while
        // a choice could still pick that shield for another portion of the batch: a choice
        // already outstanding, or a portion still to be replaced that will ask one.
        if parked_choice.is_none()
            && shield_is_still_choosable(state, &proposed, &deferred, &portions, &split)
        {
            waiting.push_back((ctx, proposed));
            continue;
        }
        let mut occurrence = parked_choice
            .as_ref()
            .and_then(|leg| leg.occurrence.clone());
        if let (Some(consult), ProposedEvent::Damage { target, .. }) = (&mut redirect, &proposed) {
            if occurrence.is_none() {
                occurrence = Some(admit_damage(state, consult, target)?);
            }
        }
        let before = occurrence.as_ref().map(|_| proposed.clone());
        let depth = parked_choice.as_ref().map(|leg| leg.depth);
        let result = match (&step, parked_choice) {
            (DamageStep::Local, Some(leg)) => {
                replacement::resume_local_damage_order(state, &leg, events)
            }
            (DamageStep::Apply(chosen), Some(leg)) => {
                replacement::choose_damage_operation(state, &leg, chosen, events)
            }
            (_, Some(choice)) => replacement::repropose_deferred_damage(
                state,
                proposed,
                choice.depth,
                choice.auto_choice_tail,
                events,
            ),
            (_, None) => replacement::replace_event(state, proposed, events),
        };
        let intercept = take_damage_intercept(state);
        if matches!(step, DamageStep::Apply(_)) {
            // CR 616.2: applying a competing operation can release a
            // sibling or change its tier. Its own result is already current.
            rescan = begin_damage_rescan(&mut deferred);
        }
        let children = take_split_portions(state, Some(&ctx.named_source()));
        if !children.is_empty() {
            schedule.split = DamageBatchSplit::Split;
        }
        split.extend(prepare_queued_portions(state, ability.controller, children));
        // CR 104.1: a replacement that ended the game (Nefarious Lich's "If you can't, you lose
        // the game") ends the batch: nothing later is replaced or dealt.
        if state.game_end.is_some() {
            return Ok(DamageTail::Caller);
        }
        match result {
            ReplacementResult::Execute(event) => replaced.push((ctx, event)),
            ReplacementResult::Prevented => {
                // CR 615.5: a prevention rider resolves immediately afterward.
                if state.has_post_replacement_drain() {
                    crate::game::replacement::drain_damage_rider(state, events);
                }
                // CR 104.1: so does a rider that ended it.
                if state.game_end.is_some() {
                    return Ok(DamageTail::Caller);
                }
                // CR 608.2c + CR 616.1: a rider that left its prompt standing holds the rest of
                // the batch behind its answer.
                if replacement::damage_batch_has_paused_rider(state) {
                    let remaining = park_waiting(portions, waiting, split);
                    let held = take_held_riders(state);
                    let prevention_tally = take_batch_prevention_tally(state);
                    return park_damage_batch(
                        state,
                        ability,
                        kind,
                        &replaced,
                        Vec::new(),
                        None,
                        ParkedDamageBatch {
                            redirect,
                            deferred,
                            held,
                            split: remaining,
                            lifelink,
                            pending_rider_choices,
                            outcomes,
                            prevention_tally,
                            schedule,
                            ..ParkedDamageBatch::default()
                        },
                        boundary,
                        &[],
                    );
                }
            }
            ReplacementResult::NeedsChoice(player) => {
                // CR 400.7: also records the incarnation that dealt the damage.
                park_damage_context(state, &ctx);
                if let (Some(hit), Some(previous)) = (&mut occurrence, &before) {
                    follow_damage_redirect(state, hit, previous);
                }
                // CR 616.1e + CR 101.4d: a changed proposal competes anew.
                // The selected optional's actual accept/decline prompt retains
                // its full pending record, including the other ordering peers.
                let collect = match step {
                    DamageStep::Collect => true,
                    DamageStep::Ask if redirect.is_none() => false,
                    DamageStep::Apply(_) => state
                        .pending_replacement
                        .as_ref()
                        .is_some_and(|pending| !pending.is_optional),
                    DamageStep::Local | DamageStep::Ask => {
                        state.pending_replacement.as_ref().is_some_and(|pending| {
                            !pending.is_optional && Some(pending.depth) != depth
                        })
                    }
                };
                if let Some(DamageIntercept::Prevention(rid, branch)) = intercept {
                    commit_prevention_answer(
                        state,
                        &mut deferred,
                        occurrence,
                        Some(ctx.named_source()),
                        rid,
                        branch,
                        events,
                    )?;
                    rescan = begin_damage_rescan(&mut deferred);
                    continue;
                }
                if collect || matches!(intercept, Some(DamageIntercept::Picked(..))) {
                    if let Some(mut leg) =
                        take_pending_damage_choice(state, player, Some(ctx.named_source()))
                    {
                        leg.occurrence = occurrence.take();
                        if let (Some(consult), Some(DamageIntercept::Picked(rid, tail))) =
                            (&mut redirect, intercept)
                        {
                            leg.auto_choice_tail = tail;
                            consult.decision =
                                replacement::picked_damage_operation(state, &leg, rid)
                                    .map(DamageDecision::Selected);
                        }
                        deferred.push(leg);
                        continue;
                    }
                }
                if let Some(consult) = &mut redirect {
                    consult.awaited = occurrence;
                }
                // CR 616.1e: this portion's replacements need an order. The answer hands its
                // replaced event back to the parked batch (`return_answered_portion_to_batch`),
                // which finishes the other portions' replacement before any delivery.
                state.set_waiting_for(replacement::replacement_choice_waiting_for(player, state));
                let remaining = park_waiting(portions, waiting, split);
                let awaiting = state
                    .pending_replacement
                    .as_ref()
                    .and_then(|pending| damage_portion_raw(&pending.proposed));
                let held = take_held_riders(state);
                let prevention_tally = take_batch_prevention_tally(state);
                return park_damage_batch(
                    state,
                    ability,
                    kind,
                    &replaced,
                    Vec::new(),
                    awaiting,
                    ParkedDamageBatch {
                        redirect,
                        deferred,
                        held,
                        split: remaining,
                        pending_rider_choices,
                        outcomes,
                        prevention_tally,
                        schedule,
                        awaited_context: Some(ctx.named_source()),
                        lifelink,
                        ..ParkedDamageBatch::default()
                    },
                    boundary,
                    &[],
                );
            }
        }
    }
    // CR 616.1: every original damage replacement choice is made.
    let mut held = take_held_riders(state);
    if held.iter().any(is_unpreventable_counter_removal) {
        schedule.pause_observers = DamagePauseObservers::All;
    }
    if let Some(ledger) = state.damage_batch_ledger.as_mut() {
        ledger.split_portions = None;
        ledger.consult = None;
    }
    // CR 615.13 + CR 614.6: the tally stays open through delivery and the substitution actions,
    // which are the modified event itself (Jade Monolith's "that source deals that damage to you
    // instead"), and closes before the prevention riders that follow the event (CR 615.5).
    // CR 104.4a + CR 614.6 + CR 120.4: the damage and the substitution actions are one
    // simultaneous event, so a player who loses to an effect in it (a lifelink gain drawn into
    // Laboratory Maniac's win, Nefarious Lich's "If you can't, you lose the game") is recorded and
    // eliminated with the event's other losers when it ends (`elimination::lose_by_effect`).
    state.damage_event_losses = Some(EventLosses::Recording(outcomes.unwrap_or_default()));
    // Phase C: delivery (CR 120.4c). A delivery that waits on a choice (a lifelink gain's
    // replacements) parks the survivors after it; the parked batch still owns the completion.
    let dealing_from = damage_delivery_mark();
    let delivery_events_start = events.len();
    let park_delivery = |state: &mut GameState,
                         remainder: &[(DamageContext, ProposedEvent)],
                         mut parked: ParkedDamageBatch,
                         events: &mut Vec<GameEvent>| {
        // CR 614.6 + CR 603.10: a result choice can split delivery across
        // actions while the chosen sacrifices are still part of this event.
        if let Some(pending) = &mut parked.pending_rider_choices {
            pending
                .deferred_events
                .extend(events.drain(delivery_events_start..));
        }
        let observers = parked.schedule.pause_observers;
        let result = park_damage_batch(
            state,
            ability,
            kind,
            remainder,
            Vec::new(),
            None,
            parked,
            boundary,
            &damage_deliveries_since(dealing_from),
        )?;
        // CR 120.4b + CR 603.2: the next choice runs with a new action event buffer.
        crate::game::engine_replacement::defer_damage_chain_observers_at_pause(
            state,
            observers,
            events,
            delivery_events_start,
        );
        Ok(result)
    };
    // CR 101.4 + CR 614.6 + CR 603.10: gather the sacrifice choices before
    // delivering any damage. A prompt ends the action's observer scan, but
    // the damage and the chosen departures must share one post-event board.
    held.sort_by_key(|rider| (rider.timing, player_rank(&order, rider.authority)));
    let mut pending_rider_choices =
        pending_rider_choices.or_else(|| prepare_pending_damage_rider_choices(state, &mut held));
    if let Some(prompt) = pending_rider_choices
        .as_deref()
        .and_then(damage_rider_prompt)
    {
        state.set_waiting_for(prompt);
        let outcomes = take_event_outcomes(state);
        let prevention_tally = take_batch_prevention_tally(state);
        return park_delivery(
            state,
            &replaced,
            ParkedDamageBatch {
                held,
                outcomes,
                prevention_tally,
                schedule,
                lifelink,
                pending_rider_choices,
                ..ParkedDamageBatch::default()
            },
            events,
        );
    }
    // CR 603.2c + CR 614.6: restore the earlier deliveries inside this
    // span so another pause transfers them to the next owner exactly once.
    if let Some(pending) = &mut pending_rider_choices {
        events.append(&mut pending.deferred_events);
    }
    let legacy_credit = match &mut schedule.origin {
        DamageBatchOrigin::InternalDamage { lifelink_credit } => lifelink_credit.take(),
        DamageBatchOrigin::BatchInstruction | DamageBatchOrigin::IndividualDamageInstruction => {
            None
        }
    };
    if lifelink.is_none() && (schedule.split == DamageBatchSplit::Split || legacy_credit.is_some())
    {
        lifelink = Some(commit_split_damage(state, &mut replaced, legacy_credit));
    }
    let attribution = if matches!(schedule.origin, DamageBatchOrigin::InternalDamage { .. })
        || legacy_damage_portion(ability)
        || matches!(ability.effect, Effect::ResumeDamageBatch { .. })
    {
        DamageAttribution::Unnamed
    } else {
        DamageAttribution::for_resolution(state, ability)
    };
    // CR 120.4b + CR 120.4c + CR 120.3f: joining results for one gain
    // doesn't partition a hit. Read in the committed, merged delivery order.
    let mut dealers = if (lifelink.is_some() || replaced.len() > 1)
        && state
            .damage_batch_ledger
            .as_ref()
            .is_some_and(|ledger| ledger.damage_partition == DamageBatchSplit::Intact)
    {
        attribution.read_batch(
            state,
            replaced.iter().map(|(ctx, event)| {
                let hit = (!ctx.guarantees_player_poison()).then_some(event);
                (ctx.controller, hit)
            }),
        )
    } else {
        ShownDamageDealers::default()
    };
    let mut single = attribution.for_recipients(state, 1);
    for (index, (ctx, event)) in replaced.iter().enumerate() {
        if let Some(results) = &mut lifelink {
            let remaining = &replaced[index..];
            if stage_split_gains_before_result(state, remaining, results, &mut dealers, events) {
                if state.game_end.is_some() {
                    return Ok(DamageTail::Caller);
                }
                let outcomes = take_event_outcomes(state);
                let prevention_tally = take_batch_prevention_tally(state);
                return park_delivery(
                    state,
                    remaining,
                    ParkedDamageBatch {
                        held,
                        outcomes,
                        prevention_tally,
                        schedule,
                        lifelink,
                        pending_rider_choices,
                        ..ParkedDamageBatch::default()
                    },
                    events,
                );
            }
        } else if let ProposedEvent::Damage { target, .. } = event {
            if !recipient_present(state, target) {
                continue;
            }
        }
        let before = state.resolution_stack.last_post_replacement_frame_id();
        let dealer = dealers.get(index);
        let delivered = if lifelink.is_some() {
            apply_committed_split_damage(state, ctx, event, dealer, events)
        } else {
            let dealer = if replaced.len() == 1 {
                single.dealer(state, event, ctx)
            } else {
                dealer.map(DamageNoteDealer::Shown)
            };
            apply_damage_after_replacement_with_dealer(state, ctx, event, false, dealer, events)
        };
        if state.resolution_stack.last_post_replacement_frame_id() != before {
            dealers.clear();
        }
        // CR 104.1: a delivery that ended the game ends the batch.
        if state.game_end.is_some() {
            return Ok(DamageTail::Caller);
        }
        if matches!(delivered, DamageResult::NeedsChoice) {
            let outcomes = take_event_outcomes(state);
            let prevention_tally = take_batch_prevention_tally(state);
            return park_delivery(
                state,
                &replaced[index + 1..],
                ParkedDamageBatch {
                    held,
                    outcomes,
                    prevention_tally,
                    schedule,
                    lifelink,
                    pending_rider_choices,
                    ..ParkedDamageBatch::default()
                },
                events,
            );
        }
    }
    if let Some(results) = &mut lifelink {
        if stage_split_gains_before_result(state, &[], results, &mut dealers, events) {
            if state.game_end.is_some() {
                return Ok(DamageTail::Caller);
            }
            let outcomes = take_event_outcomes(state);
            let prevention_tally = take_batch_prevention_tally(state);
            return park_delivery(
                state,
                &[],
                ParkedDamageBatch {
                    held,
                    outcomes,
                    prevention_tally,
                    schedule,
                    lifelink,
                    pending_rider_choices,
                    ..ParkedDamageBatch::default()
                },
                events,
            );
        }
        // A later result choice may have outlived the player who was to gain.
        for gain in std::mem::take(&mut results.staged) {
            if !crate::game::players::is_alive(state, gain.controller) {
                continue;
            }
            super::life::apply_life_gain_after_replacement(
                state,
                ProposedEvent::LifeGain {
                    player_id: gain.controller,
                    amount: gain.amount,
                    applied: HashSet::new(),
                    damage_source: gain.damage_source,
                },
                events,
            );
        }
    }
    // Phase D: the held work, after the damage. CR 614.6: a substitution's action is the
    // modified event (Dralnu, Lich Lord's sacrifice), so the substitution actions come first, in
    // the event; CR 615.5: a prevention's additional effect follows "immediately afterward"
    // (Test of Faith's counters), once the event has settled. Within each, CR 101.4: APNAP order
    // of the affected player.
    if let Some(pending) = pending_rider_choices {
        match perform_damage_rider_sacrifices(
            state,
            ability.source_id,
            ability.controller,
            *pending,
            delivery_events_start,
            events,
        )? {
            super::PendingPlayerScopeSacrificeOutcome::WaitingForNextChoice => {
                unreachable!("all damage rider choices were collected before delivery")
            }
            super::PendingPlayerScopeSacrificeOutcome::PausedForReplacement => {
                // CR 603.10 + CR 614.6: a nested replacement keeps the damage
                // with the sacrifice collector until the entire event settles.
                state
                    .pending_player_scope_sacrifice_choice
                    .as_mut()
                    .expect("a paused sacrifice owns its deferred events")
                    .completion
                    .deferred_events
                    .splice(..0, events.drain(delivery_events_start..));
                let outcomes = take_event_outcomes(state);
                let prevention_tally = take_batch_prevention_tally(state);
                return park_delivery(
                    state,
                    &[],
                    ParkedDamageBatch {
                        held,
                        outcomes,
                        prevention_tally,
                        schedule,
                        ..ParkedDamageBatch::default()
                    },
                    events,
                );
            }
            super::PendingPlayerScopeSacrificeOutcome::Completed { .. } => {}
        }
    }
    let mut held = std::collections::VecDeque::from(held);
    // CR 614.6 + CR 615.5: substitutions are part of the damage. Close the
    // tally and settle losses before either kind of prevention follow-up.
    let mut prevention: Option<Vec<PreventedDamageEntry>> = None;
    loop {
        let next = held.front();
        let after_event = next.is_none_or(|rider| rider.timing == RiderTiming::AfterEvent);
        if after_event && prevention.is_none() {
            let entries = take_batch_prevention_tally(state);
            if settle_event_losses(state, events) {
                return Ok(DamageTail::Caller);
            }
            prevention = Some(crate::game::combat_damage::order_prevention_riders(
                state, entries,
            ));
        }
        // CR 101.4 + CR 616.1: compare the two queues before taking either
        // rider. A pause must retain the other queue's front for the answer.
        let damage_batch_id = state.current_damage_batch_id();
        let outcome = prevention.as_mut().and_then(|entries| {
            crate::game::combat_damage::drain_prevention_prefix(
                state,
                entries,
                next.map(|rider| rider.authority),
                schedule.origin,
                damage_batch_id,
                events,
            )
        });
        let rider_paused = if let Some(outcome) = outcome {
            matches!(
                outcome,
                crate::game::combat_damage::BatchRiderDrainOutcome::Paused { .. }
            )
        } else if let Some(rider) = held.pop_front() {
            if is_unpreventable_counter_removal(&rider) {
                matches!(
                    replacement::drain_held_unpreventable_damage_rider(state, rider, events),
                    replacement::DamageRiderDrain::Paused { .. }
                )
            } else {
                state
                    .install_post_replacement_drain(rider.drain, ResidentDrainPolicy::KeepResident);
                replacement::drain_damage_rider(state, events);
                !matches!(state.waiting_for, WaitingFor::Priority { .. })
            }
        } else {
            break;
        };
        // CR 104.1: a rider that ended the game ends the batch.
        if state.game_end.is_some() {
            return Ok(DamageTail::Caller);
        }
        // CR 608.2c: the rider left its prompt standing; the rest of the batch waits beneath it.
        if rider_paused {
            let outcomes = take_event_outcomes(state);
            let prevention_tally = prevention
                .take()
                .unwrap_or_else(|| take_batch_prevention_tally(state));
            return park_delivery(
                state,
                &[],
                ParkedDamageBatch {
                    held: held.into(),
                    outcomes,
                    prevention_tally,
                    schedule,
                    ..ParkedDamageBatch::default()
                },
                events,
            );
        }
    }
    if !matches!(schedule.origin, DamageBatchOrigin::InternalDamage { .. }) {
        events.push(GameEvent::EffectResolved {
            kind,
            source_id: ability.source_id,
            subject: None,
        });
    }
    Ok(DamageTail::Caller)
}

/// CR 120.4b + CR 120.4c: once the batch begins consulting damage results, its
/// simultaneous hits are dealt. Freeze each eligible recipient, its excess
/// and each source's lifelink before a result choice lets a player leave.
fn commit_split_damage(
    state: &GameState,
    replaced: &mut Vec<(DamageContext, ProposedEvent)>,
    legacy_credit: Option<PendingLifelinkGain>,
) -> SplitLifelinkResults {
    let mut by_source = Vec::<((ObjectId, Option<u64>), PendingLifelinkGain)>::new();
    let mut siblings = HashMap::<ObjectId, DamageSiblingTotals>::new();
    replaced.retain_mut(|(ctx, proposal)| {
        let ProposedEvent::Damage { target, amount, .. } = proposal else {
            return false;
        };
        let Some(recipient) = split_damage_recipient(state, target) else {
            return false;
        };
        if *amount == 0 {
            return false;
        }
        ctx.committed_recipient = Some(recipient);
        if let (TargetRef::Object(object), true) = (target, ctx.has_deathtouch) {
            let totals = siblings.entry(*object).or_default();
            totals.deathtouch_amount = totals.deathtouch_amount.saturating_add(*amount);
        }
        if ctx.has_lifelink {
            let identity = (ctx.source_id, ctx.source_incarnation);
            let amount = amount.saturating_add(if legacy_credit.is_some() {
                0
            } else {
                ctx.lifelink_bonus
            });
            if let Some((_, gain)) = by_source.iter_mut().find(|(source, _)| *source == identity) {
                gain.amount = gain.amount.saturating_add(amount);
            } else {
                by_source.push((
                    identity,
                    PendingLifelinkGain {
                        controller: ctx.controller,
                        amount,
                        // CR 120.3f + CR 702.15e: one gain per source, naming it.
                        damage_source: DamageResultSource(Some(ctx.source_id)),
                    },
                ));
            }
        }
        true
    });
    // CR 120.10: simultaneous hits share each recipient's threshold. Charge
    // the lethal portion once, in batch order, before any results alter it.
    for (ctx, proposal) in replaced.iter_mut() {
        let (ProposedEvent::Damage { target, amount, .. }, Some(mut recipient)) =
            (&*proposal, ctx.committed_recipient)
        else {
            continue;
        };
        let TargetRef::Object(object) = target else {
            continue;
        };
        let totals = siblings.entry(*object).or_default();
        recipient.excess = damage_excess_with_siblings(state, target, *amount, ctx, *totals);
        totals.amount = totals.amount.saturating_add(*amount);
        ctx.committed_recipient = Some(recipient);
    }
    let mut remaining: Vec<_> = by_source.into_iter().map(|(_, gain)| gain).collect();
    // An internal legacy overflow step has only the primary's source. Its
    // prior credit remains owed even when the entire overflow was prevented.
    if let Some(credit) = legacy_credit {
        if let Some(gain) = remaining.first_mut() {
            gain.amount = gain.amount.saturating_add(credit.amount);
        } else {
            remaining.push(credit);
        }
    }
    merge_committed_damage(replaced);
    crate::game::combat_damage::reorder_ranked_slots(replaced, |(ctx, proposal)| {
        damage_result_may_prompt(state, ctx, proposal, CounterCause::ResolvingEffect)
            .then(|| damage_result_rank(state, proposal))
            .flatten()
    });
    SplitLifelinkResults {
        remaining,
        ..SplitLifelinkResults::default()
    }
}

/// CR 614.9 + CR 120.4b + CR 120.4c + CR 603.2c: redirection can bring
/// portions of one simultaneous event back to the same recipient. Settle that
/// source's damage there once, including any result replacement. Keep the
/// first delivery slot and the excess apportioned before any results (CR 120.10).
fn merge_committed_damage(replaced: &mut Vec<(DamageContext, ProposedEvent)>) {
    if replaced.len() < 2 {
        return;
    }
    let mut groups = HashMap::<_, Vec<usize>>::new();
    let mut merged: Vec<(DamageContext, ProposedEvent)> = Vec::with_capacity(replaced.len());
    for (context, proposal) in std::mem::take(replaced) {
        let (
            Some(recipient),
            ProposedEvent::Damage {
                target,
                amount,
                is_combat: false,
                ..
            },
        ) = (context.committed_recipient, &proposal)
        else {
            merged.push((context, proposal));
            continue;
        };
        let snapshot = DamageContextSnapshot::from(&context);
        let Some(key) = delivery_group(&snapshot, target, recipient) else {
            merged.push((context, proposal));
            continue;
        };
        let group = groups.entry(key).or_default();
        let compatible_slot = group.iter().copied().find(|&index| {
            let (prior, _) = &merged[index];
            prior.source_name == context.source_name
                && DamageContextSnapshot::from(prior) == snapshot
        });
        if let Some(index) = compatible_slot {
            let (prior, prior_event) = &mut merged[index];
            let (
                Some(prior_recipient),
                ProposedEvent::Damage {
                    amount: prior_amount,
                    ..
                },
            ) = (&mut prior.committed_recipient, prior_event)
            else {
                unreachable!("a merged slot always holds committed damage");
            };
            *prior_amount = prior_amount.saturating_add(*amount);
            prior_recipient.excess = prior_recipient.excess.saturating_add(recipient.excess);
        } else {
            group.push(merged.len());
            merged.push((context, proposal));
        }
    }
    *replaced = merged;
}

/// CR 400.7 + CR 120.4b: only portions from the same incarnation to
/// the same recipient can converge. Owners also compare their result context.
pub(in crate::game) fn delivery_group(
    context: &DamageContextSnapshot,
    target: &TargetRef,
    recipient: CommittedDamageRecipient,
) -> Option<impl Eq + std::hash::Hash + use<>> {
    use crate::types::identifiers::LEGACY_INCARNATION;
    let incarnation = context.source_incarnation?;
    if context.excess_recipient.is_some()
        || incarnation == LEGACY_INCARNATION
        || (matches!(target, TargetRef::Object(_))
            && recipient
                .incarnation
                .is_none_or(|id| id == LEGACY_INCARNATION))
    {
        return None;
    }
    Some((
        context.source_id,
        incarnation,
        target.clone(),
        recipient.incarnation,
        recipient.controller,
    ))
}

pub(in crate::game) fn split_damage_recipient(
    state: &GameState,
    target: &TargetRef,
) -> Option<CommittedDamageRecipient> {
    match *target {
        TargetRef::Player(id) => {
            let seat = state.players.iter().find(|seat| seat.id == id)?;
            (!seat.is_eliminated && !seat.is_phased_out()).then_some(CommittedDamageRecipient {
                controller: id,
                incarnation: None,
                excess: 0,
            })
        }
        TargetRef::Object(id) => {
            let object = state.objects.get(&id)?;
            object
                .is_phased_in_permanent()
                .then_some(CommittedDamageRecipient {
                    controller: object.controller,
                    incarnation: Some(object.incarnation),
                    excess: 0,
                })
        }
    }
}

/// CR 120.4b + CR 120.4c + CR 400.7: if the result no longer has a recipient,
/// only the result falls away. The already dealt damage still enters history
/// against the committed recipient, rather than a new incarnation.
fn apply_committed_split_damage(
    state: &mut GameState,
    context: &DamageContext,
    proposal: &ProposedEvent,
    dealer: Option<&crate::game::game_record::ShownDamageDealer>,
    events: &mut Vec<GameEvent>,
) -> DamageResult {
    let mut context = context.clone();
    context.has_lifelink = false;
    context.lifelink_bonus = 0;
    if let (Some(recipient), ProposedEvent::Damage { target, amount, .. }) =
        (context.committed_recipient, proposal)
    {
        if split_damage_recipient(state, target)
            .is_none_or(|current| current.incarnation != recipient.incarnation)
        {
            emit_damage_dealt_at_recipient(
                state,
                context.source_id,
                context.source_incarnation,
                context.controller,
                target,
                *amount,
                recipient.excess,
                DamageKindFilter::NoncombatOnly,
                Some(recipient),
                events,
            );
            return DamageResult::Applied(*amount);
        }
    }
    apply_damage_after_replacement_with_dealer(
        state,
        &context,
        proposal,
        false,
        dealer.map(DamageNoteDealer::Shown),
        events,
    )
}

fn damage_result_rank(state: &GameState, proposal: &ProposedEvent) -> Option<usize> {
    let ProposedEvent::Damage { target, .. } = proposal else {
        return None;
    };
    let player = split_damage_recipient(state, target)?.controller;
    Some(crate::game::topology::apnap_team_rank(state, player))
}

/// CR 616.1 + CR 101.4: gain consults and damage-result consults share APNAP.
/// A gain staged ahead of a result reads the finalized damage facts before
/// any later result changes the affected player's life or counters.
fn stage_split_gains_before_result(
    state: &mut GameState,
    remaining: &[(DamageContext, ProposedEvent)],
    results: &mut SplitLifelinkResults,
    dealers: &mut ShownDamageDealers,
    events: &mut Vec<GameEvent>,
) -> bool {
    use crate::game::combat_damage::{
        lifelink_gain_rank, stage_damage_lifelink_gain, GainStageOutcome, GainStagePause,
    };
    use crate::game::topology::apnap_team_rank;
    if let Some(awaiting) = results.awaiting {
        if crate::game::players::is_alive(state, awaiting) {
            debug_assert!(false, "a live staged gain resumed without its answer");
            return true;
        }
        results.awaiting = None;
    }
    let result_rank = remaining.iter().find_map(|(context, proposal)| {
        damage_result_rank(state, proposal).map(|rank| {
            (
                rank,
                damage_result_may_prompt(state, context, proposal, CounterCause::ResolvingEffect),
            )
        })
    });
    loop {
        #[expect(clippy::disallowed_methods, reason = "player order rank")]
        let next = results
            .remaining
            .iter()
            .enumerate()
            .filter_map(|(index, gain)| {
                let gain_rank = apnap_team_rank(state, gain.controller);
                let chooser_rank = lifelink_gain_rank(state, gain.controller, gain.amount);
                let rank = chooser_rank.unwrap_or(gain_rank);
                let due = result_rank.is_none_or(|(result_rank, may_prompt)| {
                    (gain_rank == result_rank && rank <= result_rank)
                        || (may_prompt && chooser_rank.is_some_and(|rank| rank < result_rank))
                });
                due.then_some((rank, index))
            })
            .min();
        let Some((_, index)) = next else {
            return false;
        };
        let gain = results.remaining.remove(index);
        if !crate::game::players::is_alive(state, gain.controller) {
            continue;
        }
        match stage_damage_lifelink_gain(state, gain, events) {
            GainStageOutcome::Staged(gain) => results.staged.push(gain),
            GainStageOutcome::Suppressed => {}
            GainStageOutcome::SettledInline => dealers.clear(),
            GainStageOutcome::Paused(reason) => {
                if matches!(reason, GainStagePause::ReplacementChoice) {
                    results.awaiting = Some(gain.controller);
                    if let Some(pending) = &mut state.pending_replacement {
                        pending.damage_delivery_owner = current_damage_delivery_owner();
                    }
                }
                return true;
            }
            GainStageOutcome::GameOver => return true,
        }
    }
}

fn parked_delivery_batches(
    state: &mut GameState,
    owner: DamageDeliveryOwnerId,
) -> impl Iterator<Item = &mut ParkedDamageBatch> {
    state
        .resolution_stack
        .ability_continuations_from_top_mut()
        .map(|pending| pending.chain.as_mut())
        .filter(move |chain| chain.context.damage_delivery_owner == Some(owner))
        .filter_map(|chain| chain.context.parked_damage_batch.as_deref_mut())
}

/// CR 120.4c + CR 614.6 + CR 603.10: the answer and its damage remainder
/// run before the batch resumes. Move each local delivery into the batch in
/// order, even on the last answer (the sacrifice itself may still pause).
pub(crate) fn return_damage_result_events(
    state: &mut GameState,
    owner: Option<DamageDeliveryOwnerId>,
    events: &mut Vec<GameEvent>,
    start: usize,
) {
    let Some(owner) = owner else { return };
    if let Some(pending) =
        parked_delivery_batches(state, owner).find_map(|batch| batch.pending_rider_choices.as_mut())
    {
        pending.deferred_events.extend(events.drain(start..));
    }
}

/// CR 616.1: return a staged LifeGain answer to its own noncombat batch.
/// `answered` is the surviving gain's amount and the source it names (CR 120.3f
/// + CR 702.15b), or `None` when the answer left no gain.
pub(crate) fn return_split_lifelink_answer(
    state: &mut GameState,
    owner: Option<DamageDeliveryOwnerId>,
    player: PlayerId,
    answered: Option<(u32, DamageResultSource)>,
) -> bool {
    let Some(owner) = owner else { return false };
    let matching = parked_delivery_batches(state, owner)
        .filter_map(|batch| batch.lifelink.as_mut())
        .find(|results| results.awaiting == Some(player));
    let Some(results) = matching else {
        return false;
    };
    results.awaiting = None;
    if let Some((amount, damage_source)) = answered {
        results.staged.push(PendingLifelinkGain {
            controller: player,
            amount,
            damage_source,
        });
    }
    true
}

/// CR 104.4a: the outcomes the batch's simultaneous event has recorded so far, to park with it
/// while the event is under way (`None` once it has settled). Effect-stated wins and losses then
/// happen at once until the batch resumes.
fn take_event_outcomes(state: &mut GameState) -> Option<EventOutcomes> {
    match state.damage_event_losses.replace(EventLosses::Immediate) {
        Some(EventLosses::Recording(outcomes)) => Some(outcomes),
        Some(EventLosses::Immediate) | None => None,
    }
}

/// CR 104.3f + CR 104.4a: the batch's simultaneous event is over, so its effect-stated wins and
/// losses settle together (`elimination::settle_event_outcomes`). `true` when that ended the game.
fn settle_event_losses(state: &mut GameState, events: &mut Vec<GameEvent>) -> bool {
    if let Some(outcomes) = take_event_outcomes(state) {
        crate::game::elimination::settle_event_outcomes(state, outcomes, events);
    }
    state.game_end.is_some()
}

/// CR 615.7 + CR 616.1: whether a limited shield this automatic portion would spend can still be
/// picked by a choice for another portion of the batch: one already deferred (its candidates), or
/// a portion still to be replaced whose affected player will choose among it and another effect.
fn shield_is_still_choosable(
    state: &GameState,
    proposed: &ProposedEvent,
    deferred: &[DeferredDamageChoice],
    portions: &std::collections::VecDeque<BatchPortion>,
    split: &std::collections::VecDeque<BatchPortion>,
) -> bool {
    let shields = replacement::spendable_shields_for(state, proposed);
    // A portion that itself asks a choice among the shield and another effect is one of those
    // choices; only a portion that would take the shield on its own waits.
    if shields.is_empty() || replacement::damage_event_chooses_among(state, proposed, &shields) {
        return false;
    }
    deferred
        .iter()
        .any(|choice| replacement::deferred_damage_shares_capacity(state, choice, &shields))
        || portions
            .iter()
            .map(portion_event)
            .chain(split.iter().map(portion_event))
            .any(|other| replacement::damage_event_chooses_among(state, &other, &shields))
}

/// CR 120.1: the damage event a queued portion proposes, before its gate.
fn portion_event(portion: &BatchPortion) -> ProposedEvent {
    match portion {
        BatchPortion::Gated { event, .. } => event.clone(),
        BatchPortion::Ungated {
            ctx,
            target,
            amount,
        } => ProposedEvent::Damage {
            source_id: ctx.source_id,
            target: target.clone(),
            amount: *amount,
            is_combat: false,
            source_name: ctx.source_name.clone(),
            source_incarnation: ctx.source_incarnation,
            applied: HashSet::new(),
        },
    }
}

fn damage_portion_raw(event: &ProposedEvent) -> Option<RawDamagePortion> {
    let ProposedEvent::Damage {
        source_id,
        target,
        amount,
        ..
    } = event
    else {
        return None;
    };
    Some(RawDamagePortion {
        source: *source_id,
        target: target.clone(),
        amount: *amount,
    })
}

/// CR 608.2c: retain the named source, gate state, and applied effects of every
/// queued portion, including those waiting for another player's decision.
fn park_waiting(
    portions: std::collections::VecDeque<BatchPortion>,
    waiting: std::collections::VecDeque<(DamageContext, ProposedEvent)>,
    split: std::collections::VecDeque<BatchPortion>,
) -> Vec<SplitDamagePortion> {
    portions
        .into_iter()
        .chain(split)
        .chain(
            waiting
                .into_iter()
                .map(|(ctx, event)| BatchPortion::Gated { ctx, event }),
        )
        .filter_map(|portion| {
            let event = portion_event(&portion);
            let (ctx, gate) = match portion {
                BatchPortion::Gated { ctx, .. } => (ctx, DamagePortionGate::Passed),
                BatchPortion::Ungated { ctx, .. } => (ctx, DamagePortionGate::Pending),
            };
            let ProposedEvent::Damage {
                source_id,
                target,
                amount,
                is_combat,
                source_name,
                source_incarnation,
                applied,
            } = event
            else {
                return None;
            };
            let mut applied: Vec<_> = applied.into_iter().collect();
            applied.sort_unstable();
            Some(SplitDamagePortion {
                source: source_id,
                target,
                amount,
                is_combat,
                applied,
                source_name,
                source_incarnation,
                context: Some(ctx.named_source()),
                gate,
            })
        })
        .collect()
}

/// CR 614.9 + CR 400.7: stamp actual redirected portions with their parent's
/// source snapshot, leaving the instruction's excess rider and bonus on the parent.
fn take_split_portions(
    state: &mut GameState,
    source: Option<&NamedDamageSource>,
) -> Vec<SplitDamagePortion> {
    let mut split = state
        .damage_batch_ledger
        .as_mut()
        .and_then(|ledger| ledger.split_portions.as_mut())
        .map(std::mem::take)
        .unwrap_or_default();
    if let Some(source) = source {
        let child = DamageContext::from_named_source(source.clone()).capped_child_source();
        for portion in &mut split {
            portion.context = Some(child.clone());
        }
    }
    split
}

/// CR 614.9 + CR 616.1: prepare the same pinned proposal for both candidate
/// discovery and replacement. Previous saves may contain only a source id.
fn prepare_queued_portions(
    state: &GameState,
    controller: PlayerId,
    portions: Vec<SplitDamagePortion>,
) -> std::collections::VecDeque<BatchPortion> {
    portions
        .into_iter()
        .filter_map(|part| {
            let ctx = part
                .context
                .map(DamageContext::from_named_source)
                .unwrap_or_else(|| {
                    DamageContext::from_source(state, part.source)
                        .unwrap_or_else(|| DamageContext::fallback(part.source, controller))
                });
            let mut event = if part.gate == DamagePortionGate::Passed {
                ProposedEvent::Damage {
                    source_id: part.source,
                    target: part.target.clone(),
                    amount: part.amount,
                    is_combat: part.is_combat,
                    source_name: ctx.source_name.clone(),
                    source_incarnation: ctx.source_incarnation,
                    applied: HashSet::new(),
                }
            } else {
                let DamageGateOutcome::Proposed(event) = pre_replacement_damage_gate(
                    state,
                    &ctx,
                    &part.target,
                    part.amount,
                    part.is_combat,
                ) else {
                    return None;
                };
                event
            };
            if let ProposedEvent::Damage { applied, .. } = &mut event {
                *applied = part.applied.into_iter().collect();
            }
            Some(BatchPortion::Gated { ctx, event })
        })
        .collect()
}

/// CR 616.1: the riders the batch's ledger held while its original choices were made, and stop
/// holding. Empty outside a batch.
fn take_held_riders(state: &mut GameState) -> Vec<HeldBatchRider> {
    state
        .damage_batch_ledger
        .as_mut()
        .and_then(|ledger| ledger.held_riders.take())
        .unwrap_or_default()
}

/// CR 615.12: only an after-event rider uses its host pin for counter removal.
fn is_unpreventable_counter_removal(rider: &HeldBatchRider) -> bool {
    rider.timing == RiderTiming::AfterEvent && rider.host_incarnation.is_some()
}

/// CR 614.6: the loaded substitution owns its template and "that many"
/// even after its host leaves. Never look up a fresh replacement.
fn damage_rider_template(
    rider: &HeldBatchRider,
) -> Option<(&crate::types::ability::AbilityDefinition, u32)> {
    if rider.timing != RiderTiming::WithEvent || rider.drain.event_source.is_none() {
        return None;
    }
    let DrainStatus::Ready(PostReplacementContinuation::Template(definition)) = &rider.drain.status
    else {
        return None;
    };
    if !replacement::is_event_amount_sacrifice(definition) {
        return None;
    }
    Some((definition, rider.drain.event_amount?))
}

/// CR 614.6 + CR 101.4 + CR 701.21a: resolve the original quantity under
/// the replacement's captured amount. Only the eligible population is live.
fn damage_rider_sacrifice_step(
    state: &GameState,
    rider: &HeldBatchRider,
    reserved: &HashSet<ObjectId>,
) -> Option<super::PlayerScopeSacrificeStep> {
    let (definition, amount) = damage_rider_template(rider)?;
    let controller = rider.drain.controller.unwrap_or(rider.authority);
    let ability = build_resolved_from_def_with_targets(
        definition,
        rider.drain.source?,
        controller,
        Vec::new(),
    );
    let amount = crate::game::arithmetic::u32_to_i32_saturating(amount);
    Some(crate::game::quantity::with_captured_replacement_action(
        crate::types::game_state::ReplacementActionScope {
            amount: Some(amount),
            damage_offered: None,
        },
        || {
            super::player_scope_sacrifice_step(
                state,
                &ability,
                controller,
                rider.authority,
                reserved,
            )
        },
    ))
}

/// CR 101.4 + CR 614.6: bind each sacrifice to the replaced event now.
/// Reconciliation fills the eligible pool when the chooser's turn arrives.
fn prepare_pending_damage_rider_choices(
    state: &GameState,
    held: &mut Vec<HeldBatchRider>,
) -> Option<Box<PendingDamageRiderChoices>> {
    let owner = current_damage_delivery_owner()?;
    let mut pending = PendingDamageRiderChoices::default();
    // CR 615.5: leave other work in order, including the after-event suffix
    // that must survive both a choice and a pause during sacrifice delivery.
    for (slot, rider) in std::mem::take(held).into_iter().enumerate() {
        let (Some(source), Some((_, amount))) = (rider.drain.source, damage_rider_template(&rider))
        else {
            held.push(rider);
            continue;
        };
        // CR 800.4a + CR 701.21a: a chooser who left during replacement
        // ordering no longer controls any permanents to sacrifice.
        if !crate::game::players::is_alive(state, rider.authority) {
            continue;
        }
        let Some(host_incarnation) = rider
            .host_incarnation
            .or_else(|| state.objects.get(&source).map(|object| object.incarnation))
        else {
            held.push(rider);
            continue;
        };
        pending.entries.push(PendingDamageRiderChoice {
            source,
            owner,
            host: ObjectIncarnationRef::of(source, host_incarnation),
            frame: state
                .active_post_replacement_drains()
                .and_then(|drains| drains.frame_id()),
            rider_slot: slot as u32,
            ordinal: slot as u32,
            timing: rider.timing,
            player: rider.authority,
            cards: Vec::new(),
            count: amount as usize,
            min_count: amount as usize,
            up_to: false,
            rider,
            selected: None,
        });
    }
    reconcile_damage_rider_choices(state, &mut pending);
    (!pending.entries.is_empty()).then(|| Box::new(pending))
}

/// CR 101.4b: use the same public projection to open, validate and resume a choice.
pub(in crate::game) fn damage_rider_prompt(
    pending: &PendingDamageRiderChoices,
) -> Option<WaitingFor> {
    let entry = pending
        .entries
        .iter()
        .find(|entry| entry.selected.is_none())?;
    Some(super::player_scope_sacrifice_waiting_for(
        super::PlayerScopeSacrificePrompt {
            player: entry.player,
            cards: entry.cards.clone(),
            count: entry.count,
            min_count: entry.min_count,
            up_to: entry.up_to,
        },
        entry.source,
        pending.prior_choices.clone(),
    ))
}

/// CR 400.7 + CR 614.6 + CR 800.4a: the host may have left with its owner.
/// Its departure proves identity only. The held rider still supplies the action.
fn damage_rider_host_matches(state: &GameState, entry: &PendingDamageRiderChoice) -> bool {
    state
        .objects
        .get(&entry.host.object_id)
        .is_some_and(|host| {
            host.zone == Zone::Battlefield && host.incarnation == entry.host.incarnation
        })
        || crate::types::game_state::exact_battlefield_departure_row(state, entry.host).is_some_and(
            |row| row.departure.left_game() || !crate::game::players::is_alive(state, entry.player),
        )
}

/// CR 614.6 + CR 800.4a: validate the applied substitution, including the
/// original slots (which can have gaps after departures).
pub(in crate::game) fn damage_rider_choices_bind(
    state: &GameState,
    chain: &ResolvedAbility,
    pending: &PendingDamageRiderChoices,
) -> bool {
    let frame = state
        .active_post_replacement_drains()
        .and_then(|drains| drains.frame_id());
    matches!(chain.effect, Effect::ResumeDamageBatch { .. })
        && pending
            .entries
            .windows(2)
            .all(|pair| pair[0].ordinal < pair[1].ordinal)
        && pending.entries.iter().all(|entry| {
            let rider = &entry.rider;
            chain.context.damage_delivery_owner == Some(entry.owner)
                && entry.frame == frame
                && entry.ordinal == entry.rider_slot
                && entry.timing == rider.timing
                && entry.player == rider.authority
                && rider.drain.source == Some(entry.source)
                && entry.host.object_id == entry.source
                && rider
                    .host_incarnation
                    .is_none_or(|id| id == entry.host.incarnation)
                && damage_rider_host_matches(state, entry)
                && damage_rider_template(rider).is_some_and(|(_, amount)| {
                    entry.selected.is_some() || (!entry.up_to && entry.count == amount as usize)
                })
        })
}

/// CR 101.4 + CR 701.21a + CR 800.4a: keep the original APNAP order and
/// public history. Only unanswered riders can acquire a new choice pool.
pub(in crate::game) fn reconcile_damage_rider_choices(
    state: &GameState,
    pending: &mut PendingDamageRiderChoices,
) {
    let mut reserved = HashSet::new();
    let mut prompt_open = false;
    pending.entries.retain_mut(|entry| {
        if !crate::game::players::is_alive(state, entry.player) {
            return false;
        }
        // CR 101.4 + CR 800.4a: a concession can change even a forced
        // or empty pool before a later rider gets to choose.
        if prompt_open {
            return true;
        }
        if let Some(cards) = &mut entry.selected {
            super::retain_controlled_sacrifices(state, entry.player, cards);
            cards.retain(|card| reserved.insert(*card));
            return !cards.is_empty();
        }
        match damage_rider_sacrifice_step(state, &entry.rider, &reserved)
            .expect("the validated held rider carries its sacrifice template")
        {
            super::PlayerScopeSacrificeStep::Noop => return false,
            super::PlayerScopeSacrificeStep::Auto { cards, .. } => {
                reserved.extend(cards.iter().copied());
                entry.selected = Some(cards);
            }
            super::PlayerScopeSacrificeStep::Prompt(prompt) => {
                prompt_open = true;
                entry.cards = prompt.cards;
                entry.count = prompt.count;
                entry.min_count = prompt.min_count;
                entry.up_to = prompt.up_to;
            }
        }
        true
    });
}

/// CR 101.4 + CR 614.6: the damage instruction owns one simultaneous
/// sacrifice, even if the last chooser left and no selections remain.
fn perform_damage_rider_sacrifices(
    state: &mut GameState,
    source: ObjectId,
    controller: PlayerId,
    mut pending: PendingDamageRiderChoices,
    delivery_events_start: usize,
    events: &mut Vec<GameEvent>,
) -> Result<super::PendingPlayerScopeSacrificeOutcome, EffectError> {
    // CR 120.4c + CR 800.4a + CR 701.21a: a player may have left during
    // a damage-result choice. All picks are settled, so only prune them.
    reconcile_damage_rider_choices(state, &mut pending);
    let selections = pending
        .entries
        .into_iter()
        .map(|entry| {
            (
                entry.player,
                entry
                    .selected
                    .expect("all damage rider choices are settled"),
            )
        })
        .collect();
    let completion = PendingPlayerScopeSacrificeCompletion {
        effect_kind: Some(EffectKind::Sacrifice),
        propagate_parent_context: false,
        publish_tracked_set: false,
        ..Default::default()
    };
    let outcome = super::perform_collected_player_scope_sacrifices_with_completion(
        state, source, controller, selections, completion, events,
    )?;
    if let super::PendingPlayerScopeSacrificeOutcome::Completed {
        events_after_sacrifice,
        sacrificed_count,
        ..
    } = outcome
    {
        // CR 603.10: observe damage and sacrifices together before any
        // after-event rider or state-based action changes the battlefield.
        crate::game::triggers::collect_sacrifice_answer_observers(
            state,
            events,
            source,
            delivery_events_start..events_after_sacrifice,
        );
        super::stamp_active_player_action_completion(
            state,
            source,
            crate::types::ability::EffectResolutionResult {
                cause: crate::types::ability::ThisWayCause::Sacrificed,
                count: sacrificed_count,
            },
        );
    }
    Ok(outcome)
}

/// CR 120.4a–b: partition original damage before proposing either leg for
/// replacement. Both legs keep the source snapshot and go through the same batch.
/// Returns the scheduler's split (any overflow gathers committed delivery and
/// lifelink) and the display attribution's split (a residual or pooled delivery;
/// a whole redirect to one controller is a single whole leg).
fn partition_original_damage(
    state: &GameState,
    portions: &mut Vec<(DamageContext, TargetRef, u32)>,
) -> (DamageBatchSplit, DamageBatchSplit) {
    let allocations: Vec<_> = portions
        .iter()
        .enumerate()
        .filter_map(|(index, (context, target, amount))| {
            context.excess_recipient?;
            let TargetRef::Object(object) = target else {
                return None;
            };
            let recipient = state.objects.get(object)?;
            if recipient.zone != crate::types::zones::Zone::Battlefield {
                return None;
            }
            // CR 120.4a: only other sources' original damage counts alongside
            // damage already marked when determining how much to allocate here.
            let siblings = portions
                .iter()
                .filter(|(other, other_target, _)| {
                    other_target == target && other.source_id != context.source_id
                })
                .fold(
                    DamageSiblingTotals::default(),
                    |mut totals, (other, _, amount)| {
                        totals.amount = totals.amount.saturating_add(*amount);
                        if other.has_deathtouch {
                            totals.deathtouch_amount =
                                totals.deathtouch_amount.saturating_add(*amount);
                        }
                        totals
                    },
                );
            let excess = damage_excess_with_siblings(state, target, *amount, context, siblings);
            let (primary, overflow, _) =
                partition_intrinsic_excess(context, Some(recipient), *amount, excess);
            (overflow > 0).then_some((index, primary, overflow, recipient.controller))
        })
        .collect();
    // A replacement may send either leg to a creature. The instruction's
    // allocation is already fixed, even when it produced no overflow.
    for (context, _, _) in portions.iter_mut() {
        context.excess_recipient = None;
    }
    if allocations.is_empty() {
        return (DamageBatchSplit::Intact, DamageBatchSplit::Intact);
    }
    let original_count = portions.len();
    let single_overflow = allocations.len() == 1;
    for (index, primary, overflow, controller) in allocations {
        let (context, _, amount) = &mut portions[index];
        *amount = primary;
        let context = DamageContext {
            lifelink_bonus: 0,
            ..context.clone()
        };
        portions.push((context, TargetRef::Player(controller), overflow));
    }
    let original_delivery = portions[..original_count]
        .iter()
        .any(|(_, _, amount)| *amount > 0);
    let display = if single_overflow && !original_delivery {
        DamageBatchSplit::Intact
    } else {
        DamageBatchSplit::Split
    };
    (DamageBatchSplit::Split, display)
}

/// CR 615.12: a freshly started damage instruction needs one owner for any additional
/// actions selected during replacement. A remaining leg of an old standalone instruction
/// must finish under that instruction's prior behavior.
fn damage_instruction_schedule(
    state: &GameState,
    ability: &ResolvedAbility,
    ctx: &DamageContext,
    recipients: usize,
) -> Option<DamageBatchSchedule> {
    let pause_observers = if !legacy_damage_portion(ability)
        && replacement::damage_may_have_unpreventable_rider(
            state,
            ctx.source_id,
            ctx.source_incarnation,
        ) {
        DamagePauseObservers::All
    } else {
        DamagePauseObservers::None
    };
    // CR 614.9 + CR 616.2: whole redirects can bring multiple hits
    // together before an amount-dependent replacement becomes applicable.
    // CR 615.8 + CR 608.2f + CR 616.1: a "the next time" shield covers every
    // recipient of one instruction, even across a replacement-order choice.
    // Damage to a single recipient, with no excess to redirect, cannot be split.
    let one_shot_may_be_split = (recipients > 1 || ctx.excess_recipient.is_some())
        && replacement::damage_may_have_one_shot_shield(state);
    (pause_observers == DamagePauseObservers::All
        || replacement::damage_may_split(state)
        || (!legacy_damage_portion(ability)
            && (replacement::damage_may_require_allocation(state) || one_shot_may_be_split)))
        .then_some(DamageBatchSchedule {
            origin: DamageBatchOrigin::IndividualDamageInstruction,
            pause_observers,
            ..DamageBatchSchedule::default()
        })
}

fn legacy_damage_portion(ability: &ResolvedAbility) -> bool {
    matches!(
        ability.context.direct_damage_result,
        Some(DamageInstructionResult::ContinuationPortion)
    )
}

/// CR 120.4b + CR 120.4c: run `portions` (each source's context, recipient and amount) as one
/// two-phase damage batch that completes as `kind` (a fight's two directions, CR 701.14a).
pub(crate) fn run_object_damage_batch(
    state: &mut GameState,
    ability: &ResolvedAbility,
    kind: EffectKind,
    mut schedule: DamageBatchSchedule,
    mut portions: Vec<(DamageContext, TargetRef, u32)>,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let (partition, display_partition) = partition_original_damage(state, &mut portions);
    if partition == DamageBatchSplit::Split {
        schedule.split = DamageBatchSplit::Split;
        if let Some(ledger) = state
            .damage_batch_ledger
            .as_mut()
            .filter(|_| display_partition == DamageBatchSplit::Split)
        {
            ledger.damage_partition = DamageBatchSplit::Split;
        }
    }
    let portions = portions
        .into_iter()
        .map(|(ctx, target, amount)| BatchPortion::Ungated {
            ctx,
            target,
            amount,
        })
        .collect();
    run_damage_batch(
        state,
        ability,
        kind,
        Vec::new(),
        portions,
        ParkedDamageBatch {
            schedule,
            ..ParkedDamageBatch::default()
        },
        events,
    )
}

/// CR 120.4b + CR 608.2c: a Hero Event damage step uses the same replacement
/// owner as a spell instruction without publishing an additional EffectResolved.
pub(crate) fn resolve_internal_damage_step(
    state: &mut GameState,
    ctx: DamageContext,
    target: TargetRef,
    amount: u32,
    events: &mut Vec<GameEvent>,
) -> Result<Option<DamageDeliveryOwnerId>, EffectError> {
    if !replacement::damage_may_split(state) {
        let display_id = state.allocate_damage_batch_id();
        replacement::with_damage_result_batch(state, Some(display_id), |state| {
            apply_damage_to_target(state, &ctx, target, amount, false, events)
        })?;
        return Ok(None);
    }
    run_owned_hero_damage(
        state,
        ctx,
        vec![(target, amount)],
        DamagePauseObservers::None,
        events,
    )
}

/// CR 120.4b + CR 615.12: the contiguous hits of a Hero Event's damage
/// instruction settle together before its selected additional actions.
pub(crate) fn resolve_internal_damage_group(
    state: &mut GameState,
    ctx: DamageContext,
    targets: Vec<(TargetRef, u32)>,
    events: &mut Vec<GameEvent>,
) -> Result<Option<DamageDeliveryOwnerId>, EffectError> {
    run_owned_hero_damage(state, ctx, targets, DamagePauseObservers::All, events)
}

fn run_owned_hero_damage(
    state: &mut GameState,
    ctx: DamageContext,
    targets: Vec<(TargetRef, u32)>,
    pause_observers: DamagePauseObservers,
    events: &mut Vec<GameEvent>,
) -> Result<Option<DamageDeliveryOwnerId>, EffectError> {
    let owner = state.allocate_damage_delivery_owner();
    super::resume_damage_delivery(state, Some(owner), |state| {
        run_internal_damage_batch(state, ctx, targets, pause_observers, None, events)
    })?;
    let parked = state
        .resolution_stack
        .ability_continuations_from_top_mut()
        .any(|pending| pending.chain.context.damage_delivery_owner == Some(owner));
    Ok(parked.then_some(owner))
}

fn run_internal_damage_batch(
    state: &mut GameState,
    ctx: DamageContext,
    targets: Vec<(TargetRef, u32)>,
    pause_observers: DamagePauseObservers,
    damage_instruction_result: Option<DamageInstructionResult>,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let mut ability = ResolvedAbility::new(
        Effect::ResumeDamageBatch {
            kind: EffectKind::DealDamage,
            replaced: Vec::new(),
            remaining: Vec::new(),
            awaiting: None,
        },
        Vec::new(),
        ctx.source_id,
        ctx.controller,
    );
    ability.context.direct_damage_result = damage_instruction_result;
    let lifelink_credit =
        (ctx.has_lifelink && ctx.lifelink_bonus > 0).then_some(PendingLifelinkGain {
            controller: ctx.controller,
            amount: ctx.lifelink_bonus,
            damage_source: DamageResultSource(Some(ctx.source_id)),
        });
    let portions = targets
        .into_iter()
        .map(|(target, amount)| BatchPortion::Ungated {
            ctx: ctx.clone(),
            target,
            amount,
        })
        .collect();
    replacement::with_damage_batch(state, &ability, |state| {
        run_damage_batch(
            state,
            &ability,
            EffectKind::DealDamage,
            Vec::new(),
            portions,
            ParkedDamageBatch {
                schedule: DamageBatchSchedule {
                    origin: DamageBatchOrigin::InternalDamage { lifelink_credit },
                    pause_observers,
                    ..DamageBatchSchedule::default()
                },
                ..ParkedDamageBatch::default()
            },
            events,
        )
    })
}

/// The older saved result shape can already have delivered its primary before
/// reaching the excess. In that case the child owns the primary's bonus.
fn deliver_legacy_excess(
    state: &mut GameState,
    context: DamageContext,
    target: PlayerId,
    amount: u32,
    attribution: Option<&mut FanoutAttribution>,
    events: &mut Vec<GameEvent>,
) -> Result<ExcessLifelinkHandoff, EffectError> {
    if !replacement::damage_may_split(state) {
        let result = match attribution {
            Some(attribution) => apply_damage_to_target_naming(
                state,
                &context,
                TargetRef::Player(target),
                amount,
                false,
                attribution,
                events,
            ),
            None => apply_damage_to_target(
                state,
                &context,
                TargetRef::Player(target),
                amount,
                false,
                events,
            ),
        };
        return result.map(|damage| match damage {
            DamageResult::Applied(0) => ExcessLifelinkHandoff::NoDamage,
            DamageResult::Applied(_) => ExcessLifelinkHandoff::Delivered,
            DamageResult::NeedsChoice => ExcessLifelinkHandoff::Paused,
        });
    }
    let before = state.resolution_stack.capture_child_boundary();
    let run = |state: &mut GameState| {
        run_internal_damage_batch(
            state,
            context,
            vec![(TargetRef::Player(target), amount)],
            DamagePauseObservers::None,
            Some(DamageInstructionResult::ContinuationPortion),
            events,
        )
    };
    if current_damage_delivery_owner().is_some() {
        run(state)?;
    } else {
        let owner = state.allocate_damage_delivery_owner();
        super::resume_damage_delivery(state, Some(owner), run)?;
    }
    Ok(
        if state.resolution_stack.capture_child_boundary() > before
            || !matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            ExcessLifelinkHandoff::Paused
        } else {
            ExcessLifelinkHandoff::Delivered
        },
    )
}

#[derive(Clone, Copy)]
enum ExcessLifelinkHandoff {
    NoDamage,
    Delivered,
    Paused,
}

/// CR 616.1 + CR 614.5: take the parked damage choice for `chooser` out of
/// `pending_replacement`, keeping the replacements already applied to its event, so the batch
/// can ask it in its APNAP turn. `None` (and nothing taken) when the parked record isn't a
/// damage event.
fn take_pending_damage_choice(
    state: &mut GameState,
    chooser: PlayerId,
    context: Option<NamedDamageSource>,
) -> Option<DeferredDamageChoice> {
    let mut choice = pending_damage_choice(state, chooser, context)?;
    choice.auto_choice_tail = state.replacement_auto_choice_tail.take();
    state.pending_replacement = None;
    Some(choice)
}

fn pending_damage_choice(
    state: &GameState,
    chooser: PlayerId,
    context: Option<NamedDamageSource>,
) -> Option<DeferredDamageChoice> {
    deferred_damage_choice(state.pending_replacement.as_ref()?, chooser, context)
}

pub(in crate::game) fn deferred_damage_choice(
    pending: &crate::types::game_state::PendingReplacement,
    chooser: PlayerId,
    context: Option<NamedDamageSource>,
) -> Option<DeferredDamageChoice> {
    let ProposedEvent::Damage {
        source_id,
        target,
        amount,
        is_combat,
        applied,
        ..
    } = &pending.proposed
    else {
        return None;
    };
    let mut applied: Vec<_> = applied.iter().copied().collect();
    applied.sort_unstable();
    Some(DeferredDamageChoice {
        occurrence: None,
        chooser,
        source: *source_id,
        target: target.clone(),
        amount: *amount,
        is_combat: *is_combat,
        applied,
        excess_recipient: pending.excess_recipient,
        lifelink_bonus: pending.lifelink_bonus,
        candidates: pending.candidates.clone(),
        context,
        depth: pending.depth,
        auto_choice_tail: None,
    })
}

/// CR 616.1 + CR 614.5: a deferred choice's event, back as a portion already through the gate,
/// keeping the replacements already applied to it.
fn deferred_portion(
    state: &GameState,
    ability: &ResolvedAbility,
    choice: &DeferredDamageChoice,
) -> BatchPortion {
    let ctx = choice
        .context
        .clone()
        .map(DamageContext::from_named_source)
        .unwrap_or_else(|| DamageContext {
            excess_recipient: choice.excess_recipient,
            lifelink_bonus: choice.lifelink_bonus,
            ..DamageContext::from_source(state, choice.source)
                .unwrap_or_else(|| DamageContext::fallback(choice.source, ability.controller))
        });
    let event = ProposedEvent::Damage {
        source_id: choice.source,
        target: choice.target.clone(),
        amount: choice.amount,
        is_combat: choice.is_combat,
        source_name: ctx.source_name.clone(),
        source_incarnation: ctx.source_incarnation,
        applied: choice.applied.iter().copied().collect(),
    };
    BatchPortion::Gated { ctx, event }
}

/// CR 101.4: a player's place in APNAP order (`players::apnap_order`); a player who left sorts
/// last.
fn player_rank(order: &[PlayerId], player: PlayerId) -> usize {
    order
        .iter()
        .position(|seat| *seat == player)
        .unwrap_or(usize::MAX)
}

/// CR 616.1: the APNAP rank of the player a damage recipient makes choose: a player recipient,
/// or an object recipient's controller.
fn affected_rank(state: &GameState, order: &[PlayerId], target: &TargetRef) -> usize {
    let affected = match target {
        TargetRef::Player(player) => Some(*player),
        TargetRef::Object(id) => state.objects.get(id).map(|object| object.controller),
    };
    affected.map_or(usize::MAX, |player| player_rank(order, player))
}

/// CR 616.1 + CR 101.4: an order choice a redirect just handed to `chooser` while the parked
/// batch it belongs to still has an outstanding choice for a player earlier in APNAP order
/// (Pariah sending P1's damage to P3's creature while P2's choice is outstanding). The choice
/// waits in the batch, which asks the earlier players first ("If a choice made by a nonactive
/// player causes the active player, or a different nonactive player earlier in the turn order,
/// to have to make a choice, APNAP order is restarted for all outstanding choices."). So does a
/// choice behind a part a capped redirect split off (CR 614.9): whose choice that part needs is
/// found only by carrying it through its replacements, so the batch does that first. `false`
/// when no outstanding choice comes earlier and nothing is split off, so the choice is asked now.
pub(crate) fn defer_choice_behind_earlier_players(
    state: &mut GameState,
    chooser: PlayerId,
) -> bool {
    let order = crate::game::players::apnap_order(state);
    let chooser_rank = player_rank(&order, chooser);
    let Some(pending) = state.pending_replacement.as_ref() else {
        return false;
    };
    let ProposedEvent::Damage {
        source_id,
        source_incarnation,
        is_combat: false,
        ..
    } = &pending.proposed
    else {
        return false;
    };
    let Some(frame) = state.active_ability_continuation() else {
        return false;
    };
    let Effect::ResumeDamageBatch {
        remaining,
        awaiting,
        ..
    } = &frame.chain.effect
    else {
        return false;
    };
    if frame.chain.context.damage_delivery_owner != pending.damage_delivery_owner
        || !awaiting
            .as_ref()
            .is_some_and(|portion| portion.source == *source_id)
    {
        return false;
    }
    let parked = frame.chain.context.parked_damage_batch.as_deref();
    let consult = parked.and_then(|batch| batch.redirect.as_deref());
    let context = parked.and_then(|batch| batch.awaited_context.clone());
    if context.as_ref().is_some_and(|ctx| {
        ctx.snapshot.source_incarnation != *source_incarnation
            || ctx.snapshot.source_id != *source_id
    }) {
        return false;
    }
    // CR 616.1: a selected optional still owns its real branch and cost.
    // Intercepted ordering questions must return to the batch even when
    // this player is already first in APNAP order.
    if consult.is_some_and(|owner| {
        owner.awaited.is_none()
            || pending.is_optional
            || pending.may_cost_paid
            || pending.may_cost_remaining.is_some()
    }) {
        return false;
    }
    #[expect(clippy::disallowed_methods, reason = "player order rank")]
    let earliest_outstanding = remaining
        .iter()
        .map(|portion| affected_rank(state, &order, &portion.target))
        .chain(
            frame
                .chain
                .context
                .parked_damage_batch
                .iter()
                .flat_map(|parked| parked.deferred.iter())
                .map(|choice| player_rank(&order, choice.chooser)),
        )
        .min();
    let split_outstanding = frame
        .chain
        .context
        .parked_damage_batch
        .as_ref()
        .is_some_and(|parked| !parked.split.is_empty());
    if consult.is_none()
        && !split_outstanding
        && !earliest_outstanding.is_some_and(|rank| rank < chooser_rank)
    {
        return false;
    }
    // CR 616.1f: a picked cap has already transferred its unmarked proposal
    // and replay tail while the Phase B ledger was installed.
    let transferred = consult.is_some_and(|owner| matches!(&owner.decision,
        Some(DamageDecision::Selected(op)) if owner.awaited.as_ref().is_some_and(|hit| hit.id == op.occurrence)));
    let choice = if transferred {
        state.pending_replacement = None;
        None
    } else {
        let Some(leg) = take_pending_damage_choice(state, chooser, context) else {
            return false;
        };
        Some(leg)
    };
    let Some(frame) = state.active_ability_continuation_frame_mut() else {
        return false;
    };
    let parked = frame
        .pending
        .chain
        .context
        .parked_damage_batch
        .get_or_insert_with(Default::default);
    let occurrence = parked
        .redirect
        .as_mut()
        .and_then(|owner| owner.awaited.take());
    if let Some(mut leg) = choice {
        leg.occurrence = occurrence;
        parked.deferred.push(leg);
    }
    parked.awaited_context = None;
    if let Effect::ResumeDamageBatch { awaiting, .. } = &mut frame.pending.chain.effect {
        *awaiting = None;
    }
    true
}

/// CR 800.4a: whether a damage recipient is still in the game: a player who hasn't left, or an
/// object still on the battlefield.
fn recipient_present(state: &GameState, target: &TargetRef) -> bool {
    match target {
        TargetRef::Player(player) => crate::game::players::is_alive(state, *player),
        TargetRef::Object(id) => state
            .objects
            .get(id)
            .is_some_and(|object| object.zone == crate::types::zones::Zone::Battlefield),
    }
}

/// CR 616.1 + CR 101.4: a batch's portions in APNAP order of the player each one affects (a
/// player recipient, or an object recipient's controller), so simultaneous replacement choices
/// are asked in that order ("If two or more players have to make these choices at the same
/// time, choices are made in APNAP order"). Stable: portions affecting one player keep their
/// order.
fn in_apnap_order(state: &GameState, mut portions: Vec<BatchPortion>) -> Vec<BatchPortion> {
    let order = crate::game::players::apnap_order(state);
    let rank = |portion: &BatchPortion| {
        let affected = portion.raw().and_then(|raw| match raw.target {
            TargetRef::Player(player) => Some(player),
            TargetRef::Object(id) => state.objects.get(&id).map(|object| object.controller),
        });
        affected
            .and_then(|player| order.iter().position(|seat| *seat == player))
            .unwrap_or(usize::MAX)
    };
    portions.sort_by_key(rank);
    portions
}

/// CR 608.2c: park the rest of a paused two-phase batch as one `Effect::ResumeDamageBatch`
/// that owns its completion. Beneath the frames the pause raised (a rider's), and reports
/// `Caller`, so the chain parks the instruction's later instructions beneath it; with none
/// raised (an order choice, a delivery choice), on top, and parks the later instructions
/// beneath it here and reports `Stashed`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn park_damage_batch(
    state: &mut GameState,
    ability: &ResolvedAbility,
    kind: EffectKind,
    replaced: &[(DamageContext, ProposedEvent)],
    remaining: Vec<RawDamagePortion>,
    awaiting: Option<RawDamagePortion>,
    parked: ParkedDamageBatch,
    boundary: ChildStackDepth,
    dealt_before_pause: &[RecordedDamageDealt],
) -> Result<DamageTail, EffectError> {
    let mut parked = parked;
    if parked.joined_damage_run.is_none() {
        parked.joined_damage_run = state
            .damage_batch_ledger
            .as_ref()
            .and_then(|ledger| ledger.joined_damage_run.clone())
            .or_else(|| ability.context.joined_damage_run.clone());
    }
    let replaced = replaced
        .iter()
        .filter_map(|(ctx, event)| match event {
            ProposedEvent::Damage {
                target,
                amount,
                is_combat,
                ..
            } => Some(ReplacedDamagePortion {
                context: DamageContextSnapshot::from(ctx),
                target: target.clone(),
                amount: *amount,
                is_combat: *is_combat,
                source_name: ctx.source_name.clone(),
                committed_recipient: ctx.committed_recipient,
            }),
            _ => None,
        })
        .collect();
    let node = keep_chain_identity(
        state,
        ResolvedAbility::new(
            Effect::ResumeDamageBatch {
                kind,
                replaced,
                remaining,
                awaiting,
            },
            Vec::new(),
            ability.source_id,
            ability.controller,
        ),
        ability,
    );
    let mut node = node;
    node.context.damage_delivery_owner = current_damage_delivery_owner().or_else(|| {
        // CR 608.2c: an ownerless legacy batch can acquire its first
        // occurrence question only after its ordinary answer has settled.
        parked
            .redirect
            .as_ref()
            .and_then(|consult| consult.decision.as_ref())
            .map(|_| state.allocate_damage_delivery_owner())
    });
    // CR 113.7a + CR 608.2h: the parked members resume through the parent's latch,
    // filtered per member (`member_damage_context`), exactly as they were built.
    node.trigger_source = ability.trigger_source.clone();
    node.context.damage_batch_id = DisplayOnly::new(state.current_damage_batch_id());
    node.context.parked_damage_batch =
        (parked != ParkedDamageBatch::default()).then(|| Box::new(parked));
    let pending = PendingContinuation::new(Box::new(node), state);
    if state.resolution_stack.capture_child_boundary() > boundary {
        state
            .insert_ability_continuation_parent_at_child_boundary(pending, boundary)
            .map_err(|error| EffectError::InvalidParam(error.to_string()))?;
        return Ok(DamageTail::Caller);
    }
    if let Some(sub) = ability.sub_ability.as_ref() {
        let tail = stashed_tail(state, sub, ability, dealt_before_pause);
        state.park_ability_continuation(PendingContinuation::new(Box::new(tail), state));
    } else if matches!(ability.effect, Effect::ResumeDamageBatch { .. }) {
        // CR 608.2c: a resumed batch re-pausing mid-delivery folds any portions it
        // delivered into the already-parked rider awaiting this instruction's completion.
        if let Some(owner) = current_damage_delivery_owner() {
            fold_snapshots_into_stack_awaiting_delivery(state, owner, dealt_before_pause);
        }
    }
    state.park_ability_continuation(pending);
    Ok(DamageTail::Stashed)
}

/// CR 616.1 + CR 615.12: a standalone replacement question saved before the
/// additional action was supported can move to an owned batch before its
/// answer. Preserve the presented options; the ordinary stale-candidate
/// check re-proposes the unchanged event if they now differ.
pub(crate) fn adopt_legacy_damage_batch(state: &mut GameState) -> Option<DamageDeliveryOwnerId> {
    let identity = state.pending_replacement.as_ref().and_then(|pending| {
        let ProposedEvent::Damage {
            source_id,
            source_incarnation: Some(incarnation),
            is_combat: false,
            amount,
            ..
        } = &pending.proposed
        else {
            return None;
        };
        let owner = pending.damage_delivery_owner.filter(|owner| owner.0 != 0)?;
        (*amount > 0
            && current_damage_delivery_owner() == Some(owner)
            && pending.source_incarnation == Some(*incarnation)
            && pending.excess_recipient.is_none()
            && pending.lifelink_bonus == 0
            && !pending.may_cost_paid
            && pending.may_cost_remaining.is_none())
        .then_some((*source_id, *incarnation, owner))
    });
    let (source, incarnation, owner) = identity?;
    if awaiting_batch(state, source, Some(incarnation), Some(owner)).is_some()
        || !(replacement::damage_may_have_unpreventable_rider(state, source, Some(incarnation))
            || replacement::damage_may_split(state))
    {
        return None;
    }
    let (carrier, replaced_depth) = legacy_damage_batch_carrier(state, source, incarnation, owner)?;
    if let Some(depth) = replaced_depth {
        // The match and this update are synchronous. Nothing can move the matched
        // top frame while the carrier is built from the immutable state.
        if state.resolution_stack.capture_child_boundary() != depth {
            return None;
        }
        let frame = state
            .active_ability_continuation_frame_mut()
            .expect("validated active damage continuation");
        *frame.pending.chain = carrier;
        frame.pending.parent_kind = None;
    } else {
        state.park_ability_continuation(PendingContinuation::new(Box::new(carrier), state));
    }
    Some(owner)
}

fn legacy_damage_batch_carrier(
    state: &GameState,
    source: ObjectId,
    incarnation: u64,
    owner: DamageDeliveryOwnerId,
) -> Option<(ResolvedAbility, Option<ChildStackDepth>)> {
    let pending = state.pending_replacement.as_ref()?;
    let awaiting = damage_portion_raw(&pending.proposed)?;
    let (parent, kind, origin, mut first, late_amount, replaced_depth) =
        if let Some(root) = legacy_single_damage_spell(state, source, incarnation, owner) {
            (
                root,
                EffectKind::DealDamage,
                DamageBatchOrigin::IndividualDamageInstruction,
                None,
                None,
                None,
            )
        } else {
            let frame = state.active_ability_continuation_frame()?;
            let chain = frame.pending.chain.as_ref();
            if chain.context.damage_delivery_owner != Some(owner) {
                return None;
            }
            let depth = state.resolution_stack.capture_child_boundary();
            if let Some(kind @ (EffectKind::DamageAll | EffectKind::DamageEachPlayer)) =
                frame.pending.parent_kind
            {
                if !legacy_damage_portion(chain) {
                    return None;
                }
                (
                    chain,
                    kind,
                    DamageBatchOrigin::IndividualDamageInstruction,
                    Some(chain),
                    None,
                    Some(depth),
                )
            } else {
                let amount = late_legacy_group_amount(state, &awaiting, incarnation, owner)?;
                (
                    chain,
                    EffectKind::DamageAll,
                    DamageBatchOrigin::InternalDamage {
                        lifelink_credit: None,
                    },
                    Some(chain),
                    Some(amount),
                    Some(depth),
                )
            }
        };

    let mut queue = Vec::new();
    while let Some(node) = first {
        let late_head = queue.is_empty() && late_amount.is_some();
        if node.context.damage_delivery_owner != Some(owner)
            || (!late_head && !legacy_damage_portion(node))
        {
            break;
        }
        let Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source,
            excess: None,
        } = &node.effect
        else {
            return None;
        };
        let [target] = node.targets.as_slice() else {
            return None;
        };
        if *amount <= 0
            || node.condition.is_some()
            || node.distribution.is_some()
            || node.else_ability.is_some()
            || node.coin_branches.is_some()
            || node.repeat_for.is_some()
            || node.optional
            || node.context.parked_damage_batch.is_some()
            || node.context.settled_damage_guards.as_slice()
                != pending.settled_damage_guards.as_slice()
            || late_amount.is_some_and(|expected| expected != *amount || damage_source.is_some())
        {
            return None;
        }
        let ctx = single_damage_source(state, node, *damage_source)?;
        queue.push(SplitDamagePortion {
            source: ctx.source_id,
            target: target.clone(),
            amount: *amount as u32,
            is_combat: false,
            applied: Vec::new(),
            source_name: ctx.source_name.clone(),
            source_incarnation: ctx.source_incarnation,
            context: Some(ctx.named_source()),
            gate: DamagePortionGate::Pending,
        });
        first = node.sub_ability.as_deref();
    }
    // A flat late group has no printed tail. Its entire raw suffix must be proven.
    if (replaced_depth.is_some() && queue.is_empty()) || (late_amount.is_some() && first.is_some())
    {
        return None;
    }

    let fallback_controller = state
        .objects
        .get(&source)
        .map_or(state.active_player, |obj| obj.controller);
    let mut ctx = damage_context_for_pinned_incarnation(
        state,
        source,
        fallback_controller,
        Some(incarnation),
    );
    if let ProposedEvent::Damage { source_name, .. } = &pending.proposed {
        ctx.source_name.clone_from(source_name);
    }
    let node = ResolvedAbility::new(
        Effect::ResumeDamageBatch {
            kind,
            replaced: Vec::new(),
            remaining: Vec::new(),
            awaiting: Some(awaiting),
        },
        Vec::new(),
        parent.source_id,
        parent.controller,
    );
    let mut carrier = keep_chain_identity(state, node, parent);
    carrier.context.settled_damage_guards = pending.settled_damage_guards.clone();
    carrier.context.damage_delivery_owner = Some(owner);
    carrier.context.damage_batch_id = pending.damage_batch_id;
    carrier.context.direct_damage_result = None;
    carrier.context.parked_damage_batch = Some(Box::new(ParkedDamageBatch {
        split: queue,
        schedule: DamageBatchSchedule {
            origin,
            pause_observers: DamagePauseObservers::All,
            ..DamageBatchSchedule::default()
        },
        awaited_context: Some(ctx.named_source()),
        ..ParkedDamageBatch::default()
    }));
    carrier.trigger_source = parent.trigger_source.clone();
    carrier.sub_ability = first.cloned().map(Box::new);
    Some((carrier, replaced_depth))
}

/// CR 608.2c: keep an existing printed continuation below the adopted single
/// hit. The ordinary delivery-owner fold supplies its damage result in place.
fn legacy_single_damage_spell(
    state: &GameState,
    source: ObjectId,
    incarnation: u64,
    owner: DamageDeliveryOwnerId,
) -> Option<&ResolvedAbility> {
    let root = resolving_damage_spell(state, source, incarnation)?;
    if !matches!(
        root.effect,
        Effect::DealDamage {
            damage_source: None,
            excess: None,
            ..
        }
    ) || root.targets.len() != 1
        || root.multi_target.is_some()
        || joins_next_damage_clause(root)
        || state.damage_dealt_this_turn.iter().any(|record| {
            record.source_id == source && record.source_incarnation == Some(incarnation)
        })
    {
        return None;
    }
    let Some(printed) = root.sub_ability.as_deref() else {
        return (state.resolution_stack.iter().len() == 0).then_some(root);
    };
    let saved = empty_legacy_damage_result_reader(state, owner)?;
    (saved.source_id == root.source_id
        && saved.controller == root.controller
        && saved.cast_occurrence == root.cast_occurrence
        && saved.sub_link == printed.sub_link
        && saved.condition == printed.condition
        && saved.effect == printed.effect)
        .then_some(root)
}

/// The saved continuation has this instruction's owner and is still waiting
/// for its first delivery. Another operation cannot own the same frame.
fn empty_legacy_damage_result_reader(
    state: &GameState,
    owner: DamageDeliveryOwnerId,
) -> Option<&ResolvedAbility> {
    let frame = state.active_ability_continuation_frame()?;
    let pending = &frame.pending;
    (state.resolution_stack.iter().len() == 1
        && pending.parent_kind.is_none()
        && pending.return_result_occurrence.is_none()
        && pending.pending_return_result_producer.is_none()
        && pending.trigger_context.is_none()
        && pending.trigger_firing.is_none()
        && frame.choose_zone_trigger_context.is_none()
        && pending.replacement_action.is_none()
        && pending.chain.context.damage_delivery_owner == Some(owner)
        && matches!(
            pending.chain.context.direct_damage_result,
            Some(DamageInstructionResult::AwaitingDelivery {
                amount: 0,
                excess: None,
                recipient: AwaitedDamageRecipient::None,
                fight_fought_creature: None,
                exact_recipients: _,
            })
        ))
    .then_some(pending.chain.as_ref())
}

/// CR 608.2c: an untagged late re-park can have an empty result-reader marker
/// on a generated hit. Prove that the resolving root has no printed child
/// that could read that result, and that this exact instruction dealt an
/// earlier hit before adopting the marked head.
fn late_legacy_group_amount(
    state: &GameState,
    awaiting: &RawDamagePortion,
    incarnation: u64,
    owner: DamageDeliveryOwnerId,
) -> Option<i32> {
    let saved = empty_legacy_damage_result_reader(state, owner)?;
    let root = resolving_damage_spell(state, awaiting.source, incarnation)?;
    if root.sub_ability.is_some()
        || saved.source_id != root.source_id
        || saved.controller != root.controller
        || !state.damage_dealt_this_turn.iter().any(|record| {
            record.source_id == awaiting.source
                && record.source_incarnation == Some(incarnation)
                && record.amount > 0
                && !record.is_combat
                && record.target != awaiting.target
        })
    {
        return None;
    }
    match &root.effect {
        Effect::DamageAll {
            amount: QuantityExpr::Fixed { value },
            damage_source: None,
            ..
        } if *value > 0 => Some(*value),
        _ => None,
    }
}

fn resolving_damage_spell(
    state: &GameState,
    source: ObjectId,
    incarnation: u64,
) -> Option<&ResolvedAbility> {
    let entry = state.resolving_stack_entry.as_ref()?;
    let StackEntryKind::Spell { card_id, .. } = &entry.kind else {
        return None;
    };
    let object = state.objects.get(&source)?;
    let root = entry.ability()?;
    (entry.id == source
        && entry.source_id == source
        && object.card_id == *card_id
        && object.zone == Zone::Stack
        && object.incarnation == incarnation
        && root.source_id == source
        && root.controller == entry.controller
        && root.condition.is_none()
        && !root.optional
        && root.else_ability.is_none()
        && root.coin_branches.is_none()
        && root.repeat_for.is_none()
        && root.distribution.is_none()
        && root.trigger_source.is_none())
    .then_some(root)
}

/// CR 615.10 + CR 616.1f: return the answered occurrence to its siblings
/// before applying the branch. Both replay and a restored prompt rescan
/// the surviving proposals with their own histories.
fn commit_prevention_answer(
    state: &mut GameState,
    deferred: &mut Vec<DeferredDamageChoice>,
    occurrence: Option<DamageOccurrence>,
    context: Option<NamedDamageSource>,
    rid: crate::types::proposed_event::ReplacementId,
    branch: replacement::ReplacementBranch,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let invalid = || EffectError::InvalidParam("missing optional damage occurrence".into());
    let hit = occurrence.ok_or_else(invalid)?;
    let id = hit.id;
    let pending = state.pending_replacement.as_ref().ok_or_else(invalid)?;
    let chooser = replacement::pending_replacement_chooser(state, pending);
    let mut anchor = take_pending_damage_choice(state, chooser, context).ok_or_else(invalid)?;
    anchor.occurrence = Some(hit);
    deferred.push(anchor);
    replacement::commit_optional_prevention(state, deferred, id, rid, branch, events)?;
    deferred.retain(|leg| leg.amount > 0);
    Ok(())
}

/// CR 616.1 + CR 615.5: run `answer` (an order answer resuming the replacement pipeline) holding
/// riders for the parked two-phase batch awaiting that event's portion: the answer is one of the
/// batch's original choices, so the chosen replacement's action or rider joins the batch's held
/// work (run after its damage) instead of running at the answer. Any other answer runs as is.
/// A grouped answer hands every portion back to the batch, leaving no
/// individual result for the ordinary delivery epilogue.
pub(crate) fn hold_riders_for_awaited_portion(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    answer: impl FnOnce(&mut GameState, &mut Vec<GameEvent>) -> ReplacementResult,
) -> Result<Option<ReplacementResult>, EngineError> {
    let Some((source, incarnation, owner)) =
        state
            .pending_replacement
            .as_ref()
            .and_then(|pending| match &pending.proposed {
                ProposedEvent::Damage {
                    source_id,
                    source_incarnation,
                    ..
                } => Some((
                    *source_id,
                    *source_incarnation,
                    pending.damage_delivery_owner,
                )),
                _ => None,
            })
    else {
        return Ok(Some(answer(state, events)));
    };
    let Some(batch) = awaiting_batch(state, source, incarnation, owner) else {
        return Ok(Some(answer(state, events)));
    };
    let (ability, parked) = damage_resume_parts(batch);
    let mut context = parked.awaited_context;
    let mut redirect = parked.redirect;
    let previous = state
        .pending_replacement
        .as_ref()
        .map(|pending| pending.proposed.clone());
    if redirect.is_none() && replacement::damage_may_require_allocation(state) {
        // CR 614.9: an adopted legacy question predates occurrence ids.
        if let Some(ProposedEvent::Damage { target, .. }) = &previous {
            let mut consult = DamageConsult::default();
            consult.awaited = Some(
                admit_damage(state, &mut consult, target)
                    .expect("a fresh damage batch has room for its first occurrence"),
            );
            redirect = Some(Box::new(consult));
        }
    }
    if context.is_none() && redirect.is_some() {
        // CR 400.7 + CR 608.2h: old saves can carry a pending source
        // incarnation but no named context. Do not read a later incarnation.
        let mut source_context =
            damage_context_for_pinned_incarnation(state, source, ability.controller, incarnation);
        if let Some(pending) = state.pending_replacement.as_ref() {
            source_context.excess_recipient = pending.excess_recipient;
            source_context.lifelink_bonus = pending.lifelink_bonus;
            if let ProposedEvent::Damage { source_name, .. } = &pending.proposed {
                source_context.source_name.clone_from(source_name);
            }
        }
        context = Some(source_context.named_source());
    }
    // CR 608.2f + CR 700.1: restore the actual owner, including inside
    // another batch. Never append a nested answer to its enclosing ledger.
    let display_id = *ability.context.damage_batch_id.get();
    replacement::with_resumed_damage_batch(state, &ability, display_id, |state| {
        open_damage_replacements(
            state,
            ability.context.direct_damage_result.clone(),
            parked.held,
            redirect.as_ref().map(|_| DamageIntercept::Collect),
        );
        // CR 615.13: the answered portion's prevention is part of its batch's one application, so
        // the answer accumulates onto the tally the batch parked.
        let parked_tally = tally_map_from_record_entries(&parked.prevention_tally);
        let enclosing_tally = state.combat_prevention_tally.replace(parked_tally);
        let result = answer(state, events);
        let intercept = take_damage_intercept(state);
        let transferred = redirect.as_mut().and_then(|consult| {
            if let (Some(hit), Some(previous)) = (&mut consult.awaited, &previous) {
                follow_damage_redirect(state, hit, previous);
            }
            let DamageIntercept::Picked(rid, tail) = intercept.as_ref()? else {
                return None;
            };
            let pending = state.pending_replacement.as_ref()?;
            let chooser = replacement::pending_replacement_chooser(state, pending);
            let mut leg = pending_damage_choice(state, chooser, context.clone())?;
            leg.occurrence.clone_from(&consult.awaited);
            leg.auto_choice_tail.clone_from(tail);
            let chosen = replacement::picked_damage_operation(state, &leg, *rid)?;
            consult.decision = Some(DamageDecision::Selected(chosen));
            Some(leg)
        });
        let grouped = if let (Some(consult), Some(DamageIntercept::Prevention(rid, branch))) =
            (&mut redirect, intercept)
        {
            let mut deferred = parked.deferred;
            Some(
                commit_prevention_answer(
                    state,
                    &mut deferred,
                    consult.awaited.take(),
                    context.clone(),
                    rid,
                    branch,
                    events,
                )
                .map(|()| deferred),
            )
        } else {
            None
        };
        let prevention_tally = take_batch_prevention_tally(state);
        state.combat_prevention_tally = enclosing_tally;
        let grouped = grouped.transpose().map_err(|_| EngineError::StaleAction)?;
        let result = grouped.is_none().then_some(result);
        let held = take_held_riders(state);
        // CR 614.9: a capped redirect the answer applied splits a portion off into the batch too.
        let split = take_split_portions(state, context.as_ref());
        let joined_damage_run = state
            .damage_batch_ledger
            .as_ref()
            .and_then(|ledger| ledger.joined_damage_run.clone());
        let damage_batch_id = DisplayOnly::new(state.current_damage_batch_id());
        if let Some(batch) = awaiting_batch(state, source, incarnation, owner) {
            batch.context.damage_batch_id = damage_batch_id;
            if batch.context.parked_damage_batch.is_some()
                || redirect.is_some()
                || !held.is_empty()
                || !split.is_empty()
                || !prevention_tally.is_empty()
            {
                let parked = batch
                    .context
                    .parked_damage_batch
                    .get_or_insert_with(Default::default);
                if let Some(deferred) = grouped {
                    if let Effect::ResumeDamageBatch { awaiting, .. } = &mut batch.effect {
                        *awaiting = None;
                    }
                    parked.awaited_context = None;
                    parked.deferred = deferred;
                } else if redirect.is_some() {
                    parked.awaited_context = context;
                }
                parked.redirect = redirect;
                parked.deferred.extend(transferred);
                parked.held = held;
                if !split.is_empty() {
                    parked.schedule.split = DamageBatchSplit::Split;
                }
                parked.split.extend(split);
                parked.prevention_tally = prevention_tally;
                if joined_damage_run.is_some() {
                    parked.joined_damage_run = joined_damage_run;
                }
            }
        }
        Ok(result)
    })
}

/// CR 120.1 + CR 616.1: a parked batch recognizes its own pending portion.
/// An older ownerless choice can still settle an ownerless batch.
fn awaiting_batch(
    state: &mut GameState,
    source: ObjectId,
    incarnation: Option<u64>,
    owner: Option<DamageDeliveryOwnerId>,
) -> Option<&mut ResolvedAbility> {
    state
        .resolution_stack
        .ability_continuations_from_top_mut()
        .map(|pending| pending.chain.as_mut())
        .find(|chain| {
            chain.context.damage_delivery_owner == owner
                && chain
                    .context
                    .parked_damage_batch
                    .as_ref()
                    .and_then(|parked| parked.awaited_context.as_ref())
                    .is_none_or(|context| {
                        context.snapshot.source_id == source
                            && context.snapshot.source_incarnation == incarnation
                    })
                && matches!(
                    &chain.effect,
                    Effect::ResumeDamageBatch {
                        awaiting: Some(portion),
                        ..
                    } if portion.source == source
                )
        })
}

/// CR 120.4b + CR 616.1e: an order answer for a portion of a parked two-phase batch. Its
/// replaced event joins the batch's survivors, delivered after the batch's remaining portions
/// are replaced, instead of being dealt at once. `false` when the event is not the portion the
/// active batch awaits, so the caller delivers it.
///
/// Redirection preserves the instruction owner and the source (CR 120.1).
/// Independently nested damage can reuse that source while the batch waits.
pub(crate) fn return_answered_portion_to_batch(
    state: &mut GameState,
    ctx: &DamageContext,
    event: &ProposedEvent,
    owner: Option<DamageDeliveryOwnerId>,
) -> bool {
    let ProposedEvent::Damage {
        source_id,
        target,
        amount,
        is_combat,
        source_incarnation,
        ..
    } = event
    else {
        return false;
    };
    let Some(batch) = awaiting_batch(state, *source_id, *source_incarnation, owner) else {
        return false;
    };
    let Effect::ResumeDamageBatch {
        replaced, awaiting, ..
    } = &mut batch.effect
    else {
        unreachable!("awaiting_batch only returns a paused batch");
    };
    *awaiting = None;
    let context = batch
        .context
        .parked_damage_batch
        .as_mut()
        .and_then(|parked| {
            if let Some(consult) = &mut parked.redirect {
                consult.awaited = None;
            }
            parked.awaited_context.take()
        })
        .unwrap_or_else(|| ctx.named_source());
    replaced.push(ReplacedDamagePortion {
        context: context.snapshot,
        target: target.clone(),
        amount: *amount,
        is_combat: *is_combat,
        source_name: context.name,
        committed_recipient: None,
    });
    true
}

/// CR 616.1: complete an answered portion even when it has no surviving
/// damage. The batch still owns the other portions and any newly split child.
pub(crate) fn return_prevented_portion_to_batch(
    state: &mut GameState,
    source: ObjectId,
    incarnation: Option<u64>,
    owner: Option<DamageDeliveryOwnerId>,
) {
    if let Some(batch) = awaiting_batch(state, source, incarnation, owner) {
        if let Effect::ResumeDamageBatch { awaiting, .. } = &mut batch.effect {
            *awaiting = None;
        }
        if let Some(parked) = &mut batch.context.parked_damage_batch {
            parked.awaited_context = None;
            if let Some(consult) = &mut parked.redirect {
                consult.awaited = None;
            }
        }
    }
}

pub(crate) enum DamageAnswer<'a> {
    Order(usize),
    Allocate(&'a [(TargetRef, u32)]),
}

pub(crate) fn is_damage_decision(prompt: &WaitingFor) -> bool {
    matches!(
        prompt,
        WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::DamageBatch,
            ..
        } | WaitingFor::DistributeAmong {
            scope: DistributionScope::DamageReplacement { .. },
            ..
        }
    )
}

pub(in crate::game) fn spell_owns_damage_decision(state: &GameState) -> bool {
    state
        .active_ability_continuation()
        .and_then(|frame| frame.chain.context.parked_damage_batch.as_deref())
        .and_then(|batch| batch.redirect.as_deref())
        .is_some_and(|consult| consult.decision.is_some())
}

pub(in crate::game) fn combat_owns_damage_decision(state: &GameState) -> bool {
    state
        .pending_combat_lifelink
        .as_ref()
        .and_then(|record| record.replacement.as_ref())
        .and_then(|pass| pass.redirect.as_deref())
        .is_some_and(|consult| consult.decision.is_some())
}

/// CR 120.4b + CR 615.12 + CR 616.1: consult exactly the parked instruction.
/// The scratch ledger may enable a rider but cannot drain the owner's held
/// actions, mutate its prevention tally or advance its split queue.
fn inspect_damage_decision<T>(
    state: &mut GameState,
    read: impl FnOnce(
        &GameState,
        &[DeferredDamageChoice],
        &DamageConsult,
        &DamageDecision,
    ) -> Result<T, EngineError>,
) -> Result<T, EngineError> {
    // CR 616.1g: a nested substitute may own a spell decision while its
    // parent combat pass waits. Exactly one consult can own the prompt.
    if combat_owns_damage_decision(state) {
        if spell_owns_damage_decision(state) {
            return Err(EngineError::StaleAction);
        }
        return replacement::inspect_combat_decision(state, read);
    }
    let frame = state
        .active_ability_continuation()
        .ok_or(EngineError::StaleAction)?;
    let (ability, parked) = damage_resume_parts(&frame.chain);
    if !matches!(
        ability.effect,
        Effect::ResumeDamageBatch { awaiting: None, .. }
    ) || ability
        .context
        .damage_delivery_owner
        .is_none_or(|owner| owner.0 == 0 || owner.0 >= state.next_damage_delivery_owner_id)
        || state.pending_replacement.is_some()
    {
        return Err(EngineError::StaleAction);
    }
    let consult = parked.redirect.as_deref().ok_or(EngineError::StaleAction)?;
    let decision = consult.decision.as_ref().ok_or(EngineError::StaleAction)?;
    if consult.awaited.is_some() || parked.awaited_context.is_some() {
        return Err(EngineError::StaleAction);
    }
    replacement::with_damage_batch_context(state, &ability, None, |state| {
        open_damage_replacements(
            state,
            ability.context.direct_damage_result.clone(),
            Vec::new(),
            Some(DamageIntercept::Collect),
        );
        read(state, &parked.deferred, consult, decision)
    })
}

/// CR 614.9 + CR 616.1: validate both the private binding (including the
/// actual replacement definition) and every term shown to the chooser.
fn checked_damage_decision(state: &mut GameState) -> Result<DamageDecision, EngineError> {
    inspect_damage_decision(state, |state, legs, consult, decision| {
        let combat = combat_owns_damage_decision(state);
        if combat && !replacement::combat_decision_is_current(state, consult) {
            return Err(EngineError::StaleAction);
        }
        let mut ids = HashSet::new();
        for leg in legs {
            let hit = leg.occurrence.as_ref().ok_or(EngineError::StaleAction)?;
            if leg.is_combat != combat
                || !live_damage_leg(state, leg)
                || hit.id >= consult.next_id
                || !ids.insert(hit.id)
            {
                return Err(EngineError::StaleAction);
            }
        }
        let selected = match decision {
            DamageDecision::Order { .. } => None,
            DamageDecision::Allocate { chosen, .. } => Some(chosen),
            DamageDecision::Selected(_) | DamageDecision::Assigned { .. } => {
                return Err(EngineError::StaleAction);
            }
        };
        let live = replacement::damage_decision(state, legs, selected)
            .map_err(|_| EngineError::StaleAction)?
            .ok_or(EngineError::StaleAction)?;
        if live != *decision
            || replacement::local_damage_order(state, legs, &live).is_some()
            || replacement::damage_decision_prompt(state, legs, &live)
                .map_err(|_| EngineError::StaleAction)?
                != state.waiting_for
        {
            return Err(EngineError::StaleAction);
        }
        Ok(live)
    })
}

pub(crate) fn validate_restored_damage_decision(state: &mut GameState) -> Result<(), EngineError> {
    if combat_owns_damage_decision(state)
        || spell_owns_damage_decision(state)
        || is_damage_decision(&state.waiting_for)
    {
        checked_damage_decision(state)?;
    }
    Ok(())
}

fn resume_damage_input(
    state: &mut GameState,
    input: Option<DamageDecision>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(consult) = state
        .pending_combat_lifelink
        .as_mut()
        .and_then(|record| record.replacement.as_mut())
        .and_then(|pass| pass.redirect.as_mut())
        .filter(|consult| consult.decision.is_some())
    {
        consult.decision = input;
        let wait = crate::game::combat_damage::resume_pending_combat_lifelink(
            state,
            events.len(),
            None,
            events,
        )
        .ok_or(EngineError::StaleAction)?;
        state.set_waiting_for(wait.clone());
        return Ok(wait);
    }
    let consult = state
        .active_ability_continuation_frame_mut()
        .and_then(|frame| frame.pending.chain.context.parked_damage_batch.as_mut())
        .and_then(|batch| batch.redirect.as_mut())
        .ok_or(EngineError::StaleAction)?;
    consult.decision = input;
    resume_damage_decision(state, events)
}

/// CR 616.1e + CR 614.9: action authorization and dense division validation
/// precede this reducer. Never use target equality to recover an occurrence.
pub(crate) fn answer_damage_decision(
    state: &mut GameState,
    answer: DamageAnswer<'_>,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let input = match (checked_damage_decision(state)?, answer) {
        (DamageDecision::Order { options, .. }, DamageAnswer::Order(index)) => {
            DamageDecision::Selected(
                options
                    .get(index)
                    .ok_or_else(|| EngineError::InvalidAction("unknown damage operation".into()))?
                    .clone(),
            )
        }
        (
            DamageDecision::Allocate {
                chosen, members, ..
            },
            DamageAnswer::Allocate(amounts),
        ) if members.len() == amounts.len() => {
            let shares = members
                .into_iter()
                .zip(amounts.iter().map(|(_, amount)| *amount))
                .collect();
            DamageDecision::Assigned { chosen, shares }
        }
        _ => return Err(EngineError::StaleAction),
    };
    resume_damage_input(state, Some(input), events)
}

/// CR 608.2c + CR 117.3b: the priority placeholder only enables the existing
/// continuation drain. The owner can immediately park another question.
pub(crate) fn resume_damage_decision(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let player = engine::living_priority_seat(state);
    state.set_waiting_for(WaitingFor::Priority { player });
    state.priority_player = player;
    engine::resume_pending_continuation_if_priority(state, events)?;
    Ok(state.waiting_for.clone())
}

/// CR 800.4a + CR 614.9: keep a valid ordered redirect if the original
/// anchor left, but never substitute another host, budget or source.
pub(crate) fn reconcile_damage_decision(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if state.game_end.is_some() || checked_damage_decision(state).is_ok() {
        return Ok(());
    }
    let selected = inspect_damage_decision(state, |state, legs, _, decision| {
        let DamageDecision::Allocate {
            chosen, members, ..
        } = decision
        else {
            return Ok(None);
        };
        let retained = legs
            .iter()
            .filter(|leg| live_damage_leg(state, leg))
            .filter(|leg| {
                leg.occurrence
                    .as_ref()
                    .is_some_and(|hit| members.contains(&hit.id))
            })
            .filter_map(|leg| replacement::picked_damage_operation(state, leg, chosen.rid))
            .find(|op| {
                op.host == chosen.host
                    && op.definition == chosen.definition
                    && op.destination == chosen.destination
            });
        Ok(retained.map(DamageDecision::Selected))
    })?;
    resume_damage_input(state, selected, events)?;
    Ok(())
}

/// CR 120.4b + CR 120.4c: resume a parked two-phase batch (`Effect::ResumeDamageBatch`): its
/// remaining portions go through replacement, then every survivor is delivered. The node is a
/// carrier with no tail rule of its own: the batch runner reports `DamageTail` (CR 608.2c).
pub(crate) fn resolve_resume_damage_batch(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let Effect::ResumeDamageBatch {
        kind,
        replaced,
        remaining,
        awaiting: _,
    } = &ability.effect
    else {
        return Err(EffectError::MissingParam("ResumeDamageBatch".to_string()));
    };
    let replaced = replaced
        .iter()
        .map(|portion| {
            let ctx = DamageContext {
                source_name: portion.source_name.clone(),
                committed_recipient: portion.committed_recipient,
                ..DamageContext::from(portion.context)
            };
            let event = ProposedEvent::Damage {
                source_id: ctx.source_id,
                target: portion.target.clone(),
                amount: portion.amount,
                is_combat: portion.is_combat,
                source_name: ctx.source_name.clone(),
                source_incarnation: ctx.source_incarnation,
                applied: HashSet::new(),
            };
            (ctx, event)
        })
        .collect();
    let portions = remaining
        .iter()
        .map(|portion| BatchPortion::Ungated {
            // CR 120.1 + CR 608.2h: a parked member resumes through the same read it
            // was built with (`member_damage_context`), so batch-time and resume-time
            // reads agree.
            ctx: member_damage_context(
                state,
                portion.source,
                ability.controller,
                &ability.trigger_source,
                None,
            ),
            target: portion.target.clone(),
            amount: portion.amount,
        })
        .collect();
    let kind = *kind;
    let (resume_ability, parked) = damage_resume_parts(ability);
    let display_id = *resume_ability.context.damage_batch_id.get();
    replacement::with_resumed_damage_batch(state, &resume_ability, display_id, |state| {
        run_damage_batch(
            state,
            &resume_ability,
            kind,
            replaced,
            portions,
            parked,
            events,
        )
    })
}

/// CR 120.3 + CR 608.2c: the linked chain a paused damage batch leaves behind —
/// one node per remaining (target, amount) pair, in order, followed by the
/// parent's `sub_ability` tail. With no remaining batch work the chain is just
/// the tail, so the downstream chain still resumes after the pending
/// replacement choice. `None` when there is neither. Each remaining node keeps
/// the chain's identity and the batch's settled guards
/// ([`keep_chain_identity`]); the tail takes the chain-context hand-off
/// ([`stashed_tail`]).
fn remaining_damage_head(
    state: &mut GameState,
    ability: &ResolvedAbility,
    damage_source_id: ObjectId,
    remaining: impl IntoIterator<Item = (TargetRef, u32)>,
    dealt_before_pause: &[RecordedDamageDealt],
) -> Option<ResolvedAbility> {
    let head = remaining_damage_chain(state, ability, damage_source_id, remaining);
    let tail = ability
        .sub_ability
        .as_ref()
        .map(|sub| stashed_tail(state, sub, ability, dealt_before_pause));
    match head {
        Some(mut head) => {
            if let Some(tail) = tail {
                append_to_sub_chain(&mut head, tail);
            }
            Some(head)
        }
        None => tail,
    }
}

/// CR 113.7a + CR 608.2h: Link the remaining (target, amount) recipients into a
/// `sub_ability` chain. Every node keeps the parent's latched trigger source so a
/// departed source is still evaluated by its last known information.
fn remaining_damage_chain(
    state: &GameState,
    ability: &ResolvedAbility,
    damage_source_id: ObjectId,
    remaining: impl IntoIterator<Item = (TargetRef, u32)>,
) -> Option<ResolvedAbility> {
    // CR 113.7a + CR 400.7: a node dealing the ability's OWN source damage keeps
    // the activation's source stamps, so the resumed share is dealt by the same
    // incarnation. A node whose source is a target creature (or anything other
    // than the ability's own source) must not inherit them.
    let own_source = damage_source_id == ability.source_id
        && match &ability.effect {
            Effect::DealDamage { damage_source, .. }
            | Effect::DamageAll { damage_source, .. }
            | Effect::DamageEachPlayer { damage_source, .. } => damage_source.is_none(),
            _ => false,
        };
    // CR 120.1 + CR 400.7 + CR 608.2h: a resumed portion for a dealer the clause
    // names (`TriggeringSource`, `EventTarget` or `AttachedHost`) carries that
    // dealer's pinned incarnation so a departed attacker/spell/damaged permanent/host
    // still resolves via its exit LKI after a replacement pause.
    let named_dealer_incarnation = if own_source {
        None
    } else {
        match named_damage_dealer(&ability.effect) {
            Some(Some(DamageSource::TriggeringSource)) => {
                state.current_trigger_event.as_ref().and_then(|ev| {
                    crate::game::targeting::event_context_incarnation(
                        &TargetFilter::TriggeringSource,
                        ev,
                        damage_source_id,
                    )
                    .map(|pin| pin.incarnation)
                })
            }
            Some(Some(DamageSource::EventTarget)) => {
                state.current_trigger_event.as_ref().and_then(|ev| {
                    crate::game::targeting::event_target_incarnation_for_state(
                        state,
                        ev,
                        damage_source_id,
                    )
                    .map(|pin| pin.incarnation)
                })
            }
            // CR 303.4b + CR 301.5a: the source's attachment host is bound by the
            // attachment, not by an event.
            Some(Some(DamageSource::AttachedHost)) => attached_damage_dealer(state, ability)
                .filter(|host| host.object_id == damage_source_id)
                .map(|host| host.incarnation),
            _ => None,
        }
    };
    let node = |target, amount| {
        let mut node = build_remaining_damage_node(ability, damage_source_id, target, amount);
        // CR 120.1 + CR 608.2h: keep the host's trigger latch ONLY when the host
        // is the damage source; otherwise strip it so the resumed portion cannot
        // revert to the ability's host permanent.
        node.trigger_source = trigger_latch_for_member(&ability.trigger_source, damage_source_id);
        let mut node = keep_chain_identity(state, node, ability);
        node.context.direct_damage_result = Some(DamageInstructionResult::ContinuationPortion);
        node.context.damage_delivery_owner = current_damage_delivery_owner();
        node.context.damage_batch_id = DisplayOnly::new(state.current_damage_batch_id());
        if own_source {
            node.source_incarnation = ability.source_incarnation;
            node.announced_source_incarnation = ability.announced_source_incarnation;
        } else if let Some(incarnation) = named_dealer_incarnation {
            node.source_incarnation = Some(incarnation);
        }
        node
    };
    let mut iter = remaining.into_iter();
    let (first_target, first_amount) = iter.next()?;
    let mut head = node(first_target, first_amount);
    for (target, amount) in iter {
        append_to_sub_chain(&mut head, node(target, amount));
    }
    Some(head)
}

/// CR 608.2c + CR 616.1e: Clone a damage effect's `sub_ability` tail for a
/// paused-continuation stash (shared by every `stash_*` pause helper in this
/// module), carrying the parent's object referent (e.g. Lady Loki's injected
/// exile-until hit) into the re-parented tail — but ONLY when the non-pause path
/// would have propagated it. Gating by the exact same
/// `should_propagate_parent_targets` predicate `resolve_ability_chain` uses
/// makes every pause path CONVERGE with the non-pause path: for a plain
/// multi-target `DealDamage` whose sub is `Resolution`-timed or
/// `ExiledBySource`-scoped (or that carries its own targets), the guard returns
/// false and no object target leaks; for Lady Loki's `CastFromZone
/// { target: ParentTarget }` tail (empty targets, non-`Resolution` timing) it
/// returns true and the hit is preserved so the free cast still addresses it.
///
/// The tail also takes the same chain-context hand-off as the generic pause path, so
/// a kicker survives the park (Hurloon Battle Hymn, "If this spell was kicked, you
/// gain 4 life."). The context object is `None` because `resolve_chain_body` has
/// already set it recursively on `ability`.
///
/// CR 608.2c + CR 616.1: the tail is this instruction's direct child, so it reads
/// this instruction's damage result — never one `ability` inherited from an earlier
/// damage instruction. A tail not yet awaiting delivery starts `AwaitingDelivery`
/// seeded with `dealt_before_pause`; a continuation portion's tail that already
/// awaits delivery folds `dealt_before_pause` into its existing accumulator.
fn stashed_tail(
    state: &mut GameState,
    sub: &ResolvedAbility,
    ability: &ResolvedAbility,
    dealt_before_pause: &[RecordedDamageDealt],
) -> ResolvedAbility {
    let mut tail = sub.clone();
    let owner = current_damage_delivery_owner();
    if let Some(owner) = owner {
        fold_snapshots_into_chain_awaiting_delivery(&mut tail, owner, dealt_before_pause);
    }
    let propagate_parent_targets = !state.current_step_targets_hydrated_from_event_context;
    if propagate_parent_targets
        && crate::game::effects::should_propagate_parent_targets(ability, &tail)
    {
        tail.mirror_targets_from(ability);
    }
    crate::game::effects::apply_parent_chain_context(&mut tail, ability, None, state);
    // CR 608.2c: an unswapped "instead" sub's base clause is this node's next instruction, and
    // the non-pause path binds it against this node (`resolve_chain_body`), not against the
    // override it is parked under. Bind it here the same way, so the parked base clause meets
    // the recipient the unpaused one does (Searing Blaze's second clause after a pause in its
    // first, under Furnace of Rath).
    if tail
        .condition
        .as_ref()
        .is_some_and(|condition| condition.is_instead_override())
    {
        if let Some(base) = tail.else_ability.as_deref_mut() {
            if propagate_parent_targets
                && crate::game::effects::should_propagate_parent_targets(ability, base)
            {
                base.mirror_targets_from(ability);
            }
            crate::game::effects::apply_parent_chain_context(base, ability, None, state);
        }
    }
    if !crate::game::effects::chain_awaits_damage_delivery(&tail, owner) {
        // A fresh repeated instruction shares one capture across its iterations.
        // Its first parked reader must receive deliveries from earlier iterations,
        // while a continuation adds only the portion it just delivered.
        let owned_prefix = (owner.is_some() && !super::is_damage_continuation_node(ability))
            .then(|| damage_deliveries_since(0));
        let awaiting = new_awaiting_damage_result_from_snapshots(
            state,
            ability,
            owned_prefix.as_deref().unwrap_or(dealt_before_pause),
            super::exact_recipient_accumulator(&tail),
        );
        tail.set_direct_damage_result(Some(awaiting), owner);
    }
    tail
}

/// CR 608.2c: a node parked for a remaining recipient is the same instruction of the same
/// spell or ability. `resolve_chain_body` evaluates the next node's gate against this node
/// and hands this node's context on, so it carries the chain's (Nibelheim Aflame, "If this
/// spell was cast from a graveyard"; Tannuk, "the second time this ability has resolved").
/// A drain runs at depth 1, so the index counts no resolution.
fn keep_chain_identity(
    state: &GameState,
    mut node: ResolvedAbility,
    ability: &ResolvedAbility,
) -> ResolvedAbility {
    node.context = ability.context.clone();
    node.ability_index = ability.ability_index;
    node.inherit_announced_usage_key(ability.announced_usage_key.as_deref());
    // CR 608.2f + CR 700.1: a remaining portion of a simultaneous batch keeps the guards
    // the batch read; nothing else is such a portion (`apply_parent_chain_context`).
    node.context.settled_damage_guards = replacement::settled_damage_guards(state).into();
    // CR 616.1 + CR 101.4: deferred choices and held riders belong to the batch that parks
    // them only.
    node.context.parked_damage_batch = None;
    node
}

/// CR 120.2b: the one object a damage node names as the dealer: `Some(None)` for the
/// spell or ability itself. `None` for any other effect, and for a node with several
/// sources.
pub(crate) fn named_damage_dealer(effect: &Effect) -> Option<Option<DamageSource>> {
    match effect {
        Effect::DealDamage { damage_source, .. }
        | Effect::DamageAll { damage_source, .. }
        | Effect::DamageEachPlayer { damage_source, .. } => Some(*damage_source),
        _ => None,
    }
}

/// CR 120.1 + CR 303.4b + CR 301.5a + CR 608.2h: the exact incarnation that deals an
/// `AttachedHost` clause's damage ("enchanted creature deals ..."): the source's
/// current host, or the host as it most recently existed once it has left.
///
/// `None` when the effect names another dealer, when no host is provable, and when
/// the host is phased out (CR 702.26b: it can't affect anything). The caller must
/// then deal no damage; the attachment itself never deals it.
pub fn attached_damage_dealer(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<ObjectIncarnationRef> {
    if named_damage_dealer(&ability.effect) != Some(Some(DamageSource::AttachedHost)) {
        return None;
    }
    source_attachment_host_as_last_existed(state, ability)
}

/// CR 608.2c: the node holding this clause's next instruction, when it is unconditional: a
/// `ContinuationStep` sub, or the base clause of an unswapped "instead" sub (Searing Blaze
/// lowers its printed second clause to that sub's `else_ability`).
fn next_damage_clause(node: &ResolvedAbility) -> Option<&ResolvedAbility> {
    let sub = node
        .sub_ability
        .as_deref()
        .filter(|sub| sub.sub_link == SubAbilityLink::ContinuationStep)?;
    match &sub.condition {
        None => Some(sub),
        Some(condition) if condition.is_instead_override() => {
            match super::instead_declined_continuation(sub) {
                Some(super::InsteadDeclined::Else(base)) => Some(base),
                _ => None,
            }
        }
        Some(_) => None,
    }
}

/// CR 608.2f: does this node's clause and the next one form one simultaneous action? One
/// dealer, one sentence: Chandra's Outrage, "deals 4 damage to target creature and 2 damage
/// to that creature's controller." A `SequentialSibling` or a conditioned node is a later
/// instruction (Misthios's Fury). A different dealer is too: the AST doesn't mark Alpha
/// Brawl's "then each of those creatures deals damage", and that card's ruling says "The
/// two parts of Alpha Brawl's effect happen sequentially".
fn joins_next_damage_clause(node: &ResolvedAbility) -> bool {
    next_damage_clause(node).is_some_and(|next| {
        named_damage_dealer(&node.effect).is_some()
            && named_damage_dealer(&node.effect) == named_damage_dealer(&next.effect)
    })
}

/// CR 608.2f + CR 615.5: the target and each other object matching it
/// receive one simultaneous instruction, even with a lone prevention rider.
fn is_targeted_damage_fanout(head: &ResolvedAbility) -> bool {
    use crate::types::ability::{FilterProp, SharedQualityRelation};

    let Effect::DealDamage {
        target: TargetFilter::Typed(primary),
        amount,
        ..
    } = &head.effect
    else {
        return false;
    };
    let Some(Effect::DamageAll {
        target: TargetFilter::Typed(population),
        amount: other_amount,
        player_filter: None,
        ..
    }) = next_damage_clause(head).map(|next| &next.effect)
    else {
        return false;
    };
    amount == other_amount
        && primary.type_filters == population.type_filters
        && population.properties.iter().any(|prop| matches!(
            prop, FilterProp::DistinctFrom { reference } if matches!(**reference, TargetFilter::ParentTarget)
        ))
        && population.properties.iter().any(|prop| match prop {
            FilterProp::SameNameAsParentTarget => true,
            FilterProp::SharesQuality {
                reference: Some(reference),
                relation: SharedQualityRelation::Shares,
                ..
            } => matches!(**reference, TargetFilter::ParentTarget),
            _ => false,
        })
}

pub(super) type DamagePortion = (DamageContext, TargetRef, u32);

pub(super) struct JoinedDamageRun {
    pub(super) tail_anchor: Box<ResolvedAbility>,
    pub(super) portions: Vec<DamagePortion>,
    pub(super) identity: JoinedDamageRunIdentity,
}

/// CR 608.2f + CR 120.4b + CR 615.12: a same-source joined instruction
/// delivers its damage before any prevention effect's additional action.
/// Bind its destinations against the same state, before any portion acts.
#[inline(never)]
pub(super) fn prepare_joined_damage_run(
    state: &mut GameState,
    ability: &ResolvedAbility,
) -> Option<JoinedDamageRun> {
    if !joins_next_damage_clause(ability) || !can_collect_joined_damage(ability) {
        return None;
    }
    let source = single_damage_source(state, ability, named_damage_dealer(&ability.effect)?)?;

    let mut tail_anchor: Option<Box<ResolvedAbility>> = None;
    let mut portions = Vec::new();
    let mut missing_referent = state.last_parent_target_missing_reason;
    loop {
        let parent = tail_anchor.as_deref().unwrap_or(ability);
        if !joins_next_damage_clause(parent) {
            break;
        }
        let next = next_damage_clause(parent).expect("joined clause has a successor");
        // An announced player is bound on the resolving stack entry. A child
        // that reads a preceding result amount still needs that result first.
        if next.condition.is_some()
            || !can_collect_joined_damage(next)
            || super::effect_relays_the_shared_amount(&next.effect)
            || next.source_id != ability.source_id
            || next.controller != ability.controller
        {
            break;
        }
        let mut bound = Box::new(next.clone());
        let subject = super::one_sided_fight_subject_binding(parent, next);
        if subject.is_none() && super::should_propagate_parent_targets(parent, next) {
            bound.replace_target_occurrences(super::inherited_parent_occurrences(parent, next));
        }
        super::bind_parent_chain_context(&mut bound, parent, None, missing_referent, state);
        if let Some(subject) = subject {
            super::bind_one_sided_fight_subject(&mut bound, subject);
        }
        let bound = match crate::game::targeting::bind_resolution_attachment_hosts(state, &bound) {
            crate::game::targeting::ResolutionHostBinding::Bound(bound) => bound,
            crate::game::targeting::ResolutionHostBinding::NotApplicable => bound,
            _ => break,
        };
        if bound
            .sub_ability
            .as_deref()
            .is_some_and(|sub| super::instead_swap_applies(state, &bound, sub))
        {
            break;
        }
        let effective = super::hydrate_event_context_targets(state, &bound);
        if super::fails_shared_quality(state, &effective) {
            break;
        }
        let Some(next_source) = named_damage_dealer(&effective.effect)
            .and_then(|dealer| single_damage_source(state, &effective, dealer))
        else {
            break;
        };
        if (next_source.source_id, next_source.source_incarnation)
            != (source.source_id, source.source_incarnation)
        {
            break;
        }
        let Some(next_portions) = collect_joined_damage_portions(state, &effective, next_source)
        else {
            break;
        };
        // Any accepted first hand-off receives the pending relay. Inside the
        // run nothing writes a new relay between the remaining hand-offs.
        missing_referent = None;
        portions.extend(next_portions);
        tail_anchor = Some(bound);
    }

    let tail_anchor = tail_anchor?;
    let source_incarnation = source.source_incarnation?;
    let mut first_portions = collect_joined_damage_portions(state, ability, source.clone())?;
    first_portions.append(&mut portions);
    let proposals =
        first_portions.iter().filter_map(
            |(ctx, target, amount)| match pre_replacement_damage_gate(
                state, ctx, target, *amount, false,
            ) {
                DamageGateOutcome::Proposed(event) => Some(event),
                DamageGateOutcome::Gated => None,
            },
        );
    let targeted_fanout = first_portions.len() > 1 && is_targeted_damage_fanout(ability);
    // CR 120.3f + CR 702.15b + CR 608.2f: lifelink gains life for the
    // source's simultaneous damage across all recipients.
    if !source.has_lifelink
        && !targeted_fanout
        && !replacement::damage_may_have_unpreventable_rider(
            state,
            source.source_id,
            source.source_incarnation,
        )
        && !replacement::damage_may_have_one_shot_source_replacement(state, source.source_id)
        && !replacement::damage_replacements_need_joined_run(state, proposals)
    {
        return None;
    }
    Some(JoinedDamageRun {
        tail_anchor,
        portions: first_portions,
        identity: JoinedDamageRunIdentity {
            source: ObjectIncarnationRef {
                object_id: source.source_id,
                incarnation: source_incarnation,
            },
            applications: Vec::new(),
        },
    })
}

fn can_collect_joined_damage(ability: &ResolvedAbility) -> bool {
    !super::is_damage_continuation_node(ability)
        && ability.context.parked_damage_batch.is_none()
        && super::is_plain_instruction(ability)
        && !awaits_resolution_recipient_choice(ability)
        && (ability.distribution.is_some()
            || crate::game::ability_utils::resolution_time_division(ability).is_none())
        && named_damage_dealer(&ability.effect) != Some(Some(DamageSource::EachTarget))
}

fn collect_joined_damage_portions(
    state: &GameState,
    ability: &ResolvedAbility,
    mut ctx: DamageContext,
) -> Option<Vec<DamagePortion>> {
    match &ability.effect {
        Effect::DealDamage { amount, excess, .. } => {
            ctx.excess_recipient = active_excess_recipient(state, &ctx, *excess);
            // CR 120.1 + CR 107.1b: the damage amount (a power/toughness Sum is
            // exact; see resolve_amount_with_targets), floored at 0.
            let amount = resolve_amount_with_targets(state, amount, ability);
            Some(collect_deal_damage_portions(
                ability,
                &ctx,
                damage_recipients(state, ability),
                amount,
            ))
        }
        Effect::DamageAll { .. } => {
            let CollectedDamage {
                context,
                recipient_amounts,
            } = collect_all_damage(state, ability).ok()??;
            Some(
                recipient_amounts
                    .into_iter()
                    .map(|(target, amount)| (context.clone(), target, amount))
                    .collect(),
            )
        }
        Effect::DamageEachPlayer { .. } => {
            let CollectedPlayerDamage {
                context,
                amount,
                players,
            } = collect_each_player_damage(state, ability).ok()??;
            Some(collect_player_damage_portions(
                state, ability, &context, amount, players,
            ))
        }
        _ => None,
    }
}

pub(super) fn resolve_joined_damage_run(
    state: &mut GameState,
    ability: &ResolvedAbility,
    tail_anchor: &ResolvedAbility,
    portions: Vec<DamagePortion>,
    identity: JoinedDamageRunIdentity,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let kind = EffectKind::from(&ability.effect);
    let schedule = DamageBatchSchedule {
        origin: DamageBatchOrigin::IndividualDamageInstruction,
        split: DamageBatchSplit::Split,
        pause_observers: DamagePauseObservers::All,
    };
    let mut tail_anchor_with_identity = tail_anchor.clone();
    tail_anchor_with_identity.context.joined_damage_run = Some(Box::new(identity.clone()));
    replacement::with_damage_batch(state, ability, |state| {
        if let Some(ledger) = state.damage_batch_ledger.as_mut() {
            ledger.joined_damage_run = Some(Box::new(identity.clone()));
        }
        // The stash hands off from the last bound node. Its targets exclude
        // dispatch-only hydration, which preparation used only to collect hits.
        let previously_hydrated =
            std::mem::take(&mut state.current_step_targets_hydrated_from_event_context);
        let result = run_object_damage_batch(
            state,
            &tail_anchor_with_identity,
            kind,
            schedule,
            portions,
            events,
        );
        state.current_step_targets_hydrated_from_event_context = previously_hydrated;
        result
    })
}

/// CR 608.2f + CR 700.1: read the guards once for a joined run of damage clauses
/// and stamp every clause of the run, so each opens its batch under the same reading
/// (Undergrowth Champion ruling: "its prevention effect will apply once to all that damage").
/// `None` when this node starts no run, or when nothing on the board has a guard. The stamp
/// is the carrier a remaining portion already uses, so a pause inside the run composes.
/// Boxed and kept out of line: `resolve_chain_body` recurses once per instruction, and the
/// stamped clone must not sit on each of its frames.
#[inline(never)]
pub(super) fn settle_joined_damage_run(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<Box<ResolvedAbility>> {
    if !ability.context.settled_damage_guards.is_empty() || !joins_next_damage_clause(ability) {
        return None;
    }
    let guards = replacement::read_damage_guards(state);
    if guards.is_empty() {
        return None;
    }
    let mut stamped = Box::new(ability.clone());
    let mut node = &mut *stamped;
    loop {
        node.context.settled_damage_guards = guards.clone().into();
        if !joins_next_damage_clause(node) {
            return Some(stamped);
        }
        // `joins_next_damage_clause` held, so this is `next_damage_clause`'s node. An
        // unswapped "instead" sub is stamped too: a pause in the head forwards it, and its
        // else clause resolves under its context (Searing Blaze under Furnace of Rath).
        let sub = node.sub_ability.as_deref_mut()?;
        node = match sub.condition {
            None => sub,
            Some(_) => {
                sub.context.settled_damage_guards = guards.clone().into();
                sub.else_ability.as_deref_mut()?
            }
        };
    }
}

/// CR 120.4a + CR 608.2c + CR 702: Resolve an excess-redirect rider against
/// the actual damage source. Unconditional riders apply directly; keyword-gated
/// riders apply only while the source has the named effective keyword.
fn active_excess_recipient(
    state: &GameState,
    ctx: &DamageContext,
    excess: Option<ExcessRecipient>,
) -> Option<ExcessRecipient> {
    match excess {
        Some(ExcessRecipient::TargetController {
            source_keyword: None,
        }) => Some(ExcessRecipient::TargetController {
            source_keyword: None,
        }),
        Some(ExcessRecipient::TargetController {
            source_keyword: Some(keyword),
        }) if keywords::object_has_effective_keyword_kind(state, ctx.source_id, keyword) => {
            Some(ExcessRecipient::TargetController {
                source_keyword: None,
            })
        }
        _ => None,
    }
}

/// CR 608.2c: where the not-yet-applied portions of a division go when a
/// replacement choice pauses it. Instructions are followed in the order
/// written, so a resumed CR 608.2d division runs ahead of the tail its own
/// pause already parked in the continuation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemainingDamageSplice {
    /// The node still carries its own `sub_ability` tail; remaining portions
    /// (then the tail) go to the END of the continuation.
    AfterContinuation,
    /// A resumed CR 608.2d division whose tail the pause already parked;
    /// remaining portions go AHEAD of the continuation.
    BeforeContinuation,
}

/// CR 120.1: Deal N damage — reduces life for players, marks damage on creatures.
/// Reads amount from `Effect::DealDamage { amount }`.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_damage(
        state,
        ability,
        RemainingDamageSplice::AfterContinuation,
        events,
    )
    .map(|_| ())
}

/// CR 608.2d + CR 608.2c: resume a resolution-time division paused by
/// [`pause_for_resolution_division`]. The chosen portions are stamped into the
/// stored node's `distribution`; no player receives priority between the choice
/// and the damage (the division is part of applying the effect).
///
/// CR 608.2f + CR 700.1: the chosen portions are one simultaneous batch, opened
/// here as `resolve` opens one — under the guards the stored node carries, else
/// a fresh read — because the resume re-enters below `resolve`.
pub(crate) fn resume_resolution_division(
    state: &mut GameState,
    pending_effect: &ResolvedAbility,
    distribution: &[(TargetRef, u32)],
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let mut stamped = pending_effect.clone();
    stamped.distribution = Some(distribution.to_vec());
    resolve_damage(
        state,
        &stamped,
        RemainingDamageSplice::BeforeContinuation,
        events,
    )
    .map(|_| ())
}

/// CR 608.2d + CR 115.10a: the objects an untargeted resolution-time division
/// may be made among — the node's recipient population (a tracked set bound
/// earlier in this resolution) as it exists on the battlefield now.
fn resolution_division_candidates(state: &GameState, ability: &ResolvedAbility) -> Vec<ObjectId> {
    let Effect::DealDamage { target, .. } = &ability.effect else {
        return Vec::new();
    };
    let effective_filter = crate::game::effects::resolved_object_filter(state, ability, target);
    let ctx = filter::FilterContext::from_ability(ability);
    state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter(|id| filter::matches_target_filter(state, *id, &effective_filter, &ctx))
        .collect()
}

/// CR 608.2d + CR 608.2h + CR 115.10a: an untargeted division is chosen while the
/// effect is applied. `total` was determined once, before the choice (CR 608.2h).
/// With nothing to divide or nobody to divide it among, the effect does as much
/// as possible — nothing (CR 609.3). With exactly one candidate the only legal
/// division is applied directly. Otherwise the chooser (`target_chooser`, e.g.
/// the target's controller; default the controller) is asked; the paused node is
/// stored without its tail, which the chain's auto-stash parks in the
/// continuation. The damage follows the choice with no priority window.
fn pause_for_resolution_division(
    state: &mut GameState,
    ability: &ResolvedAbility,
    unit: crate::types::game_state::DistributionUnit,
    total: u32,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let candidates = resolution_division_candidates(state, ability);
    if total == 0 || candidates.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }
    if let [only] = candidates.as_slice() {
        let mut stamped = ability.clone();
        stamped.distribution = Some(vec![(TargetRef::Object(*only), total)]);
        // CR 608.2c: instructions are followed in order. The enclosing chain
        // owns the trailing instruction; a replacement-choice pause inside this
        // recursive resolution must not park a second copy of it.
        stamped.sub_ability = None;
        // CR 608.2f: the division is applied inside the batch its instruction opened.
        return resolve_with_splice(
            state,
            &stamped,
            RemainingDamageSplice::AfterContinuation,
            events,
        )
        .map(|_| ());
    }
    let player = crate::game::targeting::target_choosing_player(state, ability);
    let mut node = ability.clone();
    node.sub_ability = None;
    node.else_ability = None;
    node.context.damage_delivery_owner = current_damage_delivery_owner();
    node.context.damage_batch_id = DisplayOnly::new(state.current_damage_batch_id());
    state.set_waiting_for(crate::types::game_state::WaitingFor::DistributeAmong {
        player,
        total,
        targets: candidates.into_iter().map(TargetRef::Object).collect(),
        unit,
        scope: crate::types::game_state::DistributionScope::ResolutionCandidates {
            pending_effect: Box::new(node),
        },
    });
    Ok(())
}

/// CR 120.3 + CR 616.1e + CR 608.2c: park the not-yet-applied portions of a
/// division while a replacement choice is pending. `AfterContinuation` is the
/// announced-division behaviour (the tail is still attached to this node, so the
/// remaining portions and then the tail go to the END of the continuation);
/// `BeforeContinuation` is a resumed CR 608.2d division, whose tail the pause
/// already parked — the remaining portions must run AHEAD of it.
fn stash_remaining_distribution(
    state: &mut GameState,
    ability: &ResolvedAbility,
    damage_source_id: ObjectId,
    remaining: impl IntoIterator<Item = (TargetRef, u32)>,
    splice: RemainingDamageSplice,
    dealt_before_pause: &[RecordedDamageDealt],
) {
    match splice {
        RemainingDamageSplice::AfterContinuation => {
            stash_remaining_damage_chain(
                state,
                ability,
                damage_source_id,
                remaining,
                dealt_before_pause,
            );
        }
        RemainingDamageSplice::BeforeContinuation => {
            if ability.sub_ability.is_none()
                && crate::game::effects::is_damage_continuation_node(ability)
            {
                if let Some(owner) = current_damage_delivery_owner() {
                    fold_snapshots_into_stack_awaiting_delivery(state, owner, dealt_before_pause);
                }
            }
            if let Some(head) = remaining_damage_head(
                state,
                ability,
                damage_source_id,
                remaining,
                dealt_before_pause,
            ) {
                super::prepend_to_pending_continuation(state, head);
            }
        }
    }
}

/// CR 608.2f + CR 700.1: one damage instruction as one simultaneous batch, reporting who
/// places its tail.
fn resolve_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    splice: RemainingDamageSplice,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    replacement::with_damage_batch(state, ability, |state| {
        resolve_with_splice(state, ability, splice, events)
    })
}

/// The body of [`resolve`] and [`resume_resolution_division`], run inside the
/// damage batch each opens; `splice` says where a pause parks the remaining
/// portions of a division.
fn resolve_with_splice(
    state: &mut GameState,
    ability: &ResolvedAbility,
    splice: RemainingDamageSplice,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let (num_dmg, damage_source, target_filter): (u32, Option<DamageSource>, &TargetFilter) =
        match &ability.effect {
            Effect::DealDamage {
                amount,
                damage_source,
                target,
                excess: _,
            } => (
                // CR 120.1 + CR 107.1b: the damage amount (a power/toughness Sum is
                // exact; see resolve_amount_with_targets), floored at 0.
                resolve_amount_with_targets(state, amount, ability),
                *damage_source,
                target,
            ),
            _ => return Err(EffectError::MissingParam("DealDamage amount".to_string())),
        };

    // CR 120.1 + CR 601.2c + CR 208.1 + CR 608.2: Multi-source per-power damage —
    // "up to N / any number of target creatures you control each deal damage
    // equal to their power to <recipient>". Every leading object target is an
    // independent source; the LAST object target is the shared recipient. Each
    // source deals damage equal to its OWN power (CR 208.1: power is a modifiable
    // characteristic; CR 608.2: read as the effect resolves), re-resolved against
    // a single-source target slice so `Power{Target}` reads that member, not the
    // first slot. Diverges from the single-source `Target` path (which reads
    // `targets[0]` and damages `targets[1..]`), so it is handled separately.
    if matches!(damage_source, Some(DamageSource::EachTarget)) {
        return resolve_each_target_power_damage(state, ability, target_filter, events);
    }

    // CR 120.3: Determine damage source.
    let Some(mut ctx) = single_damage_source(state, ability, damage_source) else {
        no_damage_source_resolved(ability, events);
        return Ok(DamageTail::Caller);
    };

    // CR 120.4a + CR 608.2c: attach the active excess-redirect rider parsed onto
    // this DealDamage so its resolution can redirect excess to the target's
    // controller. Keyword-gated riders read the resolved damage
    // source (for DamageSource::Target, the first object target), not the spell.
    if let Effect::DealDamage { excess, .. } = &ability.effect {
        ctx.excess_recipient = active_excess_recipient(state, &ctx, *excess);
    }

    // CR 608.2d + CR 115.10a: an untargeted division is chosen while the effect
    // is applied — pause (or auto-apply) before any of its damage is dealt.
    if ability.distribution.is_none() {
        if let Some(unit) = crate::game::ability_utils::resolution_time_division(ability) {
            return pause_for_resolution_division(state, ability, unit.clone(), num_dmg, events)
                .map(|()| DamageTail::Caller);
        }
    }

    // CR 120.1 + CR 608.2c: Resolve effective damage targets.
    //
    // `SelfRef` is the printed-name anaphor (`~`) — always resolves to the
    // source object regardless of `ability.targets`. Short-circuit BEFORE the
    // `ability.targets.is_empty()` fallback so chained
    // `DealDamage { target: SelfRef }` sub-abilities don't inherit the
    // parent's targets via chain propagation in
    // `effects::mod.rs::resolve_ability_chain` (issue #323 class).
    //
    // Other implicit-target filters (`Controller`) keep the pre-existing
    // "fall back when targets are empty" semantic.
    let effective_targets = damage_recipients(state, ability);
    // CR 608.2b: when a divided-damage spell or ability has some illegal targets
    // at resolution, the original division still applies but damage assigned to
    // illegal targets (pruned from `effective_targets`) is not dealt at all.
    let live_distribution: Option<Vec<(TargetRef, u32)>> =
        ability.distribution.as_ref().map(|dist| {
            dist.iter()
                .filter(|(target, _)| effective_targets.contains(target))
                .cloned()
                .collect()
        });
    let recipients = live_distribution
        .as_ref()
        .map_or(effective_targets.len(), Vec::len);
    if let Some(schedule) = damage_instruction_schedule(state, ability, &ctx, recipients) {
        let portions = collect_deal_damage_portions(ability, &ctx, effective_targets, num_dmg);
        return run_object_damage_batch(
            state,
            ability,
            EffectKind::from(&ability.effect),
            schedule,
            portions,
            events,
        );
    }

    // CR 601.2d: If the caster distributed damage among targets at cast time,
    // apply per-target amounts from ability.distribution instead of uniform damage.
    // CR 608.2c + CR 616.1: a rider that left its prompt standing holds the remaining
    // recipients behind its answer (`park_recipients_behind_paused_rider`).
    let boundary = state.resolution_stack.capture_child_boundary();
    let dealing_from = damage_delivery_mark();
    let attribution =
        if legacy_damage_portion(ability) || splice == RemainingDamageSplice::BeforeContinuation {
            DamageAttribution::Unnamed
        } else {
            DamageAttribution::for_resolution(state, ability)
        };
    let mut attribution = attribution.for_recipients(state, recipients);
    if let Some(distribution) = live_distribution.as_deref() {
        for (i, (target, amount)) in distribution.iter().enumerate() {
            match apply_damage_to_target_naming(
                state,
                &ctx,
                target.clone(),
                *amount,
                false,
                &mut attribution,
                events,
            )? {
                DamageResult::Applied(_)
                    if replacement::damage_batch_has_paused_rider(state)
                        && park_recipients_behind_paused_rider(
                            state,
                            ability,
                            distribution[i + 1..]
                                .iter()
                                .map(|(t, a)| (ctx.source_id, t.clone(), *a)),
                            boundary,
                        )? =>
                {
                    return Ok(DamageTail::Caller);
                }
                DamageResult::Applied(_) => {}
                DamageResult::NeedsChoice => {
                    // CR 120.3 + CR 616.1e: Remaining distributed targets must resume
                    // after the replacement choice resolves. Stash each as a chained
                    // DealDamage continuation keyed to the same damage-source id.
                    let remaining = distribution[i + 1..].iter().map(|(t, a)| (t.clone(), *a));
                    stash_remaining_distribution(
                        state,
                        ability,
                        ctx.source_id,
                        remaining,
                        splice,
                        &damage_deliveries_since(dealing_from),
                    );
                    return Ok(DamageTail::Stashed);
                }
            }
        }
    } else {
        for (i, target) in effective_targets.iter().enumerate() {
            match apply_damage_to_target_naming(
                state,
                &ctx,
                target.clone(),
                num_dmg,
                false,
                &mut attribution,
                events,
            )? {
                DamageResult::Applied(_)
                    if replacement::damage_batch_has_paused_rider(state)
                        && park_recipients_behind_paused_rider(
                            state,
                            ability,
                            effective_targets[i + 1..]
                                .iter()
                                .map(|t| (ctx.source_id, t.clone(), num_dmg)),
                            boundary,
                        )? =>
                {
                    return Ok(DamageTail::Caller);
                }
                DamageResult::Applied(_) => {}
                DamageResult::NeedsChoice => {
                    // CR 120.3 + CR 616.1e: Remaining targets must resume after the
                    // replacement choice resolves.
                    let remaining = effective_targets[i + 1..]
                        .iter()
                        .map(|t| (t.clone(), num_dmg));
                    stash_remaining_damage_chain(
                        state,
                        ability,
                        ctx.source_id,
                        remaining,
                        &damage_deliveries_since(dealing_from),
                    );
                    return Ok(DamageTail::Stashed);
                }
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(DamageTail::Caller)
}

fn collect_deal_damage_portions(
    ability: &ResolvedAbility,
    ctx: &DamageContext,
    recipients: Vec<TargetRef>,
    amount: u32,
) -> Vec<DamagePortion> {
    damage_shares(ability, &recipients, Some(amount))
        .map(|(target, share)| (ctx.clone(), target, share))
        .collect()
}

/// CR 601.2d + CR 608.2b + CR 608.2d: a committed division supplies the shares
/// for each still-legal recipient in `recipients` (filtering out announced
/// targets that became illegal before resolution), even when the undivided
/// amount is unknown to a forecast.
fn damage_shares<'a>(
    ability: &'a ResolvedAbility,
    recipients: &'a [TargetRef],
    uniform: Option<u32>,
) -> impl Iterator<Item = (TargetRef, u32)> + 'a {
    let uniform = uniform.filter(|_| ability.distribution.is_none());
    ability
        .distribution
        .iter()
        .flatten()
        .filter(|(target, _)| recipients.contains(target))
        .cloned()
        .chain(uniform.into_iter().flat_map(|amount| {
            recipients
                .iter()
                .cloned()
                .map(move |target| (target, amount))
        }))
}

/// CR 120.1 + CR 608.2h: the amount a `DealDamage` node would deal each of `recipients` as the
/// board stands, 0 included, computed as its resolver does.
pub(super) fn proposed_damage_shares(
    state: &GameState,
    ability: &ResolvedAbility,
    recipients: &[TargetRef],
) -> Vec<(TargetRef, u32)> {
    let Effect::DealDamage { amount, .. } = &ability.effect else {
        return Vec::new();
    };
    let uniform = resolve_amount_with_targets(state, amount, ability);
    damage_shares(ability, recipients, Some(uniform)).collect()
}

/// CR 601.2d: retain the prepared node's amounts before the resolution board
/// is dropped. Undivided nonconstant quantities remain unknown.
pub(super) fn pending_damage_shares(
    ability: &ResolvedAbility,
    recipients: &[TargetRef],
) -> Vec<(TargetRef, u32)> {
    let Effect::DealDamage { amount, .. } = &ability.effect else {
        return Vec::new();
    };
    if recipients.is_empty() {
        return Vec::new();
    }
    let uniform = match amount {
        QuantityExpr::Fixed { value } => Some((*value).max(0) as u32),
        _ => None,
    };
    damage_shares(ability, recipients, uniform).collect()
}

/// CR 120.3 + CR 120.4b: Resume applying a damage event that already completed
/// replacement/prevention selection. Used by internal continuations only.
pub fn resolve_post_replacement(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (context, target, amount, is_combat) = match &ability.effect {
        Effect::ApplyPostReplacementDamage {
            context,
            target,
            amount,
            is_combat,
        } => (*context, target.clone(), *amount, *is_combat),
        _ => {
            return Err(EffectError::MissingParam(
                "ApplyPostReplacementDamage".to_string(),
            ));
        }
    };
    let ctx = DamageContext::from(context);
    let event = ProposedEvent::Damage {
        source_id: ctx.source_id,
        target,
        amount,
        is_combat,
        // Post-replacement continuations never re-derive candidates
        // (`apply_damage_after_replacement` applies directly), so the
        // snapshot-restored context — which carries no name — is exact here.
        source_name: ctx.source_name.clone(),
        source_incarnation: ctx.source_incarnation,
        applied: HashSet::new(),
    };

    if matches!(
        apply_damage_after_replacement(state, &ctx, event, is_combat, events),
        DamageResult::NeedsChoice
    ) {
        return Ok(());
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2h + CR 702.16 + CR 113.7a: Single authority for resolving the
/// `DamageContext` of an ability's damage source.
///
/// Builds the damage source projection from `ability.trigger_source`:
/// - When `TriggerSourceRead::ExactLive`, uses the current live object;
/// - Otherwise (`TriggerSourceRead::Latched`), uses the captured LKI name and characteristics,
///   so a non-token Clone in the graveyard or a token that ceased to exist retains its
///   battlefield last-known name.
///
/// When absent (e.g. activated abilities), the ability's own source is read through
/// its pinned announcement epoch: the live object only while it is still that
/// incarnation, else that incarnation's exit LKI.
pub(crate) fn damage_context_from_ability(
    state: &GameState,
    ability: &ResolvedAbility,
) -> DamageContext {
    damage_context_for_subject(
        state,
        ability.source_id,
        ability.controller,
        ability.trigger_source.as_ref(),
        // CR 608.2h + CR 400.7: the pinned announcement epoch first (pre-cost,
        // the epoch the damage source had as the ability was announced), the
        // post-cost stack-push epoch second. Plot never stack-pushes, so a
        // plotted grant carries only the announcement epoch.
        ability
            .announced_source_incarnation
            .or(ability.source_incarnation),
    )
}

/// CR 608.2h + CR 702.16 + CR 113.7a: subject-parameterized damage-source
/// authority behind [`damage_context_from_ability`]. Batch members resolve
/// through this with the parent latch filtered to the member (see
/// [`trigger_latch_for_member`]), so batch-time and resume-time reads use the
/// same inputs and can never disagree.
/// CR 608.2h + CR 400.7: the live read of the exact observed incarnation.
/// Shared by the trigger-latch `ExactLive` arm and the activated
/// pinned-incarnation read so both agree by construction.
fn exact_live_damage_context(
    state: &GameState,
    obj: &crate::game::game_object::GameObject,
) -> DamageContext {
    let mut ctx = DamageContext::from_source(state, obj.id)
        .unwrap_or_else(|| DamageContext::fallback(obj.id, obj.controller));
    ctx.source_name = Some(obj.name.clone());
    ctx
}

/// CR 608.2h + CR 400.7: the departed-source read — the captured observation,
/// not the object now occupying the id, supplies the source's
/// characteristics. Prefers the exact-incarnation exit snapshot over the
/// capture-time snapshot. Shared by the trigger-latch `Latched` arm and the
/// activated pinned-incarnation read so batch-time and resume-time reads use
/// the same inputs and can never disagree.
fn latched_damage_context(
    subject_id: ObjectId,
    incarnation: u64,
    lki: &crate::types::game_state::LKISnapshot,
) -> DamageContext {
    // allow-raw-authority: reading characteristic snapshot from departed-source LKI
    let has_keyword = |kind: KeywordKind| lki.keywords.iter().any(|k| k.kind() == kind);
    let mut ctx = DamageContext::fallback(subject_id, lki.controller);
    ctx.source_incarnation = Some(incarnation);
    ctx.source_name = Some(lki.name.clone());
    ctx.source_is_creature = lki.card_types.contains(&CoreType::Creature);
    ctx.has_deathtouch = has_keyword(KeywordKind::Deathtouch);
    ctx.has_lifelink = has_keyword(KeywordKind::Lifelink);
    ctx.has_wither = has_keyword(KeywordKind::Wither);
    ctx.has_infect = has_keyword(KeywordKind::Infect);
    ctx.combat_damage_poison = lki
        .keywords
        .iter()
        .map(|k| match k {
            Keyword::Toxic(n) => *n,
            _ => 0,
        })
        .sum();
    ctx
}

fn damage_context_for_subject(
    state: &GameState,
    subject_id: ObjectId,
    controller: PlayerId,
    trigger_source: Option<&crate::types::game_state::TriggerSourceContext>,
    pinned_incarnation: Option<u64>,
) -> DamageContext {
    let source_read = trigger_source.map(|source| source.source_read(state));

    match source_read {
        Some(TriggerSourceRead::ExactLive(obj)) => exact_live_damage_context(state, obj),
        Some(TriggerSourceRead::Latched(latched)) => {
            // CR 608.2h + CR 400.7: prefer the exact-incarnation exit snapshot
            // over the trigger-time snapshot.
            let exit = crate::game::filter::exit_lki_for_incarnation(
                state,
                latched.identity.reference.object_id,
                latched.identity.reference.incarnation,
            );
            latched_damage_context(
                subject_id,
                latched.identity.reference.incarnation,
                exit.unwrap_or(&latched.lki),
            )
        }
        None => {
            // CR 608.2h + CR 400.7: an activated ability's pinned incarnation.
            // While the source is still that incarnation the live object
            // answers (the pre-pin `None`-arm behavior, exact). Once it
            // departs, the pinned incarnation's exit last-known information
            // answers — the same read the `Latched` arm performs. With no
            // surviving exit record (a hidden-zone departure records none)
            // the incarnation cannot be affirmed and the read degrades to the
            // live fallback, exactly where the old `None` regime did.
            if let Some(pinned) = pinned_incarnation {
                if let Some(obj) = state.objects.get(&subject_id) {
                    if obj.incarnation == pinned {
                        return exact_live_damage_context(state, obj);
                    }
                }
                if let Some(lki) =
                    crate::game::filter::exit_lki_for_incarnation(state, subject_id, pinned)
                {
                    return latched_damage_context(subject_id, pinned, lki);
                }
                // CR 400.7: no exact record survives (a hidden-zone departure,
                // a ceased token) and the id now names a different object. The
                // damage is still dealt by the pinned incarnation: fail closed
                // with its identity, the fallback controller and no keyword
                // riders, never the object now at the id.
                if state
                    .objects
                    .get(&subject_id)
                    .is_none_or(|obj| obj.incarnation != pinned)
                {
                    let mut ctx = DamageContext::fallback(subject_id, controller);
                    ctx.source_incarnation = Some(pinned);
                    return ctx;
                }
            }
            let mut ctx = DamageContext::from_source(state, subject_id)
                .unwrap_or_else(|| DamageContext::fallback(subject_id, controller));
            if ctx.source_name.is_none() {
                ctx.source_name = state.objects.get(&subject_id).map(|o| o.name.clone());
            }
            ctx
        }
    }
}

/// CR 120.1 + CR 608.2h: the trigger latch a batch member keeps — the parent's
/// latch when it names the member itself (the trigger object IS this damage
/// source, so its LKI is this member's LKI), `None` otherwise (the latch names
/// a different object, and the resume authority prefers it over the node's own
/// id — inheriting it would rebuild the member with the trigger object's
/// characteristics). Batch entry building and parked-node resume both filter
/// through this, so the two reads agree by construction.
fn trigger_latch_for_member(
    trigger_source: &Option<crate::types::game_state::TriggerSourceContext>,
    member_id: ObjectId,
) -> Option<crate::types::game_state::TriggerSourceContext> {
    trigger_source
        .as_ref()
        .filter(|latch| latch.identity.reference.object_id == member_id)
        .cloned()
}

/// CR 400.7 + CR 608.2h + CR 702.15c: the damage context of the source
/// incarnation a parked damage event captured (`park_damage_context`), read
/// through the same pinned-incarnation authority as an activated ability's
/// announced source (`damage_context_for_subject`). `None` = not captured (a
/// record saved before the field existed): the live read, exactly as before.
pub(crate) fn damage_context_for_pinned_incarnation(
    state: &GameState,
    source_id: ObjectId,
    fallback_controller: PlayerId,
    pinned_incarnation: Option<u64>,
) -> DamageContext {
    damage_context_for_subject(
        state,
        source_id,
        fallback_controller,
        None,
        pinned_incarnation,
    )
}

/// CR 120.1 + CR 608.2h: a batch member's damage context — latch-derived when
/// the trigger latch names the member, otherwise read from the member itself.
fn member_damage_context(
    state: &GameState,
    member_id: ObjectId,
    controller: PlayerId,
    trigger_source: &Option<crate::types::game_state::TriggerSourceContext>,
    pinned_incarnation: Option<u64>,
) -> DamageContext {
    let latch = trigger_latch_for_member(trigger_source, member_id);
    // CR 608.2h + CR 400.7: a caller that identified the member before it could
    // leave supplies that incarnation. `None` is the live-or-latch read.
    damage_context_for_subject(
        state,
        member_id,
        controller,
        latch.as_ref(),
        pinned_incarnation,
    )
}

/// CR 120.1: one source of an `EachSourceDealsDamage` batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchSourceMember {
    /// On the battlefield: current information answers.
    Live(ObjectId),
    /// CR 608.2h: identified earlier in this resolution and gone since. The
    /// object as it most recently existed deals the damage.
    Departed(ObjectIncarnationRef),
}

impl BatchSourceMember {
    fn object_id(self) -> ObjectId {
        match self {
            Self::Live(id) => id,
            Self::Departed(pin) => pin.object_id,
        }
    }

    fn departed_incarnation(self) -> Option<u64> {
        match self {
            Self::Live(_) => None,
            Self::Departed(pin) => Some(pin.incarnation),
        }
    }
}

/// CR 608.2h + CR 400.7: the sources a back-reference ("each of those
/// creatures") had already identified that have since left the battlefield, each
/// with a surviving last-known record.
///
/// Only a source filter naming specific objects identifies any. A class ("each
/// creature you control") is judged as the instruction applies, so a creature
/// that left first was never one of its sources. A tracked set identifies the
/// members it pinned as they were selected; a member recorded by the action
/// that moved it ("sacrificed this way") was not selected on the battlefield.
/// Announced targets that were illegal as the resolution began are already gone
/// from `ability.targets` (CR 608.2b), so a stale pin there names a target that
/// left during this resolution.
fn departed_identified_sources(
    state: &GameState,
    ability: &ResolvedAbility,
    sources: &TargetFilter,
) -> Vec<ObjectIncarnationRef> {
    let identified: Vec<ObjectIncarnationRef> = match sources {
        TargetFilter::TrackedSet { id } => {
            let set = if id.0 == 0 {
                crate::game::targeting::resolve_tracked_set_id(state)
            } else {
                Some(*id)
            };
            let origins = set.and_then(|set| state.tracked_set_member_origins.get(&set));
            set.and_then(|set| state.tracked_object_sets.get(&set))
                .into_iter()
                .flatten()
                .filter_map(|member| {
                    let origin = origins?.get(member)?;
                    origin
                        .departed_from
                        .is_none()
                        .then(|| ObjectIncarnationRef::of(*member, origin.departure_incarnation))
                })
                .collect()
        }
        TargetFilter::ParentTarget => (0..ability.targets.len())
            .filter_map(|index| ability.target_pin_at(index))
            .collect(),
        _ => Vec::new(),
    };
    identified
        .into_iter()
        .filter(|pin| {
            !pin.is_current(state)
                && filter::exit_lki_for_incarnation(state, pin.object_id, pin.incarnation).is_some()
        })
        .collect()
}

/// CR 400.7 + CR 608.2h: the exact incarnation `pin` names as a damage dealer, live
/// or as it last existed.
fn pinned_damage_context(state: &GameState, pin: ObjectIncarnationRef) -> Option<DamageContext> {
    filter::read_pinned_permanent(
        state,
        pin,
        |live| Some(exact_live_damage_context(state, live)),
        |lki| Some(latched_damage_context(pin.object_id, pin.incarnation, lki)),
    )
}

/// CR 120.2b: the object that deals a single-source `DealDamage` node's damage,
/// or `None` where no object deals it.
fn single_damage_source(
    state: &GameState,
    ability: &ResolvedAbility,
    damage_source: Option<DamageSource>,
) -> Option<DamageContext> {
    match damage_source {
        // CR 120.1 + CR 608.2b: "Target creature deals damage..." — the chosen
        // subject is the damage source, not the ability source. No subject
        // means no damage at all; there is deliberately NO fallback to the
        // spell here, because attributing the damage to the spell would let a
        // clause whose subject is gone still deal it.
        Some(DamageSource::Target) => target_damage_source(state, ability),
        // CR 120.1 + CR 608.2k + CR 608.2h + CR 702.15c: "That creature/permanent/spell
        // deals damage..." inside a triggered ability binds the damage source to the
        // triggering event object, pinning its event incarnation for departed-source LKI.
        Some(DamageSource::TriggeringSource) => Some(
            state
                .current_trigger_event
                .as_ref()
                .and_then(|event| {
                    let id = crate::game::targeting::extract_source_from_event(event)?;
                    let pinned = crate::game::targeting::event_context_incarnation(
                        &TargetFilter::TriggeringSource,
                        event,
                        id,
                    )
                    .map(|pin| pin.incarnation);
                    let latch = trigger_latch_for_member(&ability.trigger_source, id);
                    Some(damage_context_for_subject(
                        state,
                        id,
                        ability.controller,
                        latch.as_ref(),
                        pinned,
                    ))
                })
                .unwrap_or_else(|| DamageContext::fallback(ability.source_id, ability.controller)),
        ),
        // CR 120.1 + CR 120.2b + CR 608.2k + CR 608.2h: "Whenever enchanted
        // creature is dealt damage, it deals that much damage..." binds the
        // damage source to the triggering event's object recipient, pinning its
        // event incarnation for departed-source LKI (e.g., Pain for All when the
        // damaged creature dies from lethal damage before the trigger resolves).
        Some(DamageSource::EventTarget) => Some(
            state
                .current_trigger_event
                .as_ref()
                .and_then(|event| {
                    let id = crate::game::targeting::extract_target_object_from_event(event)?;
                    let pinned = crate::game::targeting::event_target_incarnation_for_state(
                        state, event, id,
                    )
                    .map(|pin| pin.incarnation);
                    let latch = trigger_latch_for_member(&ability.trigger_source, id);
                    Some(damage_context_for_subject(
                        state,
                        id,
                        ability.controller,
                        latch.as_ref(),
                        pinned,
                    ))
                })
                .unwrap_or_else(|| DamageContext::fallback(ability.source_id, ability.controller)),
        ),
        Some(DamageSource::Referent { object }) => {
            object.and_then(|pin| pinned_damage_context(state, pin))
        }
        // CR 120.1 + CR 608.2h: the enchanted/equipped object deals the damage. No
        // host means no damage; the attachment is never the fallback dealer.
        Some(DamageSource::AttachedHost) => {
            attached_damage_dealer(state, ability).and_then(|pin| pinned_damage_context(state, pin))
        }
        None => Some(damage_context_from_ability(state, ability)),
        // CR 120.1: multi-source per-power damage is dispatched to
        // `resolve_each_target_power_damage` (each source has its own
        // `DamageContext`) before a single source is asked for.
        Some(DamageSource::EachTarget) => {
            unreachable!("EachTarget handled by resolve_each_target_power_damage")
        }
    }
}

/// Candidate generation and resolution-time ranking each own one prompt
/// scope. Bound replacement pipeline probes independently of the pool and
/// recipient count. Unmodified hits need no pipeline work.
pub const MAX_DIVISION_PROBES: usize = 32;

/// CR 601.2d + CR 603.3d + CR 608.2d: the dealer for one pending damage
/// division. Bind once per prompt, using the same live or last-known source
/// characteristics as resolution (CR 608.2h).
pub struct DivisionDamage<'a> {
    source: Option<DamageContext>,
    replacements: replacement::PreparedDamageReplacements<'a>,
    probes_left: usize,
    // The board and dealer are fixed for this scope. Cache even unresolved
    // hits so a follow-up certainty check never replays replacements.
    forecasts: HashMap<(TargetRef, u32), DivisionDamageForecast>,
    // Only for proven unmodified hits, keyed by live toughness and marked damage.
    marked_damage_thresholds: HashMap<(i32, u32), u32>,
}

/// CR 120.3d + CR 120.3e: contributions of one hit to a creature.
/// A prohibited or unresolved counter placement gives no reliable counter
/// count, but the delivered hit can still carry deathtouch (CR 702.2b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CreatureDamageForecast {
    pub marked: u32,
    pub minus_counters: Option<u32>,
    pub deathtouch: bool,
}

/// CR 120.4c: guaranteed results at the announced recipient. A permanent
/// can be both a creature and a planeswalker.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DivisionDamageForecast {
    pub creature_damage: Option<CreatureDamageForecast>,
    pub kills_creature: bool,
    pub kills_planeswalker: bool,
    pub lethal_to_player: bool,
    pub loyalty_loss: u32,
    pub life_loss: u32,
}

impl<'a> DivisionDamage<'a> {
    pub(crate) fn new(state: &'a GameState, source: Option<DamageContext>) -> Self {
        Self {
            source,
            replacements: replacement::PreparedDamageReplacements::new(state),
            probes_left: MAX_DIVISION_PROBES,
            forecasts: HashMap::new(),
            marked_damage_thresholds: HashMap::new(),
        }
    }

    pub(crate) fn prepared_replacements(&mut self) -> &GameState {
        self.replacements.prepare()
    }

    /// Bind a live dealer while its spell or ability is selecting targets.
    pub fn from_source(state: &'a GameState, source_id: ObjectId) -> Self {
        Self::new(state, DamageContext::from_source(state, source_id))
    }

    pub fn pending(state: &'a GameState, scope: &DistributionScope) -> Self {
        let ability = match scope {
            DistributionScope::DamageReplacement { .. } => None,
            DistributionScope::AnnouncedTargets => state
                .pending_cast
                .as_ref()
                .map(|cast| cast.ability.as_ref())
                .or_else(|| {
                    state
                        .pending_trigger
                        .as_ref()
                        .map(|trigger| trigger.ability.as_ref())
                }),
            DistributionScope::ResolutionCandidates { pending_effect } => {
                Some(pending_effect.as_ref())
            }
        };
        Self::new(
            state,
            ability.and_then(|ability| {
                let Effect::DealDamage { damage_source, .. } = &ability.effect else {
                    return None;
                };
                // Multi-source damage never pauses for a division.
                if matches!(damage_source, Some(DamageSource::EachTarget)) {
                    return None;
                }
                single_damage_source(state, ability, *damage_source)
            }),
        )
    }

    /// CR 120.3d + CR 120.3e + CR 120.4c: forecast a positive share of damage
    /// dealt to a creature, accounting for replacements of the resulting counters.
    pub fn kills(&mut self, target: &TargetRef, share: u32) -> bool {
        self.forecast(target, share).kills_creature
    }

    /// CR 704.5f + CR 704.5g + CR 704.5h: assess combined hits on the
    /// same board as the individual forecasts, reusing its replacement index.
    pub fn aggregate_kills(&mut self, id: ObjectId, damage: CreatureDamageForecast) -> bool {
        let state = self.replacements.prepare();
        state
            .objects
            .get(&id)
            .is_some_and(|object| damage.kills(state, object))
    }

    /// CR 120.4b + CR 120.4c: establish delivery once before forecasting
    /// each independent result. Credit only damage reaching this recipient.
    pub fn forecast(&mut self, target: &TargetRef, share: u32) -> DivisionDamageForecast {
        self.try_forecast(target, share).unwrap_or_default()
    }

    pub(crate) fn probe_budget_spent(&self) -> bool {
        self.probes_left == 0
            || (self.forecasts.len() >= MAX_DIVISION_PROBES && self.has_costly_discovery())
    }

    fn has_costly_discovery(&self) -> bool {
        use crate::game::functioning_abilities::static_kind_present;
        use crate::types::replacements::ReplacementEvent;

        // CR 120.4b + CR 120.4c: even a miss scans the relevant damage,
        // life-loss and counter buckets, plus floating replacements. After
        // the first hit, discovery always uses this scope's prepared index.
        let board = self.replacements.board();
        // Keep the cap when other static checks can still walk the board,
        // or the prepared candidate list itself would take unbounded work.
        static_kind_present(board, StaticModeKind::Other)
            || static_kind_present(board, StaticModeKind::LethalDamageDeterminedByPower)
            || self.replacements.damage_statics().len() > MAX_DIVISION_PROBES
            || !board.pending_damage_replacements.is_empty()
            || board.replacement_index.by_event.keys().any(|event| {
                matches!(
                    event,
                    ReplacementEvent::DamageDone
                        | ReplacementEvent::DealtDamage
                        | ReplacementEvent::Destroy
                        | ReplacementEvent::LoseLife
                        | ReplacementEvent::LifeReduced
                        | ReplacementEvent::PayLife
                        | ReplacementEvent::AddCounter
                        | ReplacementEvent::RemoveCounter
                )
            })
    }

    /// A memo hit is free. A missing result after exhaustion must not be
    /// interpreted as a nonlethal hit partway through a threshold search.
    pub fn try_forecast(
        &mut self,
        target: &TargetRef,
        share: u32,
    ) -> Option<DivisionDamageForecast> {
        let Some(source) = &self.source else {
            return Some(DivisionDamageForecast::default());
        };
        let key = (target.clone(), share);
        if let Some(hit) = self.forecasts.get(&key) {
            return Some(*hit);
        }
        if self.probe_budget_spent() {
            return None;
        }
        // Life locks and loyalty removal have separate static discovery.
        if self.forecasts.len() >= MAX_DIVISION_PROBES {
            let board = self.replacements.board();
            match target {
                TargetRef::Player(_) => return None,
                TargetRef::Object(id)
                    if board.objects.get(id).is_some_and(|object| {
                        object
                            .card_types
                            .core_types
                            .contains(&CoreType::Planeswalker)
                    }) =>
                {
                    return None
                }
                TargetRef::Object(_) => {}
            }
        }
        // One-off targeting hits with no replacement need no scratch copy.
        // Prepare before repeat discovery, even if the first hit was clear.
        if !self.forecasts.is_empty() {
            self.replacements.prepare();
        }
        let hit = Self::forecast_uncached(
            &mut self.replacements,
            &mut self.probes_left,
            source,
            target,
            share,
        )?;
        self.forecasts.insert(key, hit);
        Some(hit)
    }

    fn forecast_uncached(
        replacements: &mut replacement::PreparedDamageReplacements<'_>,
        probes_left: &mut usize,
        source: &DamageContext,
        target: &TargetRef,
        share: u32,
    ) -> Option<DivisionDamageForecast> {
        let mut result = DivisionDamageForecast::default();
        let Some((recipient, delivered)) =
            forecast_damage_delivery(replacements, probes_left, source, target, share)
        else {
            return Some(result);
        };
        if recipient != *target {
            return Some(result);
        }
        let state = replacements.board();
        match target {
            TargetRef::Player(player) => {
                // CR 120.3a + CR 120.3b: infect gives poison instead of life loss.
                if delivered == 0
                    || damage_results_in_counters_with_statics(
                        state,
                        source,
                        target,
                        Some(replacements.damage_statics()),
                    )
                {
                    return Some(result);
                }
                let Some(pool) = crate::game::players::LossPool::life(state, *player) else {
                    return Some(result);
                };
                if super::life::proposed_damage_life_loss(
                    state,
                    *player,
                    source.source_id,
                    delivered,
                )
                .is_some_and(|loss| !event_has_replacement(state, &loss))
                {
                    result.life_loss = delivered;
                    // CR 704.5a + CR 704.6a + CR 101.2: compare this hit to
                    // the applicable life total and honor effects that keep the
                    // player in the game at 0 life.
                    result.lethal_to_player = i64::from(delivered) >= pool.to_threshold
                        && !crate::game::sba::player_survives_zero_life(state, *player);
                }
            }
            TargetRef::Object(id) => {
                let Some(object) = state.objects.get(id) else {
                    return Some(result);
                };
                if object.card_types.core_types.contains(&CoreType::Creature) {
                    let hit = Self::creature_damage(
                        replacements,
                        source,
                        object,
                        delivered,
                        probes_left,
                    )?;
                    result.kills_creature = hit.kills(state, object);
                    result.creature_damage = Some(hit);
                }
                if delivered == 0 {
                    return Some(result);
                }
                // CR 120.3c + CR 704.5i: only actual loyalty removal can
                // reduce a planeswalker to zero.
                if object
                    .card_types
                    .core_types
                    .contains(&CoreType::Planeswalker)
                    && !counters::counter_removal_blocked(state, *id, &CounterType::Loyalty)
                    && !event_has_replacement(
                        state,
                        &ProposedEvent::RemoveCounter {
                            object_id: *id,
                            counter_type: CounterType::Loyalty,
                            count: delivered,
                            loyalty_cost_root: None,
                            applied: HashSet::new(),
                        },
                    )
                {
                    // CR 120.3c + CR 120.4c: damage dealt to a planeswalker removes that many
                    // loyalty counters and reports that loss regardless of the exemption.
                    // CR 704.5i: only a planeswalker not exempt from the zero-loyalty
                    // state-based action is put into its owner's graveyard at 0 loyalty;
                    // ask the engine's live exemption authority (Sanctum Lurker, CR 109.5).
                    let loyalty = object.loyalty(Reader::Outside).unwrap_or(0);
                    result.loyalty_loss = delivered.min(loyalty);
                    result.kills_planeswalker = loyalty > 0
                        && delivered >= loyalty
                        && !crate::game::sba::zero_loyalty_exempt(state, *id);
                }
            }
        }
        Some(result)
    }

    fn creature_damage(
        replacements: &replacement::PreparedDamageReplacements<'_>,
        source: &DamageContext,
        object: &crate::game::game_object::GameObject,
        delivered: u32,
        probes_left: &mut usize,
    ) -> Option<CreatureDamageForecast> {
        let state = replacements.board();
        let deathtouch = delivered > 0 && source.has_deathtouch;
        if delivered == 0
            || !damage_results_in_counters_with_statics(
                state,
                source,
                &TargetRef::Object(object.id),
                Some(replacements.damage_statics()),
            )
        {
            return Some(CreatureDamageForecast {
                marked: delivered,
                minus_counters: Some(0),
                deathtouch,
            });
        }

        let actor = source.controller;
        let cause = CounterCause::ResolvingEffect;
        let minus_counters =
            if damage_counter_placement_can_change(state, Some(actor), object.id, delivered, cause)
            {
                use counters::CounterAdditionPreview;
                // CR 120.4c: replacing the resulting counters needs its own
                // probe, even when delivery already used the last one.
                *probes_left = probes_left.checked_sub(1)?;
                match counters::preview_counter_addition(
                    state,
                    actor,
                    ObjectIncarnationRef::from_object(object),
                    CounterType::Minus1Minus1,
                    delivered,
                    cause,
                ) {
                    Some(
                        CounterAdditionPreview::Applied { count }
                        | CounterAdditionPreview::Transformed { count },
                    ) => Some(count),
                    Some(
                        CounterAdditionPreview::Prevented
                        | CounterAdditionPreview::ChoiceRequired { .. }
                        | CounterAdditionPreview::Unsupported,
                    )
                    | None => None,
                }
            } else {
                Some(delivered)
            };

        Some(CreatureDamageForecast {
            marked: 0,
            minus_counters,
            deathtouch,
        })
    }

    /// CR 120.3e + CR 704.5g + CR 702.12b: for a fixed dealer, ordinary
    /// marked damage has the same lethal boundary on destructible creatures
    /// with the same toughness and damage already marked.
    fn marked_damage_key(&mut self, target: &TargetRef) -> Option<(i32, u32)> {
        let source = self.source.as_ref()?;
        if source.has_infect || source.has_wither || self.probe_budget_spent() {
            return None;
        }
        self.replacements.prepare();
        if self.has_costly_discovery() || !self.replacements.damage_statics().is_empty() {
            return None;
        }
        let TargetRef::Object(id) = target else {
            return None;
        };
        let state = self.replacements.board();
        let object = state.objects.get(id)?;
        if !object.card_types.core_types.contains(&CoreType::Creature)
            || object
                .card_types
                .core_types
                .contains(&CoreType::Planeswalker)
            || object.has_keyword(&Keyword::Indestructible)
        {
            return None;
        }
        // CR 120.4b: even with empty indexed and floating replacement lists,
        // protection and shield counters can still prevent any positive hit.
        let DamageGateOutcome::Proposed(proposed) =
            pre_replacement_damage_gate(state, source, target, 1, false)
        else {
            return None;
        };
        if self.replacements.damage_has_replacement(&proposed)
            || crate::game::sba::lethal_destruction_replaced(state, *id)
        {
            return None;
        }
        Some((
            object.toughness(Reader::Outside)?,
            object.damage_marked(Reader::Outside),
        ))
    }

    pub(crate) fn shared_lethal_share(&mut self, target: &TargetRef, budget: u32) -> Option<u32> {
        let Some(key) = self.marked_damage_key(target) else {
            return self.lethal_share(target, budget);
        };
        if let Some(&needed) = self.marked_damage_thresholds.get(&key) {
            return (needed <= budget).then_some(needed);
        }
        let needed = self.lethal_share(target, budget)?;
        self.marked_damage_thresholds.insert(key, needed);
        Some(needed)
    }

    /// CR 601.2d + CR 608.2d: use the same result for constructing divisions
    /// as for pricing the offered shares.
    pub fn lethal_share(&mut self, target: &TargetRef, budget: u32) -> Option<u32> {
        let TargetRef::Object(id) = target else {
            return None;
        };
        let object = self.replacements.board().objects.get(id)?;
        if !object.card_types.core_types.contains(&CoreType::Creature) {
            return None;
        }
        self.minimum_share(target, budget, |hit| hit.kills_creature)
    }

    /// CR 120.3a + CR 704.5a: only delivered life loss that would eliminate
    /// this player qualifies for an opposing-player top-up.
    pub(crate) fn lethal_player_share(&mut self, target: &TargetRef, budget: u32) -> Option<u32> {
        if !matches!(target, TargetRef::Player(_)) {
            return None;
        }
        self.minimum_share(target, budget, |hit| hit.lethal_to_player)
    }

    fn minimum_share(
        &mut self,
        target: &TargetRef,
        budget: u32,
        lethal: impl Fn(DivisionDamageForecast) -> bool,
    ) -> Option<u32> {
        // Search the affordable range. Partial prevention can raise the
        // lethal threshold, and amplification can lower it.
        if budget == 0 || !lethal(self.try_forecast(target, budget)?) {
            return None;
        }
        let (mut low, mut high) = (1, budget);
        while low < high {
            let mid = low + (high - low) / 2;
            if lethal(self.try_forecast(target, mid)?) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        Some(low)
    }
}

impl CreatureDamageForecast {
    /// CR 704.5f + CR 613.11: exclude creatures already at zero toughness
    /// and use the live rule for determining lethal marked damage.
    pub fn kills(&self, state: &GameState, object: &crate::game::game_object::GameObject) -> bool {
        let toughness = object.toughness(Reader::Outside).unwrap_or(0);
        if toughness <= 0 {
            return false;
        }
        // CR 122.1a + CR 704.5f: zero toughness bypasses indestructible.
        let count = self.minus_counters.unwrap_or(0);
        if count == 0 && self.marked == 0 && !self.deathtouch {
            return false;
        }
        if count >= toughness as u32 {
            return true;
        }
        // CR 704.5g + CR 704.5h: shrinking can make marked damage lethal.
        // Deathtouch still applies if the counters cannot land.
        let marked = object
            .damage_marked(Reader::Outside)
            .saturating_add(self.marked);
        (marked > 0 || self.deathtouch)
            && crate::game::lethal_damage::is_destroyed_by_lethal_damage(
                state,
                object,
                marked.saturating_add(count),
                self.deathtouch,
                &[],
            )
            && !crate::game::sba::lethal_destruction_replaced(state, object.id)
    }
}

/// CR 702.2b: read the same dealer as the division's damage forecast.
pub fn division_source_has_deathtouch(state: &GameState, scope: &DistributionScope) -> bool {
    DivisionDamage::pending(state, scope)
        .source
        .is_some_and(|source| source.has_deathtouch)
}

/// CR 120.1 + CR 120.3 + CR 608.2h: who deals a pending `DealDamage` node's damage and
/// whom it reaches. Bound once for `stack_reach`, through the bindings `resolve` uses.
#[derive(Default)]
pub(super) struct PendingDamage {
    /// CR 120.2b: empty where no object deals the damage. Each dealer is paired with the
    /// incarnation it was bound as (CR 400.7), or `None` where no object could be read.
    pub(super) dealers: Vec<(ObjectId, Option<u64>)>,
    pub(super) recipients: Vec<TargetRef>,
    /// CR 608.2h: a single dealer's live or last-known characteristics.
    pub(super) dealer_snapshot: Option<DamageContextSnapshot>,
}

impl PendingDamage {
    /// `None` for any other effect.
    pub(super) fn bind(state: &GameState, ability: &ResolvedAbility) -> Option<Self> {
        let Effect::DealDamage {
            damage_source,
            target,
            ..
        } = &ability.effect
        else {
            return None;
        };
        Some(match *damage_source {
            // CR 120.1: with no source target, nothing deals the damage.
            Some(DamageSource::EachTarget) => each_target_damage_split(state, ability, target)
                .filter(|(_, dealers)| !dealers.is_empty())
                .map(|(recipient, dealers)| Self {
                    dealers: dealers
                        .into_iter()
                        .map(|id| (id, state.objects.get(&id).map(|object| object.incarnation)))
                        .collect(),
                    recipients: vec![recipient],
                    dealer_snapshot: None,
                })
                .unwrap_or_default(),
            // `stack_reach` doesn't answer a node whose declared subject is illegal
            // (`resolution_board`, `handed_child`). What is left is `damage_source_eligible`
            // rejecting a legal noncreature subject: Compel Brutality's "Target planeswalker
            // you control deals damage equal to its loyalty". That card's planeswalker does
            // deal the damage, so the forecast keeps its recipient.
            Some(DamageSource::Target) => {
                let dealer = single_damage_source(state, ability, *damage_source);
                Self {
                    recipients: damage_recipients(state, ability),
                    dealer_snapshot: dealer
                        .as_ref()
                        .filter(|_| target_subject_is_current(state, ability))
                        .map(DamageContextSnapshot::from),
                    dealers: dealer
                        .map(|ctx| (ctx.source_id, ctx.source_incarnation))
                        .into_iter()
                        .collect(),
                }
            }
            // CR 120.1 + CR 702.26b: a named object that isn't there, such as a phased-out
            // host, deals nothing. The other sources always bind a dealer.
            None
            | Some(
                DamageSource::TriggeringSource
                | DamageSource::EventTarget
                | DamageSource::Referent { .. }
                | DamageSource::AttachedHost,
            ) => {
                let Some(dealer) = single_damage_source(state, ability, *damage_source) else {
                    return Some(Self::default());
                };
                let pin = dealer
                    .source_incarnation
                    .map(|incarnation| ObjectIncarnationRef::of(dealer.source_id, incarnation));
                Self {
                    recipients: damage_recipients_from(state, ability, pin),
                    dealer_snapshot: Some(DamageContextSnapshot::from(&dealer)),
                    dealers: vec![(dealer.source_id, dealer.source_incarnation)],
                }
            }
        })
    }
}

/// CR 400.7: whether a "Target" clause's subject, its first object target, is still the
/// object chosen.
fn target_subject_is_current(state: &GameState, ability: &ResolvedAbility) -> bool {
    ability
        .targets
        .iter()
        .enumerate()
        .find_map(|(index, target)| match *target {
            TargetRef::Object(id) => Some((index, id)),
            TargetRef::Player(_) => None,
        })
        .filter(|&(index, id)| {
            state.objects.contains_key(&id)
                && ability.target_pin_is_current(id, state)
                && ability.target_occurrence_is_current(index, state)
        })
        .is_some()
}

/// CR 120.3: the recipients of a `DealDamage` node. Shared by `resolve` and
/// `stack_reach`, so a pending node is read with the resolver's own binding.
pub(crate) fn damage_recipients(state: &GameState, ability: &ResolvedAbility) -> Vec<TargetRef> {
    damage_recipients_from(state, ability, None)
}

/// [`damage_recipients`], where `dealer` is the incarnation the caller already bound as
/// the node's dealer, or `None` to look it up.
fn damage_recipients_from(
    state: &GameState,
    ability: &ResolvedAbility,
    dealer: Option<ObjectIncarnationRef>,
) -> Vec<TargetRef> {
    let Effect::DealDamage {
        damage_source,
        target: target_filter,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    if matches!(damage_source, Some(DamageSource::EachTarget)) {
        return each_target_damage_split(state, ability, target_filter)
            .map(|(recipient, _)| vec![recipient])
            .unwrap_or_default();
    }
    // CR 608.2d: a resolution-time division's recipients are exactly the chosen
    // portions; before the choice none are known (the node's propagated
    // `targets` name the parent's target, not a recipient).
    if crate::game::ability_utils::resolution_time_division(ability).is_some() {
        return ability
            .distribution
            .iter()
            .flatten()
            .map(|(target, _)| target.clone())
            .collect();
    }
    if matches!(target_filter, TargetFilter::EventTarget) {
        // CR 115.10a + CR 120.1 + CR 120.3: Ghyrson-style non-target damage
        // uses the exact object or player recipient carried by the triggering
        // DamageDealt event. This is intentionally DealDamage-local; generic
        // EventTarget filter resolution remains object-only.
        return match state.current_trigger_event.as_ref() {
            Some(GameEvent::DamageDealt { target, .. }) => vec![target.clone()],
            _ => Vec::new(),
        };
    }
    resolve_effect_recipients(
        state,
        ability,
        target_filter,
        matches!(damage_source, Some(DamageSource::Target)),
        dealer,
    )
}

/// CR 608.2d: is this `DealDamage` node still waiting to learn whom it damages —
/// a described recipient ([`names_resolution_chosen_recipient`]) timed for
/// resolution, with nothing bound to it yet and no division announced?
pub(crate) fn awaits_resolution_recipient_choice(ability: &ResolvedAbility) -> bool {
    matches!(
        &ability.effect,
        Effect::DealDamage {
            damage_source: None,
            target,
            ..
        } if names_resolution_chosen_recipient(target)
    ) && ability.target_choice_timing == TargetChoiceTiming::Resolution
        && ability.targets.is_empty()
        && ability.distribution.is_none()
}

/// CR 115.10a + CR 608.2d: the creatures and players the controller may choose
/// among for a described damage recipient — objects in battlefield order, then
/// players in seat order.
///
/// A plain scan of the live population, never targeting legality (`can_target`):
/// this is a choice, not a target, so hexproof, shroud and "can't be the target
/// of" do not restrict who is offered. Protection does not either; it prevents
/// the damage itself (CR 702.16e), not the choice. A player who has left the
/// game is not offered (CR 800.4), by the same existence authority every
/// non-targeting seat choice uses.
pub(crate) fn resolution_recipient_candidates(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<TargetRef> {
    let Effect::DealDamage { target, .. } = &ability.effect else {
        return Vec::new();
    };
    let resolved = super::resolved_object_filter(state, ability, target);
    // A leg naming an already-determined player carries no card type, so as an
    // object filter it would admit every permanent that player controls. Only
    // the other legs describe objects.
    let object_target = match target {
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .iter()
                .filter(|leg| leg.bound_player_controller_ref().is_none())
                .cloned()
                .collect(),
        },
        leaf => leaf.clone(),
    };
    let objects = super::resolved_battlefield_population_ids(state, ability, &object_target)
        .into_iter()
        .map(TargetRef::Object);
    // CR 608.2d: a leg naming an already-determined player ("that player or a
    // planeswalker that player controls") is read from the resolving ability;
    // the context-free player matcher below rejects such references.
    let legs = match &resolved {
        TargetFilter::Or { filters } => filters.as_slice(),
        leaf => std::slice::from_ref(leaf),
    };
    let bound_players: Vec<_> = legs
        .iter()
        .filter_map(TargetFilter::bound_player_controller_ref)
        .filter_map(|reference| {
            filter::controller_ref_player(
                state,
                ability.source_id,
                Some(ability.controller),
                Some(ability),
                &reference,
            )
        })
        .collect();
    let players = state
        .players
        .iter()
        .map(|player| player.id)
        .filter(|&player| {
            // CR 800.4: a player who has left the game is not offered.
            crate::game::players::player_exists_for_choice(state, player)
                && (bound_players.contains(&player)
                    || filter::player_matches_target_filter_in_state(
                        state,
                        &resolved,
                        player,
                        Some(ability.controller),
                        Some(ability.source_id),
                    ))
        })
        .map(TargetRef::Player);
    objects.chain(players).collect()
}

/// Marks `ability` as parked on its own recipient prompt: its recipient filter
/// becomes the exact pool the prompt offers, one bound-referent leg per
/// candidate. The prompt (`WaitingFor::ChooseObjectsSelection`) is shared with
/// the tracked-set producers, so the parked node's own shape is what tells
/// [`parked_recipient_pool`] that an answer belongs to it. A pool filter fails
/// [`names_resolution_chosen_recipient`] by shape (its legs are bound referents,
/// not a described population), so the parked node never prompts a second time.
pub(crate) fn bind_recipient_pool(ability: &mut ResolvedAbility, pool: &[TargetRef]) {
    let Effect::DealDamage { target, .. } = &mut ability.effect else {
        return;
    };
    *target = TargetFilter::Or {
        filters: pool
            .iter()
            .map(|candidate| match candidate {
                TargetRef::Object(id) => TargetFilter::SpecificObject { id: *id },
                TargetRef::Player(player) => TargetFilter::SpecificPlayer { id: *player },
            })
            .collect(),
    };
}

/// The pool a node parked by [`bind_recipient_pool`] is waiting on, or `None` for
/// any other node. A pool is at least two bound referents (zero and one
/// candidate never prompt) and nothing is chosen yet.
pub(crate) fn parked_recipient_pool(ability: &ResolvedAbility) -> Option<Vec<TargetRef>> {
    let Effect::DealDamage {
        target: TargetFilter::Or { filters },
        ..
    } = &ability.effect
    else {
        return None;
    };
    if !ability.targets.is_empty() {
        return None;
    }
    let pool = filters
        .iter()
        .map(|leg| match leg {
            TargetFilter::SpecificObject { id } => Some(TargetRef::Object(*id)),
            TargetFilter::SpecificPlayer { id } => Some(TargetRef::Player(*id)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (pool.len() >= 2).then_some(pool)
}

/// CR 120.1: a multi-source damage node's `(recipient, sources)`, or `None`
/// when no target was chosen.
fn each_target_damage_split(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
) -> Option<(TargetRef, Vec<ObjectId>)> {
    // Partition the object targets into sources (all but the last) and the
    // shared recipient (the last object target). A non-object implicit recipient
    // (e.g. "deal damage to <player>") is resolved via `player_context_target`.
    let object_targets: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();

    match player_context_target(state, ability, target_filter) {
        // CR 120.3a: implicit/context player recipient (damage to a player
        // causes life loss) — every object target is a source.
        Some(PlayerRecipient::Bound(player_recipient)) => {
            return Some((player_recipient, object_targets));
        }
        Some(PlayerRecipient::NoReferent) => return None,
        None => {}
    }
    let (last, sources) = object_targets.split_last()?;
    Some((TargetRef::Object(*last), sources.to_vec()))
}

/// CR 120.1 + CR 601.2c + CR 208.1 + CR 608.2: Resolve "each [of N target
/// creatures] deals damage equal to their power to <recipient>"
/// (`DamageSource::EachTarget`).
///
/// `ability.targets` is laid out `[source_0, …, source_{n-1}, recipient]` — the
/// variable-count source set (chosen via `multi_target` on the `TargetOnly`
/// picker or the prior sentence) followed by the single shared recipient slot.
/// Every source object deals damage equal to ITS OWN power: the amount is
/// re-resolved for each source against a one-element target slice so the
/// `Power{Target}` ref reads that member (CR 208.1: power is a modifiable
/// characteristic; CR 608.2: current value at resolution), then routed through
/// the full replacement/prevention pipeline against the recipient (CR 120.4b).
///
/// CR 120.1: each member is an independent damage source, so each builds its own
/// `DamageContext` (its own deathtouch/wither/infect/lifelink keywords apply).
///
/// SIMULTANEOUS BATCH (CR 120.4a + CR 120.6 + CR 120.10). All sources deal their
/// damage as one event set, mirroring the combat simultaneous-damage primitive
/// (`combat_damage.rs` `apply_combat_damage`, CR 510.2) but for a non-combat
/// spell effect, reusing its decomposed primitives directly:
///
/// - Every source's own-power amount is resolved up front, BEFORE any damage is
///   marked, so all amounts read the same pre-batch power (CR 608.2).
/// - **Phase A (Collect):** each source builds its own `DamageContext` and a
///   `ProposedEvent::Damage` through `pre_replacement_damage_gate` (0-damage,
///   protection, prohibition gates) without applying anything yet.
/// - **Phase B (Replace):** each proposed event runs `replacement::replace_event`
///   (the non-combat pipeline). A `NeedsChoice` here means a replacement on the
///   recipient needs a player ordering choice — the batch pauses and the
///   remaining sources (this paused source first) are stashed with PER-SOURCE
///   identity so each resumes through its OWN source id's keywords/LKI.
/// - **Phase C (Apply):** each surviving post-replacement event is applied via
///   `apply_damage_after_replacement` with that source's context. Because all
///   marks accumulate onto the one recipient before SBAs run (CR 704), combined
///   marked damage (CR 120.6 lethal) and combined excess (CR 120.10) are
///   correct, and deathtouch/wither/lifelink/infect apply per source.
fn resolve_each_target_power_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    target_filter: &TargetFilter,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let amount = match &ability.effect {
        Effect::DealDamage { amount, .. } => amount,
        _ => return Err(EffectError::MissingParam("DealDamage amount".to_string())),
    };

    let Some((recipient, source_ids)) = each_target_damage_split(state, ability, target_filter)
    else {
        // No targets chosen ("up to N" with zero chosen) — nothing happens.
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(DamageTail::Caller);
    };
    let source_ids = source_ids.as_slice();

    // CR 608.2 + CR 208.1: read every source's own power up front, before any
    // damage is marked, so the simultaneous batch reads the pre-batch power for
    // each member (one source dealing damage must not change another's power, and
    // marking damage on the recipient must not change source powers).
    //
    // CR 120.1 + CR 608.2b: a member that can no longer deal damage contributes
    // NOTHING to the batch. Without this gate the fallback context would keep it
    // in the batch and `Power{Target}` would read its last known power off LKI,
    // so a source that left the battlefield would still deal damage.
    let batch: Vec<(ObjectId, DamageContext, u32)> = source_ids
        .iter()
        .filter(|&&source_id| damage_source_eligible(state, source_id))
        .filter_map(|&source_id| {
            let ctx = DamageContext::from_source(state, source_id)?;
            // Resolve the amount against a single-element slice so `Power{Target}`
            // binds to THIS source (CR 120.1: each is an independent source).
            let source_slice = [TargetRef::Object(source_id)];
            let amt = resolve_quantity_with_targets_slice(
                state,
                amount,
                ability.controller,
                source_id,
                &source_slice,
            )
            .max(0) as u32;
            Some((source_id, ctx, amt))
        })
        .collect();

    // --- Phase A: Collect proposed damage events (no application yet). ---
    // CR 120.8 / CR 702.16: per-source pre-replacement gate. Fully gated sources
    // (0 damage, prohibition) contribute nothing; protection proposes into the
    // pipeline, which publishes its prevention with the batch's (CR 615.13).
    let mut entries: Vec<(usize, &DamageContext)> = Vec::with_capacity(batch.len());
    let mut proposed_events: Vec<ProposedEvent> = Vec::with_capacity(batch.len());
    for (idx, (_, ctx, amt)) in batch.iter().enumerate() {
        if let DamageGateOutcome::Proposed(proposed) =
            pre_replacement_damage_gate(state, ctx, &recipient, *amt, false)
        {
            entries.push((idx, ctx));
            proposed_events.push(proposed);
        }
    }

    // --- Phases B and C: replacement for every portion, then delivery (CR 120.4b, CR 120.4c),
    // owned by one runner through every pause. ---
    let portions = entries
        .iter()
        .zip(proposed_events)
        .map(|(&(_, ctx), event)| BatchPortion::Gated {
            ctx: ctx.clone(),
            event,
        })
        .collect();
    run_damage_batch(
        state,
        ability,
        EffectKind::from(&ability.effect),
        Vec::new(),
        portions,
        ParkedDamageBatch::default(),
        events,
    )
}

/// Deal uniform damage to every matching object and (optionally) every matching
/// player as a single simultaneous damage event from one source.
///
/// Reads amount, object filter, and optional player filter from
/// `Effect::DamageAll { amount, target, player_filter, damage_source }`.
///
/// CR 120.3: Damage is dealt simultaneously to all affected objects and players
/// from a single source. The batch is one effect resolution, so prevention and
/// replacement shields that watch "the next damage dealt by [this source]"
/// (CR 609.7, CR 614, CR 615) observe one coherent event across the full set.
/// CR 120.3e: Non-combat damage from an effect is marked on each matching creature.
/// CR 120.3a: Damage dealt to a player causes that player to lose that much life.
/// CR 120.4b: Each per-target damage instance is routed through the replacement
/// pipeline individually (see `apply_damage_to_target`), but all share the same
/// `DamageContext` (single source, single set of keywords) and the same effect.
pub fn resolve_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_all_damage(state, ability, events).map(|_| ())
}

/// CR 608.2f + CR 700.1: the instruction as one simultaneous batch, reporting who places its
/// tail.
fn resolve_all_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    replacement::with_damage_batch(state, ability, |state| {
        resolve_all_portions(state, ability, events)
    })
}

fn resolve_all_portions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let Some(CollectedDamage {
        context: ctx,
        recipient_amounts,
    }) = collect_all_damage(state, ability)?
    else {
        no_damage_source_resolved(ability, events);
        return Ok(DamageTail::Caller);
    };

    if let Some(schedule) =
        damage_instruction_schedule(state, ability, &ctx, recipient_amounts.len())
    {
        let portions = recipient_amounts
            .into_iter()
            .map(|(target, amount)| (ctx.clone(), target, amount))
            .collect();
        return run_object_damage_batch(
            state,
            ability,
            EffectKind::from(&ability.effect),
            schedule,
            portions,
            events,
        );
    }

    let boundary = state.resolution_stack.capture_child_boundary();
    let dealing_from = damage_delivery_mark();
    let attribution = DamageAttribution::for_resolution(state, ability);
    let mut attribution = attribution.for_recipients(state, recipient_amounts.len());
    for (i, (target, num_dmg)) in recipient_amounts.iter().enumerate() {
        match apply_damage_to_target_naming(
            state,
            &ctx,
            target.clone(),
            *num_dmg,
            false,
            &mut attribution,
            events,
        )? {
            // CR 608.2c + CR 616.1: a rider that left its prompt standing (Dralnu, Lich Lord's
            // sacrifice) holds the remaining recipients behind its answer.
            DamageResult::Applied(_)
                if replacement::damage_batch_has_paused_rider(state)
                    && park_recipients_behind_paused_rider(
                        state,
                        ability,
                        recipient_amounts[i + 1..]
                            .iter()
                            .map(|(t, a)| (ctx.source_id, t.clone(), *a)),
                        boundary,
                    )? =>
            {
                return Ok(DamageTail::Caller);
            }
            DamageResult::Applied(_) => {}
            DamageResult::NeedsChoice => {
                // CR 120.3 + CR 616.1e: Remaining batch recipients must resume after
                // the replacement choice resolves — chain them as DealDamage
                // continuations keyed to the same damage-source id.
                let remaining = recipient_amounts[i + 1..].iter().cloned();
                stash_remaining_damage_chain(
                    state,
                    ability,
                    ctx.source_id,
                    remaining,
                    &damage_deliveries_since(dealing_from),
                );
                // Tag the stashed chain with the parent `EffectKind::DamageAll` so the
                // drain re-emits the parent event the non-pause tail fires.
                mark_pending_continuation_parent(state, EffectKind::DamageAll);
                return Ok(DamageTail::Stashed);
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(DamageTail::Caller)
}

struct CollectedDamage {
    context: DamageContext,
    recipient_amounts: Vec<(TargetRef, u32)>,
}

/// CR 608.2c: pre-resolution object selection for `Effect::DamageAll`.
///
/// Shares [`collect_all_damage_objects`] with [`collect_all_damage`] so the
/// pre-damage population snapshotted for a following
/// `Effect::EachSourceDealsDamage` (`"each of those creatures deals damage ..."`)
/// can never diverge from the objects the `DamageAll` instruction itself targets.
pub(crate) fn selection_before_resolution(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Vec<ObjectId> {
    let Effect::DamageAll {
        target,
        damage_source,
        ..
    } = &ability.effect
    else {
        return Vec::new();
    };
    collect_all_damage_objects(state, ability, target.clone(), *damage_source)
        .ok()
        .flatten()
        .map(|(_, objects)| objects)
        .unwrap_or_default()
}

/// Shared object-selection authority for [`collect_all_damage`] and
/// [`selection_before_resolution`].
fn collect_all_damage_objects(
    state: &GameState,
    ability: &ResolvedAbility,
    target_filter: TargetFilter,
    damage_source: Option<DamageSource>,
) -> Result<Option<(DamageContext, Vec<ObjectId>)>, EffectError> {
    let target_filter =
        crate::game::effects::resolved_object_filter(state, ability, &target_filter);

    // Collect matching object IDs.
    // CR 107.3a + CR 601.2b: ability-context filter evaluation.
    //
    // CR 120.1 + CR 601.2c: When `damage_source` is `Some(Target)`, "other"/
    // "another"-relative recipient filters (`FilterProp::Another` — "each
    // OTHER creature") must be evaluated relative to the resolved damage
    // SOURCE creature, not the ability's nominal source (the spell/permanent
    // that generated this `DamageAll` effect). Left as `ability.source_id`,
    // `FilterProp::Another` compares each battlefield candidate against the
    // spell's own object id — which is never itself a battlefield creature —
    // so the exclusion never actually fires and the chosen source creature
    // wrongly deals damage to itself (Chandra's Ignition class: "target
    // creature you control deals damage ... to each other creature").
    // Mirrors the damage-source resolution below (used for keyword/
    // protection purposes); rebinding it here too keeps recipient-set
    // membership consistent with which object CR 120.1 says the damage is
    // actually FROM.
    // Only the resolved damage source's OBJECT identity is overridden here —
    // `source_controller` is deliberately left as `FilterContext::from_ability`
    // set it (the ability's own controller). Per `FilterContext`'s own
    // documented invariant (`filter.rs`), `source_controller` is what
    // `ControllerRef::You` ("creatures you control") resolves against, and
    // that pronoun refers to the ABILITY's controller (who cast the spell) —
    // not to whoever happens to control the resolved damage source (e.g. a
    // stolen creature dealing the damage). An earlier version of this fix
    // also overrode `source_controller`, which made "you control" resolve
    // against the wrong player whenever the resolved source's controller
    // differs from the caster.
    //
    // CR 120.1: `EachTarget` (multi-source per-power) is only valid on
    // `Effect::DealDamage`. Defense-in-depth error return rather than panic
    // if an invalid `DamageAll` is constructed programmatically.
    if matches!(damage_source, Some(DamageSource::EachTarget)) {
        return Err(EffectError::InvalidParam(
            "DamageSource::EachTarget is only valid on Effect::DealDamage".to_string(),
        ));
    }

    // CR 120.1 + CR 608.2b + CR 608.2c: Resolve the single damage source ONCE,
    // before enumerating `matching_objects`, so `FilterProp::Another` ("each
    // other creature" — Chandra's Ignition `Target`, Arcbond `EventTarget`,
    // Mount Keralia `TriggeringSource`) excludes the actual damage source rather
    // than the spell/ability host, and the recipient filter and damage context
    // can never disagree about which object deals the damage. `None` means a
    // `Target` subject was illegal: the clause deals no damage at all.
    let Some(ctx) = single_damage_source(state, ability, damage_source) else {
        return Ok(None);
    };
    // CR 120.1 + CR 400.7 + CR 608.2c: When `damage_source` overrides the
    // dealer (Chandra's Ignition, Arcbond, Mount Keralia), rebind `Another`
    // ("each other creature") to the exact damage-source incarnation:
    // - If the live object at `ctx.source_id` still matches `ctx.source_incarnation`,
    //   use `from_ability_with_recipient(ability, ctx.source_id)` so `Another`
    //   excludes that live object.
    // - If the damage source has departed (or left and returned as a new CR 400.7
    //   incarnation at the same `ObjectId`, e.g., Cloudshift before Arcbond's
    //   delayed trigger resolves), attach the departed incarnation's exact
    //   `TriggerSourceContext` (keeping `recipient_id = None`) so
    //   `source_is_current_object` observes `TriggerSourceRead::Latched` and
    //   does NOT wrongly exclude the newly returned object.
    let live_matches_damage_source = state.objects.get(&ctx.source_id).is_some_and(|obj| {
        ctx.source_incarnation
            .is_none_or(|inc| obj.incarnation == inc)
    });
    let fallback_departed_source =
        (damage_source.is_some() && !live_matches_damage_source).then(|| {
            state
                .zone_changes_this_turn
                .iter()
                .rev()
                .find_map(|rec| {
                    rec.trigger_source_context().filter(|tsc| {
                        tsc.identity.reference.object_id == ctx.source_id
                            && ctx
                                .source_incarnation
                                .is_none_or(|inc| tsc.identity.reference.incarnation == inc)
                    })
                })
                .cloned()
                .unwrap_or_else(|| {
                    let mut departed =
                        crate::types::game_state::TriggerSourceContext::counters_only_projection(
                            std::collections::HashMap::new(),
                        );
                    departed.identity.reference = crate::types::ObjectIncarnationRef::of(
                        ctx.source_id,
                        ctx.source_incarnation.unwrap_or(0),
                    );
                    departed
                })
        });
    let filter_ctx = if damage_source.is_some() {
        if live_matches_damage_source {
            let mut fc = filter::FilterContext::from_ability_with_recipient(ability, ctx.source_id);
            fc.source_id = ctx.source_id;
            if fc.trigger_source.is_some_and(|ts| {
                ts.identity.reference.object_id != ctx.source_id
                    || ctx
                        .source_incarnation
                        .is_some_and(|inc| ts.identity.reference.incarnation != inc)
            }) {
                fc.trigger_source = None;
            }
            fc
        } else {
            let mut fc = filter::FilterContext::from_ability(ability);
            fc.source_id = ctx.source_id;
            fc.trigger_source = fallback_departed_source.as_ref();
            fc
        }
    } else {
        filter::FilterContext::from_ability(ability)
    };
    let last_created = filter::scan_last_created(state, &target_filter, &filter_ctx);
    let filter_ctx = filter_ctx.scoped_to_last_created(&last_created);
    let matching_objects: Vec<_> = state
        .battlefield
        .iter()
        .filter(|id| filter::matches_target_filter(state, **id, &target_filter, &filter_ctx))
        .copied()
        .collect();
    Ok(Some((ctx, matching_objects)))
}

fn collect_all_damage(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<Option<CollectedDamage>, EffectError> {
    let (amount, target_filter, player_filter, damage_source): (
        &QuantityExpr,
        TargetFilter,
        Option<PlayerFilter>,
        Option<DamageSource>,
    ) = match &ability.effect {
        Effect::DamageAll {
            amount,
            target,
            player_filter,
            damage_source,
        } => (
            amount,
            target.clone(),
            player_filter.clone(),
            *damage_source,
        ),
        _ => return Err(EffectError::MissingParam("DamageAll amount".to_string())),
    };
    // CR 107.1b: Ability-context resolve so X-damage-to-all ("Deal X damage to each...")
    // reads the caster-chosen X. Recipient-relative quantities defer resolution
    // into the per-recipient loop below.
    let amount_uses_recipient = quantity_expr_uses_recipient(amount);
    let shared_num_dmg = if amount_uses_recipient {
        None
    } else {
        Some(resolve_quantity_with_targets(state, amount, ability).max(0) as u32)
    };

    let Some((ctx, matching_objects)) =
        collect_all_damage_objects(state, ability, target_filter, damage_source)?
    else {
        return Ok(None);
    };

    // CR 120.3: Collect matching player IDs when the effect also targets players.
    // The player set is part of the same damage event as the object set.
    let matching_players: Vec<PlayerId> = match player_filter {
        Some(pf) => collect_matching_players(
            state,
            pf,
            ability.controller,
            ability.source_id,
            ability.context.granting_object,
        ),
        None => Vec::new(),
    };

    // CR 120.3 + CR 609.7: Assemble the full simultaneous recipient list as a
    // uniform stream of `TargetRef`s. Objects first, then players — CR 120.3
    // does not specify an order within a simultaneous batch, but consistency
    // matters for replacement-drain resumption ordering.
    let mut recipients: Vec<TargetRef> =
        Vec::with_capacity(matching_objects.len() + matching_players.len());
    recipients.extend(matching_objects.iter().map(|&id| TargetRef::Object(id)));
    recipients.extend(matching_players.iter().map(|&pid| TargetRef::Player(pid)));

    let recipient_amounts: Vec<(TargetRef, u32)> = recipients
        .into_iter()
        .map(|target| {
            let dmg = match (shared_num_dmg, &target) {
                (Some(dmg), _) => dmg,
                (None, TargetRef::Object(id)) => {
                    resolve_quantity_with_targets_and_recipient(state, amount, ability, *id).max(0)
                        as u32
                }
                (None, TargetRef::Player(_)) => {
                    resolve_quantity_with_targets(state, amount, ability).max(0) as u32
                }
            };
            (target, dmg)
        })
        .collect();

    Ok(Some(CollectedDamage {
        context: ctx,
        recipient_amounts,
    }))
}

/// CR 101.4 + CR 616.1: the living players in APNAP order, starting with the active player.
/// Simultaneous replacement choices across players are made in that order ("If two or more
/// players have to make these choices at the same time, choices are made in APNAP order").
fn players_in_apnap_order(
    state: &GameState,
) -> impl Iterator<Item = &crate::types::player::Player> + '_ {
    crate::game::players::apnap_order(state)
        .into_iter()
        .filter_map(move |id| state.players.iter().find(|player| player.id == id))
}

/// CR 120.3: Collect non-eliminated players matching the filter for simultaneous
/// damage from a single source. Mirrors the filter evaluation used by
/// `resolve_each_player` but returns only the matching ids.
fn collect_matching_players(
    state: &GameState,
    player_filter: PlayerFilter,
    source_controller: PlayerId,
    source_id: crate::types::identifiers::ObjectId,
    granting_object: Option<crate::types::identifiers::ObjectIncarnationRef>,
) -> Vec<PlayerId> {
    // CR 616.1: in APNAP order, as `resolve_each_player` collects them.
    players_in_apnap_order(state)
        .filter(|p| {
            !p.is_eliminated
                && match player_filter {
                    PlayerFilter::Controller => p.id == source_controller,
                    PlayerFilter::All => true,
                    // CR 608.2c + CR 109.4: all players except the anchor's set.
                    // The generic predicate authority is used here; ability-target
                    // anchors are resolved by the player_scope driver, not by this
                    // damage-population helper.
                    PlayerFilter::AllExcept {
                        ref exclude,
                        relation,
                    } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            source_controller,
                            relation,
                        ) && !crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            exclude,
                            source_controller,
                            source_id,
                        )
                    }
                    // CR 102.1 + CR 608.2c: the union / intersection of the
                    // members, answered member by member by the generic
                    // predicate authority.
                    PlayerFilter::AnyOf { .. } | PlayerFilter::AllOf { .. } => {
                        crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            &player_filter,
                            source_controller,
                            source_id,
                        )
                    }
                    // CR 102.2 + CR 102.3: opponents are all players not on the
                    // controller's team (teammates excluded); single authority
                    // `players::is_opponent`.
                    PlayerFilter::Opponent => {
                        crate::game::players::is_opponent(state, source_controller, p.id)
                    }
                    PlayerFilter::DefendingPlayer => {
                        crate::game::targeting::resolve_event_context_target_for_event_or_state(
                            state,
                            &TargetFilter::DefendingPlayer {
                                reading: AttackRelationReading::Current,
                            },
                            source_id,
                            state.current_trigger_event.as_ref(),
                        )
                        .is_some_and(
                            |target| matches!(target, TargetRef::Player(pid) if pid == p.id),
                        )
                    }
                    // CR 102.3: opponent who lost life this turn; team-aware
                    // opponent gate via `players::is_opponent`.
                    PlayerFilter::OpponentLostLife => {
                        crate::game::players::is_opponent(state, source_controller, p.id)
                            && p.life_lost_this_turn > 0
                    }
                    // CR 102.3: opponent who gained life this turn; team-aware
                    // opponent gate via `players::is_opponent`.
                    PlayerFilter::OpponentGainedLife => {
                        crate::game::players::is_opponent(state, source_controller, p.id)
                            && p.life_gained_this_turn > 0
                    }
                    // CR 104.5 / CR 800.4: Players who lost have left the game;
                    // this filter is quantity-only and has no live damage recipient.
                    PlayerFilter::HasLostTheGame => false,
                    // CR 506.2 + CR 508.6: Count-only filter (Suppressor Skyguard);
                    // it has no live damage-recipient meaning.
                    PlayerFilter::OpponentOfTriggeringPlayerNotAttacked => false,
                    // CR 120.1 + CR 510.1 + CR 120.9 + CR 608.2i +
                    // CR 120.2a/120.2b: Each player in `relation` who was dealt
                    // damage of the given kind this turn, optionally restricted
                    // to a matching source.
                    PlayerFilter::OpponentDealtDamage { .. } => {
                        crate::game::quantity::opponent_dealt_damage_matches(
                            state,
                            p.id,
                            source_controller,
                            &player_filter,
                            source_id,
                        )
                    }
                    // CR 508.6 + CR 102.3: opponent the subject attacked within
                    // scope; team-aware gate via `players::is_opponent`.
                    PlayerFilter::OpponentAttacked { subject, scope } => {
                        crate::game::players::is_opponent(state, source_controller, p.id)
                            && state.opponent_attacked(
                                subject,
                                scope,
                                source_controller,
                                source_id,
                                p.id,
                            )
                    }
                    // CR 508.6 + CR 102.2: opponent of the controller attacking
                    // the enchanted player. Delegates to the single scope
                    // authority (live, kind-preserving, team-aware).
                    PlayerFilter::OpponentAttackingEnchantedPlayer => {
                        crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            &PlayerFilter::OpponentAttackingEnchantedPlayer,
                            source_controller,
                            source_id,
                        )
                    }
                    // CR 506.3 + CR 508.6 + CR 506.4: each player being attacked
                    // right now. Delegates to the single scope authority.
                    PlayerFilter::BeingAttacked => crate::game::effects::matches_player_scope(
                        state,
                        p.id,
                        &player_filter,
                        source_controller,
                        source_id,
                    ),
                    PlayerFilter::HighestSpeed => {
                        crate::game::speed::effective_speed(state, p.id)
                            == crate::game::speed::highest_speed(state)
                    }
                    PlayerFilter::ZoneChangedThisWay => state
                        .last_zone_changed_ids
                        .iter()
                        .any(|id| state.objects.get(id).is_some_and(|obj| obj.owner == p.id)),
                    PlayerFilter::PerformedActionThisWay { relation, action } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            source_controller,
                            relation,
                        ) && crate::game::players::performed_action_this_way(state, p.id, action)
                    }
                    PlayerFilter::OwnersOfCardsExiledBySource => {
                        crate::game::players::owns_card_exiled_by_source(state, p.id, source_id)
                    }
                    // CR 603.2c + CR 608.2c: every player the triggering event names.
                    PlayerFilter::TriggeringPlayer => {
                        crate::game::targeting::triggering_event_players(
                            state,
                            state.current_trigger_event.as_ref(),
                            &state.current_trigger_events,
                        )
                        .contains(&p.id)
                    }
                    // CR 608.2k + CR 608.2h + CR 109.4: the trigger event object's
                    // controller. Delegates to the single scope authority.
                    PlayerFilter::TriggeringSourceController => {
                        crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            &player_filter,
                            source_controller,
                            source_id,
                        )
                    }
                    // CR 120.3 + CR 603.2c: Each opponent other than the triggering opponent.
                    // Falls back to plain Opponent semantics when no trigger event is in scope.
                    PlayerFilter::OpponentOtherThanTriggering => {
                        if !crate::game::players::is_opponent(state, source_controller, p.id) {
                            return false;
                        }
                        let triggering = state.current_trigger_event.as_ref().and_then(|e| {
                            crate::game::targeting::extract_player_from_event(e, state)
                        });
                        triggering != Some(p.id)
                    }
                    // CR 102.2 + CR 102.3 + CR 603.2: Each opponent of the
                    // triggering (casting) player, resolved live from the
                    // trigger event; fail closed when no event is in scope.
                    // Mirrors the recipient predicate in `matches_player_scope`
                    // so the variant has one consistent meaning across all
                    // consumers, including CR 102.3 team-opponent handling via
                    // `players::is_opponent`.
                    PlayerFilter::OpponentOfTriggeringPlayer => state
                        .current_trigger_event
                        .as_ref()
                        .and_then(|e| crate::game::targeting::extract_player_from_event(e, state))
                        .is_some_and(|caster| {
                            crate::game::players::is_opponent(state, caster, p.id)
                        }),
                    // CR 608.2c + CR 701.38: Match each player who cast a vote
                    // for the recorded choice index. Mirrors the
                    // `ZoneChangedThisWay` arm — consults the transient
                    // `last_vote_ballots` ledger.
                    PlayerFilter::VotedFor { choice_index } => state
                        .last_vote_ballots
                        .iter()
                        .any(|(voter, idx)| *voter == p.id && *idx == choice_index),
                    // CR 109.4 + CR 108.3 + CR 601.2a + CR 115.1: the parent-object-target
                    // anchors, the declared-player-target anchor, the resolution-scoped
                    // chosen-player anchor and the unlatched granter caster have no
                    // meaning for a damage-each-player effect (none is in scope
                    // here); never matches.
                    PlayerFilter::ParentObjectTargetController
                    | PlayerFilter::ParentObjectTargetOwner
                    | PlayerFilter::TargetPlayer
                    | PlayerFilter::DeclaredPlayers { .. }
                    | PlayerFilter::GrantingObjectCaster
                    | PlayerFilter::ChosenPlayer { .. } => false,
                    // CR 109.4 + CR 109.5: "each [player class] who controls
                    // [comparator] [count] [filter]" — candidate satisfies both
                    // `relation` and the controlled-permanent count comparison.
                    PlayerFilter::ControlsCount {
                        ref relation,
                        ref filter,
                        ref comparator,
                        ref count,
                    } => {
                        let threshold = crate::game::quantity::resolve_quantity(
                            state,
                            count,
                            source_controller,
                            source_id,
                        );
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            source_controller,
                            *relation,
                        ) && crate::game::effects::player_control_count_compares(
                            state,
                            p.id,
                            filter,
                            *comparator,
                            threshold,
                            source_id,
                        )
                    }
                    // CR 402.1 / 119.1 / 122.1f / 404.1: "each [player class]
                    // whose [scalar attr] [comparator] [value]" — candidate
                    // satisfies both `relation` and the per-candidate scalar
                    // comparison. `attr` is read for `p`; `value`
                    // keeps the source controller and binds this candidate.
                    PlayerFilter::PlayerAttribute {
                        ref relation,
                        ref attr,
                        ref comparator,
                        ref value,
                    } => {
                        let threshold = crate::game::quantity::resolve_quantity_with_ctx(
                            state,
                            value,
                            source_controller,
                            crate::game::quantity::QuantityContext {
                                scoped_player: Some(p.id),
                                // CR 201.5a: a granted body's threshold names its granter.
                                granting_object,
                                ..crate::game::quantity::QuantityContext::new(source_id)
                            },
                        );
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            source_controller,
                            *relation,
                        ) && crate::game::effects::candidate_player_scalar_with_state(
                            state,
                            p,
                            source_controller,
                            attr,
                        )
                        .is_some_and(|lhs| comparator.evaluate(lhs, threshold))
                    }
                    // CR 608.2c + CR 608.2h + CR 109.4: candidate satisfies both
                    // `relation` and possession of a member of the most recent
                    // tracked object set. Delegates to the shared authority.
                    PlayerFilter::TrackedSetPossessor {
                        ref relation,
                        ref possession,
                        ref filter,
                        ref caused_by,
                    } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            source_controller,
                            *relation,
                        ) && crate::game::quantity::possessed_tracked_set_member(
                            state,
                            p.id,
                            *possession,
                            filter,
                            *caused_by,
                            source_controller,
                            source_id,
                        )
                    }
                }
        })
        .map(|p| p.id)
        .collect()
}

/// CR 120.3: Deal damage to each player matching a filter, with per-player quantity.
/// Resolves `amount` for each player using `resolve_quantity_scoped()`.
/// Used for "deals damage to each player equal to [per-player quantity]" patterns.
pub fn resolve_each_player(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_each_player_damage(state, ability, events).map(|_| ())
}

/// CR 608.2f + CR 700.1: the instruction as one simultaneous batch, reporting who places its
/// tail.
fn resolve_each_player_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    replacement::with_damage_batch(state, ability, |state| {
        resolve_each_player_portions(state, ability, events)
    })
}

fn resolve_each_player_portions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let Some(CollectedPlayerDamage {
        context: ctx,
        amount: amount_expr,
        players: player_ids,
    }) = collect_each_player_damage(state, ability)?
    else {
        no_damage_source_resolved(ability, events);
        return Ok(DamageTail::Caller);
    };

    // CR 608.2f + CR 608.2h: the damage is dealt simultaneously and each
    // player's amount is determined once, so work out every amount before any
    // damage is dealt (a teammate's damage or lifelink moves life totals).
    let portions = collect_player_damage_portions(state, ability, &ctx, amount_expr, player_ids);

    if let Some(schedule) = damage_instruction_schedule(state, ability, &ctx, portions.len()) {
        return run_object_damage_batch(
            state,
            ability,
            EffectKind::from(&ability.effect),
            schedule,
            portions,
            events,
        );
    }

    let boundary = state.resolution_stack.capture_child_boundary();
    let dealing_from = damage_delivery_mark();
    let attribution = DamageAttribution::for_resolution(state, ability);
    let mut attribution = attribution.for_recipients(state, portions.len());
    for (i, (_, target, dmg)) in portions.iter().enumerate() {
        if *dmg > 0 {
            let result = apply_damage_to_target_naming(
                state,
                &ctx,
                target.clone(),
                *dmg,
                false,
                &mut attribution,
                events,
            )?;
            let rider_paused = crate::game::replacement::damage_batch_has_paused_rider(state);
            if matches!(result, DamageResult::NeedsChoice) || rider_paused {
                // CR 120.3 + CR 616.1e: Remaining players must resume after the
                // replacement choice resolves; each continuation node carries its
                // already-determined amount as a Fixed quantity.
                let remaining: Vec<(TargetRef, u32)> = portions[i + 1..]
                    .iter()
                    .filter(|(_, _, amount)| *amount > 0)
                    .map(|(_, target, amount)| (target.clone(), *amount))
                    .collect();
                // CR 608.2c + CR 616.1: this player's rider left its prompt standing; the
                // remaining players wait behind it. With none left, the chain already
                // parks the spell's later instructions behind the paused rider.
                if !matches!(result, DamageResult::NeedsChoice) {
                    if park_recipients_behind_paused_rider(
                        state,
                        ability,
                        remaining
                            .into_iter()
                            .map(|(target, amount)| (ctx.source_id, target, amount)),
                        boundary,
                    )? {
                        return Ok(DamageTail::Caller);
                    }
                    continue;
                }
                stash_remaining_damage_chain(
                    state,
                    ability,
                    ctx.source_id,
                    remaining,
                    &damage_deliveries_since(dealing_from),
                );
                // Tag the stashed chain with the parent `EffectKind::DamageEachPlayer`
                // so the drain re-emits the parent event the non-pause tail fires.
                mark_pending_continuation_parent(state, EffectKind::DamageEachPlayer);
                return Ok(DamageTail::Stashed);
            }
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(DamageTail::Caller)
}

struct CollectedPlayerDamage<'a> {
    context: DamageContext,
    amount: &'a QuantityExpr,
    players: Vec<PlayerId>,
}

fn collect_each_player_damage<'a>(
    state: &GameState,
    ability: &'a ResolvedAbility,
) -> Result<Option<CollectedPlayerDamage<'a>>, EffectError> {
    let (amount_expr, player_filter, damage_source) = match &ability.effect {
        Effect::DamageEachPlayer {
            amount,
            player_filter,
            damage_source,
        } => (amount, player_filter.clone(), *damage_source),
        _ => {
            return Err(EffectError::MissingParam(
                "DamageEachPlayer amount".to_string(),
            ))
        }
    };

    // CR 120.1: `EachTarget` is only valid on `Effect::DealDamage`. Reject
    // cleanly as defense-in-depth alongside the serde deserializer guard.
    if matches!(damage_source, Some(DamageSource::EachTarget)) {
        return Err(EffectError::InvalidParam(
            "DamageSource::EachTarget is only valid on Effect::DealDamage".to_string(),
        ));
    }

    // CR 120.1 + CR 120.2b + CR 608.2b: resolve non-self damage source
    // (`TriggeringSource`, `EventTarget`, or `Target`) through the single
    // damage-source authority. When `Target` has no legal subject, deal no
    // damage and emit EffectResolved.
    let Some(ctx) = single_damage_source(state, ability, damage_source) else {
        return Ok(None);
    };

    // CR 115.1 + CR 608.2c + CR 109.4 (R3): resolve an `AllExcept`
    // exclusion through the shared `players_for_filter` authority once,
    // ahead of recipient selection, and reuse the result per player —
    // recursive unions, declared-target fallback, and parent-object
    // anchors included. No ability-blind fallback and no duplicate
    // TargetPlayer/AllExcept reading beside the authority.
    let excluded: Vec<PlayerId> = match &player_filter {
        PlayerFilter::AllExcept { exclude, .. } => {
            crate::game::effects::speed_effects::players_for_filter(state, exclude, ability)
        }
        _ => Vec::new(),
    };

    // Collect matching player IDs first to avoid borrow issues. CR 616.1: in APNAP order, so
    // the players' simultaneous replacement choices are asked in that order.
    let player_ids: Vec<PlayerId> = players_in_apnap_order(state)
        .filter(|p| {
            !p.is_eliminated
                && match &player_filter {
                    PlayerFilter::Controller => p.id == ability.controller,
                    PlayerFilter::All => true,
                    // CR 608.2c + CR 109.4: players matching the base
                    // `relation` except the anchor's set, resolved once
                    // through the shared authority above.
                    PlayerFilter::AllExcept { relation, .. } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            ability.controller,
                            *relation,
                        ) && !excluded.contains(&p.id)
                    }
                    // CR 102.1 + CR 608.2c: the union / intersection of the
                    // members, answered member by member by the generic
                    // predicate authority.
                    PlayerFilter::AnyOf { .. } | PlayerFilter::AllOf { .. } => {
                        crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            &player_filter,
                            ability.controller,
                            ability.source_id,
                        )
                    }
                    // CR 102.2 + CR 102.3: opponents are all players not on the
                    // controller's team (teammates excluded); single authority
                    // `players::is_opponent`.
                    PlayerFilter::Opponent => {
                        crate::game::players::is_opponent(state, ability.controller, p.id)
                    }
                    PlayerFilter::DefendingPlayer => {
                        crate::game::targeting::resolve_event_context_target_for_event_or_state(
                            state,
                            &TargetFilter::DefendingPlayer {
                                reading: AttackRelationReading::Current,
                            },
                            ability.source_id,
                            state.current_trigger_event.as_ref(),
                        )
                        .is_some_and(
                            |target| matches!(target, TargetRef::Player(pid) if pid == p.id),
                        )
                    }
                    // CR 102.3: opponent who lost life this turn; team-aware
                    // opponent gate via `players::is_opponent`.
                    PlayerFilter::OpponentLostLife => {
                        crate::game::players::is_opponent(state, ability.controller, p.id)
                            && p.life_lost_this_turn > 0
                    }
                    // CR 102.3: opponent who gained life this turn; team-aware
                    // opponent gate via `players::is_opponent`.
                    PlayerFilter::OpponentGainedLife => {
                        crate::game::players::is_opponent(state, ability.controller, p.id)
                            && p.life_gained_this_turn > 0
                    }
                    // CR 104.5 / CR 800.4: Players who lost have left the game;
                    // this filter is quantity-only and has no live damage recipient.
                    PlayerFilter::HasLostTheGame => false,
                    // CR 506.2 + CR 508.6: Count-only filter (Suppressor Skyguard);
                    // it has no live damage-recipient meaning.
                    PlayerFilter::OpponentOfTriggeringPlayerNotAttacked => false,
                    // CR 120.1 + CR 510.1 + CR 120.9 + CR 608.2i +
                    // CR 120.2a/120.2b: Each player in `relation` who was dealt
                    // damage of the given kind this turn, optionally restricted
                    // to a matching source.
                    PlayerFilter::OpponentDealtDamage { .. } => {
                        crate::game::quantity::opponent_dealt_damage_matches(
                            state,
                            p.id,
                            ability.controller,
                            &player_filter,
                            ability.source_id,
                        )
                    }
                    // CR 508.6 + CR 102.2: opponent of the controller attacking
                    // the enchanted player. Delegates to the single scope
                    // authority (live, kind-preserving, team-aware).
                    // CR 506.3 + CR 508.6 + CR 506.4: each player being attacked
                    // right now, through the same authority.
                    PlayerFilter::OpponentAttackingEnchantedPlayer
                    | PlayerFilter::BeingAttacked => crate::game::effects::matches_player_scope(
                        state,
                        p.id,
                        &player_filter,
                        ability.controller,
                        ability.source_id,
                    ),
                    // CR 508.6 + CR 102.3: opponent the subject attacked within
                    // scope; team-aware gate via `players::is_opponent`.
                    PlayerFilter::OpponentAttacked { subject, scope } => {
                        crate::game::players::is_opponent(state, ability.controller, p.id)
                            && state.opponent_attacked(
                                *subject,
                                *scope,
                                ability.controller,
                                ability.source_id,
                                p.id,
                            )
                    }
                    PlayerFilter::HighestSpeed => {
                        crate::game::speed::effective_speed(state, p.id)
                            == crate::game::speed::highest_speed(state)
                    }
                    PlayerFilter::ZoneChangedThisWay => state
                        .last_zone_changed_ids
                        .iter()
                        .any(|id| state.objects.get(id).is_some_and(|obj| obj.owner == p.id)),
                    PlayerFilter::PerformedActionThisWay { relation, action } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            ability.controller,
                            *relation,
                        ) && crate::game::players::performed_action_this_way(state, p.id, *action)
                    }
                    PlayerFilter::OwnersOfCardsExiledBySource => {
                        crate::game::players::owns_card_exiled_by_source(
                            state,
                            p.id,
                            ability.source_id,
                        )
                    }
                    // CR 603.2c + CR 608.2c: every player the triggering event names.
                    PlayerFilter::TriggeringPlayer => {
                        crate::game::targeting::triggering_event_players(
                            state,
                            state.current_trigger_event.as_ref(),
                            &state.current_trigger_events,
                        )
                        .contains(&p.id)
                    }
                    // CR 608.2k + CR 608.2h + CR 109.4: the trigger event object's
                    // controller. Delegates to the single scope authority.
                    PlayerFilter::TriggeringSourceController => {
                        crate::game::effects::matches_player_scope(
                            state,
                            p.id,
                            &player_filter,
                            ability.controller,
                            ability.source_id,
                        )
                    }
                    // CR 120.3 + CR 603.2c: Each opponent other than the triggering opponent.
                    // Falls back to plain Opponent semantics when no trigger event is in scope.
                    PlayerFilter::OpponentOtherThanTriggering => {
                        if !crate::game::players::is_opponent(state, ability.controller, p.id) {
                            return false;
                        }
                        let triggering = state.current_trigger_event.as_ref().and_then(|e| {
                            crate::game::targeting::extract_player_from_event(e, state)
                        });
                        triggering != Some(p.id)
                    }
                    // CR 102.2 + CR 102.3 + CR 603.2: Each opponent of the
                    // triggering (casting) player, resolved live from the
                    // trigger event; fail closed when no event is in scope.
                    // Mirrors the recipient predicate in `matches_player_scope`
                    // so the variant has one consistent meaning across all
                    // consumers, including CR 102.3 team-opponent handling via
                    // `players::is_opponent`.
                    PlayerFilter::OpponentOfTriggeringPlayer => state
                        .current_trigger_event
                        .as_ref()
                        .and_then(|e| crate::game::targeting::extract_player_from_event(e, state))
                        .is_some_and(|caster| {
                            crate::game::players::is_opponent(state, caster, p.id)
                        }),
                    // CR 608.2c + CR 701.38: Match each player who cast a vote
                    // for the recorded choice index in the most recent vote.
                    PlayerFilter::VotedFor { choice_index } => state
                        .last_vote_ballots
                        .iter()
                        .any(|(voter, idx)| *voter == p.id && *idx == *choice_index),
                    // CR 109.4 + CR 108.3 + CR 601.2a + CR 115.1: the parent-object-target
                    // anchors, the declared-player-target anchor, the resolution-scoped
                    // chosen-player anchor and the unlatched granter caster have no
                    // meaning for a damage-each-player effect (none is in scope
                    // here); never matches.
                    PlayerFilter::ParentObjectTargetController
                    | PlayerFilter::ParentObjectTargetOwner
                    | PlayerFilter::TargetPlayer
                    | PlayerFilter::DeclaredPlayers { .. }
                    | PlayerFilter::GrantingObjectCaster
                    | PlayerFilter::ChosenPlayer { .. } => false,
                    // CR 109.4 + CR 109.5: "each [player class] who controls
                    // [comparator] [count] [filter]" — candidate satisfies both
                    // `relation` and the controlled-permanent count comparison.
                    PlayerFilter::ControlsCount {
                        relation,
                        filter,
                        comparator,
                        count,
                    } => {
                        let threshold = crate::game::quantity::resolve_quantity(
                            state,
                            count,
                            ability.controller,
                            ability.source_id,
                        );
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            ability.controller,
                            *relation,
                        ) && crate::game::effects::player_control_count_compares(
                            state,
                            p.id,
                            filter,
                            *comparator,
                            threshold,
                            ability.source_id,
                        )
                    }
                    // CR 402.1 / 119.1 / 122.1f / 404.1: "each [player class]
                    // whose [scalar attr] [comparator] [value]" — candidate
                    // satisfies both `relation` and the per-candidate scalar
                    // comparison. `attr` is read for `p`; `value`
                    // keeps the ability controller and binds this candidate.
                    PlayerFilter::PlayerAttribute {
                        relation,
                        attr,
                        comparator,
                        value,
                    } => {
                        let threshold = crate::game::quantity::resolve_quantity_scoped_for_ability(
                            state, value, ability, p.id,
                        );
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            ability.controller,
                            *relation,
                        ) && crate::game::effects::candidate_player_scalar_with_state(
                            state,
                            p,
                            ability.controller,
                            attr,
                        )
                        .is_some_and(|lhs| comparator.evaluate(lhs, threshold))
                    }
                    // CR 608.2c + CR 608.2h + CR 109.4: candidate satisfies both
                    // `relation` and possession of a member of the most recent
                    // tracked object set. Delegates to the shared authority.
                    PlayerFilter::TrackedSetPossessor {
                        relation,
                        possession,
                        filter,
                        caused_by,
                    } => {
                        crate::game::players::matches_relation(
                            state,
                            p.id,
                            ability.controller,
                            *relation,
                        ) && crate::game::quantity::possessed_tracked_set_member(
                            state,
                            p.id,
                            *possession,
                            filter,
                            *caused_by,
                            ability.controller,
                            ability.source_id,
                        )
                    }
                }
        })
        .map(|p| p.id)
        .collect();

    Ok(Some(CollectedPlayerDamage {
        context: ctx,
        amount: amount_expr,
        players: player_ids,
    }))
}

fn collect_player_damage_portions(
    state: &GameState,
    ability: &ResolvedAbility,
    ctx: &DamageContext,
    amount: &QuantityExpr,
    players: Vec<PlayerId>,
) -> Vec<DamagePortion> {
    players
        .into_iter()
        .map(|player| {
            // CR 120.3: Resolve quantity scoped to this player. Thread the
            // ability's object targets so an `ObjectManaValue { scope: Target }`
            // leaf (Lady Loki's "that nonland card's mana value" — the injected
            // exile-until hit) resolves against the hit rather than to 0.
            let amount = crate::game::quantity::resolve_quantity_scoped_for_ability(
                state, amount, ability, player,
            )
            .max(0) as u32;
            (ctx.clone(), TargetRef::Player(player), amount)
        })
        .collect()
}

/// CR 120.1 + CR 120.3: "Up to two target creatures you control each deal damage
/// equal to their power to target creature" (Band Together, Allies at Last,
/// Friendly Rivalry, Graceful Takedown). Combo Attack's "your team controls"
/// (Two-Headed Giant team scope, CR 810) is out of scope and fails closed.
///
/// Each chosen source creature deals damage equal to ITS OWN power to the single
/// recipient, with that source creature as the damage source (CR 120.1). The
/// per-source `DamageContext` is built from each source object so its keywords
/// (deathtouch, lifelink, …) and identity travel with its damage. Power is read
/// from the live object, falling back to last known information (CR 113.7a) when
/// a source has left the battlefield between announcement and resolution.
///
/// Target layout: the source slots are surfaced first (0..=2) and the recipient
/// slot last by `ability_utils::collect_target_slots`, so `ability.targets` is
/// `[source.., recipient]`. The recipient is the final object target; every
/// earlier object target is a source.
pub fn resolve_each_deals_equal_to_power(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_each_deals_power_damage(state, ability, events).map(|_| ())
}

/// CR 608.2f + CR 700.1: the instruction as one simultaneous batch, reporting who places its
/// tail.
fn resolve_each_deals_power_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    replacement::with_damage_batch(state, ability, |state| {
        resolve_each_deals_equal_to_power_portions(state, ability, events)
    })
}

fn resolve_each_deals_equal_to_power_portions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    if !matches!(ability.effect, Effect::EachDealsDamageEqualToPower { .. }) {
        return Err(EffectError::MissingParam(
            "EachDealsDamageEqualToPower".to_string(),
        ));
    }

    // CR 115.1: collect the chosen object targets in declaration order.
    let object_targets: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();

    // The recipient is the last object target; the sources are the rest. With
    // zero sources chosen ("up to two" → 0) there is exactly one object target
    // (the recipient) and no damage is dealt. Fewer than one object target means
    // the recipient became illegal and the spell did nothing (CR 608.2b).
    let Some((&recipient_id, source_ids)) = object_targets.split_last() else {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(DamageTail::Caller);
    };

    // CR 120.1 + CR 608.2: each source deals damage equal to its own power, read for every
    // source before any is dealt (CR 113.7a + CR 208.3: from the live object, falling back to
    // LKI when it left the battlefield after targets were chosen). The portions are one
    // simultaneous batch: replacement for all, then delivery (CR 120.4b, CR 120.4c).
    let portions = source_ids
        .iter()
        .filter_map(|&source_id| {
            let power = object_power_with_lki(state, source_id);
            (power > 0).then(|| BatchPortion::Ungated {
                // CR 120.1: each source creature is the source of its own damage
                // (latch-derived when the trigger latch names the source).
                ctx: member_damage_context(
                    state,
                    source_id,
                    ability.controller,
                    &ability.trigger_source,
                    None,
                ),
                target: TargetRef::Object(recipient_id),
                amount: power as u32,
            })
        })
        .collect();
    run_damage_batch(
        state,
        ability,
        EffectKind::from(&ability.effect),
        Vec::new(),
        portions,
        ParkedDamageBatch::default(),
        events,
    )
}

/// CR 120.1 + CR 120.3 + CR 608.2: Each object matching `sources` (evaluated at
/// resolution time, CR 608.2) deals `amount` damage as its OWN source (CR 120.1)
/// to the resolved recipient. The filter-evaluated-source counterpart of
/// `resolve_each_deals_equal_to_power` (targeted sources, own power). `Shared`
/// recipients reuse the same recipient-resolution authority as
/// `DealDamage::resolve` (`resolve_effect_recipients`, fed by the same
/// event-context hydration); `EachController` resolves a per-source recipient
/// (CR 109.4 + CR 120.3a). Marks accumulate before any priority/SBA check (CR
/// 704.3) so combined lethal (CR 120.6) / excess (CR 120.10) on a shared recipient
/// are computed across the whole batch; a replacement pause mid-batch resumes the
/// remaining sources with PER-SOURCE identity preserved (`run_damage_batch`).
pub fn resolve_each_source_deals_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_each_source_damage(state, ability, events).map(|_| ())
}

/// CR 608.2f + CR 700.1: the instruction as one simultaneous batch, reporting who places its
/// tail.
fn resolve_each_source_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    replacement::with_damage_batch(state, ability, |state| {
        resolve_each_source_deals_damage_portions(state, ability, events)
    })
}

fn resolve_each_source_deals_damage_portions(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    let (sources, amount, recipient) = match &ability.effect {
        Effect::EachSourceDealsDamage {
            sources,
            amount,
            recipient,
        } => (sources, amount, recipient),
        _ => {
            return Err(EffectError::MissingParam(
                "EachSourceDealsDamage".to_string(),
            ))
        }
    };

    // CR 608.2: the amount is uniform across every source — resolve it once —
    // UNLESS the amount reads the per-source `BatchSource` scope (CR 120.1:
    // "deals damage equal to its power" resolves per source object, never
    // against the ability source).
    let per_source = crate::types::ability::quantity_expr_contains_scope(
        amount,
        crate::types::ability::ObjectScope::BatchSource,
    );
    let amt_uniform = if per_source {
        0
    } else {
        resolve_quantity_with_targets(state, amount, ability).max(0) as u32
    };

    // CR 608.2 + CR 120.1: ordinary source classes are evaluated against the
    // battlefield; a back-reference also keeps the members it had identified
    // that have left since (CR 608.2h). A pairwise targeted batch instead uses
    // the exact announced objects stamped on this damage node; a missing target
    // is absent, and an object whose incarnation is no longer current or which
    // is no longer on the battlefield cannot deal damage.
    let members: Vec<BatchSourceMember> = match recipient {
        EachDamageRecipient::OtherBatchSource { source_filters } => ability
            .targets
            .iter()
            .enumerate()
            .zip(source_filters)
            .filter_map(|((position, target), source_filter)| {
                let TargetRef::Object(id) = target else {
                    return None;
                };
                (ability.target_pin_is_current(*id, state)
                    && ability.target_occurrence_is_current(position, state)
                    && !crate::game::targeting::validate_targets_for_ability(
                        state,
                        std::slice::from_ref(target),
                        source_filter,
                        ability,
                    )
                    .is_empty())
                .then_some(BatchSourceMember::Live(*id))
            })
            .collect(),
        EachDamageRecipient::Shared(_)
        | EachDamageRecipient::EachController
        | EachDamageRecipient::Itself => {
            let resolved_sources =
                crate::game::effects::resolved_object_filter(state, ability, sources);
            let filter_ctx = filter::FilterContext::from_ability(ability);
            let departed = departed_identified_sources(state, ability, sources);
            state
                .battlefield
                .iter()
                // CR 400.7: a departed member's id can name a new object, which
                // is not the creature this instruction refers to.
                .filter(|id| {
                    !departed.iter().any(|pin| pin.object_id == **id)
                        && filter::matches_target_filter(
                            state,
                            **id,
                            &resolved_sources,
                            &filter_ctx,
                        )
                })
                .map(|id| BatchSourceMember::Live(*id))
                .chain(departed.iter().map(|pin| BatchSourceMember::Departed(*pin)))
                .collect()
        }
    };

    // CR 115.1 / CR 608.2c: resolve the shared recipient ONCE (an announced target
    // or a hydrated context anaphor). An empty result (e.g. an "up to one" / fizzled
    // referent) means no damage is dealt, per CR 608.2b/c.
    let shared_recipients = match recipient {
        EachDamageRecipient::Shared(filter) => {
            resolve_effect_recipients(state, ability, filter, false, None)
        }
        EachDamageRecipient::EachController
        | EachDamageRecipient::Itself
        | EachDamageRecipient::OtherBatchSource { .. } => Vec::new(),
    };

    // Build every (source, context, recipient, amount) entry up front, before any
    // damage is applied (CR 120.6 + CR 120.10: marks accumulate on a shared
    // recipient so combined lethal/excess is computed once all sources have
    // marked). Each source carries its OWN `DamageContext` (CR 120.1 identity).
    let mut entries: Vec<(ObjectId, DamageContext, TargetRef, u32)> = Vec::new();
    for &member in &members {
        let source_id = member.object_id();
        // CR 120.1 + CR 608.2h: each batch member deals its OWN characteristic;
        // resolved per source (live object, LKI fallback via the new scope's
        // resolve arms — the same instant semantics as the one-time uniform
        // resolution, but read against each batch member). Zero/sourceless
        // members deal nothing (skip) — entry-set-equivalent to the uniform
        // path's `if amt > 0` gate.
        let amt = if per_source {
            let pinned_amount = match member {
                BatchSourceMember::Live(_) => None,
                BatchSourceMember::Departed(pin) => {
                    let mut pinned = amount.clone();
                    crate::game::effects::pin_referent_quantity_scope(&mut pinned, pin, |scope| {
                        matches!(scope, crate::types::ability::ObjectScope::BatchSource)
                    });
                    Some(pinned)
                }
            };
            crate::game::quantity::resolve_quantity_with_targets_and_damage_source(
                state,
                pinned_amount.as_ref().unwrap_or(amount),
                ability,
                source_id,
            )
            .max(0) as u32
        } else {
            amt_uniform
        };
        if amt == 0 {
            continue;
        }
        let ctx = member_damage_context(
            state,
            source_id,
            ability.controller,
            &ability.trigger_source,
            member.departed_incarnation(),
        );
        match recipient {
            EachDamageRecipient::Shared(_) => {
                for recip in &shared_recipients {
                    entries.push((source_id, ctx.clone(), recip.clone(), amt));
                }
            }
            // CR 109.4 + CR 120.3a: each source deals to the player that
            // controls it, or that last controlled one that left (CR 608.2h).
            EachDamageRecipient::EachController => {
                let controller = match member {
                    BatchSourceMember::Live(id) => state.objects.get(&id).map(|obj| obj.controller),
                    BatchSourceMember::Departed(_) => None,
                }
                .unwrap_or(ctx.controller);
                entries.push((source_id, ctx, TargetRef::Player(controller), amt));
            }
            // CR 120.1 + CR 120.3: each source is both the source and the
            // recipient of its own damage ("each creature deals damage to
            // itself"); every entry joins the one simultaneous batch.
            // CR 120.1a: one that left is no longer a permanent to be dealt it.
            EachDamageRecipient::Itself => match member {
                BatchSourceMember::Live(id) => {
                    entries.push((id, ctx, TargetRef::Object(id), amt));
                }
                BatchSourceMember::Departed(_) => {}
            },
            // CR 120.1 + CR 608.2c: the relation exists only for an exact
            // two-object batch. With zero/one surviving choices there is no
            // "other" object, so this source produces no damage entry.
            EachDamageRecipient::OtherBatchSource { .. } if members.len() == 2 => {
                if let Some(other) = members
                    .iter()
                    .map(|member| member.object_id())
                    .find(|candidate| *candidate != source_id)
                {
                    entries.push((source_id, ctx, TargetRef::Object(other), amt));
                }
            }
            EachDamageRecipient::OtherBatchSource { .. } => {}
        }
    }

    // CR 616.1 + CR 120.3: Two-phase batch application preserving the
    // simultaneous-damage guarantee (CR 120.6 + CR 120.10): marks accumulate
    // on a shared recipient before any Phase-C consequence (lifelink, excess)
    // is resolved. One runner owns both phases through every pause.
    let portions = entries
        .into_iter()
        .map(|(_, ctx, target, amount)| BatchPortion::Ungated {
            ctx,
            target,
            amount,
        })
        .collect();
    run_damage_batch(
        state,
        ability,
        EffectKind::from(&ability.effect),
        Vec::new(),
        portions,
        ParkedDamageBatch::default(),
        events,
    )
}

/// CR 208.3 + CR 113.7a: A creature's power from current state, falling back to
/// Last Known Information when the object has left the battlefield. Mirrors the
/// `ObjectScope::Source` arm of `quantity::resolve_object_pt`.
fn object_power_with_lki(state: &GameState, id: ObjectId) -> i32 {
    state
        .objects
        .get(&id)
        .and_then(|obj| obj.power(Reader::Ability))
        .or_else(|| {
            state
                .lki_cache
                .get(&id)
                .and_then(|lki| lki.power.read(Reader::Ability))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::ability_utils::apply_instead_swap;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, ChosenAttribute, Comparator, ContinuousModification, ControllerRef,
        DamageChannel, Duration, EachDamageRecipient, EffectScope, FilterProp, ObjectScope,
        PlayerRelation, PlayerScope, QuantityExpr, QuantityRef, RoundingMode, TapStateChange,
        TargetFilter, ThisWayCause, TypeFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::events::GameEvent;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{
        DistributionScope, DistributionUnit, WaitingFor, ZoneChangeRecord,
    };
    use crate::types::identifiers::{CardId, ObjectId, TrackedSetId};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    #[test]
    fn combat_forecast_bounds_placement_misses_and_keeps_cached_answers() {
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let target = scenario.add_creature(P1, "Watchwolf", 3, 3).id();
        scenario.add_creature_from_oracle(
            P1, "Vizier of Remedies", 2, 1,
            "If one or more -1/-1 counters would be put on a creature you control, that many -1/-1 counters minus one are put on it instead.",
        );
        let mut runner = scenario.build();
        crate::game::layers::evaluate_layers(runner.state_mut());
        let state = runner.state();
        let mut forecast = CombatDamageForecast::new(state);
        for count in 1..=MAX_COMBAT_PROBES as u32 {
            assert_eq!(
                forecast.counter_placement_can_change(P0, target, count),
                Some(true)
            );
        }
        assert_eq!(
            forecast.counter_placement_can_change(P0, target, 1),
            Some(true)
        );
        assert_eq!(forecast.counter_placement_can_change(P1, target, 1), None);
        assert_eq!(forecast.counter_placement_can_change(P0, source, 1), None);
        assert_eq!(forecast.reserve_projection(), None);
        assert_eq!(
            forecast.counter_placement_can_change(P0, target, 0),
            Some(false)
        );
        assert_eq!(
            forecast.results_in_counters(source, &TargetRef::Object(target), None),
            Some(false)
        );
    }

    #[test]
    fn combat_forecast_bounds_large_static_lists_without_aliasing_projections() {
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        let source = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let target = scenario.add_creature(P1, "Watchwolf", 3, 3).id();
        for _ in 0..=MAX_COMBAT_PROBES {
            scenario.add_enchantment_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
        }
        let mut runner = scenario.build();
        crate::game::layers::evaluate_layers(runner.state_mut());
        let state = runner.state();
        let mut forecast = CombatDamageForecast::new(state);
        let recipient = TargetRef::Object(target);
        assert_eq!(
            forecast.results_in_counters(source, &recipient, None),
            Some(true)
        );
        for _ in 1..MAX_COMBAT_PROBES {
            forecast.reserve_projection().unwrap();
        }
        assert_eq!(
            forecast.results_in_counters(source, &recipient, None),
            Some(true)
        );
        assert_eq!(
            forecast.results_in_counters(source, &recipient, Some(&state.objects[&target])),
            None
        );
        assert_eq!(
            forecast.results_in_counters(source, &TargetRef::Player(P1), None),
            Some(false)
        );
        let (defender, work) = replacement::measure_replacement_work(|| {
            crate::game::combat_damage::forecast_defender_damage(state, source, &[], P1)
        });
        let defender = defender.expect("ordinary unblocked damage is determinate");
        assert_eq!((defender.life_loss, defender.poison), (2, 0));
        assert_eq!(work.static_walks, 0);
        assert_eq!(
            forecast.counter_placement_can_change(P0, target, 2),
            Some(false)
        );
    }

    #[test]
    fn division_reuses_a_verified_lethal_boundary() {
        use crate::game::scenario::{GameScenario, P0, P1};

        let mut scenario = GameScenario::new();
        let dealer = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let [first, second] = std::array::from_fn(|_| {
            TargetRef::Object(scenario.add_creature(P1, "Watchwolf", 3, 3).id())
        });
        let protected = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let aura = scenario.add_enchantment_from_oracle(
            P1, "Spider Umbra",
            "Enchant creature\nEnchanted creature gets +1/+1 and has reach. (It can block creatures with flying.)\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)",
        ).with_subtypes(vec!["Aura"]).id();
        let mut runner = scenario.build();
        crate::game::effects::attach::attach_to(runner.state_mut(), aura, protected);
        crate::game::layers::evaluate_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&protected].toughness(Reader::Outside),
            Some(3)
        );
        let mut damage = DivisionDamage::from_source(runner.state(), dealer);
        assert_eq!(damage.shared_lethal_share(&first, 67), Some(3));
        let prior = damage.forecasts.len();
        assert!(prior > 0);
        assert_eq!(damage.shared_lethal_share(&second, 65), Some(3));
        assert_eq!(damage.shared_lethal_share(&second, 2), None);
        assert_eq!(damage.forecasts.len(), prior);
        assert_eq!(damage.probes_left, MAX_DIVISION_PROBES);
        // CR 702.89a: the same toughness and damage are insufficient for
        // reuse when umbra armor can replace this creature's destruction.
        assert_eq!(
            damage.shared_lethal_share(&TargetRef::Object(protected), 65),
            None
        );
    }

    #[test]
    fn division_forecasts_bound_unrelated_replacement_discovery() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        for with_phytohydra in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
            );
            let spell = scenario
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Flame Slash",
                    false,
                    "Flame Slash deals 4 damage to target creature.",
                )
                .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
                .id();
            if with_phytohydra {
                scenario.add_creature_from_oracle(
                    P1, "Phytohydra", 1, 1,
                    "If damage would be dealt to this creature, put that many +1/+1 counters on it instead.",
                );
            }
            let bears: Vec<_> = (0..=MAX_DIVISION_PROBES)
                .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
                .collect();
            let mut runner = scenario.build();
            crate::game::layers::evaluate_layers(runner.state_mut());
            let mut damage = DivisionDamage::from_source(runner.state(), spell);
            let (_, work) = replacement::measure_replacement_work(|| {
                for &bear in &bears[..MAX_DIVISION_PROBES] {
                    assert!(damage.kills(&TargetRef::Object(bear), 4));
                }
                assert_eq!(
                    damage
                        .try_forecast(&TargetRef::Object(bears[MAX_DIVISION_PROBES]), 4)
                        .is_some(),
                    !with_phytohydra,
                );
                assert!(damage.kills(&TargetRef::Object(bears[0]), 4));
            });
            assert_eq!(work.index_rebuilds, 1);
            assert_eq!(work.pipeline_entries, 0);
            // CR 704.5g: four marked damage destroys the targeted Bears.
            let outcome = runner.cast(spell).target_objects(&[bears[0]]).resolve();
            assert_eq!(outcome.zone_of(bears[0]), Zone::Graveyard);
            assert!(outcome.state().stack.is_empty());
            assert!(matches!(
                outcome.final_waiting_for(),
                WaitingFor::Priority { .. }
            ));
        }
    }

    #[test]
    fn division_forecasts_reuse_amplified_and_substituted_hits() {
        use crate::game::scenario::{GameScenario, P0, P1};

        for substitute in [false, true] {
            let mut scenario = GameScenario::new();
            let dealer = scenario.add_creature(P0, "Dealer", 2, 2).id();
            let target = if substitute {
                scenario.add_creature_from_oracle(
                    P1, "Phytohydra", 1, 1,
                    "If damage would be dealt to this creature, put that many +1/+1 counters on it instead.",
                ).id()
            } else {
                scenario.add_enchantment_from_oracle(
                    P0, "Furnace of Rath",
                    "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.",
                );
                scenario.add_creature(P1, "Recipient", 3, 5).id()
            };
            let mut runner = scenario.build();
            crate::game::layers::evaluate_layers(runner.state_mut());
            let state = runner.state();
            let mut damage = DivisionDamage::from_source(state, dealer);
            let recipient = TargetRef::Object(target);
            let lethal = if substitute { None } else { Some(3) };
            assert_eq!(damage.lethal_share(&recipient, 4), lethal);
            let entries = damage.forecasts.len();
            assert_eq!(entries, if substitute { 1 } else { 3 });
            for amount in [4, 2, 3, 4] {
                let expected = DivisionDamage::from_source(state, dealer)
                    .try_forecast(&recipient, amount)
                    .expect("fresh probe budget");
                assert_eq!(
                    expected.creature_damage.map(|hit| hit.marked),
                    (!substitute).then_some(2 * amount)
                );
                assert_eq!(damage.forecast(&recipient, amount), expected);
            }
            assert_eq!(damage.lethal_share(&recipient, 4), lethal);
            assert_eq!(damage.forecasts.len(), 3);
        }
    }

    /// Drive real Arc Lightning through the production cast, target-selection,
    /// and announced-division prompts up to the open
    /// `WaitingFor::DistributeAmong { scope: AnnouncedTargets }` division, and
    /// assert the announced targets are echoed back.
    fn cast_arc_lightning_to_announced_division(
        runner: &mut crate::game::scenario::GameRunner,
        spell: ObjectId,
        targets: Vec<TargetRef>,
    ) {
        use crate::game::scenario::P0;

        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id: runner.state().objects[&spell].card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("announce Arc Lightning");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::SelectTargets {
                targets: targets.clone(),
            })
            .expect("announce Arc Lightning targets");
        let WaitingFor::DistributeAmong {
            player: P0,
            unit: DistributionUnit::Damage,
            total: 3,
            scope: DistributionScope::AnnouncedTargets,
            targets: announced,
        } = &runner.state().waiting_for
        else {
            panic!("expected Arc Lightning's division")
        };
        assert_eq!(*announced, targets);
    }

    /// F3 reach: real Arc Lightning "deals 3 damage divided as you choose among
    /// one, two, or three targets." cast through the production CastSpell,
    /// target-selection, and announced-division pipeline. Its announced
    /// 1-damage share on a 1-loyalty Jace Beleren still removes one loyalty
    /// counter (CR 120.3c + CR 120.4c), but the `DivisionDamage::pending`
    /// forecast must not report Jace as killed while a live CR 704.5i
    /// zero-loyalty exemption keeps it on the battlefield. Sanctum Lurker's
    /// static is controller-scoped (CR 109.5), so only a Lurker P1 controls
    /// protects P1's Jace; the absent-Lurker and P0-controlled-Lurker legs are
    /// controls where Jace is not exempt. The actual resolution outcome matches
    /// the forecast: P1 takes the 2-damage share, and Jace stays at 0 loyalty
    /// on the battlefield or is put into P1's graveyard. Printed Jace Beleren
    /// parsed from verbatim Oracle text models the reach's 1-loyalty Jace
    /// planeswalker; the Jace token created by Lurker's "empower Jace 1" draws
    /// its abilities from the engine registry `jace_token_abilities`, not
    /// printed Oracle text.
    #[test]
    fn division_forecast_reports_loyalty_loss_without_killing_a_protected_planeswalker() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        const SANCTUM_LURKER_ORACLE: &str = "When this creature enters, empower Jace 1.\n\
Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.\n\
Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to each opponent and you gain 1 life.\"";
        const JACE_BELEREN_ORACLE: &str = "[+2]: Each player draws a card.\n\
[\u{2212}1]: Target player draws a card.\n\
[\u{2212}10]: Target player mills twenty cards.";
        const ARC_LIGHTNING_ORACLE: &str =
            "Arc Lightning deals 3 damage divided as you choose among one, two, or three targets.";

        for lurker_owner in [None, Some(P0), Some(P1)] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
            );
            let arc = scenario
                .add_spell_to_hand_from_oracle(P0, "Arc Lightning", false, ARC_LIGHTNING_ORACLE)
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
                .id();
            let jace = scenario
                .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 1, JACE_BELEREN_ORACLE)
                .id();
            if let Some(owner) = lurker_owner {
                scenario.add_creature_from_oracle(
                    owner,
                    "Sanctum Lurker",
                    3,
                    2,
                    SANCTUM_LURKER_ORACLE,
                );
            }
            let mut runner = scenario.build();
            crate::game::layers::evaluate_layers(runner.state_mut());

            cast_arc_lightning_to_announced_division(
                &mut runner,
                arc,
                vec![TargetRef::Object(jace), TargetRef::Player(P1)],
            );
            let distribution = vec![(TargetRef::Object(jace), 1), (TargetRef::Player(P1), 2)];
            let decision = crate::ai_support::build_decision_context(runner.state());
            assert!(
                decision.candidates.iter().any(|candidate| {
                    candidate.action
                        == GameAction::DistributeAmong {
                            distribution: distribution.clone(),
                        }
                }),
                "the engine must offer the announced 1/2 split (lurker_owner={lurker_owner:?})"
            );
            let forecast = {
                let state = runner.state();
                let mut damage =
                    DivisionDamage::pending(state, &DistributionScope::AnnouncedTargets);
                damage.forecast(&TargetRef::Object(jace), 1)
            };
            assert_eq!(
                forecast.loyalty_loss, 1,
                "CR 120.3c/120.4c: Arc Lightning's announced 1-damage share still reports one \
                 loyalty counter removed (lurker_owner={lurker_owner:?})"
            );
            assert_eq!(
                forecast.kills_planeswalker,
                lurker_owner != Some(P1),
                "CR 704.5i/109.5: only a P1-controlled Lurker exempts P1's Jace from the \
                 zero-loyalty state-based action (lurker_owner={lurker_owner:?})"
            );

            runner
                .act(GameAction::DistributeAmong { distribution })
                .expect("commit the announced 1-damage share");
            assert_eq!(runner.state().stack.len(), 1);
            runner.resolve_top();
            let state = runner.state();
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(
                state.players[1].life, 18,
                "the 2-damage share dealt to P1 resolved (lurker_owner={lurker_owner:?})"
            );
            let jace_zone = state.objects[&jace].zone;
            if lurker_owner == Some(P1) {
                assert_eq!(
                    jace_zone,
                    Zone::Battlefield,
                    "P1's Lurker keeps P1's 0-loyalty Jace on the battlefield"
                );
                assert_eq!(state.objects[&jace].loyalty(Reader::Outside), Some(0));
            } else {
                assert_eq!(
                    jace_zone,
                    Zone::Graveyard,
                    "without P1's Lurker exemption the 0-loyalty Jace is put into its owner's graveyard"
                );
                assert!(state.players[1].graveyard.contains(&jace));
            }
            assert_eq!(forecast.kills_planeswalker, jace_zone == Zone::Graveyard);
        }
    }

    #[test]
    fn damage_origins_round_trip_and_omit_single_origin_defaults() {
        use crate::types::game_state::DamageRow;

        let state = GameState::new_two_player(42);
        let target = TargetRef::Player(PlayerId(0));
        let single = admit_damage(&state, &mut DamageConsult::default(), &target).unwrap();
        assert!(single.additional_origins.is_empty());
        let merged = DamageOccurrence {
            additional_origins: vec![
                TargetRef::Object(ObjectId(7)),
                TargetRef::Player(PlayerId(1)),
            ],
            ..single.clone()
        };
        for hit in [single, merged] {
            let row = DamageRow {
                occurrence: hit.id,
                source: None,
                origin: hit.origin.clone(),
                additional_origins: hit.additional_origins.clone(),
                recipient: target.clone(),
                via: vec![],
                incoming: 2,
                max: 2,
            };
            let encoded = serde_json::to_value((&hit, &row)).unwrap();
            for record in encoded.as_array().unwrap() {
                assert_eq!(
                    record.get("additional_origins").is_none(),
                    row.additional_origins.is_empty()
                );
            }
            let restored: (DamageOccurrence, DamageRow) = serde_json::from_value(encoded).unwrap();
            assert_eq!(restored, (hit, row));
        }
    }

    /// No printed card reads an announced key after a parked damage node; Comet, Stellar
    /// Pup's 4–5 row is the nearest printed parking.
    #[test]
    fn parked_damage_node_keeps_the_chain_ability_identity() {
        use crate::types::game_state::AbilityUsageKey;

        let state = GameState::new_two_player(42);
        let source = ObjectId(200);
        let key = AbilityUsageKey {
            source,
            provenance: None,
            description: Some("Ashling the Pilgrim".to_string()),
            fingerprint: "ashling".to_string(),
            grant_chain: Vec::new(),
        };
        let mut ability = ResolvedAbility::new(
            Effect::unimplemented("chain probe", "chain probe"),
            vec![],
            source,
            PlayerId(0),
        );
        ability.ability_index = Some(3);
        ability.announced_usage_key = Some(Box::new(key.clone()));
        let node = keep_chain_identity(
            &state,
            ResolvedAbility::new(
                Effect::unimplemented("parked probe", "parked probe"),
                vec![],
                source,
                PlayerId(0),
            ),
            &ability,
        );
        assert_eq!(node.ability_index, Some(3));
        assert_eq!(node.announced_usage_key.as_deref(), Some(&key));
    }

    #[test]
    fn damage_ownership_keeps_one_repeated_prefix_and_excludes_same_source_child() {
        use crate::types::ability::DamageInstructionResult;

        let mut state = GameState::new_two_player(42);
        let source = ObjectId(200);
        let ctx = DamageContext::fallback(source, PlayerId(0));
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let rider = ResolvedAbility::new(
            Effect::unimplemented("damage reader probe", "damage reader probe"),
            vec![],
            source,
            PlayerId(0),
        );
        let event = |target, amount| ProposedEvent::Damage {
            source_id: source,
            target: TargetRef::Player(target),
            amount,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let original_owner = Some(DamageDeliveryOwnerId(1));
        let mut events = Vec::new();
        let _original_capture = super::super::DamageDeliveryScope::enter(original_owner);
        apply_damage_after_replacement(&mut state, &ctx, event(PlayerId(1), 1), false, &mut events);
        let later_iteration = damage_delivery_mark();
        {
            let _independent_capture =
                super::super::DamageDeliveryScope::enter(Some(DamageDeliveryOwnerId(2)));
            apply_damage_after_replacement(
                &mut state,
                &ctx,
                event(PlayerId(0), 2),
                false,
                &mut events,
            );
            let receipts = damage_deliveries_since(0);
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].target, TargetRef::Player(PlayerId(0)));
            assert_eq!(receipts[0].amount, 2);
        }
        assert_eq!(damage_delivery_mark(), later_iteration);
        apply_damage_after_replacement(&mut state, &ctx, event(PlayerId(1), 3), false, &mut events);
        let park = stashed_tail(
            &mut state,
            &rider,
            &ability,
            &damage_deliveries_since(later_iteration),
        );
        assert_eq!(park.context.damage_delivery_owner, original_owner);
        assert!(matches!(
            park.context.direct_damage_result,
            Some(DamageInstructionResult::AwaitingDelivery { amount: 4, .. })
        ));
        assert_eq!((state.players[0].life, state.players[1].life), (18, 16));
    }

    /// CR 120.1 + CR 616.1: distinct owned deliveries by the same source
    /// cannot settle each other's parked batch or populate each other's reader.
    #[test]
    fn damage_ownership_same_source_no_tail_and_legacy_batch_handback() {
        use crate::types::ability::{AwaitedDamageRecipient, DamageInstructionResult};

        for batch_owner in [Some(DamageDeliveryOwnerId(1)), None] {
            let mut state = GameState::new_two_player(42);
            let source = ObjectId(200);
            let ctx = DamageContext::fallback(source, PlayerId(0));
            let original = RawDamagePortion {
                source,
                target: TargetRef::Player(PlayerId(1)),
                amount: 3,
            };
            let mut reader = ResolvedAbility::new(
                Effect::unimplemented("damage reader probe", "damage reader probe"),
                vec![],
                source,
                PlayerId(0),
            );
            reader.set_direct_damage_result(
                Some(DamageInstructionResult::AwaitingDelivery {
                    amount: 0,
                    excess: None,
                    recipient: AwaitedDamageRecipient::None,
                    exact_recipients: None,
                    fight_fought_creature: None,
                }),
                batch_owner,
            );
            state.park_ability_continuation(PendingContinuation::new(Box::new(reader), &state));
            let mut batch = ResolvedAbility::new(
                Effect::ResumeDamageBatch {
                    kind: EffectKind::DamageAll,
                    replaced: vec![],
                    remaining: vec![],
                    awaiting: Some(original.clone()),
                },
                vec![],
                source,
                PlayerId(0),
            );
            batch.context.damage_delivery_owner = batch_owner;
            state.park_ability_continuation(PendingContinuation::new(Box::new(batch), &state));

            let event = |target, amount| ProposedEvent::Damage {
                source_id: source,
                target,
                amount,
                is_combat: false,
                source_name: None,
                source_incarnation: None,
                applied: HashSet::new(),
            };
            let independent_target = TargetRef::Player(PlayerId(0));
            let independent = event(independent_target.clone(), 2);
            let independent_owner = Some(DamageDeliveryOwnerId(2));
            let mut events = Vec::new();
            super::super::resume_damage_delivery(&mut state, independent_owner, |state| {
                assert!(!return_answered_portion_to_batch(
                    state,
                    &ctx,
                    &independent,
                    independent_owner
                ));
                apply_damage_after_replacement(state, &ctx, independent, false, &mut events);
            });
            assert_eq!((state.players[0].life, state.players[1].life), (18, 20));
            let batch = awaiting_batch(&mut state, source, None, batch_owner)
                .expect("old portion is still waiting");
            assert!(matches!(
                &batch.effect,
                Effect::ResumeDamageBatch { awaiting: Some(portion), replaced, .. }
                    if *portion == original && replaced.is_empty()
            ));
            assert!(batch.context.parked_damage_batch.is_none());

            let answer = event(original.target.clone(), original.amount);
            assert!(return_answered_portion_to_batch(
                &mut state,
                &ctx,
                &answer,
                batch_owner
            ));
            assert!(awaiting_batch(&mut state, source, None, batch_owner).is_none());
            assert_eq!((state.players[0].life, state.players[1].life), (18, 20));
            let batch = state
                .take_active_ability_continuation()
                .unwrap()
                .expect("take the answered batch");
            super::super::resume_damage_delivery(&mut state, batch_owner, |state| {
                resolve_resume_damage_batch(state, &batch.pending.chain, &mut events).unwrap();
            });
            assert_eq!((state.players[0].life, state.players[1].life), (18, 17));
            let hits: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::DamageDealt {
                        source_id,
                        target,
                        amount,
                        ..
                    } => Some((*source_id, target.clone(), *amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                hits,
                [
                    (source, independent_target, 2),
                    (source, original.target, 3)
                ]
            );
            assert!(matches!(
                state.active_ability_continuation().unwrap().chain.context.direct_damage_result,
                Some(DamageInstructionResult::AwaitingDelivery { amount, .. })
                    if amount == if batch_owner.is_some() { 3 } else { 0 }
            ));
        }
    }

    /// CR 103.4 + CR 904.5 + CR 119.1: P1 is the archenemy with a 40-life
    /// baseline, while P0 and P2 are heroes with 20-life baselines.
    fn archenemy_player_attribute_fixture() -> (GameState, PlayerFilter) {
        let mut format = FormatConfig::archenemy();
        format.archenemy_player = Some(PlayerId(1));
        let mut state = GameState::new(format, 3, 42);
        state.players[1].life = 15;
        state.players[2].life = 15;
        let filter = PlayerFilter::PlayerAttribute {
            relation: PlayerRelation::Opponent,
            attr: Box::new(QuantityRef::LifeTotal {
                player: PlayerScope::ScopedPlayer,
            }),
            comparator: Comparator::LT,
            value: Box::new(QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::StartingLifeTotal {
                        player: PlayerScope::ScopedPlayer,
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Down,
            }),
        };
        (state, filter)
    }

    #[test]
    fn damage_all_player_population_uses_each_candidates_starting_life() {
        let (mut state, filter) = archenemy_player_attribute_fixture();
        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: Some(filter),
                damage_source: None,
            },
            vec![],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.players[1].life, 14, "archenemy is below half of 40");
        assert_eq!(state.players[2].life, 15, "hero is above half of 20");
    }

    #[test]
    fn damage_each_player_uses_each_candidates_starting_life() {
        let (mut state, filter) = archenemy_player_attribute_fixture();
        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 1 },
                player_filter: filter,
                damage_source: None,
            },
            vec![],
            ObjectId(900),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).unwrap();
        assert_eq!(state.players[1].life, 14, "archenemy is below half of 40");
        assert_eq!(state.players[2].life, 15, "hero is above half of 20");
    }

    /// Curse-rider fixture (4-player free-for-all): a curse controlled by P0
    /// enchanting P1; P2 and P3 each have a creature attacking P1, with the
    /// declaration ledger written exactly as declaration writes it. P2's
    /// attacker is then removed from combat, which prunes the attacker but not
    /// the ledger. Returns the state and the curse.
    fn curse_with_removed_attacker_fixture() -> (GameState, ObjectId) {
        use crate::game::combat::{AttackerInfo, CombatState};
        use crate::game::game_object::AttachTarget;

        let mut state = GameState::new(FormatConfig::standard(), 4, 0);
        let curse = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Curse".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&curse).unwrap().attached_to =
            Some(AttachTarget::Player(PlayerId(1)));

        let mut attacker_for = |player: PlayerId| {
            let card_id = CardId(state.next_object_id);
            let id = create_object(
                &mut state,
                card_id,
                player,
                "Attacker".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            id
        };
        let p2_attacker = attacker_for(PlayerId(2));
        let p3_attacker = attacker_for(PlayerId(3));

        let mut combat = CombatState {
            attackers: vec![
                AttackerInfo::attacking_player(p2_attacker, PlayerId(1)),
                AttackerInfo::attacking_player(p3_attacker, PlayerId(1)),
            ],
            ..CombatState::default()
        };
        for player in [PlayerId(2), PlayerId(3)] {
            combat
                .attacked_defenders_this_combat
                .entry(player)
                .or_default()
                .insert(PlayerId(1));
        }
        state.combat = Some(combat);

        crate::game::effects::remove_from_combat::remove_object_from_combat(
            &mut state,
            p2_attacker,
        );
        assert!(
            state.player_attacked_player_this_combat(PlayerId(2), PlayerId(1)),
            "precondition: the declaration ledger still records P2 attacking P1"
        );
        (state, curse)
    }

    /// Life totals after the effect, against the 20-life start: only the still
    /// attacking opponent P3 takes 1 damage.
    fn assert_only_still_attacking_opponent_damaged(state: &GameState) {
        assert_eq!(
            state.players[2].life, 20,
            "P2's attacker was removed from combat: P2 is not attacking P1"
        );
        assert_eq!(
            state.players[3].life, 19,
            "P3 is still attacking the enchanted player"
        );
        assert_eq!(
            state.players[0].life, 20,
            "the controller is not an opponent"
        );
        assert_eq!(
            state.players[1].life, 20,
            "the enchanted player is not attacking"
        );
    }

    /// CR 508.6 + CR 506.4: `resolve_each_player` reads LIVE combat membership
    /// for `OpponentAttackingEnchantedPlayer`. Reverting to the declaration
    /// ledger damages P2, whose attacker was removed from combat.
    #[test]
    fn damage_each_player_opponent_attacking_enchanted_player_is_live() {
        let (mut state, curse) = curse_with_removed_attacker_fixture();
        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 1 },
                player_filter: PlayerFilter::OpponentAttackingEnchantedPlayer,
                damage_source: None,
            },
            vec![],
            curse,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).unwrap();
        assert_only_still_attacking_opponent_damaged(&state);
    }

    /// CR 508.6 + CR 506.4: `resolve_all`'s player population
    /// (`collect_matching_players`) reads LIVE combat membership for
    /// `OpponentAttackingEnchantedPlayer`. The object filter matches no
    /// battlefield permanent, so only the player set is observed. Reverting to
    /// the declaration ledger damages P2, whose attacker was removed from combat.
    #[test]
    fn damage_all_opponent_attacking_enchanted_player_is_live() {
        let (mut state, curse) = curse_with_removed_attacker_fixture();
        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Planeswalker],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: Some(PlayerFilter::OpponentAttackingEnchantedPlayer),
                damage_source: None,
            },
            vec![],
            curse,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();
        assert_only_still_attacking_opponent_damaged(&state);
    }

    fn make_ability(num_dmg: u32, targets: Vec<TargetRef>) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed {
                    value: num_dmg as i32,
                },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            targets,
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 120.1 + CR 120.3: Band Together — casting "Up to two target creatures
    /// you control each deal damage equal to their power to another target
    /// creature" with a 3/2 and a 2/2 source each deals its own power (3 and 2)
    /// to a single recipient, which therefore takes 5 marked damage. Each source
    /// is its own damage source (CR 120.1); the recipient is the last target.
    #[test]
    fn band_together_two_sources_deal_combined_power_to_recipient() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{ManaType, ManaUnit};
        use crate::types::phase::Phase;

        const BAND_TOGETHER: &str = "Up to two target creatures you control each deal damage equal to their power to another target creature.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let src_a = scenario.add_creature(P0, "Striker A", 3, 2).id();
        let src_b = scenario.add_creature(P0, "Striker B", 2, 2).id();
        // CR 120.3e: a 0/9 recipient survives 5 marked damage, so the marked
        // total is directly observable post-resolution.
        let recipient = scenario.add_creature(P1, "Big Wall", 0, 9).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Band Together", false, BAND_TOGETHER)
            .id();
        // Fund the pool generously; the source/recipient choice is the only
        // interaction under test.
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(9_999), false, vec![]); 6],
        );
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P0;
            state.priority_player = P0;
        }

        // CR 601.2c: source slots first (src_a, src_b), recipient slot last.
        let outcome = runner
            .cast(spell)
            .target_objects(&[src_a, src_b, recipient])
            .resolve();

        // CR 120.1 + CR 120.3e: 3 (Striker A) + 2 (Striker B) = 5 marked on the
        // recipient.
        assert_eq!(
            outcome.damage_marked(recipient),
            5,
            "recipient should take each source's power (3 + 2) = 5"
        );
        // CR 120.1: the sources are not damaged (one-directional, unlike fight).
        assert_eq!(outcome.damage_marked(src_a), 0);
        assert_eq!(outcome.damage_marked(src_b), 0);
    }

    /// Issue #5244 — Radiance color fan-out (Cleansing Beam): "deals 2 damage to
    /// target creature and each other creature that shares a color with it." The
    /// chosen target and every OTHER creature sharing a color with it take 2; a
    /// creature sharing no color takes 0. Proves the parser fan-out
    /// (DealDamage{target} + DamageAll{SharesQuality Color, ParentTarget +
    /// DistinctFrom ParentTarget}) resolves end-to-end and does NOT double-damage
    /// the target (CR 120.3).
    #[test]
    fn radiance_cleansing_beam_color_fanout() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::mana::{ManaColor, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        const CLEANSING_BEAM: &str = "Cleansing Beam deals 2 damage to target creature and each other creature that shares a color with it.";

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // Big toughness so 2 marked damage is observable without dying.
        let red_target = scenario.add_creature(P1, "Red Target", 0, 9).id();
        let red_other = scenario.add_creature(P1, "Red Other", 0, 9).id();
        let blue_other = scenario.add_creature(P1, "Blue Other", 0, 9).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Cleansing Beam", true, CLEANSING_BEAM)
            .id();
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(9_999), false, vec![]); 4],
        );
        let mut runner = scenario.build();
        {
            let state = runner.state_mut();
            state.active_player = P0;
            state.priority_player = P0;
            state.objects.get_mut(&red_target).unwrap().color = vec![ManaColor::Red];
            state.objects.get_mut(&red_other).unwrap().color = vec![ManaColor::Red];
            state.objects.get_mut(&blue_other).unwrap().color = vec![ManaColor::Blue];
        }

        let outcome = runner.cast(spell).target_objects(&[red_target]).resolve();

        // Target takes 2 exactly ONCE (not doubled by the fan-out).
        assert_eq!(
            outcome.damage_marked(red_target),
            2,
            "chosen target takes 2 once (not doubled by the color fan-out)"
        );
        // Other red creature shares a color → takes 2.
        assert_eq!(
            outcome.damage_marked(red_other),
            2,
            "the other red creature shares a color with the target and takes 2"
        );
        // Blue creature shares no color → takes 0.
        assert_eq!(
            outcome.damage_marked(blue_other),
            0,
            "the blue creature shares no color with the (red) target and takes 0"
        );
    }

    /// CR 120.1 + CR 120.6: `EachSourceDealsDamage` with a `Shared` recipient — two
    /// creatures the controller controls each deal the fixed amount to one shared
    /// recipient, whose marked total accumulates across both sources (Case of the
    /// Gateway Express / Princess Snowfall class).
    #[test]
    fn each_source_deals_fixed_to_shared_recipient_accumulates_marks() {
        let mut state = GameState::new_two_player(7);
        let src_a = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Pinger A".to_string(),
            Zone::Battlefield,
        );
        let src_b = create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Pinger B".to_string(),
            Zone::Battlefield,
        );
        for src in [src_a, src_b] {
            let obj = state.objects.get_mut(&src).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_copiable_base_power(Some(2));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_toughness(Some(2));
        }
        // CR 120.3e: a 0/9 recipient survives 2 marked damage, so the marked total
        // is directly observable post-resolution.
        let recipient = create_object(
            &mut state,
            CardId(22),
            PlayerId(1),
            "Wall".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&recipient).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(0));
            obj.set_copiable_base_power(Some(0));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_toughness(Some(9));
        }

        // "each creature you control deals 1 damage to <recipient>"; the recipient
        // is the announced target slot.
        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 1 },
                recipient: EachDamageRecipient::Shared(TargetFilter::Any),
            },
            vec![TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();

        // CR 120.1 + CR 120.6: two controlled sources each deal 1 → 2 marks; the
        // opponent's recipient is not a source ("you control").
        assert_eq!(state.objects[&recipient].damage_marked(Reader::Outside), 2);
        assert_eq!(state.objects[&src_a].damage_marked(Reader::Outside), 0);
        assert_eq!(state.objects[&src_b].damage_marked(Reader::Outside), 0);
    }

    /// CR 120.1 + CR 616.1e: `EachSourceDealsDamage` Phase B can pause before
    /// damage is applied when an optional damage replacement needs a player
    /// choice. The paused source resumes through `ChooseReplacement`, while the
    /// remaining sources stay parked as source-preserving damage continuations.
    #[test]
    fn each_source_deals_damage_phase_b_replacement_pause_resumes_remaining_sources() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        let source_a = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Pinger A".to_string(),
            Zone::Battlefield,
        );
        let source_b = create_object(
            &mut state,
            CardId(21),
            PlayerId(0),
            "Pinger B".to_string(),
            Zone::Battlefield,
        );
        for source in [source_a, source_b] {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_copiable_base_power(Some(2));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_toughness(Some(2));
        }
        let recipient = create_object(
            &mut state,
            CardId(22),
            PlayerId(1),
            "Large Recipient".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&recipient).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(0));
            obj.set_copiable_base_power(Some(0));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_toughness(Some(9));
        }

        install_optional_damage_replacement(&mut state);

        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 1 },
                recipient: EachDamageRecipient::Shared(TargetFilter::Any),
            },
            vec![TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let cont = state
            .active_ability_continuation()
            .expect("remaining source must be stashed while first source waits");
        // CR 120.4b + CR 616.1: the batch owns the rest. Both sources were carried to their
        // choices before either was asked; the one asked is awaited back from the answer, and
        // the other waits with its own source id.
        let Effect::ResumeDamageBatch {
            kind,
            replaced,
            remaining,
            awaiting,
        } = &cont.chain.effect
        else {
            panic!("expected the parked batch, got {:?}", cont.chain.effect);
        };
        assert_eq!(*kind, EffectKind::EachSourceDealsDamage);
        assert!(replaced.is_empty());
        assert!(remaining.is_empty());
        let deferred: Vec<ObjectId> = cont
            .chain
            .context
            .parked_damage_batch
            .iter()
            .flat_map(|parked| parked.deferred.iter().map(|choice| choice.source))
            .collect();
        let asked = awaiting.as_ref().map(|portion| portion.source);
        let mut both: Vec<ObjectId> = deferred.iter().copied().chain(asked).collect();
        both.sort_by_key(|id| id.0);
        assert_eq!(
            both,
            vec![source_a, source_b],
            "each source keeps its own source id: one asked, one waiting"
        );
        assert_eq!(cont.parent_kind, None, "the batch emits its own completion");

        let mut parent_event_seen = false;
        let mut replacement_choices = 0;
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept EachSourceDealsDamage damage replacement");
            parent_event_seen |= result.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::EachSourceDealsDamage,
                        ..
                    }
                )
            });
            replacement_choices += 1;
            assert!(
                replacement_choices <= 4,
                "replacement resume should not loop indefinitely"
            );
        }
        assert_eq!(
            state.objects[&recipient].damage_marked(Reader::Outside),
            2,
            "accepted first source and resumed second source must both mark damage"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            state.active_ability_continuation().is_none(),
            "continuation must be consumed after replacement resume"
        );
        assert!(
            parent_event_seen,
            "pause-and-resume path must emit the parent effect resolution event"
        );
    }

    /// CR 400.7 + CR 616.1e: the `EachSourceDealsDamage` Phase B park stashes
    /// the paused source's incarnation on the parked damage record (via
    /// `park_damage_context`), and the resumed hit records that incarnation.
    #[test]
    fn each_source_phase_b_park_captures_the_source_incarnation() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);
        let source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Pinger".to_string(),
            Zone::Battlefield,
        );
        let recipient = create_object(
            &mut state,
            CardId(22),
            PlayerId(1),
            "Large Recipient".to_string(),
            Zone::Battlefield,
        );
        for (id, power) in [(source, 2), (recipient, 0)] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
            obj.set_copiable_base_power(Some(power));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_toughness(Some(9));
        }
        install_optional_damage_replacement(&mut state);
        let incarnation = state.objects[&source].incarnation;

        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 1 },
                recipient: EachDamageRecipient::Shared(TargetFilter::Any),
            },
            vec![TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let pending = state
            .pending_replacement
            .as_ref()
            .expect("reach-guard: the Phase B damage park");
        assert!(
            matches!(pending.proposed, ProposedEvent::Damage { source_id, .. } if source_id == source),
            "reach-guard: the parked record is the source's damage"
        );
        assert_eq!(
            pending.source_incarnation,
            Some(incarnation),
            "the park captured the dealing incarnation"
        );

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept the damage replacement");
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        let records: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == source)
            .map(|record| record.source_incarnation)
            .collect();
        assert_eq!(records, vec![Some(incarnation)]);
    }

    /// CR 608.2h + CR 400.7 + CR 702.15b: tracked sources that left the battlefield
    /// after they were selected deal damage as they last existed there, across a
    /// replacement pause and even when one is back under the same id as a new object.
    #[test]
    fn each_source_departed_tracked_members_deal_their_last_known_damage() {
        use crate::game::zones::move_to_zone;

        let mut state = GameState::new_two_player(42);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);
        let mut creature = |card: u64, owner: u8, name: &str, power: i32| {
            let id = create_object(
                &mut state,
                CardId(card),
                PlayerId(owner),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
            obj.set_copiable_base_power(Some(power));
            obj.set_toughness(Some(20));
            obj.set_copiable_base_toughness(Some(20));
            id
        };
        let recipient = creature(30, 1, "Recipient", 0);
        let stays = creature(31, 0, "Stays", 1);
        let returns = creature(32, 0, "Returns", 2);
        let leaves = creature(33, 0, "Leaves", 3);
        let unselected = creature(34, 0, "Unselected", 4);
        // Battlefield-only power and lifelink, which the graveyard card lacks.
        for id in [returns, leaves] {
            let obj = state.objects.get_mut(&id).unwrap();
            let pumped = obj.power(Reader::Ability).unwrap() + 5;
            obj.set_power(Some(pumped));
            obj.keywords.push(Keyword::Lifelink);
        }

        let selected = vec![stays, returns, leaves];
        let set = crate::game::effects::publish_fresh_tracked_set(&mut state, selected.clone());
        crate::game::effects::stamp_member_observations(&mut state, set);
        let selected_incarnations: Vec<_> = selected
            .iter()
            .map(|id| (*id, Some(state.objects[id].incarnation)))
            .collect();

        let mut events = Vec::new();
        for id in [returns, leaves, unselected] {
            move_to_zone(&mut state, id, Zone::Graveyard, &mut events);
        }
        move_to_zone(&mut state, returns, Zone::Battlefield, &mut events);
        assert_ne!(
            Some(state.objects[&returns].incarnation),
            selected_incarnations[1].1,
            "reach-guard: the returned card is a new object"
        );
        install_optional_damage_replacement(&mut state);

        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::TrackedSet { id: set },
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::BatchSource,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                recipient: EachDamageRecipient::Shared(TargetFilter::Any),
            },
            vec![TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let life_before = state.players[0].life;
        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();
        let mut pauses = 0;
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            pauses += 1;
            assert!(pauses <= 3, "one pause per source");
            // Decline: the damage is dealt unchanged.
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 1 })
                .expect("answer the damage replacement");
        }
        assert!(
            pauses > 1,
            "reach-guard: a later source resumed from a park"
        );

        let mut dealt: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .map(|record| (record.source_id, record.source_incarnation, record.amount))
            .collect();
        dealt.sort();
        let expected: Vec<_> = selected_incarnations
            .iter()
            .zip([1, 7, 8])
            .map(|((id, incarnation), amount)| (*id, *incarnation, amount))
            .collect();
        assert_eq!(dealt, expected);
        assert_eq!(state.players[0].life - life_before, 7 + 8);
    }

    /// CR 120.3 + CR 616.1e + CR 202.3e: Lady Loki, Agent of Chaos — when a
    /// `DamageEachPlayer` whose amount references BOTH the triggering spell
    /// (`ObjectManaValue{EventSource}`) and the exile-until hit
    /// (`ObjectManaValue{Target}`, injected into `ability.targets`) pauses on the
    /// FIRST opponent's damage replacement, two things must survive the pause:
    ///   * Finding 1 (site 2200): the REMAINING opponent's pre-resolved amount
    ///     must thread `ability.targets`, so it is |MV(spell) − MV(hit)| = |4−1| =
    ///     3, not the target-dropped |4−0| = 4.
    ///   * Finding 2: the re-parented free-cast tail (`CastFromZone{ParentTarget}`)
    ///     must carry the parent's object referent (the hit), so "you may cast that
    ///     card" still addresses it after the pause.
    #[test]
    fn damage_each_player_replacement_pause_threads_targets_and_cast_tail() {
        use crate::types::ability::{CardPlayMode, CastFromZoneDriver, PlayerFilter};
        use crate::types::format::FormatConfig;
        use crate::types::mana::{ManaCost, ManaCostShard};

        let mut state = GameState::new(FormatConfig::standard(), 3, 7);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Lady Loki".to_string(),
            Zone::Battlefield,
        );

        // The exiled triggering spell — EventSource, mana value 4 ({3}{R}).
        let spell = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Chaos Spell".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&spell).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 3,
            };
            obj.base_mana_cost = obj.mana_cost.clone();
        }
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(11),
            controller: PlayerId(0),
            object_id: spell,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        // The exile-until hit — Target, mana value 1.
        let hit = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Nonland Hit".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&hit).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![],
                generic: 1,
            };
            obj.base_mana_cost = obj.mana_cost.clone();
        }

        // Force the first opponent (P1) to pause on an optional damage replacement.
        install_optional_damage_replacement(&mut state);

        // The free-cast tail: CastFromZone { ParentTarget }, empty own targets so
        // the parent-target propagation guard applies.
        let cast_tail = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Difference {
                    left: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::EventSource,
                        },
                    }),
                    right: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::Target,
                        },
                    }),
                },
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            },
            vec![TargetRef::Object(hit)],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(cast_tail));

        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).unwrap();

        // The first opponent paused on the optional replacement.
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "first opponent must pause on the optional damage replacement, got {:?}",
            state.waiting_for
        );

        let cont = state
            .active_ability_continuation()
            .expect("the remaining opponent + cast tail must be stashed while P1 waits");

        // Finding 1 (site 2200): the remaining opponent (P2) pre-resolved to the
        // FULL difference |4 − 1| = 3. Reverting the targets-threading at site 2200
        // drops the hit and yields |4 − 0| = 4.
        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(
            summary,
            vec![(source, TargetRef::Player(PlayerId(2)), 3)],
            "only the remaining opponent (P2) must be stashed, with \
             |MV(spell) − MV(hit)| = 3 — an extra re-stashed paused P1 entry, or a \
             target-dropped pre-resolve of 4, must fail this"
        );

        // Finding 2: the re-parented free-cast tail carries the injected hit.
        let mut cursor = Some(cont.chain.as_ref());
        let mut cast_tail_targets = None;
        while let Some(node) = cursor {
            if matches!(node.effect, Effect::CastFromZone { .. }) {
                cast_tail_targets = Some(node.targets.clone());
                break;
            }
            cursor = node.sub_ability.as_deref();
        }
        assert_eq!(
            cast_tail_targets,
            Some(vec![TargetRef::Object(hit)]),
            "the stashed CastFromZone tail must carry the exile-until hit as its \
             ParentTarget referent (reverting the guarded pre-bind leaves it empty)"
        );
    }

    /// CR 608.2c + CR 616.1e: the FALSE-branch pair for the propagation test above.
    /// `stashed_tail` gates on `should_propagate_parent_targets`,
    /// which returns false for a `Resolution`-timed sub. When it does, the stashed
    /// tail must NOT inherit the parent's object targets — otherwise a plain
    /// multi-target `DealDamage` tail would silently gain the parent's referents on
    /// a pause path and damage the wrong recipients. The parent carries TWO object
    /// targets so a leak of either one fails the `is_empty()` assertion.
    #[test]
    fn damage_each_player_replacement_pause_does_not_leak_targets_to_resolution_sub() {
        use crate::types::ability::{
            CardPlayMode, CastFromZoneDriver, PlayerFilter, TargetChoiceTiming,
        };
        use crate::types::format::FormatConfig;
        use crate::types::mana::{ManaCost, ManaCostShard};

        let mut state = GameState::new(FormatConfig::standard(), 3, 7);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Lady Loki".to_string(),
            Zone::Battlefield,
        );

        // The exiled triggering spell — EventSource, mana value 4 ({3}{R}).
        let spell = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Chaos Spell".to_string(),
            Zone::Exile,
        );
        {
            let obj = state.objects.get_mut(&spell).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 3,
            };
            obj.base_mana_cost = obj.mana_cost.clone();
        }
        state.current_trigger_event = Some(GameEvent::SpellCast {
            card_id: CardId(11),
            controller: PlayerId(0),
            object_id: spell,
            cast_mana_value: None,
            cast_mana_spent: None,
            cast_incarnation: None,
            linked_exile: Vec::new(),
        });

        // Two exile-until hits — both bound as object targets on the parent, so the
        // guard has two referents that must NOT leak into the Resolution-timed sub.
        let hit_a = create_object(
            &mut state,
            CardId(12),
            PlayerId(0),
            "Nonland Hit A".to_string(),
            Zone::Exile,
        );
        let hit_b = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Nonland Hit B".to_string(),
            Zone::Exile,
        );
        for id in [hit_a, hit_b] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![],
                generic: 1,
            };
            obj.base_mana_cost = obj.mana_cost.clone();
        }

        // Force the first opponent (P1) to pause on an optional damage replacement.
        install_optional_damage_replacement(&mut state);

        // A Resolution-timed tail: the guard returns false, so its own (empty)
        // targets must survive the stash. Marked as CastFromZone only so the chain
        // walk below can pick it out from the remaining-opponent DealDamage nodes.
        let mut cast_tail = ResolvedAbility::new(
            Effect::CastFromZone {
                target: TargetFilter::ParentTarget,
                without_paying_mana_cost: true,
                mode: CardPlayMode::Cast,
                cast_transformed: false,
                alt_ability_cost: None,
                constraint: None,
                duration: None,
                driver: CastFromZoneDriver::DuringResolution,
                mana_spend_permission: None,
                additional_cost: None,
                cast_cost_modifier: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        cast_tail.target_choice_timing = TargetChoiceTiming::Resolution;

        let mut ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Difference {
                    left: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::EventSource,
                        },
                    }),
                    right: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectManaValue {
                            scope: ObjectScope::Target,
                        },
                    }),
                },
                player_filter: PlayerFilter::Opponent,
                damage_source: None,
            },
            vec![TargetRef::Object(hit_a), TargetRef::Object(hit_b)],
            source,
            PlayerId(0),
        );
        ability.sub_ability = Some(Box::new(cast_tail));

        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).unwrap();

        // Positive reach-guard: the pause fired and the remaining-opponent + tail
        // chain was stashed, so the stashed-tail path was actually exercised.
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "first opponent must pause on the optional damage replacement, got {:?}",
            state.waiting_for
        );
        let cont = state
            .active_ability_continuation()
            .expect("the remaining opponent + Resolution-timed tail must be stashed");
        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(
            summary,
            vec![(source, TargetRef::Player(PlayerId(2)), 3)],
            "reach guard: the remaining opponent (P2) must be stashed with \
             |MV(spell) − MV(hit)| = 3, proving the stashed-tail path ran"
        );

        // Negative assertion: the Resolution-timed tail keeps its own empty targets
        // — the guard blocked propagation, so neither hit leaked into it.
        let mut cursor = Some(cont.chain.as_ref());
        let mut cast_tail_targets = None;
        while let Some(node) = cursor {
            if matches!(node.effect, Effect::CastFromZone { .. }) {
                cast_tail_targets = Some(node.targets.clone());
                break;
            }
            cursor = node.sub_ability.as_deref();
        }
        assert_eq!(
            cast_tail_targets,
            Some(Vec::new()),
            "a Resolution-timed sub must NOT inherit the parent's object targets on \
             the pause path (should_propagate_parent_targets returns false)"
        );
    }

    /// CR 109.4 + CR 120.3a: `EachSourceDealsDamage { EachController }` — each
    /// creature deals to the player that controls it, so two creatures under
    /// different controllers each ping a different player (Rakdos Charm / Aura Barbs
    /// clause 1 class).
    #[test]
    fn each_source_each_controller_damages_each_owning_player() {
        let mut state = GameState::new_two_player(8);
        let mine = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Mine".to_string(),
            Zone::Battlefield,
        );
        let theirs = create_object(
            &mut state,
            CardId(31),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Battlefield,
        );
        for c in [mine, theirs] {
            let obj = state.objects.get_mut(&c).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(1));
            obj.set_copiable_base_power(Some(1));
            obj.set_toughness(Some(1));
            obj.set_copiable_base_toughness(Some(1));
        }
        let p0_life = state.players[0].life;
        let p1_life = state.players[1].life;

        // "each creature deals 1 damage to its controller" (no controller scope on
        // the source class).
        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 1 },
                recipient: EachDamageRecipient::EachController,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();

        // CR 109.4 + CR 120.3a: each source pings its own controller for 1.
        assert_eq!(state.players[0].life, p0_life - 1);
        assert_eq!(state.players[1].life, p1_life - 1);
    }

    /// CR 120.1 + CR 603.2: END-TO-END runtime proof that a trigger-body
    /// `EachSourceDealsDamage { Shared(TriggeringSource) }` with empty targets binds
    /// the triggering object as the recipient via `hydrate_event_context_targets`
    /// (the exact path `DealDamage { target: TriggeringSource }` uses), then each
    /// controlled source deals to it. This is Sarkhan the Masterless's
    /// "each Dragon you control deals 1 damage to that creature" — and also proves
    /// Case of the Gateway Express, where the SequentialSibling chain instead
    /// pre-populates `ability.targets` (which takes precedence over hydration).
    #[test]
    fn each_source_shared_triggering_source_hydrates_recipient() {
        use crate::types::events::GameEvent;

        let mut state = GameState::new_two_player(9);
        let source = create_object(
            &mut state,
            CardId(40),
            PlayerId(0),
            "Dragon".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(4));
            obj.set_copiable_base_power(Some(4));
            obj.set_toughness(Some(4));
            obj.set_copiable_base_toughness(Some(4));
        }
        // The triggering creature ("that creature"), controlled by the opponent.
        let attacker = create_object(
            &mut state,
            CardId(41),
            PlayerId(1),
            "Attacker".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&attacker).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(5));
            obj.set_copiable_base_power(Some(5));
            obj.set_toughness(Some(5));
            obj.set_copiable_base_toughness(Some(5));
        }
        // CR 603.2: bind `TriggeringSource` to the attacker via the trigger event.
        state.current_trigger_event = Some(GameEvent::PermanentUntapped {
            object_id: attacker,
        });

        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 1 },
                recipient: EachDamageRecipient::Shared(TargetFilter::TriggeringSource),
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // CR 120.1: the attacker (TriggeringSource) takes 1 from the P0 source; the
        // P0 source is not itself a recipient.
        assert_eq!(state.objects[&attacker].damage_marked(Reader::Outside), 1);
        assert_eq!(state.objects[&source].damage_marked(Reader::Outside), 0);
    }

    /// CR 120.3f + CR 120.4b + CR 616.1e: In the `EachTarget` simultaneous batch,
    /// Phase C can still pause after damage is dealt if lifelink life gain needs a
    /// replacement choice. Remaining already-replaced damage survivors must be
    /// parked as post-replacement continuations, not fresh `DealDamage` nodes that
    /// would re-run damage replacement/prevention selection.
    #[test]
    fn each_target_phase_c_lifelink_pause_stashes_post_replacement_survivors() {
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::keywords::Keyword;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let source_a = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Lifelink Source A".to_string(),
            Zone::Battlefield,
        );
        let source_b = create_object(
            &mut state,
            CardId(11),
            PlayerId(0),
            "Lifelink Source B".to_string(),
            Zone::Battlefield,
        );
        for (source, power) in [(source_a, 2), (source_b, 3)] {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
            obj.set_copiable_base_power(Some(power));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_toughness(Some(2));
            obj.keywords.push(Keyword::Lifelink);
        }
        let recipient = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Large Recipient".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&recipient).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(0));
            obj.set_copiable_base_power(Some(0));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_toughness(Some(9));
        }

        let replacement_host = create_object(
            &mut state,
            CardId(13),
            PlayerId(0),
            "Life Replacement".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_host)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::GainLife)
                    .mode(ReplacementMode::Optional { decline: None })
                    .description("Life replacement".to_string()),
            );

        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: Some(DamageSource::EachTarget),
                excess: None,
            },
            vec![
                TargetRef::Object(source_a),
                TargetRef::Object(source_b),
                TargetRef::Object(recipient),
            ],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            state.objects[&recipient].damage_marked(Reader::Outside),
            2,
            "first source's post-replacement damage applies before lifelink pauses"
        );
        let cont = state
            .active_ability_continuation()
            .expect("remaining post-replacement survivor must be stashed");
        // CR 120.4c: the parked batch delivers the remaining survivor, replaced already, so
        // Phase B is not run again.
        match &cont.chain.effect {
            Effect::ResumeDamageBatch {
                replaced,
                remaining,
                ..
            } => {
                assert!(remaining.is_empty());
                let [portion] = replaced.as_slice() else {
                    panic!("expected one survivor, got {replaced:?}");
                };
                assert_eq!(portion.context.source_id, source_b);
                assert_eq!(portion.context.controller, PlayerId(0));
                assert!(portion.context.has_lifelink);
                assert_eq!(portion.target, TargetRef::Object(recipient));
                assert_eq!(portion.amount, 3);
                assert!(!portion.is_combat);
            }
            other => panic!("expected the parked damage batch, got {other:?}"),
        }
    }

    /// CR 120.3f + CR 120.4b + CR 616.1e: `EachSourceDealsDamage` uses the same
    /// Phase-C survivor parking as the `EachTarget` source batch. A lifelink
    /// life-gain replacement can pause after the first source's damage is
    /// already marked; the remaining already-replaced source must resume as a replaced
    /// portion of the parked batch, not as fresh damage that would re-run Phase B.
    #[test]
    fn each_source_deals_damage_phase_c_lifelink_pause_resumes_post_replacement_survivors() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::actions::GameAction;
        use crate::types::keywords::Keyword;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(43);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        let source_a = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Lifelink Source A".to_string(),
            Zone::Battlefield,
        );
        let source_b = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "Lifelink Source B".to_string(),
            Zone::Battlefield,
        );
        for source in [source_a, source_b] {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_copiable_base_power(Some(2));
            obj.set_toughness(Some(2));
            obj.set_copiable_base_toughness(Some(2));
            obj.keywords.push(Keyword::Lifelink);
        }
        let recipient = create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "Large Recipient".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&recipient).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(0));
            obj.set_copiable_base_power(Some(0));
            obj.set_toughness(Some(9));
            obj.set_copiable_base_toughness(Some(9));
        }

        let replacement_host = create_object(
            &mut state,
            CardId(33),
            PlayerId(0),
            "Life Replacement".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&replacement_host)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::GainLife)
                    .mode(ReplacementMode::Optional { decline: None })
                    .description("Life replacement".to_string()),
            );

        let ability = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: Some(ControllerRef::You),
                    properties: vec![],
                }),
                amount: QuantityExpr::Fixed { value: 2 },
                recipient: EachDamageRecipient::Shared(TargetFilter::Any),
            },
            vec![TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_each_source_deals_damage(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        assert_eq!(
            state.objects[&recipient].damage_marked(Reader::Outside),
            2,
            "first source's damage applies before lifelink gain pauses"
        );
        let cont = state
            .active_ability_continuation()
            .expect("remaining post-replacement source must be stashed");
        // CR 120.4c: the parked batch keeps the instruction's kind for its single completion
        // and delivers the remaining survivor without running Phase B again.
        match &cont.chain.effect {
            Effect::ResumeDamageBatch {
                kind,
                replaced,
                remaining,
                ..
            } => {
                assert_eq!(*kind, EffectKind::EachSourceDealsDamage);
                assert!(remaining.is_empty());
                let [portion] = replaced.as_slice() else {
                    panic!("expected one survivor, got {replaced:?}");
                };
                assert_eq!(portion.context.source_id, source_b);
                assert_eq!(portion.context.controller, PlayerId(0));
                assert!(portion.context.has_lifelink);
                assert_eq!(portion.target, TargetRef::Object(recipient));
                assert_eq!(portion.amount, 2);
                assert!(!portion.is_combat);
            }
            other => panic!("expected the parked damage batch, got {other:?}"),
        }

        let mut parent_event_seen = false;
        let mut replacement_choices = 0;
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept lifelink replacement and resume post-replacement survivor");
            parent_event_seen |= result.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::EachSourceDealsDamage,
                        ..
                    }
                )
            });
            replacement_choices += 1;
            assert!(
                replacement_choices <= 4,
                "replacement resume should not loop indefinitely"
            );
        }
        assert_eq!(
            state.objects[&recipient].damage_marked(Reader::Outside),
            4,
            "remaining post-replacement survivor must apply without re-running Phase B"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            state.active_ability_continuation().is_none(),
            "continuation must be consumed after post-replacement survivor resumes"
        );
        assert!(
            parent_event_seen,
            "pause-and-resume path must emit the parent effect resolution event"
        );
    }

    /// CR 122.1c: damage to a permanent with a shield counter is prevented and
    /// one shield counter is removed (non-combat / single-source path).
    #[test]
    fn shield_counter_prevents_noncombat_damage_and_is_consumed() {
        use crate::types::counter::CounterType;
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Shielded Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Shield, 1);

        let ability = make_ability(3, vec![TargetRef::Object(obj_id)]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&obj_id].damage_marked(Reader::Outside),
            0,
            "shield counter prevents the damage"
        );
        assert_eq!(
            state.objects[&obj_id]
                .counters(Reader::Outside)
                .get(&CounterType::Shield),
            None,
            "the shield counter is consumed"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::DamagePrevented { .. })),
            "a DamagePrevented event is emitted"
        );
    }

    /// CR 702.11b + CR 613.1f + CR 120.3: DISCRIMINATING runtime test for
    /// "has hexproof if it hasn't dealt damage yet" (Palladia-Mors, the Ruiner;
    /// Karakyk Guardian). Proves the gate is read AT THE TARGETING CHECK:
    ///   1. Before dealing damage, an opponent's bolt CANNOT target the creature
    ///      (hexproof active → not in `target_slots[0].legal_targets`).
    ///   2. After the creature deals combat damage, the same bolt CAN target it
    ///      (hexproof gone) — this passes only because the `mark_full()` in the
    ///      damage chokepoint forces `flush_layers` to recompute the materialized
    ///      keyword set `has_hexproof` reads. Reverting that `mark_full()` leaves
    ///      `layers_dirty == Clean`, the keyword set stale, and this step FAILS.
    ///   3. A noncombat-damage source separately sets the same sticky flag.
    ///   4. After the creature leaves and re-enters the battlefield (flicker), the
    ///      flag is cleared and hexproof is restored (illegal target again).
    #[test]
    fn hexproof_if_hasnt_dealt_damage_drops_at_targeting_after_damage_restored_on_flicker() {
        use crate::game::keywords::has_hexproof;
        use crate::game::layers::flush_layers;
        use crate::game::scenario::GameScenario;
        use crate::game::zones::move_to_zone;
        use crate::types::actions::GameAction;
        use crate::types::game_state::CastPaymentMode;
        use crate::types::phase::Phase;

        const P0: PlayerId = PlayerId(0);
        const P1: PlayerId = PlayerId(1);

        // P1 controls the conditional-hexproof creature; P0 is the opponent.
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let guardian = scenario
            .add_creature_from_oracle(
                P1,
                "Karakyk Guardian",
                3,
                3,
                "Flying, vigilance, trample\nThis creature has hexproof if it hasn't dealt damage yet.",
            )
            .id();
        // A vanilla P1 creature for the guardian to deal noncombat-style damage to.
        let victim = scenario.add_creature(P1, "Bear", 2, 2).id();
        let bolt1 = scenario.add_bolt_to_hand(P0);
        let bolt2 = scenario.add_bolt_to_hand(P0);
        let mut runner = scenario.build();

        // Layer 6 (CR 613.1f): the conditional grant is active while the gate
        // (Not(SourceHasDealtDamage)) holds — i.e. before any damage is dealt.
        flush_layers(runner.state_mut());
        assert!(
            has_hexproof(&runner.state().objects[&guardian]),
            "guardian must have hexproof before it has dealt damage"
        );

        // STEP 1 — at the targeting check, an opponent's bolt cannot target it.
        let bolt1_card = runner.state().objects[&bolt1].card_id;
        let before = runner
            .act(GameAction::CastSpell {
                object_id: bolt1,
                card_id: bolt1_card,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast bolt 1 (players are still legal targets)");
        if let WaitingFor::TargetSelection { target_slots, .. } = &before.waiting_for {
            assert!(
                !target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(guardian)),
                "hexproof creature must NOT be a legal target before dealing damage"
            );
        } else {
            panic!("expected TargetSelection, got {:?}", before.waiting_for);
        }
        // Resolve bolt 1 harmlessly at a player so it leaves the stack.
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("retarget bolt 1 at a player");

        // STEP 2 — the guardian deals COMBAT damage. Drive the production
        // chokepoint (`apply_damage_after_replacement`) so the BLOCKER-1
        // `mark_full()` path executes.
        {
            let state = runner.state_mut();
            let ctx = DamageContext::from_source(state, guardian).expect("guardian source ctx");
            let event = ProposedEvent::Damage {
                source_id: guardian,
                target: TargetRef::Object(victim),
                amount: 1,
                is_combat: true,
                source_name: None,
                source_incarnation: None,
                applied: HashSet::new(),
            };
            let mut events = Vec::new();
            apply_damage_after_replacement(state, &ctx, event, true, &mut events);
            assert!(
                state.objects_that_dealt_damage.contains(&guardian),
                "sticky flag set after combat damage actually dealt"
            );
            // BLOCKER 1: the chokepoint marked layers fully dirty on first insert.
            assert!(
                state.layers_dirty.is_dirty(),
                "deal_damage must mark layers dirty so the keyword set recomputes"
            );
        }

        // The next action flushes layers; hexproof must now be gone AT the
        // targeting check (the bolt can now target the guardian).
        let bolt2_card = runner.state().objects[&bolt2].card_id;
        let after = runner
            .act(GameAction::CastSpell {
                object_id: bolt2,
                card_id: bolt2_card,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast bolt 2");
        if let WaitingFor::TargetSelection { target_slots, .. } = &after.waiting_for {
            assert!(
                target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(guardian)),
                "hexproof must be GONE at the targeting check after the creature dealt damage"
            );
        } else {
            panic!("expected TargetSelection, got {:?}", after.waiting_for);
        }
        assert!(
            !has_hexproof(&runner.state().objects[&guardian]),
            "materialized keywords must no longer include hexproof after damage"
        );
        // Clear the in-flight bolt 2 selection by retargeting at a player.
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("retarget bolt 2 at a player");

        // STEP 3 — a NONCOMBAT-damage source also sets the sticky flag. Use a
        // fresh creature so combat vs. noncombat is isolated.
        {
            let state = runner.state_mut();
            let id = create_object(
                state,
                CardId(9001),
                P1,
                "Noncombat Pinger".to_string(),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            let ctx = DamageContext::from_source(state, id).expect("pinger source ctx");
            let event = ProposedEvent::Damage {
                source_id: id,
                target: TargetRef::Player(P0),
                amount: 1,
                is_combat: false,
                source_name: None,
                source_incarnation: None,
                applied: HashSet::new(),
            };
            let mut events = Vec::new();
            apply_damage_after_replacement(state, &ctx, event, false, &mut events);
            assert!(
                state.objects_that_dealt_damage.contains(&id),
                "noncombat damage also sets the sticky flag"
            );
        }

        // STEP 4 — flicker the guardian (battlefield → exile → battlefield). The
        // sticky flag is cleared on the battlefield exit, restoring hexproof.
        {
            let state = runner.state_mut();
            let mut events = Vec::new();
            move_to_zone(state, guardian, Zone::Exile, &mut events);
            assert!(
                !state.objects_that_dealt_damage.contains(&guardian),
                "flag cleared when the guardian leaves the battlefield"
            );
            move_to_zone(state, guardian, Zone::Battlefield, &mut events);
            flush_layers(state);
        }
        assert!(
            has_hexproof(&runner.state().objects[&guardian]),
            "hexproof restored after flicker (clean slate, no damage dealt yet)"
        );
    }

    /// Writer-level fixture for the damage-history stores: a creature in `zone`
    /// controlled by P1.
    fn sticky_damage_source(state: &mut GameState, card: u64, zone: Zone) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(1),
            "Sticky Source".to_string(),
            zone,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    /// Drives the single damage-history writer through
    /// `apply_damage_after_replacement`, which delegates to
    /// `emit_damage_dealt_and_record`, with `amount` from `source` to P0.
    fn deal_sticky_damage(state: &mut GameState, source: ObjectId, amount: u32, is_combat: bool) {
        let ctx = DamageContext::from_source(state, source).expect("source ctx");
        let event = ProposedEvent::Damage {
            source_id: source,
            target: TargetRef::Player(PlayerId(0)),
            amount,
            is_combat,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let mut events = Vec::new();
        apply_damage_after_replacement(state, &ctx, event, is_combat, &mut events);
    }

    /// (Any, CombatOnly, NoncombatOnly) as answered by the production evaluator.
    fn sticky_kinds(state: &GameState, id: ObjectId) -> (bool, bool, bool) {
        use crate::game::conditions::eval_source_has_dealt_damage;
        use crate::types::ability::DamageKindFilter;
        (
            eval_source_has_dealt_damage(state, id, DamageKindFilter::Any),
            eval_source_has_dealt_damage(state, id, DamageKindFilter::CombatOnly),
            eval_source_has_dealt_damage(state, id, DamageKindFilter::NoncombatOnly),
        )
    }

    /// W5: the `Any` id set and the per-object kind latch are written together,
    /// so for an object in `state.objects` they always agree.
    fn assert_damage_stores_agree(state: &GameState, id: ObjectId) {
        assert_eq!(
            state.objects_that_dealt_damage.contains(&id),
            !state.objects[&id].dealt_damage_kinds.is_empty(),
            "Any id set and object kind latch must agree for {id:?}"
        );
    }

    /// W1 - CR 400.7 + CR 120.2a / CR 120.2b: the battlefield guard wraps BOTH
    /// damage-history stores. A source dealing damage from the graveyard or the
    /// stack must leave the id set and the object latch untouched (and not
    /// dirty layers), so when the same `ObjectId` later enters the battlefield
    /// it is not pre-flagged (no battlefield-exit reset ever ran for it).
    #[test]
    fn sticky_damage_stores_ignore_non_battlefield_sources() {
        use crate::game::layers::flush_layers;
        use crate::game::zones::move_to_zone;

        for (card, zone) in [(9101, Zone::Graveyard), (9102, Zone::Stack)] {
            for is_combat in [false, true] {
                let mut state = GameState::new_two_player(42);
                let source = sticky_damage_source(&mut state, card, zone);
                flush_layers(&mut state);
                assert!(!state.layers_dirty.is_dirty());
                let life_before = state.players[0].life;
                deal_sticky_damage(&mut state, source, 2, is_combat);
                // Reach-guard: the damage was really dealt (writer reached).
                assert_eq!(
                    state.players[0].life,
                    life_before - 2,
                    "{zone:?}/{is_combat}"
                );
                assert!(
                    !state.objects_that_dealt_damage.contains(&source)
                        && state.objects[&source].dealt_damage_kinds.is_empty(),
                    "{zone:?}/{is_combat}: non-battlefield source must not be recorded"
                );
                assert_damage_stores_agree(&state, source);
                assert!(
                    !state.layers_dirty.is_dirty(),
                    "{zone:?}/{is_combat}: nothing recorded, no layer dirtying"
                );
                let mut events = Vec::new();
                move_to_zone(&mut state, source, Zone::Battlefield, &mut events);
                assert_eq!(
                    sticky_kinds(&state, source),
                    (false, false, false),
                    "{zone:?}/{is_combat}: entered the battlefield pre-flagged"
                );
            }
        }

        // Paired positive: the same call from the battlefield DOES record the
        // source in the Any set + the matching kind latch and dirties layers.
        for is_combat in [false, true] {
            let mut state = GameState::new_two_player(42);
            let source = sticky_damage_source(&mut state, 9103, Zone::Battlefield);
            flush_layers(&mut state);
            assert!(!state.layers_dirty.is_dirty());
            deal_sticky_damage(&mut state, source, 2, is_combat);
            assert_eq!(sticky_kinds(&state, source), (true, is_combat, !is_combat));
            assert_damage_stores_agree(&state, source);
            assert!(state.layers_dirty.is_dirty());
        }
    }

    /// W2 - CR 120.2a + CR 613.1f: a battlefield source that already dealt
    /// NONCOMBAT damage (so it is already in the `Any` set) and then deals its
    /// first COMBAT damage must still dirty the layers, otherwise a "hasn't
    /// dealt combat damage yet" hexproof grant would never drop at the next
    /// targeting check. Discriminates the `newly_any | newly_kind` gate from the
    /// former `if any.insert(..) { mark_full }` gate.
    #[test]
    fn sticky_damage_first_combat_after_noncombat_dirties_layers() {
        use crate::game::layers::flush_layers;

        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9201, Zone::Battlefield);
        flush_layers(&mut state);
        deal_sticky_damage(&mut state, source, 1, false);
        // Reach-guard: the first (noncombat) hit dirtied layers, and a flush
        // really returns the state to Clean before the second hit.
        assert!(state.layers_dirty.is_dirty());
        flush_layers(&mut state);
        assert!(!state.layers_dirty.is_dirty(), "flush must clean layers");
        assert_eq!(sticky_kinds(&state, source), (true, false, true));
        assert_damage_stores_agree(&state, source);

        deal_sticky_damage(&mut state, source, 1, true);
        assert!(
            state.layers_dirty.is_dirty(),
            "first COMBAT damage must dirty layers even though Any was already set"
        );
        assert_eq!(sticky_kinds(&state, source), (true, true, true));
        assert_damage_stores_agree(&state, source);
    }

    /// W3 - CR 120.8: a zero-amount damage event deals no damage, so the writer
    /// records nothing and does not dirty layers; a later nonzero hit in the
    /// same fixture does.
    #[test]
    fn sticky_damage_zero_amount_records_nothing() {
        use crate::game::layers::flush_layers;

        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9301, Zone::Battlefield);
        flush_layers(&mut state);
        for is_combat in [true, false] {
            deal_sticky_damage(&mut state, source, 0, is_combat);
        }
        assert_eq!(sticky_kinds(&state, source), (false, false, false));
        assert_damage_stores_agree(&state, source);
        assert!(!state.layers_dirty.is_dirty());

        // Paired positive: a nonzero hit from the same source is recorded.
        deal_sticky_damage(&mut state, source, 3, true);
        assert_eq!(sticky_kinds(&state, source), (true, true, false));
        assert_damage_stores_agree(&state, source);
        assert!(state.layers_dirty.is_dirty());
    }

    /// W7 - CR 120.2a / CR 120.2b + CR 120.8: the post-loss drain and the combat
    /// Phase C remnant call `emit_damage_dealt_and_record` DIRECTLY (they never
    /// re-enter `apply_damage_after_replacement`), so the per-kind latch must be
    /// written by the helper itself. Combat then noncombat from a battlefield
    /// source records each kind; the second call (Any already set, only the kind
    /// is new) must still dirty layers. Zero amount and a graveyard source record
    /// nothing.
    #[test]
    fn sticky_damage_helper_records_kind_directly() {
        use crate::game::layers::flush_layers;

        let target = TargetRef::Player(PlayerId(0));
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9401, Zone::Battlefield);
        flush_layers(&mut state);
        let mut events = Vec::new();
        emit_damage_dealt_and_record(
            &mut state,
            source,
            None,
            PlayerId(1),
            &target,
            2,
            0,
            true,
            &mut events,
        );
        // Reach-guards: the event was pushed and the record written.
        assert_eq!(events.len(), 1);
        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        assert_eq!(sticky_kinds(&state, source), (true, true, false));
        assert_damage_stores_agree(&state, source);
        assert!(state.layers_dirty.is_dirty());

        flush_layers(&mut state);
        assert!(!state.layers_dirty.is_dirty(), "flush must clean layers");
        emit_damage_dealt_and_record(
            &mut state,
            source,
            None,
            PlayerId(1),
            &target,
            1,
            0,
            false,
            &mut events,
        );
        assert_eq!(events.len(), 2);
        assert_eq!(state.damage_dealt_this_turn.len(), 2);
        assert_eq!(sticky_kinds(&state, source), (true, true, true));
        assert_damage_stores_agree(&state, source);
        assert!(
            state.layers_dirty.is_dirty(),
            "a newly recorded kind must dirty layers even though Any was already set"
        );

        // CR 120.8: zero amount - damage reduced to 0 is not dealt, so no event
        // is pushed and nothing is recorded.
        let mut state = GameState::new_two_player(42);
        let zero = sticky_damage_source(&mut state, 9402, Zone::Battlefield);
        flush_layers(&mut state);
        let mut events = Vec::new();
        for is_combat in [true, false] {
            emit_damage_dealt_and_record(
                &mut state,
                zero,
                None,
                PlayerId(1),
                &target,
                0,
                0,
                is_combat,
                &mut events,
            );
        }
        assert!(events.is_empty(), "zero damage raises no event");
        assert!(state.damage_dealt_this_turn.is_empty());
        assert_eq!(sticky_kinds(&state, zero), (false, false, false));
        assert_damage_stores_agree(&state, zero);
        assert!(!state.layers_dirty.is_dirty());

        // CR 400.7: a non-battlefield source records history but no latch.
        let mut state = GameState::new_two_player(42);
        let gone = sticky_damage_source(&mut state, 9403, Zone::Graveyard);
        flush_layers(&mut state);
        let mut events = Vec::new();
        emit_damage_dealt_and_record(
            &mut state,
            gone,
            None,
            PlayerId(1),
            &target,
            2,
            0,
            true,
            &mut events,
        );
        assert_eq!(events.len(), 1);
        assert_eq!(
            state.damage_dealt_this_turn.len(),
            1,
            "reach-guard: the record branch ran"
        );
        assert!(
            !state.objects_that_dealt_damage.contains(&gone)
                && state.objects[&gone].dealt_damage_kinds.is_empty()
        );
        assert!(!state.layers_dirty.is_dirty());
    }

    /// U-3 - CR 120.2a / CR 120.2b: a repeat hit of a kind the source already
    /// latched leaves the latch unchanged, so the damage-history authority must
    /// not take a mutable borrow of the source: `ObjectMap::get_mut` unshares a
    /// copy-on-write object (a deep `GameObject` clone on every AI-search state
    /// clone). A hit of a NEW kind still writes the object and dirties layers.
    #[test]
    fn repeat_same_kind_hit_keeps_source_object_shared() {
        use crate::game::layers::flush_layers;

        let target = TargetRef::Player(PlayerId(0));
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9404, Zone::Battlefield);
        let mut events = Vec::new();
        emit_damage_dealt_and_record(
            &mut state,
            source,
            None,
            PlayerId(1),
            &target,
            2,
            0,
            true,
            &mut events,
        );
        flush_layers(&mut state);
        assert_eq!(sticky_kinds(&state, source), (true, true, false));

        // Repeat combat hit on a clone: the record is written, the object is not.
        let snapshot = state.clone();
        assert!(
            state.objects.shares_object_with(&snapshot.objects, source),
            "premise: a fresh clone shares the source object"
        );
        emit_damage_dealt_and_record(
            &mut state,
            source,
            None,
            PlayerId(1),
            &target,
            1,
            0,
            true,
            &mut events,
        );
        assert_eq!(
            state.damage_dealt_this_turn.len(),
            2,
            "reach-guard: the repeat hit reached the record branch"
        );
        assert_eq!(sticky_kinds(&state, source), (true, true, false));
        assert!(
            state.objects.shares_object_with(&snapshot.objects, source),
            "a repeat same-kind hit must not unshare the source object"
        );
        assert!(
            !state.layers_dirty.is_dirty(),
            "an unchanged latch must not dirty layers"
        );

        // A new kind (noncombat) must write the object and dirty layers.
        emit_damage_dealt_and_record(
            &mut state,
            source,
            None,
            PlayerId(1),
            &target,
            1,
            0,
            false,
            &mut events,
        );
        assert_eq!(sticky_kinds(&state, source), (true, true, true));
        assert!(
            !state.objects.shares_object_with(&snapshot.objects, source),
            "a newly recorded kind writes the source object"
        );
        assert!(state.layers_dirty.is_dirty());
    }

    /// W8 - CR 120.3f + CR 120.2b: the non-combat post-loss resume drain emits
    /// and records through the shared helper, so a resumed noncombat leg latches
    /// `noncombat` on its battlefield source exactly as the synchronous leg does.
    /// Sibling negative: a stash already past `EmitAndRecord` records nothing.
    #[test]
    fn drain_pending_damage_post_loss_records_kind() {
        use crate::types::game_state::{DamagePostLossStage, PendingDamagePostLoss};

        let stash = |source: ObjectId, stage: DamagePostLossStage| {
            Some(Box::new(PendingDamagePostLoss {
                damage_batch_id: Default::default(),
                damage_delivery_owner: None,
                source_id: source,
                source_incarnation: None,
                controller: PlayerId(1),
                target: PlayerId(0),
                actual_amount: 2,
                has_lifelink: false,
                lifelink_bonus: 0,
                stage,
                // The shared drain takes the kind from the stash; combat
                // stashes are owned by the batch remnant.
                is_combat: false,
                toxic_poison: 0,
            }))
        };

        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9501, Zone::Battlefield);
        state.pending_damage_post_loss = stash(source, DamagePostLossStage::EmitAndRecord);
        let mut events = Vec::new();
        let outcome = drain_pending_damage_post_loss(&mut state, &mut events);
        assert_eq!(outcome, DamagePostLossDrainOutcome::Settled);
        assert!(state.pending_damage_post_loss.is_none(), "stash consumed");
        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        assert_eq!(sticky_kinds(&state, source), (true, false, true));
        assert_damage_stores_agree(&state, source);

        // Sibling negative: past the emit stage, nothing is (re)recorded.
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9502, Zone::Battlefield);
        state.pending_damage_post_loss = stash(source, DamagePostLossStage::LifelinkGain);
        let mut events = Vec::new();
        let outcome = drain_pending_damage_post_loss(&mut state, &mut events);
        assert_eq!(outcome, DamagePostLossDrainOutcome::Settled);
        assert!(state.pending_damage_post_loss.is_none(), "stash consumed");
        assert!(state.damage_dealt_this_turn.is_empty());
        assert_eq!(sticky_kinds(&state, source), (false, false, false));
        assert!(state.objects_that_dealt_damage.is_empty());
    }

    /// A production-reachable parked stash: the sticky
    /// source (controlled by P1) dealt `actual_amount` to P0.
    fn parked_stash(
        source: ObjectId,
        stage: crate::types::game_state::DamagePostLossStage,
        is_combat: bool,
        has_lifelink: bool,
        toxic_poison: u32,
    ) -> crate::types::game_state::PendingDamagePostLoss {
        crate::types::game_state::PendingDamagePostLoss {
            damage_batch_id: Default::default(),
            damage_delivery_owner: None,
            source_id: source,
            source_incarnation: None,
            controller: PlayerId(1),
            target: PlayerId(0),
            actual_amount: 3,
            has_lifelink,
            lifelink_bonus: 0,
            stage,
            is_combat,
            toxic_poison,
        }
    }

    /// Two mandatory, non-commuting AddCounter modifiers (double; plus one)
    /// that apply to any player: a poison event meeting both needs a CR 616.1
    /// ordering choice.
    fn add_two_counter_modifiers(state: &mut GameState) {
        use crate::types::ability::{
            QuantityModification, ReplacementDefinition, ReplacementPlayerScope,
        };
        use crate::types::replacements::ReplacementEvent;
        for (card, modification) in [
            (9701, QuantityModification::DOUBLE),
            (9702, QuantityModification::Plus { value: 1 }),
        ] {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                "Counter Modifier".to_string(),
                Zone::Battlefield,
            );
            let mut def = ReplacementDefinition::new(ReplacementEvent::AddCounter)
                .quantity_modification(modification);
            def.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
            state.objects.get_mut(&id).unwrap().replacement_definitions = vec![def].into();
        }
    }

    /// CR 120.3g + CR 120.3f + CR 120.4c: the settle function on the
    /// production-reachable stash shapes only (a combat stash never owes
    /// lifelink; a non-combat stash never owes toxic).
    #[test]
    fn settle_parked_player_damage_results_reachable_shapes() {
        use crate::types::game_state::DamagePostLossStage;

        // (1) combat loss pause {EmitAndRecord, toxic 2}: toxic, then one
        // combat event + record.
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9601, Zone::Battlefield);
        let mut events = Vec::new();
        let outcome = settle_parked_player_damage_results(
            &mut state,
            parked_stash(source, DamagePostLossStage::EmitAndRecord, true, false, 2),
            &mut events,
        );
        assert_eq!(outcome, DamagePostLossDrainOutcome::Settled);
        assert_eq!(state.players[0].poison_counters, 2, "the owed toxic landed");
        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        assert!(state.damage_dealt_this_turn[0].is_combat);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    GameEvent::DamageDealt {
                        is_combat: true,
                        ..
                    }
                ))
                .count(),
            1
        );
        assert_eq!(sticky_kinds(&state, source), (true, true, false));

        // (1, paused) the same stash with two co-applicable counter modifiers:
        // the toxic result parks, the fact is written at that pause, and
        // nothing is re-parked (the pending replacement owns the poison).
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9602, Zone::Battlefield);
        add_two_counter_modifiers(&mut state);
        let mut events = Vec::new();
        let outcome = settle_parked_player_damage_results(
            &mut state,
            parked_stash(source, DamagePostLossStage::EmitAndRecord, true, false, 2),
            &mut events,
        );
        assert_eq!(outcome, DamagePostLossDrainOutcome::PausedForReplacement);
        assert_eq!(state.players[0].poison_counters, 0);
        assert_eq!(
            state.damage_dealt_this_turn.len(),
            1,
            "recorded at the toxic pause"
        );
        assert!(
            state.pending_damage_post_loss.is_none(),
            "nothing re-parked"
        );
        assert!(matches!(
            state.pending_replacement.as_ref().map(|p| &p.proposed),
            Some(ProposedEvent::AddCounter { count: 2, .. })
        ));

        // (2) combat infect pause {LifelinkGain, toxic 2}: poison only; the
        // fact was recorded at the infect pause, so nothing is re-recorded.
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9603, Zone::Battlefield);
        let mut events = Vec::new();
        let outcome = settle_parked_player_damage_results(
            &mut state,
            parked_stash(source, DamagePostLossStage::LifelinkGain, true, false, 2),
            &mut events,
        );
        assert_eq!(outcome, DamagePostLossDrainOutcome::Settled);
        assert_eq!(state.players[0].poison_counters, 2);
        assert!(state.damage_dealt_this_turn.is_empty());
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));

        // (3) non-combat infect pause {LifelinkGain, has_lifelink}: one gain
        // for the damage dealt (CR 120.3f), no record.
        let mut state = GameState::new_two_player(42);
        let source = sticky_damage_source(&mut state, 9604, Zone::Battlefield);
        let life = state.players[1].life;
        let mut events = Vec::new();
        let outcome = settle_parked_player_damage_results(
            &mut state,
            parked_stash(source, DamagePostLossStage::LifelinkGain, false, true, 0),
            &mut events,
        );
        assert_eq!(outcome, DamagePostLossDrainOutcome::Settled);
        assert_eq!(
            state.players[1].life,
            life + 3,
            "lifelink gains the damage dealt"
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, GameEvent::LifeChanged { amount, .. } if *amount > 0))
                .count(),
            1
        );
        assert!(state.damage_dealt_this_turn.is_empty());
        assert_eq!(state.players[0].poison_counters, 0);
    }

    /// Wire shape: `toxic_poison` is elided at zero, a stash JSON
    /// without the key decodes to 0, and a nonzero count round-trips.
    #[test]
    fn pending_damage_post_loss_toxic_poison_wire_shape() {
        use crate::types::game_state::{DamagePostLossStage, PendingDamagePostLoss};
        let zero = parked_stash(
            ObjectId(7),
            DamagePostLossStage::EmitAndRecord,
            false,
            true,
            0,
        );
        let json = serde_json::to_value(&zero).unwrap();
        assert!(json.get("toxic_poison").is_none(), "zero is elided");
        let decoded: PendingDamagePostLoss = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, zero, "a stash without the key decodes to 0");

        let owed = parked_stash(
            ObjectId(7),
            DamagePostLossStage::LifelinkGain,
            true,
            false,
            2,
        );
        let json = serde_json::to_value(&owed).unwrap();
        assert_eq!(json["toxic_poison"], serde_json::json!(2));
        let decoded: PendingDamagePostLoss = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, owed);
    }

    #[test]
    fn deal_damage_to_creature() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&obj_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let ability = make_ability(3, vec![TargetRef::Object(obj_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&obj_id].damage_marked(Reader::Outside), 3);
    }

    #[test]
    fn damage_record_snapshots_object_target_controller() {
        let mut state = GameState::new_two_player(42);
        let target = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let ctx = DamageContext::fallback(ObjectId(100), PlayerId(0));
        let event = ProposedEvent::Damage {
            source_id: ctx.source_id,
            target: TargetRef::Object(target),
            amount: 2,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let mut events = Vec::new();

        apply_damage_after_replacement(&mut state, &ctx, event, false, &mut events);

        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        assert_eq!(
            state.damage_dealt_this_turn[0].target_controller,
            PlayerId(1)
        );
        assert_eq!(
            state.damage_dealt_this_turn[0].target_incarnation,
            Some(state.objects[&target].incarnation)
        );
    }

    #[test]
    fn damage_record_keeps_the_context_source_incarnation() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let target = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Target".to_string(),
            Zone::Battlefield,
        );
        let ctx = DamageContext::from_source(&state, source).unwrap();
        let source_incarnation = ctx.source_incarnation;

        // CR 400.7: a replacement pause can resume after the source has become
        // a new object. The already-created damage context remains authoritative.
        state.objects.get_mut(&source).unwrap().incarnation += 1;

        let event = ProposedEvent::Damage {
            source_id: source,
            target: TargetRef::Object(target),
            amount: 1,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let mut events = Vec::new();
        apply_damage_after_replacement(&mut state, &ctx, event, false, &mut events);

        assert_eq!(
            state.damage_dealt_this_turn[0].source_incarnation, source_incarnation,
            "damage records must retain the pre-pause source incarnation"
        );
    }

    /// CR 400.7: both sticky damage-history stores (`objects_that_dealt_damage`
    /// and the per-kind `dealt_damage_kinds` latch) belong to the source
    /// incarnation captured with the damage context. A source that became a
    /// new object before the damage was applied keeps the occurrence (event and
    /// record carry the OLD incarnation) but the new object gets neither store,
    /// for combat and noncombat damage alike. The matching-incarnation control
    /// writes both, and a context without a captured incarnation (fallback)
    /// keeps the legacy zone-only behavior.
    #[test]
    fn sticky_damage_history_is_written_only_for_the_captured_source_incarnation() {
        use crate::types::ability::DamageKindFilter;

        // (bump the source's incarnation, use the fallback context, is_combat)
        let cases = [
            (false, false, false),
            (false, false, true),
            (true, false, false),
            (true, false, true),
            (true, true, false),
        ];
        for (bump, fallback, is_combat) in cases {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(1),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            let ctx = if fallback {
                DamageContext::fallback(source, PlayerId(0))
            } else {
                DamageContext::from_source(&state, source).unwrap()
            };
            let old_incarnation = state.objects[&source].incarnation;
            if bump {
                state.objects.get_mut(&source).unwrap().incarnation += 1;
            }
            let event = ProposedEvent::Damage {
                source_id: source,
                target: TargetRef::Player(PlayerId(1)),
                amount: 2,
                is_combat,
                source_name: None,
                source_incarnation: None,
                applied: HashSet::new(),
            };
            let mut events = Vec::new();
            apply_damage_after_replacement(&mut state, &ctx, event, is_combat, &mut events);

            // Reach-guard: the occurrence happened in every case.
            assert_eq!(
                state.players[1].life, 18,
                "case {bump} {fallback} {is_combat}"
            );
            assert_eq!(state.damage_dealt_this_turn.len(), 1);
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, GameEvent::DamageDealt { .. }))
                    .count(),
                1
            );
            if !fallback {
                assert_eq!(
                    state.damage_dealt_this_turn[0].source_incarnation,
                    Some(old_incarnation)
                );
                assert!(events.iter().any(|e| matches!(
                    e,
                    GameEvent::DamageDealt { source_incarnation, .. }
                        if *source_incarnation == Some(old_incarnation)
                )));
            }
            let kind = if is_combat {
                DamageKindFilter::CombatOnly
            } else {
                DamageKindFilter::NoncombatOnly
            };
            let stale = bump && !fallback;
            assert_eq!(
                state.objects_that_dealt_damage.contains(&source),
                !stale,
                "Any store, case bump={bump} fallback={fallback} combat={is_combat}"
            );
            assert_eq!(
                state.objects[&source].dealt_damage_kinds.has(kind),
                !stale,
                "kind latch, case bump={bump} fallback={fallback} combat={is_combat}"
            );
            assert_eq!(
                state.objects[&source].dealt_damage_kinds.is_empty(),
                stale,
                "no other kind is written for a stale incarnation"
            );
        }
    }

    /// CR 202.3d + CR 702.102b: A damage record snapshots its source's mana value
    /// and colors so mana-value/color-gated "damage dealt by a source this turn"
    /// look-back filters (which reconstruct a synthetic source from the record) can
    /// match. For a FUSED split spell source the snapshot must be the COMBINED value
    /// of both halves — Breaking // Entering: front {U}{B} = MV 2 / {U,B}, back
    /// {4}{B}{R} = MV 6 / {B,R} → combined MV 8, colors {U,B,R}. Reverting to the
    /// raw `obj.mana_cost.mana_value_with_x(...)` / `obj.color` reads freezes the
    /// front half (MV 2, no red) and these assertions flip.
    #[test]
    fn damage_record_snapshots_fused_split_source_combined_mana_value_and_colors() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::mana::ManaColor;

        let db = crate::test_support::shared_card_db();
        let mut sc = GameScenario::new();
        let source = sc.add_real_card(P0, "Breaking", Zone::Stack, db);
        sc.state.objects.get_mut(&source).unwrap().fused_split_spell = true;
        let target = sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let mut state = sc.state;

        let ctx = DamageContext::fallback(source, P0);
        let event = ProposedEvent::Damage {
            source_id: source,
            target: TargetRef::Object(target),
            amount: 2,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let mut events = Vec::new();
        apply_damage_after_replacement(&mut state, &ctx, event, false, &mut events);

        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        let record = &state.damage_dealt_this_turn[0];
        assert_eq!(
            record.source_mana_value, 8,
            "a fused split damage source freezes the COMBINED mana value 8, not the front half (2)"
        );
        for color in [ManaColor::Blue, ManaColor::Black, ManaColor::Red] {
            assert!(
                record.source_colors.contains(&color),
                "a fused split damage source freezes the COMBINED colors {{U, B, R}}; got {:?}",
                record.source_colors
            );
        }
    }

    #[test]
    fn damage_record_snapshots_player_target_as_its_own_controller() {
        let mut state = GameState::new_two_player(42);
        let ctx = DamageContext::fallback(ObjectId(100), PlayerId(0));
        let event = ProposedEvent::Damage {
            source_id: ctx.source_id,
            target: TargetRef::Player(PlayerId(1)),
            amount: 2,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: HashSet::new(),
        };
        let mut events = Vec::new();

        apply_damage_after_replacement(&mut state, &ctx, event, false, &mut events);

        assert_eq!(state.damage_dealt_this_turn.len(), 1);
        assert_eq!(
            state.damage_dealt_this_turn[0].target_controller,
            PlayerId(1)
        );
    }

    #[test]
    fn target_damage_source_damages_recipient_targets_only() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Source Creature".to_string(),
            Zone::Battlefield,
        );
        let recipient = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Recipient Creature".to_string(),
            Zone::Battlefield,
        );
        for id in [source, recipient] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(3));
            obj.set_copiable_base_power(Some(3));
        }
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: Some(DamageSource::Target),
                excess: None,
            },
            vec![TargetRef::Object(source), TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&source].damage_marked(Reader::Outside), 0);
        assert_eq!(state.objects[&recipient].damage_marked(Reader::Outside), 3);
    }

    /// #699 (one-sided fight — full Ambuscade-class shape). The boosted creature
    /// is `targets[0]` (power 5), the opponent's creature is `targets[1]`
    /// (power 2). With `damage_source: Some(Target)` + `amount: Power{Target}`
    /// the boosted creature deals damage equal to ITS OWN power (5, read from
    /// targets[0], NOT the recipient's 2) to the recipient. Asserts: recipient
    /// (targets[1]) takes 5, boosted creature (targets[0]) takes 0. Proves the
    /// amount reads the boosted creature (Target == targets[0]) and the recipient
    /// is targets[1] — the exact slot ordering the #699 parser fix relies on.
    /// CR 120.1: the boosted creature is the damage source.
    #[test]
    fn one_sided_fight_amount_reads_boosted_creature_recipient_takes_damage() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(20),
            PlayerId(0),
            "Boosted Creature".to_string(),
            Zone::Battlefield,
        );
        let recipient = create_object(
            &mut state,
            CardId(21),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let s = state.objects.get_mut(&source).unwrap();
            s.card_types.core_types.push(CoreType::Creature);
            s.set_power(Some(5));
            s.set_copiable_base_power(Some(5));
        }
        {
            let r = state.objects.get_mut(&recipient).unwrap();
            r.card_types.core_types.push(CoreType::Creature);
            r.set_power(Some(2));
            r.set_copiable_base_power(Some(2));
        }
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: Some(DamageSource::Target),
                excess: None,
            },
            vec![TargetRef::Object(source), TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Boosted creature deals its power (5), not the recipient's (2);
        // recipient (targets[1]) receives it, boosted (targets[0]) is unscathed.
        assert_eq!(state.objects[&source].damage_marked(Reader::Outside), 0);
        assert_eq!(state.objects[&recipient].damage_marked(Reader::Outside), 5);
    }

    /// #699 (one-sided fight — `Power{Anaphoric}` amount). Same shape as the
    /// `Power{Target}` test above, but the amount is `Power{Anaphoric}` with
    /// `effect_context_object = None` (the real Ambuscade-class AST after the
    /// Option-b fix: the parser leaves "its power" as Anaphoric). With no
    /// effect-context / event-source / cost referent to seed it, the anaphor
    /// MUST resolve through the runtime one-sided-fight fallback to `targets[0]`
    /// (the boosted creature, power 5) — NOT to 0. Asserts the boosted creature
    /// (targets[0]) takes 0 and the opponent (targets[1]) takes 5. This is the
    /// assertion that flips (5 → 0 on the recipient) if the new
    /// `resolve_object_pt` Anaphoric fallback is reverted.
    /// CR 608.2c + CR 120.1: the boosted creature is the anaphoric "It" and the
    /// damage source.
    #[test]
    fn one_sided_fight_anaphoric_amount_reads_boosted_creature() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(30),
            PlayerId(0),
            "Boosted Creature".to_string(),
            Zone::Battlefield,
        );
        let recipient = create_object(
            &mut state,
            CardId(31),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let s = state.objects.get_mut(&source).unwrap();
            s.card_types.core_types.push(CoreType::Creature);
            s.set_power(Some(5));
            s.set_copiable_base_power(Some(5));
        }
        {
            let r = state.objects.get_mut(&recipient).unwrap();
            r.card_types.core_types.push(CoreType::Creature);
            r.set_power(Some(2));
            r.set_copiable_base_power(Some(2));
        }
        // ResolvedAbility::new leaves effect_context_object = None and
        // cost_paid_object = None, so only the new targets[0] fallback can seed
        // the anaphoric power.
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Anaphoric,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target: TargetFilter::Typed(TypedFilter::creature()),
                damage_source: Some(DamageSource::Target),
                excess: None,
            },
            vec![TargetRef::Object(source), TargetRef::Object(recipient)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&source].damage_marked(Reader::Outside), 0);
        assert_eq!(state.objects[&recipient].damage_marked(Reader::Outside), 5);
    }

    #[test]
    fn deal_damage_to_player() {
        let mut state = GameState::new_two_player(42);
        let ability = make_ability(5, vec![TargetRef::Player(PlayerId(1))]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 15);
    }

    #[test]
    fn deal_damage_emits_events() {
        let mut state = GameState::new_two_player(42);
        let ability = make_ability(2, vec![TargetRef::Player(PlayerId(0))]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { amount: 2, .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    /// CR 702.16j + CR 615.1: A player with protection from everything has
    /// all damage to them prevented. The player's life total is unchanged and
    /// a `DamagePrevented` event is emitted.
    #[test]
    fn deal_damage_to_player_with_protection_from_everything_prevented() {
        use crate::types::ability::{ContinuousModification, Duration};
        use crate::types::keywords::{Keyword, ProtectionTarget};

        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(10),
            PlayerId(1),
            "Teferi's Protection source".to_string(),
            Zone::Battlefield,
        );
        state.add_transient_continuous_effect(
            source,
            PlayerId(1),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificPlayer { id: PlayerId(1) },
            vec![ContinuousModification::AddKeyword {
                keyword: Keyword::Protection(ProtectionTarget::Everything),
            }],
            None,
        );

        let life_before = state.players[1].life;
        let ability = make_ability(5, vec![TargetRef::Player(PlayerId(1))]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[1].life, life_before,
            "protected player's life must be unchanged"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 5, .. })),
            "expected DamagePrevented event, got {:?}",
            events
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::DamageDealt { .. })),
            "must not emit DamageDealt for prevented damage"
        );
    }

    /// CR 616.1 (Matt R11-F1): overlapping protections (two-plus applicable
    /// qualities) route through the replacement-candidate/choice authority in
    /// combat exactly as out of it — the gate PROPOSES. A single applicable
    /// quality still claims directly everywhere: no choice exists.
    ///
    /// REVERT PROBE: restore either `is_combat ||` exemption — the
    /// `Proposed` assertions below fail (the overlap claims silently).
    #[test]
    fn combat_protection_overlap_proposes_single_quality_claims() {
        use crate::types::ability::ControllerRef;
        use crate::types::ability::{ChosenAttribute, StaticDefinition, TypedFilter};
        use crate::types::card_type::CoreType;
        use crate::types::keywords::{Keyword, ProtectionTarget};
        use crate::types::mana::ManaColor;
        use crate::types::statics::StaticMode;

        fn pairing(source_colors: Vec<ManaColor>) -> (GameState, DamageContext, ObjectId) {
            let mut state = GameState::new_two_player(42);
            let source = create_object(
                &mut state,
                CardId(10),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&source).unwrap();
            obj.color = source_colors;
            obj.card_types.core_types.push(CoreType::Creature);
            let ctx = DamageContext::fallback(source, PlayerId(0));
            (state, ctx, source)
        }

        // Object scope, two qualities: propose in combat.
        let (mut state, ctx, _) = pairing(vec![ManaColor::Red, ManaColor::Green]);
        let warded = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Warded".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&warded).unwrap().keywords.extend([
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)),
            Keyword::Protection(ProtectionTarget::Color(ManaColor::Green)),
        ]);
        assert!(
            matches!(
                pre_replacement_damage_gate(&state, &ctx, &TargetRef::Object(warded), 3, true,),
                DamageGateOutcome::Proposed(_)
            ),
            "a two-quality combat overlap must propose into the pipeline"
        );

        // Object scope, one quality: propose in combat (Matt R14-MED). The
        // pipeline publishes the lone quality as a virtual candidate and
        // auto-applies it when nothing competes; the gate never claims it
        // directly, so a competing amount-changer still gets its CR 616.1
        // order.
        let (mut state, ctx, _) = pairing(vec![ManaColor::Red]);
        let guarded = create_object(
            &mut state,
            CardId(12),
            PlayerId(1),
            "Guarded".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&guarded)
            .unwrap()
            .keywords
            .push(Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)));
        assert!(
            matches!(
                pre_replacement_damage_gate(&state, &ctx, &TargetRef::Object(guarded), 3, true,),
                DamageGateOutcome::Proposed(_)
            ),
            "a single quality proposes into the pipeline in combat"
        );

        // Player scope, two qualities: propose in combat. Grants are
        // `PlayerProtection` statics (color qualities are inert at the player
        // level; only the `Everything` transient arm reads that table).
        let (mut state, ctx, _) = pairing(vec![ManaColor::Red]);
        let grantor = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Shelter".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::CardType(CoreType::Creature));
        for quality in [
            ProtectionTarget::FromPlayer(ControllerRef::Opponent),
            ProtectionTarget::ChosenCardType,
        ] {
            state
                .objects
                .get_mut(&grantor)
                .unwrap()
                .static_definitions
                .push(
                    StaticDefinition::new(StaticMode::PlayerProtection(quality)).affected(
                        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::You)),
                    ),
                );
        }
        assert!(
            matches!(
                pre_replacement_damage_gate(&state, &ctx, &TargetRef::Player(PlayerId(1)), 3, true,),
                DamageGateOutcome::Proposed(_)
            ),
            "a two-quality player-scope combat overlap must propose into the pipeline"
        );

        // Player scope, one quality: propose in combat (Matt R14-MED). The
        // pipeline publishes the lone quality as a virtual candidate and
        // auto-applies it when nothing competes; the gate never claims it
        // directly, so a competing amount-changer still gets its CR 616.1
        // order.
        let (mut state, ctx, _) = pairing(vec![ManaColor::Red]);
        let grantor = create_object(
            &mut state,
            CardId(11),
            PlayerId(1),
            "Shelter".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grantor)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(
                    ControllerRef::Opponent,
                )))
                .affected(TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::You),
                )),
            );
        assert!(
            matches!(
                pre_replacement_damage_gate(&state, &ctx, &TargetRef::Player(PlayerId(1)), 3, true,),
                DamageGateOutcome::Proposed(_)
            ),
            "a single player-scope quality proposes into the pipeline in combat"
        );
    }

    /// CR 615.5: Phyrexian Hydra — "If damage would be dealt to ~, prevent
    /// that damage. Put a -1/-1 counter on ~ for each 1 damage prevented this
    /// way." The prevention applier emits `DamagePrevented`, stamps
    /// `last_effect_count`, and the post-replacement follow-up resolves
    /// `EventContextAmount` against the prevented amount, putting one -1/-1
    /// counter on the Hydra per prevented point of damage.
    #[test]
    fn phyrexian_hydra_prevention_puts_minus_counters_for_prevented_amount() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, DamageTargetFilter, PreventionAmount, QuantityExpr,
            QuantityRef, ReplacementDefinition,
        };
        use crate::types::counter::CounterType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let hydra = create_object(
            &mut state,
            CardId(42),
            PlayerId(1),
            "Phyrexian Hydra".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&hydra).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(7));
            obj.set_toughness(Some(7));
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::DamageDone)
                    .prevention_shield(PreventionAmount::All)
                    .damage_target_filter(DamageTargetFilter::CreatureOnly)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::PutCounter {
                            counter_type: CounterType::Minus1Minus1,
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::EventContextAmount,
                            },
                            target: TargetFilter::SelfRef,
                        },
                    ))
                    .description("Phyrexian Hydra prevention shield".to_string()),
            );
        }

        let ability = make_ability(3, vec![TargetRef::Object(hydra)]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let hydra_obj = state.objects.get(&hydra).unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 3, .. })),
            "expected DamagePrevented event with amount 3, got {:?}",
            events
        );
        assert_eq!(
            hydra_obj.damage_marked(Reader::Outside),
            0,
            "prevention must absorb the damage (no marked damage)"
        );
        assert_eq!(
            hydra_obj
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0),
            3,
            "expected 3 -1/-1 counters (one per damage prevented), events: {:?}",
            events
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::DamageDealt { .. })),
            "must not emit DamageDealt for fully prevented damage"
        );
    }

    /// CR 615.1a + CR 615.5 + CR 122.1 + CR 608.2h: Protean Hydra class — "If
    /// damage would be dealt to ~, prevent that damage and remove that many
    /// +1/+1 counters from it." The prevention shield absorbs the damage and
    /// the rider removes one +1/+1 counter per damage prevented, resolving
    /// `EventContextAmount` on `Effect::RemoveCounter.count` exactly as the
    /// Phyrexian Hydra cohort does on `Effect::PutCounter.count`.
    #[test]
    fn protean_hydra_prevention_removes_that_many_plus_counters() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, PreventionAmount, QuantityExpr, QuantityRef,
            ReplacementDefinition,
        };
        use crate::types::counter::CounterType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let hydra = create_object(
            &mut state,
            CardId(42),
            PlayerId(1),
            "Protean Hydra".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&hydra).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(5));
            obj.set_toughness(Some(5));
            // Enters with five +1/+1 counters.
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Plus1Plus1, 5);
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::DamageDone)
                    .prevention_shield(PreventionAmount::All)
                    .valid_card(TargetFilter::SelfRef)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::RemoveCounter {
                            counter_type: Some(CounterType::Plus1Plus1),
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::EventContextAmount,
                            },
                            target: TargetFilter::SelfRef,
                            scope: crate::types::ability::CounterRemovalScope::Single,
                        },
                    ))
                    .description("Protean Hydra prevention shield".to_string()),
            );
        }

        let ability = make_ability(3, vec![TargetRef::Object(hydra)]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let hydra_obj = state.objects.get(&hydra).unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 3, .. })),
            "expected DamagePrevented event with amount 3, got {events:?}"
        );
        assert_eq!(
            hydra_obj.damage_marked(Reader::Outside),
            0,
            "prevention must absorb the damage (no marked damage)"
        );
        assert_eq!(
            hydra_obj
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            2,
            "5 starting counters minus 3 prevented damage = 2 remaining, events: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, GameEvent::DamageDealt { .. })),
            "must not emit DamageDealt for fully prevented damage"
        );
    }

    /// CR 614.1a: Crumbling Sanctuary's substitution resolves "that player" from
    /// the replaced damage event's target and "that many" from the amount that
    /// would have been dealt. Nothing is prevented.
    #[test]
    fn damage_to_player_prevention_exiles_from_that_players_library() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, DamageTargetFilter, DamageTargetPlayerScope,
            QuantityExpr, QuantityRef, ReplacementDefinition,
        };
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let sanctuary = create_object(
            &mut state,
            CardId(42),
            PlayerId(0),
            "Crumbling Sanctuary".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&sanctuary)
            .unwrap()
            .replacement_definitions
            .push(
                ReplacementDefinition::new(ReplacementEvent::DamageDone)
                    .damage_target_filter(DamageTargetFilter::Player {
                        player: DamageTargetPlayerScope::Any,
                    })
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::ExileTop {
                            player: TargetFilter::PostReplacementDamageTarget,
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::EventContextAmount,
                            },
                            position: crate::types::ability::LibraryPosition::Top,
                            face_down: false,
                            actor: crate::types::ability::LibraryInstructionActor::LibraryPlayer,
                        },
                    ))
                    .description("Crumbling Sanctuary substitution".to_string()),
            );

        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "First card".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Second card".to_string(),
            Zone::Library,
        );
        let third = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Third card".to_string(),
            Zone::Library,
        );

        let life_before = state.players[1].life;
        let ability = make_ability(2, vec![TargetRef::Player(PlayerId(1))]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, life_before);
        assert_eq!(
            state.objects.get(&first).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(state.objects[&first].exiled_by, Some(PlayerId(1)));
        assert_eq!(
            state.objects.get(&second).map(|obj| obj.zone),
            Some(Zone::Exile)
        );
        assert_eq!(
            state.objects.get(&third).map(|obj| obj.zone),
            Some(Zone::Library)
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::DamagePrevented { .. })));
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
    }

    /// CR 615.5: A 0-damage event should not fire the post-replacement
    /// follow-up — there is nothing to prevent and nothing to count.
    #[test]
    fn phyrexian_hydra_zero_damage_adds_zero_counters() {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, DamageTargetFilter, PreventionAmount, QuantityExpr,
            QuantityRef, ReplacementDefinition,
        };
        use crate::types::counter::CounterType;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let hydra = create_object(
            &mut state,
            CardId(42),
            PlayerId(1),
            "Phyrexian Hydra".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&hydra).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(7));
            obj.set_toughness(Some(7));
            obj.replacement_definitions.push(
                ReplacementDefinition::new(ReplacementEvent::DamageDone)
                    .prevention_shield(PreventionAmount::All)
                    .damage_target_filter(DamageTargetFilter::CreatureOnly)
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::PutCounter {
                            counter_type: CounterType::Minus1Minus1,
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::EventContextAmount,
                            },
                            target: TargetFilter::SelfRef,
                        },
                    ))
                    .description("Phyrexian Hydra prevention shield".to_string()),
            );
        }

        let ability = make_ability(0, vec![TargetRef::Object(hydra)]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let hydra_obj = state.objects.get(&hydra).unwrap();
        assert_eq!(
            hydra_obj
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0),
            0,
            "0 damage prevented → 0 counters added"
        );
    }

    #[test]
    fn damage_all_creatures() {
        let mut state = GameState::new_two_player(42);
        let bear1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let bear2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opp Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&bear1].damage_marked(Reader::Outside), 2);
        assert_eq!(state.objects[&bear2].damage_marked(Reader::Outside), 2);
    }

    /// #4960 follow-up (maintainer review on PR #5834, second pass): pins the
    /// FINAL, corrected behavior after an intermediate version of this fix
    /// was reverted for contradicting `FilterContext`'s own documented
    /// invariant (`filter.rs`): `source_controller` is what `ControllerRef::
    /// You` ("creatures you control") resolves against, and that pronoun
    /// refers to the ABILITY's controller (who cast the spell) — not to
    /// whoever happens to control the resolved damage source. Only
    /// `filter_ctx.source_id` (the object identity, for `FilterProp::Another`
    /// exclusion and similar) is overridden to the resolved damage source;
    /// `source_controller` is deliberately left untouched.
    ///
    /// Two otherwise-identical creature recipients: one controlled by P0 (the
    /// ability's controller — must match "you control"), one controlled by
    /// P1 (the resolved damage source's controller, simulating a stolen
    /// creature dealing the damage — must NOT match "you control", since
    /// "you" is the caster, not the source).
    #[test]
    fn damage_all_controller_matches_recipient_reads_ability_controller() {
        let mut state = GameState::new_two_player(42);
        // Damage source: controlled by P1, even though the ability itself
        // (below) has controller P0 — simulating a control change that
        // happened between the source being targeted and this ability
        // resolving.
        let source = create_object(
            &mut state,
            CardId(30),
            PlayerId(1),
            "Stolen Creature".to_string(),
            Zone::Battlefield,
        );
        let recipient_p0 = create_object(
            &mut state,
            CardId(31),
            PlayerId(0),
            "P0's Creature".to_string(),
            Zone::Battlefield,
        );
        let recipient_p1 = create_object(
            &mut state,
            CardId(32),
            PlayerId(1),
            "P1's Other Creature".to_string(),
            Zone::Battlefield,
        );
        for id in [source, recipient_p0, recipient_p1] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(4));
            obj.set_copiable_base_power(Some(4));
        }

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 3 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![
                        FilterProp::Another,
                        FilterProp::ControllerMatches {
                            player: Box::new(crate::types::ability::PlayerFilter::Controller),
                        },
                    ],
                }),
                player_filter: None,
                damage_source: Some(DamageSource::Target),
            },
            vec![TargetRef::Object(source)],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&recipient_p0].damage_marked(Reader::Outside),
            3,
            "\"you control\" resolves against the ABILITY's controller (P0), \
             per FilterContext's documented source_controller invariant"
        );
        assert_eq!(
            state.objects[&recipient_p1].damage_marked(Reader::Outside),
            0,
            "the resolved damage source's controller (P1) must NOT be used \
             for \"you control\" — only source_id (object identity) is \
             overridden to the resolved damage source, not source_controller"
        );
    }

    #[test]
    fn damage_all_resolves_recipient_relative_amount_per_creature() {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Baki's Curse".to_string(),
            Zone::Battlefield,
        );
        let bear1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear 1".to_string(),
            Zone::Battlefield,
        );
        let bear2 = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Bear 2".to_string(),
            Zone::Battlefield,
        );
        let bear3 = create_object(
            &mut state,
            CardId(4),
            PlayerId(1),
            "Bear 3".to_string(),
            Zone::Battlefield,
        );
        for id in [bear1, bear2, bear3] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        for (card_id, host) in [(5, bear1), (6, bear1), (7, bear2)] {
            let aura = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Aura {card_id}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(host.into());
        }

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Subtype("Aura".to_string())],
                                controller: None,
                                properties: vec![FilterProp::AttachedTo {
                                    to: crate::types::ability::AttachmentReferent::Recipient,
                                }],
                            }),
                        },
                    }),
                },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&bear1].damage_marked(Reader::Outside), 4);
        assert_eq!(state.objects[&bear2].damage_marked(Reader::Outside), 2);
        assert_eq!(state.objects[&bear3].damage_marked(Reader::Outside), 0);
    }

    #[test]
    fn damage_to_planeswalker_removes_loyalty() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Jace".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pw_id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            // CR 306.5b: loyalty field and counter map mirror each other.
            obj.set_loyalty(Some(5));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 5);
        }
        let ability = make_ability(3, vec![TargetRef::Object(pw_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Damage removes loyalty, not damage_marked
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(2)); // 5 - 3
        assert_eq!(state.objects[&pw_id].damage_marked(Reader::Outside), 0);
    }

    #[test]
    fn lethal_damage_to_planeswalker_sets_loyalty_zero() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Liliana".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pw_id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            // CR 306.5b: loyalty field and counter map mirror each other.
            obj.set_loyalty(Some(2));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 2);
        }
        let ability = make_ability(5, vec![TargetRef::Object(pw_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Damage exceeds loyalty: clamped to 0 via saturating_sub
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(0));
    }

    /// CR 120.3h + CR 310.6: Damage to a battle removes defense counters equal
    /// to the damage (not damage marked, not loyalty).
    #[test]
    fn damage_to_battle_removes_defense_counters() {
        let mut state = GameState::new_two_player(42);
        let battle_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Test Siege".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battle_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.card_types.subtypes.push("Siege".to_string());
            obj.set_defense(Some(5));
            obj.base_defense = Some(5);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 5);
        }
        let ability = make_ability(3, vec![TargetRef::Object(battle_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = &state.objects[&battle_id];
        assert_eq!(obj.defense(Reader::Outside), Some(2), "5 - 3 = 2");
        assert_eq!(
            obj.counters(Reader::Outside)
                .get(&CounterType::Defense)
                .copied(),
            Some(2)
        );
        assert_eq!(
            obj.damage_marked(Reader::Outside),
            0,
            "battles don't mark damage"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved {
                    counter_type: CounterType::Defense,
                    count: 3,
                    ..
                }
            )),
            "CounterRemoved event for 3 defense counters should be emitted"
        );
    }

    /// CR 120.3h: When damage exceeds the battle's defense, it saturates at 0 —
    /// the Siege is not "destroyed" by the damage itself. The zero-defense SBA
    /// (CR 704.5v, tested separately) is what moves it to the graveyard.
    #[test]
    fn lethal_damage_to_battle_clamps_defense_to_zero() {
        let mut state = GameState::new_two_player(42);
        let battle_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Fragile Siege".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battle_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.set_defense(Some(2));
            obj.base_defense = Some(2);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 2);
        }
        let ability = make_ability(5, vec![TargetRef::Object(battle_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&battle_id].defense(Reader::Outside), Some(0));
        assert!(
            !state.objects[&battle_id]
                .counters(Reader::Outside)
                .contains_key(&CounterType::Defense),
            "zero-count defense entry should be pruned after damage removes the last counter"
        );
    }

    /// CR 702.15e + CR 120.3f: a source with lifelink that deals damage as two
    /// incarnations in one split batch owes one gain per incarnation, and each
    /// gain names that source. No printed card reaches two incarnations of one
    /// source inside one batch through the integration harness, so the batch is
    /// driven directly. `DamageResultSource` equality is transparent, so each
    /// source is read by `.0`.
    #[test]
    fn a_split_batch_names_the_source_on_each_of_its_lifelink_gains() {
        let state = GameState::new_two_player(42);
        let source = ObjectId(200);
        let portion = |incarnation: u64, target: PlayerId, amount: u32| {
            let mut ctx = DamageContext::fallback(source, PlayerId(0));
            ctx.has_lifelink = true;
            ctx.source_incarnation = Some(incarnation);
            (
                ctx,
                ProposedEvent::Damage {
                    source_id: source,
                    target: TargetRef::Player(target),
                    amount,
                    is_combat: false,
                    source_name: None,
                    source_incarnation: Some(incarnation),
                    applied: HashSet::new(),
                },
            )
        };
        let mut replaced = vec![portion(1, PlayerId(1), 2), portion(2, PlayerId(0), 3)];

        let results = commit_split_damage(&state, &mut replaced, None);

        assert_eq!(replaced.len(), 2, "reach guard: both portions survive");
        let gains: Vec<(u32, Option<ObjectId>)> = results
            .remaining
            .iter()
            .map(|gain| (gain.amount, gain.damage_source.0))
            .collect();
        assert_eq!(gains, vec![(2, Some(source)), (3, Some(source))]);
    }

    /// Every life gain in `events` as (player, amount, the source it names).
    /// `DamageResultSource` equality is transparent, so the source is read by `.0`.
    fn named_life_gains(events: &[GameEvent]) -> Vec<(PlayerId, i32, Option<ObjectId>)> {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id,
                    amount,
                    damage_source,
                    ..
                } if *amount > 0 => Some((*player_id, *amount, damage_source.0)),
                _ => None,
            })
            .collect()
    }

    fn make_source_with_keyword(
        state: &mut GameState,
        keyword: crate::types::keywords::Keyword,
    ) -> ObjectId {
        let source_id = create_object(
            state,
            CardId(50),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&source_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.keywords.push(keyword);
        source_id
    }

    fn make_ability_with_source(
        num_dmg: u32,
        targets: Vec<TargetRef>,
        source_id: ObjectId,
    ) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed {
                    value: num_dmg as i32,
                },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            targets,
            source_id,
            PlayerId(0),
        )
    }

    #[test]
    fn lifelink_spell_damage_to_player() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Lifelink);
        let ability = make_ability_with_source(3, vec![TargetRef::Player(PlayerId(1))], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 702.15b: Source controller gains life equal to damage dealt.
        assert_eq!(state.players[1].life, 17); // 20 - 3
        assert_eq!(state.players[0].life, 23); // 20 + 3
                                               // CR 120.3f: the gain names the source whose damage caused it.
        assert_eq!(
            named_life_gains(&events),
            vec![(PlayerId(0), 3, Some(source_id))]
        );
    }

    #[test]
    fn triggering_source_damage_uses_event_source_context() {
        let mut state = GameState::new_two_player(42);
        let ability_source = create_object(
            &mut state,
            CardId(51),
            PlayerId(0),
            "Ability Source".to_string(),
            Zone::Battlefield,
        );
        let triggering_source =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Lifelink);
        state.current_trigger_event = Some(GameEvent::ZoneChanged {
            object_id: triggering_source,
            from: Some(Zone::Hand),
            to: Zone::Battlefield,
            record: Box::new(ZoneChangeRecord::test_minimal(
                triggering_source,
                Some(Zone::Hand),
                Zone::Battlefield,
            )),
        });
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: Some(DamageSource::TriggeringSource),
                excess: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ability_source,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 18);
        assert_eq!(
            state.players[0].life, 22,
            "lifelink must come from the triggering source, not the ability source"
        );
        // CR 120.3f: the gain names the source that dealt the damage, not the
        // object whose ability resolved.
        assert_eq!(
            named_life_gains(&events),
            vec![(PlayerId(0), 2, Some(triggering_source))]
        );
    }

    /// Issue #1670 (zero-target follow-up) — Star Athlete: "Whenever this
    /// creature attacks, choose up to one target nonland permanent. Its
    /// controller may sacrifice it. If they don't, this creature deals 5 damage
    /// to that player." When zero targets are chosen ("up to one target"), the
    /// "that player" anaphor has no referent, so the damage must do nothing
    /// (CR 608.2c). It must NOT fall back through event-context to the attacking
    /// creature's own controller (the pre-fix behavior this guards against).
    #[test]
    fn parent_target_controller_damage_no_ops_when_no_target_chosen() {
        let mut state = GameState::new_two_player(42);
        let star_athlete = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Star Athlete".to_string(),
            Zone::Battlefield,
        );
        // The attacks trigger is live: its source is Star Athlete, controlled by
        // PlayerId(0). Resolving ParentTargetController through event-context
        // would therefore (wrongly) pick PlayerId(0) as "that player".
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![star_athlete],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        });
        // Zero targets chosen for "up to one target nonland permanent".
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::ParentTargetController,
                damage_source: None,
                excess: None,
            },
            vec![],
            star_athlete,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[0].life, 20,
            "no chosen target → no referent for 'that player'; the attacker's \
             controller must not take the damage"
        );
        assert_eq!(
            state.players[1].life, 20,
            "no chosen target → the damage does nothing for any player"
        );
    }

    /// Issue #1670 — companion positive case: when a nonland permanent IS chosen,
    /// "that player" binds to that permanent's controller (CR 109.4) and the 5
    /// damage is dealt to that player, not to the attacker's controller. Proves
    /// the no-op fix above leaves the normal (target-chosen) path intact.
    #[test]
    fn parent_target_controller_damage_hits_chosen_permanents_controller() {
        let mut state = GameState::new_two_player(42);
        let star_athlete = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Star Athlete".to_string(),
            Zone::Battlefield,
        );
        // The chosen "target nonland permanent" is controlled by PlayerId(1).
        let chosen = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Chosen Permanent".to_string(),
            Zone::Battlefield,
        );
        state.current_trigger_event = Some(GameEvent::AttackersDeclared {
            attacker_ids: vec![star_athlete],
            defending_player: PlayerId(1),
            attacks: vec![],
            declaration_records: Vec::new(),
        });
        let ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 5 },
                target: TargetFilter::ParentTargetController,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(chosen)],
            star_athlete,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.players[1].life, 15,
            "'that player' is the chosen permanent's controller (PlayerId(1)), who takes 5"
        );
        assert_eq!(
            state.players[0].life, 20,
            "the attacker's controller must not take the damage"
        );
    }

    #[test]
    fn lifelink_spell_damage_to_creature() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Lifelink);
        let target_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let ability = make_ability_with_source(3, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 3);
        // CR 702.15b: Lifelink triggers on creature damage too.
        assert_eq!(state.players[0].life, 23); // 20 + 3
        assert_eq!(
            named_life_gains(&events),
            vec![(PlayerId(0), 3, Some(source_id))]
        );
    }

    /// Issue #2013: Judith grants deathtouch/lifelink to the cast instant/sorcery via a
    /// `SpecificObject` transient effect; damage must read effective keywords, not printed.
    #[test]
    fn transient_spell_keyword_grants_apply_to_damage() {
        let mut state = GameState::new_two_player(42);
        let spell_id = create_object(
            &mut state,
            CardId(60),
            PlayerId(0),
            "Shock".to_string(),
            Zone::Stack,
        );
        {
            let obj = state.objects.get_mut(&spell_id).unwrap();
            obj.card_types.core_types.push(CoreType::Instant);
        }
        state.add_transient_continuous_effect(
            spell_id,
            PlayerId(0),
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: spell_id },
            vec![ContinuousModification::AddKeyword {
                keyword: crate::types::keywords::Keyword::Lifelink,
            }],
            None,
        );
        let ability = make_ability_with_source(2, vec![TargetRef::Player(PlayerId(1))], spell_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.players[1].life, 18);
        assert_eq!(
            state.players[0].life, 22,
            "lifelink from a transient spell grant must apply when the spell deals damage"
        );
        // CR 120.3f: a lifelink spell is itself the damage's source, so the gain names it.
        assert_eq!(
            named_life_gains(&events),
            vec![(PlayerId(0), 2, Some(spell_id))]
        );
    }

    #[test]
    fn deathtouch_spell_damage_tracked() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Deathtouch);
        let target_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let ability = make_ability_with_source(1, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 1);
        // CR 702.2b: Deathtouch damage tracked for SBA.
        assert!(state.objects[&target_id].dealt_deathtouch_damage);
    }

    #[test]
    fn resolve_all_planeswalker_loyalty() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Jace".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pw_id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            // CR 306.5b: loyalty field and counter map mirror each other.
            obj.set_loyalty(Some(4));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 4);
        }

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Planeswalker],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // CR 120.3c: Damage to planeswalker removes loyalty, not damage_marked.
        assert_eq!(state.objects[&pw_id].loyalty(Reader::Outside), Some(2));
        assert_eq!(state.objects[&pw_id].damage_marked(Reader::Outside), 0);
    }

    /// Issue #3293: Joyful Stormsculptor — opponent+battle compound damage must
    /// not hit opponent-controlled creatures.
    #[test]
    fn resolve_all_opponent_and_battle_they_protect_skips_creatures() {
        let mut state = GameState::new_two_player(42);
        let creature_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&creature_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_toughness(Some(3));
            obj.set_copiable_base_toughness(Some(3));
        }
        let battle_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Protected Siege".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battle_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.set_defense(Some(3));
            obj.base_defense = Some(3);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 3);
            obj.chosen_attributes
                .push(ChosenAttribute::Player(PlayerId(1)));
        }

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Battle).properties(vec![
                    FilterProp::ProtectorMatches {
                        controller: ControllerRef::Opponent,
                    },
                ])),
                player_filter: Some(PlayerFilter::Opponent),
                damage_source: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        let p1_life_before = state.players[1].life;

        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&creature_id].damage_marked(Reader::Outside),
            0,
            "opponent creatures must not be damaged"
        );
        assert_eq!(state.objects[&battle_id].defense(Reader::Outside), Some(2));
        assert_eq!(state.players[1].life, p1_life_before - 1);
    }

    #[test]
    fn resolve_all_deathtouch_tracked() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Deathtouch);
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let target_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve_all(&mut state, &ability, &mut events).unwrap();

        // CR 702.2b: Deathtouch tracked even through area damage.
        assert!(state.objects[&target_id].dealt_deathtouch_damage);
    }

    #[test]
    fn excess_damage_to_creature() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_toughness(Some(2));
        }
        let ability = make_ability(5, vec![TargetRef::Object(obj_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 120.10: 5 damage to 2-toughness creature = 3 excess
        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 3);
        } else {
            panic!("expected DamageDealt event");
        }
    }

    #[test]
    fn excess_damage_with_deathtouch() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Deathtouch);
        let target_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Dragon".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&target_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_toughness(Some(5));
        }
        let ability = make_ability_with_source(3, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 702.2c: Deathtouch makes 1 damage lethal, so 3 - 1 = 2 excess
        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 2);
        } else {
            panic!("expected DamageDealt event");
        }
    }

    /// CR 120.4a + CR 608.2c + CR 702: A source-keyword-gated excess rider
    /// redirects only when the resolved damage source target has the keyword.
    #[test]
    fn source_keyword_gated_excess_redirect_requires_source_keyword() {
        fn run(source_has_trample: bool) -> (GameState, Vec<GameEvent>, ObjectId) {
            let mut state = GameState::new_two_player(42);
            let source_id = create_object(
                &mut state,
                CardId(10),
                PlayerId(0),
                "Source Creature".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&source_id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                if source_has_trample {
                    obj.keywords.push(crate::types::keywords::Keyword::Trample);
                }
            }
            let target_id = create_object(
                &mut state,
                CardId(20),
                PlayerId(1),
                "Target Creature".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&target_id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.set_toughness(Some(2));
            }
            let ability = ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 5 },
                    target: TargetFilter::Any,
                    damage_source: Some(DamageSource::Target),
                    excess: Some(ExcessRecipient::TargetController {
                        source_keyword: Some(crate::types::keywords::KeywordKind::Trample),
                    }),
                },
                vec![TargetRef::Object(source_id), TargetRef::Object(target_id)],
                ObjectId(100),
                PlayerId(0),
            );
            let mut events = Vec::new();

            resolve(&mut state, &ability, &mut events).unwrap();
            (state, events, target_id)
        }

        let (trample_state, trample_events, trample_target) = run(true);
        assert_eq!(
            trample_state.objects[&trample_target].damage_marked(Reader::Outside),
            2
        );
        assert_eq!(trample_state.players[1].life, 17);
        assert_eq!(
            trample_events
                .iter()
                .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
                .count(),
            2,
            "lethal creature leg plus redirected controller leg"
        );

        let (no_trample_state, no_trample_events, no_trample_target) = run(false);
        assert_eq!(
            no_trample_state.objects[&no_trample_target].damage_marked(Reader::Outside),
            5
        );
        assert_eq!(no_trample_state.players[1].life, 20);
        assert_eq!(
            no_trample_events
                .iter()
                .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
                .count(),
            1,
            "without trample the excess stays on the creature event"
        );
    }

    /// CR 120.10 + CR 120.6: the Torch the Witness / Orbital Plunge class —
    /// "deals N damage to target creature. If excess damage was dealt this way,
    /// <follow-up>". Drives the full chain through `resolve_ability_chain` so the
    /// `last_effect_excess_amount` stamping and the
    /// `PreviousEffectAmount { channel: Excess }` eval are both exercised.
    ///
    /// This is the Excess-vs-Total *discriminating* test the channel exists for:
    /// the overkill leg fixes total != excess (6 vs 2) so a Total-summing resolver
    /// would put the WRONG number (6) in the excess query; the exact-lethal leg
    /// (excess 0, total 4) is where the channels DIVERGE on the GT-0 gate — Excess
    /// declines the follow-up, but a Total fallback (the reverted bug) would
    /// wrongly fire it (4 > 0). Reverting the channel to `Total` flips the
    /// exact-lethal assertion.
    #[test]
    fn deal_damage_excess_channel_sums_excess_not_total_and_gates_followup() {
        use crate::types::ability::{ManaContribution, ManaProduction};
        use crate::types::mana::{ManaColor, ManaType};

        // Returns (resolution-end state, red mana produced by the gated follow-up).
        fn run(amount: u32, toughness: i32) -> (GameState, usize) {
            let mut state = GameState::new_two_player(42);
            let target_id = create_object(
                &mut state,
                CardId(2),
                PlayerId(1),
                "Ogre".to_string(),
                Zone::Battlefield,
            );
            {
                let obj = state.objects.get_mut(&target_id).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                obj.set_toughness(Some(toughness));
            }
            let mut ability = make_ability(amount, vec![TargetRef::Object(target_id)]);
            let mut followup = ResolvedAbility::new(
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![ManaColor::Red],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            );
            followup.condition = Some(AbilityCondition::PreviousEffectAmount {
                comparator: Comparator::GT,
                rhs: QuantityExpr::Fixed { value: 0 },
                channel: DamageChannel::Excess,
            });
            ability.sub_ability = Some(Box::new(followup));

            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
                .unwrap();
            let red = state.players[0].mana_pool.count_color(ManaType::Red);
            (state, red)
        }

        // Overkill: 6 damage to a 4-toughness creature → total 6, excess 2.
        let (overkill, overkill_red) = run(6, 4);
        assert_eq!(
            overkill.last_effect_excess_amount,
            Some(2),
            "Excess channel must sum per-event excess (6-4=2), NOT the marked total"
        );
        assert_eq!(
            overkill.last_effect_amount,
            Some(6),
            "Total channel sums marked damage (6)"
        );
        assert_ne!(
            overkill.last_effect_excess_amount, overkill.last_effect_amount,
            "fixture is discriminating: a Total-summing resolver yields 6, not the excess 2"
        );
        assert_eq!(
            overkill_red, 1,
            "excess>0 → the excess-gated follow-up fires"
        );

        // Exact lethal: 4 damage to a 4-toughness creature → total 4, excess 0.
        let (lethal, lethal_red) = run(4, 4);
        assert_eq!(
            lethal.last_effect_excess_amount, None,
            "zero excess → the excess channel is empty"
        );
        assert_eq!(
            lethal.last_effect_amount,
            Some(4),
            "total channel still carries the marked 4"
        );
        assert_eq!(
            lethal_red, 0,
            "excess==0 → follow-up declines; a Total-channel fallback (the reverted bug) \
             would WRONGLY fire here because total 4 > 0"
        );
    }

    #[test]
    fn excess_damage_with_preexisting_damage() {
        let mut state = GameState::new_two_player(42);
        let obj_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&obj_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_toughness(Some(3));
            obj.set_damage_marked(1); // Pre-existing damage
        }
        let ability = make_ability(4, vec![TargetRef::Object(obj_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 120.10: toughness=3, pre-damage=1, lethal=(3-1)=2, excess=4-2=2
        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 2);
        } else {
            panic!("expected DamageDealt event");
        }
    }

    #[test]
    fn excess_damage_to_player_is_zero() {
        let mut state = GameState::new_two_player(42);
        let ability = make_ability(5, vec![TargetRef::Player(PlayerId(1))]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Players don't have excess damage
        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 0);
        } else {
            panic!("expected DamageDealt event");
        }
    }

    /// CR 120.10: excess damage to a planeswalker = damage beyond the loyalty it
    /// had before the hit. 6 damage to a 3-loyalty planeswalker → 3 excess. The
    /// loyalty counter is removed (clamped at 0) before excess is computed, so the
    /// pre-hit loyalty must be captured beforehand; reconstructing it as
    /// `post_loyalty + damage` yields 0 excess for any overkill.
    #[test]
    fn excess_damage_to_planeswalker() {
        let mut state = GameState::new_two_player(42);
        let pw_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Jace".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&pw_id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            obj.set_loyalty(Some(3));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 3);
        }
        let ability = make_ability(6, vec![TargetRef::Object(pw_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 3, "6 damage - 3 loyalty = 3 excess");
        } else {
            panic!("expected DamageDealt event");
        }
    }

    /// CR 120.10: excess damage to a battle = damage beyond its defense before the
    /// hit. 5 damage to a 2-defense battle → 3 excess.
    #[test]
    fn excess_damage_to_battle() {
        let mut state = GameState::new_two_player(42);
        let battle_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Siege".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&battle_id).unwrap();
            obj.card_types.core_types.push(CoreType::Battle);
            obj.set_defense(Some(2));
            obj.base_defense = Some(2);
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 2);
        }
        let ability = make_ability(5, vec![TargetRef::Object(battle_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(*excess, 3, "5 damage - 2 defense = 3 excess");
        } else {
            panic!("expected DamageDealt event");
        }
    }

    /// CR 120.3 + CR 120.10: a permanent with multiple listed card types gets
    /// each applicable damage result, and its excess damage is the greatest
    /// amount among the creature/planeswalker/battle calculations.
    #[test]
    fn damage_to_creature_planeswalker_applies_both_results_and_uses_greatest_excess() {
        let mut state = GameState::new_two_player(42);
        let permanent_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Gideon".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&permanent_id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.core_types.push(CoreType::Planeswalker);
            obj.set_toughness(Some(5));
            obj.set_loyalty(Some(3));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 3);
        }
        let ability = make_ability(6, vec![TargetRef::Object(permanent_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        let obj = state.objects.get(&permanent_id).unwrap();
        assert_eq!(
            obj.damage_marked(Reader::Outside),
            6,
            "creature damage must be marked"
        );
        assert_eq!(
            obj.loyalty(Reader::Outside),
            Some(0),
            "planeswalker loyalty must be removed"
        );

        let dmg_event = events
            .iter()
            .find(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .unwrap();
        if let GameEvent::DamageDealt { excess, .. } = dmg_event {
            assert_eq!(
                *excess, 3,
                "max(creature excess 1, planeswalker excess 3) = 3"
            );
        } else {
            panic!("expected DamageDealt event");
        }
    }

    #[test]
    fn wither_spell_damage_applies_counters() {
        let mut state = GameState::new_two_player(42);
        let source_id =
            make_source_with_keyword(&mut state, crate::types::keywords::Keyword::Wither);
        let target_id = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let ability = make_ability_with_source(2, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 702.80: Wither applies -1/-1 counters instead of marking damage.
        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 0);
        assert_eq!(
            state.objects[&target_id]
                .counters(Reader::Outside)
                .get(&crate::types::counter::CounterType::Minus1Minus1)
                .copied()
                .unwrap_or(0),
            2
        );
    }

    #[test]
    fn cant_deal_damage_suppresses_source_damage() {
        // CR 120.2: A source with "Can't deal damage" deals zero damage.
        use crate::types::ability::StaticDefinition;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantDealDamage".to_string()))
                    .affected(TargetFilter::SelfRef),
            );
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Bear".to_string(),
            Zone::Battlefield,
        );
        let ability = make_ability_with_source(3, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 0);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
    }

    #[test]
    fn cant_be_dealt_damage_suppresses_target_damage() {
        // CR 120.1: A target object with "Can't be dealt damage" receives zero damage.
        use crate::types::ability::StaticDefinition;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Ward of Lights".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantBeDealtDamage".to_string()))
                    .affected(TargetFilter::SelfRef),
            );
        let ability = make_ability(3, vec![TargetRef::Object(target_id)]);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 0);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
    }

    #[test]
    fn cant_deal_damage_and_cant_be_dealt_damage_compose() {
        // Bidirectional — both prohibitions active simultaneously still results
        // in zero damage (either guard suffices).
        use crate::types::ability::StaticDefinition;
        use crate::types::statics::StaticMode;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(10),
            PlayerId(0),
            "Inert Attacker".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types = vec![CoreType::Creature];
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantDealDamage".to_string()))
                    .affected(TargetFilter::SelfRef),
            );
        let target_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Shielded Defender".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&target_id)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Other("CantBeDealtDamage".to_string()))
                    .affected(TargetFilter::SelfRef),
            );

        let ability = make_ability_with_source(4, vec![TargetRef::Object(target_id)], source_id);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&target_id].damage_marked(Reader::Outside), 0);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
    }

    /// Helper: install an Optional DamageDone replacement on a fresh battlefield
    /// object so every damage event pauses for a player choice.
    fn install_optional_damage_replacement(state: &mut GameState) -> ObjectId {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::replacements::ReplacementEvent;

        let id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        let mut shield = GameObject::new(
            id,
            CardId(999),
            PlayerId(1),
            "Shield".to_string(),
            Zone::Battlefield,
        );
        shield.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .mode(ReplacementMode::Optional { decline: None })
                .description("Shield".to_string()),
        );
        state.objects.insert(id, shield);
        state.battlefield.push_back(id);
        id
    }

    /// Walk a sub_ability chain and collect each node's (source_id, target, amount).
    /// Used to verify a stashed batch continuation encodes the expected remaining work.
    fn collect_chain_summary(head: &ResolvedAbility) -> Vec<(ObjectId, TargetRef, i32)> {
        let mut out = Vec::new();
        let mut cursor = Some(head);
        while let Some(node) = cursor {
            if let Effect::DealDamage {
                amount: QuantityExpr::Fixed { value },
                ..
            } = &node.effect
            {
                let target = node
                    .targets
                    .first()
                    .cloned()
                    .expect("chain node must carry a target");
                out.push((node.source_id, target, *value));
            }
            cursor = node.sub_ability.as_deref();
        }
        out
    }

    /// CR 120.3 + CR 616.1e: When a DamageAll batch pauses on a replacement
    /// choice after the first target, remaining targets must be stashed as a
    /// chained continuation — not silently dropped. Previously the batch
    /// returned early with no continuation, losing 2/3 of the damage.
    ///
    /// NOTE: This verifies the continuation structure only. End-to-end resume
    /// through `handle_replacement_choice` for Damage events is blocked by a
    /// separate gap in that handler (it only re-applies ZoneChange events).
    #[test]
    fn damage_all_with_replacement_on_first_target() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let bear1 = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Bear1".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear1)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let bear2 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear2".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear2)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let bear3 = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bear3".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&bear3)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let source_id = ObjectId(100);
        install_optional_damage_replacement(&mut state);

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        // First target paused on the replacement choice.
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let cont = state
            .active_ability_continuation()
            .expect("expected pending_continuation for remaining batch targets");

        // Every remaining creature must be encoded as its own chain node.
        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(
            summary.len(),
            2,
            "two remaining creatures after the paused first; got {summary:?}"
        );
        let expected_targets: Vec<TargetRef> =
            vec![TargetRef::Object(bear2), TargetRef::Object(bear3)];
        let actual_targets: Vec<TargetRef> = summary.iter().map(|(_, t, _)| t.clone()).collect();
        assert_eq!(actual_targets, expected_targets);
        for (node_source, _, amount) in &summary {
            assert_eq!(
                *node_source, source_id,
                "continuation preserves damage source"
            );
            assert_eq!(*amount, 2, "continuation preserves amount");
        }
    }

    #[test]
    fn damage_all_recipient_relative_amounts_preserved_in_replacement_continuation() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Baki's Curse".to_string(),
            Zone::Battlefield,
        );
        let bear1 = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Bear1".to_string(),
            Zone::Battlefield,
        );
        let bear2 = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Bear2".to_string(),
            Zone::Battlefield,
        );
        let bear3 = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Bear3".to_string(),
            Zone::Battlefield,
        );
        for id in [bear1, bear2, bear3] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }
        for (card_id, host) in [(5, bear1), (6, bear2), (7, bear2), (8, bear3)] {
            let aura = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                format!("Aura {card_id}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&aura).unwrap();
            obj.card_types.subtypes.push("Aura".to_string());
            obj.attached_to = Some(host.into());
        }
        install_optional_damage_replacement(&mut state);

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Multiply {
                    factor: 2,
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(TypedFilter {
                                type_filters: vec![TypeFilter::Subtype("Aura".to_string())],
                                controller: None,
                                properties: vec![FilterProp::AttachedTo {
                                    to: crate::types::ability::AttachmentReferent::Recipient,
                                }],
                            }),
                        },
                    }),
                },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let cont = state
            .active_ability_continuation()
            .expect("expected pending_continuation for remaining batch targets");
        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(
            summary,
            vec![
                (source_id, TargetRef::Object(bear2), 4),
                (source_id, TargetRef::Object(bear3), 2),
            ]
        );
    }

    /// CR 120.3 + CR 616.1e: DamageEachPlayer must stash remaining players as
    /// continuation nodes after the first player pauses on a replacement choice.
    ///
    /// NOTE: Structural assertion only — see `damage_all_with_replacement_on_first_target`.
    #[test]
    fn damage_each_player_with_replacement() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(100);
        install_optional_damage_replacement(&mut state);

        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 2 },
                player_filter: PlayerFilter::All,
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let cont = state
            .active_ability_continuation()
            .expect("expected pending_continuation for remaining-player damage");

        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(
            summary.len(),
            1,
            "one remaining player (PlayerId(1)) after the paused first; got {summary:?}"
        );
        assert_eq!(summary[0].1, TargetRef::Player(PlayerId(1)));
        assert_eq!(summary[0].2, 2);
        assert_eq!(summary[0].0, source_id);
    }

    /// CR 120.3 + CR 616.1e: Multi-target `DealDamage` ("deal 1 to any number of
    /// targets") must stash remaining targets after the first pauses.
    ///
    /// NOTE: Structural assertion only — see `damage_all_with_replacement_on_first_target`.
    #[test]
    fn deal_damage_multi_target_with_replacement_on_first_target() {
        use crate::types::game_state::WaitingFor;

        let mut state = GameState::new_two_player(42);
        let a = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "A".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&a)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "B".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&b)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        install_optional_damage_replacement(&mut state);

        let ability = make_ability(1, vec![TargetRef::Object(a), TargetRef::Object(b)]);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let cont = state
            .active_ability_continuation()
            .expect("expected pending_continuation for remaining multi-target damage");
        let summary = collect_chain_summary(&cont.chain);
        assert_eq!(summary.len(), 1, "one remaining target; got {summary:?}");
        assert_eq!(summary[0].1, TargetRef::Object(b));
        assert_eq!(summary[0].2, 1);
    }

    /// CR 120.3: DamageAll paused mid-resolution by a replacement proposal must
    /// re-emit `EffectKind::DamageAll` after the drain so trigger matchers keyed
    /// on the parent kind observe the event on the pause-and-resume path the
    /// same way they do on the non-pause tail.
    #[test]
    fn damage_all_replacement_accepted_emits_parent_effect_resolved() {
        use crate::game::engine::apply_as_current;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(1);
        // Two creatures on the battlefield so DamageAll has at least one
        // follow-up target queued behind the paused first target.
        let grizzly = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Grizzly".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&grizzly)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        let ogre = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Ogre".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&ogre)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Single-use Optional DamageDone replacement — the first damage event
        // surfaces a ReplacementChoice prompt.
        install_optional_damage_replacement(&mut state);

        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        // "Deal 1 damage to each creature".
        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![crate::types::ability::TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: None,
                damage_source: None,
            },
            vec![],
            ogre,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).expect("DamageAll initial resolve");

        assert_eq!(
            state
                .active_ability_continuation()
                .and_then(|c| c.parent_kind),
            Some(EffectKind::DamageAll),
            "the stashed continuation must carry EffectKind::DamageAll so the drain re-emits the parent event",
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        // Accept the replacement — the drain resolves the chain and emits DamageAll.
        let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept DamageAll replacement");
        let damage_all_events = result
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::DamageAll,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            damage_all_events, 1,
            "DamageAll parent event must fire exactly once on pause-and-resume; got events = {:#?}",
            result.events,
        );
        assert!(
            state.active_ability_continuation().is_none(),
            "continuation must be consumed after drain"
        );
    }

    /// CR 120.3: DamageEachPlayer paused mid-resolution by a replacement must
    /// re-emit `EffectKind::DamageEachPlayer` after the drain.
    #[test]
    fn damage_each_player_replacement_accepted_emits_parent_effect_resolved() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::PlayerFilter;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(2);
        state.priority_player = PlayerId(0);
        state.active_player = PlayerId(0);

        // Optional DamageDone shield — first player damaged in APNAP order
        // surfaces a ReplacementChoice prompt.
        install_optional_damage_replacement(&mut state);

        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Source".to_string(),
            Zone::Battlefield,
        );
        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 1 },
                player_filter: PlayerFilter::All,
                damage_source: None,
            },
            vec![],
            source,
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events)
            .expect("DamageEachPlayer initial resolve");

        assert_eq!(
            state
                .active_ability_continuation()
                .and_then(|c| c.parent_kind),
            Some(EffectKind::DamageEachPlayer),
            "the stashed continuation must carry EffectKind::DamageEachPlayer",
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));

        let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept DamageEachPlayer replacement");
        let each_player_events = result
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::DamageEachPlayer,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            each_player_events, 1,
            "DamageEachPlayer parent event must fire exactly once on pause-and-resume; got events = {:#?}",
            result.events,
        );
        assert!(
            state.active_ability_continuation().is_none(),
            "continuation must be consumed after drain"
        );
    }

    /// CR 120.3 + CR 609.7: Goblin Chainwhirler-style mixed damage — a single
    /// `DamageAll` with both `target` (objects) and `player_filter` (players)
    /// populated must deal damage to the full recipient set from ONE source as
    /// one simultaneous effect. This is what allows replacement/prevention
    /// shields like Awe Strike ("the next time a source would deal damage …")
    /// to observe the whole batch as one coherent event.
    #[test]
    fn damage_all_mixed_players_and_objects_single_source() {
        use crate::types::ability::PlayerFilter;
        use crate::types::ability::TypedFilter;

        let mut state = GameState::new_two_player(42);

        // Source controlled by PlayerId(0); opponents are just PlayerId(1) here.
        let source_id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Chainwhirler".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&source_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Opponent's creature and planeswalker — both must take damage.
        let opp_creature = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Opp Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let opp_pw = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Opp Jace".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&opp_pw).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            obj.set_loyalty(Some(5));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 5);
        }

        // Controller's own creature MUST NOT take damage — controller=Opponent.
        let own_creature = create_object(
            &mut state,
            CardId(4),
            PlayerId(0),
            "Own Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&own_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Mirror the parser output for "deals 1 damage to each opponent and each
        // creature and planeswalker they control".
        use crate::types::ability::{ControllerRef, TypeFilter};
        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Or {
                    filters: vec![
                        TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Creature],
                            controller: Some(ControllerRef::Opponent),
                            properties: vec![],
                        }),
                        TargetFilter::Typed(TypedFilter {
                            type_filters: vec![TypeFilter::Planeswalker],
                            controller: Some(ControllerRef::Opponent),
                            properties: vec![],
                        }),
                    ],
                },
                player_filter: Some(PlayerFilter::Opponent),
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );

        let life_before = state.players[1].life;
        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).expect("mixed DamageAll resolves");

        // CR 120.3a: opponent lost 1 life.
        assert_eq!(state.players[1].life, life_before - 1);
        // CR 120.3e: opponent's creature marked 1.
        assert_eq!(
            state.objects[&opp_creature].damage_marked(Reader::Outside),
            1
        );
        // CR 120.3c: opponent's planeswalker lost 1 loyalty (5 - 1).
        assert_eq!(state.objects[&opp_pw].loyalty(Reader::Outside), Some(4));
        // controller's own creature untouched.
        assert_eq!(
            state.objects[&own_creature].damage_marked(Reader::Outside),
            0
        );

        // CR 609.7: ALL damage events must share one source_id — the single
        // damage source that replacement shields (Awe Strike et al.) watch.
        let damage_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::DamageDealt { source_id, .. } => Some(*source_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            damage_events.len(),
            3,
            "expected 3 DamageDealt events (opponent player + creature + planeswalker), got {damage_events:?}",
        );
        for src in &damage_events {
            assert_eq!(
                *src, source_id,
                "every damage event in the batch must carry the single source id",
            );
        }

        // CR 120.3: exactly ONE `EffectResolved { DamageAll }` — the whole batch
        // is one effect resolution, not two.
        let effect_resolved_count = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::DamageAll,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            effect_resolved_count, 1,
            "mixed DamageAll must produce exactly one EffectResolved event",
        );
    }

    /// CR 120.3 + CR 603.2c: `PlayerFilter::OpponentOtherThanTriggering` excludes
    /// the controller AND the triggering player (extracted from `current_trigger_event`).
    /// Hydra Omnivore: combat damage to opponent A → trigger fires →
    /// "deals that much damage to each other opponent" hits opponents B and C
    /// but skips A (already took combat damage).
    #[test]
    fn damage_each_other_opponent_excludes_triggering_player_in_3p() {
        use crate::types::ability::PlayerFilter;
        use crate::types::events::GameEvent;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let controller = PlayerId(0);
        let triggered_opponent = PlayerId(1);
        let other_opponent = PlayerId(2);
        let source_id = ObjectId(1000);

        // Set the triggering event to "DamageDealt to opponent A". The
        // resolver reads this via extract_player_from_event to identify the
        // triggering player.
        state.current_trigger_event = Some(GameEvent::DamageDealt {
            damage_batch_id: Default::default(),
            source_id,
            target: TargetRef::Player(triggered_opponent),
            amount: 5,
            is_combat: true,
            excess: 0,
            source_incarnation: None,
            target_incarnation: None,
        });

        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 5 },
                player_filter: PlayerFilter::OpponentOtherThanTriggering,
                damage_source: None,
            },
            vec![],
            source_id,
            controller,
        );

        let life_controller_before = state.players[controller.0 as usize].life;
        let life_triggered_before = state.players[triggered_opponent.0 as usize].life;
        let life_other_before = state.players[other_opponent.0 as usize].life;

        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events)
            .expect("DamageEachPlayer{OpponentOtherThanTriggering} resolves cleanly");

        // Controller never takes damage (always excluded from any opponent filter).
        assert_eq!(
            state.players[controller.0 as usize].life, life_controller_before,
            "controller must not take damage"
        );
        // Triggered opponent did NOT take additional damage from the trigger
        // body (already took combat damage as the trigger event).
        assert_eq!(
            state.players[triggered_opponent.0 as usize].life, life_triggered_before,
            "triggering opponent must be excluded from each-other-opponent damage"
        );
        // Other opponent took full 5 damage.
        assert_eq!(
            state.players[other_opponent.0 as usize].life,
            life_other_before - 5,
            "non-triggering opponent must receive the source's damage"
        );
    }

    /// CR 603.2c + CR 608.2c: `PlayerFilter::TriggeringPlayer` recipients are every
    /// player of the triggering event batch, for both player-damage effects.
    ///
    /// The events are hand-built: no printed card reaches this effect with a
    /// several-player batch. Breeches, Brazen Plunderer is the nearest.
    #[test]
    fn damage_to_triggering_players_hits_every_player_of_the_event_batch() {
        let occurrence = |player: u8| GameEvent::CombatDamageDealtToPlayer {
            player_id: PlayerId(player),
            source_amounts: vec![(ObjectId(1000), 2)],
            total_damage: 2,
            source_incarnations: vec![],
        };
        let lives_after = |effect: Effect, resolve: fn(&mut GameState, &ResolvedAbility)| {
            let mut state = GameState::new(FormatConfig::standard(), 4, 42);
            state.current_trigger_event = Some(occurrence(1));
            state.current_trigger_events = vec![occurrence(1), occurrence(2)];
            let ability = ResolvedAbility::new(effect, vec![], ObjectId(1000), PlayerId(0));
            resolve(&mut state, &ability);
            state.players.iter().map(|p| p.life).collect::<Vec<_>>()
        };

        assert_eq!(
            lives_after(
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 3 },
                    player_filter: PlayerFilter::TriggeringPlayer,
                    damage_source: None,
                },
                |state, ability| {
                    resolve_each_player(state, ability, &mut Vec::new())
                        .expect("DamageEachPlayer resolves");
                },
            ),
            [20, 17, 17, 20]
        );
        assert_eq!(
            lives_after(
                Effect::DamageAll {
                    amount: QuantityExpr::Fixed { value: 3 },
                    target: TargetFilter::Typed(TypedFilter::creature()),
                    player_filter: Some(PlayerFilter::TriggeringPlayer),
                    damage_source: None,
                },
                |state, ability| {
                    resolve_all(state, ability, &mut Vec::new()).expect("DamageAll resolves");
                },
            ),
            [20, 17, 17, 20]
        );
    }

    /// Without `current_trigger_event` set, `OpponentOtherThanTriggering`
    /// degrades to plain `Opponent` semantics — every opponent except the
    /// controller is hit. Verifies the safety fallback for non-trigger
    /// activation paths.
    #[test]
    fn damage_each_other_opponent_falls_back_to_opponent_when_no_trigger_event() {
        use crate::types::ability::PlayerFilter;
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        // No current_trigger_event set — fallback path.
        assert!(state.current_trigger_event.is_none());

        let source_id = ObjectId(1000);
        let ability = ResolvedAbility::new(
            Effect::DamageEachPlayer {
                amount: QuantityExpr::Fixed { value: 3 },
                player_filter: PlayerFilter::OpponentOtherThanTriggering,
                damage_source: None,
            },
            vec![],
            source_id,
            PlayerId(0),
        );

        let life_p0_before = state.players[0].life;
        let life_p1_before = state.players[1].life;
        let life_p2_before = state.players[2].life;

        let mut events = Vec::new();
        resolve_each_player(&mut state, &ability, &mut events).expect("fallback resolves cleanly");

        assert_eq!(
            state.players[0].life, life_p0_before,
            "controller unchanged"
        );
        assert_eq!(
            state.players[1].life,
            life_p1_before - 3,
            "opponent 1 takes damage in fallback"
        );
        assert_eq!(
            state.players[2].life,
            life_p2_before - 3,
            "opponent 2 takes damage in fallback"
        );
    }

    /// CR 120.3: `DamageAll` with `player_filter: Some(Opponent)` deals damage
    /// to BOTH the typed object set and every opponent. Omnath, Locus of
    /// Creation 3rd-branch shape: 4 damage to each opponent + 4 damage to
    /// each non-controller planeswalker.
    #[test]
    fn damage_all_with_player_filter_opponent_hits_both_sets_in_3p() {
        use crate::types::ability::{ControllerRef, PlayerFilter, TypeFilter};
        use crate::types::format::FormatConfig;

        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let controller = PlayerId(0);
        let opp_a = PlayerId(1);
        let opp_b = PlayerId(2);

        // Set up: controller's own planeswalker (must NOT take damage),
        // opponent A's planeswalker, opponent B's planeswalker.
        let make_pw = |state: &mut GameState, owner: PlayerId, name: &str| -> ObjectId {
            let id = create_object(
                state,
                CardId(state.objects.len() as u64 + 1),
                owner,
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Planeswalker);
            obj.set_loyalty(Some(6));
            obj.counters_mut(Reader::Outside)
                .insert(CounterType::Loyalty, 6);
            id
        };
        let own_pw = make_pw(&mut state, controller, "Own PW");
        let opp_a_pw = make_pw(&mut state, opp_a, "A PW");
        let opp_b_pw = make_pw(&mut state, opp_b, "B PW");

        let source_id = ObjectId(2000);
        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 4 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Planeswalker],
                    controller: Some(ControllerRef::Opponent),
                    properties: vec![],
                }),
                player_filter: Some(PlayerFilter::Opponent),
                damage_source: None,
            },
            vec![],
            source_id,
            controller,
        );

        let life_controller_before = state.players[controller.0 as usize].life;
        let life_opp_a_before = state.players[opp_a.0 as usize].life;
        let life_opp_b_before = state.players[opp_b.0 as usize].life;

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).expect("composite DamageAll resolves");

        // Controller: untouched (life and own PW).
        assert_eq!(
            state.players[controller.0 as usize].life,
            life_controller_before
        );
        assert_eq!(state.objects[&own_pw].loyalty(Reader::Outside), Some(6));
        // Both opponents: -4 life.
        assert_eq!(state.players[opp_a.0 as usize].life, life_opp_a_before - 4);
        assert_eq!(state.players[opp_b.0 as usize].life, life_opp_b_before - 4);
        // Both opponents' planeswalkers: -4 loyalty (6 - 4 = 2).
        assert_eq!(state.objects[&opp_a_pw].loyalty(Reader::Outside), Some(2));
        assert_eq!(state.objects[&opp_b_pw].loyalty(Reader::Outside), Some(2));
    }

    /// CR 120.3a + CR 120.3e: Pyrohemia / Pestilence runtime behavior — when
    /// `DamageAll { player_filter: Some(PlayerFilter::All) }` resolves, every
    /// creature on the battlefield (including the controller's own) takes
    /// damage AND every player (including the controller) loses life. This
    /// verifies the parser's new compound shape is honored end-to-end.
    #[test]
    fn damage_all_each_creature_and_each_player_hits_controller_too() {
        use crate::types::ability::{PlayerFilter, TypeFilter, TypedFilter};

        let mut state = GameState::new_two_player(42);
        let controller = PlayerId(0);
        let opponent = PlayerId(1);

        let source_id = create_object(
            &mut state,
            CardId(1),
            controller,
            "Pyrohemia".to_string(),
            Zone::Battlefield,
        );

        // Controller's creature — must take damage (no controller restriction).
        let own_creature = create_object(
            &mut state,
            CardId(2),
            controller,
            "Own Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&own_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        // Opponent's creature — must also take damage.
        let opp_creature = create_object(
            &mut state,
            CardId(3),
            opponent,
            "Opp Bear".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&opp_creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let ability = ResolvedAbility::new(
            Effect::DamageAll {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Creature],
                    controller: None,
                    properties: vec![],
                }),
                player_filter: Some(PlayerFilter::All),
                damage_source: None,
            },
            vec![],
            source_id,
            controller,
        );

        let life_controller_before = state.players[controller.0 as usize].life;
        let life_opponent_before = state.players[opponent.0 as usize].life;

        let mut events = Vec::new();
        resolve_all(&mut state, &ability, &mut events).expect("DamageAll resolves");

        // CR 120.3a: BOTH players lost 1 life.
        assert_eq!(
            state.players[controller.0 as usize].life,
            life_controller_before - 1,
            "controller must take damage from PlayerFilter::All"
        );
        assert_eq!(
            state.players[opponent.0 as usize].life,
            life_opponent_before - 1
        );
        // CR 120.3e: BOTH creatures marked 1 (controller=None means no exclusion).
        assert_eq!(
            state.objects[&own_creature].damage_marked(Reader::Outside),
            1
        );
        assert_eq!(
            state.objects[&opp_creature].damage_marked(Reader::Outside),
            1
        );
    }

    // --- "deals damage equal to <source quantity> to any other target" ---
    //
    // CR 120.1 + CR 115.4: A creature's ability that deals damage "equal to his
    // power" / "equal to the number of +1/+1 counters on him" to "any other
    // target" parses to `Effect::DealDamage { amount: <source quantity>, target:
    // Typed{ properties: [Another] } }`. Per CR 115.4 "another target" excludes
    // the ability's own source from the legal targets (the `Another` marker),
    // while the runtime still enumerates players + creatures/planeswalkers/
    // battles (Screaming Nemesis precedent). These tests drive the real parsed
    // output through the activation/resolution pipeline.

    /// Iron Fist's granted body parsed as a printed ability, since the card's own grant line
    /// lowers to the CR 201.5a granter residual.
    #[cfg(test)]
    fn iron_fist_granted_body() -> crate::types::ability::AbilityDefinition {
        crate::parser::oracle::parse_oracle_text(
            "{T}: Iron Fist deals damage equal to his power to any other target",
            "Iron Fist, Living Weapon",
            &[],
            &["Creature".into()],
            &[],
        )
        .abilities
        .into_iter()
        .next()
        .expect("the activated ability")
    }

    /// CR 120.1 + CR 115.4 + CR 208.1 — DISCRIMINATING runtime gate for Iron
    /// Fist, Living Weapon's granted "{T}: ~ deals damage equal to his power to
    /// any other target". Attaching that ability to a 4-power Iron Fist and
    /// activating it at an opponent creature must deal exactly 4 damage.
    /// Reverting the gendered-pronoun quantity fix makes "his power" fall to
    /// `Effect::Unimplemented`, so the granted ability deals no damage and
    /// `ActivateAbility` never reaches a damage resolution — this assertion
    /// flips.
    #[test]
    fn iron_fist_granted_ability_deals_damage_equal_to_power() {
        use crate::game::scenario::GameScenario;
        use crate::types::phase::Phase;

        const P0: PlayerId = PlayerId(0);
        const P1: PlayerId = PlayerId(1);

        let granted = iron_fist_granted_body();

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let iron_fist = scenario
            .add_creature(P0, "Iron Fist, Living Weapon", 4, 4)
            .with_ability_definition(granted)
            .id();
        let victim = scenario.add_creature(P1, "Opp Bear", 2, 2).id();
        let mut runner = scenario.build();

        let ability_index = runner.state().objects[&iron_fist].abilities.len() - 1;
        let outcome = runner
            .activate(iron_fist, ability_index)
            .target_object(victim)
            .resolve();

        // CR 120.1 + CR 704.5g: the event preserves damage assignment before
        // state-based actions move the lethal-damaged Bear to its graveyard.
        assert!(outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(target),
                amount: 4,
                is_combat: false,
                ..
            } if *source_id == iron_fist && *target == victim
        )));
        assert_eq!(outcome.state().objects[&victim].zone, Zone::Graveyard);
        assert_eq!(outcome.state().objects[&iron_fist].zone, Zone::Battlefield);
    }

    /// CR 115.4 — DISCRIMINATING runtime gate that "any OTHER target" (i.e.
    /// "another target") excludes the source. Iron Fist's granted ability must
    /// NOT offer Iron Fist itself as a legal target. If the `Another` exclusion
    /// were lost, the source would appear in the legal-target set.
    #[test]
    fn iron_fist_granted_ability_excludes_itself_as_target() {
        use crate::game::scenario::GameScenario;
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::phase::Phase;
        use crate::types::TargetRef;

        const P0: PlayerId = PlayerId(0);
        const P1: PlayerId = PlayerId(1);

        let granted = iron_fist_granted_body();

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let iron_fist = scenario
            .add_creature(P0, "Iron Fist, Living Weapon", 4, 4)
            .with_ability_definition(granted)
            .id();
        let victim = scenario.add_creature(P1, "Opp Bear", 2, 2).id();
        let mut runner = scenario.build();

        let ability_index = runner.state().objects[&iron_fist].abilities.len() - 1;
        runner
            .act(GameAction::ActivateAbility {
                source_id: iron_fist,
                ability_index,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .expect("activation announced");

        let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
            panic!(
                "expected TargetSelection after activation, got {:?}",
                runner.state().waiting_for
            );
        };
        let legal = &target_slots[0].legal_targets;
        assert!(
            !legal.contains(&TargetRef::Object(iron_fist)),
            "'any other target' must exclude the source (Iron Fist), got {legal:?}"
        );
        assert!(
            legal.contains(&TargetRef::Object(victim)),
            "the opponent creature must be a legal target, got {legal:?}"
        );
    }

    /// CR 120.1 + CR 122.1 + CR 115.4 — DISCRIMINATING runtime gate for Red
    /// Hulk's Enrage reflex. Its reflexive "he deals damage equal to the number
    /// of +1/+1 counters on him to any other target" parses to
    /// `DealDamage { amount: CountersOn{Source, P1P1}, target: Another }`.
    /// Resolving that effect against a Red Hulk carrying 3 +1/+1 counters must
    /// deal 3 damage to the chosen other target, and must exclude Red Hulk
    /// itself. Reverting the "on him" source-pronoun fix routes the reflex to
    /// `Effect::Unimplemented`, dealing 0 damage — this flips.
    #[test]
    fn red_hulk_reflex_deals_damage_equal_to_counter_count() {
        use crate::game::scenario::GameScenario;
        use crate::types::actions::GameAction;
        use crate::types::counter::CounterType;
        use crate::types::game_state::WaitingFor;
        use crate::types::phase::Phase;
        use crate::types::TargetRef;

        const P0: PlayerId = PlayerId(0);
        const P1: PlayerId = PlayerId(1);

        // Pull the reflexive damage effect out of the parsed enrage trigger so the
        // runtime test exercises the real parser output.
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Reach, trample\nEnrage — Whenever Red Hulk is dealt damage, put a +1/+1 \
             counter on him. When you do, he deals damage equal to the number of +1/+1 \
             counters on him to any other target.",
            "Red Hulk",
            &[],
            &["Creature".into()],
            &[],
        );
        let trigger = parsed.triggers.into_iter().next().expect("enrage trigger");
        let execute = trigger.execute.expect("trigger execute");
        let reflex = execute
            .sub_ability
            .as_deref()
            .expect("reflexive when-you-do sub-ability")
            .clone();
        assert!(
            matches!(
                &*reflex.effect,
                crate::types::ability::Effect::DealDamage {
                    amount: crate::types::ability::QuantityExpr::Ref {
                        qty: crate::types::ability::QuantityRef::CountersOn {
                            scope: crate::types::ability::ObjectScope::Source,
                            counter_type: Some(CounterType::Plus1Plus1),
                        },
                    },
                    ..
                }
            ),
            "reflex must deal damage equal to +1/+1 counters on the source, got {:?}",
            reflex.effect
        );

        // Attach the reflexive damage as a no-cost activated ability so it can be
        // driven through the activation/resolution pipeline; Red Hulk carries 3
        // counters.
        let mut ability = reflex;
        ability.kind = crate::types::ability::AbilityKind::Activated;
        ability.cost = None;
        ability.condition = None;

        // Build a fresh scenario for each assertion: the announce-and-inspect
        // pass leaves a target prompt open, so the resolve pass uses its own
        // runner.
        let build_red_hulk = |ability: crate::types::ability::AbilityDefinition| {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let red_hulk = {
                let mut builder = scenario.add_creature(P0, "Red Hulk", 7, 7);
                builder.with_plus_counters(3);
                builder.with_ability_definition(ability);
                builder.id()
            };
            let victim = scenario.add_creature(P1, "Opp Bear", 2, 2).id();
            (scenario.build(), red_hulk, victim)
        };

        // CR 115.4: "any other target" ("another target") excludes the source.
        {
            let (mut runner, red_hulk, victim) = build_red_hulk(ability.clone());
            let ability_index = runner.state().objects[&red_hulk].abilities.len() - 1;
            runner
                .act(GameAction::ActivateAbility {
                    source_id: red_hulk,
                    ability_index,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                })
                .expect("activation announced");
            let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for
            else {
                panic!(
                    "expected TargetSelection, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert!(
                !target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(red_hulk)),
                "'any other target' must exclude Red Hulk itself"
            );
            assert!(
                target_slots[0]
                    .legal_targets
                    .contains(&TargetRef::Object(victim)),
                "the opponent creature must be a legal target"
            );
        }

        // CR 120.1 + CR 122.1 + CR 704.5g: the event records 3 damage from
        // Red Hulk, then lethal damage moves the Bear to its graveyard.
        {
            let (mut runner, red_hulk, victim) = build_red_hulk(ability);
            let ability_index = runner.state().objects[&red_hulk].abilities.len() - 1;
            let outcome = runner
                .activate(red_hulk, ability_index)
                .target_object(victim)
                .resolve();
            assert!(outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Object(target),
                    amount: 3,
                    is_combat: false,
                    ..
                } if *source_id == red_hulk && *target == victim
            )));
            assert_eq!(outcome.state().objects[&victim].zone, Zone::Graveyard);
            assert_eq!(outcome.state().objects[&red_hulk].zone, Zone::Battlefield);
        }
        // Silence the unused CounterType import on builds where the matches! arm
        // already consumed it via the qualified path.
        let _ = CounterType::Plus1Plus1;
    }

    /// CR 701.26a + CR 608.2c + CR 120.1: SetTapState{Tap, All} publishes only
    /// the permanents it actually tapped, stamped `Tapped`; an each-source node
    /// reading that set deals each newly tapped Wolf's OWN power. Board: untapped
    /// Wolves 1/2/4, pre-tapped Wolf 3, 5/5 target → exactly 7 (not 10 with the
    /// pre-tapped Wolf, not 3k for any uniform per-source power).
    #[test]
    fn each_wolf_tapped_this_way_deals_own_power_only_newly_tapped() {
        let mut state = GameState::new_two_player(7);
        let mk =
            |state: &mut GameState, id: u64, owner: PlayerId, name: &str, p: i32, wolf: bool| {
                let o = create_object(
                    state,
                    CardId(id),
                    owner,
                    name.to_string(),
                    Zone::Battlefield,
                );
                let obj = state.objects.get_mut(&o).unwrap();
                obj.card_types.core_types.push(CoreType::Creature);
                if wolf {
                    obj.card_types.subtypes = vec!["Wolf".to_string()];
                }
                obj.base_card_types = obj.card_types.clone();
                obj.set_power(Some(p));
                obj.set_copiable_base_power(Some(p));
                obj.set_toughness(Some(p));
                obj.set_copiable_base_toughness(Some(p));
                o
            };
        let w1 = mk(&mut state, 50, PlayerId(0), "Wolf One", 1, true);
        let w2 = mk(&mut state, 51, PlayerId(0), "Wolf Two", 2, true);
        let w4 = mk(&mut state, 52, PlayerId(0), "Wolf Four", 4, true);
        let w3 = mk(&mut state, 53, PlayerId(0), "Wolf Three", 3, true);
        state.objects.get_mut(&w3).unwrap().tapped = true;
        let target = mk(&mut state, 54, PlayerId(1), "Target", 5, false);

        let tap_all = ResolvedAbility::new(
            Effect::SetTapState {
                target: TargetFilter::Typed(
                    TypedFilter::creature()
                        .subtype("Wolf".to_string())
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::Untapped]),
                ),
                scope: EffectScope::All,
                state: TapStateChange::Tap,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let each_wolf = ResolvedAbility::new(
            Effect::EachSourceDealsDamage {
                sources: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(
                        TypedFilter::default().subtype("Wolf".to_string()),
                    )),
                    caused_by: Some(ThisWayCause::Tapped),
                },
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::BatchSource,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                recipient: EachDamageRecipient::Shared(
                    TargetFilter::Typed(TypedFilter::creature()),
                ),
            },
            vec![TargetRef::Object(target)],
            ObjectId(100),
            PlayerId(0),
        );
        let ability = tap_all.sub_ability(each_wolf);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        for w in [w1, w2, w4] {
            assert!(state.objects[&w].tapped, "untapped Wolf becomes tapped");
        }
        assert_eq!(
            state.objects[&target].damage_marked(Reader::Outside),
            7,
            "only the three newly tapped Wolves deal their own power (1+2+4)"
        );
        for w in [w1, w2, w3, w4] {
            assert_eq!(state.objects[&w].damage_marked(Reader::Outside), 0);
        }
    }

    // ---- CR 608.2d resolution-time untargeted division (Master of the Wild Hunt) ----

    /// Battlefield creature fixture: `power`/`toughness`, optionally a Wolf.
    fn division_creature(
        state: &mut GameState,
        card: u64,
        owner: PlayerId,
        power: i32,
        toughness: i32,
        wolf: bool,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            owner,
            format!("Creature {card}"),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        if wolf {
            obj.card_types.subtypes = vec!["Wolf".to_string()];
        }
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(power));
        obj.set_copiable_base_power(Some(power));
        obj.set_toughness(Some(toughness));
        obj.set_copiable_base_toughness(Some(toughness));
        id
    }

    /// Master of the Wild Hunt clause 3 as lowered: "That creature deals damage
    /// equal to its power divided as its controller chooses among any number of
    /// those Wolves" — the declared target is `targets[0]` (propagated from
    /// clause 2), the recipients are the chain's tracked Wolves.
    fn wolves_division_node(target: ObjectId, source: ObjectId) -> ResolvedAbility {
        let mut node = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Target,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                target: TargetFilter::TrackedSetFiltered {
                    id: TrackedSetId(0),
                    filter: Box::new(TargetFilter::Typed(
                        TypedFilter::default().subtype("Wolf".to_string()),
                    )),
                    caused_by: None,
                },
                damage_source: Some(DamageSource::Target),
                excess: None,
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        );
        node.distribute = Some(DistributionUnit::Damage);
        node.target_chooser = Some(TargetFilter::ParentTargetController);
        node
    }

    fn damage_dealt_count(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .count()
    }

    fn deal_damage_resolved(events: &[GameEvent]) -> bool {
        events.iter().any(|e| {
            matches!(
                e,
                GameEvent::EffectResolved {
                    kind: EffectKind::DealDamage,
                    ..
                }
            )
        })
    }

    /// V5a: CR 608.2d + CR 608.2h — with two candidates the effect pauses before
    /// any damage: the target's controller divides the target's power among the
    /// tracked Wolves; the stored node has its tail cleared.
    #[test]
    fn resolution_division_pauses_for_the_targets_controller() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 2, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 2, 2, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2]);
        let mut node = wolves_division_node(giant, master);
        node.sub_ability = Some(Box::new(make_ability(1, vec![])));

        let mut events = Vec::new();
        resolve(&mut state, &node, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DistributeAmong {
                player,
                total,
                targets,
                unit,
                scope: DistributionScope::ResolutionCandidates { pending_effect },
            } => {
                assert_eq!(*player, PlayerId(1), "the target's controller divides");
                assert_eq!(*total, 5, "the target's power, not a Wolf's");
                assert_eq!(targets, &vec![TargetRef::Object(w1), TargetRef::Object(w2)]);
                assert_eq!(unit, &DistributionUnit::Damage);
                assert!(pending_effect.sub_ability.is_none());
                assert!(pending_effect.distribution.is_none());
            }
            other => panic!("expected a resolution-time DistributeAmong, got {other:?}"),
        }
        assert_eq!(
            damage_dealt_count(&events),
            0,
            "no damage before the choice"
        );
    }

    /// CR 608.2d + CR 120.4c + CR 702.2b: the target creature deals the
    /// return damage. Solemnity blocks the counters, but not deathtouch.
    #[test]
    fn division_lethal_share_under_solemnity_tracks_the_actual_dealer() {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::phase::Phase;

        for deathtouch in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let master = scenario.add_creature_from_oracle(
                P0, "Master of the Wild Hunt", 3, 3,
                "At the beginning of your upkeep, create a 2/2 green Wolf creature token.\n{T}: Tap all untapped Wolf creatures you control. Each Wolf tapped this way deals damage equal to its power to target creature. That creature deals damage equal to its power divided as its controller chooses among any number of those Wolves.",
            ).id();
            let wolves = [(); 2].map(|()| {
                scenario
                    .add_creature(P0, "Watchwolf", 3, 3)
                    .with_subtypes(vec!["Wolf"])
                    .id()
            });
            let dealer = if deathtouch {
                scenario.add_creature(P1, "Pestilent Spirit", 3, 2)
                    .from_oracle_text_with_keywords(&["Menace", "Deathtouch"],
                        "Menace, deathtouch\nInstant and sorcery spells you control have deathtouch. (Any amount of damage they deal to a creature is enough to destroy it.)")
                    .id()
            } else {
                scenario.add_creature(P1, "Kalonian Tusker", 3, 3).id()
            };
            scenario.add_enchantment_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
            scenario.add_enchantment_from_oracle(
                P1, "Solemnity",
                "Players can't get counters.\nCounters can't be put on artifacts, creatures, enchantments, or lands.",
            );
            let mut runner = scenario.build();
            crate::game::layers::evaluate_layers(runner.state_mut());
            runner
                .act(GameAction::ActivateAbility {
                    source_id: master,
                    ability_index: 0,
                    payment_mode: Default::default(),
                })
                .expect("activate Master");
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(dealer)),
                })
                .expect("choose the return damage source");
            runner.resolve_top();
            let state = runner.state();
            let WaitingFor::DistributeAmong {
                player: P1,
                total: 3,
                unit: DistributionUnit::Damage,
                targets,
                scope: scope @ DistributionScope::ResolutionCandidates { .. },
            } = &state.waiting_for
            else {
                panic!("expected the dealer's controller to divide three damage")
            };
            assert_eq!(targets.len(), 2);
            let mut damage = DivisionDamage::pending(state, scope);
            for wolf in wolves {
                let target = TargetRef::Object(wolf);
                assert!(targets.contains(&target));
                assert_eq!(damage.lethal_share(&target, 3), deathtouch.then_some(1));
            }
            let spread = vec![(targets[0].clone(), 1), (targets[1].clone(), 2)];
            let offers_spread = crate::ai_support::build_decision_context(state).candidates.iter().any(|candidate| {
                matches!(&candidate.action, GameAction::DistributeAmong { distribution } if distribution.len() == 2)
            });
            assert_eq!(
                offers_spread, deathtouch,
                "only deathtouch makes a lethal spread"
            );
            runner
                .act(GameAction::DistributeAmong {
                    distribution: spread,
                })
                .expect("divide the damage");
            let state = runner.state();
            assert!(state.stack.is_empty());
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            for wolf in wolves {
                assert_eq!(
                    state.objects[&wolf].zone,
                    if deathtouch {
                        Zone::Graveyard
                    } else {
                        Zone::Battlefield
                    }
                );
            }
        }
    }

    /// CR 608.2d + CR 702.2b + CR 704.5h: `division_source_has_deathtouch` reads
    /// the paused node's damage source — the TARGET creature, not the ability's
    /// source — exactly as the resume path binds it.
    #[test]
    fn division_source_deathtouch_follows_the_paused_nodes_damage_source() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 2, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 2, 2, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2]);

        let mut events = Vec::new();
        resolve(
            &mut state,
            &wolves_division_node(giant, master),
            &mut events,
        )
        .unwrap();
        let WaitingFor::DistributeAmong { scope, .. } = state.waiting_for.clone() else {
            panic!("reach guard: two candidates pause for the division");
        };
        assert!(
            !division_source_has_deathtouch(&state, &scope),
            "a source without deathtouch"
        );

        // Deathtouch on the ability's source (Master) is not the damage source's.
        state
            .objects
            .get_mut(&master)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Deathtouch);
        assert!(!division_source_has_deathtouch(&state, &scope));

        state
            .objects
            .get_mut(&giant)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Deathtouch);
        assert!(
            division_source_has_deathtouch(&state, &scope),
            "the target creature deals the divided damage"
        );

        // Announce-time prompts carry no source; a deserialized multi-source
        // node never pauses and has no single source.
        assert!(!division_source_has_deathtouch(
            &state,
            &DistributionScope::AnnouncedTargets
        ));
        let mut each_target = wolves_division_node(giant, master);
        if let Effect::DealDamage { damage_source, .. } = &mut each_target.effect {
            *damage_source = Some(DamageSource::EachTarget);
        }
        assert!(!division_source_has_deathtouch(
            &state,
            &DistributionScope::ResolutionCandidates {
                pending_effect: Box::new(each_target),
            }
        ));
    }

    /// V5b: one candidate — the only legal division is applied without a prompt.
    #[test]
    fn resolution_division_single_candidate_auto_applies() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 8, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1]);

        let mut events = Vec::new();
        resolve(
            &mut state,
            &wolves_division_node(giant, master),
            &mut events,
        )
        .unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::DistributeAmong { .. }
        ));
        assert_eq!(state.objects[&w1].damage_marked(Reader::Outside), 5);
        assert_eq!(state.objects[&giant].damage_marked(Reader::Outside), 0);
        assert!(deal_damage_resolved(&events));
    }

    /// V5c: CR 609.3 — a target with power 0 has nothing to divide: no prompt,
    /// no damage, and the effect still reports resolution.
    #[test]
    fn resolution_division_zero_total_resolves_without_prompt() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 2, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 2, 2, true);
        let wall = division_creature(&mut state, 4, PlayerId(1), 0, 4, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2]);

        let mut events = Vec::new();
        resolve(&mut state, &wolves_division_node(wall, master), &mut events).unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::DistributeAmong { .. }
        ));
        assert_eq!(damage_dealt_count(&events), 0);
        assert!(deal_damage_resolved(&events));
    }

    /// V5d: CR 609.3 — an empty chain set (no Wolf was tapped this way) leaves
    /// nobody to divide among: no prompt, no damage, EffectResolved emitted.
    #[test]
    fn resolution_division_empty_population_resolves_without_prompt() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let untracked = division_creature(&mut state, 2, PlayerId(0), 2, 2, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![]);

        let mut events = Vec::new();
        resolve(
            &mut state,
            &wolves_division_node(giant, master),
            &mut events,
        )
        .unwrap();

        assert!(!matches!(
            state.waiting_for,
            WaitingFor::DistributeAmong { .. }
        ));
        assert_eq!(state.objects[&untracked].damage_marked(Reader::Outside), 0);
        assert_eq!(damage_dealt_count(&events), 0);
        assert!(deal_damage_resolved(&events));
    }

    /// V5e + V5r: resuming the paused node with the chosen split deals each
    /// portion from the target; before the choice the node reports no damage
    /// recipients (its propagated `targets` name the parent's target, not a
    /// recipient), after it exactly the chosen ones.
    #[test]
    fn resolution_division_resume_applies_chosen_portions() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 9, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 2, 9, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2]);
        let node = wolves_division_node(giant, master);

        assert!(
            damage_recipients(&state, &node).is_empty(),
            "V5r: no recipient is known before the division is chosen"
        );

        let mut events = Vec::new();
        resolve(&mut state, &node, &mut events).unwrap();
        let WaitingFor::DistributeAmong {
            scope: DistributionScope::ResolutionCandidates { pending_effect },
            ..
        } = state.waiting_for.clone()
        else {
            panic!("expected the resolution-time pause");
        };

        let mut stamped = (*pending_effect).clone();
        stamped.distribution = Some(vec![(TargetRef::Object(w1), 1)]);
        assert_eq!(
            damage_recipients(&state, &stamped),
            vec![TargetRef::Object(w1)],
            "V5r: after the choice the recipients are the chosen portions"
        );

        let mut events = Vec::new();
        state.waiting_for = WaitingFor::Priority {
            player: state.active_player,
        };
        resume_resolution_division(
            &mut state,
            &pending_effect,
            &[(TargetRef::Object(w1), 1), (TargetRef::Object(w2), 4)],
            &mut events,
        )
        .unwrap();
        assert_eq!(state.objects[&w1].damage_marked(Reader::Outside), 1);
        assert_eq!(state.objects[&w2].damage_marked(Reader::Outside), 4);
        assert_eq!(state.objects[&giant].damage_marked(Reader::Outside), 0);
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt { source_id, target: TargetRef::Object(t), amount: 4, .. }
                if *source_id == giant && *t == w2
        )));
        assert!(deal_damage_resolved(&events));
    }

    /// CR 608.2c + CR 608.2d: When a `DamageTail::Caller` instruction pauses at
    /// `WaitingFor::DistributeAmong` (`ResolutionCandidates`), `resolve_chain_body`
    /// seeds `AwaitingDelivery` on the parked rider. Answering via `apply_as_current`
    /// resumes the division under its delivery owner and publishes the owned
    /// receipts, so the rider sees the divided total (5).
    #[test]
    fn resolution_division_pauses_then_publishes_awaited_damage_result() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 2, 9, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 2, 9, true);
        let giant = division_creature(&mut state, 4, PlayerId(1), 5, 5, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2]);

        let mut gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                player: TargetFilter::Controller,
            },
            vec![],
            master,
            PlayerId(0),
        );
        gain_life.sub_link = crate::types::ability::SubAbilityLink::SequentialSibling;

        let mut node = wolves_division_node(giant, master);
        node.sub_ability = Some(Box::new(gain_life));

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &node, &mut events, 0).unwrap();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DistributeAmong {
                scope: DistributionScope::ResolutionCandidates { .. },
                ..
            }
        ));

        let result = crate::game::engine::apply_as_current(
            &mut state,
            crate::types::actions::GameAction::DistributeAmong {
                distribution: vec![(TargetRef::Object(w1), 1), (TargetRef::Object(w2), 4)],
            },
        )
        .expect("DistributeAmong answer must succeed");

        assert_eq!(state.objects[&w1].damage_marked(Reader::Outside), 1);
        assert_eq!(state.objects[&w2].damage_marked(Reader::Outside), 4);
        assert_eq!(state.players[0].life, 25);
        assert!(result.events.iter().any(|e| matches!(
            e,
            GameEvent::LifeChanged {
                player_id,
                amount: 5,
                ..
            } if *player_id == PlayerId(0)
        )));
    }

    /// V5r siblings (R2-F1): announced-target divisions keep reporting their
    /// targets as recipients — including a `ParentTarget` division node with no
    /// stamped split (the post-"instead"-swap shape).
    #[test]
    fn announced_division_recipients_are_its_targets() {
        let mut state = GameState::new_two_player(42);
        let t = division_creature(&mut state, 4, PlayerId(1), 0, 20, false);
        let mut targeted = make_ability(3, vec![TargetRef::Object(t)]);
        targeted.distribute = Some(DistributionUnit::Damage);
        assert_eq!(
            damage_recipients(&state, &targeted),
            vec![TargetRef::Object(t)]
        );

        let mut parent_target = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 12 },
                target: TargetFilter::ParentTarget,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Object(t)],
            ObjectId(100),
            PlayerId(0),
        );
        parent_target.distribute = Some(DistributionUnit::Damage);
        assert_eq!(
            damage_recipients(&state, &parent_target),
            vec![TargetRef::Object(t)]
        );
    }

    /// V5n-runtime (R2-F1): the post-`apply_instead_swap` Shatterskull Smashing
    /// X >= 6 node (`ParentTarget` recipient, `distribute: Damage`, no stamped
    /// split) with TWO announced targets is not re-divided at resolution — both
    /// targets are dealt damage and no `DistributeAmong` appears.
    #[test]
    fn post_instead_swap_parent_target_division_is_not_rechosen() {
        let mut state = GameState::new_two_player(42);
        let spell = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let t1 = division_creature(&mut state, 2, PlayerId(1), 0, 20, false);
        let t2 = division_creature(&mut state, 3, PlayerId(1), 0, 20, false);
        let targets = vec![TargetRef::Object(t1), TargetRef::Object(t2)];

        let mut parent = make_ability(6, targets.clone());
        parent.source_id = spell;
        parent.distribute = Some(DistributionUnit::Damage);
        parent.distribution = Some(vec![(TargetRef::Object(t1), 3), (TargetRef::Object(t2), 3)]);
        let mut sub = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 12 },
                target: TargetFilter::ParentTarget,
                damage_source: None,
                excess: None,
            },
            vec![],
            spell,
            PlayerId(0),
        );
        sub.distribute = Some(DistributionUnit::Damage);
        let mut swapped = apply_instead_swap(&parent, &sub);
        assert!(
            swapped.distribute.is_some() && swapped.distribution.is_none(),
            "premise: the swap keeps `distribute` and drops the announced split"
        );
        swapped.targets = targets.clone();
        swapped.declared_player_target_slots.clear();
        swapped.target_incarnations = targets
            .iter()
            .filter_map(|t| {
                match t {
                TargetRef::Object(id) => Some(
                    <crate::types::identifiers::ObjectIncarnationRef as
                        crate::game::game_object::ObjectIncarnationRefExt>::from_object(
                        &state.objects[id],
                    ),
                ),
                TargetRef::Player(_) => None,
            }
            })
            .collect();

        let mut events = Vec::new();
        resolve(&mut state, &swapped, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::DistributeAmong { .. }),
            "an announced division is never re-chosen at resolution"
        );
        assert!(state.objects[&t1].damage_marked(Reader::Outside) > 0);
        assert!(state.objects[&t2].damage_marked(Reader::Outside) > 0);
        assert!(deal_damage_resolved(&events));
    }

    fn continuation_marker_tail() -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 99 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![TargetRef::Player(PlayerId(1))],
            ObjectId(777),
            PlayerId(0),
        )
    }

    fn active_chain_summary(state: &GameState) -> Vec<(ObjectId, TargetRef, i32)> {
        collect_chain_summary(
            &state
                .active_ability_continuation()
                .expect("an active continuation")
                .chain,
        )
    }

    /// V5s (R2-F2): CR 608.2c — a resumed CR 608.2d division's remaining
    /// portions run AHEAD of the tail its pause already parked
    /// (`BeforeContinuation`); an announced division's go after it
    /// (`AfterContinuation`, unchanged).
    #[test]
    fn stash_remaining_distribution_orders_by_splice() {
        let src = ObjectId(500);
        let r1 = TargetRef::Object(ObjectId(501));
        let r2 = TargetRef::Object(ObjectId(502));
        let marker = (ObjectId(777), TargetRef::Player(PlayerId(1)), 99);
        let node = make_ability(3, vec![]);
        assert!(node.sub_ability.is_none());

        let seeded = || {
            let mut state = GameState::new_two_player(42);
            crate::game::effects::append_to_pending_continuation(
                &mut state,
                Some(Box::new(continuation_marker_tail())),
            );
            assert_eq!(active_chain_summary(&state), vec![marker.clone()]);
            state
        };

        let mut before = seeded();
        stash_remaining_distribution(
            &mut before,
            &node,
            src,
            [(r1.clone(), 1), (r2.clone(), 2)],
            RemainingDamageSplice::BeforeContinuation,
            &[],
        );
        assert_eq!(
            active_chain_summary(&before),
            vec![(src, r1.clone(), 1), (src, r2.clone(), 2), marker.clone()]
        );

        let mut after = seeded();
        stash_remaining_distribution(
            &mut after,
            &node,
            src,
            [(r1.clone(), 1), (r2.clone(), 2)],
            RemainingDamageSplice::AfterContinuation,
            &[],
        );
        assert_eq!(
            active_chain_summary(&after),
            vec![marker, (src, r1, 1), (src, r2, 2)]
        );
    }

    /// V5s-resume (R2-F2): through `resume_resolution_division` with a real
    /// replacement pause on the first portion, the remaining portions are parked
    /// ahead of the already-parked chain tail (CR 608.2c instruction order).
    #[test]
    fn resumed_division_replacement_pause_parks_portions_before_tail() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 1, 1, true);
        let w2 = division_creature(&mut state, 3, PlayerId(0), 1, 1, true);
        let w3 = division_creature(&mut state, 4, PlayerId(0), 1, 1, true);
        let giant = division_creature(&mut state, 5, PlayerId(1), 3, 3, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1, w2, w3]);
        crate::game::effects::append_to_pending_continuation(
            &mut state,
            Some(Box::new(continuation_marker_tail())),
        );
        install_optional_damage_replacement(&mut state);
        let pending = wolves_division_node(giant, master);

        let mut events = Vec::new();
        resume_resolution_division(
            &mut state,
            &pending,
            &[
                (TargetRef::Object(w1), 1),
                (TargetRef::Object(w2), 1),
                (TargetRef::Object(w3), 1),
            ],
            &mut events,
        )
        .unwrap();

        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "reach guard: the first portion paused on the replacement choice"
        );
        let summary = active_chain_summary(&state);
        let position = |entry: &(ObjectId, TargetRef, i32)| {
            summary
                .iter()
                .position(|e| e == entry)
                .unwrap_or_else(|| panic!("{entry:?} missing from {summary:?}"))
        };
        let at_w2 = position(&(giant, TargetRef::Object(w2), 1));
        let at_w3 = position(&(giant, TargetRef::Object(w3), 1));
        let at_tail = position(&(ObjectId(777), TargetRef::Player(PlayerId(1)), 99));
        assert!(
            at_w2 < at_w3 && at_w3 < at_tail,
            "remaining portions run before the parked tail: {summary:?}"
        );
    }

    /// CR 608.2c: with exactly one candidate the division is applied directly;
    /// a replacement-choice pause inside that recursion must not give the
    /// trailing instruction a second owner. Entered through the production
    /// chain entry, the tail runs exactly once.
    #[test]
    fn single_candidate_division_replacement_pause_runs_tail_once() {
        let mut state = GameState::new_two_player(42);
        let master = division_creature(&mut state, 1, PlayerId(0), 1, 1, false);
        let w1 = division_creature(&mut state, 2, PlayerId(0), 1, 4, true);
        let giant = division_creature(&mut state, 3, PlayerId(1), 3, 3, false);
        crate::game::effects::publish_tracked_set(&mut state, vec![w1]);
        install_optional_damage_replacement(&mut state);
        let mut node = wolves_division_node(giant, master);
        node.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 5 },
                player: TargetFilter::Controller,
            },
            vec![],
            master,
            PlayerId(0),
        )));
        let life_before = state.players[0].life;

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &node, &mut events, 0).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "reach guard: the lone portion paused on the replacement choice"
        );
        assert_eq!(
            state.players[0].life, life_before,
            "tail waits for the choice"
        );

        apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 }).unwrap();
        while matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 }).unwrap();
        }

        assert_eq!(
            state.players[0].life,
            life_before + 5,
            "the trailing instruction resolves exactly once"
        );
    }

    /// CR 608.2b: a declared player with no legal referent is dealt nothing, and the
    /// chain's inherited targets do not stand in for it.
    #[test]
    fn damage_to_a_declared_player_reads_the_declared_referent() {
        use crate::types::ability::ChosenGroupId;
        use crate::types::game_state::{StackEntry, StackEntryKind};
        let group = ChosenGroupId(ChosenGroupId::DECLARED_PLAYER_BASE);
        let targets = vec![
            TargetRef::Player(PlayerId(1)),
            TargetRef::Object(ObjectId(1)),
            TargetRef::Object(ObjectId(2)),
        ];
        let damage = |damage_source| {
            let mut root = ResolvedAbility::new(
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::DeclaredPlayer { group },
                    damage_source,
                    excess: None,
                },
                targets.clone(),
                ObjectId(99),
                PlayerId(0),
            );
            root.declares_chosen_group = Some(group);
            root
        };
        let carrier = |root: &ResolvedAbility| StackEntry {
            id: ObjectId(500),
            source_id: ObjectId(99),
            controller: PlayerId(0),
            kind: StackEntryKind::ActivatedAbility {
                source_id: ObjectId(99),
                ability: Box::new(root.clone()),
            },
        };
        let player = vec![TargetRef::Player(PlayerId(1))];
        for (damage_source, legal_sources, illegal_sources) in [
            (None, vec![(ObjectId(99), None)], vec![(ObjectId(99), None)]),
            (
                Some(DamageSource::EachTarget),
                vec![(ObjectId(1), None), (ObjectId(2), None)],
                vec![],
            ),
        ] {
            let mut state = GameState::new_two_player(42);
            let mut root = damage(damage_source);
            state.resolving_stack_entry = Some(carrier(&root));
            assert_eq!(damage_recipients(&state, &root), player);
            let pending = PendingDamage::bind(&state, &root).expect("a damage node");
            assert_eq!(pending.dealers, legal_sources);
            assert_eq!(pending.recipients, player);

            root.illegal_target_slots = vec![0];
            state.resolving_stack_entry = Some(carrier(&root));
            assert_eq!(damage_recipients(&state, &root), Vec::<TargetRef>::new());
            let pending = PendingDamage::bind(&state, &root).expect("a damage node");
            assert_eq!(pending.dealers, illegal_sources);
            assert_eq!(pending.recipients, Vec::<TargetRef>::new());
        }
    }

    // CR 115.10a + CR 608.2d: the resolution-time recipient chooser — the shape
    // the parser and the resolver share, the candidate scan, and the pool marker
    // a parked prompt carries.

    fn described_creature() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::creature())
    }

    fn described_planeswalker() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Planeswalker))
    }

    fn creature_or_player() -> TargetFilter {
        TargetFilter::Or {
            filters: vec![described_creature(), TargetFilter::Player],
        }
    }

    fn opponent_only() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
    }

    /// A described-recipient damage node timed for resolution with nothing bound.
    fn recipient_node(target: TargetFilter) -> ResolvedAbility {
        let mut ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 3 },
                target,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(900),
            PlayerId(0),
        );
        ability.target_choice_timing = TargetChoiceTiming::Resolution;
        ability
    }

    fn battlefield_creature(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        id
    }

    /// Only a described population of battlefield objects, alone or beside
    /// players, is chosen at resolution. Each determined or non-population shape
    /// stays out, and the Comet shape is the paired positive.
    #[test]
    fn a_resolution_chosen_recipient_is_a_described_population() {
        let described = [
            creature_or_player(),
            described_creature(),
            TargetFilter::Typed(
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::Another]),
            ),
            TargetFilter::Or {
                filters: vec![described_creature(), described_planeswalker()],
            },
        ];
        for filter in &described {
            assert!(names_resolution_chosen_recipient(filter), "{filter:?}");
        }

        let determined = [
            // Matches everything, or names no object population.
            TargetFilter::Any,
            TargetFilter::Player,
            opponent_only(),
            TargetFilter::Typed(TypedFilter::default()),
            // Context references are bound, never chosen.
            TargetFilter::Controller,
            TargetFilter::SelfRef,
            TargetFilter::ParentTarget,
            // CR 303.4b + CR 301.5f: an Aura's own host is determined.
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::EnchantedBy])),
            // A determined anaphor beside a planeswalker ("the player or
            // planeswalker it's attacking").
            TargetFilter::Or {
                filters: vec![TargetFilter::ParentTarget, described_planeswalker()],
            },
            // A player-only leg is not "a creature or player".
            TargetFilter::Or {
                filters: vec![described_creature(), opponent_only()],
            },
            // The parked pool is bound referents, not a description, so a parked
            // node never prompts a second time.
            TargetFilter::Or {
                filters: vec![
                    TargetFilter::SpecificObject { id: ObjectId(1) },
                    TargetFilter::SpecificPlayer { id: PlayerId(1) },
                ],
            },
        ];
        for filter in &determined {
            assert!(!names_resolution_chosen_recipient(filter), "{filter:?}");
        }
    }

    /// "That player or a planeswalker that player controls": a union naming an
    /// already-determined player is a described recipient only when every
    /// planeswalker leg is that same player's.
    #[test]
    fn a_bound_player_and_their_planeswalkers_are_a_described_recipient() {
        let planeswalker_of = |controller: ControllerRef| {
            TargetFilter::Typed(TypedFilter::new(TypeFilter::Planeswalker).controller(controller))
        };
        let union = |player: TargetFilter, object: TargetFilter| TargetFilter::Or {
            filters: vec![player, object],
        };
        let chosen = ControllerRef::ChosenPlayer { index: 0 };
        let chosen_player = TargetFilter::Typed(TypedFilter::default().controller(chosen.clone()));

        for filter in [
            union(
                TargetFilter::TriggeringPlayer,
                planeswalker_of(ControllerRef::TriggeringPlayer),
            ),
            union(chosen_player.clone(), planeswalker_of(chosen.clone())),
        ] {
            assert!(names_resolution_chosen_recipient(&filter), "{filter:?}");
        }
        for filter in [
            union(TargetFilter::TriggeringPlayer, described_planeswalker()),
            union(
                TargetFilter::TriggeringPlayer,
                planeswalker_of(ControllerRef::You),
            ),
            union(
                chosen_player,
                planeswalker_of(ControllerRef::TriggeringPlayer),
            ),
            union(TargetFilter::TriggeringPlayer, planeswalker_of(chosen)),
        ] {
            assert!(!names_resolution_chosen_recipient(&filter), "{filter:?}");
        }
    }

    /// A node awaits its recipient only while nothing is chosen: not once timed
    /// for the stack, bound, divided, sourced by a targets-positional referent,
    /// aimed at a determined recipient, or parked on its own pool.
    #[test]
    fn a_node_awaits_a_recipient_only_while_nothing_is_chosen() {
        let comet = recipient_node(creature_or_player());
        assert!(
            awaits_resolution_recipient_choice(&comet),
            "the Comet shape"
        );

        let mut stack_timed = comet.clone();
        stack_timed.target_choice_timing = TargetChoiceTiming::Stack;
        let mut bound = comet.clone();
        bound.set_unpinned_targets(vec![TargetRef::Player(PlayerId(1))]);
        let mut divided = comet.clone();
        divided.distribution = Some(vec![(TargetRef::Player(PlayerId(1)), 3)]);
        let mut sourced = comet.clone();
        if let Effect::DealDamage { damage_source, .. } = &mut sourced.effect {
            *damage_source = Some(DamageSource::Target);
        }
        let mut parked = comet.clone();
        bind_recipient_pool(
            &mut parked,
            &[
                TargetRef::Object(ObjectId(1)),
                TargetRef::Player(PlayerId(1)),
            ],
        );
        for (name, node) in [
            ("stack-timed", stack_timed),
            ("already bound", bound),
            ("divided", divided),
            ("targets-positional damage source", sourced),
            (
                "context-reference recipient",
                recipient_node(TargetFilter::ParentTarget),
            ),
            (
                "parent-target leg",
                recipient_node(TargetFilter::Or {
                    filters: vec![TargetFilter::ParentTarget, described_planeswalker()],
                }),
            ),
            ("parked on its own pool", parked),
        ] {
            assert!(!awaits_resolution_recipient_choice(&node), "{name}");
        }
    }

    /// The candidates are objects in battlefield order, then every player who is
    /// still in the game; a non-creature permanent is not a creature. An
    /// object-only description offers no player.
    #[test]
    fn the_recipient_candidates_are_the_live_creatures_then_the_players() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let opposing = battlefield_creature(&mut state, PlayerId(1), "Opposing Ogre");
        let own = battlefield_creature(&mut state, PlayerId(0), "Own Bear");
        let card_id = CardId(state.next_object_id);
        create_object(
            &mut state,
            card_id,
            PlayerId(0),
            "Idol".to_string(),
            Zone::Battlefield,
        );
        let ability = recipient_node(creature_or_player());
        assert_eq!(
            resolution_recipient_candidates(&state, &ability),
            vec![
                TargetRef::Object(opposing),
                TargetRef::Object(own),
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
                TargetRef::Player(PlayerId(2)),
            ],
            "a three-player game lists both opponents; the artifact is not a creature"
        );

        let own_creatures = recipient_node(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ));
        assert_eq!(
            resolution_recipient_candidates(&state, &own_creatures),
            vec![TargetRef::Object(own)],
            "an object-only description offers no player"
        );

        state.players[2].is_eliminated = true;
        assert_eq!(
            resolution_recipient_candidates(&state, &ability),
            vec![
                TargetRef::Object(opposing),
                TargetRef::Object(own),
                TargetRef::Player(PlayerId(0)),
                TargetRef::Player(PlayerId(1)),
            ],
            "CR 800.4: a player who has left the game is not offered"
        );
    }

    /// The marker round-trips the exact pool, and only a node still waiting on at
    /// least two bound referents carries it.
    #[test]
    fn a_parked_pool_names_exactly_the_candidates_it_offered() {
        let pool = vec![
            TargetRef::Object(ObjectId(1)),
            TargetRef::Object(ObjectId(2)),
            TargetRef::Player(PlayerId(1)),
        ];
        let mut node = recipient_node(creature_or_player());
        assert_eq!(parked_recipient_pool(&node), None, "an unparked node");

        bind_recipient_pool(&mut node, &pool);
        assert_eq!(parked_recipient_pool(&node), Some(pool.clone()));

        let mut chosen = node.clone();
        chosen.set_unpinned_targets(vec![pool[0].clone()]);
        assert_eq!(parked_recipient_pool(&chosen), None, "a pick ends the wait");

        let mut single = recipient_node(creature_or_player());
        bind_recipient_pool(&mut single, &pool[..1]);
        assert_eq!(
            parked_recipient_pool(&single),
            None,
            "one candidate never prompts"
        );
    }

    /// CR 608.2d: "a player can't choose an impossible option". An optional
    /// described recipient with nothing to choose is infeasible; the same node is
    /// feasible once a creature exists.
    #[test]
    fn an_optional_described_recipient_is_infeasible_without_a_candidate() {
        let mut state = GameState::new(FormatConfig::standard(), 2, 42);
        let creature_only = recipient_node(described_creature());
        assert!(
            crate::game::effects::optional_effect_is_infeasible(&state, &creature_only),
            "no creature to choose"
        );
        battlefield_creature(&mut state, PlayerId(1), "Opposing Ogre");
        assert!(
            !crate::game::effects::optional_effect_is_infeasible(&state, &creature_only),
            "paired positive: a creature exists"
        );

        let empty_state = GameState::new(FormatConfig::standard(), 2, 42);
        let mut stack_timed = recipient_node(described_creature());
        stack_timed.target_choice_timing = TargetChoiceTiming::Stack;
        assert!(
            !crate::game::effects::optional_effect_is_infeasible(&empty_state, &stack_timed),
            "a stack-timed recipient is announced, not chosen here"
        );
    }

    /// CR 608.2h + CR 608.2k: the damage-population collector delegates
    /// `PlayerFilter::TriggeringSourceController` to the single scope authority.
    /// Pandemonium ("Whenever a creature enters, that creature's controller may
    /// have it deal damage equal to its power to any target of their choice.")
    /// is controlled by P1 while the entered creature's controller is P0 after a
    /// control change; the collector names P0 and never falls back to P1.
    #[test]
    fn collect_matching_players_reads_the_trigger_event_objects_controller() {
        let mut state = GameState::new_two_player(42);
        let creature = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Entering Creature".to_string(),
            Zone::Hand,
        );
        let obj = state.objects.get_mut(&creature).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, creature, Zone::Battlefield, &mut events);
        let entered = events
            .into_iter()
            .find(
                |e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == creature),
            )
            .expect("reach guard: the entry emits a ZoneChanged event");
        state.current_trigger_event = Some(entered);
        state.objects.get_mut(&creature).unwrap().controller = PlayerId(0);

        let collect = |state: &GameState| {
            collect_matching_players(
                state,
                PlayerFilter::TriggeringSourceController,
                PlayerId(1),
                ObjectId(100),
                None,
            )
        };
        assert_eq!(collect(&state), vec![PlayerId(0)]);

        state.current_trigger_event = None;
        assert!(collect(&state).is_empty(), "no trigger event names nobody");
    }

    /// CR 102.2 + CR 102.3: both damage collectors delegate the four
    /// opponent-relative player filters (`Opponent`, `OpponentLostLife`,
    /// `OpponentGainedLife`, `OpponentAttacked`) to the single team-aware
    /// `players::is_opponent` authority. In four-seat Two-Headed Giant
    /// (P0+P1 vs P2+P3) controller P0's opponents are P2 and P3 only; teammate
    /// P1 is excluded even when it satisfies each arm's predicate or attacked
    /// ledger. 1v1 and FFA controls preserve individual-seat populations, the
    /// positive `All` leg proves the traversal is live, and the P2-controller
    /// binding proves the controller is threaded rather than hard-coded.
    #[test]
    fn collectors_use_team_aware_opponent_relation_for_opponent_filters() {
        use crate::types::ability::{AttackSubject, CombatHistoryScope};
        use std::collections::HashSet;

        let p0 = PlayerId(0);
        let p1 = PlayerId(1);
        let p2 = PlayerId(2);
        let p3 = PlayerId(3);

        let both = |state: &GameState, filter: PlayerFilter, controller: PlayerId| {
            let matching =
                collect_matching_players(state, filter.clone(), controller, ObjectId(900), None);
            let ability = ResolvedAbility::new(
                Effect::DamageEachPlayer {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player_filter: filter,
                    damage_source: None,
                },
                vec![],
                ObjectId(900),
                controller,
            );
            let each = collect_each_player_damage(state, &ability)
                .expect("DamageEachPlayer collection succeeds")
                .expect("None damage_source yields a damage context")
                .players;
            (matching, each)
        };
        let assert_both = |state: &GameState,
                           filter: PlayerFilter,
                           controller: PlayerId,
                           expected: &[PlayerId]| {
            let (matching, each) = both(state, filter.clone(), controller);
            assert_eq!(
                matching, expected,
                "collect_matching_players: {filter:?} controller {controller:?}"
            );
            assert_eq!(
                each, expected,
                "collect_each_player_damage: {filter:?} controller {controller:?}"
            );
        };

        // 4-seat Two-Headed Giant: P0+P1 vs P2+P3, active player P0.
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        // Teammate P1 satisfies every life predicate; controller P0 also
        // satisfies the lost-life/gained-life predicates; opponent P3 loses
        // no life and opponent P2 gains no life, so each arm distinguishes
        // the team-aware relation gate from its predicate.
        state.players[p0.0 as usize].life_lost_this_turn = 1;
        state.players[p1.0 as usize].life_lost_this_turn = 2;
        state.players[p2.0 as usize].life_lost_this_turn = 1;
        state.players[p3.0 as usize].life_lost_this_turn = 0;
        state.players[p0.0 as usize].life_gained_this_turn = 1;
        state.players[p1.0 as usize].life_gained_this_turn = 1;
        state.players[p2.0 as usize].life_gained_this_turn = 0;
        state.players[p3.0 as usize].life_gained_this_turn = 1;
        state
            .attacked_defenders_this_turn
            .insert(p0, HashSet::from([p1, p2]));

        assert_both(&state, PlayerFilter::Opponent, p0, &[p2, p3]);
        assert_both(&state, PlayerFilter::OpponentLostLife, p0, &[p2]);
        assert_both(&state, PlayerFilter::OpponentGainedLife, p0, &[p3]);
        assert_both(
            &state,
            PlayerFilter::OpponentAttacked {
                subject: AttackSubject::You,
                scope: CombatHistoryScope::ThisTurn,
            },
            p0,
            &[p2],
        );
        assert_both(&state, PlayerFilter::All, p0, &[p0, p1, p2, p3]);
        // Controller binding: an opposite-team controller (P2) excludes its
        // teammate P3 and names P0 and P1; APNAP order starts at active P0.
        assert_both(&state, PlayerFilter::Opponent, p2, &[p0, p1]);

        // 1v1 control: the only opponent is the other player.
        let two = GameState::new_two_player(42);
        assert_both(&two, PlayerFilter::Opponent, p0, &[p1]);
        assert_both(&two, PlayerFilter::All, p0, &[p0, p1]);
        assert_both(&two, PlayerFilter::Opponent, p1, &[p0]);

        // FFA control: individual seats mean every living other player is an
        // opponent. Eliminated P3 is a preservation control: the living-seat
        // APNAP iteration already excludes it before the collector predicate,
        // so it is absent from both Opponent and All.
        let mut ffa = GameState::new(FormatConfig::standard(), 4, 0);
        assert_both(&ffa, PlayerFilter::Opponent, p0, &[p1, p2, p3]);
        assert_both(&ffa, PlayerFilter::All, p0, &[p0, p1, p2, p3]);
        ffa.players[p3.0 as usize].is_eliminated = true;
        assert_both(&ffa, PlayerFilter::Opponent, p0, &[p1, p2]);
        assert_both(&ffa, PlayerFilter::All, p0, &[p0, p1, p2]);
    }
}

#[cfg(test)]
mod attacked_referent_recipient_tests {
    use super::*;
    use crate::game::combat::{AttackTarget, AttackerInfo};
    use crate::game::zones::create_object;
    use crate::types::ability::{Effect, QuantityExpr};
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    /// CR 506.3 + CR 608.2h: no referent is `NoReferent`, so the recipient list is empty
    /// even when the node carries propagated targets; with a referent it is exactly that.
    #[test]
    fn attacked_referent_recipient_binds_or_deals_nothing() {
        let mut state = GameState::new_two_player(42);
        let mut spawn = |card: u64, controller: PlayerId| {
            let id = create_object(
                &mut state,
                CardId(card),
                controller,
                format!("Creature {card}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
            id
        };
        let attacker = spawn(1, PlayerId(0));
        let bystander = spawn(2, PlayerId(1));
        let ability = ResolvedAbility::new(
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![TargetRef::Object(bystander)],
            attacker,
            PlayerId(0),
        );
        let referent = TargetFilter::AttackedPlayerOrPlaneswalker;

        assert!(matches!(
            player_context_target(&state, &ability, &referent),
            Some(PlayerRecipient::NoReferent)
        ));
        assert_eq!(
            resolve_effect_recipients(&state, &ability, &referent, false, None),
            vec![]
        );
        // Positive control: a propagating filter on the same node reaches the target.
        assert_eq!(
            resolve_effect_recipients(&state, &ability, &TargetFilter::ParentTarget, false, None),
            vec![TargetRef::Object(bystander)]
        );

        state
            .combat
            .get_or_insert_with(Default::default)
            .attackers
            .push(AttackerInfo::new(
                attacker,
                AttackTarget::Player(PlayerId(1)),
                PlayerId(1),
            ));
        assert!(matches!(
            player_context_target(&state, &ability, &referent),
            Some(PlayerRecipient::Bound(TargetRef::Player(PlayerId(1))))
        ));
        assert_eq!(
            resolve_effect_recipients(&state, &ability, &referent, false, None),
            vec![TargetRef::Player(PlayerId(1))]
        );
    }

    /// CR 113.7a + CR 608.2h: continuation nodes built for the recipients left after a
    /// replacement pause keep the latched trigger source, so a departed source (a
    /// ceased token) is still read by its last known name on resume.
    #[test]
    fn remaining_damage_chain_nodes_keep_latched_trigger_source() {
        let mut state = GameState::new_two_player(42);
        let token = create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Goblin".to_string(),
            Zone::Battlefield,
        );
        let latched =
            crate::game::triggers::trigger_source_context_for_latch(&state, &state.objects[&token]);
        state.objects.remove(&token);

        let mut ability = ResolvedAbility::new(
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            token,
            PlayerId(1),
        );
        ability.trigger_source = Some(latched);

        let head = remaining_damage_chain(
            &state,
            &ability,
            token,
            [
                (TargetRef::Player(PlayerId(0)), 1),
                (TargetRef::Player(PlayerId(1)), 2),
                (TargetRef::Player(PlayerId(0)), 3),
            ],
        )
        .expect("three remaining recipients");

        let mut count = 0;
        let mut node = Some(&head);
        while let Some(n) = node {
            count += 1;
            let ctx = damage_context_from_ability(&state, n);
            assert_eq!(ctx.source_name.as_deref(), Some("Goblin"));
            node = n.sub_ability.as_deref();
        }
        assert_eq!(count, 3, "positive guard: every recipient node was visited");
    }

    /// A P0 creature with deathtouch and lifelink on the battlefield.
    fn keyworded_creature(state: &mut GameState, card: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            PlayerId(0),
            "Pinger".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.keywords.push(Keyword::Deathtouch);
        obj.keywords.push(Keyword::Lifelink);
        id
    }

    /// Blink `id` (battlefield -> exile -> battlefield): CR 400.7 new object,
    /// the old incarnation's exit LKI recorded. Returns the old incarnation.
    fn blink(state: &mut GameState, id: ObjectId) -> u64 {
        let old = state.objects[&id].incarnation;
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(state, id, Zone::Exile, &mut events);
        crate::game::zones::move_to_zone(state, id, Zone::Battlefield, &mut events);
        assert_ne!(
            state.objects[&id].incarnation, old,
            "reach-guard: new object"
        );
        old
    }

    /// CR 400.7 + CR 608.2h + CR 702.15c: `damage_context_for_subject` with a
    /// pinned incarnation. (a) no pin: the live object. (b) the pin names the
    /// live incarnation: the live object. (c) the source was blinked since the
    /// pin, and the new object lost its keywords: the pinned incarnation's exit
    /// LKI (old incarnation, LKI keywords, LKI controller) — never the new
    /// object.
    #[test]
    fn pinned_damage_context_reads_the_pinned_incarnation() {
        let mut state = GameState::new_two_player(42);
        let id = keyworded_creature(&mut state, 7);
        let live = state.objects[&id].incarnation;

        // (a) + (b)
        for pin in [None, Some(live)] {
            let ctx = damage_context_for_subject(&state, id, PlayerId(1), None, pin);
            assert_eq!(ctx.source_incarnation, Some(live), "pin={pin:?}");
            assert!(ctx.has_lifelink && ctx.has_deathtouch, "pin={pin:?}");
        }

        // (c)
        let old = blink(&mut state, id);
        {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.keywords.clear();
            obj.controller = PlayerId(1);
        }
        let ctx = damage_context_for_subject(&state, id, PlayerId(1), None, Some(old));
        assert_eq!(ctx.source_incarnation, Some(old), "(c) the old incarnation");
        assert!(ctx.has_lifelink && ctx.has_deathtouch, "(c) LKI keywords");
        assert_eq!(ctx.controller, PlayerId(0), "(c) LKI controller");
        assert!(ctx.source_is_creature);
        let live_ctx = damage_context_for_subject(&state, id, PlayerId(1), None, None);
        assert!(
            !live_ctx.has_lifelink,
            "(c) control: the new object has none"
        );
    }

    /// CR 113.7a + CR 400.7: the remaining-recipient continuation nodes of an
    /// activated own-source damage ability carry its source stamps, so the
    /// resumed shares are dealt by the stamped incarnation (LKI after a
    /// blink). A node whose damage source is a TARGET creature
    /// (`DamageSource::Target`) keeps them unset and the resumed share reads
    /// the live target (its deathtouch kept). `DamageAll` (own source) and
    /// `DamageEachPlayer` carry them; `DamageAll` with a target source does not.
    #[test]
    fn remaining_damage_chain_nodes_carry_only_own_source_stamps() {
        let mut state = GameState::new_two_player(42);
        let source = keyworded_creature(&mut state, 8);
        let target_creature = keyworded_creature(&mut state, 9);
        let host_latch = state.objects[&source]
            .snapshot_for_zone_change(source, Some(Zone::Battlefield), Zone::Battlefield)
            .trigger_source_context()
            .cloned();
        let old = blink(&mut state, source);
        state.objects.get_mut(&source).unwrap().keywords.clear();
        let recipients = [
            (TargetRef::Player(PlayerId(1)), 1),
            (TargetRef::Player(PlayerId(1)), 2),
        ];
        let stamped = |effect: Effect, source_id: ObjectId| {
            let mut ability = ResolvedAbility::new(effect, vec![], source_id, PlayerId(0));
            ability.source_incarnation = Some(old);
            ability.announced_source_incarnation = Some(old);
            ability
        };
        let nodes = |head: ResolvedAbility| {
            let mut out = Vec::new();
            let mut node = Some(head);
            while let Some(n) = node {
                node = n.sub_ability.as_deref().cloned();
                out.push(n);
            }
            out
        };
        let deal = |damage_source| Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            damage_source,
            excess: None,
        };
        let all = |damage_source| Effect::DamageAll {
            amount: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Any,
            player_filter: None,
            damage_source,
        };
        let each_player = |damage_source| Effect::DamageEachPlayer {
            amount: QuantityExpr::Fixed { value: 1 },
            player_filter: crate::types::ability::PlayerFilter::Opponent,
            damage_source,
        };

        // Own source: DealDamage, DamageAll, DamageEachPlayer.
        for effect in [deal(None), all(None), each_player(None)] {
            let mut ability = stamped(effect.clone(), source);
            ability.trigger_source = host_latch.clone();
            let chain = nodes(
                remaining_damage_chain(&state, &ability, source, recipients.clone())
                    .expect("two recipients"),
            );
            assert_eq!(chain.len(), 2, "reach-guard: {effect:?}");
            for node in &chain {
                assert_eq!(node.source_incarnation, Some(old), "{effect:?}");
                assert_eq!(node.announced_source_incarnation, Some(old), "{effect:?}");
                assert!(
                    node.trigger_source.is_some(),
                    "{effect:?}: own-source node keeps host trigger latch"
                );
                let ctx = damage_context_from_ability(&state, node);
                assert_eq!(ctx.source_incarnation, Some(old), "{effect:?}");
                assert!(ctx.has_lifelink, "{effect:?}: the resumed share reads LKI");
            }
        }

        // Target source: the node's source is the target creature; host latch must be stripped.
        for effect in [
            deal(Some(DamageSource::Target)),
            all(Some(DamageSource::Target)),
            each_player(Some(DamageSource::Target)),
        ] {
            let mut ability = stamped(effect.clone(), source);
            ability.trigger_source = host_latch.clone();
            let chain = nodes(
                remaining_damage_chain(&state, &ability, target_creature, recipients.clone())
                    .expect("two recipients"),
            );
            assert_eq!(chain.len(), 2, "reach-guard: {effect:?}");
            for node in &chain {
                assert_eq!(node.source_incarnation, None, "{effect:?}");
                assert_eq!(node.announced_source_incarnation, None, "{effect:?}");
                assert!(
                    node.trigger_source.is_none(),
                    "{effect:?}: non-self target node must strip host trigger latch"
                );
                let ctx = damage_context_from_ability(&state, node);
                assert_eq!(ctx.source_id, target_creature, "{effect:?}");
                assert!(
                    ctx.has_deathtouch,
                    "{effect:?}: the live target's deathtouch"
                );
            }
        }

        // CR 120.1 + CR 608.2h: TriggeringSource on DamageEachPlayer strips the host
        // latch and stamps the triggering event's incarnation so a departed attacker
        // resolves via its exit LKI on resumed shares.
        let triggering_creature = keyworded_creature(&mut state, 10);
        let triggering_old = blink(&mut state, triggering_creature);
        state
            .objects
            .get_mut(&triggering_creature)
            .unwrap()
            .keywords
            .clear();
        state.current_trigger_event = Some(GameEvent::PermanentTapped {
            object_id: triggering_creature,
            player: None,
            caused_by: None,
            incarnation: Some(triggering_old),
            origin: None,
        });
        let mut ability = stamped(each_player(Some(DamageSource::TriggeringSource)), source);
        ability.trigger_source = host_latch;
        let chain = nodes(
            remaining_damage_chain(&state, &ability, triggering_creature, recipients)
                .expect("two recipients"),
        );
        assert_eq!(chain.len(), 2, "reach-guard: TriggeringSource");
        for node in &chain {
            assert_eq!(
                node.source_incarnation,
                Some(triggering_old),
                "TriggeringSource node stamps triggering event incarnation"
            );
            assert_eq!(node.announced_source_incarnation, None);
            assert!(
                node.trigger_source.is_none(),
                "TriggeringSource node must strip host trigger latch"
            );
            let ctx = damage_context_from_ability(&state, node);
            assert_eq!(ctx.source_id, triggering_creature);
            assert_eq!(ctx.source_incarnation, Some(triggering_old));
            assert!(
                ctx.has_lifelink,
                "resumed TriggeringSource share reads departed attacker LKI lifelink"
            );
        }
    }

    /// CR 120.1 + CR 608.2b + CR 608.2c + CR 702.15b: Synthetic `TargetOnly ->
    /// DamageEachPlayer { damage_source: Some(DamageSource::Target), .. }` probe
    /// (nearest printed card: **Origin of Thor** Chapter III, "Target creature
    /// you control deals damage equal to its power to each opponent." A synthetic
    /// `TargetOnly -> DamageEachPlayer` child directly exercises the resolver's
    /// illegal-subject fence when the parent resolves without an outer sole-target
    /// fizzle):
    /// (a) When `TargetOnly` has no surviving target (`targets: vec![]`) and the
    ///     child carries a **fixed nonzero amount** (`Fixed(3)`), chain descent
    ///     marks `TargetDamageSourceBinding::Illegal` and
    ///     `resolve_each_player_portions` still executes (emitting
    ///     `EffectResolved { kind: DamageEachPlayer }`) yet deals 0 damage with
    ///     zero `DamageDealt` events — never falling back to `ability.source_id`
    ///     (a fallback WOULD deal 3 damage from the 5/5 host and fail).
    /// (b) When `TargetOnly` targets a 4/4 lifelink creature while `ability.source_id`
    ///     is a 1/1 without lifelink, `Power { scope: Anaphoric }` reads the 4/4's
    ///     power (4, not 1), deals 4 damage to each opponent attributed to
    ///     `target_creature`, and grants the controller +4 lifelink life per opponent.
    #[test]
    fn damage_each_player_target_source_illegal_subject_and_anaphoric_power() {
        use crate::types::ability::{
            ControllerRef, DamageSource, ObjectScope, PlayerFilter, QuantityRef, TypedFilter,
        };
        use crate::types::format::FormatConfig;
        use crate::types::keywords::Keyword;

        let make_creature = |state: &mut GameState,
                             card_id: u64,
                             name: &str,
                             power: i32,
                             toughness: i32,
                             lifelink: bool|
         -> ObjectId {
            let id = create_object(
                state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(power));
            obj.set_copiable_base_power(Some(power));
            obj.set_toughness(Some(toughness));
            obj.set_copiable_base_toughness(Some(toughness));
            if lifelink {
                obj.keywords.push(Keyword::Lifelink);
                obj.base_keywords.push(Keyword::Lifelink);
            }
            id
        };

        let make_chain =
            |source: ObjectId, targets: Vec<TargetRef>, amount: QuantityExpr| -> ResolvedAbility {
                let child = ResolvedAbility::new(
                    Effect::DamageEachPlayer {
                        amount,
                        player_filter: PlayerFilter::Opponent,
                        damage_source: Some(DamageSource::Target),
                    },
                    vec![],
                    source,
                    PlayerId(0),
                );
                ResolvedAbility::new(
                    Effect::TargetOnly {
                        target: TargetFilter::Typed(
                            TypedFilter::creature().controller(ControllerRef::You),
                        ),
                    },
                    targets,
                    source,
                    PlayerId(0),
                )
                .sub_ability(child)
            };

        // --- Sub-case (a): pruned/illegal target subject with FIXED nonzero amount
        //     must run the DamageEachPlayer child, deal 0 damage, and never fall back ---
        {
            let mut state = GameState::new(FormatConfig::standard(), 3, 91);
            let source_5_5 = make_creature(&mut state, 100, "Host Five-Five", 5, 5, false);
            let ability = make_chain(source_5_5, vec![], QuantityExpr::Fixed { value: 3 });

            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
                .unwrap();

            assert!(
                events.iter().any(|e| matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::DamageEachPlayer,
                        ..
                    }
                )),
                "DamageEachPlayer child must actually run so the illegal-subject fence is exercised, got {events:?}"
            );
            assert_eq!(
                state.players[1].life, 20,
                "CR 608.2b: illegal target subject deals 0 to P1 (no fallback to 5/5 source)"
            );
            assert_eq!(
                state.players[2].life, 20,
                "CR 608.2b: illegal target subject deals 0 to P2 (no fallback to 5/5 source)"
            );
            assert_eq!(state.players[0].life, 20);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, GameEvent::DamageDealt { .. })),
                "CR 608.2b: illegal target subject must emit zero DamageDealt events, got {events:?}"
            );
        }

        // --- Sub-case (b): legal 4/4 lifelink target vs 1/1 non-lifelink source ---
        {
            let mut state = GameState::new(FormatConfig::standard(), 3, 92);
            let source_1_1 = make_creature(&mut state, 101, "Host One-One", 1, 1, false);
            let target_4_4 = make_creature(&mut state, 102, "Lifelink Four-Four", 4, 4, true);
            let ability = make_chain(
                source_1_1,
                vec![TargetRef::Object(target_4_4)],
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Anaphoric,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
            );

            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
                .unwrap();

            assert_eq!(
                state.players[1].life, 16,
                "CR 608.2c: Power(Anaphoric) reads target 4/4's power (4), not source 1/1's power (1)"
            );
            assert_eq!(
                state.players[2].life, 16,
                "CR 608.2c: P2 takes 4 damage from target 4/4"
            );
            assert_eq!(
                state.players[0].life, 28,
                "CR 120.1 + CR 702.15b: P0 gains +8 lifelink life (+4 per opponent) from target 4/4"
            );
            let damage_hits: Vec<(ObjectId, PlayerId, u32)> = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::DamageDealt {
                        source_id,
                        target: TargetRef::Player(pid),
                        amount,
                        ..
                    } => Some((*source_id, *pid, *amount)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                damage_hits,
                vec![(target_4_4, PlayerId(1), 4), (target_4_4, PlayerId(2), 4)],
                "CR 120.1: DamageDealt must attribute to target_4_4 (never source_1_1)"
            );
        }
    }
}
